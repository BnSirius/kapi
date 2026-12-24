//! Golden control chain (5 revisions, every change type) and the tamper /
//! invalid-transition matrix. Keys are fixed and synthetic; Ed25519 is deterministic,
//! so the fixtures are byte-stable. `print_control_fixtures` (ignored) regenerates them.
use super::*;
use crate::canonical::{cj, encode_b64url, ZERO_SHA256};
use crate::error::{Error, JsonError};
use crate::model::{PurgeScope, Target, VectorEntry};
use kapi_crypto::Key;
use serde_json::Value;

const GROUP: &str = "11111111-1111-4111-8111-111111111111";

fn ident(p: char, n: u64) -> String {
    format!("{p}{p}{p}{p}{p}{p}{p}{p}-{p}{p}{p}{p}-4{p}{p}{p}-8{p}{p}{p}-{n:012x}")
}
fn dev(n: u64) -> String {
    ident('d', n)
}
fn src(n: u64) -> String {
    ident('5', n)
}
fn cid(n: u64) -> String {
    ident('c', n)
}
fn oid(p: char, n: u64) -> String {
    ident(p, n)
}
const A: u64 = 1;
const B: u64 = 2;
const S: u64 = 3;
const C: u64 = 4;
const AW_A: u64 = 1;
const AW_B: u64 = 2;
const LFM: u64 = 3;
const TRAKT: u64 = 4;

fn owner_seed() -> Key {
    Key::from_slice(&[0xA0; 32]).unwrap()
}
fn dev_seed(n: u64) -> Key {
    Key::from_slice(&[0xB0 + n as u8; 32]).unwrap()
}
fn sign_pk(n: u64) -> [u8; 32] {
    kapi_crypto::signing_public_key(&dev_seed(n))
}
fn kx_pk(n: u64) -> [u8; 32] {
    [0xC0 + n as u8; 32]
}
fn kx_pq_pk(n: u64) -> [u8; 1184] {
    [0x60 + n as u8; 1184]
}
fn anchor() -> TrustAnchor {
    TrustAnchor::new(GROUP, kapi_crypto::signing_public_key(&owner_seed())).unwrap()
}

fn admit(id: u64, d: u64, role: Role) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::Admit {
            device_id: dev(d),
            sign_pk: sign_pk(d),
            kx_pk: kx_pk(d),
            kx_pq_pk: kx_pq_pk(d),
            role,
        },
    }
}
fn revoke(id: u64, d: u64) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::Revoke { device_id: dev(d) },
    }
}
fn rotate(id: u64, old: u64) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::Rotate {
            old_epoch: old,
            new_epoch: old + 1,
        },
    }
}
#[allow(clippy::too_many_arguments)]
fn grant(
    id: u64,
    mode: GrantMode,
    s: u64,
    name: &str,
    from: Option<u64>,
    to: u64,
    fg: u64,
    seq: Option<u64>,
    h: Option<u64>,
) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::SourceGrant(SourceGrant {
            source_id: src(s),
            source: name.to_owned(),
            from_device_id: from.map(dev),
            to_device_id: dev(to),
            from_generation: fg,
            to_generation: fg + 1,
            final_seq: seq,
            handoff_id: h.map(|n| oid('e', n)),
            mode,
        }),
    }
}
fn initial(id: u64, s: u64, name: &str, to: u64) -> Change {
    grant(id, GrantMode::Initial, s, name, None, to, 0, None, None)
}
#[allow(clippy::too_many_arguments)]
fn handoff(id: u64, s: u64, name: &str, from: u64, to: u64, fg: u64, seq: u64, h: u64) -> Change {
    grant(
        id,
        GrantMode::Handoff,
        s,
        name,
        Some(from),
        to,
        fg,
        Some(seq),
        Some(h),
    )
}
fn forced(id: u64, s: u64, name: &str, from: u64, to: u64, fg: u64, seq: u64) -> Change {
    grant(
        id,
        GrantMode::Forced,
        s,
        name,
        Some(from),
        to,
        fg,
        Some(seq),
        None,
    )
}
fn tombstone(id: u64, s: u64) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::TombstoneAuthorize {
            source_id: src(s),
            target: Target::Event {
                dedup_key: "lastfm:1".into(),
            },
        },
    }
}
fn purge(id: u64, pid: u64, s: u64, epoch: u64) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::PurgeAuthorize {
            purge_id: oid('f', pid),
            scope: PurgeScope {
                source_id: src(s),
                device_id: None,
                from: None,
                to: Some("2026-11-18T09:00:00.000000Z".into()),
            },
            new_data_epoch: epoch,
            cutoff: vec![
                VectorEntry {
                    device_id: dev(A),
                    last_seq: 10,
                },
                VectorEntry {
                    device_id: dev(B),
                    last_seq: 0,
                },
            ],
        },
    }
}
fn migration(id: u64, mid: u64, up: u64, server: u64) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::MigrationGrant {
            migration_id: oid('a', mid),
            uploader_device_id: dev(up),
            server_device_id: dev(server),
            authors: vec![
                MigrationAuthor {
                    device_id: dev(A),
                    last_seq: 10,
                    last_hash: "ab".repeat(32),
                },
                MigrationAuthor {
                    device_id: dev(B),
                    last_seq: 3,
                    last_hash: "cd".repeat(32),
                },
            ],
            expires_at: "2026-11-19T09:00:00.000000Z".into(),
        },
    }
}

