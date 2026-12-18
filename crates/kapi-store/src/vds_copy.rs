//! K37: "bu bilgisayardaki kopyayı sil". Removes what the full copy (K31 option 2) brought into
//! this vault from authors other than this device and rewinds the importer for those authors,
//! so a later switch back to `full` downloads again from the very first packet.
//!
//! Attribution (how a row is known to be "copy-imported"):
//!
//! * `events`: written by the importer under the record's own `device_id`, and every non-history
//!   record also leaves a `sync_entity_versions` row (`entity = 'event'`, `key = dedup_key`,
//!   `writer = packet author`). An event goes when its `device_id` is a foreign author or a
//!   foreign author is its version writer, and only if `device_id` is not this device.
//! * `usage_hours`: `device_id` is a foreign author, or the hour slice
//!   (`device|hour|kind`, `entity = 'usage'`) was written by one.
//! * `source_snapshots`: the importer stamps `device_id` with the packet author explicitly.
//!
//! Authors are every `author` found in the importer's own tables (`sync_peer_state`,
//! `sync_packet_ledger`, `sync_operations`, `sync_pending`, `sync_snapshot_stage`) except this
//! device. Their importer state is deleted (position, hash chain, ledger, operation ids,
//! entity versions, tombstones, purge fences, waiting packets, SP staging), because the
//! importer skips a record whose `op_id` it already knows and refuses a packet whose hash is in
//! the ledger. The ledger is guarded by "permanent" triggers; as in `sync_leave` they are
//! dropped for the delete and created again from `sqlite_master`, all inside the one
//! transaction.
//!
//! Never touched: this device's own rows, outbox, own sealed packets, control chain, keys,
//! trust, handoffs, `devices` labels, `source_owners`, the settings, and derived caches
//! (`media_cache`, `track_lengths`, summary jobs; the summary revision trigger invalidates the
//! jobs by itself). The cache-mode response cache (`vds.cache:*`) is a separate mechanism and
//! stays as it is.
use crate::{device, sync_state, vds_read_mode, Conn, Database, Result};
use rusqlite::params_from_iter;

/// Setting holding the full copy status record of `kapi-sync-io` (`copy::STATUS_KEY`).
pub const COPY_STATUS_KEY: &str = "vds.copy_status";

/// Why nothing was deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Read mode is `full`: the worker would download everything again at once.
    Active,
    /// A sync folder is configured: the foreign data came from a group folder (C mode), not
    /// from a VDS copy, and is not this operation's to remove.
    Folder,
    /// This device is the VDS itself: the foreign data it holds is the group's, not a copy.
    Server,
}

/// What was removed. Counters only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Removed {
    pub events: u64,
    pub usage_hours: u64,
    pub snapshots: u64,
    /// Authors whose import position was reset.
    pub authors: u64,
}

fn authors_of(c: &Conn<'_>, me: &str) -> Result<Vec<String>> {
    c.all(
        "SELECT author FROM (SELECT author FROM sync_peer_state \
         UNION SELECT author FROM sync_packet_ledger \
         UNION SELECT author FROM sync_operations \
         UNION SELECT author FROM sync_pending \
         UNION SELECT author FROM sync_snapshot_stage) WHERE author != ?1 ORDER BY author",
        [me],
        |r| r.get::<_, String>(0),
    )
}

