//! 7.5a `GET|PUT /v1/update`: owner-only, never reaches the network (the host is a fake), `404`
//! when the core has no update service, strict body.
use crate::common;
use common::{Options, World};
use kapi_api::update_routes::{CheckNow, UpdateHost};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct FakeHost {
    enabled: Mutex<bool>,
    fail: bool,
    /// Counts `check_now`; the second and later calls answer `TooSoon`.
    checks: Mutex<u32>,
}

impl FakeHost {
    fn status(&self) -> Value {
        json!({
            "enabled": *self.enabled.lock().unwrap(),
            "current": "0.1.0",
            "checked_at": 1_800_000_000,
            "latest": "0.2.0",
            "update_available": true,
            "security": true,
            "released": "2026-12-01",
            "notes_url": "https://github.com/BnSirius/kapi/releases/tag/v0.2.0",
            "package": "aur",
            "hint": {"command": "yay -Syu kapi-bin", "apply_supported": false},
            "error": null,
        })
    }
}

impl UpdateHost for FakeHost {
    fn status(&self) -> Value {
        FakeHost::status(self)
    }

    fn set_enabled(&self, enabled: bool) -> Option<Value> {
        if self.fail {
            return None;
        }
        *self.enabled.lock().unwrap() = enabled;
        Some(FakeHost::status(self))
    }

    fn check_now(&self) -> CheckNow {
        if !*self.enabled.lock().unwrap() {
            return CheckNow::Disabled;
        }
        let mut count = self.checks.lock().unwrap();
        *count += 1;
        if *count > 1 {
            return CheckNow::TooSoon { retry_after_s: 42 };
        }
        CheckNow::Done(FakeHost::status(self))
    }
}

fn world(host: Option<Arc<FakeHost>>) -> World {
    World::with(Options {
        configure: Some(Box::new(move |config| {
            config.update = host.map(|h| h as Arc<dyn UpdateHost>);
        })),
        ..Options::default()
    })
}

fn host(fail: bool) -> Arc<FakeHost> {
    Arc::new(FakeHost {
        enabled: Mutex::new(true),
        fail,
        checks: Mutex::new(0),
    })
}

#[tokio::test]
async fn the_owner_reads_the_cached_status_and_the_answer_matches_the_contract() {
    let world = world(Some(host(false)));
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("Authorization", tokens.admin.as_str())];
    let reply = world.send("GET", "/v1/update", &auth, None).await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["latest"], "0.2.0");
    assert_eq!(body["security"], true);
    assert_eq!(body["hint"]["command"], "yay -Syu kapi-bin");
    common::contract::Contract::load().check("GET", "/v1/update", &reply);
}

#[tokio::test]
async fn the_setting_is_switched_by_put_with_a_strict_body() {
    let world = world(Some(host(false)));
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("Authorization", tokens.admin.as_str())];
    let off = world
        .send("PUT", "/v1/update", &auth, Some(json!({"enabled": false})))
        .await;
    assert_eq!(off.status, 200);
    assert_eq!(off.json()["enabled"], false);
    common::contract::Contract::load().check("PUT", "/v1/update", &off);
    let reread = world.send("GET", "/v1/update", &auth, None).await;
    assert_eq!(reread.json()["enabled"], false);
    for (body, code) in [
        (json!({}), "FIELD_MISSING"),
        (json!({"enabled": "no"}), "FIELD_TYPE"),
        (json!({"enabled": true, "extra": 1}), "FIELD_UNKNOWN"),
    ] {
        let reply = world.send("PUT", "/v1/update", &auth, Some(body)).await;
        assert_eq!(reply.status, 400);
        assert_eq!(reply.json()["code"], code);
    }
    // the body bound is the contract's 256 bytes
    let big = json!({"enabled": true, "pad": "x".repeat(400)});
    assert_eq!(
        world
            .send("PUT", "/v1/update", &auth, Some(big))
            .await
            .status,
        413
    );
}

#[tokio::test]
async fn a_failed_save_is_an_internal_error() {
    let world = world(Some(host(true)));
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("Authorization", tokens.admin.as_str())];
    let reply = world
        .send("PUT", "/v1/update", &auth, Some(json!({"enabled": false})))
        .await;
    assert_eq!(reply.status, 500);
}

