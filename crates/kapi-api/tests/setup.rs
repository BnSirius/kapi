//! 6.9 first-run setup (`/v1/setup`): the gate, the one-time code, the attempt limits, the
//! transport rule and the atomic vault creation. Synthetic directories, no sockets: requests go
//! through `App::handle` with a chosen TCP peer.
mod common;
use common::{CodedServer, PanelClient, World, PASSWORD, TEST_KDF};
use kapi_api::http::Cidr;
use kapi_api::setup;
use kapi_api::state::Config;
use kapi_api::App;
use kapi_store::{Vault, KEYFILE_NAME};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const NEW_PASSWORD: &str = "kurulum-parolasi-123";

struct Fixture {
    server: CodedServer,
}

impl std::ops::Deref for Fixture {
    type Target = CodedServer;
    fn deref(&self) -> &Self::Target {
        &self.server
    }
}

struct Reply {
    status: u16,
    headers: axum::http::HeaderMap,
    body: Value,
}

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    Fixture {
        server: common::coded_setup_server(configure),
    }
}

impl Fixture {
    fn app(&self) -> &App {
        &self.server.world.app
    }

    fn dir(&self) -> &std::path::Path {
        self.server.world.data.path()
    }

    fn keyfile(&self) -> bool {
        self.dir().join(KEYFILE_NAME).exists()
    }

    fn advance(&self, seconds: i64) {
        self.server
            .world
            .clock
            .fetch_add(seconds * 1_000_000, Ordering::SeqCst);
    }

    fn logged(&self) -> String {
        self.server.log.lock().unwrap().join("\n")
    }

    /// A fresh `App` on the same data directory, as after a process restart.
    async fn restart(&mut self) {
        self.app().state.shutdown().await;
        let world = &mut self.server.world;
        let sync_folder = world.app.state.cfg.sync.server_sync_folder.clone();
        let role = world.app.state.cfg.role();
        let runtime = tempfile::tempdir().unwrap();
        let vault = Vault::open(world.data.path()).unwrap();
        let mut config = common::test_config(world.data.path(), runtime.path(), &world.clock);
        config.set_role(role, None);
        config.sync.server_sync_folder = sync_folder;
        world.app = App::new(vault, config);
        world.runtime = runtime;
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        peer: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        send_to(self.app(), method, path, peer, headers, body).await
    }

    /// POST /v1/setup from loopback.
    async fn post(&self, body: Value) -> Reply {
        self.send("POST", "/v1/setup", "127.0.0.1", &[], Some(body))
            .await
    }

    fn good(&self) -> Value {
        json!({"code": self.server.code, "password": NEW_PASSWORD})
    }
}

