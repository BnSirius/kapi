//! Shared synthetic fixtures: a temp vault, a manual clock and an in-process client.
//! No sockets, no real keyring, no real runtime directory.
#![allow(dead_code)]
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request};
use bytes::Bytes;
use http_body_util::BodyExt;
use kapi_api::state::{Config, Live};
use kapi_api::{Abort, App};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::{KdfParams, Vault};
use serde_json::{json, Value};
pub mod contract;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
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

impl World {
    pub fn new() -> Self {
        Self::with(Options::default())
    }

    pub fn with(options: Options) -> Self {
        let data = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (vault, _recovery) = Vault::create(data.path(), PASSWORD, TEST_KDF).unwrap();
        vault.lock();
        let clock = Arc::new(AtomicI64::new(Utc::parse(AT).unwrap().micros()));
        let shared = Arc::clone(&clock);
        let mut config = Config::new(data.path());
        config.clock = Arc::new(move || Utc::from_micros(shared.load(Ordering::SeqCst)).unwrap());
        config.runtime_dir = Some(runtime.path().to_owned());
        config.panel_dir = Some(panel_dir());
        config.ping_interval = options.ping;
        config.device_id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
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
            .handle(request, Some("127.0.0.1".parse().unwrap()))
            .await?;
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
