//! P.4 vault time zone: `GET/PUT /v1/settings`, `?tz=`, local-calendar period boundaries (day,
//! ISO week, month, year, DST days of 23/25 hours), cache separation by zone. Synthetic vaults
//! and an in-process transport only.
//!
//! The zones come from the system tz database (`/usr/share/zoneinfo`); when it is missing the
//! tests say so loudly and stop (`tz_available`), they never pass on UTC alone.
use crate::common;
use common::*;
use kapi_model::{Event, UsageHour, Zone};
use serde_json::{json, Value};

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

fn tz_available() -> bool {
    let ok = ["Europe/Istanbul", "Europe/Berlin", "America/New_York"]
        .iter()
        .all(|name| Zone::parse(name).is_some());
    if !ok {
        eprintln!("SKIPPED: tz database (/usr/share/zoneinfo) is not visible to this test");
    }
    ok
}

async fn world() -> (World, Tokens) {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    (world, tokens)
}

fn listen(id: &str, at: &str) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "instant", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:{id}"), "title": id,
        "subtitle": "Örnek Grup", "started_at": at, "duration_s": null,
        "meta": {"artist": "Örnek Grup", "album": "Örnek Albüm"},
    }))
    .unwrap()
}

fn submit(world: &World, events: &[(&str, &str)]) {
    let events: Vec<Event> = events.iter().map(|(id, at)| listen(id, at)).collect();
    world.live().ingest.submit_events(&events).unwrap();
}

/// Follow a `202` through the job route until the answer is final.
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

async fn put_zone(world: &World, admin: &str, name: &str) -> Reply {
    world
        .send(
            "PUT",
            "/v1/settings",
            &auth(admin),
            Some(json!({"timezone": name})),
        )
        .await
}

