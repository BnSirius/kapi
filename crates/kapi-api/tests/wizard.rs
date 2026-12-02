//! 7.4a the desktop first-run wizard (`kapi serve --setup-app`): setup session, phases, the
//! narrow gate of the session, device-key enrollment (fake keyring), resume, finish and the
//! repair route `/v1/device/key`. Synthetic directories and a fake keyring only; requests go
//! through `App::handle` with a chosen TCP peer (no sockets).
mod common;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request};
use common::{panel_dir, World, DEVICE, TEST_KDF};
use http_body_util::BodyExt;
use kapi_api::setup::{self, SetupConfig};
use kapi_api::state::Config;
use kapi_api::wizard::{AppSetupConfig, DesktopHost, HostFail, InstalledHints};
use kapi_api::App;
use kapi_crypto::Secret;
use kapi_model::Utc;
use kapi_store::{KeyringBackend, Vault, KEYFILE_NAME, SETUP_MARKER_NAME};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PASSWORD: &str = "kurulum-parolasi-123";
const HOST: &str = "127.0.0.1:8765";
const ORIGIN: &str = "http://127.0.0.1:8765";

// ---- fakes ------------------------------------------------------------------------------------

#[derive(Default)]
struct Memory(Mutex<HashMap<(String, String), String>>);

impl KeyringBackend for Memory {
    fn get_password(&self, s: &str, u: &str) -> kapi_store::Result<Option<Secret<String>>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(&(s.into(), u.into()))
            .cloned()
            .map(Secret::new))
    }
    fn set_password(&self, s: &str, u: &str, p: &str) -> kapi_store::Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert((s.into(), u.into()), p.into());
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Works,
    Unavailable,
    Hangs,
}

struct FakeHost {
    mode: Mutex<Mode>,
    memory: Memory,
    enrolls: AtomicUsize,
    hints: InstalledHints,
}

impl FakeHost {
    fn new(mode: Mode) -> Arc<Self> {
        Arc::new(Self {
            mode: Mutex::new(mode),
            memory: Memory::default(),
            enrolls: AtomicUsize::new(0),
            hints: InstalledHints {
                activitywatch: true,
                superproductivity: false,
            },
        })
    }
    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
}

impl DesktopHost for FakeHost {
    fn keyring_available(&self) -> bool {
        !matches!(*self.mode.lock().unwrap(), Mode::Unavailable)
    }
    fn enroll_device(&self, vault: &Vault, identity: &str) -> Result<(), HostFail> {
        self.enrolls.fetch_add(1, Ordering::SeqCst);
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Works => match vault.enroll_device(identity, &self.memory) {
                Ok(()) | Err(kapi_store::Error::DeviceExists) => Ok(()),
                Err(_) => Err(HostFail::Failed),
            },
            Mode::Unavailable => Err(HostFail::Unavailable),
            Mode::Hangs => {
                std::thread::sleep(Duration::from_millis(1500));
                Err(HostFail::Failed)
            }
        }
    }
    fn systemd_user_available(&self) -> bool {
        false
    }
    fn installed_hints(&self) -> InstalledHints {
        self.hints
    }
}

// ---- fixture ----------------------------------------------------------------------------------

struct Reply {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    }
    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or("").to_owned()
    }
}

#[derive(Clone)]
struct Session {
    cookie: String,
    csrf: String,
}

struct Fx {
    app: App,
    dir: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    clock: Arc<AtomicI64>,
    log: Arc<Mutex<Vec<String>>>,
    host: Arc<FakeHost>,
}

fn build(
    dir: &Path,
    keys_exist: bool,
    host: &Arc<FakeHost>,
    log: &Arc<Mutex<Vec<String>>>,
    clock: &Arc<AtomicI64>,
    configure: impl FnOnce(&mut Config),
) -> (App, tempfile::TempDir) {
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        runtime.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let shared = Arc::clone(clock);
    let sink = Arc::clone(log);
    let vault = if keys_exist {
        Vault::open(dir).unwrap()
    } else {
        Vault::pending(dir).unwrap()
    };
    let mut config = Config::new(dir);
    config.clock = Arc::new(move || Utc::from_micros(shared.load(Ordering::SeqCst)).unwrap());
    config.runtime_dir = Some(runtime.path().to_owned());
    config.panel_dir = Some(panel_dir());
    config.device_id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
    config.setup_app = Some(AppSetupConfig {
        kdf: TEST_KDF,
        log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
        keys_exist,
    });
    let desktop_host: Arc<dyn DesktopHost> = host.clone();
    config.desktop_host = Some(desktop_host);
    configure(&mut config);
    let app = App::new(vault, config);
    app.state.identity.start();
    (app, runtime)
}

fn fixture(mode: Mode, configure: impl FnOnce(&mut Config)) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::new(mode);
    let log = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(AtomicI64::new(Utc::parse(common::AT).unwrap().micros()));
    let (app, runtime) = build(dir.path(), false, &host, &log, &clock, configure);
    Fx {
        app,
        dir,
        _runtime: runtime,
        clock,
        log,
        host,
    }
}

impl Fx {
    fn logged(&self) -> String {
        self.log.lock().unwrap().join("\n")
    }

    fn advance(&self, seconds: i64) {
        self.clock.fetch_add(seconds * 1_000_000, Ordering::SeqCst);
    }

    /// The same data directory seen by a restarted core (`keys_exist` as the server computes it).
    fn restarted(&self, configure: impl FnOnce(&mut Config)) -> (App, tempfile::TempDir) {
        build(
            self.dir.path(),
            true,
            &self.host,
            &self.log,
            &self.clock,
            configure,
        )
    }

