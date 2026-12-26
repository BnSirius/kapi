//! K33 acceptance: listens whose source reports no duration get the cached track length as an
//! *estimated* duration (`estimated_count`), reported durations stay known and win, and a track
//! without a known length gets nothing. Synthetic vaults only; no network.
use crate::common;
use common::*;
use kapi_api::bridge::{kview, Policy};
use kapi_model::{normalize, Event, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::stats::{Period, Section, StatsQuery};
use kapi_store::summary_jobs::{Limits, SummaryJobs};
use kapi_store::track_length;
use kapi_store::views::ViewStore;
use kapi_store::{Database, Vault};
use serde_json::{json, Value};
use std::sync::Arc;

struct Store {
    _dir: tempfile::TempDir,
    _vault: Arc<Vault>,
    db: Arc<Database>,
    ingest: Ingest,
}

fn store() -> Store {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(dir.path().join("data"), PASSWORD, TEST_KDF).unwrap();
    let db = Arc::new(
        Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
            Ok(DEVICE.to_owned())
        })
        .unwrap(),
    );
    let at = kapi_model::Utc::parse("2030-01-01T00:00:00Z").unwrap();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || at));
    Store {
        _dir: dir,
        _vault: vault,
        db,
        ingest,
    }
}

fn listen(id: &str, source: &str, at: &str, title: &str, artist: &str, d: Option<i64>) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": if d.is_some() { "span" } else { "instant" },
        "type": "listen", "source": source, "device_id": DEVICE,
        "dedup_key": format!("{source}:{id}"), "title": title, "subtitle": artist,
        "started_at": at, "duration_s": d, "meta": {"artist": artist, "album": null},
    }))
    .unwrap()
}

fn length(s: &Store, artist: &str, title: &str, seconds: Option<i64>) {
    let key = track_length::key(&normalize(artist), &normalize(title));
    track_length::put(&s.db, &key, seconds, "musicbrainz", 0.0, 1.0).unwrap();
}

fn summary(s: &Store, period: &str) -> Value {
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    let policy = Arc::new(Policy(kview(&view).unwrap()));
    let query = StatsQuery::for_period(
        Section::Summary,
        Period::parse(period, &Zone::utc()).unwrap(),
        false,
        10,
        None,
        kapi_model::Utc::parse("9999-12-31T00:00:00Z").unwrap(),
    );
    let jobs = SummaryJobs::with(
        s.db.clone(),
        kapi_store::summary_jobs::monotonic_clock(),
        Limits::default(),
    )
    .unwrap();
    let id = jobs.start_stats("reader", &view, policy, &query).unwrap();
    for _ in 0..100_000 {
        if let Some(text) = jobs.advance(&id).unwrap() {
            return serde_json::from_str(&text).unwrap();
        }
    }
    panic!("the job never settled");
}

fn world() -> Store {
    let s = store();
    s.ingest
        .submit_events(&[
            // lengths known: estimated (the second one counts twice)
            listen(
                "l1",
                "lastfm",
                "2026-11-18T10:00:00Z",
                "Parça A",
                "Sanatçı X",
                None,
            ),
            listen(
                "l2",
                "lastfm",
                "2026-11-18T11:00:00Z",
                "Parça A",
                "Sanatçı X",
                None,
            ),
            // no length cached at all, and a cached miss: no duration, never invented
            listen(
                "l3",
                "lastfm",
                "2026-11-18T12:00:00Z",
                "Parça B",
                "Sanatçı Y",
                None,
            ),
            listen(
                "l4",
                "lastfm",
                "2026-11-18T13:00:00Z",
                "Parça M",
                "Sanatçı Y",
                None,
            ),
            // a reported duration is known and wins over the cached length (300 s)
            listen(
                "l5",
                "maloja",
                "2026-11-18T14:00:00Z",
                "Parça C",
                "Sanatçı Y",
                Some(100),
            ),
            // 200 s estimated, but only 60 s of it are left in the day
            listen(
                "l6",
                "lastfm",
                "2026-11-18T23:59:00Z",
                "Parça A",
                "Sanatçı X",
                None,
            ),
        ])
        .unwrap();
    length(&s, "Sanatçı X", "Parça A", Some(200));
    length(&s, "Sanatçı Y", "Parça M", None);
    length(&s, "Sanatçı Y", "Parça C", Some(300));
    s
}

#[test]
fn estimates_are_marked_known_durations_win_and_unknown_lengths_stay_empty() {
    let got = summary(&world(), "2026-11-18");
    assert_eq!(
        got["totals"]["listen"],
        json!({"count": 6, "duration_s": 560, "duration_known_count": 4, "estimated_count": 3})
    );
    let tracks = got["rankings"]["tracks"].as_array().unwrap();
    let row = |name: &str| {
        tracks
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing in {tracks:?}"))
    };
    let a = row("Parça A · Sanatçı X");
    assert_eq!(
        (
            a["count"].as_i64(),
            a["seconds"].as_i64(),
            a["estimated_count"].as_i64()
        ),
        (Some(3), Some(460), Some(3))
    );
    let c = row("Parça C · Sanatçı Y");
    assert_eq!(
        (c["seconds"].as_i64(), c["estimated_count"].as_i64()),
        (Some(100), Some(0))
    );
    for name in ["Parça B · Sanatçı Y", "Parça M · Sanatçı Y"] {
        let r = row(name);
        assert_eq!(
            (r["seconds"].clone(), r["estimated_count"].as_i64()),
            (Value::Null, Some(0)),
            "{name}: no known length, no duration"
        );
    }
}

#[test]
fn without_any_length_nothing_changes_and_the_duration_stays_null() {
    let s = store();
    s.ingest
        .submit_events(&[listen(
            "l1",
            "lastfm",
            "2026-11-18T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            None,
        )])
        .unwrap();
    let got = summary(&s, "2026-11-18");
    assert_eq!(
        got["totals"]["listen"],
        json!({"count": 1, "duration_s": null, "duration_known_count": 0, "estimated_count": 0})
    );
}

#[test]
fn the_length_cache_is_bounded_and_refuses_absurd_lengths() {
    let s = store();
    assert!(track_length::put(&s.db, "k", Some(0), "none", 0.0, 1.0).is_err());
    assert!(track_length::put(&s.db, "k", Some(86_401), "none", 0.0, 1.0).is_err());
    for i in 0..(track_length::MAX_ENTRIES + 5) {
        track_length::put(&s.db, &format!("k{i}"), Some(10), "lastfm", 0.0, i as f64).unwrap();
    }
    let count: i64 =
        s.db.read(|c| {
            Ok(
                c.one("SELECT COUNT(*) FROM track_lengths", [], |r| r.get(0))?
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(count, track_length::MAX_ENTRIES);
    assert!(
        track_length::get(&s.db, "k0").unwrap().is_none(),
        "the oldest answer made room"
    );
    assert!(
        track_length::get(&s.db, &format!("k{}", track_length::MAX_ENTRIES + 4))
            .unwrap()
            .is_some()
    );
}
