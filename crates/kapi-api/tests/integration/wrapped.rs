//! 8.3 acceptance: `GET /v1/wrapped/{year}` (`docs/WRAPPED.md`). Everything is synthetic: a
//! temporary vault, a manual clock (2026-11-15T12:30:00Z) and an in-process transport.
//!
//! The yearly document is one job of the 4.1 summary machinery, so these tests prove what is
//! specific to it: hand-computed highlights, the first-time artists, streak and busiest day and
//! month, stable order on ties, the year boundary in the user's time zone, partial/empty/invalid
//! years, the view filter (closed types are `null`, hidden artists vanish) and the schema.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_model::{Event, UsageHour};
use kapi_store::views::event_type_names;
use serde_json::{json, Value};

#[allow(clippy::too_many_arguments)]
fn ev(
    id: &str,
    kind: &str,
    source: &str,
    at: &str,
    title: &str,
    subtitle: Option<&str>,
    duration: Option<i64>,
    meta: Value,
) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": if duration.is_some() { "span" } else { "instant" },
        "type": kind, "source": source, "device_id": DEVICE,
        "dedup_key": format!("{source}:{id}"), "title": title, "subtitle": subtitle,
        "started_at": at, "duration_s": duration, "meta": meta,
    }))
    .unwrap()
}

fn listen(id: &str, at: &str, title: &str, artist: &str) -> Event {
    ev(
        id,
        "listen",
        "lastfm",
        at,
        title,
        Some(artist),
        None,
        json!({"artist": artist, "album": format!("Albüm {artist}")}),
    )
}

fn episode(id: &str, at: &str, show: &str, number: i64, duration: Option<i64>) -> Event {
    ev(
        id,
        "watch",
        "trakt",
        at,
        &format!("Bölüm {number}"),
        Some(show),
        duration,
        json!({"type": "episode", "show": show, "season": 1, "episode": number}),
    )
}

fn book(id: &str, title: &str, finished: &str) -> Event {
    ev(
        id,
        "read",
        "hardcover",
        &format!("{finished}T00:00:00Z"),
        title,
        None,
        None,
        json!({
            "source_completion_current": true, "time_precision": "day",
            "source_finished_at": finished, "source_title": title,
        }),
    )
}

fn play(id: &str, at: &str, title: &str, seconds: i64) -> Event {
    ev(
        id,
        "game",
        "steam",
        at,
        title,
        None,
        Some(seconds),
        json!({"estimated": false}),
    )
}

fn usage(hour: &str, kind: &str, name: &str, seconds: i64) -> UsageHour {
    UsageHour::from_value(&json!({
        "hour": hour, "kind": kind, "name": name, "seconds": seconds,
        "device_id": DEVICE, "source": "activitywatch",
    }))
    .unwrap()
}

/// 2024 is the history; 2025 is the year the document is computed for.
///
/// Listens of 2025: 10, 11, 12 and 14 March (streak 3 days), 1 and 2 April (streak 2),
/// four on 5 May (busiest day) and one on 1 June. March and May both hold four (the earlier
/// month wins the tie). "Ortak Sanatçı" was already heard in 2024; "Eski Sanatçı" only there.
fn records() -> Vec<Event> {
    let mut all = vec![
        listen(
            "l-2024-a",
            "2024-06-01T10:00:00Z",
            "Eski Parça",
            "Eski Sanatçı",
        ),
        listen(
            "l-2024-b",
            "2024-08-01T10:00:00Z",
            "Parça 1",
            "Ortak Sanatçı",
        ),
        listen(
            "l-2025-m10",
            "2025-03-10T10:00:00Z",
            "Parça 1",
            "Ortak Sanatçı",
        ),
        listen("l-2025-m11", "2025-03-11T10:00:00Z", "Parça 2", "Yeni A"),
        listen("l-2025-m12", "2025-03-12T10:00:00Z", "Parça 3", "Yeni B"),
        listen(
            "l-2025-m14",
            "2025-03-14T10:00:00Z",
            "Parça 1",
            "Ortak Sanatçı",
        ),
        listen("l-2025-a01", "2025-04-01T10:00:00Z", "Parça 4", "Yeni A"),
        listen("l-2025-a02", "2025-04-02T10:00:00Z", "Parça 4", "Yeni A"),
        listen("l-2025-y1", "2025-05-05T10:00:00Z", "Parça 5", "Yeni C"),
        listen("l-2025-y2", "2025-05-05T11:00:00Z", "Parça 5", "Yeni C"),
        listen(
            "l-2025-y3",
            "2025-05-05T12:00:00Z",
            "Parça 1",
            "Ortak Sanatçı",
        ),
        listen("l-2025-y4", "2025-05-05T13:00:00Z", "Parça 2", "Yeni A"),
        listen("l-2025-j01", "2025-06-01T10:00:00Z", "Parça 6", "Yeni A"),
    ];
    all.extend([
        episode("w-1", "2025-02-01T20:00:00Z", "Dizi Bir", 1, Some(2400)),
        episode("w-2", "2025-02-02T20:00:00Z", "Dizi Bir", 2, Some(2400)),
        episode("w-3", "2025-02-03T20:00:00Z", "Dizi Bir", 3, Some(2400)),
        episode("w-4", "2025-02-04T20:00:00Z", "Dizi İki", 1, None),
        ev(
            "w-film",
            "watch",
            "trakt",
            "2025-07-04T20:00:00Z",
            "Film X",
            None,
            Some(6000),
            json!({"type": "movie"}),
        ),
        book("b-1", "Kitap A", "2025-04-20"),
        book("b-2", "Kitap B", "2025-09-01"),
        book("b-old", "Kitap Eski", "2024-12-31"),
        play("g-1", "2025-05-01T18:00:00Z", "Oyun Bir", 3600),
        play("g-2", "2025-05-02T18:00:00Z", "Oyun İki", 1800),
        play("g-3", "2025-05-03T18:00:00Z", "Oyun İki", 1800),
        ev(
            "a-1",
            "achievement",
            "steam",
            "2025-05-01T19:00:00Z",
            "Başarım",
            Some("Oyun Bir"),
            None,
            json!({"game": "Oyun Bir"}),
        ),
    ]);
    all
}

