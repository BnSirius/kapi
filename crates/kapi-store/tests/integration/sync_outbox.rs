//! Sync outbox foundation (roadmap 5.4a): migration 12 and the transaction-aware outbox.
//! Synthetic temporary vaults only; databases are really closed and reopened where the
//! invariant is about durability.
use crate::common;
use common::create;
use kapi_model::Utc;
use kapi_store::sync_outbox::{
    self as outbox, AppendOutcome, Class, FullReason, Limits, NewRecord, OutboxError, SealedPacket,
    SourceRef, BATCH_LIMITS_V1, ZERO_HASH,
};
use kapi_store::{Database, Error, Vault};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const SOURCE: &str = "6f1c2d3e-4a5b-4c6d-8e7f-0123456789ab";
const IMPORT_TABLES: [&str; 14] = [
    "sync_peer_state",
    "sync_packet_ledger",
    "sync_operations",
    "sync_entity_versions",
    "sync_event_aliases",
    "sync_tombstones",
    "sync_purge_fences",
    "sync_snapshot_stage",
    "sync_snapshot_parts",
    "sync_snapshot_heads",
    "sync_pending",
    "sync_receipts",
    "sync_handoffs",
    "sync_handoff_parts",
];
/// Migration 14 (persistent trust).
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
const SYNC_TABLES: [&str; 5] = [
    "sync_baseline",
    "sync_packets",
    "sync_outbox",
    "sync_source_versions",
    "sync_group",
];

