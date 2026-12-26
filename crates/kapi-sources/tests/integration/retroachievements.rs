//! RetroAchievements cloud collector integration tests (100% synthetic `Transport`, temp vault).
//! Covers: recently played games, achievements (softcore & hardcore), per-round progress budget,
//! deduplication, 401/429/5xx error & backoff handling, never-store rules, purge, and ownership handoff.
use crate::support;

use kapi_model::Utc;
use kapi_sources::retroachievements::{RetroAchievements, GAME_PREFIX, SECRET_NAME, STATE_KEY};
use kapi_sources::runner::run_round;
use kapi_sources::source::{Sleeper, SourceContext, SourceStatus, State};
use kapi_sources::{default_sources, SourceRunner};
use kapi_store::ownership;
use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use support::*;

fn instant() -> Sleeper {
    Arc::new(|_| Box::pin(async {}))
}

fn make_ctx(
    store: &Storage,
    transport: Arc<dyn kapi_sources::Transport>,
    settings: kapi_sources::Settings,
    statuses: Arc<Mutex<Vec<SourceStatus>>>,
) -> SourceContext {
    SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings,
        clock: store.clock.clone(),
        transport,
        publish: Arc::new(move |s| statuses.lock().unwrap().push(s)),
        active: Arc::new(AtomicBool::new(true)),
        sleep: instant(),
    }
}

fn events(store: &Storage) -> Vec<kapi_model::Event> {
    kapi_store::queries::timeline(
        &store.db,
        &kapi_store::queries::Timeline {
            limit: Some(200),
            ..Default::default()
        },
        None,
    )
    .map(|(list, _)| list)
    .unwrap()
}

fn configure_ra(store: &Storage, transport: Arc<dyn kapi_sources::Transport>) -> SourceRunner {
    let runner = SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        instant(),
        default_sources(),
    );
    runner
        .set_settings(
            "retroachievements",
            &json!({
                "enabled": true,
                "username": "Retro_Hero",
                "api_key": "synthetic_ra_key_abc123",
                "poll_seconds": 300,
            }),
        )
        .unwrap();
    runner
}

#[tokio::test]
async fn settings_validation_and_secret_protection() {
    let store = storage(DEVICE);
    let transport: Arc<dyn kapi_sources::Transport> = Func::new(|_, _| (200, json!([])));
    let runner = SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        instant(),
        default_sources(),
    );

    // Enabled without username fails
    assert!(runner
        .set_settings("retroachievements", &json!({"enabled": true}))
        .is_err());
    // Invalid username characters fail
    for bad in ["has space", "bad-dash", "türkçe", &"a".repeat(65)] {
        assert!(
            runner
                .set_settings(
                    "retroachievements",
                    &json!({"enabled": true, "username": bad})
                )
                .is_err(),
            "{bad}"
        );
    }
    // Invalid poll_seconds fails
    for bad_poll in [59, 86_401] {
        assert!(runner
            .set_settings(
                "retroachievements",
                &json!({"enabled": false, "poll_seconds": bad_poll})
            )
            .is_err());
    }
    // Valid settings hide api_key and expose api_key_set
    let public = runner
        .set_settings(
            "retroachievements",
            &json!({
                "enabled": true,
                "username": "Player_One",
                "api_key": "secret_ra_value",
                "poll_seconds": 600,
            }),
        )
        .unwrap();
    assert_eq!(public["enabled"], true);
    assert_eq!(public["username"], "Player_One");
    assert_eq!(public["poll_seconds"], 600);
    assert_eq!(public["api_key_set"], true);
    assert!(!public.to_string().contains("secret_ra_value"));
    assert!(store.db.has_secret(SECRET_NAME).unwrap());
}