fn seed(world: &World, events: &[Event]) {
    let live = world.live();
    live.ingest.submit_events(events).unwrap();
    live.ingest
        .upsert_usage(&[
            usage("2025-03-10T09:00:00Z", "app", "Editör", 3600),
            usage("2025-03-10T11:00:00Z", "app", "Editör", 3600),
            usage("2025-03-10T10:00:00Z", "app", "Tarayıcı", 3000),
            usage("2025-03-10T10:00:00Z", "domain", "ornek.invalid", 600),
        ])
        .unwrap();
}

async fn ready() -> (World, Tokens) {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    seed(&world, &records());
    (world, tokens)
}

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

/// Follow a `202` through `GET /v1/summary/jobs/{id}` until the answer is final.
async fn get(world: &World, token: &str, path: &str) -> Reply {
    let mut reply = world.send("GET", path, &auth(token), None).await;
    for _ in 0..60 {
        if reply.status != 202 {
            return reply;
        }
        let job = reply.json()["job_id"].as_str().unwrap().to_owned();
        reply = world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{job}"),
                &auth(token),
                None,
            )
            .await;
    }
    panic!("never finished: {}", reply.status);
}

async fn wrapped(world: &World, token: &str, path: &str) -> Value {
    let reply = get(world, token, path).await;
    assert_eq!(
        reply.status,
        200,
        "{path}: {}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.json()
}

fn names(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

fn counts(rows: &Value) -> Vec<i64> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["count"].as_i64().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_year_document_holds_the_hand_computed_highlights() {
    let (world, t) = ready().await;
    let doc = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(doc["year"], 2025);
    assert_eq!(doc["partial"], false);
    assert_eq!(doc["through"], Value::Null);
    assert_eq!(doc["period"]["kind"], "year");
    assert_eq!(doc["period"]["key"], "2025");
    assert_eq!(doc["period"]["start"], "2025-01-01T00:00:00Z");
    assert_eq!(doc["period"]["end"], "2026-01-01T00:00:00Z");
    assert_eq!(doc["period"]["bucket"], "day");

    let music = &doc["music"];
    assert_eq!(music["total"]["count"], 11);
    // Last.fm scrobbles carry no duration: none is invented
    assert_eq!(music["total"]["duration_s"], Value::Null);
    assert_eq!(music["distinct_artists"], 4);
    // Ortak Sanatçı was heard in 2024 already; Eski Sanatçı is not a 2025 artist at all
    assert_eq!(music["new_artists"], 3);
    assert_eq!(
        names(&music["top_artists"]),
        ["Yeni A", "Ortak Sanatçı", "Yeni C", "Yeni B"]
    );
    assert_eq!(counts(&music["top_artists"]), [5, 3, 2, 1]);
    // ties (2, 2, 2, 1, 1) keep the normalized-name order; only five rows are listed
    assert_eq!(
        names(&music["top_tracks"]),
        [
            "Parça 1 · Ortak Sanatçı",
            "Parça 2 · Yeni A",
            "Parça 4 · Yeni A",
            "Parça 5 · Yeni C",
            "Parça 3 · Yeni B",
        ]
    );
    assert_eq!(counts(&music["top_tracks"]), [3, 2, 2, 2, 1]);
    assert_eq!(music["top_albums"].as_array().unwrap().len(), 4);
    // the cover reference is the newest event of the group, as in the stats rankings
    assert_eq!(music["top_artists"][0]["image_event"], "l-2025-j01");
    assert_eq!(
        music["busiest_day"],
        json!({"date": "2025-05-05", "count": 4})
    );
    // March and May both hold four listens: the earlier month wins
    assert_eq!(
        music["busiest_month"],
        json!({"month": "2025-03", "count": 4})
    );
    assert_eq!(
        music["longest_streak"],
        json!({"days": 3, "start": "2025-03-10", "end": "2025-03-12"})
    );

    let watch = &doc["watch"];
    assert_eq!(watch["total"]["count"], 5);
    assert_eq!(watch["total"]["episodes"]["count"], 4);
    assert_eq!(watch["total"]["movies"]["count"], 1);
    assert_eq!(watch["total"]["shows_count"], 2);
    assert_eq!(watch["total"]["duration_s"], 2400 * 3 + 6000);
    assert_eq!(names(&watch["top_shows"]), ["Dizi Bir", "Dizi İki"]);
    assert_eq!(watch["top_shows"][0]["seconds"], 7200);
    // no source duration, no duration
    assert_eq!(watch["top_shows"][1]["seconds"], Value::Null);
    assert_eq!(names(&watch["top_movies"]), ["Film X"]);

    let books = &doc["books"];
    assert_eq!(books["total"]["count"], 2);
    assert_eq!(books["truncated"], false);
    assert_eq!(names(&books["books"]), ["Kitap A", "Kitap B"]);

    let games = &doc["games"];
    assert_eq!(games["total"]["count"], 3);
    assert_eq!(games["achievements"]["count"], 1);
    // both played 3600 s: the tie falls back to the name
    assert_eq!(names(&games["top_games"]), ["Oyun Bir", "Oyun İki"]);
    assert_eq!(games["top_games"][0]["seconds"], 3600);

    let usage = &doc["usage"];
    assert_eq!(usage["app_seconds"], 10200);
    assert_eq!(names(&usage["top_apps"]), ["Editör", "Tarayıcı"]);

    // the same answer twice (cached or recomputed), byte for byte
    let again = get(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(again.json(), doc);
}

#[tokio::test(flavor = "multi_thread")]
async fn years_are_validated_after_authorization_and_the_running_year_is_partial() {
    let (world, t) = ready().await;
    // anonymous 401 and wrong scope 403 come before any parameter or year complaint
    for path in [
        "/v1/wrapped/2025",
        "/v1/wrapped/2999",
        "/v1/wrapped/abc?x=1",
    ] {
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            401,
            "{path}"
        );
        assert_eq!(
            world
                .send("GET", path, &auth(&t.control), None)
                .await
                .status,
            403,
            "{path}"
        );
    }
    for path in [
        "/v1/wrapped/2027",
        "/v1/wrapped/1969",
        "/v1/wrapped/0000",
        "/v1/wrapped/26",
        "/v1/wrapped/02025",
        "/v1/wrapped/2025-11",
        "/v1/wrapped/abcd",
        "/v1/wrapped/%2B025",
        "/v1/wrapped/2025?limit=5",
        "/v1/wrapped/2025?tz=Nope",
    ] {
        let reply = world.send("GET", path, &auth(&t.read), None).await;
        assert_eq!(reply.status, 400, "{path}");
    }
    assert_eq!(
        world
            .send("POST", "/v1/wrapped/2025", &auth(&t.read), None)
            .await
            .status,
        405
    );
    // a year with no data is a valid, empty document
    let empty = wrapped(&world, &t.read, "/v1/wrapped/2000").await;
    assert_eq!(empty["partial"], false);
    assert_eq!(empty["music"]["total"]["count"], 0);
    assert_eq!(empty["music"]["distinct_artists"], 0);
    assert_eq!(empty["music"]["new_artists"], 0);
    assert_eq!(empty["music"]["top_artists"], json!([]));
    assert_eq!(empty["music"]["busiest_day"], Value::Null);
    assert_eq!(empty["music"]["busiest_month"], Value::Null);
    assert_eq!(empty["music"]["longest_streak"], Value::Null);
    assert_eq!(empty["watch"]["total"]["count"], 0);
    assert_eq!(empty["watch"]["total"]["duration_s"], Value::Null);
    assert_eq!(empty["books"]["books"], json!([]));
    assert_eq!(empty["games"]["top_games"], json!([]));
    assert_eq!(empty["usage"]["app_seconds"], 0);
    // the running year: the clock stands at 2026-11-15T12:30Z
    world.seed();
    let now = wrapped(&world, &t.read, "/v1/wrapped/2026").await;
    assert_eq!(now["year"], 2026);
    assert_eq!(now["partial"], true);
    assert_eq!(now["through"], "2026-11-15T12:30:00Z");
    // The harness seeds two listens exactly at the exclusive cutoff.
    assert_eq!(now["music"]["total"]["count"], 0);
    world.advance(60);
    let later = wrapped(&world, &t.read, "/v1/wrapped/2026").await;
    assert_eq!(later["through"], "2026-11-15T12:31:00Z");
    assert_eq!(later["music"]["total"]["count"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_wrapped_excludes_future_events_and_clips_spans_at_through() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    seed(
        &world,
        &[
            ev(
                "crosses-through",
                "listen",
                "lastfm",
                "2026-11-15T12:29:00Z",
                "Önce",
                Some("Sanatçı"),
                Some(180),
                json!({"artist": "Sanatçı"}),
            ),
            listen("future", "2026-11-15T12:31:00Z", "Sonra", "Başka Sanatçı"),
        ],
    );
    world
        .live()
        .ingest
        .upsert_usage(&[usage("2026-11-15T12:00:00Z", "app", "Editor", 3600)])
        .unwrap();

    let doc = wrapped(&world, &t.read, "/v1/wrapped/2026").await;
    assert_eq!(doc["through"], "2026-11-15T12:30:00Z");
    assert_eq!(doc["music"]["total"]["count"], 1);
    assert_eq!(doc["music"]["total"]["duration_s"], 60);
    assert_eq!(names(&doc["music"]["top_tracks"]), ["Önce · Sanatçı"]);
    assert_eq!(doc["usage"]["app_seconds"], 1800);
    assert_eq!(doc["usage"]["top_apps"][0]["seconds"], 1800);

    let monthly = wrapped(&world, &t.read, "/v1/wrapped/2026/monthly-top").await;
    let tracks = &monthly["music"]["months"][10]["top_tracks"];
    assert_eq!(names(tracks), ["Önce · Sanatçı"]);
    assert_eq!(tracks[0]["seconds"], 60);
    let parts = wrapped(&world, &t.read, "/v1/wrapped/2026/day-parts").await;
    assert_eq!(parts["usage"]["total"], 1800);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_year_starts_and_ends_at_the_local_midnight() {
    let (world, t) = ready().await;
    seed(
        &world,
        &[
            // 23:30 on 31 December in New York is already 1 January in UTC
            listen("tz-1", "2026-01-01T04:30:00Z", "Gece", "Gece Sanatçı"),
            // 00:30 on 1 January in New York is still the old year in no zone at all
            listen("tz-2", "2026-01-01T05:30:00Z", "Sabah", "Gece Sanatçı"),
        ],
    );
    let count = |doc: &Value| doc["music"]["total"]["count"].as_i64().unwrap();
    let local = wrapped(&world, &t.read, "/v1/wrapped/2025?tz=America/New_York").await;
    assert_eq!(local["period"]["timezone"], "America/New_York");
    assert_eq!(local["period"]["start"], "2025-01-01T05:00:00Z");
    assert_eq!(local["period"]["end"], "2026-01-01T05:00:00Z");
    // 11 of the fixture plus the 23:30 one
    assert_eq!(count(&local), 12);
    assert_eq!(local["music"]["distinct_artists"], 5);
    let utc = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(count(&utc), 11);
    // in New York the later event opens the next year, the earlier one belongs to the old year
    let next = wrapped(&world, &t.read, "/v1/wrapped/2026?tz=America/New_York").await;
    assert_eq!(next["music"]["longest_streak"]["days"], 1);
    assert_eq!(next["music"]["longest_streak"]["start"], "2026-01-01");
    // the vault time zone setting decides when no `tz` is given
    let reply = world
        .send(
            "PUT",
            "/v1/settings",
            &auth(&t.admin),
            Some(json!({"timezone": "America/New_York"})),
        )
        .await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let setting = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(setting, local);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streak_never_runs_across_the_new_year() {
    let (world, t) = ready().await;
    seed(
        &world,
        &[
            listen("s-1", "2025-12-30T10:00:00Z", "A", "Seri"),
            listen("s-2", "2025-12-31T10:00:00Z", "B", "Seri"),
            listen("s-3", "2026-01-01T10:00:00Z", "C", "Seri"),
        ],
    );
    let old = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    // the 10 March run of three days is still the longest; the year-end run has two
    assert_eq!(old["music"]["longest_streak"]["days"], 3);
    let new = wrapped(&world, &t.read, "/v1/wrapped/2026").await;
    assert_eq!(new["music"]["longest_streak"]["days"], 1);
    assert_eq!(new["music"]["longest_streak"]["start"], "2026-01-01");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_decides_what_a_year_may_show() {
    let (world, _t) = ready().await;
    let live = world.live();
    let state = &world.app.state;
    let token = |view: &str| {
        format!(
            "Bearer {}",
            state
                .tokens(&live)
                .create_token(&format!("w-{view}"), &["read"], view)
                .unwrap()
        )
    };
    let views = state.views(&live);

    // listening only, one artist hidden: every other section is closed, the artist is gone
    let music = views
        .create("yalnız müzik", &["listen"], &[], &[], false)
        .unwrap();
    views.rule(&music.id, "artist", "Yeni A", false).unwrap();
    let doc = wrapped(&world, &token(&music.id), "/v1/wrapped/2025").await;
    for section in ["watch", "books", "games", "usage"] {
        assert_eq!(doc[section], Value::Null, "{section}");
    }
    assert_eq!(doc["music"]["total"]["count"], 6);
    assert_eq!(doc["music"]["distinct_artists"], 3);
    assert_eq!(
        names(&doc["music"]["top_artists"]),
        ["Ortak Sanatçı", "Yeni C", "Yeni B"]
    );
    // the hidden artist is nowhere in the answer, in no field
    let text = serde_json::to_string(&doc).unwrap();
    assert!(!text.contains("Yeni A"), "{text}");
    assert!(!text.contains("Parça 4"), "{text}");
    // the hidden listens cannot be the busiest day or the streak either
    assert_eq!(
        doc["music"]["busiest_day"],
        json!({"date": "2025-05-05", "count": 3})
    );
    assert_eq!(doc["music"]["longest_streak"]["days"], 1);
    // ... and they are not "heard before" for another view: 2024's Ortak Sanatçı still is
    assert_eq!(doc["music"]["new_artists"], 2);

    // an artist hidden in the history is no history: Ortak Sanatçı disappears altogether
    let hide_old = views
        .create("eskiyi gizle", &["listen"], &[], &[], false)
        .unwrap();
    views
        .rule(&hide_old.id, "artist", "Ortak Sanatçı", false)
        .unwrap();
    let doc = wrapped(&world, &token(&hide_old.id), "/v1/wrapped/2025").await;
    assert_eq!(doc["music"]["distinct_artists"], 3);
    assert_eq!(doc["music"]["new_artists"], 3);

    // everything allowed but no usage kinds: usage is closed, achievements are open
    let no_usage = views
        .create("kullanımsız", &event_type_names(), &[], &[], false)
        .unwrap();
    let doc = wrapped(&world, &token(&no_usage.id), "/v1/wrapped/2025").await;
    assert_eq!(doc["usage"], Value::Null);
    assert_eq!(doc["games"]["achievements"]["count"], 1);
    assert_eq!(doc["watch"]["total"]["count"], 5);

    // the built-in public view never shows achievements, even when its list names them
    live.db
        .execute(
            "UPDATE views SET enabled = 1, event_types_json = ?, usage_kinds_json = ? \
             WHERE id = 'public'",
            [
                json!(event_type_names()).to_string(),
                json!(["app", "domain"]).to_string(),
            ],
        )
        .unwrap();
    let doc = wrapped(&world, &token("public"), "/v1/wrapped/2025").await;
    assert_eq!(doc["games"]["achievements"], Value::Null);
    assert_eq!(doc["games"]["total"]["count"], 3);
    assert_eq!(doc["usage"]["app_seconds"], 10200);

    // a view that hides a show, a book and a game removes them from lists *and* totals
    let hiding = views
        .create("saklayan", &event_type_names(), &[], &["app"], false)
        .unwrap();
    for (field, value) in [
        ("show", "Dizi Bir"),
        ("title", "Kitap A"),
        ("game", "Oyun İki"),
        ("app", "Editör"),
    ] {
        views.rule(&hiding.id, field, value, false).unwrap();
    }
    let doc = wrapped(&world, &token(&hiding.id), "/v1/wrapped/2025").await;
    assert_eq!(names(&doc["watch"]["top_shows"]), ["Dizi İki"]);
    assert_eq!(doc["watch"]["total"]["count"], 2);
    assert_eq!(names(&doc["books"]["books"]), ["Kitap B"]);
    assert_eq!(names(&doc["games"]["top_games"]), ["Oyun Bir"]);
    assert_eq!(names(&doc["usage"]["top_apps"]), ["Tarayıcı"]);
    assert_eq!(doc["usage"]["app_seconds"], 3000);
    let text = serde_json::to_string(&doc).unwrap();
    for secret in ["Dizi Bir", "Kitap A", "Oyun İki", "Editör"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn books_are_capped_and_the_answer_follows_the_published_schema() {
    let (world, t) = ready().await;
    let many: Vec<Event> = (0..60)
        .map(|n| {
            book(
                &format!("bk-{n:02}"),
                &format!("Kitap {n:02}"),
                "2025-10-01",
            )
        })
        .collect();
    seed(&world, &many);
    let doc = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(doc["books"]["total"]["count"], 62);
    assert_eq!(doc["books"]["truncated"], true);
    assert_eq!(doc["books"]["books"].as_array().unwrap().len(), 50);
    let contract = Contract { doc: load() };
    for path in ["/v1/wrapped/2025", "/v1/wrapped/2000", "/v1/wrapped/2026"] {
        let reply = get(&world, &t.read, path).await;
        assert_eq!(reply.status, 200);
        contract.check("GET", "/v1/wrapped/{year}", &reply);
    }
    let reply = get(&world, &t.read, "/v1/wrapped/2999").await;
    assert_eq!(reply.status, 400);
    contract.check("GET", "/v1/wrapped/{year}", &reply);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_scan_pages_through_more_than_one_chunk_of_old_listens() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    // 700 listens of 350 old artists (two pages of 256 and one of 188), every artist twice
    let old: Vec<Event> = (0..700)
        .map(|n| {
            let at = format!(
                "2023-01-{:02}T{:02}:{:02}:00Z",
                1 + n / 100,
                (n % 100) / 60,
                (n % 100) % 60
            );
            listen(
                &format!("old-{n:03}"),
                &at,
                &format!("Eski Parça {n}"),
                &format!("Eski {}", n % 350),
            )
        })
        .collect();
    seed(&world, &old);
    seed(
        &world,
        &[
            // heard before: from the first and from the very last page of the history
            listen("new-1", "2025-02-01T10:00:00Z", "A", "Eski 0"),
            listen("new-2", "2025-02-02T10:00:00Z", "B", "Eski 349"),
            listen("new-3", "2025-02-03T10:00:00Z", "C", "Eski 300"),
            listen("new-4", "2025-02-04T10:00:00Z", "D", "Hiç Duyulmamış"),
            // the same unheard artist again must not count twice
            listen("new-5", "2025-02-05T10:00:00Z", "E", "Hiç Duyulmamış"),
        ],
    );
    let doc = wrapped(&world, &t.read, "/v1/wrapped/2025").await;
    assert_eq!(doc["music"]["total"]["count"], 5);
    assert_eq!(doc["music"]["distinct_artists"], 4);
    assert_eq!(doc["music"]["new_artists"], 1);
    // the years before are history only: 2023 itself sees none of 2025
    let past = wrapped(&world, &t.read, "/v1/wrapped/2023").await;
    assert_eq!(past["music"]["total"]["count"], 700);
    assert_eq!(past["music"]["distinct_artists"], 350);
    assert_eq!(past["music"]["new_artists"], 350);
}

// ---- K19: the separate extra documents ---------------------------------------------------------

const PARTS: [&str; 4] = ["monthly-top", "day-parts", "busiest-days", "genres"];

/// `year` may carry a query (`2025?tz=...`): it goes behind the path.
fn part(path: &str, year: &str) -> String {
    let (year, query) = year.split_once('?').unwrap_or((year, ""));
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    format!("/v1/wrapped/{year}/{path}{query}")
}

fn days(rows: &Value) -> Vec<(String, i64)> {
    rows["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["date"].as_str().unwrap().to_owned(),
                row["count"]
                    .as_i64()
                    .or_else(|| row["seconds"].as_i64())
                    .unwrap(),
            )
        })
        .collect()
}

fn month<'a>(section: &'a Value, key: &str) -> &'a Value {
    section["months"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["month"] == key)
        .unwrap_or_else(|| panic!("no month {key}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn monthly_top_lists_the_five_of_every_local_month() {
    let (world, t) = ready().await;
    let doc = wrapped(&world, &t.read, &part("monthly-top", "2025")).await;
    assert_eq!(doc["year"], 2025);
    assert_eq!(doc["partial"], false);
    assert_eq!(doc["through"], Value::Null);
    assert_eq!(doc["period"]["key"], "2025");
    for section in ["music", "watch", "games", "usage"] {
        let months = doc[section]["months"].as_array().unwrap();
        assert_eq!(months.len(), 12, "{section}");
        assert_eq!(months[0]["month"], "2025-01");
        assert_eq!(months[11]["month"], "2025-12");
    }
    let music = &doc["music"];
    let march = month(music, "2025-03");
    // one of the months holds the tie: normalized names order the single listens
    assert_eq!(
        names(&march["top_artists"]),
        ["Ortak Sanatçı", "Yeni A", "Yeni B"]
    );
    assert_eq!(counts(&march["top_artists"]), [2, 1, 1]);
    assert_eq!(
        names(&march["top_tracks"]),
        [
            "Parça 1 · Ortak Sanatçı",
            "Parça 2 · Yeni A",
            "Parça 3 · Yeni B"
        ]
    );
    assert_eq!(march["top_artists"][0]["seconds"], Value::Null);
    let april = month(music, "2025-04");
    assert_eq!(names(&april["top_artists"]), ["Yeni A"]);
    assert_eq!(counts(&april["top_tracks"]), [2]);
    let may = month(music, "2025-05");
    assert_eq!(
        names(&may["top_artists"]),
        ["Yeni C", "Ortak Sanatçı", "Yeni A"]
    );
    assert_eq!(names(&month(music, "2025-06")["top_artists"]), ["Yeni A"]);
    // 2024's listens are not in the 2025 months, and an empty month is an empty list
    assert_eq!(month(music, "2025-01")["top_artists"], json!([]));
    // the months of one section add up to the year's counted listens
    let all: i64 = music["months"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| counts(&m["top_artists"]).iter().sum::<i64>())
        .sum();
    assert_eq!(all, 11);

    let watch = &doc["watch"];
    let february = month(watch, "2025-02");
    assert_eq!(names(&february["top_shows"]), ["Dizi Bir", "Dizi İki"]);
    assert_eq!(february["top_shows"][0]["seconds"], 7200);
    assert_eq!(february["top_shows"][1]["seconds"], Value::Null);
    assert_eq!(names(&month(watch, "2025-07")["top_movies"]), ["Film X"]);
    assert_eq!(month(watch, "2025-07")["top_shows"], json!([]));

    let games = month(&doc["games"], "2025-05");
    assert_eq!(names(&games["top_games"]), ["Oyun Bir", "Oyun İki"]);
    assert_eq!(games["top_games"][0]["seconds"], 3600);
    assert_eq!(games["top_games"][1]["count"], 2);

    let usage = month(&doc["usage"], "2025-03");
    assert_eq!(names(&usage["top_apps"]), ["Editör", "Tarayıcı"]);
    assert_eq!(usage["top_apps"][0]["seconds"], 7200);
    assert_eq!(month(&doc["usage"], "2025-04")["top_apps"], json!([]));

    // no home-made durations and a second request gives the same bytes
    let again = get(&world, &t.read, &part("monthly-top", "2025")).await;
    assert_eq!(again.json(), doc);
}

#[tokio::test(flavor = "multi_thread")]
async fn monthly_game_time_is_split_at_the_local_month_edge() {
    let (world, t) = ready().await;
    // two hours across the end of April: one in each month, counted where it started
    seed(
        &world,
        &[play("g-edge", "2025-04-30T23:00:00Z", "Gece Oyunu", 7200)],
    );
    let doc = wrapped(&world, &t.read, &part("monthly-top", "2025")).await;
    let april = month(&doc["games"], "2025-04");
    assert_eq!(names(&april["top_games"]), ["Gece Oyunu"]);
    assert_eq!(april["top_games"][0]["count"], 1);
    assert_eq!(april["top_games"][0]["seconds"], 3600);
    let may = month(&doc["games"], "2025-05");
    assert_eq!(
        names(&may["top_games"]),
        ["Gece Oyunu", "Oyun Bir", "Oyun İki"]
    );
    assert_eq!(may["top_games"][0]["count"], 0);
    assert_eq!(may["top_games"][0]["seconds"], 3600);
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_of_the_day_follow_the_local_clock() {
    let (world, t) = ready().await;
    let doc = wrapped(&world, &t.read, &part("day-parts", "2025")).await;
    assert_eq!(
        doc["day_parts"],
        json!([
            {"part": "night", "start_hour": 0, "end_hour": 6},
            {"part": "morning", "start_hour": 6, "end_hour": 12},
            {"part": "afternoon", "start_hour": 12, "end_hour": 18},
            {"part": "evening", "start_hour": 18, "end_hour": 24},
        ])
    );
    let by = |section: &Value, key: &str| -> Vec<i64> {
        section["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[key].as_i64().unwrap())
            .collect()
    };
    // listens at 10:00 and 11:00 UTC are morning, at 12:00 and 13:00 afternoon
    assert_eq!(by(&doc["music"], "count"), [0, 9, 2, 0]);
    assert_eq!(doc["music"]["total"], 11);
    // episodes, the film and the play sessions all start at 20:00 / 18:00
    assert_eq!(by(&doc["watch"], "count"), [0, 0, 0, 5]);
    assert_eq!(by(&doc["games"], "count"), [0, 0, 0, 3]);
    // app hours 09:00, 10:00 and 11:00
    assert_eq!(by(&doc["usage"], "seconds"), [0, 10200, 0, 0]);
    assert_eq!(doc["usage"]["total"], 10200);

    // the same listens on the New York clock: 10:00Z is 06:00 EDT, the 03:30Z one is 23:30 before
    seed(
        &world,
        &[listen(
            "late",
            "2025-06-01T03:30:00Z",
            "Geç",
            "Gece Sanatçı",
        )],
    );
    let utc = wrapped(&world, &t.read, &part("day-parts", "2025")).await;
    assert_eq!(by(&utc["music"], "count"), [1, 9, 2, 0]);
    let local = wrapped(
        &world,
        &t.read,
        &part("day-parts", "2025?tz=America/New_York"),
    )
    .await;
    assert_eq!(local["period"]["timezone"], "America/New_York");
    assert_eq!(by(&local["music"], "count"), [0, 11, 0, 1]);
    // 20:00Z is 15:00 or 16:00 in New York: the evening watches become afternoon
    assert_eq!(by(&local["watch"], "count"), [0, 0, 5, 0]);
    assert_eq!(by(&local["games"], "count"), [0, 0, 3, 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn busiest_days_rank_by_count_and_the_earliest_day_wins_a_tie() {
    let (world, t) = ready().await;
    let doc = wrapped(&world, &t.read, &part("busiest-days", "2025")).await;
    assert_eq!(
        days(&doc["music"]),
        [
            ("2025-05-05".to_owned(), 4),
            ("2025-03-10".to_owned(), 1),
            ("2025-03-11".to_owned(), 1),
            ("2025-03-12".to_owned(), 1),
            ("2025-03-14".to_owned(), 1),
        ]
    );
    assert_eq!(days(&doc["watch"]).len(), 5);
    assert_eq!(days(&doc["watch"])[0], ("2025-02-01".to_owned(), 1));
    assert_eq!(days(&doc["watch"])[4], ("2025-07-04".to_owned(), 1));
    assert_eq!(
        days(&doc["games"]),
        [
            ("2025-05-01".to_owned(), 1),
            ("2025-05-02".to_owned(), 1),
            ("2025-05-03".to_owned(), 1),
        ]
    );
    // app seconds are the only measure of a day of usage
    assert_eq!(days(&doc["usage"]), [("2025-03-10".to_owned(), 10200)]);
    assert_eq!(doc["usage"]["days"][0].get("count"), None);

    // a listen at 23:30 on 31 May in New York is 1 June in UTC: the day follows the zone
    seed(
        &world,
        &[
            listen("n-1", "2025-06-01T03:30:00Z", "X", "Gece Sanatçı"),
            listen("n-2", "2025-06-01T03:40:00Z", "Y", "Gece Sanatçı"),
            listen("n-3", "2025-06-01T03:50:00Z", "Z", "Gece Sanatçı"),
        ],
    );
    let local = wrapped(
        &world,
        &t.read,
        &part("busiest-days", "2025?tz=America/New_York"),
    )
    .await;
    assert_eq!(days(&local["music"])[0], ("2025-05-05".to_owned(), 4));
    assert_eq!(days(&local["music"])[1], ("2025-05-31".to_owned(), 3));
    let utc = wrapped(&world, &t.read, &part("busiest-days", "2025")).await;
    assert_eq!(days(&utc["music"])[1], ("2025-06-01".to_owned(), 4));
}

#[tokio::test(flavor = "multi_thread")]
async fn months_and_year_edges_use_the_users_zone() {
    let (world, t) = ready().await;
    seed(
        &world,
        &[
            // 23:30 on 31 May and 23:30 on 31 December in New York
            listen("e-1", "2025-06-01T03:30:00Z", "Mayıs", "Kenar"),
            listen("e-2", "2026-01-01T04:30:00Z", "Aralık", "Kenar"),
            // 00:30 on 1 January in New York: the next year
            listen("e-3", "2026-01-01T05:30:00Z", "Ocak", "Kenar"),
        ],
    );
    let local = wrapped(
        &world,
        &t.read,
        &part("monthly-top", "2025?tz=America/New_York"),
    )
    .await;
    assert_eq!(local["period"]["start"], "2025-01-01T05:00:00Z");
    let music = &local["music"];
    assert!(names(&month(music, "2025-05")["top_artists"]).contains(&"Kenar".to_owned()));
    assert!(!names(&month(music, "2025-06")["top_artists"]).contains(&"Kenar".to_owned()));
    assert_eq!(names(&month(music, "2025-12")["top_artists"]), ["Kenar"]);
    let next = wrapped(
        &world,
        &t.read,
        &part("monthly-top", "2026?tz=America/New_York"),
    )
    .await;
    assert_eq!(
        names(&month(&next["music"], "2026-01")["top_artists"]),
        ["Kenar"]
    );
    assert_eq!(
        counts(&month(&next["music"], "2026-01")["top_artists"]),
        [1]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn genres_count_only_what_the_events_carry() {
    let (world, t) = ready().await;
    // nothing in the stored events names a genre: an honest empty answer, never invented
    let none = wrapped(&world, &t.read, &part("genres", "2025")).await;
    assert_eq!(none["available"], false);
    assert_eq!(none["music"]["events"], 11);
    assert_eq!(none["music"]["events_with_genres"], 0);
    assert_eq!(none["music"]["top_genres"], json!([]));
    assert_eq!(none["watch"]["events"], 5);
    assert_eq!(none["watch"]["top_genres"], json!([]));
    assert_eq!(none.get("books"), None);

    let film = |id: &str, title: &str, at: &str, genres: Value| {
        ev(
            id,
            "watch",
            "trakt",
            at,
            title,
            None,
            None,
            json!({"type": "movie", "genres": genres}),
        )
    };
    seed(
        &world,
        &[
            film(
                "fg-1",
                "Film G1",
                "2025-08-01T20:00:00Z",
                json!(["Drama", "Komedi", " Drama "]),
            ),
            film("fg-2", "Film G2", "2025-08-02T20:00:00Z", json!(["drama"])),
            film("fg-3", "Film G3", "2025-08-03T20:00:00Z", json!([])),
            film("fg-4", "Film G4", "2024-08-03T20:00:00Z", json!(["Eski"])),
            film("fg-5", "Film G5", "2025-08-04T20:00:00Z", json!(["Drama"])),
            film("fg-6", "Film G6", "2025-08-05T20:00:00Z", json!(["Komedi"])),
            film(
                "fg-7",
                "Film G7",
                "2025-08-06T20:00:00Z",
                json!(["Gerilim"]),
            ),
            film(
                "fg-8",
                "Film G8",
                "2025-08-07T20:00:00Z",
                json!(["Gerilim"]),
            ),
        ],
    );
    let doc = wrapped(&world, &t.read, &part("genres", "2025")).await;
    assert_eq!(doc["available"], true);
    assert_eq!(doc["watch"]["events"], 12);
    assert_eq!(doc["watch"]["events_with_genres"], 6);
    assert_eq!(doc["watch"]["coverage"], 0.5);
    let rows = &doc["watch"]["top_genres"];
    // a genre counts once per event; the case-insensitive spelling is one genre
    assert_eq!(names(rows), ["Drama", "Gerilim", "Komedi"]);
    assert_eq!(counts(rows), [3, 2, 2]);
    assert_eq!(rows[0]["share"], 0.5);
    assert_eq!(doc["watch"]["available"], true);
    // music has no known genre: no coverage claim, no list
    assert_eq!(doc["music"]["events_with_genres"], 0);
    assert_eq!(doc["music"]["coverage"], 0.0);
    assert_eq!(doc["music"]["available"], false);

    // a hidden title is no genre source
    let live = world.live();
    let state = &world.app.state;
    let views = state.views(&live);
    let view = views
        .create("türsüz", &event_type_names(), &[], &[], false)
        .unwrap();
    views.rule(&view.id, "title", "Film G1", false).unwrap();
    let token = format!(
        "Bearer {}",
        state
            .tokens(&live)
            .create_token("w-genres", &["read"], &view.id)
            .unwrap()
    );
    let hidden = wrapped(&world, &token, &part("genres", "2025")).await;
    assert_eq!(
        names(&hidden["watch"]["top_genres"]),
        ["Drama", "Gerilim", "Komedi"]
    );
    assert_eq!(hidden["watch"]["events"], 11);
}

/// K52: genres come from the media cache the background job fills (TMDB genres of a film,
/// MusicBrainz genres of an album), through the event's own content key.
#[tokio::test(flavor = "multi_thread")]
async fn genres_come_from_the_media_cache_and_report_their_coverage() {
    let world = World::new();
    world.unlock().await;
    let token = world.tokens().read;
    let film = |n: i64| {
        ev(
            &format!("c-film-{n}"),
            "watch",
            "trakt",
            &format!("2025-05-{:02}T20:00:00Z", n + 1),
            &format!("Film {n}"),
            None,
            None,
            json!({"type": "movie", "tmdb_id": 100 + n}),
        )
    };
    let track = |n: i64, artist: &str| {
        listen(
            &format!("c-track-{n}"),
            &format!("2025-06-{:02}T10:00:00Z", n + 1),
            &format!("Şarkı {n}"),
            artist,
        )
    };
    let mut events: Vec<Event> = (0..8).map(film).collect();
    events.extend((0..6).map(|n| track(n, if n < 4 { "Sanatçı A" } else { "Sanatçı B" })));
    seed(&world, &events);
    // no cache yet: unavailable, nothing invented
    let none = wrapped(&world, &token, &part("genres", "2025")).await;
    assert_eq!(none["available"], false);
    assert_eq!(none["watch"]["events"], 8);
    assert_eq!(none["watch"]["coverage"], 0.0);
    assert_eq!(none["watch"]["top_genres"], json!([]));

    let live = world.live();
    let put = |event: &Event, metadata: Value| {
        let target = kapi_api::media_routes::target_for(event).unwrap();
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
    // five of eight films are cached (one answer is not ready: its genres do not count)
    for n in 0..5 {
        put(
            &film(n),
            json!({"status": "ready", "provider": "tmdb", "genres": if n % 2 == 0 { json!(["Drama", "Bilim Kurgu"]) } else { json!(["Drama"]) }}),
        );
    }
    put(
        &film(5),
        json!({"status": "unavailable", "provider": "tmdb", "genres": ["Korku"]}),
    );
    // one album (four listens) cached, the other not asked yet
    put(
        &track(0, "Sanatçı A"),
        json!({"status": "ready", "provider": "musicbrainz", "genres": ["rock"]}),
    );
    let doc = wrapped(&world, &token, &part("genres", "2025")).await;
    assert_eq!(doc["available"], true);
    assert_eq!(doc["watch"]["events"], 8);
    assert_eq!(doc["watch"]["events_with_genres"], 5);
    assert_eq!(doc["watch"]["coverage"], 0.625);
    assert_eq!(names(&doc["watch"]["top_genres"]), ["Drama", "Bilim Kurgu"]);
    assert_eq!(counts(&doc["watch"]["top_genres"]), [5, 3]);
    assert_eq!(doc["watch"]["top_genres"][0]["share"], 1.0);
    // music: 4 of 6 listens share the cached album, but five known listens are the bar
    assert_eq!(doc["music"]["events_with_genres"], 4);
    assert_eq!(doc["music"]["coverage"], 0.667);
    assert_eq!(doc["music"]["available"], false);
    assert_eq!(doc["music"]["top_genres"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_filter_applies_to_every_extra_document() {
    let (world, _t) = ready().await;
    let live = world.live();
    let state = &world.app.state;
    let token = |view: &str| {
        format!(
            "Bearer {}",
            state
                .tokens(&live)
                .create_token(&format!("k19-{view}"), &["read"], view)
                .unwrap()
        )
    };
    let views = state.views(&live);
    let music = views
        .create("yalnız müzik", &["listen"], &[], &[], false)
        .unwrap();
    views.rule(&music.id, "artist", "Yeni A", false).unwrap();
    let token = token(&music.id);

    let monthly = wrapped(&world, &token, &part("monthly-top", "2025")).await;
    for section in ["watch", "games", "usage"] {
        assert_eq!(monthly[section], Value::Null, "{section}");
    }
    assert_eq!(
        names(&month(&monthly["music"], "2025-03")["top_artists"]),
        ["Ortak Sanatçı", "Yeni B"]
    );
    assert_eq!(
        month(&monthly["music"], "2025-04")["top_artists"],
        json!([])
    );

    let parts = wrapped(&world, &token, &part("day-parts", "2025")).await;
    assert_eq!(parts["watch"], Value::Null);
    assert_eq!(parts["usage"], Value::Null);
    assert_eq!(parts["music"]["total"], 6);
    assert_eq!(parts["music"]["parts"][1]["count"], 5);

    let busy = wrapped(&world, &token, &part("busiest-days", "2025")).await;
    assert_eq!(days(&busy["music"])[0], ("2025-05-05".to_owned(), 3));
    assert_eq!(busy["games"], Value::Null);

    let genres = wrapped(&world, &token, &part("genres", "2025")).await;
    assert_eq!(genres["music"]["events"], 6);
    assert_eq!(genres["watch"], Value::Null);

    for doc in [&monthly, &parts, &busy, &genres] {
        let text = serde_json::to_string(doc).unwrap();
        assert!(!text.contains("Yeni A"), "{text}");
        assert!(!text.contains("Parça 4"), "{text}");
    }

    // a view without app usage closes the usage sections of the documents that have one
    let no_usage = views
        .create("kullanımsız", &event_type_names(), &[], &[], false)
        .unwrap();
    let token = format!(
        "Bearer {}",
        state
            .tokens(&live)
            .create_token("k19-nu", &["read"], &no_usage.id)
            .unwrap()
    );
    for path in ["monthly-top", "day-parts", "busiest-days"] {
        let doc = wrapped(&world, &token, &part(path, "2025")).await;
        assert_eq!(doc["usage"], Value::Null, "{path}");
        assert_ne!(doc["music"], Value::Null, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_extra_documents_check_authorization_year_and_parameters_like_the_main_one() {
    let (world, t) = ready().await;
    for name in PARTS {
        for path in [
            part(name, "2025"),
            part(name, "2999"),
            part(name, "abc?x=1"),
        ] {
            assert_eq!(
                world.send("GET", &path, &[], None).await.status,
                401,
                "{path}"
            );
            assert_eq!(
                world
                    .send("GET", &path, &auth(&t.control), None)
                    .await
                    .status,
                403,
                "{path}"
            );
        }
        for path in [
            part(name, "2027"),
            part(name, "1969"),
            part(name, "26"),
            part(name, "2025-11"),
            part(name, "2025?limit=5"),
            part(name, "2025?tz=Nope"),
        ] {
            let reply = world.send("GET", &path, &auth(&t.read), None).await;
            assert_eq!(reply.status, 400, "{path}");
        }
        assert_eq!(
            world
                .send("POST", &part(name, "2025"), &auth(&t.read), None)
                .await
                .status,
            405
        );
        // the empty year is a valid answer
        let empty = wrapped(&world, &t.read, &part(name, "2000")).await;
        assert_eq!(empty["year"], 2000);
        assert_eq!(empty["partial"], false);
        assert_eq!(empty["through"], Value::Null);
        assert_ne!(empty["music"], Value::Null, "{name}");
    }
    let empty = wrapped(&world, &t.read, &part("monthly-top", "2000")).await;
    assert!(month(&empty["music"], "2000-06")["top_artists"]
        .as_array()
        .unwrap()
        .is_empty());
    let empty = wrapped(&world, &t.read, &part("busiest-days", "2000")).await;
    assert_eq!(empty["music"]["days"], json!([]));
    let empty = wrapped(&world, &t.read, &part("day-parts", "2000")).await;
    assert_eq!(empty["music"]["total"], 0);
    assert_eq!(empty["usage"]["total"], 0);

    // the running year is partial through the whole minute, exactly like the main document
    world.seed();
    for name in PARTS {
        let now = wrapped(&world, &t.read, &part(name, "2026")).await;
        assert_eq!(now["partial"], true, "{name}");
        assert_eq!(now["through"], "2026-11-15T12:30:00Z", "{name}");
    }
    let busy = wrapped(&world, &t.read, &part("busiest-days", "2026")).await;
    assert!(days(&busy["music"]).is_empty());
    world.advance(60);
    let busy = wrapped(&world, &t.read, &part("busiest-days", "2026")).await;
    assert_eq!(days(&busy["music"]).iter().map(|d| d.1).sum::<i64>(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_extra_documents_follow_the_published_schema() {
    let (world, t) = ready().await;
    let contract = Contract { doc: load() };
    for name in PARTS {
        for year in ["2025", "2000", "2026"] {
            let reply = get(&world, &t.read, &part(name, year)).await;
            assert_eq!(reply.status, 200, "{name} {year}");
            contract.check("GET", &format!("/v1/wrapped/{{year}}/{name}"), &reply);
        }
        let reply = get(&world, &t.read, &part(name, "2999")).await;
        assert_eq!(reply.status, 400);
        contract.check("GET", &format!("/v1/wrapped/{{year}}/{name}"), &reply);
    }
}
