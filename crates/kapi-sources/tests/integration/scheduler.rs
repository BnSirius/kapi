//! Integration tests for the adaptive poll scheduler and operational health tracking.
use crate::support::{storage, DEVICE};
use kapi_model::Utc;
use kapi_sources::http::BoxFuture;
use kapi_sources::scheduler::{
    classify_poll_error, is_permanent_auth_reason, parse_retry_after_seconds, RoundOutcome,
    SchedulerConfig, SchedulerState, SourceHealthSnapshot, DEFAULT_MAX_IDLE_SECONDS,
    MAX_BACKOFF_SECONDS,
};
use kapi_sources::source::Sleeper;
use kapi_sources::{
    PollError, PollResult, RunnerResult, Settings, Source, SourceContext, SourceError, SourceRunner,
};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

fn utc(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64) -> Utc {
    Utc::from_civil(year, month, day, hour, min, sec, 0).unwrap()
}

#[test]
fn adaptive_idle_backoff_and_reset_on_activity_or_trigger() {
    let t0 = utc(2026, 12, 1, 10, 0, 0);
    let mut sched = SchedulerState::with_config(
        "listenbrainz",
        SchedulerConfig::new(10).with_max_idle_seconds(DEFAULT_MAX_IDLE_SECONDS),
        t0,
    );
    sched.set_enabled(true);

    // New events keep the base interval.
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 2,
                active: false,
            },
            t0,
        ),
        Some(10)
    );
    assert_eq!(sched.idle_rounds(), 0);

    // Active playback keeps the base interval even with zero new events.
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: true,
            },
            t0,
        ),
        Some(10)
    );
    assert_eq!(sched.idle_rounds(), 0);

    // Rounds 1 and 2 idle: still 1x base.
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: false,
            },
            t0,
        ),
        Some(10)
    );
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: false,
            },
            t0,
        ),
        Some(10)
    );
    // Round 3 idle: steps up to 2x (20s).
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: false,
            },
            t0,
        ),
        Some(20)
    );
    // Rounds 4 and 5 idle: stay at 2x (20s).
    for _ in 0..2 {
        assert_eq!(
            sched.record_outcome(
                RoundOutcome::Success {
                    new_events: 0,
                    active: false,
                },
                t0,
            ),
            Some(20)
        );
    }
    // Round 6 idle: steps up to 4x (40s).
    assert_eq!(
        sched.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: false,
            },
            t0,
        ),
        Some(40)
    );

    // Manual trigger resets immediately to 0 delay and clears idle rounds.
    sched.trigger(t0);
    assert_eq!(sched.idle_rounds(), 0);
    assert_eq!(sched.next_delay(t0), Some(0));

    // Step back up and verify cap at max_idle_seconds.
    let mut capped = SchedulerState::with_config(
        "hardcover",
        SchedulerConfig::new(300).with_max_idle_seconds(900),
        t0,
    );
    capped.set_enabled(true);
    for _ in 0..6 {
        capped.record_outcome(
            RoundOutcome::Success {
                new_events: 0,
                active: false,
            },
            t0,
        );
    }
    // 300 * 4 = 1200, capped at 900.
    assert_eq!(capped.next_delay(t0), Some(900));

    // New event resets idle backoff back to base.
    assert_eq!(
        capped.record_outcome(
            RoundOutcome::Success {
                new_events: 1,
                active: false,
            },
            t0,
        ),
        Some(300)
    );
}

