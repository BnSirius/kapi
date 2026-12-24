//! Shared synthetic fixtures: a temp vault, a manual clock and an in-process client.
//! No sockets, no real keyring, no real runtime directory.
#![allow(dead_code)]
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request};
use bytes::Bytes;
use http_body_util::BodyExt;
use kapi_api::setup::{self, SetupConfig};
use kapi_api::state::{Config, Live, SetupMode};
use kapi_api::{Abort, App};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::{KdfParams, Vault};
use kapi_sync_io::{PushFail, PushMethod, PushReply, PushRequest, PushTransport};
use serde_json::{json, Value};
pub mod contract;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PASSWORD: &str = "golden-synthetic-password";
pub const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
pub const TEST_KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};
pub const AT: &str = "2026-11-15T12:30:00Z";

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn panel_dir() -> PathBuf {
    repo_root().join("panel")
}

impl contract::Contract {
    /// `reply` must be documented for `METHOD template`, and its JSON body must satisfy the schema.
    pub fn check(&self, method: &str, template: &str, reply: &Reply) {
        self.check_raw(method, template, reply.status, &reply.body)
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    }
}

pub struct World {
    pub app: App,
    pub clock: Arc<AtomicI64>,
    pub data: tempfile::TempDir,
    pub runtime: tempfile::TempDir,
}

pub type Configure = Box<dyn FnOnce(&mut Config)>;

pub struct Options {
    pub ping: Duration,
    pub configure: Option<Configure>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(15),
            configure: None,
        }
    }
}

/// Synthetic test `Config` with manual clock, runtime dir, panel dir and fixed device id.
pub fn test_config(
    data_dir: &std::path::Path,
    runtime_dir: &std::path::Path,
    clock: &Arc<AtomicI64>,
) -> Config {
    let shared = Arc::clone(clock);
    let mut config = Config::new(data_dir);
    config.clock = Arc::new(move || Utc::from_micros(shared.load(Ordering::SeqCst)).unwrap());
    config.runtime_dir = Some(runtime_dir.to_owned());
    config.panel_dir = Some(panel_dir());
    config.device.id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
    config
}

impl World {
    pub fn new() -> Self {
        Self::with(Options::default())
    }

    fn build(data: tempfile::TempDir, vault: Arc<Vault>, options: Options) -> Self {
        let runtime = tempfile::tempdir().unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let clock = Arc::new(AtomicI64::new(Utc::parse(AT).unwrap().micros()));
        let mut config = test_config(data.path(), runtime.path(), &clock);
        config.network.ping_interval = options.ping;
        if let Some(configure) = options.configure {
            configure(&mut config);
        }
        Self {
            app: App::new(vault, config),
            clock,
            data,
            runtime,
        }
    }

    pub fn with(options: Options) -> Self {
        let data = tempfile::tempdir().unwrap();
        let (vault, _recovery) = Vault::create(data.path(), PASSWORD, TEST_KDF).unwrap();
        vault.lock();
        Self::build(data, vault, options)
    }

    /// Reopen an existing vault directory with the synthetic clock and runtime setup.
    pub fn open(data: tempfile::TempDir, options: Options) -> Self {
        let vault = Vault::open(data.path()).unwrap();
        Self::build(data, vault, options)
    }

    /// Follow a `202` response on `GET path` through `/v1/summary/jobs/{id}` until final.
    pub async fn get_final(&self, token: &str, path: &str) -> Reply {
        let headers = [("Authorization", token)];
        let mut reply = self.send("GET", path, &headers, None).await;
        for _ in 0..60 {
            if reply.status != 202 {
                return reply;
            }
            let job = reply.json()["job_id"].as_str().unwrap().to_owned();
            reply = self
                .send("GET", &format!("/v1/summary/jobs/{job}"), &headers, None)
                .await;
        }
        panic!("summary job did not finish for {path}: {}", reply.status);
    }

    pub fn advance(&self, seconds: i64) {
        self.clock.fetch_add(seconds * 1_000_000, Ordering::SeqCst);
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        self.try_send(method, path, headers, body)
            .await
            .expect("connection aborted")
    }

    pub async fn try_send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Reply, Abort> {
        let (reply, _) = self.send_raw(method, path, headers, body).await?;
        Ok(reply)
    }