async fn send_to(
    app: &App,
    method: &str,
    path: &str,
    peer: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Reply {
    let payload = body.map(|v| serde_json::to_vec(&v).unwrap());
    let (reply, _) = common::send_app(
        app,
        method,
        path,
        peer,
        headers,
        payload.as_deref(),
        payload.as_ref().map(|_| "application/json"),
    )
    .await
    .expect("connection aborted");
    Reply {
        status: reply.status,
        headers: reply.headers,
        body: serde_json::from_slice(&reply.body).unwrap_or(Value::Null),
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
    // the server role also founds its sync group at setup: recovery key + group flag
    assert_eq!(reply.body.as_object().unwrap().len(), 2);
    assert!(recovery.len() >= 20, "{recovery}");
    assert!(f.keyfile());
    assert!(f.dir().join("kapi.db").exists());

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
        json!({"authenticated": false, "locked": true, "instance_role": "server"})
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
    let live = f.app().state.live().unwrap();
    let id = kapi_store::device::device_id(&live.db).unwrap();
    assert_eq!(
        kapi_store::device::device_name(&live.db, &id).unwrap(),
        "Sunucu"
    );
    let zone = f.app().state.vault_zone(&live).unwrap();
    assert_eq!(zone.name(), "Europe/Istanbul");

    // the returned recovery key is the real one
    f.app().state.lifecycle().await.lock(true).await;
    let reopened = Vault::open(f.dir()).unwrap();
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
    let f = fixture(move |config| config.network.trusted_proxy_nets = vec![proxy]);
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
    let blocker = f.dir().join("kapi.db");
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
    let backup = f.dir().join("kapi.db.yedek");
    let lookalike = f.dir().join("kapi.dbx");
    std::fs::write(&backup, b"yedek-icerigi").unwrap();
    std::fs::write(&lookalike, b"baska").unwrap();
    // a directory where the database file belongs makes the step after the key file fail
    let blocker = f.dir().join("kapi.db");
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
    Vault::create(f.dir(), PASSWORD, TEST_KDF).unwrap();
    let reply = f.post(f.good()).await;
    assert_eq!((reply.status, code_of(&reply)), (409, "SETUP_FAILED"));
    assert_eq!(
        f.send("GET", "/v1/setup", "127.0.0.1", &[], None)
            .await
            .status,
        404
    );
}

/// Password path (VDS trial: "wrong password" right after setup). The server derives the key
/// from the exact UTF-8 bytes on both routes: no NFC/NFKC, no trimming, no case folding. What
/// setup stored is what `POST /v1/panel/login` and `POST /v1/unlock` must receive, byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn the_setup_password_opens_the_lock_screen_byte_for_byte() {
    let passwords = [
        "Işıl-İğdır-şğçöü-123",
        "caf\u{e9}-parolasi-123",
        "cafe\u{301}-parolasi-123",
        "  bosluklu parola 123  ",
        "parola-\u{1F511}-uzun-123",
        "kurulum-parolasi-123",
    ];
    for (index, password) in passwords.into_iter().enumerate() {
        for route in ["/v1/panel/login", "/v1/unlock"] {
            let f = fixture(|_| {});
            let made = f.post(json!({"code": f.code, "password": password})).await;
            assert_eq!(made.status, 200, "{index}: {:?}", made.body);
            assert!(
                f.app().state.locked(),
                "{index}: setup leaves the server locked"
            );
            // near misses never open it: other Unicode form, trimmed, other case, dotless/dotted i
            let nfc: String = if password.contains('\u{301}') {
                password.replace("e\u{301}", "\u{e9}")
            } else {
                password.replace('\u{e9}', "e\u{301}")
            };
            let near = [
                nfc,
                password.trim().to_owned(),
                format!("{password} "),
                password.to_uppercase(),
                password.replace('ı', "i").replace('İ', "I"),
            ];
            for wrong in near.into_iter().filter(|wrong| wrong != password).take(3) {
                let reply = f
                    .send(
                        "POST",
                        route,
                        "127.0.0.1",
                        &[],
                        Some(json!({"password": wrong})),
                    )
                    .await;
                assert_eq!(reply.status, 401, "{index} {route}: {wrong:?}");
            }
            let open = f
                .send(
                    "POST",
                    route,
                    "127.0.0.1",
                    &[],
                    Some(json!({"password": password})),
                )
                .await;
            assert_eq!(open.status, 204, "{index} {route}");
            assert!(!f.app().state.locked(), "{index} {route}");
        }
    }
}

/// End-to-end check on a single vault: coded setup → locked vault → `POST /v1/unlock` →
/// `POST /v1/panel/login` (while unlocked via `verify_password`) → `POST /v1/lock` →
/// `POST /v1/panel/login` (while locked via `unlock`), with Turkish letters (`ı İ ş ğ ü ö ç`),
/// leading/trailing spaces and multi-codepoint characters combined in one password.
#[tokio::test(flavor = "multi_thread")]
async fn coded_setup_then_unlock_and_panel_login_accept_turkish_spaces_and_multi_codepoint_password(
) {
    let password = "  ıİşğüöç-a\u{0308}-\u{1F469}\u{200D}\u{1F4BB}  ";
    let f = fixture(|_| {});
    let made = f.post(json!({"code": f.code, "password": password})).await;
    assert_eq!(made.status, 200, "{:?}", made.body);
    assert!(f.app().state.locked(), "setup leaves the vault locked");

    let locked = f.send("GET", "/v1/status", "127.0.0.1", &[], None).await;
    assert_eq!((locked.status, code_of(&locked)), (503, "LOCKED"));

    let unlocked = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": password})),
        )
        .await;
    assert_eq!(unlocked.status, 204);
    assert!(!f.app().state.locked());

    // Already unlocked: `panel_login` verifies against the open vault (`verify_password` path).
    let login_open = f
        .send(
            "POST",
            "/v1/panel/login",
            "127.0.0.1",
            &[],
            Some(json!({"password": password})),
        )
        .await;
    assert_eq!(login_open.status, 204);
    let who = PanelClient::from_login(&login_open.headers);
    assert!(who.jar.starts_with("kapi_session=") && !who.csrf.is_empty());

    let locked_again = f.call(&who, "POST", "/v1/lock", Value::Null).await;
    assert_eq!(locked_again.status, 204);
    assert!(f.app().state.locked());

    // Locked again: `panel_login` opens the vault directly (`unlock` path).
    let login_locked = f
        .send(
            "POST",
            "/v1/panel/login",
            "127.0.0.1",
            &[],
            Some(json!({"password": password})),
        )
        .await;
    assert_eq!(login_locked.status, 204);
    assert!(!f.app().state.locked());
}

