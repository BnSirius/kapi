//! K36 one-click VDS panel login in process: a synthetic VDS (receiver) behind `App::handle`, a
//! synthetic B computer (desktop core) whose transport calls that VDS directly and whose
//! "keyring" is an in-memory fake. No sockets, no real keyring, no network.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::{Options, Reply, World, DEVICE, PASSWORD};
use http_body_util::BodyExt;
use kapi_api::device_key::{DesktopHost, HostFail, InstalledHints};
use kapi_api::App;
use kapi_crypto::Secret;
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{
    sign_panel_request, PushFail, PushGate, PushKind, PushLimits, PushMethod, PushReply,
    PushRequest, PushTransport, StoredTrust,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";
const B_ID: &str = "00000000-0000-4000-8000-0000000000b2";
const DAY: i64 = 86_400;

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

/// The B computer's transport: signed `POST`s go to the server app in process.
struct ToVds {
    server: App,
    handle: tokio::runtime::Handle,
    offline: AtomicBool,
    seen: Mutex<Vec<String>>,
}
impl PushTransport for ToVds {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Get {
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        if !req.path.starts_with("/v1/panel/") {
            return Ok(PushReply {
                status: 503,
                body: Vec::new(),
                retry_after: None,
            });
        }
        assert_eq!(req.base_url, "https://kapi.example.test");
        self.seen.lock().unwrap().push(req.path.to_owned());
        if self.offline.load(Ordering::SeqCst) {
            return Err(PushFail::Network);
        }
        let body = req.body.unwrap_or(&[]);
        let request = Request::builder()
            .method("POST")
            .uri(req.path)
            .header(header::HOST, "127.0.0.1:8765")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body.len())
            .header("x-kapi-auth", req.auth.unwrap_or(""))
            .body(Body::from(body.to_vec()))
            .unwrap();
        let (status, retry, bytes) = self.handle.block_on(async {
            let response = self
                .server
                .handle(request, Some("127.0.0.1".parse().unwrap()))
                .await
                .unwrap_or_else(|_| panic!("aborted"));
            let (parts, body) = response.into_parts();
            let retry = parts
                .headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            (
                parts.status.as_u16(),
                retry,
                body.collect().await.unwrap().to_bytes().to_vec(),
            )
        });
        if bytes.len() > req.max_bytes {
            return Err(PushFail::Reply);
        }
        Ok(PushReply {
            status,
            body: bytes,
            retry_after: retry,
        })
    }
}

#[derive(Default)]
struct FakeHost {
    items: Mutex<HashMap<(String, String), String>>,
    unavailable: AtomicBool,
}
impl FakeHost {
    fn count(&self) -> usize {
        self.items.lock().unwrap().len()
    }
    fn only(&self) -> ((String, String), String) {
        let items = self.items.lock().unwrap();
        assert_eq!(items.len(), 1);
        items
            .iter()
            .next()
            .map(|(k, v)| (k.clone(), v.clone()))
            .unwrap()
    }
}
impl DesktopHost for FakeHost {
    fn keyring_available(&self) -> bool {
        !self.unavailable.load(Ordering::SeqCst)
    }
    fn enroll_device(&self, _: &Vault, _: &str) -> Result<(), HostFail> {
        Ok(())
    }
    fn systemd_user_available(&self) -> bool {
        false
    }
    fn installed_hints(&self) -> InstalledHints {
        InstalledHints::default()
    }
    fn panel_secret_get(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Secret<String>>, HostFail> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(HostFail::Unavailable);
        }
        Ok(self
            .items
            .lock()
            .unwrap()
            .get(&(service.to_owned(), account.to_owned()))
            .cloned()
            .map(Secret::new))
    }
    fn panel_secret_set(&self, service: &str, account: &str, secret: &str) -> Result<(), HostFail> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(HostFail::Unavailable);
        }
        self.items
            .lock()
            .unwrap()
            .insert((service.to_owned(), account.to_owned()), secret.to_owned());
        Ok(())
    }
    fn panel_secret_delete(&self, service: &str, account: &str) -> Result<(), HostFail> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(HostFail::Unavailable);
        }
        self.items
            .lock()
            .unwrap()
            .remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

struct Rig {
    server: World,
    b: World,
    owner: Arc<Database>,
    _owner_dir: tempfile::TempDir,
    link: Arc<ToVds>,
    host: Arc<FakeHost>,
    control: String,
}

