//! 7.0.3 acceptance: `GET /v1/image/events/{id}` (image proxy route). Synthetic only: a fake
//! `ImageBackend` stands in for the network, so these tests prove what the *API* lets through:
//! identity, view privacy (a hidden event never reaches the backend), derivation from kapi's own
//! records (never from the request), no query/URL input, headers, and the revocation re-check.
use crate::common;
use common::*;
use kapi_api::media_routes::target_for;
use kapi_api::runner::{BoxFuture, ImageBackend, ImageData, ImageFail, ImageRef};
use kapi_model::Event;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const REL: &str = "11111111-2222-3333-4444-555555555555";
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 7, 7];

type Hook = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<ImageRef>>,
    fail: Mutex<Option<ImageFail>>,
    hook: Mutex<Option<Hook>>,
}
impl ImageBackend for Fake {
    fn fetch(&self, reference: ImageRef) -> BoxFuture<'_, Result<ImageData, ImageFail>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(reference);
            if let Some(hook) = self.hook.lock().unwrap().as_ref() {
                hook();
            }
            match *self.fail.lock().unwrap() {
                Some(fail) => Err(fail),
                None => Ok(ImageData {
                    content_type: "image/png",
                    bytes: Arc::new(PNG.to_vec()),
                }),
            }
        })
    }
}
impl Fake {
    fn asked(&self) -> Vec<ImageRef> {
        self.asked.lock().unwrap().clone()
    }
}

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

fn world() -> (World, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let shared = Arc::clone(&fake);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.images = Some(shared as Arc<dyn ImageBackend>)
        })),
        ..Options::default()
    });
    (world, fake)
}

fn event(id: &str, source: &str, kind: &str, title: &str, meta: Value) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "span", "type": kind, "source": source,
        "device_id": DEVICE, "dedup_key": format!("{source}:{id}"),
        "title": title, "subtitle": "Örnek Grup", "started_at": AT, "duration_s": 30,
        "meta": meta,
    }))
    .unwrap()
}

/// Seeds the golden events plus a Steam game, a Trakt movie, and the media cache entries
/// owner-triggered enrichment would have written (music for events 1 and 2, TMDB for the movie).
fn setup(world: &World) {
    world.seed();
    let live = world.live();
    live.ingest
        .submit_events(&[
            event("steam-1", "steam", "game", "Oyun", json!({"appid": 620})),
            event(
                "steam-bad",
                "steam",
                "game",
                "Oyun",
                json!({"appid": "620/../x"}),
            ),
            event(
                "movie-1",
                "trakt",
                "watch",
                "Film",
                json!({"type": "movie", "tmdb_id": 603}),
            ),
        ])
        .unwrap();
    let put = |id: &str, metadata: Value| {
        let found = kapi_store::queries::event_by_id(&live.db, id)
            .unwrap()
            .unwrap();
        let target = target_for(&found).expect("media target");
        kapi_store::media::put(
            &live.db,
            &target.key(),
            &metadata,
            None,
            0.0,
            kapi_model::Utc::MIN,
        )
        .unwrap();
    };
    put(
        "event-000001",
        json!({"status": "ready", "provider": "musicbrainz", "release_mbid": REL}),
    );
    put(
        "event-000002",
        json!({"status": "ready", "provider": "musicbrainz", "release_mbid": REL}),
    );
    put(
        "movie-1",
        json!({"status": "ready", "provider": "tmdb", "poster_path": "/abc123.jpg"}),
    );
}

fn url(id: &str) -> String {
    format!("/v1/image/events/{id}")
}

