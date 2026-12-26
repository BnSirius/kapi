//! K31 cache mode in process: a synthetic VDS (receiver, synthetic data) behind `App::handle`,
//! a synthetic B computer whose transport calls that VDS directly. No sockets.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::{Options, World, DEVICE};
use http_body_util::BodyExt;
use kapi_api::App;
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{vds_cache, vds_read_mode, Database, KdfParams, Vault};
use kapi_sync_io::{
    PushFail, PushGate, PushKind, PushLimits, PushMethod, PushReply, PushRequest, PushTransport,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";
const B_ID: &str = "00000000-0000-4000-8000-0000000000b2";
const AUTH: &str = "x-kapi-auth";

fn owner_vault() -> (tempfile::TempDir, Arc<Database>) {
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
    let db = Arc::new(
        Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
            Ok(OWNER.to_owned())
        })
        .unwrap(),
    );
    let key = vault.verified_recovery_key(&recovery.to_string()).unwrap();
    db.transaction(|c| {
        control::create_group_in(c, &key, control::Role::Desktop, Utc::now()).map(|_| ())
    })
    .unwrap();
    (dir, db)
}

fn pair(owner: &Database, joiner: &Database, name: &str) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(owner, now).unwrap();
    let started =
        pairing::join_begin(joiner, &invite.text, &invite.owner_fingerprint, name, now).unwrap();
    let info = pairing::owner_open_request(owner, &started.request, now).unwrap();
    let offer =
        pairing::owner_approve(owner, &info.pair_id, &started.sign_fingerprint, true, now).unwrap();
    let confirm = pairing::join_confirm(joiner, &offer, now).unwrap();
    let done = pairing::owner_finalize(owner, &confirm, now).unwrap();
    pairing::join_finish(joiner, &done.complete, now).unwrap();
}

/// Delivers the owner's control documents straight into the server vault.
struct Controls(Arc<Database>);
impl PushTransport for Controls {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method != PushMethod::Post || req.path != PushKind::Control.path() {
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        let body = req.body.unwrap_or(&[]);
        let clock: Arc<dyn kapi_sync_io::Clock> = Arc::new(kapi_sync_io::SystemClock);
        let importer = kapi_sync_io::Importer::new(Arc::clone(&clock));
        let gate = PushGate::default();
        let status = match kapi_sync_io::receive_control_from(
            &self.0, &importer, &clock, &gate, "t", body,
        ) {
            Ok(_) => 200,
            Err(reject) => reject.status,
        };
        Ok(PushReply {
            status,
            body: Vec::new(),
            retry_after: None,
        })
    }
}

fn push_controls(owner: &Database, server: &Arc<Database>) {
    let target = PushTarget {
        url: "https://kapi.example.test".into(),
        server_device_id: DEVICE.into(),
    };
    let mut pushed = 0;
    let report =
        kapi_sync_io::push_controls(owner, &Controls(server.clone()), &target, &mut pushed, 32)
            .unwrap();
    assert_eq!(report.error, None, "{report:?}");
}

/// The B computer's view of its VDS: calls the server app in process.
struct ToVds {
    server: App,
    handle: tokio::runtime::Handle,
    offline: AtomicBool,
    reads: AtomicUsize,
    paths: Mutex<Vec<String>>,
    hook: Mutex<Option<Box<dyn Fn() + Send>>>,
}
impl PushTransport for ToVds {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Post {
            return Ok(PushReply {
                status: 503,
                body: Vec::new(),
                retry_after: None,
            });
        }
        if !req.path.starts_with("/v1/sync/read") {
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.paths.lock().unwrap().push(req.path.to_owned());
        if self.offline.load(Ordering::SeqCst) {
            return Err(PushFail::Network);
        }
        let request = Request::builder()
            .method("GET")
            .uri(req.path)
            .header(header::HOST, "127.0.0.1:8765")
            .header(AUTH, req.auth.unwrap_or(""))
            .body(Body::empty())
            .unwrap();
        let (status, body) = self.handle.block_on(async {
            let response = self
                .server
                .handle(request, Some("127.0.0.1".parse().unwrap()))
                .await
                .unwrap_or_else(|_| panic!("aborted"));
            let (parts, body) = response.into_parts();
            (
                parts.status.as_u16(),
                body.collect().await.unwrap().to_bytes().to_vec(),
            )
        });
        if body.len() > req.max_bytes {
            return Err(PushFail::Reply);
        }
        if let Some(hook) = self.hook.lock().unwrap().as_ref() {
            hook();
        }
        Ok(PushReply {
            status,
            body,
            retry_after: None,
        })
    }
}

struct Rig {
    server: World,
    b: World,
    owner: Arc<Database>,
    _owner_dir: tempfile::TempDir,
    link: Arc<ToVds>,
    read: String,
    admin: String,
    private: String,
}

