use super::*;
use crate::control::{Device, Role, Status};
use kapi_crypto::pq::MlKemKeypair;
use kapi_crypto::{kx_public_key, signing_public_key, Key, SecretBytes};
use serde_json::json;

const GROUP: &str = "5e1d2c3b-4a59-4687-8f76-0123456789ab";
const PAIR: &str = "7e1d2c3b-4a59-4687-8f76-0123456789ab";
const DEVICE: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

fn key(byte: u8) -> Key {
    Key::from_slice(&[byte; 32]).unwrap()
}
fn pq() -> MlKemKeypair {
    MlKemKeypair::generate().unwrap()
}
fn invite(code: [u8; 16]) -> (Invite, Key) {
    let eph = key(9);
    (
        Invite::create(
            &key(1),
            GROUP,
            PAIR,
            kx_public_key(&eph),
            SecretBytes::new(code),
        )
        .unwrap(),
        eph,
    )
}

#[test]
fn code_round_trips_and_is_strict() {
    for code in [
        SecretBytes::new([0u8; 16]),
        SecretBytes::new([255u8; 16]),
        new_code().unwrap(),
    ] {
        let text = encode_code(code.bytes());
        assert_eq!(text.len(), 26);
        assert_eq!(decode_code(&text).unwrap(), code);
    }
    assert_eq!(encode_code(&[0u8; 16]), "0".repeat(26));
    assert_eq!(decode_code(&"0".repeat(25)).unwrap_err(), PairError::Format);
    assert_eq!(
        decode_code(&format!("{}I", "0".repeat(25))).unwrap_err(),
        PairError::Format
    );
    // Non-zero padding bits in the last symbol are not canonical.
    assert_eq!(
        decode_code(&format!("{}1", "0".repeat(25))).unwrap_err(),
        PairError::Format
    );
    assert_eq!(
        decode_code(&format!("{}a", "0".repeat(25))).unwrap_err(),
        PairError::Format
    );
}

#[test]
fn armor_detects_typos_and_wrong_kind() {
    let text = armor(ArmorKind::Request, b"{\"a\":1}");
    assert!(text.starts_with("kapi-pair1.request."));
    assert_eq!(
        unarmor(&format!("  {text}\n"), ArmorKind::Request).unwrap(),
        b"{\"a\":1}"
    );
    assert_eq!(
        unarmor(&text, ArmorKind::Offer).unwrap_err(),
        PairError::Format
    );
    let mut broken = text.clone().into_bytes();
    let at = broken.len() - 8;
    broken[at] = if broken[at] == b'A' { b'B' } else { b'A' };
    let broken = String::from_utf8(broken).unwrap();
    assert!(matches!(
        unarmor(&broken, ArmorKind::Request),
        Err(PairError::Checksum | PairError::Format)
    ));
    assert_eq!(
        unarmor("kapi-pair1.request.abc", ArmorKind::Request).unwrap_err(),
        PairError::Format
    );
    assert!(unarmor(&format!("{text}=="), ArmorKind::Request).is_err());
    assert_eq!(
        unarmor(&"x".repeat(MAX_ARMOR_CHARS + 1), ArmorKind::Request).unwrap_err(),
        PairError::Limit
    );
}

