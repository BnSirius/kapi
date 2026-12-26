//! P0 #02 Scenario 1: ActivityWatch same-hour rescan idempotency and failure safety.
//!
//! Synthetic fixtures and scripted HTTP transport only; no real vault, keyring, ActivityWatch
//! instance, socket, or network is touched.
use crate::support;

use kapi_model::{UsageHour, Utc, Zone};
use kapi_sources::activitywatch::{ActivityWatch, STATE_KEY};
use kapi_sources::source::Sleeper;
use kapi_sources::{
    default_sources, DesktopNames, PollError, Source, SourceContext, SourceRunner, Transport,
};
use kapi_store::queries::ViewPolicy;
use kapi_store::summaries::{summary, SummaryQuery};
use kapi_store::views::{View, ViewStore};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn fast_sleep() -> Sleeper {
    Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(2))))
}

fn make_runner(store: &Storage, transport: Arc<dyn Transport>) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        fast_sleep(),
        default_sources(),
    )
}

fn make_context(
    store: &Storage,
    runner: &SourceRunner,
    transport: Arc<dyn Transport>,
) -> SourceContext {
    SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        clock: store.clock.clone(),
        transport,
        settings: runner.settings("activitywatch").unwrap(),
        active: Arc::new(AtomicBool::new(true)),
        publish: Arc::new(|_| {}),
        sleep: fast_sleep(),
    }
}

fn aw_hourly(apps: &[(&str, i64)], domains: &[(&str, i64)]) -> Value {
    let apps: Vec<_> = apps
        .iter()
        .map(|(name, seconds)| json!({"data": {"app": name}, "duration": seconds}))
        .collect();
    let domains: Vec<_> = domains
        .iter()
        .map(|(name, seconds)| json!({"data": {"$domain": name}, "duration": seconds}))
        .collect();
    json!({"durum": 200, "json": [{"apps": apps, "domains": domains}]})
}

fn aw_fixture(
    hourly_responses: Vec<Value>,
) -> (Storage, ActivityWatch, SourceRunner, SourceContext, Utc) {
    let store = storage(DEVICE);
    let hour_start = Utc::from_civil(2026, 11, 15, 12, 0, 0, 0).unwrap();
    store.set_time(hour_start);
    let directory = store._directory.path();
    let names = DesktopNames::new(Some(vec![directory.join("applications")]), None);
    let source = ActivityWatch::with_options(names, Some(directory.join("aw.sock")));
    let poll_time = hour_start.checked_add_seconds(1_200).unwrap();
    let bucket = |kind| {
        json!({
            "hostname": "fixture-host",
            "type": kind,
            "last_updated": poll_time.timestamp(),
        })
    };
    let buckets = json!({
        "window": bucket("currentwindow"),
        "afk": bucket("afkstatus"),
        "web": bucket("web.tab.current"),
    });
    let script = Script::new(&json!([
        {"eslesme": {"path": "/api/0/info"},
         "yanitlar": [{"durum": 200, "json": {"hostname": "fixture-host"}}]},
        {"eslesme": {"path": "/api/0/buckets/"},
         "yanitlar": [{"durum": 200, "json": buckets}]},
        {"eslesme": {"path": "/api/0/query/", "govde_icerir": "sort_by_duration"},
         "yanitlar": hourly_responses},
        {"eslesme": {"path": "/api/0/query/", "govde_icerir": "limit_events"},
         "yanitlar": [{"durum": 200, "json": [{"apps": [], "afk": []}]}]},
    ]));
    let runner = make_runner(&store, script.clone());
    runner
        .set_settings(
            "activitywatch",
            &json!({
                "enabled": true,
                "backfill_on_first_enable": "none",
                "hyprland_listener": false,
            }),
        )
        .unwrap();
    store.set_time(poll_time);
    let ctx = make_context(&store, &runner, script);
    (store, source, runner, ctx, hour_start)
}

