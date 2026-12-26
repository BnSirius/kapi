//! Vault tests.
use crate::common;
use base64::{engine::general_purpose::STANDARD, Engine};
use common::{create, MemoryKeyring, NEW_PASSWORD, PASSWORD, TEST_KDF};
use kapi_crypto::{format_recovery_key, parse_recovery_key, Key};
use kapi_store::{Error, Vault, KEYFILE_NAME};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn subkey(vault: &Vault, context: &str) -> Result<Vec<u8>, Error> {
    vault.with_subkey(context, |key| Ok(key.bytes().to_vec()))
}
fn keyfile(directory: &Path) -> Value {
    serde_json::from_slice(&fs::read(directory.join(KEYFILE_NAME)).unwrap()).unwrap()
}
fn write_keyfile(directory: &Path, document: &Value) {
    fs::write(
        directory.join(KEYFILE_NAME),
        serde_json::to_vec(document).unwrap(),
    )
    .unwrap();
}

#[test]
fn create_unlock_lock() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    assert!(!vault.is_locked());
    assert_eq!(parse_recovery_key(&recovery).unwrap().bytes().len(), 32);
    let original = subkey(&vault, "kapi-db-v1").unwrap();
    vault.lock();
    assert!(vault.is_locked());
    let error = subkey(&vault, "kapi-db-v1").unwrap_err();
    assert!(matches!(error, Error::Locked));
    assert_eq!(error.to_string(), "kapi kilitli");
    let reopened = Vault::open(vault.data_dir()).unwrap();
    assert!(reopened.is_locked());
    reopened.unlock(PASSWORD).unwrap();
    assert_eq!(subkey(&reopened, "kapi-db-v1").unwrap(), original);
    reopened.lock();
}

#[test]
fn create_never_overwrites_keyfile() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let path = vault.data_dir().join(KEYFILE_NAME);
    let original = fs::read(&path).unwrap();
    let error = Vault::create(vault.data_dir(), NEW_PASSWORD, TEST_KDF).unwrap_err();
    assert!(matches!(error, Error::KeyfileExists));
    assert_eq!(error.to_string(), "Anahtar dosyası zaten var");
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn concurrent_create_is_no_clobber() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("race");
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || Vault::create(&path, PASSWORD, TEST_KDF).is_ok())
        })
        .collect();
    let mut results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    results.sort();
    assert_eq!(results, [false, true]);
}

#[test]
fn wrong_secrets_have_same_generic_error() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.lock();
    let wrong_recovery = format_recovery_key(&Key::from_slice(&[0; 32]).unwrap());
    let errors = [
        vault.unlock("wrong-secret"),
        vault.unlock_with_recovery(&wrong_recovery, NEW_PASSWORD),
        vault.unlock_with_recovery("broken-checksum", NEW_PASSWORD),
        vault.unlock_with_device("missing", &keyring),
    ];
    for result in errors {
        let error = result.unwrap_err();
        assert!(matches!(error, Error::Unlock));
        assert_eq!(error.to_string(), "Kasa açılamadı");
        assert!(vault.is_locked());
    }
}

#[test]
fn recovery_replaces_password_and_keeps_dek() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let original = subkey(&vault, "kapi-sec-v1").unwrap();
    vault.lock();
    vault.unlock_with_recovery(&recovery, NEW_PASSWORD).unwrap();
    assert_eq!(subkey(&vault, "kapi-sec-v1").unwrap(), original);
    vault.lock();
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
    vault.unlock(NEW_PASSWORD).unwrap();
}

#[test]
fn change_password_and_verify() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    assert!(matches!(
        vault.change_password("incorrect-old-password", NEW_PASSWORD),
        Err(Error::Unlock)
    ));
    assert!(vault.verify_password(PASSWORD));
    assert!(!vault.verify_password(NEW_PASSWORD));
    vault.change_password(PASSWORD, NEW_PASSWORD).unwrap();
    assert!(!vault.is_locked());
    assert!(vault.verify_password(NEW_PASSWORD));
    vault.lock();
    assert!(
        !vault.verify_password(NEW_PASSWORD),
        "locked vaults never verify"
    );
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
    vault.unlock(NEW_PASSWORD).unwrap();
}