/// Five revisions, every change type; returns the built documents.
fn chain() -> Vec<Built> {
    let steps: Vec<Vec<Change>> = vec![
        vec![
            admit(1, A, Role::Desktop),
            admit(2, B, Role::Desktop),
            initial(3, AW_A, "activitywatch", A),
            initial(4, LFM, "lastfm", A),
            initial(5, AW_B, "activitywatch", B),
        ],
        vec![
            admit(6, S, Role::Server),
            handoff(7, LFM, "lastfm", A, B, 1, 10, 1),
            initial(8, TRAKT, "trakt", A),
            migration(9, 1, B, S),
        ],
        vec![tombstone(10, LFM), purge(11, 1, LFM, 2)],
        vec![
            revoke(12, B),
            rotate(13, 1),
            forced(14, LFM, "lastfm", B, S, 2, 4),
        ],
        vec![
            admit(15, C, Role::Desktop),
            handoff(16, TRAKT, "trakt", A, S, 1, 7, 2),
        ],
    ];
    let mut state = ControlState::new(anchor());
    let mut out = Vec::new();
    for changes in steps {
        let built = state.build_next(changes, &owner_seed()).unwrap();
        state = built.state.clone();
        out.push(built);
    }
    out
}

const FIXTURES: [&[u8]; 5] = [
    include_bytes!("../../tests/fixtures/control/r1.control"),
    include_bytes!("../../tests/fixtures/control/r2.control"),
    include_bytes!("../../tests/fixtures/control/r3.control"),
    include_bytes!("../../tests/fixtures/control/r4.control"),
    include_bytes!("../../tests/fixtures/control/r5.control"),
];

#[test]
#[ignore]
fn print_control_fixtures() {
    for (i, b) in chain().iter().enumerate() {
        println!(
            "FIXTURE r{} {}",
            i + 1,
            String::from_utf8(b.bytes.clone()).unwrap()
        );
    }
}

// ---- helpers --------------------------------------------------------------------

fn state_at(n: usize) -> ControlState {
    chain()[n - 1].state.clone()
}
fn code<T>(r: Result<T>) -> &'static str {
    match r {
        Ok(_) => "OK",
        Err(e) => e.code(),
    }
}
/// The state's current contents as a document skeleton for the next revision.
fn skeleton(state: &ControlState, changes: Vec<Change>) -> ControlDoc {
    ControlDoc {
        group_id: GROUP.into(),
        revision: state.head_revision() + 1,
        prev_control_sha256: state.head_sha256().into(),
        key_epoch: state.key_epoch(),
        devices: state.devices().cloned().collect(),
        sources: state.sources().cloned().collect(),
        changes,
        signature: [0; 64],
    }
}
fn signed(mut doc: ControlDoc) -> Vec<u8> {
    doc.sign(&owner_seed()).unwrap();
    doc.to_bytes().unwrap()
}
/// Accept a hand-made document: `changes` as given, then `mutate`, signed by the owner.
fn forge(
    state: &ControlState,
    changes: Vec<Change>,
    mutate: impl FnOnce(&mut ControlDoc),
) -> &'static str {
    let mut doc = skeleton(state, changes);
    mutate(&mut doc);
    code(state.accept(&signed(doc)))
}
fn build(state: &ControlState, changes: Vec<Change>) -> &'static str {
    code(state.build_next(changes, &owner_seed()))
}

// ---- golden chain -----------------------------------------------------------------

#[test]
fn golden_chain_matches_fixtures_and_replays() {
    let built = chain();
    for (b, fixture) in built.iter().zip(FIXTURES) {
        assert_eq!(b.bytes, fixture, "fixture drift");
        assert_eq!(b.sha256, sha256_hex(fixture));
    }
    let docs: Vec<Vec<u8>> = FIXTURES.iter().map(|f| f.to_vec()).collect();
    let state = ControlState::replay(anchor(), &docs).unwrap();
    assert_eq!(state, built[4].state);
    assert_eq!(state.head_revision(), 5);
    assert_eq!(state.head_sha256(), built[4].sha256);
    assert_eq!(built[0].document.prev_control_sha256, ZERO_SHA256);
    assert_eq!(built[1].document.prev_control_sha256, built[0].sha256);
}

