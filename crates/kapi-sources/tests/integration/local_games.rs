//! Synthetic-fixture tests for the read-only local game collectors: Heroic and Lutris.
//! Zero access to host files, user directories, or real databases: every file lives inside
//! `tempfile::tempdir()`.
use crate::support;

use kapi_sources::error::PollError;
use kapi_sources::heroic::{Heroic, GAME_PREFIX as HEROIC_GAME_PREFIX, STATE_KEY as HEROIC_STATE};
use kapi_sources::lutris::{Lutris, GAME_PREFIX as LUTRIS_GAME_PREFIX, STATE_KEY as LUTRIS_STATE};
use kapi_sources::runner::run_round;
use kapi_sources::source::{Sleeper, SourceContext, SourceStatus, State};
use kapi_sources::{default_sources, SourceRunner};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use support::*;

fn instant() -> Sleeper {
    Arc::new(|_| Box::pin(async {}))
}

fn runner(store: &Storage) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        Arc::new(Forbidden::default()),
        instant(),
        default_sources(),
    )
}

fn context(
    store: &Storage,
    runner: &SourceRunner,
    name: &str,
    published: Arc<Mutex<Vec<SourceStatus>>>,
) -> SourceContext {
    SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings: runner.settings(name).unwrap(),
        clock: store.clock.clone(),
        transport: Arc::new(Forbidden::default()),
        publish: Arc::new(move |status| published.lock().unwrap().push(status)),
        active: Arc::new(AtomicBool::new(true)),
        sleep: instant(),
    }
}

fn game_events(store: &Storage, source: &str) -> Vec<Value> {
    store
        .db
        .read(|c| {
            c.all(
                "SELECT kind, type, source, dedup_key, title, started_at, duration_s, meta_json \
                 FROM events WHERE source = ? ORDER BY started_at, dedup_key",
                [source],
                |r| {
                    let meta: String = r.get(7)?;
                    Ok(json!({
                        "kind": r.get::<_, String>(0)?,
                        "type": r.get::<_, String>(1)?,
                        "source": r.get::<_, String>(2)?,
                        "dedup_key": r.get::<_, String>(3)?,
                        "title": r.get::<_, String>(4)?,
                        "started_at": r.get::<_, String>(5)?,
                        "duration_s": r.get::<_, Option<i64>>(6)?,
                        "meta": serde_json::from_str::<Value>(&meta).unwrap(),
                    }))
                },
            )
        })
        .unwrap()
}

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn create_lutris_db(path: &Path) -> Connection {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE games (
            id INTEGER PRIMARY KEY,
            slug TEXT,
            name TEXT,
            runner TEXT,
            playtime REAL,
            lastplayed INTEGER
        );",
    )
    .unwrap();
    conn
}

