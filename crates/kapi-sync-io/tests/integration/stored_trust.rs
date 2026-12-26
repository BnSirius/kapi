//! The real `Trust` (persisted control chain + stored group keys) between two synthetic
//! vaults: genesis on A, admission of B through a builder-made control revision, export →
//! import, and an owner-authorized purge that propagates. Pairing UX is out of scope: B's
//! anchor, control documents and `G[1]` are handed over directly. No real data or service.
use kapi_crypto::Key;
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::sync_control::{self as control, ControlOutcome};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::control::{new_change_id, Change, ChangeBody, ControlState, Role, TrustAnchor};
use kapi_sync::model::{Authorization, Purge, PurgeScope, Target};
use kapi_sync::packet::packet_key;
use kapi_sync_io::{
    Check, ExportConfig, Exporter, Importer, Keys, Outcome, StoredTrust, SystemClock, Wait,
};
use serde_json::json;
use std::sync::Arc;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const AT: &str = "2026-11-18T10:00:00Z";

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
}
impl Node {
    fn new(device: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (vault, recovery) = Vault::create(
            dir.path().join("data"),
            "synthetic-password-1",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(device.to_owned()),
        )
        .unwrap();
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            db: Arc::new(db),
        }
    }
    fn reopen(&mut self) {
        let path = self.db.path().to_path_buf();
        self.db.close();
        self.db = Arc::new(Database::open(self.vault.clone(), path).unwrap());
    }
    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }
    fn ingest(&self) -> Ingest {
        let at = Utc::parse(AT).unwrap();
        let clock: Clock = Arc::new(move || at);
        Ingest::with_clock(self.db.clone(), clock)
    }
    fn control_docs(&self) -> Vec<Vec<u8>> {
        self.db.read(control::documents).unwrap()
    }
    fn state(&self) -> ControlState {
        self.db.read(control::load_state).unwrap().unwrap()
    }
    /// Seal everything queued and return the packet bytes in order.
    fn export(&self) -> Vec<Vec<u8>> {
        let (group_key, keys) = self
            .db
            .read(|c| Ok((control::group_keys(c)?, control::device_keys(c)?.unwrap())))
            .unwrap();
        let packet = packet_key(&group_key[&1]).unwrap();
        let exporter = Exporter::new(Arc::new(SystemClock), ExportConfig::default());
        exporter
            .produce_all(
                &self.db,
                &Keys {
                    packet_key: &packet,
                    signing_seed: &keys.sign_seed,
                },
                true,
            )
            .unwrap();
        self.db
            .read(|c| {
                c.all(
                    "SELECT packet FROM sync_packets ORDER BY first_seq",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
    }
}

fn event(index: u32) -> Event {
    Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "listen", "source": "lastfm", "device_id": A,
        "dedup_key": format!("lastfm:k-{index}"), "title": format!("Parça {index}"),
        "subtitle": "Örnek Grup", "started_at": "2026-11-18T09:00:00Z", "duration_s": 30,
        "meta": {"artist": "Örnek Grup"}}))
    .unwrap()
}

/// A is the owner after genesis; B is admitted by a builder-made revision 2 and holds the
/// anchor, both control documents and `G[1]`.
struct Pair {
    a: Node,
    b: Node,
    lastfm: String,
    importer: Importer,
}
fn pair() -> Pair {
    let a = Node::new(A);
    let b = Node::new(B);
    let at = Utc::parse(AT).unwrap();
    let g =
        control::create_group(&a.db, &a.vault, &a.recovery, control::Role::Desktop, at).unwrap();
    let lastfm = g
        .sources
        .iter()
        .find(|s| s.1 == "lastfm")
        .unwrap()
        .0
        .clone();
    // B: own device keys and the out-of-band pinned anchor (full owner key).
    let b_keys =
        b.db.transaction(|c| {
            let anchor = TrustAnchor::new(&g.group_id, g.owner_pk).unwrap();
            control::pin_anchor(c, &anchor, at)?;
            let keys = control::ensure_device_keys(c, at)?;
            Ok((keys.sign_pk(), keys.kx_pk(), keys.kx_pq_pk()))
        })
        .unwrap();
    // A admits B (builder), stores the revision, B receives revisions 1 and 2.
    let admit = Change {
        id: new_change_id().unwrap(),
        body: ChangeBody::Admit {
            device_id: B.into(),
            sign_pk: b_keys.0,
            kx_pk: b_keys.1,
            kx_pq_pk: b_keys.2,
            role: Role::Desktop,
        },
    };
    a.db.transaction(|c| control::owner_commit(c, vec![admit], at))
        .unwrap();
    let g1 = a.db.read(control::group_keys).unwrap();
    b.db.transaction(|c| control::put_group_key(c, 1, &g1[&1], at))
        .unwrap();
    for doc in a.control_docs() {
        let outcome =
            b.db.transaction(|c| control::accept_control(c, &doc, at))
                .unwrap();
        assert!(matches!(outcome, ControlOutcome::Advanced { .. }));
    }
    Pair {
        a,
        b,
        lastfm,
        importer: Importer::new(Arc::new(SystemClock)),
    }
}
impl Pair {
    fn trust_b(&self) -> StoredTrust {
        StoredTrust::load(&self.b.db).unwrap().unwrap()
    }
    fn import(&self, packet: &[u8]) -> Outcome {
        self.importer
            .accept(&self.b.db, &self.trust_b(), packet)
            .unwrap()
    }
}