#[test]
fn exponential_error_backoff_jitter_cap_and_retry_after() {
    let t0 = utc(2026, 12, 1, 12, 0, 0);
    let mut sched = SchedulerState::new("lastfm", 10, t0);
    sched.set_enabled(true);

    // Failure 1: base * 2 = 20s ±10% => [18, 22].
    let d1 = sched
        .record_outcome(
            RoundOutcome::Failure {
                reason: "lastfm_unavailable".into(),
                retry_after_s: None,
                auth_error: false,
            },
            t0,
        )
        .unwrap();
    assert!((18..=22).contains(&d1), "unexpected d1={d1}");
    assert_eq!(sched.consecutive_failures(), 1);
    assert_eq!(sched.snapshot(t0).state, "degraded");

    // Deterministic: identical state sequence produces the exact same delay.
    let mut repeat = SchedulerState::new("lastfm", 10, t0);
    repeat.set_enabled(true);
    let d1_repeat = repeat
        .record_outcome(
            RoundOutcome::Failure {
                reason: "lastfm_unavailable".into(),
                retry_after_s: None,
                auth_error: false,
            },
            t0,
        )
        .unwrap();
    assert_eq!(d1, d1_repeat);

    // Retry-After larger than backoff must always be honored.
    let parsed = parse_retry_after_seconds(Some("120"));
    assert_eq!(parsed, Some(120));
    let d2 = sched
        .record_outcome(
            RoundOutcome::Failure {
                reason: "lastfm_rate_limited".into(),
                retry_after_s: parsed,
                auth_error: false,
            },
            t0,
        )
        .unwrap();
    assert!(d2 >= 120, "Retry-After=120 must be respected, got {d2}");

    // Many consecutive failures cap at MAX_BACKOFF_SECONDS (3600s).
    let mut last = 0;
    for _ in 0..12 {
        last = sched
            .record_outcome(
                RoundOutcome::Failure {
                    reason: "http_503".into(),
                    retry_after_s: None,
                    auth_error: false,
                },
                t0,
            )
            .unwrap();
    }
    assert!(
        (3240..=MAX_BACKOFF_SECONDS).contains(&last),
        "capped backoff with ±10% jitter should be in [3240, 3600], got {last}"
    );

    // Success resets consecutive failures and returns state to healthy.
    sched.record_outcome(
        RoundOutcome::Success {
            new_events: 0,
            active: false,
        },
        t0,
    );
    let snap = sched.snapshot(t0);
    assert_eq!(snap.state, "healthy");
    assert_eq!(snap.consecutive_failures, 0);
    assert!(snap.last_reason.is_none());
}

#[test]
fn permanent_auth_error_halts_until_settings_change_or_trigger() {
    for reason in [
        "401",
        "403",
        "auth_invalid",
        "api_key_invalid",
        "hardcover_invalid_token",
        "retroachievements_access_denied",
        "lastfm_key_missing",
    ] {
        assert!(
            is_permanent_auth_reason(reason),
            "expected auth error: {reason}"
        );
    }
    for reason in ["listenbrainz_rate_limited", "http_503", "network_timeout"] {
        assert!(
            !is_permanent_auth_reason(reason),
            "not auth error: {reason}"
        );
    }

    let t0 = utc(2026, 12, 1, 12, 0, 0);
    let mut sched = SchedulerState::new("trakt", 15, t0);
    sched.set_enabled(true);

    let outcome = classify_poll_error(
        "trakt_error",
        &PollError::Source(SourceError::new("auth_invalid")),
    );
    let next = sched.record_outcome(outcome, t0);
    assert_eq!(next, None);
    assert!(sched.is_auth_halted());
    assert!(!sched.can_poll(t0));
    assert_eq!(sched.next_delay(t0), None);

    let snap = sched.snapshot(t0);
    assert_eq!(snap.state, "auth_halted");
    assert!(snap.auth_halted);
    assert_eq!(snap.next_poll_in_s, None);
    assert_eq!(snap.last_reason.as_deref(), Some("auth_invalid"));

    // Settings change unlocks auth_halted and schedules immediate retry.
    sched.on_settings_changed(t0);
    assert!(!sched.is_auth_halted());
    assert!(sched.can_poll(t0));
    assert_eq!(sched.next_delay(t0), Some(0));
    assert_eq!(sched.snapshot(t0).state, "healthy");

    // Re-halt and verify manual trigger also unlocks.
    sched.record_outcome(
        RoundOutcome::Failure {
            reason: "api_key_invalid".into(),
            retry_after_s: None,
            auth_error: true,
        },
        t0,
    );
    assert!(sched.is_auth_halted());
    sched.trigger(t0);
    assert!(!sched.is_auth_halted());
    assert!(sched.can_poll(t0));
    assert_eq!(sched.next_delay(t0), Some(0));
}