// ---- Heroic ----------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn heroic_baseline_delta_idempotence_and_platforms() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("heroic");
    // Epic / Legendary installed + cache, GOG installed, Amazon/Nile, Sideload, and unknown fallback.
    write_json(
        &cfg.join("legendaryConfig/legendary/installed.json"),
        &json!({"epic-app-1": {"title": "Synthetic Epic Quest"}}),
    );
    write_json(
        &cfg.join("store_cache/legendary_library.json"),
        &json!({"library": [{"app_name": "epic-cache-2", "title": "Cached Epic"}]}),
    );
    write_json(
        &cfg.join("gog_store/installed.json"),
        &json!({"installed": [{"appName": "gog-123", "title": "Synthetic GOG Odyssey"}]}),
    );
    write_json(
        &cfg.join("nile_config/nile/installed.json"),
        &json!([{"id": "amzn-99", "title": "Synthetic Amazon Tale"}]),
    );
    write_json(
        &cfg.join("sideload_apps/library.json"),
        &json!({"games": [{"app_name": "side-1", "title": "Synthetic Indie Sideload"}]}),
    );
    // Corrupt optional cache must not break playtime reading.
    fs::create_dir_all(cfg.join("store_cache")).unwrap();
    fs::write(cfg.join("store_cache/gog_library.json"), b"{broken json").unwrap();

    let ts_path = cfg.join("store/timestamp.json");
    write_json(
        &ts_path,
        &json!({
            "epic-app-1": {"firstPlayed": "2026-01-01", "lastPlayed": "2026-11-15", "totalPlayed": 120},
            "gog-123": {"totalPlayed": 60},
            "amzn-99": {"totalPlayed": 30},
            "side-1": {"totalPlayed": 10},
            "unlisted-app": {"totalPlayed": 5},
            "bad-negative": {"totalPlayed": -15},
            "bad-huge": {"totalPlayed": 999_999_999},
            "bad-text": {"totalPlayed": "45"}
        }),
    );

    let store = storage(DEVICE);
    let runner = runner(&store);
    let heroic = Heroic::new();
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": cfg.to_str().unwrap(), "poll_seconds": 120}),
        )
        .unwrap();

    let t0 = at();
    store.set_time(t0);
    let published = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(&store, &runner, "heroic", published.clone());

    // Round 1: initial baseline records high-water marks and emits ZERO events.
    run_round(&heroic, &ctx).await.unwrap();
    assert!(game_events(&store, "heroic").is_empty());
    assert_eq!(published.lock().unwrap().last().unwrap().state, State::Ok);
    // Invalid entries were ignored and never stored.
    let keys = store
        .db
        .settings_glob(&format!("{HEROIC_GAME_PREFIX}*"), None, 100)
        .unwrap();
    assert_eq!(keys.len(), 5);

    // Round 2: playtime advances on all 5 platforms -> 5 estimated game spans.
    let t1 = t0.checked_add_seconds(3600).unwrap();
    store.set_time(t1);
    write_json(
        &ts_path,
        &json!({
            "epic-app-1": {"totalPlayed": 150},
            "gog-123": {"totalPlayed": 75},
            "amzn-99": {"totalPlayed": 40},
            "side-1": {"totalPlayed": 20},
            "unlisted-app": {"totalPlayed": 12}
        }),
    );
    run_round(&heroic, &ctx).await.unwrap();
    let events = game_events(&store, "heroic");
    assert_eq!(events.len(), 5);

    let find = |dedup: &str| {
        events
            .iter()
            .find(|e| e["dedup_key"] == dedup)
            .cloned()
            .unwrap_or_else(|| panic!("missing {dedup}: {events:#?}"))
    };

    let epic = find("heroic:play:epic-app-1:120:150");
    assert_eq!(epic["kind"], "span");
    assert_eq!(epic["type"], "game");
    assert_eq!(epic["source"], "heroic");
    assert_eq!(epic["title"], "Synthetic Epic Quest");
    assert_eq!(epic["duration_s"], 30 * 60);
    assert_eq!(
        epic["started_at"],
        t1.checked_add_seconds(-30 * 60).unwrap().timestamp()
    );
    assert_eq!(epic["meta"]["app_name"], "epic-app-1");
    assert_eq!(epic["meta"]["platform"], "epic");
    assert_eq!(epic["meta"]["timing"], "estimated");
    assert_eq!(epic["meta"]["estimated"], true);
    assert_eq!(epic["meta"]["observed_from"], t0.timestamp());
    assert_eq!(epic["meta"]["observed_until"], t1.timestamp());
    assert_eq!(epic["meta"]["playtime_before_minutes"], 120);
    assert_eq!(epic["meta"]["playtime_after_minutes"], 150);

    assert_eq!(
        find("heroic:play:gog-123:60:75")["title"],
        "Synthetic GOG Odyssey"
    );
    assert_eq!(find("heroic:play:gog-123:60:75")["meta"]["platform"], "gog");
    assert_eq!(
        find("heroic:play:amzn-99:30:40")["title"],
        "Synthetic Amazon Tale"
    );
    assert_eq!(
        find("heroic:play:amzn-99:30:40")["meta"]["platform"],
        "amazon"
    );
    assert_eq!(
        find("heroic:play:side-1:10:20")["title"],
        "Synthetic Indie Sideload"
    );
    assert_eq!(
        find("heroic:play:side-1:10:20")["meta"]["platform"],
        "sideload"
    );
    let fallback = find("heroic:play:unlisted-app:5:12");
    assert_eq!(fallback["title"], "unlisted-app");
    assert_eq!(fallback["meta"]["platform"], "heroic");

    // Round 3: unchanged totals -> 0 new events (idempotent).
    let t2 = t1.checked_add_seconds(600).unwrap();
    store.set_time(t2);
    run_round(&heroic, &ctx).await.unwrap();
    assert_eq!(game_events(&store, "heroic").len(), 5);
}