#[test]
fn golden_queries() {
    let s = state_at(5);
    assert_eq!(s.key_epoch(), 2);
    assert_eq!(s.device_status(&dev(B)), Some(Status::Revoked));
    assert_eq!(s.device_status(&dev(A)), Some(Status::Active));
    assert_eq!(s.device_role(&dev(S)), Some(Role::Server));
    assert_eq!(s.device_sign_pk(&dev(C)), Some(&sign_pk(C)));
    assert_eq!(s.device(&dev(C)).unwrap().admitted_revision, 5);
    assert!(s.device("nope").is_none());
    assert!(!s.is_active(&dev(B)));
    // lastfm: A -> B (handoff) -> S (forced); one purge moved data_epoch to 2.
    assert_eq!(s.source_owner(&src(LFM)), Some((dev(S).as_str(), 3, 2)));
    assert_eq!(
        s.owner_of_generation(&src(LFM), 1),
        Some((dev(A).as_str(), Some(10)))
    );
    assert_eq!(
        s.owner_of_generation(&src(LFM), 2),
        Some((dev(B).as_str(), Some(4)))
    );
    assert_eq!(
        s.owner_of_generation(&src(LFM), 3),
        Some((dev(S).as_str(), None))
    );
    assert_eq!(s.owner_of_generation(&src(LFM), 4), None);
    assert_eq!(s.source_owner(&src(TRAKT)), Some((dev(S).as_str(), 2, 1)));
    assert_eq!(s.source_owner(&src(AW_B)), Some((dev(B).as_str(), 1, 1)));
    // authorizations
    let t = s.tombstone_authorization(3, &cid(10)).unwrap();
    assert_eq!(t.source_id, src(LFM));
    assert!(s.tombstone_authorization(2, &cid(10)).is_none());
    let p = s.purge_authorization(3, &cid(11)).unwrap();
    assert_eq!(
        (p.purge_id.as_str(), p.new_data_epoch),
        (oid('f', 1).as_str(), 2)
    );
    assert_eq!(s.purge_by_id(&oid('f', 1)).unwrap().change_id, cid(11));
    assert!(s.purge_by_id(&oid('f', 2)).is_none());
    let m = s.migration_grant(&oid('a', 1)).unwrap();
    assert_eq!(
        (m.control_revision, m.server_device_id.as_str()),
        (2, dev(S).as_str())
    );
}

#[test]
fn build_is_order_independent_and_deterministic() {
    let s = state_at(3);
    let a = s
        .build_next(
            vec![
                revoke(12, B),
                rotate(13, 1),
                forced(14, LFM, "lastfm", B, S, 2, 4),
            ],
            &owner_seed(),
        )
        .unwrap();
    let b = s
        .build_next(
            vec![
                forced(14, LFM, "lastfm", B, S, 2, 4),
                rotate(13, 1),
                revoke(12, B),
            ],
            &owner_seed(),
        )
        .unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.bytes, FIXTURES[3]);
}

#[test]
fn signing_bytes_have_the_domain_prefix() {
    let doc = chain()[0].document.clone();
    let bytes = doc.signing_bytes().unwrap();
    assert!(bytes.starts_with(b"kapi-control-v2\0{"));
    let mut v: Value = doc.to_value();
    v.as_object_mut().unwrap().remove("signature");
    assert_eq!(&bytes[16..], cj(&v).unwrap());
    assert!(doc.verify(&anchor().owner_pk).is_ok());
}

// ---- chain relations --------------------------------------------------------------

#[test]
fn duplicate_stale_fork_and_gap() {
    let s = state_at(3);
    assert_eq!(s.accept(FIXTURES[2]).unwrap(), Accepted::Duplicate);
    assert_eq!(s.accept(FIXTURES[0]).unwrap(), Accepted::Stale);
    assert_eq!(code(s.accept(FIXTURES[4])), "WAIT_CONTROL");
    // Same revision 3, different (validly signed) content.
    let fork = s.build_next(vec![tombstone(77, LFM)], &owner_seed());
    assert!(fork.is_ok());
    let prev = state_at(2);
    let other = prev
        .build_next(vec![tombstone(78, LFM)], &owner_seed())
        .unwrap();
    assert_eq!(code(s.accept(&other.bytes)), "CONTROL_FORK");
    // Wrong prev hash for the next revision.
    let mut doc = skeleton(&s, vec![]);
    doc.prev_control_sha256 = "ab".repeat(32);
    assert_eq!(code(s.accept(&signed(doc))), "CONTROL_PREV_HASH");
    // A genesis state needs revision 1.
    let g = ControlState::new(anchor());
    assert_eq!(code(g.accept(FIXTURES[1])), "WAIT_CONTROL");
    assert_eq!(g.head_revision(), 0);
    assert_eq!(g.head_sha256(), ZERO_SHA256);
}

#[test]
fn genesis_has_no_tofu() {
    let g = ControlState::new(anchor());
    // Valid chain signed by a different owner key.
    let other = Key::from_slice(&[0x55; 32]).unwrap();
    let rogue_anchor = TrustAnchor::new(GROUP, kapi_crypto::signing_public_key(&other)).unwrap();
    let rogue = ControlState::new(rogue_anchor)
        .build_next(vec![admit(1, A, Role::Desktop)], &other)
        .unwrap();
    assert_eq!(code(g.accept(&rogue.bytes)), "CONTROL_BAD_SIGNATURE");
    // Wrong group, even with the right key.
    let other_group =
        TrustAnchor::new("22222222-2222-4222-8222-222222222222", anchor().owner_pk).unwrap();
    assert_eq!(
        code(ControlState::new(other_group).accept(FIXTURES[0])),
        "CONTROL_WRONG_GROUP"
    );
    // Builder refuses a foreign seed.
    assert_eq!(code(g.build_next(vec![], &other)), "CONTROL_BAD_SIGNATURE");
    assert_eq!(anchor().fingerprint().len(), 64);
}

// ---- tamper -----------------------------------------------------------------------

