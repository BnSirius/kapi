//! 6.8: origin-allowlist CORS on `/public/*` only, and the review fixes of the same step
//! (`/public/usage` admission, no scan for a view without usage kinds). In-process, synthetic.
use crate::common;
use common::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

const SITE: &str = "https://site.example";
const OTHER: &str = "http://localhost:8000";

fn cors_world(origins: &[&str]) -> World {
    let origins: BTreeSet<String> = origins.iter().map(|o| (*o).to_owned()).collect();
    World::with(Options {
        configure: Some(Box::new(move |config| {
            config.network.public_cors_origins = origins
        })),
        ..Options::default()
    })
}

/// A fresh owner admin bearer (a unique name per call).
fn admin_token(world: &World) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("admin-{}", NEXT.fetch_add(1, Ordering::SeqCst));
    let live = world.live();
    let token = world
        .app
        .state
        .tokens(&live)
        .create_token(&name, &["admin"], "owner")
        .unwrap();
    format!("Bearer {token}")
}

/// Opens the public view with the given usage kinds; returns an owner admin token.
async fn open_public(world: &World, usage: &[&str]) -> String {
    let admin = admin_token(world);
    let body = json!({
        "name": "Public", "event_types": ["listen", "watch"],
        "now_slots": ["listening", "watching"], "usage_kinds": usage, "enabled": true,
    });
    let reply = world
        .send(
            "PUT",
            "/v1/views/public",
            &[("Authorization", admin.as_str())],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 200);
    admin
}

