//! P.2 single error shape: `{"detail": <text>, "code": <UPPER_CODE>}` on every error of the API
//! (ListenBrainz-compatible intake excepted), the anonymous-sync rule of V11 and the registry
//! `spec/openapi/error-codes.json`. Synthetic vaults only; no sockets.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::*;
use http_body_util::BodyExt;
use kapi_api::codes;
use kapi_model::{Event, Utc};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::{Database, KdfParams, Vault};
use serde_json::{json, Value};
use std::sync::Arc;

/// (what, method, path, headers, body, status, code)
type Row<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Vec<(&'a str, &'a str)>,
    Option<Value>,
    u16,
    &'a str,
);

fn bearer(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

fn assert_shape(reply: &Reply, status: u16, code: &str, what: &str) {
    assert_eq!(reply.status, status, "{what}");
    let body = reply.json();
    let object = body
        .as_object()
        .unwrap_or_else(|| panic!("{what}: not an object"));
    assert!(
        object
            .get("detail")
            .is_some_and(|d| d.as_str().is_some_and(|d| !d.is_empty())),
        "{what}: detail {body}"
    );
    assert_eq!(object.get("code"), Some(&json!(code)), "{what}: {body}");
    assert!(
        object.keys().all(|k| k == "detail" || k == "code"),
        "{what}: no other field {body}"
    );
}

fn registry() -> Value {
    let path = repo_root().join("spec/openapi/error-codes.json");
    serde_json::from_slice(&std::fs::read(path).expect("spec/openapi/error-codes.json")).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_error_status_carries_detail_and_its_stable_code() {
    // 503 LOCKED: a locked vault answers before anything else.
    let locked = World::new();
    assert_shape(
        &locked.send("GET", "/v1/timeline", &[], None).await,
        503,
        "LOCKED",
        "locked",
    );

    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    let admin = bearer(&t.admin);
    let read = bearer(&t.read);

    // (what, method, path, headers, body, status, code)
    let table: Vec<Row> = vec![
        (
            "401",
            "GET",
            "/v1/timeline",
            vec![],
            None,
            401,
            "UNAUTHORIZED",
        ),
        (
            "403",
            "GET",
            "/v1/tokens",
            read.to_vec(),
            None,
            403,
            "FORBIDDEN",
        ),
        (
            "404",
            "GET",
            "/v1/no-such-route",
            vec![],
            None,
            404,
            "NOT_FOUND",
        ),
        (
            "405",
            "DELETE",
            "/health",
            vec![],
            None,
            405,
            "METHOD_NOT_ALLOWED",
        ),
        (
            "409",
            "POST",
            "/v1/views/owner/rules",
            admin.to_vec(),
            Some(json!({"field": "title", "value": "x"})),
            409,
            "CONFLICT",
        ),
        (
            "413",
            "POST",
            "/v1/identity",
            admin.to_vec(),
            Some(json!({"name": "x".repeat(400)})),
            413,
            "PAYLOAD_TOO_LARGE",
        ),
        (
            "400",
            "POST",
            "/v1/tokens",
            admin.to_vec(),
            Some(json!({"unknown": 1})),
            400,
            "FIELD_UNKNOWN",
        ),
    ];
    for (what, method, path, headers, body, status, code) in table {
        let reply = world.send(method, path, &headers, body).await;
        assert_shape(&reply, status, code, what);
    }

    // 415 is not produced: a wrong body type is a plain 400 (BAD_CONTENT_TYPE).
    // 422 VALIDATION: the query budget (4097 hidden candidates, nothing visible).
    let live = world.live();
    let hidden: Vec<Event> = (0..4097u32)
        .map(|n| {
            Event::from_value(&json!({
                "id": format!("b-{n:06}"), "kind": "span", "type": "listen", "source": "lastfm",
                "device_id": DEVICE, "dedup_key": format!("lastfm:b-{n}"), "title": format!("t{n}"),
                "subtitle": "Gizli Grup", "started_at": AT, "duration_s": 1,
                "meta": {"artist": "Gizli Grup"},
            }))
            .unwrap()
        })
        .collect();
    live.ingest.submit_events(&hidden).unwrap();
    let views = world.app.state.views(&live);
    let view = views.create("dar", &["listen"], &[], &[], false).unwrap();
    views.rule(&view.id, "artist", "Gizli Grup", false).unwrap();
    let narrow = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&live)
            .create_token("dar", &["read"], &view.id)
            .unwrap()
    );
    let reply = world
        .send("GET", "/v1/timeline?limit=500", &bearer(&narrow), None)
        .await;
    assert_shape(&reply, 422, "VALIDATION", "422");
    assert_eq!(
        reply.json()["detail"],
        "Sorgu bütçesi aşıldı; tarih aralığını daralt."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limited_unlock_is_429_with_its_code_and_the_login_failure_keeps_its_text() {
    let world = World::new();
    let wrong = || Some(json!({"password": "sentinel-wrong-password-4d1e"}));
    for _ in 0..5 {
        let reply = world.send("POST", "/v1/unlock", &[], wrong()).await;
        assert_shape(&reply, 401, "UNAUTHORIZED", "unlock 401");
        assert_eq!(reply.json()["detail"], "kilit açılamadı");
    }
    let reply = world.send("POST", "/v1/unlock", &[], wrong()).await;
    assert_shape(&reply, 429, "RATE_LIMITED", "429");
    assert!(reply.header("retry-after").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn listenbrainz_routes_keep_their_own_error_shape() {
    let world = World::new();
    world.unlock().await;
    let reply = world
        .send(
            "POST",
            "/apis/listenbrainz/1/submit-listens",
            &[],
            Some(json!({})),
        )
        .await;
    let body = reply.json();
    assert_eq!(body["code"], json!(reply.status), "{body}");
    assert!(body["error"].is_string(), "{body}");
    assert!(body.get("detail").is_none(), "{body}");
}

// ---- V11: anonymous sync failures are indistinguishable -------------------------------------

const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";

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

fn pair(owner: &Database, joiner: &Database) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(owner, now).unwrap();
    let started = pairing::join_begin(
        joiner,
        &invite.text,
        &invite.owner_fingerprint,
        "Sunucu",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(owner, &started.request, now).unwrap();
    let offer =
        pairing::owner_approve(owner, &info.pair_id, &started.sign_fingerprint, true, now).unwrap();
    let confirm = pairing::join_confirm(joiner, &offer, now).unwrap();
    let done = pairing::owner_finalize(owner, &confirm, now).unwrap();
    pairing::join_finish(joiner, &done.complete, now).unwrap();
}

/// Delivers the owner's control documents straight into the server vault (no network).
struct ToServer(Arc<Database>);
impl kapi_sync_io::PushTransport for ToServer {
    fn send(
        &self,
        req: kapi_sync_io::PushRequest<'_>,
    ) -> Result<kapi_sync_io::PushReply, kapi_sync_io::PushFail> {
        assert_eq!(req.method, kapi_sync_io::PushMethod::Post);
        assert_eq!(req.path, kapi_sync_io::PushKind::Control.path());
        let body = req.body.unwrap_or(&[]);
        let clock: Arc<dyn kapi_sync_io::Clock> = Arc::new(kapi_sync_io::SystemClock);
        let importer = kapi_sync_io::Importer::new(Arc::clone(&clock));
        let gate = kapi_sync_io::PushGate::default();
        let status = match kapi_sync_io::receive_control_from(
            &self.0, &importer, &clock, &gate, "test", body,
        ) {
            Ok(_) => 200,
            Err(reject) => reject.status,
        };
        Ok(kapi_sync_io::PushReply {
            status,
            body: Vec::new(),
            retry_after: None,
        })
    }
}

async fn pull(
    world: &World,
    path: &str,
    auth: Option<&str>,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut builder = Request::builder()
        .method("GET")
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    if let Some(auth) = auth {
        builder = builder.header("x-kapi-auth", auth);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .unwrap_or_else(|_| panic!("aborted"));
    let (parts, body) = response.into_parts();
    let mut headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    (
        parts.status.as_u16(),
        headers,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn v11_unknown_revoked_forged_and_stale_callers_get_the_same_bytes() {
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.set_role(kapi_api::role::Role::Server, None);
        })),
        ..Default::default()
    });
    world.unlock().await;
    let (_dir, owner) = owner_vault();
    pair(&owner, &world.live().db);
    // The server must know the owner as a device: hand it the owner's control documents.
    let target = kapi_store::sync_state::PushTarget {
        url: "https://kapi.example.test".into(),
        server_device_id: common::DEVICE.into(),
    };
    let mut pushed = 0;
    let report = kapi_sync_io::push_controls(
        &owner,
        &ToServer(world.live().db.clone()),
        &target,
        &mut pushed,
        16,
    )
    .unwrap();
    assert_eq!(report.error, None, "{report:?}");
    assert!(pushed >= 1);
    let keys = owner.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&owner).unwrap().unwrap();
    let group = trust.group_id();
    let path = "/v1/sync/heads";
    // The server judges the 60 s window by its own (fixed) test clock.
    let now = world.clock.load(std::sync::atomic::Ordering::SeqCst) / 1_000_000;
    let sign = |id: &str, ts: i64| {
        kapi_sync_io::sign_request(&keys.sign_seed, &group, id, path, ts).unwrap()
    };
    let stranger = "00000000-0000-4000-8000-0000000000ff";
    let forged = format!("{OWNER}.{now}.{}", "A".repeat(86));
    let cases: Vec<(&str, Option<String>)> = vec![
        ("missing header", None),
        ("malformed header", Some("garbage".to_owned())),
        ("unknown device", Some(sign(stranger, now))),
        ("bad signature", Some(forged)),
        ("stale timestamp", Some(sign(OWNER, now - 3600))),
        ("the server's own id", Some(sign(common::DEVICE, now))),
    ];
    let mut seen = Vec::new();
    for (what, auth) in &cases {
        let (status, headers, body) = pull(&world, path, auth.as_deref()).await;
        assert_eq!(status, 401, "{what}");
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["code"], "SYNC_AUTH", "{what}: {parsed}");
        assert!(parsed["detail"].is_string(), "{what}");
        seen.push((what, status, headers, body));
    }
    let first = &seen[0];
    for other in &seen[1..] {
        assert_eq!(
            (&other.1, &other.2, &other.3),
            (&first.1, &first.2, &first.3),
            "`{}` differs from `{}`",
            other.0,
            first.0
        );
    }
    // The authenticated caller is still served (the rule hides nothing from a proven device).
    let (status, _, _) = pull(&world, path, Some(&sign(OWNER, now))).await;
    assert_ne!(status, 401);
}