#[test]
fn tamper_matrix() {
    let g = ControlState::new(anchor());
    let good = FIXTURES[0];
    assert!(g.accept(good).is_ok());
    // Flip one signature character.
    let text = String::from_utf8(good.to_vec()).unwrap();
    let pos = text.find("\"signature\":\"").unwrap() + 13;
    let mut bad = text.clone().into_bytes();
    bad[pos] = if bad[pos] == b'A' { b'B' } else { b'A' };
    assert_eq!(code(g.accept(&bad)), "CONTROL_BAD_SIGNATURE");
    // Change signed content without re-signing (role desktop -> server).
    let swapped = text.replacen("\"role\":\"desktop\"", "\"role\":\"server\"", 1);
    assert_eq!(code(g.accept(swapped.as_bytes())), "CONTROL_BAD_SIGNATURE");
    // Non-canonical but equivalent encodings.
    let spaced = text.replacen("\"v\":2}", "\"v\": 2}", 1);
    assert_eq!(code(g.accept(spaced.as_bytes())), "HEADER_NOT_CANONICAL");
    assert_eq!(
        code(g.accept(&[good, b"\n"].concat())),
        "HEADER_NOT_CANONICAL"
    );
    // Unknown version / top-level field / duplicate key / truncation / BOM / oversize.
    // `v:1` is the pre-hybrid document (no `kx_pq_pk`): refused, never read.
    for old in ["1", "3"] {
        let other = text.replacen("\"v\":2}", &format!("\"v\":{old}}}"), 1);
        assert_eq!(code(g.accept(other.as_bytes())), "UPGRADE_REQUIRED");
    }
    let extra = text.replacen("{\"changes\"", "{\"zz\":1,\"changes\"", 1);
    assert_eq!(code(g.accept(extra.as_bytes())), "UPGRADE_REQUIRED");
    let dup = text.replacen("{\"changes\"", "{\"v\":2,\"changes\"", 1);
    assert_eq!(
        code(g.accept(dup.as_bytes())),
        Error::Json(JsonError::DuplicateKey).code()
    );
    assert_eq!(code(g.accept(&good[..good.len() - 1])), "JSON_SYNTAX");
    assert_eq!(
        code(g.accept(&[b"\xEF\xBB\xBF", good].concat())),
        "JSON_BOM"
    );
    assert_eq!(
        code(g.accept(&vec![b' '; MAX_CONTROL_BYTES + 1])),
        "JSON_TOO_LARGE"
    );
    assert_eq!(code(g.accept(b"")), "JSON_SYNTAX");
    // Signature that is not 64 bytes / not base64url.
    let short = text.replacen(&text[pos..pos + 10], "!!!!!!!!!!", 1);
    assert_eq!(code(g.accept(short.as_bytes())), "SCHEMA");
    // Sorting: devices out of order (re-signed, so only the shape rule can fire).
    let mut doc = chain()[0].document.clone();
    doc.devices.reverse();
    assert_eq!(code(g.accept(&signed(doc))), "SCHEMA");
    let mut doc = chain()[0].document.clone();
    doc.changes.reverse();
    assert_eq!(code(g.accept(&signed(doc))), "SCHEMA");
    let mut doc = chain()[0].document.clone();
    doc.prev_control_sha256 = "ab".repeat(32);
    assert_eq!(code(g.accept(&signed(doc))), "SCHEMA");
}

#[test]
fn limits() {
    // 17th device entry (distinct valid ML-KEM-768 keys; the helper bytes exceed q=3329 for n >= 14).
    let limit_admit = |id: u64, d: u64| {
        let mut pq = [0x60u8; 1184];
        pq[1152] = d as u8;
        Change {
            id: cid(id),
            body: ChangeBody::Admit {
                device_id: dev(d),
                sign_pk: sign_pk(d),
                kx_pk: kx_pk(d),
                kx_pq_pk: pq,
                role: Role::Desktop,
            },
        }
    };
    let mut s = ControlState::new(anchor());
    let first: Vec<Change> = (1..=16).map(|n| limit_admit(n, n)).collect();
    s = s.build_next(first, &owner_seed()).unwrap().state;
    assert_eq!(build(&s, vec![limit_admit(100, 17)]), "LIMIT");
    // Parse-level: 17 devices in a document.
    let mut doc = skeleton(&s, vec![]);
    doc.devices.push(Device {
        device_id: dev(17),
        sign_pk: sign_pk(17),
        kx_pk: kx_pk(17),
        kx_pq_pk: kx_pq_pk(17),
        role: Role::Desktop,
        status: Status::Active,
        admitted_revision: 1,
    });
    assert_eq!(code(s.accept(&signed(doc))), "LIMIT");
    // 33rd source.
    let mut s = ControlState::new(anchor());
    let mut c = vec![admit(1, A, Role::Desktop)];
    c.extend((1..=32).map(|n| initial(10 + n, n, "activitywatch", A)));
    s = s.build_next(c, &owner_seed()).unwrap().state;
    assert_eq!(
        build(&s, vec![initial(99, 33, "activitywatch", A)]),
        "LIMIT"
    );
}

// ---- invalid transitions ----------------------------------------------------------