#[test]
fn minimum_password_length() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let short = "şşşşşşş";
    let errors = [
        Vault::create(directory.path().join("other"), short, TEST_KDF)
            .err()
            .unwrap(),
        vault.change_password(PASSWORD, short).unwrap_err(),
        vault.unlock_with_recovery(&recovery, short).unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, Error::PasswordTooShort));
        assert_eq!(error.to_string(), "Parola en az 8 karakter olmalı");
        assert!(!format!("{error:?} {error}").contains(short));
    }
    // Eight code points, not bytes: the reference len(str).
    vault.change_password(PASSWORD, "abcdefgh").unwrap();
    vault.lock();
    vault.unlock_with_recovery(&recovery, "şşşşşşş🔑").unwrap();
    vault.lock();
    vault.unlock("şşşşşşş🔑").unwrap();
    Vault::create(directory.path().join("unicode"), "şşşşşşş🔑", TEST_KDF).unwrap();
}

#[test]
fn device_enroll_unlock_revoke() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.enroll_device("desktop", &keyring).unwrap();
    assert_eq!(keyring.len(), 1);
    assert!(!format!("{:?}", keyring.0.lock().unwrap()).contains(PASSWORD));
    let error = vault.enroll_device("desktop", &keyring).unwrap_err();
    assert!(matches!(error, Error::DeviceExists));
    assert_eq!(error.to_string(), "Cihaz zaten kayıtlı");
    assert_eq!(vault.enrolled_devices().unwrap(), ["desktop"]);
    vault.lock();
    vault.unlock_with_device("desktop", &keyring).unwrap();
    assert!(!vault.is_locked());
    vault.revoke_device("desktop", None).unwrap();
    assert_eq!(keyring.len(), 1, "no backend, no keyring cleanup");
    vault.lock();
    let error = vault.unlock_with_device("desktop", &keyring).unwrap_err();
    assert_eq!(error.to_string(), "Kasa açılamadı");
    vault.unlock(PASSWORD).unwrap();
    assert!(vault.enrolled_devices().unwrap().is_empty());
}

#[test]
fn revoke_with_backend_clears_keyring_after_commit() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.enroll_device("desktop", &keyring).unwrap();
    vault.revoke_device("desktop", Some(&keyring)).unwrap();
    assert_eq!(keyring.len(), 0);
    vault
        .revoke_device("never-existed", Some(&keyring))
        .unwrap();
}

#[test]
fn device_ids_are_validated() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    assert!(matches!(
        vault.enroll_device("", &keyring),
        Err(Error::Invalid)
    ));
    assert!(matches!(
        vault.enroll_device(&"ş".repeat(201), &keyring),
        Err(Error::Invalid)
    ));
    vault.enroll_device(&"ş".repeat(200), &keyring).unwrap();
}

#[test]
fn device_requires_unlocked_vault_and_is_scoped() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.lock();
    assert!(matches!(
        vault.enroll_device("desktop", &keyring),
        Err(Error::Locked)
    ));
    assert!(matches!(
        vault.revoke_device("desktop", None),
        Err(Error::Locked)
    ));
    vault.unlock(PASSWORD).unwrap();
    vault.enroll_device("desktop", &keyring).unwrap();
    let (other, _) = create(&directory.path().join("other"));
    other.enroll_device("desktop", &keyring).unwrap();
    assert_eq!(
        keyring.len(),
        2,
        "keyring service names are per data directory"
    );
    assert_ne!(vault.keyring_service(), other.keyring_service());
    vault.lock();
    other.lock();
    vault.unlock_with_device("desktop", &keyring).unwrap();
    other.unlock_with_device("desktop", &keyring).unwrap();
    assert_ne!(
        subkey(&vault, "kapi-db-v1").unwrap(),
        subkey(&other, "kapi-db-v1").unwrap()
    );
}

#[test]
fn keyfile_tampering_fails() {
    for field in [
        "ciphertext",
        "salt",
        "format_version",
        "kdf_limit",
        "kdf_name",
        "nonce",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let (vault, _) = create(&directory.path().join("data"));
        let mut document = keyfile(vault.data_dir());
        let slot = &mut document["slots"]["password"];
        match field {
            "ciphertext" => {
                let mut bytes = STANDARD
                    .decode(slot["ciphertext"].as_str().unwrap())
                    .unwrap();
                bytes[0] ^= 1;
                slot["ciphertext"] = STANDARD.encode(bytes).into();
            }
            "nonce" => {
                let mut bytes = STANDARD.decode(slot["nonce"].as_str().unwrap()).unwrap();
                bytes[0] ^= 1;
                slot["nonce"] = STANDARD.encode(bytes).into();
            }
            "salt" => slot["kdf"]["salt"] = STANDARD.encode([0u8; 16]).into(),
            "format_version" => document["format_version"] = 3.into(),
            "kdf_limit" => slot["kdf"]["memlimit"] = (1u64 << 50).into(),
            _ => slot["kdf"]["name"] = "scrypt".into(),
        }
        write_keyfile(vault.data_dir(), &document);
        vault.lock();
        let error = vault.unlock(PASSWORD).unwrap_err();
        if field == "format_version" {
            assert!(matches!(error, Error::KeyfileFormat));
        } else {
            assert_eq!(error.to_string(), "Kasa açılamadı", "{field}");
        }
    }
}

