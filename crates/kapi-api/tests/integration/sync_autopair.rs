//! K59 automatic VDS pairing between two in-process cores: a synthetic VDS (server role, group
//! owner, anonymous pairing relay) and a synthetic desktop whose HTTPS transport calls the VDS
//! app directly. No sockets, keyring or real service.
use crate::common;
use common::{InProcessTransport, PanelClient, Reply, World, PASSWORD};
use kapi_api::App;
use kapi_sync_io::{PushFail, PushLimits, PushReply, PushRequest, PushTransport};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

const VDS_DEVICE: &str = "00000000-0000-4000-8000-0000000000a1";
const PC_DEVICE: &str = "00000000-0000-4000-8000-0000000000b2";
const ORIGIN: &str = "https://vds.example.test";

/// What the VDS answered an anonymous call.
struct Anon {
    status: u16,
    body: Vec<u8>,
    retry_after: Option<u64>,
}
impl Anon {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

async fn anon_call(app: &App, method: &str, path: &str, body: Option<Vec<u8>>, ip: &str) -> Anon {
    let content_type = (method == "POST").then_some("application/json");
    let (reply, _) = common::send_app(app, method, path, ip, &[], body.as_deref(), content_type)
        .await
        .unwrap_or_else(|_| panic!("aborted"));
    Anon {
        status: reply.status,
        retry_after: reply.header("retry-after").and_then(|v| v.parse().ok()),
        body: reply.body.to_vec(),
    }
}

struct Node {
    world: World,
    panel: PanelClient,
    folder: tempfile::TempDir,
}

impl Node {
    async fn build(
        device: &'static str,
        receiver: bool,
        extra: impl FnOnce(&mut kapi_api::state::Config) + 'static,
    ) -> Self {
        let world = World::with(common::Options {
            configure: Some(Box::new(move |config| {
                config.device.id_source = Some(Arc::new(move || Ok(device.to_owned())));
                if receiver {
                    config.set_role(kapi_api::role::Role::Server, None);
                }
                // stands in for `kapi_server::sync_push::validate_target(_, false)`
                config.sync.push_target_validator = Some(Arc::new(|text| {
                    (text.starts_with("https://") && !text.contains(['@', '?', '#']))
                        .then(|| text.to_owned())
                }));
                extra(config);
            })),
            ..Default::default()
        });
        world.unlock().await;
        let panel = world.panel_login(PASSWORD).await;
        Self {
            world,
            panel,
            folder: tempfile::tempdir().unwrap(),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Reply {
        self.panel
            .call_checked(&self.world, method, path, body)
            .await
    }
    async fn post(&self, path: &str, body: Value) -> Reply {
        self.call("POST", path, Some(body)).await
    }
    async fn ok(&self, path: &str, body: Value) -> Value {
        let reply = self.post(path, body).await;
        assert_eq!(reply.status, 200, "{path}: {}", reply.json());
        reply.json()
    }
    async fn status(&self) -> Value {
        self.call("GET", "/v1/sync/status", None).await.json()
    }
    async fn enable(&self) {
        let key = self
            .post("/v1/account/recovery-key", json!({"password": PASSWORD}))
            .await
            .json()["recovery_key"]
            .as_str()
            .unwrap()
            .to_owned();
        self.ok(
            "/v1/sync/enable",
            json!({"folder": self.folder.path().to_str().unwrap(), "recovery_key": key}),
        )
        .await;
    }
    /// An empty-bodied call (`join-step` takes no body).
    async fn empty_post(&self, path: &str) -> Reply {
        self.call("POST", path, None).await
    }
}

struct Rig {
    vds: Node,
    pc: Node,
    link: Arc<InProcessTransport>,
}

async fn rig_with(limits: Option<PushLimits>) -> Rig {
    let vds = Node::build(VDS_DEVICE, true, move |config| {
        if let Some(limits) = limits {
            config.sync.pair_limits = limits;
        }
    })
    .await;
    vds.enable().await;
    let link = Arc::new(InProcessTransport::relay(
        vds.world.app.clone(),
        tokio::runtime::Handle::current(),
    ));
    let transport = link.clone() as Arc<dyn PushTransport>;
    let pc = Node::build(PC_DEVICE, false, move |config| {
        config.sync.worker.push = Some(kapi_sync_io::worker::PushHandle(transport));
    })
    .await;
    Rig { vds, pc, link }
}
async fn rig() -> Rig {
    rig_with(None).await
}

impl Rig {
    async fn connect_code(&self) -> String {
        let invite = self.vds.ok("/v1/sync/invite", json!({"url": ORIGIN})).await;
        invite["connect"].as_str().unwrap().to_owned()
    }
    async fn anon(&self, method: &str, path: &str, body: Option<Value>) -> Anon {
        let reply = anon_call(
            &self.vds.world.app,
            method,
            path,
            body.map(|b| serde_json::to_vec(&b).unwrap()),
            "203.0.113.9",
        )
        .await;
        common::contract::Contract::load().check_path(method, path, reply.status, &reply.body);
        reply
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_whole_pairing_runs_over_the_relay_after_one_connection_code() {
    let rig = rig().await;
    // 1. the VDS panel: invite with its origin gives the one-line code
    let invite = rig.vds.ok("/v1/sync/invite", json!({"url": ORIGIN})).await;
    let connect = invite["connect"].as_str().unwrap().to_owned();
    assert!(connect.starts_with("kapi-connect-v1:"), "{connect}");
    assert!(invite["invite"]
        .as_str()
        .unwrap()
        .starts_with("kapi-pair1.invite."));
    let decoded = kapi_store::sync_pairing::decode_connect(&connect).unwrap();
    assert_eq!(decoded.url, ORIGIN);
    assert_eq!(decoded.invite, invite["invite"]);
    assert_eq!(decoded.owner_fingerprint, invite["owner_fingerprint"]);
    // the status shows the open invite before any request
    let before = rig.vds.status().await;
    assert_eq!(before["pairing"]["state"], "open");
    assert_eq!(
        before["pairing"]["owner_fingerprint"],
        invite["owner_fingerprint"]
    );
    assert!(before["pairing"].get("device_name").is_none());

    // 2. nothing pending on the desktop yet
    let none = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (none.status, none.json()["code"].clone()),
        (404, json!("NOT_FOUND"))
    );

    // 3. the desktop takes the code; its core sends the request itself
    let started = rig
        .pc
        .ok(
            "/v1/sync/join",
            json!({"connect": connect, "name": "Dizüstü"}),
        )
        .await;
    assert_eq!(started["auto"], true);
    assert_eq!(started["owner_fingerprint"], invite["owner_fingerprint"]);
    let pc_status = rig.pc.status().await;
    assert_eq!(pc_status["join"]["state"], "requested");

    // 4. the VDS panel sees the request with both fingerprints
    let pairing = rig.vds.status().await["pairing"].clone();
    assert_eq!(pairing["state"], "requested");
    assert_eq!(pairing["device_name"], "Dizüstü");
    assert_eq!(pairing["device_fingerprint"], started["sign_fingerprint"]);
    assert_eq!(pairing["sign_fingerprint"], started["sign_fingerprint"]);
    assert_eq!(pairing["kx_fingerprint"], started["kx_fingerprint"]);
    assert_eq!(pairing["owner_fingerprint"], started["owner_fingerprint"]);
    let pair_id = pairing["pair_id"].as_str().unwrap().to_owned();

    // 5. not approved yet: the desktop waits, the relay shows `requested` without an offer
    let waiting = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (waiting.status, waiting.json()),
        (200, json!({"state": "waiting"}))
    );
    let relay = rig
        .anon("GET", &format!("/v1/sync/pair/{pair_id}"), None)
        .await;
    assert_eq!(
        (relay.status, relay.json()),
        (200, json!({"state": "requested"}))
    );

    // 6. one click on the VDS
    let offer = rig
        .vds
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": pair_id, "fingerprint": pairing["device_fingerprint"]}),
        )
        .await;
    let relay = rig
        .anon("GET", &format!("/v1/sync/pair/{pair_id}"), None)
        .await;
    assert_eq!(relay.json()["state"], "approved");
    assert_eq!(relay.json()["offer"], offer["offer"]);

    // 7. the desktop's next poll finishes everything
    let done = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(done.status, 200, "{}", done.json());
    let done = done.json();
    assert_eq!(done["state"], "done");
    assert_eq!(done["push"]["url"], ORIGIN);
    assert_eq!(done["push"]["server_device_id"], VDS_DEVICE);

    // both sides see the device in the group, with VDS admitted as `server`
    for node in [&rig.vds, &rig.pc] {
        let status = node.status().await;
        let devices = status["devices"].as_array().unwrap();
        assert!(devices.iter().any(|d| {
            d["device_id"] == PC_DEVICE && d["role"] == "desktop" && d["status"] == "active"
        }));
        assert!(devices.iter().any(|d| {
            d["device_id"] == VDS_DEVICE && d["role"] == "server" && d["status"] == "active"
        }));
    }
    let vds = rig.pc.call("GET", "/v1/vds", None).await.json();
    assert_eq!(
        (vds["mode"].clone(), vds["origin"].clone()),
        (json!("vds"), json!(ORIGIN))
    );
    assert_eq!(rig.vds.status().await["pairing"], Value::Null);
    assert_eq!(rig.pc.status().await["join"], Value::Null);

    // 8. a repeated step is harmless (installed already), the relay keeps the finished state
    let again = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (again.status, again.json()["state"].clone()),
        (200, json!("done"))
    );
    let relay = rig
        .anon("GET", &format!("/v1/sync/pair/{pair_id}"), None)
        .await;
    assert_eq!(relay.json()["state"], "done");
    assert!(relay.json()["complete"]
        .as_str()
        .unwrap()
        .starts_with("kapi-pair1.complete."));
    // the transport only ever saw the three relay paths
    for (method, path, _) in rig.link.seen.lock().unwrap().iter() {
        assert!(
            (method == "POST" || method == "GET") && path.starts_with("/v1/sync/pair/"),
            "{method} {path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirm_answer_is_recovered_by_the_next_poll() {
    let rig = rig().await;
    let connect = rig.connect_code().await;
    let started = rig
        .pc
        .ok("/v1/sync/join", json!({"connect": connect}))
        .await;
    let pairing = rig.vds.status().await["pairing"].clone();
    rig.vds
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": pairing["pair_id"], "fingerprint": started["sign_fingerprint"]}),
        )
        .await;
    // the VDS finalizes but the answer never arrives
    *rig.link.lose_answer.lock().unwrap() = Some("/v1/sync/pair/confirm".into());
    let lost = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (lost.status, lost.json()["code"].clone()),
        (503, json!("VDS_UNAVAILABLE"))
    );
    assert_eq!(rig.pc.status().await["join"]["state"], "confirmed");
    assert_eq!(rig.pc.status().await["push"], Value::Null);
    // the next poll finds `done` + `complete` on the relay
    let done = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (done.status, done.json()["state"].clone()),
        (200, json!("done")),
        "{}",
        done.json()
    );
    assert_eq!(rig.pc.status().await["push"]["url"], ORIGIN);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_vds_changes_nothing_and_a_reject_ends_the_join() {
    let rig = rig().await;
    let connect = rig.connect_code().await;
    // offline at join: 503, no half-started join
    rig.link.offline.store(true, Ordering::SeqCst);
    let down = rig
        .pc
        .post("/v1/sync/join", json!({"connect": connect}))
        .await;
    assert_eq!(
        (down.status, down.json()["code"].clone()),
        (503, json!("VDS_UNAVAILABLE"))
    );
    assert_eq!(rig.pc.status().await["join"], Value::Null);
    rig.link.offline.store(false, Ordering::SeqCst);
    rig.pc
        .ok("/v1/sync/join", json!({"connect": connect}))
        .await;
    // offline during a step: 503 and the join stays as it was
    rig.link.offline.store(true, Ordering::SeqCst);
    let down = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (down.status, down.json()["code"].clone()),
        (503, json!("VDS_UNAVAILABLE"))
    );
    assert_eq!(rig.pc.status().await["join"]["state"], "requested");
    rig.link.offline.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.pc.empty_post("/v1/sync/join-step").await.json()["state"],
        "waiting"
    );
    // the owner says no
    assert_eq!(rig.vds.post("/v1/sync/reject", json!({})).await.status, 204);
    let rejected = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (rejected.status, rejected.json()),
        (200, json!({"state": "failed", "code": "PAIR_REJECTED"}))
    );
    assert_eq!(rig.pc.status().await["join"], Value::Null);
    let after = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(
        (after.status, after.json()["code"].clone()),
        (404, json!("NOT_FOUND"))
    );
}