#[tokio::test]
async fn collects_recent_games_achievements_caps_progress_and_dedups() {
    let store = storage(DEVICE);
    let progress_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls_ref = progress_calls.clone();

    // 4 games with achievements -> round 1 fetches progress for at most 3, round 2 finishes the 4th
    let transport: Arc<dyn kapi_sources::Transport> = Func::new(move |req, _| {
        match req.url.path() {
            "/API/API_GetUserRecentlyPlayedGames.php" => (
                200,
                json!([
                    {"GameID": 1, "Title": "Chrono Trigger", "ConsoleName": "SNES",
                     "LastPlayed": "2026-11-15 12:00:00", "NumAchieved": 2, "NumPossibleAchievements": 50},
                    {"GameID": 2, "Title": "Super Metroid", "ConsoleName": "SNES",
                     "LastPlayed": "2026-11-15 11:00:00", "NumAchieved": 1, "NumPossibleAchievements": 40},
                    {"GameID": 3, "Title": "EarthBound", "ConsoleName": "SNES",
                     "LastPlayed": "2026-11-15 10:00:00", "NumAchieved": 1, "NumPossibleAchievements": 30},
                    {"GameID": 4, "Title": "Castlevania", "ConsoleName": "NES",
                     "LastPlayed": "2026-11-15 09:00:00", "NumAchieved": 1, "NumPossibleAchievements": 20},
                ]),
            ),
            "/API/API_GetGameInfoAndUserProgress.php" => {
                let gid = req
                    .url
                    .query_pairs()
                    .find(|(k, _)| k == "g")
                    .unwrap()
                    .1
                    .into_owned();
                calls_ref.lock().unwrap().push(gid.clone());
                match gid.as_str() {
                    "1" => (
                        200,
                        json!({
                            "ID": 1,
                            "Achievements": {
                                "101": {"ID": 101, "Title": "Millennial Fair", "Points": 5, "DateEarned": "2026-11-15 11:50:00"},
                                "102": {"ID": 102, "Title": "Lavos Defeated", "Points": 25, "DateEarned": "2026-11-15 11:55:00", "DateEarnedHardcore": "2026-11-15 11:56:00"},
                                "103": {"ID": 103, "Title": "Locked One", "Points": 50}
                            }
                        }),
                    ),
                    id => (
                        200,
                        json!({
                            "ID": id.parse::<u64>().unwrap(),
                            "Achievements": {
                                "200": {"ID": 200, "Title": format!("First Win {id}"), "Points": 10, "DateEarnedHardcore": "2026-11-15 08:30:00"}
                            }
                        }),
                    ),
                }
            }
            other => panic!("unexpected path {other}"),
        }
    });

    let runner = configure_ra(&store, transport.clone());
    let source = RetroAchievements::new();
    let settings = runner.settings("retroachievements").unwrap();
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let ctx = make_ctx(&store, transport.clone(), settings, statuses.clone());

    // Round 1: 4 play events + achievements for first 3 games (2 + 1 + 1 = 4 achievements)
    run_round(&source, &ctx).await.unwrap();
    assert_eq!(progress_calls.lock().unwrap().len(), 3);
    assert_eq!(
        statuses.lock().unwrap().last().unwrap().state,
        State::Degraded
    );
    assert_eq!(
        statuses.lock().unwrap().last().unwrap().reason.as_deref(),
        Some("retroachievements_progress_pending")
    );
    let evs = events(&store);
    assert_eq!(evs.len(), 8);

    // Check play event fields
    let ct_play = evs
        .iter()
        .find(|e| e.event_type == kapi_model::EventType::Game && e.title == "Chrono Trigger")
        .unwrap();
    assert_eq!(ct_play.kind, kapi_model::EventKind::Instant);
    assert_eq!(ct_play.subtitle.as_deref(), Some("SNES"));
    assert_eq!(ct_play.meta["ra_game_id"], 1);
    assert_eq!(ct_play.meta["console"], "SNES");
    assert_eq!(ct_play.meta["num_achieved"], 2);
    assert_eq!(ct_play.meta["num_possible"], 50);

    // Check hardcore vs softcore achievements
    let soft = evs.iter().find(|e| e.title == "Millennial Fair").unwrap();
    assert_eq!(soft.meta["hardcore"], false);
    assert_eq!(soft.meta["points"], 5);
    assert_eq!(soft.subtitle.as_deref(), Some("Chrono Trigger"));
    let hard = evs.iter().find(|e| e.title == "Lavos Defeated").unwrap();
    assert_eq!(hard.meta["hardcore"], true);
    assert_eq!(hard.meta["points"], 25);

    // Round 2: finishes game 4 progress; no duplicate play or achievement events
    run_round(&source, &ctx).await.unwrap();
    assert_eq!(progress_calls.lock().unwrap().len(), 4);
    assert_eq!(statuses.lock().unwrap().last().unwrap().state, State::Ok);
    assert_eq!(events(&store).len(), 9);

    // Round 3: unchanged data -> zero progress requests, still 9 events
    run_round(&source, &ctx).await.unwrap();
    assert_eq!(progress_calls.lock().unwrap().len(), 4);
    assert_eq!(events(&store).len(), 9);
}

