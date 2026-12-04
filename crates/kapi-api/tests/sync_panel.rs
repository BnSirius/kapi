//! The panel's Senkron and Hesap routes (`/v1/sync/*`, `/v1/account/*`) between two synthetic
//! vaults, in process. No sockets, keyring, real folder or service.
mod common;
use common::{Reply, World, PASSWORD};
use kapi_crypto::{format_recovery_key, Key};
use kapi_store::sync_control;
use serde_json::{json, Value};
use std::sync::Arc;

const OWNER_DEVICE: &str = "00000000-0000-4000-8000-0000000000a1";
const JOINER_DEVICE: &str = "00000000-0000-4000-8000-0000000000b2";

struct Node {
    world: World,
    jar: String,
    csrf: String,
    folder: tempfile::TempDir,
}

impl Node {
    async fn new(device: &'static str) -> Self {
        Self::build(device, false).await
    }
    async fn build(device: &'static str, receiver: bool) -> Self {
        let world = World::with(common::Options {
            configure: Some(Box::new(move |config| {
                config.device_id_source = Some(Arc::new(move || Ok(device.to_owned())));
                if receiver {
                    config.sync_receiver = Some(kapi_sync_io::PushGate::default());
                }
                // stands in for `kapi_sources::sync_push::validate_target(_, false)` (the real
                // rules have their own tests there and in kapi-server): https only, no userinfo
                config.push_target_validator = Some(Arc::new(|text| {
                    (text.starts_with("https://") && !text.contains(['@', '?', '#']))
                        .then(|| text.to_owned())
                }));
            })),
            ..Default::default()
        });
        world.unlock().await;
        let login = world
            .send(
                "POST",
                "/v1/panel/login",
                &[],
                Some(json!({"password": PASSWORD})),
            )
            .await;
        assert_eq!(login.status, 204);
        let mut session = String::new();
        let mut csrf = String::new();
        for cookie in login.headers.get_all("set-cookie") {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            if pair.starts_with("kapi_session=") {
                session = pair.to_owned();
            } else if let Some(value) = pair.strip_prefix("kapi_csrf=") {
                csrf = value.to_owned();
            }
        }
        Self {
            world,
            jar: format!("{session}; kapi_csrf={csrf}"),
            csrf,
            folder: tempfile::tempdir().unwrap(),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Reply {
        let mut headers = vec![("Cookie", self.jar.as_str())];
        if method != "GET" {
            headers.push(("X-Kapi-CSRF", self.csrf.as_str()));
        }
        let reply = self.world.send(method, path, &headers, body).await;
        // P.8a: every answer of the Senkron / Hesap routes satisfies the documented schema.
        common::contract::Contract::load().check_path(method, path, reply.status, &reply.body);
        reply
    }
    async fn post(&self, path: &str, body: Value) -> Reply {
        self.call("POST", path, Some(body)).await
    }
    async fn ok(&self, path: &str, body: Value) -> Value {
        let reply = self.post(path, body).await;
        assert_eq!(reply.status, 200, "{path}: {}", reply.json());
        reply.json()
    }
    fn folder(&self) -> String {
        self.folder.path().to_str().unwrap().to_owned()
    }
    /// A fresh recovery key (through the API) so genesis can be tested.
    async fn recovery_key(&self) -> String {
        let reply = self
            .post("/v1/account/recovery-key", json!({"password": PASSWORD}))
            .await;
        assert_eq!(reply.status, 200);
        reply.json()["recovery_key"].as_str().unwrap().to_owned()
    }
    async fn enable(&self) -> Value {
        let key = self.recovery_key().await;
        self.ok(
            "/v1/sync/enable",
            json!({"folder": self.folder(), "recovery_key": key}),
        )
        .await
    }
}

fn is_content_free(reply: &Reply, sentinels: &[&str]) {
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    for sentinel in sentinels {
        assert!(!text.contains(sentinel), "reply echoes a request value");
    }
    if reply.status >= 400 {
        let body = reply.json();
        let object = body.as_object().expect("error object");
        assert!(
            object.keys().all(|k| k == "detail" || k == "code"),
            "{body}"
        );
        assert!(object["detail"].is_string());
    }
}

/// K47: the server role reports what its relay keeps and the disk state; other roles have no
/// `relay` key. Nothing is deleted by asking.
#[tokio::test(flavor = "multi_thread")]
async fn status_reports_the_relay_size_on_the_server_role_only() {
    let plain = Node::new(OWNER_DEVICE).await;
    let reply = plain.call("GET", "/v1/sync/status", None).await;
    assert_eq!(reply.status, 200);
    assert!(reply.json().get("relay").is_none(), "{}", reply.json());

    let node = Node::build(OWNER_DEVICE, true).await;
    let relay = node.call("GET", "/v1/sync/status", None).await.json()["relay"].clone();
    assert_eq!(
        (relay["packets"].as_u64(), relay["bytes"].as_u64()),
        (Some(0), Some(0))
    );
    assert!(relay["disk_total_bytes"].as_u64().unwrap() > 0);
    assert!(
        relay["disk_free_bytes"].as_u64().unwrap() <= relay["disk_total_bytes"].as_u64().unwrap()
    );
    assert!(relay["near_full"].is_boolean());

    for (seq, size) in [(1, 1000), (2, 70_000)] {
        node.world
            .live()
            .db
            .execute(
                &format!("INSERT INTO sync_relay (author, first_seq, last_seq, hash, packet, created_at) VALUES ('a', {seq}, {seq}, 'h{seq}', zeroblob({size}), '2026-12-04T00:00:00Z')"),
                [],
            )
            .unwrap();
    }
    let relay = node.call("GET", "/v1/sync/status", None).await.json()["relay"].clone();
    assert_eq!(
        (relay["packets"].as_u64(), relay["bytes"].as_u64()),
        (Some(2), Some(71_000))
    );
    let kept: i64 = node
        .world
        .live()
        .db
        .read(|c| {
            c.one("SELECT COUNT(*) FROM sync_relay", [], |r| r.get(0))
                .map(|o| o.unwrap())
        })
        .unwrap();
    assert_eq!(kept, 2, "reading the size deletes nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_route_needs_the_owner_session_and_csrf() {
    let node = Node::new(OWNER_DEVICE).await;
    let routes: Vec<(&str, &str, Value)> = vec![
        ("GET", "/v1/sync/status", Value::Null),
        ("POST", "/v1/sync/enable", json!({"folder": "/x"})),
        ("POST", "/v1/sync/resume", json!({})),
        ("POST", "/v1/sync/disable", json!({})),
        ("PUT", "/v1/sync/folder", json!({"folder": "/x"})),
        ("POST", "/v1/sync/invite", json!({})),
        ("POST", "/v1/sync/request", json!({"request": "x"})),
        (
            "POST",
            "/v1/sync/approve",
            json!({"pair_id": "x", "fingerprint": "x"}),
        ),
        ("POST", "/v1/sync/reject", json!({})),
        ("POST", "/v1/sync/finalize", json!({"confirm": "x"})),
        (
            "POST",
            "/v1/sync/join",
            json!({"folder": "/x", "invite": "x", "fingerprint": "x"}),
        ),
        ("POST", "/v1/sync/join-confirm", json!({"offer": "x"})),
        ("POST", "/v1/sync/join-finish", json!({"complete": "x"})),
        ("POST", "/v1/sync/revoke", json!({"device_id": "x"})),
        ("POST", "/v1/sync/leave", json!({})),
        ("POST", "/v1/sync/leave-approve", json!({"device_id": "x"})),
        (
            "PUT",
            "/v1/sync/push-target",
            json!({"url": "https://x.test"}),
        ),
        ("DELETE", "/v1/sync/push-target", Value::Null),
        ("POST", "/v1/sync/capsule", json!({"device_id": "x"})),
        ("POST", "/v1/sync/capsule-install", json!({"capsule": "x"})),
        ("POST", "/v1/sync/grant-activitywatch", json!({})),
        (
            "POST",
            "/v1/account/password",
            json!({"current": "x", "new": "yeterince-uzun-parola"}),
        ),
        ("POST", "/v1/account/recovery-key", json!({"password": "x"})),
    ];
    let tokens = node.world.tokens();
    for (method, path, body) in &routes {
        let body = (!body.is_null()).then(|| body.clone());
        let none = node.world.send(method, path, &[], body.clone()).await;
        assert_eq!(none.status, 401, "{method} {path} without credentials");
        let read = node
            .world
            .send(
                method,
                path,
                &[("Authorization", &tokens.read)],
                body.clone(),
            )
            .await;
        assert_eq!(read.status, 403, "{method} {path} with a read token");
        if *method != "GET" {
            let no_csrf = node
                .world
                .send(method, path, &[("Cookie", &node.jar)], body.clone())
                .await;
            assert_eq!(no_csrf.status, 403, "{method} {path} without CSRF");
            let wrong = node
                .world
                .send(
                    method,
                    path,
                    &[("Cookie", &node.jar), ("X-Kapi-CSRF", "wrong")],
                    body.clone(),
                )
                .await;
            assert_eq!(wrong.status, 403, "{method} {path} with a wrong CSRF");
        }
    }
    // The admin bearer token (owner view) is accepted like the panel session.
    let admin = node
        .world
        .send(
            "GET",
            "/v1/sync/status",
            &[("Authorization", &tokens.admin)],
            None,
        )
        .await;
    assert_eq!(admin.status, 200);
    // Locked: 503 before anything else.
    node.world.app.state.lock(true).await;
    let locked = node.call("GET", "/v1/sync/status", None).await;
    assert_eq!(locked.status, 503);
}

#[tokio::test(flavor = "multi_thread")]
async fn bodies_are_strict_and_limited_and_errors_carry_only_fixed_codes() {
    let node = Node::new(OWNER_DEVICE).await;
    let sentinel = "SENTINEL-sekret-4d1e";
    for (path, body) in [
        (
            "/v1/sync/enable",
            json!({"folder": "/x", "extra": sentinel}),
        ),
        ("/v1/sync/invite", json!({"surprise": sentinel})),
        ("/v1/account/password", json!({"current": sentinel})),
    ] {
        let reply = node.post(path, body).await;
        assert_eq!(reply.status, 400, "{path}");
        is_content_free(&reply, &[sentinel]);
    }
    // Sync is off: owner-side steps answer a fixed code and echo nothing.
    for (path, body) in [
        ("/v1/sync/invite", json!({})),
        ("/v1/sync/request", json!({"request": sentinel})),
        (
            "/v1/sync/approve",
            json!({"pair_id": sentinel, "fingerprint": sentinel}),
        ),
        ("/v1/sync/revoke", json!({"device_id": sentinel})),
        ("/v1/sync/disable", json!({})),
    ] {
        let reply = node.post(path, body).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (409, json!("SYNC_OFF"))
        );
        is_content_free(&reply, &[sentinel]);
    }
    // Garbage messages are fixed PAIR codes, never the text.
    for (path, body) in [
        (
            "/v1/sync/join",
            json!({"folder": node.folder(), "invite": sentinel, "fingerprint": sentinel}),
        ),
        ("/v1/sync/join-confirm", json!({"offer": sentinel})),
        ("/v1/sync/join-finish", json!({"complete": sentinel})),
        ("/v1/sync/capsule-install", json!({"capsule": sentinel})),
    ] {
        let reply = node.post(path, body).await;
        assert!(
            reply.status == 400 || reply.status == 409,
            "{path} {}",
            reply.status
        );
        is_content_free(&reply, &[sentinel]);
    }
    // A relative or empty folder is refused with a fixed code.
    let reply = node
        .post(
            "/v1/sync/enable",
            json!({"folder": "relative/dir", "recovery_key": sentinel}),
        )
        .await;
    is_content_free(&reply, &[sentinel]);
    // Over the per-route body limit.
    let huge = "a".repeat(9000);
    let reply = node.post("/v1/sync/enable", json!({"folder": huge})).await;
    assert_eq!(reply.status, 413);
}

#[tokio::test(flavor = "multi_thread")]
async fn enable_checks_the_recovery_key_rate_limits_and_pins_the_folder() {
    let node = Node::new(OWNER_DEVICE).await;
    let status = node.call("GET", "/v1/sync/status", None).await;
    assert_eq!(status.status, 200);
    assert_eq!(status.json()["enabled"], false);
    assert_eq!(status.header("cache-control").as_deref(), Some("no-store"));
    let real = node.recovery_key().await;
    let wrong = format_recovery_key(&Key::random().unwrap()).to_string();
    // No key at all, a relative folder and a wrong key do not start sync.
    let missing = node
        .post("/v1/sync/enable", json!({"folder": node.folder()}))
        .await;
    assert_eq!(
        (missing.status, missing.json()["code"].clone()),
        (400, json!("SYNC_INPUT"))
    );
    for _ in 0..5 {
        let reply = node
            .post(
                "/v1/sync/enable",
                json!({"folder": node.folder(), "recovery_key": wrong}),
            )
            .await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!("RECOVERY_WRONG"))
        );
        is_content_free(&reply, &[&wrong]);
    }
    // Rate limited: even the right key waits.
    let limited = node
        .post(
            "/v1/sync/enable",
            json!({"folder": node.folder(), "recovery_key": real}),
        )
        .await;
    assert_eq!(limited.status, 429);
    assert!(limited.header("retry-after").is_some());
    assert_eq!(
        node.call("GET", "/v1/sync/status", None).await.json()["enabled"],
        false
    );
    node.world.advance(901);
    let relative = node
        .post(
            "/v1/sync/enable",
            json!({"folder": "relative", "recovery_key": real}),
        )
        .await;
    assert_eq!(relative.json()["code"], "SYNC_FOLDER");
    let done = node
        .ok(
            "/v1/sync/enable",
            json!({"folder": node.folder(), "recovery_key": real}),
        )
        .await;
    assert_eq!(done["enabled"], true);
    assert_eq!(done["owner"], true);
    assert_eq!(done["worker_on"], true);
    let folder = std::fs::canonicalize(node.folder.path()).unwrap();
    assert_eq!(done["folder"], folder.to_str().unwrap());
    assert_eq!(done["fingerprint"].as_str().unwrap().len(), 64);
    assert_eq!(done["devices"][0]["is_self"], true);
    assert_eq!(
        done["devices"][0]["fingerprint"].as_str().unwrap().len(),
        64
    );
    assert!(done["devices"][0]["name"].is_string());
    assert!(done.get("recovery_key").is_none());
    // Genesis a second time is not possible; with a folder it is "resume" and needs no key.
    let disabled = node.ok("/v1/sync/disable", json!({})).await;
    assert_eq!(disabled["worker_on"], false);
    let resumed = node.ok("/v1/sync/resume", json!({})).await;
    assert_eq!(resumed["worker_on"], true);
    let other = tempfile::tempdir().unwrap();
    let moved = node
        .call(
            "PUT",
            "/v1/sync/folder",
            Some(json!({"folder": other.path().to_str().unwrap()})),
        )
        .await;
    assert_eq!(moved.status, 200);
    assert_eq!(
        moved.json()["folder"],
        std::fs::canonicalize(other.path())
            .unwrap()
            .to_str()
            .unwrap()
    );
    let again = node
        .ok("/v1/sync/enable", json!({"folder": node.folder()}))
        .await;
    assert_eq!(again["folder"], folder.to_str().unwrap());
    // ActivityWatch grants: nothing missing on a fresh group.
    assert_eq!(done["activitywatch_missing"], 0);
    assert_eq!(
        node.ok("/v1/sync/grant-activitywatch", json!({})).await["granted"],
        0
    );
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn full_pairing_between_two_vaults_revoke_and_capsules() {
    let owner = Node::new(OWNER_DEVICE).await;
    let joiner = Node::new(JOINER_DEVICE).await;
    let sentinel_status = owner.enable().await;
    let group = sentinel_status["fingerprint"].as_str().unwrap().to_owned();

    // 1. owner: invite (secrets are no-store)
    let invite_reply = owner.post("/v1/sync/invite", json!({})).await;
    assert_eq!(invite_reply.status, 200);
    assert_eq!(
        invite_reply.header("cache-control").as_deref(),
        Some("no-store")
    );
    let invite = invite_reply.json();
    let owner_fp = invite["owner_fingerprint"].as_str().unwrap().to_owned();
    assert!(invite["invite"].as_str().unwrap().len() > 20);
    assert!(invite["expires_at"].as_i64().unwrap() > 0);
    // A second live invite is refused until the first ends.
    let second = owner.post("/v1/sync/invite", json!({})).await;
    assert_eq!(
        (second.status, second.json()["code"].clone()),
        (400, json!("PAIR_LIVE_EXISTS"))
    );
    assert_eq!(
        owner.call("GET", "/v1/sync/status", None).await.json()["pairing"]["state"],
        "open"
    );

    // 2. joiner: a wrong owner fingerprint changes nothing, the right one yields the request
    let wrong_fp = "0".repeat(64);
    let bad = joiner
        .post(
            "/v1/sync/join",
            json!({"folder": joiner.folder(), "invite": invite["invite"], "fingerprint": wrong_fp, "name": "Dizüstü"}),
        )
        .await;
    assert_eq!(bad.status, 400);
    assert!(bad.json()["code"].as_str().unwrap().starts_with("PAIR_"));
    is_content_free(&bad, &[invite["invite"].as_str().unwrap(), &wrong_fp]);
    assert_eq!(
        joiner.call("GET", "/v1/sync/status", None).await.json()["join"],
        Value::Null
    );
    let grouped_fp = owner_fp
        .as_bytes()
        .chunks(8)
        .map(|c| String::from_utf8_lossy(c).to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    let started = joiner
        .ok(
            "/v1/sync/join",
            json!({"folder": joiner.folder(), "invite": invite["invite"], "fingerprint": grouped_fp, "name": "Dizüstü"}),
        )
        .await;
    assert_eq!(started["owner_fingerprint"], owner_fp);
    let sign_fp = started["sign_fingerprint"].as_str().unwrap().to_owned();
    let again = joiner.call("GET", "/v1/sync/status", None).await.json()["join"].clone();
    assert_eq!(again["state"], "requested");
    // A joiner that left the page gets the very same request and fingerprints back.
    assert_eq!(again["request"], started["request"]);
    for key in ["owner_fingerprint", "sign_fingerprint", "kx_fingerprint"] {
        assert_eq!(again[key], started[key], "{key}");
    }
    // The owner side shows no join, so no request text there.
    assert_eq!(
        owner.call("GET", "/v1/sync/status", None).await.json()["join"],
        Value::Null
    );

    // 3. owner: opens the request, a wrong typed fingerprint fails, the right one approves
    let info = owner
        .ok("/v1/sync/request", json!({"request": started["request"]}))
        .await;
    assert_eq!(info["sign_fingerprint"], sign_fp);
    assert_eq!(info["kx_fingerprint"], started["kx_fingerprint"]);
    assert_eq!(info["device_id"], JOINER_DEVICE);
    assert_eq!(info["device_name"], "Dizüstü");
    let pair_id = info["pair_id"].as_str().unwrap().to_owned();
    let denied = owner
        .post(
            "/v1/sync/approve",
            json!({"pair_id": pair_id, "fingerprint": "f".repeat(64)}),
        )
        .await;
    assert_eq!(denied.status, 400);
    assert!(
        ["PAIR_FINGERPRINT", "PAIR_MISMATCH"].contains(&denied.json()["code"].as_str().unwrap())
    );
    let offer = owner
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": pair_id, "fingerprint": sign_fp.to_uppercase()}),
        )
        .await;

    // 4. joiner: confirm   5. owner: finalize   6. joiner: finish
    let confirm = joiner
        .ok("/v1/sync/join-confirm", json!({"offer": offer["offer"]}))
        .await;
    // Once confirmed the request is no longer re-shown.
    let confirmed = joiner.call("GET", "/v1/sync/status", None).await.json()["join"].clone();
    assert_eq!(confirmed["state"], "confirmed");
    assert!(confirmed.get("request").is_none());
    let done = owner
        .ok("/v1/sync/finalize", json!({"confirm": confirm["confirm"]}))
        .await;
    assert_eq!(done["device_id"], JOINER_DEVICE);
    let joined = joiner
        .ok(
            "/v1/sync/join-finish",
            json!({"complete": done["complete"]}),
        )
        .await;
    assert_eq!(joined["key_epoch"], 1);

    let member = joiner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(member["enabled"], true);
    assert_eq!(member["owner"], false);
    assert_eq!(member["fingerprint"], group);
    assert_eq!(member["device_id"], JOINER_DEVICE);
    assert_eq!(member["devices"].as_array().unwrap().len(), 2);
    assert_eq!(member["join"], Value::Null);
    let owner_view = owner.call("GET", "/v1/sync/status", None).await.json();
    let devices = owner_view["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|d| d["status"] == "active"));
    assert!(devices
        .iter()
        .any(|d| d["device_id"] == JOINER_DEVICE && d["name"] == "Dizüstü"));
    assert!(owner_view["queue"]["records"].is_number());
    for status in [&member, &owner_view] {
        let text = compact(&status.to_string());
        for secret in [
            invite["invite"].as_str().unwrap(),
            offer["offer"].as_str().unwrap(),
        ] {
            assert!(
                !text.contains(&compact(secret)),
                "status leaks a pairing message"
            );
        }
        assert!(!text.contains("recovery_key") && !text.contains("password"));
    }
    // A member cannot do owner-only steps; the helper reports a fixed code.
    let not_owner = joiner.post("/v1/sync/invite", json!({})).await;
    assert_eq!(not_owner.json()["code"], "PAIR_NOT_OWNER");
    let grant = joiner.post("/v1/sync/grant-activitywatch", json!({})).await;
    assert_eq!(grant.json()["code"], "PAIR_NOT_OWNER");
    // The invite is consumed: reject has nothing to reject.
    let nothing = owner.post("/v1/sync/reject", json!({})).await;
    assert_eq!(
        (nothing.status, nothing.json()["code"].clone()),
        (409, json!("PAIR_UNKNOWN"))
    );

    // Capsule for the active joiner (current epoch) installs idempotently.
    let capsule = owner
        .ok("/v1/sync/capsule", json!({"device_id": JOINER_DEVICE}))
        .await;
    let installed = joiner
        .ok(
            "/v1/sync/capsule-install",
            json!({"capsule": capsule["capsule"]}),
        )
        .await;
    assert_eq!(installed["epoch"], 1);
    assert_eq!(installed["installed"], false);

    // Revoke: unknown/own ids are refused with a fixed code, the joiner is revoked.
    let unknown = owner
        .post("/v1/sync/revoke", json!({"device_id": "no-such-device"}))
        .await;
    assert_eq!(
        (unknown.status, unknown.json()["code"].clone()),
        (400, json!("SYNC_FAILED"))
    );
    let own = owner
        .post("/v1/sync/revoke", json!({"device_id": OWNER_DEVICE}))
        .await;
    assert_eq!(own.status, 400);
    let revoked = owner
        .ok("/v1/sync/revoke", json!({"device_id": JOINER_DEVICE}))
        .await;
    assert_eq!(revoked["revoked_device_id"], JOINER_DEVICE);
    assert_eq!(revoked["new_epoch"], 2);
    assert_eq!(revoked["capsules"].as_array().unwrap().len(), 0);
    let after = owner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(after["key_epoch"], 2);
    assert!(after["devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["device_id"] == JOINER_DEVICE && d["status"] == "revoked"));
    let gone = owner
        .post("/v1/sync/capsule", json!({"device_id": JOINER_DEVICE}))
        .await;
    assert_eq!(gone.json()["code"], "CONTROL_DEVICE_NOT_ACTIVE");
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_can_reject_a_live_invite() {
    let owner = Node::new(OWNER_DEVICE).await;
    owner.enable().await;
    owner.ok("/v1/sync/invite", json!({})).await;
    let rejected = owner.post("/v1/sync/reject", json!({})).await;
    assert_eq!(rejected.status, 204);
    assert_eq!(
        owner.call("GET", "/v1/sync/status", None).await.json()["pairing"],
        Value::Null
    );
    owner.ok("/v1/sync/invite", json!({})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn password_change_is_validated_rate_limited_and_effective() {
    let node = Node::new(OWNER_DEVICE).await;
    let new = "yeni-sentetik-parola-1";
    let short = node
        .post(
            "/v1/account/password",
            json!({"current": PASSWORD, "new": "kisa"}),
        )
        .await;
    assert_eq!(
        (short.status, short.json()["code"].clone()),
        (400, json!("ACCOUNT_PASSWORD_SHORT"))
    );
    for _ in 0..5 {
        let reply = node
            .post(
                "/v1/account/password",
                json!({"current": "yanlis-parola-xyz-1", "new": new}),
            )
            .await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!("ACCOUNT_PASSWORD_WRONG"))
        );
        is_content_free(&reply, &["yanlis-parola-xyz-1", new]);
    }
    let limited = node
        .post(
            "/v1/account/password",
            json!({"current": PASSWORD, "new": new}),
        )
        .await;
    assert_eq!(limited.status, 429);
    assert!(limited.header("retry-after").is_some());
    node.world.advance(901);
    // A second browser logged in before the change.
    let other = node
        .world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(other.status, 204);
    let other_jar = other
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned())
        .find(|pair| pair.starts_with("kapi_session="))
        .unwrap();
    let other_status = |jar: String| {
        let world = &node.world;
        async move {
            world
                .send("GET", "/v1/sync/status", &[("Cookie", jar.as_str())], None)
                .await
                .status
        }
    };
    assert_eq!(other_status(other_jar.clone()).await, 200);
    let changed = node
        .post(
            "/v1/account/password",
            json!({"current": PASSWORD, "new": new}),
        )
        .await;
    assert_eq!(changed.status, 204);
    assert_eq!(changed.header("cache-control").as_deref(), Some("no-store"));
    // The caller's session survives, every other one is dropped; login needs the new password.
    assert_eq!(node.call("GET", "/v1/sync/status", None).await.status, 200);
    assert_eq!(other_status(other_jar).await, 401);
    let old = node
        .world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(old.status, 401);
    node.world.advance(901);
    let fresh = node
        .world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": new})),
        )
        .await;
    assert_eq!(fresh.status, 204);
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_rotation_needs_the_password_shows_the_key_once_and_keeps_sync_working() {
    let node = Node::new(OWNER_DEVICE).await;
    let state = &node.world.app.state;
    let first = node.recovery_key().await;
    // Wrong password: nothing changes, fixed code, rate limited like login.
    let wrong = node
        .post(
            "/v1/account/recovery-key",
            json!({"password": "yanlis-parola-xyz-1"}),
        )
        .await;
    assert_eq!(
        (wrong.status, wrong.json()["code"].clone()),
        (400, json!("ACCOUNT_PASSWORD_WRONG"))
    );
    is_content_free(&wrong, &["yanlis-parola-xyz-1"]);
    assert!(state.vault.verified_recovery_key(&first).is_ok());
    // Genesis with the first key, then rotate: the owner seed must follow the new key.
    let status = node
        .ok(
            "/v1/sync/enable",
            json!({"folder": node.folder(), "recovery_key": first}),
        )
        .await;
    assert_eq!(status["owner"], true);
    let live = node.world.live();
    let seed = sync_control::owner_root_from_recovery(&live.db, &state.vault, &first).unwrap();
    let rotated = node
        .post("/v1/account/recovery-key", json!({"password": PASSWORD}))
        .await;
    assert_eq!(rotated.status, 200);
    assert_eq!(rotated.header("cache-control").as_deref(), Some("no-store"));
    let second = rotated.json()["recovery_key"].as_str().unwrap().to_owned();
    assert_ne!(first, second);
    assert!(
        state.vault.verified_recovery_key(&first).is_err(),
        "old key retired"
    );
    let again = sync_control::owner_root_from_recovery(&live.db, &state.vault, &second).unwrap();
    assert_eq!(again.bytes(), seed.bytes());
    assert!(sync_control::owner_root_from_recovery(&live.db, &state.vault, &first).is_err());
    // Sync keeps working: the owner can still invite and the status is unchanged.
    node.ok("/v1/sync/invite", json!({})).await;
    assert_eq!(
        node.call("GET", "/v1/sync/status", None).await.json()["owner"],
        true
    );
    // The old key can no longer start genesis on another vault state either.
    let wrong_use = node
        .post(
            "/v1/sync/enable",
            json!({"folder": node.folder(), "recovery_key": first}),
        )
        .await;
    assert_eq!(
        wrong_use.status, 200,
        "a group exists, so this is only resume"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn status_shows_the_push_target_and_the_routes_set_and_clear_it() {
    let node = Node::new(OWNER_DEVICE).await;
    let off = node
        .call(
            "PUT",
            "/v1/sync/push-target",
            Some(json!({"url": "https://kapi.example.test"})),
        )
        .await;
    assert_eq!(
        (off.status, off.json()["code"].clone()),
        (409, json!("SYNC_OFF")),
        "sync is off"
    );
    node.enable().await;
    let status = node.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["push"], Value::Null, "folder transport by default");
    node.world
        .live()
        .db
        .transaction(|c| {
            kapi_store::sync_state::set_push_target(
                c,
                &kapi_store::sync_state::PushTarget {
                    url: "https://kapi.example.test".into(),
                    server_device_id: JOINER_DEVICE.into(),
                },
            )
        })
        .unwrap();
    let status = node.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["push"]["url"], "https://kapi.example.test");
    assert_eq!(status["push"]["server_device_id"], JOINER_DEVICE);
    assert_eq!(status["push"]["acked_through"], 0);
    // Only the documented path exists (`PUT`/`DELETE` on `push-target`).
    for (method, path) in [("PUT", "/v1/sync/push"), ("POST", "/v1/sync/push-target")] {
        let reply = node
            .call(method, path, Some(json!({"url": "https://x.test"})))
            .await;
        assert!(matches!(reply.status, 404 | 405), "{path}");
    }
}

/// P7: `PUT/DELETE /v1/sync/push-target` set and clear the HTTPS target with the CLI's rules.
#[tokio::test(flavor = "multi_thread")]
async fn push_target_routes_validate_pin_the_server_device_and_clear() {
    let owner = Node::new(OWNER_DEVICE).await;
    let member = Node::new(JOINER_DEVICE).await;
    owner.enable().await;
    let put = |body: Value| owner.call("PUT", "/v1/sync/push-target", Some(body));
    // no server device in the group yet (only the owner itself)
    let none = put(json!({"url": "https://kapi.example.test"})).await;
    assert_eq!(
        (none.status, none.json()["code"].clone()),
        (409, json!("SYNC_PUSH_SERVER"))
    );
    pair_nodes(&owner, &member).await;
    // the paired member joined with the default role (`desktop`), not `server`
    let ambiguous = put(json!({"url": "https://kapi.example.test"})).await;
    assert_eq!(
        (ambiguous.status, ambiguous.json()["code"].clone()),
        (409, json!("SYNC_PUSH_SERVER")),
        "no active role=server member: nothing is guessed"
    );
    // bad addresses: fixed code, the value is never echoed
    for bad in [
        "http://kapi.example.test",
        "https://user:SECRETPW@kapi.example.test",
        "ftp://kapi.example.test",
        "kapi.example.test",
        "https://kapi.example.test/?token=SECRETQ",
    ] {
        let reply = put(json!({"url": bad, "server_device_id": JOINER_DEVICE})).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!("SYNC_PUSH_URL")),
            "{bad}"
        );
        is_content_free(&reply, &["SECRETPW", "SECRETQ", "kapi.example.test"]);
    }
    for (body, code) in [
        (json!({}), "FIELD_MISSING"),
        (json!({"url": 5}), "FIELD_TYPE"),
        (
            json!({"url": "https://kapi.example.test", "x": 1}),
            "FIELD_UNKNOWN",
        ),
        (
            json!({"url": "https://kapi.example.test", "server_device_id": 5}),
            "FIELD_TYPE",
        ),
        (json!({"url": "   "}), "SYNC_INPUT"),
        (
            json!({"url": "https://kapi.example.test", "server_device_id": ""}),
            "SYNC_INPUT",
        ),
    ] {
        let reply = put(body.clone()).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!(code)),
            "{body}"
        );
    }
    // a device id that is not an active member
    let unknown =
        put(json!({"url": "https://kapi.example.test", "server_device_id": "nope"})).await;
    assert_eq!(
        (unknown.status, unknown.json()["code"].clone()),
        (409, json!("SYNC_PUSH_SERVER"))
    );
    let own =
        put(json!({"url": "https://kapi.example.test", "server_device_id": OWNER_DEVICE})).await;
    assert_eq!(own.status, 409, "the device itself is never its own server");
    // nothing was stored by any failure
    let status = owner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["push"], Value::Null);
    // success: pinned device, `status.push` shape, contract-checked by `call`
    let done =
        put(json!({"url": "https://kapi.example.test/vds", "server_device_id": JOINER_DEVICE}))
            .await;
    assert_eq!(done.status, 200, "{}", done.json());
    let pushed = done.json();
    assert_eq!(pushed["url"], "https://kapi.example.test/vds");
    assert_eq!(pushed["server_device_id"], JOINER_DEVICE);
    assert_eq!(pushed["server_status"], "active");
    assert_eq!(pushed["acked_through"], 0);
    let status = owner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["push"], pushed);
    // replaced, not duplicated
    let again =
        put(json!({"url": "https://kapi2.example.test", "server_device_id": JOINER_DEVICE})).await;
    assert_eq!(again.json()["url"], "https://kapi2.example.test");
    // clear: 204, idempotent, folder transport again
    for _ in 0..2 {
        let cleared = owner.call("DELETE", "/v1/sync/push-target", None).await;
        assert_eq!(cleared.status, 204);
    }
    let status = owner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["push"], Value::Null);
    // a read-only token cannot change it
    let tokens = owner.world.tokens();
    let denied = owner
        .world
        .send(
            "PUT",
            "/v1/sync/push-target",
            &[("Authorization", &tokens.read)],
            Some(json!({"url": "https://kapi.example.test"})),
        )
        .await;
    assert_eq!(denied.status, 403);
}