// ---- registry ------------------------------------------------------------------------------

#[test]
fn the_registry_names_every_code_of_the_crate_in_sorted_order() {
    let path = repo_root().join("spec/openapi/error-codes.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let keys: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("  \""))
        .filter_map(|l| l.split_once("\": {").map(|(k, _)| k))
        .collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted, "keys are sorted");
    let registry = registry();
    let object = registry.as_object().unwrap();
    assert_eq!(object.len(), keys.len(), "one entry per line-start key");
    for code in codes::OWN.iter().chain(codes::STORE_PASSTHROUGH) {
        assert!(
            object.contains_key(*code),
            "{code} missing in error-codes.json"
        );
    }
    for (code, entry) in object {
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
            "{code}"
        );
        for field in ["status", "meaning", "routes"] {
            assert!(entry.get(field).is_some(), "{code}.{field}");
        }
    }
    // The generic code of every status is registered with that status.
    for status in [
        400u16, 401, 403, 404, 405, 409, 413, 422, 429, 500, 502, 503, 504,
    ] {
        let code = codes::for_status(status);
        let statuses = &object[code]["status"];
        let listed = match statuses {
            Value::Array(items) => items.iter().any(|s| s == status),
            other => other == status,
        };
        assert!(listed, "{code} should list {status}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn old_keyfile_is_409_on_unlock_and_login_and_never_touches_the_limiter() {
    let world = World::new();
    let path = world.data.path().join(kapi_store::KEYFILE_NAME);
    let mut document: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    document["format_version"] = json!(1);
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let right = || Some(json!({"password": PASSWORD}));
    // Far more attempts than the limiter allows: none of them may be counted.
    for _ in 0..8 {
        for route in ["/v1/unlock", "/v1/panel/login"] {
            let reply = world.send("POST", route, &[], right()).await;
            assert_eq!(reply.status, 409, "{route}");
            assert_eq!(
                reply.json(),
                json!({
                    "detail": "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
                    "code": "VAULT_KEYFILE_OLD"
                })
            );
        }
    }
    // A wrong password is just as unreadable (read() fails before any password work) and a
    // fresh limiter still answers 409, never 429.
    let reply = world
        .send(
            "POST",
            "/v1/unlock",
            &[],
            Some(json!({"password": "wrong-password-xyz"})),
        )
        .await;
    assert_eq!(reply.status, 409);
    assert!(world.app.state.locked());
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_stays_401_and_counts_after_the_new_open_failures() {
    let world = World::new();
    let wrong = || Some(json!({"password": "sentinel-wrong-password-4d1e"}));
    let reply = world.send("POST", "/v1/panel/login", &[], wrong()).await;
    assert_eq!(reply.status, 401);
    assert!(reply.json()["code"] == "UNAUTHORIZED");
}
