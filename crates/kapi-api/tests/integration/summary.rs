//! R6 acceptance: the 4.1 summary jobs (`kapi-store::summary_jobs`) and their HTTP endpoints —
//! equivalence with the synchronous path, invalidation on every data/policy change, principal and
//! view binding, admission and deadline limits, failure cleanup, and the concurrency contracts
//! (cancel vs completion, policy change in flight, two requests → one job). Everything is
//! synthetic: temporary vaults, manual clocks, an in-process transport.
use crate::common;
use common::*;
use kapi_api::bridge::{kview, Policy};
use kapi_model::{Event, UsageHour, Utc, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::stats::{Period, Section, StatsQuery};
use kapi_store::summaries::{summary, SummaryQuery};
use kapi_store::summary_jobs::{JobClock, JobError, Limits, SummaryJobs};
use kapi_store::track_length;
use kapi_store::views::{View, ViewStore};
use kapi_store::{Database, Error, Vault};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

// ---- fixtures ------------------------------------------------------------------------------------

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
    let at = Utc::parse("2030-01-01T00:00:00Z").unwrap();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || at));
    Store {
        _dir: dir,
        _vault: vault,
        db,
        ingest,
    }
}

fn event(
    id: &str,
    dedup: &str,
    at: &str,
    title: &str,
    meta: Value,
    duration: Option<i64>,
) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": if duration.is_some() { "span" } else { "instant" },
        "type": "listen", "source": "lastfm", "device_id": DEVICE, "dedup_key": dedup,
        "title": title, "started_at": at, "duration_s": duration, "meta": meta,
    }))
    .unwrap()
}

fn plain(n: u32) -> Event {
    event(
        &format!("plain-{n}"),
        &format!("lastfm:plain-{n}"),
        "2026-11-15T12:00:00Z",
        "Parça",
        json!({"artist": "Sanatçı", "album": "Albüm"}),
        None,
    )
}

fn usage() -> UsageHour {
    UsageHour::from_value(&json!({
        "hour": "2026-11-15T12:00:00Z", "kind": "app", "name": "Editör",
        "seconds": 60, "device_id": DEVICE, "source": "activitywatch",
    }))
    .unwrap()
}

fn task(id: &str, title: &str, project: Option<(&str, &str)>) -> Value {
    json!({
        "task_id": id, "title": title,
        "project_id": project.map(|p| p.0), "project_title": project.map(|p| p.1),
        "parent_id": null, "parent_title": null, "is_parent": false, "is_done": false,
        "is_current": false, "due_day": null, "time_estimate_ms": 0,
    })
}

fn day(task: &Value, day: &str, ms: i64) -> Value {
    json!({
        "task_id": task["task_id"], "title": task["title"], "project_id": task["project_id"],
        "project_title": task["project_title"], "parent_title": null, "day": day,
        "spent_ms": ms, "timezone": "UTC", "day_start_hour": 0,
    })
}

fn policy(view: &View) -> Arc<Policy> {
    Arc::new(Policy(kview(view).unwrap()))
}

fn owner(store: &Store) -> View {
    ViewStore::new(&store.db).resolve("owner").unwrap()
}

fn query(year: i64) -> SummaryQuery {
    SummaryQuery {
        year,
        month: None,
        limit: 10,
        device_id: None,
        zone: Zone::utc(),
    }
}

fn count(store: &Store, table: &str) -> i64 {
    store
        .db
        .read(|c| c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)))
        .unwrap()
        .unwrap()
}

fn finish(jobs: &SummaryJobs, id: &str) -> Result<Value, JobError> {
    for _ in 0..100_000 {
        if let Some(text) = jobs.advance(id)? {
            return Ok(serde_json::from_str(&text).unwrap());
        }
    }
    panic!("the job never settled within its row budget");
}

fn one_page() -> Limits {
    Limits {
        pages_per_turn: 1,
        ..Limits::default()
    }
}

/// A clock the test moves by hand (monotonic seconds).
fn manual_clock() -> (Arc<AtomicU64>, JobClock) {
    let cell = Arc::new(AtomicU64::new(0));
    let shared = Arc::clone(&cell);
    (cell, Arc::new(move || shared.load(Ordering::SeqCst) as f64))
}

fn jobs_with(store: &Store, limits: Limits) -> SummaryJobs {
    SummaryJobs::with(
        store.db.clone(),
        kapi_store::summary_jobs::monotonic_clock(),
        limits,
    )
    .unwrap()
}

// ---- store level ---------------------------------------------------------------------------------

