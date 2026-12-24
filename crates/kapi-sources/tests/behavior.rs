//! R5a davranış testleri: çalıştırıcı yaşam döngüsü,
//! sahiplik kapısı (sahibi başka cihazsa sıfır istek), Hyprland sahte soketi, Super
//! Productivity loopback zorunluluğu ve ayar/sır sözleşmeleri. Hepsi sahte aktarımla
//! çalışır; gerçek ağ, kasa, anahtarlık veya servis yoktur.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
mod support;

use kapi_sources::activitywatch::ActivityWatch;
use kapi_sources::runner::run_round;
use kapi_sources::source::{Sleeper, SourceStatus};
use kapi_sources::{
    default_sources, DesktopNames, PollError, RunnerError, Source, SourceContext, SourceRunner,
    State, Transport,
};
use kapi_store::queries::ViewPolicy;
use kapi_store::summaries::{summary, SummaryQuery};
use kapi_store::views::{View, ViewStore};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const KEY: &str = "abcdef0123456789abcdef0123456789";

fn golden(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../spec/golden/r5")
        .join(format!("{name}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn fast_sleep() -> Sleeper {
    Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(2))))
}

fn lastfm_settings() -> Value {
    json!({"enabled": true, "username": "fixture-user", "api_key": KEY, "backfill_on_first_enable": "days", "backfill_days": 1})
}

fn runner(store: &Storage, transport: Arc<dyn Transport>) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        fast_sleep(),
        default_sources(),
    )
}

fn context(
    store: &Storage,
    runner: &SourceRunner,
    name: &str,
    transport: Arc<dyn Transport>,
) -> SourceContext {
    SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings: runner.settings(name).unwrap(),
        clock: store.clock.clone(),
        transport,
        publish: Arc::new(|_| {}),
        active: Arc::new(AtomicBool::new(true)),
        sleep: fast_sleep(),
    }
}

async fn eventually(mut check: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("condition not reached");
}

fn count(store: &Storage, sql: &str) -> i64 {
    store
        .db
        .read(|c| Ok(c.one(sql, [], |r| r.get(0))?.unwrap()))
        .unwrap()
}

// ---- ownership gate --------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn foreign_owner_sends_zero_requests_everywhere() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = runner(&store, forbidden.clone());
    runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    runner.release("lastfm", "server").await.unwrap();

    // 1. start never schedules the source
    runner.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);

    // 2. the panel status says why
    let status = runner.status().unwrap();
    assert_eq!(status["lastfm"].state, State::Off);
    assert_eq!(
        status["lastfm"].reason.as_deref(),
        Some("collected_elsewhere")
    );

    // 3. settings and connection tests are refused (OwnershipConflict)
    assert!(matches!(
        runner.set_settings("lastfm", &json!({"enabled": true})),
        Err(RunnerError::Conflict(_))
    ));
    assert!(matches!(
        runner
            .test_connection("lastfm", &json!({"username": "someone"}))
            .await,
        Err(RunnerError::Conflict(_))
    ));

    // 4. even a forced round only publishes the reason
    let published: Arc<Mutex<Vec<SourceStatus>>> = Arc::default();
    let sink = published.clone();
    let mut ctx = context(&store, &runner, "lastfm", forbidden.clone());
    ctx.publish = Arc::new(move |s| sink.lock().unwrap().push(s));
    let source = runner.source("lastfm").unwrap().clone();
    run_round(source.as_ref(), &ctx).await.unwrap();
    {
        let got = published.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].state, got[0].reason.as_deref()),
            (State::Off, Some("collected_elsewhere"))
        );
    }
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
    runner.stop().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_is_always_local_but_other_sources_follow_the_owner() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner.release("listenbrainz", "server").await.unwrap();
    let status = runner.status().unwrap();
    assert_eq!(
        status["listenbrainz"].reason.as_deref(),
        Some("collected_elsewhere")
    );
    assert_ne!(
        status["activitywatch"].reason.as_deref(),
        Some("collected_elsewhere")
    );
    // watcher keys of the off status are present for the panel
    assert_eq!(status["activitywatch"].watchers.len(), 3);
}