    /// The raw response too (for streaming bodies).
    pub async fn send_raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(Reply, Body), Abort> {
        let payload = body.map(|v| serde_json::to_vec(&v).unwrap());
        send_app(
            &self.app,
            method,
            path,
            "127.0.0.1",
            headers,
            payload.as_deref(),
            payload.as_ref().map(|_| "application/json"),
        )
        .await
    }

    pub async fn panel_login(&self, password: &str) -> PanelClient {
        PanelClient::login(self, password).await
    }

    pub async fn unlock(&self) {
        let reply = self
            .send(
                "POST",
                "/v1/unlock",
                &[],
                Some(json!({"password": PASSWORD})),
            )
            .await;
        assert_eq!(reply.status, 204);
    }

    pub fn live(&self) -> Arc<Live> {
        self.app.state.live().expect("unlocked")
    }

    /// `(read, control, admin, private)` bearer tokens plus the private view id.
    pub fn tokens(&self) -> Tokens {
        let live = self.live();
        let state = &self.app.state;
        let views = state.views(&live);
        let view = views
            .create(
                "Golden reader",
                &["listen"],
                &["listening"],
                &["app"],
                false,
            )
            .unwrap();
        views.rule(&view.id, "artist", "Gizli Grup", false).unwrap();
        let store = state.tokens(&live);
        let make = |name: &str, scopes: &[&str], view: &str| {
            format!(
                "Bearer {}",
                store
                    .create_token(&format!("golden-{name}"), scopes, view)
                    .unwrap()
            )
        };
        Tokens {
            read: make("read", &["read"], "owner"),
            control: make("control", &["control"], "owner"),
            admin: make("admin", &["admin"], "owner"),
            private: make("private", &["read"], &view.id),
            private_view: view.id,
        }
    }

    pub fn seed(&self) {
        let live = self.live();
        let event = |n: u32, title: &str, artist: &str, kind: &str, source: &str| {
            Event::from_value(&json!({
                "id": format!("event-{n:06}"), "kind": "span", "type": kind, "source": source,
                "device_id": DEVICE, "dedup_key": format!("{source}:golden-{n}"),
                "title": title, "subtitle": artist, "started_at": AT, "duration_s": 30,
                "meta": {"artist": artist, "album": "Örnek Albüm"},
            }))
            .unwrap()
        };
        live.ingest
            .submit_events(&[
                event(1, "Bakır Rüzgâr", "Örnek Grup", "listen", "lastfm"),
                event(2, "Gizli Parça", "Gizli Grup", "listen", "lastfm"),
                event(3, "Film", "Örnek Grup", "watch", "trakt"),
            ])
            .unwrap();
        live.ingest
            .upsert_usage(&[
                UsageHour::from_value(&json!({"hour": "2026-11-15T12:00:00Z", "kind": "app", "name": "Örnek Uygulama", "seconds": 300, "device_id": DEVICE, "source": "activitywatch"})).unwrap(),
                UsageHour::from_value(&json!({"hour": "2026-11-15T12:00:00Z", "kind": "domain", "name": "example.invalid", "seconds": 300, "device_id": DEVICE, "source": "activitywatch"})).unwrap(),
            ])
            .unwrap();
        live.ingest
            .set_now("listening", "lastfm", Some(&json!({"title": "Bakır Rüzgâr", "artist": "Örnek Grup", "since": "2026-11-15T12:30:00+00:00"})))
            .unwrap();
    }
}

pub struct Tokens {
    pub read: String,
    pub control: String,
    pub admin: String,
    pub private: String,
    pub private_view: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Data(String),
    End,
    Timeout,
}

impl Next {
    pub fn data(self) -> String {
        match self {
            Next::Data(text) => text,
            other => panic!("expected a frame, got {other:?}"),
        }
    }
}

/// The next body frame within `wait`; a closed stream is `End`, a silent one `Timeout`.
pub async fn next_within(body: &mut Body, wait: Duration) -> Next {
    match tokio::time::timeout(wait, body.frame()).await {
        Err(_) => Next::Timeout,
        Ok(None) | Ok(Some(Err(_))) => Next::End,
        Ok(Some(Ok(frame))) => match frame.into_data() {
            Ok(data) => Next::Data(String::from_utf8_lossy(&data).into_owned()),
            Err(_) => Next::End,
        },
    }
}

