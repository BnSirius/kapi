//! R5a Risk 8: AW catch-up/watermark, başarısız tur
//! watermark'ı ilerletmez, duraklatma sonrası tarihsel saat doldurulmaz, zamanlı duraklatma
//! bitişi, `usage_hour_paused`, LF/LB tur zaman aşımı. Yapay aktarım; gerçek servis yok.
use crate::support;

use kapi_model::{Source as Src, UsageHour, UsageKind, Utc};
use kapi_sources::activitywatch::{ActivityWatch, STATE_KEY};
use kapi_sources::http::{BoxFuture, Request, Response, Transport, TransportError};
use kapi_sources::runner::{default_sources, run_round};
use kapi_sources::source::real_sleeper;
use kapi_sources::{PollError, SourceContext, SourceRunner};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use support::*;

fn hour(h: i64) -> Utc {
    Utc::from_civil(2026, 11, 15, h, 0, 0, 0).unwrap()
}
fn state(s: &Storage) -> Value {
    s.db.read(|c| c.setting_json(STATE_KEY)).unwrap().unwrap()
}
fn rows(s: &Storage, sql: &str) -> i64 {
    s.db.read(|c| Ok(c.one(sql, [], |r| r.get::<_, i64>(0))?.unwrap()))
        .unwrap()
}

// ---- ingest: timed pause expiry and paused hours ---------------------------------------

