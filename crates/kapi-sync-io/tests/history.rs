//! K14: the cloud events a joiner collected before it joined reach the group (owner, third
//! device) once the owner signed a `history_grant`. Synthetic vaults, in-process loopback
//! transport: no socket, no real data, no service.
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_history as history;
use kapi_store::sync_outbox::{self as outbox, NewRecord, SourceRef};
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::canonical::cj;
use kapi_sync::model::{Body, EventPut};
use kapi_sync_io::worker::PushHandle;
use kapi_sync_io::{
    receive_control, receive_packet, serve_pull, Clock, Importer, Outcome, PushFail, PushGate,
    PushKind, PushLimits, PushReply, PushTransport, StoredTrust, SyncWorker, SystemClock,
    WorkerConfig,
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const V: &str = "55555555-5555-4555-8555-555555555555";

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    id: &'static str,
}
impl Node {
    fn new(id: &'static str) -> Self {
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
            &move || Ok(id.to_owned()),
        )
        .unwrap();
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            db: Arc::new(db),
            id,
        }
    }
    fn enable(&self) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = Utc::now();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, now)?;
                sync_state::start_baselines(c, now)
            })
            .unwrap();
    }
    fn ingest(&self) -> Ingest {
        let clock: IngestClock = Arc::new(Utc::now);
        Ingest::with_clock(self.db.clone(), clock)
    }
    /// A Last.fm listen with an upstream key shared between devices (`n`), `days` days ago.
    fn listen(&self, n: u32, days: i64, seconds: i64) -> Event {
        self.event("lastfm", n, days, seconds, self.id)
    }
    fn event(&self, source: &str, n: u32, days: i64, seconds: i64, device: &str) -> Event {
        // The same upstream record has the same start on every device (a day boundary base).
        const DAY: i64 = 86_400_000_000;
        let base = Utc::now().micros().div_euclid(DAY) * DAY;
        let at = Utc::from_micros(base - days * DAY + i64::from(n) * 1_000_000)
            .unwrap()
            .timestamp();
        let meta = if source == "trakt" {
            json!({})
        } else {
            json!({"artist": "Örnek Grup"})
        };
        Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": source, "device_id": device,
            "dedup_key": format!("{source}:acct:{n}"), "title": format!("Parça {n}"),
            "subtitle": "Örnek Grup", "started_at": at, "duration_s": seconds,
            "meta": meta}))
        .unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }
    fn lastfm(&self) -> i64 {
        self.count("events WHERE source = 'lastfm'")
    }
    fn lastfm_distinct(&self) -> i64 {
        self.count("(SELECT DISTINCT dedup_key FROM events WHERE source = 'lastfm')")
    }
    fn seconds_of(&self, n: u32) -> i64 {
        self.db
            .query_row(
                "SELECT duration_s FROM events WHERE dedup_key = ?",
                [format!("lastfm:acct:{n}")],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn set_target(&self, server: &str) {
        self.db
            .transaction(|c| {
                sync_state::set_push_target(
                    c,
                    &PushTarget {
                        url: "https://kapi.example.test".into(),
                        server_device_id: server.into(),
                    },
                )
            })
            .unwrap();
    }
    fn history(&self) -> Option<history::Status> {
        self.db.read(history::status).unwrap()
    }
    fn idle(&self) -> bool {
        self.count("sync_outbox") == 0
            && self.count("sync_packets WHERE publication_state = 'sealed'") == 0
    }
}

fn pair(owner: &Node, joiner: &Node) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        "Cihaz",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(&owner.db, &started.request, now).unwrap();
    let offer = pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now,
    )
    .unwrap();
    let confirm = pairing::join_confirm(&joiner.db, &offer, now).unwrap();
    let done = pairing::owner_finalize(&owner.db, &confirm, now).unwrap();
    pairing::join_finish(&joiner.db, &done.complete, now).unwrap();
}

