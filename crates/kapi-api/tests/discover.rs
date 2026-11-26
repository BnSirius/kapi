//! 7.0.2 acceptance: the `/v1/discover/*` routes. Everything is synthetic: a temporary vault,
//! a manual clock (2026-11-15T12:30:00Z), a fixture Trakt watch history and an in-process fake
//! of the TMDB backend that records every question it is asked. The request budget, cache and
//! token hygiene of the real service are tested in `kapi-sources/tests/discover.rs`.
mod common;
use common::*;
use kapi_api::discover_routes::{DiscoverCall, DiscoverFail, DiscoveryBackend, TitleKind};
use kapi_api::runner::BoxFuture;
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
    owner: String,
    private: String,
    admin: String,
}

async fn rig(configured: bool) -> Rig {
    let fake = fake();
    let backend: Arc<dyn DiscoveryBackend> = fake.clone();
    let world = World::with(Options {
        configure: Some(Box::new(move |c| c.discovery = Some(backend))),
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
            {"show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": "/g.jpg"},
             "last_watched": {"season": 1, "episode": 1, "watched_at": "2026-11-14T20:00:00.000000Z"},
             "next": {"season": 1, "episode": 2, "air_date": "2026-11-18"}, "state": "upcoming"},
            {"show": {"tmdb_id": 200, "name": "Dizi İki", "poster_path": "/d2.jpg"},
             "last_watched": {"season": 1, "episode": 1, "watched_at": "2026-11-12T20:00:00.000000Z"},
             "next": {"season": 1, "episode": 2, "air_date": null}, "state": "ready"},
            {"show": {"tmdb_id": 100, "name": "Dizi Bir", "poster_path": "/d1.jpg"},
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
        json!({"show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": null},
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
            {"show": {"tmdb_id": 400, "name": "Gizli Dizi", "poster_path": "/g.jpg"},
             "season": 1, "episode": 2, "air_date": "2026-11-18", "episode_name": "Bölüm"},
            {"show": {"tmdb_id": 100, "name": "Dizi Bir", "poster_path": "/d1.jpg"},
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
               "results": [title(901, "show", "Yeni Dizi")]})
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
               "results": [title(904, "movie", "Film Öneri")]})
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
        json!([title(902, "show", "Öneri Bir")])
    );
    let similar = r
        .get(&r.owner, "/v1/discover/similar?kind=show&tmdb_id=100")
        .await;
    contract.check("GET", "/v1/discover/similar", &similar);
    let similar = similar.json();
    assert_eq!(
        similar["results"],
        json!([title(905, "show", "Benzer Bir")])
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