#[test]
fn device_transitions() {
    let s = state_at(4); // B revoked, epoch 2
    let s2 = state_at(3); // B active
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .sign_pk = sign_pk(9)),
        "CONTROL_KEY_CHANGE"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .kx_pk = kx_pk(9)),
        "CONTROL_KEY_CHANGE"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .kx_pq_pk = kx_pq_pk(9)),
        "CONTROL_KEY_CHANGE"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(B))
            .unwrap()
            .status = Status::Active),
        "CONTROL_REVOKED_REACTIVATED"
    );
    assert_eq!(
        forge(&s, vec![], |d| d.devices.retain(|x| x.device_id != dev(A))),
        "CONTROL_DEVICE_REMOVED"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .role = Role::Server),
        "CONTROL_DEVICE_MUTATED"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .admitted_revision = 2),
        "CONTROL_DEVICE_MUTATED"
    );
    // Status flipped without a revoke change.
    assert_eq!(
        forge(&s2, vec![], |d| d
            .devices
            .iter_mut()
            .find(|x| x.device_id == dev(A))
            .unwrap()
            .status = Status::Revoked),
        "CONTROL_DEVICE_UNEXPLAINED"
    );
    // Device appears without admit.
    assert_eq!(
        forge(&s, vec![], |d| {
            d.devices.push(Device {
                device_id: dev(9),
                sign_pk: sign_pk(9),
                kx_pk: kx_pk(9),
                kx_pq_pk: kx_pq_pk(9),
                role: Role::Desktop,
                status: Status::Active,
                admitted_revision: 5,
            });
            d.devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        }),
        "CONTROL_DEVICE_UNEXPLAINED"
    );
    // Admit whose entry differs from the change (wrong role / wrong admitted_revision / pending).
    let mk = |f: fn(&mut Device)| {
        forge(&s, vec![admit(50, 9, Role::Desktop)], |d| {
            let mut n = Device {
                device_id: dev(9),
                sign_pk: sign_pk(9),
                kx_pk: kx_pk(9),
                kx_pq_pk: kx_pq_pk(9),
                role: Role::Desktop,
                status: Status::Active,
                admitted_revision: 5,
            };
            f(&mut n);
            d.devices.push(n);
            d.devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        })
    };
    assert_eq!(mk(|_| {}), "OK");
    assert_eq!(mk(|n| n.role = Role::Server), "CONTROL_DEVICE_UNEXPLAINED");
    assert_eq!(
        mk(|n| n.admitted_revision = 4),
        "CONTROL_DEVICE_UNEXPLAINED"
    );
    assert_eq!(mk(|n| n.status = Status::Pending), "CONTROL_STATUS_PENDING");
    // Change without the matching entry.
    assert_eq!(
        forge(&s, vec![admit(50, 9, Role::Desktop)], |_| {}),
        "CONTROL_DEVICE_UNEXPLAINED"
    );
    // Admit rules.
    assert_eq!(
        build(&s, vec![admit(50, A, Role::Desktop)]),
        "CONTROL_ADMIT_EXISTS"
    );
    assert_eq!(
        build(&s, vec![admit(50, B, Role::Desktop)]),
        "CONTROL_ADMIT_EXISTS"
    ); // revoked stays revoked
    let mut dup = admit(50, 9, Role::Desktop);
    if let ChangeBody::Admit { sign_pk: k, .. } = &mut dup.body {
        *k = sign_pk(A);
    }
    assert_eq!(build(&s, vec![dup]), "CONTROL_DUPLICATE_KEY");
    // Revoke rules.
    assert_eq!(build(&s2, vec![revoke(50, A)]), "CONTROL_ROTATE_REQUIRED");
    assert_eq!(
        build(&s, vec![revoke(50, B), rotate(51, 2)]),
        "CONTROL_REVOKE_INVALID"
    ); // already revoked
    assert_eq!(
        build(&s, vec![revoke(50, 9), rotate(51, 2)]),
        "CONTROL_REVOKE_INVALID"
    ); // unknown
    assert_eq!(
        build(
            &s,
            vec![admit(50, 9, Role::Desktop), revoke(51, 9), rotate(52, 2)]
        ),
        "CONTROL_REVOKE_INVALID"
    );
    assert_eq!(
        build(&s, vec![revoke(50, A), revoke(51, A), rotate(52, 2)]),
        "CONTROL_REVOKE_INVALID"
    );
    assert_eq!(build(&s2, vec![revoke(50, A), rotate(51, 1)]), "OK");
    // Change ids are never reused.
    assert_eq!(
        build(&s, vec![admit(1, 9, Role::Desktop)]),
        "CONTROL_CHANGE_ID_REUSED"
    );
}

#[test]
fn rotation_rules() {
    let s = state_at(3);
    assert_eq!(forge(&s, vec![], |d| d.key_epoch = 2), "CONTROL_EPOCH");
    assert_eq!(forge(&s, vec![rotate(50, 1)], |_| {}), "CONTROL_EPOCH"); // rotate without the bump
    assert_eq!(
        forge(&s, vec![rotate(50, 1)], |d| d.key_epoch = 3),
        "CONTROL_EPOCH"
    );
    assert_eq!(build(&s, vec![rotate(50, 5)]), "CONTROL_ROTATE_INVALID");
    assert_eq!(
        build(&s, vec![rotate(50, 1), rotate(51, 2)]),
        "CONTROL_ROTATE_INVALID"
    );
    // A rotate alone (no revoke) is allowed.
    assert_eq!(build(&s, vec![rotate(50, 1)]), "OK");
    // new != old + 1 is a shape error.
    let mut doc = skeleton(&s, vec![rotate(50, 1)]);
    doc.changes[0].body = ChangeBody::Rotate {
        old_epoch: 1,
        new_epoch: 3,
    };
    doc.key_epoch = 3;
    assert_eq!(code(s.accept(&signed(doc))), "SCHEMA");
}

