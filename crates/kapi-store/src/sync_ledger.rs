//! Receiver/importer ledger, peer state, pending queue, receipts, relay, and packet archive
//! queries (SENKRON-PROTOKOL §6, §7, §10.3; K37).
//!
//! All remote-origin mutations (`record_applied_packet`, `park_pending`, `delete_pending`,
//! `expire_handoff_waits`, `halt_peer`, `store_relay`) enforce both `c.in_transaction()` and
//! `c.origin() == Origin::Remote`, so imported state is never re-exported to the local outbox
//! and never committed partially.
use crate::sync_outbox::{OutboxError, ZERO_HASH};
use crate::{Conn, Error, Origin, Result};
use kapi_model::Utc;
use rusqlite::params;
use std::collections::{BTreeMap, HashMap, HashSet};

fn require_tx(c: &Conn<'_>) -> Result<()> {
    if c.in_transaction() {
        Ok(())
    } else {
        Err(Error::Outbox(OutboxError::NotInTransaction))
    }
}

fn require_remote_tx(c: &Conn<'_>) -> Result<()> {
    require_tx(c)?;
    if c.origin() != Origin::Remote {
        return Err(Error::Value("SYNC_REMOTE_ORIGIN_REQUIRED".into()));
    }
    Ok(())
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Outbox(OutboxError::Invalid("sayı aralık dışı")))
}

fn from_i64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Outbox(OutboxError::Corrupt("negatif sayaç")))
}

// ---- peer state & packet ledger -------------------------------------------------------

/// Importer's persisted position for one remote author (`sync_peer_state`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerState {
    pub applied_seq: u64,
    pub last_packet_hash: String,
    pub halted: Option<String>,
}

/// `(author, applied_seq, hash)` from `sync_peer_state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerReceipt {
    pub author: String,
    pub applied_seq: u64,
    pub hash: String,
}

/// Read `sync_peer_state` for `author`, defaulting to sequence 0 and `ZERO_HASH` when absent.
pub fn peer_state(c: &Conn<'_>, author: &str) -> Result<PeerState> {
    Ok(c.one(
        "SELECT applied_seq, last_packet_hash, halted FROM sync_peer_state WHERE author = ?",
        [author],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        },
    )?
    .map(|(applied, hash, halted)| {
        Ok::<_, Error>(PeerState {
            applied_seq: from_i64(applied)?,
            last_packet_hash: hash,
            halted,
        })
    })
    .transpose()?
    .unwrap_or_else(|| PeerState {
        applied_seq: 0,
        last_packet_hash: ZERO_HASH.to_owned(),
        halted: None,
    }))
}

/// Up to `limit` peers from `sync_peer_state`, ordered by `author`.
pub fn list_peers(c: &Conn<'_>, limit: usize) -> Result<Vec<PeerReceipt>> {
    let rows = c.all(
        "SELECT author, applied_seq, last_packet_hash FROM sync_peer_state \
         ORDER BY author LIMIT ?",
        [to_i64(limit as u64)?],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(author, applied_seq, hash)| {
            Ok(PeerReceipt {
                author,
                applied_seq: from_i64(applied_seq)?,
                hash,
            })
        })
        .collect()
}

/// Every peer with `applied_seq > 0` except `exclude_author`, ordered by `author`.
pub fn applied_peers_except(c: &Conn<'_>, exclude_author: &str) -> Result<Vec<PeerReceipt>> {
    let rows = c.all(
        "SELECT author, applied_seq, last_packet_hash FROM sync_peer_state \
         WHERE applied_seq > 0 AND author <> ? ORDER BY author",
        [exclude_author],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(author, applied_seq, hash)| {
            Ok(PeerReceipt {
                author,
                applied_seq: from_i64(applied_seq)?,
                hash,
            })
        })
        .collect()
}

/// Map of `author -> applied_seq` for every peer except `exclude_author`.
pub fn peer_applied_seqs_except(
    c: &Conn<'_>,
    exclude_author: &str,
) -> Result<BTreeMap<String, u64>> {
    let rows = c.all(
        "SELECT author, applied_seq FROM sync_peer_state WHERE author != ?",
        [exclude_author],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64)),
    )?;
    Ok(rows.into_iter().collect())
}

