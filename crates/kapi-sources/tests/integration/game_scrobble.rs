//! Push-only `game_scrobble` source: settings validation, independence from `MUSIC_SOURCES`
//! and Steam, ownership handoff, zero outbound traffic, and purge isolation. Synthetic only.
use crate::support;

use kapi_sources::{default_sources, SourceRunner, State, Transport};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const STEAM_KEY: &str = "abcdef0123456789abcdef0123456789";
const STEAM_ID: &str = "76561198000000001";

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

#[tokio::test(flavor = "current_thread")]
async fn game_scrobble_is_listed_off_by_default_and_validates_now_ttl() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    assert!(runner.available().contains(&"game_scrobble".to_owned()));
    assert_eq!(
        runner.get_settings("game_scrobble").unwrap(),
        json!({"enabled": false, "now_ttl_seconds": 7200})
    );
    let saved = runner
        .set_settings(
            "game_scrobble",
            &json!({"enabled": true, "now_ttl_seconds": 3600}),
        )
        .unwrap();
    assert_eq!(saved, json!({"enabled": true, "now_ttl_seconds": 3600}));
    for ok_ttl in [60, 43_200] {
        let saved = runner
            .set_settings("game_scrobble", &json!({"now_ttl_seconds": ok_ttl}))
            .unwrap();
        assert_eq!(saved["now_ttl_seconds"], ok_ttl);
    }
    for bad in [
        json!({"now_ttl_seconds": 59}),
        json!({"now_ttl_seconds": 43_201}),
        json!({"now_ttl_seconds": "3600"}),
        json!({"enabled": "yes"}),
        json!({"username": "nope"}),
        json!({"token": "nope"}),
    ] {
        assert!(runner.set_settings("game_scrobble", &bad).is_err(), "{bad}");
    }
    assert_eq!(
        runner.get_settings("game_scrobble").unwrap(),
        json!({"enabled": true, "now_ttl_seconds": 43_200})
    );
}

#[tokio::test(flavor = "current_thread")]
async fn game_scrobble_coexists_with_steam_and_music_sources() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner
        .set_settings("scrobble", &json!({"enabled": true}))
        .unwrap();
    runner
        .set_settings(
            "steam",
            &json!({"enabled": true, "api_key": STEAM_KEY, "steamid64": STEAM_ID}),
        )
        .unwrap();
    runner
        .set_settings("game_scrobble", &json!({"enabled": true}))
        .unwrap();
    assert!(runner.settings("scrobble").unwrap().enabled());
    assert!(runner.settings("steam").unwrap().enabled());
    assert!(runner.settings("game_scrobble").unwrap().enabled());
}

#[tokio::test(flavor = "current_thread")]
async fn game_scrobble_never_makes_outbound_requests_and_supports_handoff() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = runner(&store, forbidden.clone());
    runner
        .set_settings("game_scrobble", &json!({"enabled": true}))
        .unwrap();
    runner.start().await.unwrap();
    for _ in 0..200 {
        if runner.status().unwrap()["game_scrobble"].state == State::Ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(runner.status().unwrap()["game_scrobble"].state, State::Ok);
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
    runner.release("game_scrobble", "server").await.unwrap();
    let status = runner.status().unwrap();
    assert_eq!(status["game_scrobble"].state, State::Off);
    assert_eq!(
        status["game_scrobble"].reason.as_deref(),
        Some("collected_elsewhere")
    );
    runner.stop().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn purge_removes_only_game_scrobble_events_and_now_slot() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner
        .set_settings("game_scrobble", &json!({"enabled": true}))
        .unwrap();
    let event = |n: u32, source: &str| {
        kapi_model::Event::from_value(&json!({
            "kind": "span", "type": "game", "source": source, "device_id": DEVICE,
            "dedup_key": format!("{source}:{n}"), "title": "Hades",
            "started_at": "2026-11-15T12:00:00Z", "duration_s": 600,
            "meta": {"game": "Hades", "estimated": false, "timing": "exact"},
        }))
        .unwrap()
    };
    store
        .ingest
        .submit_events(&[
            event(1, "game_scrobble"),
            event(2, "game_scrobble"),
            event(3, "steam"),
        ])
        .unwrap();
    store
        .ingest
        .set_now(
            "game",
            "game_scrobble",
            Some(&json!({"name": "Hades", "since": "2026-11-15T12:00:00+00:00", "platform": "Lutris"})),
        )
        .unwrap();
    assert_eq!(runner.purge("game_scrobble").unwrap(), 2);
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