#[test]
fn an_estimated_listen_contributes_time_to_the_next_day_without_another_play() {
    let s = store();
    let listen = event(
        "midnight",
        "lastfm:midnight",
        "2025-12-31T23:59:00Z",
        "Parça",
        json!({"artist": "Sanatçı"}),
        None,
    );
    let key = track_length::event_key(&listen).unwrap();
    track_length::put(&s.db, &key, Some(180), "musicbrainz", 0.0, 1.0).unwrap();
    s.ingest.submit_events(&[listen]).unwrap();
    let view = owner(&s);
    let jobs = jobs_with(&s, Limits::default());
    let now = Utc::parse("2026-01-02T00:00:00Z").unwrap();

    for (day, hour, count, seconds) in [("2025-12-31", 23, 1, 60), ("2026-01-01", 0, 0, 120)] {
        let period = Period::parse(day, &Zone::utc()).unwrap();
        let query = StatsQuery::for_period(Section::Summary, period, false, 10, None, now);
        let id = jobs
            .start_stats("reader", &view, policy(&view), &query)
            .unwrap();
        let result = finish(&jobs, &id).unwrap();
        assert_eq!(
            result["totals"]["listen"],
            json!({
                "count": count, "duration_s": seconds,
                "duration_known_count": 1, "estimated_count": count,
            }),
            "{day}"
        );
        let bucket = &result["series"][hour];
        assert_eq!(bucket["counts"]["listen"], count, "{day}");
        assert_eq!(bucket["seconds"]["listen"], seconds, "{day}");
    }
}

#[test]
fn jobs_equal_the_synchronous_summary_including_names_spans_work_and_restricted_previous() {
    let s = store();
    s.ingest
        .submit_events(&[
            event(
                "span",
                "lastfm:span",
                "2023-12-31T23:59:59.500000Z",
                "A · B",
                json!({"artist": "C", "album": "Same"}),
                Some(2),
            ),
            event(
                "other",
                "lastfm:other",
                "2024-03-01T00:00:00Z",
                "A",
                json!({"artist": "B · C"}),
                None,
            ),
            event(
                "secret",
                "lastfm:secret",
                "2023-02-01T00:00:00Z",
                "Secret",
                json!({}),
                None,
            ),
        ])
        .unwrap();
    s.ingest
        .upsert_usage(&[UsageHour::from_value(&json!({
            "hour": "2024-03-01T00:00:00Z", "kind": "app", "name": "Editör",
            "seconds": 300, "device_id": DEVICE, "source": "activitywatch",
        }))
        .unwrap()])
        .unwrap();
    let (a, b) = (
        task("a", "Same", None),
        task("b", "Same", Some(("b", "Same"))),
    );
    assert!(s
        .ingest
        .replace_productivity(
            &[a.clone(), b.clone()],
            &[day(&a, "2024-03-01", 500), day(&b, "2024-03-01", 700)]
        )
        .unwrap());
    let views = ViewStore::new(&s.db);
    let custom = views
        .create("restricted", &["listen", "work"], &[], &["app"], false)
        .unwrap();
    views.rule(&custom.id, "title", "Secret", false).unwrap();
    let restricted = views.resolve(&custom.id).unwrap();
    let jobs = jobs_with(&s, Limits::default());
    for view in [owner(&s), restricted] {
        for month in [None, Some(3)] {
            let q = SummaryQuery {
                month,
                ..query(2024)
            };
            let expected = summary(&s.db, &q, &view, &*policy(&view)).unwrap();
            let id = jobs.start("reader", &view, policy(&view), &q).unwrap();
            assert_eq!(
                finish(&jobs, &id).unwrap(),
                expected,
                "{} {month:?}",
                view.id
            );
            assert_eq!(count(&s, "summary_groups"), 0);
            // the same request reuses the finished job: still one job, still the result
            assert_eq!(jobs.start("reader", &view, policy(&view), &q).unwrap(), id);
            assert_eq!(finish(&jobs, &id).unwrap(), expected);
        }
    }
}

#[test]
fn every_data_or_policy_change_makes_partial_and_complete_results_stale() {
    for change in ["event", "usage", "snapshot", "pause", "rule", "purge"] {
        let s = store();
        s.ingest.submit_events(&[plain(0)]).unwrap();
        let jobs = jobs_with(&s, one_page());
        let view = owner(&s);
        let q = query(2026);
        let id = jobs.start("reader", &view, policy(&view), &q).unwrap();
        assert_eq!(jobs.advance(&id).unwrap(), None, "{change}");
        assert!(
            count(&s, "summary_groups") > 0,
            "{change}: partial groups exist"
        );
        match change {
            "event" => {
                s.ingest.submit_events(&[plain(1)]).unwrap();
            }
            "usage" => {
                s.ingest.upsert_usage(&[usage()]).unwrap();
            }
            "snapshot" => {
                let t = task("a", "Görev", None);
                s.ingest
                    .replace_productivity(std::slice::from_ref(&t), &[day(&t, "2026-11-15", 500)])
                    .unwrap();
            }
            "pause" => s.ingest.pause(None).unwrap(),
            "rule" => {
                s.ingest.add_store_rule("title", "private").unwrap();
            }
            _ => {
                s.ingest.delete_source_data("lastfm").unwrap();
            }
        }
        assert!(
            matches!(jobs.get(&id, "reader", &view), Err(JobError::Stale)),
            "{change}"
        );
        assert_eq!(
            count(&s, "summary_groups"),
            0,
            "{change}: partial groups are gone"
        );
        assert_eq!(jobs.job_count(), 0, "{change}");
        // a replacement completes, and goes stale again on the next change
        let replacement = jobs.start("reader", &view, policy(&view), &q).unwrap();
        finish(&jobs, &replacement).unwrap();
        if s.ingest.is_paused().unwrap() {
            s.ingest.resume().unwrap();
        }
        s.ingest.submit_events(&[plain(2)]).unwrap();
        assert!(
            matches!(
                jobs.get(&replacement, "reader", &view),
                Err(JobError::Stale)
            ),
            "{change}: the cached result is stale too"
        );
        // advancing a job that already passed `get` earlier is refused as well
        assert!(
            matches!(jobs.advance(&replacement), Err(JobError::Stale)),
            "{change}"
        );
    }
}

