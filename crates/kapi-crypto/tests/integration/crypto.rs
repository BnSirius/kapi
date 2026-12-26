//! Rust counterparts of the reference crypto/segment tests plus golden vectors.
//! The vectors were produced once by the reference implementation (libsodium)
//! and are frozen here (and in kapi-store's `tests/fixtures/reference/expected.json`).
use kapi_crypto::{
    derive_subkey, format_recovery_key, open_segment, parse_recovery_key, password_kek, seal,
    seal_segment, seal_with_nonce, sign, signing_public_key, unseal, verify, Error, KdfParams, Key,
};

fn sequence<const N: usize>() -> [u8; N] {
    std::array::from_fn(|i| i as u8)
}
fn key() -> Key {
    Key::from_slice(&sequence::<32>()).unwrap()
}
const RECOVERY: &str = "000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFS-K3Y6-VW";

#[test]
fn subkeys_match_reference_blake2b_vectors() {
    for (context, expected) in [
        (
            "kapi-db-v1",
            "79c3a09387ca17eb848bc19ffe027424b824d80ff73cdd14c54210d42f5d7ecb",
        ),
        (
            "kapi-sec-v1",
            "ee6a77a4b0867c4cf065cdb174bf559fdaa191d83c03e15c1e582b69256e53fc",
        ),
        (
            "kapi-seg-v1",
            "5badaba385e0b438dd85b09095ae1d2ecdbc72e530b2f53f927fbd578d097c62",
        ),
        (
            "kapi-rec-v1",
            "9a418bca2c2d60a02dbab8808c639e79c65df771964ef1f2cdd6735ac50b34d4",
        ),
    ] {
        assert_eq!(
            hex::encode(derive_subkey(&key(), context).unwrap().bytes()),
            expected
        );
    }
}

#[test]
fn subkey_contexts_are_validated_and_distinct() {
    let a = derive_subkey(&key(), "kapi-db-v1").unwrap();
    let b = derive_subkey(&key(), "kapi-seg-v1").unwrap();
    assert!(!a.same_as(&b));
    for bad in ["", "a-context-over-sixteen-bytes", "bağlam"] {
        assert_eq!(derive_subkey(&key(), bad).unwrap_err(), Error::Invalid);
    }
    // Exactly sixteen ASCII bytes is the reference limit too.
    assert!(derive_subkey(&key(), "0123456789abcdef").is_ok());
    assert_eq!(Key::from_slice(b"short").unwrap_err(), Error::Invalid);
}

#[test]
fn recovery_key_golden_and_friendly_parsing() {
    assert_eq!(&*format_recovery_key(&key()), RECOVERY);
    assert!(parse_recovery_key(RECOVERY).unwrap().same_as(&key()));
    let lenient = RECOVERY
        .to_lowercase()
        .replace('-', " \n")
        .replace('0', "o")
        .replace('1', "l");
    assert!(parse_recovery_key(&lenient).unwrap().same_as(&key()));
    // The reference str.isspace also accepts U+001C..U+001F.
    assert!(parse_recovery_key(&RECOVERY.replace('-', "\u{1c}"))
        .unwrap()
        .same_as(&key()));
    let typo = format!(
        "{}{}",
        if RECOVERY.starts_with('1') { '2' } else { '1' },
        &RECOVERY[1..]
    );
    assert_eq!(parse_recovery_key(&typo).unwrap_err(), Error::Invalid);
    let bad_symbol = format!("{}!", &RECOVERY[..RECOVERY.len() - 1]);
    assert_eq!(parse_recovery_key(&bad_symbol).unwrap_err(), Error::Invalid);
    assert!(parse_recovery_key("").is_err());
    // The last symbol carries two zero padding bits: "W" (=0b11100) is canonical, "X" is not.
    assert!(parse_recovery_key(&RECOVERY.replace("VW", "VX")).is_err());
}

#[test]
fn recovery_key_roundtrip_and_groups() {
    let random = Key::random().unwrap();
    let text = format_recovery_key(&random);
    let groups: Vec<_> = text.split('-').collect();
    assert!(groups[..groups.len() - 1].iter().all(|g| g.len() == 4));
    assert_eq!(groups.last().unwrap().len(), 2);
    assert!(parse_recovery_key(&text).unwrap().same_as(&random));
}