#[test]
fn export_to_import_round_trip_with_the_real_trust() {
    let p = pair();
    p.a.ingest()
        .submit_events(&[event(1), event(2), event(3)])
        .unwrap();
    let packets = p.a.export();
    assert_eq!(packets.len(), 1);
    assert_eq!(p.b.count("events"), 0);
    assert!(matches!(p.import(&packets[0]), Outcome::Applied(_)));
    assert_eq!(p.b.count("events WHERE source = 'lastfm'"), 3);
    // Same packet again: no side effect.
    assert!(matches!(p.import(&packets[0]), Outcome::Duplicate(_)));
    assert_eq!(p.b.count("events"), 3);
    // The trust is rebuilt from the database: reopen B and import a second packet.
    let mut p = p;
    p.a.ingest().submit_events(&[event(4)]).unwrap();
    let second = p.a.export().pop().unwrap();
    p.b.reopen();
    assert!(matches!(p.import(&second), Outcome::Applied(_)));
    assert_eq!(p.b.count("events"), 4);
}

#[test]
fn unknown_author_waits_for_control_then_applies_after_the_chain_arrives() {
    let p = pair();
    // A third vault knows the anchor but has no control documents yet.
    let late = Node::new("cccccccc-cccc-4ccc-8ccc-cccccccccccc");
    let at = Utc::parse(AT).unwrap();
    let state = p.a.state();
    late.db
        .transaction(|c| {
            control::pin_anchor(c, state.anchor(), at)?;
            control::put_group_key(c, 1, &p.a.db.read(control::group_keys)?[&1], at)
        })
        .unwrap();
    p.a.ingest().submit_events(&[event(1)]).unwrap();
    let packet = p.a.export().remove(0);
    let trust = StoredTrust::load(&late.db).unwrap().unwrap();
    assert_eq!(trust.control_revision(), 0);
    assert_eq!(
        p.importer.accept(&late.db, &trust, &packet).unwrap(),
        Outcome::Waiting(Wait::Control)
    );
    for doc in p.a.control_docs() {
        late.db
            .transaction(|c| control::accept_control(c, &doc, at))
            .unwrap();
    }
    let trust = StoredTrust::load(&late.db).unwrap().unwrap();
    assert!(matches!(
        p.importer.accept(&late.db, &trust, &packet).unwrap(),
        Outcome::Applied(_)
    ));
    assert_eq!(late.count("events"), 1);
}

#[test]
fn authorized_purge_propagates_and_the_importer_applies_it() {
    let p = pair();
    p.a.ingest().submit_events(&[event(1), event(2)]).unwrap();
    p.a.export().into_iter().for_each(|packet| {
        assert!(matches!(p.import(&packet), Outcome::Applied(_)));
    });
    assert_eq!(p.b.count("events"), 2);
    // Owner A purges the source: control revision 3 + purge record in one transaction.
    p.a.ingest().delete_source_data("lastfm").unwrap();
    assert_eq!(p.a.count("events"), 0);
    assert_eq!(p.a.state().head_revision(), 3);
    let packets = p.a.export();
    let purge_packet = packets.last().unwrap();
    // B has not received revision 3: the authorization is unknown → WAIT_CONTROL.
    assert_eq!(p.import(purge_packet), Outcome::Waiting(Wait::Control));
    assert_eq!(p.b.count("events"), 2);
    let at = Utc::parse(AT).unwrap();
    let rev3 = p.a.control_docs().remove(2);
    assert_eq!(
        p.b.db
            .transaction(|c| control::accept_control(c, &rev3, at))
            .unwrap(),
        ControlOutcome::Advanced { revision: 3 }
    );
    // B's source version follows the chain (epoch 2) through the projection.
    assert_eq!(p.b.state().source_owner(&p.lastfm).unwrap().2, 2);
    let applied = p.importer.drain_pending(&p.b.db, &p.trust_b()).unwrap();
    assert_eq!(applied, 1);
    assert_eq!(p.b.count("events WHERE source = 'lastfm'"), 0);
    assert_eq!(p.b.count("sync_purge_fences"), 1);
    assert_eq!(
        p.b.count("sync_peer_state WHERE author = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'"),
        1
    );
}

