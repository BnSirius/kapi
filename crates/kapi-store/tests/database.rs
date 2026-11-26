//! Rust counterparts of tests/store/test_db.py (cipher profile) and test_secrets.py.
mod common;
use common::{bootstrap, create, PASSWORD, TEST_KDF};
use kapi_store::{Database, Error, Vault};
use rusqlite::types::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

const SENTINEL: &str = "synthetic-plaintext-sentinel-77bd7a67568a";

fn setup() -> (tempfile::TempDir, Arc<Vault>, Database) {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    bootstrap(&db);
    (directory, vault, db)
}
fn pragma(db: &Database, name: &str) -> String {
    db.query_row(&format!("PRAGMA {name}"), [], |row| {
        Ok(match row.get::<_, Value>(0)? {
            Value::Integer(i) => i.to_string(),
            Value::Text(t) => t,
            other => format!("{other:?}"),
        })
    })
    .unwrap()
}

#[test]
fn database_and_wal_are_encrypted() {
    let (_directory, vault, db) = setup();
    db.set_setting("test", SENTINEL).unwrap();
    db.set_secret("synthetic-token", SENTINEL).unwrap();
    let wal = format!("{}-wal", db.path().display());
    assert!(fs::metadata(&wal).unwrap().len() > 0);
    for path in [db.path().to_path_buf(), wal.into()] {
        let content = fs::read(path).unwrap();
        assert!(!content.starts_with(b"SQLite format 3"));
        assert!(!content
            .windows(SENTINEL.len())
            .any(|w| w == SENTINEL.as_bytes()));
    }
    let path = db.path().to_path_buf();
    db.close();
    assert!(!fs::read(&path)
        .unwrap()
        .windows(SENTINEL.len())
        .any(|w| w == SENTINEL.as_bytes()));
    let reopened = Database::open(vault, &path).unwrap();
    assert_eq!(reopened.setting("test").unwrap().as_deref(), Some(SENTINEL));
    assert_eq!(
        reopened
            .secret("synthetic-token")
            .unwrap()
            .unwrap()
            .as_str(),
        SENTINEL
    );
}

#[test]
fn cipher_and_sqlite_settings_match_python() {
    let (_directory, _vault, db) = setup();
    for (name, expected) in [
        ("cipher_page_size", "4096"),
        ("kdf_iter", "256000"),
        ("cipher_use_hmac", "1"),
        ("cipher_hmac_algorithm", "HMAC_SHA512"),
        ("cipher_kdf_algorithm", "PBKDF2_HMAC_SHA512"),
        ("cipher_plaintext_header_size", "0"),
        ("cipher_memory_security", "1"),
        ("foreign_keys", "1"),
        ("busy_timeout", "5000"),
        ("journal_mode", "wal"),
        ("temp_store", "2"),
        ("synchronous", "2"),
        ("secure_delete", "1"),
    ] {
        assert_eq!(pragma(&db, name), expected, "{name}");
    }
    assert!(
        pragma(&db, "cipher_version").starts_with("4."),
        "SQLCipher 4 format"
    );
}

#[test]
fn open_while_locked_creates_no_database() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    vault.lock();
    let path = vault.data_dir().join("absent.db");
    assert!(matches!(Database::open(vault, &path), Err(Error::Locked)));
    assert!(!path.exists());
}

#[test]
fn lock_closes_existing_database() {
    let (_directory, vault, db) = setup();
    vault.lock();
    assert!(matches!(db.setting("x"), Err(Error::Locked)));
    vault.unlock(PASSWORD).unwrap();
    assert!(
        matches!(db.setting("x"), Err(Error::Locked)),
        "a closed connection stays closed"
    );
    assert!(matches!(db.secret("x"), Err(Error::Locked)));
}

#[test]
fn open_with_wrong_key_fails_without_leaking_it() {
    let (directory, _vault, db) = setup();
    let path = db.path().to_path_buf();
    db.close();
    let (wrong, _) = Vault::create(directory.path().join("wrong"), PASSWORD, TEST_KDF).unwrap();
    let error = Database::open(wrong.clone(), &path).unwrap_err();
    assert!(matches!(error, Error::Database(_)));
    let key = wrong
        .with_subkey("kapi-db-v1", |k| Ok(hex::encode(k.bytes())))
        .unwrap();
    assert!(!format!("{error:?} {error}").contains(&key));
}

#[test]
fn file_permissions() {
    let (_directory, _vault, db) = setup();
    db.set_setting("a", "1").unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let path = format!("{}{suffix}", db.path().display());
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600,
            "{suffix}"
        );
    }
}