#[tokio::test(flavor = "multi_thread")]
async fn identity_is_required_and_the_image_comes_with_strict_headers() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    assert_eq!(
        world.send("GET", &url("steam-1"), &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send("GET", &url("steam-1"), &auth("Bearer nonsense"), None)
            .await
            .status,
        401
    );
    assert!(fake.asked().is_empty(), "no identity, no fetch");

    let ok = world
        .send("GET", &url("steam-1"), &auth(&t.read), None)
        .await;
    assert_eq!(ok.status, 200);
    assert_eq!(&ok.body[..], PNG);
    assert_eq!(ok.header("content-type").as_deref(), Some("image/png"));
    assert_eq!(ok.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(
        ok.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        ok.header("content-security-policy").as_deref(),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        ok.header("cross-origin-resource-policy").as_deref(),
        Some("same-origin")
    );
    assert_eq!(ok.header("vary").as_deref(), Some("Authorization, Cookie"));
    assert_eq!(fake.asked(), [ImageRef::Steam(620)]);

    // JSON error replies stay no-store
    let miss = world.send("GET", &url("nope"), &auth(&t.read), None).await;
    assert_eq!(miss.status, 404);
    assert_eq!(miss.header("cache-control").as_deref(), Some("no-store"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reference_comes_from_kapis_records_never_from_the_request() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    for (id, want) in [
        ("steam-1", ImageRef::Steam(620)),
        ("event-000001", ImageRef::CoverArt(REL.into())),
        ("movie-1", ImageRef::Tmdb("/abc123.jpg".into())),
    ] {
        let reply = world.send("GET", &url(id), &auth(&t.read), None).await;
        assert_eq!(reply.status, 200, "{id}");
        assert_eq!(fake.asked().last(), Some(&want), "{id}");
    }
    let before = fake.asked().len();
    // no usable record: malformed app id, no enrichment cache, unknown event
    for id in ["steam-bad", "event-000003", "no-such-event"] {
        assert_eq!(
            world
                .send("GET", &url(id), &auth(&t.read), None)
                .await
                .status,
            404,
            "{id}"
        );
    }
    // arbitrary URLs, URL-shaped ids and query input are refused before any fetch
    for path in [
        "/v1/image/events/https%3A%2F%2Fevil.example%2Fx.png",
        "/v1/image/events/..%2F..%2Fsteam-1",
        "/v1/image?url=https://evil.example/x.png",
        "/v1/image/https://evil.example/x.png",
        "/v1/image/events/",
    ] {
        let reply = world.send("GET", path, &auth(&t.read), None).await;
        assert_eq!(reply.status, 404, "{path}");
    }
    for query in ["?url=https://evil.example/x.png", "?width=5", "?"] {
        let reply = world
            .send(
                "GET",
                &format!("{}{query}", url("steam-1")),
                &auth(&t.read),
                None,
            )
            .await;
        // a bare `?` carries no parameter
        assert_eq!(
            reply.status,
            if query == "?" { 200 } else { 400 },
            "{query}"
        );
    }
    assert_eq!(fake.asked().len(), before + 1);
    // other methods, and the public tree, do not exist
    assert_eq!(
        world
            .send("POST", &url("steam-1"), &auth(&t.read), Some(json!({})))
            .await
            .status,
        405
    );
    assert_eq!(
        world
            .send("GET", "/public/image/events/steam-1", &[], None)
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_recorded_cover_source_decides_between_cover_art_and_lastfm() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    let live = world.live();
    let put = |id: &str, metadata: Value| {
        let found = kapi_store::queries::event_by_id(&live.db, id)
            .unwrap()
            .unwrap();
        let target = target_for(&found).expect("media target");
        kapi_store::media::put(
            &live.db,
            &target.key(),
            &metadata,
            None,
            0.0,
            kapi_model::Utc::MIN,
        )
        .unwrap();
    };
    let file = "0123456789abcdef0123456789abcdef.png";
    // Last.fm cover: the stored file name (the release id, if any, is not used)
    put(
        "event-000001",
        json!({"status": "ready", "provider": "musicbrainz", "release_mbid": REL,
               "cover_source": "lastfm", "lastfm_image": file}),
    );
    let reply = world
        .send("GET", &url("event-000001"), &auth(&t.read), None)
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(fake.asked().last(), Some(&ImageRef::LastFm(file.into())));
    // an explicit Cover Art Archive source, and an older entry without a source, use the release
    for source in [Some("coverartarchive"), None] {
        let mut metadata =
            json!({"status": "ready", "provider": "musicbrainz", "release_mbid": REL});
        if let Some(source) = source {
            metadata["cover_source"] = json!(source);
        }
        put("event-000001", metadata);
        let reply = world
            .send("GET", &url("event-000001"), &auth(&t.read), None)
            .await;
        assert_eq!(reply.status, 200);
        assert_eq!(fake.asked().last(), Some(&ImageRef::CoverArt(REL.into())));
    }
    // a Last.fm entry that lost its file name (or is not ready) yields no reference at all
    let asked = fake.asked().len();
    for metadata in [
        json!({"status": "ready", "provider": "musicbrainz", "release_mbid": REL, "cover_source": "lastfm"}),
        json!({"status": "ready", "provider": "musicbrainz", "cover_source": "lastfm", "lastfm_image": 7}),
        json!({"status": "unavailable", "provider": "musicbrainz", "cover_source": "lastfm", "lastfm_image": file}),
        json!({"status": "not_found", "provider": "musicbrainz"}),
    ] {
        put("event-000001", metadata);
        assert_eq!(
            world
                .send("GET", &url("event-000001"), &auth(&t.read), None)
                .await
                .status,
            404
        );
    }
    assert_eq!(fake.asked().len(), asked, "no reference, no fetch");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_never_gets_the_image_of_an_event_it_hides() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    // visible to the private view: a listen event of an allowed artist
    assert_eq!(
        world
            .send("GET", &url("event-000001"), &auth(&t.private), None)
            .await
            .status,
        200
    );
    assert_eq!(fake.asked().len(), 1);
    // hidden by the artist rule, hidden by event type (game/watch are not in the view)
    for id in ["event-000002", "steam-1", "movie-1"] {
        assert_eq!(
            world
                .send("GET", &url(id), &auth(&t.private), None)
                .await
                .status,
            404,
            "{id}"
        );
    }
    assert_eq!(fake.asked().len(), 1, "a hidden event reaches no backend");
    // the owner still sees them; a hidden event answers exactly like a missing one
    let hidden = world
        .send("GET", &url("event-000002"), &auth(&t.private), None)
        .await;
    let missing = world
        .send("GET", &url("missing"), &auth(&t.private), None)
        .await;
    assert_eq!(
        (hidden.status, &hidden.body),
        (missing.status, &missing.body)
    );
    assert_eq!(
        world
            .send("GET", &url("event-000002"), &auth(&t.read), None)
            .await
            .status,
        200
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_changed_while_the_image_is_fetched_still_wins() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    let state = world.app.state.clone();
    let view = t.private_view.clone();
    *fake.hook.lock().unwrap() = Some(Box::new(move || {
        let live = state.live().expect("unlocked");
        state
            .views(&live)
            .rule(&view, "artist", "Örnek Grup", false)
            .unwrap();
    }));
    let reply = world
        .send("GET", &url("event-000001"), &auth(&t.private), None)
        .await;
    assert_eq!(fake.asked().len(), 1, "the fetch had started");
    assert_eq!(reply.status, 404);
    assert!(reply.body.len() < 100, "no image bytes in the reply");
}

#[tokio::test(flavor = "multi_thread")]
async fn backend_failures_map_to_fixed_statuses_and_no_backend_means_404() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    for (fail, status) in [
        (ImageFail::NotFound, 404),
        (ImageFail::Invalid, 404),
        (ImageFail::Busy, 429),
        (ImageFail::Upstream, 502),
    ] {
        *fake.fail.lock().unwrap() = Some(fail);
        let reply = world
            .send("GET", &url("steam-1"), &auth(&t.read), None)
            .await;
        assert_eq!(reply.status, status, "{fail:?}");
        assert!(!reply.body.starts_with(PNG));
        if status == 429 {
            assert_eq!(reply.header("retry-after").as_deref(), Some("1"));
        }
    }
    let bare = World::new();
    bare.unlock().await;
    setup(&bare);
    let bt = bare.tokens();
    assert_eq!(
        bare.send("GET", &url("steam-1"), &auth(&bt.read), None)
            .await
            .status,
        404
    );
    assert_eq!(
        bare.send("GET", &url("steam-1"), &[], None).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_and_reunlock_during_fetch_rejects_send_via_unlock_gen() {
    let (world, fake) = world();
    world.unlock().await;
    setup(&world);
    let t = world.tokens();
    let gen_before = world.app.state.live().expect("unlocked").gen;
    let state = world.app.state.clone();
    *fake.hook.lock().unwrap() = Some(Box::new(move || {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                let lc = state.lifecycle().await;
                lc.lock(true).await;
                lc.unlock(PASSWORD).await.unwrap();
            });
        });
    }));
    let reply = world
        .send("GET", &url("steam-1"), &auth(&t.read), None)
        .await;
    *fake.hook.lock().unwrap() = None;
    assert_eq!(fake.asked().len(), 1, "the fetch had started");
    assert_ne!(
        world.app.state.live().expect("re-unlocked").gen,
        gen_before,
        "re-unlocking must advance UnlockGen"
    );
    assert_eq!(
        reply.status, 404,
        "gated barrier must reject send when UnlockGen changed during fetch"
    );
    assert!(!reply.body.starts_with(PNG), "no image bytes may be sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn igdb_cached_cover_resolves_for_retroachievements_game_events() {
    let (world, fake) = world();
    world.unlock().await;
    let t = world.tokens();
    let live = world.live();
    let ra_game = Event::from_value(&json!({
        "id": "ra-1",
        "kind": "instant",
        "type": "game",
        "source": "retroachievements",
        "device_id": DEVICE,
        "dedup_key": "retroachievements:play:acct:42:2026-11-15T12:30:00Z",
        "title": "Super Metroid",
        "subtitle": "SNES",
        "started_at": AT,
        "meta": {"ra_game_id": 42, "console": "SNES", "num_achieved": 3, "num_possible": 40},
    }))
    .unwrap();
    live.ingest
        .submit_events(std::slice::from_ref(&ra_game))
        .unwrap();
    let target = target_for(&ra_game).expect("igdb target");
    assert_eq!(target.provider, "igdb");
    kapi_store::media::put(
        &live.db,
        &target.key(),
        &json!({
            "status": "ready",
            "provider": "igdb",
            "kind": "game",
            "cover_image_id": "co2abc",
            "attribution": "Data provided by IGDB.",
        }),
        None,
        0.0,
        kapi_model::Utc::MIN,
    )
    .unwrap();
    let reply = world.send("GET", &url("ra-1"), &auth(&t.read), None).await;
    assert_eq!(reply.status, 200);
    assert_eq!(fake.asked().last(), Some(&ImageRef::Igdb("co2abc".into())));
}
