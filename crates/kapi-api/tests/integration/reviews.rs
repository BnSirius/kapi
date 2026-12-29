//! End-to-end integration tests for show, movie & game reviews + E2EE `review.set` sync +
//! VDS public reviews showcase (`GET /reviews`, `/reviews/app.js`, `/reviews/style.css`,
//! `GET /public/reviews`, `GET|PUT|DELETE /v1/reviews*`). Synthetic vaults only.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::contract::{load, Contract};
use common::*;
use http_body_util::BodyExt;
use kapi_api::review_routes::SHOWCASE_CSP;
use kapi_model::Utc;
use kapi_store::reviews::{self, Kind, UpsertInput, Visibility};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{
    PushFail, PushKind, PushMethod, PushReply, PushRequest, PushTransport, SyncWorker, SystemClock,
    WorkerConfig,
};
use serde_json::json;
use std::sync::{Arc, Mutex};

const DESKTOP_ID: &str = "00000000-0000-4000-8000-0000000000b1";
const PACKET_CT: &str = "application/vnd.kapi.sync-packet";

async fn open_public(world: &World, admin: &str, enabled: bool) {
    let body = json!({
        "name": "Public",
        "event_types": ["listen", "watch", "read", "game"],
        "now_slots": ["listening"],
        "usage_kinds": [],
        "enabled": enabled,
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

async fn seed_public_reviews_with_rules(world: &World, admin: &str) {
    for (path, body) in [
        (
            "/v1/reviews/show/tmdb:100",
            json!({
                "title": "Engelli Dizi",
                "rating": 10,
                "body": "Bu dizi public görünüm kuralıyla gizlenecek.",
                "visibility": "public",
            }),
        ),
        (
            "/v1/reviews/game/steam:1245620",
            json!({
                "title": "Yıldız Oyunu",
                "rating": 9,
                "body": "Final sahnesi şaşırtıcıydı.",
                "spoiler": true,
                "visibility": "public",
            }),
        ),
        (
            "/v1/reviews/movie/tmdb:550",
            json!({
                "title": "Açık Film",
                "rating": 7,
                "body": "Kısa film notu.",
                "spoiler": false,
                "visibility": "public",
            }),
        ),
        (
            "/v1/reviews/game/steam:999",
            json!({
                "title": "Engelli Oyun",
                "rating": 8,
                "body": "Oyun kuralı engeli.",
                "visibility": "public",
            }),
        ),
    ] {
        let reply = world
            .send("PUT", path, &[("Authorization", admin)], Some(body))
            .await;
        assert_eq!(
            reply.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        world.advance(5);
    }
    open_public(world, admin, true).await;
    for (field, value) in [("show", "engelli dizi"), ("game", "ENGELLİ OYUN")] {
        let r = world
            .send(
                "POST",
                "/v1/views/public/rules",
                &[("Authorization", admin)],
                Some(json!({"field": field, "value": value})),
            )
            .await;
        assert_eq!(r.status, 201);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn default_visibility_is_private_and_never_leaks_to_public_or_restricted_views() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();
    let restricted = tokens.private.as_str();

    // PUT without `visibility` MUST default to `private`.
    let put_body = json!({
        "title": "Özel Dizi",
        "rating": 9,
        "body": "Yalnızca kendi arşivim için not.",
        "spoiler": false,
    });
    contract.check_request("PUT", "/v1/reviews/{kind}/{item_key}", &put_body);
    let reply = world
        .send(
            "PUT",
            "/v1/reviews/show/tmdb:1399",
            &[("Authorization", admin)],
            Some(put_body),
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("PUT", "/v1/reviews/{kind}/{item_key}", &reply);
    assert_eq!(reply.json()["visibility"], "private");
    assert_eq!(reply.json()["kind"], "show");
    assert_eq!(reply.json()["item_key"], "tmdb:1399");

    // Owner sees it in list and detail.
    let list = world
        .send("GET", "/v1/reviews", &[("Authorization", read)], None)
        .await;
    assert_eq!(list.status, 200);
    contract.check("GET", "/v1/reviews", &list);
    assert_eq!(list.json()["items"].as_array().unwrap().len(), 1);
    let detail = world
        .send(
            "GET",
            "/v1/reviews/show/tmdb:1399",
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(detail.status, 200);
    contract.check("GET", "/v1/reviews/{kind}/{item_key}", &detail);

    // Restricted view MUST NOT see private reviews in list or detail, and cannot ask for private.
    let r_list = world
        .send("GET", "/v1/reviews", &[("Authorization", restricted)], None)
        .await;
    assert_eq!(r_list.status, 200);
    contract.check("GET", "/v1/reviews", &r_list);
    assert_eq!(r_list.json()["items"].as_array().unwrap().len(), 0);

    let r_priv = world
        .send(
            "GET",
            "/v1/reviews?visibility=private",
            &[("Authorization", restricted)],
            None,
        )
        .await;
    assert_eq!(r_priv.status, 403);
    contract.check("GET", "/v1/reviews", &r_priv);

    let r_detail = world
        .send(
            "GET",
            "/v1/reviews/show/tmdb:1399",
            &[("Authorization", restricted)],
            None,
        )
        .await;
    assert_eq!(r_detail.status, 404);
    contract.check("GET", "/v1/reviews/{kind}/{item_key}", &r_detail);

    // Enable public view: private review STILL never leaks into /public/reviews.
    open_public(&world, admin, true).await;
    let pub_list = world.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_list.status, 200);
    contract.check("GET", "/public/reviews", &pub_list);
    assert_eq!(pub_list.json()["items"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn public_gate_view_rules_spoiler_sorting_and_tombstone_delete() {
    let contract = Contract { doc: load() };
    let world = World::new();

    // While locked: /public/reviews and /reviews* are all 404; /reviews* keep strict CSP.
    for path in [
        "/public/reviews",
        "/reviews",
        "/reviews/",
        "/reviews/app.js",
        "/reviews/style.css",
    ] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 404, "locked {path}");
        if path.starts_with("/reviews") {
            assert_eq!(
                reply.header("content-security-policy").as_deref(),
                Some(SHOWCASE_CSP)
            );
        }
    }

    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // Unlocked, public view still disabled (default) -> 404 for both API and showcase.
    for path in [
        "/public/reviews",
        "/reviews",
        "/reviews/",
        "/reviews/app.js",
        "/reviews/style.css",
    ] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 404, "disabled {path}");
    }
    // Wrong method on /public/reviews and /reviews returns 405 Allow: GET regardless of state.
    for path in ["/public/reviews", "/reviews"] {
        let reply = world.send("POST", path, &[], None).await;
        assert_eq!(reply.status, 405, "{path}");
        assert_eq!(reply.header("allow").as_deref(), Some("GET"));
    }

    // Add four public reviews and open public view with rules blocking two of them.
    seed_public_reviews_with_rules(&world, admin).await;

    // /public/reviews returns only the two allowed public reviews, newest first by default,
    // with ZERO internal fields (`by`, `device_id`, `tombstone`, `changed_at`, `visibility`).
    let pub_default = world.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_default.status, 200);
    contract.check("GET", "/public/reviews", &pub_default);
    let items = pub_default.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["item_key"], "tmdb:550");
    assert_eq!(items[1]["item_key"], "steam:1245620");
    assert_eq!(items[1]["spoiler"], true);
    for item in &items {
        let obj = item.as_object().unwrap();
        for forbidden in ["by", "device_id", "tombstone", "changed_at", "visibility"] {
            assert!(!obj.contains_key(forbidden), "leaked {forbidden}");
        }
    }

    // Delete (tombstone) removes the public review immediately from /public/reviews and /v1/reviews.
    let del = world
        .send(
            "DELETE",
            "/v1/reviews/game/steam:1245620",
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del.status, 204);
    contract.check("DELETE", "/v1/reviews/{kind}/{item_key}", &del);

    let after = world.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(after.status, 200);
    let remaining = after.json()["items"].as_array().unwrap().clone();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["item_key"], "tmdb:550");

    let gone = world
        .send(
            "GET",
            "/v1/reviews/game/steam:1245620",
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(gone.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn public_reviews_sorting_kind_filter_and_cursor_pagination() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    seed_public_reviews_with_rules(&world, tokens.admin.as_str()).await;

    // Sort by rating -> 9 comes before 7.
    let by_rating = world
        .send("GET", "/public/reviews?sort=rating", &[], None)
        .await;
    assert_eq!(by_rating.status, 200);
    contract.check("GET", "/public/reviews", &by_rating);
    let rated = by_rating.json()["items"].as_array().unwrap().clone();
    assert_eq!(rated[0]["item_key"], "steam:1245620");
    assert_eq!(rated[1]["item_key"], "tmdb:550");

    // Kind filter -> only game.
    let games = world
        .send("GET", "/public/reviews?kind=game", &[], None)
        .await;
    assert_eq!(games.status, 200);
    let g_items = games.json()["items"].as_array().unwrap().clone();
    assert_eq!(g_items.len(), 1);
    assert_eq!(g_items[0]["item_key"], "steam:1245620");

    // Pagination with limit=1 + cursor.
    let page1 = world
        .send("GET", "/public/reviews?limit=1", &[], None)
        .await;
    assert_eq!(page1.status, 200);
    let p1 = page1.json();
    assert_eq!(p1["items"].as_array().unwrap().len(), 1);
    let cursor = p1["next_cursor"].as_str().expect("next_cursor");
    let page2 = world
        .send(
            "GET",
            &format!("/public/reviews?limit=1&cursor={cursor}"),
            &[],
            None,
        )
        .await;
    assert_eq!(page2.status, 200);
    let p2 = page2.json();
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert_ne!(p1["items"][0]["item_key"], p2["items"][0]["item_key"]);
    assert!(p2["next_cursor"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn public_reviews_query_validation_and_book_kind() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();
    seed_public_reviews_with_rules(&world, admin).await;

    // Book kind is accepted and returns an empty list when none are public.
    let book_ok = world
        .send("GET", "/public/reviews?kind=book", &[], None)
        .await;
    assert_eq!(book_ok.status, 200);
    assert_eq!(book_ok.json()["items"].as_array().unwrap().len(), 0);

    // Strict input & query validation (P.3).
    for bad_query in [
        "/public/reviews?unknown=1",
        "/public/reviews?kind=podcast",
        "/public/reviews?limit=101",
        "/v1/reviews?bogus=1",
        "/v1/reviews?limit=201",
    ] {
        let headers: &[(&str, &str)] = if bad_query.starts_with("/v1/") {
            &[("Authorization", read)]
        } else {
            &[]
        };
        let r = world.send("GET", bad_query, headers, None).await;
        assert_eq!(r.status, 400, "{bad_query}");
        assert_eq!(r.json()["code"], "QUERY_INVALID", "{bad_query}");
    }

    let empty_review = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:777",
            &[("Authorization", admin)],
            Some(json!({"title": "Boş"})),
        )
        .await;
    assert_eq!(empty_review.status, 400);
    assert_eq!(empty_review.json()["code"], "FIELD_INVALID");

    let extra_field = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:777",
            &[("Authorization", admin)],
            Some(json!({"title": "A", "rating": 5, "extra": true})),
        )
        .await;
    assert_eq!(extra_field.status, 400);
    assert_eq!(extra_field.json()["code"], "FIELD_UNKNOWN");

    // Duplicate query parameters follow kapi's global last-value-wins contract (fresh bucket).
    let world2 = World::new();
    world2.unlock().await;
    let admin2 = world2.tokens().admin;
    seed_public_reviews_with_rules(&world2, &admin2).await;
    let dup = world2
        .send("GET", "/public/reviews?kind=game&kind=movie", &[], None)
        .await;
    assert_eq!(dup.status, 200);
    assert!(dup.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["kind"] == "movie"));
}

#[tokio::test(flavor = "multi_thread")]
async fn public_reviews_admission_limits_burst_and_preserves_404_when_closed() {
    let world = World::new();
    world.unlock().await;
    let admin = world.tokens().admin;
    open_public(&world, &admin, true).await;

    // Token bucket: burst 4 (+ at most one refill), then 429 + Retry-After: 1.
    let mut ok = 0;
    let mut limited = 0;
    for _ in 0..8 {
        let reply = world.send("GET", "/public/reviews", &[], None).await;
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

    // Other public reads keep independent budgets.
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

    // Closing the public view keeps 404 even when the bucket is empty.
    open_public(&world, &admin, false).await;
    assert_eq!(
        world.send("GET", "/public/reviews", &[], None).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn restricted_view_reviews_enforce_visible_event_types() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    // Seed one public review of every kind.
    for (path, title) in [
        ("/v1/reviews/show/tmdb:11", "Public Show"),
        ("/v1/reviews/movie/tmdb:22", "Public Movie"),
        ("/v1/reviews/game/steam:33", "Public Game"),
        ("/v1/reviews/book/hc:44", "Public Book"),
    ] {
        let r = world
            .send(
                "PUT",
                path,
                &[("Authorization", admin)],
                Some(json!({
                    "title": title,
                    "rating": 8,
                    "body": "Herkese açık.",
                    "visibility": "public",
                })),
            )
            .await;
        assert_eq!(r.status, 200);
    }

    // Create a listen-only view token and a watch-only view token.
    let make_view_token = |name: &'static str, types: &'static [&'static str]| {
        let world = &world;
        async move {
            let vr = world
                .send(
                    "POST",
                    "/v1/views",
                    &[("Authorization", admin)],
                    Some(json!({
                        "name": name,
                        "event_types": types,
                        "now_slots": [],
                        "usage_kinds": [],
                        "show_device_names": false,
                    })),
                )
                .await;
            assert_eq!(vr.status, 201);
            let vid = vr.json()["id"].as_str().unwrap().to_owned();
            let tr = world
                .send(
                    "POST",
                    "/v1/tokens",
                    &[("Authorization", admin)],
                    Some(json!({"name": format!("{name}-tok"), "scopes": ["read"], "view": vid})),
                )
                .await;
            assert_eq!(tr.status, 201);
            format!("Bearer {}", tr.json()["token"].as_str().unwrap())
        }
    };
    let listen_tok = make_view_token("listen-only", &["listen"]).await;
    let watch_tok = make_view_token("watch-only", &["watch"]).await;

    // Listen-only view sees zero reviews on list and 404 on every detail path.
    let listen_list = world
        .send(
            "GET",
            "/v1/reviews",
            &[("Authorization", listen_tok.as_str())],
            None,
        )
        .await;
    assert_eq!(listen_list.status, 200);
    assert!(listen_list.json()["items"].as_array().unwrap().is_empty());
    for path in [
        "/v1/reviews/show/tmdb:11",
        "/v1/reviews/movie/tmdb:22",
        "/v1/reviews/game/steam:33",
        "/v1/reviews/book/hc:44",
    ] {
        let r = world
            .send("GET", path, &[("Authorization", listen_tok.as_str())], None)
            .await;
        assert_eq!(r.status, 404, "listen-only must not read {path}");
    }

    // Watch-only view sees show & movie, but never game or book.
    let watch_list = world
        .send(
            "GET",
            "/v1/reviews",
            &[("Authorization", watch_tok.as_str())],
            None,
        )
        .await;
    assert_eq!(watch_list.status, 200);
    let watch_json = watch_list.json();
    let watch_kinds: Vec<&str> = watch_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(watch_kinds.len(), 2);
    assert!(watch_kinds.contains(&"show"));
    assert!(watch_kinds.contains(&"movie"));
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/reviews/show/tmdb:11",
                &[("Authorization", watch_tok.as_str())],
                None
            )
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/reviews/game/steam:33",
                &[("Authorization", watch_tok.as_str())],
                None
            )
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/reviews/book/hc:44",
                &[("Authorization", watch_tok.as_str())],
                None
            )
            .await
            .status,
        404
    );

    // Public view with only `["listen", "watch"]` must not expose game or book reviews.
    let pub_update = world
        .send(
            "PUT",
            "/v1/views/public",
            &[("Authorization", admin)],
            Some(json!({
                "name": "Public",
                "event_types": ["listen", "watch"],
                "now_slots": ["listening"],
                "usage_kinds": [],
                "enabled": true,
            })),
        )
        .await;
    assert_eq!(pub_update.status, 200);
    let pub_list = world.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_list.status, 200);
    let pub_json = pub_list.json();
    let pub_kinds: Vec<&str> = pub_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(pub_kinds.len(), 2);
    assert!(pub_kinds.contains(&"show"));
    assert!(pub_kinds.contains(&"movie"));
}