    async fn send_to(
        app: &App,
        method: &str,
        path: &str,
        peer: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut builder = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path)
            .header(header::HOST, HOST);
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
        let response = app
            .handle(request, Some(peer.parse().unwrap()))
            .await
            .expect("connection aborted");
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        Self::send_to(&self.app, method, path, "127.0.0.1", headers, body).await
    }

    /// A request as the window's webview sends it: session cookies, CSRF header on non-GET.
    async fn call(
        &self,
        session: &Session,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        Self::call_on(&self.app, session, method, path, body).await
    }

    async fn call_on(
        app: &App,
        session: &Session,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        let mut headers = vec![("cookie", session.cookie.as_str())];
        if method != "GET" {
            headers.push(("x-kapi-csrf", session.csrf.as_str()));
            headers.push(("origin", ORIGIN));
        }
        Self::send_to(app, method, path, "127.0.0.1", &headers, body).await
    }

    fn bearer(app: &App) -> String {
        format!(
            "Bearer {}",
            app.state.identity.control_credential().expect("identity")
        )
    }

    /// What the shell does: control credential → setup code → the window redeems it.
    async fn session_on(app: &App) -> Session {
        let bearer = Self::bearer(app);
        let minted = Self::send_to(
            app,
            "POST",
            "/v1/app/setup-login",
            "127.0.0.1",
            &[("authorization", &bearer)],
            None,
        )
        .await;
        assert_eq!(minted.status, 200, "{}", minted.text);
        let body = minted.json();
        assert_eq!(body["expires_in"], 30);
        let code = body["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 43);
        let redeemed = Self::send_to(
            app,
            "GET",
            &format!("/app/local-login?code={code}&step=2"),
            "127.0.0.1",
            &[],
            None,
        )
        .await;
        assert_eq!(redeemed.status, 303);
        assert_eq!(redeemed.header("location").as_deref(), Some("/app/kurulum"));
        let pair = |name: &str| {
            redeemed
                .headers
                .get_all("set-cookie")
                .iter()
                .map(|v| v.to_str().unwrap())
                .find(|c| c.starts_with(&format!("{name}=")))
                .map(|c| c.split(';').next().unwrap().to_owned())
                .unwrap()
        };
        let (session, csrf) = (pair("kapi_app"), pair("kapi_app_csrf"));
        Session {
            cookie: format!("{session}; {csrf}"),
            csrf: csrf.split_once('=').unwrap().1.to_owned(),
        }
    }

    async fn session(&self) -> Session {
        Self::session_on(&self.app).await
    }

    /// Creates the vault through the wizard; returns the session and the recovery key.
    async fn created(&self) -> (Session, String) {
        let session = self.session().await;
        let reply = self
            .call(
                &session,
                "POST",
                "/v1/setup",
                Some(json!({"password": PASSWORD})),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.text);
        let key = reply.json()["recovery_key"].as_str().unwrap().to_owned();
        (session, key)
    }

    fn keyfile(&self) -> bool {
        self.dir.path().join(KEYFILE_NAME).exists()
    }
    fn marker(&self) -> bool {
        self.dir.path().join(SETUP_MARKER_NAME).exists()
    }
}

// ---- the wizard routes exist only while the wizard runs -------------------------------------------

const WIZARD_ROUTES: [(&str, &str); 7] = [
    ("POST", "/v1/setup/resume"),
    ("GET", "/v1/setup/environment"),
    ("POST", "/v1/setup/device-key"),
    ("GET", "/v1/setup/wizard"),
    ("PUT", "/v1/setup/wizard"),
    ("POST", "/v1/setup/finish"),
    ("POST", "/v1/app/setup-login"),
];