/// Intentional boundary (bilinçli sınır): the server hashes raw UTF-8 password bytes without
/// Unicode NFC/NFD normalization. Setting up with NFC `"ü"` (`\u{00fc}`) and attempting to open
/// or sign in with NFD `"u\u{0308}"` is rejected (`401`); only the exact NFC form succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn nfc_u_setup_rejects_nfd_u_unlock_and_login_intentional_boundary() {
    let nfc = "parola-\u{00fc}-sunucu-12";
    let nfd = "parola-u\u{0308}-sunucu-12";
    assert_ne!(nfc.as_bytes(), nfd.as_bytes());

    let f = fixture(|_| {});
    let made = f.post(json!({"code": f.code, "password": nfc})).await;
    assert_eq!(made.status, 200, "{:?}", made.body);
    assert!(f.app().state.locked());

    for route in ["/v1/unlock", "/v1/panel/login"] {
        let rejected = f
            .send(
                "POST",
                route,
                "127.0.0.1",
                &[],
                Some(json!({"password": nfd})),
            )
            .await;
        assert_eq!(
            rejected.status, 401,
            "{route} must reject NFD when set up with NFC"
        );
    }
    assert!(f.app().state.locked());

    let login = f
        .send(
            "POST",
            "/v1/panel/login",
            "127.0.0.1",
            &[],
            Some(json!({"password": nfc})),
        )
        .await;
    assert_eq!(login.status, 204);
    assert!(!f.app().state.locked());

    // Unlocked `verify_password` branch preserves the exact same byte-for-byte boundary.
    let rejected_open = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": nfd})),
        )
        .await;
    assert_eq!(rejected_open.status, 401);
    let accepted_open = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": nfc})),
        )
        .await;
    assert_eq!(accepted_open.status, 204);
}

/// Realistic restart check: coded setup → fresh `App` opened from the same data directory
/// (`Vault::open`, `Role::Server`, no setup code) → `POST /v1/panel/login` → `POST /v1/lock` →
/// second restart → `POST /v1/unlock` → `POST /v1/account/password` → third restart →
/// `POST /v1/panel/login`, using (a) Turkish characters + punctuation, (b) NFD `"e\u{0301}"`,
/// and (c) leading/trailing spaces.
#[tokio::test(flavor = "multi_thread")]
async fn coded_setup_survives_restart_with_turkish_nfd_and_whitespace_passwords() {
    let cases = [
        (
            "Şifre-Çok.Güzel ıİğĞ",
            "Sifre-Cok.Guzel iIgG",
            "  Şifre-Çok.Güzel ıİğĞ-2  ",
        ),
        (
            "parola-e\u{0301}-sunucu-12",
            "parola-\u{00e9}-sunucu-12",
            "parola-e\u{0301}-yeni-123",
        ),
        (
            "  parola bosluklu 12  ",
            "parola bosluklu 12",
            "  yeni parola bosluk 12  ",
        ),
    ];

    for (password, near_miss, rotated) in cases {
        let mut f = server_fixture(None);
        let made = f.post(json!({"code": f.code, "password": password})).await;
        assert_eq!(made.status, 200, "{password:?}: {:?}", made.body);
        assert!(f.app().state.locked());

        // Simulate a server restart on the exact same data directory.
        f.restart().await;
        assert_eq!(
            f.send("GET", "/v1/setup", "127.0.0.1", &[], None)
                .await
                .status,
            404
        );
        let session = f
            .send("GET", "/v1/panel/session", "127.0.0.1", &[], None)
            .await;
        assert_eq!(
            session.body,
            json!({"authenticated": false, "locked": true, "instance_role": "server"})
        );

        let wrong = f
            .send(
                "POST",
                "/v1/panel/login",
                "127.0.0.1",
                &[],
                Some(json!({"password": near_miss})),
            )
            .await;
        assert_eq!(wrong.status, 401, "{password:?} vs {near_miss:?}");

        let login = f
            .send(
                "POST",
                "/v1/panel/login",
                "127.0.0.1",
                &[],
                Some(json!({"password": password})),
            )
            .await;
        assert_eq!(login.status, 204, "{password:?}: {:?}", login.body);
        assert!(!f.app().state.locked());
        let who = PanelClient::from_login(&login.headers);

        let locked = f.call(&who, "POST", "/v1/lock", Value::Null).await;
        assert_eq!(locked.status, 204);
        assert!(f.app().state.locked());

        // Second restart: `/v1/unlock` opens with the exact same password.
        f.restart().await;
        let unlocked = f
            .send(
                "POST",
                "/v1/unlock",
                "127.0.0.1",
                &[],
                Some(json!({"password": password})),
            )
            .await;
        assert_eq!(unlocked.status, 204, "{password:?}: {:?}", unlocked.body);
        assert!(!f.app().state.locked());

        // Rotate password via `/v1/account/password`, restart again, and verify login.
        let login = f
            .send(
                "POST",
                "/v1/panel/login",
                "127.0.0.1",
                &[],
                Some(json!({"password": password})),
            )
            .await;
        assert_eq!(login.status, 204);
        let who = PanelClient::from_login(&login.headers);
        let changed = f
            .call(
                &who,
                "POST",
                "/v1/account/password",
                json!({"current": password, "new": rotated}),
            )
            .await;
        assert_eq!(changed.status, 204, "{password:?}: {:?}", changed.body);

        f.restart().await;
        let old_rejected = f
            .send(
                "POST",
                "/v1/panel/login",
                "127.0.0.1",
                &[],
                Some(json!({"password": password})),
            )
            .await;
        assert_eq!(old_rejected.status, 401);
        let new_accepted = f
            .send(
                "POST",
                "/v1/panel/login",
                "127.0.0.1",
                &[],
                Some(json!({"password": rotated})),
            )
            .await;
        assert_eq!(new_accepted.status, 204);
        assert!(!f.app().state.locked());
    }
}