#[test]
fn source_error_retry_after_flows_through_classify_to_scheduler() {
    let t0 = utc(2026, 12, 1, 14, 0, 0);
    let mut sched = SchedulerState::new("listenbrainz", 10, t0);
    sched.set_enabled(true);

    let err = SourceError::degraded("http_429").with_retry_after(120);
    assert_eq!(err.retry_after_s(), Some(120));
    let outcome = classify_poll_error("fallback", &PollError::Source(err));
    assert_eq!(
        outcome,
        RoundOutcome::Failure {
            reason: "http_429".into(),
            retry_after_s: Some(120),
            auth_error: false,
        }
    );

    let delay = sched.record_outcome(outcome, t0).unwrap();
    assert!(delay >= 120, "expected Retry-After >= 120, got {delay}");
    assert_eq!(sched.next_delay(t0), Some(delay));
}

#[test]
fn retry_after_is_clamped_in_parser_and_scheduler_state() {
    assert_eq!(parse_retry_after_seconds(Some("0")), None);
    assert_eq!(parse_retry_after_seconds(Some("-10")), None);
    assert_eq!(parse_retry_after_seconds(Some("1")), Some(1));
    assert_eq!(
        parse_retry_after_seconds(Some("99999999")),
        Some(MAX_BACKOFF_SECONDS)
    );

    let t0 = utc(2026, 12, 1, 14, 0, 0);
    let mut sched = SchedulerState::new("trakt", 30, t0);
    sched.set_enabled(true);

    // Even if a caller passes an unclamped Retry-After directly, SchedulerState caps it.
    let outcome = classify_poll_error(
        "fallback",
        &PollError::Source(SourceError::degraded("http_429").with_retry_after(999_999)),
    );
    let delay = sched.record_outcome(outcome, t0).unwrap();
    assert_eq!(delay, MAX_BACKOFF_SECONDS);
    assert_eq!(sched.next_delay(t0), Some(MAX_BACKOFF_SECONDS));

    // Also clamped when daily budget is exhausted (never exceeds max(until_midnight, MAX_BACKOFF_SECONDS)).
    let near_midnight = utc(2026, 12, 1, 23, 55, 0); // 300s to midnight
    let mut budgeted = SchedulerState::with_config(
        "steam",
        SchedulerConfig::new(10).with_daily_budget(Some(1)),
        near_midnight,
    );
    budgeted.set_enabled(true);
    let delay = budgeted
        .record_outcome(
            RoundOutcome::Failure {
                reason: "http_429".into(),
                retry_after_s: Some(864_000),
                auth_error: false,
            },
            near_midnight,
        )
        .unwrap();
    assert_eq!(delay, MAX_BACKOFF_SECONDS);
}

#[test]
fn daily_budget_exhaustion_and_utc_midnight_rollover() {
    let t0 = utc(2026, 12, 1, 23, 50, 0); // 600s before UTC midnight
    let mut sched = SchedulerState::with_config(
        "steam",
        SchedulerConfig::new(10).with_daily_budget(Some(2)),
        t0,
    );
    sched.set_enabled(true);

    sched.record_outcome(
        RoundOutcome::Success {
            new_events: 3,
            active: false,
        },
        t0,
    );
    assert!(sched.can_poll(t0));
    assert_eq!(sched.requests_today(), 1);
    assert_eq!(sched.events_today(), 3);

    // Second request hits the budget limit (2/2).
    let delay = sched.record_outcome(
        RoundOutcome::Success {
            new_events: 4,
            active: false,
        },
        t0,
    );
    assert_eq!(delay, Some(600));
    assert!(!sched.can_poll(t0));
    let snap = sched.snapshot(t0);
    assert_eq!(snap.state, "budget_exhausted");
    assert_eq!(snap.requests_today, 2);
    assert_eq!(snap.events_today, 7);
    assert_eq!(snap.next_poll_in_s, Some(600));

    // Next UTC day resets both counters and re-enables polling.
    let next_day = utc(2026, 12, 2, 0, 0, 1);
    assert!(sched.can_poll(next_day));
    let snap_next = sched.snapshot(next_day);
    assert_eq!(snap_next.state, "healthy");
    assert_eq!(snap_next.requests_today, 0);
    assert_eq!(snap_next.events_today, 0);
}

struct FakeSource {
    mode: Arc<Mutex<FakeMode>>,
    calls: Arc<AtomicUsize>,
    polled: Arc<Notify>,
}