// ---- lifecycle -------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn enabled_source_polls_then_disable_stops_requests_and_clears_now() {
    let store = storage(DEVICE);
    let case = golden("r5-lastfm-scrobble-dedup-now");
    let script = Script::new(&case["girdi"]["rotalar"]);
    let runner = runner(&store, script.clone());
    runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    runner.start().await.unwrap();
    runner.start().await.unwrap(); // idempotent
    eventually(|| runner.status().unwrap()["lastfm"].state == State::Ok).await;
    assert!(
        count(&store, "SELECT COUNT(*) FROM events") >= 1,
        "the scrobble history was ingested"
    );

    runner
        .set_settings("lastfm", &json!({"enabled": false}))
        .unwrap();
    runner.reload("lastfm").await.unwrap();
    assert_eq!(count(&store, "SELECT COUNT(*) FROM now_state"), 0);
    let before = script.len();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        script.len(),
        before,
        "a disabled source must not send requests"
    );
    assert_eq!(runner.status().unwrap()["lastfm"].state, State::Off);
    runner.stop().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn only_one_music_source_may_be_enabled() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    let agent = "kapi/1.0 (fixture@example.invalid)";
    let attempt = runner.set_settings(
        "listenbrainz",
        &json!({"enabled": true, "username": "u", "user_agent": agent}),
    );
    assert!(
        matches!(attempt, Err(RunnerError::Value(m)) if m == "Aynı anda yalnız bir müzik kaynağı etkin olabilir")
    );
    runner
        .set_settings("lastfm", &json!({"enabled": false}))
        .unwrap();
    runner
        .set_settings(
            "listenbrainz",
            &json!({"enabled": true, "username": "u", "user_agent": agent}),
        )
        .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn secrets_are_write_only_encrypted_and_settings_atomic() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    let public = runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    assert_eq!(public["api_key_set"], true);
    assert!(public.get("api_key").is_none());
    let stored = store
        .db
        .read(|c| c.setting_json("source:lastfm"))
        .unwrap()
        .unwrap();
    assert!(!stored.to_string().contains(KEY));
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM secrets WHERE name = 'source:lastfm:api_key'"
        ),
        1
    );
    // ciphertext never contains the plaintext key
    let blob: Vec<u8> = store
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT ciphertext FROM secrets WHERE name = 'source:lastfm:api_key'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert!(!blob.windows(KEY.len()).any(|w| w == KEY.as_bytes()));

    // rejected input mutates nothing (settings row, secret, ownership checkpoint)
    for bad in [
        json!({"username": "x"}),
        json!({"username": "bad name"}),
        json!({"api_key": "short"}),
        json!({"poll_seconds": 14}),
        json!({"unknown": 1}),
        json!({"enabled": "yes"}),
    ] {
        let before = runner.get_settings("lastfm").unwrap();
        assert!(runner.set_settings("lastfm", &bad).is_err(), "{bad}");
        assert_eq!(runner.get_settings("lastfm").unwrap(), before, "{bad}");
    }
    assert!(runner
        .set_settings("lastfm", &json!("not an object"))
        .is_err());
    assert!(matches!(
        runner.set_settings("nope", &json!({})),
        Err(RunnerError::Value(_))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn backfill_is_consumed_and_purge_removes_only_own_data() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    let public = runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    assert_eq!(public["backfill_on_first_enable"], "none");
    assert_eq!(public["backfill_days"], 0);
    let state = store
        .db
        .read(|c| c.setting_json("source:lastfm:state"))
        .unwrap()
        .unwrap();
    assert_eq!(state["collect_since"], "2026-11-14T12:30:00.000000Z");
    assert_eq!(state["watermark"], 1794659400);
    store
        .ingest
        .submit_events(&[
            kapi_model::Event::from_value(&json!({
                "kind": "instant", "type": "listen", "source": "listenbrainz", "device_id": DEVICE,
                "dedup_key": "listenbrainz:keep", "title": "Keep", "subtitle": "A",
                "started_at": "2026-11-15T12:00:00Z", "meta": {},
            }))
            .unwrap(),
            kapi_model::Event::from_value(&json!({
                "kind": "instant", "type": "listen", "source": "lastfm", "device_id": DEVICE,
                "dedup_key": "lastfm:drop", "title": "Drop", "subtitle": "A",
                "started_at": "2026-11-15T12:00:00Z", "meta": {},
            }))
            .unwrap(),
        ])
        .unwrap();
    assert_eq!(runner.purge("lastfm").unwrap(), 1);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'listenbrainz'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'lastfm'"
        ),
        0
    );
    assert!(store
        .db
        .read(|c| c.setting_json("source:lastfm:state"))
        .unwrap()
        .is_none());
    // the credential and settings survive a purge
    assert_eq!(runner.get_settings("lastfm").unwrap()["api_key_set"], true);
}