/// The receiving end in process: what the HTTP route does, without HTTP.
struct Loopback {
    server: Arc<Database>,
    gate: PushGate,
    importer: Importer,
    clock: Arc<dyn Clock>,
    /// Every packet that went over the wire (for the replay test).
    seen: Mutex<Vec<Vec<u8>>>,
}
impl Loopback {
    /// No rate limit: the receiver's real limits (2 requests/s, 8 MiB/min per device) only slow
    /// a big history down (and make a tight test loop flaky); they are tested in `push.rs`.
    fn new(server: &Node) -> Arc<Self> {
        Self::with_limits(
            server,
            PushLimits {
                device_rate: 1e9,
                device_burst: 1e9,
                device_bytes_per_min: u64::MAX / 2,
                global_bytes_per_min: u64::MAX / 2,
                global_in_flight: 64,
                ..PushLimits::default()
            },
        )
    }
    fn with_limits(server: &Node, limits: PushLimits) -> Arc<Self> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Arc::new(Self {
            server: server.db.clone(),
            gate: PushGate::new(limits),
            importer: Importer::new(clock.clone()),
            clock,
            seen: Mutex::new(Vec::new()),
        })
    }
}
impl PushTransport for Loopback {
    fn get(&self, _url: &str, path: &str, auth: &str, _max: usize) -> Result<PushReply, PushFail> {
        Ok(
            match serve_pull(&self.server, &*self.clock, &self.gate, Some(auth), path) {
                Ok(reply) => PushReply {
                    status: 200,
                    body: reply.body,
                    retry_after: None,
                },
                Err(r) => PushReply {
                    status: r.status,
                    body: r.body().to_string().into_bytes(),
                    retry_after: r.retry_after,
                },
            },
        )
    }
    fn post(&self, _url: &str, kind: PushKind, body: &[u8]) -> Result<PushReply, PushFail> {
        let (status, value, retry_after) = match kind {
            PushKind::Packet => {
                self.seen.lock().unwrap().push(body.to_vec());
                match receive_packet(&self.server, &self.importer, &*self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            PushKind::Control => {
                match receive_control(&self.server, &self.importer, &self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            PushKind::Capsule => (404, json!({"code": "NOT_USED"}), None),
        };
        Ok(PushReply {
            status,
            body: value.to_string().into_bytes(),
            retry_after,
        })
    }
}

fn worker(node: &Node, wire: &Arc<Loopback>) -> SyncWorker {
    SyncWorker::new(
        node.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            push: Some(PushHandle(wire.clone() as Arc<dyn PushTransport>)),
            ..WorkerConfig::default()
        },
    )
}
/// Ticks until `done` or the bounded number of rounds ran out.
fn drive(w: &mut SyncWorker, rounds: usize, done: impl Fn() -> bool) {
    for _ in 0..rounds {
        let report = w.tick();
        assert_eq!(report.error, None, "{report:?}");
        if done() {
            return;
        }
    }
    assert!(done(), "not finished after {rounds} rounds");
}

/// Owner `a` signs the history grants (its worker tick) and delivers the control chain to `to`.
fn grant(a: &Node, to: &Node) -> SyncWorker {
    a.set_target(to.id);
    let mut w = worker(a, &Loopback::new(to));
    // The grant revision is written at the end of the first tick and delivered by the second.
    for _ in 0..2 {
        let report = w.tick();
        assert_eq!(report.error, None, "{report:?}");
    }
    w
}

/// Joiner `b` runs its worker against `to` until the job is done and everything is delivered.
fn publish(b: &Node, to: &Node) -> SyncWorker {
    b.set_target(to.id);
    let mut w = worker(b, &Loopback::new(to));
    drive(&mut w, 60, || {
        b.history().is_some_and(|h| h.state == "done") && b.idle()
    });
    // One more round: the receipts that cleared the queue are in.
    w.tick();
    w
}

fn rig() -> (Node, Node) {
    let owner = Node::new(A);
    owner.enable();
    let joiner = Node::new(B);
    (owner, joiner)
}

#[test]
fn pre_join_history_reaches_the_owner_and_a_third_device_without_double_counting() {
    // Owner A never connected Last.fm; laptop B collected 1..=5 before it joined; V is a third
    // device that joins A as well.
    let (a, b) = rig();
    let v = Node::new(V);
    b.ingest()
        .submit_events(&(1..=5).map(|n| b.listen(n, 3, 30)).collect::<Vec<_>>())
        .unwrap();
    pair(&a, &b);
    pair(&a, &v);
    assert_eq!(b.history(), None, "the worker has not run: nothing started");

    // The grants came with the admissions (one revision each); the owner delivers the chain.
    let mut wa = grant(&a, &v);
    assert_eq!(
        a.count("sync_controls"),
        3,
        "genesis, B (admit + grant), V (admit + grant)"
    );
    let state = StoredTrust::load(&a.db).unwrap().unwrap();
    assert!(state.state().history_grant(B).is_some());
    assert!(state.state().history_grant(V).is_some());
    assert!(
        state.state().history_grant(A).is_none(),
        "the owner owns the sources: no grant for itself"
    );

    // B publishes to the owner.
    publish(&b, &a);
    let job = b.history().unwrap();
    assert_eq!(
        (job.state, job.total, job.pending, job.sent),
        ("done", 5, 0, 5)
    );
    assert_eq!(a.lastfm(), 5, "the owner holds all of B's pre-join listens");
    assert_eq!(a.lastfm_distinct(), 5);
    // Re-running changes nothing: the job is done for good and B's own copy stays whole.
    let before = b.history();
    publish(&b, &a);
    assert_eq!(b.history(), before);
    assert_eq!(a.lastfm(), 5);
    assert_eq!(b.lastfm(), 5);
    assert!(!b.db.transaction(|c| history::start(c, Utc::now())).unwrap());

    // The third device gets the same events, from B's own stream (and the owner's updates).
    wa.tick();
    publish(&b, &v);
    assert_eq!(v.lastfm(), 5);
    assert_eq!(v.lastfm_distinct(), 5);

    // The owner collects the same account later and extends a history event: its record names
    // B as the origin of the event, which the other device must still accept.
    let mut longer = a.listen(3, 3, 90);
    longer.device_id = A.to_owned();
    a.ingest().submit_events(&[longer]).unwrap();
    assert_eq!(a.seconds_of(3), 90);
    wa.tick();
    wa.tick();
    assert_eq!(
        v.seconds_of(3),
        90,
        "the owner's update is not stale and not refused"
    );
    assert_eq!(v.lastfm(), 5);
}

#[test]
fn overlapping_history_is_insert_only_and_unions_by_upstream_key() {
    // Owner A holds 1..=3 (30 s); laptop B holds 2..=4 with other lengths and ids.
    let a = Node::new(A);
    a.ingest()
        .submit_events(&(1..=3).map(|n| a.listen(n, 3, 30)).collect::<Vec<_>>())
        .unwrap();
    a.enable();
    let b = Node::new(B);
    b.ingest()
        .submit_events(&(2..=4).map(|n| b.listen(n, 3, 999)).collect::<Vec<_>>())
        .unwrap();
    pair(&a, &b);
    grant(&a, &b);
    publish(&b, &a);
    // Union 1..=4, every key once; the owner's own events kept their length and first writer.
    assert_eq!(a.lastfm(), 4);
    assert_eq!(a.lastfm_distinct(), 4);
    assert_eq!(a.seconds_of(2), 30);
    assert_eq!(a.seconds_of(3), 30);
    assert_eq!(
        a.seconds_of(4),
        999,
        "the joiner-only listen arrived as it was"
    );
    // B: its history job sent only what the group lacked once the owner's stream was known;
    // either way the totals converge without a duplicate.
    let mut wa = grant(&a, &b);
    drive(&mut wa, 30, || a.idle());
    assert_eq!(b.lastfm_distinct(), b.lastfm());
    assert_eq!(b.lastfm(), 4);
}

/// A record the joiner's exporter will sign: `body` for `provider`'s source at its current
/// generation (what a malicious or buggy member could queue).
fn queue_event(node: &Node, provider: &str, event: &Event) {
    let (source_id, generation, epoch): (String, i64, i64) = node
        .db
        .query_row(
            "SELECT source_id, owner_generation, data_epoch FROM sync_source_versions \
             WHERE source = ?",
            [provider],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let payload = cj(&Body::EventPut(EventPut {
        event: event.clone(),
    })
    .to_value())
    .unwrap();
    node.db
        .transaction(|c| {
            outbox::append(
                c,
                &NewRecord {
                    op_id: &outbox::new_op_id()?,
                    record_type: "event.put",
                    version: 1,
                    source: Some(SourceRef {
                        source_id: &source_id,
                        owner_generation: generation as u64,
                        data_epoch: epoch as u64,
                    }),
                    payload: &payload,
                    at: Utc::now(),
                },
            )?;
            Ok(())
        })
        .unwrap();
}

/// A granted joiner `b` (no history of its own), then `queue` runs, then one worker round
/// against the owner. Returns the round's report error and the owner's Last.fm count.
fn attack(queue: impl FnOnce(&Node, &Node)) -> (Option<&'static str>, i64, Node) {
    let (a, b) = rig();
    pair(&a, &b);
    grant(&a, &b);
    let mut w = publish(&b, &a);
    assert_eq!(b.history().unwrap().total, 0);
    queue(&a, &b);
    let report = w.tick();
    let lastfm = a.lastfm();
    (report.error, lastfm, a)
}

#[test]
fn a_valid_history_record_from_the_harness_is_applied() {
    // Positive control for the attack tests below: the same crafted path with a legitimate
    // pre-cutoff event of the author itself does go through.
    let (error, lastfm, _a) = attack(|_a, b| queue_event(b, "lastfm", &b.listen(1, 2, 30)));
    assert_eq!(error, None);
    assert_eq!(lastfm, 1);
}

#[test]
fn history_cannot_reach_another_source_the_future_or_another_device() {
    // After the grant's cutoff (the grant moment plus an hour): rejected, nothing applied.
    let (error, lastfm, _a) = attack(|_a, b| queue_event(b, "lastfm", &b.listen(1, -2, 30)));
    assert!(error.is_some(), "a future-dated 'history' event is refused");
    assert_eq!(lastfm, 0);
    // Another provider's event under Last.fm's source id: the source/provider binding.
    let (error, lastfm, a) = attack(|_a, b| {
        queue_event(b, "lastfm", &b.event("trakt", 1, 2, 30, B));
    });
    assert!(error.is_some());
    assert_eq!(lastfm, 0);
    assert_eq!(a.count("events"), 0);
    // An event that claims another device (the owner) as its writer.
    let (error, lastfm, _a) =
        attack(|a, b| queue_event(b, "lastfm", &b.event("lastfm", 1, 2, 30, a.id)));
    assert!(error.is_some(), "a member cannot write as another device");
    assert_eq!(lastfm, 0);
}

/// A trust that knows no `history_grant` (what a build or a chain without one answers).
struct NoHistory(StoredTrust);
impl kapi_sync_io::Trust for NoHistory {
    fn group_id(&self) -> String {
        self.0.group_id()
    }
    fn control_revision(&self) -> u64 {
        self.0.control_revision()
    }
    fn device(&self, id: &str) -> Option<kapi_sync_io::DeviceTrust> {
        self.0.device(id)
    }
    fn packet_key(&self, epoch: u64) -> Option<kapi_crypto::Key> {
        self.0.packet_key(epoch)
    }
    fn source(&self, id: &str) -> Option<kapi_sync_io::SourceTrust> {
        self.0.source(id)
    }
    fn generation_owner(&self, id: &str, g: u64) -> Option<kapi_sync_io::GenerationOwner> {
        self.0.generation_owner(id, g)
    }
    fn tombstone_authorized(
        &self,
        a: &kapi_sync::model::Authorization,
        s: &str,
        t: &kapi_sync::model::Target,
    ) -> kapi_sync_io::Check {
        self.0.tombstone_authorized(a, s, t)
    }
    fn purge_authorized(
        &self,
        a: &kapi_sync::model::Authorization,
        s: &str,
        p: &kapi_sync::model::Purge,
    ) -> kapi_sync_io::Check {
        self.0.purge_authorized(a, s, p)
    }
    fn handoff_granted(
        &self,
        s: &str,
        h: &kapi_sync::model::SourceHandoff,
        a: &str,
        q: u64,
    ) -> kapi_sync_io::Check {
        self.0.handoff_granted(s, h, a, q)
    }
}

#[test]
fn without_a_grant_a_member_still_cannot_write_a_cloud_source() {
    let (a, b) = rig();
    let v = Node::new(V);
    pair(&a, &b);
    pair(&a, &v);
    grant(&a, &v);
    // Both receivers hold B's stream so far; then B queues one Last.fm event and the packet is
    // captured on its way to the owner.
    publish(&b, &a);
    publish(&b, &v);
    queue_event(&b, "lastfm", &b.listen(1, 2, 30));
    b.set_target(a.id);
    let wire = Loopback::new(&a);
    let mut w = worker(&b, &wire);
    w.tick();
    let bytes = wire
        .seen
        .lock()
        .unwrap()
        .last()
        .expect("B sent its record")
        .clone();
    assert_eq!(a.lastfm(), 1, "with the grant the owner applied it");
    // The same bytes at V: under the chain's grant they are history and apply; under a trust
    // that knows no grant (an old chain, a build without the type) the member is refused.
    let importer = Importer::new(Arc::new(SystemClock));
    let plain = NoHistory(StoredTrust::load(&v.db).unwrap().unwrap());
    let refused = importer.accept(&v.db, &plain, &bytes);
    assert!(
        matches!(refused, Err(kapi_sync_io::Error::Unauthorized)),
        "{refused:?}"
    );
    assert_eq!(v.lastfm(), 0);
    let real = StoredTrust::load(&v.db).unwrap().unwrap();
    assert!(matches!(
        importer.accept(&v.db, &real, &bytes),
        Ok(Outcome::Applied(_))
    ));
    assert_eq!(v.lastfm(), 1);
}

#[test]
fn a_device_admitted_before_k14_gets_its_grant_from_the_owner_command() {
    let (a, _b) = rig();
    let legacy = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
    a.db.transaction(|c| {
        control::owner_commit(
            c,
            vec![kapi_sync::control::Change {
                id: kapi_sync::control::new_change_id().unwrap(),
                body: kapi_sync::control::ChangeBody::Admit {
                    device_id: legacy.to_owned(),
                    sign_pk: kapi_crypto::signing_public_key(&kapi_crypto::Key::random().unwrap()),
                    kx_pk: kapi_crypto::kx_public_key(&kapi_crypto::Key::random().unwrap()),
                    kx_pq_pk: *kapi_crypto::pq::MlKemKeypair::generate()
                        .unwrap()
                        .public_key(),
                    role: kapi_sync::control::Role::Desktop,
                },
            }],
            Utc::now(),
        )
    })
    .unwrap();
    assert_eq!(
        a.db.read(control::devices_without_history).unwrap(),
        [legacy]
    );
    let revision = a.count("sync_controls");
    assert_eq!(
        a.db.transaction(|c| control::owner_grant_missing_history(c, Utc::now()))
            .unwrap(),
        1
    );
    assert_eq!(a.count("sync_controls"), revision + 1);
    let trust = StoredTrust::load(&a.db).unwrap().unwrap();
    assert!(trust.state().history_grant(legacy).is_some());
    // Idempotent: nothing left to grant, nothing written.
    assert_eq!(
        a.db.transaction(|c| control::owner_grant_missing_history(c, Utc::now()))
            .unwrap(),
        0
    );
    assert_eq!(a.count("sync_controls"), revision + 1);
}

#[test]
fn a_member_that_announced_its_leave_cannot_publish_history() {
    let (a, b) = rig();
    pair(&a, &b);
    grant(&a, &b);
    let mut w = publish(&b, &a);
    // The leave record is the last of the author's chain; whatever follows is refused.
    b.db.transaction(|c| {
        outbox::append(
            c,
            &NewRecord {
                op_id: &outbox::new_op_id()?,
                record_type: "device.leave",
                version: 1,
                source: None,
                payload: b"{}",
                at: Utc::now(),
            },
        )?;
        Ok(())
    })
    .unwrap();
    drive(&mut w, 10, || b.idle());
    queue_event(&b, "lastfm", &b.listen(1, 2, 30));
    let report = w.tick();
    assert!(report.error.is_some(), "{report:?}");
    assert_eq!(a.lastfm(), 0);
}

#[test]
fn a_replayed_history_packet_is_a_duplicate_not_a_second_copy() {
    let (a, b) = rig();
    b.ingest()
        .submit_events(&(1..=3).map(|n| b.listen(n, 3, 30)).collect::<Vec<_>>())
        .unwrap();
    pair(&a, &b);
    grant(&a, &b);
    let wire = Loopback::new(&a);
    b.set_target(a.id);
    let mut w = worker(&b, &wire);
    drive(&mut w, 60, || {
        b.history().is_some_and(|h| h.state == "done") && b.idle()
    });
    assert_eq!(a.lastfm(), 3);
    let packets = wire.seen.lock().unwrap().clone();
    assert!(!packets.is_empty());
    let trust = StoredTrust::load(&a.db).unwrap().unwrap();
    let importer = Importer::new(Arc::new(SystemClock));
    for packet in &packets {
        match importer.accept(&a.db, &trust, packet) {
            Ok(Outcome::Duplicate(_)) => {}
            other => panic!("replay must be a duplicate, got {other:?}"),
        }
    }
    assert_eq!(a.lastfm(), 3);
}

#[test]
fn a_leaving_member_never_starts_a_history_job_it_did_not_have() {
    let (a, b) = rig();
    b.ingest().submit_events(&[b.listen(1, 3, 30)]).unwrap();
    pair(&a, &b);
    // The grant exists, the job has not begun; a leave in progress keeps it from beginning.
    grant(&a, &b);
    b.db.transaction(|c| c.put_setting_json(kapi_store::sync_leave::LEAVE_KEY, &json!({})))
        .unwrap();
    assert!(!b.db.read(history::start_pending).unwrap());
    assert_eq!(b.history(), None);
}

/// Joiner `b` collected `total` listens (one per upstream key) before the join; they go out in
/// bounded chunks and arrive whole.
fn big_history(total: u32) {
    let (a, b) = rig();
    for start in (1..=total).step_by(2_000) {
        let batch: Vec<Event> = (start..(start + 2_000).min(total + 1))
            .map(|n| b.listen(n, 3, 30))
            .collect();
        b.ingest().submit_events(&batch).unwrap();
    }
    assert_eq!(b.lastfm(), i64::from(total));
    pair(&a, &b);
    grant(&a, &b);
    b.set_target(a.id);
    let mut w = worker(&b, &Loopback::new(&a));
    let mut most_steps = 0;
    let mut peak_queue = 0;
    for _ in 0..4_000 {
        let report = w.tick();
        assert_eq!(report.error, None, "{report:?}");
        // One tick advances at most `baseline_steps` chunks of at most 256 rows.
        most_steps = most_steps.max(report.history_steps);
        peak_queue = peak_queue.max(b.count("sync_outbox"));
        if b.history().is_some_and(|h| h.state == "done") && b.idle() {
            break;
        }
    }
    let job = b.history().unwrap();
    assert_eq!(
        (job.state, job.total, job.pending, job.sent),
        ("done", u64::from(total), 0, u64::from(total))
    );
    assert!(most_steps <= WorkerConfig::default().baseline_steps);
    assert!(peak_queue <= 100_000, "the outbox stays within its budget");
    assert_eq!(a.lastfm(), i64::from(total));
    assert_eq!(a.lastfm_distinct(), i64::from(total));
}

#[test]
fn a_big_history_goes_out_in_bounded_chunks() {
    big_history(10_000);
}

/// The size the decision named; about two minutes in a debug build.
#[test]
#[ignore = "50 000 olay, yaklaşık iki dakika: cargo test -- --ignored"]
fn a_fifty_thousand_event_history_goes_out_in_bounded_chunks() {
    big_history(50_000);
}

#[test]
fn only_what_this_vault_wrote_and_the_group_lacks_is_sent() {
    let (a, b) = rig();
    // 1: written by B itself; 2: by an earlier identity of this vault that the chain knows
    // nothing of; 3: by the owner (a device the chain knows): it came from the group, never
    // goes back; 4: imported from the group (has an entity version row): never goes back.
    b.ingest()
        .submit_events(&[
            b.listen(1, 3, 30),
            b.event("lastfm", 2, 3, 30, "cccccccc-cccc-4ccc-8ccc-cccccccccccc"),
            b.event("lastfm", 3, 3, 30, A),
            b.listen(4, 3, 30),
        ])
        .unwrap();
    pair(&a, &b);
    b.db.transaction(|c| {
        let source_id: String = c
            .one(
                "SELECT source_id FROM sync_source_versions WHERE source = 'lastfm'",
                [],
                |r| r.get(0),
            )?
            .unwrap();
        c.execute(
            "INSERT INTO sync_entity_versions (source_id, entity, key, owner_generation, \
                 writer, seq) VALUES (?, 'event', 'lastfm:acct:4', 1, ?, 1)",
            [source_id.as_str(), A],
        )?;
        Ok(())
    })
    .unwrap();
    grant(&a, &b);
    publish(&b, &a);
    let job = b.history().unwrap();
    assert_eq!((job.total, job.sent), (2, 2));
    let sent: Vec<String> =
        a.db.read(|c| {
            c.all(
                "SELECT dedup_key FROM events WHERE source = 'lastfm' ORDER BY dedup_key",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(sent, ["lastfm:acct:1", "lastfm:acct:2"]);
    // The earlier identity's event arrived under the sending device's id.
    let device: String =
        a.db.query_row(
            "SELECT device_id FROM events WHERE dedup_key = 'lastfm:acct:2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(device, B);
}
