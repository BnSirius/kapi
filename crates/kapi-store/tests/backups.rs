use kapi_store::backups::{storage_snapshot, BackupError, BackupManager, BackupPolicy};
use kapi_store::{Database, KdfParams, Vault};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

const PASSWORD: &str = "synthetic-backup-password-1";
const TEST_KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

fn open_test_vault_and_db(dir: &Path) -> (Arc<Vault>, Database) {
    let (vault, _recovery) = Vault::create(dir, PASSWORD, TEST_KDF).expect("create vault");
    let db = Database::open(Arc::clone(&vault), dir.join("kapi.db")).expect("open db");
    (vault, db)
}

fn insert_event(db: &Database, id: &str, dedup: &str, title: &str) {
    db.execute(
        "INSERT INTO events (
            id, kind, type, source, device_id, dedup_key, content_key,
            title, subtitle, started_at, duration_s, ended_at, meta_json,
            created_at, updated_at
        ) VALUES (
            ?1, 'instant', 'media.play', 'test', 'dev-1', ?2, 'ck-1',
            ?3, NULL, '2026-12-27T12:00:00Z', NULL, NULL, '{}',
            '2026-12-27T12:00:00Z', '2026-12-27T12:00:00Z'
        )",
        [id, dedup, title],
    )
    .expect("insert event");
}

#[test]
fn backup_is_encrypted_sqlcipher_with_0600_mode() {
    let tmp = tempdir().unwrap();
    let (vault, db) = open_test_vault_and_db(tmp.path());
    insert_event(&db, "evt-1", "dedup-1", "Secret Title Never Plaintext");

    let manager = BackupManager::new(tmp.path().to_path_buf());
    let entry = manager.create_backup(&db).expect("create backup");
    assert_eq!(entry.sha256.len(), 64);
    assert!(entry.size_bytes > 0);
    assert!(!entry.verified);

    let dir_mode = fs::metadata(manager.dir()).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let backup_path = manager.dir().join(format!("{}.db", entry.id));
    let file_mode = fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);

    let bytes = fs::read(&backup_path).unwrap();
    assert!(bytes.len() > 16);
    assert_ne!(
        &bytes[..16],
        b"SQLite format 3\0",
        "backup must be SQLCipher-encrypted, not plaintext SQLite"
    );
    assert!(
        !bytes
            .windows(b"Secret Title Never Plaintext".len())
            .any(|w| w == b"Secret Title Never Plaintext"),
        "backup bytes must not contain plaintext event titles"
    );

    let verified = manager
        .verify_backup(&vault, &entry.id)
        .expect("verify backup");
    assert!(verified.ok);
    assert!(verified.encrypted);
    assert_eq!(verified.integrity, "ok");
    assert_eq!(verified.events_count, 1);
    assert_eq!(verified.schema_version, db.schema_version().unwrap());
    assert_eq!(verified.sha256, entry.sha256);
    assert_eq!(verified.size_bytes, entry.size_bytes);
}

#[test]
fn verify_rejects_corrupt_unencrypted_and_traversal_ids() {
    let tmp = tempdir().unwrap();
    let (vault, db) = open_test_vault_and_db(tmp.path());
    insert_event(&db, "evt-1", "dedup-1", "Hello");

    let manager = BackupManager::new(tmp.path().to_path_buf());
    let entry = manager.create_backup(&db).expect("create backup");
    let backup_path = manager.dir().join(format!("{}.db", entry.id));

    for bad_id in ["../kapi.db", "../kapi", "a/b", "a\\b", "", ".hidden", ".."] {
        let err = manager.verify_backup(&vault, bad_id).unwrap_err();
        assert!(
            matches!(err, BackupError::InvalidId),
            "expected InvalidId for {bad_id:?}, got {err:?}"
        );
    }

    // Corrupt a byte in the encrypted backup and confirm verification fails.
    let mut bytes = fs::read(&backup_path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    fs::write(&backup_path, &bytes).unwrap();
    assert!(matches!(
        manager.verify_backup(&vault, &entry.id),
        Err(BackupError::Corrupt(_))
    ));

    // Plaintext SQLite header must be refused as Unencrypted.
    let plain_path = manager.dir().join("20261227T100000Z-plain.db");
    fs::write(&plain_path, b"SQLite format 3\0not-encrypted-data").unwrap();
    assert!(matches!(
        manager.verify_backup(&vault, "20261227T100000Z-plain"),
        Err(BackupError::Unencrypted)
    ));
}

#[test]
fn list_backups_skips_symlinks_and_unsafe_names_and_sorts_newest_first() {
    let tmp = tempdir().unwrap();
    let manager = BackupManager::new(tmp.path().to_path_buf());
    fs::create_dir_all(manager.dir()).unwrap();

    fs::write(
        manager.dir().join("20261201T000000Z-old.db"),
        b"0123456789abcdefolder",
    )
    .unwrap();
    fs::write(
        manager.dir().join("20261227T000000Z-new.db"),
        b"0123456789abcdefnewer",
    )
    .unwrap();
    fs::write(manager.dir().join(".tmp-ignored.db"), b"temp").unwrap();
    fs::write(manager.dir().join("notes.txt"), b"ignore").unwrap();
    symlink(
        manager.dir().join("20261227T000000Z-new.db"),
        manager.dir().join("20261228T000000Z-link.db"),
    )
    .unwrap();

    let listed = manager.list_backups().expect("list backups");
    let ids: Vec<&str> = listed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["20261227T000000Z-new", "20261201T000000Z-old"]);
}

