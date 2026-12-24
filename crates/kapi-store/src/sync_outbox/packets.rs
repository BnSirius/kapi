//! Sealing, acknowledgement, structural verification, and packet archive queries.
use super::{
    fail, from_i64, group, require_transaction, to_i64, Class, OutboxError, Usage, MAX_BATCH_BYTES,
    MAX_BATCH_RECORDS, MAX_HEADER_BYTES, MAX_PACKET_BYTES, MAX_SEQ,
};
use crate::{device, Conn, Result};
use kapi_model::Utc;
use kapi_sync::canonical::is_sha256_hex;
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::fmt;

/// A finished packet to persist (§3.2: bytes and range are committed to SQLCipher
/// **before** any file is written). The store verifies range, chain and hash; it does not
/// parse the header or open the ciphertext.
#[derive(Clone, Copy)]
pub struct SealedPacket<'a> {
    pub first_seq: u64,
    pub last_seq: u64,
    /// `SHA256(F)` of `packet`, lowercase hex.
    pub hash: &'a str,
    /// Previous packet hash of this device ([`super::ZERO_HASH`] for the first one).
    pub prev_hash: &'a str,
    /// Canonical header bytes (1…4096).
    pub header: &'a [u8],
    /// Exact packet bytes `F` (≤ 4 MiB).
    pub packet: &'a [u8],
    /// JSON array of receiver ids whose ACK is needed before the records are released.
    pub required_receivers_json: &'a str,
    /// [`super::Batch::redact_epoch`] of the batch the packet was built from.
    pub batch_redact_epoch: u64,
    pub at: Utc,
}
impl fmt::Debug for SealedPacket<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedPacket")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .finish_non_exhaustive()
    }
}
fn reject<T>(message: &'static str) -> Result<T> {
    fail(OutboxError::Seal(message))
}

/// Persist `packet` and mark its records sealed (`sealed_packet_id = first_seq`), in one
/// step inside the caller's transaction. Verified: the range is exactly the lowest
/// unsealed run; ≤ 1024 records and ≤ 3 MiB; chain (`prev_hash` equals the group's last
/// sealed hash); `hash = SHA256(packet)`; no redaction since the batch; ranges never
/// overlap (also a table trigger). Sealed records drop their payload (the packet holds the
/// exact bytes) but keep `bytes`, so they stay counted until [`ack_through`].
pub fn seal(c: &Conn<'_>, packet: &SealedPacket<'_>) -> Result<()> {
    require_transaction(c)?;
    let Some(g) = group(c)? else {
        return fail(OutboxError::NotEnabled);
    };
    if g.redact_epoch != to_i64(packet.batch_redact_epoch)? {
        return fail(OutboxError::BatchChanged);
    }
    if packet.first_seq < 1 || packet.last_seq < packet.first_seq || packet.last_seq > MAX_SEQ {
        return reject("Geçersiz paket aralığı");
    }
    if !is_sha256_hex(packet.hash) || !is_sha256_hex(packet.prev_hash) {
        return reject("Geçersiz paket özeti");
    }
    if packet.header.is_empty() || packet.header.len() > MAX_HEADER_BYTES {
        return reject("Geçersiz paket başlığı");
    }
    if packet.packet.is_empty() || packet.packet.len() > MAX_PACKET_BYTES {
        return reject("Geçersiz paket boyutu");
    }
    if hex::encode(Sha256::digest(packet.packet)) != packet.hash {
        return reject("Paket özeti baytlarla uyuşmuyor");
    }
    if packet.prev_hash != g.last_sealed_hash {
        return reject("Paket zinciri kopuk");
    }
    if serde_json::from_str::<Vec<String>>(packet.required_receivers_json).is_err() {
        return reject("Geçersiz alıcı listesi");
    }
    let lowest: Option<i64> = c
        .one(
            "SELECT MIN(seq) FROM sync_outbox WHERE sealed_packet_id IS NULL",
            [],
            |r| r.get(0),
        )?
        .flatten();
    if lowest != Some(to_i64(packet.first_seq)?) {
        return reject("Paket en eski mühürsüz kayıttan başlamıyor");
    }
    let wanted = packet.last_seq - packet.first_seq + 1;
    let (count, bytes) = c
        .one(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox \
             WHERE seq BETWEEN ? AND ? AND sealed_packet_id IS NULL",
            [to_i64(packet.first_seq)?, to_i64(packet.last_seq)?],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?
        .unwrap_or((0, 0));
    if from_i64(count)? != wanted {
        return reject("Paket aralığında mühürsüz olmayan veya eksik kayıt var");
    }
    if wanted > MAX_BATCH_RECORDS || from_i64(bytes)? > MAX_BATCH_BYTES {
        return reject("Paket kayıt/bayt sınırını aşıyor");
    }
    let author = device::device_id_in(c)?;
    c.execute(
        "INSERT INTO sync_packets (author, first_seq, last_seq, hash, prev_hash, header, packet, \
         publication_state, required_receivers, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'sealed', ?, ?)",
        params![
            author,
            to_i64(packet.first_seq)?,
            to_i64(packet.last_seq)?,
            packet.hash,
            packet.prev_hash,
            packet.header,
            packet.packet,
            packet.required_receivers_json,
            packet.at.timestamp()
        ],
    )?;
    c.execute(
        "UPDATE sync_outbox SET sealed_packet_id = ?, payload = x'' WHERE seq BETWEEN ? AND ?",
        [
            to_i64(packet.first_seq)?,
            to_i64(packet.first_seq)?,
            to_i64(packet.last_seq)?,
        ],
    )?;
    c.execute(
        "UPDATE sync_group SET last_sealed_hash = ?, archive_bytes = archive_bytes + ? WHERE id = 1",
        params![packet.hash, packet.packet.len() as i64],
    )?;
    Ok(())
}

/// What an acknowledgement released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Released {
    pub normal: Usage,
    pub reserve: Usage,
}