#[tokio::test(flavor = "multi_thread")]
async fn wizard_routes_do_not_exist_in_a_normal_core_nor_in_the_servers_coded_setup() {
    // a normal desktop core (unlocked and locked)
    let world = World::new();
    for locked in [true, false] {
        if !locked {
            world.unlock().await;
        }
        for (method, path) in WIZARD_ROUTES {
            let body = (method != "GET").then(|| json!({}));
            let reply = world.send(method, path, &[], body).await;
            assert_eq!(reply.status, 404, "{method} {path} locked={locked}");
            assert_eq!(reply.json()["code"], "NOT_FOUND");
        }
        assert_eq!(world.send("GET", "/v1/setup", &[], None).await.status, 404);
        assert_eq!(
            world
                .send(
                    "POST",
                    "/v1/setup",
                    &[],
                    Some(json!({"password": PASSWORD}))
                )
                .await
                .status,
            404
        );
    }
    // the server role's coded setup: its own two routes only
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::new(dir.path());
    config.panel_dir = Some(panel_dir());
    config.setup = Some(SetupConfig {
        code: setup::generate_code().unwrap(),
        kdf: TEST_KDF,
        log: Arc::new(|_| {}),
    });
    let app = App::new(Vault::pending(dir.path()).unwrap(), config);
    for (method, path) in WIZARD_ROUTES {
        let body = (method != "GET").then(|| json!({}));
        let reply = Fx::send_to(&app, method, path, "127.0.0.1", &[], body).await;
        assert_eq!(reply.status, 404, "coded setup: {method} {path}");
    }
    let status = Fx::send_to(&app, "GET", "/v1/setup", "127.0.0.1", &[], None).await;
    assert_eq!(
        status.json(),
        json!({"setup_required": true, "code_active": true})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_wizard_answers_only_its_own_surface() {
    let fx = fixture(Mode::Works, |_| {});
    let status = fx.send("GET", "/v1/setup", &[], None).await;
    assert_eq!(status.status, 200);
    assert_eq!(
        status.json(),
        json!({"setup_required": true, "code_active": false, "mode": "app", "stage": "fresh"})
    );
    assert_eq!(fx.send("GET", "/health", &[], None).await.status, 200);
    // the identity proof the shell checks works before any vault exists
    let nonce = "A".repeat(43);
    let proof = fx
        .send("POST", "/v1/identity", &[], Some(json!({"nonce": nonce})))
        .await;
    assert_eq!(proof.status, 200, "{}", proof.text);
    // everything else is the content-free "setup required", with or without credentials
    let bearer = Fx::bearer(&fx.app);
    for (method, path) in [
        ("GET", "/v1/status"),
        ("GET", "/v1/now"),
        ("POST", "/v1/app/local-login"),
        ("GET", "/panel/"),
        ("GET", "/v1/sources"),
        ("POST", "/v1/unlock"),
        ("GET", "/v1/device/key"),
    ] {
        let body = (method == "POST").then(|| json!({}));
        let reply = fx
            .send(method, path, &[("authorization", &bearer)], body)
            .await;
        assert_eq!(reply.status, 503, "{method} {path}");
        assert_eq!(reply.code(), "SETUP_REQUIRED", "{method} {path}");
    }
    // pages need a session; files without one are 401 (nothing is public)
    let page = fx.send("GET", "/app/kurulum", &[], None).await;
    assert_eq!(
        (page.status, page.header("location").as_deref()),
        (302, Some("/app/giris"))
    );
    assert_eq!(
        fx.send("GET", "/app/assets/x.js", &[], None).await.status,
        401
    );
    assert!(!fx.keyfile(), "nothing was created by looking around");
}

// ---- who may call the wizard ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn every_wizard_route_needs_the_setup_session() {
    let fx = fixture(Mode::Works, |_| {});
    let create = json!({"password": PASSWORD});
    let mut routes: Vec<(&str, &str, Option<Value>)> = vec![("POST", "/v1/setup", Some(create))];
    for (method, path) in WIZARD_ROUTES.iter().take(6) {
        routes.push((method, path, (*method != "GET").then(|| json!({}))));
    }
    for (method, path, body) in &routes {
        let none = fx.send(method, path, &[], body.clone()).await;
        assert_eq!(none.status, 401, "no cookie: {method} {path}");
        let junk = fx
            .send(
                method,
                path,
                &[("cookie", "kapi_app=nope; kapi_app_csrf=x")],
                body.clone(),
            )
            .await;
        assert_eq!(junk.status, 401, "unknown session: {method} {path}");
        let bearer = fx
            .send(
                method,
                path,
                &[("authorization", &Fx::bearer(&fx.app))],
                body.clone(),
            )
            .await;
        assert_eq!(
            bearer.status, 401,
            "the control credential is not a setup session"
        );
    }
    assert!(!fx.keyfile(), "no unauthenticated request created a vault");
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_requests_are_bound_to_the_loopback_origin_csrf_and_host() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    let body = || Some(json!({"password": PASSWORD}));
    let cookie = session.cookie.as_str();
    let csrf = session.csrf.as_str();
    // CSRF: header missing, wrong, or cookie-only
    let r = Fx::send_to(
        &fx.app,
        "POST",
        "/v1/setup",
        "127.0.0.1",
        &[("cookie", cookie)],
        body(),
    )
    .await;
    assert_eq!(r.status, 403, "no CSRF header");
    let r = Fx::send_to(
        &fx.app,
        "POST",
        "/v1/setup",
        "127.0.0.1",
        &[("cookie", cookie), ("x-kapi-csrf", "AAAA")],
        body(),
    )
    .await;
    assert_eq!(r.status, 403, "wrong CSRF header");
    // foreign Origin (a page in the user's browser)
    let r = Fx::send_to(
        &fx.app,
        "POST",
        "/v1/setup",
        "127.0.0.1",
        &[
            ("cookie", cookie),
            ("x-kapi-csrf", csrf),
            ("origin", "http://evil.example"),
        ],
        body(),
    )
    .await;
    assert_eq!(r.status, 403, "foreign Origin");
    // DNS rebinding: a foreign Host name
    let r = Fx::send_to(
        &fx.app,
        "POST",
        "/v1/setup",
        "127.0.0.1",
        &[
            ("cookie", cookie),
            ("x-kapi-csrf", csrf),
            ("host", "evil.example"),
        ],
        body(),
    )
    .await;
    assert_eq!(r.status, 400, "foreign Host");
    // not this machine, or a forwarded hop
    for peer in ["192.0.2.10", "::ffff:10.0.0.1"] {
        let r = Fx::send_to(
            &fx.app,
            "POST",
            "/v1/setup",
            peer,
            &[
                ("cookie", cookie),
                ("x-kapi-csrf", csrf),
                ("origin", ORIGIN),
            ],
            body(),
        )
        .await;
        assert_eq!(r.status, 403, "peer {peer}");
    }
    let r = Fx::send_to(
        &fx.app,
        "POST",
        "/v1/setup",
        "127.0.0.1",
        &[
            ("cookie", cookie),
            ("x-kapi-csrf", csrf),
            ("origin", ORIGIN),
            ("x-forwarded-for", "203.0.113.5"),
        ],
        body(),
    )
    .await;
    assert_eq!(r.status, 403, "forwarded");
    assert!(!fx.keyfile(), "not one of them created a vault");
    // a GET with the cookie but a foreign Host is refused before anything else too
    let r = Fx::send_to(
        &fx.app,
        "GET",
        "/v1/setup/environment",
        "127.0.0.1",
        &[("cookie", cookie), ("host", "rebind.example")],
        None,
    )
    .await;
    assert_eq!(r.status, 400);
    // and the good request works
    let r = fx.call(&session, "POST", "/v1/setup", body()).await;
    assert_eq!(r.status, 200, "{}", r.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_codes_are_single_use_short_lived_and_only_for_the_control_credential() {
    let fx = fixture(Mode::Works, |_| {});
    let url = "/v1/app/setup-login";
    let bearer = Fx::bearer(&fx.app);
    // no credential, a wrong one, a body, a foreign Origin, another peer
    assert_eq!(fx.send("POST", url, &[], None).await.status, 401);
    let wrong = fx
        .send(
            "POST",
            url,
            &[("authorization", "Bearer kapi_local_nope")],
            None,
        )
        .await;
    assert_eq!(wrong.status, 401);
    let body = fx
        .send(
            "POST",
            url,
            &[("authorization", &bearer)],
            Some(json!({"x": 1})),
        )
        .await;
    assert_eq!(body.status, 400);
    let origin = fx
        .send(
            "POST",
            url,
            &[
                ("authorization", &bearer),
                ("origin", "http://evil.example"),
            ],
            None,
        )
        .await;
    assert_eq!(origin.status, 403);
    let remote = Fx::send_to(
        &fx.app,
        "POST",
        url,
        "192.0.2.1",
        &[("authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(remote.status, 403);
    let rebound = fx
        .send(
            "POST",
            url,
            &[("authorization", &bearer), ("host", "evil.example")],
            None,
        )
        .await;
    assert_eq!(rebound.status, 400);

    let mint = || async {
        let r = fx
            .send("POST", url, &[("authorization", &bearer)], None)
            .await;
        assert_eq!(r.status, 200);
        assert_eq!(r.header("cache-control").as_deref(), Some("no-store"));
        r.json()["code"].as_str().unwrap().to_owned()
    };
    let redeem = |code: String, step: bool| {
        let fx = &fx;
        async move {
            let step = if step { "&step=2" } else { "" };
            fx.send(
                "GET",
                &format!("/app/local-login?code={code}{step}"),
                &[],
                None,
            )
            .await
        }
    };
    // step 1 only shows the interstitial page and spends nothing, no cookie
    let code = mint().await;
    let first = redeem(code.clone(), false).await;
    assert_eq!(first.status, 200);
    assert!(first.headers.get_all("set-cookie").iter().next().is_none());
    // step 2 spends it once
    let second = redeem(code.clone(), true).await;
    assert_eq!(second.status, 303);
    assert_eq!(second.header("location").as_deref(), Some("/app/kurulum"));
    let session = second
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .find(|c| c.starts_with("kapi_app="))
        .unwrap();
    assert!(session.contains("HttpOnly") && session.contains("SameSite=Strict"));
    assert!(!session.contains(&code), "the code is not the cookie");
    let again = redeem(code, true).await;
    assert_eq!(again.header("location").as_deref(), Some("/app/giris"));
    assert!(again.headers.get_all("set-cookie").iter().next().is_none());
    // expired
    let old = mint().await;
    fx.advance(31);
    let late = redeem(old, true).await;
    assert_eq!(late.header("location").as_deref(), Some("/app/giris"));
    // garbage
    let junk = redeem("x".repeat(43), true).await;
    assert_eq!(junk.header("location").as_deref(), Some("/app/giris"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passwordless_local_code_never_becomes_a_setup_session() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, _) = fx.created().await;
    // the wizard has the vault open: the 7.3 read-only login works as ever, and stays read-only
    let bearer = Fx::bearer(&fx.app);
    let minted = fx
        .send(
            "POST",
            "/v1/app/local-login",
            &[("authorization", &bearer)],
            None,
        )
        .await;
    assert_eq!(minted.status, 200);
    let code = minted.json()["code"].as_str().unwrap().to_owned();
    let redeemed = fx
        .send(
            "GET",
            &format!("/app/local-login?code={code}&step=2"),
            &[],
            None,
        )
        .await;
    assert_eq!(
        redeemed.header("location").as_deref(),
        Some("/app/"),
        "the 7.3 landing"
    );
    let cookie: Vec<String> = redeemed
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect();
    let local = cookie.join("; ");
    let csrf = cookie[1].split_once('=').unwrap().1.to_owned();
    let local = Session {
        cookie: local,
        csrf,
    };
    for (method, path, body) in [
        ("GET", "/v1/setup/environment", None),
        ("GET", "/v1/setup/wizard", None),
        (
            "POST",
            "/v1/setup/finish",
            Some(json!({"ack_no_device_key": true})),
        ),
    ] {
        let r = fx.call(&local, method, path, body).await;
        assert_eq!(r.status, 401, "{path}");
    }
    // while the real setup session still works
    assert_eq!(
        fx.call(&session, "GET", "/v1/setup/wizard", None)
            .await
            .status,
        200
    );
    // and the setup session is not a read session for the 7.3 endpoints either
    assert_eq!(fx.call(&session, "GET", "/v1/now", None).await.status, 403);
    assert_eq!(
        fx.call(&session, "GET", "/v1/now", None).await.code(),
        "PASSWORD_REQUIRED"
    );
}

// ---- create ---------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn create_takes_no_code_opens_the_vault_and_returns_the_key_once() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    // a `code` field does not exist in the wizard
    let coded = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"code": "ABCD", "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (coded.status, coded.code().as_str()),
        (400, "FIELD_UNKNOWN")
    );
    let short = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": "kisa"})),
        )
        .await;
    assert_eq!(
        (short.status, short.code().as_str()),
        (400, "ACCOUNT_PASSWORD_SHORT")
    );
    let zone = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD, "timezone": "Mars/Base"})),
        )
        .await;
    assert_eq!(
        (zone.status, zone.code().as_str()),
        (400, "TIMEZONE_INVALID")
    );
    assert!(
        !fx.keyfile() && !fx.marker(),
        "input mistakes create nothing"
    );

    let reply = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD, "device_name": "Dizüstü", "timezone": "Europe/Istanbul"})),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    let key = reply.json()["recovery_key"].as_str().unwrap().to_owned();
    assert!(key.len() >= 20);
    assert!(fx.keyfile() && fx.marker());
    assert!(
        !fx.app.state.locked(),
        "the vault stays open for the wizard"
    );
    let status = fx.send("GET", "/v1/setup", &[], None).await.json();
    assert_eq!(status["stage"], "wizard");

    // the key is in exactly that one response: not in the log, not in later answers
    assert!(!fx.logged().contains(&key));
    assert!(!fx.logged().contains(PASSWORD));
    assert!(fx.logged().contains("kasa oluşturuldu"));
    let device = fx.call(&session, "GET", "/v1/device", None).await;
    assert_eq!(device.json()["name"], "Dizüstü");
    let settings = fx.call(&session, "GET", "/v1/settings", None).await;
    assert_eq!(settings.json()["timezone"], "Europe/Istanbul");
    for (method, path) in [
        ("GET", "/v1/setup"),
        ("GET", "/v1/setup/wizard"),
        ("GET", "/v1/setup/environment"),
        ("GET", "/v1/sources"),
        ("GET", "/v1/media/config"),
    ] {
        let r = fx.call(&session, method, path, None).await;
        assert!(!r.text.contains(&key), "{path}");
        assert!(!r.text.contains(PASSWORD), "{path}");
    }
    // the second setup: the route is gone (not a conflict, not a second key)
    let again = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(again.status, 404);
    assert!(!again.text.contains("recovery"));
    // the key really is the vault's recovery key
    let vault = Vault::open(fx.dir.path()).unwrap();
    assert!(vault.verified_recovery_key(&key).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_creation_rolls_back_and_can_be_repeated() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    // a leftover marker makes the creation fail after the key file exists
    std::fs::write(fx.dir.path().join(SETUP_MARKER_NAME), b"").unwrap();
    let failed = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (failed.status, failed.code().as_str()),
        (500, "SETUP_FAILED")
    );
    assert!(!failed.text.contains(PASSWORD));
    assert!(
        !fx.keyfile() && !fx.marker(),
        "everything this call made is gone"
    );
    assert!(!fx.dir.path().join("kapi.db").exists());
    assert_eq!(
        fx.send("GET", "/v1/setup", &[], None).await.json()["stage"],
        "fresh"
    );
    let retry = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(retry.status, 200, "{}", retry.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_made_meanwhile_by_init_ends_the_wizard() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    // `kapi init` wins the race
    let other = Vault::pending(fx.dir.path()).unwrap();
    other.create_keys("baska-parola-123456", TEST_KDF).unwrap();
    let reply = fx
        .call(
            &session,
            "POST",
            "/v1/setup",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!((reply.status, reply.code().as_str()), (409, "SETUP_FAILED"));
    assert!(!fx.marker());
    assert_eq!(fx.send("GET", "/v1/setup", &[], None).await.status, 404);
}

// ---- what the setup session may call ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_setup_session_reaches_only_the_narrow_wizard_set() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, _) = fx.created().await;
    // allowed: time zone / device name / media config / source list
    for (method, path, body) in [
        ("GET", "/v1/settings", None),
        (
            "PUT",
            "/v1/settings",
            Some(json!({"timezone": "Europe/Istanbul"})),
        ),
        ("GET", "/v1/device", None),
        ("PUT", "/v1/device", Some(json!({"name": "Masaüstü"}))),
        ("GET", "/v1/sources", None),
        ("GET", "/v1/media/config", None),
        // 7.6: the VDS connection reads
        ("GET", "/v1/sync/status", None),
        ("GET", "/v1/vds", None),
    ] {
        let r = fx.call(&session, method, path, body).await;
        assert_eq!(r.status, 200, "{method} {path}: {}", r.text);
    }
    // 7.6: the joiner half of the pairing and the HTTPS target pass the gate (the input is not valid here)
    for (method, path) in [
        ("POST", "/v1/sync/join"),
        ("POST", "/v1/sync/join-confirm"),
        ("POST", "/v1/sync/join-finish"),
        ("PUT", "/v1/sync/push-target"),
    ] {
        let r = fx.call(&session, method, path, Some(json!({}))).await;
        assert_ne!(r.code(), "PASSWORD_REQUIRED", "{method} {path}");
        assert_ne!(r.status, 401, "{method} {path}");
    }
    // the source routes pass the gate (no runner here: the answer is not the gate's)
    for (method, path) in [
        ("GET", "/v1/sources/lastfm"),
        ("PUT", "/v1/sources/lastfm"),
        ("POST", "/v1/sources/lastfm/test"),
        ("GET", "/v1/sources/trakt/auth"),
        ("POST", "/v1/sources/trakt/auth"),
        ("POST", "/v1/media/tmdb/test"),
    ] {
        let r = fx.call(&session, method, path, Some(json!({}))).await;
        assert_ne!(r.code(), "PASSWORD_REQUIRED", "{method} {path}");
        assert_ne!(r.status, 401, "{method} {path}");
    }
    // forbidden, whatever the method: the password is needed
    let mut wrong: Vec<String> = Vec::new();
    for (method, path) in [
        ("GET", "/v1/tokens"),
        ("POST", "/v1/tokens"),
        ("DELETE", "/v1/tokens/x"),
        ("GET", "/v1/export"),
        ("GET", "/v1/status"),
        ("GET", "/v1/stream"),
        ("GET", "/v1/now"),
        ("POST", "/v1/lock"),
        ("POST", "/v1/pause"),
        ("POST", "/v1/sync/enable"),
        ("PUT", "/v1/sync/folder"),
        ("POST", "/v1/sync/invite"),
        ("POST", "/v1/sync/approve"),
        ("POST", "/v1/sync/finalize"),
        ("POST", "/v1/sync/revoke"),
        ("POST", "/v1/sync/leave"),
        ("DELETE", "/v1/sync/push-target"),
        ("POST", "/v1/account/password"),
        ("DELETE", "/v1/sources/lastfm/data"),
        ("GET", "/v1/sources/lastfm/handoff"),
        ("POST", "/v1/sources/lastfm/release"),
        ("DELETE", "/v1/sources/trakt/auth"),
        ("DELETE", "/v1/media/tmdb/token"),
        ("POST", "/v1/media/events/x/enrich"),
        ("GET", "/v1/views"),
        ("GET", "/v1/rules"),
        ("GET", "/v1/usage"),
        ("GET", "/v1/device/key"),
        ("POST", "/v1/device/key"),
        ("GET", "/v1/panel/overview"),
    ] {
        // valid bodies: input rules are answered before the principal is looked at (for everyone)
        let body = match path {
            "/v1/tokens" => json!({"name": "x", "scopes": ["read"]}),
            "/v1/pause" => json!({"minutes": 5}),
            "/v1/sync/enable" => json!({"folder": "/tmp/x"}),
            "/v1/sync/folder" => json!({"folder": "/tmp/x"}),
            "/v1/sync/approve" => json!({"pair_id": "x", "fingerprint": "x"}),
            "/v1/sync/finalize" => json!({"confirm": "x"}),
            "/v1/sync/revoke" => json!({"device_id": "x"}),
            "/v1/account/password" => json!({"current": "a", "new": "yeni-parola-1234"}),
            "/v1/sources/lastfm/release" => json!({"target": "x"}),
            _ => json!({}),
        };
        let r = fx.call(&session, method, path, Some(body)).await;
        if (r.status, r.code().as_str()) != (403, "PASSWORD_REQUIRED") {
            wrong.push(format!("{method} {path}: {} {}", r.status, r.code()));
        }
    }
    assert!(wrong.is_empty(), "not gated: {wrong:#?}");
    // a non-GET still needs the double-submit proof
    let bare = Fx::send_to(
        &fx.app,
        "PUT",
        "/v1/settings",
        "127.0.0.1",
        &[("cookie", session.cookie.as_str())],
        Some(json!({"timezone": "UTC"})),
    )
    .await;
    assert_eq!(bare.status, 403);
    assert_ne!(bare.code(), "PASSWORD_REQUIRED");
}

