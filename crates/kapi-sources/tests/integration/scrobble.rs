//! S.3: the push-only `scrobble` music source — its settings, the single-music-source rule,
//! the ownership/purge behaviour and the "no outbound request" property. Synthetic only.
use crate::support;

use kapi_sources::{default_sources, RunnerError, SourceRunner, State, Transport};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const AGENT: &str = "kapi/1.0 (fixture@example.invalid)";

fn runner(store: &Storage, transport: Arc<dyn Transport>) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(2)))),
        default_sources(),
    )
}

fn music_error(attempt: Result<serde_json::Value, RunnerError>) -> bool {
    matches!(attempt, Err(RunnerError::Value(m)) if m == "Aynı anda yalnız bir müzik kaynağı etkin olabilir")
}

#[tokio::test(flavor = "current_thread")]
async fn scrobble_is_listed_off_by_default_with_public_settings_only() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    assert!(runner.available().contains(&"scrobble".to_owned()));
    assert_eq!(
        runner.get_settings("scrobble").unwrap(),
        json!({"enabled": false, "username": "kapi"})
    );
    let saved = runner
        .set_settings("scrobble", &json!({"enabled": true, "username": " ev "}))
        .unwrap();
    assert_eq!(saved, json!({"enabled": true, "username": "ev"}));
    // bad names and unknown keys change nothing
    for bad in [
        json!({"username": ""}),
        json!({"username": "a/b"}),
        json!({"username": ".."}),
        json!({"username": "a\nb"}),
        json!({"username": "x".repeat(65)}),
        json!({"enabled": "yes"}),
        json!({"token": "nope"}),
    ] {
        assert!(runner.set_settings("scrobble", &bad).is_err(), "{bad}");
    }
    assert_eq!(
        runner.get_settings("scrobble").unwrap(),
        json!({"enabled": true, "username": "ev"})
    );
}

#[tokio::test(flavor = "current_thread")]
async fn only_one_music_source_may_be_enabled_including_the_intake() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner
        .set_settings("scrobble", &json!({"enabled": true}))
        .unwrap();
    // the polling sources cannot be switched on next to it ...
    assert!(music_error(runner.set_settings(
        "listenbrainz",
        &json!({"enabled": true, "username": "u", "user_agent": AGENT}),
    )));
    assert!(music_error(runner.set_settings(
        "lastfm",
        &json!({"enabled": true, "username": "fixture-user",
            "api_key": "abcdef0123456789abcdef0123456789"}),
    )));
    // ... and the intake cannot be switched on next to them
    runner
        .set_settings("scrobble", &json!({"enabled": false}))
        .unwrap();
    runner
        .set_settings(
            "listenbrainz",
            &json!({"enabled": true, "username": "u", "user_agent": AGENT}),
        )
        .unwrap();
    assert!(music_error(
        runner.set_settings("scrobble", &json!({"enabled": true}))
    ));
    runner
        .set_settings("listenbrainz", &json!({"enabled": false}))
        .unwrap();
    runner
        .set_settings("scrobble", &json!({"enabled": true}))
        .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn the_intake_never_makes_a_request_and_reports_ok() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = runner(&store, forbidden.clone());
    runner
        .set_settings("scrobble", &json!({"enabled": true}))
        .unwrap();
    runner.start().await.unwrap();
    for _ in 0..200 {
        if runner.status().unwrap()["scrobble"].state == State::Ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(runner.status().unwrap()["scrobble"].state, State::Ok);
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
    // the intake can be handed to another device like any other collector: it then stops
    runner.release("scrobble", "server").await.unwrap();
    let status = runner.status().unwrap();
    assert_eq!(status["scrobble"].state, State::Off);
    assert_eq!(
        status["scrobble"].reason.as_deref(),
        Some("collected_elsewhere")
    );
    runner.stop().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn purge_removes_only_scrobble_events_and_the_now_slot() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner
        .set_settings("scrobble", &json!({"enabled": true}))
        .unwrap();
    let event = |n: u32, source: &str| {
        kapi_model::Event::from_value(&json!({
            "kind": "instant", "type": "listen", "source": source, "device_id": DEVICE,
            "dedup_key": format!("{source}:{n}"), "title": "T", "subtitle": "A",
            "started_at": "2026-11-15T12:00:00Z", "meta": {"artist": "A", "album": null},
        }))
        .unwrap()
    };
    store
        .ingest
        .submit_events(&[
            event(1, "scrobble"),
            event(2, "scrobble"),
            event(3, "lastfm"),
        ])
        .unwrap();
    store
        .ingest
        .set_now(
            "listening",
            "scrobble",
            Some(&json!({"title": "T", "artist": "A", "since": "2026-11-15T12:00:00+00:00"})),
        )
        .unwrap();
    assert_eq!(runner.purge("scrobble").unwrap(), 2);
    let remaining: i64 = store
        .db
        .read(|c| {
            Ok(c.one("SELECT COUNT(*) FROM events", [], |r| r.get(0))?
                .unwrap())
        })
        .unwrap();
    assert_eq!(remaining, 1);
    let now: i64 = store
        .db
        .read(|c| {
            Ok(c.one("SELECT COUNT(*) FROM now_state", [], |r| r.get(0))?
                .unwrap())
        })
        .unwrap();
    assert_eq!(now, 0);
}