/// Release every sealed record up to `through_seq` once **all required receivers** have
/// acknowledged (§5: the caller decides that; receipts live in a later step). `through_seq`
/// must be the `last_seq` of one of this device's sealed packets. The packets themselves
/// stay in the archive (they are the history and the retry source). Replaying an
/// already-applied acknowledgement releases nothing.
pub fn ack_through(c: &Conn<'_>, through_seq: u64) -> Result<Released> {
    require_transaction(c)?;
    if group(c)?.is_none() {
        return fail(OutboxError::NotEnabled);
    }
    let author = device::device_id_in(c)?;
    let boundary = c
        .one(
            "SELECT 1 FROM sync_packets WHERE author = ? AND last_seq = ?",
            params![author, to_i64(through_seq)?],
            |_| Ok(()),
        )?
        .is_some();
    if !boundary {
        return fail(OutboxError::Ack("Onay bir paket sınırında değil"));
    }
    if c.one(
        "SELECT 1 FROM sync_outbox WHERE seq <= ? AND sealed_packet_id IS NULL LIMIT 1",
        [to_i64(through_seq)?],
        |_| Ok(()),
    )?
    .is_some()
    {
        return fail(OutboxError::Ack("Mühürsüz kayıt onaylanamaz"));
    }
    let rows: Vec<(String, i64, i64)> = c.all(
        "SELECT class, COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox WHERE seq <= ? GROUP BY class",
        [to_i64(through_seq)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut released = Released::default();
    for (class, records, bytes) in rows {
        let usage = Usage {
            records: from_i64(records)?,
            bytes: from_i64(bytes)?,
        };
        match Class::parse(&class) {
            Some(Class::Normal) => released.normal = usage,
            Some(Class::Reserve) => released.reserve = usage,
            None => return fail(OutboxError::Corrupt("sınıf bozuk")),
        }
    }
    c.execute(
        "DELETE FROM sync_outbox WHERE seq <= ?",
        [to_i64(through_seq)?],
    )?;
    c.execute(
        "UPDATE sync_group SET normal_records = normal_records - ?, normal_bytes = normal_bytes - ?, \
         reserve_records = reserve_records - ?, reserve_bytes = reserve_bytes - ? WHERE id = 1",
        [
            to_i64(released.normal.records)?,
            to_i64(released.normal.bytes)?,
            to_i64(released.reserve.records)?,
            to_i64(released.reserve.bytes)?,
        ],
    )?;
    Ok(released)
}

// ---- invariants -----------------------------------------------------------------------

/// Recompute the counters and structural invariants from the tables and fail with
/// [`OutboxError::Corrupt`] on any drift: counters equal the rows, queued `seq`s are
/// contiguous and below `next_seq`, sealed rows form a prefix, sealed ranges are covered by
/// non-overlapping packets, `archive_bytes` equals the stored packet bytes. `Ok(())` when
/// sync is off. Used by tests and the future `doctor`; read-only.
pub fn verify(c: &Conn<'_>) -> Result<()> {
    let Some(g) = group(c)? else {
        return Ok(());
    };
    let corrupt = |m| fail(OutboxError::Corrupt(m));
    for class in [Class::Normal, Class::Reserve] {
        let (records, bytes) = c
            .one(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox WHERE class = ?",
                [class.as_str()],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?
            .unwrap_or((0, 0));
        let expected = match class {
            Class::Normal => (g.normal_records, g.normal_bytes),
            Class::Reserve => (g.reserve_records, g.reserve_bytes),
        };
        if (records, bytes) != expected {
            return corrupt("sayaçlar satırlarla uyuşmuyor");
        }
    }
    let (min, max, count): (Option<i64>, Option<i64>, i64) = c
        .one(
            "SELECT MIN(seq), MAX(seq), COUNT(*) FROM sync_outbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
        .unwrap_or((None, None, 0));
    if let (Some(min), Some(max)) = (min, max) {
        if max - min + 1 != count || max >= g.next_seq || min < 1 {
            return corrupt("outbox sırası kesintisiz değil");
        }
    }
    let unsealed_before_sealed = c
        .one(
            "SELECT 1 FROM sync_outbox a JOIN sync_outbox b ON a.seq < b.seq \
             WHERE a.sealed_packet_id IS NULL AND b.sealed_packet_id IS NOT NULL LIMIT 1",
            [],
            |_| Ok(()),
        )?
        .is_some();
    if unsealed_before_sealed {
        return corrupt("mühürlü kayıtlar önek oluşturmuyor");
    }
    let uncovered = c
        .one(
            "SELECT 1 FROM sync_outbox o WHERE o.sealed_packet_id IS NOT NULL AND NOT EXISTS \
             (SELECT 1 FROM sync_packets p WHERE p.first_seq = o.sealed_packet_id \
              AND o.seq BETWEEN p.first_seq AND p.last_seq) LIMIT 1",
            [],
            |_| Ok(()),
        )?
        .is_some();
    if uncovered {
        return corrupt("mühürlü kayıt pakete bağlı değil");
    }
    let archive: i64 = c
        .one(
            "SELECT COALESCE(SUM(length(packet)), 0) FROM sync_packets",
            [],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    if archive != g.archive_bytes {
        return corrupt("arşiv sayacı paketlerle uyuşmuyor");
    }
    Ok(())
}

// ---- packet archive queries & publication state ---------------------------------------

/// Group-level sealing counters needed by the exporter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportHead {
    pub group_id: String,
    pub control_revision: i64,
    pub key_epoch: i64,
    pub last_sealed_hash: String,
}

/// Highest sequence and hash of an author's stored packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketHead {
    pub last_seq: u64,
    pub hash: String,
}

/// Stored packet row from `sync_packets` (debug output omits packet bytes).
#[derive(Clone, PartialEq, Eq)]
pub struct StoredPacketRow {
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: String,
    pub packet: Vec<u8>,
}
impl fmt::Debug for StoredPacketRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredPacketRow")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .field("packet_bytes", &self.packet.len())
            .finish_non_exhaustive()
    }
}

/// Published packet metadata and canonical header bytes for folder integrity re-checks.
#[derive(Clone, PartialEq, Eq)]
pub struct PublishedPacketHeader {
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: String,
    pub header: Vec<u8>,
}
impl fmt::Debug for PublishedPacketHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublishedPacketHeader")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .field("header_bytes", &self.header.len())
            .finish_non_exhaustive()
    }
}

