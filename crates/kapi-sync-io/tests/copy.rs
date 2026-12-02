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
    serve_pull, sign_request, Clock, Halt, Importer, PushFail, PushGate, PushKind, PushLimits,
    PushReply, PushTransport, StoredTrust, SyncWorker, SystemClock, Trust, WorkerConfig,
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
                control::create_group_in(c, &key, now)?;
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
    fn get(&self, _url: &str, path: &str, auth: &str, _max: usize) -> Result<PushReply, PushFail> {
        self.log.lock().unwrap().push(path.to_owned());
        let reply = match serve_pull(&self.server, &*self.clock, &self.gate, Some(auth), path) {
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
            Some(f) => f(path, reply),
            None => reply,
        })
    }
    fn post(&self, _url: &str, _kind: PushKind, _body: &[u8]) -> Result<PushReply, PushFail> {
        // Nothing the computer pushes matters here.
        Ok(PushReply {
            status: 200,
            body: b"{}".to_vec(),
            retry_after: None,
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
