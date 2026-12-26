//! 7.0.2 acceptance: the `/v1/discover/*` routes. Everything is synthetic: a temporary vault,
//! a manual clock (2026-11-15T12:30:00Z), a fixture Trakt watch history and an in-process fake
//! of the TMDB backend that records every question it is asked. The request budget, cache and
//! token hygiene of the real service are tested in `kapi-sources/tests/discover.rs`.
use crate::common;
use common::*;
use kapi_api::discover_routes::{DiscoverCall, DiscoverFail, DiscoveryBackend, TitleKind};
use kapi_api::runner::{BoxFuture, ImageBackend, ImageData, ImageFail, ImageRef};
use kapi_model::Event;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "FAKE-TMDB-TOKEN-0123456789abcdef";

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

/// What the fake TMDB answers, and what it was asked.
#[derive(Default)]
struct Fake {
    answers: Mutex<HashMap<String, Result<Value, DiscoverFail>>>,
    calls: Mutex<Vec<(String, DiscoverCall)>>,
}

fn key(call: DiscoverCall) -> String {
    format!("{call:?}")
}

impl Fake {
    fn on(&self, call: DiscoverCall, answer: Result<Value, DiscoverFail>) {
        self.answers.lock().unwrap().insert(key(call), answer);
    }
    fn calls(&self) -> Vec<DiscoverCall> {
        self.calls.lock().unwrap().iter().map(|c| c.1).collect()
    }
    fn reset(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl DiscoveryBackend for Fake {
    fn fetch(&self, token: &str, call: DiscoverCall) -> BoxFuture<'_, Result<Value, DiscoverFail>> {
        self.calls.lock().unwrap().push((token.to_owned(), call));
        let answer = self
            .answers
            .lock()
            .unwrap()
            .get(&key(call))
            .cloned()
            .unwrap_or(Err(DiscoverFail::NotFound));
        Box::pin(async move { answer })
    }
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 7, 7];

/// Image backend that records what it is asked (no network).
#[derive(Default)]
struct Images {
    asked: Mutex<Vec<ImageRef>>,
}

impl ImageBackend for Images {
    fn fetch(&self, reference: ImageRef) -> BoxFuture<'_, Result<ImageData, ImageFail>> {
        self.asked.lock().unwrap().push(reference);
        Box::pin(async {
            Ok(ImageData {
                content_type: "image/png",
                bytes: Arc::new(PNG.to_vec()),
            })
        })
    }
}

fn show_details(
    id: i64,
    poster: &str,
    seasons: &[(i64, i64)],
    last: Option<(i64, i64, &str)>,
    next: Option<(i64, i64, &str)>,
) -> Value {
    let episode = |e: Option<(i64, i64, &str)>| match e {
        Some((s, n, d)) => json!({"season": s, "episode": n, "air_date": d, "name": "Bölüm"}),
        None => Value::Null,
    };
    json!({
        "tmdb_id": id, "name": "TMDB adı", "year": 2020, "poster_path": poster,
        "status": "Returning Series",
        "seasons": seasons.iter().map(|(s, e)| json!({"season": s, "episodes": e})).collect::<Vec<_>>(),
        "next_episode": episode(next), "last_episode": episode(last),
    })
}

fn title(id: i64, kind: &str, name: &str) -> Value {
    json!({"tmdb_id": id, "kind": kind, "title": name, "year": 2021, "genres": ["Drama"],
           "overview": "Özet", "poster_path": "/p.jpg"})
}

/// A result as the API answers it (TMDB's normalized shape plus `followed`).
fn shown(id: i64, kind: &str, name: &str, followed: bool) -> Value {
    let mut item = title(id, kind, name);
    item["followed"] = json!(followed);
    item
}

fn trakt_episode(n: u32, at: &str, show: &str, show_id: Option<i64>, s: i64, e: i64) -> Event {
    let mut meta = json!({"type": "episode", "show": show, "season": s, "episode": e});
    if let Some(id) = show_id {
        meta["show_tmdb_id"] = json!(id);
    }
    Event::from_value(&json!({
        "id": format!("w-{n:04}"), "kind": "span", "type": "watch", "source": "trakt",
        "device_id": DEVICE, "dedup_key": format!("trakt:w-{n}"), "title": format!("Bölüm {e}"),
        "subtitle": show, "started_at": at, "duration_s": 2700, "meta": meta,
    }))
    .unwrap()
}

fn trakt_movie(n: u32, at: &str, name: &str, id: i64) -> Event {
    Event::from_value(&json!({
        "id": format!("w-{n:04}"), "kind": "span", "type": "watch", "source": "trakt",
        "device_id": DEVICE, "dedup_key": format!("trakt:w-{n}"), "title": name,
        "subtitle": null, "started_at": at, "duration_s": 6000,
        "meta": {"type": "movie", "tmdb_id": id},
    }))
    .unwrap()
}

/// The fixture history (today is 2026-11-15):
/// * Dizi Bir (100): S1E1-S1E3, last on 11-10
/// * Dizi İki (200): S1E1, 11-12
/// * Dizi Üç (300): S1E1-S1E2 (all there is), 11-01
/// * Gizli Dizi (400): S1E1, 11-14 (the newest title; hidden by the private view)
/// * Film Bir (500): movie, 11-13
/// * Dizi Eski (600): outside the 365-day window; Dizi Kimliksiz: no TMDB id (both ignored)
fn history() -> Vec<Event> {
    vec![
        trakt_episode(1, "2026-11-08T20:00:00Z", "Dizi Bir", Some(100), 1, 1),
        trakt_episode(2, "2026-11-09T20:00:00Z", "Dizi Bir", Some(100), 1, 2),
        trakt_episode(3, "2026-11-10T20:00:00Z", "Dizi Bir", Some(100), 1, 3),
        trakt_episode(4, "2026-11-12T20:00:00Z", "Dizi İki", Some(200), 1, 1),
        trakt_episode(5, "2026-10-31T20:00:00Z", "Dizi Üç", Some(300), 1, 1),
        trakt_episode(6, "2026-11-01T20:00:00Z", "Dizi Üç", Some(300), 1, 2),
        trakt_episode(7, "2026-11-14T20:00:00Z", "Gizli Dizi", Some(400), 1, 1),
        trakt_movie(8, "2026-11-13T20:00:00Z", "Film Bir", 500),
        trakt_episode(9, "2024-01-01T20:00:00Z", "Dizi Eski", Some(600), 1, 1),
        trakt_episode(10, "2026-11-11T20:00:00Z", "Dizi Kimliksiz", None, 1, 1),
    ]
}