/// 7.4c: the update-check switch is the one setup-session route added after the first cut.
struct FakeUpdate(Mutex<bool>);

impl kapi_api::update_routes::UpdateHost for FakeUpdate {
    fn status(&self) -> Value {
        json!({"enabled": *self.0.lock().unwrap()})
    }
    fn set_enabled(&self, enabled: bool) -> Option<Value> {
        *self.0.lock().unwrap() = enabled;
        Some(json!({"enabled": enabled}))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setup_session_may_read_and_switch_the_update_check_only() {
    let fx = fixture(Mode::Works, |config| {
        config.update = Some(Arc::new(FakeUpdate(Mutex::new(true))));
    });
    let (session, _) = fx.created().await;
    let read = fx.call(&session, "GET", "/v1/update", None).await;
    assert_eq!(
        (read.status, read.json()["enabled"].clone()),
        (200, json!(true))
    );
    let off = fx
        .call(
            &session,
            "PUT",
            "/v1/update",
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(
        (off.status, off.json()["enabled"].clone()),
        (200, json!(false))
    );
    let again = fx.call(&session, "GET", "/v1/update", None).await;
    assert_eq!(again.json()["enabled"], json!(false));
    // other methods are not routed at all (the unit test of `setup_allowed` covers the gate)
    for method in ["POST", "DELETE"] {
        let r = fx
            .call(&session, method, "/v1/update", Some(json!({})))
            .await;
        assert_eq!(r.code(), "METHOD_NOT_ALLOWED", "{method}");
    }
    // a non-GET still needs the double-submit proof
    let bare = Fx::send_to(
        &fx.app,
        "PUT",
        "/v1/update",
        "127.0.0.1",
        &[("cookie", session.cookie.as_str())],
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(bare.status, 403);
    assert_ne!(bare.code(), "PASSWORD_REQUIRED");
}

#[tokio::test(flavor = "multi_thread")]
async fn locking_the_vault_ends_the_setup_session_and_the_wizard_asks_for_the_password() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, _) = fx.created().await;
    assert_eq!(
        fx.call(&session, "GET", "/v1/setup/wizard", None)
            .await
            .status,
        200
    );
    fx.app.state.lock(true).await;
    assert_eq!(
        fx.call(&session, "GET", "/v1/setup/wizard", None)
            .await
            .status,
        401
    );
    assert_eq!(
        fx.call(&session, "GET", "/v1/sources", None).await.status,
        503
    );
    assert_eq!(
        fx.send("GET", "/v1/setup", &[], None).await.json()["stage"],
        "resume"
    );
}

// ---- device key -----------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_device_key_is_enrolled_in_the_core_once_and_again_harmlessly() {
    let fx = fixture(Mode::Works, |_| {});
    // not before the vault exists
    let session = fx.session().await;
    let early = fx
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!((early.status, early.code().as_str()), (409, "SETUP_STAGE"));
    assert_eq!(fx.host.enrolls.load(Ordering::SeqCst), 0);
    let (session, _) = fx.created().await;
    let strict = fx
        .call(
            &session,
            "POST",
            "/v1/setup/device-key",
            Some(json!({"x": 1})),
        )
        .await;
    assert_eq!(
        (strict.status, strict.code().as_str()),
        (400, "FIELD_UNKNOWN")
    );
    let done = fx
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!(done.status, 200, "{}", done.text);
    assert_eq!(done.json(), json!({"enrolled": true}));
    let vault = Vault::open(fx.dir.path()).unwrap();
    assert_eq!(vault.enrolled_devices().unwrap(), vec![DEVICE.to_owned()]);
    let service = vault.keyring_service().to_owned();
    assert!(fx
        .host
        .memory
        .0
        .lock()
        .unwrap()
        .contains_key(&(service, DEVICE.to_owned())));
    // a retry is a success and does not ask the keyring again
    let again = fx
        .call(&session, "POST", "/v1/setup/device-key", Some(json!({})))
        .await;
    assert_eq!(again.status, 200);
    assert_eq!(fx.host.enrolls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_or_stuck_keyring_gives_an_explicit_code_and_leaves_the_vault_alone() {
    let fx = fixture(Mode::Unavailable, |c| {
        c.device_enroll_timeout = Duration::from_millis(150);
    });
    let (session, _) = fx.created().await;
    let missing = fx
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!(
        (missing.status, missing.code().as_str()),
        (409, "SETUP_KEYRING_UNAVAILABLE")
    );
    assert!(missing.json()["detail"].as_str().unwrap().len() > 10);
    let vault = Vault::open(fx.dir.path()).unwrap();
    assert!(vault.enrolled_devices().unwrap().is_empty());
    // the keyring asks for an unlock nobody answers
    fx.host.set(Mode::Hangs);
    let started = std::time::Instant::now();
    let stuck = fx
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!(
        (stuck.status, stuck.code().as_str()),
        (504, "SETUP_KEYRING_TIMEOUT")
    );
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "the wait is bounded"
    );
    // the wizard still works, and the user may continue with the password only
    fx.host.set(Mode::Works);
    let retried = fx
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!(retried.status, 200, "{}", retried.text);

    // no keyring backend at all (no host): same explicit answer
    let none = fixture(Mode::Works, |c| c.desktop_host = None);
    let (session, _) = none.created().await;
    let r = none
        .call(&session, "POST", "/v1/setup/device-key", None)
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "SETUP_KEYRING_UNAVAILABLE")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_environment_report_holds_fixed_booleans_only() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    // available before the vault exists (it is the wizard's step 1)
    let reply = fx
        .call(&session, "GET", "/v1/setup/environment", None)
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json(),
        json!({
            "keyring": {"available": true},
            "systemd_user": {"available": false},
            "activitywatch": {"installed_hint": true},
            "superproductivity": {"installed_hint": false},
        })
    );
    fx.host.set(Mode::Unavailable);
    let off = fx
        .call(&session, "GET", "/v1/setup/environment", None)
        .await;
    assert_eq!(off.json()["keyring"]["available"], false);
    let bare = fixture(Mode::Works, |c| c.desktop_host = None);
    let session = bare.session().await;
    let reply = bare
        .call(&session, "GET", "/v1/setup/environment", None)
        .await;
    assert_eq!(reply.json()["keyring"]["available"], false);
    assert_eq!(reply.json()["activitywatch"]["installed_hint"], false);
}

