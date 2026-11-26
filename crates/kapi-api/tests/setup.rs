//! 6.9 first-run setup (`/v1/setup`): the gate, the one-time code, the attempt limits, the
//! transport rule and the atomic vault creation. Synthetic directories, no sockets: requests go
//! through `App::handle` with a chosen TCP peer.
mod common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use common::{panel_dir, World, DEVICE, PASSWORD, TEST_KDF};
use http_body_util::BodyExt;
use kapi_api::http::Cidr;
use kapi_api::setup::{self, SetupConfig};
use kapi_api::state::Config;
use kapi_api::App;
use kapi_model::Utc;
use kapi_store::{Vault, KEYFILE_NAME};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

const NEW_PASSWORD: &str = "kurulum-parolasi-123";

struct Fixture {
    app: App,
    dir: tempfile::TempDir,
    clock: Arc<AtomicI64>,
    log: Arc<Mutex<Vec<String>>>,
    code: String,
}

struct Reply {
    status: u16,
    headers: axum::http::HeaderMap,
    body: Value,
}

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(Utc::parse(common::AT).unwrap().micros()));
    let shared = Arc::clone(&clock);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&log);
    let code = setup::generate_code().unwrap();
    let vault = Vault::pending(dir.path()).unwrap();
    let mut config = Config::new(dir.path());
    config.clock = Arc::new(move || Utc::from_micros(shared.load(Ordering::SeqCst)).unwrap());
    config.runtime_dir = Some(runtime.path().to_owned());
    config.panel_dir = Some(panel_dir());
    config.device_id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
    config.setup = Some(SetupConfig {
        code: code.clone(),
        kdf: TEST_KDF,
        log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
    });
    configure(&mut config);
    // keep the runtime dir alive for the whole test
    std::mem::forget(runtime);
    Fixture {
        app: App::new(vault, config),
        dir,
        clock,
        log,
        code,
    }
}

impl Fixture {
    fn keyfile(&self) -> bool {
        self.dir.path().join(KEYFILE_NAME).exists()
    }

    fn advance(&self, seconds: i64) {
        self.clock.fetch_add(seconds * 1_000_000, Ordering::SeqCst);
    }

    fn logged(&self) -> String {
        self.log.lock().unwrap().join("\n")
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        peer: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut builder = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path)
            .header(header::HOST, "127.0.0.1:8765");
        let payload = body.map(|v| serde_json::to_vec(&v).unwrap());
        if let Some(bytes) = &payload {
            builder = builder
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, bytes.len());
        } else if method != "GET" {
            builder = builder.header(header::CONTENT_LENGTH, 0);
        }
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("host") {
                builder.headers_mut().unwrap().remove(header::HOST);
            }
            builder = builder.header(*name, *value);
        }
        let request = builder
            .body(Body::from(payload.unwrap_or_default()))
            .unwrap();
        let response = self
            .app
            .handle(request, Some(peer.parse().unwrap()))
            .await
            .expect("connection aborted");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// POST /v1/setup from loopback.
    async fn post(&self, body: Value) -> Reply {
        self.send("POST", "/v1/setup", "127.0.0.1", &[], Some(body))
            .await
    }

    fn good(&self) -> Value {
        json!({"code": self.code, "password": NEW_PASSWORD})
    }
}