#[tokio::test]
async fn errors_401_429_retry_after_and_5xx_backoff() {
    let store = storage(DEVICE);
    let mode = Arc::new(Mutex::new(401u16));
    let mode_ref = mode.clone();
    let seen = Arc::new(Mutex::new(0usize));
    let seen_ref = seen.clone();

    struct StatusTransport {
        mode: Arc<Mutex<u16>>,
        seen: Arc<Mutex<usize>>,
    }
    impl kapi_sources::Transport for StatusTransport {
        fn send(
            &self,
            _request: kapi_sources::http::Request,
        ) -> kapi_sources::http::BoxFuture<
            '_,
            Result<kapi_sources::http::Response, kapi_sources::http::TransportError>,
        > {
            let status = *self.mode.lock().unwrap();
            *self.seen.lock().unwrap() += 1;
            Box::pin(async move {
                let mut headers = kapi_sources::http::Headers::new();
                if status == 429 {
                    headers.insert("retry-after", "120");
                }
                struct Empty;
                impl kapi_sources::http::Body for Empty {
                    fn next_chunk(
                        &mut self,
                    ) -> kapi_sources::http::BoxFuture<
                        '_,
                        Result<Option<Vec<u8>>, kapi_sources::http::TransportError>,
                    > {
                        Box::pin(async { Ok(None) })
                    }
                    fn close(&mut self) -> kapi_sources::http::BoxFuture<'_, ()> {
                        Box::pin(async {})
                    }
                }
                Ok(kapi_sources::http::Response {
                    status,
                    headers,
                    body: Box::new(Empty),
                })
            })
        }
    }

    let transport: Arc<dyn kapi_sources::Transport> = Arc::new(StatusTransport {
        mode: mode_ref,
        seen: seen_ref,
    });
    let runner = configure_ra(&store, transport.clone());
    let source = RetroAchievements::new();
    let settings = runner.settings("retroachievements").unwrap();
    let ctx = make_ctx(&store, transport.clone(), settings, Arc::default());

    // 401 -> retroachievements_access_denied (no backoff)
    let err = run_round(&source, &ctx).await.unwrap_err();
    assert_eq!(
        format!("{err:?}"),
        r#"Source(SourceError { reason: "retroachievements_access_denied", unreachable: false, degraded: false })"#
    );

    // 429 -> retroachievements_rate_limited, then backoff until Retry-After (120s) elapses
    *mode.lock().unwrap() = 429;
    let err = run_round(&source, &ctx).await.unwrap_err();
    assert!(format!("{err:?}").contains("retroachievements_rate_limited"));
    let count_after_429 = *seen.lock().unwrap();
    let err = run_round(&source, &ctx).await.unwrap_err();
    assert!(format!("{err:?}").contains("retroachievements_backoff"));
    assert_eq!(
        *seen.lock().unwrap(),
        count_after_429,
        "no request during backoff"
    );

    // Advance past 120s -> 503 triggers exponential backoff
    store.set_time(at().checked_add_seconds(121).unwrap());
    *mode.lock().unwrap() = 503;
    let err = run_round(&source, &ctx).await.unwrap_err();
    assert!(format!("{err:?}").contains("retroachievements_unavailable"));
    let count_after_503 = *seen.lock().unwrap();
    assert_eq!(count_after_503, count_after_429 + 1);
    let err = run_round(&source, &ctx).await.unwrap_err();
    assert!(format!("{err:?}").contains("retroachievements_backoff"));
    assert_eq!(*seen.lock().unwrap(), count_after_503);
}