fn count(body: &Value) -> i64 {
    body["totals"]["listen"]["count"].as_i64().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_endpoint_defaults_to_utc_validates_names_and_is_owner_admin_only() {
    let (world, t) = world().await;
    let anonymous = world.send("GET", "/v1/settings", &[], None).await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(
        world
            .send("GET", "/v1/settings", &auth(&t.read), None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/settings",
                &auth(&t.read),
                Some(json!({"timezone": "UTC"}))
            )
            .await
            .status,
        403
    );
    let default = world
        .send("GET", "/v1/settings", &auth(&t.admin), None)
        .await;
    assert_eq!(
        (default.status, default.json()),
        (200, json!({"timezone": "UTC"}))
    );

    // malformed bodies carry the P.3 input codes, unknown names their own code
    for (body, code) in [
        (json!({}), "FIELD_MISSING"),
        (json!({"timezone": 3}), "FIELD_TYPE"),
        (json!({"timezone": "UTC", "x": 1}), "FIELD_UNKNOWN"),
    ] {
        let reply = world
            .send("PUT", "/v1/settings", &auth(&t.admin), Some(body))
            .await;
        assert_eq!(reply.status, 400);
        assert_eq!(reply.json()["code"], code);
    }
    for name in [
        "",
        "Mars/Base",
        "../etc/passwd",
        "/etc/localtime",
        "Europe/Istanbul\n",
        "x".repeat(65).as_str(),
    ] {
        let reply = put_zone(&world, &t.admin, name).await;
        assert_eq!(reply.status, 400, "{name:?}");
        assert_eq!(reply.json()["code"], "TIMEZONE_INVALID", "{name:?}");
    }
    // nothing was stored by the failures
    let still = world
        .send("GET", "/v1/settings", &auth(&t.admin), None)
        .await;
    assert_eq!(still.json(), json!({"timezone": "UTC"}));

    if !tz_available() {
        return;
    }
    let set = put_zone(&world, &t.admin, "Europe/Istanbul").await;
    assert_eq!(
        (set.status, set.json()),
        (200, json!({"timezone": "Europe/Istanbul"}))
    );
    let again = world
        .send("GET", "/v1/settings", &auth(&t.admin), None)
        .await;
    assert_eq!(again.json(), json!({"timezone": "Europe/Istanbul"}));
    // the owner can go back to UTC
    assert_eq!(put_zone(&world, &t.admin, "UTC").await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn istanbul_places_late_evening_and_new_year_events_in_the_local_day_and_year() {
    if !tz_available() {
        return;
    }
    let (world, t) = world().await;
    submit(
        &world,
        &[
            ("a-before-newyear", "2025-12-31T20:59:00Z"), // 23:59 on 31 Dec local
            ("b-after-newyear", "2025-12-31T22:00:00Z"),  // 01:00 on 1 Jan 2026 local
            ("c-late-evening", "2025-06-15T21:30:00Z"),   // 00:30 on 16 Jun local
        ],
    );
    // default UTC: the old behaviour, untouched
    let utc_year = get(&world, &t.read, "/v1/stats/summary?period=2026")
        .await
        .json();
    assert_eq!(utc_year["period"]["timezone"], "UTC");
    assert_eq!(utc_year["period"]["start"], "2026-01-01T00:00:00Z");
    assert_eq!(count(&utc_year), 0);

    assert_eq!(
        put_zone(&world, &t.admin, "Europe/Istanbul").await.status,
        200
    );
    let y2026x = get(&world, &t.read, "/v1/stats/summary?period=2026")
        .await
        .json();
    assert_eq!(y2026x["period"]["timezone"], "Europe/Istanbul");
    assert_eq!(y2026x["period"]["start"], "2025-12-31T21:00:00Z");
    assert_eq!(y2026x["period"]["end"], "2026-12-31T21:00:00Z");
    assert_eq!(count(&y2026x), 1, "01:00 local on 1 Jan belongs to 2026");
    let y2025 = get(&world, &t.read, "/v1/stats/summary?period=2025")
        .await
        .json();
    assert_eq!(count(&y2025), 2);
    // the comparison period is the previous *local* year; a finished year ends where this one
    // starts, a running one only covers the same-length head of the previous year
    assert_eq!(
        y2026x["comparison"]["period"]["start"],
        "2024-12-31T21:00:00Z"
    );
    if y2026x["comparison"]["partial"] == false {
        assert_eq!(
            y2026x["comparison"]["period"]["end"],
            y2026x["period"]["start"]
        );
    } else {
        assert!(
            y2026x["comparison"]["period"]["end"].as_str().unwrap()
                < y2026x["period"]["start"].as_str().unwrap()
        );
    }

    let day15 = get(&world, &t.read, "/v1/stats/summary?period=2025-06-15")
        .await
        .json();
    let day16 = get(&world, &t.read, "/v1/stats/summary?period=2025-06-16")
        .await
        .json();
    assert_eq!((count(&day15), count(&day16)), (0, 1));
    assert_eq!(day16["period"]["start"], "2025-06-15T21:00:00Z");
    assert_eq!(day16["period"]["end"], "2025-06-16T21:00:00Z");

    // ?tz= wins over the setting in both directions; the hourly series follows the local clock
    let utc_again = get(&world, &t.read, "/v1/stats/summary?period=2026&tz=UTC")
        .await
        .json();
    assert_eq!(
        (utc_again["period"]["timezone"].as_str(), count(&utc_again)),
        (Some("UTC"), 0)
    );
    let hourly = day16["series"].as_array().unwrap();
    assert_eq!(hourly.len(), 24);
    assert_eq!(hourly[0]["key"], "2025-06-16T00");
    assert_eq!(hourly[0]["counts"]["listen"], 1);

    // legacy /v1/summary: the month and its series use local days too
    let month = get(&world, &t.read, "/v1/summary?year=2025&month=12")
        .await
        .json();
    assert_eq!(month["period"]["timezone"], "Europe/Istanbul");
    assert_eq!(month["period"]["start"], "2025-11-30T21:00:00Z");
    assert_eq!(
        (
            month["period"]["year"].as_i64(),
            month["period"]["month"].as_i64()
        ),
        (Some(2025), Some(12))
    );
    assert_eq!(month["series"][0]["date"], "2025-12-01");
    assert_eq!(month["series"].as_array().unwrap().len(), 31);
    let december_total: i64 = month["totals"]["listen"]["count"].as_i64().unwrap();
    assert_eq!(
        december_total, 1,
        "only 23:59 on 31 Dec local is in December"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tz_query_validates_names_and_never_falls_back_to_utc() {
    let (world, t) = world().await;
    for path in [
        "/v1/stats/summary?period=2026&tz=Mars/Base",
        "/v1/stats/summary?period=2026&tz=",
        "/v1/stats/detail/music?period=2026&tz=..%2Fetc",
        "/v1/stats/series?period=2026-11&tz=utc%20",
        "/v1/stats/top?kind=artists&period=all&tz=Nope",
        "/v1/summary?year=2026&tz=Nope",
        "/v1/usage?tz=Nope",
        "/v1/panel/overview?tz=Nope",
    ] {
        let reply = world.send("GET", path, &auth(&t.read), None).await;
        assert_eq!(reply.status, 400, "{path}");
        assert_eq!(reply.json()["code"], "TIMEZONE_INVALID", "{path}");
    }
    // authorization still comes first
    let anonymous = world
        .send("GET", "/v1/stats/summary?period=2026&tz=Nope", &[], None)
        .await;
    assert_eq!(anonymous.status, 401);
    // UTC is always valid, with or without a tz database
    let utc = get(&world, &t.read, "/v1/stats/summary?period=2026&tz=UTC").await;
    assert_eq!(utc.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn dst_days_last_23_or_25_hours_and_events_land_on_the_right_local_day() {
    if !tz_available() {
        return;
    }
    let (world, t) = world().await;
    submit(
        &world,
        &[
            ("berlin-a", "2026-03-28T23:30:00Z"), // 00:30 CET on 29 Mar
            ("berlin-b", "2026-03-29T21:30:00Z"), // 23:30 CEST on 29 Mar (still the 29th)
            ("berlin-c", "2026-03-29T22:30:00Z"), // 00:30 CEST on 30 Mar
            ("berlin-d", "2026-10-24T22:30:00Z"), // 00:30 CEST on 25 Oct
            ("berlin-e", "2026-10-25T22:30:00Z"), // 23:30 CET on 25 Oct (25-hour day)
            ("berlin-f", "2026-10-25T23:30:00Z"), // 00:30 CET on 26 Oct
        ],
    );
    assert_eq!(
        put_zone(&world, &t.admin, "Europe/Berlin").await.status,
        200
    );

    let spring = get(&world, &t.read, "/v1/stats/summary?period=2026-03-29")
        .await
        .json();
    assert_eq!(spring["period"]["start"], "2026-03-28T23:00:00Z");
    assert_eq!(spring["period"]["end"], "2026-03-29T22:00:00Z");
    assert_eq!(count(&spring), 2);
    assert_eq!(
        spring["series"].as_array().unwrap().len(),
        23,
        "23 hourly buckets"
    );
    let next = get(&world, &t.read, "/v1/stats/summary?period=2026-03-30")
        .await
        .json();
    assert_eq!(next["period"]["start"], "2026-03-29T22:00:00Z");
    assert_eq!(count(&next), 1);

    let autumn = get(&world, &t.read, "/v1/stats/summary?period=2026-10-25")
        .await
        .json();
    assert_eq!(autumn["period"]["start"], "2026-10-24T22:00:00Z");
    assert_eq!(autumn["period"]["end"], "2026-10-25T23:00:00Z");
    assert_eq!(count(&autumn), 2);
    assert_eq!(
        autumn["series"].as_array().unwrap().len(),
        25,
        "25 hourly buckets"
    );

    // the days of a month are buckets of their own length: the series covers 31 local days
    let march = get(
        &world,
        &t.read,
        "/v1/stats/series?period=2026-03&bucket=day",
    )
    .await
    .json();
    let rows = march["series"].as_array().unwrap();
    assert_eq!(rows.len(), 31);
    assert_eq!(rows[27]["key"], "2026-03-28");
    assert_eq!(rows[28]["key"], "2026-03-29");
    assert_eq!(rows[28]["start"], "2026-03-28T23:00:00Z");
    assert_eq!(rows[28]["end"], "2026-03-29T22:00:00Z");
    assert_eq!(rows[28]["counts"]["listen"], 2);
    assert_eq!(rows[29]["counts"]["listen"], 1);

    // an explicit range uses local days as well
    let range = get(
        &world,
        &t.read,
        "/v1/stats/series?start=2026-10-25&end=2026-10-27&bucket=day",
    )
    .await
    .json();
    assert_eq!(range["period"]["start"], "2026-10-24T22:00:00Z");
    assert_eq!(range["series"][0]["counts"]["listen"], 2);
    assert_eq!(range["series"][1]["counts"]["listen"], 1);

    // New York: spring forward on 8 Mar 2026 is a 23-hour day too
    let ny = get(
        &world,
        &t.read,
        "/v1/stats/summary?period=2026-03-08&tz=America/New_York",
    )
    .await
    .json();
    assert_eq!(ny["period"]["timezone"], "America/New_York");
    assert_eq!(ny["period"]["start"], "2026-03-08T05:00:00Z");
    assert_eq!(ny["period"]["end"], "2026-03-09T04:00:00Z");
}

#[tokio::test(flavor = "multi_thread")]
async fn iso_weeks_start_on_local_mondays() {
    if !tz_available() {
        return;
    }
    let (world, t) = world().await;
    submit(
        &world,
        &[
            ("sunday-late", "2026-01-04T20:30:00Z"), // Sunday 23:30 Istanbul: week 1
            ("monday-early", "2026-01-04T21:30:00Z"), // Monday 00:30 Istanbul: week 2
        ],
    );
    assert_eq!(
        put_zone(&world, &t.admin, "Europe/Istanbul").await.status,
        200
    );
    let w1 = get(&world, &t.read, "/v1/stats/summary?period=2026-W01")
        .await
        .json();
    assert_eq!(w1["period"]["start"], "2025-12-28T21:00:00Z");
    assert_eq!(w1["period"]["end"], "2026-01-04T21:00:00Z");
    assert_eq!(count(&w1), 1);
    let w2 = get(&world, &t.read, "/v1/stats/summary?period=2026-W02")
        .await
        .json();
    assert_eq!(count(&w2), 1);
    // series keys of a week follow the same Monday
    let weeks = get(
        &world,
        &t.read,
        "/v1/stats/series?start=2025-12-29&end=2026-01-12&bucket=week",
    )
    .await
    .json();
    assert_eq!(weeks["series"][0]["key"], "2026-W01");
    assert_eq!(weeks["series"][1]["key"], "2026-W02");
    // misaligned week ranges are refused in the zone's own calendar
    let bad = world
        .send(
            "GET",
            "/v1/stats/series?start=2025-12-30&end=2026-01-12&bucket=week",
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(bad.status, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_zone_never_serves_a_cached_answer_of_the_old_one() {
    if !tz_available() {
        return;
    }
    let (world, t) = world().await;
    submit(&world, &[("edge", "2025-12-31T22:00:00Z")]);
    let path = "/v1/stats/summary?period=2026";
    let before = get(&world, &t.read, path).await.json();
    assert_eq!(
        (before["period"]["timezone"].as_str(), count(&before)),
        (Some("UTC"), 0)
    );
    // same URL, same principal, well inside the 30 s result cache
    assert_eq!(
        put_zone(&world, &t.admin, "Europe/Istanbul").await.status,
        200
    );
    let after = get(&world, &t.read, path).await.json();
    assert_eq!(
        (after["period"]["timezone"].as_str(), count(&after)),
        (Some("Europe/Istanbul"), 1)
    );
    assert_eq!(put_zone(&world, &t.admin, "UTC").await.status, 200);
    let back = get(&world, &t.read, path).await.json();
    assert_eq!(
        (back["period"]["timezone"].as_str(), count(&back)),
        (Some("UTC"), 0)
    );
    // legacy summary shares the job store and has its own key
    let legacy_utc = get(&world, &t.read, "/v1/summary?year=2026").await.json();
    let legacy_tr = get(&world, &t.read, "/v1/summary?year=2026&tz=Europe/Istanbul")
        .await
        .json();
    assert_eq!(legacy_utc["totals"]["listen"]["count"], 0);
    assert_eq!(legacy_tr["totals"]["listen"]["count"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn default_today_of_usage_and_overview_is_the_local_day() {
    if !tz_available() {
        return;
    }
    let (world, t) = world().await; // the clock is 2026-11-15T12:30:00Z
    let hour = |at: &str, name: &str| {
        UsageHour::from_value(&json!({"hour": at, "kind": "app", "name": name, "seconds": 60, "device_id": DEVICE, "source": "activitywatch"})).unwrap()
    };
    world
        .live()
        .ingest
        .upsert_usage(&[
            hour("2026-11-14T20:00:00Z", "gece-onceki"), // 23:00 on 14 Nov Istanbul
            hour("2026-11-14T21:00:00Z", "gunun-ilki"),  // 00:00 on 15 Nov Istanbul
            hour("2026-11-15T20:00:00Z", "gunun-sonu"),  // 23:00 on 15 Nov Istanbul
            hour("2026-11-15T21:00:00Z", "ertesi-gun"),  // 00:00 on 16 Nov Istanbul
        ])
        .unwrap();
    let names = |body: Value| -> Vec<String> {
        let mut names: Vec<String> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    let utc = world
        .send("GET", "/v1/usage?group=hour", &auth(&t.read), None)
        .await;
    assert_eq!(names(utc.json()), ["ertesi-gun", "gunun-sonu"]);
    assert_eq!(
        put_zone(&world, &t.admin, "Europe/Istanbul").await.status,
        200
    );
    let local = world
        .send("GET", "/v1/usage?group=hour", &auth(&t.read), None)
        .await;
    assert_eq!(names(local.json()), ["gunun-ilki", "gunun-sonu"]);
    // `?tz=` overrides the setting; an explicit range ignores the zone altogether
    let override_utc = world
        .send("GET", "/v1/usage?group=hour&tz=UTC", &auth(&t.read), None)
        .await;
    assert_eq!(names(override_utc.json()), ["ertesi-gun", "gunun-sonu"]);
    let explicit = world
        .send(
            "GET",
            "/v1/usage?group=hour&start=2026-11-14T20:00:00Z&end=2026-11-14T21:00:00Z",
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(names(explicit.json()), ["gece-onceki"]);
    let overview = world
        .send("GET", "/v1/panel/overview", &auth(&t.read), None)
        .await;
    assert_eq!(overview.status, 200);
    let apps = overview.json()["today"]["apps"].as_array().unwrap().len();
    assert_eq!(apps, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_zone_the_server_cannot_load_is_an_explicit_error_not_utc() {
    let (world, t) = world().await;
    // a vault restored on a machine without the zone: the stored name no longer resolves
    world
        .live()
        .db
        .transaction(|c| c.put_setting_json("timezone", &json!("Atlantis/Lost")))
        .unwrap();
    let reply = world
        .send("GET", "/v1/stats/summary?period=2026", &auth(&t.read), None)
        .await;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.json()["code"], "TIMEZONE_UNAVAILABLE");
    // `?tz=UTC` still works; fixing the setting repairs everything
    assert_eq!(
        get(&world, &t.read, "/v1/stats/summary?period=2026&tz=UTC")
            .await
            .status,
        200
    );
    assert_eq!(put_zone(&world, &t.admin, "UTC").await.status, 200);
    assert_eq!(
        get(&world, &t.read, "/v1/stats/summary?period=2026")
            .await
            .status,
        200
    );
}