#[test]
fn argon2id_matches_libsodium() {
    let salt = sequence::<16>();
    let kek = password_kek("synthetic-şifre-🔒", &salt, KdfParams::default()).unwrap();
    assert_eq!(
        hex::encode(kek.bytes()),
        "734f730d1ca603d536c50ca457d2932ad720902278ea6c8b4099191cc4cf666c"
    );
}

#[test]
fn kdf_defaults_and_bounds_match_reference() {
    assert_eq!(
        KdfParams::default(),
        KdfParams {
            opslimit: 2,
            memlimit: 64 * 1024 * 1024
        }
    );
    #[cfg(not(feature = "test-kdf"))]
    {
        for (opslimit, memlimit) in [
            (0, 19 * 1024 * 1024),
            (1, 19 * 1024 * 1024),
            (1, 8192),
            (2, 0),
            (2, 19 * 1024 * 1024 - 1),
            (11, 19 * 1024 * 1024),
            (2, 268_435_457),
        ] {
            assert!(
                KdfParams { opslimit, memlimit }.validate().is_err(),
                "expected reject for ops={opslimit}, mem={memlimit}"
            );
        }
        assert!(KdfParams {
            opslimit: 2,
            memlimit: 19 * 1024 * 1024
        }
        .validate()
        .is_ok());
        assert!(KdfParams {
            opslimit: 10,
            memlimit: 268_435_456
        }
        .validate()
        .is_ok());
    }
    #[cfg(feature = "test-kdf")]
    {
        for (opslimit, memlimit) in [(0, 8192), (1, 0), (1, 8191), (11, 8192), (1, 268_435_457)] {
            assert!(KdfParams { opslimit, memlimit }.validate().is_err());
        }
        assert!(KdfParams {
            opslimit: 1,
            memlimit: 8192
        }
        .validate()
        .is_ok());
        assert!(KdfParams {
            opslimit: 10,
            memlimit: 268_435_456
        }
        .validate()
        .is_ok());
    }
    assert!(password_kek("x", &[0; 15], KdfParams::default()).is_err());
}

#[test]
fn aead_matches_reference_and_rejects_tampering() {
    let (k, nonce, aad) = (key(), sequence::<24>(), b"aad".as_slice());
    let sealed = seal_with_nonce(&k, &nonce, b"fixture", aad).unwrap();
    assert_eq!(sealed.len(), 7 + 16);
    let (nonce2, sealed2) = seal(&k, b"fixture", aad).unwrap();
    assert_ne!(nonce2, nonce);
    assert_eq!(&*unseal(&k, &nonce2, &sealed2, aad).unwrap(), b"fixture");
    assert_eq!(
        unseal(&k, &nonce[..23], &sealed, aad).unwrap_err(),
        Error::Invalid
    );
    // The reference: a ciphertext shorter than the tag is malformed input, not an auth failure.
    for short in [&sealed[..0], &sealed[..15]] {
        assert_eq!(unseal(&k, &nonce, short, aad).unwrap_err(), Error::Invalid);
    }
    for bad in [
        unseal(&Key::from_slice(&[0; 32]).unwrap(), &nonce, &sealed, aad),
        unseal(&k, &nonce, &sealed, b"other"),
        unseal(&k, &nonce, &sealed[..sealed.len() - 1], aad),
        unseal(
            &k,
            &nonce,
            &[&sealed[..22], &[sealed[22] ^ 1]].concat(),
            aad,
        ), // tag
        unseal(&k, &nonce, &[&[sealed[0] ^ 1], &sealed[1..]].concat(), aad), // body
    ] {
        assert_eq!(bad.unwrap_err(), Error::Authentication);
    }
}

