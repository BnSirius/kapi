//! End-to-end integration tests for `GET /v1/media/events/{event_id}/detail`.
//! Purely synthetic vaults and `media_cache` entries — zero network calls.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_model::{Event, Utc};
use kapi_store::media_target::Target;
use kapi_store::reviews::{self, Kind, UpsertInput, Visibility};
use serde_json::{json, Value};

const T0: &str = "2026-11-10T18:00:00Z";
const T1: &str = "2026-11-11T19:00:00Z";
const T2: &str = "2026-11-12T20:00:00Z";
const T3: &str = "2026-11-13T21:00:00Z";

fn ev(value: Value) -> Event {
    Event::from_value(&value).expect("valid synthetic event")
}

fn cache_meta(world: &World, target: &Target, metadata: Value) {
    kapi_store::media::put(
        &world.live().db,
        &target.key(),
        &metadata,
        None,
        0.0,
        Utc::parse(T0).unwrap(),
    )
    .expect("cache put");
}

fn save_review(world: &World, kind: Kind, item_key: &str, title: &str, visibility: Visibility) {
    let input = UpsertInput {
        kind,
        item_key: item_key.to_owned(),
        title: title.to_owned(),
        rating: Some(9),
        body: "Synthetic review note.".to_owned(),
        spoiler: false,
        visibility,
    };
    world
        .live()
        .db
        .transaction(|c| reviews::upsert(c, &input, "2026-11-15T12:00:00.000000Z"))
        .expect("review upsert");
}

#[tokio::test(flavor = "multi_thread")]
async fn movie_detail_returns_tmdb_cache_history_and_review() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let movie_1 = ev(json!({
        "id": "mov-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:mov-1",
        "title": "Inception",
        "subtitle": null,
        "started_at": T0,
        "duration_s": 8880,
        "meta": {"type": "movie", "tmdb_id": 27205, "year": 2010},
    }));
    let movie_2 = ev(json!({
        "id": "mov-2",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:mov-2",
        "title": "Inception",
        "subtitle": null,
        "started_at": T2,
        "duration_s": 8880,
        "meta": {"type": "movie", "tmdb_id": 27205, "year": 2010},
    }));
    world
        .live()
        .ingest
        .submit_events(&[movie_1.clone(), movie_2])
        .unwrap();

    let target = Target {
        provider: "tmdb",
        kind: "movie".into(),
        ids: vec![27205],
        artist: String::new(),
        title: String::new(),
        album: String::new(),
    };
    cache_meta(
        &world,
        &target,
        json!({
            "status": "ready",
            "provider": "tmdb",
            "kind": "movie",
            "overview": "A thief steals secrets through dream-sharing.",
            "tagline": "Your mind is the scene of the crime.",
            "release_year": 2010,
            "genres": ["Action", "Science Fiction"],
            "duration_s": 8880,
            "attribution": "This product uses the TMDB API but is not endorsed or certified by TMDB.",
        }),
    );
    save_review(
        &world,
        Kind::Movie,
        "tmdb:27205",
        "Inception",
        Visibility::Private,
    );

    let reply = world
        .send(
            "GET",
            "/v1/media/events/mov-1/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &reply);
    let body = reply.json();
    assert_eq!(body["event_id"], "mov-1");
    assert_eq!(body["media_type"], "movie");
    assert_eq!(body["title"], "Inception");
    assert_eq!(body["tmdb_id"], 27205);
    assert_eq!(body["image_event"], "mov-1");
    assert_eq!(body["metadata"]["provider"], "tmdb");
    assert_eq!(
        body["metadata"]["overview"],
        "A thief steals secrets through dream-sharing."
    );
    assert_eq!(
        body["metadata"]["tagline"],
        "Your mind is the scene of the crime."
    );
    assert_eq!(body["metadata"]["release_year"], 2010);
    assert_eq!(
        body["metadata"]["genres"],
        json!(["Action", "Science Fiction"])
    );
    assert_eq!(body["history"]["count"], 2);
    assert_eq!(body["history"]["total_seconds"], 17760);
    assert_eq!(body["history"]["first_at"], "2026-11-10T18:00:00.000000Z");
    assert_eq!(body["history"]["last_at"], "2026-11-12T20:00:00.000000Z");
    assert_eq!(body["history"]["recent"].as_array().unwrap().len(), 2);
    assert_eq!(
        body["review_target"],
        json!({"kind": "movie", "item_key": "tmdb:27205", "title": "Inception"})
    );
    assert_eq!(body["review"]["item_key"], "tmdb:27205");
    assert_eq!(body["review"]["visibility"], "private");
}