#[test]
fn purge_through_ingest_clears_data_and_state_atomically_and_emits_sync_purge() {
    let dir = tempfile::tempdir().unwrap();
    let (vault, recovery) =
        kapi_store::Vault::create(dir.path().join("data"), PASSWORD, KDF).unwrap();
    let db = Arc::new(
        kapi_store::Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
            Ok(DEVICE.to_owned())
        })
        .unwrap(),
    );
    let clock: kapi_store::ingest::Clock = Arc::new(at);
    let ingest = Arc::new(kapi_store::ingest::Ingest::with_clock(
        db.clone(),
        clock.clone(),
    ));
    kapi_store::sync_control::create_group(
        &db,
        &vault,
        &recovery,
        kapi_store::sync_control::Role::Desktop,
        at(),
    )
    .unwrap();
    let runner = SourceRunner::new(
        db.clone(),
        ingest.clone(),
        clock,
        Arc::new(Forbidden::default()),
        fast_sleep(),
        default_sources(),
    );
    let agent = "kapi/1.0 (fixture@example.invalid)";

    // Configure sources so settings survive purge while collector state is created and purged.
    runner.set_settings("lastfm", &lastfm_settings()).unwrap();
    runner
        .set_settings_replacing(
            "listenbrainz",
            &json!({
                "enabled": true, "username": "lb-user", "user_agent": agent,
                "backfill_on_first_enable": "days", "backfill_days": 1
            }),
            true,
        )
        .unwrap();
    runner
        .set_settings_replacing(
            "maloja",
            &json!({
                "enabled": true, "base_url": "http://127.0.0.1:4110",
                "backfill_on_first_enable": "days", "backfill_days": 1
            }),
            true,
        )
        .unwrap();
    runner
        .set_settings(
            "activitywatch",
            &json!({
                "enabled": true, "hyprland_listener": false,
                "backfill_on_first_enable": "days", "backfill_days": 1
            }),
        )
        .unwrap();
    runner
        .set_settings(
            "trakt",
            &json!({"enabled": true, "backfill_on_first_enable": "days", "backfill_days": 1}),
        )
        .unwrap();
    runner
        .set_settings(
            "hardcover",
            &json!({"enabled": true, "token": "synthetic-token"}),
        )
        .unwrap();
    runner
        .set_settings("steam", &json!({"enabled": true}))
        .unwrap();

    // Seed collector state for sources that normally write it on poll.
    db.transaction(|c| {
        c.put_setting_json("source:hardcover:state", &json!({"user_id": 1}))?;
        c.put_setting_json("source:steam:state", &json!({"library_cursor": 10}))?;
        c.put_setting_json("source:steam:game:10", &json!({"total": 120}))?;
        c.put_setting_json("source:steam:queue:10", &json!({"attempt": 0}))
    })
    .unwrap();

    let submit_one = |source: &str, event_type: &str, dedup: &str, duration_s: Option<i64>| {
        let mut payload = json!({
            "kind": if duration_s.is_some() { "span" } else { "instant" },
            "type": event_type, "source": source, "device_id": DEVICE,
            "dedup_key": dedup, "title": "Title", "subtitle": "Sub",
            "started_at": "2026-11-15T12:00:00Z", "meta": {},
        });
        if let Some(d) = duration_s {
            payload["duration_s"] = json!(d);
        }
        ingest
            .submit_events(&[kapi_model::Event::from_value(&payload).unwrap()])
            .unwrap();
    };
    submit_one("lastfm", "listen", "lastfm:1", None);
    submit_one("listenbrainz", "listen", "listenbrainz:1", None);
    submit_one("maloja", "listen", "maloja:1", None);
    submit_one("trakt", "watch", "trakt:1", None);
    submit_one("hardcover", "read", "hardcover:1", None);
    submit_one("steam", "game", "steam:1", Some(60));
    ingest
        .upsert_usage(&[kapi_model::UsageHour {
            hour: kapi_model::Utc::from_civil(2026, 11, 15, 11, 0, 0, 0).unwrap(),
            kind: kapi_model::UsageKind::App,
            name: "Editor".into(),
            seconds: 120,
            device_id: DEVICE.into(),
            source: kapi_model::Source::Activitywatch,
        }])
        .unwrap();

    let purge_count = |source: &str| -> i64 {
        db.read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM sync_outbox o \
                 JOIN sync_source_versions v ON v.source_id = o.source_id \
                 WHERE o.type = 'purge' AND v.source = ?",
                [source],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap()
    };

    for (source, now_slot, now_payload) in [
        (
            "lastfm",
            Some("listening"),
            Some(json!({"artist": "A", "title": "T", "since": "2026-11-15T12:30:00Z"})),
        ),
        (
            "listenbrainz",
            Some("listening"),
            Some(json!({"artist": "A", "title": "T", "since": "2026-11-15T12:30:00Z"})),
        ),
        (
            "maloja",
            Some("listening"),
            Some(json!({"artist": "A", "title": "T", "since": "2026-11-15T12:30:00Z"})),
        ),
        (
            "activitywatch",
            Some("app"),
            Some(json!({"name": "Editor", "since": "2026-11-15T12:30:00Z"})),
        ),
        (
            "trakt",
            Some("watching"),
            Some(json!({
                "title": "Show",
                "type": "episode",
                "since": "2026-11-15T12:30:00Z",
                "expires_at": "2026-11-15T13:00:00Z"
            })),
        ),
        ("hardcover", None, None),
        (
            "steam",
            Some("game"),
            Some(json!({"name": "Game", "since": "2026-11-15T12:30:00Z"})),
        ),
    ] {
        if let (Some(slot), Some(payload)) = (now_slot, now_payload.as_ref()) {
            ingest.set_now(slot, source, Some(payload)).unwrap();
        }
        let before_purges = purge_count(source);
        assert_eq!(runner.purge(source).unwrap(), 1, "{source}: purged count");
        if source == "activitywatch" {
            let usage_left: i64 = db
                .read(|c| {
                    Ok(c.one("SELECT COUNT(*) FROM usage_hours", [], |r| r.get(0))?
                        .unwrap())
                })
                .unwrap();
            assert_eq!(usage_left, 0, "activitywatch: usage_hours cleared");
        } else {
            let events_left: i64 = db
                .read(|c| {
                    Ok(c.one(
                        "SELECT COUNT(*) FROM events WHERE source = ?",
                        [source],
                        |r| r.get(0),
                    )?
                    .unwrap())
                })
                .unwrap();
            assert_eq!(events_left, 0, "{source}: events cleared");
        }
        assert!(
            db.read(|c| c.setting_json(&format!("source:{source}:state")))
                .unwrap()
                .is_none(),
            "{source}: state cleared"
        );
        if source == "steam" {
            assert_eq!(db.count_settings_glob("source:steam:game:*").unwrap(), 0);
            assert_eq!(db.count_settings_glob("source:steam:queue:*").unwrap(), 0);
        }
        if let Some(slot) = now_slot {
            let now_row = db
                .read(|c| c.one("SELECT 1 FROM now_state WHERE slot = ?", [slot], |_| Ok(())))
                .unwrap();
            assert!(now_row.is_none(), "{source}: now slot cleared");
        }
        assert_eq!(
            purge_count(source),
            before_purges + 1,
            "{source}: sync purge record emitted"
        );
        let status = db.read(kapi_store::sync_outbox::status).unwrap().unwrap();
        assert!(
            !status.privacy_sync_blocked,
            "{source}: owner purge is authorized"
        );
    }
    // Settings and secrets survive purge.
    assert_eq!(runner.get_settings("lastfm").unwrap()["api_key_set"], true);
    assert_eq!(runner.get_settings("hardcover").unwrap()["token_set"], true);
}