#[tokio::test]
async fn never_store_and_purge_wipe_state_and_events() {
    let store = storage(DEVICE);
    let progress_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls_ref = progress_calls.clone();

    let transport: Arc<dyn kapi_sources::Transport> = Func::new(move |req, _| {
        match req.url.path() {
            "/API/API_GetUserRecentlyPlayedGames.php" => (
                200,
                json!([
                    {"GameID": 10, "Title": "Secret Game", "ConsoleName": "SNES",
                     "LastPlayed": "2026-11-15 12:00:00", "NumAchieved": 3, "NumPossibleAchievements": 10},
                    {"GameID": 20, "Title": "Public Game", "ConsoleName": "GBA",
                     "LastPlayed": "2026-11-15 12:05:00", "NumAchieved": 1, "NumPossibleAchievements": 10},
                ]),
            ),
            "/API/API_GetGameInfoAndUserProgress.php" => {
                let gid = req
                    .url
                    .query_pairs()
                    .find(|(k, _)| k == "g")
                    .unwrap()
                    .1
                    .into_owned();
                calls_ref.lock().unwrap().push(gid);
                (
                    200,
                    json!({
                        "ID": 20,
                        "Achievements": {
                            "1": {"ID": 1, "Title": "Start", "Points": 5, "DateEarned": "2026-11-15 12:04:00"}
                        }
                    }),
                )
            }
            other => panic!("unexpected {other}"),
        }
    });

    store.ingest.add_store_rule("game", "Secret Game").unwrap();
    let runner = configure_ra(&store, transport.clone());
    let source = RetroAchievements::new();
    let settings = runner.settings("retroachievements").unwrap();
    let ctx = make_ctx(&store, transport.clone(), settings, Arc::default());

    run_round(&source, &ctx).await.unwrap();
    // Never-stored game never queried for progress, has no state, and no events
    assert_eq!(*progress_calls.lock().unwrap(), ["20"]);
    assert!(store
        .db
        .read(|c| c.setting_json(&format!("{GAME_PREFIX}{:010}", 10)))
        .unwrap()
        .is_none());
    assert!(store
        .db
        .read(|c| c.setting_json(&format!("{GAME_PREFIX}{:010}", 20)))
        .unwrap()
        .is_some());
    assert_eq!(events(&store).len(), 2);

    // Purge wipes events + all source:retroachievements:* state keys
    let deleted = runner.purge("retroachievements").unwrap();
    assert_eq!(deleted, 2);
    assert!(events(&store).is_empty());
    assert!(store
        .db
        .read(|c| c.setting_json(STATE_KEY))
        .unwrap()
        .is_none());
    assert!(!store
        .db
        .has_setting_glob(&format!("{GAME_PREFIX}*"))
        .unwrap());
}