struct Env {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    db: Database,
}
fn setup() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = create(&dir.path().join("data"));
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    Env {
        _dir: dir,
        vault,
        db,
    }
}
fn reopen(env: &mut Env) {
    let path = env.db.path().to_path_buf();
    env.db.close();
    env.db = Database::open(env.vault.clone(), path).unwrap();
}
fn enable(db: &Database) {
    db.transaction(|c| {
        outbox::init_group(c, "group-1", "fp-1", Utc::now())?;
        outbox::register_source(c, SOURCE, "activitywatch", None, 1, 1)
    })
    .unwrap();
}
fn put<'a>(op: &'a str, payload: &'a [u8]) -> NewRecord<'a> {
    NewRecord {
        op_id: op,
        record_type: "event.put",
        version: 1,
        source: Some(SourceRef {
            source_id: SOURCE,
            owner_generation: 1,
            data_epoch: 1,
        }),
        payload,
        at: Utc::now(),
    }
}
fn tombstone<'a>(op: &'a str, payload: &'a [u8]) -> NewRecord<'a> {
    NewRecord {
        record_type: "tombstone",
        ..put(op, payload)
    }
}
fn op(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
fn append_n(db: &Database, from: u32, count: u32, payload: &[u8]) {
    db.transaction(|c| {
        for n in from..from + count {
            outbox::append(c, &put(&op(n), payload))?;
        }
        Ok(())
    })
    .unwrap();
}
fn status(db: &Database) -> outbox::Status {
    db.read(outbox::status).unwrap().unwrap()
}
fn verify(db: &Database) {
    db.read(outbox::verify).unwrap();
}
fn outbox_error<T: std::fmt::Debug>(r: Result<T, Error>) -> OutboxError {
    match r {
        Err(Error::Outbox(e)) => e,
        other => panic!("beklenen outbox hatası, bulunan {other:?}"),
    }
}
fn setting(db: &Database, key: &str) -> Option<String> {
    db.setting(key).unwrap()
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

#[test]
fn migration_12_is_additive_and_survives_reopen() {
    let mut env = setup();
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    env.db.set_setting("keep", "\"1\"").unwrap();
    let objects = user_objects(&env.db);
    // Rebuild what an existing v11 vault looks like: no sync tables, version 11.
    for table in IMPORT_TABLES
        .iter()
        .chain(SYNC_TABLES.iter())
        .chain(TRUST_TABLES.iter())
    {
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
        .execute("UPDATE schema_version SET version = 11", [])
        .unwrap();
    reopen(&mut env);
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    assert_eq!(user_objects(&env.db), objects);
    assert_eq!(setting(&env.db, "keep").as_deref(), Some("\"1\""));
    let counts: Vec<i64> = SYNC_TABLES
        .iter()
        .chain(IMPORT_TABLES.iter())
        .map(|t| {
            env.db
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        })
        .collect();
    assert_eq!(counts, [0; 19]);
    assert!(!env.db.read(outbox::is_enabled).unwrap());
    // A second reopen is a no-op.
    reopen(&mut env);
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    assert_eq!(user_objects(&env.db), objects);
}

#[test]
fn migration_13_is_additive_goes_from_12_and_survives_reopen() {
    let mut env = setup();
    enable(&env.db);
    env.db.set_setting("keep", "\"1\"").unwrap();
    let objects = user_objects(&env.db);
    let sync_before: i64 = env
        .db
        .query_row("SELECT COUNT(*) FROM sync_source_versions", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(sync_before, 1);
    // An existing v12 vault: only the importer tables are missing (their triggers and
    // indexes go with them).
    for table in IMPORT_TABLES.iter().chain(TRUST_TABLES.iter()) {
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
        .execute("UPDATE schema_version SET version = 12", [])
        .unwrap();
    reopen(&mut env);
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
    // Everything that existed before is untouched; the new tables are empty.
    assert_eq!(user_objects(&env.db), objects);
    assert_eq!(setting(&env.db, "keep").as_deref(), Some("\"1\""));
    assert!(env.db.read(outbox::is_enabled).unwrap());
    for table in IMPORT_TABLES {
        let n: i64 = env
            .db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    // The monotonic and permanent-ledger triggers exist and bite.
    env.db
        .execute(
            "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
             VALUES ('a', 5, 'h', 't')",
            [],
        )
        .unwrap();
    assert!(env
        .db
        .execute("UPDATE sync_peer_state SET applied_seq = 4", [])
        .is_err());
    env.db
        .execute(
            "INSERT INTO sync_packet_ledger VALUES ('a', 1, 5, 'x', 'applied', 't')",
            [],
        )
        .unwrap();
    assert!(env
        .db
        .execute(
            "INSERT INTO sync_packet_ledger VALUES ('a', 3, 7, 'y', 'applied', 't')",
            []
        )
        .is_err());
    assert!(env
        .db
        .execute("DELETE FROM sync_packet_ledger", [])
        .is_err());
    // Reopening a fully migrated vault changes nothing.
    reopen(&mut env);
    assert_eq!(env.db.schema_version().unwrap(), Some(34));
}

#[test]
fn group_is_a_singleton_with_unique_op_ids_and_contiguous_ranges() {
    let env = setup();
    enable(&env.db);
    let second = env.db.execute(
        "INSERT INTO sync_group (id, group_id, root_fingerprint, created_at) VALUES (2, 'g', 'f', 'x')",
        [],
    );
    assert!(second.is_err());
    assert!(env
        .db
        .transaction(|c| outbox::init_group(c, "g2", "f2", Utc::now()))
        .is_err());
    append_n(&env.db, 1, 1, b"{}");
    let again = env.db.execute(
        "INSERT INTO sync_outbox (seq, op_id, type, version, class, payload, bytes, created_at) \
         VALUES (99, ?, 'device.rename', 1, 'normal', x'7b7d', 5, 'x')",
        [op(1)],
    );
    assert!(again.is_err(), "op_id UNIQUE");
}

#[test]
fn without_a_group_append_is_a_noop() {
    let env = setup();
    let before = user_objects(&env.db);
    let outcome = env
        .db
        .transaction(|c| outbox::append(c, &put(&op(1), b"{}")))
        .unwrap();
    assert_eq!(outcome, AppendOutcome::Disabled);
    let privacy = env
        .db
        .transaction(|c| outbox::append_privacy(c, &tombstone(&op(2), b"{}"), "purge"))
        .unwrap();
    assert_eq!(privacy, AppendOutcome::Disabled);
    env.db
        .transaction(|c| outbox::ensure_capacity(c, Class::Normal, u64::MAX / 4, u64::MAX / 4))
        .unwrap();
    assert!(env.db.read(outbox::head).unwrap().is_none());
    assert!(env.db.read(outbox::status).unwrap().is_none());
    assert!(env
        .db
        .read(|c| outbox::next_batch(c, &BATCH_LIMITS_V1))
        .unwrap()
        .is_none());
    verify(&env.db);
    for table in SYNC_TABLES {
        let n: i64 = env
            .db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    assert_eq!(user_objects(&env.db), before);
}

#[test]
fn append_requires_the_callers_transaction() {
    let env = setup();
    enable(&env.db);
    let error = outbox_error(env.db.read(|c| outbox::append(c, &put(&op(1), b"{}"))));
    assert_eq!(error, OutboxError::NotInTransaction);
    assert_eq!(status(&env.db).head, 0);
}

#[test]
fn seq_is_contiguous_and_survives_reopen() {
    let mut env = setup();
    enable(&env.db);
    append_n(&env.db, 1, 5, br#"{"a":1}"#);
    env.db
        .transaction(|c| outbox::append_privacy(c, &tombstone(&op(6), b"{}"), "t"))
        .unwrap();
    let seqs: Vec<i64> = env
        .db
        .read(|c| c.all("SELECT seq FROM sync_outbox ORDER BY seq", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(seqs, [1, 2, 3, 4, 5, 6]);
    let s = status(&env.db);
    assert_eq!((s.head, s.next_seq, s.depth()), (6, 7, 6));
    assert_eq!((s.normal.records, s.reserve.records), (5, 1));
    assert!(s.depth_bytes() > 0 && s.normal.bytes > s.reserve.bytes);
    verify(&env.db);
    reopen(&mut env);
    assert_eq!(status(&env.db), s);
    verify(&env.db);
    append_n(&env.db, 7, 1, b"{}");
    assert_eq!(env.db.read(outbox::head).unwrap(), Some(7));
}

#[test]
fn caller_rollback_rolls_back_row_seq_and_counters() {
    let mut env = setup();
    enable(&env.db);
    append_n(&env.db, 1, 2, b"{}");
    let before = status(&env.db);
    let failed: Result<(), Error> = env.db.transaction(|c| {
        c.execute(
            "INSERT INTO settings (key, value_json) VALUES ('data', '1')",
            [],
        )?;
        outbox::append(c, &put(&op(3), b"{}"))?;
        outbox::append(c, &put(&op(4), b"{}"))?;
        Err(Error::Invalid)
    });
    assert!(failed.is_err());
    assert_eq!(status(&env.db), before);
    assert_eq!(setting(&env.db, "data"), None);
    verify(&env.db);
    // The numbers come back: the next append gets seq 3 and the same op_id is reusable.
    let outcome = env
        .db
        .transaction(|c| outbox::append(c, &put(&op(3), b"{}")))
        .unwrap();
    assert_eq!(outcome, AppendOutcome::Appended { seq: 3 });
    reopen(&mut env);
    assert_eq!(status(&env.db).head, 3);
    verify(&env.db);
}

#[test]
fn op_id_retry_is_replayed_and_changed_content_conflicts() {
    let env = setup();
    enable(&env.db);
    let first = env
        .db
        .transaction(|c| outbox::append(c, &put(&op(1), br#"{"a":1}"#)))
        .unwrap();
    assert_eq!(first, AppendOutcome::Appended { seq: 1 });
    let retry = env
        .db
        .transaction(|c| outbox::append(c, &put(&op(1), br#"{"a":1}"#)))
        .unwrap();
    assert_eq!(retry, AppendOutcome::Replayed { seq: 1 });
    let conflict = outbox_error(
        env.db
            .transaction(|c| outbox::append(c, &put(&op(1), br#"{"a":2}"#))),
    );
    assert_eq!(conflict, OutboxError::OpConflict);
    assert_eq!(status(&env.db).head, 1);
    let new = outbox::new_op_id().unwrap();
    assert!(outbox::is_uuid_v4(&new));
}

#[test]
fn input_validation_is_explicit() {
    let env = setup();
    enable(&env.db);
    let id = op(1);
    let bad_source = NewRecord {
        source: Some(SourceRef {
            source_id: SOURCE,
            owner_generation: 2,
            data_epoch: 1,
        }),
        ..put(&id, b"{}")
    };
    assert_eq!(
        outbox_error(env.db.transaction(|c| outbox::append(c, &bad_source))),
        OutboxError::SourceMismatch
    );
    let unknown = NewRecord {
        record_type: "nope",
        ..put(&id, b"{}")
    };
    assert!(matches!(
        outbox_error(env.db.transaction(|c| outbox::append(c, &unknown))),
        OutboxError::Invalid(_)
    ));
    let huge = vec![b'x'; 70_000];
    let mut body = b"{\"x\":\"".to_vec();
    body.extend(&huge);
    body.extend(b"\"}");
    assert!(matches!(
        outbox_error(
            env.db
                .transaction(|c| outbox::append(c, &put(&op(1), &body)))
        ),
        OutboxError::Invalid(_)
    ));
    assert_eq!(status(&env.db).head, 0);
}

fn small_limits() -> Limits {
    Limits {
        normal_records: 3,
        normal_bytes: 1 << 20,
        reserve_records: 2,
        reserve_bytes: 1 << 20,
        archive_bytes: 1 << 30,
    }
}

#[test]
fn full_rolls_back_the_mutation_and_cursor_together() {
    let mut env = setup();
    enable(&env.db);
    let limits = small_limits();
    env.db
        .transaction(|c| {
            for n in 1..=3 {
                outbox::append_with(c, &put(&op(n), b"{}"), &limits)?;
            }
            Ok(())
        })
        .unwrap();
    let before = status(&env.db);
    let failed = env.db.transaction(|c| {
        c.execute(
            "INSERT INTO settings (key, value_json) VALUES ('events', '42')",
            [],
        )?;
        c.execute(
            "INSERT INTO settings (key, value_json) VALUES ('cursor', '99')",
            [],
        )?;
        outbox::append_with(c, &put(&op(4), b"{}"), &limits)
    });
    assert_eq!(
        outbox_error(failed),
        OutboxError::Full {
            class: Class::Normal,
            reason: FullReason::Records
        }
    );
    assert_eq!(setting(&env.db, "events"), None);
    assert_eq!(setting(&env.db, "cursor"), None);
    assert_eq!(status(&env.db), before);
    reopen(&mut env);
    assert_eq!(status(&env.db), before);
    assert_eq!(setting(&env.db, "events"), None);
    verify(&env.db);
    // Nothing was dropped silently: exactly the three queued records.
    let n: i64 = env
        .db
        .query_row("SELECT COUNT(*) FROM sync_outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 3);
    // A byte budget is a separate FULL reason.
    let bytes = Limits {
        normal_records: 100,
        normal_bytes: 10,
        ..limits
    };
    let e = outbox_error(
        env.db
            .transaction(|c| outbox::ensure_capacity_with(c, Class::Normal, 1, 11, &bytes)),
    );
    assert_eq!(
        e,
        OutboxError::Full {
            class: Class::Normal,
            reason: FullReason::Bytes
        }
    );
}

#[test]
fn reserve_class_appends_when_normal_is_full() {
    let env = setup();
    enable(&env.db);
    let limits = small_limits();
    env.db
        .transaction(|c| {
            for n in 1..=3 {
                outbox::append_with(c, &put(&op(n), b"{}"), &limits)?;
            }
            Ok(())
        })
        .unwrap();
    assert!(env
        .db
        .transaction(|c| outbox::append_with(c, &put(&op(4), b"{}"), &limits))
        .is_err());
    let outcome = env
        .db
        .transaction(|c| outbox::append_with(c, &tombstone(&op(5), b"{}"), &limits))
        .unwrap();
    assert_eq!(outcome, AppendOutcome::Appended { seq: 4 });
    let s = status(&env.db);
    assert_eq!((s.normal.records, s.reserve.records), (3, 1));
    verify(&env.db);
}

#[test]
fn k6b_the_leave_record_is_sourceless_reserve_and_fits_a_full_queue() {
    let env = setup();
    enable(&env.db);
    let limits = small_limits();
    env.db
        .transaction(|c| {
            for n in 1..=3 {
                outbox::append_with(c, &put(&op(n), b"{}"), &limits)?;
            }
            Ok(())
        })
        .unwrap();
    // The ordinary queue is full, yet a device with a full queue can still announce its leave.
    let leave_op = op(9);
    let leave = NewRecord {
        op_id: &leave_op,
        record_type: "device.leave",
        version: 1,
        source: None,
        payload: b"{}",
        at: Utc::now(),
    };
    assert_eq!(outbox::class_of("device.leave"), Some(Class::Reserve));
    let outcome = env
        .db
        .transaction(|c| outbox::append_with(c, &leave, &limits))
        .unwrap();
    assert_eq!(outcome, AppendOutcome::Appended { seq: 4 });
    // A source scope on it is a contract violation (it is sourceless like `device.rename`).
    let scoped_op = op(10);
    let scoped = NewRecord {
        record_type: "device.leave",
        ..put(&scoped_op, b"{}")
    };
    assert!(env
        .db
        .transaction(|c| outbox::append_with(c, &scoped, &limits))
        .is_err());
    verify(&env.db);
}

#[test]
fn privacy_append_never_fails_for_capacity_and_blocks_normal_export() {
    let mut env = setup();
    enable(&env.db);
    let limits = small_limits();
    let outcomes: Vec<AppendOutcome> = (1..=3)
        .map(|n| {
            env.db
                .transaction(|c| {
                    outbox::append_privacy_with(c, &tombstone(&op(n), b"{}"), "purge", &limits)
                })
                .unwrap()
        })
        .collect();
    assert_eq!(outcomes[0], AppendOutcome::Appended { seq: 1 });
    assert_eq!(outcomes[2], AppendOutcome::PrivacyBlocked);
    let s = status(&env.db);
    assert!(s.privacy_sync_blocked);
    assert_ne!(s.privacy_blocked_intent, "[]");
    assert_eq!(s.reserve.records, 2);
    // Ordinary data is refused (rolled back) while the marker stands, and it survives reopen.
    reopen(&mut env);
    assert!(status(&env.db).privacy_sync_blocked);
    assert_eq!(
        outbox_error(
            env.db
                .transaction(|c| outbox::append_with(c, &put(&op(9), b"{}"), &limits))
        ),
        OutboxError::PrivacyBlocked
    );
    verify(&env.db);
}

#[test]
fn batches_respect_record_and_byte_limits() {
    let env = setup();
    enable(&env.db);
    append_n(&env.db, 1, 1100, b"{}");
    let batch = env
        .db
        .read(|c| outbox::next_batch(c, &BATCH_LIMITS_V1))
        .unwrap()
        .unwrap();
    assert_eq!(batch.records.len(), 1024);
    assert_eq!((batch.first_seq(), batch.last_seq()), (1, 1024));
    assert!(batch.total_bytes <= outbox::MAX_BATCH_BYTES);
    // Read-only: asking again gives the same batch.
    let again = env
        .db
        .read(|c| outbox::next_batch(c, &BATCH_LIMITS_V1))
        .unwrap()
        .unwrap();
    assert_eq!(batch, again);
    // Caller limits are honoured but never exceed the hard maxima.
    let small = outbox::BatchLimits {
        max_records: 10,
        max_bytes: u64::MAX,
    };
    let ten = env
        .db
        .read(|c| outbox::next_batch(c, &small))
        .unwrap()
        .unwrap();
    assert_eq!(ten.records.len(), 10);
    let wide = outbox::BatchLimits {
        max_records: u64::MAX,
        max_bytes: u64::MAX,
    };
    let clamped = env
        .db
        .read(|c| outbox::next_batch(c, &wide))
        .unwrap()
        .unwrap();
    assert_eq!(clamped.records.len(), 1024);

    // Byte bound: ~60 KB records, at most 3 MiB per batch.
    let env = setup();
    enable(&env.db);
    let mut body = b"{\"x\":\"".to_vec();
    body.extend(std::iter::repeat_n(b'a', 60_000));
    body.extend(b"\"}");
    append_n(&env.db, 1, 100, &body);
    let batch = env
        .db
        .read(|c| outbox::next_batch(c, &BATCH_LIMITS_V1))
        .unwrap()
        .unwrap();
    assert!(batch.total_bytes <= outbox::MAX_BATCH_BYTES);
    assert!(batch.records.len() < 100 && batch.records.len() >= 40);
    assert!(batch
        .records
        .iter()
        .all(|r| r.bytes <= outbox::MAX_LINE_BYTES));
    assert_eq!(batch.records[0].payload, body);
}

fn packet_for<'a>(
    batch: &outbox::Batch,
    bytes: &'a [u8],
    hash: &'a str,
    prev: &'a str,
) -> SealedPacket<'a> {
    SealedPacket {
        first_seq: batch.first_seq(),
        last_seq: batch.last_seq(),
        hash,
        prev_hash: prev,
        header: b"{}",
        packet: bytes,
        required_receivers_json: "[]",
        batch_redact_epoch: batch.redact_epoch,
        at: Utc::now(),
    }
}

#[test]
fn seal_and_ack_keep_counters_and_survive_reopen() {
    let mut env = setup();
    enable(&env.db);
    append_n(&env.db, 1, 5, b"{}");
    let small = outbox::BatchLimits {
        max_records: 3,
        max_bytes: outbox::MAX_BATCH_BYTES,
    };
    let batch = env
        .db
        .read(|c| outbox::next_batch(c, &small))
        .unwrap()
        .unwrap();
    let packet_bytes = b"synthetic packet one".to_vec();
    let hash = hex::encode(Sha256::digest(&packet_bytes));
    // A wrong hash is refused and leaves nothing behind.
    let wrong = "1".repeat(64);
    let e = env
        .db
        .transaction(|c| outbox::seal(c, &packet_for(&batch, &packet_bytes, &wrong, ZERO_HASH)));
    assert!(matches!(outbox_error(e), OutboxError::Seal(_)));
    assert_eq!(status(&env.db).unsealed.records, 5);
    env.db
        .transaction(|c| outbox::seal(c, &packet_for(&batch, &packet_bytes, &hash, ZERO_HASH)))
        .unwrap();
    let before_reopen = status(&env.db);
    assert_eq!(before_reopen.unsealed.records, 2);
    assert_eq!(
        before_reopen.normal.records, 5,
        "sealed still counted until ack"
    );
    assert_eq!(before_reopen.archive_bytes, packet_bytes.len() as u64);
    assert_eq!(before_reopen.last_sealed_hash, hash);
    verify(&env.db);
    reopen(&mut env);
    assert_eq!(status(&env.db), before_reopen);
    verify(&env.db);
    let next = env
        .db
        .read(|c| outbox::next_batch(c, &small))
        .unwrap()
        .unwrap();
    assert_eq!((next.first_seq(), next.last_seq()), (4, 5));
    // Acks only at packet boundaries, and a replay releases nothing.
    assert!(env.db.transaction(|c| outbox::ack_through(c, 2)).is_err());
    let released = env.db.transaction(|c| outbox::ack_through(c, 3)).unwrap();
    assert_eq!(released.normal.records, 3);
    let replay = env.db.transaction(|c| outbox::ack_through(c, 3));
    assert!(replay.is_err() || replay.unwrap().normal.records == 0);
    let s = status(&env.db);
    assert_eq!((s.normal.records, s.depth(), s.head), (2, 2, 5));
    verify(&env.db);
    reopen(&mut env);
    assert_eq!(status(&env.db), s);
    verify(&env.db);
    // Sequence numbers are never reused after a release.
    append_n(&env.db, 6, 1, b"{}");
    assert_eq!(env.db.read(outbox::head).unwrap(), Some(6));
}
