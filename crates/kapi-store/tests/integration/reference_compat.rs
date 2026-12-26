//! Byte-level compatibility with the reference implementation.
//! The reference's answers and the vault it wrote are frozen in `tests/fixtures/reference/`
//! (see `common/reference.rs`); nothing here starts the reference.
use crate::common;
use base64::{engine::general_purpose::STANDARD, Engine};
use common::reference::{expected, fixture_copy};
use common::{bootstrap, FixedKeyring, MemoryKeyring, NEW_PASSWORD, PASSWORD, TEST_KDF};
use kapi_crypto::{
    derive_subkey, ids::IdGenerator, open_segment, parse_recovery_key, seal_segment, Key,
};
use kapi_store::{slot_aad, sorted_json, Database, Error, KdfParams, Vault, KEYFILE_NAME};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const DEVICE: &str = "fixture-ş🔒";
const SEGMENT_PLAIN: &[u8] = b"synthetic-segment\x00";

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}
fn sequence_key() -> Key {
    Key::from_slice(&(0..32).collect::<Vec<u8>>()).unwrap()
}

#[test]
fn format_vectors_match_reference() {
    let vectors = expected("vectors");
    let key = sequence_key();
    for (context, expected) in vectors["subkeys"].as_object().unwrap() {
        assert_eq!(
            hex::encode(derive_subkey(&key, context).unwrap().bytes()),
            expected.as_str().unwrap()
        );
    }
    assert_eq!(
        kapi_crypto::format_recovery_key(&key).as_str(),
        vectors["recovery"]
    );
    let salt: Vec<u8> = (0..16).collect();
    let kek = kapi_crypto::password_kek("synthetic-şifre-🔒", &salt, KdfParams::default()).unwrap();
    assert_eq!(hex::encode(kek.bytes()), vectors["kek"].as_str().unwrap());
    let slot = json!({"type":"password","kdf":{"name":"argon2id","opslimit":2,"memlimit":67108864,"salt":STANDARD.encode(&salt)}});
    // The frozen vector is the reference's v1 AAD; ours differs only in `format_version` (K38).
    let aad = slot_aad("device:ş🔒\u{7f}", &slot).unwrap();
    let v2 = String::from_utf8(aad).unwrap();
    assert!(v2.starts_with("{\"format_version\":2,"));
    let aad = v2
        .replacen("\"format_version\":2", "\"format_version\":1", 1)
        .into_bytes();
    assert_eq!(hex::encode(&aad), vectors["aad"].as_str().unwrap());
    let nonce: [u8; 24] = std::array::from_fn(|i| i as u8);
    let sealed = kapi_crypto::seal_with_nonce(&key, &nonce, b"fixture", &aad).unwrap();
    assert_eq!(hex::encode(sealed), vectors["ciphertext"].as_str().unwrap());
    assert_eq!(
        hex::encode(kapi_crypto::signing_public_key(&key)),
        vectors["public"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(kapi_crypto::sign(&key, b"fixture")),
        vectors["signature"].as_str().unwrap()
    );
    assert_eq!(
        kapi_crypto::ids::uuid7(1_800_000_000_000, 42),
        vectors["uuid"].as_str().unwrap()
    );
}

#[test]
fn json_spelling_matches_reference() {
    let values = [
        json!({"b": 1, "a": [true, null, -5, "x"]}),
        json!({"kdf": {"salt": "AAEC", "name": "argon2id"}, "tür": "ş🔒\u{7f}\u{1}\n\r\t\u{8}\u{c}\"\\/"}),
        json!({"": {}, "[]": [], "\u{10ffff}": "\u{e000}\u{ffff}", "é": 0, "z": 9_007_199_254_740_993_i64}),
    ];
    let expected = expected("json");
    for (value, pair) in values.iter().zip(expected["results"].as_array().unwrap()) {
        assert_eq!(
            sorted_json::dumps(value, ",", ":").unwrap(),
            pair[0].as_str().unwrap()
        );
        assert_eq!(
            sorted_json::dumps(value, ", ", ": ").unwrap(),
            pair[1].as_str().unwrap()
        );
    }
}

#[test]
fn recovery_parsing_matches_reference() {
    let good = kapi_crypto::format_recovery_key(&sequence_key()).to_string();
    let zwsp = good.replace('-', "\u{200b}");
    let cases = [
        good.clone(),
        good.to_lowercase(),
        good.replace('-', "\u{1c}"),
        good.replace('-', "\u{a0}"),
        zwsp.clone(),
        good.replace('0', "O"),
        good.replace('1', "l"),
        format!("{good}!"),
        good[..good.len() - 1].to_string(),
        String::new(),
        "ı".repeat(58),
    ];
    let expected = expected("recovery_parse");
    let results = expected["results"].as_array().unwrap();
    assert_eq!(cases.len(), results.len());
    let sequence_hex = hex::encode(sequence_key().bytes());
    for (case, reference) in cases.iter().zip(results) {
        let rust = parse_recovery_key(case)
            .ok()
            .map(|k| hex::encode(k.bytes()));
        if case == &zwsp {
            // Intentional divergence: the frozen reference rejects U+200B, while
            // parse_recovery_key strips zero-width format characters for copy-paste support.
            assert!(reference.is_null(), "{case:?}");
            assert_eq!(rust.as_deref(), Some(sequence_hex.as_str()), "{case:?}");
        } else {
            assert_eq!(rust.as_deref(), reference.as_str(), "{case:?}");
        }
    }
}

#[test]
fn id_sequences_match_reference_fallback() {
    let mask = ((1u128 << 74) - 1).to_string();
    let inputs = [
        (1_800_000_000_000_u64, "42".to_string()),
        (1_800_000_000_000, "42".into()),
        (1_800_000_000_001, "7".into()),
        (1_799_999_999_999, "100".into()), // clock rollback
        (1_800_000_000_001, mask.clone()),
        (1_800_000_000_001, mask), // counter overflow into the next millisecond
        (1_800_000_000_005, "0".into()),
    ];
    let expected = expected("id_sequence");
    let mut generator = IdGenerator::default();
    let rust: Vec<_> = inputs
        .iter()
        .map(|(t, r)| generator.next_at(*t, r.parse().unwrap()))
        .collect();
    assert_eq!(Value::from(rust), expected["results"]);
}

struct RustFixture {
    directory: String,
    recovery: String,
    device_kek: String,
}

fn rust_fixture(root: &Path) -> RustFixture {
    let directory = root.join("rust");
    let (vault, recovery) = Vault::create(&directory, PASSWORD, TEST_KDF).unwrap();
    let keyring = MemoryKeyring::default();
    vault.enroll_device(DEVICE, &keyring).unwrap();
    let db = Database::open(vault.clone(), directory.join("kapi.db")).unwrap();
    bootstrap(&db);
    db.set_setting("fixture", "\"yapay-ş🔒\"").unwrap();
    db.set_secret("fixture-secret", "sahte-sır-🔒").unwrap();
    db.close();
    vault.lock();
    RustFixture {
        directory: text(&directory),
        recovery: recovery.to_string(),
        device_kek: keyring.only_value(),
    }
}

#[test]
fn reference_and_rust_refuse_the_same_hostile_input() {
    let root = tempfile::tempdir().unwrap();
    let fixture = rust_fixture(root.path());
    let directory = fixture.directory.as_str();
    let vault = Vault::open(directory).unwrap();
    // Wrong password, wrong and malformed recovery keys (the reference refused all of them
    // with its UnlockError).
    assert!(matches!(
        vault.unlock("wrong-password-xyz"),
        Err(Error::Unlock)
    ));
    let wrong_recovery =
        kapi_crypto::format_recovery_key(&Key::from_slice(&[7; 32]).unwrap()).to_string();
    let truncated = format!("{}!", &fixture.recovery[..fixture.recovery.len() - 1]);
    for bad in [wrong_recovery, "not-a-key".to_string(), truncated] {
        assert!(matches!(
            vault.unlock_with_recovery(&bad, NEW_PASSWORD),
            Err(Error::Unlock)
        ));
    }
    // Device KEK spellings: the reference's decoder and Rust's accept non-canonical trailing bits, reject the rest.
    let kek = fixture.device_kek.clone();
    let (head, last) = kek[..kek.len() - 1].split_at(kek.len() - 2);
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bumped = alphabet.as_bytes()[alphabet.find(last).unwrap() ^ 1] as char;
    let variants = [
        (kek.clone(), true),
        (format!("{head}{bumped}="), true), // non-zero trailing bits
        (kek.trim_end_matches('=').to_string(), false),
        (format!("{kek}\n"), false),
        (format!("{kek}="), false),
        (kek.replace('+', "-"), !kek.contains('+')),
        (wrong_kek(), false),
    ];
    for (variant, valid) in variants {
        let rust = vault.unlock_with_device(DEVICE, &FixedKeyring(variant.clone()));
        assert_eq!(rust.is_ok(), valid, "rust {variant:?}");
        vault.lock();
    }
    // Tamper each authenticated part of the keyfile; every variant is refused.
    let path = Path::new(directory).join(KEYFILE_NAME);
    let original = fs::read_to_string(&path).unwrap();
    let document: Value = serde_json::from_str(&original).unwrap();
    for field in [
        "ciphertext",
        "nonce",
        "salt",
        "version",
        "limit",
        "type",
        "slot",
    ] {
        let mut changed = document.clone();
        let slot = &mut changed["slots"]["password"];
        match field {
            "ciphertext" | "nonce" => {
                let mut bytes = STANDARD.decode(slot[field].as_str().unwrap()).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                slot[field] = STANDARD.encode(bytes).into();
            }
            "salt" => slot["kdf"]["salt"] = STANDARD.encode([9u8; 16]).into(),
            "version" => changed["format_version"] = 3.into(),
            "limit" => slot["kdf"]["opslimit"] = 11.into(),
            "type" => slot["type"] = "other".into(),
            _ => {
                let moved = changed["slots"]
                    .as_object_mut()
                    .unwrap()
                    .remove("password")
                    .unwrap();
                changed["slots"]["pass"] = moved;
            }
        }
        fs::write(&path, serde_json::to_string(&changed).unwrap()).unwrap();
        assert!(
            matches!(
                vault.unlock(PASSWORD),
                Err(Error::Unlock | Error::KeyfileFormat)
            ),
            "{field}"
        );
    }
    fs::write(&path, original).unwrap();
    vault.unlock(PASSWORD).unwrap();
}

fn wrong_kek() -> String {
    STANDARD.encode([1u8; 32])
}

fn read_with_rust(vault: &Arc<Vault>, directory: &Path, segment: &[u8]) {
    let db = Database::open(vault.clone(), directory.join("kapi.db")).unwrap();
    assert_eq!(
        db.setting("fixture").unwrap().as_deref(),
        Some("\"yapay-ş🔒\"")
    );
    assert_eq!(
        db.secret("fixture-secret").unwrap().unwrap().as_str(),
        "sahte-sır-🔒"
    );
    let plain = vault
        .with_subkey("kapi-seg-v1", |k| {
            Ok(open_segment(k, segment, b"fixture-aad")?.to_vec())
        })
        .unwrap();
    assert_eq!(plain, SEGMENT_PLAIN);
    db.close();
}

#[test]
fn rust_opens_reference_vault_in_every_mode() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("reference");
    // A vault the reference created (production Argon2id cost: 2 passes, 64 MiB), frozen with
    // its recovery key, device KEK and one sealed segment.
    fixture_copy("vault", &directory);
    let created = expected("vault_create");
    let recovery = created["recovery"].as_str().unwrap().to_owned();
    let device_kek = created["device_kek"].as_str().unwrap().to_owned();
    let segment = hex::decode(created["segment"].as_str().unwrap()).unwrap();
    let vault = Vault::open(&directory).unwrap();
    assert_eq!(vault.keyring_service().len(), "kapi:".len() + 64);
    assert_eq!(vault.enrolled_devices().unwrap(), [DEVICE]);
    vault.unlock(PASSWORD).unwrap();
    read_with_rust(&vault, &directory, &segment);
    vault.lock();
    vault
        .unlock_with_device(DEVICE, &FixedKeyring(device_kek))
        .unwrap();
    read_with_rust(&vault, &directory, &segment);
    vault.lock();
    // Recovery in Rust rewrites the password slot.
    vault.unlock_with_recovery(&recovery, NEW_PASSWORD).unwrap();
    read_with_rust(&vault, &directory, &segment);
    vault.lock();
    vault.unlock(NEW_PASSWORD).unwrap();
    vault.lock();
    // Rust password change.
    vault.unlock(NEW_PASSWORD).unwrap();
    vault.change_password(NEW_PASSWORD, PASSWORD).unwrap();
    vault.lock();
    vault.unlock(PASSWORD).unwrap();
    read_with_rust(&vault, &directory, &segment);
    vault.lock();
    assert!(matches!(vault.unlock(NEW_PASSWORD), Err(Error::Unlock)));
    // Rewritten by Rust, still canonical the reference JSON (json.dumps(sort_keys=True)).
    let written = fs::read_to_string(directory.join(KEYFILE_NAME)).unwrap();
    let parsed: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(sorted_json::dumps(&parsed, ", ", ": ").unwrap(), written);
}

