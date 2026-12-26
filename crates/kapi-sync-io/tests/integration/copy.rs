//! Full copy (K31, roadmap 7.6): a computer paired to a VDS downloads the VDS's sealed packets.
//! Synthetic vaults only; the VDS end runs in process behind a loopback `PushTransport`.
//! The "VDS" is the group owner `A` (it authors the packets, which is all the protocol needs).
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::copy::{self, copy_round, CopyLimits, READ_MODE_KEY};
use kapi_sync_io::worker::PushHandle;
use kapi_sync_io::{
    serve_pull, sign_request, Clock, Halt, Importer, PushFail, PushGate, PushLimits, PushMethod,
    PushReply, PushRequest, PushTransport, Reject, StoredTrust, SyncWorker, SystemClock,
    WorkerConfig,
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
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

fn roomy() -> PushLimits {
    PushLimits {
        device_rate: 1_000.0,
        device_burst: 1_000.0,
        device_bytes_per_min: 1 << 30,
        global_bytes_per_min: 1 << 30,
        ..PushLimits::default()
    }
}

type Tamper = Box<dyn Fn(&str, PushReply) -> PushReply + Send>;

/// The VDS end in process: what the HTTP pull route does, plus an optional tamper hook.
struct Loopback {
    server: Arc<Database>,
    gate: PushGate,
    clock: Arc<dyn Clock>,
    log: Mutex<Vec<String>>,
    tamper: Mutex<Option<Tamper>>,
}
impl Loopback {
    fn new(server: &Node) -> Arc<Self> {
        Arc::new(Self {
            server: server.db.clone(),
            gate: PushGate::new(roomy()),
            clock: Arc::new(SystemClock),
            log: Mutex::new(Vec::new()),
            tamper: Mutex::new(None),
        })
    }
    fn bundle_gets(&self) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(copy::BUNDLES_PREFIX))
            .count()
    }
    fn tamper(&self, f: impl Fn(&str, PushReply) -> PushReply + Send + 'static) {
        *self.tamper.lock().unwrap() = Some(Box::new(f));
    }
    fn honest(&self) {
        *self.tamper.lock().unwrap() = None;
    }
}
impl PushTransport for Loopback {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Post {
            // Nothing the computer pushes matters here.
            return Ok(PushReply {
                status: 200,
                body: b"{}".to_vec(),
                retry_after: None,
            });
        }
        self.log.lock().unwrap().push(req.path.to_owned());
        let reply = match serve_pull(&self.server, &*self.clock, &self.gate, req.auth, req.path) {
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
        };
        Ok(match &*self.tamper.lock().unwrap() {
            Some(f) => f(req.path, reply),
            None => reply,
        })
    }
}

impl Node {
    fn set_mode(&self, mode: &str) {
        self.db
            .transaction(|c| c.put_setting_json(READ_MODE_KEY, &json!(mode)))
            .unwrap();
    }
}

fn serve_worker(node: &Node) -> SyncWorker {
    SyncWorker::new(
        node.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            serve_packets: true,
            ..WorkerConfig::default()
        },
    )
}
fn computer_worker(node: &Node, wire: &Arc<Loopback>) -> SyncWorker {
    SyncWorker::new(
        node.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            push: Some(PushHandle(wire.clone() as Arc<dyn PushTransport>)),
            copy_poll: Duration::ZERO,
            ..WorkerConfig::default()
        },
    )
}