fn map_stored_packet_row(
    (first_seq, last_seq, hash, packet): (i64, i64, String, Vec<u8>),
) -> Result<StoredPacketRow> {
    Ok(StoredPacketRow {
        first_seq: from_i64(first_seq)?,
        last_seq: from_i64(last_seq)?,
        hash,
        packet,
    })
}

/// Group header needed to seal the next packet; `None` when sync is off.
pub fn export_head(c: &Conn<'_>) -> Result<Option<ExportHead>> {
    c.one(
        "SELECT group_id, control_revision, key_epoch, last_sealed_hash FROM sync_group WHERE id = 1",
        [],
        |r| {
            Ok(ExportHead {
                group_id: r.get(0)?,
                control_revision: r.get(1)?,
                key_epoch: r.get(2)?,
                last_sealed_hash: r.get(3)?,
            })
        },
    )
}

/// Newest packet sealed by `author`, if any.
pub fn newest_packet(c: &Conn<'_>, author: &str) -> Result<Option<PacketHead>> {
    let row = c.one(
        "SELECT last_seq, hash FROM sync_packets WHERE author = ? ORDER BY first_seq DESC LIMIT 1",
        [author],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    row.map(|(last_seq, hash)| {
        Ok(PacketHead {
            last_seq: from_i64(last_seq)?,
            hash,
        })
    })
    .transpose()
}

/// Every `sealed` (not yet published) packet of `author`, in sequence order.
pub fn sealed_packets(c: &Conn<'_>, author: &str) -> Result<Vec<StoredPacketRow>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, packet FROM sync_packets \
         WHERE author = ? AND publication_state = 'sealed' ORDER BY first_seq",
        [author],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    rows.into_iter().map(map_stored_packet_row).collect()
}

/// Up to `limit` packets of `author` whose `last_seq > after_last_seq`, oldest first.
pub fn packets_after(
    c: &Conn<'_>,
    author: &str,
    after_last_seq: u64,
    limit: usize,
) -> Result<Vec<StoredPacketRow>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, packet FROM sync_packets \
         WHERE author = ?1 AND last_seq > ?2 ORDER BY first_seq LIMIT ?3",
        params![author, to_i64(after_last_seq)?, to_i64(limit as u64)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    rows.into_iter().map(map_stored_packet_row).collect()
}

/// Headers of all `published` packets of `author`, in sequence order.
pub fn published_packet_headers(c: &Conn<'_>, author: &str) -> Result<Vec<PublishedPacketHeader>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, header FROM sync_packets \
         WHERE author = ? AND publication_state = 'published' ORDER BY first_seq",
        [author],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(first, last, hash, header)| {
            Ok(PublishedPacketHeader {
                first_seq: from_i64(first)?,
                last_seq: from_i64(last)?,
                hash,
                header,
            })
        })
        .collect()
}