fn code_of(reply: &Reply) -> &str {
    reply.body["code"].as_str().unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn outside_setup_mode_the_route_does_not_exist() {
    for world in [World::new(), {
        let world = World::new();
        world.unlock().await;
        world
    }] {
        for (method, body) in [
            ("GET", None),
            ("POST", Some(json!({"code": "x", "password": "y"}))),
            ("POST", None),
        ] {
            let reply = world.send(method, "/v1/setup", &[], body).await;
            assert_eq!(reply.status, 404, "{method}");
            assert_eq!(reply.json()["code"], "NOT_FOUND");
        }
        // not even the Host check or a wrong content type changes the answer
        let reply = world
            .send("POST", "/v1/setup", &[("Host", "evil.example")], None)
            .await;
        assert_eq!(reply.status, 404);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_mode_answers_the_status_panel_and_health_and_503s_the_rest() {
    let f = fixture(|_| {});
    let reply = f.send("GET", "/v1/setup", "127.0.0.1", &[], None).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body,
        json!({"setup_required": true, "code_active": true})
    );
    for path in ["/health", "/panel/", "/panel/assets/app.js"] {
        assert_eq!(
            f.send("GET", path, "127.0.0.1", &[], None).await.status,
            200,
            "{path}"
        );
    }
    for (method, path) in [
        ("GET", "/v1/status"),
        ("GET", "/v1/timeline"),
        ("GET", "/v1/panel/session"),
        ("POST", "/v1/panel/login"),
        ("POST", "/v1/unlock"),
        ("POST", "/v1/identity"),
        ("GET", "/public/now"),
        ("GET", "/public/timeline"),
        ("GET", "/app/"),
        ("GET", "/v1/sync/status"),
        ("POST", "/v1/sync/packets"),
        ("POST", "/apis/listenbrainz/1/submit-listens"),
        ("GET", "/v1/nope"),
    ] {
        let reply = f.send(method, path, "127.0.0.1", &[], None).await;
        assert_eq!(reply.status, 503, "{method} {path}");
        // the ListenBrainz-compatible intake keeps its own error body shape
        if !path.starts_with("/apis/") {
            assert_eq!(code_of(&reply), "SETUP_REQUIRED", "{method} {path}");
        }
    }
    assert!(!f.keyfile(), "nothing is created by looking around");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_is_refused_then_waits_grow_and_the_ceiling_voids_the_code() {
    let f = fixture(|_| {});
    for attempt in 1..=setup::FREE_ATTEMPTS {
        let reply = f
            .post(json!({"code": "AAAA-BBBB", "password": NEW_PASSWORD}))
            .await;
        assert_eq!(reply.status, 403, "attempt {attempt}");
        assert_eq!(code_of(&reply), "SETUP_CODE_WRONG");
    }
    // the next attempt waits; even the right code is refused during the wait
    let waiting = f.post(f.good()).await;
    assert_eq!(waiting.status, 429);
    assert_eq!(
        waiting
            .headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    f.advance(6);
    let wrong = f
        .post(json!({"code": "AAAA", "password": NEW_PASSWORD}))
        .await;
    assert_eq!(wrong.status, 403);
    // the second wait is twice as long
    let waiting = f.post(f.good()).await;
    assert_eq!(waiting.status, 429);
    assert_eq!(
        waiting
            .headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("10")
    );
    // keep failing (clock moves past every wait) until the total ceiling voids the code
    let mut failures = setup::FREE_ATTEMPTS + 1;
    while failures < setup::MAX_FAILURES {
        f.advance(400);
        let reply = f
            .post(json!({"code": "AAAA", "password": NEW_PASSWORD}))
            .await;
        assert_eq!(reply.status, 403);
        failures += 1;
    }
    let status = f.send("GET", "/v1/setup", "127.0.0.1", &[], None).await;
    assert_eq!(
        status.body,
        json!({"setup_required": true, "code_active": false})
    );
    f.advance(10_000);
    let late = f.post(f.good()).await;
    assert_eq!(late.status, 403);
    assert_eq!(code_of(&late), "SETUP_CODE_VOID");
    assert!(
        !f.keyfile(),
        "the right code after the ceiling creates nothing"
    );
    let logged = f.logged();
    assert!(logged.contains("yeniden başlat"), "{logged}");
    assert!(!logged.contains(&f.code));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_right_code_creates_the_vault_once_and_leaves_the_server_locked() {
    let f = fixture(|_| {});
    // the code is accepted in any case and without its separators
    let loose = f.code.to_lowercase().replace('-', " ");
    let reply = f
        .post(json!({
            "code": loose, "password": NEW_PASSWORD,
            "device_name": "Sunucu", "timezone": "Europe/Istanbul",
        }))
        .await;
    assert_eq!(reply.status, 200, "{:?}", reply.body);
    let recovery = reply.body["recovery_key"].as_str().unwrap().to_owned();
    assert_eq!(reply.body.as_object().unwrap().len(), 1);
    assert!(recovery.len() >= 20, "{recovery}");
    assert!(f.keyfile());
    assert!(f.dir.path().join("kapi.db").exists());

    // the route is gone for good: 404 for both methods; the second POST never reaches the code
    for (method, body) in [("GET", None), ("POST", Some(f.good()))] {
        let again = f.send(method, "/v1/setup", "127.0.0.1", &[], body).await;
        assert_eq!(again.status, 404, "{method}");
    }
    // ... and the rest of the API is the ordinary locked server (503 LOCKED, not SETUP_REQUIRED)
    let locked = f.send("GET", "/v1/status", "127.0.0.1", &[], None).await;
    assert_eq!(locked.status, 503);
    assert_eq!(code_of(&locked), "LOCKED");
    let session = f
        .send("GET", "/v1/panel/session", "127.0.0.1", &[], None)
        .await;
    assert_eq!(
        session.body,
        json!({"authenticated": false, "locked": true})
    );

    // the web password opens it; name and time zone were stored
    let wrong = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": "yanlis-parola-123"})),
        )
        .await;
    assert_eq!(wrong.status, 401);
    let open = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": NEW_PASSWORD})),
        )
        .await;
    assert_eq!(open.status, 204);
    let live = f.app.state.live().unwrap();
    let id = kapi_store::device::device_id(&live.db).unwrap();
    assert_eq!(
        kapi_store::device::device_name(&live.db, &id).unwrap(),
        "Sunucu"
    );
    let zone = f.app.state.vault_zone(&live).unwrap();
    assert_eq!(zone.name(), "Europe/Istanbul");

    // the returned recovery key is the real one
    f.app.state.lock(true).await;
    let reopened = Vault::open(f.dir.path()).unwrap();
    reopened
        .unlock_with_recovery(&recovery, "yeni-parola-12345")
        .unwrap();

    // neither the code, the password nor the recovery key reached the log
    let logged = f.logged();
    assert!(logged.contains("kasa oluşturuldu"), "{logged}");
    for secret in [f.code.as_str(), NEW_PASSWORD, recovery.as_str()] {
        assert!(!logged.contains(secret));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_concurrent_posts_exactly_one_creates_the_vault() {
    let f = fixture(|_| {});
    let (a, b) = tokio::join!(f.post(f.good()), f.post(f.good()));
    let mut statuses = [a.status, b.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 404]);
    let winner = if a.status == 200 { &a } else { &b };
    assert!(winner.body["recovery_key"].is_string());
    assert!(f.keyfile());
}

#[tokio::test(flavor = "multi_thread")]
async fn code_and_password_cross_only_https_or_a_direct_loopback_hop() {
    let proxy = Cidr::parse("172.28.0.2").unwrap();
    let f = fixture(move |config| config.trusted_proxy_nets = vec![proxy]);
    let good = f.good();
    let insecure = |reply: &Reply| {
        assert_eq!(reply.status, 403);
        assert_eq!(code_of(reply), "SETUP_INSECURE_TRANSPORT");
    };
    // plain http from a remote peer
    insecure(
        &f.send("POST", "/v1/setup", "203.0.113.9", &[], Some(good.clone()))
            .await,
    );
    // a forwarding header from an untrusted peer is ignored (not "https")
    insecure(
        &f.send(
            "POST",
            "/v1/setup",
            "203.0.113.9",
            &[("X-Forwarded-Proto", "https")],
            Some(good.clone()),
        )
        .await,
    );
    // a trusted proxy that says http
    insecure(
        &f.send(
            "POST",
            "/v1/setup",
            "172.28.0.2",
            &[
                ("X-Forwarded-For", "203.0.113.9"),
                ("X-Forwarded-Proto", "http"),
            ],
            Some(good.clone()),
        )
        .await,
    );
    // a local proxy forwarding a remote client is not "this machine"
    insecure(
        &f.send(
            "POST",
            "/v1/setup",
            "127.0.0.1",
            &[("X-Forwarded-For", "203.0.113.9")],
            Some(good.clone()),
        )
        .await,
    );
    // refused requests cost no attempt and do not touch the vault
    assert!(!f.keyfile());
    // the status route is harmless over http
    assert_eq!(
        f.send("GET", "/v1/setup", "203.0.113.9", &[], None)
            .await
            .status,
        200
    );
    // Host and Origin rules of the other password routes apply
    let bad_host = f
        .send(
            "POST",
            "/v1/setup",
            "127.0.0.1",
            &[("Host", "evil.example")],
            Some(good.clone()),
        )
        .await;
    assert_eq!(bad_host.status, 400);
    let bad_origin = f
        .send(
            "POST",
            "/v1/setup",
            "127.0.0.1",
            &[("Origin", "https://evil.example")],
            Some(good.clone()),
        )
        .await;
    assert_eq!(bad_origin.status, 403);
    // behind the trusted proxy with https it is accepted
    let done = f
        .send(
            "POST",
            "/v1/setup",
            "172.28.0.2",
            &[
                ("X-Forwarded-For", "203.0.113.9"),
                ("X-Forwarded-Proto", "https"),
            ],
            Some(good),
        )
        .await;
    assert_eq!(done.status, 200);
    assert!(done.headers.contains_key("strict-transport-security"));
}

#[tokio::test(flavor = "multi_thread")]
async fn body_shape_and_size_are_checked_and_input_mistakes_cost_no_attempt() {
    let f = fixture(|_| {});
    let post = |value: Value| f.post(value);
    assert_eq!(post(json!({"password": NEW_PASSWORD})).await.status, 400);
    assert_eq!(
        post(json!({"code": f.code, "password": NEW_PASSWORD, "x": 1}))
            .await
            .body["code"],
        "FIELD_UNKNOWN"
    );
    assert_eq!(
        post(json!({"code": 5, "password": NEW_PASSWORD}))
            .await
            .body["code"],
        "FIELD_TYPE"
    );
    let big = f
        .post(json!({"code": "x".repeat(5000), "password": NEW_PASSWORD}))
        .await;
    assert_eq!(big.status, 413);
    let no_type = f
        .send(
            "POST",
            "/v1/setup",
            "127.0.0.1",
            &[("Content-Type", "text/plain")],
            Some(f.good()),
        )
        .await;
    assert_eq!(no_type.status, 400);
    // four wrong codes, then a run of right-code-bad-input requests, must not exhaust the free tries
    for _ in 0..4 {
        assert_eq!(
            post(json!({"code": "ZZZZ", "password": NEW_PASSWORD}))
                .await
                .status,
            403
        );
    }
    let short = post(json!({"code": f.code, "password": "kisa"})).await;
    assert_eq!(
        (short.status, code_of(&short)),
        (400, "ACCOUNT_PASSWORD_SHORT")
    );
    let zone =
        post(json!({"code": f.code, "password": NEW_PASSWORD, "timezone": "Yok/Boyle"})).await;
    assert_eq!((zone.status, code_of(&zone)), (400, "TIMEZONE_INVALID"));
    let name = post(json!({"code": f.code, "password": NEW_PASSWORD, "device_name": ""})).await;
    assert_eq!((name.status, code_of(&name)), (400, "FIELD_INVALID"));
    assert!(!f.keyfile());
    let done = post(f.good()).await;
    assert_eq!(done.status, 200, "{:?}", done.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_the_key_file_is_rolled_back_and_the_code_stays_valid() {
    let f = fixture(|_| {});
    // a directory where the database file belongs makes the database step fail
    let blocker = f.dir.path().join("kapi.db");
    std::fs::create_dir(&blocker).unwrap();
    let failed = f.post(f.good()).await;
    assert_eq!((failed.status, code_of(&failed)), (500, "SETUP_FAILED"));
    assert!(!f.keyfile(), "no half-created vault is left behind");
    let status = f.send("GET", "/v1/setup", "127.0.0.1", &[], None).await;
    assert_eq!(
        status.body,
        json!({"setup_required": true, "code_active": true})
    );
    std::fs::remove_dir(&blocker).unwrap();
    assert_eq!(f.post(f.good()).await.status, 200);
    assert!(f.keyfile());
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_removes_only_the_files_setup_creates() {
    let f = fixture(|_| {});
    let backup = f.dir.path().join("kapi.db.yedek");
    let lookalike = f.dir.path().join("kapi.dbx");
    std::fs::write(&backup, b"yedek-icerigi").unwrap();
    std::fs::write(&lookalike, b"baska").unwrap();
    // a directory where the database file belongs makes the step after the key file fail
    let blocker = f.dir.path().join("kapi.db");
    std::fs::create_dir(&blocker).unwrap();
    let failed = f.post(f.good()).await;
    assert_eq!((failed.status, code_of(&failed)), (500, "SETUP_FAILED"));
    assert!(!f.keyfile(), "the key file this setup created is removed");
    assert_eq!(std::fs::read(&backup).unwrap(), b"yedek-icerigi");
    assert_eq!(std::fs::read(&lookalike).unwrap(), b"baska");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_existing_key_file_ends_setup_with_a_conflict() {
    let f = fixture(|_| {});
    // `kapi init` (another process) wins the race
    Vault::create(f.dir.path(), PASSWORD, TEST_KDF).unwrap();
    let reply = f.post(f.good()).await;
    assert_eq!((reply.status, code_of(&reply)), (409, "SETUP_FAILED"));
    assert_eq!(
        f.send("GET", "/v1/setup", "127.0.0.1", &[], None)
            .await
            .status,
        404
    );
}
