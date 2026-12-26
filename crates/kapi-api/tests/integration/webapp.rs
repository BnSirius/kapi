//! 7.0.4 acceptance: `/app` serving and identity (docs/UYGULAMA-SUNUMU.md). Synthetic only:
//! the placeholder `app/dist/index.html`, a temp vault and in-process requests.
use crate::common;
use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn set_cookies(reply: &Reply) -> Vec<String> {
    reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

/// `name=value` of the first cookie with this name.
fn cookie_pair(reply: &Reply, name: &str) -> String {
    set_cookies(reply)
        .iter()
        .find(|c| c.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("no {name} cookie"))
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

fn bare(token: &str) -> &str {
    token.strip_prefix("Bearer ").unwrap()
}

fn assert_app_headers(reply: &Reply, what: &str) {
    let csp = reply.header("content-security-policy").expect(what);
    assert!(
        csp.starts_with("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self';"),
        "{what}: {csp}"
    );
    assert!(
        !csp.contains("unsafe") && !csp.contains("data:") && !csp.contains("http"),
        "{what}: {csp}"
    );
    assert_eq!(
        reply.header("x-frame-options").as_deref(),
        Some("DENY"),
        "{what}"
    );
    assert_eq!(
        reply.header("x-content-type-options").as_deref(),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(
        reply.header("referrer-policy").as_deref(),
        Some("no-referrer"),
        "{what}"
    );
    assert!(reply.header("cache-control").is_some(), "{what}");
}

/// Exchanges a bearer token; returns the `Cookie` header value of the new app session and the
/// CSRF value.
async fn app_login(world: &World, token: &str) -> (String, String) {
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[],
            Some(json!({"token": bare(token)})),
        )
        .await;
    assert_eq!(reply.status, 204);
    let (session, csrf) = (
        cookie_pair(&reply, "kapi_app"),
        cookie_pair(&reply, "kapi_app_csrf"),
    );
    let value = csrf.split_once('=').unwrap().1.to_owned();
    (format!("{session}; {csrf}"), value)
}

async fn panel_login(world: &World) -> String {
    let reply = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(reply.status, 204);
    format!(
        "{}; {}",
        cookie_pair(&reply, "kapi_session"),
        cookie_pair(&reply, "kapi_csrf")
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthenticated_requests_are_consistent_and_never_served() {
    let world = World::new();
    world.unlock().await;
    // pages go to the login page, files are 401, the login assets are open
    for path in ["/app", "/app/", "/app/ozet/aylik", "/app/index.html.x/y"] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 302, "{path}");
        assert_eq!(
            reply.header("location").as_deref(),
            Some("/app/giris"),
            "{path}"
        );
        assert_app_headers(&reply, path);
        assert!(reply.body.is_empty());
    }
    for path in ["/app/index.html", "/app/assets/app.js", "/app/nope.png"] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 401, "{path}");
        assert_app_headers(&reply, path);
    }
    let page = world.send("GET", "/app/giris", &[], None).await;
    assert_eq!(page.status, 200);
    assert_eq!(
        page.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_app_headers(&page, "giris");
    let html = String::from_utf8(page.body.to_vec()).unwrap();
    assert!(
        html.contains("/app/giris.js") && !html.contains("<script>") && !html.contains(" onclick")
    );
    for (path, kind) in [
        ("/app/giris.js", "text/javascript; charset=utf-8"),
        ("/app/giris.css", "text/css; charset=utf-8"),
    ] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(
            (reply.status, reply.header("content-type").as_deref()),
            (200, Some(kind)),
            "{path}"
        );
    }
    // the API stays closed too
    assert_eq!(world.send("GET", "/v1/now", &[], None).await.status, 401);
    let session = world.send("GET", "/v1/app/session", &[], None).await;
    assert_eq!(
        session.json(),
        json!({"authenticated": false, "kind": null, "locked": false})
    );
    assert_eq!(world.send("POST", "/app/", &[], None).await.status, 405);
}

