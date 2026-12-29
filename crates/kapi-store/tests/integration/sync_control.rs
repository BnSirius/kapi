//! Persistent trust and group genesis (step 5.8 part B): migration 14, the stored control
//! chain, the owner-root wrap, fork/gap handling and the owner purge authorization wired
//! into `delete_source_data`. Synthetic temporary vaults only.
use crate::common;
use common::create;
use kapi_crypto::{kx_public_key, signing_public_key, Key, Secret};
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::sync_control::{self as control, ControlOutcome};
use kapi_store::sync_outbox::{self as outbox, OutboxError};
use kapi_store::{Database, Error, Vault};
use kapi_sync::control::{new_change_id, Change, ChangeBody, ControlState, Role};
use kapi_sync::model::{Body, Record};
use serde_json::{json, Value};
use std::sync::Arc;

const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
const PEER: &str = "00000000-0000-4000-8000-000000000002";
const PEER2: &str = "00000000-0000-4000-8000-000000000003";
const AT: &str = "2026-11-15T12:30:00Z";

struct Env {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: Secret<String>,
    db: Arc<Database>,
}
fn setup_for(device_id: &str) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&dir.path().join("data"));
    let owned = device_id.to_owned();
    let db = Database::open_with(
        vault.clone(),
        vault.data_dir().join("kapi.db"),
        &move || Ok(owned.clone()),
    )
    .unwrap();
    Env {
        _dir: dir,
        vault,
        recovery,
        db: Arc::new(db),
    }
}
fn setup() -> Env {
    setup_for(DEVICE)
}
fn pair_joiner(owner: &Env, joiner: &Env, name: &str) {
    use kapi_store::sync_pairing;
    let invite = sync_pairing::owner_create_invite(&owner.db, now()).unwrap();
    let started = sync_pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        name,
        now(),
    )
    .unwrap();
    let info = sync_pairing::owner_open_request(&owner.db, &started.request, now()).unwrap();
    let offer = sync_pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now(),
    )
    .unwrap();
    let confirm = sync_pairing::join_confirm(&joiner.db, &offer, now()).unwrap();
    let done = sync_pairing::owner_finalize(&owner.db, &confirm, now()).unwrap();
    sync_pairing::join_finish(&joiner.db, &done.complete, now()).unwrap();
}
fn now() -> Utc {
    Utc::parse(AT).unwrap()
}
impl Env {
    fn reopen(&mut self) {
        let path = self.db.path().to_path_buf();
        self.db.close();
        self.db = Arc::new(Database::open(self.vault.clone(), path).unwrap());
    }
    fn genesis(&self) -> control::Genesis {
        control::create_group(&self.db, &self.vault, &self.recovery, Role::Desktop, now()).unwrap()
    }
    fn seed(&self) -> Key {
        control::owner_root_from_recovery(&self.db, &self.vault, &self.recovery).unwrap()
    }
    fn state(&self) -> ControlState {
        self.db.read(control::load_state).unwrap().unwrap()
    }
    fn count(&self, table: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn accept(&self, bytes: &[u8]) -> ControlOutcome {
        self.db
            .transaction(|c| control::accept_control(c, bytes, now()))
            .unwrap()
    }
    fn ingest(&self) -> Ingest {
        let clock: Clock = Arc::new(now);
        Ingest::with_clock(self.db.clone(), clock)
    }
}
fn admit(device: &str, seed: u8, role: Role) -> Change {
    Change {
        id: new_change_id().unwrap(),
        body: ChangeBody::Admit {
            device_id: device.to_owned(),
            sign_pk: signing_public_key(&Key::from_slice(&[seed; 32]).unwrap()),
            kx_pk: kx_public_key(&Key::from_slice(&[seed ^ 0x80; 32]).unwrap()),
            kx_pq_pk: [seed; 1184],
            role,
        },
    }
}
fn user_objects(db: &Database) -> Vec<(String, String)> {
    db.read(|c| {
        c.all(
            "SELECT name, COALESCE(sql, '') FROM sqlite_master \
             WHERE name NOT LIKE 'sqlite_%' AND name NOT LIKE 'sync_%' AND tbl_name NOT LIKE 'sync_%' \
             ORDER BY name",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    })
    .unwrap()
}
fn event(index: u32, source: &str) -> Event {
    Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "listen", "source": source, "device_id": DEVICE,
        "dedup_key": format!("{source}:k-{index}"), "title": format!("Parça {index}"),
        "subtitle": "Örnek Grup", "started_at": AT, "duration_s": 30,
        "meta": {"artist": "Örnek Grup"}}))
    .unwrap()
}

const TRUST_TABLES: [&str; 8] = [
    "sync_trust_anchor",
    "sync_controls",
    "sync_control_forks",
    "sync_devices",
    "sync_keys",
    "sync_owner",
    "sync_pair_owner",
    "sync_pair_join",
];

// ---- migration 14 ---------------------------------------------------------------------