// ---- progress, finish ------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn progress_uses_a_fixed_vocabulary_and_the_recovery_acknowledgement_only_turns_on() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    let early = fx.call(&session, "GET", "/v1/setup/wizard", None).await;
    assert_eq!((early.status, early.code().as_str()), (409, "SETUP_STAGE"));
    let (session, _) = fx.created().await;
    let first = fx.call(&session, "GET", "/v1/setup/wizard", None).await;
    assert_eq!(
        first.json(),
        json!({"step": "recovery", "recovery_ack": false, "skipped": []})
    );
    let put = |body: Value| fx.call(&session, "PUT", "/v1/setup/wizard", Some(body));
    for bad in [
        json!({"step": "nope"}),
        json!({"recovery_ack": false}),
        json!({"skipped": ["password"]}),
        json!({"skipped": ["sources", "nope"]}),
    ] {
        let r = put(bad.clone()).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (400, "FIELD_INVALID"),
            "{bad}"
        );
    }
    for bad in [
        json!({"step": 3}),
        json!({"recovery_ack": "yes"}),
        json!({"skipped": "x"}),
    ] {
        let r = put(bad.clone()).await;
        assert_eq!((r.status, r.code().as_str()), (400, "FIELD_TYPE"), "{bad}");
    }
    assert_eq!(put(json!({"other": 1})).await.code(), "FIELD_UNKNOWN");
    let ok = put(
        json!({"step": "sources", "recovery_ack": true, "skipped": ["device_key", "device_key"]}),
    )
    .await;
    assert_eq!(ok.status, 200);
    assert_eq!(
        ok.json(),
        json!({"step": "sources", "recovery_ack": true, "skipped": ["device_key"]})
    );
    // the acknowledgement cannot be taken back; other fields keep their value
    assert_eq!(put(json!({"recovery_ack": false})).await.status, 400);
    let kept = put(json!({"step": "checks"})).await;
    assert_eq!(kept.json()["recovery_ack"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_needs_the_device_key_or_an_explicit_choice_and_ends_the_wizard_for_good() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, key) = fx.created().await;
    let strict = fx
        .call(&session, "POST", "/v1/setup/finish", Some(json!({"x": 1})))
        .await;
    assert_eq!(strict.code(), "FIELD_UNKNOWN");
    let typed = fx
        .call(
            &session,
            "POST",
            "/v1/setup/finish",
            Some(json!({"ack_no_device_key": "x"})),
        )
        .await;
    assert_eq!(typed.code(), "FIELD_TYPE");
    let refused = fx.call(&session, "POST", "/v1/setup/finish", None).await;
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (409, "SETUP_NEEDS_DEVICE_KEY_ACK")
    );
    assert!(fx.marker(), "nothing ended");
    let falsy = fx
        .call(
            &session,
            "POST",
            "/v1/setup/finish",
            Some(json!({"ack_no_device_key": false})),
        )
        .await;
    assert_eq!(falsy.code(), "SETUP_NEEDS_DEVICE_KEY_ACK");

    let done = fx
        .call(
            &session,
            "POST",
            "/v1/setup/finish",
            Some(json!({"ack_no_device_key": true})),
        )
        .await;
    assert_eq!(done.status, 200, "{}", done.text);
    assert_eq!(done.json(), json!({"finished": true, "device_key": false}));
    assert!(!fx.marker(), "the marker is removed at the end");
    assert!(fx.keyfile());
    // the process is told to end
    tokio::time::timeout(Duration::from_secs(2), fx.app.state.setup_done.notified())
        .await
        .expect("setup_done notified");
    assert!(!done.text.contains(&key) && !fx.logged().contains(&key));
    // every wizard route is gone, with the old session or without any
    for (method, path) in WIZARD_ROUTES
        .iter()
        .chain([("POST", "/v1/setup"), ("GET", "/v1/setup")].iter())
    {
        let body = (*method != "GET").then(|| json!({"password": PASSWORD}));
        let with = fx.call(&session, method, path, body.clone()).await;
        assert_eq!(with.status, 404, "{method} {path} with the old session");
        let without = fx.send(method, path, &[], body).await;
        assert_eq!(without.status, 404, "{method} {path} without");
    }
    // the session itself is over
    assert_eq!(
        fx.call(&session, "GET", "/v1/settings", None).await.status,
        401
    );
    let page = fx
        .send("GET", "/app/kurulum", &[("cookie", &session.cookie)], None)
        .await;
    assert_eq!(page.status, 302);
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_with_an_enrolled_device_needs_no_acknowledgement() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, _) = fx.created().await;
    assert_eq!(
        fx.call(&session, "POST", "/v1/setup/device-key", None)
            .await
            .status,
        200
    );
    let done = fx.call(&session, "POST", "/v1/setup/finish", None).await;
    assert_eq!(done.status, 200, "{}", done.text);
    assert_eq!(done.json(), json!({"finished": true, "device_key": true}));
}

