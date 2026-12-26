//! HTTPS push (6.4) between synthetic vaults: the receiver functions are called in process
//! through a loopback `PushTransport`; no socket, no real data, no service exists here.
#[path = "../../../kapi-api/tests/common/contract.rs"]
mod contract;
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::worker::PushHandle;
use kapi_sync_io::{
    deliver_packets, push_controls, receive_capsule, receive_control, receive_packet, retry_delay,
    serve_pull, sign_request, Clock, Halt, Importer, PushFail, PushGate, PushKind, PushLimits,
    PushMethod, PushReply, PushRequest, PushTransport, Reject, StoredTrust, SyncWorker,
    SystemClock, WorkerConfig,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const S: &str = "55555555-5555-4555-8555-555555555555";
const X: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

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
    /// Owner without a folder: HTTPS needs none.
    fn enable(&self) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = Utc::now();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, control::Role::Desktop, now)?;
                sync_state::start_baselines(c, now)
            })
            .unwrap();
    }
    fn ingest(&self) -> Ingest {
        let clock: IngestClock = Arc::new(Utc::now);
        Ingest::with_clock(self.db.clone(), clock)
    }
    fn event(&self, index: u32) -> Event {
        Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": "lastfm", "device_id": self.id,
            "dedup_key": format!("lastfm:{}-{index}", self.id), "title": format!("Parça {index}"),
            "subtitle": "Örnek Grup", "started_at": "2026-11-18T09:00:00Z", "duration_s": 30,
            "meta": {"artist": "Örnek Grup"}}))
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
    fn target(&self, server: &str) -> PushTarget {
        PushTarget {
            url: "https://kapi.example.test".into(),
            server_device_id: server.into(),
        }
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    None,
    /// The server applies, the answer never arrives.
    DropReply,
    /// A `200` whose informational copy of the position lies.
    LyingAckSeq,
    /// A `200` whose signed receipt is damaged.
    BrokenReceipt,
    /// A bare status, nothing applied.
    Status(u16),
    /// Every packet is refused with `SEQUENCE_GAP`, expected position 1.
    Gap,
}

/// Limits that never trip on a real clock. The default budget (burst 4, 2 requests a second) was
/// only ever kept by slow code between requests; tests that do not exercise limits use this and
/// tests that do pass explicit limits (and usually a frozen clock).
fn roomy() -> PushLimits {
    PushLimits {
        device_rate: 1_000.0,
        device_burst: 1_000.0,
        ..PushLimits::default()
    }
}