#[tokio::test(flavor = "current_thread")]
async fn heroic_pause_disable_never_store_and_purge() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("heroic");
    write_json(
        &cfg.join("gog_store/installed.json"),
        &json!({"installed": [
            {"appName": "g1", "title": "Allowed Game"},
            {"appName": "g2", "title": "Secret Game"}
        ]}),
    );
    let ts_path = cfg.join("store/timestamp.json");
    write_json(
        &ts_path,
        &json!({"g1": {"totalPlayed": 10}, "g2": {"totalPlayed": 20}}),
    );

    let store = storage(DEVICE);
    let runner = runner(&store);
    let heroic = Heroic::new();
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": cfg.to_str().unwrap()}),
        )
        .unwrap();

    let t0 = at();
    store.set_time(t0);
    let published = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(&store, &runner, "heroic", published.clone());
    run_round(&heroic, &ctx).await.unwrap();
    assert!(game_events(&store, "heroic").is_empty());

    // Privacy pause overlapping [t0, t2] must rebaseline instead of emitting a fake span.
    store.set_time(t0.checked_add_seconds(300).unwrap());
    store.ingest.pause(Some(5)).unwrap();
    store.set_time(t0.checked_add_seconds(900).unwrap());
    store.ingest.resume().unwrap();
    write_json(
        &ts_path,
        &json!({"g1": {"totalPlayed": 40}, "g2": {"totalPlayed": 50}}),
    );
    run_round(&heroic, &ctx).await.unwrap();
    assert!(game_events(&store, "heroic").is_empty());

    // Disable -> re-enable sets rebaseline=true so advances while disabled emit 0 events.
    runner
        .set_settings("heroic", &json!({"enabled": false}))
        .unwrap();
    runner
        .set_settings("heroic", &json!({"enabled": true}))
        .unwrap();
    let ctx = context(&store, &runner, "heroic", published.clone());
    store.set_time(t0.checked_add_seconds(1800).unwrap());
    write_json(
        &ts_path,
        &json!({"g1": {"totalPlayed": 55}, "g2": {"totalPlayed": 65}}),
    );
    run_round(&heroic, &ctx).await.unwrap();
    assert!(game_events(&store, "heroic").is_empty());

    // Never-store rule on "Secret Game" blocks it and deletes its stored state.
    store.ingest.add_store_rule("game", "Secret Game").unwrap();
    store.set_time(t0.checked_add_seconds(2400).unwrap());
    write_json(
        &ts_path,
        &json!({"g1": {"totalPlayed": 65}, "g2": {"totalPlayed": 85}}),
    );
    run_round(&heroic, &ctx).await.unwrap();
    let events = game_events(&store, "heroic");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["dedup_key"], "heroic:play:g1:55:65");
    let remaining_keys = store
        .db
        .settings_glob(&format!("{HEROIC_GAME_PREFIX}*"), None, 100)
        .unwrap();
    assert_eq!(remaining_keys.len(), 1);

    // Purge deletes events and all `source:heroic:*` state keys while keeping settings.
    let deleted = runner.purge("heroic").unwrap();
    assert_eq!(deleted, 1);
    assert!(game_events(&store, "heroic").is_empty());
    assert!(store
        .db
        .settings_glob("source:heroic:*", None, 100)
        .unwrap()
        .is_empty());
    assert!(store
        .db
        .read(|c| c.setting_json(HEROIC_STATE))
        .unwrap()
        .is_none());
    assert!(runner.settings("heroic").unwrap().enabled());
}