#[derive(Clone)]
enum FakeMode {
    Ok,
    AuthError,
    SecretOther(String),
}

impl Source for FakeSource {
    fn name(&self) -> &'static str {
        "fake_sched"
    }
    fn failure_reason(&self) -> &'static str {
        "fake_source_error"
    }
    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        Ok(Settings {
            values,
            secrets: Default::default(),
        })
    }
    fn poll<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mode = self.mode.lock().unwrap().clone();
            self.polled.notify_waiters();
            match mode {
                FakeMode::Ok => Ok(()),
                FakeMode::AuthError => Err(PollError::Source(SourceError::new("api_key_invalid"))),
                FakeMode::SecretOther(secret) => Err(PollError::Other(secret)),
            }
        })
    }
}

#[test]
fn runner_health_snapshots_halt_on_auth_error_and_redact_secrets() {
    let secret = "sk-live-do-not-leak-987654321";
    let store = storage(DEVICE);
    let mode = Arc::new(Mutex::new(FakeMode::SecretOther(secret.to_owned())));
    let calls = Arc::new(AtomicUsize::new(0));
    let polled = Arc::new(Notify::new());
    let source = Arc::new(FakeSource {
        mode: mode.clone(),
        calls: calls.clone(),
        polled: polled.clone(),
    });
    let sleep_gate = Arc::new(Notify::new());
    let gate_clone = sleep_gate.clone();
    let sleep: Sleeper = Arc::new(move |_| {
        let notify = gate_clone.clone();
        Box::pin(async move { notify.notified().await })
    });
    let runner = SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        Arc::new(crate::support::Forbidden::default()),
        sleep,
        vec![source],
    );

    // Before enabling: snapshot reports disabled.
    let initial = runner.health_snapshots();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].source, "fake_sched");
    assert_eq!(initial[0].state, "disabled");

    runner
        .set_settings("fake_sched", &json!({"enabled": true, "poll_seconds": 10}))
        .unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        runner.start().await.unwrap();
        // Round 1: PollError::Other carrying a secret string.
        tokio::time::timeout(std::time::Duration::from_secs(5), polled.notified())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let snaps = runner.health_snapshots();
        let snap: &SourceHealthSnapshot = &snaps[0];
        let json_val = serde_json::to_value(snap).unwrap();
        assert_eq!(json_val["source"], "fake_sched");
        assert_eq!(json_val["state"], "degraded");
        assert_eq!(json_val["last_reason"], "fake_source_error");
        assert_eq!(json_val["consecutive_failures"], 1);
        assert_eq!(json_val["requests_today"], 1);
        assert_eq!(json_val["events_today"], 0);
        assert_eq!(json_val["auth_halted"], false);
        assert!(
            !json_val.to_string().contains(secret),
            "secret leaked in health snapshot"
        );

        // Round 2: permanent auth error halts the loop.
        *mode.lock().unwrap() = FakeMode::AuthError;
        sleep_gate.notify_waiters();
        tokio::time::timeout(std::time::Duration::from_secs(5), polled.notified())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let halted = runner.health_snapshots()[0].clone();
        assert_eq!(halted.state, "auth_halted");
        assert!(halted.auth_halted);
        assert_eq!(halted.next_poll_in_s, None);
        assert_eq!(halted.last_reason.as_deref(), Some("api_key_invalid"));
        let calls_after_halt = calls.load(Ordering::SeqCst);

        // Waking the sleeper without settings change or trigger must NOT issue another call.
        sleep_gate.notify_waiters();
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::SeqCst), calls_after_halt);

        // Settings update unlocks auth_halted and reloads cleanly.
        *mode.lock().unwrap() = FakeMode::Ok;
        runner
            .set_settings("fake_sched", &json!({"enabled": true, "poll_seconds": 10}))
            .unwrap();
        runner.reload("fake_sched").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), polled.notified())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let recovered = runner.health_snapshots()[0].clone();
        assert_eq!(recovered.state, "healthy");
        assert!(!recovered.auth_halted);
        assert_eq!(recovered.consecutive_failures, 0);
        assert!(recovered.last_success.is_some());
        assert!(recovered.last_reason.is_none());

        runner.stop().await.unwrap();
    });
}