#[tokio::test]
async fn ownership_handoff_transfers_baselines_without_secrets_and_server_may_own() {
    assert!(ownership::server_may_own("retroachievements"));
    let a = storage(DEVICE);
    let b = storage(PEER);

    let transport: Arc<dyn kapi_sources::Transport> = Func::new(|req, _| match req.url.path() {
        "/API/API_GetUserRecentlyPlayedGames.php" => (
            200,
            json!([{
                "GameID": 77,
                "Title": "Mega Man X",
                "ConsoleName": "SNES",
                "LastPlayed": "2026-11-15 12:00:00",
                "NumAchieved": 1,
                "NumPossibleAchievements": 20
            }]),
        ),
        "/API/API_GetGameInfoAndUserProgress.php" => (
            200,
            json!({
                "ID": 77,
                "Achievements": {
                    "7": {"ID": 7, "Title": "Chill Penguin", "Points": 10, "DateEarned": "2026-11-15 11:55:00"}
                }
            }),
        ),
        other => panic!("unexpected {other}"),
    });

    let runner_a = configure_ra(&a, transport.clone());
    let source_a = RetroAchievements::new();
    let settings_a = runner_a.settings("retroachievements").unwrap();
    let ctx_a = make_ctx(&a, transport.clone(), settings_a, Arc::default());
    run_round(&source_a, &ctx_a).await.unwrap();
    assert_eq!(events(&a).len(), 2);

    // Release from A to B: secret is wiped on A and absent from handoff record
    let record = runner_a.release("retroachievements", PEER).await.unwrap();
    assert!(!record.to_string().contains("synthetic_ra_key_abc123"));
    assert!(!a.db.has_secret(SECRET_NAME).unwrap());
    assert_eq!(record["cursor"]["games"].as_array().unwrap().len(), 1);
    assert_eq!(record["cursor"]["games"][0]["game_id"], 77);

    // Claim on B
    let runner_b = SourceRunner::new(
        b.db.clone(),
        b.ingest.clone(),
        b.clock.clone(),
        transport.clone(),
        instant(),
        default_sources(),
    );
    runner_b.claim("retroachievements", &record).await.unwrap();

    // Connecting with a different username is refused
    assert!(runner_b
        .set_settings(
            "retroachievements",
            &json!({"enabled": true, "username": "Other_User", "api_key": "new_key"}),
        )
        .is_err());

    // Connecting with the handed-over account (case-insensitive) succeeds and restores baseline
    runner_b
        .set_settings(
            "retroachievements",
            &json!({"enabled": true, "username": "retro_hero", "api_key": "new_key"}),
        )
        .unwrap();
    let source_b = RetroAchievements::new();
    let settings_b = runner_b.settings("retroachievements").unwrap();
    let ctx_b = make_ctx(&b, transport.clone(), settings_b, Arc::default());
    // Polling identical state on B emits 0 duplicate events because baselines were restored!
    run_round(&source_b, &ctx_b).await.unwrap();
    assert!(events(&b).is_empty());

    // Only when LastPlayed advances does B emit a new play event
    let newer_transport: Arc<dyn kapi_sources::Transport> = Func::new(|_, _| {
        (
            200,
            json!([{
                "GameID": 77,
                "Title": "Mega Man X",
                "ConsoleName": "SNES",
                "LastPlayed": "2026-11-15 12:25:00",
                "NumAchieved": 1,
                "NumPossibleAchievements": 20
            }]),
        )
    });
    b.set_time(Utc::from_civil(2026, 11, 15, 12, 30, 0, 0).unwrap());
    let ctx_b2 = make_ctx(
        &b,
        newer_transport,
        runner_b.settings("retroachievements").unwrap(),
        Arc::default(),
    );
    run_round(&source_b, &ctx_b2).await.unwrap();
    assert_eq!(events(&b).len(), 1);
    assert_eq!(events(&b)[0].title, "Mega Man X");
}