#[test]
fn source_transitions() {
    let s = state_at(2); // lastfm owned by B gen 2, trakt A, A+B active, S server
    assert_eq!(
        forge(&s, vec![], |d| d.sources[0].owner_device_id = dev(S)),
        "CONTROL_SOURCE_UNEXPLAINED"
    );
    assert_eq!(
        forge(&s, vec![], |d| d.sources[0].data_epoch = 5),
        "CONTROL_SOURCE_UNEXPLAINED"
    );
    assert_eq!(
        forge(&s, vec![], |d| d
            .sources
            .iter_mut()
            .find(|x| x.source_id == src(LFM))
            .unwrap()
            .previous_owners
            .clear()),
        "SCHEMA"
    ); // generation chain broken
    assert_eq!(
        forge(&s, vec![], |d| d.sources.truncate(1)),
        "CONTROL_SOURCE_REMOVED"
    );
    assert_eq!(
        forge(&s, vec![], |d| {
            d.sources[0].source = "trakt".into();
        }),
        "CONTROL_SOURCE_UNEXPLAINED"
    );
    // Initial.
    assert_eq!(
        build(&s, vec![initial(50, LFM, "lastfm", A)]),
        "CONTROL_SOURCE_EXISTS"
    );
    assert_eq!(
        build(&s, vec![initial(50, 9, "lastfm", A)]),
        "CONTROL_PROVIDER_DUPLICATE"
    );
    assert_eq!(build(&s, vec![initial(50, 9, "activitywatch", A)]), "OK"); // AW: one per device
    assert_eq!(
        build(&s, vec![initial(50, 9, "steam", 9)]),
        "CONTROL_DEVICE_NOT_ACTIVE"
    );
    assert_eq!(
        build(
            &s,
            vec![initial(50, 9, "steam", A), initial(51, 9, "steam", B)]
        ),
        "CONTROL_GRANT_MISMATCH"
    );
    // Handoff.
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "lastfm", B, A, 2, 3, 9)]),
        "OK"
    );
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "lastfm", A, B, 1, 3, 9)]),
        "CONTROL_GRANT_MISMATCH"
    ); // A is not the owner
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "lastfm", B, A, 1, 3, 9)]),
        "CONTROL_GRANT_MISMATCH"
    ); // stale generation
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "trakt", B, A, 2, 3, 9)]),
        "CONTROL_GRANT_MISMATCH"
    ); // wrong provider
    assert_eq!(
        build(&s, vec![handoff(50, 9, "lastfm", B, A, 2, 3, 9)]),
        "CONTROL_SOURCE_UNKNOWN"
    );
    assert_eq!(
        build(&s, vec![handoff(50, AW_A, "activitywatch", A, B, 1, 3, 9)]),
        "CONTROL_SOURCE_NOT_TRANSFERABLE"
    );
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "lastfm", B, 9, 2, 3, 9)]),
        "CONTROL_DEVICE_NOT_ACTIVE"
    );
    assert_eq!(
        build(&s, vec![handoff(50, LFM, "lastfm", B, A, 2, 3, 1)]),
        "CONTROL_HANDOFF_REUSED"
    ); // id used in r2
    assert_eq!(
        build(&s, vec![forced(50, LFM, "lastfm", B, A, 2, 3)]),
        "CONTROL_FORCED_NOT_REVOKED"
    );
    let s4 = state_at(4);
    assert_eq!(
        build(&s4, vec![handoff(50, AW_B, "activitywatch", B, A, 1, 3, 9)]),
        "CONTROL_SOURCE_NOT_TRANSFERABLE"
    );
    assert_eq!(
        build(&s4, vec![forced(50, LFM, "lastfm", S, A, 3, 3)]),
        "CONTROL_FORCED_NOT_REVOKED"
    );
    // Handoff away from a revoked owner needs `forced`.
    let s3 = state_at(3);
    let rev = vec![revoke(50, B), rotate(51, 1)];
    let mut with_handoff = rev.clone();
    with_handoff.push(handoff(52, LFM, "lastfm", B, A, 2, 3, 9));
    assert_eq!(build(&s3, with_handoff), "CONTROL_DEVICE_NOT_ACTIVE");
    let mut with_forced = rev;
    with_forced.push(forced(52, LFM, "lastfm", B, A, 2, 3));
    assert_eq!(build(&s3, with_forced), "OK");
}