struct Rig {
    vds: Node,
    computer: Node,
    wire: Arc<Loopback>,
    sealer: SyncWorker,
}
/// VDS `A` with three lastfm listens, its packets sealed; computer `B` paired to it, push target
/// set, read mode `full`.
fn rig() -> Rig {
    let vds = Node::new(A);
    vds.ingest()
        .submit_events(&[vds.event(1), vds.event(2), vds.event(3)])
        .unwrap();
    vds.enable();
    let computer = Node::new(B);
    pair(&vds, &computer);
    computer.set_target(A);
    computer.set_mode("full");
    let mut sealer = serve_worker(&vds);
    let report = sealer.tick();
    assert_eq!(report.error, None, "{report:?}");
    let wire = Loopback::new(&vds);
    Rig {
        vds,
        computer,
        wire,
        sealer,
    }
}
fn round(r: &Rig) -> kapi_sync_io::CopyReport {
    copy_round(
        &r.computer.db,
        &(Arc::new(SystemClock) as Arc<dyn Clock>),
        &Importer::new(Arc::new(SystemClock)),
        &*r.wire,
        &r.computer.target(A),
        CopyLimits::default(),
    )
    .unwrap()
}
fn through(n: &Node) -> i64 {
    n.db.query_row(
        "SELECT COALESCE(MAX(applied_seq), 0) FROM sync_peer_state WHERE author = ?",
        [A],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_serving_vds_seals_without_a_folder_or_target_and_releases_its_outbox() {
    let r = rig();
    assert!(
        r.vds
            .count("sync_packets WHERE author = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'")
            >= 1
    );
    assert_eq!(
        r.vds
            .count("sync_packets WHERE publication_state = 'sealed'"),
        0
    );
    assert_eq!(r.vds.count("sync_outbox"), 0);
}

#[test]
fn the_computer_downloads_incrementally_and_a_second_round_is_idempotent() {
    let mut r = rig();
    assert_eq!(r.computer.lastfm(), 0);
    let first = round(&r);
    assert_eq!(first.error, None, "{first:?}");
    assert!(first.imported >= 1);
    assert_eq!(r.computer.lastfm(), 3);
    let after_first = through(&r.computer);
    assert!(after_first >= 1);
    // Nothing new: the index is empty, nothing is fetched, nothing changes.
    let gets = r.wire.bundle_gets();
    let again = round(&r);
    assert_eq!((again.imported, again.error), (0, None), "{again:?}");
    assert_eq!(r.wire.bundle_gets(), gets + 1, "only the index");
    assert_eq!(r.computer.lastfm(), 3);
    // New VDS data arrives as a new packet; only that one is taken.
    r.vds
        .ingest()
        .submit_events(&[r.vds.event(4), r.vds.event(5)])
        .unwrap();
    assert_eq!(r.sealer.tick().error, None);
    let next = round(&r);
    assert_eq!(next.error, None, "{next:?}");
    assert!(next.imported >= 1);
    assert_eq!(r.computer.lastfm(), 5);
    assert!(through(&r.computer) > after_first);
    // Re-delivering an applied packet is a duplicate: no second import, no double count.
    let bytes: Vec<u8> = r
        .vds
        .db
        .query_row(
            "SELECT packet FROM sync_packets ORDER BY first_seq LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let trust = StoredTrust::load(&r.computer.db).unwrap().unwrap();
    let out = Importer::new(Arc::new(SystemClock))
        .accept(&r.computer.db, &trust, &bytes)
        .unwrap();
    assert!(
        matches!(out, kapi_sync_io::Outcome::Duplicate(_)),
        "{out:?}"
    );
    assert_eq!(r.computer.lastfm(), 5);
}

#[test]
fn a_round_is_bounded_and_continues_where_it_stopped() {
    let mut r = rig();
    for i in 10..13 {
        r.vds.ingest().submit_events(&[r.vds.event(i)]).unwrap();
        assert_eq!(r.sealer.tick().error, None);
    }
    let packets = r
        .vds
        .count("sync_packets WHERE author = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'");
    assert!(packets >= 4, "{packets}");
    let limits = CopyLimits {
        max_packets: 2,
        max_bytes: 16 << 20,
    };
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let importer = Importer::new(clock.clone());
    let mut total = 0;
    let mut rounds = 0;
    loop {
        let rep = copy_round(
            &r.computer.db,
            &clock,
            &importer,
            &*r.wire,
            &r.computer.target(A),
            limits,
        )
        .unwrap();
        assert_eq!(rep.error, None);
        assert!(rep.imported <= 2);
        total += rep.imported;
        rounds += 1;
        if !rep.behind {
            break;
        }
        assert!(rounds < 10);
    }
    assert!(rounds >= 2, "{rounds}");
    assert_eq!(total as i64, packets);
    assert_eq!(r.computer.lastfm(), 6);
}

#[test]
fn a_revoked_device_is_refused_and_nothing_is_applied() {
    let r = rig();
    r.vds
        .db
        .transaction(|c| pairing::revoke_device(c, B, Utc::now()))
        .unwrap();
    let rep = round(&r);
    assert_eq!((rep.imported, rep.error), (0, Some("PUSH_401")), "{rep:?}");
    assert_eq!(rep.halt, Halt::Rejected);
    assert_eq!(r.computer.lastfm(), 0);
    assert_eq!(
        r.wire.bundle_gets(),
        1,
        "the index is refused, no packet is asked for"
    );
}

#[test]
fn damaged_oversized_or_lying_bundles_are_refused_whole() {
    let r = rig();
    // 1. packet bytes changed in transit: the hash the index promised does not match.
    r.wire.tamper(|path, mut reply| {
        if path.starts_with("/v1/sync/bundles/") && !path.contains("/index/") {
            let last = reply.body.len() - 1;
            reply.body[last] ^= 1;
        }
        reply
    });
    let rep = round(&r);
    assert_eq!(
        (rep.imported, rep.error),
        (0, Some("COPY_BAD_BUNDLE")),
        "{rep:?}"
    );
    assert_eq!(r.computer.lastfm(), 0);
    // 2. an index that claims an oversized packet.
    r.wire.tamper(|path, mut reply| {
        if path.contains("/index/") {
            let mut v: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            v["items"][0]["bytes"] = json!(5 * 1024 * 1024);
            reply.body = v.to_string().into_bytes();
        }
        reply
    });
    let rep = round(&r);
    assert_eq!(rep.error, Some("COPY_BAD_REPLY"), "{rep:?}");
    // 3. an index that skips ahead (a gap): refused before anything is downloaded.
    r.wire.tamper(|path, mut reply| {
        if path.contains("/index/") {
            let mut v: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            v["items"][0]["first_seq"] = json!(7);
            v["items"][0]["last_seq"] = json!(9);
            reply.body = v.to_string().into_bytes();
        }
        reply
    });
    let gets = r.wire.bundle_gets();
    let rep = round(&r);
    assert_eq!(rep.error, Some("COPY_GAP"), "{rep:?}");
    assert_eq!(r.wire.bundle_gets(), gets + 1, "index only");
    // 4. a well-hashed packet that is garbage: the importer refuses it.
    r.wire.tamper(|path, mut reply| {
        if !path.starts_with("/v1/sync/bundles/") {
            return reply;
        }
        let garbage = vec![7u8; 600];
        if path.contains("/index/") {
            let mut v: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            v["items"][0]["bytes"] = json!(garbage.len());
            v["items"][0]["hash"] = json!(kapi_sync::packet::packet_sha256(&garbage));
            reply.body = v.to_string().into_bytes();
        } else {
            reply.body = garbage;
        }
        reply
    });
    let rep = round(&r);
    assert_eq!(
        (rep.imported, rep.error),
        (0, Some("COPY_REJECTED")),
        "{rep:?}"
    );
    assert_eq!(r.computer.lastfm(), 0);
    // 5. a foreign author in the index.
    r.wire.tamper(|path, mut reply| {
        if path.contains("/index/") {
            let mut v: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            v["author"] = json!(X);
            reply.body = v.to_string().into_bytes();
        }
        reply
    });
    assert_eq!(round(&r).error, Some("COPY_BAD_REPLY"));
    // The honest VDS still works afterwards: nothing was left half-done.
    r.wire.honest();
    let rep = round(&r);
    assert_eq!(rep.error, None, "{rep:?}");
    assert_eq!(r.computer.lastfm(), 3);
}

#[test]
fn locally_owned_sources_are_not_overwritten_by_the_download() {
    let r = rig();
    // The computer's own ActivityWatch-style rows (a source it owns, never the VDS's).
    let own = Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "watch", "source": "activitywatch", "device_id": B,
        "dedup_key": "activitywatch:local-1", "title": "Yerel pencere", "subtitle": "Örnek",
        "started_at": "2026-11-18T10:00:00Z", "duration_s": 60, "meta": {}}))
    .unwrap();
    r.computer.ingest().submit_events(&[own]).unwrap();
    assert_eq!(r.computer.count("events WHERE source = 'activitywatch'"), 1);
    let rep = round(&r);
    assert_eq!(rep.error, None, "{rep:?}");
    assert_eq!(r.computer.count("events WHERE source = 'activitywatch'"), 1);
    assert_eq!(r.computer.lastfm(), 3);
    // The VDS owns lastfm in the chain; the computer did not take it over.
    let owner: String = r
        .computer
        .db
        .query_row(
            "SELECT owner_device_id FROM sync_source_versions WHERE source = 'lastfm'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(owner, A);
}

#[test]
fn switching_the_mode_starts_and_stops_the_worker_and_keeps_pulled_data() {
    let r = rig();
    let mut w = computer_worker(&r.computer, &r.wire);
    let report = w.tick();
    assert_eq!(report.copy_error, None, "{report:?}");
    assert!(report.copy_imported >= 1, "{report:?}");
    assert_eq!(r.computer.lastfm(), 3);
    let st = copy::status(&r.computer.db).unwrap();
    assert!(
        st.active && st.last_ok_at.is_some() && st.error.is_none(),
        "{st:?}"
    );
    assert!(st.imported_total >= 1 && st.through >= 1);
    // full -> cache: no more bundle requests; the data stays.
    r.computer.set_mode("cache");
    let gets = r.wire.bundle_gets();
    let report = w.tick();
    assert_eq!((report.copy_imported, report.copy_error), (0, None));
    assert_eq!(r.wire.bundle_gets(), gets);
    assert!(!copy::status(&r.computer.db).unwrap().active);
    assert_eq!(r.computer.lastfm(), 3, "pulled data is kept");
    // cache -> full resumes from the stored position.
    r.computer.set_mode("full");
    let mut sealer = serve_worker(&r.vds);
    r.vds.ingest().submit_events(&[r.vds.event(8)]).unwrap();
    assert_eq!(sealer.tick().error, None);
    let report = w.tick();
    assert_eq!(report.copy_error, None, "{report:?}");
    assert_eq!(r.computer.lastfm(), 4);
    // Without a push target (folder/local mode) nothing is active either.
    r.computer
        .db
        .transaction(sync_state::clear_push_target)
        .unwrap();
    assert!(!copy::status(&r.computer.db).unwrap().active);
}

#[test]
fn the_default_mode_is_cache_and_downloads_nothing() {
    let r = rig();
    r.computer
        .db
        .transaction(|c| c.put_setting_json(READ_MODE_KEY, &serde_json::Value::Null))
        .unwrap();
    assert!(!copy::full_mode(&r.computer.db));
    let mut w = computer_worker(&r.computer, &r.wire);
    let report = w.tick();
    assert_eq!((report.copy_imported, report.copy_error), (0, None));
    assert_eq!(r.wire.bundle_gets(), 0);
    assert_eq!(r.computer.lastfm(), 0);
}

#[test]
fn a_vds_failure_backs_off_and_is_reported_with_a_fixed_code() {
    let r = rig();
    r.wire.tamper(|path, mut reply| {
        if path.starts_with("/v1/sync/bundles/") {
            reply.status = 503;
            reply.body = Vec::new();
        }
        reply
    });
    let mut w = computer_worker(&r.computer, &r.wire);
    let report = w.tick();
    assert!(report.copy_error.is_some(), "{report:?}");
    let gets = r.wire.bundle_gets();
    // Backoff: an immediate second tick does not ask again.
    w.tick();
    assert_eq!(r.wire.bundle_gets(), gets);
    let st = copy::status(&r.computer.db).unwrap();
    assert!(st.error.is_some() && st.last_ok_at.is_none(), "{st:?}");
}

#[test]
fn unauthenticated_bundle_requests_get_the_same_401() {
    let r = rig();
    for path in ["/v1/sync/bundles/index/0", "/v1/sync/bundles/1"] {
        let e = serve_pull(&r.vds.db, &SystemClock, &r.wire.gate, None, path).unwrap_err();
        assert_eq!((e.status, e.code), (401, "SYNC_AUTH"));
        let e = serve_pull(&r.vds.db, &SystemClock, &r.wire.gate, Some("x.1.y"), path).unwrap_err();
        assert_eq!(e.status, 401);
    }
    // Signed for another path: refused.
    let keys = r.computer.db.read(control::device_keys).unwrap().unwrap();
    let group = StoredTrust::load(&r.computer.db)
        .unwrap()
        .unwrap()
        .group_id();
    let ts = Utc::now().micros() / 1_000_000;
    let auth = sign_request(&keys.sign_seed, &group, B, "/v1/sync/bundles/index/0", ts).unwrap();
    let e = serve_pull(
        &r.vds.db,
        &SystemClock,
        &r.wire.gate,
        Some(&auth),
        "/v1/sync/bundles/1",
    )
    .unwrap_err();
    assert_eq!(e.status, 401);
    // Bad cursor / unknown packet are fixed errors, not echoes.
    for (path, status, code) in [
        ("/v1/sync/bundles/index/abc", 400, "BAD_CURSOR"),
        ("/v1/sync/bundles/0", 400, "BAD_CURSOR"),
        ("/v1/sync/bundles/9999", 404, "BUNDLE_UNKNOWN"),
    ] {
        let auth = sign_request(
            &keys.sign_seed,
            &group,
            B,
            path,
            Utc::now().micros() / 1_000_000,
        )
        .unwrap();
        let e = serve_pull(&r.vds.db, &SystemClock, &r.wire.gate, Some(&auth), path).unwrap_err();
        assert_eq!((e.status, e.code), (status, code), "{path}");
    }
}

// ---- K37: delete the downloaded copy -------------------------------------------------------

#[test]
fn deleting_the_copy_keeps_own_data_and_a_later_full_copy_downloads_from_zero() {
    use kapi_store::vds_copy::{delete_copy, Refusal, Removed, COPY_STATUS_KEY};
    assert_eq!(COPY_STATUS_KEY, copy::STATUS_KEY);
    let r = rig();
    // the computer's own listen, written before and after the copy
    r.computer
        .ingest()
        .submit_events(&[r.computer.event(1)])
        .unwrap();
    assert_eq!(round(&r).error, None);
    assert_eq!(r.computer.lastfm(), 4);
    let (first_through, first_total) = (through(&r.computer), r.computer.count("events"));
    assert!(first_through >= 1);
    // refused while the mode is full: nothing is touched
    assert_eq!(delete_copy(&r.computer.db).unwrap(), Err(Refusal::Active));
    assert_eq!(r.computer.count("events"), first_total);
    // cache: the VDS's events go, the importer is rewound, the own listen stays
    r.computer.set_mode("cache");
    let removed = delete_copy(&r.computer.db).unwrap().unwrap();
    assert_eq!(
        removed,
        Removed {
            events: 3,
            usage_hours: 0,
            snapshots: 0,
            authors: 1
        }
    );
    assert_eq!(r.computer.lastfm(), 1);
    assert_eq!(
        r.computer
            .count("events WHERE device_id = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'"),
        1
    );
    assert_eq!(through(&r.computer), 0);
    assert_eq!(r.computer.count("sync_packet_ledger"), 0);
    assert_eq!(r.computer.count("sync_operations"), 0);
    // keys, trust and own control state are untouched
    assert!(StoredTrust::load(&r.computer.db).unwrap().is_some());
    let st = copy::status(&r.computer.db).unwrap();
    assert_eq!((st.active, st.imported_total, st.through), (false, 0, 0));
    assert_eq!(st.last_ok_at, None);
    // nothing is requested in cache mode
    let gets = r.wire.bundle_gets();
    let mut w = computer_worker(&r.computer, &r.wire);
    w.tick();
    assert_eq!(r.wire.bundle_gets(), gets);
    // full again: everything comes back from the first packet, once
    r.computer.set_mode("full");
    let again = round(&r);
    assert_eq!(again.error, None, "{again:?}");
    assert!(again.imported >= 1);
    assert_eq!(r.computer.lastfm(), 4);
    assert_eq!(through(&r.computer), first_through);
    assert_eq!(r.computer.count("events"), first_total);
    let idle = round(&r);
    assert_eq!((idle.imported, idle.error), (0, None));
    assert_eq!(r.computer.lastfm(), 4);
    // and a second delete/refill cycle works the same
    r.computer.set_mode("cache");
    assert_eq!(delete_copy(&r.computer.db).unwrap().unwrap().events, 3);
    assert_eq!(
        delete_copy(&r.computer.db).unwrap().unwrap(),
        Removed::default()
    );
}

// ---- K37: the VDS relays member packets --------------------------------------------------

const C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

impl Node {
    /// One ActivityWatch-style usage row (each index is its own hour, so its own record).
    fn aw_usage(&self, index: u32) -> kapi_model::UsageHour {
        kapi_model::UsageHour::from_value(&json!({
            "hour": format!("2026-11-18T{:02}:00:00Z", index % 24), "kind": "app",
            "name": format!("app-{index}"), "seconds": 60, "device_id": self.id}))
        .unwrap()
    }
    fn aw_from(&self, author: &str) -> i64 {
        self.count(&format!("usage_hours WHERE device_id = '{author}'"))
    }
}

/// `member` ingests `n` ActivityWatch-style events (one packet each) and seals them.
fn seal_aw(member: &Node, first: u32, n: u32) {
    let mut w = serve_worker(member);
    // Let the (empty) ActivityWatch baseline finish first, so each event is its own packet.
    for _ in 0..3 {
        assert_eq!(w.tick().error, None);
    }
    for i in first..first + n {
        member.ingest().upsert_usage(&[member.aw_usage(i)]).unwrap();
        assert_eq!(w.tick().error, None);
    }
}

/// The member's sealed packets, in order.
fn sealed(member: &Node) -> Vec<Vec<u8>> {
    member
        .db
        .read(|c| {
            c.all(
                "SELECT packet FROM sync_packets WHERE author = ? ORDER BY first_seq",
                [member.id],
                |r| r.get(0),
            )
        })
        .unwrap()
}

/// Deliver packets to the VDS the way its HTTPS receiver does (relay on).
fn deliver(vds: &Node, packets: &[Vec<u8>], relay: bool) -> Vec<Result<kapi_sync_io::Ack, Reject>> {
    let importer = if relay {
        Importer::new(Arc::new(SystemClock)).with_relay()
    } else {
        Importer::new(Arc::new(SystemClock))
    };
    let gate = PushGate::new(roomy());
    packets
        .iter()
        .map(|bytes| kapi_sync_io::receive_packet(&vds.db, &importer, &SystemClock, &gate, bytes))
        .collect()
}

struct Trio {
    r: Rig,
    member: Node,
}
/// The VDS `A` with its three lastfm listens, computer `B` in full mode, and member `C` paired
/// to the VDS (B has not learned of C yet: its worker pulls the control chain first).
fn trio() -> Trio {
    let r = rig();
    let member = Node::new(C);
    pair(&r.vds, &member);
    Trio { r, member }
}
fn tick(r: &Rig) -> kapi_sync_io::TickReport {
    computer_worker(&r.computer, &r.wire).tick()
}
fn peer_applied(n: &Node, author: &str) -> i64 {
    n.db.query_row(
        "SELECT COALESCE(MAX(applied_seq), 0) FROM sync_peer_state WHERE author = ?",
        [author],
        |r| r.get(0),
    )
    .unwrap()
}
fn signed_get(
    node: &Node,
    vds: &Node,
    path: &str,
) -> Result<kapi_sync_io::PullBody, kapi_sync_io::Reject> {
    let keys = node.db.read(control::device_keys).unwrap().unwrap();
    let group = StoredTrust::load(&node.db).unwrap().unwrap().group_id();
    let ts = Utc::now().micros() / 1_000_000;
    let auth = sign_request(&keys.sign_seed, &group, node.id, path, ts).unwrap();
    serve_pull(
        &vds.db,
        &SystemClock,
        &PushGate::new(roomy()),
        Some(&auth),
        path,
    )
}

#[test]
fn a_full_copy_computer_receives_the_other_members_packets_through_the_vds() {
    let t = trio();
    let r = &t.r;
    seal_aw(&t.member, 1, 2);
    let packets = sealed(&t.member);
    assert_eq!(packets.len(), 2);
    for ack in deliver(&r.vds, &packets, true) {
        ack.unwrap();
    }
    assert_eq!(r.vds.count("sync_relay"), 2);
    // B has its own ActivityWatch data and pushed it too: it must not come back.
    r.computer
        .db
        .transaction(sync_state::clear_push_target)
        .unwrap();
    seal_aw(&r.computer, 1, 2);
    r.computer.set_target(A);
    let own = sealed(&r.computer);
    for ack in deliver(&r.vds, &own, true) {
        ack.unwrap();
    }
    assert_eq!(
        r.vds.count(&format!("sync_relay WHERE author = '{B}'")),
        own.len() as i64
    );
    let own_events = r.computer.aw_from(B);

    let report = tick(r);
    assert_eq!(report.copy_error, None, "{report:?}");
    assert_eq!(r.computer.lastfm(), 3, "the VDS's own packets still arrive");
    assert_eq!(
        r.computer.aw_from(C),
        2,
        "member C's data arrived via the VDS"
    );
    assert_eq!(peer_applied(&r.computer, C), 2);
    assert_eq!(
        peer_applied(&r.computer, B),
        0,
        "never its own packets back"
    );
    assert_eq!(r.computer.aw_from(B), own_events);
    // Asking for its own packets is refused, even by hand.
    let e = signed_get(
        &r.computer,
        &r.vds,
        &format!("/v1/sync/bundles/from/{B}/index/0"),
    )
    .unwrap_err();
    assert_eq!((e.status, e.code), (404, "BUNDLE_UNKNOWN"));
    let e = signed_get(&r.computer, &r.vds, &format!("/v1/sync/bundles/from/{B}/1")).unwrap_err();
    assert_eq!((e.status, e.code), (404, "BUNDLE_UNKNOWN"));

    // Idempotent: nothing new means no packet fetch and no change.
    let gets = r.wire.bundle_gets();
    let again = tick(r);
    assert_eq!(
        (again.copy_imported, again.copy_error),
        (0, None),
        "{again:?}"
    );
    assert_eq!(
        r.wire.bundle_gets(),
        gets + 1,
        "only the VDS author's index"
    );
    assert_eq!(r.computer.aw_from(C), 2);
    // A new member packet is taken alone.
    seal_aw(&t.member, 3, 1);
    let fresh = sealed(&t.member);
    deliver(&r.vds, &fresh[2..], true).pop().unwrap().unwrap();
    let next = tick(r);
    assert_eq!((next.copy_imported, next.copy_error), (1, None), "{next:?}");
    assert_eq!(r.computer.aw_from(C), 3);
}

#[test]
fn a_revoked_caller_or_author_gets_nothing_from_the_relay() {
    let t = trio();
    let r = &t.r;
    seal_aw(&t.member, 1, 1);
    deliver(&r.vds, &sealed(&t.member), true)[0]
        .as_ref()
        .unwrap();
    // Let B learn about C first, then revoke C at the VDS: its packets are no longer served.
    assert_eq!(tick(r).copy_error, None);
    r.vds
        .db
        .transaction(|c| pairing::revoke_device(c, C, Utc::now()))
        .unwrap();
    let e = signed_get(
        &r.computer,
        &r.vds,
        &format!("/v1/sync/bundles/from/{C}/index/0"),
    )
    .unwrap_err();
    assert_eq!((e.status, e.code), (404, "BUNDLE_UNKNOWN"));
    let e = signed_get(&r.computer, &r.vds, &format!("/v1/sync/bundles/from/{C}/1")).unwrap_err();
    assert_eq!((e.status, e.code), (404, "BUNDLE_UNKNOWN"));
    // A revoked caller is refused with the single anonymous answer, before any lookup.
    r.vds
        .db
        .transaction(|c| pairing::revoke_device(c, B, Utc::now()))
        .unwrap();
    for path in [
        format!("/v1/sync/bundles/from/{C}/index/0"),
        format!("/v1/sync/bundles/from/{C}/1"),
        "/v1/sync/bundles/index/0".to_owned(),
    ] {
        let e = signed_get(&r.computer, &r.vds, &path).unwrap_err();
        assert_eq!((e.status, e.code), (401, "SYNC_AUTH"), "{path}");
    }
    // Malformed author or cursor: fixed 400 for an authenticated caller.
    let e = signed_get(&t.member, &r.vds, "/v1/sync/bundles/from/NOT-AN-ID/index/0");
    assert_eq!(
        e.unwrap_err().status,
        401,
        "C is revoked too: nothing is looked at"
    );
}

#[test]
fn malformed_relay_paths_are_fixed_400s() {
    let t = trio();
    for path in [
        "/v1/sync/bundles/from/UPPER-CASE/index/0".to_owned(),
        format!("/v1/sync/bundles/from/{C}/index/x"),
        format!("/v1/sync/bundles/from/{C}/0"),
        format!("/v1/sync/bundles/from/{C}/index"),
        format!("/v1/sync/bundles/from/{}/1", "a".repeat(37)),
    ] {
        let e = signed_get(&t.r.computer, &t.r.vds, &path).unwrap_err();
        assert_eq!((e.status, e.code), (400, "BAD_CURSOR"), "{path}");
    }
    // An unknown author is indistinguishable from a revoked one.
    let e = signed_get(
        &t.r.computer,
        &t.r.vds,
        "/v1/sync/bundles/from/eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee/index/0",
    )
    .unwrap_err();
    assert_eq!((e.status, e.code), (404, "BUNDLE_UNKNOWN"));
}

#[test]
fn a_damaged_member_packet_stops_only_that_author_and_the_rest_arrives_later() {
    let t = trio();
    let r = &t.r;
    seal_aw(&t.member, 1, 3);
    for ack in deliver(&r.vds, &sealed(&t.member), true) {
        ack.unwrap();
    }
    // Every applied packet is relayed, whatever its size: no bound, no hole.
    assert_eq!(
        r.vds.count(&format!("sync_relay WHERE author = '{C}'")),
        r.vds
            .count(&format!("sync_packet_ledger WHERE author = '{C}'"))
    );
    // 1. Bytes changed in transit: C's lane stops, the VDS's own lane is unaffected.
    r.wire.tamper(|path, mut reply| {
        if path.contains("/from/") && !path.contains("/index/") {
            let last = reply.body.len() - 1;
            reply.body[last] ^= 1;
        }
        reply
    });
    let report = tick(r);
    assert_eq!(report.copy_error, Some("COPY_BAD_BUNDLE"), "{report:?}");
    assert_eq!(r.computer.lastfm(), 3);
    assert_eq!(r.computer.aw_from(C), 0);
    // 2. An index that skips ahead is a gap.
    r.wire.tamper(|path, mut reply| {
        if path.contains("/from/") && path.contains("/index/") {
            let mut v: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            if v["items"].as_array().is_some_and(|a| !a.is_empty()) {
                v["items"][0]["first_seq"] = json!(9);
                v["items"][0]["last_seq"] = json!(9);
            }
            reply.body = v.to_string().into_bytes();
        }
        reply
    });
    assert_eq!(tick(r).copy_error, Some("COPY_GAP"));
    assert_eq!(r.computer.aw_from(C), 0);
    // 3. Honest again: everything arrives.
    r.wire.honest();
    let report = tick(r);
    assert_eq!(report.copy_error, None, "{report:?}");
    assert_eq!(r.computer.aw_from(C), 3);
}

#[test]
fn packets_applied_before_the_relay_existed_show_as_a_visible_gap() {
    let t = trio();
    let r = &t.r;
    seal_aw(&t.member, 1, 3);
    let packets = sealed(&t.member);
    // Applied without the relay (as before K37): nothing is kept, and the VDS is ahead.
    for ack in deliver(&r.vds, &packets, false) {
        ack.unwrap();
    }
    assert_eq!(r.vds.count("sync_relay"), 0);
    let report = tick(r);
    assert_eq!(report.copy_error, Some("COPY_RELAY_GAP"), "{report:?}");
    assert_eq!(r.computer.aw_from(C), 0);
    // Later packets are relayed; a computer at zero then sees the missing start as a gap.
    seal_aw(&t.member, 4, 1);
    let fresh = sealed(&t.member);
    deliver(&r.vds, &fresh[packets.len()..], true)
        .pop()
        .unwrap()
        .unwrap();
    assert_eq!(r.vds.count(&format!("sync_relay WHERE author = '{C}'")), 1);
    assert_eq!(tick(r).copy_error, Some("COPY_GAP"));
    assert_eq!(r.computer.aw_from(C), 0);
}

#[test]
fn a_relay_that_cannot_store_fails_the_apply_so_no_packet_is_applied_unrelayed() {
    let t = trio();
    seal_aw(&t.member, 1, 2);
    let packets = sealed(&t.member);
    // Simulate a storage failure of the relay table.
    t.r.vds.db.execute("DROP TABLE sync_relay", []).unwrap();
    let out = deliver(&t.r.vds, &packets, true);
    let e = out[0].as_ref().unwrap_err();
    assert_eq!((e.status, e.code), (503, "SYNC_STORE"));
    assert_eq!(
        peer_applied(&t.r.vds, C),
        0,
        "not applied, so not acknowledged"
    );
    assert_eq!(
        t.r.vds
            .count(&format!("sync_packet_ledger WHERE author = '{C}'")),
        0
    );
}

#[test]
fn the_round_limits_are_shared_fairly_between_authors() {
    let mut t = trio();
    for i in 20..24 {
        t.r.vds.ingest().submit_events(&[t.r.vds.event(i)]).unwrap();
        assert_eq!(t.r.sealer.tick().error, None);
    }
    seal_aw(&t.member, 1, 3);
    for ack in deliver(&t.r.vds, &sealed(&t.member), true) {
        ack.unwrap();
    }
    // The control chain first (C is new to B), then one bounded copy round by hand.
    let mut pull = computer_worker(&t.r.computer, &t.r.wire);
    t.r.computer.set_mode("cache");
    pull.tick();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let importer = Importer::new(clock.clone());
    let limits = CopyLimits {
        max_packets: 2,
        max_bytes: 16 << 20,
    };
    let one = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &t.r.computer.target(A),
        limits,
    )
    .unwrap();
    assert_eq!(
        (one.imported, one.error, one.behind),
        (2, None, true),
        "{one:?}"
    );
    let ledger = |author: &str| {
        t.r.computer
            .count(&format!("sync_packet_ledger WHERE author = '{author}'"))
    };
    assert_eq!(ledger(A), 1, "one packet of the VDS author");
    assert_eq!(ledger(C), 1, "one packet of the member");
    // Rounds continue until everything is in; the byte limit is respected as well.
    let tiny = CopyLimits {
        max_packets: 8,
        max_bytes: 1,
    };
    let stuck = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &t.r.computer.target(A),
        tiny,
    )
    .unwrap();
    assert_eq!((stuck.imported, stuck.behind), (0, true));
    for _ in 0..8 {
        let rep = copy_round(
            &t.r.computer.db,
            &clock,
            &importer,
            &*t.r.wire,
            &t.r.computer.target(A),
            limits,
        )
        .unwrap();
        assert_eq!(rep.error, None, "{rep:?}");
        if !rep.behind {
            break;
        }
    }
    assert_eq!(t.r.computer.lastfm(), 7);
    assert_eq!(t.r.computer.aw_from(C), 3);
}