async fn rig() -> Rig {
    let server = World::with(Options {
        configure: Some(Box::new(|config| {
            config.set_role(kapi_api::role::Role::Server, None);
            config.sync.receiver_limits = PushLimits {
                anon_burst: 1_000.0,
                device_burst: 1_000.0,
                ..PushLimits::default()
            };
        })),
        ..Default::default()
    });
    server.unlock().await;
    server.seed();
    let (owner_dir, owner) = owner_vault();
    pair(&owner, &server.live().db, "Sunucu");
    let link = Arc::new(ToVds {
        server: server.app.clone(),
        handle: tokio::runtime::Handle::current(),
        offline: AtomicBool::new(false),
        seen: Mutex::new(Vec::new()),
    });
    let host = Arc::new(FakeHost::default());
    let transport = link.clone() as Arc<dyn PushTransport>;
    let host_for_b = host.clone() as Arc<dyn DesktopHost>;
    let b = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.device.id_source = Some(Arc::new(|| Ok(B_ID.to_owned())));
            config.sync.worker.push = Some(kapi_sync_io::worker::PushHandle(transport));
            config.device.desktop_host = Some(host_for_b);
        })),
        ..Default::default()
    });
    b.app.state.identity.start();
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
    let control = format!(
        "Bearer {}",
        b.app.state.identity.control_credential().expect("started")
    );
    Rig {
        server,
        b,
        owner,
        _owner_dir: owner_dir,
        link,
        host,
        control,
    }
}

fn cookie_pair(reply: &Reply, name: &str) -> Option<String> {
    reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|c| c.starts_with(&format!("{name}=")))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

/// `(Cookie header, csrf value)` of a session the reply set.
fn jar(reply: &Reply) -> (String, String) {
    let session = cookie_pair(reply, "kapi_session").expect("session cookie");
    let csrf = cookie_pair(reply, "kapi_csrf").expect("csrf cookie");
    let value = csrf.split_once('=').unwrap().1.to_owned();
    (format!("{session}; {csrf}"), value)
}

impl Rig {
    /// A password session on the VDS.
    async fn password_session(&self) -> (String, String) {
        let reply = self
            .server
            .send(
                "POST",
                "/v1/panel/login",
                &[],
                Some(json!({"password": PASSWORD})),
            )
            .await;
        assert_eq!(reply.status, 204);
        jar(&reply)
    }

    fn keys(&self) -> (kapi_crypto::Key, String, String) {
        let db = self.b.live().db.clone();
        let keys = db.read(control::device_keys).unwrap().expect("device keys");
        let group = StoredTrust::load(&db).unwrap().unwrap().group_id();
        (keys.sign_seed, group, B_ID.to_owned())
    }

    /// A device-signed `POST` straight to the VDS (what the desktop core sends).
    async fn signed(&self, path: &str, body: &Value) -> Reply {
        let bytes = serde_json::to_vec(body).unwrap();
        self.signed_bytes(path, body, &bytes).await
    }

    /// Signs `signed_over`, sends `body`.
    async fn signed_bytes(&self, path: &str, body: &Value, signed_over: &[u8]) -> Reply {
        let auth = self.signed_header(path, signed_over);
        self.server
            .send("POST", path, &[("x-kapi-auth", &auth)], Some(body.clone()))
            .await
    }

    fn signed_header(&self, path: &str, signed_over: &[u8]) -> String {
        let (seed, group, device) = self.keys();
        let ts = Utc::from_micros(self.server.clock.load(Ordering::SeqCst))
            .unwrap()
            .micros()
            / 1_000_000;
        sign_panel_request(&seed, &group, &device, path, ts, signed_over).unwrap()
    }

    async fn enroll(&self) -> (String, String) {
        let reply = self
            .signed("/v1/panel/grants", &json!({"password": PASSWORD}))
            .await;
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
        let body = reply.json();
        (
            body["id"].as_str().unwrap().to_owned(),
            body["secret"].as_str().unwrap().to_owned(),
        )
    }

    async fn grant_login(&self, secret: &str) -> Reply {
        self.signed("/v1/panel/grant-login", &json!({"secret": secret}))
            .await
    }

    async fn code(&self, secret: &str) -> String {
        let reply = self.grant_login(secret).await;
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let body = reply.json();
        assert_eq!(body["expires_in"], 30);
        body["code"].as_str().unwrap().to_owned()
    }

    async fn redeem(&self, code: &str) -> Reply {
        self.server
            .send(
                "GET",
                &format!("/panel/grant-login?code={code}&step=2"),
                &[],
                None,
            )
            .await
    }

    /// A one-click session: `(Cookie, csrf)`.
    async fn grant_session(&self) -> (String, String) {
        let (_, secret) = self.enroll().await;
        let code = self.code(&secret).await;
        let reply = self.redeem(&code).await;
        assert_eq!(reply.status, 303);
        assert_eq!(reply.header("location").as_deref(), Some("/panel/"));
        jar(&reply)
    }

    async fn vds(
        &self,
        method: &str,
        path: &str,
        session: &(String, String),
        body: Option<Value>,
    ) -> Reply {
        self.server
            .send(
                method,
                path,
                &[("Cookie", &session.0), ("X-Kapi-CSRF", &session.1)],
                body,
            )
            .await
    }

    async fn b_send(&self, method: &str, path: &str, body: Option<Value>) -> Reply {
        self.b
            .send(method, path, &[("authorization", &self.control)], body)
            .await
    }