#[test]
fn principal_view_revision_cancel_expiry_and_admission() {
    let s = store();
    let (time, clock) = manual_clock();
    let jobs = SummaryJobs::with(s.db.clone(), clock, one_page()).unwrap();
    let views = ViewStore::new(&s.db);
    let limited = views
        .create("limited", &["listen"], &[], &[], false)
        .unwrap();
    let q = query(2026);
    let start = |who: &str, view: &View| jobs.start(who, view, policy(view), &q);
    let job = start("one", &limited).unwrap();
    assert!(matches!(
        jobs.get(&job, "two", &limited),
        Err(JobError::Missing)
    ));
    assert!(matches!(
        jobs.get(&job, "one", &owner(&s)),
        Err(JobError::Missing)
    ));
    for who in ["1", "2", "3"] {
        start(who, &limited).unwrap();
    }
    assert!(matches!(start("overflow", &limited), Err(JobError::Busy)));
    jobs.discard(&job);
    assert!(start("overflow", &limited).is_ok());
    // past the 120 s deadline every unfinished job is dropped on the next start
    time.store(121, Ordering::SeqCst);
    let latest = start("fresh", &limited).unwrap();
    assert_eq!(jobs.job_count(), 1);
    finish(&jobs, &latest).unwrap();
    views.rule(&limited.id, "title", "Hidden", false).unwrap();
    let changed = views.resolve(&limited.id).unwrap();
    assert!(matches!(
        jobs.get(&latest, "fresh", &changed),
        Err(JobError::Missing)
    ));
    // a restart (new service) has no live generator and clears abandoned partial work
    let again = SummaryJobs::new(s.db.clone()).unwrap();
    assert_eq!(again.job_count(), 0);
    assert_eq!(count(&s, "summary_groups"), 0);
}

#[test]
fn a_completed_result_is_cached_for_30_seconds_and_unfinished_jobs_live_120() {
    let s = store();
    s.ingest.submit_events(&[plain(0)]).unwrap();
    let (time, clock) = manual_clock();
    let jobs = SummaryJobs::with(s.db.clone(), clock, Limits::default()).unwrap();
    let view = owner(&s);
    let q = query(2026);
    let id = jobs.start("reader", &view, policy(&view), &q).unwrap();
    finish(&jobs, &id).unwrap();
    time.store(29, Ordering::SeqCst);
    assert_eq!(
        jobs.start("reader", &view, policy(&view), &q).unwrap(),
        id,
        "cache hit"
    );
    time.store(31, Ordering::SeqCst);
    let fresh = jobs.start("reader", &view, policy(&view), &q).unwrap();
    assert_ne!(fresh, id, "the cache entry expired");
    assert!(matches!(
        jobs.get(&id, "reader", &view),
        Err(JobError::Missing)
    ));
    // an unfinished job (one page per turn) expires at 31 + 120 s
    let slow = SummaryJobs::with(s.db.clone(), jobs_clock(&time), one_page()).unwrap();
    let pending = slow.start("reader", &view, policy(&view), &q).unwrap();
    assert_eq!(slow.advance(&pending).unwrap(), None);
    time.store(31 + 119, Ordering::SeqCst);
    assert!(slow.get(&pending, "reader", &view).is_ok());
    time.store(31 + 121, Ordering::SeqCst);
    assert!(matches!(
        slow.get(&pending, "reader", &view),
        Err(JobError::Stale)
    ));
    assert_eq!(count(&s, "summary_groups"), 0);
}

fn jobs_clock(cell: &Arc<AtomicU64>) -> JobClock {
    let shared = Arc::clone(cell);
    Arc::new(move || shared.load(Ordering::SeqCst) as f64)
}