// ---------------------------------------------------------------------------
// Corrupt input and lock behaviour: both implementations must land in the same
// public error class (the reference UnlockError/LockedError/ValueError/CryptoError <->
// Rust Error::Unlock/Locked/Invalid/Authentication). Synthetic fixtures only.
// ---------------------------------------------------------------------------

fn reference_error_name(error: &Error) -> &'static str {
    match error {
        Error::Locked => "LockedError",
        Error::Unlock => "UnlockError",
        _ => "Invalid",
    }
}
fn rust_class<T>(result: Result<T, Error>) -> Value {
    result
        .err()
        .map_or(Value::Null, |e| reference_error_name(&e).into())
}
fn crypto_class(error: &kapi_crypto::Error) -> &'static str {
    match error {
        kapi_crypto::Error::Authentication => "Authentication",
        _ => "Invalid",
    }
}

#[test]
fn aead_error_classes_match_reference() {
    let key = sequence_key();
    let nonce: Vec<u8> = (0..24).collect();
    let aad = b"fixture-aad".to_vec();
    let sealed =
        kapi_crypto::seal_with_nonce(&key, nonce[..].try_into().unwrap(), b"fixture", &aad)
            .unwrap();
    let mut tag = sealed.clone();
    *tag.last_mut().unwrap() ^= 1;
    let mut body = sealed.clone();
    body[0] ^= 1;
    let mut flipped_nonce = nonce.clone();
    flipped_nonce[0] ^= 1;
    let cases: Vec<AeadCase> = vec![
        ("valid", nonce.clone(), sealed.clone(), aad.clone()),
        ("tag bit", nonce.clone(), tag, aad.clone()),
        ("body bit", nonce.clone(), body, aad.clone()),
        ("nonce bit", flipped_nonce, sealed.clone(), aad.clone()),
        (
            "wrong aad",
            nonce.clone(),
            sealed.clone(),
            b"other".to_vec(),
        ),
        ("empty aad", nonce.clone(), sealed.clone(), vec![]),
        (
            "nonce 23",
            nonce[..23].to_vec(),
            sealed.clone(),
            aad.clone(),
        ),
        (
            "nonce 25",
            [&nonce[..], &[0]].concat(),
            sealed.clone(),
            aad.clone(),
        ),
        ("nonce empty", vec![], sealed.clone(), aad.clone()),
        (
            "ciphertext minus one",
            nonce.clone(),
            sealed[..sealed.len() - 1].to_vec(),
            aad.clone(),
        ),
        (
            "ciphertext plus one",
            nonce.clone(),
            [&sealed[..], &[0]].concat(),
            aad.clone(),
        ),
        (
            "ciphertext 16 bytes",
            nonce.clone(),
            sealed[..16].to_vec(),
            aad.clone(),
        ),
        (
            "ciphertext 15 bytes",
            nonce.clone(),
            sealed[..15].to_vec(),
            aad.clone(),
        ),
        ("ciphertext empty", nonce.clone(), vec![], aad.clone()),
    ];
    let frozen = expected("aead_open");
    assert_eq!(frozen.as_array().unwrap().len(), cases.len());
    for ((label, nonce, ciphertext, aad), reference) in
        cases.into_iter().zip(frozen.as_array().unwrap())
    {
        let rust = kapi_crypto::unseal(&key, &nonce, &ciphertext, &aad);
        match &rust {
            Ok(plain) => {
                assert_eq!(reference["error"], Value::Null, "{label}");
                assert_eq!(reference["plain"], hex::encode(&**plain), "{label}");
            }
            Err(error) => assert_eq!(reference["error"], crypto_class(error), "{label}"),
        }
        assert_eq!(rust.is_ok(), label == "valid", "{label}");
    }
}