    fn advance_all(&self, seconds: i64) {
        self.server.advance(seconds);
        self.b.advance(seconds);
    }
}

fn code_of(reply: &Reply) -> String {
    reply.json()["code"].as_str().unwrap_or_default().to_owned()
}

fn session_identifier(session: &(String, String)) -> &str {
    let (cookie, _) = session.0.split_once(';').unwrap();
    cookie.strip_prefix("kapi_session=").unwrap()
}

fn stream_identity(session: &(String, String)) -> String {
    format!(
        "panel:{}",
        kapi_api::util::sha256_hex(session_identifier(session))
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn panel_grant_login_accepts_fresh_requests_and_rejects_replay() {
    let rig = rig().await;
    let (_, secret) = rig.enroll().await;
    let path = "/v1/panel/grant-login";
    let body = json!({"secret": secret});
    let bytes = serde_json::to_vec(&body).unwrap();
    let captured = rig.signed_header(path, &bytes);
    let fresh = rig.signed_header(path, &bytes);
    for (auth, status) in [(&captured, 200), (&fresh, 200), (&captured, 401)] {
        let reply = rig
            .server
            .send("POST", path, &[("x-kapi-auth", auth)], Some(body.clone()))
            .await;
        assert_eq!(reply.status, status);
        if status == 401 {
            assert_eq!(code_of(&reply), "SYNC_AUTH");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_and_app_independently_check_grants_removed_from_storage() {
    let rig = rig().await;
    for stream_first in [true, false] {
        let (id, secret) = rig.enroll().await;
        let session = jar(&rig.redeem(&rig.code(&secret).await).await);
        let identity = stream_identity(&session);
        assert!(rig.server.app.state.stream_valid(&identity));
        let app = rig.vds("GET", "/v1/app/session", &session, None).await;
        assert_eq!(app.json()["kind"], "owner");

        // Exercise the liveness checks even when the in-memory session was not eagerly removed.
        rig.server
            .live()
            .db
            .transaction(|c| kapi_store::panel_grants::revoke(c, &id))
            .unwrap();
        if stream_first {
            assert!(!rig.server.app.state.stream_valid(&identity));
        }
        let app = rig.vds("GET", "/v1/app/session", &session, None).await;
        assert_eq!(app.json()["authenticated"], false);
        assert!(!rig.server.app.state.stream_valid(&identity));
    }
}

// ---- VDS side: enrolment -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn enrolment_returns_the_secret_once_and_the_list_never_shows_it() {
    let rig = rig().await;
    let (id, secret) = rig.enroll().await;
    assert_eq!(secret.len(), 43);
    let session = rig.password_session().await;
    let list = rig.vds("GET", "/v1/panel/grants", &session, None).await;
    assert_eq!(list.status, 200);
    let text = String::from_utf8_lossy(&list.body).into_owned();
    assert!(!text.contains(&secret), "{text}");
    let items = list.json();
    let items = items.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], id);
    assert_eq!(items[0]["device_id"], B_ID);
    assert!(items[0]["device_name"].is_string());
    let secs = |v: &Value| Utc::parse(v.as_str().unwrap()).unwrap().micros() / 1_000_000;
    let (created, used, expires) = (
        secs(&items[0]["created_at"]),
        secs(&items[0]["last_used_at"]),
        secs(&items[0]["expires_at"]),
    );
    assert_eq!(created, used);
    assert_eq!(expires, used + 90 * DAY);
    let previous = jar(&rig.redeem(&rig.code(&secret).await).await);
    assert!(rig
        .server
        .app
        .state
        .stream_valid(&stream_identity(&previous)));
    // Enrolling again ends sessions from the previous grant.
    let (id2, secret2) = rig.enroll().await;
    assert_ne!(id, id2);
    assert!(!rig
        .server
        .app
        .state
        .stream_valid(&stream_identity(&previous)));
    assert_eq!(rig.grant_login(&secret).await.status, 401);
    assert_eq!(rig.grant_login(&secret2).await.status, 200);
    let list = rig.vds("GET", "/v1/panel/grants", &session, None).await;
    assert_eq!(list.json().as_array().unwrap().len(), 1);
    // the vault holds a digest, not the secret
    let stored: String = rig
        .server
        .live()
        .db
        .query_row("SELECT secret_hash FROM panel_grants", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored.len(), 64);
    assert!(!stored.contains(&secret2));
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolment_refusals() {
    let rig = rig().await;
    // wrong password: the panel's limiter counts it (5 per client, then 429), nothing is created
    for _ in 0..5 {
        let reply = rig
            .signed(
                "/v1/panel/grants",
                &json!({"password": "wrong-password-xx"}),
            )
            .await;
        assert_eq!(reply.status, 401);
        assert_eq!(reply.json()["code"], "UNAUTHORIZED");
    }
    let limited = rig
        .signed("/v1/panel/grants", &json!({"password": PASSWORD}))
        .await;
    assert_eq!(limited.status, 429);
    assert!(limited.header("retry-after").is_some());
    let count = |rig: &Rig| -> i64 {
        rig.server
            .live()
            .db
            .query_row("SELECT COUNT(*) FROM panel_grants", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&rig), 0);
    rig.advance_all(1000);
    // a signature over another body (or another path, or the pull domain, or none) is the
    // generic 401 SYNC_AUTH and the password is never looked at
    let body = json!({"password": PASSWORD});
    let other = serde_json::to_vec(&json!({"password": "x"})).unwrap();
    let reply = rig.signed_bytes("/v1/panel/grants", &body, &other).await;
    assert_eq!(
        (reply.status, reply.json()["code"].clone()),
        (401, json!("SYNC_AUTH"))
    );
    let (seed, group, device) = rig.keys();
    let ts = rig.server.clock.load(Ordering::SeqCst) / 1_000_000;
    let pull = kapi_sync_io::sign_request(&seed, &group, &device, "/v1/panel/grants", ts).unwrap();
    let reply = rig
        .server
        .send(
            "POST",
            "/v1/panel/grants",
            &[("x-kapi-auth", &pull)],
            Some(body.clone()),
        )
        .await;
    assert_eq!(reply.status, 401);
    let wrong_path = sign_panel_request(
        &seed,
        &group,
        &device,
        "/v1/panel/grant-login",
        ts,
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap();
    let reply = rig
        .server
        .send(
            "POST",
            "/v1/panel/grants",
            &[("x-kapi-auth", &wrong_path)],
            Some(body.clone()),
        )
        .await;
    assert_eq!(reply.status, 401);
    let reply = rig
        .server
        .send("POST", "/v1/panel/grants", &[], Some(body.clone()))
        .await;
    assert_eq!(reply.status, 401);
    // stale timestamp
    let stale = sign_panel_request(
        &seed,
        &group,
        &device,
        "/v1/panel/grants",
        ts - 3600,
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap();
    let reply = rig
        .server
        .send(
            "POST",
            "/v1/panel/grants",
            &[("x-kapi-auth", &stale)],
            Some(body.clone()),
        )
        .await;
    assert_eq!(reply.status, 401);
    assert_eq!(count(&rig), 0);
    // a computer without a receiver is not a VDS: the route does not exist for it
    let reply = rig
        .b
        .send(
            "POST",
            "/v1/panel/grants",
            &[("x-kapi-auth", &pull)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_can_neither_enrol_nor_log_in_and_loses_its_grant_and_sessions() {
    let rig = rig().await;
    let (_, secret) = rig.enroll().await;
    let session = rig.grant_session().await;
    assert_eq!(
        rig.vds("GET", "/v1/sources", &session, None).await.status,
        200
    );
    // the owner revokes the computer; the VDS receives the control document
    rig.owner
        .transaction(|c| pairing::revoke_device(c, B_ID, Utc::now()).map(|_| ()))
        .unwrap();
    push_controls(&rig.owner, &rig.server.live().db);
    let reply = rig.grant_login(&secret).await;
    assert_eq!(
        (reply.status, reply.json()["code"].clone()),
        (401, json!("SYNC_AUTH"))
    );
    let reply = rig
        .signed("/v1/panel/grants", &json!({"password": PASSWORD}))
        .await;
    assert_eq!(reply.status, 401);
    // its live one-click session ends within the sweep interval
    rig.advance_all(20);
    let reply = rig.vds("GET", "/v1/sources", &session, None).await;
    assert_eq!(reply.status, 401);
    let password = rig.password_session().await;
    let list = rig.vds("GET", "/v1/panel/grants", &password, None).await;
    assert_eq!(list.json().as_array().unwrap().len(), 0);
}

// ---- VDS side: login, code, expiry ---------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_code_is_two_step_single_use_and_short_lived() {
    let rig = rig().await;
    let (_, secret) = rig.enroll().await;
    let code = rig.code(&secret).await;
    assert_eq!(code.len(), 43);
    // step 1: a cookie-less page that only refreshes to step 2; the code is not spent
    let page = rig
        .server
        .send("GET", &format!("/panel/grant-login?code={code}"), &[], None)
        .await;
    assert_eq!(page.status, 200);
    assert!(page.headers.get("set-cookie").is_none());
    assert_eq!(page.header("cache-control").as_deref(), Some("no-store"));
    let text = String::from_utf8_lossy(&page.body).into_owned();
    assert!(text.contains(&format!("grant-login?code={code}&amp;step=2")));
    // step 2: one use only
    let first = rig.redeem(&code).await;
    assert_eq!(first.status, 303);
    assert_eq!(first.header("location").as_deref(), Some("/panel/"));
    let (cookie, _) = jar(&first);
    assert!(first.headers.get_all("set-cookie").iter().any(|c| c
        .to_str()
        .unwrap()
        .contains("HttpOnly")
        && c.to_str().unwrap().contains("SameSite=strict")));
    let again = rig.redeem(&code).await;
    assert_eq!(again.status, 303);
    assert_eq!(again.header("location").as_deref(), Some("/panel/"));
    assert!(again.headers.get("set-cookie").is_none());
    // the session says what it is
    let session = rig
        .server
        .send("GET", "/v1/panel/session", &[("Cookie", &cookie)], None)
        .await
        .json();
    assert_eq!(session["authenticated"], true);
    assert_eq!(session["grant"], true);
    // garbage, a missing code and an expired code are the same redirect
    for path in [
        "/panel/grant-login?code=short&step=2".to_owned(),
        "/panel/grant-login?step=2".to_owned(),
        format!("/panel/grant-login?code={}&step=2", "A".repeat(43)),
    ] {
        let reply = rig.server.send("GET", &path, &[], None).await;
        assert_eq!(reply.status, 303, "{path}");
        assert_eq!(reply.header("location").as_deref(), Some("/panel/"));
        assert!(reply.headers.get("set-cookie").is_none());
    }
    let stale = rig.code(&secret).await;
    rig.advance_all(31);
    let reply = rig.redeem(&stale).await;
    assert_eq!(reply.status, 303);
    assert!(reply.headers.get("set-cookie").is_none());
    // a wrong secret is 401 PANEL_GRANT_INVALID
    let wrong = rig.grant_login(&"B".repeat(43)).await;
    assert_eq!(
        (wrong.status, code_of(&wrong)),
        (401, "PANEL_GRANT_INVALID".to_owned())
    );
    let malformed = rig.grant_login("nope").await;
    assert_eq!(malformed.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn ninety_idle_days_end_a_grant_and_every_use_renews_it() {
    let rig = rig().await;
    let (_, secret) = rig.enroll().await;
    rig.advance_all(89 * DAY);
    assert_eq!(rig.grant_login(&secret).await.status, 200, "89 days: alive");
    rig.advance_all(89 * DAY);
    assert_eq!(
        rig.grant_login(&secret).await.status,
        200,
        "renewed by the use"
    );
    // the panel shows the renewed expiry
    let session = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &session, None)
        .await
        .json();
    let item = &list[0];
    let secs = |v: &Value| Utc::parse(v.as_str().unwrap()).unwrap().micros() / 1_000_000;
    assert_eq!(
        secs(&item["expires_at"]),
        secs(&item["last_used_at"]) + 90 * DAY
    );
    rig.advance_all(90 * DAY);
    let dead = rig.grant_login(&secret).await;
    assert_eq!(
        (dead.status, code_of(&dead)),
        (401, "PANEL_GRANT_INVALID".to_owned())
    );
    let session = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &session, None)
        .await
        .json();
    assert_eq!(list.as_array().unwrap().len(), 0);
}

// ---- the allowlist --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_session_does_the_allowed_things_and_only_those() {
    let rig = rig().await;
    let session = rig.grant_session().await;
    // reads
    for path in [
        "/v1/status",
        "/v1/sources",
        "/v1/tokens",
        "/v1/rules",
        "/v1/views",
        "/v1/settings",
        "/v1/media/config",
        "/v1/device",
        "/v1/timeline?limit=5",
        "/v1/panel/overview",
        "/v1/sync/status",
    ] {
        let reply = rig.vds("GET", path, &session, None).await;
        assert_eq!(
            reply.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
    }
    // allowed writes
    let reply = rig
        .vds(
            "PUT",
            "/v1/settings",
            &session,
            Some(json!({"timezone": "Europe/Istanbul"})),
        )
        .await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let reply = rig
        .vds(
            "POST",
            "/v1/rules",
            &session,
            Some(json!({"field": "artist", "value": "Örnek Grup"})),
        )
        .await;
    assert!(
        reply.status < 300,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let reply = rig
        .vds("DELETE", "/v1/tokens/does-not-exist", &session, None)
        .await;
    assert_eq!(reply.status, 404);
    // password-only: every one is 403 PASSWORD_REQUIRED, whatever the body
    let denied: Vec<(&str, &str, Option<Value>)> = vec![
        (
            "POST",
            "/v1/tokens",
            Some(json!({"name": "x", "scopes": ["read"], "view": "owner"})),
        ),
        ("POST", "/v1/tokens", Some(json!({}))),
        ("DELETE", "/v1/sources/lastfm/data", None),
        ("POST", "/v1/sources/lastfm/release", Some(json!({}))),
        ("POST", "/v1/sources/lastfm/claim", Some(json!({}))),
        ("GET", "/v1/sources/lastfm/handoff", None),
        ("GET", "/v1/export", None),
        ("POST", "/v1/lock", None),
        (
            "POST",
            "/v1/account/password",
            Some(json!({"current": PASSWORD, "new": "another-synthetic-pw"})),
        ),
        (
            "POST",
            "/v1/account/recovery-key",
            Some(json!({"password": PASSWORD})),
        ),
        ("POST", "/v1/sync/enable", Some(json!({}))),
        ("POST", "/v1/sync/resume", Some(json!({}))),
        ("POST", "/v1/sync/disable", Some(json!({}))),
        ("PUT", "/v1/sync/folder", Some(json!({}))),
        ("POST", "/v1/sync/invite", Some(json!({}))),
        ("POST", "/v1/sync/request", Some(json!({}))),
        ("POST", "/v1/sync/approve", Some(json!({}))),
        ("POST", "/v1/sync/reject", Some(json!({}))),
        ("POST", "/v1/sync/finalize", Some(json!({}))),
        ("POST", "/v1/sync/join", Some(json!({}))),
        ("POST", "/v1/sync/join-confirm", Some(json!({}))),
        ("POST", "/v1/sync/join-finish", Some(json!({}))),
        ("POST", "/v1/sync/revoke", Some(json!({}))),
        ("POST", "/v1/sync/leave", Some(json!({}))),
        ("POST", "/v1/sync/leave-approve", Some(json!({}))),
        ("PUT", "/v1/sync/push-target", Some(json!({}))),
        ("DELETE", "/v1/sync/push-target", None),
        ("POST", "/v1/sync/capsule", Some(json!({}))),
        ("POST", "/v1/sync/capsule-install", Some(json!({}))),
        ("POST", "/v1/sync/grant-activitywatch", Some(json!({}))),
        ("GET", "/v1/device/key", None),
        ("POST", "/v1/device/key", None),
        (
            "PUT",
            "/v1/vds/read-mode",
            Some(json!({"read_mode": "full"})),
        ),
        ("DELETE", "/v1/vds/copy", None),
        ("GET", "/v1/panel/grants", None),
        ("DELETE", "/v1/panel/grants/anything", None),
        (
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": PASSWORD})),
        ),
        ("POST", "/v1/vds/panel-login", None),
        ("DELETE", "/v1/vds/panel-grant", None),
    ];
    for (method, path, body) in denied {
        let reply = rig.vds(method, path, &session, body).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (403, json!("PASSWORD_REQUIRED")),
            "{method} {path}"
        );
    }
    // a bearer token sent next to the cookie decides alone (the cookie is not consulted)
    // and the data of the denied routes was not touched
    let tokens = rig.vds("GET", "/v1/tokens", &session, None).await.json();
    assert!(tokens.as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn grant_management_is_password_session_only_and_revoking_ends_the_sessions() {
    let rig = rig().await;
    let (id, _) = rig.enroll().await;
    let admin = rig.server.tokens().admin;
    // an admin bearer token is not a password session either
    for (method, path) in [
        ("GET", "/v1/panel/grants".to_owned()),
        ("DELETE", format!("/v1/panel/grants/{id}")),
    ] {
        let reply = rig
            .server
            .send(method, &path, &[("authorization", &admin)], None)
            .await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (403, json!("PASSWORD_REQUIRED")),
            "{method}"
        );
    }
    let code = {
        let (_, secret) = rig.enroll().await;
        rig.code(&secret).await
    };
    let grant_session = {
        let reply = rig.redeem(&code).await;
        jar(&reply)
    };
    let password = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &password, None)
        .await
        .json();
    let live_id = list[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        rig.vds("GET", "/v1/sources", &grant_session, None)
            .await
            .status,
        200
    );
    // CSRF is required like for any session write
    let reply = rig
        .server
        .send(
            "DELETE",
            &format!("/v1/panel/grants/{live_id}"),
            &[("Cookie", &password.0)],
            None,
        )
        .await;
    assert_eq!(reply.status, 403);
    assert_eq!(
        rig.vds(
            "DELETE",
            &format!("/v1/panel/grants/{live_id}"),
            &password,
            None
        )
        .await
        .status,
        204
    );
    assert_eq!(
        rig.vds(
            "DELETE",
            &format!("/v1/panel/grants/{live_id}"),
            &password,
            None
        )
        .await
        .status,
        404
    );
    // the session minted from it is gone at once
    assert_eq!(
        rig.vds("GET", "/v1/sources", &grant_session, None)
            .await
            .status,
        401
    );
    let state = rig
        .server
        .send(
            "GET",
            "/v1/panel/session",
            &[("Cookie", &grant_session.0)],
            None,
        )
        .await
        .json();
    assert_eq!(state["authenticated"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_password_in_the_same_browser_upgrades_to_a_normal_session() {
    let rig = rig().await;
    let grant = rig.grant_session().await;
    assert_eq!(
        rig.vds(
            "POST",
            "/v1/tokens",
            &grant,
            Some(json!({"name": "x", "scopes": ["read"], "view": "owner"}))
        )
        .await
        .status,
        403
    );
    let reply = rig
        .server
        .send(
            "POST",
            "/v1/panel/login",
            &[("Cookie", &grant.0)],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(reply.status, 204);
    let upgraded = jar(&reply);
    let session = rig
        .server
        .send("GET", "/v1/panel/session", &[("Cookie", &upgraded.0)], None)
        .await
        .json();
    assert_eq!(session["authenticated"], true);
    assert!(session.get("grant").is_none(), "{session}");
    let reply = rig
        .vds(
            "POST",
            "/v1/tokens",
            &upgraded,
            Some(json!({"name": "x", "scopes": ["read"], "view": "owner"})),
        )
        .await;
    assert_eq!(
        reply.status,
        201,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    // the old grant cookie no longer exists
    assert_eq!(
        rig.vds("GET", "/v1/sources", &grant, None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_releases_its_own_grant() {
    let rig = rig().await;
    let (_, secret) = rig.enroll().await;
    let session = jar(&rig.redeem(&rig.code(&secret).await).await);
    let identity = stream_identity(&session);
    assert!(rig.server.app.state.stream_valid(&identity));

    let reply = rig.signed("/v1/panel/grant-release", &json!({})).await;
    assert_eq!(reply.status, 204);
    assert!(rig
        .server
        .app
        .state
        .panel
        .sessions
        .get(Some(session_identifier(&session)), false)
        .is_none());
    assert!(!rig.server.app.state.stream_valid(&identity));
    let app = rig.vds("GET", "/v1/app/session", &session, None).await;
    assert_eq!(app.json()["authenticated"], false);
    assert_eq!(rig.grant_login(&secret).await.status, 401);
    // idempotent
    assert_eq!(
        rig.signed("/v1/panel/grant-release", &json!({}))
            .await
            .status,
        204
    );
}

// ---- desktop core side ------------------------------------------------------------------------

async fn passwordless_local_session(rig: &Rig) -> String {
    let reply = rig
        .b
        .send(
            "POST",
            "/v1/app/local-login",
            &[("authorization", &rig.control)],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    let code = reply.json()["code"].as_str().unwrap().to_owned();
    let reply = rig
        .b
        .send(
            "GET",
            &format!("/app/local-login?code={code}&step=2"),
            &[],
            None,
        )
        .await;
    assert_eq!(reply.status, 303);
    format!(
        "{}; {}",
        cookie_pair(&reply, "kapi_app").expect("app cookie"),
        cookie_pair(&reply, "kapi_app_csrf").expect("app csrf cookie")
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_core_enrols_keeps_the_secret_in_the_keyring_and_opens_the_one_click_url() {
    let rig = rig().await;
    // nothing yet
    let vds = rig.b_send("GET", "/v1/vds", None).await.json();
    assert_eq!(vds["panel_grant"], false);
    let none = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        (none.status, code_of(&none)),
        (409, "NO_PANEL_GRANT".to_owned())
    );
    // enrolment: the password goes to the VDS only
    let reply = rig
        .b_send(
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json(), json!({"enrolled": true}));
    let ((service, account), secret) = rig.host.only();
    assert!(service.starts_with("kapi:"), "{service}");
    assert_eq!(account, format!("vds-panel:{DEVICE}"));
    assert_eq!(secret.len(), 43);
    let vds_reply = rig.b_send("GET", "/v1/vds", None).await;
    assert_eq!(vds_reply.json()["panel_grant"], true);
    assert!(!String::from_utf8_lossy(&vds_reply.body).contains(&secret));
    assert!(!String::from_utf8_lossy(&reply.body).contains(&secret));
    // the one-click URL
    let login = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        login.status,
        200,
        "{}",
        String::from_utf8_lossy(&login.body)
    );
    assert_eq!(login.header("cache-control").as_deref(), Some("no-store"));
    let url = login.json()["url"].as_str().unwrap().to_owned();
    let prefix = "https://kapi.example.test/panel/grant-login?code=";
    assert!(url.starts_with(prefix), "{url}");
    let code = &url[prefix.len()..];
    assert_eq!(code.len(), 43);
    assert!(!String::from_utf8_lossy(&login.body).contains(&secret));
    let landed = rig.redeem(code).await;
    assert_eq!(landed.status, 303);
    let session = jar(&landed);
    let state = rig
        .server
        .send("GET", "/v1/panel/session", &[("Cookie", &session.0)], None)
        .await
        .json();
    assert_eq!(state["grant"], true);
    // using it renewed the grant on the VDS
    let password = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &password, None)
        .await
        .json();
    assert_eq!(list[0]["device_id"], B_ID);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_core_routes_are_for_the_control_credential_not_the_passwordless_app_session() {
    let rig = rig().await;
    let local = passwordless_local_session(&rig).await;
    let csrf = local
        .split("; ")
        .find(|c| c.starts_with("kapi_app_csrf="))
        .and_then(|c| c.split_once('='))
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default();
    for (method, path, body) in [
        (
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": PASSWORD})),
        ),
        ("POST", "/v1/vds/panel-login", None),
        ("DELETE", "/v1/vds/panel-grant", None),
    ] {
        let reply = rig
            .b
            .send(
                method,
                path,
                &[("Cookie", &local), ("X-Kapi-CSRF", &csrf)],
                body,
            )
            .await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (403, json!("PASSWORD_REQUIRED")),
            "{method} {path}"
        );
    }
    // no credential at all
    let reply = rig.b.send("POST", "/v1/vds/panel-login", &[], None).await;
    assert_eq!(reply.status, 401);
    assert_eq!(rig.host.count(), 0);
    // a read token is not enough
    let tokens = rig.b.tokens();
    let reply = rig
        .b
        .send(
            "POST",
            "/v1/vds/panel-login",
            &[("authorization", &tokens.read)],
            None,
        )
        .await;
    assert_eq!(reply.status, 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_core_failures_are_fixed_codes_and_never_fall_back_to_a_file() {
    let rig = rig().await;
    // wrong password: the VDS says 401, nothing is stored
    let reply = rig
        .b_send(
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": "not-the-password"})),
        )
        .await;
    assert_eq!(reply.status, 401);
    assert_eq!(rig.host.count(), 0);
    // no keyring: refused BEFORE a grant is created on the VDS
    rig.host.unavailable.store(true, Ordering::SeqCst);
    rig.link.seen.lock().unwrap().clear();
    let reply = rig
        .b_send(
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (reply.status, code_of(&reply)),
        (409, "PANEL_GRANT_KEYRING_UNAVAILABLE".to_owned())
    );
    assert!(
        rig.link.seen.lock().unwrap().is_empty(),
        "the VDS was not asked"
    );
    rig.host.unavailable.store(false, Ordering::SeqCst);
    // unknown body field
    let reply = rig
        .b_send(
            "POST",
            "/v1/vds/panel-grant",
            Some(json!({"password": PASSWORD, "x": 1})),
        )
        .await;
    assert_eq!(reply.status, 400);
    // VDS offline: a fixed 503 and the stored grant stays
    rig.b_send(
        "POST",
        "/v1/vds/panel-grant",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(rig.host.count(), 1);
    rig.link.offline.store(true, Ordering::SeqCst);
    let reply = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        (reply.status, code_of(&reply)),
        (503, "VDS_UNAVAILABLE".to_owned())
    );
    assert_eq!(rig.host.count(), 1);
    assert_eq!(
        rig.b_send("GET", "/v1/vds", None).await.json()["panel_grant"],
        true
    );
    rig.link.offline.store(false, Ordering::SeqCst);
    // keyring locked at login time: fixed code, item kept
    rig.host.unavailable.store(true, Ordering::SeqCst);
    let reply = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        (reply.status, code_of(&reply)),
        (409, "PANEL_GRANT_KEYRING_UNAVAILABLE".to_owned())
    );
    rig.host.unavailable.store(false, Ordering::SeqCst);
    assert_eq!(rig.host.count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_the_vds_no_longer_knows_is_deleted_locally_and_the_tray_falls_back() {
    let rig = rig().await;
    rig.b_send(
        "POST",
        "/v1/vds/panel-grant",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(rig.host.count(), 1);
    // revoked in the VDS panel
    let password = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &password, None)
        .await
        .json();
    let id = list[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        rig.vds("DELETE", &format!("/v1/panel/grants/{id}"), &password, None)
            .await
            .status,
        204
    );
    let reply = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        (reply.status, code_of(&reply)),
        (409, "PANEL_GRANT_INVALID".to_owned())
    );
    assert_eq!(rig.host.count(), 0, "the stale keyring item is deleted");
    assert_eq!(
        rig.b_send("GET", "/v1/vds", None).await.json()["panel_grant"],
        false
    );
    let again = rig.b_send("POST", "/v1/vds/panel-login", None).await;
    assert_eq!(
        (again.status, code_of(&again)),
        (409, "NO_PANEL_GRANT".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_removes_the_keyring_item_and_asks_the_vds_to_drop_the_grant() {
    let rig = rig().await;
    rig.b_send(
        "POST",
        "/v1/vds/panel-grant",
        Some(json!({"password": PASSWORD})),
    )
    .await;
    let reply = rig.b_send("DELETE", "/v1/vds/panel-grant", None).await;
    assert_eq!(reply.status, 204);
    assert_eq!(rig.host.count(), 0);
    assert_eq!(
        rig.b_send("GET", "/v1/vds", None).await.json()["panel_grant"],
        false
    );
    let password = rig.password_session().await;
    let list = rig
        .vds("GET", "/v1/panel/grants", &password, None)
        .await
        .json();
    assert_eq!(list.as_array().unwrap().len(), 0);
    // idempotent
    assert_eq!(
        rig.b_send("DELETE", "/v1/vds/panel-grant", None)
            .await
            .status,
        204
    );
}
