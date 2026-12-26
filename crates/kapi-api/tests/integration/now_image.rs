//! `GET /v1/now` carries an optional `image_event` on `listening` / `watching` / `game`: the id of
//! the newest recorded event matching the slot that the caller's view allows (docs/API-SOZLESMESI.md
//! §5.3). `/public/now`, `/v1/panel/overview` and the SSE frames never carry it. Synthetic only.
use crate::common;
use common::*;
use kapi_model::Event;
use serde_json::{json, Value};

fn event(id: &str, kind: &str, source: &str, title: &str, at: &str, meta: Value) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "span", "type": kind, "source": source,
        "device_id": DEVICE, "dedup_key": format!("{source}:{id}"),
        "title": title, "subtitle": null, "started_at": at, "duration_s": 30,
        "meta": meta,
    }))
    .unwrap()
}

fn listen(id: &str, title: &str, artist: &str, album: Option<&str>, at: &str) -> Event {
    event(
        id,
        "listen",
        "lastfm",
        title,
        at,
        json!({"artist": artist, "album": album}),
    )
}

fn episode(id: &str, show: &str, title: &str, at: &str) -> Event {
    event(
        id,
        "watch",
        "trakt",
        title,
        at,
        json!({"type": "episode", "show": show, "season": 1, "episode": 1}),
    )
}

fn movie(id: &str, title: &str, at: &str) -> Event {
    event(id, "watch", "trakt", title, at, json!({"type": "movie"}))
}

fn game(id: &str, name: &str, at: &str) -> Event {
    event(id, "game", "steam", name, at, json!({"appid": 620}))
}

const SINCE: &str = "2026-11-15T12:30:00+00:00";

fn set(world: &World, slot: &str, payload: Value) {
    world
        .live()
        .ingest
        .set_now(slot, "lastfm", Some(&payload))
        .unwrap();
}

/// Events and now slots: every case has a newer decoy that must not match.
async fn setup(world: &World) {
    world.unlock().await;
    let live = world.live();
    live.ingest
        .submit_events(&[
            // album match: l2 is the newest of "Sanatçı X / Albüm 1"; `l3` is newer but hidden by title
            listen(
                "l1",
                "Parça A",
                "Sanatçı X",
                Some("Albüm 1"),
                "2026-11-10T10:00:00Z",
            ),
            listen(
                "l2",
                "Parça B",
                "Sanatçı X",
                Some("Albüm 1"),
                "2026-11-12T10:00:00Z",
            ),
            listen(
                "l3",
                "Gizli Parça",
                "Sanatçı X",
                Some("Albüm 1"),
                "2026-11-14T10:00:00Z",
            ),
            // other artist, same album name; other album of the same artist: both newer, neither matches
            listen(
                "l4",
                "Parça B",
                "Sanatçı Y",
                Some("Albüm 1"),
                "2026-11-15T10:00:00Z",
            ),
            listen(
                "l5",
                "Parça B",
                "Sanatçı X",
                Some("Albüm 2"),
                "2026-11-15T11:00:00Z",
            ),
            // no album in the slot: artist + track
            listen(
                "z0",
                "Başka",
                "Sanatçı Z",
                Some("Alb"),
                "2026-11-13T10:00:00Z",
            ),
            listen(
                "z1",
                "Tek Parça",
                "Sanatçı Z",
                Some("Alb"),
                "2026-11-11T10:00:00Z",
            ),
            // only a hidden event matches
            listen(
                "h1",
                "Gizli Parça",
                "Sanatçı H",
                Some("Alb H"),
                "2026-11-11T10:00:00Z",
            ),
            // watching
            episode("w1", "Dizi Bir", "Pilot", "2026-11-01T10:00:00Z"),
            episode("w2", "Dizi Bir", "İkinci", "2026-11-05T10:00:00Z"),
            movie("w3", "Dizi Bir", "2026-11-06T10:00:00Z"),
            episode("w4", "Dizi İki", "Pilot", "2026-11-07T10:00:00Z"),
            movie("m1", "Film Z", "2026-11-02T10:00:00Z"),
            movie("m2", "Film Z", "2026-11-03T10:00:00Z"),
            // games
            game("g1", "Oyun Q", "2026-11-01T10:00:00Z"),
            game("g2", "Oyun Q", "2026-11-04T10:00:00Z"),
            game("g3", "Oyun R", "2026-11-09T10:00:00Z"),
        ])
        .unwrap();
    set(
        world,
        "listening",
        json!({"title": "Parça B", "artist": "Sanatçı X", "album": "Albüm 1", "since": SINCE}),
    );
    set(
        world,
        "watching",
        json!({"title": "İkinci", "episode": "İkinci", "type": "episode", "show": "Dizi Bir", "since": SINCE}),
    );
    set(world, "game", json!({"name": "Oyun Q", "since": SINCE}));
    set(world, "app", json!({"name": "Editör", "since": SINCE}));
}