#[test]
fn grant_shape_rules_explicit() {
    let s = state_at(2);
    let try_change = |ch: Change| code(s.accept(&signed(skeleton(&s, vec![ch]))));
    let g = |ch: Change, f: &dyn Fn(&mut SourceGrant)| {
        let mut ch = ch;
        if let ChangeBody::SourceGrant(x) = &mut ch.body {
            f(x);
        }
        ch
    };
    // initial: from/final/handoff must be null, generations 0 -> 1
    assert_eq!(
        try_change(g(initial(50, 9, "steam", A), &|x| x.from_device_id =
            Some(dev(B)))),
        "SCHEMA"
    );
    assert_eq!(
        try_change(g(initial(50, 9, "steam", A), &|x| x.final_seq = Some(1))),
        "SCHEMA"
    );
    assert_eq!(
        try_change(g(initial(50, 9, "steam", A), &|x| x.handoff_id =
            Some(oid('e', 3)))),
        "SCHEMA"
    );
    assert_eq!(
        try_change(g(initial(50, 9, "steam", A), &|x| {
            x.from_generation = 1;
            x.to_generation = 2;
        })),
        "SCHEMA"
    );
    // handoff: everything present, to = from + 1, from != to
    let h = || handoff(50, LFM, "lastfm", B, A, 2, 3, 9);
    assert_eq!(try_change(g(h(), &|x| x.final_seq = None)), "SCHEMA");
    assert_eq!(try_change(g(h(), &|x| x.final_seq = Some(0))), "SCHEMA");
    assert_eq!(try_change(g(h(), &|x| x.handoff_id = None)), "SCHEMA");
    assert_eq!(try_change(g(h(), &|x| x.from_device_id = None)), "SCHEMA");
    assert_eq!(try_change(g(h(), &|x| x.to_generation = 9)), "SCHEMA");
    assert_eq!(try_change(g(h(), &|x| x.to_device_id = dev(B))), "SCHEMA");
    // forced: no handoff_id, final_seq present
    let f = || forced(50, LFM, "lastfm", B, A, 2, 3);
    assert_eq!(
        try_change(g(f(), &|x| x.handoff_id = Some(oid('e', 3)))),
        "SCHEMA"
    );
    assert_eq!(try_change(g(f(), &|x| x.final_seq = None)), "SCHEMA");
    assert_eq!(try_change(g(f(), &|x| x.source = "nope".into())), "SCHEMA");
}

#[test]
fn purge_tombstone_migration_rules() {
    let s = state_at(3); // purge P1 used, lastfm data_epoch 2
    assert_eq!(build(&s, vec![purge(50, 2, LFM, 3)]), "OK");
    assert_eq!(
        build(&s, vec![purge(50, 2, LFM, 2)]),
        "CONTROL_PURGE_INVALID"
    ); // not +1
    assert_eq!(
        build(&s, vec![purge(50, 2, LFM, 4)]),
        "CONTROL_PURGE_INVALID"
    );
    assert_eq!(
        build(&s, vec![purge(50, 1, LFM, 3)]),
        "CONTROL_PURGE_REUSED"
    );
    assert_eq!(
        build(&s, vec![purge(50, 2, 9, 2)]),
        "CONTROL_SOURCE_UNKNOWN"
    );
    assert_eq!(
        build(&s, vec![purge(50, 2, LFM, 3), purge(51, 3, LFM, 4)]),
        "CONTROL_PURGE_INVALID"
    ); // one purge per source and revision
    let mut bad_dev = purge(50, 2, LFM, 3);
    if let ChangeBody::PurgeAuthorize { cutoff, .. } = &mut bad_dev.body {
        cutoff[0].device_id = dev(9);
    }
    assert_eq!(build(&s, vec![bad_dev]), "CONTROL_PURGE_INVALID");
    // The purge must move data_epoch in the sources list too.
    assert_eq!(
        forge(&s, vec![purge(50, 2, LFM, 3)], |_| {}),
        "CONTROL_SOURCE_UNEXPLAINED"
    );
    assert_eq!(
        build(&s, vec![tombstone(50, 9)]),
        "CONTROL_TOMBSTONE_INVALID"
    );
    assert_eq!(build(&s, vec![tombstone(50, LFM)]), "OK");
    // Migration grant.
    assert_eq!(build(&s, vec![migration(50, 2, B, S)]), "OK");
    assert_eq!(
        build(&s, vec![migration(50, 1, B, S)]),
        "CONTROL_MIGRATION_REUSED"
    );
    assert_eq!(
        build(&s, vec![migration(50, 2, B, A)]),
        "CONTROL_MIGRATION_INVALID"
    ); // server must be a server
    assert_eq!(
        build(&s, vec![migration(50, 2, S, S)]),
        "CONTROL_MIGRATION_INVALID"
    );
    assert_eq!(
        build(&s, vec![migration(50, 2, 9, S)]),
        "CONTROL_MIGRATION_INVALID"
    );
    let s4 = state_at(4);
    assert_eq!(
        build(&s4, vec![migration(50, 2, B, S)]),
        "CONTROL_MIGRATION_INVALID"
    ); // revoked uploader
}

#[test]
fn shape_rules_of_the_other_changes() {
    let s = state_at(3);
    let try_change = |ch: Change| code(s.accept(&signed(skeleton(&s, vec![ch]))));
    let mut m = migration(50, 2, B, S);
    if let ChangeBody::MigrationGrant { expires_at, .. } = &mut m.body {
        *expires_at = "tomorrow".into();
    }
    assert_eq!(try_change(m), "SCHEMA");
    let mut m = migration(50, 2, B, S);
    if let ChangeBody::MigrationGrant { authors, .. } = &mut m.body {
        authors.reverse();
    }
    assert_eq!(try_change(m), "SCHEMA");
    // Unknown change type and extra change field.
    let mut doc = skeleton(&s, vec![tombstone(50, LFM)]).to_value();
    doc["changes"][0]["type"] = "frobnicate".into();
    let bytes = |v: &Value| {
        let mut d = v.clone();
        d.as_object_mut()
            .unwrap()
            .insert("signature".into(), encode_b64url(&[0; 64]).into());
        cj(&d).unwrap()
    };
    assert_eq!(code(s.accept(&bytes(&doc))), "UPGRADE_REQUIRED");
    let mut doc = skeleton(&s, vec![tombstone(50, LFM)]).to_value();
    doc["changes"][0]["extra"] = 1.into();
    assert_eq!(code(s.accept(&bytes(&doc))), "SCHEMA");
    // Key length.
    let mut doc = skeleton(&s, vec![admit(50, 9, Role::Desktop)]).to_value();
    doc["changes"][0]["sign_pk"] = encode_b64url(&[1; 31]).into();
    assert_eq!(code(s.accept(&bytes(&doc))), "SCHEMA");
}