#[tokio::test(flavor = "current_thread")]
async fn heroic_missing_corrupt_validation_and_connection_test() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("heroic");
    fs::create_dir_all(&cfg).unwrap();

    let store = storage(DEVICE);
    let runner = runner(&store);
    let heroic = Heroic::new();

    // Validation rejects traversal, relative paths, nul bytes, bad poll_seconds, unknown fields.
    for bad in [
        json!({"config_dir": "relative/path"}),
        json!({"config_dir": "/tmp/../etc"}),
        json!({"config_dir": "/tmp/bad\0path"}),
        json!({"poll_seconds": 10}),
        json!({"poll_seconds": 100_000}),
        json!({"unknown_key": true}),
    ] {
        assert!(runner.set_settings("heroic", &bad).is_err(), "{bad}");
    }

    // Ownership handoff is refused for local-only Heroic.
    assert!(runner.release("heroic", PEER).await.is_err());

    // Missing timestamp.json: poll succeeds cleanly with 0 events; test_connection reports missing.
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": cfg.to_str().unwrap()}),
        )
        .unwrap();
    let published = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(&store, &runner, "heroic", published.clone());
    run_round(&heroic, &ctx).await.unwrap();
    assert!(game_events(&store, "heroic").is_empty());
    assert_eq!(published.lock().unwrap().last().unwrap().state, State::Ok);

    let test_missing = runner
        .test_connection("heroic", &json!({"config_dir": cfg.to_str().unwrap()}))
        .await
        .unwrap();
    assert_eq!(
        test_missing,
        json!({"ok": false, "reason": "heroic_timestamp_missing", "game_count": null})
    );

    // Corrupt timestamp.json: poll degrades safely; test_connection reports invalid data.
    let ts_path = cfg.join("store/timestamp.json");
    fs::create_dir_all(ts_path.parent().unwrap()).unwrap();
    fs::write(&ts_path, b"{not valid json").unwrap();
    let err = run_round(&heroic, &ctx).await.unwrap_err();
    match err {
        PollError::Source(e) => {
            assert_eq!(e.reason, "heroic_invalid_data");
            assert!(e.degraded);
        }
        other => panic!("expected degraded SourceError, got {other:?}"),
    }
    let test_corrupt = runner.test_connection("heroic", &json!({})).await.unwrap();
    assert_eq!(
        test_corrupt,
        json!({"ok": false, "reason": "heroic_invalid_data", "game_count": null})
    );

    // Valid timestamp.json: test_connection returns exact valid game count.
    write_json(
        &ts_path,
        &json!({"app-a": {"totalPlayed": 10}, "app-b": {"totalPlayed": 0}}),
    );
    let test_ok = runner.test_connection("heroic", &json!({})).await.unwrap();
    assert_eq!(
        test_ok,
        json!({"ok": true, "reason": null, "game_count": 2})
    );
}