async fn rig() -> Rig {
    let server = World::with(Options {
        configure: Some(Box::new(|config| {
            config.set_role(kapi_api::role::Role::Server, None);
            config.sync.receiver_limits = PushLimits {
                read_burst: 1_000.0,
                ..PushLimits::default()
            };
        })),
        ..Default::default()
    });
    server.unlock().await;
    server.seed();
    let (owner_dir, owner) = owner_vault();
    pair(&owner, &server.live().db, "Sunucu");
    // the B computer: its own vault, a member of the same group, synthetic sync keys
    let link = Arc::new(ToVds {
        server: server.app.clone(),
        handle: tokio::runtime::Handle::current(),
        offline: AtomicBool::new(false),
        reads: AtomicUsize::new(0),
        paths: Mutex::new(Vec::new()),
        hook: Mutex::new(None),
    });
    let transport = link.clone() as Arc<dyn PushTransport>;
    let b = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.device.id_source = Some(Arc::new(|| Ok(B_ID.to_owned())));
            config.sync.worker.push = Some(kapi_sync_io::worker::PushHandle(transport));
        })),
        ..Default::default()
    });
    b.unlock().await;
    pair(&owner, &b.live().db, "Bilgisayar");
    push_controls(&owner, &server.live().db);
    b.live()
        .db
        .transaction(|c| {
            sync_state::set_push_target(
                c,
                &PushTarget {
                    url: "https://kapi.example.test".into(),
                    server_device_id: DEVICE.into(),
                },
            )
        })
        .unwrap();
    let tokens = b.tokens();
    Rig {
        server,
        b,
        owner,
        _owner_dir: owner_dir,
        link,
        read: tokens.read,
        admin: tokens.admin,
        private: tokens.private,
    }
}