#[test]
fn oversized_or_malformed_keyfile_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    vault.lock();
    let path = vault.data_dir().join(KEYFILE_NAME);
    fs::write(&path, vec![b' '; 70_000]).unwrap();
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
    fs::write(&path, b"not json").unwrap();
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
}

#[test]
fn device_slot_id_is_authenticated() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.enroll_device("one", &keyring).unwrap();
    let mut document = keyfile(vault.data_dir());
    let slot = document["slots"]
        .as_object_mut()
        .unwrap()
        .remove("device:one")
        .unwrap();
    document["slots"]["device:two"] = slot;
    write_keyfile(vault.data_dir(), &document);
    keyring.set_password_for_test(vault.keyring_service(), "two", &keyring.only_value());
    vault.lock();
    assert!(matches!(
        vault.unlock_with_device("two", &keyring),
        Err(Error::Unlock)
    ));
}

#[test]
fn failed_atomic_write_preserves_keyfile() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("root bypasses directory permissions; skipped");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let path = vault.data_dir().join(KEYFILE_NAME);
    let original = fs::read(&path).unwrap();
    // No write permission: the temp file cannot be created, nothing may change.
    fs::set_permissions(vault.data_dir(), fs::Permissions::from_mode(0o500)).unwrap();
    let result = vault.change_password(PASSWORD, NEW_PASSWORD);
    fs::set_permissions(vault.data_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(result, Err(Error::Io(_))));
    assert_eq!(fs::read(&path).unwrap(), original);
    let leftovers = fs::read_dir(vault.data_dir())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".kapi-keys-"))
        .count();
    assert_eq!(leftovers, 0);
    vault.lock();
    vault.unlock(PASSWORD).unwrap();
}

#[test]
fn size_limit_cannot_publish_an_unreadable_keyfile() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    let path = vault.data_dir().join(KEYFILE_NAME);
    let mut refused = None;
    for index in 0..400 {
        let before = fs::read(&path).unwrap();
        let id = format!("{index:04}-{}", "x".repeat(190));
        if let Err(error) = vault.enroll_device(&id, &keyring) {
            assert!(matches!(error, Error::Invalid));
            assert_eq!(
                fs::read(&path).unwrap(),
                before,
                "refused write leaves the keyfile"
            );
            refused = Some(index);
            break;
        }
    }
    assert!(refused.is_some(), "the 64 KiB limit must be reached");
    assert!(fs::metadata(&path).unwrap().len() <= 65_536);
    vault.lock();
    vault.unlock(PASSWORD).unwrap();
}

#[test]
fn permissions_and_no_plaintext_keyfile() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let path = vault.data_dir().join(KEYFILE_NAME);
    assert_eq!(
        fs::metadata(vault.data_dir()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let content = fs::read_to_string(&path).unwrap();
    assert!(!content.contains(PASSWORD));
    assert!(!content.contains(recovery.as_str()));
    for context in ["kapi-db-v1", "kapi-sec-v1", "kapi-seg-v1"] {
        let key = subkey(&vault, context).unwrap();
        assert!(!content.contains(&STANDARD.encode(&key)) && !content.contains(&hex::encode(&key)));
    }
}

#[test]
fn open_and_create_edge_cases() {
    let directory = tempfile::tempdir().unwrap();
    let missing = Vault::open(directory.path().join("missing")).err().unwrap();
    assert!(matches!(missing, Error::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound));
    let target = directory.path().join("target");
    fs::create_dir(&target).unwrap();
    let link = directory.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(matches!(
        Vault::create(&link, PASSWORD, TEST_KDF),
        Err(Error::Invalid)
    ));
    assert!(!target.join(KEYFILE_NAME).exists());
}

#[test]
fn objects_never_reveal_secrets_in_debug() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let key = hex::encode(subkey(&vault, "kapi-db-v1").unwrap());
    for text in [
        format!("{vault:?}"),
        format!("{:?}", Vault::open(vault.data_dir()).unwrap()),
    ] {
        assert!(
            !text.contains(&key) && !text.contains(recovery.as_str()) && !text.contains(PASSWORD)
        );
    }
}