pub async fn next_frame(body: &mut Body) -> Next {
    next_within(body, Duration::from_secs(5)).await
}

/// Open `/v1/stream` with the given credentials and read its hello frame.
pub async fn open_stream(world: &World, headers: &[(&str, &str)]) -> (Body, String) {
    let (reply, mut body) = world
        .send_raw("GET", "/v1/stream", headers, None)
        .await
        .unwrap();
    assert_eq!(reply.status, 200, "stream admission");
    let hello = next_frame(&mut body).await.data();
    assert!(hello.starts_with("event: hello\ndata: "), "{hello}");
    (body, hello)
}

pub fn event_payload(n: u32, title: &str, artist: &str, kind: &str) -> Value {
    json!({
        "id": format!("live-{n:06}"), "kind": "span", "type": kind, "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:live-{n}"), "title": title,
        "subtitle": artist, "started_at": AT, "duration_s": 30,
        "meta": {"artist": artist},
    })
}

/// Sends a single HTTP request to `app` from the chosen client IP.
pub async fn send_app(
    app: &App,
    method: &str,
    path: &str,
    peer: &str,
    headers: &[(&str, &str)],
    payload: Option<&[u8]>,
    content_type: Option<&str>,
) -> Result<(Reply, Body), Abort> {
    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    if let Some(bytes) = payload {
        if let Some(ct) = content_type {
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        builder = builder.header(header::CONTENT_LENGTH, bytes.len());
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
        .body(Body::from(payload.map(<[u8]>::to_vec).unwrap_or_default()))
        .unwrap();
    let response = app.handle(request, Some(peer.parse().unwrap())).await?;
    let (parts, body) = response.into_parts();
    let streaming = parts
        .headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    let reply = Reply {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: Bytes::new(),
    };
    if streaming {
        return Ok((reply, body));
    }
    let bytes = body
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    Ok((
        Reply {
            body: bytes,
            ..reply
        },
        Body::empty(),
    ))
}

/// Authenticated panel cookie jar and CSRF token for in-process handler calls.
pub struct PanelClient {
    pub jar: String,
    pub csrf: String,
}

impl PanelClient {
    /// Parses `kapi_session` and `kapi_csrf` from `POST /v1/panel/login` response headers.
    pub fn from_login(headers: &HeaderMap) -> Self {
        let mut session = String::new();
        let mut csrf = String::new();
        for cookie in headers.get_all("set-cookie") {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            if pair.starts_with("kapi_session=") {
                session = pair.to_owned();
            } else if let Some(value) = pair.strip_prefix("kapi_csrf=") {
                csrf = value.to_owned();
            }
        }
        Self {
            jar: format!("{session}; kapi_csrf={csrf}"),
            csrf,
        }
    }

    /// Logs into `world`'s panel with `password` and captures the session and CSRF cookies.
    pub async fn login(world: &World, password: &str) -> Self {
        let reply = world
            .send(
                "POST",
                "/v1/panel/login",
                &[],
                Some(json!({"password": password})),
            )
            .await;
        assert_eq!(reply.status, 204);
        Self::from_login(&reply.headers)
    }

    pub fn headers(&self, method: &str) -> Vec<(&str, &str)> {
        let mut headers = vec![("Cookie", self.jar.as_str())];
        if method != "GET" {
            headers.push(("X-Kapi-CSRF", self.csrf.as_str()));
        }
        headers
    }

    /// Calls `method path` on `world` with panel cookies/CSRF and checks the OpenAPI contract.
    pub async fn call_checked(
        &self,
        world: &World,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        let headers = self.headers(method);
        let reply = world.send(method, path, &headers, body).await;
        contract::Contract::load().check_path(method, path, reply.status, &reply.body);
        reply
    }
}

/// Lifetime-managed server-role fixture in coded first-run setup mode.
pub struct CodedServer {
    pub world: World,
    pub folder: tempfile::TempDir,
    pub log: Arc<Mutex<Vec<String>>>,
    pub code: String,
}

/// Builds a server-role `App` in coded setup mode with lifetime-managed temp directories.
pub fn coded_setup_server(configure: impl FnOnce(&mut Config)) -> CodedServer {
    let data = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(Utc::parse(AT).unwrap().micros()));
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&log);
    let code = setup::generate_code().unwrap();
    let vault = Vault::pending(data.path()).unwrap();
    let mut config = test_config(data.path(), runtime.path(), &clock);
    config.set_role(kapi_api::role::Role::Server, None);
    config.setup = Some(SetupMode::Code(SetupConfig {
        code: code.clone(),
        kdf: TEST_KDF,
        log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
    }));
    config.sync.server_sync_folder =
        Some(folder.path().join("senkron").to_str().unwrap().to_owned());
    configure(&mut config);
    CodedServer {
        world: World {
            app: App::new(vault, config),
            clock,
            data,
            runtime,
        },
        folder,
        log,
        code,
    }
}