#[test]
fn symlinked_database_path_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let target = directory.path().join("target.db");
    fs::write(&target, b"").unwrap();
    let link = vault.data_dir().join("link.db");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(matches!(Database::open(vault, &link), Err(Error::Io(_))));
}

#[test]
fn secret_crud_and_bound_names() {
    let (_directory, _vault, db) = setup();
    let name = "fixture'); DROP TABLE secrets; --";
    assert!(db.secret(name).unwrap().is_none());
    assert!(!db.has_secret(name).unwrap());
    db.set_secret(name, "sahte-şifre-🔒").unwrap();
    assert!(db.has_secret(name).unwrap());
    assert_eq!(db.secret(name).unwrap().unwrap().as_str(), "sahte-şifre-🔒");
    assert_eq!(db.secret_names().unwrap(), [name]);
    let old_nonce: Vec<u8> = db
        .query_row("SELECT nonce FROM secrets WHERE name = ?", [name], |r| {
            r.get(0)
        })
        .unwrap();
    db.set_secret(name, "updated-synthetic-value").unwrap();
    assert_eq!(
        db.secret(name).unwrap().unwrap().as_str(),
        "updated-synthetic-value"
    );
    let (nonce, ciphertext, updated): (Vec<u8>, Vec<u8>, String) = db
        .query_row(
            "SELECT nonce, ciphertext, updated_at FROM secrets WHERE name = ?",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(nonce != old_nonce && nonce.len() == 24);
    assert!(!ciphertext
        .windows(23)
        .any(|w| w == b"updated-synthetic-value"));
    assert!(
        updated.ends_with("+00:00") && updated.starts_with("20"),
        "{updated}"
    );
    db.delete_secret(name).unwrap();
    db.delete_secret(name).unwrap();
    assert!(db.secret(name).unwrap().is_none());
    assert!(db.secret_names().unwrap().is_empty());
}

#[test]
fn secret_associated_data_binds_name() {
    let (_directory, _vault, db) = setup();
    db.set_secret("original", "synthetic-only").unwrap();
    db.execute(
        "UPDATE secrets SET name = ? WHERE name = ?",
        ["renamed", "original"],
    )
    .unwrap();
    assert!(matches!(
        db.secret("renamed"),
        Err(Error::Crypto(kapi_crypto::Error::Authentication))
    ));
}

#[test]
fn tampered_secret_fails() {
    let (_directory, _vault, db) = setup();
    db.set_secret("fixture", "synthetic-only").unwrap();
    let mut ciphertext: Vec<u8> = db
        .query_row("SELECT ciphertext FROM secrets", [], |r| r.get(0))
        .unwrap();
    *ciphertext.last_mut().unwrap() ^= 1;
    db.execute(
        "UPDATE secrets SET ciphertext = ? WHERE name = ?",
        rusqlite::params![ciphertext, "fixture"],
    )
    .unwrap();
    assert!(matches!(
        db.secret("fixture"),
        Err(Error::Crypto(kapi_crypto::Error::Authentication))
    ));
}

#[test]
fn secrets_never_appear_in_object_representations() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    bootstrap(&db);
    let secret = "synthetic-private-secret-7419";
    db.set_secret("fixture", secret).unwrap();
    assert_eq!(
        format!("{:?}", db.secret("fixture").unwrap().unwrap()),
        "Secret([REDACTED])"
    );
    let dek_derived = vault
        .with_subkey("kapi-sec-v1", |k| Ok(hex::encode(k.bytes())))
        .unwrap();
    for text in [format!("{db:?}"), format!("{vault:?}")] {
        for forbidden in [secret, recovery.as_str(), PASSWORD, dek_derived.as_str()] {
            assert!(!text.contains(forbidden));
        }
    }
}

#[test]
fn all_secret_operations_require_unlock() {
    let (_directory, vault, db) = setup();
    vault.lock();
    assert!(matches!(
        db.set_secret("fixture", "synthetic"),
        Err(Error::Locked)
    ));
    assert!(matches!(db.secret("fixture"), Err(Error::Locked)));
    assert!(matches!(db.delete_secret("fixture"), Err(Error::Locked)));
    assert!(matches!(db.has_secret("fixture"), Err(Error::Locked)));
    assert!(matches!(db.secret_names(), Err(Error::Locked)));
    assert!(matches!(db.setting("fixture"), Err(Error::Locked)));
}

#[test]
fn setting_upsert() {
    let (_directory, _vault, db) = setup();
    assert_eq!(db.setting("k").unwrap(), None);
    db.set_setting("k", "\"one\"").unwrap();
    db.set_setting("k", "\"two\"").unwrap();
    assert_eq!(db.setting("k").unwrap().as_deref(), Some("\"two\""));
}