#[tokio::test(flavor = "multi_thread")]
async fn public_showcase_serves_strict_csp_assets_with_zero_external_refs() {
    let world = World::new();
    world.unlock().await;
    let admin = world.tokens().admin;
    open_public(&world, &admin, true).await;

    for (path, expected_ct) in [
        ("/reviews", "text/html; charset=utf-8"),
        ("/reviews/", "text/html; charset=utf-8"),
        ("/reviews/app.js", "text/javascript; charset=utf-8"),
        ("/reviews/style.css", "text/css; charset=utf-8"),
    ] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 200, "{path}");
        assert_eq!(reply.header("content-type").as_deref(), Some(expected_ct));
        assert_eq!(
            reply.header("content-security-policy").as_deref(),
            Some(SHOWCASE_CSP)
        );
        assert_eq!(reply.header("x-frame-options").as_deref(), Some("DENY"));
        assert_eq!(
            reply.header("x-content-type-options").as_deref(),
            Some("nosniff")
        );
        assert_eq!(
            reply.header("referrer-policy").as_deref(),
            Some("no-referrer")
        );
        let text = std::str::from_utf8(&reply.body).expect("utf-8 asset");
        // Zero CDN / external links
        assert!(!text.contains("http://"), "{path} must have no http://");
        assert!(!text.contains("https://"), "{path} must have no https://");
        if path.starts_with("/reviews") && !path.ends_with(".js") && !path.ends_with(".css") {
            assert!(text.contains("/reviews/app.js"));
            assert!(text.contains("/reviews/style.css"));
            assert!(!text.contains("onclick="));
        }
        if path == "/reviews/app.js" {
            assert!(text.contains("/public/reviews"));
            assert!(!text.contains("innerHTML"));
            assert!(text.contains("revealSpoiler"));
        }
    }
}

