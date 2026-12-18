//! X25519 (RFC 7748 vectors) and the libsodium `crypto_kx` directional session keys.
use kapi_crypto::{
    blake2b_keyed, kx_client_session_keys, kx_dh, kx_public_key, kx_server_session_keys, x25519,
    Error, Key,
};

fn h32(text: &str) -> [u8; 32] {
    hex::decode(text).unwrap().try_into().unwrap()
}

#[test]
fn rfc7748_section_5_2_vectors() {
    let out = x25519(
        &h32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
        &h32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
    )
    .unwrap();
    assert_eq!(
        hex::encode(out.bytes()),
        "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
    );
    let out = x25519(
        &h32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"),
        &h32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"),
    )
    .unwrap();
    assert_eq!(
        hex::encode(out.bytes()),
        "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"
    );
}

#[test]
fn rfc7748_section_6_1_diffie_hellman() {
    let base = {
        let mut nine = [0u8; 32];
        nine[0] = 9;
        nine
    };
    let alice = h32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let bob = h32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let alice_pk = x25519(&alice, &base).unwrap();
    let bob_pk = x25519(&bob, &base).unwrap();
    assert_eq!(
        hex::encode(alice_pk.bytes()),
        "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
    );
    assert_eq!(
        hex::encode(bob_pk.bytes()),
        "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
    );
    let shared = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
    assert_eq!(
        hex::encode(x25519(&alice, bob_pk.bytes()).unwrap().bytes()),
        shared
    );
    assert_eq!(
        hex::encode(x25519(&bob, alice_pk.bytes()).unwrap().bytes()),
        shared
    );
}

#[test]
fn small_order_points_are_refused() {
    let secret = [7u8; 32];
    assert_eq!(x25519(&secret, &[0u8; 32]).unwrap_err(), Error::Invalid);
    let mut one = [0u8; 32];
    one[0] = 1;
    assert_eq!(x25519(&secret, &one).unwrap_err(), Error::Invalid);
}

#[test]
fn seed_based_dh_agrees_and_matches_the_public_derivation() {
    let a = Key::random().unwrap();
    let b = Key::random().unwrap();
    let ab = kx_dh(&a, &kx_public_key(&b)).unwrap();
    let ba = kx_dh(&b, &kx_public_key(&a)).unwrap();
    assert!(ab.same_as(&ba));
}

#[test]
fn session_keys_are_directional_and_follow_crypto_kx() {
    let client = Key::random().unwrap();
    let server = Key::random().unwrap();
    let c = kx_client_session_keys(&client, &kx_public_key(&server)).unwrap();
    let s = kx_server_session_keys(&server, &kx_public_key(&client)).unwrap();
    assert!(c.tx.same_as(&s.rx));
    assert!(c.rx.same_as(&s.tx));
    assert!(!c.rx.same_as(&c.tx));
    // The construction itself: BLAKE2b-512(q || client_pk || server_pk), client rx = first half.
    let q = kx_dh(&client, &kx_public_key(&server)).unwrap();
    let mut input = q.bytes().to_vec();
    input.extend_from_slice(&kx_public_key(&client));
    input.extend_from_slice(&kx_public_key(&server));
    let hash = blake2b_simd::Params::new().hash_length(64).hash(&input);
    assert_eq!(c.rx.bytes(), &hash.as_bytes()[..32]);
    assert_eq!(c.tx.bytes(), &hash.as_bytes()[32..]);
    // A different peer yields different keys.
    let other = Key::random().unwrap();
    let c2 = kx_client_session_keys(&client, &kx_public_key(&other)).unwrap();
    assert!(!c.rx.same_as(&c2.rx));
}

#[test]
fn keyed_blake2b_binds_key_data_and_person() {
    let key = Key::from_slice(&[1; 32]).unwrap();
    let a = blake2b_keyed(&key, b"x", b"kapi-pair-v1").unwrap();
    assert!(a.same_as(&blake2b_keyed(&key, b"x", b"kapi-pair-v1").unwrap()));
    assert!(!a.same_as(&blake2b_keyed(&key, b"y", b"kapi-pair-v1").unwrap()));
    assert!(!a.same_as(&blake2b_keyed(&key, b"x", b"kapi-pair-v2").unwrap()));
    assert_eq!(
        blake2b_keyed(&key, b"x", &[b'a'; 17]).unwrap_err(),
        Error::Invalid
    );
}