async fn set_public_enabled(world: &World, admin: &str, enabled: bool) {
    let body = json!({
        "name": "Public", "event_types": ["listen", "watch"],
        "now_slots": ["listening", "watching"], "usage_kinds": [], "enabled": enabled,
    });
    let reply = world
        .send(
            "PUT",
            "/v1/views/public",
            &[("Authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 200);
}

fn cors_headers(reply: &Reply) -> Vec<String> {
    reply
        .headers
        .keys()
        .map(|name| name.as_str().to_owned())
        .filter(|name| name.starts_with("access-control-"))
        .collect()
}

fn vary_has_origin(reply: &Reply) -> bool {
    reply
        .headers
        .get_all("vary")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case("origin"))
}

fn assert_no_credentials(reply: &Reply) {
    assert!(reply.header("access-control-allow-credentials").is_none());
    assert!(reply
        .header("access-control-allow-private-network")
        .is_none());
}

fn preflight_headers<'a>(origin: &'a str, method: &'a str) -> [(&'a str, &'a str); 2] {
    [
        ("Origin", origin),
        ("Access-Control-Request-Method", method),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn allowed_origin_gets_the_exact_headers_on_every_public_get() {
    let world = cors_world(&[SITE, OTHER]);
    world.unlock().await;
    world.seed();
    open_public(&world, &["app"]).await;
    for origin in [SITE, OTHER] {
        for path in [
            "/public/now",
            "/public/timeline",
            "/public/timeline?type=listen&limit=5",
            "/public/usage",
            // no cached image: a 404 still carries the grant
            "/public/media/events/event-000001/image",
            "/public/media/events/event-000001",
        ] {
            let reply = world.send("GET", path, &[("Origin", origin)], None).await;
            assert_eq!(
                reply.header("access-control-allow-origin").as_deref(),
                Some(origin),
                "{path}"
            );
            assert!(vary_has_origin(&reply), "{path}");
            assert_eq!(
                reply.header("access-control-expose-headers").as_deref(),
                Some("Retry-After"),
                "{path}"
            );
            assert_no_credentials(&reply);
            assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
            // a simple GET grants nothing else
            let mut names = cors_headers(&reply);
            names.sort();
            assert_eq!(
                names,
                [
                    "access-control-allow-origin",
                    "access-control-expose-headers"
                ],
                "{path}"
            );
        }
    }
    let now = world
        .send("GET", "/public/now", &[("Origin", SITE)], None)
        .await;
    assert_eq!(now.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_origins_get_no_cors_headers() {
    let world = cors_world(&[SITE]);
    world.unlock().await;
    world.seed();
    open_public(&world, &[]).await;
    for origin in [
        "https://evil.example",
        "http://site.example",
        "https://site.example:444",
        "https://site.example/",
        "https://SITE.example",
        "https://site.example.evil.example",
        "https://evil.example/https://site.example",
        "null",
        "*",
        "",
    ] {
        for path in ["/public/now", "/public/nope"] {
            let reply = world.send("GET", path, &[("Origin", origin)], None).await;
            assert!(cors_headers(&reply).is_empty(), "{origin:?} {path}");
            // the answer itself is unchanged: CORS only decides who may read it in a browser
            assert_eq!(reply.status, if path == "/public/nope" { 404 } else { 200 });
        }
    }
    // two Origin headers are never a match, nor is a missing one
    let two = world
        .send(
            "GET",
            "/public/now",
            &[("Origin", SITE), ("Origin", SITE)],
            None,
        )
        .await;
    assert!(cors_headers(&two).is_empty());
    let none = world.send("GET", "/public/now", &[], None).await;
    assert!(cors_headers(&none).is_empty());
    assert!(
        vary_has_origin(&none),
        "responses vary by Origin while a list exists"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn preflight_for_an_allowed_origin_is_204_and_never_reads_the_vault() {
    // vault locked, public closed: the preflight is the same fixed answer
    let world = cors_world(&[SITE]);
    for path in [
        "/public/now",
        "/public/timeline",
        "/public/usage",
        "/public/media/events/x/image",
    ] {
        let reply = world
            .send("OPTIONS", path, &preflight_headers(SITE, "GET"), None)
            .await;
        assert_eq!(reply.status, 204, "{path}");
        assert!(reply.body.is_empty());
        assert_eq!(
            reply.header("access-control-allow-origin").as_deref(),
            Some(SITE)
        );
        assert_eq!(
            reply.header("access-control-allow-methods").as_deref(),
            Some("GET")
        );
        assert_eq!(
            reply.header("access-control-max-age").as_deref(),
            Some("600")
        );
        assert!(reply.header("access-control-allow-headers").is_none());
        assert!(reply.header("access-control-expose-headers").is_none());
        assert!(vary_has_origin(&reply));
        assert_no_credentials(&reply);
        assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    }
    // safelisted request header names are echoed, nothing else is
    let reply = world
        .send(
            "OPTIONS",
            "/public/now",
            &[
                ("Origin", SITE),
                ("Access-Control-Request-Method", "GET"),
                ("Access-Control-Request-Headers", "Accept, accept-language"),
            ],
            None,
        )
        .await;
    assert_eq!(reply.status, 204);
    assert_eq!(
        reply.header("access-control-allow-headers").as_deref(),
        Some("accept, accept-language")
    );
    // it works the same once unlocked and open, and spends none of the public budgets
    world.unlock().await;
    world.seed();
    open_public(&world, &[]).await;
    for _ in 0..20 {
        let reply = world
            .send(
                "OPTIONS",
                "/public/timeline",
                &preflight_headers(SITE, "GET"),
                None,
            )
            .await;
        assert_eq!(reply.status, 204);
    }
    let timeline = world.send("GET", "/public/timeline", &[], None).await;
    assert_eq!(timeline.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn preflight_for_anything_else_is_the_fixed_405_without_a_grant() {
    let world = cors_world(&[SITE]);
    let base = [("Origin", SITE), ("Access-Control-Request-Method", "GET")];
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        (
            "other origin",
            preflight_headers("https://evil.example", "GET").to_vec(),
        ),
        ("method POST", preflight_headers(SITE, "POST").to_vec()),
        ("method PUT", preflight_headers(SITE, "PUT").to_vec()),
        ("method DELETE", preflight_headers(SITE, "DELETE").to_vec()),
        ("method HEAD", preflight_headers(SITE, "HEAD").to_vec()),
        ("method lower case", preflight_headers(SITE, "get").to_vec()),
        ("method list", preflight_headers(SITE, "GET, POST").to_vec()),
        (
            "custom header",
            [
                &base[..],
                &[("Access-Control-Request-Headers", "authorization")],
            ]
            .concat(),
        ),
        (
            "custom header among safe ones",
            [
                &base[..],
                &[("Access-Control-Request-Headers", "accept, x-kapi-csrf")],
            ]
            .concat(),
        ),
        (
            "private network",
            [
                &base[..],
                &[("Access-Control-Request-Private-Network", "true")],
            ]
            .concat(),
        ),
        ("no origin match twice", {
            let mut v = base.to_vec();
            v.push(("Origin", SITE));
            v
        }),
    ];
    for (label, headers) in cases {
        let reply = world.send("OPTIONS", "/public/now", &headers, None).await;
        assert_eq!(reply.status, 405, "{label}");
        assert_eq!(reply.header("allow").as_deref(), Some("GET"), "{label}");
        assert_eq!(
            reply.json(),
            json!({"detail": "yöntem desteklenmiyor", "code": "METHOD_NOT_ALLOWED"}),
            "{label}"
        );
        assert!(cors_headers(&reply).is_empty(), "{label}");
    }
    // Host allowlist still applies to a preflight
    let evil = world
        .send(
            "OPTIONS",
            "/public/now",
            &[
                ("Host", "evil.invalid"),
                ("Origin", SITE),
                ("Access-Control-Request-Method", "GET"),
            ],
            None,
        )
        .await;
    assert_eq!(evil.status, 400);
    assert!(cors_headers(&evil).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn error_answers_carry_the_grant_and_locked_equals_closed() {
    let origin = [("Origin", SITE)];
    // locked vault: 404 with the grant
    let world = cors_world(&[SITE]);
    let locked = world.send("GET", "/public/now", &origin, None).await;
    assert_eq!(locked.status, 404);
    assert_eq!(
        locked.header("access-control-allow-origin").as_deref(),
        Some(SITE)
    );
    // unlocked but public closed: the same status and body, the same grant
    world.unlock().await;
    world.seed();
    let admin = admin_token(&world);
    let closed = world.send("GET", "/public/now", &origin, None).await;
    assert_eq!(
        (closed.status, closed.body.clone()),
        (404, locked.body.clone())
    );
    let (mut a, mut b) = (cors_headers(&closed), cors_headers(&locked));
    a.sort();
    b.sort();
    assert_eq!(a, b);
    // a wrong method is the existing 405 (+ Allow), still readable by the page
    let post = world.send("POST", "/public/now", &origin, None).await;
    assert_eq!(post.status, 405);
    assert_eq!(post.header("allow").as_deref(), Some("GET"));
    assert_eq!(
        post.header("access-control-allow-origin").as_deref(),
        Some(SITE)
    );
    // 429 from the timeline budget: grant + readable Retry-After
    set_public_enabled(&world, &admin, true).await;
    let mut limited = None;
    for _ in 0..8 {
        let reply = world.send("GET", "/public/timeline", &origin, None).await;
        if reply.status == 429 {
            limited = Some(reply);
            break;
        }
    }
    let limited = limited.expect("the burst of 4 is exhausted");
    assert_eq!(limited.header("retry-after").as_deref(), Some("1"));
    assert_eq!(
        limited.header("access-control-allow-origin").as_deref(),
        Some(SITE)
    );
    assert_eq!(
        limited.header("access-control-expose-headers").as_deref(),
        Some("Retry-After")
    );
    assert_no_credentials(&limited);
    // a wrong Host is still refused, and says nothing about the data
    let evil = world
        .send(
            "GET",
            "/public/now",
            &[("Origin", SITE), ("Host", "evil.invalid")],
            None,
        )
        .await;
    assert_eq!(evil.status, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_outside_public_ever_gets_a_cors_header() {
    let world = cors_world(&[SITE]);
    world.unlock().await;
    world.seed();
    let t = world.tokens();
    open_public(&world, &[]).await;
    let bearer = [("Origin", SITE), ("Authorization", t.read.as_str())];
    for (method, path) in [
        ("GET", "/v1/now"),
        ("GET", "/v1/timeline"),
        ("GET", "/v1/usage"),
        ("GET", "/v1/views"),
        ("GET", "/v1/status"),
        ("GET", "/health"),
        ("POST", "/v1/unlock"),
        ("GET", "/v1/panel/session"),
        ("GET", "/panel"),
        ("GET", "/app"),
        ("GET", "/app/"),
        ("GET", "/v1/media/events/event-000001"),
        ("GET", "/apis/listenbrainz/1/validate-token"),
        ("GET", "/nope"),
        ("GET", "/publicx/now"),
        ("GET", "/public"),
    ] {
        let reply = world.send(method, path, &bearer, None).await;
        assert!(cors_headers(&reply).is_empty(), "{method} {path}");
        assert!(!vary_has_origin(&reply), "{method} {path}");
    }
    // preflights outside /public get no grant, whatever the origin
    for path in [
        "/v1/now",
        "/v1/timeline",
        "/health",
        "/panel",
        "/app",
        "/v1/tokens",
        "/nope",
    ] {
        let reply = world
            .send("OPTIONS", path, &preflight_headers(SITE, "GET"), None)
            .await;
        assert!(cors_headers(&reply).is_empty(), "{path}");
        assert_ne!(reply.status, 204, "{path}");
    }
    // a percent-encoded or dotted detour does not turn another path into a public one
    for path in ["/v1/%2e%2e/public/now", "/v1/../public/now"] {
        let reply = world.send("GET", path, &bearer, None).await;
        assert!(cors_headers(&reply).is_empty(), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_list_changes_nothing_anywhere() {
    let world = cors_world(&[]);
    world.unlock().await;
    world.seed();
    let t = world.tokens();
    open_public(&world, &[]).await;
    let origin = [("Origin", SITE)];
    for path in [
        "/public/now",
        "/public/timeline",
        "/public/usage",
        "/public/nope",
    ] {
        let reply = world.send("GET", path, &origin, None).await;
        assert!(cors_headers(&reply).is_empty(), "{path}");
        assert!(reply.header("vary").is_none(), "{path}");
        let reply = world
            .send("OPTIONS", path, &preflight_headers(SITE, "GET"), None)
            .await;
        // 405 for a known route (any vault state), 404 for an unknown one
        assert_eq!(
            reply.status,
            if path == "/public/nope" { 404 } else { 405 },
            "{path}"
        );
        assert!(cors_headers(&reply).is_empty(), "{path}");
        assert!(reply.header("vary").is_none(), "{path}");
    }
    let v1 = world
        .send(
            "GET",
            "/v1/now",
            &[("Origin", SITE), ("Authorization", t.read.as_str())],
            None,
        )
        .await;
    assert_eq!(v1.status, 200);
    assert!(cors_headers(&v1).is_empty());
    // a locked vault with an empty list: the same fixed 405 as an unlocked one, no header
    let locked = World::new();
    let reply = locked
        .send(
            "OPTIONS",
            "/public/now",
            &preflight_headers(SITE, "GET"),
            None,
        )
        .await;
    assert_eq!(reply.status, 405);
    assert!(cors_headers(&reply).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_without_usage_kinds_scans_nothing_and_still_validates() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let t = world.tokens();
    // personal view with no usage kind: `[]` for every valid shape, 400 for an invalid one
    let live = world.live();
    let view = world
        .app
        .state
        .views(&live)
        .create("keine", &["listen"], &["listening"], &[], false)
        .unwrap();
    let bare = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&live)
            .create_token("keine", &["read"], &view.id)
            .unwrap()
    );
    let bare = [("Authorization", bare.as_str())];
    for path in [
        "/v1/usage",
        "/v1/usage?group=hour",
        "/v1/usage?kind=app",
        "/v1/usage?device_id=x",
    ] {
        let reply = world.send("GET", path, &bare, None).await;
        assert_eq!((reply.status, reply.json()), (200, json!([])), "{path}");
    }
    for path in [
        "/v1/usage?kind=nope",
        "/v1/usage?device_id=%07",
        "/v1/usage?group=day",
        "/v1/usage?limit=0",
        "/v1/usage?start=2026-11-16T00:00:00Z&end=2026-11-15T00:00:00Z",
    ] {
        let reply = world.send("GET", path, &bare, None).await;
        assert_eq!(reply.status, 400, "{path}");
    }
    // the owner still sees the rows that view hides
    let owner = world
        .send(
            "GET",
            "/v1/usage",
            &[("Authorization", t.read.as_str())],
            None,
        )
        .await;
    assert_eq!(owner.status, 200);
    assert!(!owner.json().as_array().unwrap().is_empty());
    // the default public view (no usage kind): [] for a valid query, 400 for a bad one; with a
    // usage kind the rows come back (four requests: the whole burst of the usage budget)
    assert_eq!(
        world.send("GET", "/public/usage", &[], None).await.status,
        404
    );
    open_public(&world, &[]).await;
    let none = world
        .send("GET", "/public/usage?group=hour", &[], None)
        .await;
    assert_eq!((none.status, none.json()), (200, json!([])));
    let bad = world
        .send("GET", "/public/usage?kind=nope", &[], None)
        .await;
    assert_eq!(bad.status, 400);
    open_public(&world, &["app"]).await;
    let rows = world.send("GET", "/public/usage", &[], None).await;
    assert_eq!(rows.status, 200);
    assert_eq!(rows.json().as_array().unwrap().len(), 1);
    assert_eq!(rows.json()[0]["kind"], "app");
}

#[tokio::test(flavor = "multi_thread")]
async fn public_usage_has_its_own_budget_like_the_timeline() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let admin = open_public(&world, &["app"]).await;
    // token bucket: burst 4 (+ at most one refill), then 429 + Retry-After 1, never queued
    let mut ok = 0;
    let mut limited = 0;
    for _ in 0..8 {
        let reply = world.send("GET", "/public/usage", &[], None).await;
        match reply.status {
            200 => ok += 1,
            429 => {
                limited += 1;
                assert_eq!(reply.header("retry-after").as_deref(), Some("1"));
                assert_eq!(
                    reply.json(),
                    json!({"detail": "çok fazla deneme", "code": "RATE_LIMITED"})
                );
            }
            other => panic!("unexpected {other}"),
        }
    }
    assert!(
        (4..=5).contains(&ok) && ok + limited == 8,
        "{ok} ok, {limited} limited"
    );
    // the other public reads have their own budgets
    assert_eq!(
        world.send("GET", "/public/now", &[], None).await.status,
        200
    );
    assert_eq!(
        world
            .send("GET", "/public/timeline", &[], None)
            .await
            .status,
        200
    );
    // closing the view keeps the 404 even with an empty bucket
    set_public_enabled(&world, &admin, false).await;
    assert_eq!(
        world.send("GET", "/public/usage", &[], None).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn public_hourly_usage_is_capped_to_31_days_while_the_owner_keeps_366() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let admin = open_public(&world, &["app"]).await;
    let owner = [("Authorization", admin.as_str())];
    let day = |s: &str| format!("2026-01-01T00:00:00Z&end={s}");
    let long = format!(
        "/public/usage?group=hour&start={}",
        day("2026-03-01T00:00:00Z")
    );
    let ok = format!(
        "/public/usage?group=hour&start={}",
        day("2026-01-31T00:00:00Z")
    );
    let total = format!(
        "/public/usage?group=total&start={}",
        day("2026-12-01T00:00:00Z")
    );
    assert_eq!(world.send("GET", &long, &[], None).await.status, 400);
    assert_eq!(world.send("GET", &ok, &[], None).await.status, 200);
    // totals keep the general 366 day range
    assert_eq!(world.send("GET", &total, &[], None).await.status, 200);
    // the owner route is unchanged
    let v1 = long.replace("/public/", "/v1/");
    assert_eq!(world.send("GET", &v1, &owner, None).await.status, 200);
}