/// Verifies that production `KdfParams::default()` (opslimit=2, memlimit=64 MiB) is written to
/// `kapi.keys.json` during coded setup and read back identically on restart + panel login / unlock.
#[tokio::test(flavor = "multi_thread")]
async fn coded_setup_with_production_kdf_params_reopens_after_restart() {
    let default_kdf = kapi_store::KdfParams::default();
    let password = "Şifre-Çok.Güzel ıİğĞ";
    let mut f = fixture(|config| {
        if let Some(kapi_api::state::SetupMode::Code(code)) = &mut config.setup {
            code.kdf = default_kdf;
        }
    });
    let made = f.post(json!({"code": f.code, "password": password})).await;
    assert_eq!(made.status, 200, "{:?}", made.body);
    assert!(f.app().state.locked());

    let keyfile: Value =
        serde_json::from_slice(&std::fs::read(f.dir().join(KEYFILE_NAME)).unwrap()).unwrap();
    let kdf_doc = &keyfile["slots"]["password"]["kdf"];
    assert_eq!(kdf_doc["name"], json!("argon2id"));
    assert_eq!(kdf_doc["opslimit"], json!(default_kdf.opslimit));
    assert_eq!(kdf_doc["memlimit"], json!(default_kdf.memlimit));

    f.restart().await;
    let login = f
        .send(
            "POST",
            "/v1/panel/login",
            "127.0.0.1",
            &[],
            Some(json!({"password": password})),
        )
        .await;
    assert_eq!(login.status, 204, "{:?}", login.body);
    assert!(!f.app().state.locked());

    let who = PanelClient::from_login(&login.headers);
    let locked = f.call(&who, "POST", "/v1/lock", Value::Null).await;
    assert_eq!(locked.status, 204);
    let unlocked = f
        .send(
            "POST",
            "/v1/unlock",
            "127.0.0.1",
            &[],
            Some(json!({"password": password})),
        )
        .await;
    assert_eq!(unlocked.status, 204);
    assert!(!f.app().state.locked());
}

// ---- server role: the sync group is founded together with the vault ------------------------

impl Fixture {
    /// Unlocks, logs into the panel and returns a caller for the owner routes.
    async fn owner(&self) -> PanelClient {
        let open = self
            .send(
                "POST",
                "/v1/unlock",
                "127.0.0.1",
                &[],
                Some(json!({"password": NEW_PASSWORD})),
            )
            .await;
        assert_eq!(open.status, 204);
        self.server.world.panel_login(NEW_PASSWORD).await
    }

