//! Title detail (`GET /v1/titles/{kind}/{tmdb_id}`): TMDB metadata + caller's own visible
//! history. Fully synthetic: temporary vault, manual clock, fixture Trakt watch/rating events
//! and an in-process fake TMDB + image backend (no network, no real data).
use crate::common;
use common::*;
use kapi_api::discover_routes::{DiscoverCall, DiscoverFail, DiscoveryBackend};
use kapi_api::runner::{BoxFuture, ImageBackend, ImageData, ImageFail, ImageRef};
use kapi_model::Event;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "FAKE-TMDB-TOKEN-0123456789abcdef";
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 7, 7];

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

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

fn movie_meta(id: i64, title: &str, poster: &str, imdb: Option<&str>) -> Value {
    json!({
        "tmdb_id": id,
        "title": title,
        "year": 1999,
        "poster_path": poster,
        "status": "Released",
        "release_date": "1999-03-31",
        "genres": ["Action", "Science Fiction"],
        "overview": "Kısa film özeti.",
        "runtime_min": 136,
        "imdb_id": imdb,
    })
}

fn show_meta(id: i64, name: &str, poster: &str, seasons: &[(i64, i64)]) -> Value {
    json!({
        "tmdb_id": id,
        "name": name,
        "year": 2020,
        "poster_path": poster,
        "status": "Returning Series",
        "genres": ["Drama"],
        "overview": "Dizi özeti.",
        "first_air_date": "2020-09-01",
        "episode_runtime_min": 45,
        "number_of_episodes": 12,
        "seasons": seasons.iter().map(|(s, e)| json!({"season": s, "episodes": e})).collect::<Vec<_>>(),
        "next_episode": {"season": 2, "episode": 1, "air_date": "2026-11-20", "name": "Dönüş"},
        "last_episode": {"season": 1, "episode": 3, "air_date": "2026-11-01", "name": "Final"},
    })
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

fn trakt_episode(n: u32, at: &str, show: &str, show_id: i64, s: i64, e: i64) -> Event {
    Event::from_value(&json!({
        "id": format!("w-{n:04}"), "kind": "span", "type": "watch", "source": "trakt",
        "device_id": DEVICE, "dedup_key": format!("trakt:w-{n}"), "title": format!("Bölüm {e}"),
        "subtitle": show, "started_at": at, "duration_s": 2700,
        "meta": {"type": "episode", "show": show, "show_tmdb_id": show_id, "season": s, "episode": e},
    }))
    .unwrap()
}

fn trakt_rating(n: u32, at: &str, kind: &str, title: &str, id: i64, rating: i64) -> Event {
    Event::from_value(&json!({
        "id": format!("r-{n:04}"), "kind": "instant", "type": "rating", "source": "trakt",
        "device_id": DEVICE, "dedup_key": format!("trakt:r-{n}"), "title": title,
        "subtitle": null, "started_at": at, "duration_s": null,
        "meta": {"type": kind, "tmdb_id": id, "rating": rating},
    }))
    .unwrap()
}

fn history() -> Vec<Event> {
    vec![
        // Movie 603 watched twice (even older than 365 days is read) + two ratings (newest wins)
        trakt_movie(1, "2024-02-01T20:00:00Z", "Film Bir", 603),
        trakt_movie(2, "2026-11-10T20:00:00Z", "Film Bir", 603),
        trakt_rating(1, "2025-01-01T12:00:00Z", "movie", "Film Bir", 603, 7),
        trakt_rating(2, "2026-11-11T12:00:00Z", "movie", "Film Bir", 603, 9),
        // Show 100 watched S1E1..S1E3 (S1E2 watched twice) + show rating
        trakt_episode(3, "2026-11-01T20:00:00Z", "Dizi Bir", 100, 1, 1),
        trakt_episode(4, "2026-11-02T20:00:00Z", "Dizi Bir", 100, 1, 2),
        trakt_episode(5, "2026-11-03T20:00:00Z", "Dizi Bir", 100, 1, 2),
        trakt_episode(6, "2026-11-04T20:00:00Z", "Dizi Bir", 100, 1, 3),
        trakt_rating(3, "2026-11-05T12:00:00Z", "show", "Dizi Bir", 100, 8),
        // Show 400 hidden by private view
        trakt_episode(7, "2026-11-14T20:00:00Z", "Gizli Dizi", 400, 1, 1),
        // Movie 604 only rated (never watched)
        trakt_rating(4, "2026-11-12T10:00:00Z", "movie", "Puanlı Film", 604, 10),
    ]
}

fn fake() -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    fake.on(
        DiscoverCall::Movie { id: 603 },
        Ok(movie_meta(
            603,
            "The Matrix",
            "/m603.jpg",
            Some("tt0133093"),
        )),
    );
    fake.on(
        DiscoverCall::Movie { id: 604 },
        Ok(movie_meta(604, "Puanlı Film TMDB", "/m604.jpg", None)),
    );
    fake.on(
        DiscoverCall::Movie { id: 800 },
        Ok(movie_meta(
            800,
            "Takipli Film",
            "/m800.jpg",
            Some("tt1234567"),
        )),
    );
    fake.on(
        DiscoverCall::Show { id: 100 },
        Ok(show_meta(
            100,
            "Dizi Bir TMDB",
            "/s100.jpg",
            &[(1, 3), (2, 2)],
        )),
    );
    fake.on(
        DiscoverCall::Show { id: 400 },
        Ok(show_meta(400, "Gizli Dizi TMDB", "/s400.jpg", &[(1, 2)])),
    );
    fake.on(
        DiscoverCall::Show { id: 700 },
        Ok(show_meta(700, "Takipli Dizi", "/s700.jpg", &[(1, 8)])),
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
        let view = views
            .create("İzleme", &["watch", "rating"], &[], &[], false)
            .unwrap();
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
        world,
        fake,
        images,
        owner,
        private,
        admin,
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
            "TMDB token leaked into response for {path}"
        );
        reply
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn movie_detail_returns_history_and_tmdb_metadata_with_imdb_link() {
    let r = rig(true).await;
    let reply = r.get(&r.owner, "/v1/titles/movie/603").await;
    assert_eq!(reply.status, 200);
    common::contract::Contract::load().check("GET", "/v1/titles/{kind}/{tmdb_id}", &reply);
    assert_eq!(
        reply.json(),
        json!({
            "kind": "movie",
            "tmdb_id": 603,
            "title": "The Matrix",
            "followed": false,
            "image_event": "w-0002",
            "metadata_status": "ok",
            "metadata": movie_meta(603, "The Matrix", "/m603.jpg", Some("tt0133093")),
            "links": {
                "tmdb": "https://www.themoviedb.org/movie/603",
                "imdb": "https://www.imdb.com/title/tt0133093/",
            },
            "history": {
                "plays": 2,
                "first_at": "2024-02-01T20:00:00.000000Z",
                "last_at": "2026-11-10T20:00:00.000000Z",
                "rating": 9,
                "rated_at": "2026-11-11T12:00:00.000000Z",
                "complete": true,
            }
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn show_detail_computes_episodes_watched_and_next_episode_from_seasons() {
    let r = rig(true).await;
    let reply = r.get(&r.owner, "/v1/titles/show/100").await;
    assert_eq!(reply.status, 200);
    common::contract::Contract::load().check("GET", "/v1/titles/{kind}/{tmdb_id}", &reply);
    assert_eq!(
        reply.json(),
        json!({
            "kind": "show",
            "tmdb_id": 100,
            "title": "Dizi Bir TMDB",
            "followed": false,
            "image_event": "w-0006",
            "metadata_status": "ok",
            "metadata": show_meta(100, "Dizi Bir TMDB", "/s100.jpg", &[(1, 3), (2, 2)]),
            "links": {
                "tmdb": "https://www.themoviedb.org/tv/100",
                "imdb": null,
            },
            "history": {
                "plays": 4,
                "first_at": "2026-11-01T20:00:00.000000Z",
                "last_at": "2026-11-04T20:00:00.000000Z",
                "rating": 8,
                "rated_at": "2026-11-05T12:00:00.000000Z",
                "complete": true,
                "episodes_watched": 3,
                "last_episode": {"season": 1, "episode": 3},
                "next_episode": {"season": 2, "episode": 1},
            }
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unconfigured_or_failing_tmdb_still_returns_history_with_status() {
    let r = rig(false).await;
    let movie = r.get(&r.owner, "/v1/titles/movie/603").await;
    assert_eq!(movie.status, 200);
    let contract = common::contract::Contract::load();
    contract.check("GET", "/v1/titles/{kind}/{tmdb_id}", &movie);
    let body = movie.json();
    assert_eq!(body["metadata_status"], "not_configured");
    assert_eq!(body["metadata"], Value::Null);
    assert_eq!(body["title"], "Film Bir");
    assert_eq!(body["history"]["plays"], 2);
    assert!(r.fake.calls().is_empty());

    let show = r.get(&r.owner, "/v1/titles/show/100").await;
    assert_eq!(show.status, 200);
    contract.check("GET", "/v1/titles/{kind}/{tmdb_id}", &show);
    let show_body = show.json();
    assert_eq!(show_body["metadata_status"], "not_configured");
    assert_eq!(show_body["metadata"], Value::Null);
    assert_eq!(show_body["history"]["next_episode"], Value::Null);
    assert_eq!(show_body["history"]["episodes_watched"], 3);

    // Upstream errors keep 200 and map to metadata_status
    let on = rig(true).await;
    for (fail, expected) in [
        (DiscoverFail::NotFound, "not_found"),
        (DiscoverFail::Busy, "busy"),
        (DiscoverFail::Budget { retry_after_s: 5 }, "busy"),
        (DiscoverFail::Upstream, "unavailable"),
    ] {
        on.fake.on(DiscoverCall::Movie { id: 603 }, Err(fail));
        let reply = on.get(&on.owner, "/v1/titles/movie/603").await;
        assert_eq!(reply.status, 200, "{fail:?}");
        contract.check("GET", "/v1/titles/{kind}/{tmdb_id}", &reply);
        assert_eq!(reply.json()["metadata_status"], expected);
        assert_eq!(reply.json()["metadata"], Value::Null);
        assert_eq!(reply.json()["history"]["plays"], 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_or_invalid_titles_are_404_without_asking_tmdb() {
    let r = rig(true).await;
    for path in [
        "/v1/titles/movie/999",
        "/v1/titles/show/603",
        "/v1/titles/anime/603",
        "/v1/titles/movie/0",
        "/v1/titles/movie/abc",
        "/v1/titles/movie/2147483648",
    ] {
        let reply = r.get(&r.owner, path).await;
        assert_eq!(reply.status, 404, "{path}");
    }
    assert_eq!(
        r.get(&r.owner, "/v1/titles/movie/603?extra=1").await.status,
        400
    );
    assert!(r.fake.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn hidden_titles_are_404_for_restricted_views_but_visible_to_owner() {
    let r = rig(true).await;
    let hidden = r.get(&r.private, "/v1/titles/show/400").await;
    assert_eq!(hidden.status, 404);
    assert!(!String::from_utf8_lossy(&hidden.body).contains("Gizli"));
    assert!(
        !r.fake.calls().contains(&DiscoverCall::Show { id: 400 }),
        "TMDB must not be asked about a hidden title"
    );

    let owner = r.get(&r.owner, "/v1/titles/show/400").await;
    assert_eq!(owner.status, 200);
    assert_eq!(owner.json()["title"], "Gizli Dizi TMDB");
}

#[tokio::test(flavor = "multi_thread")]
async fn followed_unwatched_title_is_200_for_owner_with_poster_and_404_for_view() {
    let r = rig(true).await;
    let follow = r
        .world
        .send(
            "PUT",
            "/v1/discover/follows/show/700",
            &auth(&r.admin),
            Some(json!({"title": "Yedek Ad"})),
        )
        .await;
    assert_eq!(follow.status, 200);

    // View-bound token does not see an unwatched followed title
    r.fake.reset();
    assert_eq!(r.get(&r.private, "/v1/titles/show/700").await.status, 404);
    assert!(r.fake.calls().is_empty());

    // Owner sees it, and the TMDB poster is registered for /v1/image/discover/show/700
    let owner = r.get(&r.owner, "/v1/titles/show/700").await;
    assert_eq!(owner.status, 200);
    common::contract::Contract::load().check("GET", "/v1/titles/{kind}/{tmdb_id}", &owner);
    let body = owner.json();
    assert_eq!(body["followed"], true);
    assert_eq!(body["image_event"], Value::Null);
    assert_eq!(body["history"]["plays"], 0);
    assert_eq!(body["history"]["episodes_watched"], 0);
    assert_eq!(body["history"]["last_episode"], Value::Null);
    assert_eq!(body["history"]["next_episode"], Value::Null);

    let poster = r.get(&r.owner, "/v1/image/discover/show/700").await;
    assert_eq!(poster.status, 200);
    assert_eq!(
        *r.images.asked.lock().unwrap(),
        [ImageRef::Tmdb("/s700.jpg".to_owned())]
    );
    assert_eq!(
        r.get(&r.private, "/v1/image/discover/show/700")
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_requires_read_scope_and_has_no_public_route() {
    let r = rig(true).await;
    let t = r.world.tokens();
    assert_eq!(
        r.world
            .send("GET", "/v1/titles/movie/603", &[], None)
            .await
            .status,
        401
    );
    // Auth precedes path validation
    assert_eq!(
        r.world
            .send("GET", "/v1/titles/bad/0", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(r.get(&t.control, "/v1/titles/movie/603").await.status, 403);
    assert_eq!(
        r.world
            .send("GET", "/public/titles/movie/603", &[], None)
            .await
            .status,
        404
    );
    assert_eq!(r.get(&r.owner, "/v1/titles/movie/603").await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn rating_only_title_populates_rating_and_respects_view_event_types() {
    let r = rig(true).await;
    let reply = r.get(&r.owner, "/v1/titles/movie/604").await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["history"]["plays"], 0);
    assert_eq!(body["history"]["first_at"], Value::Null);
    assert_eq!(body["history"]["last_at"], Value::Null);
    assert_eq!(body["history"]["rating"], 10);
    assert_eq!(body["history"]["rated_at"], "2026-11-12T10:00:00.000000Z");

    // A view that only allows `watch` (no `rating`) cannot see a rating-only title
    let watch_only = {
        let live = r.world.live();
        let views = r.world.app.state.views(&live);
        let view = views
            .create("Yalnız İzleme", &["watch"], &[], &[], false)
            .unwrap();
        let tokens = r.world.app.state.tokens(&live);
        format!(
            "Bearer {}",
            tokens.create_token("wo", &["read"], &view.id).unwrap()
        )
    };
    assert_eq!(r.get(&watch_only, "/v1/titles/movie/604").await.status, 404);
}
