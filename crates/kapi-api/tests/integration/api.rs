//! HTTP behaviour against the API contract (docs/API-SOZLESMESI.md), in-process, synthetic data.
use crate::common;
use common::*;
use kapi_api::identity::{local_control_credential, proof};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

fn assert_secure_headers(reply: &Reply) {
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        reply.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        reply.header("referrer-policy").as_deref(),
        Some("no-referrer")
    );
}

async fn unlocked() -> (World, Tokens) {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    (world, tokens)
}

#[tokio::test(flavor = "multi_thread")]
async fn restricted_admin_cannot_manage_tokens_views_rules_or_sources() {
    let (world, tokens) = unlocked().await;
    let token = world
        .app
        .state
        .tokens(&world.live())
        .create_token("restricted-admin", &["admin"], &tokens.private_view)
        .unwrap();
    let auth = format!("Bearer {token}");
    let view_path = format!("/v1/views/{}", tokens.private_view);
    for (method, path, body) in [
        (
            "POST",
            "/v1/tokens",
            json!({"name": "owner-admin", "scopes": ["admin"], "view": "owner"}),
        ),
        (
            "PUT",
            view_path.as_str(),
            json!({"name": "Yeni görünüm", "event_types": ["listen"], "now_slots": [], "usage_kinds": []}),
        ),
        (
            "POST",
            "/v1/rules",
            json!({"field": "title", "value": "Örnek"}),
        ),
        ("PUT", "/v1/sources/lastfm", json!({"enabled": false})),
    ] {
        let reply = world
            .send(method, path, &[("Authorization", &auth)], Some(body))
            .await;
        assert_eq!(reply.status, 403, "{method} {path}");
    }
}