#[test]
fn the_vds_byte_budget_also_covers_relayed_packets() {
    let t = trio();
    seal_aw(&t.member, 1, 2);
    for ack in deliver(&t.r.vds, &sealed(&t.member), true) {
        ack.unwrap();
    }
    let size = sealed(&t.member)[0].len() as u64;
    // The control chain first (C is new to B), over the roomy wire.
    t.r.computer.set_mode("cache");
    computer_worker(&t.r.computer, &t.r.wire).tick();
    // Then a wire whose per-device budget holds about one of C's packets per minute.
    let tight = Arc::new(Loopback {
        server: t.r.vds.db.clone(),
        gate: PushGate::new(PushLimits {
            device_bytes_per_min: size + size / 2,
            ..roomy()
        }),
        clock: Arc::new(SystemClock),
        log: Mutex::new(Vec::new()),
        tamper: Mutex::new(None),
    });
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let importer = Importer::new(clock.clone());
    let report = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*tight,
        &t.r.computer.target(A),
        CopyLimits::default(),
    )
    .unwrap();
    assert_eq!(report.error, Some("PUSH_429"), "{report:?}");
    assert!(matches!(report.halt, Halt::Retry(_)), "{report:?}");
    assert!(report.imported < 3 + 2, "{report:?}");
    // Nothing is lost: the roomy wire completes it, packet by packet.
    let done = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &t.r.computer.target(A),
        CopyLimits::default(),
    )
    .unwrap();
    assert_eq!(done.error, None, "{done:?}");
    assert_eq!(t.r.computer.lastfm(), 3);
    assert_eq!(t.r.computer.aw_from(C), 2);
}