// ---- key file format v2 (K38): document-wide MAC, generation, anti-rollback ----------------

#[test]
fn keyfile_is_v2_with_generation_and_mac() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    let generation = |v: &Vault| keyfile(v.data_dir())["generation"].as_u64().unwrap();
    let document = keyfile(vault.data_dir());
    assert_eq!(document["format_version"], 2);
    assert!(document["mac"].as_str().is_some_and(|m| m.len() == 44));
    assert_eq!(generation(&vault), 1);
    assert_eq!(vault.generation(), 1);
    let mut last = 1;
    vault.change_password(PASSWORD, NEW_PASSWORD).unwrap();
    vault.enroll_device("desktop", &keyring).unwrap();
    vault.revoke_device("desktop", None).unwrap();
    for _ in 0..3 {
        let now = generation(&vault);
        assert!(now > last, "every write raises the generation");
        last = now;
        vault.enroll_device("again", &keyring).ok();
        vault.revoke_device("again", None).unwrap();
    }
    assert_eq!(vault.generation(), generation(&vault));
    vault.lock();
    vault.unlock(NEW_PASSWORD).unwrap();
}

#[test]
fn v1_keyfile_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let mut document = keyfile(vault.data_dir());
    document["format_version"] = 1.into();
    let object = document.as_object_mut().unwrap();
    object.remove("generation");
    object.remove("mac");
    write_keyfile(vault.data_dir(), &document);
    vault.lock();
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::KeyfileFormat)));
    assert!(matches!(
        vault.unlock_with_recovery(&recovery, NEW_PASSWORD),
        Err(Error::KeyfileFormat)
    ));
    assert!(vault.is_locked());
}

type Edit<'a> = (&'a str, Box<dyn Fn(&mut Value)>);

#[test]
fn added_removed_or_stripped_parts_break_the_mac() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, recovery) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.enroll_device("desktop", &keyring).unwrap();
    let original = keyfile(vault.data_dir());
    let edits: Vec<Edit> = vec![
        (
            "device slot deleted",
            Box::new(|d| drop(d["slots"].as_object_mut().unwrap().remove("device:desktop"))),
        ),
        (
            "recovery slot deleted",
            Box::new(|d| drop(d["slots"].as_object_mut().unwrap().remove("recovery"))),
        ),
        (
            "foreign slot added",
            Box::new(|d| d["slots"]["device:evil"] = d["slots"]["device:desktop"].clone()),
        ),
        (
            "generation raised",
            Box::new(|d| d["generation"] = 99.into()),
        ),
        (
            "mac removed",
            Box::new(|d| drop(d.as_object_mut().unwrap().remove("mac"))),
        ),
        (
            "mac flipped",
            Box::new(|d| {
                let mut bytes = STANDARD.decode(d["mac"].as_str().unwrap()).unwrap();
                bytes[0] ^= 1;
                d["mac"] = STANDARD.encode(bytes).into();
            }),
        ),
        ("extra field", Box::new(|d| d["note"] = "x".into())),
    ];
    for (label, edit) in edits {
        let mut document = original.clone();
        edit(&mut document);
        write_keyfile(vault.data_dir(), &document);
        vault.lock();
        assert!(
            matches!(vault.unlock(PASSWORD), Err(Error::Unlock)),
            "password: {label}"
        );
        assert!(
            matches!(
                vault.unlock_with_recovery(&recovery, NEW_PASSWORD),
                Err(Error::Unlock)
            ),
            "recovery: {label}"
        );
        assert!(
            matches!(
                vault.unlock_with_device("desktop", &keyring),
                Err(Error::Unlock)
            ),
            "device: {label}"
        );
        assert!(vault.is_locked(), "{label}");
    }
    write_keyfile(vault.data_dir(), &original);
    vault.unlock(PASSWORD).unwrap();
}

