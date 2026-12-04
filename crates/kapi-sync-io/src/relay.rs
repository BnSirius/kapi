//! K37 packet relay (`docs/ILK-ACILIS.md` §12.6): a VDS keeps the exact sealed bytes of every
//! member packet it applied, so a computer in full-copy mode can download the other
//! computers' packets from it (see [`crate::copy`]).
//!
//! No new format and no new cryptography: the bytes are what the authoring device sealed and
//! signed; the downloading computer verifies them with the common importer exactly like a
//! folder packet. The relay only stores and serves.
//!
//! Rules, enforced inside the importer's apply transaction:
//!
//! * **Only applied packets**, stored atomically with the ledger row: a packet is relayed if
//!   and only if it was applied.
//! * **No size bound** (user decision, 2 Dec 2026: the full history must reach every
//!   computer). Nothing is evicted or skipped, so the relayed range of an author is gapless
//!   from the first packet the VDS applied after the relay existed.
//! * **A failed store fails the apply.** If the insert fails (disk full, database error), the
//!   whole transaction rolls back: the packet is not applied and not acknowledged, the sender
//!   retries it. A packet can therefore never be applied but missing from the relay.
//! * **Revoked authors** are not served (see [`crate::copy`]); their rows stay.
use crate::error::Result;
use kapi_store::Conn;
use rusqlite::params;

/// Keep one applied packet. Must run inside the apply transaction; any error aborts it.
pub(crate) fn store_in(
    c: &Conn<'_>,
    author: &str,
    (first_seq, last_seq): (u64, u64),
    hash: &str,
    packet: &[u8],
    stamp: &str,
) -> Result<()> {
    // A replayed hash (same bytes) is already kept.
    c.execute(
        "INSERT OR IGNORE INTO sync_relay (author, first_seq, last_seq, hash, packet, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            author,
            first_seq as i64,
            last_seq as i64,
            hash,
            packet,
            stamp
        ],
    )?;
    Ok(())
}

/// What the relay holds (K47): row count and the summed packet bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayStats {
    pub packets: u64,
    pub bytes: u64,
}

/// Counts the relay. `length(packet)` of a BLOB is answered by SQLite from the record header
/// without reading the (overflow) payload pages, so the cost is one scan over the row heads
/// (roughly one page per packet), not over the bytes. No counter column is kept: a counter
/// would need a migration and would have to follow every insert and the leave/delete paths.
pub fn stats(c: &Conn<'_>) -> kapi_store::Result<RelayStats> {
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