// ---- resume -------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_wizard_asks_for_the_password_and_replaces_an_unseen_recovery_key() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, first_key) = fx.created().await;
    // the window is closed before the key was acknowledged; the core restarts
    fx.app.state.lock(true).await;
    let (app, _runtime) = fx.restarted(|_| {});
    assert!(fx.marker());
    let status = Fx::send_to(&app, "GET", "/v1/setup", "127.0.0.1", &[], None).await;
    assert_eq!(status.json()["stage"], "resume");
    // creating a second vault is not possible, the data routes say "setup required"
    let session2 = Fx::session_on(&app).await;
    let create = Fx::call_on(
        &app,
        &session2,
        "POST",
        "/v1/setup",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(create.status, 404);
    let status = Fx::call_on(&app, &session2, "GET", "/v1/settings", None).await;
    assert_eq!(
        (status.status, status.code().as_str()),
        (503, "SETUP_REQUIRED")
    );
    let early = Fx::call_on(&app, &session2, "GET", "/v1/setup/wizard", None).await;
    assert_eq!(early.code(), "SETUP_STAGE");
    // a wrong password: 401, the session lives on, nothing opens
    let wrong = Fx::call_on(
        &app,
        &session2,
        "POST",
        "/v1/setup/resume",
        Some(json!({"password": "yanlis-parola-123"})),
    )
    .await;
    assert_eq!(wrong.status, 401);
    assert!(app.state.locked());
    assert_eq!(
        Fx::call_on(&app, &session2, "GET", "/v1/setup/environment", None)
            .await
            .status,
        200,
        "a typo does not end the setup session"
    );
    // the right one opens the vault and returns a NEW key (the old one was never acknowledged)
    let resumed = Fx::call_on(
        &app,
        &session2,
        "POST",
        "/v1/setup/resume",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(resumed.status, 200, "{}", resumed.text);
    let second_key = resumed.json()["recovery_key"].as_str().unwrap().to_owned();
    assert_ne!(second_key, first_key);
    let vault = Vault::open(fx.dir.path()).unwrap();
    assert!(vault.verified_recovery_key(&second_key).is_ok());
    assert!(
        vault.verified_recovery_key(&first_key).is_err(),
        "the unseen key is void"
    );
    assert!(!fx.logged().contains(&second_key) && !fx.logged().contains(PASSWORD));
    assert_eq!(
        Fx::send_to(&app, "GET", "/v1/setup", "127.0.0.1", &[], None)
            .await
            .json()["stage"],
        "wizard"
    );
    // a second resume is a stage error, not a second key
    let twice = Fx::call_on(
        &app,
        &session2,
        "POST",
        "/v1/setup/resume",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(twice.code(), "SETUP_STAGE");
    // the page acknowledges; after another restart no new key is made
    let ack = Fx::call_on(
        &app,
        &session2,
        "PUT",
        "/v1/setup/wizard",
        Some(json!({"recovery_ack": true, "step": "device_key"})),
    )
    .await;
    assert_eq!(ack.status, 200);
    app.state.lock(true).await;
    let (third, _runtime3) = fx.restarted(|_| {});
    let session3 = Fx::session_on(&third).await;
    let again = Fx::call_on(
        &third,
        &session3,
        "POST",
        "/v1/setup/resume",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(again.status, 200);
    assert_eq!(again.json()["recovery_key"], Value::Null);
    let wizard = Fx::call_on(&third, &session3, "GET", "/v1/setup/wizard", None).await;
    assert_eq!(
        wizard.json()["step"],
        "device_key",
        "continues where it stopped"
    );
    assert_eq!(wizard.json()["recovery_ack"], true);
    let _ = session;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wizard_can_replace_the_recovery_key_with_the_password_while_open() {
    let fx = fixture(Mode::Works, |_| {});
    let (session, first) = fx.created().await;
    let wrong = fx
        .call(
            &session,
            "POST",
            "/v1/account/recovery-key",
            Some(json!({"password": "yanlis-parola-123"})),
        )
        .await;
    assert_eq!(wrong.status, 400, "{}", wrong.text);
    assert_eq!(wrong.code(), "ACCOUNT_PASSWORD_WRONG");
    let renewed = fx
        .call(
            &session,
            "POST",
            "/v1/account/recovery-key",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(renewed.status, 200, "{}", renewed.text);
    let second = renewed.json()["recovery_key"].as_str().unwrap().to_owned();
    assert_ne!(second, first);
    assert!(!fx.logged().contains(&second));
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_attempts_share_the_login_limiter() {
    let fx = fixture(Mode::Works, |_| {});
    let (_session, _) = fx.created().await;
    fx.app.state.lock(true).await;
    let (app, _runtime) = fx.restarted(|_| {});
    let session = Fx::session_on(&app).await;
    for _ in 0..5 {
        let r = Fx::call_on(
            &app,
            &session,
            "POST",
            "/v1/setup/resume",
            Some(json!({"password": "yanlis-parola-123"})),
        )
        .await;
        assert_eq!(r.status, 401);
    }
    let blocked = Fx::call_on(
        &app,
        &session,
        "POST",
        "/v1/setup/resume",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(blocked.status, 429);
    assert!(blocked.header("retry-after").is_some());
    assert!(app.state.locked());
}

// ---- static files ----------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_setup_session_sees_the_app_files_and_nobody_else_does() {
    let fx = fixture(Mode::Works, |_| {});
    let session = fx.session().await;
    let page = fx.call(&session, "GET", "/app/kurulum", None).await;
    assert_eq!(page.status, 200);
    assert!(page
        .header("content-type")
        .unwrap()
        .starts_with("text/html"));
    assert!(page
        .header("content-security-policy")
        .unwrap()
        .contains("default-src 'none'"));
    let index = fx.call(&session, "GET", "/app/", None).await;
    assert_eq!(index.status, 200);
    let who = fx.call(&session, "GET", "/v1/app/session", None).await;
    assert_eq!(
        who.json(),
        json!({"authenticated": true, "kind": "setup", "locked": true, "read_only": false})
    );
    // without the cookie (the same machine's browser, another program): nothing
    let anonymous = fx.send("GET", "/v1/app/session", &[], None).await;
    assert_eq!(anonymous.json()["authenticated"], false);
    let page = fx.send("GET", "/app/kurulum", &[], None).await;
    assert_eq!(page.status, 302);
    let file = fx.send("GET", "/app/index.html", &[], None).await;
    assert_eq!(file.status, 401);
    // a normal read session cannot be mistaken for it
    let logout = fx.call(&session, "POST", "/v1/app/logout", None).await;
    assert_eq!(logout.status, 204);
    assert_eq!(
        fx.call(&session, "GET", "/app/kurulum", None).await.status,
        302
    );
}

// ---- repair (7.4d): a vault without a device key, opened with the password ---------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_without_a_device_key_can_enroll_it_while_open_with_the_password() {
    let host = FakeHost::new(Mode::Works);
    let world = World::with(common::Options {
        configure: Some({
            let host: Arc<dyn DesktopHost> = host.clone();
            Box::new(move |c: &mut Config| {
                c.desktop_host = Some(host);
                c.device_enroll_timeout = Duration::from_millis(300);
            })
        }),
        ..Default::default()
    });
    // locked: no route is open
    assert_eq!(
        world.send("POST", "/v1/device/key", &[], None).await.status,
        503
    );
    // the password opens it like the panel login does (the repair screen asks for it)
    let login = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": common::PASSWORD})),
        )
        .await;
    assert_eq!(login.status, 204);
    let pair = |name: &str| {
        login
            .headers
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap())
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(|c| c.split(';').next().unwrap().to_owned())
            .unwrap()
    };
    let (session, csrf) = (pair("kapi_session"), pair("kapi_csrf"));
    let cookie = format!("{session}; {csrf}");
    let token = csrf.split_once('=').unwrap().1.to_owned();
    let headers = [
        ("cookie", cookie.as_str()),
        ("x-kapi-csrf", token.as_str()),
        ("origin", ORIGIN),
    ];
    let before = world
        .send("GET", "/v1/device/key", &headers[..1], None)
        .await;
    assert_eq!(
        before.json(),
        json!({"enrolled": false, "keyring_available": true})
    );
    // no CSRF proof: refused
    let bare = world
        .send("POST", "/v1/device/key", &headers[..1], None)
        .await;
    assert_eq!(bare.status, 403);
    let done = world.send("POST", "/v1/device/key", &headers, None).await;
    assert_eq!(done.status, 200, "{}", String::from_utf8_lossy(&done.body));
    assert_eq!(done.json(), json!({"enrolled": true}));
    let after = world
        .send("GET", "/v1/device/key", &headers[..1], None)
        .await;
    assert_eq!(after.json()["enrolled"], true);
    assert_eq!(
        Vault::open(world.data.path())
            .unwrap()
            .enrolled_devices()
            .unwrap(),
        vec![DEVICE.to_owned()]
    );
    let again = world
        .send("POST", "/v1/device/key", &headers, Some(json!({})))
        .await;
    assert_eq!(again.status, 200);
    assert_eq!(host.enrolls.load(Ordering::SeqCst), 1);

    // a failing keyring reports its own code on this route
    host.set(Mode::Unavailable);
    world.app.state.vault.revoke_device(DEVICE, None).unwrap();
    let down = world.send("POST", "/v1/device/key", &headers, None).await;
    assert_eq!(
        (down.status, down.json()["code"].as_str()),
        (409, Some("DEVICE_KEYRING_UNAVAILABLE"))
    );
    host.set(Mode::Hangs);
    let stuck = world.send("POST", "/v1/device/key", &headers, None).await;
    assert_eq!(
        (stuck.status, stuck.json()["code"].as_str()),
        (504, Some("DEVICE_KEYRING_TIMEOUT"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_device_key_route_needs_an_owner_management_principal() {
    let host = FakeHost::new(Mode::Works);
    let world = World::with(common::Options {
        configure: Some({
            let host: Arc<dyn DesktopHost> = host.clone();
            Box::new(move |c: &mut Config| c.desktop_host = Some(host))
        }),
        ..Default::default()
    });
    world.unlock().await;
    let tokens = world.tokens();
    for (what, token) in [("read", &tokens.read), ("control", &tokens.control)] {
        let r = world
            .send("POST", "/v1/device/key", &[("authorization", token)], None)
            .await;
        assert_eq!(r.status, 403, "{what}");
        let r = world
            .send("GET", "/v1/device/key", &[("authorization", token)], None)
            .await;
        assert_eq!(r.status, 403, "{what}");
    }
    // a restricted view is not the owner
    let r = world
        .send(
            "POST",
            "/v1/device/key",
            &[("authorization", &tokens.private)],
            None,
        )
        .await;
    assert_eq!(r.status, 403);
    // the passwordless 7.3 session is read-only: management needs the password
    world.app.state.identity.start();
    let bearer = format!(
        "Bearer {}",
        world.app.state.identity.control_credential().unwrap()
    );
    let minted = world
        .send(
            "POST",
            "/v1/app/local-login",
            &[("authorization", &bearer)],
            None,
        )
        .await;
    let code = minted.json()["code"].as_str().unwrap().to_owned();
    let redeemed = world
        .send(
            "GET",
            &format!("/app/local-login?code={code}&step=2"),
            &[],
            None,
        )
        .await;
    let cookies: Vec<String> = redeemed
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect();
    let local = cookies.join("; ");
    let csrf = cookies[1].split_once('=').unwrap().1.to_owned();
    let r = world
        .send(
            "POST",
            "/v1/device/key",
            &[
                ("cookie", &local),
                ("x-kapi-csrf", &csrf),
                ("origin", ORIGIN),
            ],
            None,
        )
        .await;
    assert_eq!(
        (r.status, r.json()["code"].as_str()),
        (403, Some("PASSWORD_REQUIRED"))
    );
    assert_eq!(host.enrolls.load(Ordering::SeqCst), 0);
    // an admin token on the owner view may
    let r = world
        .send(
            "POST",
            "/v1/device/key",
            &[("authorization", &tokens.admin)],
            None,
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_without_a_desktop_host_has_no_device_key_route_for_its_owner() {
    // the server role: no keyring backend is ever wired (K4: no device keys there)
    let world = World::new();
    world.unlock().await;
    let admin = world.tokens().admin;
    for method in ["GET", "POST"] {
        let anonymous = world.send(method, "/v1/device/key", &[], None).await;
        assert_eq!(
            anonymous.status, 401,
            "{method}: the answer for strangers is the same as anywhere"
        );
        let owner = world
            .send(method, "/v1/device/key", &[("authorization", &admin)], None)
            .await;
        assert_eq!(owner.status, 404, "{method}");
    }
    assert!(Vault::open(world.data.path())
        .unwrap()
        .enrolled_devices()
        .unwrap()
        .is_empty());
}