#[test]
fn trust_lookups_follow_the_chain_and_check_exact_authorizations() {
    let p = pair();
    let trust = p.trust_b();
    assert_eq!(trust.group_id(), p.a.state().group_id());
    assert_eq!(trust.control_revision(), 2);
    let a = trust.device(A).unwrap();
    assert_eq!(a.status, kapi_sync_io::DeviceStatus::Active);
    assert_eq!(a.role, kapi_sync_io::DeviceRole::Member);
    assert!(trust.device(B).is_some());
    assert!(trust
        .device("dddddddd-dddd-4ddd-8ddd-dddddddddddd")
        .is_none());
    assert!(trust.packet_key(1).is_some());
    assert!(trust.packet_key(2).is_none()); // WAIT_KEY
    let source = trust.source(&p.lastfm).unwrap();
    assert_eq!(
        (
            source.provider.as_str(),
            source.generation,
            source.data_epoch
        ),
        ("lastfm", 1, 1)
    );
    let owner = trust.generation_owner(&p.lastfm, 1).unwrap();
    assert_eq!((owner.device_id.as_str(), owner.last_seq), (A, None));
    assert!(trust.generation_owner(&p.lastfm, 2).is_none());

    // Owner authorizations: exact match only.
    let at = Utc::parse(AT).unwrap();
    let target = Target::Event {
        dedup_key: "lastfm:k-1".into(),
    };
    let scope = PurgeScope {
        source_id: p.lastfm.clone(),
        device_id: None,
        from: None,
        to: Some(at.timestamp()),
    };
    let (tomb, purge_auth) =
        p.a.db
            .transaction(|c| {
                Ok((
                    control::authorize_tombstone(c, &p.lastfm, &target, at)?,
                    control::authorize_purge(
                        c,
                        "99999999-9999-4999-8999-999999999999",
                        &scope,
                        2,
                        &[],
                        at,
                    )?,
                ))
            })
            .map_err(|e| e.to_string())
            .unwrap();
    for doc in p.a.control_docs().into_iter().skip(2) {
        p.b.db
            .transaction(|c| control::accept_control(c, &doc, at))
            .unwrap();
    }
    let trust = p.trust_b();
    assert_eq!(
        trust.tombstone_authorized(&tomb, &p.lastfm, &target),
        Check::Yes
    );
    let other = Target::Event {
        dedup_key: "lastfm:k-2".into(),
    };
    assert_eq!(
        trust.tombstone_authorized(&tomb, &p.lastfm, &other),
        Check::No
    );
    assert_eq!(trust.tombstone_authorized(&tomb, A, &target), Check::No);
    let future = Authorization {
        control_revision: 99,
        change_id: tomb.change_id.clone(),
    };
    assert_eq!(
        trust.tombstone_authorized(&future, &p.lastfm, &target),
        Check::Unknown
    );
    let purge = Purge {
        purge_id: "99999999-9999-4999-8999-999999999999".into(),
        scope: scope.clone(),
        new_data_epoch: 2,
        cutoff: vec![],
        authorization: purge_auth.clone(),
    };
    assert_eq!(
        trust.purge_authorized(&purge_auth, &p.lastfm, &purge),
        Check::Yes
    );
    let mut wrong = purge.clone();
    wrong.new_data_epoch = 3;
    assert_eq!(
        trust.purge_authorized(&purge_auth, &p.lastfm, &wrong),
        Check::No
    );
    let mut wrong = purge.clone();
    wrong.scope.to = None;
    assert_eq!(
        trust.purge_authorized(&purge_auth, &p.lastfm, &wrong),
        Check::No
    );
    let mut wrong = purge;
    wrong.purge_id = "88888888-8888-4888-8888-888888888888".into();
    assert_eq!(
        trust.purge_authorized(&purge_auth, &p.lastfm, &wrong),
        Check::No
    );
}

#[test]
fn a_recorded_fork_makes_every_lookup_unknown_and_nothing_applies() {
    let p = pair();
    p.a.ingest().submit_events(&[event(1)]).unwrap();
    let packet = p.a.export().remove(0);
    // Owner equivocates: another validly signed revision 2 reaches B.
    let seed: Key = control::owner_root_from_recovery(&p.a.db, &p.a.vault, &p.a.recovery).unwrap();
    let docs = p.a.control_docs();
    let at_1 = ControlState::replay(p.a.state().anchor().clone(), &docs[..1]).unwrap();
    let evil = at_1
        .build_next(
            vec![Change {
                id: new_change_id().unwrap(),
                body: ChangeBody::Admit {
                    device_id: "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into(),
                    sign_pk: [9; 32],
                    kx_pk: [10; 32],
                    kx_pq_pk: [11; 1184],
                    role: Role::Desktop,
                },
            }],
            &seed,
        )
        .unwrap();
    let at = Utc::parse(AT).unwrap();
    assert_eq!(
        p.b.db
            .transaction(|c| control::accept_control(c, &evil.bytes, at))
            .unwrap(),
        ControlOutcome::Fork
    );
    let trust = p.trust_b();
    assert!(trust.halted());
    assert!(trust.device(A).is_none());
    assert!(trust.packet_key(1).is_none());
    assert!(trust.source(&p.lastfm).is_none());
    assert_eq!(p.import(&packet), Outcome::Waiting(Wait::Control));
    assert_eq!(p.b.count("events"), 0);
}