fn usage_rows(store: &Storage) -> Vec<(String, String, i64)> {
    store
        .db
        .read(|c| {
            c.all(
                "SELECT kind, name, seconds FROM usage_hours ORDER BY kind, name_key",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap()
}

fn usage_rows_with_timestamps(store: &Storage) -> Vec<(String, String, i64, String)> {
    store
        .db
        .read(|c| {
            c.all(
                "SELECT kind, name, seconds, updated_at FROM usage_hours ORDER BY kind, name_key",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
        })
        .unwrap()
}

fn summary_revision(store: &Storage) -> i64 {
    store
        .db
        .query_row(
            "SELECT revision FROM summary_revision WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn usage_summary(store: &Storage) -> Value {
    struct UsageOnly;
    impl ViewPolicy for UsageOnly {
        fn event_allowed(&self, _: &View, _: &kapi_model::Event) -> bool {
            false
        }
        fn usage_allowed(&self, _: &View, _: &str, _: &str) -> bool {
            true
        }
        fn productivity_allowed(&self, _: &View, _: &Value) -> bool {
            false
        }
    }

    let query = SummaryQuery {
        year: 2026,
        month: Some(11),
        limit: 10,
        device_id: None,
        zone: Zone::utc(),
    };
    let view = ViewStore::new(&store.db).resolve("owner").unwrap();
    summary(&store.db, &query, &view, &UsageOnly).unwrap()
}

fn aw_state(store: &Storage) -> Value {
    store
        .db
        .read(|c| c.setting_json(STATE_KEY))
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn rescan_removes_dropped_app_and_domain_and_replaces_totals() {
    let (store, source, _runner, ctx, _hour) = aw_fixture(vec![
        aw_hourly(
            &[("AlphaApp", 600), ("RemovedApp", 300)],
            &[("alpha.example.com", 120), ("removed.example.org", 60)],
        ),
        aw_hourly(&[("AlphaApp", 900)], &[("alpha.example.com", 180)]),
        aw_hourly(&[], &[]),
    ]);

    // 1st scan: both apps and both domains recorded.
    source.poll(&ctx).await.unwrap();
    assert_eq!(
        usage_rows(&store),
        [
            ("app".into(), "AlphaApp".into(), 600),
            ("app".into(), "RemovedApp".into(), 300),
            ("domain".into(), "example.com".into(), 120),
            ("domain".into(), "example.org".into(), 60),
        ]
    );
    let rev_1 = summary_revision(&store);
    let s1 = usage_summary(&store);
    assert_eq!(s1["usage"], json!({"app": 900, "domain": 180}));

    // 2nd scan: RemovedApp and removed.example.org dropped, AlphaApp and example.com updated.
    source.poll(&ctx).await.unwrap();
    assert_eq!(
        usage_rows(&store),
        [
            ("app".into(), "AlphaApp".into(), 900),
            ("domain".into(), "example.com".into(), 180),
        ]
    );
    let rev_2 = summary_revision(&store);
    assert!(rev_2 > rev_1, "summary revision must advance on update");
    let s2 = usage_summary(&store);
    assert_eq!(s2["usage"], json!({"app": 900, "domain": 180}));
    let apps = s2["rankings"]["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0]["name"], "AlphaApp");
    assert_eq!(apps[0]["seconds"], 900);
    let domains = s2["rankings"]["domains"].as_array().unwrap();
    assert_eq!(domains.len(), 1);
    assert_eq!(domains[0]["name"], "example.com");
    assert_eq!(domains[0]["seconds"], 180);

    // 3rd scan returning empty clears the entire hour cleanly.
    source.poll(&ctx).await.unwrap();
    assert!(usage_rows(&store).is_empty());
    let s3 = usage_summary(&store);
    assert_eq!(s3["usage"], json!({"app": 0, "domain": 0}));
    assert!(s3["rankings"]["apps"].as_array().unwrap().is_empty());
    assert!(s3["rankings"]["domains"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn failed_or_malformed_rescan_never_wipes_previous_healthy_summary() {
    let (store, source, _runner, ctx, _hour) = aw_fixture(vec![
        aw_hourly(
            &[("AlphaApp", 600), ("BetaApp", 300)],
            &[("alpha.example.com", 120)],
        ),
        json!({"durum": 500}),
        json!({"ag_hatasi": true}),
        json!({"durum": 200, "metin": "{not valid json"}),
        json!({"durum": 200, "json": []}),
        json!({"durum": 200, "json": [{"apps": [{"data": {"app": "AlphaApp"}, "duration": -10}], "domains": []}]}),
        json!({"durum": 200, "json": [{"apps": [{"data": {"app": "AlphaApp"}, "duration": 50}]}]}),
        aw_hourly(&[("AlphaApp", 750)], &[("alpha.example.com", 90)]),
    ]);

    source.poll(&ctx).await.unwrap();
    let healthy_rows = usage_rows_with_timestamps(&store);
    let healthy_summary = usage_summary(&store);
    let healthy_rev = summary_revision(&store);
    let healthy_state = aw_state(&store);
    assert_eq!(healthy_summary["usage"], json!({"app": 900, "domain": 120}));

    let expected_reasons = [
        "aw_http_error",
        "aw_unreachable",
        "aw_invalid_response",
        "aw_invalid_response",
        "aw_invalid_response",
        "aw_invalid_response",
    ];
    for expected in expected_reasons {
        let err = source.poll(&ctx).await.unwrap_err();
        assert!(
            matches!(&err, PollError::Source(e) if e.reason == expected),
            "expected {expected}, got {err:?}"
        );
        assert_eq!(usage_rows_with_timestamps(&store), healthy_rows);
        assert_eq!(usage_summary(&store), healthy_summary);
        assert_eq!(summary_revision(&store), healthy_rev);
        assert_eq!(aw_state(&store), healthy_state);
    }

    // Recovery scan succeeds normally after the sequence of failures.
    source.poll(&ctx).await.unwrap();
    assert_eq!(
        usage_rows(&store),
        [
            ("app".into(), "AlphaApp".into(), 750),
            ("domain".into(), "example.com".into(), 90),
        ]
    );
    assert_eq!(
        usage_summary(&store)["usage"],
        json!({"app": 750, "domain": 90})
    );
}

#[tokio::test(flavor = "current_thread")]
async fn identical_third_scan_does_not_mutate_totals_timestamps_or_revision() {
    let (store, source, _runner, ctx, hour) = aw_fixture(vec![
        aw_hourly(
            &[("AlphaApp", 600), ("BetaApp", 300)],
            &[("alpha.example.com", 120)],
        ),
        aw_hourly(&[("AlphaApp", 900)], &[("alpha.example.com", 180)]),
        aw_hourly(&[("AlphaApp", 900)], &[("alpha.example.com", 180)]),
    ]);

    source.poll(&ctx).await.unwrap();
    source.poll(&ctx).await.unwrap();
    let rows_after_2 = usage_rows_with_timestamps(&store);
    let summary_after_2 = usage_summary(&store);
    let rev_after_2 = summary_revision(&store);

    // Advance wall clock so any accidental write would change `updated_at`.
    store.set_time(hour.checked_add_seconds(1_500).unwrap());
    source.poll(&ctx).await.unwrap();

    assert_eq!(usage_rows_with_timestamps(&store), rows_after_2);
    assert_eq!(usage_summary(&store), summary_after_2);
    assert_eq!(summary_revision(&store), rev_after_2);

    // Direct ingest call also reports pure skip with zero inserts/updates.
    let same = vec![
        UsageHour::from_value(&json!({
            "hour": hour, "kind": "app", "name": "AlphaApp",
            "device_id": DEVICE, "seconds": 900,
        }))
        .unwrap(),
        UsageHour::from_value(&json!({
            "hour": hour, "kind": "domain", "name": "example.com",
            "device_id": DEVICE, "seconds": 180,
        }))
        .unwrap(),
    ];
    let result = store
        .ingest
        .replace_usage_hour(hour, DEVICE, &["app", "domain"], &same)
        .unwrap();
    assert_eq!((result.inserted, result.updated, result.skipped), (0, 0, 2));
    assert_eq!(summary_revision(&store), rev_after_2);
}

#[tokio::test(flavor = "current_thread")]
async fn partial_hour_merge_freezes_baseline_clamps_and_stays_idempotent() {
    let (store, source, runner, ctx, hour) = aw_fixture(vec![
        // Pre-reenable full-hour data.
        aw_hourly(
            &[("AlphaApp", 600), ("PriorApp", 200)],
            &[("example.com", 3500)],
        ),
        // Post-reenable clipped polls.
        aw_hourly(&[("AlphaApp", 300)], &[("example.com", 200)]),
        aw_hourly(&[("AlphaApp", 300)], &[("example.com", 200)]),
        aw_hourly(&[("AlphaApp", 450)], &[("example.com", 200)]),
        // Finalization poll at next hour boundary.
        aw_hourly(&[("AlphaApp", 500)], &[("example.com", 200)]),
    ]);

    source.poll(&ctx).await.unwrap();
    let at = |s| hour.checked_add_seconds(s).unwrap();

    // Disable and re-enable mid-hour (no backfill) so collect_since > hour.
    store.set_time(at(1800));
    for enabled in [false, true] {
        runner
            .set_settings(
                "activitywatch",
                &json!({
                    "enabled": enabled,
                    "backfill_on_first_enable": "none",
                    "hyprland_listener": false,
                }),
            )
            .unwrap();
    }
    let ctx = make_context(&store, &runner, ctx.transport.clone());

    let expected = |alpha_s| {
        vec![
            ("app".into(), "AlphaApp".into(), alpha_s),
            ("app".into(), "PriorApp".into(), 200),
            ("domain".into(), "example.com".into(), 3600),
        ]
    };

    // 1st partial poll freezes baseline and merges (3500 + 200 clamped to 3600).
    store.set_time(at(2400));
    source.poll(&ctx).await.unwrap();
    assert_eq!(usage_rows(&store), expected(900));
    assert_eq!(
        aw_state(&store)["partial_base"],
        json!({
            "hour": hour.json(),
            "apps": {"alphaapp": 600, "priorapp": 200},
            "domains": {"example.com": 3500},
        })
    );
    let rev_before_repeat = summary_revision(&store);

    // Identical partial poll must not double-count or bump summary_revision.
    store.set_time(at(2700));
    source.poll(&ctx).await.unwrap();
    assert_eq!(usage_rows(&store), expected(900));
    assert_eq!(summary_revision(&store), rev_before_repeat);

    // Growth adds to frozen baseline (600 + 450 = 1050, not 900 + 450).
    store.set_time(at(3000));
    source.poll(&ctx).await.unwrap();
    assert_eq!(usage_rows(&store), expected(1050));

    // Hour finalizes at 13:00; partial_base is cleared and totals match (600 + 500 = 1100).
    store.set_time(at(3600));
    source.poll(&ctx).await.unwrap();
    assert_eq!(usage_rows(&store), expected(1100));
    assert!(aw_state(&store).get("partial_base").is_none());

    // Subsequent identical poll after finalization is a no-op.
    let rev_final = summary_revision(&store);
    source.poll(&ctx).await.unwrap();
    assert_eq!(usage_rows(&store), expected(1100));
    assert_eq!(summary_revision(&store), rev_final);
}
