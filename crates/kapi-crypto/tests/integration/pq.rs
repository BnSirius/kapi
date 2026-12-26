//! ML-KEM-768 wrapper and the hybrid capsule combiner.
use kapi_crypto::pq::{
    hybrid_capsule_key, mlkem_decapsulate, mlkem_encapsulate, validate_mlkem_pk, CombinerContext,
    MlKemKeypair, MLKEM_CT_LEN, MLKEM_DK_LEN, MLKEM_PK_LEN,
};
use kapi_crypto::Key;

#[test]
fn generate_has_the_fips_203_sizes_and_round_trips() {
    let pair = MlKemKeypair::generate().unwrap();
    assert_eq!(pair.public_key().len(), MLKEM_PK_LEN);
    assert_eq!(pair.private_bytes().len(), MLKEM_DK_LEN);
    validate_mlkem_pk(pair.public_key()).unwrap();
    let (ct, sent) = mlkem_encapsulate(pair.public_key()).unwrap();
    assert_eq!(ct.len(), MLKEM_CT_LEN);
    assert!(pair.decapsulate(&ct).unwrap().same_as(&sent));
    let again = MlKemKeypair::restore(pair.private_bytes(), pair.public_key()).unwrap();
    assert!(again.decapsulate(&ct).unwrap().same_as(&sent));
}

#[test]
fn restore_rejects_mismatched_halves_and_bad_lengths() {
    let a = MlKemKeypair::generate().unwrap();
    let b = MlKemKeypair::generate().unwrap();
    assert!(MlKemKeypair::restore(a.private_bytes(), b.public_key()).is_err());
    assert!(MlKemKeypair::restore(&a.private_bytes()[1..], a.public_key()).is_err());
    assert!(MlKemKeypair::restore(a.private_bytes(), &a.public_key()[1..]).is_err());
    assert!(validate_mlkem_pk(&[0u8; 10]).is_err());
}

#[test]
fn damaged_ciphertext_gives_an_unrelated_secret() {
    let pair = MlKemKeypair::generate().unwrap();
    let (mut ct, sent) = mlkem_encapsulate(pair.public_key()).unwrap();
    ct[7] ^= 1;
    let got = mlkem_decapsulate(pair.private_bytes(), &ct).unwrap();
    assert!(!got.same_as(&sent));
}

struct Ctx {
    ct: [u8; MLKEM_CT_LEN],
    eph: [u8; 32],
    kx: [u8; 32],
    pq: [u8; MLKEM_PK_LEN],
    header: [u8; 32],
}
fn combine(ss_m: u8, ss_x: u8, tweak: impl FnOnce(&mut Ctx)) -> String {
    let mut c = Ctx {
        ct: [0x11; MLKEM_CT_LEN],
        eph: [0x22; 32],
        kx: [0x33; 32],
        pq: [0x44; MLKEM_PK_LEN],
        header: [0x55; 32],
    };
    tweak(&mut c);
    let key = hybrid_capsule_key(
        &Key::from_slice(&[ss_m; 32]).unwrap(),
        &Key::from_slice(&[ss_x; 32]).unwrap(),
        &CombinerContext {
            mlkem_ct: &c.ct,
            eph_pk: &c.eph,
            target_kx_pk: &c.kx,
            target_pq_pk: &c.pq,
            header_hash: &c.header,
        },
    )
    .unwrap();
    hex::encode(key.bytes())
}

#[test]
fn combiner_known_answer() {
    assert_eq!(
        combine(0xAA, 0xBB, |_| {}),
        "aa3d4eef674e2bbe0e8ff72f9923a180ef3ea57731d8879a51ffb6127f166115"
    );
}

#[test]
fn combiner_binds_every_input() {
    let base = combine(0xAA, 0xBB, |_| {});
    let variants = [
        combine(0xAB, 0xBB, |_| {}),
        combine(0xAA, 0xBC, |_| {}),
        combine(0xAA, 0xBB, |c| c.ct[0] ^= 1),
        combine(0xAA, 0xBB, |c| c.eph[0] ^= 1),
        combine(0xAA, 0xBB, |c| c.kx[0] ^= 1),
        combine(0xAA, 0xBB, |c| c.pq[1183] ^= 1),
        combine(0xAA, 0xBB, |c| c.header[31] ^= 1),
        // Swapping the two secrets must differ (fixed order).
        combine(0xBB, 0xAA, |_| {}),
    ];
    for v in variants {
        assert_ne!(v, base);
    }
}