#[test]
fn segment_error_classes_match_reference() {
    let key = sequence_key();
    let aad = b"fixture-aad".to_vec();
    let envelope = seal_segment(&key, b"fixture", &aad).unwrap();
    let changed = |index: usize| {
        let mut copy = envelope.clone();
        copy[index] ^= 1;
        copy
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("valid", envelope.clone()),
        ("header bit", changed(0)),
        ("version bit", changed(7)),
        ("nonce bit", changed(8)),
        ("tag bit", changed(envelope.len() - 1)),
        ("body bit", changed(8 + 24)),
        ("empty", vec![]),
        ("header only", envelope[..8].to_vec()),
        ("header and nonce", envelope[..32].to_vec()),
        (
            "one byte short of minimum",
            envelope[..8 + 24 + 15].to_vec(),
        ),
        ("tag only", envelope[..8 + 24 + 16].to_vec()),
        ("truncated by one", envelope[..envelope.len() - 1].to_vec()),
        ("extended", [&envelope[..], &[0]].concat()),
    ];
    let frozen = expected("segment_open");
    let cases_len = cases.len();
    assert_eq!(frozen.as_array().unwrap().len(), cases_len + 1);
    for ((label, data), reference) in cases.into_iter().zip(frozen.as_array().unwrap()) {
        let rust = open_segment(&key, &data, &aad);
        match &rust {
            Ok(plain) => assert_eq!(reference["plain"], hex::encode(&**plain), "{label}"),
            Err(error) => assert_eq!(reference["error"], crypto_class(error), "{label}"),
        }
        assert_eq!(rust.is_ok(), label == "valid", "{label}");
    }
    // The header is authenticated as AAD, not only checked: a different caller AAD fails.
    assert_eq!(frozen[cases_len]["error"], "Authentication");
    assert!(matches!(
        open_segment(&key, &envelope, b"other"),
        Err(kapi_crypto::Error::Authentication)
    ));
}