fn fake() -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    let on = |id, details| fake.on(DiscoverCall::Show { id }, Ok(details));
    on(
        100,
        show_details(
            100,
            "/d1.jpg",
            &[(1, 3), (2, 2)],
            Some((1, 3, "2026-11-01")),
            Some((2, 1, "2026-11-20")),
        ),
    );
    on(
        200,
        show_details(200, "/d2.jpg", &[(1, 4)], Some((1, 4, "2026-10-01")), None),
    );
    on(
        300,
        show_details(300, "/d3.jpg", &[(1, 2)], Some((1, 2, "2026-09-01")), None),
    );
    on(
        400,
        show_details(
            400,
            "/g.jpg",
            &[(1, 2)],
            Some((1, 1, "2026-11-10")),
            Some((1, 2, "2026-11-18")),
        ),
    );
    // 7.2 watch list: a show nobody watched (700), and movies
    on(
        700,
        show_details(
            700,
            "/f7.jpg",
            &[(1, 8)],
            Some((1, 1, "2026-11-01")),
            Some((1, 2, "2026-11-22")),
        ),
    );
    let movie = |id: i64, name: &str, poster: &str, date: Value| {
        fake.on(
            DiscoverCall::Movie { id },
            Ok(
                json!({"tmdb_id": id, "title": name, "year": 2026, "poster_path": poster,
                      "status": "Post Production", "release_date": date}),
            ),
        );
    };
    movie(800, "Yakında Film", "/m8.jpg", json!("2026-11-25"));
    movie(801, "Geçmiş Film", "/m9.jpg", json!("2026-10-01"));
    movie(802, "Uzak Film", "/ma.jpg", json!("2027-03-01"));
    movie(803, "Tarihsiz Film", "/mb.jpg", Value::Null);
    movie(500, "Film Bir", "/f1.jpg", json!("2026-11-19"));
    // recommendations: the seed itself and watched titles come back from TMDB too
    fake.on(
        DiscoverCall::Recommendations { kind: TitleKind::Show, id: 400 },
        Ok(json!({"results": [title(400, "show", "Gizli Dizi"), title(100, "show", "Dizi Bir"), title(901, "show", "Yeni Dizi")]})),
    );
    fake.on(
        DiscoverCall::Recommendations { kind: TitleKind::Show, id: 100 },
        Ok(json!({"results": [title(100, "show", "Dizi Bir"), title(902, "show", "Öneri Bir"), title(903, "show", "Öneri İki"), title(200, "show", "Dizi İki")]})),
    );
    fake.on(
        DiscoverCall::Recommendations { kind: TitleKind::Movie, id: 500 },
        Ok(json!({"results": [title(500, "movie", "Film Bir"), title(904, "movie", "Film Öneri")]})),
    );
    fake.on(
        DiscoverCall::Similar {
            kind: TitleKind::Show,
            id: 100,
        },
        Ok(json!({"results": [title(905, "show", "Benzer Bir")]})),
    );
    fake
}

struct Rig {
    world: World,
    fake: Arc<Fake>,
    images: Arc<Images>,
    owner: String,
    private: String,
    admin: String,
}

async fn rig(configured: bool) -> Rig {
    let fake = fake();
    let backend: Arc<dyn DiscoveryBackend> = fake.clone();
    let images = Arc::new(Images::default());
    let image_backend: Arc<dyn ImageBackend> = images.clone();
    let world = World::with(Options {
        configure: Some(Box::new(move |c| {
            c.media.discovery = Some(backend);
            c.media.images = Some(image_backend);
        })),
        ..Options::default()
    });
    world.unlock().await;
    let (owner, private, admin) = {
        let live = world.live();
        let state = &world.app.state;
        live.ingest.submit_events(&history()).unwrap();
        let views = state.views(&live);
        let view = views.create("İzleme", &["watch"], &[], &[], false).unwrap();
        views.rule(&view.id, "show", "Gizli Dizi", false).unwrap();
        let tokens = state.tokens(&live);
        let make = |name: &str, scopes: &[&str], view: &str| {
            format!(
                "Bearer {}",
                tokens.create_token(name, scopes, view).unwrap()
            )
        };
        (
            make("owner-read", &["read"], "owner"),
            make("private-read", &["read"], &view.id),
            make("admin", &["admin"], "owner"),
        )
    };
    let rig = Rig {
        owner,
        private,
        admin,
        fake,
        images,
        world,
    };
    if configured {
        let saved = rig
            .world
            .send(
                "PUT",
                "/v1/media/config",
                &auth(&rig.admin),
                Some(json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": "", "tmdb_token": TOKEN})),
            )
            .await;
        assert_eq!(saved.status, 200);
    }
    rig
}

impl Rig {
    async fn get(&self, token: &str, path: &str) -> Reply {
        let reply = self.world.send("GET", path, &auth(token), None).await;
        let text = String::from_utf8_lossy(&reply.body);
        assert!(
            !text.contains(TOKEN),
            "the TMDB token reached a response: {path}"
        );
        reply
    }
}

// ---- identity ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn identity_is_an_owner_or_view_bound_read_token_and_there_is_no_public_route() {
    let r = rig(true).await;
    let t = r.world.tokens();
    for path in [
        "/v1/discover/continue",
        "/v1/discover/calendar",
        "/v1/discover/recommendations",
        "/v1/discover/similar?kind=show&tmdb_id=100",
    ] {
        let anonymous = r.world.send("GET", path, &[], None).await;
        assert_eq!(anonymous.status, 401, "{path}");
        assert_eq!(
            r.get(&t.control, path).await.status,
            403,
            "{path}: control token"
        );
        assert_eq!(
            r.world
                .send("GET", &path.replace("/v1/", "/public/"), &[], None)
                .await
                .status,
            404,
            "{path}: no public mode"
        );
        assert_eq!(r.get(&r.owner, path).await.status, 200, "{path}");
    }
    // authorization precedes validation: an anonymous caller learns nothing about parameters
    assert_eq!(
        r.world
            .send("GET", "/v1/discover/similar?kind=bad", &[], None)
            .await
            .status,
        401
    );
}