#[test]
fn purge_through_ingest_without_owner_auth_clears_data_and_state_and_records_privacy_block() {
    for source in ["lastfm", "listenbrainz", "activitywatch"] {
        let store = storage(DEVICE);
        let runner = runner(&store, Arc::new(Forbidden::default()));
        match source {
            "lastfm" => {
                runner.set_settings("lastfm", &lastfm_settings()).unwrap();
                store
                    .ingest
                    .submit_events(&[kapi_model::Event::from_value(&json!({
                        "kind": "instant", "type": "listen", "source": "lastfm", "device_id": DEVICE,
                        "dedup_key": "lastfm:1", "title": "Song", "subtitle": "Artist",
                        "started_at": "2026-11-15T12:00:00Z", "meta": {},
                    }))
                    .unwrap()])
                    .unwrap();
            }
            "listenbrainz" => {
                runner
                    .set_settings(
                        "listenbrainz",
                        &json!({
                            "enabled": true, "username": "lb-user",
                            "user_agent": "kapi/1.0 (fixture@example.invalid)",
                            "backfill_on_first_enable": "days", "backfill_days": 1
                        }),
                    )
                    .unwrap();
                store
                    .ingest
                    .submit_events(&[kapi_model::Event::from_value(&json!({
                        "kind": "instant", "type": "listen", "source": "listenbrainz", "device_id": DEVICE,
                        "dedup_key": "listenbrainz:1", "title": "Song", "subtitle": "Artist",
                        "started_at": "2026-11-15T12:00:00Z", "meta": {},
                    }))
                    .unwrap()])
                    .unwrap();
            }
            "activitywatch" => {
                runner
                    .set_settings(
                        "activitywatch",
                        &json!({
                            "enabled": true, "hyprland_listener": false,
                            "backfill_on_first_enable": "days", "backfill_days": 1
                        }),
                    )
                    .unwrap();
                store
                    .ingest
                    .upsert_usage(&[kapi_model::UsageHour {
                        hour: kapi_model::Utc::from_civil(2026, 11, 15, 11, 0, 0, 0).unwrap(),
                        kind: kapi_model::UsageKind::App,
                        name: "Editor".into(),
                        seconds: 60,
                        device_id: DEVICE.into(),
                        source: kapi_model::Source::Activitywatch,
                    }])
                    .unwrap();
            }
            _ => unreachable!(),
        }
        store
            .db
            .transaction(|c| {
                kapi_store::sync_outbox::init_group(c, "group-1", "fp-1", at())?;
                kapi_store::sync_outbox::register_source(
                    c,
                    "11111111-1111-4111-8111-111111111111",
                    source,
                    Some(DEVICE),
                    1,
                    1,
                )?;
                Ok(())
            })
            .unwrap();

        assert_eq!(runner.purge(source).unwrap(), 1);
        assert!(
            store
                .db
                .read(|c| c.setting_json(&format!("source:{source}:state")))
                .unwrap()
                .is_none(),
            "{source}: state cleared"
        );
        if source == "activitywatch" {
            assert_eq!(count(&store, "SELECT COUNT(*) FROM usage_hours"), 0);
        } else {
            assert_eq!(
                count(
                    &store,
                    &format!("SELECT COUNT(*) FROM events WHERE source = '{source}'")
                ),
                0
            );
        }
        let status = store
            .db
            .read(kapi_store::sync_outbox::status)
            .unwrap()
            .unwrap();
        assert!(
            status.privacy_sync_blocked,
            "{source}: unauthorized sync purge records privacy block"
        );
    }
}

// ---- pause / missing credentials -------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn pause_sends_no_requests_and_missing_key_is_a_fixed_error() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = runner(&store, forbidden.clone());
    runner
        .set_settings(
            "lastfm",
            &json!({"enabled": true, "username": "fixture-user"}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "lastfm", forbidden.clone());
    let source = runner.source("lastfm").unwrap().clone();

    let error = source.poll(&ctx).await.unwrap_err();
    assert!(
        matches!(&error, kapi_sources::PollError::Source(e) if e.reason == "lastfm_key_missing"),
        "{error:?}"
    );
    assert_eq!(
        forbidden.calls.load(Ordering::SeqCst),
        0,
        "missing key sends nothing"
    );

    store.ingest.pause(None).unwrap();
    source.poll(&ctx).await.unwrap();
    assert_eq!(
        forbidden.calls.load(Ordering::SeqCst),
        0,
        "paused sends nothing"
    );
}

