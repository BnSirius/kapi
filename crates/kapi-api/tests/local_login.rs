//! 7.3 passwordless, read-only local login of the desktop app (docs/KARARLAR.md §10.7).
//! Synthetic only: temp vault, manual clock, in-process requests.
mod common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use common::*;
use http_body_util::BodyExt;
use kapi_sync_io::PushGate;
use serde_json::{json, Value};

const LOCAL: &str = "/v1/app/local-login";

/// Unlocks and starts the identity file (what `startup` does in production).
async fn unlocked(world: &World) {
    world.app.state.identity.start();
    world.unlock().await;
}

fn credential(world: &World) -> String {
    format!(
        "Bearer {}",
        world
            .app
            .state
            .identity
            .control_credential()
            .expect("identity started on unlock")
    )
}

async fn mint(world: &World) -> String {
    let bearer = credential(world);
    let reply = world
        .send("POST", LOCAL, &[("authorization", &bearer)], None)
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    let body = reply.json();
    assert_eq!(body["expires_in"], 30);
    assert_eq!(body.as_object().unwrap().len(), 2);
    let code = body["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 43);
    code
}

async fn redeem(world: &World, code: &str) -> Reply {
    world
        .send(
            "GET",
            &format!("/app/local-login?code={code}&step=2"),
            &[],
            None,
        )
        .await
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

/// Mints and redeems a code; returns the `Cookie` header value of the local session.
async fn local_session(world: &World) -> String {
    let code = mint(world).await;
    let reply = redeem(world, &code).await;
    assert_eq!(reply.status, 303);
    format!(
        "{}; {}",
        cookie_pair(&reply, "kapi_app").unwrap(),
        cookie_pair(&reply, "kapi_app_csrf").unwrap()
    )
}

/// A request from an arbitrary TCP peer.
async fn from_peer(
    world: &World,
    peer: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> u16 {
    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765")
        .header(header::CONTENT_LENGTH, 0);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some(peer.parse().unwrap()),
        )
        .await
        .expect("connection aborted");
    let status = response.status().as_u16();
    let _ = response.into_body().collect().await;
    status
}

#[tokio::test(flavor = "multi_thread")]
async fn code_becomes_a_read_only_session_that_reads_the_app_endpoints() {
    let world = World::new();
    unlocked(&world).await;
    world.seed();
    let code = mint(&world).await;
    let reply = redeem(&world, &code).await;
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("location").as_deref(), Some("/app/"));
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        reply.header("referrer-policy").as_deref(),
        Some("no-referrer")
    );
    let raw: Vec<String> = reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let session = raw.iter().find(|c| c.starts_with("kapi_app=")).unwrap();
    assert!(session.contains("HttpOnly") && session.contains("SameSite=Strict"));
    assert!(!session.contains("Secure") && session.contains("Path=/"));
    assert!(!session.contains(&code), "the code is not the cookie");
    assert!(reply.body.is_empty());
    let cookie = format!(
        "{}; {}",
        cookie_pair(&reply, "kapi_app").unwrap(),
        cookie_pair(&reply, "kapi_app_csrf").unwrap()
    );
    let headers = [("Cookie", cookie.as_str())];
    for path in [
        "/v1/now",
        "/v1/summary?year=2026&month=11",
        "/v1/stats/summary?period=month&date=2026-11-15",
        "/app/",
    ] {
        let reply = world.send("GET", path, &headers, None).await;
        assert_ne!(reply.status, 401, "{path}");
        assert_ne!(reply.status, 403, "{path}");
    }
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    // the owner's default view: the seeded owner-visible listening shows up
    let now = world.send("GET", "/v1/now", &headers, None).await.json();
    assert!(now.to_string().contains("Bakır Rüzgâr"), "{now}");
    let session = world
        .send("GET", "/v1/app/session", &headers, None)
        .await
        .json();
    assert_eq!(
        session,
        json!({"authenticated": true, "kind": "local", "locked": false, "read_only": true})
    );
    // the session can end itself (CSRF applies to the non-GET)
    let csrf = cookie_pair(&reply, "kapi_app_csrf").unwrap();
    let csrf = csrf.split_once('=').unwrap().1;
    let out = world
        .send(
            "POST",
            "/v1/app/logout",
            &[("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf)],
            None,
        )
        .await;
    assert_eq!(out.status, 204);
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_works_once_and_bad_codes_look_the_same() {
    let world = World::new();
    unlocked(&world).await;
    let code = mint(&world).await;
    let first = redeem(&world, &code).await;
    assert_eq!(first.status, 303);
    assert_eq!(first.header("location").as_deref(), Some("/app/"));
    let used = redeem(&world, &code).await;
    let unknown = redeem(&world, &"A".repeat(43)).await;
    let missing = world.send("GET", "/app/local-login", &[], None).await;
    let junk = redeem(&world, "x").await;
    let expired_code = mint(&world).await;
    world.advance(31);
    let expired = redeem(&world, &expired_code).await;
    for (what, reply) in [
        ("used", used),
        ("unknown", unknown),
        ("missing", missing),
        ("malformed", junk),
        ("expired", expired),
    ] {
        assert_eq!(reply.status, 303, "{what}");
        assert_eq!(
            reply.header("location").as_deref(),
            Some("/app/giris"),
            "{what}"
        );
        assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
        assert!(cookie_pair(&reply, "kapi_app").is_none(), "{what}");
        assert!(reply.body.is_empty(), "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn code_is_valid_for_thirty_seconds() {
    let world = World::new();
    unlocked(&world).await;
    let code = mint(&world).await;
    world.advance(29);
    assert_eq!(
        redeem(&world, &code).await.header("location").as_deref(),
        Some("/app/")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_eight_codes_are_outstanding() {
    let world = World::new();
    unlocked(&world).await;
    let mut codes = Vec::new();
    for _ in 0..8 {
        codes.push(mint(&world).await);
        world.advance(1);
    }
    let ninth = mint(&world).await;
    // the oldest was evicted; the rest and the newest still work
    assert_eq!(
        redeem(&world, &codes[0])
            .await
            .header("location")
            .as_deref(),
        Some("/app/giris")
    );
    for code in codes[1..].iter().chain([&ninth]) {
        assert_eq!(
            redeem(&world, code).await.header("location").as_deref(),
            Some("/app/")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_local_control_credential_may_mint() {
    let world = World::new();
    unlocked(&world).await;
    let tokens = world.tokens();
    let panel = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(panel.status, 204);
    let panel_cookie = format!(
        "{}; {}",
        cookie_pair(&panel, "kapi_session").unwrap(),
        cookie_pair(&panel, "kapi_csrf").unwrap()
    );
    let panel_csrf = cookie_pair(&panel, "kapi_csrf").unwrap();
    let local = credential(&world);
    let local_session = local_session(&world).await;
    let wrong = format!("Bearer kapi_local_{}", "x".repeat(43));
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("no credentials", vec![]),
        ("wrong credential", vec![("authorization", wrong.as_str())]),
        ("read token", vec![("authorization", tokens.read.as_str())]),
        (
            "admin token",
            vec![("authorization", tokens.admin.as_str())],
        ),
        (
            "control token",
            vec![("authorization", tokens.control.as_str())],
        ),
        (
            "panel cookie",
            vec![
                ("Cookie", panel_cookie.as_str()),
                ("X-Kapi-CSRF", panel_csrf.split_once('=').unwrap().1),
            ],
        ),
        (
            "local session cookie",
            vec![("Cookie", local_session.as_str())],
        ),
        ("basic scheme", vec![("authorization", "Basic abc")]),
        (
            "credential without scheme",
            vec![("authorization", local.strip_prefix("Bearer ").unwrap())],
        ),
    ];
    for (what, headers) in cases {
        let reply = world.send("POST", LOCAL, &headers, None).await;
        assert!(
            matches!(reply.status, 401 | 403),
            "{what}: {}",
            reply.status
        );
        assert!(
            !String::from_utf8_lossy(&reply.body).contains("\"code\":\"")
                || reply.json()["code"].is_string()
        );
    }
    // the right credential, with an empty JSON object as the body, is fine
    let reply = world
        .send(
            "POST",
            LOCAL,
            &[("authorization", local.as_str())],
            Some(json!({})),
        )
        .await;
    assert_eq!(reply.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_body_fields_and_foreign_origins_are_refused() {
    let world = World::new();
    unlocked(&world).await;
    let bearer = credential(&world);
    let auth = [("authorization", bearer.as_str())];
    let reply = world
        .send("POST", LOCAL, &auth, Some(json!({"extra": 1})))
        .await;
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (400, Some("FIELD_UNKNOWN"))
    );
    let reply = world.send("POST", LOCAL, &auth, Some(json!([1]))).await;
    assert_eq!(reply.status, 400);
    let foreign = [
        ("authorization", bearer.as_str()),
        ("origin", "http://evil.invalid"),
    ];
    assert_eq!(world.send("POST", LOCAL, &foreign, None).await.status, 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_direct_loopback_hop_with_a_loopback_host_may_use_it() {
    let world = World::new();
    unlocked(&world).await;
    let bearer = credential(&world);
    let auth = [("authorization", bearer.as_str())];
    // Host header outside the allow-list
    let reply = world
        .send(
            "POST",
            LOCAL,
            &[("authorization", bearer.as_str()), ("host", "evil.invalid")],
            None,
        )
        .await;
    assert_eq!(reply.status, 400);
    let reply = world
        .send(
            "GET",
            "/app/local-login?code=x",
            &[("host", "evil.invalid")],
            None,
        )
        .await;
    assert_eq!(reply.status, 400);
    // a remote TCP peer
    assert_eq!(
        from_peer(&world, "192.0.2.7", "POST", LOCAL, &auth).await,
        403
    );
    assert_eq!(
        from_peer(&world, "192.0.2.7", "GET", "/app/local-login?code=x", &[]).await,
        403
    );
    // a loopback proxy that forwards a remote client is not "this machine"
    let forwarded = [
        ("authorization", bearer.as_str()),
        ("x-forwarded-for", "203.0.113.9"),
    ];
    assert_eq!(
        from_peer(&world, "127.0.0.1", "POST", LOCAL, &forwarded).await,
        403
    );
    assert_eq!(
        from_peer(&world, "127.0.0.1", "POST", LOCAL, &auth).await,
        200
    );
    assert_eq!(from_peer(&world, "::1", "POST", LOCAL, &auth).await, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_role_has_no_local_login() {
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.sync_receiver = Some(PushGate::default());
        })),
        ..Options::default()
    });
    unlocked(&world).await;
    let bearer = credential(&world);
    let reply = world
        .send("POST", LOCAL, &[("authorization", bearer.as_str())], None)
        .await;
    assert_eq!(reply.status, 403);
    let reply = redeem(&world, &"A".repeat(43)).await;
    assert_eq!(reply.status, 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_vault_refuses_and_a_lock_voids_codes_and_sessions() {
    let world = World::new();
    // never unlocked: no identity, locked
    let reply = world
        .send(
            "POST",
            LOCAL,
            &[("authorization", "Bearer kapi_local_x")],
            None,
        )
        .await;
    assert_eq!(reply.status, 503);
    unlocked(&world).await;
    let bearer = credential(&world);
    let code = mint(&world).await;
    let cookie = local_session(&world).await;
    let headers = [("Cookie", cookie.as_str())];
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    let lock = world
        .send(
            "POST",
            "/v1/lock",
            &[("authorization", bearer.as_str())],
            None,
        )
        .await;
    assert_eq!(lock.status, 204);
    let reply = world
        .send("POST", LOCAL, &[("authorization", bearer.as_str())], None)
        .await;
    assert_eq!(reply.status, 503);
    assert_eq!(
        redeem(&world, &code).await.header("location").as_deref(),
        Some("/app/giris")
    );
    unlocked(&world).await;
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        401
    );
    assert_eq!(
        redeem(&world, &code).await.header("location").as_deref(),
        Some("/app/giris")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn management_endpoints_need_the_password() {
    let world = World::new();
    unlocked(&world).await;
    world.seed();
    let cookie = local_session(&world).await;
    let csrf = cookie.split("kapi_app_csrf=").nth(1).unwrap().to_owned();
    let table: &[(&str, &str, Option<Value>)] = &[
        ("GET", "/v1/export", None),
        ("GET", "/v1/tokens", None),
        (
            "POST",
            "/v1/tokens",
            Some(json!({"name": "x", "scopes": ["read"], "view": "owner"})),
        ),
        ("DELETE", "/v1/tokens/abc", None),
        // K37: deleting the downloaded copy is destructive, so the passwordless session may not
        ("DELETE", "/v1/vds/copy", None),
        ("GET", "/v1/sources", None),
        ("PUT", "/v1/sources/lastfm", Some(json!({}))),
        ("DELETE", "/v1/sources/lastfm/data", None),
        ("GET", "/v1/settings", None),
        ("PUT", "/v1/settings", Some(json!({"timezone": "UTC"}))),
        ("GET", "/v1/views", None),
        ("POST", "/v1/views", Some(json!({"name": "x"}))),
        ("GET", "/v1/rules", None),
        ("GET", "/v1/status", None),
        ("GET", "/v1/stream", None),
        ("GET", "/v1/timeline", None),
        ("GET", "/v1/usage", None),
        ("POST", "/v1/pause", Some(json!({"minutes": 5}))),
        ("POST", "/v1/lock", None),
        ("GET", "/v1/device", None),
        ("GET", "/v1/sync/status", None),
        ("POST", "/v1/sync/run", None),
        (
            "POST",
            "/v1/account/password",
            Some(json!({"current": "a-synthetic-password", "new": "b-synthetic-password"})),
        ),
        (
            "POST",
            "/v1/account/recovery-key",
            Some(json!({"password": "a-synthetic-password"})),
        ),
        ("GET", "/v1/panel/overview", None),
    ];
    for (method, path, body) in table {
        let reply = world
            .send(
                method,
                path,
                &[("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf.as_str())],
                body.clone(),
            )
            .await;
        // routes that do not exist for the method are 404/405 and never open anything
        if matches!(reply.status, 404 | 405) {
            continue;
        }
        assert_eq!(reply.status, 403, "{method} {path}");
        assert_eq!(
            reply.json()["code"].as_str(),
            Some("PASSWORD_REQUIRED"),
            "{method} {path}"
        );
    }
    // the panel does not take the session either: its own state stays "not logged in"
    let panel = world
        .send(
            "GET",
            "/v1/panel/session",
            &[("Cookie", cookie.as_str())],
            None,
        )
        .await;
    assert_eq!(panel.json()["authenticated"], false);
}

/// 7.2 (K29): the watch list is the one write a local session has (owner data, no password).
#[tokio::test(flavor = "multi_thread")]
async fn the_local_session_may_change_only_the_watch_list() {
    let world = World::new();
    unlocked(&world).await;
    let cookie = local_session(&world).await;
    let csrf = cookie.split("kapi_app_csrf=").nth(1).unwrap().to_owned();
    let write = [("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf.as_str())];
    let read = [("Cookie", cookie.as_str())];
    let path = "/v1/discover/follows/show/700";
    // CSRF applies, like every non-GET of an app session
    assert_eq!(world.send("PUT", path, &read, None).await.status, 403);
    assert_eq!(
        world
            .send(
                "PUT",
                path,
                &[("Cookie", cookie.as_str()), ("X-Kapi-CSRF", "wrong")],
                None
            )
            .await
            .status,
        403
    );
    let put = world.send("PUT", path, &write, None).await;
    assert_eq!(put.status, 200);
    assert_eq!(
        put.json(),
        json!({"kind": "show", "tmdb_id": 700, "followed": true})
    );
    let list = world.send("GET", "/v1/discover/follows", &read, None).await;
    assert_eq!(list.status, 200);
    assert_eq!(list.json()["items"][0]["tmdb_id"], 700);
    assert_eq!(world.send("DELETE", path, &write, None).await.status, 200);
    let list = world.send("GET", "/v1/discover/follows", &read, None).await;
    assert_eq!(list.json()["items"], json!([]));
    // nothing next to it opens: other discover paths, other methods, other write routes
    for (method, other) in [
        ("PUT", "/v1/discover/calendar"),
        ("POST", "/v1/discover/follows/show/700"),
        ("PUT", "/v1/discover/follows/show"),
        ("PUT", "/v1/settings"),
    ] {
        let reply = world
            .send(method, other, &write, Some(json!({"timezone": "UTC"})))
            .await;
        assert!(
            (403..=405).contains(&reply.status),
            "{method} {other}: {}",
            reply.status
        );
        if reply.status == 403 {
            assert_eq!(
                reply.json()["code"],
                "PASSWORD_REQUIRED",
                "{method} {other}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_change_ends_local_sessions() {
    let world = World::new();
    unlocked(&world).await;
    let cookie = local_session(&world).await;
    let headers = [("Cookie", cookie.as_str())];
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    let panel = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    let csrf = cookie_pair(&panel, "kapi_csrf").unwrap();
    let panel_cookie = format!("{}; {csrf}", cookie_pair(&panel, "kapi_session").unwrap());
    let reply = world
        .send(
            "POST",
            "/v1/account/password",
            &[
                ("Cookie", panel_cookie.as_str()),
                ("X-Kapi-CSRF", csrf.split_once('=').unwrap().1),
            ],
            Some(json!({"current": PASSWORD, "new": "another-synthetic-password"})),
        )
        .await;
    assert_eq!(reply.status, 204, "{:?}", reply.json());
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn minting_is_rate_limited() {
    let world = World::new();
    unlocked(&world).await;
    let bearer = credential(&world);
    let mut last = 200;
    for _ in 0..60 {
        last = world
            .send("POST", LOCAL, &[("authorization", bearer.as_str())], None)
            .await
            .status;
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429);
}

/// The window opens `?code=` from `tauri://localhost` (cross-site): step 1 must set no cookie and
/// not spend the code, only refresh to step 2 on the same origin.
#[tokio::test]
async fn first_step_is_a_cookieless_refresh_page_and_keeps_the_code() {
    let world = World::new();
    unlocked(&world).await;
    let code = mint(&world).await;
    let first = world
        .send("GET", &format!("/app/local-login?code={code}"), &[], None)
        .await;
    assert_eq!(first.status, 200);
    assert!(first.headers.get_all("set-cookie").iter().next().is_none());
    assert_eq!(first.header("cache-control").as_deref(), Some("no-store"));
    let body = String::from_utf8(first.body.to_vec()).unwrap();
    assert!(
        body.contains(&format!("url=/app/local-login?code={code}&amp;step=2")),
        "{body}"
    );
    // Not spent: step 2 still works, once.
    assert_eq!(redeem(&world, &code).await.status, 303);
    let again = redeem(&world, &code).await;
    assert_eq!(again.header("location").as_deref(), Some("/app/giris"));
    // A malformed code never gets the page.
    let junk = world
        .send("GET", "/app/local-login?code=x", &[], None)
        .await;
    assert_eq!(junk.status, 303);
}

/// 7.5c: the local session reads the update status and presses "Şimdi denetle", nothing more.
#[tokio::test(flavor = "multi_thread")]
async fn the_local_session_may_read_the_update_status_and_check_but_not_switch_it() {
    use std::sync::Arc;
    struct Host;
    impl kapi_api::update_routes::UpdateHost for Host {
        fn status(&self) -> Value {
            json!({"enabled": true, "update_available": false})
        }
        fn set_enabled(&self, _: bool) -> Option<Value> {
            panic!("the local session must not reach the switch")
        }
        fn check_now(&self) -> kapi_api::update_routes::CheckNow {
            kapi_api::update_routes::CheckNow::Done(json!({"enabled": true, "checked": true}))
        }
    }
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.update = Some(Arc::new(Host));
        })),
        ..Options::default()
    });
    unlocked(&world).await;
    let cookie = local_session(&world).await;
    let csrf = cookie.split("kapi_app_csrf=").nth(1).unwrap().to_owned();
    let write = [("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf.as_str())];
    let read = [("Cookie", cookie.as_str())];
    let got = world.send("GET", "/v1/update", &read, None).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["update_available"], false);
    // CSRF applies to the POST
    assert_eq!(
        world
            .send("POST", "/v1/update/check", &read, None)
            .await
            .status,
        403
    );
    let checked = world.send("POST", "/v1/update/check", &write, None).await;
    assert_eq!(checked.status, 200);
    assert_eq!(checked.json()["checked"], true);
    let switch = world
        .send("PUT", "/v1/update", &write, Some(json!({"enabled": false})))
        .await;
    assert_eq!(switch.status, 403);
    assert_eq!(switch.json()["code"], "PASSWORD_REQUIRED");
}