/// Captures sealed packets emitted by a desktop SyncWorker so we can POST them into VDS.
#[derive(Default)]
struct Capture(Mutex<Vec<Vec<u8>>>);
impl PushTransport for Capture {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Get {
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        if req.path == PushKind::Packet.path() {
            if let Some(body) = req.body {
                self.0.lock().unwrap().push(body.to_vec());
            }
            return Ok(PushReply {
                status: 200,
                body: br#"{"receipt":null}"#.to_vec(),
                retry_after: None,
            });
        }
        Ok(PushReply {
            status: 200,
            body: Vec::new(),
            retry_after: None,
        })
    }
}

async fn post_packet(world: &World, bytes: Vec<u8>) {
    let request = Request::builder()
        .method("POST")
        .uri("/v1/sync/packets")
        .header(header::HOST, "127.0.0.1:8765")
        .header(header::CONTENT_TYPE, PACKET_CT)
        .body(Body::from(bytes))
        .unwrap();
    let response = world
        .app
        .handle(request, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        200,
        "packet push failed: {}",
        String::from_utf8_lossy(&body)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e2ee_review_set_round_trip_syncs_visibility_lww_and_tombstone_to_vds() {
    // 1. Desktop (owner) vault creates sync group.
    let desktop_dir = tempfile::tempdir().unwrap();
    let (desktop_vault, recovery) = Vault::create(
        desktop_dir.path().join("data"),
        "synthetic-desktop-pass",
        KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    let desktop_db = Arc::new(
        Database::open_with(
            desktop_vault.clone(),
            desktop_vault.data_dir().join("kapi.db"),
            &|| Ok(DESKTOP_ID.to_owned()),
        )
        .unwrap(),
    );
    let recovery_key = desktop_vault
        .verified_recovery_key(&recovery.to_string())
        .unwrap();
    desktop_db
        .transaction(|c| {
            control::create_group_in(c, &recovery_key, control::Role::Desktop, Utc::now())?;
            sync_state::start_baselines(c, Utc::now())
        })
        .unwrap();

    // 2. VDS vault joins the sync group with HTTPS push receiver enabled.
    let vds = World::with(Options {
        configure: Some(Box::new(|cfg| {
            cfg.set_role(kapi_api::role::Role::Server, None);
            cfg.sync.receiver_limits = kapi_sync_io::PushLimits::default();
        })),
        ..Options::default()
    });
    vds.unlock().await;
    let vds_db = vds.live().db.clone();
    {
        let now = Utc::now();
        let invite = pairing::owner_create_invite(&desktop_db, now).unwrap();
        let started =
            pairing::join_begin(&vds_db, &invite.text, &invite.owner_fingerprint, "VDS", now)
                .unwrap();
        let info = pairing::owner_open_request(&desktop_db, &started.request, now).unwrap();
        let offer = pairing::owner_approve(
            &desktop_db,
            &info.pair_id,
            &started.sign_fingerprint,
            true,
            now,
        )
        .unwrap();
        let confirm = pairing::join_confirm(&vds_db, &offer, now).unwrap();
        let done = pairing::owner_finalize(&desktop_db, &confirm, now).unwrap();
        pairing::join_finish(&vds_db, &done.complete, now).unwrap();
    }
    kapi_store::views::ViewStore::new(&vds_db)
        .update(
            "public",
            "Public",
            &["listen", "watch", "read", "game"],
            &[],
            &[],
            Some(true),
            true,
        )
        .unwrap();

    let capture = Arc::new(Capture::default());
    desktop_db
        .transaction(|c| {
            sync_state::set_push_target(
                c,
                &PushTarget {
                    url: "https://vds.invalid".into(),
                    server_device_id: DEVICE.into(),
                },
            )
        })
        .unwrap();
    let mut last_seq: i64 = 0;
    let mut flush_to_vds = |capture: &Arc<Capture>| {
        let mut worker = SyncWorker::new(
            desktop_db.clone(),
            Arc::new(SystemClock),
            WorkerConfig {
                export_wait: std::time::Duration::ZERO,
                push: Some(kapi_sync_io::worker::PushHandle(
                    capture.clone() as Arc<dyn PushTransport>
                )),
                ..WorkerConfig::default()
            },
        );
        worker.tick();
        capture.0.lock().unwrap().clear();
        let rows = desktop_db
            .read(|c| {
                c.all(
                    "SELECT first_seq, packet FROM sync_packets WHERE first_seq > ?1 ORDER BY first_seq",
                    [last_seq],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
                )
            })
            .unwrap();
        if let Some((seq, _)) = rows.last() {
            last_seq = *seq;
        }
        rows.into_iter().map(|(_, p)| p).collect::<Vec<_>>()
    };

    // 3. Desktop writes a PRIVATE review -> syncs to VDS, stays hidden from VDS /public/reviews!
    let t1 = "2026-11-20T10:00:00.000000Z";
    desktop_db
        .transaction(|c| {
            reviews::upsert(
                c,
                &UpsertInput {
                    kind: Kind::Game,
                    item_key: "steam:1245620".into(),
                    title: "Senkron Oyun".into(),
                    rating: Some(9),
                    body: "Önce gizli taslak.".into(),
                    spoiler: false,
                    visibility: Visibility::Private,
                },
                t1,
            )
        })
        .unwrap();
    for pkt in flush_to_vds(&capture) {
        post_packet(&vds, pkt).await;
    }
    let pub_reply = vds.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_reply.status, 200);
    assert_eq!(pub_reply.json()["items"].as_array().unwrap().len(), 0);
    // Owner on VDS DOES see the synced private review.
    let vds_owner = vds
        .send(
            "GET",
            "/v1/reviews/game/steam:1245620",
            &[("Authorization", vds.tokens().read.as_str())],
            None,
        )
        .await;
    assert_eq!(vds_owner.status, 200);
    assert_eq!(vds_owner.json()["visibility"], "private");

    // 4. Desktop flips visibility to PUBLIC -> syncs to VDS -> appears on VDS /public/reviews!
    let t2 = "2026-11-20T11:00:00.000000Z";
    desktop_db
        .transaction(|c| {
            reviews::upsert(
                c,
                &UpsertInput {
                    kind: Kind::Game,
                    item_key: "steam:1245620".into(),
                    title: "Senkron Oyun".into(),
                    rating: Some(10),
                    body: "Artık herkese açık inceleme.".into(),
                    spoiler: true,
                    visibility: Visibility::Public,
                },
                t2,
            )
        })
        .unwrap();
    for pkt in flush_to_vds(&capture) {
        post_packet(&vds, pkt).await;
    }
    let pub_reply = vds.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_reply.status, 200);
    let items = pub_reply.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["rating"], 10);
    assert_eq!(items[0]["spoiler"], true);

    // 5. Desktop deletes (tombstone) -> syncs to VDS -> disappears from VDS /public/reviews!
    let t3 = "2026-11-20T12:00:00.000000Z";
    desktop_db
        .transaction(|c| reviews::delete(c, Kind::Game, "steam:1245620", t3))
        .unwrap();
    for pkt in flush_to_vds(&capture) {
        post_packet(&vds, pkt).await;
    }
    let pub_reply = vds.send("GET", "/public/reviews", &[], None).await;
    assert_eq!(pub_reply.status, 200);
    assert_eq!(pub_reply.json()["items"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn review_gates_precede_query_validation_and_limits() {
    let app = World::new();
    app.unlock().await;
    let tokens = app.tokens();
    let owner_admin = tokens.admin.as_str();
    let owner_read = tokens.read.as_str();

    // 1. Built-in public view is disabled by default: bad query must still return 404 (no vault state leak).
    let pub_bad = app.send("GET", "/public/reviews?kind=bad", &[], None).await;
    assert_eq!(pub_bad.status, 404);
    let pub_extra = app.send("GET", "/public/reviews?x=1", &[], None).await;
    assert_eq!(pub_extra.status, 404);

    // 2. Unauthenticated / non-owner calls with invalid body or query must fail auth/owner gate before 400.
    let unauth_put = app
        .send("PUT", "/v1/reviews/movie/tmdb:1", &[], Some(json!({})))
        .await;
    assert_eq!(unauth_put.status, 401);

    let unauth_list = app.send("GET", "/v1/reviews?kind=bad", &[], None).await;
    assert_eq!(unauth_list.status, 401);

    // Read-only token calling PUT with invalid body gets 403/404 from auth/owner gate, never 400.
    let readonly_put = app
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:1",
            &[("Authorization", owner_read)],
            Some(json!({})),
        )
        .await;
    assert_ne!(readonly_put.status, 400);

    // 3. Multi-byte UTF-8 title (200 chars) + body (8000 chars) exceeds 32 KiB and succeeds under 64 KiB limit.
    let long_title = "🎬".repeat(200);
    let long_body = "🎬".repeat(8000);
    let ok_put = app
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:999",
            &[("Authorization", owner_admin)],
            Some(json!({ "title": long_title, "body": long_body })),
        )
        .await;
    assert_eq!(ok_put.status, 200);

    // 4. Non-ASCII or whitespace item_key is rejected consistently with VDS read path_ok.
    let bad_key = app
        .send(
            "PUT",
            "/v1/reviews/movie/bad%20key",
            &[("Authorization", owner_admin)],
            Some(json!({ "title": "Bad Key" })),
        )
        .await;
    assert_eq!(bad_key.status, 400);
}
