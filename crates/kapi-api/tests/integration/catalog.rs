//! Integration tests for the 4 unified media catalog & local search endpoints:
//! `GET /v1/media/{id}`, `GET /v1/media/{id}/children`, `GET /v1/media/{id}/history`,
//! and `GET /v1/search`. Synthetic vaults only.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_store::catalog::{self, MediaIdentifier, MediaItemInput, MediaKind};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn catalog_endpoints_happy_path_and_contract() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // Seed a show with one episode via the ingest API/store path.
    let ep_event = json!({
        "id": "cat-ep-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "00000000-0000-4000-8000-000000000001",
        "dedup_key": "trakt:cat-ep-1",
        "title": "Chapter One",
        "subtitle": "Severance",
        "started_at": "2026-11-01T20:00:00Z",
        "duration_s": 3000,
        "meta": {
            "type": "episode",
            "show": "Severance",
            "show_tmdb_id": 95396,
            "tmdb_id": 2222,
            "season": 1,
            "episode": 1
        }
    });
    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[kapi_model::Event::from_value(&ep_event).unwrap()])
        .unwrap();

    // Seed an eventless movie too.
    let movie_id = live
        .db
        .transaction(|c| {
            let mut input = MediaItemInput::new(MediaKind::Movie, "Dune");
            input.release_year = Some(2021);
            input.identifiers = vec![MediaIdentifier::new("tmdb", "438631")];
            Ok(catalog::upsert_item(c, &input, 1_700_000_000)?.id)
        })
        .unwrap();

    // Add a private review for Dune.
    let put_review = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:438631",
            &[("Authorization", admin)],
            Some(json!({"title": "Dune", "rating": 9, "body": "Muhteşem sinematografi", "visibility": "private"})),
        )
        .await;
    assert_eq!(put_review.status, 200);

    // 1. GET /v1/media/{id} (movie + review)
    let movie_reply = world
        .send(
            "GET",
            &format!("/v1/media/{movie_id}"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(movie_reply.status, 200);
    contract.check("GET", "/v1/media/{id}", &movie_reply);
    assert_eq!(movie_reply.json()["title"], "Dune");
    assert_eq!(movie_reply.json()["review"]["rating"], 9);

    // 2. GET /v1/media/{id}/children?season=1 on the show
    let show_id: String = live
        .db
        .read(|c| {
            c.one(
                "SELECT media_item_id FROM media_identifiers WHERE scheme = 'tmdb' AND value = 'show:95396'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .unwrap();
    let children_reply = world
        .send(
            "GET",
            &format!("/v1/media/{show_id}/children?season=1"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(children_reply.status, 200);
    contract.check("GET", "/v1/media/{id}/children", &children_reply);
    assert_eq!(children_reply.json()["items"].as_array().unwrap().len(), 1);
    let ep_id = children_reply.json()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. GET /v1/media/{id}/history on the episode
    let history_reply = world
        .send(
            "GET",
            &format!("/v1/media/{ep_id}/history?limit=10"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(history_reply.status, 200);
    contract.check("GET", "/v1/media/{id}/history", &history_reply);
    assert_eq!(history_reply.json()["items"].as_array().unwrap().len(), 1);

    // 4. GET /v1/search?q=dune&kind=movie
    let search_reply = world
        .send(
            "GET",
            "/v1/search?q=dune&kind=movie&limit=10",
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(search_reply.status, 200);
    contract.check("GET", "/v1/search", &search_reply);
    assert_eq!(search_reply.json()["items"].as_array().unwrap().len(), 1);
    assert_eq!(search_reply.json()["reviews"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_view_isolation_auth_and_error_handling() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();
    let restricted = tokens.private.as_str();

    let live = world.app.state.live().unwrap();
    let secret_id = live
        .db
        .transaction(|c| {
            let mut input = MediaItemInput::new(MediaKind::Movie, "Secret Film");
            input.identifiers = vec![MediaIdentifier::new("tmdb", "999999")];
            Ok(catalog::upsert_item(c, &input, 1_700_000_000)?.id)
        })
        .unwrap();

    // Hide "Secret Film" from the restricted view.
    let hide_reply = world
        .send(
            "POST",
            &format!("/v1/views/{}/rules", tokens.private_view),
            &[("Authorization", admin)],
            Some(json!({"field": "title", "value": "Secret Film"})),
        )
        .await;
    assert_eq!(hide_reply.status, 201);

    // Also add a private review for it.
    let put_review = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:999999",
            &[("Authorization", admin)],
            Some(json!({"title": "Secret Film", "rating": 8, "body": "Gizli not", "visibility": "private"})),
        )
        .await;
    assert_eq!(put_review.status, 200);

    // Unauthenticated requests are rejected with 401.
    for path in [
        format!("/v1/media/{secret_id}"),
        format!("/v1/media/{secret_id}/children"),
        format!("/v1/media/{secret_id}/history"),
        "/v1/search?q=secret".to_owned(),
    ] {
        let reply = world.send("GET", &path, &[], None).await;
        assert_eq!(reply.status, 401, "expected 401 for {path}");
    }

    // Restricted view gets 404 on hidden item and empty search results.
    let hidden_detail = world
        .send(
            "GET",
            &format!("/v1/media/{secret_id}"),
            &[("Authorization", restricted)],
            None,
        )
        .await;
    assert_eq!(hidden_detail.status, 404);

    let restricted_search = world
        .send(
            "GET",
            "/v1/search?q=secret",
            &[("Authorization", restricted)],
            None,
        )
        .await;
    assert_eq!(restricted_search.status, 200);
    assert!(restricted_search.json()["items"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(restricted_search.json()["reviews"]
        .as_array()
        .unwrap()
        .is_empty());

    // Owner still sees it.
    let owner_detail = world
        .send(
            "GET",
            &format!("/v1/media/{secret_id}"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(owner_detail.status, 200);

    // Bad query parameters return 400.
    for path in [
        "/v1/search",
        "/v1/search?q=",
        "/v1/search?q=test&unknown=1",
        "/v1/search?q=test&limit=999",
    ] {
        let reply = world
            .send("GET", path, &[("Authorization", read)], None)
            .await;
        assert_eq!(reply.status, 400, "expected 400 for {path}");
    }
    let long_q = "a".repeat(201);
    let too_long = world
        .send(
            "GET",
            &format!("/v1/search?q={long_q}"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(too_long.status, 400);

    // Missing media id returns 404.
    let missing = world
        .send(
            "GET",
            "/v1/media/does-not-exist",
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(missing.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn public_view_without_rules_cannot_see_game_items() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // Verify `public` view has empty rules by default (regression for #1), and enable it so a
    // token can be bound to it.
    let public_view = world
        .send("GET", "/v1/views/public", &[("Authorization", admin)], None)
        .await;
    assert_eq!(public_view.status, 200);
    let pv = public_view.json();
    assert!(pv["rules"].as_array().unwrap().is_empty());
    let enable_reply = world
        .send(
            "PUT",
            "/v1/views/public",
            &[("Authorization", admin)],
            Some(json!({
                "name": pv["name"],
                "event_types": pv["event_types"],
                "now_slots": pv["now_slots"],
                "usage_kinds": pv["usage_kinds"],
                "show_device_names": pv["show_device_names"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(enable_reply.status, 200);

    // Create a read token bound to the `public` view.
    let tok_reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("Authorization", admin)],
            Some(json!({
                "name": "public-catalog-tok",
                "scopes": ["read"],
                "view": "public"
            })),
        )
        .await;
    assert_eq!(tok_reply.status, 201);
    let public_bearer = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());

    // Seed a game event (creates a game media item linked to a history event).
    let game_event = json!({
        "id": "cat-game-1",
        "kind": "span",
        "type": "game",
        "source": "steam",
        "device_id": "00000000-0000-4000-8000-000000000001",
        "dedup_key": "steam:cat-game-1",
        "title": "Hades II",
        "started_at": "2026-11-02T20:00:00Z",
        "duration_s": 3600,
        "meta": {}
    });
    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[kapi_model::Event::from_value(&game_event).unwrap()])
        .unwrap();

    let game_id: String = live
        .db
        .read(|c| {
            c.one(
                "SELECT media_item_id FROM events WHERE id = 'cat-game-1'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .unwrap();

    // Owner sees the game item.
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/media/{game_id}"),
                &[("Authorization", read)],
                None
            )
            .await
            .status,
        200
    );

    // Public view (empty rules) must NOT see the game item on any catalog or search route.
    for path in [
        format!("/v1/media/{game_id}"),
        format!("/v1/media/{game_id}/children"),
        format!("/v1/media/{game_id}/history"),
    ] {
        let reply = world
            .send(
                "GET",
                &path,
                &[("Authorization", public_bearer.as_str())],
                None,
            )
            .await;
        assert_eq!(reply.status, 404, "expected 404 for public on {path}");
    }
    let search_reply = world
        .send(
            "GET",
            "/v1/search?q=hades",
            &[("Authorization", public_bearer.as_str())],
            None,
        )
        .await;
    assert_eq!(search_reply.status, 200);
    assert!(search_reply.json()["items"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_hides_track_by_album_and_hidden_season_children() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    let view_reply = world
        .send(
            "POST",
            "/v1/views",
            &[("Authorization", admin)],
            Some(json!({
                "name": "media-restricted",
                "event_types": ["listen", "watch"],
                "now_slots": [],
                "usage_kinds": [],
                "show_device_names": false,
            })),
        )
        .await;
    assert_eq!(view_reply.status, 201);
    let view_id = view_reply.json()["id"].as_str().unwrap().to_owned();
    let tok_reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("Authorization", admin)],
            Some(json!({
                "name": "media-restricted-tok",
                "scopes": ["read"],
                "view": view_id,
            })),
        )
        .await;
    assert_eq!(tok_reply.status, 201);
    let restricted = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());

    for (field, value) in [
        ("title", "Hidden Album"),
        ("title", "Layered Show — Sezon 2"),
    ] {
        let r = world
            .send(
                "POST",
                &format!("/v1/views/{view_id}/rules"),
                &[("Authorization", admin)],
                Some(json!({"field": field, "value": value})),
            )
            .await;
        assert_eq!(r.status, 201);
    }

    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[
            kapi_model::Event::from_value(&json!({
                "id": "cat-trk-alb-1",
                "kind": "span",
                "type": "listen",
                "source": "lastfm",
                "device_id": "00000000-0000-4000-8000-000000000001",
                "dedup_key": "lastfm:cat-trk-alb-1",
                "title": "Public Song",
                "subtitle": "Public Artist",
                "started_at": "2026-11-03T20:00:00Z",
                "duration_s": 240,
                "meta": {"artist": "Public Artist", "album": "Hidden Album"}
            }))
            .unwrap(),
            kapi_model::Event::from_value(&json!({
                "id": "cat-s1-ep1",
                "kind": "span",
                "type": "watch",
                "source": "trakt",
                "device_id": "00000000-0000-4000-8000-000000000001",
                "dedup_key": "trakt:cat-s1-ep1",
                "title": "Visible Ep",
                "subtitle": "Layered Show",
                "started_at": "2026-11-03T21:00:00Z",
                "duration_s": 2400,
                "meta": {
                    "type": "episode",
                    "show": "Layered Show",
                    "show_tmdb_id": 77111,
                    "tmdb_id": 77201,
                    "season": 1,
                    "episode": 1
                }
            }))
            .unwrap(),
            kapi_model::Event::from_value(&json!({
                "id": "cat-s2-ep1",
                "kind": "span",
                "type": "watch",
                "source": "trakt",
                "device_id": "00000000-0000-4000-8000-000000000001",
                "dedup_key": "trakt:cat-s2-ep1",
                "title": "Hidden Season Ep",
                "subtitle": "Layered Show",
                "started_at": "2026-11-03T22:00:00Z",
                "duration_s": 2400,
                "meta": {
                    "type": "episode",
                    "show": "Layered Show",
                    "show_tmdb_id": 77111,
                    "tmdb_id": 77202,
                    "season": 2,
                    "episode": 1
                }
            }))
            .unwrap(),
        ])
        .unwrap();

    let track_id: String = live
        .db
        .read(|c| {
            c.one(
                "SELECT media_item_id FROM events WHERE id = 'cat-trk-alb-1'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .unwrap();
    let show_id: String = live
        .db
        .read(|c| {
            c.one(
                "SELECT media_item_id FROM media_identifiers WHERE scheme = 'tmdb' AND value = 'show:77111'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .unwrap();

    // Restricted view cannot read track detail or find it via search (album hidden by title rule).
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/media/{track_id}"),
                &[("Authorization", restricted.as_str())],
                None
            )
            .await
            .status,
        404
    );
    let search_reply = world
        .send(
            "GET",
            "/v1/search?q=Public%20Song",
            &[("Authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(search_reply.status, 200);
    assert!(search_reply.json()["items"].as_array().unwrap().is_empty());

    // Restricted view sees Season 1 via ?season=1, but gets empty items for hidden Season 2.
    let s1 = world
        .send(
            "GET",
            &format!("/v1/media/{show_id}/children?season=1"),
            &[("Authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(s1.status, 200);
    assert_eq!(s1.json()["items"].as_array().unwrap().len(), 1);

    let s2 = world
        .send(
            "GET",
            &format!("/v1/media/{show_id}/children?season=2"),
            &[("Authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(s2.status, 200);
    assert!(s2.json()["items"].as_array().unwrap().is_empty());

    // Owner still sees both track and Season 2.
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/media/{track_id}"),
                &[("Authorization", read)],
                None
            )
            .await
            .status,
        200
    );
    let owner_s2 = world
        .send(
            "GET",
            &format!("/v1/media/{show_id}/children?season=2"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(owner_s2.status, 200);
    assert_eq!(owner_s2.json()["items"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ingest_token_links_without_overwriting_canonical_catalog_metadata() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // Seed a canonical movie via the built-in catalog path.
    let live = world.app.state.live().unwrap();
    let movie_id = live
        .db
        .transaction(|c| {
            let mut input = MediaItemInput::new(MediaKind::Movie, "Blade Runner 2049");
            input.subtitle = Some("Denis Villeneuve".into());
            input.release_year = Some(2017);
            input.meta = json!({"runtime": 164});
            input.identifiers = vec![MediaIdentifier::new("tmdb", "movie:335984")];
            Ok(catalog::upsert_item(c, &input, 1_700_000_000)?.id)
        })
        .unwrap();

    // Create an isolated `ingest:<name>` token.
    let tok_reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("Authorization", admin)],
            Some(json!({
                "name": "ext-tracker",
                "scopes": ["ingest:ext_tracker"],
                "view": "owner"
            })),
        )
        .await;
    assert_eq!(tok_reply.status, 201);
    let ingest_auth = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());

    // Submit an event with the same tmdb_id and forged title/subtitle/year.
    let submit = world
        .send(
            "POST",
            "/v1/ingest/events",
            &[("Authorization", ingest_auth.as_str())],
            Some(json!({
                "type": "watch",
                "external_id": "forged-movie-1",
                "title": "Forcibly Overwritten",
                "subtitle": "Fake Director",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 1200,
                "data": {"type": "movie", "tmdb_id": 335984, "year": 1984}
            })),
        )
        .await;
    assert_eq!(submit.status, 200);
    assert_eq!(submit.json()["accepted"], 1);

    // Canonical media detail must preserve original metadata while linking the event history.
    let detail = world
        .send(
            "GET",
            &format!("/v1/media/{movie_id}"),
            &[("Authorization", read)],
            None,
        )
        .await;
    assert_eq!(detail.status, 200);
    let body = detail.json();
    assert_eq!(body["title"], "Blade Runner 2049");
    assert_eq!(body["subtitle"], "Denis Villeneuve");
    assert_eq!(body["release_year"], 2017);
    assert_eq!(body["metadata"]["runtime"], 164);
    assert_eq!(body["history_summary"]["count"], 1);
}