#[tokio::test]
async fn owner_unlock_socket_requires_a_private_non_symlink_parent() {
    use kapi_api::unlock_socket::{socket_path, UnlockSocket};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{symlink, PermissionsExt};

    let world = World::new();
    fs::set_permissions(world.data.path(), Permissions::from_mode(0o755)).unwrap();
    assert!(UnlockSocket::start(world.app.state.clone()).is_none());
    assert!(!socket_path(world.data.path()).exists());

    fs::set_permissions(world.data.path(), Permissions::from_mode(0o700)).unwrap();
    let socket = UnlockSocket::start(world.app.state.clone()).expect("private parent");
    assert_eq!(
        fs::metadata(socket.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    socket.close();

    let alias = world.runtime.path().join("alias");
    symlink(world.data.path(), &alias).unwrap();
    let alias_world = World::with(Options {
        configure: Some(Box::new(move |cfg| cfg.data_dir = alias)),
        ..Options::default()
    });
    assert!(UnlockSocket::start(alias_world.app.state.clone()).is_none());
    assert!(!socket_path(world.data.path()).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn locked_vault_is_503_before_auth_validation_and_routing() {
    let world = World::new();
    let bad = [(
        "Authorization",
        "Bearer kapi_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )];
    for (method, path) in [
        ("GET", "/v1/now"),
        ("GET", "/v1/timeline?limit=invalid"),
        ("GET", "/v1/tokens"),
        ("POST", "/v1/lock"),
        ("GET", "/openapi.json"),
        ("GET", "/no/such/route"),
        ("GET", "/v1/media/events/x"),
    ] {
        let reply = world.send(method, path, &bad, None).await;
        assert_eq!(
            (reply.status, reply.json()),
            (503, json!({"detail": "kapi kilitli", "code": "LOCKED"})),
            "{path}"
        );
        assert_secure_headers(&reply);
    }
    for path in ["/public/now", "/public/timeline", "/public/usage"] {
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            404,
            "{path}"
        );
    }
    let health = world.send("GET", "/health", &[], None).await;
    // V5: anonymous liveness only; the lock state is on the panel session probe
    assert_eq!(health.json(), json!({"status": "ok"}));
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[], None)
            .await
            .json()["locked"],
        true
    );
    // panel statics and session probes stay available
    assert_eq!(world.send("GET", "/panel", &[], None).await.status, 200);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[], None)
            .await
            .json(),
        json!({"authenticated": false, "locked": true, "instance_role": "desktop"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn timeline_rejects_unknown_query_parameters() {
    let (world, tokens) = unlocked().await;
    let read = [("Authorization", tokens.read.as_str())];
    let invalid = world
        .send("GET", "/v1/timeline?tyep=listen", &read, None)
        .await;
    assert_eq!(invalid.status, 400);
    assert_eq!(invalid.json()["code"], "QUERY_INVALID");

    let valid = world
        .send(
            "GET",
            "/v1/timeline?start=2026-11-15T00:00:00Z&end=2026-11-16T00:00:00Z&type=listen&limit=1",
            &read,
            None,
        )
        .await;
    assert_eq!(valid.status, 200);
    assert_eq!(valid.json()["items"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_and_credentials() {
    let (world, t) = unlocked().await;
    let get = |auth: Option<&str>, path: &'static str| {
        let world = &world;
        let auth = auth.map(str::to_owned);
        async move {
            let headers: Vec<(&str, &str)> =
                auth.iter().map(|a| ("Authorization", a.as_str())).collect();
            world.send("GET", path, &headers, None).await
        }
    };
    let none = get(None, "/v1/now").await;
    assert_eq!(
        (none.status, none.json()),
        (
            401,
            json!({"detail": "yetkisiz erişim", "code": "UNAUTHORIZED"})
        )
    );
    assert_eq!(none.header("www-authenticate").as_deref(), Some("Bearer"));
    for path in [
        "/v1/now",
        "/v1/timeline",
        "/v1/usage",
        "/v1/panel/overview",
        "/v1/productivity",
    ] {
        assert_eq!(get(Some(&t.read), path).await.status, 200, "read {path}");
        assert_eq!(get(Some(&t.admin), path).await.status, 200, "admin {path}");
        assert_eq!(
            get(Some(&t.control), path).await.status,
            403,
            "control {path}"
        );
    }
    // `control` may read /v1/status but not /v1/stream; `read` may read both
    assert_eq!(get(Some(&t.control), "/v1/status").await.status, 200);
    assert_eq!(get(Some(&t.read), "/v1/status").await.status, 200);
    for path in [
        "/v1/tokens",
        "/v1/views",
        "/v1/rules",
        "/v1/sources",
        "/v1/device",
    ] {
        assert_eq!(get(Some(&t.read), path).await.status, 403, "read {path}");
        assert_eq!(
            get(Some(&t.control), path).await.status,
            403,
            "control {path}"
        );
        assert_eq!(get(Some(&t.admin), path).await.status, 200, "admin {path}");
    }
    // malformed bearer shapes are all 401
    for bad in [
        "Bearer",
        "Bearer a b",
        "bearer",
        "Basic abc",
        "Bearer kapi_short",
        "",
    ] {
        assert_eq!(get(Some(bad), "/v1/now").await.status, 401, "{bad:?}");
    }
    // the scheme name is case-insensitive
    let lower = t.read.replacen("Bearer", "bEaReR", 1);
    assert_eq!(get(Some(&lower), "/v1/now").await.status, 200);
    // duplicate Authorization headers are rejected outright
    let doubled = [
        ("Authorization", t.read.as_str()),
        ("Authorization", t.read.as_str()),
    ];
    assert_eq!(
        world.send("GET", "/v1/now", &doubled, None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn views_bind_the_token_and_cannot_be_selected() {
    let (world, t) = unlocked().await;
    let private = [("Authorization", t.private.as_str())];
    let now = world
        .send("GET", "/v1/now?view=owner", &private, None)
        .await
        .json();
    assert_eq!(now["listening"]["artist"], "Örnek Grup");
    assert_eq!(now["watching"], Value::Null);
    let timeline = world
        .send("GET", "/v1/timeline?type=watch,listen", &private, None)
        .await
        .json();
    let titles: Vec<&str> = timeline["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        ["Bakır Rüzgâr"],
        "hide rule and type allow-list apply"
    );
    // status is stripped to the kapi block for a non-owner view
    let status = world.send("GET", "/v1/status", &private, None).await.json();
    assert_eq!(status["sources"], json!({}));
    // a disabled/deleted view is 403 for the token that was bound to it
    let owner = [("Authorization", t.admin.as_str())];
    let view = json!({"name":"Golden reader","event_types":["listen"],"now_slots":["listening"],"usage_kinds":["app"],"enabled":false});
    let url = format!("/v1/views/{}", t.private_view);
    assert_eq!(
        world.send("PUT", &url, &owner, Some(view)).await.status,
        200
    );
    assert_eq!(
        world.send("GET", "/v1/now", &private, None).await.status,
        403
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn public_endpoints_follow_the_public_view_only() {
    let (world, t) = unlocked().await;
    for path in ["/public/now", "/public/timeline", "/public/usage"] {
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            404,
            "closed {path}"
        );
    }
    let owner = [("Authorization", t.admin.as_str())];
    let open = json!({"name":"Public","event_types":["listen","watch","achievement"],"now_slots":["listening","watching","app","game"],"usage_kinds":["app","domain"],"enabled":true});
    assert_eq!(
        world
            .send("PUT", "/v1/views/public", &owner, Some(open))
            .await
            .status,
        200
    );
    let rule = json!({"field": "artist", "value": "Gizli Grup"});
    assert_eq!(
        world
            .send("POST", "/v1/views/public/rules", &owner, Some(rule))
            .await
            .status,
        201
    );
    let timeline = world.send("GET", "/public/timeline", &[], None).await;
    assert_eq!(timeline.status, 200);
    let titles: Vec<String> = timeline.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect();
    assert!(!titles.contains(&"Gizli Parça".to_owned()));
    // a valid owner bearer does not widen the public answer
    let with_bearer = world
        .send("GET", "/public/timeline", &owner, None)
        .await
        .json();
    assert_eq!(with_bearer, timeline.json());
    assert_eq!(
        world.send("POST", "/public/now", &[], None).await.status,
        405
    );
    assert_eq!(
        world
            .send("GET", "/public/now", &[("Host", "evil.invalid")], None)
            .await
            .status,
        400
    );
    assert_eq!(
        world.send("GET", "/public/nope", &[], None).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn host_policy_applies_to_panel_public_and_cookie_surfaces_only() {
    let (world, t) = unlocked().await;
    let evil = [("Host", "evil.invalid")];
    assert_eq!(world.send("GET", "/panel", &evil, None).await.status, 400);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &evil, None)
            .await
            .status,
        400
    );
    let with_bearer = [("Host", "evil.invalid"), ("Authorization", t.read.as_str())];
    assert_eq!(
        world
            .send("GET", "/v1/now", &with_bearer, None)
            .await
            .status,
        200,
        "bearer API ignores Host"
    );
    let cookie = [("Host", "evil.invalid"), ("Cookie", "kapi_session=x")];
    assert_eq!(
        world.send("GET", "/v1/now", &cookie, None).await.status,
        400
    );
    for host in ["[::1]:8765", "localhost", "LOCALHOST:1", "127.0.0.1"] {
        assert_eq!(
            world
                .send("GET", "/v1/panel/session", &[("Host", host)], None)
                .await
                .status,
            200,
            "{host}"
        );
    }
    let bad = world.send("GET", "/panel", &evil, None).await;
    assert!(
        bad.header("content-security-policy").is_some(),
        "CSP also on the Host error"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn panel_login_cookies_csrf_logout_and_session_expiry() {
    let (world, _) = unlocked().await;
    let wrong = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": "sentinel-wrong-password-4d1e"})),
        )
        .await;
    assert_eq!(
        (wrong.status, wrong.json()),
        (
            401,
            json!({"detail": "yetkisiz erişim", "code": "UNAUTHORIZED"})
        )
    );
    assert!(wrong.header("www-authenticate").is_none());
    let login = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(login.status, 204);
    let cookies: Vec<String> = login
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let session = cookies
        .iter()
        .find(|c| c.starts_with("kapi_session="))
        .unwrap();
    let csrf = cookies
        .iter()
        .find(|c| c.starts_with("kapi_csrf="))
        .unwrap();
    assert!(
        session.ends_with("; HttpOnly; Path=/; SameSite=strict"),
        "{session}"
    );
    assert!(
        csrf.ends_with("; Path=/; SameSite=strict") && !csrf.contains("HttpOnly"),
        "{csrf}"
    );
    let value = |c: &str| {
        c.split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned()
    };
    assert_eq!((value(session).len(), value(csrf).len()), (43, 43));
    let jar = format!("kapi_session={}; kapi_csrf={}", value(session), value(csrf));
    let (good, other) = (value(csrf), "wrong".to_owned());
    // GET needs no CSRF; unsafe methods do
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        true
    );
    assert_eq!(
        world
            .send("GET", "/v1/tokens", &[("Cookie", &jar)], None)
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/pause",
                &[("Cookie", &jar)],
                Some(json!({"minutes": 1}))
            )
            .await
            .status,
        403,
        "no header"
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/pause",
                &[("Cookie", &jar), ("X-Kapi-CSRF", &other)],
                Some(json!({"minutes": 1}))
            )
            .await
            .status,
        403
    );
    let evil = [
        ("Cookie", jar.as_str()),
        ("X-Kapi-CSRF", good.as_str()),
        ("Origin", "http://evil.invalid"),
    ];
    assert_eq!(
        world
            .send("POST", "/v1/pause", &evil, Some(json!({"minutes": 1})))
            .await
            .status,
        403,
        "foreign Origin"
    );
    let twice = [
        ("Cookie", jar.as_str()),
        ("X-Kapi-CSRF", good.as_str()),
        ("X-Kapi-CSRF", good.as_str()),
    ];
    assert_eq!(
        world
            .send("POST", "/v1/pause", &twice, Some(json!({"minutes": 1})))
            .await
            .status,
        403,
        "duplicate header"
    );
    let ok = [
        ("Cookie", jar.as_str()),
        ("X-Kapi-CSRF", good.as_str()),
        ("Origin", "http://127.0.0.1:8765"),
    ];
    assert_eq!(
        world
            .send("POST", "/v1/pause", &ok, Some(json!({"minutes": 1})))
            .await
            .status,
        204
    );
    // a bearer next to a cookie decides alone, and CSRF is not consulted
    let both = [
        ("Cookie", jar.as_str()),
        (
            "Authorization",
            "Bearer kapi_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
    ];
    assert_eq!(
        world.send("GET", "/v1/tokens", &both, None).await.status,
        401
    );
    // idle expiry (3600 s) kills the session; activity renews it
    world.advance(3000);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        true
    );
    world.advance(3000);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        true
    );
    world.advance(3601);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        false
    );
    assert_eq!(
        world
            .send("GET", "/v1/tokens", &[("Cookie", &jar)], None)
            .await
            .status,
        401
    );
    // logout: always 204 with both cookies expired; a live session needs CSRF
    let relog = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    let fresh: Vec<String> = relog
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    // By cookie name, not by Set-Cookie position.
    let named = |prefix: &str| {
        value(
            fresh
                .iter()
                .find(|c| c.starts_with(prefix))
                .unwrap_or_else(|| panic!("no {prefix} cookie in {fresh:?}")),
        )
    };
    let (fresh_session, fresh_csrf) = (named("kapi_session="), named("kapi_csrf="));
    let jar2 = format!("kapi_session={fresh_session}; kapi_csrf={fresh_csrf}");
    assert_eq!(
        world
            .send("POST", "/v1/panel/logout", &[("Cookie", &jar2)], None)
            .await
            .status,
        403
    );
    let out = world
        .send(
            "POST",
            "/v1/panel/logout",
            &[("Cookie", &jar2), ("X-Kapi-CSRF", &fresh_csrf)],
            None,
        )
        .await;
    assert_eq!(out.status, 204);
    let expired: Vec<String> = out
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    assert!(expired
        .iter()
        .all(|c| c.contains("Max-Age=0") && c.contains("SameSite=strict")));
    assert_eq!(
        world
            .send("POST", "/v1/panel/logout", &[], None)
            .await
            .status,
        204,
        "idempotent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn absolute_session_lifetime_is_twelve_hours() {
    let (world, _) = unlocked().await;
    let login = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    let id: String = login
        .headers
        .get_all("set-cookie")
        .iter()
        .find_map(|c| {
            c.to_str()
                .unwrap()
                .strip_prefix("kapi_session=")
                .map(|v| v.split(';').next().unwrap().to_owned())
        })
        .unwrap();
    let jar = format!("kapi_session={id}");
    for _ in 0..11 {
        world.advance(3500);
        assert_eq!(
            world
                .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
                .await
                .json()["authenticated"],
            true
        );
    }
    world.advance(3500); // 12 × 3500 = 42 000 s < 43 200
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        true
    );
    world.advance(1300);
    assert_eq!(
        world
            .send("GET", "/v1/panel/session", &[("Cookie", &jar)], None)
            .await
            .json()["authenticated"],
        false
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unlock_limiter_five_failures_per_client_in_a_rolling_window() {
    let world = World::new();
    let wrong = || Some(json!({"password": "sentinel-wrong-password-4d1e"}));
    for _ in 0..5 {
        let reply = world.send("POST", "/v1/unlock", &[], wrong()).await;
        assert_eq!(
            (reply.status, reply.json()),
            (
                401,
                json!({"detail": "kilit açılamadı", "code": "UNAUTHORIZED"})
            )
        );
    }
    let blocked = world
        .send(
            "POST",
            "/v1/unlock",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (blocked.status, blocked.json()),
        (
            429,
            json!({"detail": "çok fazla deneme", "code": "RATE_LIMITED"})
        )
    );
    assert_eq!(blocked.header("retry-after").as_deref(), Some("900"));
    // the shared counter also blocks the panel login
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/panel/login",
                &[],
                Some(json!({"password": PASSWORD}))
            )
            .await
            .status,
        429
    );
    world.advance(900);
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/unlock",
                &[],
                Some(json!({"password": PASSWORD}))
            )
            .await
            .status,
        204
    );
    // once open, unlock still verifies the password (V11): the right one is a no-op 204, a
    // wrong one is the same 401 as when locked (no "is it open" oracle)
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/unlock",
                &[],
                Some(json!({"password": PASSWORD}))
            )
            .await
            .status,
        204
    );
    assert_eq!(
        world.send("POST", "/v1/unlock", &[], wrong()).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn body_limits_content_types_and_validation_precede_authentication() {
    let (world, t) = unlocked().await;
    let admin = [("Authorization", t.admin.as_str())];
    // 413 from Content-Length without reading, and from the streamed byte count
    let big = json!({"password": "x".repeat(5000)});
    assert_eq!(
        world
            .send("POST", "/v1/unlock", &[], Some(big))
            .await
            .status,
        413
    );
    // non-JSON content type → 400
    let headers = [("Content-Type", "text/plain"), ("Content-Length", "2")];
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/pause")
        .header("host", "127.0.0.1")
        .header("content-type", "text/plain")
        .header("content-length", "2")
        .body(axum::body::Body::from("{}"))
        .unwrap();
    let _ = headers;
    let reply = world.app.handle(request, None).await.unwrap();
    assert_eq!(reply.status().as_u16(), 400);
    // invalid body before auth: 400 not 401 (API §15.7)
    assert_eq!(
        world
            .send("POST", "/v1/pause", &[], Some(json!({"minutes": 0})))
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send("POST", "/v1/pause", &[], Some(json!({"minutes": 5})))
            .await
            .status,
        401
    );
    // pause validation: minutes required, strict integer 1..=1440 or null
    for bad in [
        json!({}),
        json!({"minutes": "5"}),
        json!({"minutes": 1441}),
        json!({"minutes": true}),
        json!({"minutes": 5.5}),
        json!({"minutes": 5, "x": 1}),
    ] {
        assert_eq!(
            world
                .send("POST", "/v1/pause", &admin, Some(bad.clone()))
                .await
                .status,
            400,
            "{bad}"
        );
    }
    assert_eq!(
        world
            .send("POST", "/v1/pause", &admin, Some(json!({"minutes": null})))
            .await
            .status,
        204
    );
    // resume takes no body at all, or an object
    assert_eq!(
        world.send("POST", "/v1/resume", &admin, None).await.status,
        204
    );
    assert_eq!(
        world
            .send("POST", "/v1/resume", &admin, Some(json!({"anything": 1})))
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send("POST", "/v1/resume", &admin, Some(json!([1])))
            .await
            .status,
        400
    );
    // unparsable numbers in the query are 400 (ASCII-only parser, decision G7)
    let read = [("Authorization", t.read.as_str())];
    for q in [
        "limit=abc",
        "limit=5_0",
        "limit=%D9%A5",
        "limit=%205",
        "limit=0",
        "limit=501",
        "limit=-1",
    ] {
        assert_eq!(
            world
                .send("GET", &format!("/v1/timeline?{q}"), &read, None)
                .await
                .status,
            400,
            "{q}"
        );
    }
    assert_eq!(
        world
            .send("GET", "/v1/timeline?limit=%2B5", &read, None)
            .await
            .status,
        200,
        "+5 is accepted"
    );
    // unknown fields are rejected
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/rules",
                &admin,
                Some(json!({"field": "title", "value": "x", "extra": 1}))
            )
            .await
            .status,
        400
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn error_shapes_405_404_and_trailing_slash() {
    let (world, t) = unlocked().await;
    let read = [("Authorization", t.read.as_str())];
    let reply = world.send("DELETE", "/v1/now", &read, None).await;
    assert_eq!(
        (reply.status, reply.json()),
        (
            405,
            json!({"detail": "yöntem desteklenmiyor", "code": "METHOD_NOT_ALLOWED"})
        )
    );
    assert_eq!(reply.header("allow").as_deref(), Some("GET"));
    assert_eq!(world.send("HEAD", "/health", &[], None).await.status, 405);
    assert_eq!(
        world.send("OPTIONS", "/v1/now", &[], None).await.status,
        405
    );
    assert_eq!(
        world.send("GET", "/v1/status/", &read, None).await.status,
        404
    );
    assert_eq!(world.send("GET", "/panel/", &[], None).await.status, 200);
    let missing = world.send("GET", "/nope", &read, None).await;
    assert_eq!(
        (missing.status, missing.json()),
        (404, json!({"detail": "bulunamadı", "code": "NOT_FOUND"}))
    );
    // /openapi.json is intentionally not served (decision G3)
    assert_eq!(
        world.send("GET", "/openapi.json", &[], None).await.status,
        404
    );
    assert_eq!(
        world.send("HEAD", "/openapi.json", &[], None).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_rules_views_device_management() {
    let (world, t) = unlocked().await;
    let admin = [("Authorization", t.admin.as_str())];
    let created = world
        .send(
            "POST",
            "/v1/tokens",
            &admin,
            Some(json!({"name": "etiket", "scopes": ["read"]})),
        )
        .await;
    assert_eq!(created.status, 201);
    let body = created.json();
    let (secret, id) = (
        body["token"].as_str().unwrap().to_owned(),
        body["id"].as_str().unwrap().to_owned(),
    );
    assert!(secret.starts_with("kapi_") && secret.len() == 48 && body["view"] == "owner");
    let listing = world.send("GET", "/v1/tokens", &admin, None).await;
    assert!(
        !String::from_utf8_lossy(&listing.body).contains(&secret),
        "plaintext only once"
    );
    let entry = listing
        .json()
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id.as_str())
        .cloned()
        .unwrap();
    assert_eq!(entry["scopes"], json!(["read"]));
    assert!(
        entry["created_at"].as_str().unwrap().ends_with("+00:00"),
        "token times use +00:00"
    );
    for bad in [
        json!({"name": "etiket", "scopes": ["read"]}),
        json!({"name": "x", "scopes": []}),
        json!({"name": "x", "scopes": ["root"]}),
        json!({"name": "y", "scopes": ["read"], "view": "nope"}),
        json!({"name": "  ", "scopes": ["read"]}),
    ] {
        assert_eq!(
            world
                .send("POST", "/v1/tokens", &admin, Some(bad.clone()))
                .await
                .status,
            400,
            "{bad}"
        );
    }
    let bearer = format!("Bearer {secret}");
    assert_eq!(
        world
            .send("GET", "/v1/now", &[("Authorization", &bearer)], None)
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .send("DELETE", "/v1/tokens/etiket", &admin, None)
            .await
            .status,
        404,
        "ids only, no name lookup"
    );
    assert_eq!(
        world
            .send("DELETE", &format!("/v1/tokens/{id}"), &admin, None)
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send("DELETE", &format!("/v1/tokens/{id}"), &admin, None)
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("GET", "/v1/now", &[("Authorization", &bearer)], None)
            .await
            .status,
        401,
        "revoked"
    );
    let revoked = world.send("GET", "/v1/tokens", &admin, None).await.json();
    assert!(revoked
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == id.as_str() && !e["revoked_at"].is_null()));
    // rules: normalised on read, 201 `{}`, delete 404 when absent
    let add = world
        .send(
            "POST",
            "/v1/rules",
            &admin,
            Some(json!({"field": "artist", "value": " İNCİ  Grup "})),
        )
        .await;
    assert_eq!((add.status, add.json()), (201, json!({})));
    assert_eq!(
        world.send("GET", "/v1/rules", &admin, None).await.json(),
        json!([{"field": "artist", "value": "inci grup"}])
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/rules",
                &admin,
                Some(json!({"field": "bogus", "value": "x"}))
            )
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/rules",
                &admin,
                Some(json!({"field": "title", "value": "   "}))
            )
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/rules",
                &admin,
                Some(json!({"field": "artist", "value": "INCI grup"}))
            )
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/rules",
                &admin,
                Some(json!({"field": "artist", "value": "inci grup"}))
            )
            .await
            .status,
        404
    );
    // views: owner immutable, builtin undeletable, a view with live tokens undeletable
    let update = json!({"name": "x", "event_types": [], "now_slots": [], "usage_kinds": []});
    assert_eq!(
        world
            .send("PUT", "/v1/views/owner", &admin, Some(update.clone()))
            .await
            .status,
        409
    );
    assert_eq!(
        world
            .send("DELETE", "/v1/views/public", &admin, None)
            .await
            .status,
        409
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                &format!("/v1/views/{}", t.private_view),
                &admin,
                None
            )
            .await
            .status,
        409,
        "has a live token"
    );
    assert_eq!(
        world
            .send("GET", "/v1/views/missing", &admin, None)
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/views/owner/rules",
                &admin,
                Some(json!({"field": "title", "value": "x"}))
            )
            .await
            .status,
        409
    );
    let made = world
        .send("POST", "/v1/views", &admin, Some(json!({"name": "Yeni"})))
        .await;
    assert_eq!(made.status, 201);
    assert_eq!(
        made.json()["now_slots"],
        json!(["app", "game", "listening", "watching"])
    );
    let id = made.json()["id"].as_str().unwrap().to_owned();
    let rule = world
        .send(
            "POST",
            &format!("/v1/views/{id}/rules"),
            &admin,
            Some(json!({"field": "title", "value": "  Gizli  "})),
        )
        .await;
    assert_eq!(
        (rule.status, rule.json()),
        (201, json!({"field": "title", "value": "gizli"}))
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                &format!("/v1/views/{id}/rules"),
                &admin,
                Some(json!({"field": "title", "value": "GİZLİ"}))
            )
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                &format!("/v1/views/{id}/rules"),
                &admin,
                Some(json!({"field": "title", "value": "gizli"}))
            )
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("DELETE", &format!("/v1/views/{id}"), &admin, None)
            .await
            .status,
        204
    );
    // device: owner-bound admin only; names validated
    let device = world.send("GET", "/v1/device", &admin, None).await.json();
    assert_eq!(device, json!({"id": DEVICE, "name": "Bu cihaz"}));
    let private_admin = world
        .app
        .state
        .tokens(&world.live())
        .create_token("restricted-admin", &["admin"], &t.private_view)
        .unwrap();
    let restricted = format!("Bearer {private_admin}");
    assert_eq!(
        world
            .send("GET", "/v1/device", &[("Authorization", &restricted)], None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/device",
                &admin,
                Some(json!({"name": "  Yeni Ad  "}))
            )
            .await
            .json(),
        json!({"id": DEVICE, "name": "Yeni Ad"})
    );
    for bad in ["", "   ", "a<b", &"x".repeat(49), &"y".repeat(193)] {
        assert_eq!(
            world
                .send("PUT", "/v1/device", &admin, Some(json!({"name": bad})))
                .await
                .status,
            400,
            "{bad:?}"
        );
    }
    assert_eq!(
        world
            .send("GET", "/v1/sources/x/handoff", &admin, None)
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_without_a_runner_and_media_config_rules() {
    let (world, t) = unlocked().await;
    let admin = [("Authorization", t.admin.as_str())];
    assert_eq!(
        world.send("GET", "/v1/sources", &admin, None).await.json(),
        json!([])
    );
    for (method, path) in [
        ("GET", "/v1/sources/lastfm"),
        ("DELETE", "/v1/sources/lastfm/data"),
        ("GET", "/v1/sources/trakt/auth"),
    ] {
        assert_eq!(
            world.send(method, path, &admin, None).await.status,
            404,
            "{path}"
        );
    }
    assert_eq!(
        world
            .send("PUT", "/v1/sources/lastfm", &admin, Some(json!({})))
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("POST", "/v1/sources/lastfm/test", &admin, None)
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/release",
                &admin,
                Some(json!({"target": "server"}))
            )
            .await
            .status,
        404
    );
    // media config: owner-view admin only (others read 404, decision G5)
    let config = world
        .send("GET", "/v1/media/config", &admin, None)
        .await
        .json();
    assert_eq!(
        config,
        json!({"tmdb_enabled": false, "music_enabled": false, "user_agent": "",
               "default_user_agent": concat!("kapi/", env!("CARGO_PKG_VERSION"), " (https://github.com/BnSirius/kapi)"),
               "tmdb_token_set": false, "igdb_enabled": false, "igdb_configured": false,
               "artist_image_supported": false,
               "auto_enabled": true,
               "auto": {"last_round_at": null, "last_round_processed": 0, "total_processed": 0, "last_error": null,
                        "last_results": {"ready": 0, "ready_no_cover": 0, "not_found": 0, "unavailable": {}}, "total_results": {"ready": 0, "ready_no_cover": 0, "not_found": 0, "unavailable": {}}, "last_rejected_host": null, "last_limited": null}})
    );
    let restricted = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&world.live())
            .create_token("ra", &["admin"], &t.private_view)
            .unwrap()
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/media/config",
                &[("Authorization", &restricted)],
                None
            )
            .await
            .status,
        404
    );
    let bad_agents = ["nope", "kapi/1 (not a url)", "kapi/x (a@b.c)"];
    for agent in bad_agents {
        let body = json!({"tmdb_enabled": false, "music_enabled": true, "user_agent": agent});
        assert_eq!(
            world
                .send("PUT", "/v1/media/config", &admin, Some(body))
                .await
                .status,
            400,
            "{agent}"
        );
    }
    // an empty User-Agent is fine with music on: the service sends its default
    let empty_agent = json!({"tmdb_enabled": false, "music_enabled": true, "user_agent": ""});
    assert_eq!(
        world
            .send("PUT", "/v1/media/config", &admin, Some(empty_agent))
            .await
            .status,
        200
    );
    let tmdb_needs_token = json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": ""});
    assert_eq!(
        world
            .send("PUT", "/v1/media/config", &admin, Some(tmdb_needs_token))
            .await
            .status,
        400
    );
    let good = json!({"tmdb_enabled": true, "music_enabled": true, "user_agent": "kapi/0.1 (https://example.invalid/kapi)", "tmdb_token": "abcdefghijklmnop_1234"});
    let saved = world
        .send("PUT", "/v1/media/config", &admin, Some(good))
        .await;
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json()["tmdb_token_set"], true);
    assert!(
        !String::from_utf8_lossy(&saved.body).contains("abcdefghijklmnop"),
        "the token is write-only"
    );
    assert_eq!(
        world
            .send("DELETE", "/v1/media/tmdb/token", &admin, None)
            .await
            .status,
        204
    );
    let after = world
        .send("GET", "/v1/media/config", &admin, None)
        .await
        .json();
    assert_eq!(
        (
            after["tmdb_enabled"].clone(),
            after["tmdb_token_set"].clone()
        ),
        (json!(false), json!(false))
    );
    // no cached media: the read chain ends in 404 after auth/policy checks
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/media/events/event-000001",
                &[("Authorization", &t.read)],
                None
            )
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("GET", "/v1/media/events/event-000001", &[], None)
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn summary_validates_before_it_answers() {
    let (world, t) = unlocked().await;
    let read = [("Authorization", t.read.as_str())];
    assert_eq!(
        world.send("GET", "/v1/summary", &read, None).await.status,
        400,
        "year is required"
    );
    assert_eq!(
        world
            .send("GET", "/v1/summary?year=2026", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/summary?year=2026",
                &[("Authorization", &t.control)],
                None
            )
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send("GET", "/v1/summary?year=abc", &read, None)
            .await
            .status,
        400
    );
    // an empty vault finishes inside one turn (five pages, eight allowed)
    let done = world
        .send("GET", "/v1/summary?year=2026&month=11", &read, None)
        .await;
    assert_eq!(done.status, 200);
    assert_eq!(done.json()["period"]["month"], 11);
    assert_eq!(done.json()["series"].as_array().unwrap().len(), 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn local_control_identity_and_credential() {
    let (world, _) = unlocked().await;
    world.app.state.identity.start();
    let nonce = kapi_api::util::b64url(&[3u8; 32]);
    let reply = world
        .send("POST", "/v1/identity", &[], Some(json!({"nonce": nonce})))
        .await;
    assert_eq!(reply.status, 200);
    let file = world.runtime.path().join("kapi").join("server-8765.key");
    let secret = std::fs::read(&file).unwrap();
    assert_eq!(
        reply.json()["proof"],
        kapi_api::util::b64url(&proof(&secret, &[3u8; 32], 8765))
    );
    let trailing = format!("{}B", "A".repeat(42)); // non-zero trailing bits: not canonical
    for bad in ["short", trailing.as_str(), &format!("{nonce}x")] {
        assert_eq!(
            world
                .send("POST", "/v1/identity", &[], Some(json!({"nonce": bad})))
                .await
                .status,
            400,
            "{bad}"
        );
    }
    let local = format!("Bearer {}", local_control_credential(&secret, 8765));
    let auth = [("Authorization", local.as_str())];
    assert_eq!(
        world.send("GET", "/v1/status", &auth, None).await.status,
        200
    );
    assert_eq!(
        world
            .send("POST", "/v1/pause", &auth, Some(json!({"minutes": 1})))
            .await
            .status,
        204
    );
    assert_eq!(
        world.send("POST", "/v1/resume", &auth, None).await.status,
        204
    );
    for path in ["/v1/now", "/v1/stream", "/v1/tokens", "/v1/timeline"] {
        assert_eq!(
            world.send("GET", path, &auth, None).await.status,
            403,
            "{path}"
        );
    }
    let forged = format!("Bearer {}", local_control_credential(&[0u8; 32], 8765));
    assert_eq!(
        world
            .send("GET", "/v1/status", &[("Authorization", &forged)], None)
            .await
            .status,
        401
    );
    // no identity → 503 on the proof endpoint, and the credential is gone
    world.app.state.identity.close();
    assert!(!file.exists());
    assert_eq!(
        world
            .send("POST", "/v1/identity", &[], Some(json!({"nonce": nonce})))
            .await
            .status,
        503
    );
    assert_eq!(
        world.send("GET", "/v1/status", &auth, None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lock_then_reopen_and_panel_statics() {
    let (world, t) = unlocked().await;
    let read = [("Authorization", t.read.as_str())];
    assert_eq!(
        world.send("POST", "/v1/lock", &read, None).await.status,
        403,
        "read cannot lock"
    );
    assert_eq!(
        world
            .send("POST", "/v1/lock", &[("Authorization", &t.control)], None)
            .await
            .status,
        204
    );
    assert_eq!(world.send("GET", "/v1/now", &read, None).await.status, 503);
    assert_eq!(
        world
            .send("POST", "/v1/lock", &[("Authorization", &t.control)], None)
            .await
            .status,
        503,
        "no repeat while locked"
    );
    world.unlock().await;
    assert_eq!(
        world.send("GET", "/v1/now", &read, None).await.status,
        200,
        "tokens survive in the vault"
    );
    // panel statics are byte-for-byte the files on disk, with the CSP pair
    let index = world.send("GET", "/panel", &[], None).await;
    assert_eq!(
        index.body.as_ref(),
        std::fs::read(panel_dir().join("index.html")).unwrap()
    );
    assert_eq!(
        index.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("x-frame-options").as_deref(), Some("DENY"));
    assert!(index
        .header("content-security-policy")
        .unwrap()
        .starts_with("default-src 'self'; script-src 'self'"));
    for (path, mime) in [
        ("/panel/assets/app.js", "text/javascript; charset=utf-8"),
        ("/panel/assets/panel.css", "text/css; charset=utf-8"),
        ("/panel/assets/icon.svg", "image/svg+xml"),
    ] {
        let asset = world.send("GET", path, &[], None).await;
        assert_eq!(asset.status, 200, "{path}");
        assert_eq!(asset.header("content-type").as_deref(), Some(mime));
        assert_eq!(
            asset.body.as_ref(),
            std::fs::read(panel_dir().join(path.trim_start_matches("/panel/"))).unwrap()
        );
        assert!(asset.header("content-security-policy").is_some());
    }
    for escape in [
        "/panel/assets/../index.html",
        "/panel/assets/%2e%2e/index.html",
        "/panel/assets/views",
        "/panel/assets/",
        "/panel/assets//etc/passwd",
        "/panel/assets/missing.js",
    ] {
        let reply = world.send("GET", escape, &[], None).await;
        assert_eq!(
            (reply.status, reply.json()),
            (404, json!({"detail": "bulunamadı", "code": "NOT_FOUND"})),
            "{escape}"
        );
        assert!(reply.header("content-security-policy").is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_status_and_timeline_cursor_pages() {
    let (world, t) = unlocked().await;
    let (admin, read) = (
        [("Authorization", t.admin.as_str())],
        [("Authorization", t.read.as_str())],
    );
    assert_eq!(
        world
            .send("POST", "/v1/pause", &admin, Some(json!({"minutes": 5})))
            .await
            .status,
        204
    );
    let status = world.send("GET", "/v1/status", &read, None).await.json();
    assert_eq!(status["kapi"]["paused"], true);
    assert_eq!(
        status["kapi"]["paused_until"],
        "2026-11-15T12:35:00.000000Z"
    );
    assert_eq!(
        world.send("GET", "/v1/now", &read, None).await.json()["listening"],
        Value::Null,
        "pause clears now"
    );
    assert_eq!(
        world.send("POST", "/v1/resume", &admin, None).await.status,
        204
    );
    assert_eq!(
        world.send("GET", "/v1/status", &read, None).await.json()["kapi"]["paused"],
        false
    );
    let first = world
        .send("GET", "/v1/timeline?limit=1", &read, None)
        .await
        .json();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = world
        .send(
            "GET",
            &format!("/v1/timeline?limit=1&cursor={cursor}"),
            &read,
            None,
        )
        .await
        .json();
    assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
    assert_eq!(
        world
            .send("GET", "/v1/timeline?cursor=not-a-cursor", &read, None)
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/timeline?start=2026-11-16T00:00:00Z&end=2026-11-15T00:00:00Z",
                &read,
                None
            )
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send("GET", "/v1/timeline?start=2026-11-15T00:00:00", &read, None)
            .await
            .status,
        400,
        "naive time"
    );
    assert_eq!(
        world
            .send("GET", "/v1/timeline?type=listen,", &read, None)
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send("GET", "/v1/usage?group=nope", &read, None)
            .await
            .status,
        400
    );
    let usage = world
        .send(
            "GET",
            "/v1/usage?start=2026-11-15T00:00:00Z&end=2026-11-16T00:00:00Z",
            &read,
            None,
        )
        .await
        .json();
    assert_eq!(usage.as_array().unwrap().len(), 2);
    let hourly = world
        .send(
            "GET",
            "/v1/usage?group=hour&kind=app&start=2026-11-15T00:00:00Z&end=2026-11-16T00:00:00Z",
            &read,
            None,
        )
        .await
        .json();
    assert_eq!(hourly[0]["hour"], "2026-11-15T12:00:00.000000Z");
    let filtered = world
        .send(
            "GET",
            &format!(
                "/v1/usage?device_id={DEVICE}&start=2026-11-15T00:00:00Z&end=2026-11-16T00:00:00Z"
            ),
            &read,
            None,
        )
        .await
        .json();
    assert_eq!(filtered[0]["device_name"], "Bu cihaz");
    let long = "/v1/usage?start=2025-01-01T00:00:00Z&end=2026-11-16T00:00:00Z";
    assert_eq!(
        world.send("GET", long, &read, None).await.status,
        400,
        "range over 366 days"
    );
    world.clock.fetch_add(0, Ordering::SeqCst);
}

fn panel_files(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let file_name = entry.file_name();
        let segment = file_name.to_str().unwrap();
        let name = format!("{prefix}{segment}");
        let kind = std::fs::symlink_metadata(entry.path()).unwrap().file_type();
        if kind.is_dir() {
            if kapi_api::asset_catalog::is_ignored_dir(segment) {
                continue;
            }
            panel_files(&entry.path(), &format!("{name}/"), out);
        } else if kind.is_file() && !kapi_api::asset_catalog::is_ignored_file(segment) {
            out.push(name);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_panel_matches_the_files_and_the_disk_mode_headers() {
    let embedded = World::with(Options {
        configure: Some(Box::new(|config| config.panel_dir = None)),
        ..Options::default()
    });
    let disk = World::new();
    let mut files = Vec::new();
    panel_files(&panel_dir(), "", &mut files);
    assert!(files.len() >= 31, "{files:?}");
    for name in &files {
        let path = if name == "index.html" {
            "/panel".to_owned()
        } else {
            format!("/panel/{name}")
        };
        let (a, b) = (
            embedded.send("GET", &path, &[], None).await,
            disk.send("GET", &path, &[], None).await,
        );
        assert_eq!(a.status, 200, "{path}");
        assert_eq!(a.body, b.body, "{path}");
        assert_eq!(
            a.body.as_ref(),
            std::fs::read(panel_dir().join(name)).unwrap(),
            "{path}"
        );
        for header in [
            "content-type",
            "content-security-policy",
            "x-frame-options",
            "cache-control",
            "etag",
            "last-modified",
        ] {
            assert_eq!(a.header(header), b.header(header), "{path} {header}");
        }
    }
    for escape in [
        "/panel/assets/../index.html",
        "/panel/assets/%2e%2e/index.html",
        "/panel/assets/%2e%2e/%2e%2e/Cargo.toml",
        "/panel/assets/views",
        "/panel/assets/",
        "/panel/assets//etc/passwd",
        "/panel/assets/missing.js",
        "/panel/assets/app.js%00.css",
    ] {
        let (a, b) = (
            embedded.send("GET", escape, &[], None).await,
            disk.send("GET", escape, &[], None).await,
        );
        assert_eq!((a.status, a.json()), (b.status, b.json()), "{escape}");
        assert_eq!(a.status, 404, "{escape}");
        assert!(a.header("content-security-policy").is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn panel_dir_overrides_the_embedded_panel_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::create_dir(dir.path().join("assets/tests")).unwrap();
    std::fs::write(dir.path().join("index.html"), b"<p>override</p>").unwrap();
    std::fs::write(dir.path().join("assets/app.js"), b"// override").unwrap();
    std::fs::write(dir.path().join("assets/tests/smoke.js"), b"// test").unwrap();
    std::fs::write(dir.path().join("assets/.secret.js"), b"// secret").unwrap();
    let path = dir.path().to_owned();
    let world = World::with(Options {
        configure: Some(Box::new(move |config| config.panel_dir = Some(path))),
        ..Options::default()
    });
    assert_eq!(
        world.send("GET", "/panel", &[], None).await.body.as_ref(),
        b"<p>override</p>"
    );
    assert_eq!(
        world
            .send("GET", "/panel/assets/app.js", &[], None)
            .await
            .body
            .as_ref(),
        b"// override"
    );
    // a file only the embedded table has is not served in disk mode
    assert_eq!(
        world
            .send("GET", "/panel/assets/panel.css", &[], None)
            .await
            .status,
        404
    );
    // catalog-ignored entries are refused in disk mode just like embedded mode
    for ignored in ["/panel/assets/tests/smoke.js", "/panel/assets/.secret.js"] {
        assert_eq!(
            world.send("GET", ignored, &[], None).await.status,
            404,
            "{ignored}"
        );
    }
}