#[tokio::test(flavor = "multi_thread")]
async fn locked_vault_shows_the_login_page_and_refuses_the_exchange() {
    let world = World::new();
    let page = world.send("GET", "/app/giris", &[], None).await;
    assert_eq!(page.status, 200);
    assert_eq!(world.send("GET", "/app/", &[], None).await.status, 302);
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[],
            Some(json!({"token": "kapi_x"})),
        )
        .await;
    assert_eq!(reply.status, 503);
    let session = world.send("GET", "/v1/app/session", &[], None).await;
    assert_eq!(
        session.json(),
        json!({"authenticated": false, "kind": null, "locked": true})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_panel_session_opens_the_app_with_spa_fallback_and_404s() {
    let world = World::new();
    world.unlock().await;
    let cookie = panel_login(&world).await;
    let headers = [("Cookie", cookie.as_str())];
    let index = world.send("GET", "/app/", &headers, None).await;
    assert_eq!(index.status, 200);
    assert_eq!(
        index.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("cache-control").as_deref(), Some("no-store"));
    assert_app_headers(&index, "index");
    // 7.0.5: the built React app (its root element and a hashed module under /app/assets/)
    let html = String::from_utf8_lossy(&index.body);
    assert!(html.contains(r#"<div id="root"></div>"#), "built app index");
    assert!(html.contains(r#"src="/app/assets/"#), "hashed module");
    // client routes (no extension) fall back to index.html
    for path in [
        "/app",
        "/app/ozet/aylik",
        "/app/a/b/c/",
        "/app/assets",
        "/app/ozet.v2/aylik",
    ] {
        let reply = world.send("GET", path, &headers, None).await;
        assert_eq!(reply.status, 200, "{path}");
        assert_eq!(reply.body, index.body, "{path}");
        assert_app_headers(&reply, path);
    }
    // unknown files, traversal and NUL are 404 with the headers
    for path in [
        "/app/assets/missing.js",
        "/app/favicon.ico",
        "/app/a/../../x",
        "/app/%00",
        "/app/a%5Cb.js",
        "/app/app.js.map",
    ] {
        let reply = world.send("GET", path, &headers, None).await;
        assert_eq!(reply.status, 404, "{path}");
        assert_app_headers(&reply, path);
    }
    let session = world.send("GET", "/v1/app/session", &headers, None).await;
    assert_eq!(
        session.json(),
        json!({"authenticated": true, "kind": "owner", "locked": false, "read_only": false})
    );
    // the owner session keeps full API access (admin) with the panel CSRF rule
    assert_eq!(
        world.send("GET", "/v1/tokens", &headers, None).await.status,
        200
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn token_exchange_sets_a_view_bound_httponly_strict_session() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    world.seed();
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[],
            Some(json!({"token": bare(&t.private)})),
        )
        .await;
    assert_eq!(reply.status, 204);
    let cookies = set_cookies(&reply);
    assert_eq!(cookies.len(), 2);
    let session = cookies.iter().find(|c| c.starts_with("kapi_app=")).unwrap();
    assert!(
        session.contains("HttpOnly")
            && session.contains("SameSite=Strict")
            && session.contains("Path=/")
    );
    assert!(!session.contains("Secure"), "plain http in tests");
    let csrf = cookies
        .iter()
        .find(|c| c.starts_with("kapi_app_csrf="))
        .unwrap();
    assert!(!csrf.contains("HttpOnly") && csrf.contains("SameSite=Strict"));
    assert!(
        cookies.iter().all(|c| !c.contains(bare(&t.private))),
        "the token never comes back"
    );
    assert!(reply.body.is_empty());

    let cookie = format!(
        "{}; {}",
        cookie_pair(&reply, "kapi_app"),
        cookie_pair(&reply, "kapi_app_csrf")
    );
    let headers = [("Cookie", cookie.as_str())];
    // pages and read endpoints work; the view is the token's (private hides the artist)
    assert_eq!(world.send("GET", "/app/", &headers, None).await.status, 200);
    let now = world.send("GET", "/v1/now", &headers, None).await;
    assert_eq!(now.status, 200);
    let stats = world
        .send("GET", "/v1/stats/summary?period=2026-W46", &headers, None)
        .await;
    assert!(
        matches!(stats.status, 200 | 202),
        "stats status {}",
        stats.status
    );
    let session = world.send("GET", "/v1/app/session", &headers, None).await;
    assert_eq!(
        session.json(),
        json!({"authenticated": true, "kind": "view", "locked": false, "read_only": true})
    );
    // a bearer header decides alone, the cookie is ignored then
    let both = [
        ("Cookie", cookie.as_str()),
        ("Authorization", "Bearer kapi_bogus"),
    ];
    assert_eq!(world.send("GET", "/v1/now", &both, None).await.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn view_session_cannot_reach_management_endpoints() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    // even an admin token only gets the read-only app session
    for token in [&t.admin, &t.read] {
        let (cookie, csrf) = app_login(&world, token).await;
        let get = [("Cookie", cookie.as_str())];
        let post = [("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf.as_str())];
        for path in [
            "/v1/tokens",
            "/v1/rules",
            "/v1/views",
            "/v1/sources",
            "/v1/status",
            "/v1/stream",
            "/v1/panel/overview",
            "/v1/device",
            "/v1/sync/status",
            "/v1/media/config",
            "/v1/timeline",
            "/v1/usage",
            "/v1/productivity",
        ] {
            let reply = world.send("GET", path, &get, None).await;
            assert_eq!(reply.status, 403, "GET {path}");
        }
        for (method, path, body) in [
            (
                "POST",
                "/v1/tokens",
                Some(json!({"name": "x", "scopes": ["read"], "view": "owner"})),
            ),
            ("POST", "/v1/pause", Some(json!({"minutes": 1}))),
            ("POST", "/v1/lock", None),
            ("DELETE", "/v1/tokens/x", None),
            ("POST", "/v1/resume", None),
            // 7.2: the watch list is the passwordless local session's write, never a view's
            ("PUT", "/v1/discover/follows/show/1", None),
            ("DELETE", "/v1/discover/follows/show/1", None),
        ] {
            let reply = world.send(method, path, &post, body).await;
            assert_eq!(reply.status, 403, "{method} {path} (even with CSRF)");
        }
        // and no way to mint anything with the cookie, bearer-less
        assert_eq!(
            world.send("GET", "/v1/tokens", &get, None).await.status,
            403
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exchange_rejects_bad_tokens_and_rate_limits() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    // a scope without read is useless here; unknown and malformed tokens are 401 as well
    for token in [bare(&t.control), "kapi_nope", ""] {
        let reply = world
            .send("POST", "/v1/app/login", &[], Some(json!({"token": token})))
            .await;
        assert_eq!(reply.status, 401, "{token:?}");
        assert!(set_cookies(&reply).is_empty());
    }
    for body in [
        json!({}),
        json!({"token": 1}),
        json!({"token": "x", "view": "owner"}),
    ] {
        let reply = world.send("POST", "/v1/app/login", &[], Some(body)).await;
        assert_eq!(reply.status, 400);
    }
    // foreign Origin is a CSRF attempt even with a good token
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[("Origin", "http://evil.invalid")],
            Some(json!({"token": bare(&t.read)})),
        )
        .await;
    assert_eq!(reply.status, 403);
    let same = format!("http://{}", "127.0.0.1:8765");
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[("Origin", same.as_str())],
            Some(json!({"token": bare(&t.read)})),
        )
        .await;
    assert_eq!(reply.status, 204);
    // 3 failures so far + 2 more reach the panel limiter (5 per client)
    for _ in 0..2 {
        let reply = world
            .send(
                "POST",
                "/v1/app/login",
                &[],
                Some(json!({"token": "kapi_nope"})),
            )
            .await;
        assert_eq!(reply.status, 401);
    }
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[],
            Some(json!({"token": bare(&t.read)})),
        )
        .await;
    assert_eq!(reply.status, 429);
    assert!(reply.header("retry-after").is_some());
    // GET is not an exchange route; non-JSON body is refused at the boundary
    assert_eq!(
        world.send("GET", "/v1/app/login", &[], None).await.status,
        405
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn csrf_logout_revocation_and_expiry() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    let (cookie, csrf) = app_login(&world, &t.read).await;
    // DELETE on a job (the one non-GET) needs the double-submit proof and a same Origin
    let plain = [("Cookie", cookie.as_str())];
    let good = [("Cookie", cookie.as_str()), ("X-Kapi-CSRF", csrf.as_str())];
    let evil = [
        ("Cookie", cookie.as_str()),
        ("X-Kapi-CSRF", csrf.as_str()),
        ("Origin", "http://evil.invalid"),
    ];
    assert_eq!(
        world
            .send("DELETE", "/v1/summary/jobs/none", &plain, None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send("DELETE", "/v1/summary/jobs/none", &evil, None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/summary/jobs/none",
                &[("Cookie", cookie.as_str()), ("X-Kapi-CSRF", "wrong")],
                None
            )
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send("DELETE", "/v1/summary/jobs/none", &good, None)
            .await
            .status,
        404
    );
    // logout needs it too, then everything is closed and the cookies are expired
    assert_eq!(
        world
            .send("POST", "/v1/app/logout", &plain, None)
            .await
            .status,
        403
    );
    let out = world.send("POST", "/v1/app/logout", &good, None).await;
    assert_eq!(out.status, 204);
    assert!(
        set_cookies(&out).iter().all(|c| c.contains("Max-Age=0")) && set_cookies(&out).len() == 2
    );
    assert_eq!(world.send("GET", "/v1/now", &plain, None).await.status, 401);
    assert_eq!(world.send("GET", "/app/", &plain, None).await.status, 302);
    // idempotent
    assert_eq!(
        world
            .send("POST", "/v1/app/logout", &plain, None)
            .await
            .status,
        204
    );

    // revoking the token ends its sessions at once
    let (cookie, _) = app_login(&world, &t.private).await;
    let headers = [("Cookie", cookie.as_str())];
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    let live = world.live();
    assert!(world
        .app
        .state
        .tokens(&live)
        .revoke_token("golden-private")
        .unwrap());
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        401
    );
    assert_eq!(world.send("GET", "/app/", &headers, None).await.status, 302);

    // idle expiry (1 hour)
    let (cookie, _) = app_login(&world, &t.read).await;
    let headers = [("Cookie", cookie.as_str())];
    world.advance(3000);
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    world.advance(3000);
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        200
    );
    world.advance(3601);
    assert_eq!(
        world.send("GET", "/v1/now", &headers, None).await.status,
        401
    );

    // a lock drops every app session
    let (cookie, _) = app_login(&world, &t.read).await;
    let reply = world
        .send(
            "POST",
            "/v1/lock",
            &[("Authorization", t.control.as_str())],
            None,
        )
        .await;
    assert_eq!(reply.status, 204);
    world.unlock().await;
    assert_eq!(
        world
            .send("GET", "/v1/now", &[("Cookie", cookie.as_str())], None)
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn host_check_covers_app_pages_and_the_session_api() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    let (cookie, _) = app_login(&world, &t.read).await;
    let evil = [("Host", "evil.invalid"), ("Cookie", cookie.as_str())];
    for path in [
        "/app/",
        "/app/giris",
        "/app/assets/x.js",
        "/v1/app/session",
        "/v1/now",
    ] {
        let reply = world.send("GET", path, &evil, None).await;
        assert_eq!(reply.status, 400, "{path}");
    }
    let reply = world
        .send(
            "POST",
            "/v1/app/login",
            &[("Host", "evil.invalid")],
            Some(json!({"token": bare(&t.read)})),
        )
        .await;
    assert_eq!(reply.status, 400);
    assert!(set_cookies(&reply).is_empty());
    let rejected = world
        .send("GET", "/app/", &[("Host", "evil.invalid")], None)
        .await;
    assert_app_headers(&rejected, "400 host");
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_files_match_the_recorded_manifest() {
    let world = World::new();
    world.unlock().await;
    let cookie = panel_login(&world).await;
    let headers = [("Cookie", cookie.as_str())];
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("spec/openapi/app-assets.json")).unwrap(),
    )
    .unwrap();
    let files = manifest["files"].as_array().unwrap();
    let mut listed: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        kapi_api::webapp::embedded_names(),
        "manifest and embedded table list the same files"
    );
    for entry in files {
        let (url, path) = (
            entry["url"].as_str().unwrap(),
            entry["path"].as_str().unwrap(),
        );
        let reply = world.send("GET", url, &headers, None).await;
        assert_eq!(reply.status, 200, "{url}");
        let source = std::fs::read(repo_root().join("app/dist").join(path)).unwrap();
        assert_eq!(
            reply.body.as_ref(),
            source.as_slice(),
            "{url} is byte-identical to app/dist"
        );
        assert_eq!(
            hex::encode(Sha256::digest(&reply.body)),
            entry["sha256"].as_str().unwrap(),
            "{url}"
        );
        assert_eq!(
            reply.body.len() as u64,
            entry["size"].as_u64().unwrap(),
            "{url}"
        );
        assert_eq!(
            reply.header("content-type").as_deref(),
            entry["content_type"].as_str(),
            "{url}"
        );
        assert_app_headers(&reply, url);
    }
}