/// Numbered placeholder list `?1,?2,..,?n`.
fn marks(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Deletes the copy in ONE transaction (see the module documentation). Refused unless the read
/// mode is `cache`, so the worker cannot refill what is being removed.
pub fn delete_copy(db: &Database) -> Result<std::result::Result<Removed, Refusal>> {
    db.transaction(|c| {
        if vds_read_mode::get(c)? == vds_read_mode::ReadMode::Full {
            return Ok(Err(Refusal::Active));
        }
        if sync_state::folder(c)?.is_some() {
            return Ok(Err(Refusal::Folder));
        }
        let me = device::device_id_in(c)?;
        let server = c
            .one(
                "SELECT 1 FROM sync_devices WHERE device_id = ?1 AND role = 'server'",
                [&me],
                |_| Ok(()),
            )?
            .is_some();
        if server {
            return Ok(Err(Refusal::Server));
        }
        let authors = authors_of(c, &me)?;
        let mut removed = Removed {
            authors: authors.len() as u64,
            ..Removed::default()
        };
        // The copy status record belongs to the copy, with or without foreign authors.
        c.execute("DELETE FROM settings WHERE key = ?1", [COPY_STATUS_KEY])?;
        if authors.is_empty() {
            return Ok(Ok(removed));
        }
        let n = authors.len();
        let a = marks(n);
        let me_mark = format!("?{}", n + 1);
        let only = || params_from_iter(authors.iter());
        let with_me = || params_from_iter(authors.iter().chain(std::iter::once(&me)));

        let versions = |entity: &str, column: &str| {
            format!(
                "SELECT {column} FROM sync_entity_versions WHERE entity = '{entity}' \
                 AND writer IN ({a})"
            )
        };
        let foreign_events = format!(
            "(device_id IN ({a}) OR dedup_key IN ({})) AND device_id != {me_mark}",
            versions("event", "key")
        );
        // aliases of the events about to go (before the events themselves)
        c.execute(
            &format!(
                "DELETE FROM sync_event_aliases WHERE canonical_id IN \
                 (SELECT id FROM events WHERE {foreign_events}) \
                 OR (source_id, dedup_key) IN ({})",
                versions("event", "source_id, key")
            ),
            with_me(),
        )?;
        removed.events = c.execute(
            &format!("DELETE FROM events WHERE {foreign_events}"),
            with_me(),
        )? as u64;
        removed.usage_hours = c.execute(
            &format!(
                "DELETE FROM usage_hours WHERE device_id != {me_mark} AND (device_id IN ({a}) \
                 OR (device_id || '|' || hour || '|' || kind) IN ({}))",
                versions("usage", "key")
            ),
            with_me(),
        )? as u64;
        removed.snapshots = c.execute(
            &format!("DELETE FROM source_snapshots WHERE device_id IN ({a})"),
            only(),
        )? as u64;

        // SP staging of these authors (heads and parts hang on the stage rows)
        let staged = format!("SELECT snapshot_id FROM sync_snapshot_stage WHERE author IN ({a})");
        for sql in [
            format!("DELETE FROM sync_snapshot_heads WHERE snapshot_id IN ({staged})"),
            format!("DELETE FROM sync_snapshot_parts WHERE snapshot_id IN ({staged})"),
            format!("DELETE FROM sync_snapshot_stage WHERE author IN ({a})"),
            format!("DELETE FROM sync_operations WHERE author IN ({a})"),
            format!("DELETE FROM sync_entity_versions WHERE writer IN ({a})"),
            format!("DELETE FROM sync_tombstones WHERE author IN ({a})"),
            format!("DELETE FROM sync_purge_fences WHERE author IN ({a})"),
            format!("DELETE FROM sync_pending WHERE author IN ({a})"),
            format!("DELETE FROM sync_receipts WHERE author IN ({a})"),
        ] {
            c.execute(&sql, only())?;
        }

        // The ledger is permanent by trigger; same drop/recreate as `sync_leave::finish_in`.
        let triggers: Vec<(String, String)> = c.all(
            "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' \
             AND tbl_name = 'sync_packet_ledger'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (name, _) in &triggers {
            c.execute(&format!("DROP TRIGGER IF EXISTS \"{name}\""), [])?;
        }
        c.execute(
            &format!("DELETE FROM sync_packet_ledger WHERE author IN ({a})"),
            only(),
        )?;
        for (_, sql) in &triggers {
            c.execute(sql, [])?;
        }
        // Position and hash chain last: the importer starts from zero for these authors.
        c.execute(
            &format!("DELETE FROM sync_peer_state WHERE author IN ({a})"),
            only(),
        )?;
        Ok(Ok(removed))
    })
}