#[test]
fn timed_pause_closes_at_its_deadline_not_at_the_late_resume() {
    let s = storage(DEVICE);
    s.ingest.pause(Some(10)).unwrap();
    s.set_time(at().checked_add_seconds(300).unwrap());
    s.ingest.pause(Some(5)).unwrap(); // continuous interval, no duplicate
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM pause_intervals"), 1);
    s.set_time(at().checked_add_seconds(300 + 7200).unwrap());
    s.ingest.resume().unwrap();
    let (start, end): (String, String) =
        s.db.read(|c| {
            Ok(c.one(
                "SELECT started_at, ended_at FROM pause_intervals",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(
        (start.as_str(), end.as_str()),
        ("2026-11-15T12:30:00.000000Z", "2026-11-15T12:40:00.000000Z")
    );
    // The current hour (14:00) lies after the interval that ended at 12:40.
    assert!(!s.ingest.usage_hour_paused(hour(14)).unwrap());
}

#[test]
fn a_historical_hour_that_overlaps_a_pause_is_refused_after_the_pause_ends() {
    let s = storage(DEVICE);
    s.ingest.pause(Some(1)).unwrap();
    let paused_hour = hour(12);
    assert!(s.ingest.usage_hour_paused(paused_hour).unwrap());
    s.set_time(at().checked_add_seconds(120).unwrap());
    assert!(!s.ingest.is_paused().unwrap());
    // The hour still overlaps the closed interval: permanently excluded.
    assert!(s.ingest.usage_hour_paused(paused_hour).unwrap());
    let row = UsageHour {
        hour: paused_hour,
        kind: UsageKind::App,
        name: "fake".into(),
        seconds: 10,
        device_id: "fake".into(),
        source: Src::Activitywatch,
    };
    assert_eq!(s.ingest.upsert_usage(&[row]).unwrap().skipped, 1);
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM usage_hours"), 0);
    // An hour wholly after the interval is fine.
    assert!(!s.ingest.usage_hour_paused(hour(14)).unwrap());
}

// ---- ActivityWatch: catch-up batches, watermark, failed round, pause ---------------------

struct Aw {
    net: Arc<Func>,
    fail: Arc<Mutex<bool>>,
}
fn aw_net() -> Aw {
    aw_net_created(None, None)
}
/// Same fake AW; the window / afk buckets report the given `created` (omitted when `None`).
fn aw_net_created(window: Option<&'static str>, afk: Option<&'static str>) -> Aw {
    let fail = Arc::new(Mutex::new(false));
    let flag = fail.clone();
    let net = Func::new(move |req, _| {
        match req.url.path() {
            "/api/0/info" => return (200, json!({"hostname": "fake-host", "version": "fake"})),
            "/api/0/buckets/" => {
                let meta = |kind: &str, created: Option<&str>| {
                    let mut m = json!({"hostname": "fake-host", "type": kind, "last_updated": "2026-11-15T12:30:00Z"});
                    if let Some(c) = created {
                        m["created"] = json!(c);
                    }
                    m
                };
                return (
                    200,
                    json!({"unexpected-w": meta("currentwindow", window), "unexpected-a": meta("afkstatus", afk)}),
                );
            }
            _ => {}
        }
        if *flag.lock().unwrap() {
            return (200, json!("not a list"));
        }
        let body = req.json.as_ref().unwrap();
        let periods = body["timeperiods"].as_array().unwrap().len();
        let afk = body["query"].to_string().contains("\\\"afk\\\":");
        let item = if afk {
            json!({"apps": [], "afk": []})
        } else {
            json!({"apps": [], "domains": []})
        };
        (200, Value::Array(vec![item; periods]))
    });
    Aw { net, fail }
}
fn hourly(aw: &Aw) -> Vec<Value> {
    aw.net
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.1.ends_with("/query/"))
        .filter_map(|l| l.2.clone())
        .filter(|b| !b["query"].to_string().contains("\\\"afk\\\":"))
        .collect()
}
fn aw_rig(settings: Value, aw: &Aw) -> (Storage, SourceRunner) {
    let s = storage(DEVICE);
    let runner = SourceRunner::new(
        s.db.clone(),
        s.ingest.clone(),
        s.clock.clone(),
        aw.net.clone(),
        real_sleeper(),
        default_sources(),
    );
    runner.set_settings("activitywatch", &settings).unwrap();
    (s, runner)
}
fn aw_ctx(s: &Storage, runner: &SourceRunner, aw: &Aw) -> SourceContext {
    SourceContext {
        db: s.db.clone(),
        ingest: s.ingest.clone(),
        settings: runner.settings("activitywatch").unwrap(),
        clock: s.clock.clone(),
        transport: aw.net.clone(),
        publish: Arc::new(|_| {}),
        active: Arc::new(AtomicBool::new(true)),
        sleep: real_sleeper(),
    }
}
fn aw_settings(days: i64) -> Value {
    if days > 0 {
        json!({"enabled": true, "hyprland_listener": false,
               "backfill_on_first_enable": "days", "backfill_days": days})
    } else {
        json!({"enabled": true, "hyprland_listener": false})
    }
}
fn back(hours: i64) -> String {
    hour(12)
        .checked_add_seconds(-hours * 3600)
        .unwrap()
        .timestamp()
}

#[tokio::test]
async fn aw_catch_up_runs_in_24_hour_batches_and_the_watermark_resumes_after_restart() {
    let aw = aw_net();
    let (s, runner) = aw_rig(aw_settings(3), &aw);
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    assert!(hourly(&aw)
        .iter()
        .all(|b| b["timeperiods"].as_array().unwrap().len() <= 24));
    assert_eq!(state(&s)["watermark"], back(48));
    aw.net.log.lock().unwrap().clear();
    // A fresh collector instance (restart) continues from the stored watermark.
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    assert_eq!(state(&s)["watermark"], back(24));
    let first = hourly(&aw)[0]["timeperiods"][0]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(first.starts_with("2026-11-13T12:00"), "{first}");
}

fn aw_all() -> Value {
    json!({"enabled": true, "hyprland_listener": false, "backfill_on_first_enable": "all"})
}
fn ts(day: i64, h: i64) -> String {
    Utc::from_civil(2026, 11, day, h, 0, 0, 0)
        .unwrap()
        .timestamp()
}

#[tokio::test]
async fn aw_all_starts_at_the_earliest_bucket_created_paces_24h_and_resumes() {
    let aw = aw_net_created(
        Some("2026-11-10T08:45:12+00:00"),
        Some("2026-11-12T00:00:00+00:00"),
    );
    let (s, runner) = aw_rig(aw_all(), &aw);
    // Before the first poll the bounded fallback is stored and the one-shot request is consumed.
    assert_eq!(state(&s)["resolve_all"], true);
    assert_eq!(
        runner.get_settings("activitywatch").unwrap()["backfill_on_first_enable"],
        "none"
    );
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    let st = state(&s);
    assert!(st.get("resolve_all").is_none());
    assert_eq!(
        st["collect_since"],
        ts(10, 8),
        "hour of the earliest created"
    );
    assert_eq!(st["watermark"], ts(11, 8), "24 hours per poll");
    let first = hourly(&aw)[0]["timeperiods"][0]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(first.starts_with("2026-11-10T08:00"), "{first}");
    assert!(hourly(&aw)
        .iter()
        .all(|b| b["timeperiods"].as_array().unwrap().len() <= 26));
    // A fresh collector instance resumes from the stored cursor, not from `created`.
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    assert_eq!(state(&s)["watermark"], ts(12, 8));
    assert_eq!(state(&s)["collect_since"], ts(10, 8));
}

#[tokio::test]
async fn aw_all_without_created_falls_back_to_365_days() {
    let aw = aw_net();
    let (s, runner) = aw_rig(aw_all(), &aw);
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    let st = state(&s);
    assert!(st.get("resolve_all").is_none());
    let start = hour(12).checked_add_seconds(-365 * 86_400).unwrap();
    assert_eq!(st["collect_since"], start.timestamp());
    assert_eq!(
        st["watermark"],
        start.checked_add_seconds(24 * 3600).unwrap().timestamp()
    );
}

#[tokio::test]
async fn aw_all_backfill_is_idempotent() {
    let aw = aw_net_created(Some("2026-11-14T10:00:00+00:00"), None);
    let (s, runner) = aw_rig(aw_all(), &aw);
    let mut ctx = aw_ctx(&s, &runner, &aw);
    run_round(&ActivityWatch::new(), &ctx).await.unwrap();
    // Re-running the same hours (cursor reset) must not double anything.
    let n = rows(&s, "SELECT COUNT(*) FROM usage_hours");
    s.db.transaction(|c| {
        c.put_setting_json(
            STATE_KEY,
            &json!({"watermark": ts(14, 10), "collect_since": ts(14, 10)}),
        )
    })
    .unwrap();
    ctx.settings = runner.settings("activitywatch").unwrap();
    run_round(&ActivityWatch::new(), &ctx).await.unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM usage_hours"), n);
}

#[tokio::test]
async fn aw_failed_round_does_not_advance_the_watermark() {
    let aw = aw_net();
    let (s, runner) = aw_rig(aw_settings(2), &aw);
    let before = state(&s);
    *aw.fail.lock().unwrap() = true;
    let err = run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap_err();
    assert!(matches!(err, PollError::Source(_)), "{err:?}");
    assert_eq!(state(&s), before);
}

#[tokio::test]
async fn aw_pause_then_resume_never_backfills_the_paused_hours() {
    let aw = aw_net();
    let (s, runner) = aw_rig(aw_settings(1), &aw);
    s.ingest.pause(None).unwrap();
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    assert!(
        aw.net.log.lock().unwrap().is_empty(),
        "a paused round sends nothing"
    );
    s.set_time(at().checked_add_seconds(2 * 3600).unwrap());
    s.ingest.resume().unwrap();
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    let periods: Vec<String> = hourly(&aw)
        .iter()
        .flat_map(|b| b["timeperiods"].as_array().unwrap().clone())
        .map(|p| p.as_str().unwrap().split('/').next().unwrap().to_owned())
        .collect();
    for h in ["12", "13", "14"] {
        assert!(
            !periods
                .iter()
                .any(|p| p.starts_with(&format!("2026-11-15T{h}:"))),
            "{h}: {periods:?}"
        );
    }
    // An explicit new backfill does not bypass the permanent pause exclusion either.
    runner
        .set_settings("activitywatch", &aw_settings(2))
        .unwrap();
    aw.net.log.lock().unwrap().clear();
    run_round(&ActivityWatch::new(), &aw_ctx(&s, &runner, &aw))
        .await
        .unwrap();
    assert!(hourly(&aw)
        .iter()
        .flat_map(|b| b["timeperiods"].as_array().unwrap().clone())
        .all(|p| !p.as_str().unwrap().contains("2026-11-15T12:")));
}

// ---- LF / LB round timeouts --------------------------------------------------------------

struct Stall;
impl Transport for Stall {
    fn send(&self, _: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(std::future::pending())
    }
}

async fn timed_out_status(name: &str, settings: Value, after: u64) -> (Value, Storage) {
    let s = storage(DEVICE);
    let runner = SourceRunner::new(
        s.db.clone(),
        s.ingest.clone(),
        s.clock.clone(),
        Arc::new(Stall),
        real_sleeper(),
        default_sources(),
    );
    runner.set_settings(name, &settings).unwrap();
    runner.start().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(after)).await;
    let status = runner.status_value().unwrap()[name].clone();
    runner.stop().await.unwrap();
    (status, s)
}

#[tokio::test(start_paused = true)]
async fn lastfm_round_timeout_publishes_a_fixed_error_and_writes_nothing() {
    let settings = json!({"enabled": true, "username": "fixture-user", "api_key": KEY_FOR_TESTS,
                          "backfill_on_first_enable": "none", "backfill_days": 0});
    let (status, s) = timed_out_status("lastfm", settings, 31).await;
    assert_eq!(status["state"], "error", "{status}");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM events"), 0);
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM now_state"), 0);
}

#[tokio::test(start_paused = true)]
async fn listenbrainz_round_timeout_is_the_unreachable_code_after_25_seconds() {
    let settings = json!({"enabled": true, "username": "fixture-user",
        "user_agent": "kapi/1.0 (fixture@example.invalid)", "backfill_on_first_enable": "none", "backfill_days": 0});
    let (early, _) = timed_out_status("listenbrainz", settings.clone(), 20).await;
    assert_ne!(early["reason"], "listenbrainz_unavailable", "{early}");
    let (status, s) = timed_out_status("listenbrainz", settings, 26).await;
    assert_eq!(status["reason"], "listenbrainz_unavailable", "{status}");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM events"), 0);
}

const KEY_FOR_TESTS: &str = "0123456789abcdef0123456789abcdef";