/// The honest six-message pairing through the panel routes.
async fn pair_nodes(owner: &Node, joiner: &Node) {
    let invite = owner.ok("/v1/sync/invite", json!({})).await;
    let started = joiner
        .ok(
            "/v1/sync/join",
            json!({"folder": joiner.folder(), "invite": invite["invite"],
                "fingerprint": invite["owner_fingerprint"], "name": "Dizüstü"}),
        )
        .await;
    let info = owner
        .ok("/v1/sync/request", json!({"request": started["request"]}))
        .await;
    let offer = owner
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": info["pair_id"], "fingerprint": started["sign_fingerprint"]}),
        )
        .await;
    let confirm = joiner
        .ok("/v1/sync/join-confirm", json!({"offer": offer["offer"]}))
        .await;
    let done = owner
        .ok("/v1/sync/finalize", json!({"confirm": confirm["confirm"]}))
        .await;
    joiner
        .ok(
            "/v1/sync/join-finish",
            json!({"complete": done["complete"]}),
        )
        .await;
}

/// Polls the member's status until the background worker has finished its baseline/history
/// (no `leave_options.blocker`), then returns that status. Fails with a clear message on timeout.
async fn wait_for_no_leave_blocker(node: &Node) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let status = node.call("GET", "/v1/sync/status", None).await.json();
        if status["leave_options"]["blocker"].is_null() {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "leave blocker {} did not clear within 30 s after pairing",
            status["leave_options"]["blocker"]
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_the_group_through_the_panel_routes_and_their_fixed_errors() {
    let owner = Node::new(OWNER_DEVICE).await;
    let member = Node::new(JOINER_DEVICE).await;
    owner.enable().await;
    // Before pairing the member vault has no group: fixed `SYNC_OFF`, no `leave` key at all.
    let off = member.post("/v1/sync/leave", json!({})).await;
    assert_eq!(
        (off.status, off.json()["code"].clone()),
        (409, json!("SYNC_OFF"))
    );
    pair_nodes(&owner, &member).await;

    // Status: a member sees what it may choose, the owner sees why it cannot leave.
    // The member's baseline/history upload runs in the background sync worker after pairing;
    // wait (bounded) until it is done instead of assuming it already finished.
    let before = wait_for_no_leave_blocker(&member).await;
    assert_eq!(before["leave"], Value::Null);
    assert_eq!(before["left_group"], false);
    assert_eq!(before["leave_options"]["blocker"], Value::Null);
    assert_eq!(before["leave_options"]["sources"], json!([]));
    assert_eq!(
        before["leave_options"]["targets"][0]["device_id"],
        OWNER_DEVICE
    );
    assert_eq!(before["leave_requests"], json!([]));
    let owner_view = owner.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(owner_view["leave_options"]["blocker"], "LEAVE_OWNER");
    assert!(!owner_view["leave_options"]["sources"]
        .as_array()
        .unwrap()
        .is_empty());
    let refused = owner.post("/v1/sync/leave", json!({})).await;
    assert_eq!(
        (refused.status, refused.json()["code"].clone()),
        (409, json!("LEAVE_OWNER"))
    );

    // Body rules (P.3): an unknown key is 400 FIELD_UNKNOWN, wrong JSON types 400 FIELD_TYPE.
    let unknown_key = member.post("/v1/sync/leave", json!({"nope": 1})).await;
    assert_eq!(
        (unknown_key.status, unknown_key.json()["code"].clone()),
        (400, json!("FIELD_UNKNOWN"))
    );
    for body in [
        json!({"handoff": ["lastfm"]}),
        json!({"handoff": {"lastfm": 7}}),
        json!({"release": "lastfm"}),
        json!({"release": [1]}),
        json!({"force": "yes"}),
    ] {
        let reply = member.post("/v1/sync/leave", body.clone()).await;
        assert_eq!(
            (reply.status, reply.json()["code"].clone()),
            (400, json!("FIELD_TYPE")),
            "{body}"
        );
        is_content_free(&reply, &[]);
    }
    // Planning a source the member does not collect is a request mistake, not a state conflict.
    let wrong = member
        .post(
            "/v1/sync/leave",
            json!({"handoff": {"lastfm": OWNER_DEVICE}}),
        )
        .await;
    assert_eq!(
        (wrong.status, wrong.json()["code"].clone()),
        (400, json!("LEAVE_SOURCE_PLAN"))
    );
    let stranger = member
        .post("/v1/sync/leave-approve", json!({"device_id": OWNER_DEVICE}))
        .await;
    assert_eq!(stranger.json()["code"], "PAIR_NOT_OWNER");
    // Nothing changed so far.
    assert_eq!(
        member.call("GET", "/v1/sync/status", None).await.json()["leave"],
        Value::Null
    );

    // The member leaves: it owns no source, nothing is queued, so the announcement is queued.
    let started = member.ok("/v1/sync/leave", json!({"force": false})).await;
    assert_eq!(started["handed_off"], json!([]));
    assert_eq!(started["leave"]["state"], "announced");
    assert_eq!(started["leave"]["seq"], 1);
    let after = member.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(after["leave"]["state"], "announced");
    assert_eq!(after["leave_options"]["blocker"], "LEAVE_ACTIVE");
    let again = member.post("/v1/sync/leave", json!({})).await;
    assert_eq!(
        (again.status, again.json()["code"].clone()),
        (409, json!("LEAVE_ACTIVE"))
    );
    // `{"force": true}` alone on a running leave stops waiting (here nothing was waiting).
    let forced = member.ok("/v1/sync/leave", json!({"force": true})).await;
    assert_eq!(forced["leave"]["state"], "announced");
    assert_eq!(forced["handed_off"], json!([]));
    // The owner has not heard anything yet (no transport between these two in-process
    // vaults): nothing to approve, fixed codes for the rest.
    let none = owner
        .post(
            "/v1/sync/leave-approve",
            json!({"device_id": JOINER_DEVICE}),
        )
        .await;
    assert_eq!(
        (none.status, none.json()["code"].clone()),
        (409, json!("LEAVE_NOT_REQUESTED"))
    );
    let unknown = owner
        .post(
            "/v1/sync/leave-approve",
            json!({"device_id": "no-such-device"}),
        )
        .await;
    assert_eq!(unknown.json()["code"], "CONTROL_DEVICE_NOT_ACTIVE");
    let myself = owner
        .post("/v1/sync/leave-approve", json!({"device_id": OWNER_DEVICE}))
        .await;
    assert_eq!(myself.json()["code"], "CONTROL_DEVICE_NOT_ACTIVE");
    assert_eq!(
        owner.call("GET", "/v1/sync/status", None).await.json()["leave_requests"],
        json!([])
    );
    // Nothing was completed automatically yet: the log does not exist.
    assert_eq!(
        owner.call("GET", "/v1/sync/status", None).await.json()["leave_auto"],
        Value::Null
    );
}

/// 7.6: "bu bilgisayarı bağla" (B). The joiner needs no folder; `GET /v1/vds` says which VDS the
/// computer is bound to (origin only for `https`, fixed codes, no network).
#[tokio::test(flavor = "multi_thread")]
async fn a_computer_joins_without_a_folder_and_reports_its_vds() {
    let vds = Node::new(OWNER_DEVICE).await;
    let desktop = Node::new(JOINER_DEVICE).await;
    vds.enable().await;
    let before = desktop.call("GET", "/v1/vds", None).await;
    assert_eq!(before.status, 200, "{}", before.json());
    let before = before.json();
    assert_eq!(before["mode"], "local");
    assert_eq!(before["origin"], Value::Null);
    assert_eq!(before["joining"], Value::Null);
    assert_eq!(before["reads_from_vds"], false);
    // K31 full copy: always an object, idle in cache mode
    assert_eq!(before["copy"]["active"], false);
    assert_eq!(before["copy"]["imported_total"], 0);
    assert_eq!(before["copy"]["error"], Value::Null);

    let invite = vds.ok("/v1/sync/invite", json!({})).await;
    // `folder` is optional now; a wrongly typed one is still an input error
    let bad = desktop
        .post(
            "/v1/sync/join",
            json!({"folder": 5, "invite": invite["invite"], "fingerprint": invite["owner_fingerprint"]}),
        )
        .await;
    assert_eq!(bad.status, 400);
    let started = desktop
        .ok(
            "/v1/sync/join",
            json!({"invite": invite["invite"], "fingerprint": invite["owner_fingerprint"],
                "name": "Dizüstü"}),
        )
        .await;
    assert_eq!(started["folder"], Value::Null);
    let status = desktop.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(status["folder"], Value::Null);
    let pairing = desktop.call("GET", "/v1/vds", None).await.json();
    assert_eq!(pairing["mode"], "pairing");
    assert_eq!(pairing["joining"], "requested");

    let info = vds
        .ok("/v1/sync/request", json!({"request": started["request"]}))
        .await;
    let offer = vds
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": info["pair_id"], "fingerprint": started["sign_fingerprint"]}),
        )
        .await;
    let confirm = desktop
        .ok("/v1/sync/join-confirm", json!({"offer": offer["offer"]}))
        .await;
    let done = vds
        .ok("/v1/sync/finalize", json!({"confirm": confirm["confirm"]}))
        .await;
    desktop
        .ok(
            "/v1/sync/join-finish",
            json!({"complete": done["complete"]}),
        )
        .await;
    let joined = desktop.call("GET", "/v1/vds", None).await.json();
    assert_eq!(joined["mode"], "local", "no HTTPS target yet");
    assert_eq!(joined["joining"], Value::Null);

    // the target: the origin drops path and nothing else leaks
    let put = desktop
        .call(
            "PUT",
            "/v1/sync/push-target",
            Some(json!({"url": "https://kapi.example.test:8443/vds", "server_device_id": OWNER_DEVICE})),
        )
        .await;
    assert_eq!(put.status, 200, "{}", put.json());
    let bound = desktop.call("GET", "/v1/vds", None).await;
    let text = String::from_utf8_lossy(&bound.body).into_owned();
    assert!(!text.contains("/vds\""), "the path never leaves: {text}");
    let bound = bound.json();
    assert_eq!(bound["mode"], "vds");
    assert_eq!(bound["origin"], "https://kapi.example.test:8443");
    assert_eq!(bound["server_device_id"], OWNER_DEVICE);
    assert_eq!(bound["server_status"], "active");

    // clearing returns to C
    let cleared = desktop.call("DELETE", "/v1/sync/push-target", None).await;
    assert_eq!(cleared.status, 204);
    assert_eq!(
        desktop.call("GET", "/v1/vds", None).await.json()["mode"],
        "local"
    );

    // not for anonymous callers or a view-bound token
    let anonymous = desktop.world.send("GET", "/v1/vds", &[], None).await;
    assert_eq!(anonymous.status, 401);
    let tokens = desktop.world.tokens();
    for (name, token, status) in [
        ("read, owner view", &tokens.read, 200),
        ("control", &tokens.control, 200),
        ("read, other view", &tokens.private, 403),
    ] {
        let reply = desktop
            .world
            .send("GET", "/v1/vds", &[("Authorization", token)], None)
            .await;
        assert_eq!(reply.status, status, "{name}");
    }
}
