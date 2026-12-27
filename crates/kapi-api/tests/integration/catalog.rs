//! Integration tests for the 4 unified media catalog & local search endpoints:
//! `GET /v1/media/{id}`, `GET /v1/media/{id}/children`, `GET /v1/media/{id}/history`,
//! and `GET /v1/search`. Synthetic vaults only.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_store::catalog::{Catalog, MediaIdentifier, MediaItemInput, MediaKind};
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
            Ok(Catalog::upsert_item(c, &input, 1_700_000_000)?.id)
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
            Ok(Catalog::upsert_item(c, &input, 1_700_000_000)?.id)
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