/// Halt `author` in `sync_peer_state` (`CHAIN_FORK`). Must run in an `Origin::Remote`
/// transaction.
pub fn halt_peer(c: &Conn<'_>, author: &str, reason: &str, at: Utc) -> Result<()> {
    require_remote_tx(c)?;
    c.execute(
        "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, halted, \
         updated_at) VALUES (?, 0, ?, ?, ?) ON CONFLICT(author) DO UPDATE SET halted = ?",
        params![author, ZERO_HASH, reason, at.timestamp(), reason],
    )?;
    Ok(())
}

/// Result of classifying a verified packet header against `sync_packet_ledger` and
/// `sync_peer_state` (SENKRON-PROTOKOL §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketClass {
    Next,
    Duplicate,
    Replay,
    Overlap,
    Fork,
    Gap(u64),
}

/// Classify one signature-verified packet header against the permanent ledger and `peer`.
pub fn classify_packet(
    c: &Conn<'_>,
    author: &str,
    first_seq: u64,
    last_seq: u64,
    hash: &str,
    prev_packet_sha256: &str,
    peer: &PeerState,
) -> Result<PacketClass> {
    let by_hash = c.one(
        "SELECT 1 FROM sync_packet_ledger WHERE hash = ?",
        [hash],
        |_| Ok(()),
    )?;
    if by_hash.is_some() {
        return Ok(PacketClass::Duplicate);
    }
    let same_range = c.one(
        "SELECT 1 FROM sync_packet_ledger WHERE author = ? AND first_seq = ? AND last_seq = ?",
        params![author, to_i64(first_seq)?, to_i64(last_seq)?],
        |_| Ok(()),
    )?;
    if same_range.is_some() {
        return Ok(PacketClass::Fork);
    }
    if last_seq <= peer.applied_seq {
        return Ok(PacketClass::Replay);
    }
    if first_seq <= peer.applied_seq {
        return Ok(PacketClass::Overlap);
    }
    if first_seq > peer.applied_seq + 1 {
        return Ok(PacketClass::Gap(peer.applied_seq + 1));
    }
    if prev_packet_sha256 != peer.last_packet_hash {
        return Ok(PacketClass::Fork);
    }
    Ok(PacketClass::Next)
}

// ---- pending queue --------------------------------------------------------------------

/// Quota bounds of `sync_pending`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingLimits {
    pub per_author: u64,
    pub bytes_per_author: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkOutcome {
    Parked,
    QuotaExceeded,
}