#[tokio::test]
async fn only_the_owner_with_an_admin_token_may_ask_and_control_may_read() {
    let world = world(Some(host(false)));
    world.unlock().await;
    let tokens = world.tokens();
    for method in ["GET", "PUT"] {
        let body = (method == "PUT").then(|| json!({"enabled": true}));
        let none = world.send(method, "/v1/update", &[], body.clone()).await;
        assert_eq!(none.status, 401, "{method} without credentials");
        for (name, token) in [("read", &tokens.read), ("control", &tokens.control)] {
            let reply = world
                .send(
                    method,
                    "/v1/update",
                    &[("Authorization", token)],
                    body.clone(),
                )
                .await;
            // 7.5b: the tray's control scope may read the cached status, never change it.
            let expected = if method == "GET" && name == "control" {
                200
            } else {
                403
            };
            assert_eq!(reply.status, expected, "{method} with a {name} token");
        }
        // an admin token bound to a restricted view is not the owner
        let live = world.live();
        let restricted = world
            .app
            .state
            .tokens(&live)
            .create_token(
                &format!("restricted-admin-{method}"),
                &["admin"],
                &tokens.private_view,
            )
            .unwrap();
        let bearer = format!("Bearer {restricted}");
        let reply = world
            .send(method, "/v1/update", &[("Authorization", &bearer)], body)
            .await;
        assert_eq!(reply.status, 403, "{method} with a non-owner view");
    }
}

#[tokio::test]
async fn without_an_update_service_both_routes_are_404_and_locked_cores_answer_503() {
    let world = world(None);
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("Authorization", tokens.admin.as_str())];
    assert_eq!(
        world.send("GET", "/v1/update", &auth, None).await.status,
        404
    );
    assert_eq!(
        world
            .send("PUT", "/v1/update", &auth, Some(json!({"enabled": true})))
            .await
            .status,
        404
    );
    let locked = self::world(Some(host(false)));
    assert_eq!(
        locked
            .send("GET", "/v1/update", &[("Authorization", "Bearer x")], None)
            .await
            .status,
        503
    );
}

#[tokio::test]
async fn the_manual_check_answers_like_get_and_is_limited_and_refused_when_off() {
    let world = world(Some(host(false)));
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("Authorization", tokens.admin.as_str())];
    let first = world.send("POST", "/v1/update/check", &auth, None).await;
    assert_eq!(first.status, 200);
    assert_eq!(first.json()["latest"], "0.2.0");
    common::contract::Contract::load().check("POST", "/v1/update/check", &first);
    let again = world.send("POST", "/v1/update/check", &auth, None).await;
    assert_eq!(again.status, 429);
    assert_eq!(again.header("retry-after").as_deref(), Some("42"));
    assert_eq!(again.json()["code"], "RATE_LIMITED");
    let off = world
        .send("PUT", "/v1/update", &auth, Some(json!({"enabled": false})))
        .await;
    assert_eq!(off.status, 200);
    let refused = world.send("POST", "/v1/update/check", &auth, None).await;
    assert_eq!(refused.status, 409);
    assert_eq!(refused.json()["code"], "UPDATE_DISABLED");
    common::contract::Contract::load().check("POST", "/v1/update/check", &refused);
}

#[tokio::test]
async fn the_manual_check_is_for_the_owner_admin_or_the_tray_control_token_only() {
    let world = world(Some(host(false)));
    world.unlock().await;
    let tokens = world.tokens();
    let none = world.send("POST", "/v1/update/check", &[], None).await;
    assert_eq!(none.status, 401);
    let read = world
        .send(
            "POST",
            "/v1/update/check",
            &[("Authorization", tokens.read.as_str())],
            None,
        )
        .await;
    assert_eq!(read.status, 403);
    let live = world.live();
    let restricted = world
        .app
        .state
        .tokens(&live)
        .create_token("restricted-admin-check", &["admin"], &tokens.private_view)
        .unwrap();
    let bearer = format!("Bearer {restricted}");
    let other_view = world
        .send(
            "POST",
            "/v1/update/check",
            &[("Authorization", &bearer)],
            None,
        )
        .await;
    assert_eq!(other_view.status, 403);
    // the tray's control scope may press it (no data changes, only the outbound check)
    let control = world
        .send(
            "POST",
            "/v1/update/check",
            &[("Authorization", tokens.control.as_str())],
            None,
        )
        .await;
    assert_eq!(control.status, 200);
}

#[tokio::test]
async fn without_an_update_service_the_manual_check_is_404() {
    let world = world(None);
    world.unlock().await;
    let tokens = world.tokens();
    let reply = world
        .send(
            "POST",
            "/v1/update/check",
            &[("Authorization", tokens.admin.as_str())],
            None,
        )
        .await;
    assert_eq!(reply.status, 404);
}