#[test]
fn row_group_byte_and_result_limits_fail_with_a_budget_error_and_leave_nothing_behind() {
    type Setting = fn(&mut Limits);
    let settings: [(&str, Setting); 4] = [
        ("job_rows", |l| l.job_rows = 0),
        ("max_groups", |l| l.max_groups = 0),
        ("max_group_bytes", |l| l.max_group_bytes = 0),
        ("max_result_bytes", |l| l.max_result_bytes = 0),
    ];
    for (name, apply) in settings {
        let s = store();
        s.ingest.submit_events(&[plain(0)]).unwrap();
        let mut limits = Limits::default();
        apply(&mut limits);
        let jobs = jobs_with(&s, limits);
        let view = owner(&s);
        let id = jobs
            .start("one", &view, policy(&view), &query(2026))
            .unwrap();
        assert!(
            matches!(finish(&jobs, &id), Err(JobError::Store(Error::QueryBudget))),
            "{name}"
        );
        assert_eq!(jobs.job_count(), 0, "{name}");
        assert_eq!(count(&s, "summary_work"), 0, "{name}");
        assert_eq!(count(&s, "summary_groups"), 0, "{name}");
    }
}

#[test]
fn the_sql_budget_of_a_page_is_enforced_and_a_failed_request_can_recover() {
    let s = store();
    let events: Vec<Event> = (0..300).map(plain).collect();
    s.ingest.submit_events(&events).unwrap();
    let view = owner(&s);
    // 1000 VM steps cannot cover a page of 256 decoded rows: the first page must fail
    let starved = jobs_with(
        &s,
        Limits {
            sql_steps_per_page: 1000,
            ..Limits::default()
        },
    );
    let id = starved
        .start("one", &view, policy(&view), &query(2026))
        .unwrap();
    assert!(matches!(
        finish(&starved, &id),
        Err(JobError::Store(Error::QueryBudget))
    ));
    assert_eq!(starved.job_count(), 0);
    assert_eq!(count(&s, "summary_work"), 0);
    assert_eq!(count(&s, "summary_groups"), 0);
    // the failure is per request: the default budget serves the same request
    let healthy = jobs_with(&s, Limits::default());
    let id = healthy
        .start("one", &view, policy(&view), &query(2026))
        .unwrap();
    let result = finish(&healthy, &id).unwrap();
    assert_eq!(result["totals"]["listen"]["count"], 300);
}