fn bearer(world: &World, name: &str, view: &str) -> String {
    let live = world.live();
    format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&live)
            .create_token(name, &["read"], view)
            .unwrap()
    )
}

/// A view of all event types and now slots, hiding `rules` `(field, value)`.
fn view(world: &World, name: &str, rules: &[(&str, &str)]) -> String {
    let live = world.live();
    let views = world.app.state.views(&live);
    let created = views
        .create(
            name,
            &kapi_store::views::event_type_names(),
            &["listening", "watching", "app", "game"],
            &["app"],
            false,
        )
        .unwrap();
    for (field, value) in rules {
        views.rule(&created.id, field, value, false).unwrap();
    }
    created.id
}

async fn now(world: &World, token: &str) -> Value {
    let reply = world
        .send("GET", "/v1/now", &[("Authorization", token)], None)
        .await;
    assert_eq!(reply.status, 200);
    reply.json()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_newest_matching_visible_event_is_named() {
    let world = World::new();
    setup(&world).await;
    let t = world.tokens();
    let got = now(&world, &t.read).await;
    // newest of artist+album: the hidden-by-rule `l3` is visible to the owner
    assert_eq!(got["listening"]["image_event"], "l3");
    // the show matches episodes of that show only (not the movie `w3` of the same name, not `w4`)
    assert_eq!(got["watching"]["image_event"], "w2");
    assert_eq!(got["game"]["image_event"], "g2");
    // the app slot never carries one; the rest of the slot is untouched
    assert!(got["app"].get("image_event").is_none());
    assert_eq!(got["listening"]["title"], "Parça B");
    assert!(got["updated_at"].is_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn matching_rules_without_album_for_movies_and_names() {
    let world = World::new();
    setup(&world).await;
    let t = world.tokens();
    // no album: artist + track (`z1`, not the newer `z0`)
    set(
        &world,
        "listening",
        json!({"title": "tek parça", "artist": "SANATÇI Z", "since": SINCE}),
    );
    // a movie matches movies by title: the newest `m2`
    set(
        &world,
        "watching",
        json!({"title": "Film Z", "type": "movie", "since": SINCE}),
    );
    let got = now(&world, &t.read).await;
    assert_eq!(got["listening"]["image_event"], "z1");
    assert_eq!(got["watching"]["image_event"], "m2");
    // a show slot without `type` still matches by `show`
    set(
        &world,
        "watching",
        json!({"title": "Pilot", "show": "Dizi İki", "since": SINCE}),
    );
    assert_eq!(now(&world, &t.read).await["watching"]["image_event"], "w4");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_match_means_no_field() {
    let world = World::new();
    setup(&world).await;
    let t = world.tokens();
    set(
        &world,
        "listening",
        json!({"title": "Yok", "artist": "Kimse", "album": "Hiç", "since": SINCE}),
    );
    set(
        &world,
        "watching",
        json!({"title": "Yok Film", "type": "movie", "since": SINCE}),
    );
    set(&world, "game", json!({"name": "Yok Oyun", "since": SINCE}));
    let got = now(&world, &t.read).await;
    for slot in ["listening", "watching", "game"] {
        assert!(got[slot].is_object(), "{slot}");
        assert!(got[slot].get("image_event").is_none(), "{slot}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_event_is_never_picked() {
    let world = World::new();
    setup(&world).await;
    let id = view(&world, "gizleyen", &[("title", "Gizli Parça")]);
    let token = bearer(&world, "gizleyen", &id);
    let got = now(&world, &token).await;
    // `l3` (newest) is hidden by title: the next matching visible one is named
    assert_eq!(got["listening"]["image_event"], "l2");
    assert!(!got.to_string().contains("\"l3\""));
    // the only matching event (`h1`) is hidden: the slot stays, the field does not
    set(
        &world,
        "listening",
        json!({"title": "Başka Parça", "artist": "Sanatçı H", "album": "Alb H", "since": SINCE}),
    );
    let got = now(&world, &token).await;
    assert!(got["listening"].is_object());
    assert!(got["listening"].get("image_event").is_none());
    // the owner sees it
    let t = world.tokens();
    assert_eq!(now(&world, &t.read).await["listening"]["image_event"], "h1");
    // an event type the view does not allow is not picked either
    let live = world.live();
    let narrow = world
        .app
        .state
        .views(&live)
        .create(
            "dar",
            &["listen"],
            &["listening", "watching", "game"],
            &["app"],
            false,
        )
        .unwrap();
    let got = now(&world, &bearer(&world, "dar", &narrow.id)).await;
    assert!(got["watching"].is_object() || got["watching"].is_null());
    assert!(got["watching"].get("image_event").is_none());
    assert!(got["game"].get("image_event").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_behind_a_long_tail_of_newer_ones_is_not_scanned() {
    let world = World::new();
    setup(&world).await;
    let t = world.tokens();
    // 250 newer listens of other music: the match is beyond the 200-row bound, so no field
    let many: Vec<Event> = (0..250)
        .map(|n| {
            listen(
                &format!("x{n:03}"),
                "Dolgu",
                "Dolgu Sanatçı",
                Some("Dolgu Albüm"),
                &format!("2026-11-15T{:02}:{:02}:00Z", n / 60, n % 60),
            )
        })
        .collect();
    world.live().ingest.submit_events(&many).unwrap();
    assert!(now(&world, &t.read).await["listening"]
        .get("image_event")
        .is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_v1_now_carries_it() {
    let world = World::new();
    setup(&world).await;
    let t = world.tokens();
    // the public view shows the same slots and events
    let live = world.live();
    world
        .app
        .state
        .views(&live)
        .update(
            "public",
            "Public",
            &kapi_store::views::event_type_names(),
            &kapi_store::views::NOW_SLOTS,
            &kapi_store::views::USAGE_KINDS,
            Some(true),
            false,
        )
        .unwrap();
    assert_eq!(now(&world, &t.read).await["listening"]["image_event"], "l3");

    let public = world.send("GET", "/public/now", &[], None).await;
    assert_eq!(public.status, 200);
    assert_eq!(public.json()["listening"]["title"], "Parça B");
    assert!(!public.json().to_string().contains("image_event"));

    let overview = world
        .send(
            "GET",
            "/v1/panel/overview",
            &[("Authorization", &t.read)],
            None,
        )
        .await;
    assert_eq!(overview.status, 200);
    assert!(overview.json()["now"]["listening"].is_object());
    assert!(!overview.json().to_string().contains("image_event"));

    let (_body, hello) = open_stream(&world, &[("Authorization", &t.read)]).await;
    assert!(
        hello.contains("Parça B") && !hello.contains("image_event"),
        "{hello}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_session_gets_it_with_its_own_view() {
    let world = World::new();
    setup(&world).await;
    let id = view(&world, "uygulama", &[("title", "Gizli Parça")]);
    let token = bearer(&world, "uygulama", &id);
    let login = world
        .send(
            "POST",
            "/v1/app/login",
            &[],
            Some(json!({"token": token.strip_prefix("Bearer ").unwrap()})),
        )
        .await;
    assert_eq!(login.status, 204);
    let cookie = login
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("; ");
    let reply = world
        .send("GET", "/v1/now", &[("Cookie", cookie.as_str())], None)
        .await;
    assert_eq!(reply.status, 200);
    let got = reply.json();
    assert_eq!(
        got["listening"]["image_event"], "l2",
        "the session's view hides l3"
    );
    assert_eq!(got["watching"]["image_event"], "w2");
    assert_eq!(got["game"]["image_event"], "g2");
}