/// The server end in process: what the HTTP route does, without HTTP.
struct Loopback {
    server: Arc<Database>,
    gate: PushGate,
    importer: Importer,
    clock: Arc<dyn Clock>,
    fault: Mutex<Fault>,
    packets: AtomicUsize,
    controls: AtomicUsize,
    pulled: Mutex<Vec<String>>,
}
impl Loopback {
    fn new(server: &Node, limits: PushLimits) -> Arc<Self> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Arc::new(Self {
            server: server.db.clone(),
            gate: PushGate::new(limits),
            importer: Importer::new(clock.clone()),
            clock,
            fault: Mutex::new(Fault::None),
            packets: AtomicUsize::new(0),
            controls: AtomicUsize::new(0),
            pulled: Mutex::new(Vec::new()),
        })
    }
    fn set(&self, fault: Fault) {
        *self.fault.lock().unwrap() = fault;
    }
}
impl PushTransport for Loopback {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Get {
            self.pulled.lock().unwrap().push(req.path.to_owned());
            return Ok(
                match serve_pull(&self.server, &*self.clock, &self.gate, req.auth, req.path) {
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
            );
        }
        let kind = match req.path {
            p if p == PushKind::Packet.path() => PushKind::Packet,
            p if p == PushKind::Control.path() => PushKind::Control,
            p if p == PushKind::Capsule.path() => PushKind::Capsule,
            _ => {
                return Ok(PushReply {
                    status: 404,
                    body: Vec::new(),
                    retry_after: None,
                })
            }
        };
        let body = req.body.unwrap_or(&[]);
        let fault = *self.fault.lock().unwrap();
        if let Fault::Status(status) = fault {
            return Ok(PushReply {
                status,
                body: Vec::new(),
                retry_after: None,
            });
        }
        if fault == Fault::Gap && kind == PushKind::Packet {
            self.packets.fetch_add(1, Ordering::SeqCst);
            return Ok(PushReply {
                status: 409,
                body: br#"{"code":"SEQUENCE_GAP","expected_seq":1}"#.to_vec(),
                retry_after: None,
            });
        }
        let (status, mut value, retry_after) = match kind {
            PushKind::Capsule => {
                match receive_capsule(&self.server, &*self.clock, &self.gate, body) {
                    Ok(()) => (200, json!({"status": "stored"}), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            PushKind::Packet => {
                self.packets.fetch_add(1, Ordering::SeqCst);
                match receive_packet(&self.server, &self.importer, &*self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            PushKind::Control => {
                self.controls.fetch_add(1, Ordering::SeqCst);
                match receive_control(&self.server, &self.importer, &self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
        };
        match fault {
            Fault::DropReply if kind == PushKind::Packet => return Err(PushFail::Network),
            Fault::LyingAckSeq if status == 200 && kind == PushKind::Packet => {
                value["ack_seq"] = json!(value["ack_seq"].as_u64().unwrap() + 1);
            }
            Fault::BrokenReceipt if status == 200 && kind == PushKind::Packet => {
                let mut receipt = value["receipt"].as_str().unwrap().to_owned();
                let last = receipt.pop().unwrap();
                receipt.push(if last == 'A' { 'B' } else { 'A' });
                value["receipt"] = json!(receipt);
            }
            _ => {}
        }
        Ok(PushReply {
            status,
            body: value.to_string().into_bytes(),
            retry_after,
        })
    }
}

struct Rig {
    owner: Node,
    server: Node,
    wire: Arc<Loopback>,
}
/// Owner `A` with three lastfm events in its history, server `S` paired with it, A pushing
/// to S.
fn rig(limits: PushLimits) -> Rig {
    let owner = Node::new(A);
    owner
        .ingest()
        .submit_events(&[owner.event(1), owner.event(2), owner.event(3)])
        .unwrap();
    owner.enable();
    let server = Node::new(S);
    pair(&owner, &server);
    owner.set_target(S);
    let wire = Loopback::new(&server, limits);
    Rig {
        owner,
        server,
        wire,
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

#[test]
fn packets_reach_the_server_over_the_push_path_and_the_outbox_drains_after_the_ack() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    let report = w.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(report.push && report.pushed >= 1, "{report:?}");
    assert_eq!(rig.server.lastfm(), 3, "applied before the ACK");
    // The signed receipt of S is stored, the packets are marked delivered, the outbox is free.
    assert!(rig.owner.count("sync_receipts WHERE receiver = '55555555-5555-4555-8555-555555555555' AND signed IS NOT NULL") >= 1);
    assert_eq!(
        rig.owner
            .count("sync_packets WHERE publication_state = 'sealed'"),
        0
    );
    assert_eq!(rig.owner.count("sync_outbox"), 0);
    // Live data follows on the next tick; nothing is sent twice.
    rig.owner
        .ingest()
        .submit_events(&[rig.owner.event(4)])
        .unwrap();
    let sent = rig.wire.packets.load(Ordering::SeqCst);
    let report = w.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert_eq!(rig.server.lastfm(), 4);
    assert_eq!(rig.wire.packets.load(Ordering::SeqCst), sent + 1);
    w.tick();
    assert_eq!(
        rig.wire.packets.load(Ordering::SeqCst),
        sent + 1,
        "an acknowledged packet is not resent"
    );
}

#[test]
fn a_duplicate_package_is_idempotent_and_gets_the_same_ack() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    w.tick();
    let bytes: Vec<u8> = rig
        .owner
        .db
        .query_row(
            "SELECT packet FROM sync_packets WHERE author = ? ORDER BY first_seq LIMIT 1",
            [A],
            |r| r.get(0),
        )
        .unwrap();
    let importer = Importer::new(Arc::new(SystemClock));
    let gate = PushGate::new(PushLimits::default());
    let before = rig.server.count("events");
    let first = receive_packet(&rig.server.db, &importer, &SystemClock, &gate, &bytes).unwrap();
    let second = receive_packet(&rig.server.db, &importer, &SystemClock, &gate, &bytes).unwrap();
    assert!(first.duplicate && second.duplicate, "already applied once");
    assert_eq!(
        (first.ack_seq, &first.ack_id),
        (second.ack_seq, &second.ack_id)
    );
    assert_eq!(rig.server.count("events"), before, "no side effect");
}

#[test]
fn a_lost_answer_keeps_the_outbox_and_the_retry_is_acknowledged_as_duplicate() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    rig.wire.set(Fault::DropReply);
    let report = w.tick();
    assert_eq!(report.error, Some("PUSH_NETWORK"), "{report:?}");
    assert!(
        rig.server.count("sync_packet_ledger") >= 1,
        "the server did apply it"
    );
    assert!(rig.owner.count("sync_outbox") > 0, "no ACK, no release");
    assert!(
        rig.owner
            .count("sync_packets WHERE publication_state = 'sealed'")
            > 0
    );
    rig.wire.set(Fault::None);
    let delivered = deliver_packets(
        &rig.owner.db,
        &SystemClock,
        &*rig.wire,
        &rig.owner.target(S),
        16,
    )
    .unwrap();
    assert_eq!(delivered.error, None);
    assert!(delivered.delivered >= 1);
    assert_eq!(rig.server.lastfm(), 3, "applied once");
    assert_eq!(rig.owner.count("sync_outbox"), 0);
}

#[test]
fn spoofed_or_damaged_acks_release_nothing() {
    for fault in [Fault::LyingAckSeq, Fault::BrokenReceipt] {
        let rig = rig(roomy());
        let mut w = worker(&rig.owner, &rig.wire);
        rig.wire.set(fault);
        let report = w.tick();
        assert_eq!(report.error, Some("PUSH_BAD_ACK"), "{fault:?}: {report:?}");
        assert!(rig.owner.count("sync_outbox") > 0, "{fault:?}");
        assert_eq!(
            rig.owner
                .count("sync_receipts WHERE receiver = '55555555-5555-4555-8555-555555555555'"),
            0
        );
    }
    // A bare 200 / 202 is no ACK either.
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    rig.wire.set(Fault::Status(503));
    w.tick(); // seals; nothing could be delivered
    for status in [200, 202] {
        rig.wire.set(Fault::Status(status));
        let report = deliver_packets(
            &rig.owner.db,
            &SystemClock,
            &*rig.wire,
            &rig.owner.target(S),
            16,
        )
        .unwrap();
        assert!(report.error.is_some(), "{status}");
        assert!(rig.owner.count("sync_outbox") > 0);
    }
}

#[test]
fn refusals_halt_and_busy_answers_back_off() {
    let rig = rig(roomy());
    let target = rig.owner.target(S);
    let mut w = worker(&rig.owner, &rig.wire);
    w.tick(); // seals + delivers the baseline
    rig.owner
        .ingest()
        .submit_events(&[rig.owner.event(9)])
        .unwrap();
    let mut w2 = worker(&rig.owner, &rig.wire);
    for (status, code) in [
        (429, "PUSH_429"),
        (503, "PUSH_5XX"),
        (401, "PUSH_401"),
        (403, "PUSH_403"),
        (426, "PUSH_426"),
        (413, "PUSH_413"),
    ] {
        rig.wire.set(Fault::Status(status));
        let r = deliver_after_seal(&rig, &mut w2, &target);
        assert_eq!(r.error, Some(code));
        let want_retry = matches!(status, 429 | 503);
        assert_eq!(matches!(r.halt, Halt::Retry(_)), want_retry, "{status}");
        assert_eq!(matches!(r.halt, Halt::Rejected), !want_retry, "{status}");
        assert!(rig.owner.count("sync_outbox") > 0);
    }
}
/// Seal what is queued (a worker tick that cannot send) and try one delivery round.
fn deliver_after_seal(
    rig: &Rig,
    w: &mut SyncWorker,
    target: &PushTarget,
) -> kapi_sync_io::DeliverReport {
    let _ = w.tick();
    deliver_packets(&rig.owner.db, &SystemClock, &*rig.wire, target, 16).unwrap()
}

#[test]
fn retry_schedule_is_1_2_4_8_16_32_60_seconds_with_20_percent_jitter() {
    let secs = |n: u32| retry_delay(n, 0).as_secs();
    assert_eq!(
        (1..=9).map(secs).collect::<Vec<_>>(),
        [1, 2, 4, 8, 16, 32, 60, 60, 60]
    );
    assert_eq!(retry_delay(7, 1000), Duration::from_millis(72_000));
    assert_eq!(retry_delay(7, -1000), Duration::from_millis(48_000));
    assert_eq!(retry_delay(1, -5000), Duration::from_millis(800), "clamped");
}

#[test]
fn a_revoked_device_is_refused_with_a_fixed_error_and_applies_nothing() {
    let owner = Node::new(A);
    owner.enable();
    let (b, s) = (Node::new(B), Node::new(S));
    pair(&owner, &s);
    pair(&owner, &b);
    b.ingest().submit_events(&[b.event(1)]).unwrap();
    // B seals a packet (no target yet: folder-less, push mode needs the owner's source grant).
    b.set_target(S);
    let wire = Loopback::new(&s, roomy());
    // S learns about B from the owner's control documents, over the same channel.
    owner.set_target(S);
    let mut pushed = 0;
    push_controls(&owner.db, &*wire, &owner.target(S), &mut pushed, 16).unwrap();
    assert_eq!(pushed, 3);
    let mut wb = worker(&b, &wire);
    // B is not a lastfm owner (A is): its history is empty, so use a rename as the record.
    kapi_store::device::rename_device(&b.db, "Yeni Ad").unwrap();
    let report = wb.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(wire.packets.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        s.count("devices WHERE id = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb' AND name = 'Yeni Ad'"),
        1,
        "accepted while active"
    );
    // The owner revokes B; the control document reaches S over the same HTTPS channel.
    owner
        .db
        .transaction(|c| pairing::revoke_device(c, B, Utc::now()))
        .unwrap();
    let report = push_controls(&owner.db, &*wire, &owner.target(S), &mut pushed, 16).unwrap();
    assert_eq!(report.error, None);
    assert_eq!(pushed, 4, "genesis, admit B, admit S, revoke");
    // B, still writing with its old key, is refused.
    kapi_store::device::rename_device(&b.db, "Eski Anahtar").unwrap();
    let r = deliver_after_seal_for(&b, &wire);
    assert_eq!(r.error, Some("PUSH_401"), "{r:?}");
    assert_eq!(
        s.count(
            "devices WHERE id = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb' AND name = 'Eski Anahtar'"
        ),
        0
    );
    // The fixed error, at the receiver.
    let bytes: Vec<u8> =
        b.db.query_row(
            "SELECT packet FROM sync_packets WHERE author = ? ORDER BY first_seq DESC LIMIT 1",
            [B],
            |r| r.get(0),
        )
        .unwrap();
    let reject = receive_packet(
        &s.db,
        &Importer::new(Arc::new(SystemClock)),
        &SystemClock,
        &PushGate::default(),
        &bytes,
    )
    .unwrap_err();
    assert_eq!((reject.status, reject.code), (401, "SYNC_AUTH"));
}
fn deliver_after_seal_for(node: &Node, wire: &Arc<Loopback>) -> kapi_sync_io::DeliverReport {
    let mut w = worker(node, wire);
    let report = w.tick();
    // The tick itself already tried and reported; repeat on the library level to get the report.
    assert!(report.push);
    deliver_packets(&node.db, &SystemClock, &**wire, &node.target(S), 16).unwrap()
}

#[test]
fn strangers_and_other_groups_get_401_not_a_quota() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    w.tick();
    // A packet of a different group (another vault, never paired with S).
    let other = Node::new(X);
    other.ingest().submit_events(&[other.event(1)]).unwrap();
    other.enable();
    other.set_target(S);
    let wire = Loopback::new(&other, roomy());
    let mut wo = worker(&other, &wire);
    wo.tick();
    let bytes: Vec<u8> = other
        .db
        .query_row("SELECT packet FROM sync_packets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let gate = PushGate::new(PushLimits {
        device_burst: 1.0,
        ..PushLimits::default()
    });
    let importer = Importer::new(Arc::new(SystemClock));
    for _ in 0..3 {
        let reject =
            receive_packet(&rig.server.db, &importer, &SystemClock, &gate, &bytes).unwrap_err();
        assert_eq!((reject.status, reject.code), (401, "SYNC_AUTH"));
    }
    // Garbage is a framing error, unauthenticated, 400.
    let reject =
        receive_packet(&rig.server.db, &importer, &SystemClock, &gate, &[7u8; 64]).unwrap_err();
    assert_eq!(reject.status, 400);
}

#[test]
fn size_and_rate_limits_hold() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    w.tick();
    let bytes: Vec<u8> = rig
        .owner
        .db
        .query_row("SELECT packet FROM sync_packets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let importer = Importer::new(Arc::new(SystemClock));
    // Size.
    let small = PushGate::new(PushLimits {
        max_packet_bytes: bytes.len() - 1,
        ..PushLimits::default()
    });
    let r = receive_packet(&rig.server.db, &importer, &SystemClock, &small, &bytes).unwrap_err();
    assert_eq!((r.status, r.code), (413, "PACKET_TOO_LARGE"));
    let r = receive_packet(&rig.server.db, &importer, &SystemClock, &small, &[]).unwrap_err();
    assert_eq!(r.status, 413);
    // Per-device request budget: burst 2, no refill on a frozen clock, then 429 + Retry-After.
    struct Frozen;
    impl Clock for Frozen {
        fn now(&self) -> Utc {
            Utc::from_micros(1_800_000_000_000_000).unwrap()
        }
    }
    let gate = PushGate::new(PushLimits {
        device_burst: 2.0,
        ..PushLimits::default()
    });
    let results: Vec<_> = (0..3)
        .map(|_| receive_packet(&rig.server.db, &importer, &Frozen, &gate, &bytes))
        .collect();
    assert!(results[0].is_ok() && results[1].is_ok());
    let r: &Reject = results[2].as_ref().unwrap_err();
    assert_eq!(
        (r.status, r.code, r.retry_after),
        (429, "RATE_LIMITED", Some(5))
    );
    // A minute later the budget is back.
    struct Later;
    impl Clock for Later {
        fn now(&self) -> Utc {
            Utc::from_micros(1_800_000_000_000_000 + 61_000_000).unwrap()
        }
    }
    assert!(receive_packet(&rig.server.db, &importer, &Later, &gate, &bytes).is_ok());
    // Bytes per minute, per device and server wide.
    let tight = PushGate::new(PushLimits {
        device_bytes_per_min: bytes.len() as u64,
        device_rate: 100.0,
        device_burst: 100.0,
        ..PushLimits::default()
    });
    assert!(receive_packet(&rig.server.db, &importer, &Frozen, &tight, &bytes).is_ok());
    let r = receive_packet(&rig.server.db, &importer, &Frozen, &tight, &bytes).unwrap_err();
    assert_eq!(r.status, 429);
    let global = PushGate::new(PushLimits {
        global_bytes_per_min: bytes.len() as u64,
        ..PushLimits::default()
    });
    assert!(receive_packet(&rig.server.db, &importer, &Frozen, &global, &bytes).is_ok());
    let r = receive_packet(&rig.server.db, &importer, &Frozen, &global, &bytes).unwrap_err();
    assert_eq!(r.status, 429);
}

#[test]
fn in_flight_slots_are_released_even_when_the_request_fails() {
    let gate = PushGate::new(PushLimits {
        global_in_flight: 1,
        ..PushLimits::default()
    });
    let permit = gate.admit_anonymous("c", 0).unwrap();
    assert_eq!(gate.admit_anonymous("c", 0).unwrap_err().status, 429);
    drop(permit);
    assert!(gate.admit_anonymous("c", 0).is_ok());
    let device = gate.admit_device(A, 0, 10).unwrap();
    assert_eq!(
        gate.admit_device(A, 0, 10).unwrap_err().status,
        429,
        "one in flight per device"
    );
    drop(device);
    assert!(gate.admit_device(A, 1_000_000, 10).is_ok());
}

#[test]
fn no_ack_exists_before_the_commit_and_a_crash_before_it_applies_nothing() {
    use kapi_sync_io::ImportPoint;
    let rig = rig(roomy());
    // Seal without sending: no transport answers.
    let dead = Loopback::new(&rig.server, roomy());
    dead.set(Fault::Status(503));
    let mut wd = worker(&rig.owner, &dead);
    wd.tick();
    let bytes: Vec<u8> = rig
        .owner
        .db
        .query_row(
            "SELECT packet FROM sync_packets ORDER BY first_seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // The process dies inside the apply transaction.
    let crashing = Importer::new(Arc::new(SystemClock))
        .with_probe(Arc::new(|point| point == ImportPoint::BeforeCommit));
    let gate = PushGate::default();
    let r = receive_packet(&rig.server.db, &crashing, &SystemClock, &gate, &bytes).unwrap_err();
    assert_eq!(r.status, 500, "no ACK");
    assert_eq!(rig.server.lastfm(), 0, "nothing stayed");
    assert_eq!(rig.server.count("sync_packet_ledger"), 0);
    // The retry is applied for real.
    let ok = receive_packet(
        &rig.server.db,
        &Importer::new(Arc::new(SystemClock)),
        &SystemClock,
        &gate,
        &bytes,
    )
    .unwrap();
    assert!(!ok.duplicate);
    assert!(rig.server.lastfm() >= 1);
}

#[test]
fn control_documents_are_idempotent_ordered_and_root_signed() {
    let owner = Node::new(A);
    owner.enable();
    let (s, b) = (Node::new(S), Node::new(B));
    pair(&owner, &s);
    pair(&owner, &b); // revision 3 exists only at the owner and at B
    let wire = Loopback::new(&s, roomy());
    let target = owner.target(S);
    let mut pushed = 0;
    let r = push_controls(&owner.db, &*wire, &target, &mut pushed, 16).unwrap();
    assert_eq!((r.error, pushed), (None, 3));
    assert_eq!(s.count("sync_controls"), 3, "revision 3 arrived over HTTPS");
    // Again: duplicates, still fine.
    pushed = 0;
    assert_eq!(
        push_controls(&owner.db, &*wire, &target, &mut pushed, 16)
            .unwrap()
            .error,
        None
    );
    // Not the owner: a joined device pushes no control documents.
    let mut zero = 0;
    let r = push_controls(&b.db, &*wire, &b.target(S), &mut zero, 16).unwrap();
    assert_eq!((r.delivered, zero), (0, 0));
    // A tampered document is rejected with a fixed code.
    let mut doc = owner.db.read(control::documents).unwrap().remove(0);
    let n = doc.len() / 2;
    doc[n] ^= 1;
    let importer = Importer::new(Arc::new(SystemClock));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let r = receive_control(&s.db, &importer, &clock, &PushGate::default(), &doc).unwrap_err();
    assert!(matches!(r.status, 400 | 409), "{r:?}");
}

#[test]
fn a_worker_without_a_transport_sends_nothing_and_reports_a_fixed_code() {
    let rig = rig(roomy());
    let mut w = SyncWorker::new(
        rig.owner.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            ..WorkerConfig::default()
        },
    );
    let report = w.tick();
    assert_eq!(report.error, Some("SYNC_BAD_PACKET"), "{report:?}");
    assert_eq!(rig.server.lastfm(), 0);
    let _: Value = json!(null);
}

// ---- 6.4b: pull, capsules, sequence-gap rewind -------------------------------------------

fn revision(node: &Node) -> i64 {
    node.db
        .query_row("SELECT control_revision FROM sync_group", [], |r| r.get(0))
        .unwrap()
}
fn secs() -> i64 {
    Utc::now().micros() / 1_000_000
}
/// `x-kapi-auth` of `node` for `path` as of `ts`.
fn auth_of(node: &Node, path: &str, ts: i64) -> String {
    let keys = node.db.read(control::device_keys).unwrap().unwrap();
    let group = StoredTrust::load(&node.db).unwrap().unwrap().group_id();
    sign_request(&keys.sign_seed, &group, node.id, path, ts).unwrap()
}
fn pull(rig: &Loopback, node: &Node, path: &str) -> Result<kapi_sync_io::PullBody, Reject> {
    serve_pull(
        &rig.server,
        &*rig.clock,
        &rig.gate,
        Some(&auth_of(node, path, secs())),
        path,
    )
}

/// Owner `A`, server `S`, member `B` (admitted after `S`), all enabled; A pushes to S.
fn trio() -> (Node, Node, Node, Arc<Loopback>) {
    let owner = Node::new(A);
    owner.enable();
    let server = Node::new(S);
    pair(&owner, &server);
    let member = Node::new(B);
    pair(&owner, &member);
    owner.set_target(S);
    let wire = Loopback::new(&server, roomy());
    (owner, server, member, wire)
}

#[test]
fn a_member_in_push_mode_pulls_the_control_chain_from_the_server() {
    let (owner, server, member, wire) = trio();
    let mut wa = worker(&owner, &wire);
    let report = wa.tick();
    assert_eq!(report.error, None, "{report:?}");
    // The owner admits one more device; only the owner pushes it to the server.
    let extra = Node::new(X);
    pair(&owner, &extra);
    assert_eq!(wa.tick().error, None);
    assert_eq!(revision(&server), revision(&owner));
    assert!(revision(&member) < revision(&owner));
    member.set_target(S);
    let mut wb = worker(&member, &wire);
    let report = wb.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(report.controls_pulled >= 1, "{report:?}");
    assert_eq!(
        revision(&member),
        revision(&owner),
        "chain follows the server"
    );
    assert!(wire
        .pulled
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.starts_with("/v1/sync/control/")));
    // Nothing new: heads only.
    let before = wire.pulled.lock().unwrap().len();
    assert_eq!(wb.tick().controls_pulled, 0);
    assert_eq!(wire.pulled.lock().unwrap().len(), before + 1);
}

#[test]
fn pull_answers_are_authenticated_fixed_errors_and_never_echo_the_request() {
    let (owner, server, member, _) = trio();
    let wire = Loopback::new(
        &server,
        PushLimits {
            device_burst: 1000.0,
            device_rate: 1000.0,
            ..PushLimits::default()
        },
    );
    let mut wa = worker(&owner, &wire);
    assert_eq!(wa.tick().error, None);
    let docs = owner.db.read(control::documents).unwrap();
    // Heads: control head, positions, own signed receipt, nothing else.
    let heads = pull(&wire, &member, "/v1/sync/heads").unwrap();
    let heads: Value = serde_json::from_slice(&heads.body).unwrap();
    assert_eq!(
        heads["control_revision"].as_u64().unwrap() as usize,
        docs.len()
    );
    assert!(heads["peers"][A].as_u64().unwrap() >= 1);
    assert_eq!(heads["receipt"], Value::Null, "the member has sent nothing");
    contract::Contract::load().check_schema("SyncHeads", &heads);
    let owner_heads = pull(&wire, &owner, "/v1/sync/heads").unwrap();
    let owner_heads: Value = serde_json::from_slice(&owner_heads.body).unwrap();
    assert!(owner_heads["receipt"].is_string());
    contract::Contract::load().check_schema("SyncHeads", &owner_heads);
    // Control documents come back byte for byte; unknown/odd revisions are fixed errors.
    let doc = pull(&wire, &member, "/v1/sync/control/1").unwrap();
    assert_eq!(doc.body, docs[0]);
    let missing = pull(&wire, &member, "/v1/sync/control/9999").unwrap_err();
    assert_eq!((missing.status, missing.code), (404, "CONTROL_UNKNOWN"));
    for bad in [
        "/v1/sync/control/0",
        "/v1/sync/control/abc",
        "/v1/sync/control/-1",
    ] {
        assert_eq!(pull(&wire, &member, bad).unwrap_err().status, 400, "{bad}");
    }
    assert_eq!(
        pull(&wire, &member, "/v1/sync/other").unwrap_err().status,
        404
    );
    // No capsule in the mailbox.
    let none = pull(&wire, &member, "/v1/sync/keys").unwrap_err();
    assert_eq!((none.status, none.code), (404, "NO_CAPSULE"));
    // Identity failures.
    let go = |auth: Option<&str>, path: &str| {
        serve_pull(&server.db, &*wire.clock, &wire.gate, auth, path).unwrap_err()
    };
    let r = go(None, "/v1/sync/heads");
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    let r = go(Some("garbage"), "/v1/sync/heads");
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    // A signature for one path is no signature for another.
    let heads_auth = auth_of(&member, "/v1/sync/heads", secs());
    let r = go(Some(&heads_auth), "/v1/sync/keys");
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    let stale = auth_of(&member, "/v1/sync/heads", secs() - 120);
    let r = go(Some(&stale), "/v1/sync/heads");
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    // A device outside the group (own synthetic group, same wire shape).
    let stranger = Node::new(X);
    stranger.enable();
    let r = go(
        Some(&auth_of(&stranger, "/v1/sync/heads", secs())),
        "/v1/sync/heads",
    );
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    assert!(
        !r.body().to_string().contains(X),
        "no request value is echoed"
    );
    // The server itself is no client.
    let server_auth = auth_of(&server, "/v1/sync/heads", secs());
    assert_eq!(go(Some(&server_auth), "/v1/sync/heads").status, 401);
    // Revoked: the owner revokes B and pushes the document; B is refused with a fixed code.
    pairing::owner_revoke_with_capsules(&owner.db, B, Utc::now()).unwrap();
    assert_eq!(wa.tick().error, None);
    let r = pull(&wire, &member, "/v1/sync/heads").unwrap_err();
    assert_eq!((r.status, r.code), (401, "SYNC_AUTH"));
    // Mailbox uploads of garbage, oversize or foreign capsules are refused.
    let upload = |bytes: &[u8]| receive_capsule(&server.db, &*wire.clock, &wire.gate, bytes);
    assert_eq!(upload(b"not a capsule").unwrap_err().status, 400);
    assert_eq!(upload(&vec![b'{'; 8193]).unwrap_err().status, 413);
    assert_eq!(upload(b"").unwrap_err().status, 413);
}

#[test]
fn pull_requests_are_rate_limited_per_device() {
    let (owner, server, member, wire) = trio();
    let mut wa = worker(&owner, &wire);
    assert_eq!(wa.tick().error, None);
    let tight = Loopback::new(
        &server,
        PushLimits {
            device_burst: 1.0,
            device_rate: 0.01,
            ..PushLimits::default()
        },
    );
    assert!(pull(&tight, &member, "/v1/sync/heads").is_ok());
    let limited = pull(&tight, &member, "/v1/sync/heads").unwrap_err();
    assert_eq!((limited.status, limited.code), (429, "RATE_LIMITED"));
    assert_eq!(limited.retry_after, Some(5));
    // Another device has its own budget.
    assert!(pull(&tight, &owner, "/v1/sync/heads").is_ok());
}

#[test]
fn a_key_epoch_change_reaches_a_member_through_the_server_mailbox() {
    let owner = Node::new(A);
    owner.enable();
    let server = Node::new(S);
    pair(&owner, &server);
    let member = Node::new(B);
    pair(&owner, &member);
    let third = Node::new(X);
    pair(&owner, &third);
    owner.set_target(S);
    member.set_target(S);
    let wire = Loopback::new(&server, roomy());
    let mut wa = worker(&owner, &wire);
    let mut wb = worker(&member, &wire);
    assert_eq!(wa.tick().error, None);
    assert_eq!(wb.tick().error, None);
    // Revoking X rotates the key; the capsules are NOT carried by hand here.
    pairing::owner_revoke_with_capsules(&owner.db, X, Utc::now()).unwrap();
    let epoch = |n: &Node| n.db.read(control::group_keys).unwrap().contains_key(&2);
    assert!(epoch(&owner) && !epoch(&member));
    assert_eq!(wa.tick().error, None);
    // B learns the new chain, finds no capsule yet (the server notes that B asked) ...
    let report = wb.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(
        report.controls_pulled >= 1 && !report.capsule_installed,
        "{report:?}"
    );
    assert!(!epoch(&member));
    // ... the owner sees the request in `heads` and uploads a capsule for B ...
    let report = wa.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert_eq!(report.capsules_sent, 1, "{report:?}");
    // ... and B installs it on its next round.
    let report = wb.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(report.capsule_installed, "{report:?}");
    assert!(epoch(&member));
    // The request is answered once: the owner does not keep re-uploading.
    assert_eq!(wa.tick().capsules_sent, 0);
    // The revoked device never gets one.
    assert_eq!(
        pull(&wire, &third, "/v1/sync/keys").unwrap_err().status,
        401
    );
}

#[test]
fn a_server_that_forgot_packets_is_resent_from_its_expected_position() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    // Two sealed packets, nothing delivered (the server is "down").
    rig.wire.set(Fault::Status(503));
    w.tick();
    rig.owner
        .ingest()
        .submit_events(&[rig.owner.event(4)])
        .unwrap();
    w.tick();
    let sealed = rig
        .owner
        .count("sync_packets WHERE author = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'");
    assert!(sealed >= 2, "{sealed}");
    // Our books say the server acknowledged packet 1 (as after a restored server backup that
    // lost it again): the first packet of the next round is refused with a gap.
    let (last, hash): (i64, String) = rig
        .owner
        .db
        .query_row(
            "SELECT last_seq, hash FROM sync_packets WHERE author = ? ORDER BY first_seq LIMIT 1",
            [A],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    rig.owner
        .db
        .transaction(|c| {
            c.execute(
                "INSERT INTO sync_receipts (receiver, author, applied_seq, hash, signed, updated_at) \
                 VALUES (?, ?, ?, ?, NULL, 0)",
                rusqlite::params![S, A, last, hash],
            )
        })
        .unwrap();
    rig.wire.set(Fault::None);
    let report = deliver_packets(
        &rig.owner.db,
        &SystemClock,
        &*rig.wire,
        &rig.owner.target(S),
        16,
    )
    .unwrap();
    assert_eq!(report.error, None, "{report:?}");
    assert!(
        report.delivered >= 2,
        "everything from position 1 was resent: {report:?}"
    );
    assert_eq!(rig.server.lastfm(), 4);
    assert_eq!(rig.owner.count("sync_outbox"), 0);
}

#[test]
fn a_persistent_gap_is_rewound_once_and_then_reported() {
    let rig = rig(roomy());
    let mut w = worker(&rig.owner, &rig.wire);
    rig.wire.set(Fault::Status(503));
    w.tick();
    rig.wire.set(Fault::Gap);
    let before = rig.wire.packets.load(Ordering::SeqCst);
    let report = deliver_packets(
        &rig.owner.db,
        &SystemClock,
        &*rig.wire,
        &rig.owner.target(S),
        16,
    )
    .unwrap();
    assert!(
        report.error.is_some() && report.delivered == 0,
        "{report:?}"
    );
    assert!(matches!(report.halt, Halt::Rejected));
    assert!(
        rig.wire.packets.load(Ordering::SeqCst) - before <= 2,
        "bounded"
    );
    assert_eq!(rig.server.lastfm(), 0);
}

#[test]
fn k6b_a_member_in_push_mode_leaves_when_the_server_acknowledges_its_announcement() {
    use kapi_store::sync_leave::{self as leave, LeavePlan};
    // Ticks run back to back: lift the per-device rate limit (not what this test is about).
    let (owner, server, member, _) = trio();
    let wire = Loopback::new(
        &server,
        PushLimits {
            device_rate: 1000.0,
            device_burst: 1000.0,
            ..PushLimits::default()
        },
    );
    let mut wa = worker(&owner, &wire);
    assert_eq!(wa.tick().error, None);
    member.set_target(S);
    let mut wb = worker(&member, &wire);
    // Let the member settle (its own ActivityWatch baseline) before it leaves.
    for _ in 0..3 {
        let report = wb.tick();
        assert_eq!(report.error, None, "{report:?}");
    }
    assert!(!member.db.read(sync_state::baseline_pending).unwrap());
    member.ingest().submit_events(&[member.event(1)]).unwrap();
    match leave::begin(&member.db, &LeavePlan::default(), Utc::now()) {
        Ok(_) => {}
        Err(kapi_store::Error::Value(code)) => panic!("hata kodu {code}"),
        Err(_) => panic!("beklenmeyen depo hatası"),
    }
    // The announcement is sealed and pushed; only the server's signed receipt publishes it,
    // and only then does the device forget the group.
    for _ in 0..4 {
        let report = wb.tick();
        assert_eq!(report.error, None, "{report:?}");
    }
    assert!(
        member.db.read(leave::has_left).unwrap(),
        "the receipt freed the leave"
    );
    assert_eq!(member.count("sync_group"), 0);
    assert_eq!(member.count("sync_keys"), 0);
    assert_eq!(server.db.read(|c| leave::left_seq(c, B)).unwrap(), Some(1));
}

#[test]
fn k6b_folderless_owner_serving_packets_auto_revokes_leaving_member() {
    use kapi_store::sync_leave::{self as leave, LeavePlan};
    let owner = Node::new(A);
    owner.enable();
    let member = Node::new(B);
    pair(&owner, &member);
    assert!(owner.db.read(sync_state::gate).unwrap().folder.is_none());
    assert!(owner.db.read(sync_state::push_target).unwrap().is_none());

    let wire = Loopback::new(&owner, roomy());
    member.set_target(A);
    let mut wb = worker(&member, &wire);
    // Let the member settle (its own ActivityWatch baseline) before it leaves.
    for _ in 0..3 {
        let report = wb.tick();
        assert_eq!(report.error, None, "{report:?}");
    }
    assert!(!member.db.read(sync_state::baseline_pending).unwrap());

    match leave::begin(&member.db, &LeavePlan::default(), Utc::now()) {
        Ok(_) => {}
        Err(kapi_store::Error::Value(code)) => panic!("hata kodu {code}"),
        Err(_) => panic!("beklenmeyen depo hatası"),
    }
    for _ in 0..4 {
        let report = wb.tick();
        assert_eq!(report.error, None, "{report:?}");
    }
    assert!(member.db.read(leave::has_left).unwrap());
    assert!(owner.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());

    let status_of = |node: &Node, id: &str| -> String {
        node.db
            .query_row(
                "SELECT status FROM sync_devices WHERE device_id = ?",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(status_of(&owner, B), "active");
    assert_eq!(
        owner
            .db
            .read(control::load_state)
            .unwrap()
            .unwrap()
            .key_epoch(),
        1
    );

    let mut wa = SyncWorker::new(
        owner.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            serve_packets: true,
            auto_leave: true,
            ..WorkerConfig::default()
        },
    );
    let report = wa.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(report.active && !report.push, "{report:?}");
    assert_eq!(report.auto_leave_done, 1, "{report:?}");
    assert_eq!(report.auto_leave_revoked, 1, "{report:?}");
    assert_eq!(status_of(&owner, B), "revoked");
    assert_eq!(
        owner
            .db
            .read(control::load_state)
            .unwrap()
            .unwrap()
            .key_epoch(),
        2
    );
    assert!(owner
        .db
        .read(|c| leave::auto_revoked(c, B))
        .unwrap()
        .is_some());
}

#[test]
fn saturated_anonymous_table_does_not_starve_a_verified_device_address() {
    let gate = PushGate::new(PushLimits {
        anon_rate: 1.0,
        anon_burst: 2.0,
        global_in_flight: 1_000,
        ..PushLimits::default()
    });
    // The device address proved a signature once.
    gate.admit_anonymous("device-ip", 0).unwrap();
    gate.note_verified("device-ip", 0);
    // An attacker with far more addresses than the table holds churns it and drains it.
    for i in 0..20_000 {
        let _ = gate.admit_anonymous(&format!("atk-{i}"), 1_000 + i);
    }
    // Every new anonymous client still gets its own full bucket (no shared overflow).
    assert!(gate.admit_anonymous("fresh", 30_000).is_ok());
    assert!(gate.admit_anonymous("fresh", 30_000).is_ok());
    assert_eq!(
        gate.admit_anonymous("fresh", 30_000).unwrap_err().status,
        429
    );
    // The verified address keeps its own bucket and is admitted.
    assert!(gate.admit_anonymous("device-ip", 30_000).is_ok());
}

#[test]
fn anonymous_table_evicts_least_recently_admitted_and_rejections_do_not_refresh() {
    let gate = PushGate::new(PushLimits {
        anon_rate: 0.0,
        anon_burst: 1.0,
        global_in_flight: 100_000,
        ..PushLimits::default()
    });
    // "old" spends its only token at t=1 and is then hammered (rejected) at later times.
    gate.admit_anonymous("old", 1).unwrap();
    for t in 2..50 {
        assert_eq!(gate.admit_anonymous("old", t).unwrap_err().status, 429);
    }
    // Fill the table to capacity (4096 entries incl. "old") with later-admitted clients.
    for i in 0..4095 {
        gate.admit_anonymous(&format!("c{i}"), 100 + i).unwrap();
    }
    // One more client evicts "old" (least recently admitted despite its recent rejections)...
    gate.admit_anonymous("newcomer", 10_000).unwrap();
    // ...so "old" starts over with a fresh bucket, while the others kept their spent ones.
    assert!(gate.admit_anonymous("old", 10_001).is_ok());
    assert_eq!(
        gate.admit_anonymous("c1", 10_002).unwrap_err().status,
        429,
        "recent clients were not evicted"
    );
}