/// Keep the exact bytes of a waiting packet in `sync_pending` (bounded by `limits`).
/// Must run in an `Origin::Remote` transaction.
#[allow(clippy::too_many_arguments)]
pub fn park_pending(
    c: &Conn<'_>,
    hash: &str,
    author: &str,
    first_seq: u64,
    last_seq: u64,
    dependency: &str,
    packet: &[u8],
    at: Utc,
    limits: &PendingLimits,
) -> Result<ParkOutcome> {
    require_remote_tx(c)?;
    let exists = c
        .one("SELECT 1 FROM sync_pending WHERE hash = ?", [hash], |_| {
            Ok(())
        })?
        .is_some();
    if exists {
        c.execute(
            "UPDATE sync_pending SET dependency = ? WHERE hash = ?",
            [dependency, hash],
        )?;
        return Ok(ParkOutcome::Parked);
    }
    let (count, total): (i64, i64) = c
        .one(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_pending WHERE author = ? \
             AND length(packet) > 0",
            [author],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .unwrap_or((0, 0));
    let all: i64 = c
        .one(
            "SELECT COALESCE(SUM(bytes), 0) FROM sync_pending",
            [],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    let size = packet.len() as u64;
    if count as u64 >= limits.per_author
        || (total as u64).saturating_add(size) > limits.bytes_per_author
        || (all as u64).saturating_add(size) > limits.total_bytes
    {
        return Ok(ParkOutcome::QuotaExceeded);
    }
    c.execute(
        "INSERT INTO sync_pending (hash, author, first_seq, last_seq, dependency, packet, \
         bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            hash,
            author,
            to_i64(first_seq)?,
            to_i64(last_seq)?,
            dependency,
            packet,
            to_i64(size)?,
            at.timestamp()
        ],
    )?;
    Ok(ParkOutcome::Parked)
}

/// Remove one entry from `sync_pending` by hash. Must run in an `Origin::Remote` transaction.
pub fn delete_pending(c: &Conn<'_>, hash: &str) -> Result<()> {
    require_remote_tx(c)?;
    c.execute("DELETE FROM sync_pending WHERE hash = ?", [hash])?;
    Ok(())
}

/// All non-empty pending packets ordered by `(author, first_seq)`.
pub fn pending_packets(c: &Conn<'_>) -> Result<Vec<(String, Vec<u8>)>> {
    c.all(
        "SELECT hash, packet FROM sync_pending WHERE length(packet) > 0 ORDER BY author, first_seq",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// `(author, first_seq, last_seq)` of all rows currently in `sync_pending`.
pub fn pending_ranges(c: &Conn<'_>) -> Result<HashSet<(String, u64, u64)>> {
    let rows = c.all(
        "SELECT author, first_seq, last_seq FROM sync_pending",
        [],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(author, first, last)| Ok((author, from_i64(first)?, from_i64(last)?)))
        .collect()
}

/// Whether any row in `sync_pending` waits on `dependency`.
pub fn has_pending_dependency(c: &Conn<'_>, dependency: &str) -> Result<bool> {
    let count: i64 = c
        .one(
            "SELECT COUNT(*) FROM sync_pending WHERE dependency = ?",
            [dependency],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    Ok(count > 0)
}

/// Drop the payload bytes of `handoff`-waiting packets older than `cutoff`, keeping their
/// hash/range marker. Must run in an `Origin::Remote` transaction.
pub fn expire_handoff_waits(c: &Conn<'_>, cutoff: Utc) -> Result<usize> {
    require_remote_tx(c)?;
    c.execute(
        "UPDATE sync_pending SET packet = x'', bytes = 1 WHERE dependency = 'handoff' \
         AND length(packet) > 0 AND created_at <= ?",
        [cutoff.timestamp()],
    )
}

// ---- applied packet commit & relay ----------------------------------------------------

/// Bookkeeping payload for [`record_applied_packet`].
pub struct AppliedPacket<'a> {
    pub receiver: &'a str,
    pub author: &'a str,
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: &'a str,
    pub packet_bytes: &'a [u8],
    pub at: Utc,
    pub relay: bool,
}

/// Persist the permanent ledger row, advance `sync_peer_state`, update `sync_receipts`,
/// optionally store the packet in `sync_relay`, and clear any matching `sync_pending` entry.
/// Must run in an `Origin::Remote` transaction.
pub fn record_applied_packet(c: &Conn<'_>, applied: &AppliedPacket<'_>) -> Result<()> {
    require_remote_tx(c)?;
    let first = to_i64(applied.first_seq)?;
    let last = to_i64(applied.last_seq)?;
    let stamp = applied.at.timestamp();
    c.execute(
        "INSERT INTO sync_packet_ledger (author, first_seq, last_seq, hash, result, \
         applied_at) VALUES (?, ?, ?, ?, 'applied', ?)",
        params![applied.author, first, last, applied.hash, &stamp],
    )?;
    c.execute(
        "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
         VALUES (?, ?, ?, ?) ON CONFLICT(author) DO UPDATE SET \
         applied_seq = excluded.applied_seq, last_packet_hash = excluded.last_packet_hash, \
         updated_at = excluded.updated_at",
        params![applied.author, last, applied.hash, &stamp],
    )?;
    c.execute(
        "INSERT INTO sync_receipts (receiver, author, applied_seq, hash, signed, updated_at) \
         VALUES (?, ?, ?, ?, NULL, ?) ON CONFLICT(receiver, author) DO UPDATE SET \
         applied_seq = excluded.applied_seq, hash = excluded.hash, \
         updated_at = excluded.updated_at",
        params![applied.receiver, applied.author, last, applied.hash, &stamp],
    )?;
    if applied.relay {
        store_relay_in(
            c,
            applied.author,
            first,
            last,
            applied.hash,
            applied.packet_bytes,
            &stamp,
        )?;
    }
    c.execute("DELETE FROM sync_pending WHERE hash = ?", [applied.hash])?;
    Ok(())
}

fn store_relay_in(
    c: &Conn<'_>,
    author: &str,
    first_seq: i64,
    last_seq: i64,
    hash: &str,
    packet: &[u8],
    stamp: &str,
) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO sync_relay (author, first_seq, last_seq, hash, packet, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
        params![author, first_seq, last_seq, hash, packet, stamp],
    )?;
    Ok(())
}

/// What the relay holds (K47): row count and the summed packet bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayStats {
    pub packets: u64,
    pub bytes: u64,
}

/// Counts the relay (`sync_relay`).
pub fn relay_stats(c: &Conn<'_>) -> Result<RelayStats> {
    let (packets, bytes) = c
        .one(
            "SELECT COUNT(*), COALESCE(SUM(length(packet)), 0) FROM sync_relay",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?
        .unwrap_or((0, 0));
    Ok(RelayStats {
        packets: packets.max(0) as u64,
        bytes: bytes.max(0) as u64,
    })
}

// ---- receipts -------------------------------------------------------------------------

/// Highest `applied_seq` acknowledged by `receiver` for `author` (0 when absent).
pub fn receipt_applied_seq(c: &Conn<'_>, receiver: &str, author: &str) -> Result<u64> {
    let seq = c
        .one(
            "SELECT applied_seq FROM sync_receipts WHERE receiver = ? AND author = ?",
            params![receiver, author],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0);
    from_i64(seq)
}

/// Map of `receiver -> applied_seq` for `author`.
pub fn receipts_for_author(c: &Conn<'_>, author: &str) -> Result<HashMap<String, u64>> {
    let rows = c.all(
        "SELECT receiver, applied_seq FROM sync_receipts WHERE author = ?",
        [author],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )?;
    rows.into_iter()
        .map(|(receiver, seq)| Ok((receiver, from_i64(seq)?)))
        .collect()
}

/// Store a verified receipt from `receiver` for `author` when `applied_seq` matches one of
/// `author`'s packet boundaries and advances the stored position. Returns `true` when updated.
pub fn store_receipt(
    c: &Conn<'_>,
    receiver: &str,
    author: &str,
    applied_seq: u64,
    hash: &str,
    signed: &[u8],
    at: Utc,
) -> Result<bool> {
    require_tx(c)?;
    if applied_seq == 0 {
        return Ok(false);
    }
    let seq = to_i64(applied_seq)?;
    let known = c
        .one(
            "SELECT 1 FROM sync_packets WHERE author = ? AND last_seq = ? AND hash = ?",
            params![author, seq, hash],
            |_| Ok(()),
        )?
        .is_some();
    if !known {
        return Ok(false);
    }
    let old = c.one(
        "SELECT applied_seq, hash FROM sync_receipts WHERE receiver = ? AND author = ?",
        params![receiver, author],
        |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
    )?;
    if old.is_some_and(|(old_seq, _)| old_seq >= applied_seq) {
        return Ok(false);
    }
    c.execute(
        "INSERT INTO sync_receipts (receiver, author, applied_seq, hash, signed, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(receiver, author) DO UPDATE SET \
         applied_seq = excluded.applied_seq, hash = excluded.hash, \
         signed = excluded.signed, updated_at = excluded.updated_at",
        params![receiver, author, seq, hash, signed, at.timestamp()],
    )?;
    Ok(true)
}

/// Persist the signed receipt bytes written to the folder for `(receiver, author)` when
/// `(applied_seq, hash)` matches the stored row.
pub fn save_signed_receipt(
    c: &Conn<'_>,
    receiver: &str,
    author: &str,
    applied_seq: u64,
    hash: &str,
    signed: &[u8],
) -> Result<()> {
    require_tx(c)?;
    c.execute(
        "UPDATE sync_receipts SET signed = ? WHERE receiver = ? AND author = ? \
         AND applied_seq = ? AND hash = ?",
        params![signed, receiver, author, to_i64(applied_seq)?, hash],
    )?;
    Ok(())
}

/// Lower `receiver`'s stored receipt for `author` to the packet boundary right before
/// `expected` (or delete it when `expected == 1`). Returns `false` if no packet starts at
/// `expected` or the preceding packet boundary does not exist.
pub fn rewind_receipt(c: &Conn<'_>, receiver: &str, author: &str, expected: u64) -> Result<bool> {
    require_tx(c)?;
    let exp = to_i64(expected)?;
    let starts = c
        .one(
            "SELECT 1 FROM sync_packets WHERE author = ? AND first_seq = ?",
            params![author, exp],
            |_| Ok(()),
        )?
        .is_some();
    if !starts {
        return Ok(false);
    }
    if expected == 1 {
        c.execute(
            "DELETE FROM sync_receipts WHERE receiver = ? AND author = ?",
            params![receiver, author],
        )?;
        return Ok(true);
    }
    let before = c.one(
        "SELECT last_seq, hash FROM sync_packets WHERE author = ? AND last_seq = ?",
        params![author, exp - 1],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    let Some((seq, hash)) = before else {
        return Ok(false);
    };
    c.execute(
        "UPDATE sync_receipts SET applied_seq = ?, hash = ?, signed = NULL \
         WHERE receiver = ? AND author = ?",
        params![seq, hash, receiver, author],
    )?;
    Ok(true)
}

// ---- bundle / relay read archive ------------------------------------------------------

/// Which packet archive table serves a bundle request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketSource {
    Own,
    Relay,
}
impl PacketSource {
    fn table(self) -> &'static str {
        match self {
            Self::Own => "sync_packets",
            Self::Relay => "sync_relay",
        }
    }
}

/// One entry in a bundle index response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketIndexEntry {
    pub first_seq: i64,
    pub last_seq: i64,
    pub hash: String,
    pub bytes: i64,
}