// ---- K37: full-copy download progress -----------------------------------------------------

#[test]
fn two_author_download_progress_moves_from_unknown_to_partial_to_complete() {
    let mut t = trio();
    for i in 20..23 {
        t.r.vds.ingest().submit_events(&[t.r.vds.event(i)]).unwrap();
        assert_eq!(t.r.sealer.tick().error, None);
    }
    seal_aw(&t.member, 1, 3);
    for ack in deliver(&t.r.vds, &sealed(&t.member), true) {
        ack.unwrap();
    }
    // Let B learn about C via control pull before the first copy round.
    t.r.computer.set_mode("cache");
    computer_worker(&t.r.computer, &t.r.wire).tick();
    t.r.computer.set_mode("full");

    // 1. Before any round: heads unknown -> total/percent are None, complete is false.
    let before = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(
        (
            before.active,
            before.applied,
            before.total,
            before.percent,
            before.complete,
            before.error.as_deref()
        ),
        (true, 0, None, None, false, None),
        "{before:?}"
    );

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let importer = Importer::new(clock.clone());
    let target = t.r.computer.target(A);

    // 2. Round that only learns the index heads (0 packets taken): 0%.
    let probe = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &target,
        CopyLimits {
            max_packets: 0,
            max_bytes: 16 << 20,
        },
    )
    .unwrap();
    assert_eq!(probe.error, None, "{probe:?}");
    assert!(probe.behind);
    copy::record(&t.r.computer.db, &*clock, &probe).unwrap();
    let at_zero = copy::status(&t.r.computer.db).unwrap();
    let expected_total = at_zero.total.expect("heads recorded");
    assert!(expected_total >= 6, "{at_zero:?}");
    assert_eq!(
        (at_zero.applied, at_zero.percent, at_zero.complete),
        (0, Some(0), false),
        "{at_zero:?}"
    );
    assert!(at_zero.last_attempt_at.is_some() && at_zero.last_ok_at.is_some());
    // Member C's device id never leaks into the serialized copy status.
    assert!(!at_zero.to_json().to_string().contains(C));

    // 3. Partial round (1 packet from A + 1 packet from C): strictly between 0 and 100.
    let step_limits = CopyLimits {
        max_packets: 2,
        max_bytes: 16 << 20,
    };
    let part = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &target,
        step_limits,
    )
    .unwrap();
    assert_eq!((part.imported, part.error, part.behind), (2, None, true));
    copy::record(&t.r.computer.db, &*clock, &part).unwrap();
    let mid = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(mid.total, Some(expected_total));
    assert!(mid.applied > 0 && mid.applied < expected_total, "{mid:?}");
    let expected_pct = ((u128::from(mid.applied) * 100) / u128::from(expected_total)) as u8;
    assert_eq!(mid.percent, Some(expected_pct), "{mid:?}");
    assert!(expected_pct > 0 && expected_pct < 100, "{mid:?}");
    assert!(!mid.complete);

    // 4. Finish the remaining packets -> 100% and complete.
    for _ in 0..8 {
        let rep = copy_round(
            &t.r.computer.db,
            &clock,
            &importer,
            &*t.r.wire,
            &target,
            step_limits,
        )
        .unwrap();
        assert_eq!(rep.error, None, "{rep:?}");
        copy::record(&t.r.computer.db, &*clock, &rep).unwrap();
        if !rep.behind {
            break;
        }
    }
    let done = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(
        (done.applied, done.total, done.percent, done.complete),
        (expected_total, Some(expected_total), Some(100), true),
        "{done:?}"
    );
    assert_eq!(done.error, None);

    // 5. A new packet arrives on member C: even a 0-import probe updates heads immediately
    // (< 60s since the previous record) and drops progress below 100%.
    seal_aw(&t.member, 4, 1);
    let fresh = sealed(&t.member);
    deliver(&t.r.vds, &fresh[3..], true).pop().unwrap().unwrap();
    let seen = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &target,
        CopyLimits {
            max_packets: 0,
            max_bytes: 16 << 20,
        },
    )
    .unwrap();
    assert_eq!((seen.imported, seen.error, seen.behind), (0, None, true));
    copy::record(&t.r.computer.db, &*clock, &seen).unwrap();
    let behind_again = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(behind_again.total, Some(expected_total + 1));
    assert_eq!(behind_again.applied, expected_total);
    assert!(!behind_again.complete);
    assert!(behind_again.percent.is_some_and(|p| p < 100));

    // Downloading the new packet returns to 100%.
    let caught_up = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &target,
        CopyLimits::default(),
    )
    .unwrap();
    assert_eq!((caught_up.imported, caught_up.error), (1, None));
    copy::record(&t.r.computer.db, &*clock, &caught_up).unwrap();
    let final_st = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(
        (
            final_st.applied,
            final_st.total,
            final_st.percent,
            final_st.complete
        ),
        (
            expected_total + 1,
            Some(expected_total + 1),
            Some(100),
            true
        )
    );

    // 6. A transient VDS outage preserves the last known heads while reporting the error code.
    t.r.wire.tamper(|path, mut reply| {
        if path.starts_with(copy::BUNDLES_PREFIX) {
            reply.status = 503;
            reply.body.clear();
        }
        reply
    });
    let err_rep = copy_round(
        &t.r.computer.db,
        &clock,
        &importer,
        &*t.r.wire,
        &target,
        CopyLimits::default(),
    )
    .unwrap();
    assert_eq!(err_rep.error, Some("PUSH_5XX"));
    copy::record(&t.r.computer.db, &*clock, &err_rep).unwrap();
    let after_err = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(after_err.error.as_deref(), Some("PUSH_5XX"));
    assert_eq!(after_err.total, Some(expected_total + 1));
    assert_eq!(after_err.percent, Some(100));

    // 7. Switching to cache keeps progress (`active: false`); deleting resets everything.
    t.r.computer.set_mode("cache");
    let cached = copy::status(&t.r.computer.db).unwrap();
    assert!(!cached.active);
    assert_eq!(cached.total, Some(expected_total + 1));
    assert_eq!(cached.percent, Some(100));
    kapi_store::vds_copy::delete_copy(&t.r.computer.db)
        .unwrap()
        .unwrap();
    let cleared = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(
        (
            cleared.active,
            cleared.applied,
            cleared.total,
            cleared.percent,
            cleared.complete,
            cleared.through,
            cleared.imported_total,
        ),
        (false, 0, None, None, false, 0, 0),
        "{cleared:?}"
    );
}