#[tokio::test(flavor = "multi_thread")]
async fn show_and_episode_scopes_and_show_overview_fallback() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let ep1 = ev(json!({
        "id": "ep-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:ep-1",
        "title": "Winter Is Coming",
        "subtitle": "Game of Thrones",
        "started_at": T0,
        "duration_s": 3600,
        "meta": {
            "type": "episode",
            "show": "Game of Thrones",
            "show_tmdb_id": 1399,
            "season": 1,
            "episode": 1,
            "episode_title": "Winter Is Coming",
        },
    }));
    let ep2 = ev(json!({
        "id": "ep-2",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:ep-2",
        "title": "The Kingsroad",
        "subtitle": "Game of Thrones",
        "started_at": T1,
        "duration_s": 3300,
        "meta": {
            "type": "episode",
            "show": "Game of Thrones",
            "show_tmdb_id": 1399,
            "season": 1,
            "episode": 2,
            "episode_title": "The Kingsroad",
        },
    }));
    world.live().ingest.submit_events(&[ep1, ep2]).unwrap();

    // Only episode cache is populated initially (no show-level cache yet).
    let ep_target = Target {
        provider: "tmdb",
        kind: "episode".into(),
        ids: vec![1399, 1, 2],
        artist: String::new(),
        title: String::new(),
        album: String::new(),
    };
    cache_meta(
        &world,
        &ep_target,
        json!({
            "status": "ready",
            "provider": "tmdb",
            "kind": "episode",
            "overview": "Ned travels south to King's Landing.",
            "show_overview": "Nine noble families fight for Westeros.",
            "episode_name": "The Kingsroad",
            "release_year": 2011,
            "genres": ["Drama", "Fantasy"],
            "duration_s": 3360,
            "attribution": "This product uses the TMDB API but is not endorsed or certified by TMDB.",
        }),
    );

    // scope=event (default) -> episode detail with parent show review_target
    let ep_reply = world
        .send(
            "GET",
            "/v1/media/events/ep-2/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(ep_reply.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &ep_reply);
    let ep_json = ep_reply.json();
    assert_eq!(ep_json["media_type"], "episode");
    assert_eq!(ep_json["title"], "The Kingsroad");
    assert_eq!(ep_json["subtitle"], "Game of Thrones · S01E02");
    assert_eq!(ep_json["tmdb_id"], 1399);
    assert_eq!(
        ep_json["metadata"]["overview"],
        "Ned travels south to King's Landing."
    );
    assert_eq!(
        ep_json["metadata"]["show_overview"],
        "Nine noble families fight for Westeros."
    );
    assert_eq!(ep_json["metadata"]["season"], 1);
    assert_eq!(ep_json["metadata"]["episode"], 2);
    assert_eq!(ep_json["metadata"]["episode_name"], "The Kingsroad");
    assert_eq!(ep_json["history"]["count"], 1);
    assert_eq!(
        ep_json["review_target"],
        json!({"kind": "show", "item_key": "tmdb:1399", "title": "Game of Thrones"})
    );

    // scope=show without show cache -> falls back to episode's show_overview, aggregates both episodes
    let show_fb = world
        .send(
            "GET",
            "/v1/media/events/ep-2/detail?scope=show",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(show_fb.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &show_fb);
    let fb_json = show_fb.json();
    assert_eq!(fb_json["media_type"], "show");
    assert_eq!(fb_json["title"], "Game of Thrones");
    assert!(fb_json["subtitle"].is_null());
    assert_eq!(fb_json["tmdb_id"], 1399);
    assert_eq!(
        fb_json["metadata"]["overview"],
        "Nine noble families fight for Westeros."
    );
    assert!(fb_json["metadata"]["show_overview"].is_null());
    assert_eq!(fb_json["history"]["count"], 2);
    assert_eq!(fb_json["history"]["total_seconds"], 6900);
    assert_eq!(
        fb_json["review_target"],
        json!({"kind": "show", "item_key": "tmdb:1399", "title": "Game of Thrones"})
    );

    // Now populate show-level cache -> preferred over episode fallback
    let show_target = Target {
        provider: "tmdb",
        kind: "show".into(),
        ids: vec![1399],
        artist: String::new(),
        title: String::new(),
        album: String::new(),
    };
    cache_meta(
        &world,
        &show_target,
        json!({
            "status": "ready",
            "provider": "tmdb",
            "kind": "show",
            "overview": "Official show cache overview.",
            "tagline": "Winter is coming.",
            "release_year": 2011,
            "seasons_count": 8,
            "episodes_count": 73,
            "genres": ["Sci-Fi & Fantasy", "Drama"],
            "attribution": "This product uses the TMDB API but is not endorsed or certified by TMDB.",
        }),
    );
    let show_reply = world
        .send(
            "GET",
            "/v1/media/events/ep-2/detail?scope=show",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(show_reply.status, 200);
    let sj = show_reply.json();
    assert_eq!(sj["metadata"]["overview"], "Official show cache overview.");
    assert_eq!(sj["metadata"]["tagline"], "Winter is coming.");
    assert_eq!(sj["metadata"]["seasons_count"], 8);
    assert_eq!(sj["metadata"]["episodes_count"], 73);
}

#[tokio::test(flavor = "multi_thread")]
async fn game_detail_igdb_cache_uncached_and_item_keys() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let steam_game = ev(json!({
        "id": "g-steam",
        "kind": "span",
        "type": "game",
        "source": "steam",
        "device_id": "d1",
        "dedup_key": "steam:g1",
        "title": "Hades",
        "subtitle": null,
        "started_at": T0,
        "duration_s": 3600,
        "meta": {"appid": 1145360, "platform": "Steam"},
    }));
    let ra_game = ev(json!({
        "id": "g-ra",
        "kind": "span",
        "type": "game",
        "source": "retroachievements",
        "device_id": "d1",
        "dedup_key": "retroachievements:g1",
        "title": "Chrono Trigger",
        "subtitle": null,
        "started_at": T1,
        "duration_s": 1800,
        "meta": {"ra_game_id": 235, "console": "SNES"},
    }));
    let heroic_game = ev(json!({
        "id": "g-heroic",
        "kind": "span",
        "type": "game",
        "source": "heroic",
        "device_id": "d1",
        "dedup_key": "heroic:g1",
        "title": "Control",
        "subtitle": null,
        "started_at": T2,
        "duration_s": 2400,
        "meta": {"app_name": "control-ultimate", "platform": "epic"},
    }));
    let lutris_game = ev(json!({
        "id": "g-lutris",
        "kind": "instant",
        "type": "game",
        "source": "lutris",
        "device_id": "d1",
        "dedup_key": "lutris:g1",
        "title": "Hollow Knight",
        "subtitle": null,
        "started_at": T3,
        "duration_s": null,
        "meta": {"slug": "hollow-knight"},
    }));
    let fallback_game = ev(json!({
        "id": "g-fallback",
        "kind": "instant",
        "type": "game",
        "source": "game_scrobble",
        "device_id": "d1",
        "dedup_key": "game_scrobble:g1",
        "title": "My Indie Game!",
        "subtitle": null,
        "started_at": T3,
        "duration_s": null,
        "meta": {},
    }));
    world
        .live()
        .ingest
        .submit_events(&[
            steam_game.clone(),
            ra_game,
            heroic_game,
            lutris_game,
            fallback_game,
        ])
        .unwrap();

    // Populate IGDB cache only for Hades; others must still return 200.
    let hades_target = kapi_api::media_routes::target_for(&steam_game).unwrap();
    cache_meta(
        &world,
        &hades_target,
        json!({
            "status": "ready",
            "provider": "igdb",
            "kind": "game",
            "overview": "Defy the god of the dead.",
            "developer": "Supergiant Games",
            "release_year": 2020,
            "genres": ["Indie", "Role-playing (RPG)"],
            "attribution": "Data provided by IGDB.",
        }),
    );

    let hades_reply = world
        .send(
            "GET",
            "/v1/media/events/g-steam/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(hades_reply.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &hades_reply);
    let hj = hades_reply.json();
    assert_eq!(hj["media_type"], "game");
    assert_eq!(hj["subtitle"], "Steam");
    assert_eq!(hj["metadata"]["provider"], "igdb");
    assert_eq!(hj["metadata"]["overview"], "Defy the god of the dead.");
    assert_eq!(hj["metadata"]["developer"], "Supergiant Games");
    assert_eq!(hj["metadata"]["release_year"], 2020);
    assert_eq!(hj["review_target"]["kind"], "game");
    assert_eq!(hj["review_target"]["item_key"], "steam:1145360");

    for (id, expected_key) in [
        ("g-ra", "ra:235"),
        ("g-heroic", "heroic:control-ultimate"),
        ("g-lutris", "lutris:hollow-knight"),
    ] {
        let reply = world
            .send(
                "GET",
                &format!("/v1/media/events/{id}/detail"),
                &[("authorization", read)],
                None,
            )
            .await;
        assert_eq!(reply.status, 200, "{id}");
        contract.check("GET", "/v1/media/events/{event_id}/detail", &reply);
        assert_eq!(reply.json()["review_target"]["item_key"], expected_key);
        assert!(reply.json()["metadata"]["provider"].is_null());
    }

    let fb = world
        .send(
            "GET",
            "/v1/media/events/g-fallback/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(fb.status, 200);
    let fb_key = fb.json()["review_target"]["item_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(fb_key.starts_with("title:my-indie-game-"), "{fb_key}");
    assert!(kapi_store::reviews::validate_item_key(&fb_key).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn book_detail_returns_review_target_and_counts_history() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let b1 = ev(json!({
        "id": "book-1",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:b1",
        "title": "Dune",
        "subtitle": "Frank Herbert",
        "started_at": T0,
        "duration_s": null,
        "meta": {"hardcover_book_id": 42, "author": "Frank Herbert", "status": "reading"},
    }));
    let b2 = ev(json!({
        "id": "book-2",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:b2",
        "title": "Dune",
        "subtitle": "Frank Herbert",
        "started_at": T2,
        "duration_s": null,
        "meta": {"hardcover_book_id": 42, "author": "Frank Herbert", "status": "read"},
    }));
    let b_slug = ev(json!({
        "id": "book-slug",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:bslug",
        "title": "Hyperion",
        "subtitle": "Dan Simmons",
        "started_at": T1,
        "duration_s": null,
        "meta": {"hardcover_slug": "hyperion", "author": "Dan Simmons"},
    }));
    let b_isbn = ev(json!({
        "id": "book-isbn",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:bisbn",
        "title": "Foundation",
        "subtitle": "Isaac Asimov",
        "started_at": T1,
        "duration_s": null,
        "meta": {"isbn_uid": "978-0-553-29335-7", "author": "Isaac Asimov"},
    }));
    let b_fallback = ev(json!({
        "id": "book-fallback",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:bfallback",
        "title": "Kısa Bir Kitap!",
        "subtitle": "Yazar Adı",
        "started_at": T1,
        "duration_s": null,
        "meta": {"author": "Yazar Adı"},
    }));
    world
        .live()
        .ingest
        .submit_events(&[b1, b2, b_slug, b_isbn, b_fallback])
        .unwrap();

    save_review(&world, Kind::Book, "hc:42", "Dune", Visibility::Public);

    let reply = world
        .send(
            "GET",
            "/v1/media/events/book-2/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &reply);
    let bj = reply.json();
    assert_eq!(bj["media_type"], "book");
    assert_eq!(bj["title"], "Dune");
    assert_eq!(bj["subtitle"], "Frank Herbert");
    assert!(bj["tmdb_id"].is_null());
    assert!(bj["image_event"].is_null());
    assert_eq!(bj["metadata"]["author"], "Frank Herbert");
    assert_eq!(bj["history"]["count"], 2);
    assert!(bj["history"]["total_seconds"].is_null());
    assert_eq!(
        bj["review_target"],
        json!({"kind": "book", "item_key": "hc:42", "title": "Dune"})
    );
    assert_eq!(bj["review"]["kind"], "book");
    assert_eq!(bj["review"]["item_key"], "hc:42");

    for (id, expected_key) in [
        ("book-slug", "hc:hyperion"),
        ("book-isbn", "isbn:978-0-553-29335-7"),
    ] {
        let r = world
            .send(
                "GET",
                &format!("/v1/media/events/{id}/detail"),
                &[("authorization", read)],
                None,
            )
            .await;
        assert_eq!(r.status, 200, "{id}");
        contract.check("GET", "/v1/media/events/{event_id}/detail", &r);
        let j = r.json();
        assert_eq!(j["review_target"]["kind"], "book");
        assert_eq!(j["review_target"]["item_key"], expected_key);
    }

    let fb = world
        .send(
            "GET",
            "/v1/media/events/book-fallback/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(fb.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &fb);
    let fb_key = fb.json()["review_target"]["item_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(fb_key.starts_with("book:"), "{fb_key}");
    assert!(kapi_store::reviews::validate_item_key(&fb_key).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn restricted_view_isolation_query_validation_and_unsupported_types() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // Create a restricted view that allows `watch` only and hides show "Secret Show".
    let view_resp = world
        .send(
            "POST",
            "/v1/views",
            &[("authorization", admin)],
            Some(json!({
                "name": "Restricted",
                "event_types": ["watch"],
                "usage_kinds": [],
            })),
        )
        .await;
    assert_eq!(view_resp.status, 201);
    let view_id = view_resp.json()["id"].as_str().unwrap().to_owned();
    let rule_resp = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("authorization", admin)],
            Some(json!({"field": "show", "value": "Secret Show"})),
        )
        .await;
    assert_eq!(rule_resp.status, 201);
    let tok_resp = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", admin)],
            Some(json!({"name": "r-tok", "scopes": ["read"], "view": view_id})),
        )
        .await;
    assert_eq!(tok_resp.status, 201);
    let restricted = format!("Bearer {}", tok_resp.json()["token"].as_str().unwrap());

    let listen = ev(json!({
        "id": "lis-1",
        "kind": "instant",
        "type": "listen",
        "source": "lastfm",
        "device_id": "d1",
        "dedup_key": "lastfm:1",
        "title": "Song",
        "subtitle": "Artist",
        "started_at": T0,
        "duration_s": null,
        "meta": {"artist": "Artist"},
    }));
    let hidden_ev = ev(json!({
        "id": "hid-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:hid-1",
        "title": "Ep 1",
        "subtitle": "Secret Show",
        "started_at": T0,
        "duration_s": 2400,
        "meta": {"type": "episode", "show": "Secret Show", "show_tmdb_id": 900, "season": 1, "episode": 1},
    }));
    let priv_mov = ev(json!({
        "id": "pm-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:pm-1",
        "title": "Private Review Movie",
        "subtitle": null,
        "started_at": T1,
        "duration_s": 5400,
        "meta": {"type": "movie", "tmdb_id": 1001},
    }));
    let pub_mov = ev(json!({
        "id": "pub-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:pub-1",
        "title": "Public Review Movie",
        "subtitle": null,
        "started_at": T2,
        "duration_s": 6000,
        "meta": {"type": "movie", "tmdb_id": 1002},
    }));
    world
        .live()
        .ingest
        .submit_events(&[listen, hidden_ev, priv_mov, pub_mov])
        .unwrap();

    save_review(
        &world,
        Kind::Show,
        "tmdb:900",
        "Secret Show",
        Visibility::Public,
    );
    save_review(
        &world,
        Kind::Movie,
        "tmdb:1001",
        "Private Review Movie",
        Visibility::Private,
    );
    save_review(
        &world,
        Kind::Movie,
        "tmdb:1002",
        "Public Review Movie",
        Visibility::Public,
    );

    // Unsupported event type -> 404
    let r_lis = world
        .send(
            "GET",
            "/v1/media/events/lis-1/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(r_lis.status, 404);

    // Hidden event -> 404 for restricted view (owner sees 200)
    let r_hid = world
        .send(
            "GET",
            "/v1/media/events/hid-1/detail",
            &[("authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(r_hid.status, 404);
    let o_hid = world
        .send(
            "GET",
            "/v1/media/events/hid-1/detail?scope=show",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(o_hid.status, 200);
    assert_eq!(o_hid.json()["review"]["item_key"], "tmdb:900");

    // Private review -> null for restricted view (owner sees it)
    let r_priv = world
        .send(
            "GET",
            "/v1/media/events/pm-1/detail",
            &[("authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(r_priv.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &r_priv);
    assert!(r_priv.json()["review"].is_null());

    // Public review -> returned for restricted view
    let r_pub = world
        .send(
            "GET",
            "/v1/media/events/pub-1/detail",
            &[("authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(r_pub.status, 200);
    assert_eq!(r_pub.json()["review"]["item_key"], "tmdb:1002");

    // Hide rule matching the review's title (while the event itself remains visible) -> review: null
    let r_title_ev = ev(json!({
        "id": "pub-2",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:pub-2",
        "title": "Visible Alias",
        "subtitle": null,
        "started_at": T3,
        "duration_s": 5000,
        "meta": {"type": "movie", "tmdb_id": 1003},
    }));
    world.live().ingest.submit_events(&[r_title_ev]).unwrap();
    save_review(
        &world,
        Kind::Movie,
        "tmdb:1003",
        "Blocked Review Title",
        Visibility::Public,
    );
    let rule_rev_title = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("authorization", admin)],
            Some(json!({"field": "title", "value": "Blocked Review Title"})),
        )
        .await;
    assert_eq!(rule_rev_title.status, 201);
    let r_pub_2 = world
        .send(
            "GET",
            "/v1/media/events/pub-2/detail",
            &[("authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(r_pub_2.status, 200);
    assert!(r_pub_2.json()["review"].is_null());

    // Hide rule on movie event title -> event itself returns 404
    let rule_title = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("authorization", admin)],
            Some(json!({"field": "title", "value": "Public Review Movie"})),
        )
        .await;
    assert_eq!(rule_title.status, 201);
    let r_pub_after = world
        .send(
            "GET",
            "/v1/media/events/pub-1/detail",
            &[("authorization", restricted.as_str())],
            None,
        )
        .await;
    assert_eq!(r_pub_after.status, 404);

    // Invalid query param and invalid scope -> 400 QUERY_INVALID
    for path in [
        "/v1/media/events/pm-1/detail?extra=1",
        "/v1/media/events/pm-1/detail?scope=invalid",
    ] {
        let bad = world
            .send("GET", path, &[("authorization", read)], None)
            .await;
        assert_eq!(bad.status, 400, "{path}");
        assert_eq!(bad.json()["code"], "QUERY_INVALID", "{path}");
        contract.check("GET", "/v1/media/events/{event_id}/detail", &bad);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn same_title_books_and_games_with_distinct_ids_do_not_merge_history() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let book_a = ev(json!({
        "id": "book-same-a",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:same-a",
        "title": "Mirage",
        "subtitle": "Author One",
        "started_at": T0,
        "duration_s": null,
        "meta": {"isbn_uid": "978-0-000-00001-1", "author": "Author One"},
    }));
    let book_b = ev(json!({
        "id": "book-same-b",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:same-b",
        "title": "Mirage",
        "subtitle": "Author Two",
        "started_at": T1,
        "duration_s": null,
        "meta": {"isbn_uid": "978-0-000-00002-8", "author": "Author Two"},
    }));
    let book_c = ev(json!({
        "id": "book-same-c",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:same-c",
        "title": "Mirage",
        "subtitle": "Author Three",
        "started_at": T2,
        "duration_s": null,
        "meta": {"author": "Author Three"},
    }));
    let book_d = ev(json!({
        "id": "book-same-d",
        "kind": "instant",
        "type": "read",
        "source": "hardcover",
        "device_id": "d1",
        "dedup_key": "hardcover:same-d",
        "title": "Mirage",
        "subtitle": "Author Four",
        "started_at": T3,
        "duration_s": null,
        "meta": {"author": "Author Four"},
    }));
    let game_a = ev(json!({
        "id": "game-same-a",
        "kind": "span",
        "type": "game",
        "source": "steam",
        "device_id": "d1",
        "dedup_key": "steam:same-a",
        "title": "Echo",
        "subtitle": null,
        "started_at": T0,
        "duration_s": 1200,
        "meta": {"appid": 1001, "platform": "Steam"},
    }));
    let game_b = ev(json!({
        "id": "game-same-b",
        "kind": "span",
        "type": "game",
        "source": "steam",
        "device_id": "d1",
        "dedup_key": "steam:same-b",
        "title": "Echo",
        "subtitle": null,
        "started_at": T1,
        "duration_s": 2400,
        "meta": {"appid": 2002, "platform": "Steam"},
    }));
    world
        .live()
        .ingest
        .submit_events(&[book_a, book_b, book_c, book_d, game_a, game_b])
        .unwrap();

    for (id, expected_key) in [
        ("book-same-a", "isbn:978-0-000-00001-1"),
        ("book-same-b", "isbn:978-0-000-00002-8"),
        ("game-same-a", "steam:1001"),
        ("game-same-b", "steam:2002"),
    ] {
        let reply = world
            .send(
                "GET",
                &format!("/v1/media/events/{id}/detail"),
                &[("authorization", read)],
                None,
            )
            .await;
        assert_eq!(reply.status, 200, "{id}");
        contract.check("GET", "/v1/media/events/{event_id}/detail", &reply);
        let j = reply.json();
        assert_eq!(j["history"]["count"], 1, "{id} should not merge history");
        assert_eq!(j["review_target"]["item_key"], expected_key, "{id}");
    }

    let r_c = world
        .send(
            "GET",
            "/v1/media/events/book-same-c/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    let r_d = world
        .send(
            "GET",
            "/v1/media/events/book-same-d/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(r_c.status, 200);
    assert_eq!(r_d.status, 200);
    assert_eq!(r_c.json()["history"]["count"], 1);
    assert_eq!(r_d.json()["history"]["count"], 1);
    assert_ne!(
        r_c.json()["review_target"]["item_key"],
        r_d.json()["review_target"]["item_key"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn older_item_history_is_aggregated_across_multiple_scan_batches() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let read = tokens.read.as_str();

    let mut events = Vec::with_capacity(601);
    events.push(ev(json!({
        "id": "mov-old",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "d1",
        "dedup_key": "trakt:mov-old",
        "title": "Old Classic",
        "subtitle": null,
        "started_at": "2026-01-01T00:00:00Z",
        "duration_s": 5400,
        "meta": {"type": "movie", "tmdb_id": 77777, "year": 1999},
    })));
    let base = Utc::parse("2026-02-01T00:00:00Z").unwrap();
    for i in 0..600_i64 {
        let ts = base.checked_add_seconds(i * 60).unwrap().timestamp();
        events.push(ev(json!({
            "id": format!("noise-{i}"),
            "kind": "span",
            "type": "watch",
            "source": "trakt",
            "device_id": "d1",
            "dedup_key": format!("trakt:noise-{i}"),
            "title": format!("Other Movie {i}"),
            "subtitle": null,
            "started_at": ts,
            "duration_s": 3600,
            "meta": {"type": "movie", "tmdb_id": 100_000 + i},
        })));
    }
    world.live().ingest.submit_events(&events).unwrap();

    let reply = world
        .send(
            "GET",
            "/v1/media/events/mov-old/detail",
            &[("authorization", read)],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/v1/media/events/{event_id}/detail", &reply);
    let body = reply.json();
    assert_eq!(body["history"]["count"], 1);
    assert_eq!(body["history"]["total_seconds"], 5400);
    assert_eq!(body["history"]["first_at"], "2026-01-01T00:00:00.000000Z");
    assert_eq!(body["history"]["last_at"], "2026-01-01T00:00:00.000000Z");
}