#[test]
fn dense_two_years_exceed_the_old_limits_with_exact_rankings() {
    // 150 listens/day over two 365-day years = 109 500 candidates (synthetic bulk fixture).
    let s = store();
    s.ingest
        .submit_events(&[event(
            "template",
            "lastfm:template",
            "2020-01-01T00:00:00Z",
            "Şablon",
            json!({"artist": "Sanatçı", "album": "Albüm"}),
            None,
        )])
        .unwrap();
    let sql = "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
               title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
               updated_at) SELECT ?, kind, type, source, device_id, ?, content_key, ?, \
               subtitle, ?, duration_s, ended_at, meta_json, created_at, updated_at \
               FROM events WHERE id = 'template'";
    // Bulk-load in bounded transactions: one 109 500-row transaction grows the WAL and the
    // (locked, memory-secured) SQLCipher page cache with the whole fixture, which is the
    // resource peak that failed once under a parallel full run.
    for start in (0..109_500_i64).step_by(5_000) {
        s.db.transaction(|c| {
            for i in start..(start + 5_000).min(109_500) {
                let year = if i < 54_750 { 2023 } else { 2024 };
                let at = Utc::from_civil(year, 1, 1, 0, 0, 0, 0)
                    .unwrap()
                    .checked_add_seconds((i % 54_750) / 150 * 86_400)
                    .unwrap();
                c.execute_cached(
                    sql,
                    rusqlite_params(
                        &i.to_string(),
                        &format!("lastfm:{i}"),
                        &format!("Song{:05}", i % 54_750),
                        &at.timestamp(),
                    ),
                )?;
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("fixture chunk at {start}: {}", describe(&e)));
    }
    let view = owner(&s);
    assert!(matches!(
        summary(&s.db, &query(2024), &view, &*policy(&view)),
        Err(Error::QueryBudget)
    ));
    let jobs = jobs_with(&s, Limits::default());
    let id = jobs
        .start("one", &view, policy(&view), &query(2024))
        .unwrap();
    assert_eq!(jobs.advance(&id).unwrap(), None);
    let result = finish(&jobs, &id).unwrap_or_else(|e| match e {
        JobError::Store(inner) => panic!("dense job failed: {}", describe(&inner)),
        other => panic!("dense job failed: {other:?}"),
    });
    assert_eq!(result["totals"]["listen"]["count"], 54_750);
    assert_eq!(result["comparison"]["totals"]["listen"]["count"], 54_750);
    assert_eq!(result["rankings"]["artists"][0]["count"], 54_750);
    assert!(result["rankings"]["tracks"][0]["name"]
        .as_str()
        .unwrap()
        .starts_with("Song00000"));
    assert_eq!(result["rankings"]["tracks"].as_array().unwrap().len(), 10);
    let series: i64 = result["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["counts"]["listen"].as_i64().unwrap())
        .sum();
    assert_eq!(series, 54_750);
    assert_eq!(count(&s, "summary_groups"), 0);
}

/// `Error`'s Debug redacts the SQLite cause; a flaky resource failure must stay diagnosable.
fn describe(error: &Error) -> String {
    match error {
        Error::Database(inner) => format!("Database({inner:?})"),
        other => format!("{other:?}"),
    }
}

fn rusqlite_params(a: &str, b: &str, c: &str, d: &str) -> [String; 4] {
    [a.to_owned(), b.to_owned(), c.to_owned(), d.to_owned()]
}

#[test]
fn equal_named_task_ties_use_the_id_in_both_paths() {
    let s = store();
    let (a, b) = (task("a", "Same", None), task("b", "Same", None));
    s.ingest
        .replace_productivity(
            &[a.clone(), b.clone()],
            &[day(&b, "2024-03-01", 500), day(&a, "2024-03-02", 500)],
        )
        .unwrap();
    let view = owner(&s);
    let q = SummaryQuery {
        limit: 1,
        ..query(2024)
    };
    let expected = summary(&s.db, &q, &view, &*policy(&view)).unwrap();
    let jobs = jobs_with(&s, Limits::default());
    let id = jobs.start("reader", &view, policy(&view), &q).unwrap();
    assert_eq!(finish(&jobs, &id).unwrap(), expected);
    assert_eq!(expected["rankings"]["tasks"][0]["id"], "a");
}

#[test]
fn the_memory_and_time_limits_are_the_reference_constants() {
    use kapi_store::{summaries as s, summary_jobs as j};
    // The values of the summary modules,
    // frozen here.
    for (name, reference, rust) in [
        ("PAGES_PER_TURN", 8, j::PAGES_PER_TURN as i64),
        ("SQL_STEPS_PER_PAGE", 2_000_000, j::SQL_STEPS_PER_PAGE),
        ("JOB_ROWS", 2_000_000, j::JOB_ROWS as i64),
        ("MAX_GROUPS", 250_000, j::MAX_GROUPS),
        ("MAX_GROUP_BYTES", 32 * 1024 * 1024, j::MAX_GROUP_BYTES),
        ("MAX_JOBS", 4, j::MAX_JOBS as i64),
        ("JOB_SECONDS", 120, j::JOB_SECONDS as i64),
        ("CACHE_SECONDS", 30, j::CACHE_SECONDS as i64),
        ("MAX_RESULT_BYTES", 256 * 1024, j::MAX_RESULT_BYTES as i64),
        ("ROW_BUDGET", 100_000, s::ROW_BUDGET as i64),
        ("GROUP_BUDGET", 20_000, s::GROUP_BUDGET as i64),
        ("SQL_STEPS", 10_000_000, s::SQL_STEPS),
        ("CHUNK", 256, s::CHUNK as i64),
    ] {
        assert_eq!(reference, rust, "{name}");
    }
    let defaults = Limits::default();
    assert_eq!(defaults.pages_per_turn, j::PAGES_PER_TURN);
    assert_eq!(defaults.max_jobs, 4);
    assert_eq!(
        (defaults.job_seconds, defaults.cache_seconds),
        (120.0, 30.0)
    );
}

#[test]
fn invalid_requests_are_rejected_before_any_work() {
    let s = store();
    let jobs = jobs_with(&s, Limits::default());
    let view = owner(&s);
    let bad = [
        SummaryQuery {
            year: 1969,
            ..query(2026)
        },
        SummaryQuery {
            year: 9999,
            ..query(2026)
        },
        SummaryQuery {
            month: Some(0),
            ..query(2026)
        },
        SummaryQuery {
            month: Some(13),
            ..query(2026)
        },
        SummaryQuery {
            limit: 0,
            ..query(2026)
        },
        SummaryQuery {
            limit: 21,
            ..query(2026)
        },
        SummaryQuery {
            device_id: Some("\u{0}".into()),
            ..query(2026)
        },
        SummaryQuery {
            device_id: Some(String::new()),
            ..query(2026)
        },
    ];
    for q in bad {
        assert!(
            matches!(
                jobs.start("reader", &view, policy(&view), &q),
                Err(JobError::Store(Error::Value(_)))
            ),
            "{q:?}"
        );
        assert!(summary(&s.db, &q, &view, &*policy(&view)).is_err(), "{q:?}");
    }
    assert_eq!(jobs.job_count(), 0);
    assert_eq!(count(&s, "summary_work"), 0);
    // the boundaries themselves are fine
    for q in [
        SummaryQuery {
            year: 1970,
            ..query(2026)
        },
        SummaryQuery {
            year: 9998,
            month: Some(12),
            limit: 20,
            ..query(2026)
        },
    ] {
        let id = jobs.start("reader", &view, policy(&view), &q).unwrap();
        finish(&jobs, &id).unwrap();
    }
}

// ---- store level: concurrency --------------------------------------------------------------------

#[test]
fn concurrent_starts_of_the_same_request_make_exactly_one_job() {
    let s = store();
    s.ingest.submit_events(&[plain(0)]).unwrap();
    let jobs = Arc::new(jobs_with(&s, one_page()));
    let view = owner(&s);
    for _ in 0..20 {
        let gate = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (jobs, view, gate) = (Arc::clone(&jobs), view.clone(), Arc::clone(&gate));
                std::thread::spawn(move || {
                    gate.wait();
                    jobs.start("reader", &view, policy(&view), &query(2026))
                        .unwrap()
                })
            })
            .collect();
        let ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(ids.windows(2).all(|w| w[0] == w[1]), "{ids:?}");
        assert_eq!(jobs.job_count(), 1);
        assert_eq!(count(&s, "summary_work"), 1);
        jobs.discard(&ids[0]);
        assert_eq!(count(&s, "summary_work"), 0);
    }
}