#[test]
fn s10_admit_of_a_weak_signing_key_is_rejected() {
    let mut weak = [0u8; 32];
    weak[0] = 1;
    let change = Change {
        id: cid(900),
        body: ChangeBody::Admit {
            device_id: dev(9),
            sign_pk: weak,
            kx_pk: kx_pk(9),
            kx_pq_pk: kx_pq_pk(9),
            role: Role::Desktop,
        },
    };
    assert_eq!(build(&state_at(1), vec![change]), "CONTROL_WEAK_KEY");
}

// ---- K14: history_grant ------------------------------------------------------------------

fn history(id: u64, d: u64, cutoff: &str) -> Change {
    Change {
        id: cid(id),
        body: ChangeBody::HistoryGrant {
            device_id: dev(d),
            cutoff: cutoff.to_owned(),
        },
    }
}

#[test]
fn k14_history_grant_rules() {
    let cutoff = "2026-11-20T09:00:00.000000Z";
    // Golden r5: A active desktop, B revoked, S server, C active desktop (admitted in r5).
    let s = state_at(5);
    assert!(s.history_grant(&dev(C)).is_none());
    let built = s
        .build_next(vec![history(40, C, cutoff)], &owner_seed())
        .unwrap();
    let grant = built.state.history_grant(&dev(C)).unwrap();
    assert_eq!((grant.control_revision, grant.cutoff.as_str()), (6, cutoff));
    assert_eq!(grant.change_id, cid(40));
    // Round trip through the strict parser, canonical bytes, and replay.
    let docs: Vec<Vec<u8>> = chain()
        .iter()
        .map(|b| b.bytes.clone())
        .chain([built.bytes.clone()])
        .collect();
    let replayed = ControlState::replay(anchor(), &docs).unwrap();
    assert_eq!(replayed, built.state);
    // Once per device, for the whole chain.
    assert_eq!(
        build(&built.state, vec![history(41, C, cutoff)]),
        "CONTROL_HISTORY_INVALID"
    );
    assert_eq!(
        build(&s, vec![history(41, C, cutoff), history(42, C, cutoff)]),
        "CONTROL_HISTORY_INVALID"
    );
    // Not for a server, a revoked or an unknown device.
    assert_eq!(
        build(&s, vec![history(43, S, cutoff)]),
        "CONTROL_HISTORY_INVALID"
    );
    assert_eq!(
        build(&s, vec![history(44, B, cutoff)]),
        "CONTROL_HISTORY_INVALID"
    );
    assert_eq!(
        build(&s, vec![history(45, 9, cutoff)]),
        "CONTROL_HISTORY_INVALID"
    );
    // Same revision as the admit is fine; a revoke in the same revision is not.
    let fresh = state_at(1);
    assert_eq!(
        build(
            &fresh,
            vec![admit(50, 7, Role::Desktop), history(51, 7, cutoff)]
        ),
        "OK"
    );
    // Shape: the cutoff is one canonical timestamp.
    for bad in ["", "yesterday", "2026-11-20T09:00:00Z"] {
        assert_eq!(build(&s, vec![history(46, C, bad)]), "SCHEMA", "{bad}");
    }
}

#[test]
fn k14_unknown_change_types_still_wait_for_an_upgrade() {
    // What a build without `history_grant` does with it: its parser knows no such type, so the
    // document is refused as UPGRADE_REQUIRED (here: a type no build knows).
    let built = state_at(5)
        .build_next(
            vec![history(60, C, "2026-11-20T09:00:00.000000Z")],
            &owner_seed(),
        )
        .unwrap();
    let mut value: Value = serde_json::from_slice(&built.bytes).unwrap();
    value["changes"][0]["type"] = Value::String("history_grant_v2".into());
    assert_eq!(
        ControlDoc::from_value(&value).unwrap_err().code(),
        "UPGRADE_REQUIRED"
    );
}

#[test]
fn k48_pq_key_is_required_and_unique() {
    // A device entry (or admit change) without `kx_pq_pk` is a schema error, never a v1 read.
    let text = String::from_utf8(FIXTURES[0].to_vec()).unwrap();
    let key = encode_b64url(&kx_pq_pk(A));
    assert!(text.contains(&format!("\"kx_pq_pk\":\"{key}\"")));
    let missing = text.replace(&format!("\"kx_pq_pk\":\"{key}\","), "");
    assert_ne!(missing, text);
    assert_eq!(
        code(ControlState::new(anchor()).accept(missing.as_bytes())),
        "SCHEMA"
    );
    // A wrong-length key is a schema error too.
    let short = text.replace(&key, &key[..key.len() - 4]);
    assert_eq!(
        code(ControlState::new(anchor()).accept(short.as_bytes())),
        "SCHEMA"
    );
    // Another device may not reuse an ML-KEM key.
    let mut dup = admit(901, 9, Role::Desktop);
    if let ChangeBody::Admit { kx_pq_pk: pk, .. } = &mut dup.body {
        *pk = kx_pq_pk(A);
    }
    assert_eq!(build(&state_at(1), vec![dup]), "CONTROL_DUPLICATE_KEY");
}