/// Exact stored bytes of `author`'s packet starting at `first_seq`.
pub fn packet_bytes(c: &Conn<'_>, author: &str, first_seq: u64) -> Result<Option<Vec<u8>>> {
    c.one(
        "SELECT packet FROM sync_packets WHERE author = ? AND first_seq = ?",
        params![author, to_i64(first_seq)?],
        |r| r.get(0),
    )
}

/// `(last_seq, required_receivers_json)` for all packets of `author` in sequence order.
pub fn packet_required_receivers(c: &Conn<'_>, author: &str) -> Result<Vec<(u64, String)>> {
    let rows = c.all(
        "SELECT last_seq, required_receivers FROM sync_packets WHERE author = ? ORDER BY first_seq",
        [author],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    rows.into_iter()
        .map(|(last, receivers)| Ok((from_i64(last)?, receivers)))
        .collect()
}

/// Mark one packet of `author` as `published`. Must run inside a transaction.
pub fn mark_packet_published(c: &Conn<'_>, author: &str, first_seq: u64, hash: &str) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ?1 AND first_seq = ?2 AND hash = ?3",
        params![author, to_i64(first_seq)?, hash],
    )?;
    Ok(())
}

/// Mark every `sealed` packet of `author` as `published`. Must run inside a transaction.
pub fn mark_all_sealed_published(c: &Conn<'_>, author: &str) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ? AND publication_state = 'sealed'",
        [author],
    )?;
    Ok(())
}

/// Mark every packet of `author` with `last_seq <= through_seq` as `published`.
/// Must run inside a transaction.
pub fn mark_packets_published_through(c: &Conn<'_>, author: &str, through_seq: u64) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ?1 AND last_seq <= ?2",
        params![author, to_i64(through_seq)?],
    )?;
    Ok(())
}