#[test]
fn migration_14_is_additive_goes_from_13_and_survives_reopen() {
    let mut env = setup();
    env.db.set_setting("keep", "\"1\"").unwrap();
    let objects = user_objects(&env.db);
    for table in TRUST_TABLES {
        env.db.execute(&format!("DROP TABLE {table}"), []).unwrap();
    }
    // migration 26 adds `media_cache.event_at` again
    env.db
        .execute("ALTER TABLE media_cache DROP COLUMN event_at", [])
        .unwrap();
    env.db
        .execute("DROP INDEX IF EXISTS events_media_item_time", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE events DROP COLUMN media_item_id", [])
        .unwrap();
    env.db.execute("DROP TABLE webhooks", []).unwrap();
    env.db
        .execute("UPDATE schema_version SET version = 13", [])
        .unwrap();
    env.reopen();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    assert_eq!(user_objects(&env.db), objects);
    assert_eq!(env.db.setting("keep").unwrap().as_deref(), Some("\"1\""));
    for table in TRUST_TABLES {
        assert_eq!(env.count(table), 0, "{table}");
    }
    // Sync is still off; the chain triggers exist and bite.
    assert!(!env.db.read(outbox::is_enabled).unwrap());
    let insert = |revision: i64, prev: &str| {
        env.db.execute(
            "INSERT INTO sync_controls (revision, hash, prev_hash, doc, created_at) \
             VALUES (?, ?, ?, x'01', 't')",
            rusqlite::params![revision, format!("h{revision}"), prev],
        )
    };
    assert!(insert(2, &"0".repeat(64)).is_err()); // gap
    assert!(insert(1, "ff").is_err()); // wrong prev
    insert(1, &"0".repeat(64)).unwrap();
    assert!(insert(2, "wrong").is_err());
    insert(2, "h1").unwrap();
    assert!(env
        .db
        .execute("UPDATE sync_controls SET doc = x'02'", [])
        .is_err());
    assert!(env.db.execute("DELETE FROM sync_controls", []).is_err());
    env.db
        .execute(
            "INSERT INTO sync_trust_anchor VALUES (1, 'g', zeroblob(32), 't')",
            [],
        )
        .unwrap();
    assert!(env
        .db
        .execute("UPDATE sync_trust_anchor SET group_id = 'x'", [])
        .is_err());
    env.db
        .execute("DELETE FROM sync_controls WHERE 0", [])
        .unwrap();
    env.reopen();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
}

#[test]
fn migration_15_is_additive_goes_from_14_and_guards_pair_state() {
    let mut env = setup();
    env.db.set_setting("keep", "\"1\"").unwrap();
    let objects = user_objects(&env.db);
    for table in ["sync_pair_owner", "sync_pair_join"] {
        env.db.execute(&format!("DROP TABLE {table}"), []).unwrap();
    }
    // Back to the v14 shape of `sync_devices` (migration 24 adds this column).
    env.db
        .execute("DROP INDEX sync_devices_kx_pq_pk", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE sync_devices DROP COLUMN kx_pq_pk", [])
        .unwrap();
    // migration 26 adds `media_cache.event_at` again
    env.db
        .execute("ALTER TABLE media_cache DROP COLUMN event_at", [])
        .unwrap();
    env.db
        .execute("DROP INDEX IF EXISTS events_media_item_time", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE events DROP COLUMN media_item_id", [])
        .unwrap();
    env.db.execute("DROP TABLE webhooks", []).unwrap();
    env.db
        .execute("UPDATE schema_version SET version = 14", [])
        .unwrap();
    env.reopen();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    assert_eq!(user_objects(&env.db), objects);
    assert_eq!(env.db.setting("keep").unwrap().as_deref(), Some("\"1\""));
    assert_eq!(env.count("sync_pair_owner"), 0);
    assert_eq!(env.count("sync_pair_join"), 0);
    let insert = |pair: &str, state: &str| {
        env.db.execute(
            "INSERT INTO sync_pair_owner (pair_id, group_id, fields, code_hash, state, created_at, \
             expires_at) VALUES (?, 'g', x'01', zeroblob(32), ?, 0, 600)",
            rusqlite::params![pair, state],
        )
    };
    insert("p1", "open").unwrap();
    assert!(insert("p2", "open").is_err(), "one live invite per state");
    assert!(insert("p3", "bogus").is_err());
    env.db
        .execute("UPDATE sync_pair_owner SET state = 'cancelled'", [])
        .unwrap();
    assert!(env
        .db
        .execute("UPDATE sync_pair_owner SET state = 'open'", [])
        .is_err());
    env.reopen();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
}

// ---- genesis ----------------------------------------------------------------------------

#[test]
fn a_vault_without_genesis_stays_sync_off() {
    let env = setup();
    assert!(!env.db.read(outbox::is_enabled).unwrap());
    env.ingest().submit_events(&[event(1, "lastfm")]).unwrap();
    env.ingest().delete_source_data("lastfm").unwrap();
    for table in TRUST_TABLES
        .iter()
        .chain(["sync_outbox", "sync_group"].iter())
    {
        assert_eq!(env.count(table), 0, "{table}");
    }
    assert!(env.db.read(control::load_state).unwrap().is_none());
    assert!(env.db.read(control::device_keys).unwrap().is_none());
}

#[test]
fn a_group_made_before_maloja_and_koito_gets_their_initial_grants_from_its_owner() {
    use kapi_store::ownership::SOURCES;
    let env = setup();
    let legacy: Vec<&str> = SOURCES
        .iter()
        .copied()
        .filter(|s| *s != "maloja" && *s != "koito")
        .collect();
    let key = env.vault.verified_recovery_key(&env.recovery).unwrap();
    env.db
        .transaction(|c| control::create_group_for_sources(c, &key, Role::Desktop, now(), &legacy))
        .unwrap();
    assert_eq!(env.state().head_revision(), 1);
    assert_eq!(
        env.db.read(control::sources_without_grant).unwrap(),
        vec!["maloja", "koito"]
    );
    // before the grant a Koito event fails closed instead of silently never syncing
    let koito = event(1, "koito");
    let error = env
        .ingest()
        .submit_events(std::slice::from_ref(&koito))
        .unwrap_err();
    assert!(
        matches!(error, Error::Outbox(OutboxError::UnknownSource)),
        "{error:?}"
    );

    let granted = env
        .db
        .transaction(|c| control::owner_grant_missing_sources(c, now()))
        .unwrap();
    assert_eq!(granted, 2);
    assert_eq!(env.state().head_revision(), 2);
    assert!(env
        .db
        .read(control::sources_without_grant)
        .unwrap()
        .is_empty());
    let owners: Vec<(String, Option<String>, i64)> = env
        .db
        .read(|c| {
            c.all(
                "SELECT source, owner_device_id, owner_generation FROM sync_source_versions \
                 WHERE source IN ('maloja', 'koito') ORDER BY source",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap();
    assert_eq!(
        owners,
        vec![
            ("koito".to_owned(), Some(DEVICE.to_owned()), 1),
            ("maloja".to_owned(), Some(DEVICE.to_owned()), 1),
        ]
    );
    // idempotent: nothing more to grant, no new revision
    let again = env
        .db
        .transaction(|c| control::owner_grant_missing_sources(c, now()))
        .unwrap();
    assert_eq!(again, 0);
    assert_eq!(env.state().head_revision(), 2);
    // and the event now queues for export
    env.ingest().submit_events(&[koito]).unwrap();
    assert!(env.count("sync_outbox") > 0);
}

#[test]
fn only_the_owner_grants_missing_sources() {
    let env = setup();
    // no group: not an owner, nothing is written
    let granted = env
        .db
        .transaction(|c| control::owner_grant_missing_sources(c, now()))
        .unwrap();
    assert_eq!(granted, 0);
    assert_eq!(env.count("sync_controls"), 0);
}

#[test]
fn genesis_turns_sync_on_with_revision_1_keys_and_sources() {
    let env = setup();
    let g = env.genesis();
    assert!(env.db.read(outbox::is_enabled).unwrap());
    assert_eq!(g.device_id, DEVICE);
    assert_eq!(g.sources.len(), 14);
    let state = env.state();
    assert_eq!(state.head_revision(), 1);
    assert_eq!(state.head_sha256(), g.control_sha256);
    assert_eq!(state.key_epoch(), 1);
    assert_eq!(state.group_id(), g.group_id);
    assert_eq!(state.owner_pk(), &g.owner_pk);
    assert!(state.is_active(DEVICE));
    assert_eq!(state.device_role(DEVICE), Some(Role::Desktop));
    assert_eq!(state.device(DEVICE).unwrap().admitted_revision, 1);
    // sync_group, sync_devices and sync_source_versions agree with the chain.
    let group: (String, String, i64, String, i64) = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT group_id, root_fingerprint, control_revision, control_hash, key_epoch \
                 FROM sync_group",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(
        group,
        (
            g.group_id.clone(),
            g.fingerprint.clone(),
            1,
            g.control_sha256.clone(),
            1
        )
    );
    assert_eq!(env.count("sync_devices"), 1);
    let keys = env.db.read(control::device_keys).unwrap().unwrap();
    let row: (Vec<u8>, Vec<u8>, String, String, i64) = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT sign_pk, kx_pk, role, status, admitted_revision FROM sync_devices",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(row.0, keys.sign_pk());
    assert_eq!(row.1, keys.kx_pk());
    assert_ne!(keys.sign_pk(), keys.kx_pk());
    assert_eq!(
        (row.2.as_str(), row.3.as_str(), row.4),
        ("desktop", "active", 1)
    );
    for (source_id, source) in &g.sources {
        let v = env
            .db
            .read(|c| outbox::source_version(c, source_id))
            .unwrap()
            .unwrap();
        assert_eq!(&v.source, source);
        assert_eq!(
            (
                v.owner_device_id.as_deref(),
                v.owner_generation,
                v.data_epoch
            ),
            (Some(DEVICE), 1, 1)
        );
        assert_eq!(state.source_owner(source_id), Some((DEVICE, 1, 1)));
    }
    // Epoch-1 group key exists, sealed; the plain seeds are not in the table.
    let epochs: Vec<u64> = env
        .db
        .read(control::group_keys)
        .unwrap()
        .keys()
        .copied()
        .collect();
    assert_eq!(epochs, [1]);
    let sealed: Vec<Vec<u8>> = env
        .db
        .read(|c| c.all("SELECT ciphertext FROM sync_keys", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(sealed.len(), 6); // sign, kx, ML-KEM dk, ML-KEM pk, owner root, G[1]
    let mut lengths: Vec<usize> = sealed.iter().map(Vec::len).collect();
    lengths.sort_unstable();
    assert_eq!(lengths, [48, 48, 48, 48, 1184 + 16, 2400 + 16]);
    assert!(sealed
        .iter()
        .all(|s| !s.windows(32).any(|w| w == keys.sign_seed.bytes())));
    // Second genesis is refused and changes nothing.
    let again = control::create_group(&env.db, &env.vault, &env.recovery, Role::Desktop, now());
    assert!(matches!(
        again,
        Err(Error::Outbox(OutboxError::GroupExists))
    ));
    assert_eq!(env.count("sync_controls"), 1);
}

#[test]
fn genesis_with_a_foreign_recovery_key_fails_and_changes_nothing() {
    let env = setup();
    let other = tempfile::tempdir().unwrap();
    let (_v, wrong) = create(&other.path().join("data"));
    let result = control::create_group(&env.db, &env.vault, &wrong, Role::Desktop, now());
    assert!(matches!(result, Err(Error::Unlock)));
    assert!(!env.db.read(outbox::is_enabled).unwrap());
    for table in TRUST_TABLES {
        assert_eq!(env.count(table), 0, "{table}");
    }
}

#[test]
fn genesis_requires_every_source_owned_here_at_generation_zero() {
    let env = setup();
    env.db
        .execute(
            "UPDATE source_owners SET owner = ? WHERE source = 'lastfm'",
            [PEER],
        )
        .unwrap();
    let result = control::create_group(&env.db, &env.vault, &env.recovery, Role::Desktop, now());
    assert!(matches!(result, Err(Error::Value(_))));
    assert!(!env.db.read(outbox::is_enabled).unwrap());
    assert_eq!(env.count("sync_keys"), 0);
}

#[test]
fn owner_root_opens_with_the_recovery_key_and_not_with_a_wrong_one() {
    let env = setup();
    let g = env.genesis();
    let seed = env.seed();
    assert_eq!(signing_public_key(&seed), g.owner_pk);
    // A well-formed but wrong recovery key: the vault refuses it, and the wrap itself
    // fails authentication.
    let other = tempfile::tempdir().unwrap();
    let (_v, wrong) = create(&other.path().join("data"));
    assert!(matches!(
        control::owner_root_from_recovery(&env.db, &env.vault, &wrong),
        Err(Error::Unlock)
    ));
    let wrong_key = Key::random().unwrap();
    assert!(matches!(
        env.db
            .read(|c| control::owner_root_from_recovery_key(c, &wrong_key)),
        Err(Error::Crypto(kapi_crypto::Error::Authentication))
    ));
    assert!(control::owner_root_from_recovery(&env.db, &env.vault, "not a key").is_err());
    // The wrap is bound to group and owner key: moving the blob elsewhere fails.
    env.db
        .execute("UPDATE sync_owner SET group_id = ?", [PEER])
        .unwrap();
    let key = env.vault.verified_recovery_key(&env.recovery).unwrap();
    assert!(env
        .db
        .read(|c| control::owner_root_from_recovery_key(c, &key))
        .is_err());
}

#[test]
fn rewrapping_under_a_new_recovery_key_keeps_seed_and_owner_key() {
    let env = setup();
    let g = env.genesis();
    let old = env.vault.verified_recovery_key(&env.recovery).unwrap();
    let new = Key::random().unwrap();
    env.db
        .transaction(|c| control::rewrap_owner_root(c, &new))
        .unwrap();
    let seed = env
        .db
        .read(|c| control::owner_root_from_recovery_key(c, &new))
        .unwrap();
    assert_eq!(signing_public_key(&seed), g.owner_pk);
    assert!(env
        .db
        .read(|c| control::owner_root_from_recovery_key(c, &old))
        .is_err());
}

#[test]
fn recovery_rotation_rewraps_the_owner_seed_atomically_and_retires_the_old_key() {
    let env = setup();
    let g = env.genesis();
    let seed_before = env.seed();
    // A wrong password prepares nothing and writes nothing.
    assert!(matches!(
        env.vault.begin_recovery_rotation("not-the-password-0"),
        Err(Error::Unlock)
    ));
    assert!(env.vault.verified_recovery_key(&env.recovery).is_ok());
    let rotation = env.vault.begin_recovery_rotation(common::PASSWORD).unwrap();
    // Prepared but not finished: the old key still works.
    assert!(env.vault.verified_recovery_key(&env.recovery).is_ok());
    env.db
        .transaction(|c| {
            control::rewrap_owner_root(c, rotation.key())?;
            env.vault.finish_recovery_rotation(&rotation)
        })
        .unwrap();
    let new_text = rotation.formatted();
    assert!(env.vault.verified_recovery_key(&new_text).is_ok());
    assert!(
        env.vault.verified_recovery_key(&env.recovery).is_err(),
        "the old recovery key must stop working"
    );
    let seed = control::owner_root_from_recovery(&env.db, &env.vault, &new_text).unwrap();
    assert_eq!(seed.bytes(), seed_before.bytes());
    assert_eq!(signing_public_key(&seed), g.owner_pk);
    assert!(control::owner_root_from_recovery(&env.db, &env.vault, &env.recovery).is_err());
    // The vault itself still unlocks with the password and with the new key.
    env.vault.lock();
    env.vault.unlock(common::PASSWORD).unwrap();
    env.vault
        .unlock_with_recovery(&new_text, common::NEW_PASSWORD)
        .unwrap();
}

#[test]
fn rotate_recovery_key_helper_covers_owner_and_non_owner_vaults() {
    // Sync off: only the key file changes.
    let off = setup();
    let key = control::rotate_recovery_key(&off.db, &off.vault, common::PASSWORD).unwrap();
    assert!(off.vault.verified_recovery_key(&key).is_ok());
    assert!(off.vault.verified_recovery_key(&off.recovery).is_err());
    // Owner: the seed follows the new key; a wrong password changes nothing.
    let env = setup();
    env.genesis();
    let seed = env.seed();
    assert!(matches!(
        control::rotate_recovery_key(&env.db, &env.vault, "wrong-password-xx"),
        Err(Error::Unlock)
    ));
    assert!(control::owner_root_from_recovery(&env.db, &env.vault, &env.recovery).is_ok());
    let key = control::rotate_recovery_key(&env.db, &env.vault, common::PASSWORD).unwrap();
    assert_eq!(
        control::owner_root_from_recovery(&env.db, &env.vault, &key)
            .unwrap()
            .bytes(),
        seed.bytes()
    );
    assert!(control::owner_root_from_recovery(&env.db, &env.vault, &env.recovery).is_err());
}

#[test]
fn a_failure_after_the_key_file_write_restores_the_old_recovery_slot() {
    // Owner and non-owner: the injected failure comes after the file was replaced.
    for owner in [true, false] {
        let env = setup();
        if owner {
            env.genesis();
        }
        let seed = owner.then(|| env.seed());
        let failed =
            control::rotate_recovery_key_with(&env.db, &env.vault, common::PASSWORD, || {
                Err(Error::Invalid)
            });
        assert!(failed.is_err());
        // File and database agree on the OLD key again.
        assert!(
            env.vault.verified_recovery_key(&env.recovery).is_ok(),
            "owner={owner}"
        );
        if let Some(seed) = seed {
            let again =
                control::owner_root_from_recovery(&env.db, &env.vault, &env.recovery).unwrap();
            assert_eq!(again.bytes(), seed.bytes());
        }
        // A later rotation works.
        let key = control::rotate_recovery_key(&env.db, &env.vault, common::PASSWORD).unwrap();
        assert!(env.vault.verified_recovery_key(&key).is_ok());
        assert!(env.vault.verified_recovery_key(&env.recovery).is_err());
    }
}

#[test]
fn password_change_keeps_the_database_and_the_owner_seed_readable() {
    let mut env = setup();
    env.genesis();
    let seed_before = env.seed();
    assert!(matches!(
        env.vault
            .change_password("wrong-current-pass", common::NEW_PASSWORD),
        Err(Error::Unlock)
    ));
    env.vault
        .change_password(common::PASSWORD, common::NEW_PASSWORD)
        .unwrap();
    env.reopen();
    assert_eq!(env.seed().bytes(), seed_before.bytes());
    env.vault.lock();
    assert!(env.vault.unlock(common::PASSWORD).is_err());
    env.vault.unlock(common::NEW_PASSWORD).unwrap();
}

// ---- persistence ------------------------------------------------------------------------

#[test]
fn control_chain_persists_exactly_and_is_rebuilt_on_reopen() {
    let mut env = setup();
    env.genesis();
    let seed = env.seed();
    let built = env
        .state()
        .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(
        env.accept(&built.bytes),
        ControlOutcome::Advanced { revision: 2 }
    );
    let before = env.state();
    env.reopen();
    assert_eq!(env.state(), before);
    assert_eq!(before.head_revision(), 2);
    assert!(before.is_active(PEER));
    let docs = env.db.read(control::documents).unwrap();
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[1], built.bytes);
    assert_eq!(env.count("sync_devices"), 2);
    let head: (i64, String) = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT control_revision, control_hash FROM sync_group",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(head, (2, built.sha256.clone()));
    // The 5.1 display table knows the new member; the same document again is a no-op.
    assert_eq!(env.count("devices WHERE id IN ('00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000002')"), 2);
    assert_eq!(env.accept(&built.bytes), ControlOutcome::Duplicate);
    assert_eq!(env.count("sync_controls"), 2);
}

#[test]
fn gap_waits_for_control_and_stores_nothing_then_catches_up() {
    let env = setup();
    env.genesis();
    let seed = env.seed();
    let r2 = env
        .state()
        .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &seed)
        .unwrap();
    let r3 = r2
        .state
        .build_next(vec![admit(PEER2, 0x52, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(env.accept(&r3.bytes), ControlOutcome::WaitControl);
    assert_eq!(env.count("sync_controls"), 1);
    assert_eq!(env.count("sync_devices"), 1);
    assert_eq!(
        env.accept(&r2.bytes),
        ControlOutcome::Advanced { revision: 2 }
    );
    assert_eq!(
        env.accept(&r3.bytes),
        ControlOutcome::Advanced { revision: 3 }
    );
    assert_eq!(env.state().head_sha256(), r3.sha256);
    // An old revision is a no-op.
    let r1 = env.db.read(control::documents).unwrap().remove(0);
    assert_eq!(env.accept(&r1), ControlOutcome::Stale);
    assert_eq!(env.count("sync_controls"), 3);
}

#[test]
fn invalid_documents_are_rejected_and_roll_back() {
    let env = setup();
    env.genesis();
    let seed = env.seed();
    let built = env
        .state()
        .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &seed)
        .unwrap();
    let mut tampered = built.bytes.clone();
    let n = tampered.len();
    tampered[n - 20] ^= 1; // inside the signature
    let result = env
        .db
        .transaction(|c| control::accept_control(c, &tampered, now()));
    assert!(result.is_err());
    // Signed by another key: no TOFU.
    let stranger = Key::from_slice(&[0x77; 32]).unwrap();
    let anchor = env.db.read(control::anchor).unwrap().unwrap();
    assert_eq!(anchor.owner_pk, signing_public_key(&seed));
    let foreign = ControlState::new(
        kapi_sync::control::TrustAnchor::new(&anchor.group_id, signing_public_key(&stranger))
            .unwrap(),
    )
    .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &stranger)
    .unwrap();
    assert!(env
        .db
        .transaction(|c| control::accept_control(c, &foreign.bytes, now()))
        .is_err());
    assert_eq!(env.count("sync_controls"), 1);
    assert_eq!(env.count("sync_devices"), 1);
}

#[test]
fn same_revision_with_another_signed_digest_is_a_durable_fork_that_halts_the_chain() {
    let mut env = setup();
    env.genesis();
    let seed = env.seed();
    let a = env
        .state()
        .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(
        env.accept(&a.bytes),
        ControlOutcome::Advanced { revision: 2 }
    );
    // Another validly signed revision 2 built from the same predecessor.
    let rev1 = env.db.read(control::documents).unwrap();
    let anchor = env.db.read(control::anchor).unwrap().unwrap();
    let at_1 = ControlState::replay(anchor.clone(), &rev1[..1]).unwrap();
    let b = at_1
        .build_next(vec![admit(PEER2, 0x52, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(env.accept(&b.bytes), ControlOutcome::Fork);
    let recorded = env.db.read(control::fork).unwrap().unwrap();
    assert_eq!(recorded, (2, b.sha256.clone()));
    // The accepted chain is untouched, but nothing more is accepted, not even a good next one.
    assert_eq!(env.count("sync_controls"), 2);
    let next = a
        .state
        .build_next(vec![admit(PEER2, 0x52, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(env.accept(&next.bytes), ControlOutcome::Fork);
    assert_eq!(env.count("sync_controls"), 2);
    // Durable across reopen.
    env.reopen();
    assert_eq!(env.db.read(control::fork).unwrap().unwrap().0, 2);
    assert_eq!(env.accept(&next.bytes), ControlOutcome::Fork);
}

#[test]
fn an_older_revision_with_a_different_digest_is_a_fork_too() {
    let env = setup();
    env.genesis();
    let seed = env.seed();
    let a = env
        .state()
        .build_next(vec![admit(PEER, 0x42, Role::Desktop)], &seed)
        .unwrap();
    env.accept(&a.bytes);
    let anchor = env.db.read(control::anchor).unwrap().unwrap();
    let other_one = ControlState::new(anchor)
        .build_next(vec![admit(PEER2, 0x52, Role::Desktop)], &seed)
        .unwrap();
    assert_eq!(env.accept(&other_one.bytes), ControlOutcome::Fork);
    assert_eq!(env.db.read(control::fork).unwrap().unwrap().0, 1);
}

// ---- owner authorization producers ------------------------------------------------------

#[test]
fn owner_delete_source_data_creates_the_control_revision_and_purge_record_together() {
    let env = setup();
    let g = env.genesis();
    let lastfm = g
        .sources
        .iter()
        .find(|s| s.1 == "lastfm")
        .unwrap()
        .0
        .clone();
    env.ingest().submit_events(&[event(1, "lastfm")]).unwrap();
    assert_eq!(env.count("sync_controls"), 1);
    env.ingest().delete_source_data("lastfm").unwrap();
    assert_eq!(env.count("events"), 0);
    // Not blocked: the owner authorized its own purge.
    let status = env.db.read(outbox::status).unwrap().unwrap();
    assert!(!status.privacy_sync_blocked);
    assert_eq!(env.count("sync_controls"), 2);
    let state = env.state();
    assert_eq!(state.head_revision(), 2);
    assert_eq!(state.source_owner(&lastfm), Some((DEVICE, 1, 2)));
    // The purge record's reference resolves to exactly this purge in the chain.
    let payload: Vec<u8> = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT payload FROM sync_outbox WHERE type = 'purge'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    let body: Value = kapi_sync::canonical::parse_strict(&payload, 64 * 1024).unwrap();
    let record = Record::from_value(&json!({"type": "purge", "version": 1, "seq": 2,
        "op_id": "00000000-0000-4000-8000-0000000000aa", "source_id": lastfm,
        "owner_generation": 1, "data_epoch": 2, "body": body}))
    .unwrap();
    let Body::Purge(purge) = record.body else {
        panic!()
    };
    assert_eq!(purge.authorization.control_revision, 2);
    let auth = state
        .purge_authorization(2, &purge.authorization.change_id)
        .unwrap();
    assert_eq!(auth.purge_id, purge.purge_id);
    assert_eq!(auth.scope, purge.scope);
    assert_eq!(auth.cutoff, purge.cutoff);
    assert_eq!(auth.new_data_epoch, 2);
    // Local version, sync_group head and control agree.
    let v = env
        .db
        .read(|c| outbox::source_version(c, &lastfm))
        .unwrap()
        .unwrap();
    assert_eq!(v.data_epoch, 2);
    let head: i64 = env
        .db
        .query_row("SELECT control_revision FROM sync_group", [], |r| r.get(0))
        .unwrap();
    assert_eq!(head, 2);
}

#[test]
fn tombstone_authorize_helper_is_signed_stored_and_queryable() {
    let env = setup();
    let g = env.genesis();
    let source_id = g.sources[0].0.clone();
    let target = kapi_sync::model::Target::Event {
        dedup_key: "lastfm:k-1".into(),
    };
    let auth = env
        .db
        .transaction(|c| control::authorize_tombstone(c, &source_id, &target, now()))
        .unwrap();
    assert_eq!(auth.control_revision, 2);
    let state = env.state();
    let stored = state.tombstone_authorization(2, &auth.change_id).unwrap();
    assert_eq!(
        (stored.source_id.as_str(), &stored.target),
        (source_id.as_str(), &target)
    );
}

#[test]
fn a_non_owner_group_member_still_gets_the_privacy_block() {
    let env = setup();
    env.db
        .transaction(|c| {
            outbox::init_group(c, "g", "f", now())?;
            outbox::register_source(
                c,
                "33333333-3333-4333-8333-333333333333",
                "lastfm",
                Some(DEVICE),
                1,
                1,
            )?;
            Ok(())
        })
        .unwrap();
    env.ingest().delete_source_data("lastfm").unwrap();
    let status = env.db.read(outbox::status).unwrap().unwrap();
    assert!(status.privacy_sync_blocked);
    assert_eq!(env.count("sync_controls"), 0);
}

#[test]
fn owner_commit_is_refused_on_a_device_without_the_root() {
    let env = setup();
    let result = env
        .db
        .transaction(|c| control::owner_commit(c, vec![admit(PEER, 0x42, Role::Desktop)], now()));
    assert!(result.is_err());
}

#[test]
fn scrobble_intake_events_are_synced_like_other_music_sources() {
    let env = setup();
    env.genesis();
    let owned: Option<String> = env
        .db
        .read(|c| {
            c.one(
                "SELECT owner_device_id FROM sync_source_versions WHERE source = 'scrobble'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(
        owned.as_deref(),
        Some(DEVICE),
        "the intake is granted at genesis"
    );
    let before = env.count("sync_outbox");
    let scrobble = Event::from_value(&json!({"kind": "instant", "type": "listen",
        "source": "scrobble", "device_id": DEVICE, "dedup_key": "scrobble:k-1",
        "title": "Parça", "subtitle": "Örnek Grup", "started_at": AT,
        "meta": {"artist": "Örnek Grup", "album": null}}))
    .unwrap();
    env.ingest().submit_events(&[scrobble]).unwrap();
    assert_eq!(env.count("sync_outbox"), before + 1);
}

// ---- K48: the device ML-KEM key and migration 24 ---------------------------------------

#[test]
fn device_pq_key_is_stored_sealed_stable_and_projected() {
    let mut env = setup();
    let g = env.genesis();
    let keys = env.db.read(control::device_keys).unwrap().unwrap();
    let pk = keys.kx_pq_pk();
    // The projection and the control chain carry the same public key; the private key only
    // exists sealed in `sync_keys` (no plain 1184/2400 byte value anywhere else).
    let projected: Vec<u8> = env
        .db
        .read(|c| {
            Ok(
                c.one("SELECT kx_pq_pk FROM sync_devices", [], |r| r.get(0))?
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(projected, pk);
    assert_eq!(env.state().device(DEVICE).unwrap().kx_pq_pk, pk);
    assert_eq!(g.group_id, env.state().group_id());
    // Restart: the restored pair is the same and passes its self-test.
    env.reopen();
    let again = env.db.read(control::device_keys).unwrap().unwrap();
    assert_eq!(again.kx_pq_pk(), pk);
    let (ct, sent) = kapi_crypto::pq::mlkem_encapsulate(&pk).unwrap();
    assert!(again.kx_pq.decapsulate(&ct).unwrap().same_as(&sent));
    let names: Vec<String> = env
        .db
        .read(|c| {
            c.all(
                "SELECT name FROM sync_keys WHERE name LIKE 'device_kx_pq%'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(names.len(), 2);
}

#[test]
fn seeds_from_before_the_hybrid_capsule_get_a_pq_key_and_read_fails_clearly() {
    let env = setup();
    let first = env
        .db
        .transaction(|c| control::ensure_device_keys(c, now()))
        .unwrap();
    env.db
        .execute("DELETE FROM sync_keys WHERE name LIKE 'device_kx_pq%'", [])
        .unwrap();
    match env.db.read(control::device_keys) {
        Err(Error::Value(code)) => assert_eq!(code, control::PQ_KEY_MISSING),
        other => panic!("{:?}", other.map(|k| k.is_some())),
    }
    let upgraded = env
        .db
        .transaction(|c| control::ensure_device_keys(c, now()))
        .unwrap();
    assert_eq!(upgraded.sign_pk(), first.sign_pk());
    assert_eq!(upgraded.kx_pk(), first.kx_pk());
    assert_ne!(upgraded.kx_pq_pk(), first.kx_pq_pk());
    let read = env.db.read(control::device_keys).unwrap().unwrap();
    assert_eq!(read.kx_pq_pk(), upgraded.kx_pq_pk());
}

#[test]
fn migration_24_adds_the_pq_columns_to_a_vault_with_an_old_group_row() {
    let mut env = setup();
    env.db.set_setting("keep", "\"1\"").unwrap();
    // A v23 vault: no ML-KEM columns, one device row written by the old code.
    env.db
        .execute("DROP INDEX sync_devices_kx_pq_pk", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE sync_devices DROP COLUMN kx_pq_pk", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE sync_pair_owner DROP COLUMN kx_pq_pk", [])
        .unwrap();
    env.db
        .execute(
            "INSERT INTO sync_devices (device_id, sign_pk, kx_pk, role, status, admitted_revision) \
             VALUES ('old', zeroblob(32), x'01020304050607080910111213141516171819202122232425262728293031ff', 'desktop', 'active', 1)",
            [],
        )
        .unwrap();
    // migration 26 adds `media_cache.event_at` again
    env.db
        .execute("ALTER TABLE media_cache DROP COLUMN event_at", [])
        .unwrap();
    env.db
        .execute("DROP INDEX IF EXISTS events_media_item_time", [])
        .unwrap();
    env.db
        .execute("ALTER TABLE events DROP COLUMN media_item_id", [])
        .unwrap();
    env.db.execute("DROP TABLE webhooks", []).unwrap();
    env.db
        .execute("UPDATE schema_version SET version = 23", [])
        .unwrap();
    env.reopen();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    assert_eq!(env.db.setting("keep").unwrap().as_deref(), Some("\"1\""));
    let pq: Option<Vec<u8>> = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT kx_pq_pk FROM sync_devices WHERE device_id = 'old'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert!(pq.is_none());
    // The column is length-checked and unique.
    assert!(env
        .db
        .execute("UPDATE sync_devices SET kx_pq_pk = zeroblob(10)", [])
        .is_err());
    env.db
        .execute("UPDATE sync_devices SET kx_pq_pk = zeroblob(1184)", [])
        .unwrap();
}

#[test]
fn server_role_genesis_admits_founder_as_server_with_initial_sources_and_no_history_grant() {
    let mut env = setup();
    let g = control::create_group(&env.db, &env.vault, &env.recovery, Role::Server, now()).unwrap();
    assert_eq!(g.device_id, DEVICE);
    assert_eq!(g.sources.len(), 10);
    assert!(
        !g.sources
            .iter()
            .any(|(_, s)| s == "activitywatch" || s == "superproductivity"),
        "server genesis must not grant desktop-only sources: {:?}",
        g.sources
    );

    let state = env.state();
    assert_eq!(state.head_revision(), 1);
    assert!(state.is_active(DEVICE));
    assert_eq!(state.device_role(DEVICE), Some(Role::Server));
    assert_eq!(state.device(DEVICE).unwrap().admitted_revision, 1);
    assert!(
        state.history_grant(DEVICE).is_none(),
        "revision 1 never issues HistoryGrant (and Server devices cannot hold one)"
    );
    assert!(env
        .db
        .read(control::devices_without_history)
        .unwrap()
        .is_empty());

    let row: (String, String, i64) = env
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT role, status, admitted_revision FROM sync_devices WHERE device_id = ?",
                [DEVICE],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(row, ("server".to_owned(), "active".to_owned(), 1));

    for (source_id, source) in &g.sources {
        let v = env
            .db
            .read(|c| outbox::source_version(c, source_id))
            .unwrap()
            .unwrap();
        assert_eq!(&v.source, source);
        assert_eq!(
            (
                v.owner_device_id.as_deref(),
                v.owner_generation,
                v.data_epoch
            ),
            (Some(DEVICE), 1, 1)
        );
        assert_eq!(state.source_owner(source_id), Some((DEVICE, 1, 1)));
    }

    // Survives reopen from the persisted control chain.
    env.reopen();
    assert_eq!(env.state().device_role(DEVICE), Some(Role::Server));

    // A desktop member joins with its own AW + HistoryGrant, and a MigrationGrant targeting the
    // server founder passes control-state validation (`server_ok` requires `Role::Server`).
    env.db
        .transaction(|c| {
            control::owner_commit(
                c,
                vec![
                    admit(PEER, 0x22, Role::Desktop),
                    control::activitywatch_grant(PEER)?,
                    control::history_grant(PEER, now())?,
                ],
                now(),
            )
        })
        .unwrap();
    let after_join = env.state();
    assert_eq!(after_join.device_role(DEVICE), Some(Role::Server));
    assert_eq!(after_join.device_role(PEER), Some(Role::Desktop));
    assert!(after_join.history_grant(PEER).is_some());
    assert!(after_join.history_grant(DEVICE).is_none());

    env.db
        .transaction(|c| {
            control::owner_commit(
                c,
                vec![Change {
                    id: new_change_id().unwrap(),
                    body: ChangeBody::MigrationGrant {
                        migration_id: "00000000-0000-4000-8000-000000000099".to_owned(),
                        uploader_device_id: PEER.to_owned(),
                        server_device_id: DEVICE.to_owned(),
                        authors: vec![kapi_sync::control::MigrationAuthor {
                            device_id: PEER.to_owned(),
                            last_seq: 1,
                            last_hash: "a".repeat(64),
                        }],
                        expires_at: "2026-11-16T12:30:00.000000Z".to_owned(),
                    },
                }],
                now(),
            )
        })
        .unwrap();
    assert!(env
        .state()
        .migration_grant("00000000-0000-4000-8000-000000000099")
        .is_some());
}

#[test]
fn join_server_device_prefers_role_server_and_falls_back_to_legacy_desktop_founder() {
    use kapi_store::{sync_migration, sync_pairing};

    for (founder_role, direct_server_lookup_ok) in [(Role::Server, true), (Role::Desktop, false)] {
        let owner = setup();
        control::create_group(
            &owner.db,
            &owner.vault,
            &owner.recovery,
            founder_role,
            now(),
        )
        .unwrap();
        let joiner = setup_for(PEER);
        pair_joiner(&owner, &joiner, "Masaüstü");

        let direct = joiner
            .db
            .read(|c| sync_migration::server_device(c, None))
            .unwrap();
        assert_eq!(direct.is_ok(), direct_server_lookup_ok, "{founder_role:?}");
        if direct_server_lookup_ok {
            assert_eq!(direct.unwrap(), DEVICE);
        }
        let resolved = joiner.db.read(sync_pairing::join_server_device).unwrap();
        assert_eq!(
            resolved.as_deref(),
            Some(DEVICE),
            "join_server_device must resolve founder for {founder_role:?}"
        );
    }
}

fn pair_desktop(owner: &Env, joiner_id: &str, name: &str) -> (tempfile::TempDir, Database) {
    use kapi_store::sync_pairing;
    let dir = tempfile::tempdir().unwrap();
    let (j_vault, _) = create(&dir.path().join("data"));
    let owned_id = joiner_id.to_owned();
    let joiner = Database::open_with(
        j_vault.clone(),
        j_vault.data_dir().join("kapi.db"),
        &move || Ok(owned_id.clone()),
    )
    .unwrap();
    let invite = sync_pairing::owner_create_invite(&owner.db, now()).unwrap();
    let started = sync_pairing::join_begin(
        &joiner,
        &invite.text,
        &invite.owner_fingerprint,
        name,
        now(),
    )
    .unwrap();
    let info = sync_pairing::owner_open_request(&owner.db, &started.request, now()).unwrap();
    let offer = sync_pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now(),
    )
    .unwrap();
    let confirm = sync_pairing::join_confirm(&joiner, &offer, now()).unwrap();
    let done = sync_pairing::owner_finalize(&owner.db, &confirm, now()).unwrap();
    sync_pairing::join_finish(&joiner, &done.complete, now()).unwrap();
    (dir, joiner)
}

#[test]
fn server_role_group_skips_local_sources_in_missing_grant_checks() {
    use kapi_store::ownership::{LOCAL_ONLY_SOURCES, SOURCES};

    let env = setup();
    control::create_group(&env.db, &env.vault, &env.recovery, Role::Server, now()).unwrap();

    assert!(env
        .db
        .read(control::devices_without_activitywatch)
        .unwrap()
        .is_empty());
    assert_eq!(
        env.db
            .transaction(|c| control::owner_grant_missing_activitywatch(c, now()))
            .unwrap(),
        0
    );
    assert!(env
        .db
        .read(control::sources_without_grant)
        .unwrap()
        .is_empty());
    assert_eq!(
        env.db
            .transaction(|c| control::owner_grant_missing_sources(c, now()))
            .unwrap(),
        0
    );
    assert_eq!(env.state().head_revision(), 1);

    // A server-role group missing a cloud source still backfills that cloud source only,
    // never granting superproductivity to the server.
    let legacy_env = setup();
    let legacy_cloud: Vec<&str> = SOURCES
        .into_iter()
        .filter(|s| !LOCAL_ONLY_SOURCES.contains(s) && *s != "koito")
        .collect();
    let key = legacy_env
        .vault
        .verified_recovery_key(&legacy_env.recovery)
        .unwrap();
    legacy_env
        .db
        .transaction(|c| {
            control::create_group_for_sources(c, &key, Role::Server, now(), &legacy_cloud)
        })
        .unwrap();
    assert_eq!(
        legacy_env.db.read(control::sources_without_grant).unwrap(),
        vec!["koito"]
    );
    assert_eq!(
        legacy_env
            .db
            .transaction(|c| control::owner_grant_missing_sources(c, now()))
            .unwrap(),
        1
    );
    assert!(legacy_env
        .state()
        .sources()
        .all(|s| !LOCAL_ONLY_SOURCES.contains(&s.source.as_str())));
}

#[test]
fn server_founded_group_grants_superproductivity_to_first_joining_desktop_only() {
    use kapi_store::{ownership, sync_state};

    let owner = setup();
    control::create_group(
        &owner.db,
        &owner.vault,
        &owner.recovery,
        Role::Server,
        now(),
    )
    .unwrap();

    let (_dir1, first) = pair_desktop(&owner, PEER, "Masaüstü 1");
    let state = owner.state();
    assert_eq!(state.head_revision(), 2);
    let sp: Vec<_> = state
        .sources()
        .filter(|s| s.source == "superproductivity")
        .collect();
    assert_eq!(sp.len(), 1);
    assert_eq!(sp[0].owner_device_id, PEER);
    assert_eq!(sp[0].owner_generation, 1);
    assert_eq!(sp[0].data_epoch, 1);

    first
        .transaction(sync_state::reconcile_source_owners)
        .unwrap();
    assert!(ownership::is_local(&first, "superproductivity").unwrap());
    assert_eq!(
        ownership::ownership(&first, "superproductivity").unwrap()["owner"],
        json!(PEER)
    );
    assert!(!ownership::is_local(&first, "lastfm").unwrap());
    assert_eq!(
        ownership::ownership(&first, "lastfm").unwrap()["owner"],
        json!(DEVICE)
    );
    // Server founder still does not show up as missing AW; desktop already has AW.
    assert!(owner
        .db
        .read(control::devices_without_activitywatch)
        .unwrap()
        .is_empty());

    // A second desktop joining later does not get a duplicate SP grant; ownership stays with PEER.
    let (_dir2, second) = pair_desktop(&owner, PEER2, "Masaüstü 2");
    let state_after = owner.state();
    assert_eq!(state_after.head_revision(), 3);
    let sp_after: Vec<_> = state_after
        .sources()
        .filter(|s| s.source == "superproductivity")
        .collect();
    assert_eq!(sp_after.len(), 1);
    assert_eq!(sp_after[0].owner_device_id, PEER);
    second
        .transaction(sync_state::reconcile_source_owners)
        .unwrap();
    assert!(!ownership::is_local(&second, "superproductivity").unwrap());
    assert_eq!(
        ownership::ownership(&second, "superproductivity").unwrap()["owner"],
        json!(PEER)
    );
}

#[test]
fn desktop_founded_group_keeps_superproductivity_with_founder_on_join() {
    use kapi_store::{ownership, sync_state};

    let owner = setup();
    owner.genesis();

    let (_dir, joiner) = pair_desktop(&owner, PEER, "İkinci Masaüstü");
    let state = owner.state();
    let sp: Vec<_> = state
        .sources()
        .filter(|s| s.source == "superproductivity")
        .collect();
    assert_eq!(sp.len(), 1);
    assert_eq!(sp[0].owner_device_id, DEVICE);

    joiner
        .transaction(sync_state::reconcile_source_owners)
        .unwrap();
    assert!(!ownership::is_local(&joiner, "superproductivity").unwrap());
    assert_eq!(
        ownership::ownership(&joiner, "superproductivity").unwrap()["owner"],
        json!(DEVICE)
    );
}

#[test]
fn pairing_cancel_never_touches_a_newer_attempt() {
    use kapi_store::sync_pairing as pairing;

    let owner = setup();
    owner.genesis();
    let joiner = setup_for(PEER);

    // Owner side: cancel invite A, create invite B, stale reject of A leaves B live.
    let inv_a = pairing::owner_create_invite(&owner.db, now()).unwrap();
    pairing::owner_reject(&owner.db, &inv_a.pair_id, now()).unwrap();
    let inv_b = pairing::owner_create_invite(&owner.db, now()).unwrap();
    assert_ne!(inv_a.pair_id, inv_b.pair_id);
    assert_eq!(
        pairing::owner_reject(&owner.db, &inv_a.pair_id, now())
            .unwrap_err()
            .to_string(),
        Error::Value("PAIR_STATE".into()).to_string()
    );
    assert_eq!(
        pairing::owner_reject(&owner.db, "no-such-pair", now())
            .unwrap_err()
            .to_string(),
        Error::Value("PAIR_UNKNOWN".into()).to_string()
    );
    assert_eq!(
        owner
            .db
            .read(|c| pairing::owner_live_pair(c, now()))
            .unwrap(),
        Some((inv_b.pair_id.clone(), "open".into()))
    );

    // Joiner side: start join A, cancel A, start join B, stale cancel of A leaves B intact.
    let started_a = pairing::join_begin(
        &joiner.db,
        &inv_a.text,
        &inv_a.owner_fingerprint,
        "Dizüstü",
        now(),
    )
    .unwrap();
    assert_eq!(started_a.pair_id, inv_a.pair_id);
    pairing::join_cancel(&joiner.db, &started_a.pair_id).unwrap();
    assert_eq!(
        joiner
            .db
            .read(pairing::join_status)
            .unwrap()
            .map(|(s, _)| s),
        Some("failed".into())
    );
    assert_eq!(
        pairing::join_cancel(&joiner.db, &started_a.pair_id)
            .unwrap_err()
            .to_string(),
        Error::Value("PAIR_STATE".into()).to_string()
    );

    let started_b = pairing::join_begin(
        &joiner.db,
        &inv_b.text,
        &inv_b.owner_fingerprint,
        "Dizüstü",
        now(),
    )
    .unwrap();
    assert_eq!(started_b.pair_id, inv_b.pair_id);
    assert_eq!(
        pairing::join_cancel(&joiner.db, &started_a.pair_id)
            .unwrap_err()
            .to_string(),
        Error::Value("PAIR_UNKNOWN".into()).to_string()
    );
    assert_eq!(
        joiner.db.read(pairing::join_pending_info).unwrap(),
        Some((inv_b.pair_id.clone(), "requested".into(), 0))
    );

    // Move B to confirmed and verify explicit cancel works in confirmed state too.
    let info = pairing::owner_open_request(&owner.db, &started_b.request, now()).unwrap();
    let offer = pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started_b.sign_fingerprint,
        true,
        now(),
    )
    .unwrap();
    pairing::join_confirm(&joiner.db, &offer, now()).unwrap();
    assert_eq!(
        joiner
            .db
            .read(pairing::join_pending_info)
            .unwrap()
            .map(|(p, s, _)| (p, s)),
        Some((inv_b.pair_id.clone(), "confirmed".into()))
    );
    pairing::join_cancel(&joiner.db, &inv_b.pair_id).unwrap();
    assert_eq!(
        joiner
            .db
            .read(pairing::join_status)
            .unwrap()
            .map(|(s, _)| s),
        Some("failed".into())
    );
}