/// In-process `PushTransport` forwarding push or JSON relay calls directly to a server `App`.
pub struct InProcessTransport {
    pub server: App,
    pub handle: tokio::runtime::Handle,
    pub peer: &'static str,
    pub forward_push: bool,
    pub check_contract: bool,
    pub offline: AtomicBool,
    /// A path fragment whose request is delivered but whose answer is lost once.
    pub lose_answer: Mutex<Option<String>>,
    pub seen: Mutex<Vec<(String, String, u16)>>,
}

impl InProcessTransport {
    pub fn push(server: App, handle: tokio::runtime::Handle) -> Self {
        Self {
            server,
            handle,
            peer: "127.0.0.1",
            forward_push: true,
            check_contract: true,
            offline: AtomicBool::new(false),
            lose_answer: Mutex::new(None),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn relay(server: App, handle: tokio::runtime::Handle) -> Self {
        Self {
            server,
            handle,
            peer: "198.51.100.7",
            forward_push: false,
            check_contract: false,
            offline: AtomicBool::new(false),
            lose_answer: Mutex::new(None),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn forward(
        &self,
        method: &str,
        path: &str,
        content_type: &str,
        auth: Option<&str>,
        body: Option<&[u8]>,
        max: Option<usize>,
    ) -> Result<PushReply, PushFail> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(PushFail::Network);
        }
        let auth_headers = auth.map(|value| [("x-kapi-auth", value)]);
        let headers: &[(&str, &str)] = auth_headers.as_ref().map_or(&[], |h| h.as_slice());
        let (reply, _) = self
            .handle
            .block_on(send_app(
                &self.server,
                method,
                path,
                self.peer,
                headers,
                body,
                body.map(|_| content_type),
            ))
            .map_err(|_| PushFail::Network)?;
        let lost = {
            let mut slot = self.lose_answer.lock().unwrap();
            match slot.as_deref() {
                Some(part) if path.contains(part) => slot.take().is_some(),
                _ => false,
            }
        };
        if lost {
            return Err(PushFail::Timeout);
        }
        if let Some(limit) = max {
            if reply.body.len() > limit {
                return Err(PushFail::Reply);
            }
        }
        if self.check_contract {
            contract::Contract::load().check_raw(method, path, reply.status, &reply.body);
        }
        self.seen
            .lock()
            .unwrap()
            .push((method.to_owned(), path.to_owned(), reply.status));
        let retry_after = reply
            .header("retry-after")
            .and_then(|v| v.parse::<u64>().ok());
        Ok(PushReply {
            status: reply.status,
            body: reply.body.to_vec(),
            retry_after,
        })
    }
}

impl PushTransport for InProcessTransport {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        let is_pair = req.path.starts_with("/v1/sync/pair");
        if !self.forward_push && !is_pair {
            if req.method == PushMethod::Post {
                return Ok(PushReply {
                    status: 503,
                    body: Vec::new(),
                    retry_after: None,
                });
            }
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        let method = match req.method {
            PushMethod::Get => "GET",
            PushMethod::Post => "POST",
        };
        let max = (!req.long_timeout).then_some(req.max_bytes);
        self.forward(
            method,
            req.path,
            req.content_type.unwrap_or("application/json"),
            req.auth,
            req.body,
            max,
        )
    }
}