#[test]
fn ed25519_matches_libsodium() {
    let seed = key();
    let public = signing_public_key(&seed);
    assert_eq!(
        hex::encode(public),
        "03a107bff3ce10be1d70dd18e74bc09967e4d6309ba50d5f1ddc8664125531b8"
    );
    let signature = sign(&seed, b"fixture");
    assert_eq!(
        hex::encode(signature),
        "8624cc806c83d573438211eeaad7b1f0a8c903b5c60b0e774e8c8c1040fa9e7322ab908cbe76090ba37391ecf744c6b5c70d5da0d1058ca558d4b75d90ea0f00"
    );
    verify(&public, b"fixture", &signature).unwrap();
    assert_eq!(
        verify(&public, b"other", &signature).unwrap_err(),
        Error::Authentication
    );
}

#[test]
fn segment_roundtrip_and_authentication() {
    let k = derive_subkey(&key(), "kapi-seg-v1").unwrap();
    let aad = b"fixture-device/2026-11.jsonl";
    for plaintext in [
        &b""[..],
        b"{\"synthetic\":true}\n",
        &(0..=255u8).collect::<Vec<_>>().repeat(100),
    ] {
        let envelope = seal_segment(&k, plaintext, aad).unwrap();
        assert!(envelope.starts_with(b"KAPISEG\x01"));
        assert_eq!(&*open_segment(&k, &envelope, aad).unwrap(), plaintext);
        assert_ne!(seal_segment(&k, plaintext, aad).unwrap(), envelope);
    }
    let envelope = seal_segment(&key(), b"synthetic-only", b"fixture-aad").unwrap();
    let last = envelope.len() - 1;
    let mut flipped = envelope.clone();
    flipped[last] ^= 1;
    let mut version = envelope.clone();
    version[7] = 2;
    for (key_used, data, aad_used) in [
        (key(), flipped, b"fixture-aad".as_slice()),
        (key(), version, b"fixture-aad".as_slice()),
        (key(), envelope.clone(), b"fixture-aadwrong".as_slice()),
        (
            Key::from_slice(&[0; 32]).unwrap(),
            envelope.clone(),
            b"fixture-aad".as_slice(),
        ),
        (key(), envelope[..20].to_vec(), b"fixture-aad".as_slice()),
        (key(), envelope[..47].to_vec(), b"fixture-aad".as_slice()),
    ] {
        assert!(open_segment(&key_used, &data, aad_used).is_err());
    }
}

#[test]
fn keys_never_appear_in_debug_output() {
    let secret = key();
    let rendered = format!("{secret:?}");
    assert_eq!(rendered, "Key([REDACTED])");
    assert!(!rendered.contains(&hex::encode(secret.bytes())));
    let recovery = format_recovery_key(&secret);
    assert_eq!(format!("{recovery:?}"), "Secret([REDACTED])");
    let (nonce, ciphertext) = seal(&secret, secret.bytes(), b"fixture").unwrap();
    let plaintext = unseal(&secret, &nonce, &ciphertext, b"fixture").unwrap();
    assert_eq!(format!("{plaintext:?}"), "Secret([REDACTED])");
}

#[test]
fn s10_weak_signing_keys_are_rejected_and_verification_is_strict() {
    // The identity point is a small-order key: with R = identity and S = 0 the signature
    // "verifies" for every message under the non-strict equation.
    let mut weak = [0u8; 32];
    weak[0] = 1;
    let mut forged = [0u8; 64];
    forged[0] = 1;
    assert!(verify(&weak, b"any message", &forged).is_err());
    assert_eq!(kapi_crypto::validate_sign_pk(&weak), Err(Error::Invalid));
    assert_eq!(
        kapi_crypto::validate_sign_pk(&[0u8; 32]),
        Err(Error::Invalid)
    );
    assert!(kapi_crypto::validate_sign_pk(&signing_public_key(&key())).is_ok());
}

#[test]
fn s09_secret_bytes_are_redacted_in_debug() {
    let secret = kapi_crypto::SecretBytes::new([0x5a; 32]);
    let text = format!("{secret:?}");
    assert!(text.contains("REDACTED") && !text.contains("5a") && !text.contains("90"));
    assert_eq!(secret, kapi_crypto::SecretBytes::new([0x5a; 32]));
    assert_ne!(secret, kapi_crypto::SecretBytes::new([0x5b; 32]));
}