type AeadCase<'a> = (&'a str, Vec<u8>, Vec<u8>, Vec<u8>);
type Variant = (String, Vec<u8>, Target);
type Edit<'a> = (&'a str, Box<dyn Fn(&mut Value)>);

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Password,
    Recovery,
    Both,
}

/// Corrupt keyfile bytes of every kind; each must end in the same generic refusal.
fn keyfile_variants(document: &Value) -> Vec<Variant> {
    let mut variants: Vec<Variant> = Vec::new();
    let raw = |label: &str, bytes: &[u8]| (label.to_owned(), bytes.to_vec(), Target::Both);
    variants.extend([
        raw("empty file", b""),
        raw("not json", b"not json"),
        raw(
            "truncated json",
            &serde_json::to_vec(document).unwrap()[..40],
        ),
        raw("oversized", &vec![b' '; 70_000]),
        raw("json null", b"null"),
        raw("json array", b"[]"),
        raw("empty object", b"{}"),
        raw("no slots", br#"{"format_version":1}"#),
        raw("slots list", br#"{"format_version":1,"slots":[]}"#),
        raw("slots null", br#"{"format_version":1,"slots":null}"#),
        raw("version string", br#"{"format_version":"1","slots":{}}"#),
        raw("version true", br#"{"format_version":true,"slots":{}}"#),
        raw("version float", br#"{"format_version":1.0,"slots":{}}"#),
        raw("version zero", br#"{"format_version":0,"slots":{}}"#),
        raw("no password slot", br#"{"format_version":1,"slots":{}}"#),
        raw("invalid utf-8", b"\xff\xfe{"),
    ]);
    let slot_edits: Vec<Edit> = vec![
        ("slot null", Box::new(|s| *s = Value::Null)),
        ("slot string", Box::new(|s| *s = "x".into())),
        ("slot list", Box::new(|s| *s = json!([]))),
        ("slot empty", Box::new(|s| *s = json!({}))),
        (
            "nonce missing",
            Box::new(|s| drop(s.as_object_mut().unwrap().remove("nonce"))),
        ),
        ("nonce null", Box::new(|s| s["nonce"] = Value::Null)),
        ("nonce number", Box::new(|s| s["nonce"] = 5.into())),
        ("nonce empty", Box::new(|s| s["nonce"] = "".into())),
        ("nonce not base64", Box::new(|s| s["nonce"] = "!!!!".into())),
        (
            "nonce 23 bytes unpadded",
            Box::new(|s| {
                s["nonce"] = STANDARD.encode([3u8; 23]).trim_end_matches('=').into();
            }),
        ),
        (
            "nonce 23 bytes",
            Box::new(|s| s["nonce"] = STANDARD.encode([3u8; 23]).into()),
        ),
        (
            "nonce 25 bytes",
            Box::new(|s| s["nonce"] = STANDARD.encode([3u8; 25]).into()),
        ),
        ("nonce bit", Box::new(|s| flip(s, "nonce", 0))),
        ("nonce last bit", Box::new(|s| flip(s, "nonce", 23))),
        (
            "ciphertext missing",
            Box::new(|s| drop(s.as_object_mut().unwrap().remove("ciphertext"))),
        ),
        (
            "ciphertext number",
            Box::new(|s| s["ciphertext"] = 5.into()),
        ),
        (
            "ciphertext empty",
            Box::new(|s| s["ciphertext"] = "".into()),
        ),
        (
            "ciphertext not base64",
            Box::new(|s| s["ciphertext"] = "a b".into()),
        ),
        (
            "ciphertext 15 bytes",
            Box::new(|s| s["ciphertext"] = STANDARD.encode([1u8; 15]).into()),
        ),
        (
            "ciphertext first bit",
            Box::new(|s| flip(s, "ciphertext", 0)),
        ),
        (
            "ciphertext tag bit",
            Box::new(|s| flip(s, "ciphertext", usize::MAX)),
        ),
        (
            "ciphertext truncated",
            Box::new(|s| {
                let mut bytes = STANDARD.decode(s["ciphertext"].as_str().unwrap()).unwrap();
                bytes.pop();
                s["ciphertext"] = STANDARD.encode(bytes).into();
            }),
        ),
        (
            "ciphertext extended",
            Box::new(|s| {
                let mut bytes = STANDARD.decode(s["ciphertext"].as_str().unwrap()).unwrap();
                bytes.push(0);
                s["ciphertext"] = STANDARD.encode(bytes).into();
            }),
        ),
        (
            "extra authenticated field",
            Box::new(|s| s["extra"] = 1.into()),
        ),
        ("type changed", Box::new(|s| s["type"] = "device".into())),
    ];
    for (label, edit) in &slot_edits {
        for (slot, target) in [
            ("password", Target::Password),
            ("recovery", Target::Recovery),
        ] {
            let mut changed = document.clone();
            edit(&mut changed["slots"][slot]);
            variants.push((
                format!("{slot}: {label}"),
                serde_json::to_vec(&changed).unwrap(),
                target,
            ));
        }
    }
    let kdf_edits: Vec<Edit> = vec![
        (
            "kdf missing",
            Box::new(|s| drop(s.as_object_mut().unwrap().remove("kdf"))),
        ),
        (
            "kdf name",
            Box::new(|s| s["kdf"]["name"] = "ARGON2ID".into()),
        ),
        (
            "kdf salt missing",
            Box::new(|s| drop(s["kdf"].as_object_mut().unwrap().remove("salt"))),
        ),
        (
            "kdf salt 15 bytes",
            Box::new(|s| s["kdf"]["salt"] = STANDARD.encode([5u8; 15]).into()),
        ),
        (
            "kdf salt 17 bytes",
            Box::new(|s| s["kdf"]["salt"] = STANDARD.encode([5u8; 17]).into()),
        ),
        (
            "kdf salt unpadded",
            Box::new(|s| {
                let text = s["kdf"]["salt"]
                    .as_str()
                    .unwrap()
                    .trim_end_matches('=')
                    .to_owned();
                s["kdf"]["salt"] = text.into();
            }),
        ),
        (
            "kdf salt not base64",
            Box::new(|s| s["kdf"]["salt"] = "***".into()),
        ),
        (
            "kdf ops string",
            Box::new(|s| s["kdf"]["opslimit"] = "1".into()),
        ),
        (
            "kdf ops float",
            Box::new(|s| s["kdf"]["opslimit"] = 1.5.into()),
        ),
        (
            "kdf ops negative",
            Box::new(|s| s["kdf"]["opslimit"] = (-1).into()),
        ),
        (
            "kdf ops zero",
            Box::new(|s| s["kdf"]["opslimit"] = 0.into()),
        ),
        (
            "kdf ops huge",
            Box::new(|s| s["kdf"]["opslimit"] = 4_000_000_000u64.into()),
        ),
        (
            "kdf mem zero",
            Box::new(|s| s["kdf"]["memlimit"] = 0.into()),
        ),
        (
            "kdf mem tiny",
            Box::new(|s| s["kdf"]["memlimit"] = 1024.into()),
        ),
        (
            "kdf mem huge",
            Box::new(|s| s["kdf"]["memlimit"] = (1u64 << 40).into()),
        ),
        (
            "kdf mem null",
            Box::new(|s| s["kdf"]["memlimit"] = Value::Null),
        ),
    ];
    for (label, edit) in &kdf_edits {
        let mut changed = document.clone();
        edit(&mut changed["slots"]["password"]);
        variants.push((
            format!("password: {label}"),
            serde_json::to_vec(&changed).unwrap(),
            Target::Password,
        ));
    }
    variants
}
/// Flip one bit of a base64 field; `usize::MAX` means the last byte (the AEAD tag).
fn flip(slot: &mut Value, field: &str, index: usize) {
    let mut bytes = STANDARD.decode(slot[field].as_str().unwrap()).unwrap();
    let index = index.min(bytes.len() - 1);
    bytes[index] ^= 1;
    slot[field] = STANDARD.encode(bytes).into();
}

#[test]
fn corrupt_keyfiles_are_refused_identically() {
    let root = tempfile::tempdir().unwrap();
    let fixture = rust_fixture(root.path());
    let directory = fixture.directory.as_str();
    let vault = Vault::open(directory).unwrap();
    let path = Path::new(directory).join(KEYFILE_NAME);
    let original = fs::read(&path).unwrap();
    let document: Value = serde_json::from_slice(&original).unwrap();
    let variants = keyfile_variants(&document);
    assert!(variants.len() > 80, "matrix shrank: {}", variants.len());
    // The reference refused every one of these variants with its UnlockError.
    let wrong_recovery = format!("{}A", &fixture.recovery[..fixture.recovery.len() - 1]);
    for (label, bytes, target) in variants {
        fs::write(&path, &bytes).unwrap();
        if target != Target::Recovery {
            assert!(
                matches!(
                    vault.unlock(PASSWORD),
                    Err(Error::Unlock | Error::KeyfileFormat)
                ),
                "rust password: {label}"
            );
            assert!(vault.is_locked(), "{label}");
        }
        if target != Target::Password {
            assert!(
                matches!(
                    vault.unlock_with_recovery(&fixture.recovery, NEW_PASSWORD),
                    Err(Error::Unlock | Error::KeyfileFormat)
                ),
                "rust recovery: {label}"
            );
            assert!(vault.is_locked(), "{label}");
        }
        // A refused unlock never rewrites the corrupt file (recovery would repair it).
        assert_eq!(fs::read(&path).unwrap(), bytes, "{label}");
    }
    // A missing keyfile: Rust refuses to open (as the reference did); nothing is created.
    fs::remove_file(&path).unwrap();
    assert!(Vault::open(directory).is_err());
    // The untouched file still opens (control); a one-character change of the
    // recovery key is refused.
    fs::write(&path, &original).unwrap();
    vault.unlock(PASSWORD).unwrap();
    vault.lock();
    assert!(matches!(
        vault.unlock_with_recovery(&wrong_recovery, NEW_PASSWORD),
        Err(Error::Unlock)
    ));
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn lock_state_machine_matches_reference() {
    let root = tempfile::tempdir().unwrap();
    let fixture = rust_fixture(root.path());
    let directory_again = Path::new(&fixture.directory);
    // What the reference's lock behaviour produced for the same steps (dek_wiped is the reference's
    // in-place bytearray wipe).
    let reference = expected("lock_behavior");

    let vault = Vault::open(directory_again).unwrap();
    let mut out = serde_json::Map::new();
    out.insert("locked_initially".into(), vault.is_locked().into());
    out.insert(
        "locked_verify_password".into(),
        vault.verify_password(PASSWORD).into(),
    );
    vault.unlock(PASSWORD).unwrap();
    let db = Database::open(vault.clone(), directory_again.join("kapi.db")).unwrap();
    let wrong = "wrong-password-xyz";
    out.insert("failed_password".into(), rust_class(vault.unlock(wrong)));
    out.insert(
        "unlocked_after_failed_password".into(),
        (!vault.is_locked()).into(),
    );
    out.insert(
        "failed_recovery".into(),
        rust_class(vault.unlock_with_recovery("not-a-key", NEW_PASSWORD)),
    );
    out.insert(
        "unlocked_after_failed_recovery".into(),
        (!vault.is_locked()).into(),
    );
    out.insert(
        "failed_change".into(),
        rust_class(vault.change_password(wrong, NEW_PASSWORD)),
    );
    out.insert(
        "verify_right".into(),
        vault.verify_password(PASSWORD).into(),
    );
    out.insert("verify_wrong".into(), vault.verify_password(wrong).into());
    out.insert(
        "short_new_password".into(),
        rust_class(vault.change_password(PASSWORD, "short")),
    );
    out.insert(
        "db_readable_before_lock".into(),
        db.setting("fixture").is_ok().into(),
    );
    vault.lock();
    out.insert("locked_after_lock".into(), vault.is_locked().into());
    out.insert("db_after_lock".into(), rust_class(db.setting("fixture")));
    out.insert(
        "secret_after_lock".into(),
        rust_class(db.secret("fixture-secret")),
    );
    out.insert(
        "subkey_locked".into(),
        rust_class(vault.with_subkey("kapi-db-v1", |_| Ok(()))),
    );
    out.insert(
        "open_db_locked".into(),
        rust_class(Database::open(
            vault.clone(),
            directory_again.join("kapi.db"),
        )),
    );
    out.insert(
        "enroll_locked".into(),
        rust_class(vault.enroll_device("other", &MemoryKeyring::default())),
    );
    out.insert(
        "revoke_locked".into(),
        rust_class(vault.revoke_device(DEVICE, None)),
    );
    out.insert(
        "verify_locked".into(),
        vault.verify_password(PASSWORD).into(),
    );
    vault.lock();
    out.insert("double_lock".into(), Value::Null);
    vault
        .unlock_with_recovery(&fixture.recovery, NEW_PASSWORD)
        .unwrap();
    out.insert(
        "db_closed_after_relock".into(),
        rust_class(db.setting("fixture")),
    );
    out.insert("unlocked_again".into(), (!vault.is_locked()).into());
    vault.lock();

    // Rust's key wipe is asserted by a unit test next to the vault state; the reference's
    // in-place bytearray wipe is the equivalent contract.
    let mut reference = reference.as_object().unwrap().clone();
    assert_eq!(reference.remove("dek_wiped"), Some(true.into()));
    assert_eq!(Value::Object(out), Value::Object(reference));
}
