//! Shared fixtures. Everything is synthetic; the real OS keyring is never reachable
//! because `KeyringBackend` has no default implementation.
#![allow(dead_code)]
pub mod golden;
pub mod reference;

use kapi_crypto::Secret;
use kapi_store::{KdfParams, KeyringBackend, Result, Vault};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const PASSWORD: &str = "synthetic-password-1";
pub const NEW_PASSWORD: &str = "synthetic-password-2";
pub const LATEST_SCHEMA: i64 = 35;
pub const TEST_KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

/// Steps that undo migrations from newest to oldest so integration tests can rewind a
/// freshly migrated database back to an earlier schema version without duplicating SQL.
const REWIND_STEPS: &[(i64, &[&str])] = &[
    (
        35,
        &[
            "DROP TABLE IF EXISTS webhook_delivery_state",
            "ALTER TABLE webhooks DROP COLUMN view_id",
            "ALTER TABLE change_log DROP COLUMN visibility",
        ],
    ),
    (34, &["ALTER TABLE webhooks DROP COLUMN allow_local"]),
    (
        33,
        &[
            "DROP TABLE IF EXISTS webhooks",
            "DROP TABLE IF EXISTS change_log",
        ],
    ),
    (
        32,
        &[
            "DROP INDEX IF EXISTS events_media_item_time",
            "ALTER TABLE events DROP COLUMN media_item_id",
        ],
    ),
    (26, &["ALTER TABLE media_cache DROP COLUMN event_at"]),
    (
        24,
        &[
            "DROP INDEX IF EXISTS sync_devices_kx_pq_pk",
            "ALTER TABLE sync_devices DROP COLUMN kx_pq_pk",
            "ALTER TABLE sync_pair_owner DROP COLUMN kx_pq_pk",
        ],
    ),
    (
        15,
        &[
            "DROP TABLE IF EXISTS sync_pair_owner",
            "DROP TABLE IF EXISTS sync_pair_join",
        ],
    ),
    (
        14,
        &[
            "DROP TABLE IF EXISTS sync_trust_anchor",
            "DROP TABLE IF EXISTS sync_controls",
            "DROP TABLE IF EXISTS sync_control_forks",
            "DROP TABLE IF EXISTS sync_devices",
            "DROP TABLE IF EXISTS sync_keys",
            "DROP TABLE IF EXISTS sync_owner",
            "DROP TABLE IF EXISTS sync_pair_owner",
            "DROP TABLE IF EXISTS sync_pair_join",
        ],
    ),
    (
        13,
        &[
            "DROP TABLE IF EXISTS sync_peer_state",
            "DROP TABLE IF EXISTS sync_packet_ledger",
            "DROP TABLE IF EXISTS sync_operations",
            "DROP TABLE IF EXISTS sync_entity_versions",
            "DROP TABLE IF EXISTS sync_event_aliases",
            "DROP TABLE IF EXISTS sync_tombstones",
            "DROP TABLE IF EXISTS sync_purge_fences",
            "DROP TABLE IF EXISTS sync_snapshot_stage",
            "DROP TABLE IF EXISTS sync_snapshot_parts",
            "DROP TABLE IF EXISTS sync_snapshot_heads",
            "DROP TABLE IF EXISTS sync_pending",
            "DROP TABLE IF EXISTS sync_receipts",
            "DROP TABLE IF EXISTS sync_handoffs",
            "DROP TABLE IF EXISTS sync_handoff_parts",
        ],
    ),
    (
        12,
        &[
            "DROP TABLE IF EXISTS sync_baseline",
            "DROP TABLE IF EXISTS sync_packets",
            "DROP TABLE IF EXISTS sync_outbox",
            "DROP TABLE IF EXISTS sync_source_versions",
            "DROP TABLE IF EXISTS sync_group",
        ],
    ),
];

/// Rewinds a database opened at `LATEST_SCHEMA` to `target_version` by undoing every
/// migration step above `target_version` in reverse order and updating `schema_version`.
pub fn rewind_schema_to(db: &kapi_store::Database, target_version: i64) {
    assert!(
        (11..=LATEST_SCHEMA).contains(&target_version),
        "unsupported rewind target version: {target_version}"
    );
    for &(version, statements) in REWIND_STEPS {
        if version > target_version {
            for sql in statements {
                db.execute(sql, []).unwrap();
            }
        }
    }
    db.execute(
        "UPDATE schema_version SET version = ?",
        rusqlite::params![target_version],
    )
    .unwrap();
}

#[derive(Default)]
pub struct MemoryKeyring(pub Mutex<HashMap<(String, String), String>>);
impl MemoryKeyring {
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    pub fn set_password_for_test(&self, service: &str, username: &str, password: &str) {
        self.set_password(service, username, password).unwrap();
    }
    pub fn only_value(&self) -> String {
        self.0.lock().unwrap().values().next().unwrap().clone()
    }
}
impl KeyringBackend for MemoryKeyring {
    fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>> {
        let map = self.0.lock().unwrap();
        Ok(map
            .get(&(service.into(), username.into()))
            .cloned()
            .map(Secret::new))
    }
    fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert((service.into(), username.into()), password.into());
        Ok(())
    }
    fn delete_password(&self, service: &str, username: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .remove(&(service.into(), username.into()));
        Ok(())
    }
}

pub fn create(directory: &Path) -> (Arc<Vault>, Secret<String>) {
    Vault::create(directory, PASSWORD, TEST_KDF).unwrap()
}

/// R1 created migration 1 by hand here. `Database::open` now owns all migrations
/// (R2), so tests that still call this get the full v11 schema from `open` and this
/// is intentionally a no-op, kept so the R1 tests read unchanged.
pub fn bootstrap(_db: &kapi_store::Database) {}

/// Returns one preset value, as if the keyring held it; stores nothing.
pub struct FixedKeyring(pub String);
impl KeyringBackend for FixedKeyring {
    fn get_password(&self, _: &str, _: &str) -> Result<Option<Secret<String>>> {
        Ok(Some(Secret::new(self.0.clone())))
    }
    fn set_password(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}