// ---- Lutris ----------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn lutris_baseline_delta_excludes_steam_and_is_readonly() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("lutris/pga.db");
    let writer = create_lutris_db(&db_path);
    writer
        .execute_batch(
            "INSERT INTO games (id, slug, name, runner, playtime, lastplayed) VALUES
                (1, 'synthetic-wine', 'Synthetic Wine RPG', 'wine', 1.5, 1763200000),
                (2, 'synthetic-dolphin', 'Synthetic Dolphin Racer', 'dolphin', 0.25, 1763200100),
                (3, 'steam-lower', 'Steam Lower', 'steam', 5.0, 1763200200),
                (4, 'steam-upper', 'Steam Upper', 'STEAM', 8.0, 1763200300),
                (5, 'steam-spaced', 'Steam Spaced', ' Steam ', 2.0, 1763200400),
                (6, 'zero-game', 'Unplayed Game', 'gog', 0.0, NULL),
                (7, 'neg-game', 'Negative Playtime', 'epic', -3.0, NULL),
                (8, 'null-runner', 'Native Linux Game', NULL, 2.0, 1763200500);",
        )
        .unwrap();

    // Keep writer connection open to verify read-only concurrent access without locking or writing.
    let mtime_before = fs::metadata(&db_path).unwrap().modified().unwrap();
    let size_before = fs::metadata(&db_path).unwrap().len();

    let store = storage(DEVICE);
    let runner = runner(&store);
    let lutris = Lutris::new();
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": db_path.to_str().unwrap(), "poll_seconds": 180}),
        )
        .unwrap();

    // test_connection counts non-Steam games only (id 1, 2, 6, 7, 8 -> 5 games).
    let test_ok = runner.test_connection("lutris", &json!({})).await.unwrap();
    assert_eq!(
        test_ok,
        json!({"ok": true, "reason": null, "game_count": 5})
    );

    let t0 = at();
    store.set_time(t0);
    let published = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(&store, &runner, "lutris", published.clone());

    // Round 1: initial baseline -> 0 events, only non-Steam positive games stored (1, 2, 8).
    run_round(&lutris, &ctx).await.unwrap();
    assert!(game_events(&store, "lutris").is_empty());
    assert_eq!(published.lock().unwrap().last().unwrap().state, State::Ok);
    let stored_games = store
        .db
        .settings_glob(&format!("{LUTRIS_GAME_PREFIX}*"), None, 100)
        .unwrap();
    assert_eq!(stored_games.len(), 3);
    assert_eq!(
        fs::metadata(&db_path).unwrap().modified().unwrap(),
        mtime_before
    );
    assert_eq!(fs::metadata(&db_path).unwrap().len(), size_before);

    // Round 2: playtime increases for wine (1.5h -> 2.0h = +1800s), dolphin (0.25h -> 0.5h = +900s),
    // and steam (5.0h -> 10.0h, must stay excluded!).
    writer
        .execute_batch(
            "UPDATE games SET playtime = 2.0 WHERE id = 1;
             UPDATE games SET playtime = 0.5 WHERE id = 2;
             UPDATE games SET playtime = 10.0 WHERE id = 3;",
        )
        .unwrap();
    let t1 = t0.checked_add_seconds(3600).unwrap();
    store.set_time(t1);
    run_round(&lutris, &ctx).await.unwrap();

    let events = game_events(&store, "lutris");
    assert_eq!(events.len(), 2);
    let wine = events
        .iter()
        .find(|e| e["dedup_key"] == "lutris:play:1:5400:7200")
        .expect("wine event");
    assert_eq!(wine["kind"], "span");
    assert_eq!(wine["type"], "game");
    assert_eq!(wine["source"], "lutris");
    assert_eq!(wine["title"], "Synthetic Wine RPG");
    assert_eq!(wine["duration_s"], 1800);
    assert_eq!(
        wine["started_at"],
        t1.checked_add_seconds(-1800).unwrap().timestamp()
    );
    assert_eq!(wine["meta"]["lutris_id"], 1);
    assert_eq!(wine["meta"]["slug"], "synthetic-wine");
    assert_eq!(wine["meta"]["runner"], "wine");
    assert_eq!(wine["meta"]["timing"], "estimated");
    assert_eq!(wine["meta"]["estimated"], true);
    assert_eq!(wine["meta"]["observed_from"], t0.timestamp());
    assert_eq!(wine["meta"]["observed_until"], t1.timestamp());
    assert_eq!(wine["meta"]["playtime_before_seconds"], 5400);
    assert_eq!(wine["meta"]["playtime_after_seconds"], 7200);

    let dolphin = events
        .iter()
        .find(|e| e["dedup_key"] == "lutris:play:2:900:1800")
        .expect("dolphin event");
    assert_eq!(dolphin["title"], "Synthetic Dolphin Racer");
    assert_eq!(dolphin["duration_s"], 900);
    assert_eq!(dolphin["meta"]["runner"], "dolphin");

    // Round 3: unchanged DB -> 0 new events (idempotent).
    let t2 = t1.checked_add_seconds(600).unwrap();
    store.set_time(t2);
    run_round(&lutris, &ctx).await.unwrap();
    assert_eq!(game_events(&store, "lutris").len(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn lutris_pause_disable_never_store_purge_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("lutris/pga.db");
    let writer = create_lutris_db(&db_path);
    writer
        .execute_batch(
            "INSERT INTO games (id, slug, name, runner, playtime, lastplayed) VALUES
                (10, 'visible-game', 'Visible Game', 'wine', 1.0, 1763200000),
                (11, 'hidden-game', 'Hidden Game', 'gog', 1.0, 1763200000);",
        )
        .unwrap();

    let store = storage(DEVICE);
    let runner = runner(&store);
    let lutris = Lutris::new();

    // Validation & ownership transfer refusal.
    for bad in [
        json!({"db_path": "lutris/pga.db"}),
        json!({"db_path": "/tmp/../pga.db"}),
        json!({"db_path": "/tmp/bad\0.db"}),
        json!({"poll_seconds": 29}),
        json!({"poll_seconds": 86_401}),
        json!({"extra": 1}),
    ] {
        assert!(runner.set_settings("lutris", &bad).is_err(), "{bad}");
    }
    assert!(runner.release("lutris", PEER).await.is_err());

    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": db_path.to_str().unwrap()}),
        )
        .unwrap();
    let t0 = at();
    store.set_time(t0);
    let published = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(&store, &runner, "lutris", published.clone());
    run_round(&lutris, &ctx).await.unwrap();
    assert!(game_events(&store, "lutris").is_empty());

    // Pause overlap -> rebaseline only, 0 events.
    store.set_time(t0.checked_add_seconds(120).unwrap());
    store.ingest.pause(Some(5)).unwrap();
    store.set_time(t0.checked_add_seconds(600).unwrap());
    store.ingest.resume().unwrap();
    writer
        .execute_batch("UPDATE games SET playtime = 2.0 WHERE id IN (10, 11);")
        .unwrap();
    run_round(&lutris, &ctx).await.unwrap();
    assert!(game_events(&store, "lutris").is_empty());

    // Disable -> re-enable -> rebaseline only, 0 events.
    runner
        .set_settings("lutris", &json!({"enabled": false}))
        .unwrap();
    runner
        .set_settings("lutris", &json!({"enabled": true}))
        .unwrap();
    let ctx = context(&store, &runner, "lutris", published.clone());
    store.set_time(t0.checked_add_seconds(1200).unwrap());
    writer
        .execute_batch("UPDATE games SET playtime = 2.5 WHERE id IN (10, 11);")
        .unwrap();
    run_round(&lutris, &ctx).await.unwrap();
    assert!(game_events(&store, "lutris").is_empty());

    // Never-store rule blocks "Hidden Game" and deletes its game state.
    store.ingest.add_store_rule("game", "Hidden Game").unwrap();
    store.set_time(t0.checked_add_seconds(3600).unwrap());
    writer
        .execute_batch("UPDATE games SET playtime = 3.0 WHERE id IN (10, 11);")
        .unwrap();
    run_round(&lutris, &ctx).await.unwrap();
    let events = game_events(&store, "lutris");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["dedup_key"], "lutris:play:10:9000:10800");
    let keys = store
        .db
        .settings_glob(&format!("{LUTRIS_GAME_PREFIX}*"), None, 100)
        .unwrap();
    assert_eq!(keys.len(), 1);

    // Purge wipes events and internal state keys.
    let deleted = runner.purge("lutris").unwrap();
    assert_eq!(deleted, 1);
    assert!(game_events(&store, "lutris").is_empty());
    assert!(store
        .db
        .settings_glob("source:lutris:*", None, 100)
        .unwrap()
        .is_empty());
    assert!(store
        .db
        .read(|c| c.setting_json(LUTRIS_STATE))
        .unwrap()
        .is_none());

    // Missing DB: poll succeeds cleanly with 0 events; test_connection reports missing.
    let missing = dir.path().join("does-not-exist/pga.db");
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": missing.to_str().unwrap()}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "lutris", published.clone());
    run_round(&lutris, &ctx).await.unwrap();
    assert_eq!(published.lock().unwrap().last().unwrap().state, State::Ok);
    assert_eq!(
        runner.test_connection("lutris", &json!({})).await.unwrap(),
        json!({"ok": false, "reason": "lutris_db_not_found", "game_count": null})
    );

    // Corrupt file: poll degrades cleanly; test_connection reports invalid DB.
    let corrupt = dir.path().join("corrupt.db");
    fs::write(&corrupt, b"definitely not sqlite").unwrap();
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": corrupt.to_str().unwrap()}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "lutris", published.clone());
    let err = run_round(&lutris, &ctx).await.unwrap_err();
    match err {
        PollError::Source(e) => {
            assert_eq!(e.reason, "lutris_invalid_db");
            assert!(e.degraded);
        }
        other => panic!("expected degraded SourceError, got {other:?}"),
    }
    assert_eq!(
        runner.test_connection("lutris", &json!({})).await.unwrap(),
        json!({"ok": false, "reason": "lutris_invalid_db", "game_count": null})
    );
}