impl Rig {
    async fn get(&self, token: &str, path: &str) -> common::Reply {
        self.b
            .send("GET", path, &[("Authorization", token)], None)
            .await
    }
    fn kept(&self) -> usize {
        self.b.live().db.read(vds_cache::count).unwrap()
    }
    fn reads(&self) -> usize {
        self.link.reads.load(Ordering::SeqCst)
    }
    fn offline(&self, off: bool) {
        self.link.offline.store(off, Ordering::SeqCst);
    }
    fn titles(reply: &common::Reply) -> Vec<String> {
        reply.json()["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| e["title"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

const TIMELINE: &str = "/v1/timeline?type=listen&limit=10";

#[tokio::test(flavor = "multi_thread")]
async fn a_read_goes_through_the_vds_and_the_copy_is_kept_encrypted() {
    let rig = rig().await;
    // the B computer itself holds no events: everything shown comes from the VDS
    let reply = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.header("x-kapi-source").as_deref(), Some("vds"));
    assert_eq!(reply.header("x-kapi-stale"), None);
    let titles = Rig::titles(&reply);
    assert!(titles.contains(&"Bakır Rüzgâr".to_owned()), "{titles:?}");
    assert_eq!(rig.reads(), 1);
    // kept once, and not readable in the vault file
    assert_eq!(rig.kept(), 1);
    let bytes = std::fs::read(rig.b.data.path().join("kapi.db")).unwrap();
    let needle = "Bakır Rüzgâr".as_bytes();
    assert!(!bytes.windows(needle.len()).any(|w| w == needle));
    // a second identical request (query order does not matter) is a fresh read, same key
    let again = rig
        .get(&rig.read, "/v1/timeline?limit=10&type=listen")
        .await;
    assert_eq!(again.status, 200);
    assert_eq!(rig.reads(), 2);
    assert_eq!(rig.kept(), 1);
    // GET /v1/vds says so
    let vds = rig.get(&rig.read, "/v1/vds").await.json();
    assert_eq!(vds["read_mode"], "cache");
    assert_eq!(vds["reads_from_vds"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_the_last_copy_is_served_marked_stale_and_without_one_it_is_a_503() {
    let rig = rig().await;
    let fresh = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(fresh.status, 200);
    let fetched_at = rig.b.clock.load(Ordering::SeqCst);
    rig.b.advance(3600);
    rig.server.advance(3600);
    rig.offline(true);
    let stale = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(stale.status, 200);
    assert_eq!(stale.header("x-kapi-source").as_deref(), Some("cache"));
    let at = stale.header("x-kapi-stale").expect("stale marker");
    assert_eq!(
        Utc::parse(&at).unwrap().micros(),
        fetched_at,
        "the marker is the time the VDS answered, not now"
    );
    assert_eq!(stale.json(), fresh.json());
    // no copy of this one
    let none = rig.get(&rig.read, "/v1/timeline?type=watch").await;
    assert_eq!(none.status, 503);
    assert_eq!(none.json()["code"], "VDS_UNAVAILABLE");
    // back online: the next read is fresh again
    rig.offline(false);
    rig.b.app.state.vds_reads.reset();
    let back = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(back.header("x-kapi-source").as_deref(), Some("vds"));
    assert_eq!(back.header("x-kapi-stale"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_failure_the_vds_is_left_alone_for_a_while() {
    let rig = rig().await;
    rig.get(&rig.read, TIMELINE).await;
    rig.offline(true);
    let before = rig.reads();
    for _ in 0..4 {
        let reply = rig.get(&rig.read, TIMELINE).await;
        assert_eq!(reply.status, 200);
        assert!(reply.header("x-kapi-stale").is_some());
    }
    assert_eq!(
        rig.reads(),
        before + 1,
        "one attempt, then the copy answers at once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_bound_reader_is_never_sent_to_the_vds() {
    let rig = rig().await;
    let reply = rig.get(&rig.private, TIMELINE).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-kapi-source"), None);
    assert_eq!(
        rig.reads(),
        0,
        "its filters are local; the VDS never sees it"
    );
    assert_eq!(rig.kept(), 0);
    // nothing of the VDS's data shows up (the B computer holds none)
    assert!(Rig::titles(&reply).is_empty());
    // and a caller without a token never reaches it either
    let anonymous = rig.b.send("GET", TIMELINE, &[], None).await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(rig.reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_and_other_routes_are_never_read_through() {
    let rig = rig().await;
    for (method, path) in [
        ("GET", "/v1/status"),
        ("GET", "/v1/tokens"),
        ("GET", "/v1/sync/status"),
        ("GET", "/v1/sources"),
        ("GET", "/v1/now"),
    ] {
        rig.b
            .send(method, path, &[("Authorization", &rig.admin)], None)
            .await;
    }
    let put = rig
        .b
        .send(
            "PUT",
            "/v1/discover/follows/show/1",
            &[("Authorization", &rig.admin)],
            None,
        )
        .await;
    assert_eq!(put.status, 200);
    assert_eq!(rig.reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_follow_shows_at_once_in_cache_mode_and_the_vds_answers_again_once_it_is_acked() {
    let rig = rig().await;
    let ids = |reply: &common::Reply| -> Vec<i64> {
        reply.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["tmdb_id"].as_i64().unwrap())
            .collect()
    };
    // the VDS's list (no follows) is read through and kept
    let fresh = rig.get(&rig.read, "/v1/discover/follows").await;
    assert_eq!(fresh.status, 200);
    assert_eq!(fresh.header("x-kapi-source").as_deref(), Some("vds"));
    assert!(ids(&fresh).is_empty());
    assert_eq!(rig.kept(), 1);
    // the owner follows on this computer: the write is local, the kept answer is dropped and
    // one `follow.set` record waits for the push
    let put = rig
        .b
        .send(
            "PUT",
            "/v1/discover/follows/show/777",
            &[("Authorization", &rig.admin)],
            None,
        )
        .await;
    assert_eq!(put.status, 200);
    assert_eq!(rig.kept(), 0);
    let queued = |rig: &Rig| -> i64 {
        rig.b
            .live()
            .db
            .query_row(
                "SELECT COUNT(*) FROM sync_outbox WHERE type = 'follow.set'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(queued(&rig), 1);
    // until the VDS has it, the list read is answered locally (and shows it), even offline;
    // the VDS is not asked
    let reads = rig.reads();
    let local = rig.get(&rig.read, "/v1/discover/follows").await;
    assert_eq!(local.status, 200);
    assert_eq!(local.header("x-kapi-source"), None);
    assert_eq!(ids(&local), [777]);
    rig.offline(true);
    assert_eq!(
        ids(&rig.get(&rig.read, "/v1/discover/follows").await),
        [777]
    );
    rig.offline(false);
    rig.b.app.state.vds_reads.reset();
    assert_eq!(rig.reads(), reads);
    // the calendar is not served locally (no TMDB or history here): it comes from the VDS
    let calendar = rig.get(&rig.read, "/v1/discover/calendar").await;
    assert_eq!(calendar.header("x-kapi-source").as_deref(), Some("vds"));
    // other reads still go through the VDS
    assert_eq!(
        rig.get(&rig.read, TIMELINE)
            .await
            .header("x-kapi-source")
            .as_deref(),
        Some("vds")
    );
    // acknowledged (the outbox row is released): the VDS answers again
    rig.b
        .live()
        .db
        .transaction(|c| c.execute("DELETE FROM sync_outbox WHERE type = 'follow.set'", []))
        .unwrap();
    let back = rig.get(&rig.read, "/v1/discover/follows").await;
    assert_eq!(back.header("x-kapi-source").as_deref(), Some("vds"));
}

#[tokio::test(flavor = "multi_thread")]
async fn read_mode_is_an_owner_setting_that_switches_the_path() {
    let rig = rig().await;
    // default: cache, even though nothing was ever stored
    let get = rig.get(&rig.read, "/v1/vds/read-mode").await;
    assert_eq!(get.status, 200);
    assert_eq!(get.json(), json!({"read_mode": "cache"}));
    // a reader cannot change it; garbage and unknown fields are refused
    let put = |token: &str, body: Value| {
        let b = &rig.b;
        let token = token.to_owned();
        async move {
            b.send(
                "PUT",
                "/v1/vds/read-mode",
                &[("Authorization", &token)],
                Some(body),
            )
            .await
        }
    };
    assert_eq!(
        put(&rig.read, json!({"read_mode": "full"})).await.status,
        403
    );
    assert_eq!(
        put(&rig.admin, json!({"read_mode": "both"})).await.status,
        400
    );
    assert_eq!(put(&rig.admin, json!({"read_mode": 1})).await.status, 400);
    assert_eq!(put(&rig.admin, json!({})).await.status, 400);
    assert_eq!(
        put(&rig.admin, json!({"read_mode": "full", "x": 1}))
            .await
            .status,
        400
    );
    assert_eq!(
        rig.get(&rig.read, "/v1/vds/read-mode").await.json()["read_mode"],
        "cache"
    );
    // keep a copy, then leave cache mode: the copies are dropped and reads are local again
    rig.get(&rig.read, TIMELINE).await;
    assert_eq!(rig.kept(), 1);
    let done = put(&rig.admin, json!({"read_mode": "full"})).await;
    assert_eq!(done.status, 200);
    assert_eq!(done.json(), json!({"read_mode": "full"}));
    assert_eq!(rig.kept(), 0);
    assert_eq!(
        rig.b.live().db.read(vds_read_mode::get).unwrap(),
        vds_read_mode::ReadMode::Full
    );
    let before = rig.reads();
    let local = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(local.status, 200);
    assert_eq!(local.header("x-kapi-source"), None);
    assert!(
        Rig::titles(&local).is_empty(),
        "the local copy is what is shown"
    );
    assert_eq!(rig.reads(), before);
    let vds = rig.get(&rig.read, "/v1/vds").await.json();
    assert_eq!(vds["read_mode"], "full");
    assert_eq!(vds["reads_from_vds"], false);
    assert_eq!(vds["mode"], "vds");
    // full copy reads local data and the worker is switched on
    assert_eq!(vds["copy"]["active"], true);
    // back to cache
    assert_eq!(
        put(&rig.admin, json!({"read_mode": "cache"})).await.status,
        200
    );
    let again = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(again.header("x-kapi-source").as_deref(), Some("vds"));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_push_target_nothing_is_read_through() {
    let rig = rig().await;
    rig.b
        .live()
        .db
        .transaction(sync_state::clear_push_target)
        .unwrap();
    let reply = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-kapi-source"), None);
    assert_eq!(rig.reads(), 0);
    let vds = rig.get(&rig.read, "/v1/vds").await.json();
    assert_eq!(vds["mode"], "local");
    assert_eq!(vds["reads_from_vds"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_or_clearing_the_target_drops_the_kept_answers() {
    let rig = rig().await;
    rig.get(&rig.read, TIMELINE).await;
    assert_eq!(rig.kept(), 1);
    let cleared = rig
        .b
        .send(
            "DELETE",
            "/v1/sync/push-target",
            &[("Authorization", &rig.admin)],
            None,
        )
        .await;
    assert_eq!(cleared.status, 204);
    assert_eq!(rig.kept(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_way_of_changing_the_target_drops_the_kept_answers() {
    // 7.7: the CLI and the join flow call the store directly, not `PUT /v1/sync/push-target`
    let rig = rig().await;
    rig.get(&rig.read, TIMELINE).await;
    assert_eq!(rig.kept(), 1);
    rig.b
        .live()
        .db
        .transaction(|c| {
            sync_state::set_push_target(
                c,
                &PushTarget {
                    url: "https://other.example.test".into(),
                    server_device_id: DEVICE.into(),
                },
            )
        })
        .unwrap();
    assert_eq!(rig.kept(), 0);
    rig.b
        .live()
        .db
        .transaction(sync_state::clear_push_target)
        .unwrap();
    assert_eq!(rig.kept(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_arrives_after_the_target_changed_is_not_kept() {
    let rig = rig().await;
    let db = rig.b.live().db.clone();
    *rig.link.hook.lock().unwrap() = Some(Box::new(move || {
        // the owner re-points this computer while the old VDS is still answering
        db.transaction(|c| {
            sync_state::set_push_target(
                c,
                &PushTarget {
                    url: "https://other.example.test".into(),
                    server_device_id: DEVICE.into(),
                },
            )
        })
        .unwrap();
    }));
    let reply = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(reply.status, 200);
    assert_eq!(rig.kept(), 0, "a late answer of the old VDS is dropped");
}

#[test]
fn the_kept_answers_are_bounded_and_least_recently_used_go_first() {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(
        dir.path().join("data"),
        "synthetic-password-1",
        KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    let db = Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
        Ok(OWNER.to_owned())
    })
    .unwrap();
    let at = "2026-11-15T12:30:00.000000Z";
    db.transaction(|c| {
        for n in 0..vds_cache::MAX_ENTRIES {
            assert!(vds_cache::put(
                c,
                &format!("/v1/x?n={n}"),
                at,
                b"{\"a\":1}",
                n as i64
            )?);
        }
        Ok(())
    })
    .unwrap();
    // touch the oldest, then overflow: the next-oldest goes, the touched one stays
    db.transaction(|c| {
        assert!(vds_cache::get(c, "/v1/x?n=0", 10_000)?.is_some());
        assert!(vds_cache::put(c, "/v1/new", at, b"{}", 10_001)?);
        Ok(())
    })
    .unwrap();
    db.read(|c| {
        assert_eq!(vds_cache::count(c)?, vds_cache::MAX_ENTRIES);
        assert!(vds_cache::get(c, "/v1/x?n=0", 1).is_ok());
        Ok(())
    })
    .unwrap();
    db.transaction(|c| {
        assert!(vds_cache::get(c, "/v1/x?n=0", 20_000)?.is_some());
        assert!(
            vds_cache::get(c, "/v1/x?n=1", 20_000)?.is_none(),
            "the least recently used went"
        );
        assert!(vds_cache::get(c, "/v1/new", 20_000)?.is_some());
        // too large or not text: not kept
        let big = vec![b' '; vds_cache::MAX_ENTRY_BYTES + 1];
        assert!(!vds_cache::put(c, "/v1/big", at, &big, 1)?);
        assert!(!vds_cache::put(c, "/v1/bin", at, &[0xff, 0xfe], 1)?);
        vds_cache::clear(c)?;
        assert_eq!(vds_cache::count(c)?, 0);
        Ok(())
    })
    .unwrap();
}

// ---- the VDS side ---------------------------------------------------------------------------

struct Signer {
    seed_keys: control::DeviceKeys,
    group: String,
}
impl Signer {
    fn of(rig: &Rig) -> Self {
        let db = rig.b.live().db.clone();
        let keys = db.read(control::device_keys).unwrap().unwrap();
        let trust = kapi_sync_io::StoredTrust::load(&db).unwrap().unwrap();
        Self {
            seed_keys: keys,
            group: trust.group_id(),
        }
    }
    fn read_auth(&self, target: &str, ts: i64) -> String {
        kapi_sync_io::sign_read_request(&self.seed_keys.sign_seed, &self.group, B_ID, target, ts)
            .unwrap()
    }
}

async fn vds_get(rig: &Rig, target: &str, auth: Option<&str>) -> common::Reply {
    let uri = kapi_sync_io::read_request_path(target);
    let mut headers = Vec::new();
    if let Some(auth) = auth {
        headers.push((AUTH, auth));
    }
    rig.server.send("GET", &uri, &headers, None).await
}

fn now_s(rig: &Rig) -> i64 {
    rig.server.clock.load(Ordering::SeqCst) / 1_000_000
}

#[tokio::test(flavor = "multi_thread")]
async fn the_vds_answers_a_signed_allowlisted_read_in_an_envelope() {
    let rig = rig().await;
    let signer = Signer::of(&rig);
    let now = now_s(&rig);
    let target = "/v1/timeline?limit=10&type=listen";
    let reply = vds_get(&rig, target, Some(&signer.read_auth(target, now))).await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let envelope = reply.json();
    assert_eq!(envelope["v"], 1);
    assert_eq!(envelope["status"], 200);
    assert!(envelope["body"]["items"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    // an inner failure keeps its own status inside a 200 envelope
    let bad = "/v1/stats/summary";
    let reply = vds_get(&rig, bad, Some(&signer.read_auth(bad, now))).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["status"], 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_vds_refuses_everything_that_is_not_an_allowlisted_get() {
    let rig = rig().await;
    let signer = Signer::of(&rig);
    let now = now_s(&rig);
    for target in [
        "/v1/tokens",
        "/v1/views",
        "/v1/sources",
        "/v1/status",
        "/v1/now",
        "/v1/stream",
        "/v1/export",
        "/v1/settings",
        "/v1/device",
        "/v1/sync/status",
        "/v1/sync/heads",
        "/v1/sync/keys",
        "/v1/sync/read",
        "/v1/sync/control/1",
        "/v1/account/password",
        "/v1/discover/follows/show/1",
        "/v1/discover/recommendations",
        "/v1/image/events/x",
        "/v1/summary/jobs/x/cancel",
        "/public/timeline",
        "/v1/nothing",
    ] {
        let reply = vds_get(&rig, target, Some(&signer.read_auth(target, now))).await;
        let code = reply.json()["code"].clone();
        let expected = if target == "/public/timeline" {
            "READ_TARGET"
        } else {
            "READ_FORBIDDEN"
        };
        assert_eq!(
            code,
            expected,
            "{target}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        assert!(
            matches!(reply.status, 400 | 403),
            "{target} {}",
            reply.status
        );
    }
    for target in [
        "/v1/timeline/../tokens",
        "/v1//tokens",
        "/v1/timeline%2F..%2Ftokens",
        "v1/timeline",
        "/v1/timeline#x",
        "/v1/timeline?a=b c",
        "",
    ] {
        let reply = vds_get(&rig, target, Some(&signer.read_auth(target, now))).await;
        assert_eq!(reply.status, 400, "{target:?}");
        assert_eq!(reply.json()["code"], "READ_TARGET", "{target:?}");
    }
    // a method other than GET does not exist on the route
    let put = rig
        .server
        .send("PUT", "/v1/sync/read?p=%2Fv1%2Ftimeline", &[], None)
        .await;
    assert_eq!(put.status, 405);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_signature_binds_the_target_the_domain_the_device_and_the_time() {
    let rig = rig().await;
    let signer = Signer::of(&rig);
    let now = now_s(&rig);
    let target = "/v1/timeline?limit=10";
    let other = "/v1/timeline?limit=11";
    let good = signer.read_auth(target, now);
    assert_eq!(vds_get(&rig, target, Some(&good)).await.status, 200);
    let pull_signed = kapi_sync_io::sign_request(
        &signer.seed_keys.sign_seed,
        &signer.group,
        B_ID,
        target,
        now,
    )
    .unwrap();
    let cases: Vec<(&str, String, Option<String>)> = vec![
        (
            "replayed on another target",
            other.into(),
            Some(good.clone()),
        ),
        ("pull-domain signature", target.into(), Some(pull_signed)),
        (
            "stale",
            target.into(),
            Some(signer.read_auth(target, now - 3600)),
        ),
        ("no header", target.into(), None),
        ("garbage", target.into(), Some("garbage".into())),
    ];
    for (what, asked, auth) in cases {
        let reply = vds_get(&rig, &asked, auth.as_deref()).await;
        assert_eq!(reply.status, 401, "{what}");
        assert_eq!(reply.json()["code"], "SYNC_AUTH", "{what}");
    }
    // the plain pull route does not honour a read signature either
    let heads = rig
        .server
        .send(
            "GET",
            "/v1/sync/heads",
            &[(AUTH, &signer.read_auth("/v1/sync/heads", now))],
            None,
        )
        .await;
    assert_eq!(heads.status, 401);
    // extra query parameters next to `p` cannot be signed: generic 401
    let uri = format!("{}&x=1", kapi_sync_io::read_request_path(target));
    let extra = rig.server.send("GET", &uri, &[(AUTH, &good)], None).await;
    assert_eq!(extra.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_is_refused_and_the_b_computer_falls_back_to_its_copy() {
    let rig = rig().await;
    let signer = Signer::of(&rig);
    let fresh = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(fresh.header("x-kapi-source").as_deref(), Some("vds"));
    pairing::owner_revoke_with_capsules(&rig.owner, B_ID, Utc::now()).unwrap();
    push_controls(&rig.owner, &rig.server.live().db);
    let now = now_s(&rig);
    let target = "/v1/timeline?limit=10";
    let reply = vds_get(&rig, target, Some(&signer.read_auth(target, now))).await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.json()["code"], "SYNC_AUTH");
    // the revoked computer is shown only what it already kept, marked stale
    rig.b.app.state.vds_reads.reset();
    let stale = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(stale.status, 200);
    assert!(stale.header("x-kapi-stale").is_some());
    let uncached = rig.get(&rig.read, "/v1/timeline?type=watch").await;
    assert_eq!(uncached.status, 503);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_receiver_the_read_route_does_not_exist() {
    let world = World::new();
    world.unlock().await;
    let reply = world
        .send(
            "GET",
            "/v1/sync/read?p=%2Fv1%2Ftimeline",
            &[(AUTH, "x.1.y")],
            None,
        )
        .await;
    assert_eq!(reply.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_have_their_own_rate_limit_and_an_overloaded_vds_means_the_copy() {
    // a frozen clock never refills: two reads, then 429 with Retry-After
    let server = World::with(Options {
        configure: Some(Box::new(|config| {
            config.set_role(kapi_api::role::Role::Server, None);
            config.sync.receiver_limits = PushLimits {
                read_burst: 2.0,
                read_rate: 0.0001,
                ..PushLimits::default()
            };
        })),
        ..Default::default()
    });
    server.unlock().await;
    server.seed();
    let (_dir, owner) = owner_vault();
    pair(&owner, &server.live().db, "Sunucu");
    let b = World::with(Options {
        configure: Some(Box::new(|config| {
            config.device.id_source = Some(Arc::new(|| Ok(B_ID.to_owned())));
        })),
        ..Default::default()
    });
    b.unlock().await;
    pair(&owner, &b.live().db, "Bilgisayar");
    push_controls(&owner, &server.live().db);
    let signer_db = b.live().db.clone();
    let keys = signer_db.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&signer_db)
        .unwrap()
        .unwrap();
    let group = trust.group_id();
    let device = signer_db.read(kapi_store::device::device_id_in).unwrap();
    let now = server.clock.load(Ordering::SeqCst) / 1_000_000;
    let target = "/v1/timeline?limit=1";
    let auth =
        kapi_sync_io::sign_read_request(&keys.sign_seed, &group, &device, target, now).unwrap();
    let uri = kapi_sync_io::read_request_path(target);
    let headers = [(AUTH, auth.as_str())];
    assert_eq!(server.send("GET", &uri, &headers, None).await.status, 200);
    assert_eq!(server.send("GET", &uri, &headers, None).await.status, 200);
    let limited = server.send("GET", &uri, &headers, None).await;
    assert_eq!(limited.status, 429);
    assert_eq!(limited.json()["code"], "RATE_LIMITED");
    assert!(limited.header("retry-after").is_some());
}

// ---- K37: delete the downloaded copy -------------------------------------------------------

/// What the importer leaves from the VDS author in B's vault (hand-written rows; the real
/// download round trip is `kapi-sync-io/tests/copy.rs`): a foreign event, the author's
/// position and a ledger row, next to one event of this computer.
fn seed_copy(rig: &Rig) {
    let db = &rig.b.live().db;
    for (id, device) in [("foreign-1", DEVICE), ("own-1", B_ID)] {
        db.execute(
            "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
             title, started_at, duration_s, ended_at, meta_json, created_at, updated_at) \
             VALUES (?1, 'span', 'listen', 'lastfm', ?2, ?1, ?1, 'Parça', \
             '2026-11-18T09:00:00Z', 30, '2026-11-18T09:00:30Z', '{}', \
             '2026-11-18T09:00:00Z', '2026-11-18T09:00:00Z')",
            [id, device],
        )
        .unwrap();
    }
    let hash = "0000000000000000000000000000000000000000000000000000000000000001";
    db.execute(
        "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
         VALUES (?1, 3, ?2, '2026-11-18T09:00:00Z')",
        [DEVICE, hash],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sync_packet_ledger (author, first_seq, last_seq, hash, result, applied_at) \
         VALUES (?1, 1, 3, ?2, 'applied', '2026-11-18T09:00:00Z')",
        [DEVICE, hash],
    )
    .unwrap();
}

fn events_of(rig: &Rig) -> i64 {
    rig.b
        .live()
        .db
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_copy_is_an_admin_write_that_needs_cache_mode() {
    let rig = rig().await;
    seed_copy(&rig);
    let call = |token: Option<String>| {
        let b = &rig.b;
        async move {
            let auth = token.map(|t| [("Authorization", t)]);
            match &auth {
                Some([(name, value)]) => {
                    b.send("DELETE", "/v1/vds/copy", &[(name, value)], None)
                        .await
                }
                None => b.send("DELETE", "/v1/vds/copy", &[], None).await,
            }
        }
    };
    // no credential, a reader and the private view's token cannot
    assert_eq!(call(None).await.status, 401);
    assert_eq!(call(Some(rig.read.clone())).await.status, 403);
    assert_eq!(call(Some(rig.private.clone())).await.status, 403);
    assert_eq!(events_of(&rig), 2, "refusals touch nothing");
    // while the copy is on, the worker would refill it: refused with a fixed code
    let put = rig
        .b
        .send(
            "PUT",
            "/v1/vds/read-mode",
            &[("Authorization", &rig.admin)],
            Some(json!({"read_mode": "full"})),
        )
        .await;
    assert_eq!(put.status, 200);
    let refused = call(Some(rig.admin.clone())).await;
    assert_eq!(
        (refused.status, refused.json()["code"].as_str()),
        (409, Some("COPY_ACTIVE"))
    );
    assert_eq!(events_of(&rig), 2);
    let vds = rig.get(&rig.read, "/v1/vds").await.json();
    assert_eq!(vds["copy"]["through"], 3);
    // cache: the foreign event goes, the own one stays, the position is rewound
    rig.b
        .send(
            "PUT",
            "/v1/vds/read-mode",
            &[("Authorization", &rig.admin)],
            Some(json!({"read_mode": "cache"})),
        )
        .await;
    let done = call(Some(rig.admin.clone())).await;
    assert_eq!(done.status, 200, "{:?}", done.json());
    assert_eq!(
        done.json(),
        json!({"events_removed": 1, "usage_removed": 0, "snapshots_removed": 0, "authors_reset": 1})
    );
    assert_eq!(events_of(&rig), 1);
    let vds = rig.get(&rig.read, "/v1/vds").await.json();
    assert_eq!(vds["copy"]["through"], 0);
    assert_eq!(vds["copy"]["imported_total"], 0);
    // repeating is harmless
    let again = call(Some(rig.admin.clone())).await;
    assert_eq!(again.status, 200);
    assert_eq!(again.json()["events_removed"], 0);
    // the VDS itself never deletes what the group sent it
    let server_admin = rig.server.tokens().admin;
    let on_server = rig
        .server
        .send(
            "DELETE",
            "/v1/vds/copy",
            &[("Authorization", &server_admin)],
            None,
        )
        .await;
    assert_eq!(
        (on_server.status, on_server.json()["code"].as_str()),
        (409, Some("COPY_SERVER"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn vds_status_reports_two_author_copy_progress_without_network_or_member_ids() {
    const MEMBER_C: &str = "00000000-0000-4000-8000-0000000000c3";
    const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000002";

    let rig = rig().await;
    let contract = common::contract::Contract::load();
    // Switch read mode in storage directly so no background copy worker races with the
    // synthetic `STATUS_KEY` fixture written below.
    rig.b
        .live()
        .db
        .transaction(|c| {
            kapi_store::vds_read_mode::set(c, kapi_store::vds_read_mode::ReadMode::Full)
        })
        .unwrap();

    // 1. Before any copy round has recorded heads: unknown progress, zero network calls.
    let reply = rig.get(&rig.read, "/v1/vds").await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/vds", &reply);
    assert_eq!(rig.reads(), 0);
    let body = reply.json();
    assert_eq!(body["copy"]["active"], true);
    assert_eq!(body["copy"]["applied"], 0);
    assert_eq!(body["copy"]["total"], Value::Null);
    assert_eq!(body["copy"]["percent"], Value::Null);
    assert_eq!(body["copy"]["complete"], false);

    // 2. Last round recorded two authors' VDS heads (4 + 6 = 10), nothing applied yet -> 0%.
    let db = &rig.b.live().db;
    db.transaction(|c| {
        c.put_setting_json(
            kapi_sync_io::copy::STATUS_KEY,
            &json!({
                "last_attempt_at": 1_764_000_000,
                "last_ok_at": 1_764_000_000,
                "error": null,
                "imported_total": 0,
                "server": DEVICE,
                "heads": { DEVICE: 4, MEMBER_C: 6 }
            }),
        )
    })
    .unwrap();
    let reply = rig.get(&rig.read, "/v1/vds").await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/vds", &reply);
    assert_eq!(rig.reads(), 0, "GET /v1/vds never touches the network");
    assert!(
        !String::from_utf8_lossy(&reply.body).contains(MEMBER_C),
        "other members' device ids must not leak in GET /v1/vds"
    );
    let body = reply.json();
    assert_eq!(body["copy"]["applied"], 0);
    assert_eq!(body["copy"]["total"], 10);
    assert_eq!(body["copy"]["percent"], 0);
    assert_eq!(body["copy"]["complete"], false);
    assert_eq!(body["copy"]["last_attempt_at"], 1_764_000_000);
    assert_eq!(body["copy"]["last_ok_at"], 1_764_000_000);
    assert_eq!(body["copy"]["error"], Value::Null);

    // 3. Partial progress across both authors (2 + 3 = 5 of 10 -> 50%).
    db.transaction(|c| {
        for (author, seq) in [(DEVICE, 2i64), (MEMBER_C, 3i64)] {
            c.execute(
                &format!(
                    "INSERT OR REPLACE INTO sync_peer_state \
                     (author, applied_seq, last_packet_hash, updated_at) \
                     VALUES (?1, {seq}, ?2, '2026-11-18T09:00:00Z')"
                ),
                [author, HASH],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let reply = rig.get(&rig.read, "/v1/vds").await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/vds", &reply);
    assert!(!String::from_utf8_lossy(&reply.body).contains(MEMBER_C));
    let body = reply.json();
    assert_eq!(body["copy"]["through"], 2);
    assert_eq!(body["copy"]["applied"], 5);
    assert_eq!(body["copy"]["total"], 10);
    assert_eq!(body["copy"]["percent"], 50);
    assert_eq!(body["copy"]["complete"], false);

    // 4. Both authors caught up (4 + 6 = 10 of 10 -> 100%, complete: true).
    db.transaction(|c| {
        for (author, seq) in [(DEVICE, 4i64), (MEMBER_C, 6i64)] {
            c.execute(
                &format!("UPDATE sync_peer_state SET applied_seq = {seq} WHERE author = ?1"),
                [author],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let reply = rig.get(&rig.read, "/v1/vds").await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/vds", &reply);
    let body = reply.json();
    assert_eq!(body["copy"]["through"], 4);
    assert_eq!(body["copy"]["applied"], 10);
    assert_eq!(body["copy"]["total"], 10);
    assert_eq!(body["copy"]["percent"], 100);
    assert_eq!(body["copy"]["complete"], true);

    // 5. Cache mode preserves the copy progress with active=false; DELETE resets it.
    let to_cache = rig
        .b
        .send(
            "PUT",
            "/v1/vds/read-mode",
            &[("Authorization", &rig.admin)],
            Some(json!({"read_mode": "cache"})),
        )
        .await;
    assert_eq!(to_cache.status, 200);
    let cached = rig.get(&rig.read, "/v1/vds").await;
    contract.check("GET", "/v1/vds", &cached);
    assert_eq!(cached.json()["copy"]["active"], false);
    assert_eq!(cached.json()["copy"]["percent"], 100);
    assert_eq!(cached.json()["copy"]["complete"], true);

    let deleted = rig
        .b
        .send(
            "DELETE",
            "/v1/vds/copy",
            &[("Authorization", &rig.admin)],
            None,
        )
        .await;
    assert_eq!(deleted.status, 200);
    let after_delete = rig.get(&rig.read, "/v1/vds").await;
    contract.check("GET", "/v1/vds", &after_delete);
    let body = after_delete.json();
    assert_eq!(body["copy"]["applied"], 0);
    assert_eq!(body["copy"]["total"], Value::Null);
    assert_eq!(body["copy"]["percent"], Value::Null);
    assert_eq!(body["copy"]["complete"], false);
    assert_eq!(rig.reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn cache_mode_forwards_local_timezone_only_to_tz_accepting_routes() {
    let rig = rig().await;
    rig.b
        .live()
        .db
        .transaction(|c| c.put_setting_json("timezone", &json!("Europe/Istanbul")))
        .unwrap();

    let stats = rig
        .get(&rig.read, "/v1/stats/summary?period=2026-W47")
        .await;
    assert_eq!(
        stats.status,
        200,
        "{}",
        String::from_utf8_lossy(&stats.body)
    );
    assert_eq!(stats.header("x-kapi-source").as_deref(), Some("vds"));
    assert_eq!(stats.json()["period"]["timezone"], "Europe/Istanbul");

    let expected_stats = "/v1/stats/summary?period=2026-W47&tz=Europe%2FIstanbul";
    let cached = rig
        .b
        .live()
        .db
        .transaction(|c| vds_cache::get(c, expected_stats, 1))
        .unwrap();
    assert!(
        cached.is_some(),
        "answer must be cached under the tz-qualified target"
    );

    let timeline = rig.get(&rig.read, TIMELINE).await;
    assert_eq!(timeline.status, 200);
    assert_eq!(timeline.header("x-kapi-source").as_deref(), Some("vds"));

    let paths = rig.link.paths.lock().unwrap();
    assert_eq!(
        paths.as_slice(),
        [
            kapi_sync_io::read_request_path(expected_stats),
            kapi_sync_io::read_request_path("/v1/timeline?limit=10&type=listen"),
        ]
    );
}