// ---- Super Productivity loopback ---------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn super_productivity_accepts_only_loopback_and_never_sends_elsewhere() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = runner(&store, forbidden.clone());
    for bad in [
        "https://127.0.0.1:3876",
        "http://example.com:3876",
        "http://192.168.1.2:3876",
        "http://127.0.0.2:3876",
        "http://localhost.evil.example:3876",
        "http://127.0.0.1:3876/tasks",
        "http://user@127.0.0.1:3876",
        "http://127.0.0.1:0",
        "http://127.0.0.1:3876?x=1",
    ] {
        assert!(
            runner
                .set_settings("superproductivity", &json!({"base_url": bad}))
                .is_err(),
            "{bad}"
        );
        assert!(
            runner
                .test_connection("superproductivity", &json!({"base_url": bad}))
                .await
                .is_err(),
            "{bad}"
        );
    }
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
    let ok = runner
        .set_settings(
            "superproductivity",
            &json!({"base_url": "http://localhost:4000", "token": "tok"}),
        )
        .unwrap();
    assert_eq!(ok["base_url"], "http://127.0.0.1:4000");
    assert_eq!(ok["token_set"], true);
    assert!(ok.get("token").is_none());
    assert!(runner
        .set_settings("superproductivity", &json!({"token": "bad token"}))
        .is_err());
    assert!(runner
        .set_settings("superproductivity", &json!({"timezone": "Not/AZone"}))
        .is_err());
    assert!(runner
        .set_settings("superproductivity", &json!({"timezone": "/etc/localtime"}))
        .is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn connection_tests_are_read_only_and_report_fixed_reasons() {
    let store = storage(DEVICE);
    let case = golden("r5-superproductivity-snapshot-then-invalid-keeps-last-good");
    let script = Script::new(&case["girdi"]["rotalar"]);
    let runner = runner(&store, script.clone());
    let ok = runner
        .test_connection("superproductivity", &json!({"token": "tok"}))
        .await
        .unwrap();
    assert_eq!(ok, json!({"ok": true, "reason": null}));
    // only `/status` was requested and nothing was stored
    let log = script.drain(0);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["yol"], "/status");
    assert_eq!(count(&store, "SELECT COUNT(*) FROM secrets"), 0);
    // no token anywhere → fixed reason, no request
    let before = script.len();
    let none = runner
        .test_connection("superproductivity", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        none,
        json!({"ok": false, "reason": "superproductivity_auth_required"})
    );
    assert_eq!(script.len(), before);
    // unknown candidate fields are refused
    assert!(runner
        .test_connection("superproductivity", &json!({"timezone": "UTC"}))
        .await
        .is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn lastfm_connection_test_uses_candidate_and_reports_history() {
    let store = storage(DEVICE);
    let case = golden("r5-lastfm-scrobble-dedup-now");
    let script = Script::new(&case["girdi"]["rotalar"]);
    let runner = runner(&store, script.clone());
    let result = runner
        .test_connection("lastfm", &json!({"username": "candidate", "api_key": KEY}))
        .await
        .unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["now_playing"], true);
    let sent = script.drain(0);
    assert_eq!(sent[0]["sorgu"]["user"], json!(["candidate"]));
    assert_eq!(sent[0]["sorgu"]["limit"], json!(["1"]));
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM secrets"),
        0,
        "a candidate key is never stored"
    );
    // missing credentials: fixed reasons and no request
    let forbidden = Arc::new(Forbidden::default());
    let runner2 = runner_with(&store, forbidden.clone());
    let none = runner2
        .test_connection("lastfm", &json!({"username": "candidate"}))
        .await
        .unwrap();
    assert_eq!(none["reason"], "lastfm_key_missing");
    let nobody = runner2.test_connection("lastfm", &json!({})).await.unwrap();
    assert_eq!(nobody["reason"], "lastfm_user_not_found");
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn listenbrainz_connection_test_needs_only_a_username_and_sends_the_default_agent() {
    let store = storage(DEVICE);
    let net = Func::new(|_, _| (200, json!({"payload": {"listens": [], "count": 0}})));
    let runner = runner(&store, net.clone());
    let none = runner
        .test_connection("listenbrainz", &json!({}))
        .await
        .unwrap();
    assert_eq!(none["reason"], "listenbrainz_username_required");
    assert!(
        net.log.lock().unwrap().is_empty(),
        "no request without a username"
    );
    let result = runner
        .test_connection("listenbrainz", &json!({"username": "candidate"}))
        .await
        .unwrap();
    assert_ne!(result["reason"], "listenbrainz_username_required");
    let log = net.log.lock().unwrap();
    assert!(!log.is_empty());
    assert_eq!(
        log[0].3.get("user-agent").as_deref(),
        Some(kapi_sources::media::DEFAULT_AGENT)
    );
}

fn runner_with(store: &Storage, transport: Arc<dyn Transport>) -> SourceRunner {
    runner(store, transport)
}

// ---- Hyprland (fake Unix socket) ---------------------------------------------------------

fn app_name(store: &Storage) -> Option<String> {
    store
        .db
        .read(|c| {
            c.one(
                "SELECT payload_json FROM now_state WHERE slot = 'app'",
                [],
                |r| r.get::<_, String>(0),
            )
        })
        .unwrap()
        .map(|p| {
            serde_json::from_str::<Value>(&p).unwrap()["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
}

fn aw_hourly_response(apps: &[(&str, i64)], domains: &[(&str, i64)]) -> Value {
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

fn aw_rescan_fixture(
    hourly_responses: Vec<Value>,
    bucket_has_web: &[bool],
) -> (Storage, ActivityWatch, SourceContext) {
    let store = storage(DEVICE);
    let hour_start = kapi_model::Utc::from_civil(2026, 11, 15, 12, 0, 0, 0).unwrap();
    store.set_time(hour_start);
    let directory = store._directory.path();
    let names = DesktopNames::new(Some(vec![directory.join("applications")]), None);
    let source = ActivityWatch::with_options(names, Some(directory.join("aw.sock")));
    let poll_time = hour_start.checked_add_seconds(1_200).unwrap();
    let bucket_responses: Vec<_> = bucket_has_web
        .iter()
        .map(|&has_web| {
            let bucket = |kind| {
                json!({
                    "hostname": "fixture-host",
                    "type": kind,
                    "last_updated": poll_time.timestamp()
                })
            };
            let mut buckets = json!({
                "window": bucket("currentwindow"),
                "afk": bucket("afkstatus"),
            });
            if has_web {
                buckets["web"] = bucket("web.tab.current");
            }
            json!({"durum": 200, "json": buckets})
        })
        .collect();
    let script = Script::new(&json!([
        {"eslesme": {"path": "/api/0/info"},
         "yanitlar": [{"durum": 200, "json": {"hostname": "fixture-host"}}]},
        {"eslesme": {"path": "/api/0/buckets/"}, "yanitlar": bucket_responses},
        {"eslesme": {"path": "/api/0/query/", "govde_icerir": "sort_by_duration"},
         "yanitlar": hourly_responses},
        {"eslesme": {"path": "/api/0/query/", "govde_icerir": "limit_events"},
         "yanitlar": [{"durum": 200, "json": [{"apps": [], "afk": []}]}]},
    ]));
    let runner = runner(&store, script.clone());
    runner
        .set_settings(
            "activitywatch",
            &json!({"enabled": true, "backfill_on_first_enable": "none", "hyprland_listener": false}),
        )
        .unwrap();
    // Enabling without backfill starts collection at the configuration time.
    store.set_time(poll_time);
    let ctx = context(&store, &runner, "activitywatch", script);
    (store, source, ctx)
}

fn aw_usage_rows(store: &Storage) -> Vec<(String, String, i64)> {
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

fn aw_usage_summary(store: &Storage) -> Value {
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
        zone: kapi_model::Zone::utc(),
    };
    let view = ViewStore::new(&store.db).resolve("owner").unwrap();
    summary(&store.db, &query, &view, &UsageOnly).unwrap()
}

#[test]
fn usage_replacement_rejects_out_of_scope_rows_before_deleting() {
    let store = storage(DEVICE);
    let hour = kapi_model::Utc::from_civil(2026, 11, 15, 12, 0, 0, 0).unwrap();
    let row = |hour, kind, device, name| {
        kapi_model::UsageHour::from_value(&json!({
            "hour": hour, "kind": kind, "device_id": device, "name": name, "seconds": 600
        }))
        .unwrap()
    };
    store
        .ingest
        .upsert_usage(&[row(hour, "app", DEVICE, "AppA")])
        .unwrap();
    let revision_sql = "SELECT revision FROM summary_revision WHERE id = 1";
    let revision = count(&store, revision_sql);

    for outside in [
        row(
            hour.checked_add_seconds(3600).unwrap(),
            "app",
            DEVICE,
            "AppB",
        ),
        row(hour, "app", "other-device", "AppB"),
        row(hour, "domain", DEVICE, "example.com"),
    ] {
        let rows = [row(hour, "app", DEVICE, "AppB"), outside];
        assert!(matches!(
            store
                .ingest
                .replace_usage_hour(hour, DEVICE, &["app"], &rows),
            Err(kapi_store::Error::Value(_))
        ));
    }
    assert_eq!(aw_usage_rows(&store), [("app".into(), "AppA".into(), 600)]);
    assert_eq!(count(&store, revision_sql), revision);

    let renamed = [row(hour, "app", DEVICE, "APPA")];
    assert_eq!(store.ingest.upsert_usage(&renamed).unwrap().updated, 1);
    assert_eq!(aw_usage_rows(&store), [("app".into(), "APPA".into(), 600)]);
    assert_eq!(
        store
            .ingest
            .replace_usage_hour(hour, DEVICE, &["app"], &renamed)
            .unwrap()
            .skipped,
        1
    );
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_rescan_removes_apps_and_updates_the_summary() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(
                &[("AppA", 600), ("AppB", 300)],
                &[("fixture.example.com", 60)],
            ),
            aw_hourly_response(&[("AppA", 900)], &[]),
        ],
        &[true],
    );
    source.poll(&ctx).await.unwrap();
    let before = aw_usage_summary(&store);
    assert_eq!(before["rankings"]["apps"][1]["name"], "AppB");
    assert_eq!(before["usage"]["domain"], 60);

    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), [("app".into(), "AppA".into(), 900)]);
    let after = aw_usage_summary(&store);
    assert_eq!(after["usage"], json!({"app": 900, "domain": 0}));
    let apps = after["rankings"]["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0]["name"], "AppA");
    assert_eq!(apps[0]["seconds"], 900);
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_identical_third_scan_preserves_summary_revision() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(&[("AppA", 600), ("AppB", 300)], &[]),
            aw_hourly_response(&[("AppA", 900)], &[]),
        ],
        &[true],
    );
    source.poll(&ctx).await.unwrap();
    source.poll(&ctx).await.unwrap();
    let revision_sql = "SELECT revision FROM summary_revision WHERE id = 1";
    let revision = count(&store, revision_sql);
    assert_eq!(aw_usage_summary(&store)["usage"]["app"], 900);

    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_summary(&store)["usage"]["app"], 900);
    assert_eq!(count(&store, revision_sql), revision);
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_failed_rescan_preserves_previous_usage() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(&[("AppA", 600)], &[("fixture.example.com", 60)]),
            json!({"durum": 500}),
        ],
        &[true],
    );
    source.poll(&ctx).await.unwrap();
    let rows = aw_usage_rows(&store);
    let summary = aw_usage_summary(&store);
    assert_eq!(summary["usage"], json!({"app": 600, "domain": 60}));

    assert!(matches!(
        source.poll(&ctx).await,
        Err(PollError::Source(error)) if error.reason == "aw_http_error"
    ));
    assert_eq!(aw_usage_rows(&store), rows);
    assert_eq!(aw_usage_summary(&store), summary);
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_rescan_without_web_bucket_preserves_domains() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(&[("AppA", 600)], &[("fixture.example.com", 60)]),
            aw_hourly_response(&[("AppA", 900)], &[]),
        ],
        &[true, false],
    );
    source.poll(&ctx).await.unwrap();
    source.poll(&ctx).await.unwrap();

    assert_eq!(
        aw_usage_rows(&store),
        [
            ("app".into(), "AppA".into(), 900),
            ("domain".into(), "example.com".into(), 60),
        ]
    );
    assert_eq!(
        aw_usage_summary(&store)["usage"],
        json!({"app": 900, "domain": 60})
    );
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_partial_hour_reenable_preserves_earlier_apps() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(&[("AppA", 600)], &[]),
            aw_hourly_response(&[("AppB", 300)], &[]),
        ],
        &[true],
    );
    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), [("app".into(), "AppA".into(), 600)]);

    // Simulate re-enabling without backfill mid-hour (collect_since > hour start).
    let hour_start = kapi_model::Utc::from_civil(2026, 11, 15, 12, 0, 0, 0).unwrap();
    let reenable_at = hour_start.checked_add_seconds(1_800).unwrap();
    let later = hour_start.checked_add_seconds(2_400).unwrap();
    let state = json!({
        "watermark": hour_start.timestamp(),
        "collect_since": reenable_at.timestamp(),
    });
    store
        .db
        .set_setting("source:activitywatch:state", &state.to_string())
        .unwrap();
    store.set_time(later);

    source.poll(&ctx).await.unwrap();
    assert_eq!(
        aw_usage_rows(&store),
        [
            ("app".into(), "AppA".into(), 600),
            ("app".into(), "AppB".into(), 300),
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn activitywatch_partial_hour_reuses_baseline_until_finalized() {
    let (store, source, ctx) = aw_rescan_fixture(
        vec![
            aw_hourly_response(&[("AppA", 600), ("AppC", 200)], &[("example.com", 3500)]),
            aw_hourly_response(&[("AppA", 300)], &[("example.com", 200)]),
            aw_hourly_response(&[("AppA", 300)], &[("example.com", 200)]),
            aw_hourly_response(&[("AppA", 450)], &[("example.com", 200)]),
            aw_hourly_response(&[("AppA", 500)], &[("example.com", 200)]),
        ],
        &[true],
    );
    source.poll(&ctx).await.unwrap();
    let hour = kapi_model::Utc::from_civil(2026, 11, 15, 12, 0, 0, 0).unwrap();
    let at = |seconds| hour.checked_add_seconds(seconds).unwrap();
    store.set_time(at(1800));
    let runner = runner(&store, ctx.transport.clone());
    for enabled in [false, true] {
        runner
            .set_settings(
                "activitywatch",
                &json!({"enabled": enabled, "backfill_on_first_enable": "none", "hyprland_listener": false}),
            )
            .unwrap();
    }
    let ctx = context(&store, &runner, "activitywatch", ctx.transport.clone());
    let key = kapi_sources::activitywatch::STATE_KEY;
    let read_state = || store.db.read(|c| c.setting_json(key)).unwrap().unwrap();
    let expected = |seconds| {
        vec![
            ("app".into(), "AppA".into(), seconds),
            ("app".into(), "AppC".into(), 200),
            ("domain".into(), "example.com".into(), 3600),
        ]
    };

    store.set_time(at(2400));
    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), expected(900));
    assert_eq!(
        read_state()["partial_base"],
        json!({"hour": hour.json(), "apps": {"appa": 600, "appc": 200},
               "domains": {"example.com": 3500}})
    );
    let revision_sql = "SELECT revision FROM summary_revision WHERE id = 1";
    let revision = count(&store, revision_sql);

    store.set_time(at(2700));
    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), expected(900));
    assert_eq!(count(&store, revision_sql), revision);

    store.set_time(at(3000));
    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), expected(1050));

    store.set_time(at(3600));
    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), expected(1100));
    assert!(read_state().get("partial_base").is_none());

    source.poll(&ctx).await.unwrap();
    assert_eq!(aw_usage_rows(&store), expected(1100));
    assert!(read_state().get("partial_base").is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn hyprland_socket_sets_class_only_and_honours_afk_staleness() {
    use tokio::io::AsyncWriteExt;
    let store = storage(DEVICE);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("aw.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let accepted = tokio::spawn(async move { listener.accept().await.unwrap().0 });

    let case = golden("r5-activitywatch-discovery-hourly-growth-now");
    let script = Script::new(&case["girdi"]["rotalar"]);
    let source = Arc::new(ActivityWatch::with_options(
        DesktopNames::new(Some(vec![PathBuf::from("/nonexistent-kapi-golden")]), None),
        Some(path.clone()),
    ));
    assert_eq!(source.hyprland_socket().as_deref(), Some(path.as_path()));
    let runner = SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        script.clone(),
        fast_sleep(),
        vec![source.clone() as Arc<dyn Source>],
    );
    runner
        .set_settings(
            "activitywatch",
            &json!({"enabled": true, "backfill_on_first_enable": "days", "backfill_days": 1}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "activitywatch", script.clone());
    source.poll(&ctx).await.unwrap();
    assert_eq!(
        app_name(&store).as_deref(),
        Some("firefox"),
        "polling sets the app first"
    );

    let mut stream = tokio::time::timeout(Duration::from_secs(2), accepted)
        .await
        .unwrap()
        .unwrap();
    let secret = "synthetic-private-title-SENTINEL,https://secret.example.invalid/x";
    stream
        .write_all(format!("activewindow>>FakeEditor,{secret}\n").as_bytes())
        .await
        .unwrap();
    eventually(|| app_name(&store).as_deref() == Some("FakeEditor")).await;
    let dump = serde_json::to_string(&normalized(&store.db)).unwrap();
    assert!(
        !dump.contains("SENTINEL") && !dump.contains("secret.example"),
        "title/url never stored"
    );

    // Steam pseudo-apps and empty classes clear the slot
    stream
        .write_all(b"activewindow>>steam_app_12345,x\n")
        .await
        .unwrap();
    eventually(|| app_name(&store).is_none()).await;
    stream
        .write_all(b"activewindow>>FakeEditor,x\n")
        .await
        .unwrap();
    eventually(|| app_name(&store).as_deref() == Some("FakeEditor")).await;
    stream.write_all(b"activewindow>>,x\n").await.unwrap();
    eventually(|| app_name(&store).is_none()).await;

    // AFK knowledge older than 15 s suppresses the hint
    store.set_time(at().checked_add_seconds(16).unwrap());
    stream
        .write_all(b"activewindow>>StillHidden,x\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(app_name(&store), None);

    // unrelated event lines are ignored
    stream.write_all(b"workspace>>2\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(app_name(&store), None);

    source.close(&ctx).await;
    assert_eq!(app_name(&store), None);
}

#[test]
fn absent_or_malformed_socket_is_silently_disabled() {
    let directory = tempfile::tempdir().unwrap();
    let names = || DesktopNames::new(Some(vec![PathBuf::from("/nonexistent-kapi-golden")]), None);
    assert!(
        ActivityWatch::with_options(names(), Some(directory.path().join("absent.sock")))
            .hyprland_socket()
            .is_none()
    );
    // a regular file is not a socket
    let file = directory.path().join("file.sock");
    std::fs::write(&file, b"").unwrap();
    assert!(ActivityWatch::with_options(names(), Some(file))
        .hyprland_socket()
        .is_none());
    // environment lookup: signature must be a plain name; the runtime dir is a fake one
    let fake = directory.path().join("hypr");
    std::fs::create_dir_all(fake.join("sig")).unwrap();
    let source = ActivityWatch::with_options(names(), None);
    std::env::set_var("XDG_RUNTIME_DIR", directory.path());
    for bad in ["../bad", "a/b", ".", "..", ""] {
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", bad);
        assert!(source.hyprland_socket().is_none(), "{bad:?}");
    }
    std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "sig");
    assert!(source.hyprland_socket().is_none(), "no socket file there");
    std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE");
    assert!(source.hyprland_socket().is_none());
}

// ---- cloud handoff (5.2): overlap, reconnect, dedup, no gap -----------------------------

fn lf_page(tracks: Vec<Value>) -> Value {
    json!({"durum": 200, "json": {"recenttracks": {"track": tracks, "@attr": {"page": "1", "totalPages": "1"}}}})
}
fn lf_track(seconds: i64, title: &str) -> Value {
    let uts = kapi_sources_unix(seconds);
    json!({"artist": {"#text": "Örnek Grup"}, "name": title, "album": {"#text": "Örnek Albüm"},
           "date": {"uts": uts.to_string(), "#text": "x"}})
}
fn kapi_sources_unix(seconds: i64) -> i64 {
    at().checked_add_seconds(seconds).unwrap().micros() / 1_000_000
}
fn lb_envelope(items: Vec<Value>, live: bool) -> Value {
    let mut payload = json!({"listens": items, "count": items.len()});
    if live {
        payload["playing_now"] = json!(true);
    }
    json!({"durum": 200, "json": {"payload": payload}})
}
fn lb_item(seconds: i64, title: &str) -> Value {
    json!({"listened_at": kapi_sources_unix(seconds),
           "track_metadata": {"artist_name": "Fixture artist", "track_name": title, "release_name": "Fixture album"}})
}

fn event_rows(store: &Storage) -> Vec<(String, String)> {
    store
        .db
        .read(|c| {
            c.all(
                "SELECT id, dedup_key FROM events ORDER BY dedup_key",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn music_source_handoff_keeps_cursor_dedups_overlap_and_leaks_no_secret() {
    for name in ["lastfm", "listenbrainz"] {
        let agent = "kapi/1.0 (fixture@example.invalid)";
        let (settings, routes_before, routes_after): (Value, Value, Value) = if name == "lastfm" {
            (
                json!({"enabled": true, "username": "fixture-user", "api_key": KEY, "backfill_on_first_enable": "days", "backfill_days": 1}),
                json!([
                    {"eslesme": {"query": {"from": null}}, "yanitlar": [lf_page(vec![])]},
                    {"eslesme": {"query": {"from": "*", "page": "1"}}, "yanitlar": [lf_page(vec![lf_track(-60, "Eski")])]},
                ]),
                json!([
                    {"eslesme": {"query": {"from": null}}, "yanitlar": [lf_page(vec![])]},
                    {"eslesme": {"query": {"from": "*", "page": "1"}},
                     "yanitlar": [lf_page(vec![lf_track(-60, "Eski"), lf_track(90, "Yeni kayıt")])]},
                ]),
            )
        } else {
            (
                json!({"enabled": true, "username": "fixture-user", "user_agent": agent, "backfill_on_first_enable": "days", "backfill_days": 1}),
                json!([
                    {"eslesme": {"yol_sonu": "playing-now"}, "yanitlar": [lb_envelope(vec![], true)]},
                    {"eslesme": {"yol_sonu": "/listens"}, "yanitlar": [lb_envelope(vec![lb_item(-60, "Eski")], false)]},
                ]),
                json!([
                    {"eslesme": {"yol_sonu": "playing-now"}, "yanitlar": [lb_envelope(vec![], true)]},
                    {"eslesme": {"yol_sonu": "/listens"},
                     "yanitlar": [lb_envelope(vec![lb_item(90, "Yeni kayıt"), lb_item(-60, "Eski")], false)]},
                ]),
            )
        };
        let (a, b) = (storage(DEVICE), storage(PEER));
        let (script_a, script_b) = (Script::new(&routes_before), Script::new(&routes_after));
        let (runner_a, runner_b) = (runner(&a, script_a.clone()), runner(&b, script_b.clone()));
        runner_a.set_settings(name, &settings).unwrap();
        let ctx = context(&a, &runner_a, name, script_a.clone());
        runner_a.source(name).unwrap().poll(&ctx).await.unwrap();
        assert_eq!(
            event_rows(&a).len(),
            1,
            "{name}: first owner collected the scrobble"
        );

        // historical sync to the receiving device is simulated explicitly
        let moved =
            a.db.read(|c| {
                c.all("SELECT dedup_key FROM events", [], |r| {
                    r.get::<_, String>(0)
                })
            })
            .unwrap();
        let events: Vec<_> = moved
            .iter()
            .map(|k| {
                kapi_model::Event::from_value(&json!({
                    "kind": "instant", "type": "listen", "source": name, "device_id": DEVICE,
                    "dedup_key": k, "title": "Eski", "subtitle": if name == "lastfm" { "Örnek Grup" } else { "Fixture artist" },
                    "started_at": kapi_model::Utc::from_unix_seconds(kapi_sources_unix(-60)).unwrap().json(), "meta": {},
                }))
                .unwrap()
            })
            .collect();
        b.ingest.submit_events(&events).unwrap();

        let contract = contract::Contract::load();
        contract.check_schema("Ownership", &runner_a.ownership(name).unwrap());
        let record = runner_a.release(name, PEER).await.unwrap();
        contract.check_schema("HandoffRecord", &record);
        contract.check_schema("Ownership", &runner_a.ownership(name).unwrap());
        let encoded = record.to_string();
        assert!(
            !encoded.contains(KEY),
            "{name}: no key in the handoff record"
        );
        assert_eq!(
            count(&a, "SELECT COUNT(*) FROM secrets"),
            0,
            "{name}: credentials wiped on release"
        );
        assert_eq!(
            runner_a.status().unwrap()[name].reason.as_deref(),
            Some("collected_elsewhere")
        );
        let calls = script_a.len();
        runner_a.start().await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            script_a.len(),
            calls,
            "{name}: released source sends nothing"
        );
        for operation in [
            runner_a.test_connection(name, &json!({})).await,
            runner_a.source_auth(name, "start").await,
        ] {
            assert!(matches!(operation, Err(RunnerError::Conflict(_))), "{name}");
        }
        runner_a.stop().await.unwrap();

        let claimed = runner_b.claim(name, &record).await.unwrap();
        contract.check_schema("Ownership", &claimed);
        assert!(
            matches!(
                runner_b.claim(name, &record).await,
                Err(RunnerError::Conflict(_))
            ),
            "{name}: replay refused"
        );
        // connecting after the claim must not discard the transferred cursor
        runner_b.set_settings(name, &settings).unwrap();
        b.set_time(at().checked_add_seconds(120).unwrap());
        let ctx_b = context(&b, &runner_b, name, script_b.clone());
        let source_b = runner_b.source(name).unwrap().clone();
        source_b.poll(&ctx_b).await.unwrap();
        assert_eq!(
            event_rows(&b).len(),
            2,
            "{name}: overlap deduplicated, new scrobble collected"
        );
        let before = event_rows(&b);
        source_b.poll(&ctx_b).await.unwrap();
        assert_eq!(
            event_rows(&b),
            before,
            "{name}: repeating the round changes nothing"
        );

        // the next generation can return to the old owner; the stale record cannot
        let returned = runner_b.release(name, DEVICE).await.unwrap();
        contract.check_schema("HandoffRecord", &returned);
        assert_eq!(
            returned["generation"].as_i64().unwrap(),
            record["generation"].as_i64().unwrap() + 1
        );
        kapi_store::ownership::claim(&a.db, name, &returned).unwrap();
        assert!(
            kapi_store::ownership::claim(&b.db, name, &record).is_err(),
            "{name}: stale record"
        );
    }
}