#[test]
fn tampered_file_is_never_re_signed_by_a_write() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let keyring = MemoryKeyring::default();
    vault.enroll_device("desktop", &keyring).unwrap();
    let mut document = keyfile(vault.data_dir());
    document["slots"]
        .as_object_mut()
        .unwrap()
        .remove("device:desktop");
    write_keyfile(vault.data_dir(), &document);
    let tampered = fs::read(vault.data_dir().join(KEYFILE_NAME)).unwrap();
    // The vault is unlocked; every write path must notice instead of signing the stripped file.
    assert!(vault.enroll_device("other", &keyring).is_err());
    assert!(vault.revoke_device("desktop", None).is_err());
    assert!(vault.enrolled_devices().is_err());
    assert!(vault.change_password(PASSWORD, NEW_PASSWORD).is_err());
    assert!(vault.begin_recovery_rotation(PASSWORD).is_err());
    assert_eq!(
        fs::read(vault.data_dir().join(KEYFILE_NAME)).unwrap(),
        tampered
    );
}

#[test]
fn old_password_slot_put_back_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let old = keyfile(vault.data_dir());
    vault.change_password(PASSWORD, NEW_PASSWORD).unwrap();
    let mut document = keyfile(vault.data_dir());
    document["slots"]["password"] = old["slots"]["password"].clone();
    write_keyfile(vault.data_dir(), &document);
    vault.lock();
    // The old slot opens with the old password, but the document MAC no longer matches.
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
    assert!(matches!(vault.unlock(NEW_PASSWORD), Err(Error::Unlock)));
    assert!(vault.is_locked());
}

#[test]
fn whole_file_rollback_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data");
    let (vault, _) = create(&path);
    let old = fs::read(path.join(KEYFILE_NAME)).unwrap();
    vault.change_password(PASSWORD, NEW_PASSWORD).unwrap();
    let db = kapi_store::Database::open(vault.clone(), path.join("kapi.db")).unwrap();
    assert_eq!(
        db.setting("keyfile_generation").unwrap().as_deref(),
        Some("2")
    );
    db.close();
    vault.lock();
    // Same handle: it has seen generation 2 and refuses the older (valid!) file.
    fs::write(path.join(KEYFILE_NAME), &old).unwrap();
    assert!(matches!(
        vault.unlock(PASSWORD),
        Err(Error::KeyfileRollback)
    ));
    assert!(vault.is_locked());
    // New process: the unlock itself cannot know, but opening the database refuses and locks.
    let fresh = Vault::open(&path).unwrap();
    fresh.unlock(PASSWORD).unwrap();
    let error = kapi_store::Database::open(fresh.clone(), path.join("kapi.db")).unwrap_err();
    assert!(matches!(error, Error::KeyfileRollback));
    assert_eq!(
        error.to_string(),
        "Anahtar dosyası eski bir sürüme döndürülmüş"
    );
    assert!(fresh.is_locked());
}

#[test]
fn database_mark_follows_every_write_while_open() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data");
    let (vault, recovery) = create(&path);
    let keyring = MemoryKeyring::default();
    let db = kapi_store::Database::open(vault.clone(), path.join("kapi.db")).unwrap();
    let mark = |db: &kapi_store::Database| -> u64 {
        db.setting("keyfile_generation")
            .unwrap()
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(mark(&db), 1);
    vault.enroll_device("desktop", &keyring).unwrap();
    assert_eq!(mark(&db), vault.generation());
    vault.revoke_device("desktop", None).unwrap();
    assert_eq!(mark(&db), vault.generation());
    vault.change_password(PASSWORD, NEW_PASSWORD).unwrap();
    assert_eq!(mark(&db), vault.generation());
    let file = keyfile(&path)["generation"].as_u64().unwrap();
    assert_eq!(mark(&db), file);
    // A recovery unlock rewrites the file and closes the databases; the mark was raised first.
    vault.unlock_with_recovery(&recovery, PASSWORD).unwrap();
    db.close();
    let reopened = kapi_store::Database::open(vault.clone(), path.join("kapi.db")).unwrap();
    assert_eq!(
        mark(&reopened),
        keyfile(&path)["generation"].as_u64().unwrap()
    );
}

#[test]
fn a_format_version_1_keyfile_is_reported_as_keyfile_format_not_as_a_wrong_password() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    vault.lock();
    let mut document = keyfile(vault.data_dir());
    document["format_version"] = serde_json::json!(1);
    write_keyfile(vault.data_dir(), &document);
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::KeyfileFormat)));
    assert!(matches!(
        vault.unlock("another-wrong-password"),
        Err(Error::KeyfileFormat)
    ));
    // Structural damage without a numeric version stays the generic failure.
    document["format_version"] = serde_json::json!("x");
    write_keyfile(vault.data_dir(), &document);
    assert!(matches!(vault.unlock(PASSWORD), Err(Error::Unlock)));
}