#[test]
fn cancel_versus_completion_race_leaves_no_job_group_or_result() {
    let s = store();
    s.ingest.submit_events(&[plain(0)]).unwrap();
    let jobs = Arc::new(jobs_with(
        &s,
        Limits {
            pages_per_turn: 100,
            ..Limits::default()
        },
    ));
    let view = owner(&s);
    let (completed_first, cancelled_first) = (AtomicU64::new(0), AtomicU64::new(0));
    for round in 0..120 {
        let id = jobs
            .start("reader", &view, policy(&view), &query(2026))
            .unwrap();
        let gate = Arc::new(Barrier::new(2));
        let finisher = {
            let (jobs, id, gate) = (Arc::clone(&jobs), id.clone(), Arc::clone(&gate));
            std::thread::spawn(move || {
                gate.wait();
                jobs.advance(&id)
            })
        };
        let canceller = {
            let (jobs, id, gate) = (Arc::clone(&jobs), id.clone(), Arc::clone(&gate));
            std::thread::spawn(move || {
                gate.wait();
                if round % 2 == 0 {
                    std::thread::yield_now();
                }
                jobs.discard(&id);
            })
        };
        let outcome = finisher.join().unwrap();
        canceller.join().unwrap();
        match outcome {
            Ok(Some(_)) => completed_first.fetch_add(1, Ordering::SeqCst),
            Err(JobError::Stale) => cancelled_first.fetch_add(1, Ordering::SeqCst),
            other => panic!("round {round}: {other:?}"),
        };
        assert_eq!(jobs.job_count(), 0, "round {round}");
        assert!(matches!(
            jobs.get(&id, "reader", &view),
            Err(JobError::Missing)
        ));
        assert_eq!(count(&s, "summary_work"), 0, "round {round}");
        assert_eq!(count(&s, "summary_groups"), 0, "round {round}");
    }
    eprintln!(
        "cancel/completion race: completed first {}, cancelled first {}",
        completed_first.load(Ordering::SeqCst),
        cancelled_first.load(Ordering::SeqCst)
    );
}

#[test]
fn a_policy_change_while_a_job_is_in_flight_never_lets_it_produce_a_result() {
    let s = store();
    s.ingest
        .submit_events(&[
            plain(0),
            event(
                "hidden",
                "lastfm:hidden",
                "2026-11-15T12:00:00Z",
                "Gizli Parça",
                json!({"artist": "Gizli Grup"}),
                None,
            ),
        ])
        .unwrap();
    let jobs = jobs_with(&s, one_page());
    let views = ViewStore::new(&s.db);
    let limited = views
        .create("limited", &["listen"], &[], &["app"], false)
        .unwrap();
    let view = views.resolve(&limited.id).unwrap();
    let id = jobs
        .start("reader", &view, policy(&view), &query(2026))
        .unwrap();
    assert_eq!(jobs.advance(&id).unwrap(), None, "in flight, one page done");
    // the owner hides an artist while the job runs
    views
        .rule(&limited.id, "artist", "Gizli Grup", false)
        .unwrap();
    // a caller that already passed `get` before the change still cannot advance the old policy
    assert!(matches!(jobs.advance(&id), Err(JobError::Stale)));
    assert_eq!(count(&s, "summary_groups"), 0);
    assert_eq!(count(&s, "summary_work"), 0);
    // the same request under the new policy never contains the hidden data
    let changed = views.resolve(&limited.id).unwrap();
    let again = jobs
        .start("reader", &changed, policy(&changed), &query(2026))
        .unwrap();
    let result = finish(&jobs, &again).unwrap();
    let text = result.to_string();
    assert!(!text.contains("Gizli"), "{text}");
    assert_eq!(result["totals"]["listen"]["count"], 1);
}

// ---- HTTP level ----------------------------------------------------------------------------------

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

async fn world_with(configure: impl FnOnce(&mut kapi_api::Config) + 'static) -> (World, Tokens) {
    let world = World::with(Options {
        configure: Some(Box::new(configure)),
        ..Options::default()
    });
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    (world, tokens)
}

fn db_count(world: &World, table: &str) -> i64 {
    world
        .live()
        .db
        .read(|c| c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)))
        .unwrap()
        .unwrap()
}