#[tokio::test(flavor = "current_thread")]
async fn write_ahead_pending_event_replays_cleanly_for_heroic_and_lutris() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("heroic");
    let ts_path = cfg.join("store/timestamp.json");
    write_json(&ts_path, &json!({"h1": {"totalPlayed": 40}}));

    let db_path = dir.path().join("lutris/pga.db");
    let writer = create_lutris_db(&db_path);
    writer
        .execute_batch(
            "INSERT INTO games (id, slug, name, runner, playtime, lastplayed) \
             VALUES (7, 'w7', 'Wal Game', 'wine', 2.0, 1763200000);",
        )
        .unwrap();

    let store = storage(DEVICE);
    let runner = runner(&store);
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": cfg.to_str().unwrap()}),
        )
        .unwrap();
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": db_path.to_str().unwrap()}),
        )
        .unwrap();

    let t0 = at();
    store.set_time(t0);
    let published = Arc::new(Mutex::new(Vec::new()));
    let heroic = Heroic::new();
    let lutris = Lutris::new();

    // First pass: baseline both.
    run_round(
        &heroic,
        &context(&store, &runner, "heroic", published.clone()),
    )
    .await
    .unwrap();
    run_round(
        &lutris,
        &context(&store, &runner, "lutris", published.clone()),
    )
    .await
    .unwrap();

    // Simulate a crash right after write-ahead pending_event was saved before submit_events.
    let t1 = t0.checked_add_seconds(1800).unwrap();
    let h_key = store
        .db
        .settings_glob(&format!("{HEROIC_GAME_PREFIX}*"), None, 10)
        .unwrap()[0]
        .0
        .clone();
    let h_pending = json!({
        "kind": "span", "type": "game", "source": "heroic",
        "device_id": DEVICE, "dedup_key": "heroic:play:h1:40:50",
        "title": "h1", "started_at": t1.checked_add_seconds(-600).unwrap().json(),
        "duration_s": 600,
        "meta": {
            "app_name": "h1", "platform": "heroic", "timing": "estimated", "estimated": true,
            "observed_from": t0.timestamp(), "observed_until": t1.timestamp(),
            "playtime_before_minutes": 40, "playtime_after_minutes": 50
        }
    });
    store
        .db
        .transaction(|c| {
            c.put_setting_json(
                &h_key,
                &json!({
                    "total": 50, "observed_at": t1.timestamp(),
                    "app_name": "h1", "title": "h1", "platform": "heroic",
                    "pending_event": h_pending,
                }),
            )?;
            let l_pending = json!({
                "kind": "span", "type": "game", "source": "lutris",
                "device_id": DEVICE, "dedup_key": "lutris:play:7:7200:9000",
                "title": "Wal Game", "started_at": t1.checked_add_seconds(-1800).unwrap().json(),
                "duration_s": 1800,
                "meta": {
                    "lutris_id": 7, "slug": "w7", "runner": "wine",
                    "timing": "estimated", "estimated": true,
                    "observed_from": t0.timestamp(), "observed_until": t1.timestamp(),
                    "playtime_before_seconds": 7200, "playtime_after_seconds": 9000
                }
            });
            c.put_setting_json(
                &format!("{LUTRIS_GAME_PREFIX}0000000007"),
                &json!({
                    "total_s": 9000, "observed_at": t1.timestamp(),
                    "lutris_id": 7, "slug": "w7", "name": "Wal Game", "runner": "wine",
                    "pending_event": l_pending,
                }),
            )
        })
        .unwrap();

    // Next poll replays the pending events AND records subsequent deltas.
    let t2 = t1.checked_add_seconds(1800).unwrap();
    store.set_time(t2);
    write_json(&ts_path, &json!({"h1": {"totalPlayed": 55}}));
    writer
        .execute_batch("UPDATE games SET playtime = 3.0 WHERE id = 7;")
        .unwrap();
    run_round(
        &heroic,
        &context(&store, &runner, "heroic", published.clone()),
    )
    .await
    .unwrap();
    run_round(&lutris, &context(&store, &runner, "lutris", published))
        .await
        .unwrap();

    let h_events = game_events(&store, "heroic");
    assert_eq!(h_events.len(), 2);
    assert_eq!(h_events[0]["dedup_key"], "heroic:play:h1:40:50");
    assert_eq!(h_events[1]["dedup_key"], "heroic:play:h1:50:55");

    let l_events = game_events(&store, "lutris");
    assert_eq!(l_events.len(), 2);
    assert_eq!(l_events[0]["dedup_key"], "lutris:play:7:7200:9000");
    assert_eq!(l_events[1]["dedup_key"], "lutris:play:7:9000:10800");
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn heroic_and_lutris_reject_symlinks_and_fifos_without_blocking() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Duration;

    let mkfifo = |path: &Path| {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let c = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated path inside a private tempdir.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    };

    let dir = tempfile::tempdir().unwrap();
    let store = storage(DEVICE);
    let runner = runner(&store);
    let published = Arc::new(Mutex::new(Vec::new()));

    // 1) Heroic: symlink timestamp.json is refused.
    let h_sym = dir.path().join("heroic_sym");
    let real_ts = dir.path().join("outside_timestamp.json");
    write_json(&real_ts, &json!({"g1": {"totalPlayed": 50}}));
    fs::create_dir_all(h_sym.join("store")).unwrap();
    std::os::unix::fs::symlink(&real_ts, h_sym.join("store/timestamp.json")).unwrap();
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": h_sym.to_str().unwrap()}),
        )
        .unwrap();
    let heroic = Heroic::new();
    let ctx = context(&store, &runner, "heroic", published.clone());
    let err = run_round(&heroic, &ctx).await.unwrap_err();
    match err {
        PollError::Source(e) => assert_eq!(e.reason, "heroic_invalid_data"),
        other => panic!("expected heroic_invalid_data on symlink, got {other:?}"),
    }

    // 2) Heroic: FIFO timestamp.json returns promptly without blocking the pool.
    let h_fifo = dir.path().join("heroic_fifo");
    mkfifo(&h_fifo.join("store/timestamp.json"));
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": h_fifo.to_str().unwrap()}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "heroic", published.clone());
    let res = tokio::time::timeout(Duration::from_secs(2), run_round(&heroic, &ctx))
        .await
        .expect("FIFO timestamp.json must never block");
    match res.unwrap_err() {
        PollError::Source(e) => assert_eq!(e.reason, "heroic_invalid_data"),
        other => panic!("expected heroic_invalid_data on FIFO, got {other:?}"),
    }

    // 3) Heroic: FIFO in optional catalog metadata is skipped without blocking.
    let h_cat = dir.path().join("heroic_cat_fifo");
    write_json(
        &h_cat.join("store/timestamp.json"),
        &json!({"app-1": {"totalPlayed": 10}}),
    );
    mkfifo(&h_cat.join("gog_store/installed.json"));
    runner
        .set_settings(
            "heroic",
            &json!({"enabled": true, "config_dir": h_cat.to_str().unwrap()}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "heroic", published.clone());
    tokio::time::timeout(Duration::from_secs(2), run_round(&heroic, &ctx))
        .await
        .expect("FIFO catalog metadata must never block")
        .unwrap();

    // 4) Lutris: symlink pga.db is refused.
    let real_db = dir.path().join("outside_pga.db");
    let _conn = create_lutris_db(&real_db);
    let link_db = dir.path().join("link_pga.db");
    std::os::unix::fs::symlink(&real_db, &link_db).unwrap();
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": link_db.to_str().unwrap()}),
        )
        .unwrap();
    let lutris = Lutris::new();
    let ctx = context(&store, &runner, "lutris", published.clone());
    match run_round(&lutris, &ctx).await.unwrap_err() {
        PollError::Source(e) => assert_eq!(e.reason, "lutris_invalid_db"),
        other => panic!("expected lutris_invalid_db on symlink, got {other:?}"),
    }

    // 5) Lutris: FIFO pga.db returns promptly without blocking.
    let fifo_db = dir.path().join("fifo_pga.db");
    mkfifo(&fifo_db);
    runner
        .set_settings(
            "lutris",
            &json!({"enabled": true, "db_path": fifo_db.to_str().unwrap()}),
        )
        .unwrap();
    let ctx = context(&store, &runner, "lutris", published);
    let res = tokio::time::timeout(Duration::from_secs(2), run_round(&lutris, &ctx))
        .await
        .expect("FIFO pga.db must never block");
    match res.unwrap_err() {
        PollError::Source(e) => assert_eq!(e.reason, "lutris_invalid_db"),
        other => panic!("expected lutris_invalid_db on FIFO, got {other:?}"),
    }
}