    async fn call(&self, who: &PanelClient, method: &str, path: &str, body: Value) -> Reply {
        let headers = who.headers(method);
        self.send(
            method,
            path,
            "127.0.0.1",
            &headers,
            (method != "GET").then_some(body),
        )
        .await
    }
}

fn server_fixture(folder: Option<String>) -> Fixture {
    fixture(move |config| {
        config.set_role(kapi_api::role::Role::Server, None);
        config.sync.server_sync_folder = folder;
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_role_founds_the_sync_group_during_setup() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("senkron");
    let f = server_fixture(Some(path.to_str().unwrap().to_owned()));
    let reply = f.post(f.good()).await;
    assert_eq!(reply.status, 200, "{:?}", reply.body);
    assert_eq!(reply.body["sync_group"], json!(true));
    let recovery = reply.body["recovery_key"].as_str().unwrap().to_owned();
    assert!(path.is_dir(), "the sync folder was prepared");
    assert!(
        f.app().state.locked(),
        "the group does not unlock the server"
    );

    // the locked server answers as before; unlocking shows the group without any key prompt
    let who = f.owner().await;
    let status = f.call(&who, "GET", "/v1/sync/status", Value::Null).await;
    assert_eq!(status.status, 200, "{:?}", status.body);
    assert_eq!(status.body["enabled"], json!(true));
    assert_eq!(status.body["instance_role"], json!("server"));
    assert_eq!(status.body["worker_on"], json!(true));
    assert_eq!(
        status.body["folder"].as_str().map(std::path::PathBuf::from),
        Some(path.canonicalize().unwrap())
    );
    assert_eq!(
        status.body["owner"],
        json!(true),
        "this device owns the group"
    );
    let devices = status.body["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["role"], json!("server"));
    assert_eq!(devices[0]["status"], json!("active"));

    // an invite needs no recovery key
    let invite = f.call(&who, "POST", "/v1/sync/invite", json!({})).await;
    assert_eq!(invite.status, 200, "{:?}", invite.body);

    // locking and unlocking again keeps the group (K56)
    f.app().state.lifecycle().await.lock(true).await;
    let again = f.owner().await;
    let status = f.call(&again, "GET", "/v1/sync/status", Value::Null).await;
    assert_eq!(status.body["enabled"], json!(true));

    // the key was not logged; it is still the real one
    assert!(!f.logged().contains(&recovery));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_role_ignores_a_coded_setup_and_the_server_ignores_the_wizard() {
    // a coded setup handed to a desktop-role process never becomes active (no setup routes)
    let f = fixture(|config| config.set_role(kapi_api::role::Role::Desktop, None));
    assert!(!f.app().state.setup_active());
    assert_eq!(
        f.send("GET", "/v1/setup", "127.0.0.1", &[], None)
            .await
            .status,
        404
    );
    // a wizard config handed to a server-role process is dropped as well
    let f = fixture(|config| {
        config.setup = Some(kapi_api::state::SetupMode::App(
            kapi_api::wizard::AppSetupConfig {
                kdf: TEST_KDF,
                log: Arc::new(|_| {}),
                keys_exist: false,
            },
        ));
    });
    assert!(f.app().state.app_setup_phase().is_none());
    assert!(!f.app().state.setup_active());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unusable_sync_folder_leaves_the_vault_and_the_enable_fallback() {
    let blocker = tempfile::NamedTempFile::new().unwrap();
    // a path below a regular file can never be created
    let bad = blocker.path().join("senkron");
    let f = server_fixture(Some(bad.to_str().unwrap().to_owned()));
    let reply = f.post(f.good()).await;
    assert_eq!(reply.status, 200, "{:?}", reply.body);
    assert_eq!(reply.body["sync_group"], json!(false));
    let recovery = reply.body["recovery_key"].as_str().unwrap().to_owned();
    assert!(f.keyfile());

    let who = f.owner().await;
    let status = f.call(&who, "GET", "/v1/sync/status", Value::Null).await;
    assert_eq!(status.body["enabled"], json!(false));
    // the old path still works: enable with the key
    let good = tempfile::tempdir().unwrap();
    let enabled = f
        .call(
            &who,
            "POST",
            "/v1/sync/enable",
            json!({"folder": good.path().to_str().unwrap(), "recovery_key": recovery}),
        )
        .await;
    assert_eq!(enabled.status, 200, "{:?}", enabled.body);
    assert_eq!(enabled.body["enabled"], json!(true));
}