// ---- continue ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn continue_watching_is_derived_from_the_fixture_history_exactly() {
    let r = rig(true).await;
    let reply = r.get(&r.owner, "/v1/discover/continue").await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json(),
        json!({"enriched": true, "items": [
            {"show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": "/g.jpg", "image_event": "w-0007", "followed": false},
             "last_watched": {"season": 1, "episode": 1, "watched_at": "2026-11-14T20:00:00.000000Z"},
             "next": {"season": 1, "episode": 2, "air_date": "2026-11-18"}, "state": "upcoming"},
            {"show": {"tmdb_id": 200, "name": "Dizi İki", "poster_path": "/d2.jpg", "image_event": "w-0004", "followed": false},
             "last_watched": {"season": 1, "episode": 1, "watched_at": "2026-11-12T20:00:00.000000Z"},
             "next": {"season": 1, "episode": 2, "air_date": null}, "state": "ready"},
            {"show": {"tmdb_id": 100, "name": "Dizi Bir", "poster_path": "/d1.jpg", "image_event": "w-0003", "followed": false},
             "last_watched": {"season": 1, "episode": 3, "watched_at": "2026-11-10T20:00:00.000000Z"},
             "next": {"season": 2, "episode": 1, "air_date": "2026-11-20"}, "state": "upcoming"},
        ]})
    );
    // `Dizi Üç` is caught up, `Dizi Eski` is outside the window, `Dizi Kimliksiz` has no id;
    // only the four recent shows were asked about
    let mut asked: Vec<i64> = r
        .fake
        .calls()
        .iter()
        .map(|c| match c {
            DiscoverCall::Show { id } => *id,
            other => panic!("{other:?}"),
        })
        .collect();
    asked.sort();
    assert_eq!(asked, [100, 200, 300, 400]);
    // limit
    let one = r
        .get(&r.owner, "/v1/discover/continue?limit=1")
        .await
        .json();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    assert_eq!(one["items"][0]["show"]["tmdb_id"], 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn continue_watching_works_locally_without_tmdb_and_marks_the_guess() {
    let r = rig(false).await;
    let reply = r.get(&r.owner, "/v1/discover/continue").await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["enriched"], false);
    let items = body["items"].as_array().unwrap();
    // no TMDB: every recent show remains (it cannot be known whether it is finished)
    let ids: Vec<i64> = items
        .iter()
        .map(|i| i["show"]["tmdb_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [400, 200, 100, 300]);
    assert_eq!(
        items[0],
        json!({"show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": null, "image_event": "w-0007", "followed": false},
               "last_watched": {"season": 1, "episode": 1, "watched_at": "2026-11-14T20:00:00.000000Z"},
               "next": {"season": 1, "episode": 2, "air_date": null}, "state": "unknown"})
    );
    assert!(
        r.fake.calls().is_empty(),
        "no TMDB question without configuration"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_never_leaks_hidden_titles_into_continue() {
    let r = rig(true).await;
    let reply = r.get(&r.private, "/v1/discover/continue").await;
    assert_eq!(reply.status, 200);
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    for hidden in ["Gizli", "400", "/g.jpg", "2026-11-18"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    let ids: Vec<i64> = reply.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["show"]["tmdb_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [200, 100]);
    assert!(
        !r.fake.calls().contains(&DiscoverCall::Show { id: 400 }),
        "TMDB is never asked about a hidden title"
    );
    // the same view without TMDB (local path) hides it too
    let local = rig(false).await;
    let text = String::from_utf8_lossy(
        &local
            .get(&local.private, "/v1/discover/continue")
            .await
            .body,
    )
    .into_owned();
    assert!(!text.contains("Gizli") && !text.contains("400"), "{text}");
}

// ---- calendar ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn calendar_lists_upcoming_episodes_in_order_and_obeys_the_view() {
    let r = rig(true).await;
    let owner = r.get(&r.owner, "/v1/discover/calendar").await;
    assert_eq!(owner.status, 200);
    assert_eq!(
        owner.json(),
        json!({"from": "2026-11-15", "to": "2026-12-15", "partial": false, "items": [
            {"kind": "episode", "show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": "/g.jpg", "image_event": "w-0007", "followed": false},
             "season": 1, "episode": 2, "air_date": "2026-11-18", "episode_name": "Bölüm"},
            {"kind": "episode", "show": {"tmdb_id": 100, "name": "Dizi Bir", "poster_path": "/d1.jpg", "image_event": "w-0003", "followed": false},
             "season": 2, "episode": 1, "air_date": "2026-11-20", "episode_name": "Bölüm"},
        ]})
    );
    // the window: 3 days reaches only the 11-18 episode
    let short = r.get(&r.owner, "/v1/discover/calendar?days=3").await.json();
    assert_eq!(short["to"], "2026-11-18");
    assert_eq!(short["items"].as_array().unwrap().len(), 1);
    r.fake.reset();
    let private = r.get(&r.private, "/v1/discover/calendar").await;
    let text = String::from_utf8_lossy(&private.body).into_owned();
    for hidden in ["Gizli", "400", "/g.jpg", "2026-11-18"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    assert_eq!(private.json()["items"].as_array().unwrap().len(), 1);
    assert!(!r.fake.calls().contains(&DiscoverCall::Show { id: 400 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn calendar_is_partial_when_the_budget_runs_out_midway_and_429_when_starved() {
    let r = rig(true).await;
    // shows are asked newest first: 400, 200, 100, 300. The budget ends after two answers.
    r.fake.on(
        DiscoverCall::Show { id: 100 },
        Err(DiscoverFail::Budget { retry_after_s: 42 }),
    );
    let reply = r.get(&r.owner, "/v1/discover/calendar").await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["partial"], true);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    // nothing at all answered: 429 with the backend's Retry-After and a fixed code
    for id in [100, 200, 300, 400] {
        r.fake.on(
            DiscoverCall::Show { id },
            Err(DiscoverFail::Budget { retry_after_s: 42 }),
        );
    }
    let starved = r.get(&r.owner, "/v1/discover/calendar").await;
    assert_eq!(starved.status, 429);
    assert_eq!(starved.header("retry-after").as_deref(), Some("42"));
    assert_eq!(starved.json()["code"], "DISCOVER_BUDGET");
}

// ---- recommendations and similar ---------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn recommendations_seed_from_history_and_drop_the_seed_and_watched_titles() {
    let r = rig(true).await;
    // default seed: the most recently watched title (Gizli Dizi for the owner)
    let owner = r.get(&r.owner, "/v1/discover/recommendations").await;
    assert_eq!(owner.status, 200);
    let contract = common::contract::Contract::load();
    contract.check("GET", "/v1/discover/recommendations", &owner);
    assert_eq!(
        owner.json(),
        json!({"seed": {"kind": "show", "tmdb_id": 400, "title": "Gizli Dizi"},
               "results": [shown(901, "show", "Yeni Dizi", false)]})
    );
    assert_eq!(
        r.fake.calls(),
        [DiscoverCall::Recommendations {
            kind: TitleKind::Show,
            id: 400
        }]
    );
    r.fake.reset();
    // the private view cannot see Gizli Dizi: its seed is the movie
    let private = r.get(&r.private, "/v1/discover/recommendations").await;
    assert_eq!(
        private.json(),
        json!({"seed": {"kind": "movie", "tmdb_id": 500, "title": "Film Bir"},
               "results": [shown(904, "movie", "Film Öneri", false)]})
    );
    assert_eq!(
        r.fake.calls(),
        [DiscoverCall::Recommendations {
            kind: TitleKind::Movie,
            id: 500
        }]
    );
    // explicit seed, limit
    let explicit = r
        .get(
            &r.owner,
            "/v1/discover/recommendations?kind=show&tmdb_id=100&limit=1",
        )
        .await;
    contract.check("GET", "/v1/discover/recommendations", &explicit);
    let explicit = explicit.json();
    assert_eq!(explicit["seed"]["title"], "Dizi Bir");
    assert_eq!(
        explicit["results"],
        json!([shown(902, "show", "Öneri Bir", false)])
    );
    let similar = r
        .get(&r.owner, "/v1/discover/similar?kind=show&tmdb_id=100")
        .await;
    contract.check("GET", "/v1/discover/similar", &similar);
    let similar = similar.json();
    assert_eq!(
        similar["results"],
        json!([shown(905, "show", "Benzer Bir", false)])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_titles_of_the_visible_history_can_be_asked_about() {
    let r = rig(true).await;
    r.fake.reset();
    // a hidden title and a title nobody watched are both a plain 404 and no TMDB question
    for (token, path) in [
        (
            &r.private,
            "/v1/discover/recommendations?kind=show&tmdb_id=400",
        ),
        (&r.private, "/v1/discover/similar?kind=show&tmdb_id=400"),
        (
            &r.owner,
            "/v1/discover/recommendations?kind=show&tmdb_id=999",
        ),
        (
            &r.owner,
            "/v1/discover/recommendations?kind=movie&tmdb_id=100",
        ),
        (&r.owner, "/v1/discover/similar?kind=show&tmdb_id=600"),
    ] {
        let reply = r.get(token, path).await;
        assert_eq!(reply.status, 404, "{path}");
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        assert!(!text.contains("Gizli"), "{text}");
    }
    assert!(r.fake.calls().is_empty(), "{:?}", r.fake.calls());
    // the owner may ask about the hidden show
    assert_eq!(
        r.get(
            &r.owner,
            "/v1/discover/recommendations?kind=show&tmdb_id=400"
        )
        .await
        .status,
        200
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_are_validated() {
    let r = rig(true).await;
    for path in [
        "/v1/discover/continue?limit=0",
        "/v1/discover/continue?limit=13",
        "/v1/discover/continue?limit=x",
        "/v1/discover/continue?extra=1",
        "/v1/discover/calendar?days=0",
        "/v1/discover/calendar?days=91",
        "/v1/discover/recommendations?kind=anime&tmdb_id=1",
        "/v1/discover/recommendations?kind=show",
        "/v1/discover/recommendations?tmdb_id=100",
        "/v1/discover/recommendations?kind=show&tmdb_id=abc",
        "/v1/discover/recommendations?kind=show&tmdb_id=0",
        "/v1/discover/recommendations?kind=show&tmdb_id=99999999999",
        "/v1/discover/recommendations?limit=21",
        "/v1/discover/recommendations?url=https://example.invalid",
        "/v1/discover/similar",
        "/v1/discover/similar?tmdb_id=100",
    ] {
        assert_eq!(r.get(&r.owner, path).await.status, 400, "{path}");
    }
    assert!(r.fake.calls().is_empty());
}

// ---- configuration and failures ----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn unconfigured_tmdb_is_a_fixed_content_free_409() {
    let r = rig(false).await;
    for path in [
        "/v1/discover/calendar",
        "/v1/discover/recommendations",
        "/v1/discover/similar?kind=show&tmdb_id=100",
    ] {
        let reply = r.get(&r.owner, path).await;
        assert_eq!(reply.status, 409, "{path}");
        assert_eq!(
            reply.json()["code"],
            "TMDB_NOT_CONFIGURED",
            "{path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(
            reply.json().as_object().unwrap().len(),
            2,
            "detail + code only"
        );
    }
    assert!(r.fake.calls().is_empty());
    // enabled flag without a token is the same state; so is a missing backend
    let off = r
        .world
        .send(
            "PUT",
            "/v1/media/config",
            &auth(&r.admin),
            Some(json!({"tmdb_enabled": false, "music_enabled": false, "user_agent": ""})),
        )
        .await;
    assert_eq!(off.status, 200);
    assert_eq!(r.get(&r.owner, "/v1/discover/calendar").await.status, 409);
    let bare = World::new();
    bare.unlock().await;
    let live = bare.live();
    let token = format!(
        "Bearer {}",
        bare.app
            .state
            .tokens(&live)
            .create_token("r", &["read"], "owner")
            .unwrap()
    );
    let saved = bare
        .app
        .state
        .tokens(&live)
        .create_token("a", &["admin"], "owner")
        .unwrap();
    let put = bare
        .send(
            "PUT",
            "/v1/media/config",
            &auth(&format!("Bearer {saved}")),
            Some(json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": "", "tmdb_token": TOKEN})),
        )
        .await;
    assert_eq!(put.status, 200);
    let reply = bare
        .send("GET", "/v1/discover/calendar", &auth(&token), None)
        .await;
    assert_eq!(reply.status, 409);
    assert_eq!(reply.json()["code"], "TMDB_NOT_CONFIGURED");
}

#[tokio::test(flavor = "multi_thread")]
async fn backend_failures_map_to_fixed_codes_and_never_echo_anything() {
    let r = rig(true).await;
    let path = "/v1/discover/recommendations?kind=show&tmdb_id=100";
    let call = DiscoverCall::Recommendations {
        kind: TitleKind::Show,
        id: 100,
    };
    let cases = [
        (DiscoverFail::Busy, 429, Some("1"), Some("DISCOVER_BUSY")),
        (
            DiscoverFail::Budget { retry_after_s: 7 },
            429,
            Some("7"),
            Some("DISCOVER_BUDGET"),
        ),
        (
            DiscoverFail::Budget {
                retry_after_s: 999_999,
            },
            429,
            Some("3600"),
            Some("DISCOVER_BUDGET"),
        ),
        (DiscoverFail::Upstream, 502, None, Some("DISCOVER_UPSTREAM")),
        (DiscoverFail::NotFound, 404, None, Some("NOT_FOUND")),
    ];
    for (fail, status, retry, code) in cases {
        r.fake.on(call, Err(fail));
        let reply = r.get(&r.owner, path).await;
        assert_eq!(reply.status, status, "{fail:?}");
        assert_eq!(reply.header("retry-after").as_deref(), retry, "{fail:?}");
        assert_eq!(
            reply.json().get("code").and_then(Value::as_str),
            code,
            "{fail:?}"
        );
        assert!(reply.json().as_object().unwrap().len() <= 2);
    }
    // the backend only ever received the stored token, never anything from the request
    let seen = r.fake.calls.lock().unwrap();
    assert!(seen.iter().all(|(token, _)| token == TOKEN));
}

// ---- the view is re-checked at send time -------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_token_gets_no_answer() {
    let r = rig(true).await;
    let live = r.world.live();
    let tokens = r.world.app.state.tokens(&live);
    let secret = tokens.create_token("short", &["read"], "owner").unwrap();
    let bearer = format!("Bearer {secret}");
    assert_eq!(r.get(&bearer, "/v1/discover/continue").await.status, 200);
    assert!(tokens.revoke_token("short").unwrap());
    assert_eq!(r.get(&bearer, "/v1/discover/continue").await.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn limit_bounds_the_upstream_calls_of_continue() {
    let r = rig(true).await;
    r.fake.reset();
    let one = r
        .get(&r.owner, "/v1/discover/continue?limit=1")
        .await
        .json();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    assert_eq!(r.fake.calls().len(), 1, "{:?}", r.fake.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_token_has_its_own_request_budget() {
    let r = rig(true).await;
    let mut limited = None;
    for n in 0..100 {
        let reply = r
            .get(&r.owner, "/v1/discover/similar?kind=movie&tmdb_id=1")
            .await;
        if reply.status == 429 {
            limited = Some(n);
            assert!(reply.header("retry-after").is_some());
            break;
        }
    }
    assert!(matches!(limited, Some(n) if n <= 60), "{limited:?}");
    // another token is not affected
    let other = r.get(&r.private, "/v1/discover/continue").await;
    assert_eq!(other.status, 200);
}

// ---- images: image_event and /v1/image/discover ------------------------------------------------

fn calendar_events(body: &Value) -> Vec<(i64, Value)> {
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["show"]["tmdb_id"].as_i64().unwrap(),
                i["show"]["image_event"].clone(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn shows_carry_the_newest_visible_watch_event_as_image_event() {
    let r = rig(true).await;
    let owner = r.get(&r.owner, "/v1/discover/calendar").await.json();
    assert_eq!(
        calendar_events(&owner),
        [(400, json!("w-0007")), (100, json!("w-0003"))]
    );
    // the private view hides Gizli Dizi: its event id appears nowhere, in any answer
    for path in ["/v1/discover/continue", "/v1/discover/calendar"] {
        let reply = r.get(&r.private, path).await;
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        assert!(!text.contains("w-0007"), "{path}: {text}");
    }
    // a view that hides the newest episode of a visible show falls back to the next one
    {
        let live = r.world.live();
        let views = r.world.app.state.views(&live);
        let view = views
            .create("Kısıtlı", &["watch"], &[], &[], false)
            .unwrap();
        views.rule(&view.id, "title", "Bölüm 3", false).unwrap();
        let tokens = r.world.app.state.tokens(&live);
        let token = format!(
            "Bearer {}",
            tokens.create_token("narrow", &["read"], &view.id).unwrap()
        );
        let reply = r.get(&token, "/v1/discover/continue").await.json();
        let found: Vec<(i64, Value)> = reply["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["show"]["tmdb_id"].as_i64().unwrap(),
                    i["show"]["image_event"].clone(),
                )
            })
            .collect();
        assert!(found.contains(&(100, json!("w-0002"))), "{found:?}");
        let text = reply.to_string();
        assert!(!text.contains("w-0003"), "{text}");
    }
}

fn poster_url(kind: &str, id: i64) -> String {
    format!("/v1/image/discover/{kind}/{id}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_shown_by_recommendations_has_a_poster_and_nothing_else_does() {
    let r = rig(true).await;
    // nothing was shown yet: even a real title is a 404 and nothing is fetched
    assert_eq!(r.get(&r.owner, &poster_url("show", 901)).await.status, 404);
    assert!(r.images.asked.lock().unwrap().is_empty());
    let shown = r.get(&r.owner, "/v1/discover/recommendations").await;
    assert_eq!(shown.status, 200);
    let reply = r.get(&r.owner, &poster_url("show", 901)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type").as_deref(), Some("image/png"));
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        reply.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        reply.header("content-security-policy").as_deref(),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        reply.header("vary").as_deref(),
        Some("Authorization, Cookie")
    );
    assert_eq!(reply.body.as_ref(), PNG);
    assert_eq!(
        *r.images.asked.lock().unwrap(),
        [ImageRef::Tmdb("/p.jpg".to_owned())]
    );
    r.images.asked.lock().unwrap().clear();
    // not in the memory: a dropped (already watched) result, another kind, another id, junk
    for (kind, id) in [
        ("show", "100"),
        ("movie", "901"),
        ("show", "999"),
        ("show", "0"),
        ("tv", "901"),
        ("show", "abc"),
        ("show", "-1"),
        ("show", "99999999999"),
        ("", "901"),
    ] {
        let reply = r
            .get(&r.owner, &format!("/v1/image/discover/{kind}/{id}"))
            .await;
        assert_eq!(reply.status, 404, "{kind}/{id}");
    }
    // no query, no URL
    let query = r
        .get(
            &r.owner,
            &format!("{}?url=http://x", poster_url("show", 901)),
        )
        .await;
    assert_eq!(query.status, 400);
    assert!(
        r.images.asked.lock().unwrap().is_empty(),
        "no fetch for a miss"
    );
    // the memory is per token: another token never saw this title
    assert_eq!(
        r.get(&r.private, &poster_url("show", 901)).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn discover_posters_need_a_read_identity_and_follow_the_view() {
    let r = rig(true).await;
    r.get(&r.owner, "/v1/discover/recommendations").await;
    let t = r.world.tokens();
    let path = poster_url("show", 901);
    assert_eq!(r.world.send("GET", &path, &[], None).await.status, 401);
    assert_eq!(
        r.world
            .send("GET", &path, &auth("Bearer kapi_nope"), None)
            .await
            .status,
        401
    );
    assert_eq!(r.get(&t.control, &path).await.status, 403);
    assert_eq!(
        r.world
            .send("GET", &path.replace("/v1/", "/public/"), &[], None)
            .await
            .status,
        404
    );
    assert_eq!(r.get(&r.owner, &path).await.status, 200);
    // a private token's own recommendation works for it, and a movie poster is a movie
    r.get(&r.private, "/v1/discover/recommendations").await;
    assert_eq!(
        r.get(&r.private, &poster_url("movie", 904)).await.status,
        200
    );
    assert_eq!(
        r.get(&r.private, &poster_url("show", 904)).await.status,
        404
    );
    // when its view changes the remembered answer is void
    {
        let live = r.world.live();
        let views = r.world.app.state.views(&live);
        let view = views
            .list()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "İzleme")
            .unwrap();
        views.rule(&view.id, "show", "Başka Dizi", false).unwrap();
    }
    assert_eq!(
        r.get(&r.private, &poster_url("movie", 904)).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_poster_memory_is_bounded() {
    let r = rig(true).await;
    r.get(&r.owner, "/v1/discover/recommendations").await;
    let posters = &r.world.app.state.discover.posters;
    let view = std::sync::Arc::new(json!({"id": "owner"}));
    for id in 1..=600 {
        posters.record("t", &view, TitleKind::Show, id, "/x.jpg");
    }
    assert_eq!(posters.lookup("t", &view, TitleKind::Show, 1), None);
    assert_eq!(
        posters.lookup("t", &view, TitleKind::Show, 600).as_deref(),
        Some("/x.jpg")
    );
    assert_eq!(
        posters.lookup("t", &json!({"id": "other"}), TitleKind::Show, 600),
        None
    );
}

// ---- 7.2 (K29) watch list ------------------------------------------------------------------------

fn follow_path(kind: &str, id: i64) -> String {
    format!("/v1/discover/follows/{kind}/{id}")
}

impl Rig {
    async fn put(&self, token: &str, kind: &str, id: i64, body: Option<Value>) -> Reply {
        self.world
            .send("PUT", &follow_path(kind, id), &auth(token), body)
            .await
    }
    async fn drop(&self, token: &str, kind: &str, id: i64) -> Reply {
        self.world
            .send("DELETE", &follow_path(kind, id), &auth(token), None)
            .await
    }
}

fn items(reply: &Reply) -> Vec<Value> {
    reply.json()["items"].as_array().unwrap().clone()
}

fn calendar_rows(reply: &Reply) -> Vec<(String, i64, String)> {
    items(reply)
        .iter()
        .map(|i| {
            let key = if i["kind"] == "movie" {
                "movie"
            } else {
                "show"
            };
            (
                i["kind"].as_str().unwrap().to_owned(),
                i[key]["tmdb_id"].as_i64().unwrap(),
                i["air_date"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn following_needs_the_owner_view_admin_scope_and_answers_idempotently() {
    let r = rig(true).await;
    let t = r.world.tokens();
    let path = follow_path("show", 700);
    for method in ["PUT", "DELETE"] {
        assert_eq!(r.world.send(method, &path, &[], None).await.status, 401);
        // a read token (owner or view-bound) and a control token cannot change the list
        for token in [&r.owner, &r.private, &t.control] {
            assert_eq!(
                r.world.send(method, &path, &auth(token), None).await.status,
                403,
                "{method}"
            );
        }
        assert_eq!(
            r.world
                .send(method, &path.replace("/v1/", "/public/"), &[], None)
                .await
                .status,
            404
        );
    }
    // an admin token bound to a restricted view is not the owner
    {
        let live = r.world.live();
        let tokens = r.world.app.state.tokens(&live);
        let view = r
            .world
            .app
            .state
            .views(&live)
            .list()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "İzleme")
            .unwrap();
        let bound = format!(
            "Bearer {}",
            tokens
                .create_token("admin-view", &["admin"], &view.id)
                .unwrap()
        );
        assert_eq!(r.put(&bound, "show", 700, None).await.status, 404);
    }
    let first = r.put(&r.admin, "show", 700, None).await;
    assert_eq!(first.status, 200);
    assert_eq!(
        first.json(),
        json!({"kind": "show", "tmdb_id": 700, "followed": true})
    );
    assert_eq!(
        r.put(&r.admin, "show", 700, None).await.status,
        200,
        "idempotent"
    );
    let dropped = r.drop(&r.admin, "show", 700).await;
    assert_eq!(
        dropped.json(),
        json!({"kind": "show", "tmdb_id": 700, "followed": false})
    );
    assert_eq!(
        r.drop(&r.admin, "show", 700).await.status,
        200,
        "idempotent"
    );
    // nothing here asked TMDB
    assert!(r.fake.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_writes_validate_path_query_and_body() {
    let r = rig(true).await;
    for (kind, id) in [
        ("anime", "1"),
        ("tv", "1"),
        ("show", "0"),
        ("show", "abc"),
        ("show", "-1"),
        ("show", "+5"),
        ("show", "99999999999"),
        ("show", "2147483648"),
    ] {
        let reply = r
            .world
            .send(
                "PUT",
                &format!("/v1/discover/follows/{kind}/{id}"),
                &auth(&r.admin),
                None,
            )
            .await;
        assert_eq!(reply.status, 404, "{kind}/{id}");
    }
    let path = follow_path("show", 700);
    let query = r
        .world
        .send("PUT", &format!("{path}?x=1"), &auth(&r.admin), None)
        .await;
    assert_eq!(query.status, 400);
    for body in [json!({"name": "x"}), json!({"title": 5}), json!([1])] {
        let reply = r
            .world
            .send("PUT", &path, &auth(&r.admin), Some(body.clone()))
            .await;
        assert_eq!(reply.status, 400, "{body}");
    }
    let titled = r
        .put(
            &r.admin,
            "show",
            700,
            Some(json!({"title": "  Takipteki   Dizi "})),
        )
        .await;
    assert_eq!(titled.status, 200);
    let list = r.get(&r.owner, "/v1/discover/follows").await;
    assert_eq!(items(&list)[0]["name"], "TMDB adı");
    let off = rig(false).await;
    off.put(
        &off.admin,
        "show",
        700,
        Some(json!({"title": "  Takipteki   Dizi "})),
    )
    .await;
    let list = off.get(&off.owner, "/v1/discover/follows").await;
    assert_eq!(items(&list)[0]["name"], "Takipteki Dizi");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_watch_list_is_listed_newest_first_with_posters_and_no_tmdb_needed() {
    let r = rig(false).await;
    assert_eq!(
        r.get(&r.owner, "/v1/discover/follows").await.json(),
        json!({"items": [], "enriched": true})
    );
    for (kind, id) in [("show", 700), ("movie", 800), ("show", 100)] {
        assert_eq!(r.put(&r.admin, kind, id, None).await.status, 200);
        // the manual clock moves so the order is by time, not by id
        r.world.advance(60);
    }
    let reply = r.get(&r.owner, "/v1/discover/follows").await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["enriched"], false, "TMDB is not configured");
    let got: Vec<(String, i64)> = items(&reply)
        .iter()
        .map(|i| {
            (
                i["kind"].as_str().unwrap().to_owned(),
                i["tmdb_id"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("show".to_owned(), 100),
            ("movie".to_owned(), 800),
            ("show".to_owned(), 700)
        ]
    );
    // a history show brings its name and newest watch event; the others have neither yet
    assert_eq!(body["items"][0]["name"], "Dizi Bir");
    assert_eq!(body["items"][0]["image_event"], "w-0003");
    assert_eq!(body["items"][2]["image_event"], Value::Null);
    assert!(body["items"][0]["added_at"]
        .as_str()
        .unwrap()
        .starts_with("2026-11-15T"));
    assert!(
        r.fake.calls().is_empty(),
        "no TMDB question without configuration"
    );
    // with TMDB, names and posters are filled in and registered for the poster route
    let on = rig(true).await;
    for (kind, id) in [("show", 700), ("movie", 800)] {
        on.put(&on.admin, kind, id, None).await;
        on.world.advance(1);
    }
    let reply = on.get(&on.owner, "/v1/discover/follows").await;
    let body = reply.json();
    assert_eq!(body["enriched"], true);
    assert_eq!(body["items"][0]["poster_path"], "/m8.jpg");
    assert_eq!(body["items"][0]["name"], "Yakında Film");
    assert_eq!(
        on.get(&on.owner, &poster_url("movie", 800)).await.status,
        200
    );
    assert_eq!(
        on.get(&on.owner, &poster_url("show", 700)).await.status,
        200
    );
    assert_eq!(
        *on.images.asked.lock().unwrap(),
        [
            ImageRef::Tmdb("/m8.jpg".to_owned()),
            ImageRef::Tmdb("/f7.jpg".to_owned())
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn calendar_adds_followed_shows_without_history_and_followed_movie_release_dates() {
    let r = rig(true).await;
    for (kind, id) in [
        ("show", 700),
        ("movie", 800),
        ("movie", 801),
        ("movie", 802),
        ("movie", 803),
        ("movie", 500),
    ] {
        assert_eq!(r.put(&r.admin, kind, id, None).await.status, 200);
    }
    r.fake.reset();
    let reply = r.get(&r.owner, "/v1/discover/calendar").await;
    assert_eq!(reply.status, 200);
    let contract = common::contract::Contract::load();
    contract.check("GET", "/v1/discover/calendar", &reply);
    assert_eq!(
        calendar_rows(&reply),
        [
            ("episode".to_owned(), 400, "2026-11-18".to_owned()),
            ("movie".to_owned(), 500, "2026-11-19".to_owned()),
            ("episode".to_owned(), 100, "2026-11-20".to_owned()),
            ("episode".to_owned(), 700, "2026-11-22".to_owned()),
            ("movie".to_owned(), 800, "2026-11-25".to_owned()),
        ],
        "past, far and undated releases are not rows"
    );
    let rows = items(&reply);
    assert_eq!(
        rows[3]["show"],
        json!({"tmdb_id": 700, "name": "TMDB adı", "poster_path": "/f7.jpg", "image_event": null, "followed": true})
    );
    assert_eq!(
        rows[4],
        json!({"kind": "movie", "air_date": "2026-11-25",
               "movie": {"tmdb_id": 800, "name": "Yakında Film", "poster_path": "/m8.jpg", "image_event": null, "followed": true}})
    );
    // history shows stay `followed: false`
    assert_eq!(rows[2]["show"]["followed"], false);
    // only ids went to TMDB
    let asked = r.fake.calls();
    assert!(asked.contains(&DiscoverCall::Show { id: 700 }));
    assert!(asked.contains(&DiscoverCall::Movie { id: 800 }));
    // the window applies to movies too: 3 days reach neither movie nor the 11-22 episode
    let short = r.get(&r.owner, "/v1/discover/calendar?days=3").await;
    assert_eq!(calendar_rows(&short).len(), 1);
    // posters of titles without any watch event come from the discover poster route
    assert_eq!(r.get(&r.owner, &poster_url("show", 700)).await.status, 200);
    assert_eq!(r.get(&r.owner, &poster_url("movie", 800)).await.status, 200);
    assert_eq!(
        r.get(&r.owner, &poster_url("movie", 802)).await.status,
        404,
        "a title outside the answer has no poster"
    );
    assert_eq!(
        r.get(&r.private, &poster_url("movie", 800)).await.status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unfollowing_a_history_show_removes_it_from_the_calendar_until_it_is_followed_again() {
    let r = rig(true).await;
    let base = calendar_rows(&r.get(&r.owner, "/v1/discover/calendar").await);
    assert!(base.contains(&("episode".to_owned(), 100, "2026-11-20".to_owned())));
    assert_eq!(r.drop(&r.admin, "show", 100).await.status, 200);
    r.fake.reset();
    let muted = calendar_rows(&r.get(&r.owner, "/v1/discover/calendar").await);
    assert!(muted.iter().all(|row| row.1 != 100), "{muted:?}");
    assert!(
        !r.fake.calls().contains(&DiscoverCall::Show { id: 100 }),
        "a dropped show is not even asked about"
    );
    // history-derived continue is not a calendar: the show stays there, unfollowed
    let cont = r.get(&r.owner, "/v1/discover/continue").await.json();
    assert!(cont["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["show"]["tmdb_id"] == 100));
    // following again brings it back, now explicitly followed
    assert_eq!(r.put(&r.admin, "show", 100, None).await.status, 200);
    let back = r.get(&r.owner, "/v1/discover/calendar").await;
    let rows = items(&back);
    let show = rows.iter().find(|i| i["show"]["tmdb_id"] == 100).unwrap();
    assert_eq!(show["show"]["followed"], true);
    assert_eq!(
        show["show"]["image_event"], "w-0003",
        "history keeps its watch-event poster"
    );
    // a muted show is not listed in the watch list either
    assert_eq!(r.drop(&r.admin, "show", 100).await.status, 200);
    let list = r.get(&r.owner, "/v1/discover/follows").await;
    assert!(items(&list).is_empty());
    // movies: dropping removes them
    r.put(&r.admin, "movie", 800, None).await;
    r.drop(&r.admin, "movie", 800).await;
    assert!(
        calendar_rows(&r.get(&r.owner, "/v1/discover/calendar").await)
            .iter()
            .all(|row| row.0 != "movie")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_never_sees_follows_it_could_not_see_in_its_history() {
    let r = rig(true).await;
    // the owner follows a hidden-history show (400), a show only the owner knows (700),
    // a visible history show (200) and a movie of the visible history (500)
    for (kind, id) in [
        ("show", 400),
        ("show", 700),
        ("show", 200),
        ("movie", 500),
        ("movie", 800),
    ] {
        let body = Some(json!({"title": format!("Gizli-{id}")}));
        assert_eq!(r.put(&r.admin, kind, id, body).await.status, 200);
        r.world.advance(1);
    }
    let owner = r.get(&r.owner, "/v1/discover/follows").await;
    assert_eq!(items(&owner).len(), 5);
    r.fake.reset();
    let private = r.get(&r.private, "/v1/discover/follows").await;
    assert_eq!(private.status, 200);
    let got: Vec<i64> = items(&private)
        .iter()
        .map(|i| i["tmdb_id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        got,
        [500, 200],
        "only titles of the visible history, newest follow first"
    );
    let text = String::from_utf8_lossy(&private.body).into_owned();
    for hidden in ["Gizli-", "400", "700", "800", "/g.jpg", "/f7.jpg", "w-0007"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    for path in [
        "/v1/discover/calendar",
        "/v1/discover/continue",
        "/v1/discover/recommendations",
    ] {
        let reply = r.get(&r.private, path).await;
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        for hidden in ["Gizli", "400", "700", "800", "/g.jpg", "/f7.jpg", "/m8.jpg"] {
            assert!(!text.contains(hidden), "{path}: {hidden}: {text}");
        }
    }
    let asked = r.fake.calls();
    for hidden in [
        DiscoverCall::Show { id: 400 },
        DiscoverCall::Show { id: 700 },
        DiscoverCall::Movie { id: 800 },
    ] {
        assert!(!asked.contains(&hidden), "{hidden:?}");
    }
    // the private calendar still shows its own followed titles
    let cal = r.get(&r.private, "/v1/discover/calendar").await;
    assert_eq!(
        calendar_rows(&cal),
        [
            ("movie".to_owned(), 500, "2026-11-19".to_owned()),
            ("episode".to_owned(), 100, "2026-11-20".to_owned()),
        ]
    );
    // nothing of the hidden follows is posterable by the private token
    for (kind, id) in [("show", 400), ("show", 700), ("movie", 800)] {
        assert_eq!(r.get(&r.private, &poster_url(kind, id)).await.status, 404);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cards_say_whether_a_title_is_followed() {
    let r = rig(true).await;
    r.put(&r.admin, "show", 100, None).await;
    r.put(&r.admin, "show", 902, None).await;
    r.put(&r.admin, "show", 901, None).await;
    let cont = r.get(&r.owner, "/v1/discover/continue").await.json();
    let flags: Vec<(i64, bool)> = cont["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["show"]["tmdb_id"].as_i64().unwrap(),
                i["show"]["followed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(flags, [(400, false), (200, false), (100, true)]);
    let recs = r.get(&r.owner, "/v1/discover/recommendations").await.json();
    assert_eq!(
        recs["results"],
        json!([shown(901, "show", "Yeni Dizi", true)])
    );
    let explicit = r
        .get(
            &r.owner,
            "/v1/discover/recommendations?kind=show&tmdb_id=100",
        )
        .await
        .json();
    assert_eq!(
        explicit["results"],
        json!([
            shown(902, "show", "Öneri Bir", true),
            shown(903, "show", "Öneri İki", false)
        ])
    );
    // a private view is told nothing about a follow outside its history (901 is only a result)
    let private = r
        .get(
            &r.private,
            "/v1/discover/recommendations?kind=show&tmdb_id=100",
        )
        .await
        .json();
    assert!(private["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["followed"] == false));
    // kinds are separate: a movie with a followed show's id is not followed
    r.put(&r.admin, "movie", 904, None).await;
    let movies = r
        .get(
            &r.owner,
            "/v1/discover/recommendations?kind=movie&tmdb_id=500",
        )
        .await
        .json();
    assert_eq!(
        movies["results"],
        json!([shown(904, "movie", "Film Öneri", true)])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_bounded_and_survives_in_the_vault_only() {
    let r = rig(true).await;
    for id in 1..=500 {
        let reply = r.put(&r.admin, "show", id, None).await;
        assert_eq!(reply.status, 200, "{id}");
    }
    assert_eq!(r.put(&r.admin, "show", 501, None).await.status, 409);
    assert_eq!(r.drop(&r.admin, "show", 501).await.status, 409);
    // a dropped show makes room for a new one (mutes are evicted first)
    assert_eq!(r.drop(&r.admin, "show", 1).await.status, 200);
    assert_eq!(r.put(&r.admin, "show", 502, None).await.status, 200);
    let stored = {
        let live = r.world.live();
        live.db.read(kapi_store::follows::load).unwrap()
    };
    assert_eq!(stored.entries().len(), 500);
    assert!(stored.get(kapi_store::follows::Kind::Show, 502).is_some());
    assert!(stored.get(kapi_store::follows::Kind::Show, 1).is_none());
}