struct DelayedFailure {
    relay: InProcessTransport,
    first: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl PushTransport for DelayedFailure {
    fn send(&self, request: PushRequest<'_>) -> Result<PushReply, PushFail> {
        let first = self.first.lock().unwrap().take();
        if let Some((entered, release)) = first {
            entered.send(()).unwrap();
            release.blocking_recv().unwrap();
            return Err(PushFail::Network);
        }
        self.relay.send(request)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_transport_failure_preserves_the_new_pending_join() {
    let vds = Node::build(VDS_DEVICE, true, |_| {}).await;
    vds.enable().await;
    let (entered, first_entered) = oneshot::channel();
    let (release_first, release) = oneshot::channel();
    let transport = Arc::new(DelayedFailure {
        relay: InProcessTransport::relay(vds.world.app.clone(), tokio::runtime::Handle::current()),
        first: Mutex::new(Some((entered, release))),
    });
    let pc = Node::build(PC_DEVICE, false, move |config| {
        config.sync.worker.push = Some(kapi_sync_io::worker::PushHandle(transport));
    })
    .await;
    let invite = vds.ok("/v1/sync/invite", json!({"url": ORIGIN})).await;
    let connect = &invite["connect"];

    let first = pc.post("/v1/sync/join", json!({"connect": connect}));
    let second = async {
        tokio::time::timeout(Duration::from_secs(10), first_entered)
            .await
            .unwrap()
            .unwrap();
        let before = pc.status().await;
        assert_eq!(before["join"]["state"], "requested");
        let started = pc.ok("/v1/sync/join", json!({"connect": connect})).await;
        assert_ne!(started["request"], before["join"]["request"]);
        release_first.send(()).unwrap();
        started
    };
    let (failed, started) = tokio::join!(first, second);
    assert_eq!(failed.status, 503);
    assert_eq!(failed.json()["code"], "VDS_UNAVAILABLE");
    let pending = pc.status().await;
    assert_eq!(pending["join"]["state"], "requested");
    assert_eq!(pending["join"]["request"], started["request"]);
    let step = pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(step.status, 200);
    assert_eq!(step.json()["state"], "waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_folder_preserves_the_previous_pending_join() {
    let rig = rig().await;
    let connect = rig.connect_code().await;
    rig.pc
        .ok(
            "/v1/sync/join",
            json!({"connect": connect, "folder": rig.pc.folder.path()}),
        )
        .await;
    let before = rig.pc.status().await;
    assert_eq!(before["join"]["state"], "requested");

    let failed = rig
        .pc
        .post(
            "/v1/sync/join",
            json!({"connect": connect, "folder": "relative-folder"}),
        )
        .await;
    assert_eq!(failed.status, 400);
    assert_eq!(failed.json()["code"], "SYNC_FOLDER");
    let after = rig.pc.status().await;
    assert_eq!(after["join"], before["join"]);
    assert_eq!(after["folder"], before["folder"]);
    let step = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(step.status, 200);
    assert_eq!(step.json()["state"], "waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_or_stale_connection_codes_and_mixed_forms_are_refused() {
    let rig = rig().await;
    let connect = rig.connect_code().await;
    let invite = rig.vds.status().await["pairing"].clone();
    assert_eq!(invite["state"], "open");
    let fingerprint = invite["owner_fingerprint"].clone();

    let field_invalid = |reply: &Reply| (reply.status, reply.json()["code"].clone());
    for body in [
        json!({}),
        json!({"connect": "nonsense"}),
        json!({"connect": connect.replace("kapi-connect-v1:", "kapi-connect-v9:")}),
        json!({"connect": format!("{}A", &connect[..connect.len() - 2])}),
        json!({"connect": "x".repeat(40_000)}),
        json!({"connect": connect, "invite": "kapi-pair1.invite.x"}),
        json!({"connect": connect, "fingerprint": fingerprint}),
    ] {
        let reply = rig.pc.post("/v1/sync/join", body.clone()).await;
        let (status, code) = field_invalid(&reply);
        assert!(
            (status, code.as_str()) == (400, Some("FIELD_INVALID")) || status == 413,
            "{body}: {status} {code}"
        );
    }
    assert_eq!(rig.pc.status().await["join"], Value::Null);

    // an invite that was replaced: the VDS no longer knows the old code
    assert_eq!(rig.vds.post("/v1/sync/reject", json!({})).await.status, 204);
    let stale = rig
        .pc
        .post("/v1/sync/join", json!({"connect": connect}))
        .await;
    assert_eq!(
        (stale.status, stale.json()["code"].clone()),
        (409, json!("PAIR_UNKNOWN"))
    );
    assert_eq!(rig.pc.status().await["join"], Value::Null);

    // invite urls: only an https origin
    for url in [
        json!("https://vds.example.test/panel"),
        json!("https://vds.example.test?x=1"),
        json!("http://vds.example.test"),
        json!("vds.example.test"),
        json!(""),
    ] {
        let reply = rig.vds.post("/v1/sync/invite", json!({"url": url})).await;
        assert_eq!(
            field_invalid(&reply),
            (400, json!("FIELD_INVALID")),
            "{url}"
        );
    }
    assert_eq!(
        rig.vds
            .post("/v1/sync/invite", json!({"url": 5}))
            .await
            .status,
        400
    );
    // without `url` nothing changes: no connect field
    let plain = rig.vds.ok("/v1/sync/invite", json!({})).await;
    assert!(plain.get("connect").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_answers_everything_it_will_not_explain_the_same_way() {
    let rig = rig().await;
    let uniform = |reply: &Anon| (reply.status, reply.json());
    let expected = (404, json!({"detail": "bulunamadı", "code": "PAIR_UNKNOWN"}));

    // no live invite
    let nothing = rig
        .anon(
            "POST",
            "/v1/sync/pair/request",
            Some(json!({"request": "kapi-pair1.request.AAAA.AAAAAA"})),
        )
        .await;
    assert_eq!(uniform(&nothing), expected);
    let unknown_id = rig
        .anon(
            "GET",
            "/v1/sync/pair/00000000-0000-4000-8000-0000000000ff",
            None,
        )
        .await;
    assert_eq!(uniform(&unknown_id), expected);
    let confirm = rig
        .anon(
            "POST",
            "/v1/sync/pair/confirm",
            Some(json!({"pair_id": "x", "confirm": "kapi-pair1.confirm.AAAA.AAAAAA"})),
        )
        .await;
    assert_eq!(uniform(&confirm), expected);

    // a live invite changes none of these answers
    let invite = rig.vds.ok("/v1/sync/invite", json!({})).await;
    assert!(invite["invite"].is_string());
    let garbage = rig
        .anon(
            "POST",
            "/v1/sync/pair/request",
            Some(json!({"request": "kapi-pair1.request.AAAA.AAAAAA"})),
        )
        .await;
    assert_eq!(uniform(&garbage), expected);
    let pair_id = rig.vds.status().await["pairing"]["pair_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // a known pair id before a request exists reads as `requested` only to someone who has the id
    let known = rig
        .anon("GET", &format!("/v1/sync/pair/{pair_id}"), None)
        .await;
    assert_eq!(known.status, 200);
    // confirm before the owner approved is the same 404
    let early = rig
        .anon(
            "POST",
            "/v1/sync/pair/confirm",
            Some(json!({"pair_id": pair_id, "confirm": "kapi-pair1.confirm.AAAA.AAAAAA"})),
        )
        .await;
    assert_eq!(uniform(&early), expected);
    // a failed attempt with a valid pair id is not distinguishable either, and the invite lives
    assert_eq!(rig.vds.status().await["pairing"]["state"], "open");

    // a core without the receiver (desktop role) has no relay at all
    let desktop = anon_call(
        &rig.pc.world.app,
        "POST",
        "/v1/sync/pair/request",
        Some(serde_json::to_vec(&json!({"request": "x"})).unwrap()),
        "203.0.113.9",
    )
    .await;
    assert_eq!((desktop.status, desktop.json()), expected);
    let desktop = anon_call(
        &rig.pc.world.app,
        "GET",
        "/v1/sync/pair/abc",
        None,
        "203.0.113.9",
    )
    .await;
    assert_eq!((desktop.status, desktop.json()), expected);

    // malformed bodies stay 400, oversize bodies 413
    let bad = rig
        .anon("POST", "/v1/sync/pair/request", Some(json!({"request": 5})))
        .await;
    assert_eq!(bad.status, 400);
    let unknown_field = rig
        .anon(
            "POST",
            "/v1/sync/pair/request",
            Some(json!({"request": "x", "extra": 1})),
        )
        .await;
    assert_eq!(unknown_field.status, 400);
    let huge = rig
        .anon(
            "POST",
            "/v1/sync/pair/request",
            Some(json!({"request": "A".repeat(20_000)})),
        )
        .await;
    assert_eq!(huge.status, 413);
    let huge = rig
        .anon(
            "POST",
            "/v1/sync/pair/confirm",
            Some(json!({"pair_id": "x", "confirm": "A".repeat(20_000)})),
        )
        .await;
    assert_eq!(huge.status, 413);
    // the relay is not part of the panel-session surface: a session cookie adds nothing
    let with_cookie = rig
        .vds
        .world
        .send(
            "GET",
            "/v1/sync/pair/00000000-0000-4000-8000-0000000000ff",
            &[("Cookie", rig.vds.panel.jar.as_str())],
            None,
        )
        .await;
    assert_eq!((with_cookie.status, with_cookie.json()), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_is_rate_limited_per_client_and_a_refusal_changes_nothing() {
    let rig = rig_with(Some(PushLimits {
        anon_rate: 0.001,
        anon_burst: 3.0,
        global_in_flight: 2,
        ..PushLimits::default()
    }))
    .await;
    let invite = rig.vds.ok("/v1/sync/invite", json!({})).await;
    assert!(invite["invite"].is_string());
    let pair_id = rig.vds.status().await["pairing"]["pair_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/v1/sync/pair/{pair_id}");
    for _ in 0..3 {
        assert_eq!(rig.anon("GET", &path, None).await.status, 200);
    }
    let tripped = rig.anon("GET", &path, None).await;
    assert_eq!(tripped.status, 429);
    assert!(tripped.retry_after.is_some());
    assert_eq!(tripped.json()["code"], "RATE_LIMITED");
    // a different client address has its own bucket
    let other = anon_call(&rig.vds.world.app, "GET", &path, None, "203.0.113.77").await;
    assert_eq!(other.status, 200);
    // the owner's panel is not limited by it, and the invite is untouched
    let status = rig.vds.status().await;
    assert_eq!(status["pairing"]["state"], "open");
    assert_eq!(status["pairing"]["attempts"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn onboarding_remembers_the_step_for_the_owner_session_only() {
    let node = Node::build(VDS_DEVICE, true, |_| {}).await;
    let default = node.call("GET", "/v1/panel/onboarding", None).await;
    assert_eq!(default.status, 200);
    assert_eq!(default.json(), json!({"step": "connect", "skipped": []}));
    let saved = node
        .call(
            "PUT",
            "/v1/panel/onboarding",
            Some(json!({"step": "activitywatch", "skipped": ["sources", "sources"]})),
        )
        .await;
    assert_eq!(
        (saved.status, saved.json()),
        (
            200,
            json!({"step": "activitywatch", "skipped": ["sources"]})
        )
    );
    assert_eq!(
        node.call("GET", "/v1/panel/onboarding", None).await.json(),
        json!({"step": "activitywatch", "skipped": ["sources"]})
    );
    for body in [
        json!({"step": "nowhere"}),
        json!({"step": "done", "skipped": ["done"]}),
        json!({"step": "done", "skipped": ["x"]}),
    ] {
        let reply = node.call("PUT", "/v1/panel/onboarding", Some(body)).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!("FIELD_INVALID"))
        );
    }
    assert_eq!(
        node.call("PUT", "/v1/panel/onboarding", Some(json!({"step": 3})))
            .await
            .status,
        400
    );
    assert_eq!(
        node.call("PUT", "/v1/panel/onboarding", Some(json!({})))
            .await
            .status,
        400
    );
    // no anonymous or token-less access; the row is a plain setting (not an export kind)
    let anonymous = node
        .world
        .send("GET", "/v1/panel/onboarding", &[], None)
        .await;
    assert_eq!(anonymous.status, 401);
    let tokens = node.world.tokens();
    let read = node
        .world
        .send(
            "GET",
            "/v1/panel/onboarding",
            &[("Authorization", tokens.read.as_str())],
            None,
        )
        .await;
    assert_eq!(read.status, 403);
    let admin = node
        .world
        .send(
            "GET",
            "/v1/panel/onboarding",
            &[("Authorization", tokens.admin.as_str())],
            None,
        )
        .await;
    assert_eq!(admin.status, 200);
    let export = node
        .world
        .send(
            "GET",
            "/v1/export?kind=setting",
            &[("Authorization", tokens.admin.as_str())],
            None,
        )
        .await;
    assert!(!String::from_utf8_lossy(&export.body).contains("panel.onboarding"));
}

/// Regression: an existing group founded before server-role genesis (founder admitted with
/// `role = desktop`) still binds the VDS as the push target via `join_server_device`'s
/// revision-1 fallback during automatic pairing.
#[tokio::test(flavor = "multi_thread")]
async fn autopair_still_binds_legacy_desktop_founded_vds_group() {
    let vds = Node::build(VDS_DEVICE, true, |_| {}).await;
    let recovery = vds
        .post("/v1/account/recovery-key", json!({"password": PASSWORD}))
        .await
        .json()["recovery_key"]
        .as_str()
        .unwrap()
        .to_owned();
    let key = vds
        .world
        .app
        .state
        .vault
        .verified_recovery_key(&recovery)
        .unwrap();
    let folder = vds.folder.path().to_str().unwrap().to_owned();
    vds.world
        .live()
        .db
        .transaction(|c| {
            kapi_store::sync_control::create_group_in(
                c,
                &key,
                kapi_store::sync_control::Role::Desktop,
                kapi_model::Utc::now(),
            )?;
            kapi_store::sync_state::set_folder(c, &folder)?;
            kapi_store::sync_state::set_worker_enabled(c, true)?;
            kapi_store::sync_state::start_baselines(c, kapi_model::Utc::now())
        })
        .unwrap();
    let vds_status = vds.status().await;
    assert!(vds_status["devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["device_id"] == VDS_DEVICE && d["role"] == "desktop"));

    let link = Arc::new(InProcessTransport::relay(
        vds.world.app.clone(),
        tokio::runtime::Handle::current(),
    ));
    let transport = link.clone() as Arc<dyn PushTransport>;
    let pc = Node::build(PC_DEVICE, false, move |config| {
        config.sync.worker.push = Some(kapi_sync_io::worker::PushHandle(transport));
    })
    .await;
    let rig = Rig { vds, pc, link };

    let connect = rig.connect_code().await;
    rig.pc
        .ok("/v1/sync/join", json!({"connect": connect, "name": "Eski"}))
        .await;
    let pairing = rig.vds.status().await["pairing"].clone();
    rig.vds
        .ok(
            "/v1/sync/approve",
            json!({
                "pair_id": pairing["pair_id"],
                "fingerprint": pairing["device_fingerprint"]
            }),
        )
        .await;
    let done = rig.pc.empty_post("/v1/sync/join-step").await;
    assert_eq!(done.status, 200, "{}", done.json());
    let done = done.json();
    assert_eq!(done["state"], "done");
    assert_eq!(done["push"]["url"], ORIGIN);
    assert_eq!(done["push"]["server_device_id"], VDS_DEVICE);
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_reject_and_join_cancel_preserve_the_new_autopair_attempt() {
    let rig = rig().await;
    let inv_a = rig.vds.ok("/v1/sync/invite", json!({"url": ORIGIN})).await;
    let pair_a = inv_a["pair_id"].as_str().unwrap().to_owned();
    let started_a = rig
        .pc
        .ok("/v1/sync/join", json!({"connect": inv_a["connect"]}))
        .await;
    assert_eq!(started_a["pair_id"], json!(pair_a));

    assert_eq!(
        rig.vds
            .post("/v1/sync/reject", json!({"pair_id": pair_a}))
            .await
            .status,
        204
    );
    assert_eq!(
        rig.pc
            .post("/v1/sync/join-cancel", json!({"pair_id": pair_a}))
            .await
            .status,
        204
    );

    let inv_b = rig.vds.ok("/v1/sync/invite", json!({"url": ORIGIN})).await;
    let pair_b = inv_b["pair_id"].as_str().unwrap().to_owned();
    assert_ne!(pair_a, pair_b);
    let started_b = rig
        .pc
        .ok("/v1/sync/join", json!({"connect": inv_b["connect"]}))
        .await;
    assert_eq!(started_b["pair_id"], json!(pair_b));

    let stale_owner = rig
        .vds
        .post("/v1/sync/reject", json!({"pair_id": pair_a}))
        .await;
    assert_eq!(stale_owner.status, 409);
    let stale_join = rig
        .pc
        .post("/v1/sync/join-cancel", json!({"pair_id": pair_a}))
        .await;
    assert_eq!(stale_join.status, 409);

    assert_eq!(rig.vds.status().await["pairing"]["pair_id"], json!(pair_b));
    assert_eq!(rig.pc.status().await["join"]["pair_id"], json!(pair_b));
    assert_eq!(
        rig.pc.empty_post("/v1/sync/join-step").await.json()["state"],
        "waiting"
    );
}