async fn finish_http(world: &World, token: &str, first: Reply) -> Reply {
    let mut reply = first;
    for _ in 0..50 {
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

#[tokio::test(flavor = "multi_thread")]
async fn http_summaries_follow_the_token_view_and_never_carry_hidden_data() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 2).await;
    let path = "/v1/summary?year=2026&month=11";
    let first = world.send("GET", path, &auth(&t.read), None).await;
    assert_eq!(first.status, 202, "five pages need three turns of two");
    let owner_result = finish_http(&world, &t.read, first).await;
    assert_eq!(owner_result.status, 200);
    let body = owner_result.json();
    assert_eq!(body["totals"]["listen"]["count"], 2);
    assert_eq!(body["totals"]["watch"]["count"], 1);
    assert_eq!(body["usage"], json!({"app": 300, "domain": 300}));
    // cached: the same request answers 200 immediately with the same bytes
    let cached = world.send("GET", path, &auth(&t.read), None).await;
    assert_eq!((cached.status, &cached.body), (200, &owner_result.body));
    // the private view allows `listen` and `app` only and hides artist "Gizli Grup"
    let private = finish_http(
        &world,
        &t.private,
        world.send("GET", path, &auth(&t.private), None).await,
    )
    .await;
    assert_eq!(private.status, 200);
    let text = String::from_utf8(private.body.to_vec()).unwrap();
    assert!(
        !text.contains("Gizli"),
        "hidden data in the private summary: {text}"
    );
    let body = private.json();
    assert_eq!(body["totals"]["listen"]["count"], 1);
    assert_eq!(body["totals"]["watch"]["count"], 0);
    assert_eq!(body["usage"], json!({"app": 300, "domain": 0}));
    // the view of a token is never selectable
    let selected = world
        .send(
            "GET",
            &format!("{path}&view={}", "owner"),
            &auth(&t.private),
            None,
        )
        .await;
    assert!(!String::from_utf8(selected.body.to_vec())
        .unwrap()
        .contains("Gizli"));
}