#[test]
fn empty_vds_relay_gap_and_per_author_clamping_progress_cases() {
    // 1. Empty VDS (0 packets): unknown before first round, 0/0 -> 100% complete after.
    let vds = Node::new(A);
    vds.enable();
    let computer = Node::new(B);
    pair(&vds, &computer);
    computer.set_target(A);
    computer.set_mode("full");
    let wire = Loopback::new(&vds);
    let before = copy::status(&computer.db).unwrap();
    assert_eq!(
        (before.total, before.percent, before.complete),
        (None, None, false)
    );
    let report = computer_worker(&computer, &wire).tick();
    assert_eq!(report.copy_error, None);
    let empty_done = copy::status(&computer.db).unwrap();
    assert_eq!(
        (
            empty_done.applied,
            empty_done.total,
            empty_done.percent,
            empty_done.complete
        ),
        (0, Some(0), Some(100), true),
        "{empty_done:?}"
    );

    // 2. COPY_RELAY_GAP: C's head from `heads.peers` is still counted, so progress stays < 100%.
    let t = trio();
    seal_aw(&t.member, 1, 3);
    for ack in deliver(&t.r.vds, &sealed(&t.member), false) {
        ack.unwrap();
    }
    let rep = tick(&t.r);
    assert_eq!(rep.copy_error, Some("COPY_RELAY_GAP"));
    let gap = copy::status(&t.r.computer.db).unwrap();
    assert_eq!(gap.error.as_deref(), Some("COPY_RELAY_GAP"));
    assert!(gap.total.is_some_and(|tot| gap.applied < tot), "{gap:?}");
    assert!(gap.percent.is_some_and(|p| p < 100), "{gap:?}");
    assert!(!gap.complete);

    // 3. Floor rounding & per-author clamping: one author ahead of its stored head cannot hide
    // another author being behind, and 999/1000 floors to 99 (never 100 until complete).
    let hash = "0000000000000000000000000000000000000000000000000000000000000001";
    computer
        .db
        .transaction(|c| {
            c.execute(
                "INSERT OR REPLACE INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
                 VALUES (?1, 10, ?2, '2026-11-18T09:00:00Z')",
                [A, hash],
            )?;
            c.execute(
                "INSERT OR REPLACE INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
                 VALUES (?1, 0, ?2, '2026-11-18T09:00:00Z')",
                [C, hash],
            )?;
            c.put_setting_json(
                copy::STATUS_KEY,
                &json!({
                    "last_attempt_at": 1_764_000_000,
                    "last_ok_at": 1_764_000_000,
                    "error": null,
                    "imported_total": 5,
                    "server": A,
                    "heads": { A: 5, C: 5 }
                }),
            )
        })
        .unwrap();
    let clamped = copy::status(&computer.db).unwrap();
    assert_eq!(
        (
            clamped.applied,
            clamped.total,
            clamped.percent,
            clamped.complete
        ),
        (5, Some(10), Some(50), false),
        "{clamped:?}"
    );

    computer
        .db
        .transaction(|c| {
            c.execute(
                "UPDATE sync_peer_state SET applied_seq = 999 WHERE author = ?1",
                [A],
            )?;
            c.put_setting_json(
                copy::STATUS_KEY,
                &json!({
                    "last_attempt_at": 1_764_000_000,
                    "last_ok_at": 1_764_000_000,
                    "error": null,
                    "imported_total": 100,
                    "server": A,
                    "heads": { A: 1000 }
                }),
            )
        })
        .unwrap();
    let floored = copy::status(&computer.db).unwrap();
    assert_eq!(
        (
            floored.applied,
            floored.total,
            floored.percent,
            floored.complete
        ),
        (999, Some(1000), Some(99), false),
        "{floored:?}"
    );
}