#[test]
fn invite_is_signed_small_and_strictly_parsed() {
    let (invite, _) = invite([7; 16]);
    let bytes = invite.to_bytes().unwrap();
    assert!(armor(ArmorKind::Invite, &bytes).len() < 700, "QR friendly");
    assert_eq!(Invite::parse(&bytes).unwrap(), invite);
    assert_eq!(invite.owner_fingerprint().len(), 64);
    // Any signed field change breaks the signature; the unsigned code is free to differ.
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["fields"]["group_id"] = json!("6e1d2c3b-4a59-4687-8f76-0123456789ab");
    assert_eq!(
        Invite::parse(&serde_json::to_vec(&value).unwrap()).unwrap_err(),
        PairError::Signature
    );
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["fields"]["ttl_s"] = json!(3600);
    assert_eq!(
        Invite::parse(&serde_json::to_vec(&value).unwrap()).unwrap_err(),
        PairError::Format
    );
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["extra"] = json!(1);
    assert!(Invite::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    // A key swap re-signed by an attacker verifies on its own but is another fingerprint.
    let forged = Invite::create(
        &key(2),
        GROUP,
        PAIR,
        invite.fields.owner_ephemeral_pk,
        SecretBytes::new([7; 16]),
    )
    .unwrap();
    assert!(Invite::parse(&forged.to_bytes().unwrap()).is_ok());
    assert_ne!(forged.owner_fingerprint(), invite.owner_fingerprint());
}

fn channels(invite: &Invite, eph_owner: &Key, eph_joiner: &Key) -> (Channel, Channel) {
    let fields = invite.fields.cj().unwrap();
    let owner = Channel::new(
        Side::Owner,
        eph_owner,
        &kx_public_key(eph_joiner),
        &invite.code_hash(),
        &fields,
    )
    .unwrap();
    let joiner = Channel::new(
        Side::Joiner,
        eph_joiner,
        &invite.fields.owner_ephemeral_pk,
        &invite.code_hash(),
        &fields,
    )
    .unwrap();
    (owner, joiner)
}

#[test]
fn channel_is_directional_and_bound_to_the_code_and_fields() {
    let (invite, eph_owner) = invite([7; 16]);
    let eph_joiner = key(5);
    let (owner, joiner) = channels(&invite, &eph_owner, &eph_joiner);
    assert!(owner.tx.same_as(&joiner.rx));
    assert!(owner.rx.same_as(&joiner.tx));
    assert!(!owner.tx.same_as(&owner.rx));
    // Another code (an attacker without the QR) derives different keys.
    let mut wrong = Invite::parse(&invite.to_bytes().unwrap()).unwrap();
    wrong.code = SecretBytes::new([8; 16]);
    let (_, attacker) = channels(&wrong, &eph_owner, &eph_joiner);
    assert!(!attacker.tx.same_as(&owner.rx));
}

#[test]
fn envelopes_seal_open_and_bind_header_and_key() {
    let (invite, eph_owner) = invite([7; 16]);
    let eph_joiner = key(5);
    let (owner, joiner) = channels(&invite, &eph_owner, &eph_joiner);
    let body = RequestBody::create(
        DEVICE,
        &key(4),
        kx_public_key(&key(6)),
        *pq().public_key(),
        "Dizüstü",
        [3; 32],
    )
    .unwrap();
    let envelope = Envelope::seal(
        Phase::Request,
        PAIR,
        kx_public_key(&eph_joiner),
        &joiner.tx,
        &body.to_value(),
    )
    .unwrap();
    let bytes = envelope.to_bytes().unwrap();
    let parsed = Envelope::parse(&bytes).unwrap();
    assert_eq!(parsed, envelope);
    let opened = RequestBody::from_value(&parsed.open(&owner.rx).unwrap()).unwrap();
    assert_eq!(opened, body);
    assert_eq!(opened.device_name, "Dizüstü");
    // Wrong direction key, wrong phase in the header (AAD), tampered ciphertext: all fail.
    assert_eq!(parsed.open(&owner.tx).unwrap_err(), PairError::Auth);
    let mut other = parsed.clone();
    other.phase = Phase::Confirm;
    assert_eq!(other.open(&owner.rx).unwrap_err(), PairError::Auth);
    let mut other = parsed.clone();
    other.ciphertext[0] ^= 1;
    assert_eq!(other.open(&owner.rx).unwrap_err(), PairError::Auth);
    let mut other = parsed.clone();
    other.client_ephemeral_pk[0] ^= 1;
    assert_eq!(other.open(&owner.rx).unwrap_err(), PairError::Auth);
    assert!(Envelope::parse(&[bytes.clone(), b"x".to_vec()].concat()).is_err());
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["header"]["extra"] = json!(1);
    assert!(Envelope::parse(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn request_proof_binds_every_field() {
    let body = RequestBody::create(
        DEVICE,
        &key(4),
        kx_public_key(&key(6)),
        *pq().public_key(),
        "B",
        [3; 32],
    )
    .unwrap();
    assert!(body.verify().is_ok());
    for mutate in [
        |b: &mut RequestBody| b.kx_pk[0] ^= 1,
        |b: &mut RequestBody| b.kx_pq_pk[0] ^= 1,
        |b: &mut RequestBody| b.device_name = "C".into(),
        |b: &mut RequestBody| b.client_nonce[0] ^= 1,
        |b: &mut RequestBody| b.device_id = PAIR.into(),
    ] {
        let mut copy = body.clone();
        mutate(&mut copy);
        assert_eq!(copy.verify().unwrap_err(), PairError::Signature);
        assert!(RequestBody::from_value(&copy.to_value()).is_err());
    }
    let mut value = body.to_value();
    value["device_name"] = json!(" padded ");
    assert!(RequestBody::from_value(&value).is_err());
    value["device_name"] = json!("");
    assert!(RequestBody::from_value(&value).is_err());
}

#[test]
fn confirm_and_complete_bodies_are_strict() {
    let confirm = ConfirmBody::create(
        &key(4),
        &"a".repeat(64),
        &"b".repeat(64),
        [1; 32],
        [2; 32],
        SecretBytes::new([3; 32]),
    )
    .unwrap();
    assert_eq!(
        ConfirmBody::from_value(&confirm.to_value()).unwrap(),
        confirm
    );
    assert!(confirm.verify(&signing_public_key(&key(4))).is_ok());
    assert!(confirm.verify(&signing_public_key(&key(5))).is_err());
    let mut tampered = ConfirmBody::from_value(&confirm.to_value()).unwrap();
    let mut flipped = *tampered.challenge.bytes();
    flipped[0] ^= 1;
    tampered.challenge = SecretBytes::new(flipped);
    assert!(tampered.verify(&signing_public_key(&key(4))).is_err());

    let control = b"{\"signed\":true}".to_vec();
    let complete = CompleteBody {
        request_sha256: "a".repeat(64),
        confirm_sha256: "b".repeat(64),
        control_sha256: crate::control::sha256_hex(&control),
        control,
        previous: vec![b"{}".to_vec()],
        keys: vec![
            (1, SecretBytes::new([1; 32])),
            (2, SecretBytes::new([2; 32])),
        ],
    };
    assert_eq!(
        CompleteBody::from_value(&complete.to_value()).unwrap(),
        complete
    );
    let mut value = complete.to_value();
    value["control_sha256"] = json!("c".repeat(64));
    assert_eq!(
        CompleteBody::from_value(&value).unwrap_err(),
        PairError::Mismatch
    );
    let mut value = complete.to_value();
    value["keys"] = json!([{"key_epoch": 2, "key": encode_b64url(&[2; 32])}, {"key_epoch": 1, "key": encode_b64url(&[1; 32])}]);
    assert_eq!(
        CompleteBody::from_value(&value).unwrap_err(),
        PairError::Format
    );
    let mut value = complete.to_value();
    value["unknown"] = json!(1);
    assert!(CompleteBody::from_value(&value).is_err());
}

fn seal_for(target: &Key, target_pq: &MlKemKeypair, purpose: CapsulePurpose) -> Capsule {
    Capsule::seal(
        &key(1),
        &key(11),
        GROUP,
        DEVICE,
        &kx_public_key(target),
        target_pq.public_key(),
        3,
        &"d".repeat(64),
        2,
        purpose,
        &[0x5a; 32],
        1_000,
    )
    .unwrap()
}

#[test]
fn capsule_wraps_for_exactly_one_device_and_expires() {
    let owner = key(1);
    let target = key(6);
    let target_pq = pq();
    let value = [0x5a; 32];
    let capsule = seal_for(&target, &target_pq, CapsulePurpose::EpochKey);
    let pk = signing_public_key(&owner);
    let opened = capsule
        .open(&pk, GROUP, DEVICE, &target, &target_pq, 1_100)
        .unwrap();
    assert_eq!(opened.value, SecretBytes::new(value));
    assert_eq!(opened.control_sha256, "d".repeat(64));
    assert_eq!(opened.expires_at, 1_000 + CAPSULE_TTL_S);
    // The same capsule opens again (idempotent), and survives the byte round trip.
    let bytes = capsule.to_bytes().unwrap();
    assert!(bytes.len() < 3 << 10, "{}", bytes.len());
    let again = Capsule::parse(&bytes).unwrap();
    assert_eq!(
        again
            .open(&pk, GROUP, DEVICE, &target, &target_pq, 1_200)
            .unwrap(),
        opened
    );
    // Wrong target device / group, wrong recipient key (either half), wrong owner, expiry.
    assert_eq!(
        capsule
            .open(&pk, GROUP, GROUP, &target, &target_pq, 1_100)
            .unwrap_err(),
        PairError::Mismatch
    );
    assert_eq!(
        capsule
            .open(&pk, PAIR, DEVICE, &target, &target_pq, 1_100)
            .unwrap_err(),
        PairError::Mismatch
    );
    assert_eq!(
        capsule
            .open(&pk, GROUP, DEVICE, &key(7), &target_pq, 1_100)
            .unwrap_err(),
        PairError::Auth
    );
    assert_eq!(
        capsule
            .open(&pk, GROUP, DEVICE, &target, &pq(), 1_100)
            .unwrap_err(),
        PairError::Auth
    );
    assert_eq!(
        capsule
            .open(
                &signing_public_key(&key(2)),
                GROUP,
                DEVICE,
                &target,
                &target_pq,
                1_100
            )
            .unwrap_err(),
        PairError::Signature
    );
    assert_eq!(
        capsule
            .open(
                &pk,
                GROUP,
                DEVICE,
                &target,
                &target_pq,
                1_000 + CAPSULE_TTL_S + 301
            )
            .unwrap_err(),
        PairError::Expired
    );
    assert!(capsule
        .open(
            &pk,
            GROUP,
            DEVICE,
            &target,
            &target_pq,
            1_000 + CAPSULE_TTL_S + 299
        )
        .is_ok());
}

#[test]
fn tampered_capsules_fail_signature_or_authentication() {
    let owner_pk = signing_public_key(&key(1));
    let target = key(6);
    let target_pq = pq();
    let capsule = seal_for(&target, &target_pq, CapsulePurpose::EpochKey);
    let open = |c: &Capsule| c.open(&owner_pk, GROUP, DEVICE, &target, &target_pq, 1_100);
    // Anything covered by the owner signature fails there first.
    let mut bad = capsule.clone();
    bad.ciphertext[0] ^= 1;
    assert_eq!(open(&bad).unwrap_err(), PairError::Signature);
    let mut bad = capsule.clone();
    bad.header.key_epoch = 9;
    assert_eq!(open(&bad).unwrap_err(), PairError::Signature);
    let mut bad = capsule.clone();
    bad.header.mlkem_ct[5] ^= 1;
    assert_eq!(open(&bad).unwrap_err(), PairError::Signature);
    let mut bad = capsule.clone();
    bad.header.owner_ephemeral_pk[0] ^= 1;
    assert_eq!(open(&bad).unwrap_err(), PairError::Signature);
    // A malicious owner-signed capsule with a damaged ct still fails authentication, not
    // by a distinct ML-KEM error (implicit rejection).
    let mut forged = capsule.clone();
    forged.header.mlkem_ct[5] ^= 1;
    forged.owner_signature = kapi_crypto::sign(
        &key(1),
        &capsule::signed_bytes(&forged.header, &forged.nonce, &forged.ciphertext).unwrap(),
    );
    assert_eq!(open(&forged).unwrap_err(), PairError::Auth);
    // A different purpose in the header is bound by signature and AAD.
    let mut bad = capsule.clone();
    bad.header.purpose = CapsulePurpose::PairChallenge;
    assert_eq!(open(&bad).unwrap_err(), PairError::Signature);
}

#[test]
fn v1_capsules_and_other_versions_are_refused_with_a_clear_code() {
    let target = key(6);
    let capsule = seal_for(&target, &pq(), CapsulePurpose::PairChallenge);
    let mut value = capsule.to_value();
    value["header"]["v"] = json!(1);
    value["header"].as_object_mut().unwrap().remove("mlkem_ct");
    assert_eq!(Capsule::from_value(&value).unwrap_err(), PairError::Upgrade);
    assert_eq!(PairError::Upgrade.code(), "PAIR_UPGRADE_REQUIRED");
    let mut value = capsule.to_value();
    value["header"]["v"] = json!(3);
    assert_eq!(Capsule::from_value(&value).unwrap_err(), PairError::Format);
    // v2 without the ciphertext field is malformed.
    let mut value = capsule.to_value();
    value["header"].as_object_mut().unwrap().remove("mlkem_ct");
    assert!(Capsule::from_value(&value).is_err());
}

#[test]
fn old_invites_and_requests_are_upgrade_required() {
    let (invite, _) = invite([7; 16]);
    let mut value: serde_json::Value = serde_json::from_slice(&invite.to_bytes().unwrap()).unwrap();
    value["v"] = json!(1);
    assert_eq!(
        Invite::parse(&serde_json::to_vec(&value).unwrap()).unwrap_err(),
        PairError::Upgrade
    );
    let body = RequestBody::create(
        DEVICE,
        &key(4),
        kx_public_key(&key(6)),
        *pq().public_key(),
        "B",
        [3; 32],
    )
    .unwrap();
    let mut value = body.to_value();
    value.as_object_mut().unwrap().remove("kx_pq_pk");
    assert_eq!(
        RequestBody::from_value(&value).unwrap_err(),
        PairError::Upgrade
    );
}

#[test]
fn offer_body_round_trips_with_its_certificate_and_capsule() {
    let target_pq = pq();
    let capsule = Capsule::seal(
        &key(1),
        &key(11),
        GROUP,
        DEVICE,
        &kx_public_key(&key(6)),
        target_pq.public_key(),
        2,
        &"d".repeat(64),
        1,
        CapsulePurpose::PairChallenge,
        &[9; 32],
        50,
    )
    .unwrap();
    let offer = OfferBody {
        request_sha256: "a".repeat(64),
        owner_nonce: [4; 32],
        device_certificate: Device {
            device_id: DEVICE.into(),
            sign_pk: signing_public_key(&key(4)),
            kx_pk: kx_public_key(&key(6)),
            kx_pq_pk: *target_pq.public_key(),
            role: Role::Desktop,
            status: Status::Active,
            admitted_revision: 2,
        },
        history_epochs: vec![1, 2],
        challenge_capsule: capsule,
    };
    assert_eq!(OfferBody::from_value(&offer.to_value()).unwrap(), offer);
    let mut value = offer.to_value();
    value["history_epochs"] = json!([2, 1]);
    assert!(OfferBody::from_value(&value).is_err());
}

#[test]
fn s10_a_request_with_a_weak_signing_key_is_refused() {
    let request = RequestBody::create(
        DEVICE,
        &key(5),
        kx_public_key(&key(6)),
        *pq().public_key(),
        "Laptop",
        [3; 32],
    )
    .unwrap();
    assert!(RequestBody::from_value(&request.to_value()).is_ok());
    let mut weak = [0u8; 32];
    weak[0] = 1;
    let mut value = request.to_value();
    value["sign_pk"] = json!(encode_b64url(&weak));
    assert_eq!(RequestBody::from_value(&value).unwrap_err(), PairError::Key);
}

#[test]
fn s09_secret_bearing_pairing_types_never_show_their_secrets_in_debug() {
    let code = SecretBytes::new([0xAB; 16]);
    let text = encode_code(code.bytes());
    let (invite, _) = invite([0xAB; 16]);
    let debug = format!("{invite:?}");
    assert!(
        debug.contains("REDACTED") && !debug.contains(&text),
        "{debug}"
    );
    let confirm = ConfirmBody::create(
        &key(4),
        &"a".repeat(64),
        &"b".repeat(64),
        [1; 32],
        [2; 32],
        SecretBytes::new([0xCD; 32]),
    )
    .unwrap();
    assert!(format!("{confirm:?}").contains("REDACTED"));
    let complete = CompleteBody {
        request_sha256: "a".repeat(64),
        confirm_sha256: "b".repeat(64),
        control: b"{}".to_vec(),
        control_sha256: crate::control::sha256_hex(b"{}"),
        previous: Vec::new(),
        keys: vec![(1, SecretBytes::new([0xEF; 32]))],
    };
    assert!(format!("{complete:?}").contains("REDACTED"));
}