#[test]
fn prune_respects_daily_weekly_monthly_and_keeps_newest() {
    let tmp = tempdir().unwrap();
    let manager = BackupManager::new(tmp.path().to_path_buf());
    fs::create_dir_all(manager.dir()).unwrap();

    let names = [
        // Two backups on the same newest day
        "20261227T180000Z-d1b",
        "20261227T060000Z-d1a",
        // Previous day (same ISO week)
        "20261226T120000Z-d2",
        // Previous week (same month)
        "20261215T120000Z-w2",
        // Earlier month
        "20261110T120000Z-m2",
        // Very old month
        "20260105T120000Z-old",
    ];
    for name in names {
        fs::write(
            manager.dir().join(format!("{name}.db")),
            b"0123456789abcdefpayload",
        )
        .unwrap();
    }

    let policy = BackupPolicy {
        keep_daily: 2,
        keep_weekly: 2,
        keep_monthly: 2,
        min_free_bytes: 0,
    };
    let report = manager.prune(&policy).expect("prune");
    assert!(report.kept.contains(&"20261227T180000Z-d1b".to_string()));
    assert!(report.kept.contains(&"20261226T120000Z-d2".to_string()));
    assert!(report.kept.contains(&"20261215T120000Z-w2".to_string()));
    assert!(report.kept.contains(&"20261110T120000Z-m2".to_string()));
    assert!(report.deleted.contains(&"20261227T060000Z-d1a".to_string()));
    assert!(report.deleted.contains(&"20260105T120000Z-old".to_string()));
    assert_eq!(report.freed_bytes, 2 * 23);

    // Even with zero buckets, the newest backup is never deleted.
    let zero_policy = BackupPolicy {
        keep_daily: 0,
        keep_weekly: 0,
        keep_monthly: 0,
        min_free_bytes: 0,
    };
    let report2 = manager.prune(&zero_policy).expect("prune zero");
    assert_eq!(report2.kept, vec!["20261227T180000Z-d1b"]);
}

#[test]
fn storage_snapshot_reports_sizes_and_counts_without_content() {
    let tmp = tempdir().unwrap();
    let (_vault, db) = open_test_vault_and_db(tmp.path());
    insert_event(&db, "evt-1", "dedup-1", "Private Title A");
    insert_event(&db, "evt-2", "dedup-2", "Private Title B");

    let manager = BackupManager::new(tmp.path().to_path_buf());
    let entry = manager.create_backup(&db).expect("create backup");

    let snap = storage_snapshot(tmp.path(), &db).expect("storage snapshot");
    assert!(snap.db_bytes > 0);
    assert_eq!(snap.backups_count, 1);
    assert_eq!(snap.backups_total_bytes, entry.size_bytes);
    assert_eq!(snap.events_count, 2);
    assert_eq!(snap.reviews_count, 0);
    assert_eq!(snap.media_items_count, 0);
    assert_eq!(snap.schema_version, db.schema_version().unwrap());

    let serialized = serde_json::to_string(&snap).unwrap();
    assert!(!serialized.contains("Private Title"));
}

#[test]
fn listing_refreshes_digest_on_same_size_replacement() {
    let tmp = tempdir().unwrap();
    let (_vault, db) = open_test_vault_and_db(tmp.path());
    let manager = BackupManager::new(tmp.path().to_path_buf());
    let entry = manager.create_backup(&db).unwrap();
    assert_eq!(
        manager.list_backups().unwrap(),
        std::slice::from_ref(&entry)
    );
    let path = manager.dir().join(format!("{}.db", entry.id));
    let replacement = manager.dir().join("new.tmp");
    fs::write(&replacement, vec![0; entry.size_bytes as usize]).unwrap();
    fs::rename(replacement, path).unwrap();
    assert_ne!(manager.list_backups().unwrap()[0].sha256, entry.sha256);
}