/// Up to `limit` packets of `author` in `source` with `last_seq > after`, plus the highest
/// `last_seq` present (`through`).
pub fn packet_index(
    c: &Conn<'_>,
    source: PacketSource,
    author: &str,
    after: u64,
    limit: usize,
) -> Result<(Vec<PacketIndexEntry>, u64)> {
    let table = source.table();
    let items = c.all(
        &format!(
            "SELECT first_seq, last_seq, hash, length(packet) FROM {table} \
             WHERE author = ?1 AND last_seq > ?2 ORDER BY first_seq LIMIT ?3"
        ),
        params![author, to_i64(after)?, to_i64(limit as u64)?],
        |r| {
            Ok(PacketIndexEntry {
                first_seq: r.get(0)?,
                last_seq: r.get(1)?,
                hash: r.get(2)?,
                bytes: r.get(3)?,
            })
        },
    )?;
    let through = c
        .one(
            &format!("SELECT COALESCE(MAX(last_seq), 0) FROM {table} WHERE author = ?"),
            [author],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0);
    Ok((items, from_i64(through)?))
}

/// Stored byte length of the packet in `source` starting at `first_seq`.
pub fn packet_byte_len(
    c: &Conn<'_>,
    source: PacketSource,
    author: &str,
    first_seq: u64,
) -> Result<Option<usize>> {
    let table = source.table();
    let size: Option<i64> = c.one(
        &format!("SELECT length(packet) FROM {table} WHERE author = ?1 AND first_seq = ?2"),
        params![author, to_i64(first_seq)?],
        |r| r.get(0),
    )?;
    size.map(|s| Ok(from_i64(s)? as usize)).transpose()
}

/// Exact stored bytes of the packet in `source` starting at `first_seq`.
pub fn packet_bytes(
    c: &Conn<'_>,
    source: PacketSource,
    author: &str,
    first_seq: u64,
) -> Result<Option<Vec<u8>>> {
    let table = source.table();
    c.one(
        &format!("SELECT packet FROM {table} WHERE author = ?1 AND first_seq = ?2"),
        params![author, to_i64(first_seq)?],
        |r| r.get(0),
    )
}

// ---- purge fences ---------------------------------------------------------------------

/// All `purge_id` values currently recorded in `sync_purge_fences`.
pub fn purge_fence_ids(c: &Conn<'_>) -> Result<Vec<String>> {
    c.all("SELECT purge_id FROM sync_purge_fences", [], |r| r.get(0))
}