#[tokio::test(flavor = "multi_thread")]
async fn http_data_and_policy_changes_invalidate_cached_and_running_jobs() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 1).await;
    let path = "/v1/summary?year=2026&month=11";
    // complete → cache; a new event must not be hidden behind the cache
    let done = finish_http(
        &world,
        &t.read,
        world.send("GET", path, &auth(&t.read), None).await,
    )
    .await;
    assert_eq!(done.json()["totals"]["listen"]["count"], 2);
    world
        .live()
        .ingest
        .submit_events(&[
            Event::from_value(&event_payload(9, "Yeni", "Örnek Grup", "listen")).unwrap(),
        ])
        .unwrap();
    let after = finish_http(
        &world,
        &t.read,
        world.send("GET", path, &auth(&t.read), None).await,
    )
    .await;
    assert_eq!(
        after.json()["totals"]["listen"]["count"],
        3,
        "the cache did not outlive the data"
    );
    // a running job: a never-store rule makes it stale → 409, and it leaves no partial rows
    let pending = world.send("GET", path, &auth(&t.private), None).await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    assert!(db_count(&world, "summary_groups") > 0);
    world.live().ingest.add_store_rule("title", "Yeni").unwrap();
    let stale = world
        .send(
            "GET",
            &format!("/v1/summary/jobs/{job}"),
            &auth(&t.private),
            None,
        )
        .await;
    assert_eq!(stale.status, 409);
    assert_eq!(db_count(&world, "summary_groups"), 0);
    // a view rule change: the token's view changed → the old job id is not found any more
    let pending = world.send("GET", path, &auth(&t.private), None).await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    world
        .app
        .state
        .views(&world.live())
        .rule(&t.private_view, "title", "Bakır Rüzgâr", false)
        .unwrap();
    let missing = world
        .send(
            "GET",
            &format!("/v1/summary/jobs/{job}"),
            &auth(&t.private),
            None,
        )
        .await;
    assert!(matches!(missing.status, 404 | 409), "{}", missing.status);
    let fresh = finish_http(
        &world,
        &t.private,
        world.send("GET", path, &auth(&t.private), None).await,
    )
    .await;
    let text = String::from_utf8(fresh.body.to_vec()).unwrap();
    assert!(!text.contains("Bakır") && !text.contains("Gizli"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn http_one_worker_four_jobs_and_a_lock_clears_everything() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 1).await;
    // the single worker slot: a held slot makes the next request 429 + Retry-After
    let slot = world.app.state.summary_worker.acquire().expect("free slot");
    let busy = world
        .send("GET", "/v1/summary?year=2026", &auth(&t.read), None)
        .await;
    assert_eq!(
        (busy.status, busy.header("retry-after").as_deref()),
        (429, Some("1"))
    );
    drop(slot);
    // four live jobs at most: the fifth distinct request is 429
    let mut jobs = Vec::new();
    for year in 2021..2025 {
        let reply = world
            .send(
                "GET",
                &format!("/v1/summary?year={year}"),
                &auth(&t.read),
                None,
            )
            .await;
        assert_eq!(reply.status, 202, "{year}");
        jobs.push(reply.json()["job_id"].as_str().unwrap().to_owned());
    }
    let fifth = world
        .send("GET", "/v1/summary?year=2025", &auth(&t.read), None)
        .await;
    assert_eq!(
        (fifth.status, fifth.header("retry-after").as_deref()),
        (429, Some("1"))
    );
    // a cancelled job frees its slot
    assert_eq!(
        world
            .send(
                "DELETE",
                &format!("/v1/summary/jobs/{}", jobs[0]),
                &auth(&t.read),
                None
            )
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send("GET", "/v1/summary?year=2025", &auth(&t.read), None)
            .await
            .status,
        202
    );
    // locking drops every generator and partial group; after the unlock the old ids are gone
    assert!(db_count(&world, "summary_work") > 0);
    assert_eq!(
        world
            .send("POST", "/v1/lock", &auth(&t.control), None)
            .await
            .status,
        204
    );
    world.unlock().await;
    assert_eq!(db_count(&world, "summary_work"), 0);
    assert_eq!(db_count(&world, "summary_groups"), 0);
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{}", jobs[1]),
                &auth(&t.read),
                None
            )
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn http_job_and_cache_deadlines_follow_the_job_clock() {
    let time = Arc::new(AtomicU64::new(0));
    let shared = Arc::clone(&time);
    let (world, t) = world_with(move |c| {
        c.summary.limits.pages_per_turn = 1;
        c.summary.clock = Some(Arc::new(move || shared.load(Ordering::SeqCst) as f64));
    })
    .await;
    let path = "/v1/summary?year=2026";
    let pending = world.send("GET", path, &auth(&t.read), None).await;
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    time.store(121, Ordering::SeqCst);
    let late = world
        .send(
            "GET",
            &format!("/v1/summary/jobs/{job}"),
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(
        late.status, 409,
        "an unfinished job past its deadline is stale"
    );
    let done = finish_http(
        &world,
        &t.read,
        world.send("GET", path, &auth(&t.read), None).await,
    )
    .await;
    assert_eq!(done.status, 200);
    time.fetch_add(29, Ordering::SeqCst);
    assert_eq!(
        world.send("GET", path, &auth(&t.read), None).await.status,
        200,
        "within the cache"
    );
    time.fetch_add(2, Ordering::SeqCst);
    assert_eq!(
        world.send("GET", path, &auth(&t.read), None).await.status,
        202,
        "the cache entry expired: a new job starts"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn http_two_concurrent_identical_requests_never_make_two_jobs() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 1).await;
    for round in 0..15 {
        let path = format!("/v1/summary?year={}", 2000 + round);
        let headers = auth(&t.read);
        let (a, b) = tokio::join!(
            world.send("GET", &path, &headers, None),
            world.send("GET", &path, &headers, None)
        );
        for reply in [&a, &b] {
            assert!(
                matches!(reply.status, 202 | 429),
                "{path}: {}",
                reply.status
            );
        }
        let ids: Vec<String> = [&a, &b]
            .iter()
            .filter(|r| r.status == 202)
            .map(|r| r.json()["job_id"].as_str().unwrap().to_owned())
            .collect();
        assert!(!ids.is_empty(), "at least one request is admitted");
        assert!(ids.windows(2).all(|w| w[0] == w[1]), "{ids:?}");
        assert_eq!(
            db_count(&world, "summary_work"),
            1,
            "{path}: exactly one job"
        );
        assert_eq!(
            world
                .send(
                    "DELETE",
                    &format!("/v1/summary/jobs/{}", ids[0]),
                    &auth(&t.read),
                    None
                )
                .await
                .status,
            204
        );
        assert_eq!(db_count(&world, "summary_work"), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_cancel_versus_poll_race_ends_with_no_job_and_never_a_foreign_answer() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 2).await;
    for round in 0..25 {
        let pending = world
            .send(
                "GET",
                "/v1/summary?year=2026&month=11",
                &auth(&t.read),
                None,
            )
            .await;
        assert_eq!(pending.status, 202, "round {round}");
        let job = pending.json()["job_id"].as_str().unwrap().to_owned();
        let path = format!("/v1/summary/jobs/{job}");
        let headers = auth(&t.read);
        let (poll, cancel) = tokio::join!(
            world.send("GET", &path, &headers, None),
            world.send("DELETE", &path, &headers, None)
        );
        assert!(
            matches!(poll.status, 200 | 202 | 404 | 409 | 429),
            "round {round}: {}",
            poll.status
        );
        assert!(
            matches!(cancel.status, 204 | 404 | 429),
            "round {round}: {}",
            cancel.status
        );
        if cancel.status == 429 {
            // the single worker was busy with the poll; retry the cancellation
            assert_eq!(
                world
                    .send("DELETE", &path, &auth(&t.read), None)
                    .await
                    .status,
                204
            );
        }
        assert_eq!(
            world.send("GET", &path, &auth(&t.read), None).await.status,
            404,
            "round {round}: the job is gone"
        );
        assert_eq!(db_count(&world, "summary_work"), 0, "round {round}");
        assert_eq!(db_count(&world, "summary_groups"), 0, "round {round}");
    }
}