#[tokio::test]
async fn rebaseline_after_disable_silently_advances_achievement_baseline() {
    let store = storage(DEVICE);
    let progress_calls = Arc::new(Mutex::new(0usize));
    let calls_ref = progress_calls.clone();
    let stage = Arc::new(Mutex::new(0u8));
    let stage_ref = stage.clone();

    let transport: Arc<dyn kapi_sources::Transport> = Func::new(move |req, _| {
        let cur = *stage_ref.lock().unwrap();
        match req.url.path() {
            "/API/API_GetUserRecentlyPlayedGames.php" => {
                if cur == 0 {
                    (
                        200,
                        json!([{
                            "GameID": 55,
                            "Title": "Super Metroid",
                            "ConsoleName": "SNES",
                            "LastPlayed": "2026-11-15 12:00:00",
                            "NumAchieved": 1,
                            "NumPossibleAchievements": 40
                        }]),
                    )
                } else {
                    (
                        200,
                        json!([{
                            "GameID": 55,
                            "Title": "Super Metroid",
                            "ConsoleName": "SNES",
                            "LastPlayed": "2026-11-15 14:00:00",
                            "NumAchieved": 3,
                            "NumPossibleAchievements": 40
                        }]),
                    )
                }
            }
            "/API/API_GetGameInfoAndUserProgress.php" => {
                *calls_ref.lock().unwrap() += 1;
                (
                    200,
                    json!({
                        "ID": 55,
                        "Achievements": {
                            "1": {"ID": 1, "Title": "Crateria", "Points": 5, "DateEarned": "2026-11-15 11:55:00"}
                        }
                    }),
                )
            }
            other => panic!("unexpected {other}"),
        }
    });

    let runner = configure_ra(&store, transport.clone());
    let source = RetroAchievements::new();
    let ctx = make_ctx(
        &store,
        transport.clone(),
        runner.settings("retroachievements").unwrap(),
        Arc::default(),
    );

    // Initial poll records 1 play event + 1 achievement event.
    run_round(&source, &ctx).await.unwrap();
    assert_eq!(*progress_calls.lock().unwrap(), 1);
    assert_eq!(events(&store).len(), 2);

    // Disable and re-enable (configure sets rebaseline = true in STATE_KEY).
    runner
        .set_settings(
            "retroachievements",
            &json!({"enabled": false, "username": "Retro_Hero", "poll_seconds": 300}),
        )
        .unwrap();
    let state_after_disable = store
        .db
        .read(|c| c.setting_json(STATE_KEY))
        .unwrap()
        .unwrap();
    assert_eq!(state_after_disable["rebaseline"], true);
    runner
        .set_settings(
            "retroachievements",
            &json!({"enabled": true, "username": "Retro_Hero", "poll_seconds": 300}),
        )
        .unwrap();

    // Advance both last_played and num_achieved while disabled.
    *stage.lock().unwrap() = 1;
    store.set_time(Utc::from_civil(2026, 11, 15, 14, 10, 0, 0).unwrap());
    let ctx2 = make_ctx(
        &store,
        transport,
        runner.settings("retroachievements").unwrap(),
        Arc::default(),
    );
    run_round(&source, &ctx2).await.unwrap();

    // Neither play nor achievements earned while disabled are recorded or fetched.
    assert_eq!(*progress_calls.lock().unwrap(), 1);
    assert_eq!(events(&store).len(), 2);
    let game_state = store
        .db
        .read(|c| c.setting_json(&format!("{GAME_PREFIX}{:010}", 55)))
        .unwrap()
        .unwrap();
    assert_eq!(game_state["num_achieved"], 3);
    assert_eq!(game_state["achievements_synced"], 3);
    let state_after_rebaseline = store
        .db
        .read(|c| c.setting_json(STATE_KEY))
        .unwrap()
        .unwrap();
    assert_eq!(state_after_rebaseline["rebaseline"], false);

    // Next normal poll sees no pending achievements and makes no progress call.
    run_round(&source, &ctx2).await.unwrap();
    assert_eq!(*progress_calls.lock().unwrap(), 1);
    assert_eq!(events(&store).len(), 2);
}
