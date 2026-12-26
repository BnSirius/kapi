//! R5b birim testleri: Trakt cihaz-kodu/token akışı, Steam F07 (never-store), Hardcover.
//! Yapay sahte aktarım; gerçek ağ/servis yok.
use crate::support;

use kapi_model::Utc;
use kapi_sources::error::RunnerError;
use kapi_sources::hardcover::Hardcover;
use kapi_sources::runner::run_round;
use kapi_sources::source::Sleeper;
use kapi_sources::steam::{Steam, GAME_PREFIX, STATE_KEY};
use kapi_sources::trakt::Trakt;
use kapi_sources::{Source, SourceContext, SourceRunner};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use support::*;

fn instant() -> Sleeper {
    Arc::new(|_| Box::pin(async {}))
}

struct Rig {
    s: Storage,
    runner: SourceRunner,
    transport: Arc<Func>,
}
fn rig(name: &str, source: Arc<dyn Source>, settings: Value, transport: Arc<Func>) -> Rig {
    let s = storage(DEVICE);
    let runner = SourceRunner::new(
        s.db.clone(),
        s.ingest.clone(),
        s.clock.clone(),
        transport.clone(),
        instant(),
        vec![source],
    );
    runner.set_settings(name, &settings).unwrap();
    Rig {
        s,
        runner,
        transport,
    }
}
fn ctx(r: &Rig, name: &str) -> SourceContext {
    SourceContext {
        db: r.s.db.clone(),
        ingest: r.s.ingest.clone(),
        settings: r.runner.settings(name).unwrap(),
        clock: r.s.clock.clone(),
        transport: r.transport.clone(),
        publish: Arc::new(|_| {}),
        active: Arc::new(AtomicBool::new(true)),
        sleep: instant(),
    }
}
fn count(r: &Rig, sql: &str) -> i64 {
    r.s.db
        .read(|c| Ok(c.one(sql, [], |row| row.get::<_, i64>(0))?.unwrap()))
        .unwrap()
}
async fn until(mut done: impl FnMut() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("condition not reached");
}

// ---- Trakt -----------------------------------------------------------------------------

fn trakt_settings() -> Value {
    json!({"enabled": true, "client_id": "fixture-client-id", "client_secret": "fixture-client-secret"})
}
fn device_code() -> Value {
    json!({"device_code": "dc-1", "user_code": "ABCD1234", "verification_url": "https://trakt.tv/activate",
           "expires_in": 600, "interval": 5})
}
/// Unix seconds of `at()` (2026-11-15T12:30:00Z); a token "created now".
const AT_UNIX: i64 = 1_794_745_800;
fn token(access: &str, _now: Utc, expires_in: i64) -> Value {
    json!({"access_token": access, "refresh_token": "refresh-1", "expires_in": expires_in,
           "created_at": AT_UNIX})
}

#[tokio::test]
async fn trakt_device_flow_stores_the_token_and_reports_connected() {
    let now = at();
    let net = Func::new(move |req, n| match req.url.path() {
        "/oauth/device/code" => (200, device_code()),
        "/oauth/device/token" if n < 3 => (400, Value::Null),
        "/oauth/device/token" => (200, token("access-1", now, 7200)),
        other => panic!("unexpected {other}"),
    });
    let r = rig(
        "trakt",
        Arc::new(Trakt::new()),
        trakt_settings(),
        net.clone(),
    );
    let started = r.runner.source_auth("trakt", "start").await.unwrap();
    assert_eq!(
        started,
        json!({"user_code": "ABCD1234", "verification_url": "https://trakt.tv/activate", "expires_in": 600})
    );
    until(|| {
        net.paths()
            .iter()
            .filter(|p| *p == "/oauth/device/token")
            .count()
            >= 2
    })
    .await;
    until(|| {
        count(
            &r,
            "SELECT COUNT(*) FROM secrets WHERE name = 'trakt:oauth'",
        ) == 1
    })
    .await;
    let status = r.runner.source_auth("trakt", "status").await.unwrap();
    assert_eq!(status, json!({"state": "connected", "reason": null}));
    // The device code request carried the client id; the poll carried code + both credentials.
    let log = net.log.lock().unwrap();
    assert_eq!(log[0].2, Some(json!({"client_id": "fixture-client-id"})));
    let poll = log.iter().find(|l| l.1 == "/oauth/device/token").unwrap();
    assert_eq!(poll.2.as_ref().unwrap()["code"], "dc-1");
    assert_eq!(
        poll.2.as_ref().unwrap()["client_secret"],
        "fixture-client-secret"
    );
}

#[tokio::test]
async fn trakt_device_flow_denied_expired_and_bad_replies() {
    for (code, state, reason) in [
        (418u16, "none", "trakt_auth_denied"),
        (410, "expired", "trakt_auth_required"),
        (404, "none", "trakt_auth_required"),
    ] {
        let net = Func::new(move |req, _| match req.url.path() {
            "/oauth/device/code" => (200, device_code()),
            _ => (code, Value::Null),
        });
        let r = rig("trakt", Arc::new(Trakt::new()), trakt_settings(), net);
        r.runner.source_auth("trakt", "start").await.unwrap();
        let mut last = Value::Null;
        for _ in 0..400 {
            last = r.runner.source_auth("trakt", "status").await.unwrap();
            if last["state"] != "pending" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(last, json!({"state": state, "reason": reason}), "{code}");
    }
    // A verification URL outside Trakt's two is refused; so is a non-object reply.
    for reply in [
        json!({"device_code": "x", "user_code": "y", "verification_url": "https://evil.example/a",
               "expires_in": 600, "interval": 5}),
        json!({"device_code": "x"}),
    ] {
        let net = Func::new(move |_, _| (200, reply.clone()));
        let r = rig("trakt", Arc::new(Trakt::new()), trakt_settings(), net);
        assert!(r.runner.source_auth("trakt", "start").await.is_err());
    }
    // No client id: the fixed reason code, no request sent.
    let net = Func::new(|_, _| panic!("no request expected"));
    let r = rig(
        "trakt",
        Arc::new(Trakt::new()),
        json!({"enabled": true}),
        net,
    );
    match r.runner.source_auth("trakt", "start").await {
        Err(RunnerError::Reason(reason)) => assert_eq!(reason, "trakt_invalid_client"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn trakt_status_expires_with_the_token_and_refresh_replaces_it() {
    let now = at();
    let net = Func::new(move |req, _| match (req.url.host_str(), req.url.path()) {
        (_, "/oauth/token") => (200, token("access-2", now, 7200)),
        (_, "/users/me/watching") => (204, Value::Null),
        (_, "/sync/last_activities") => (200, json!({"all": null})),
        _ => (200, json!([])),
    });
    let r = rig(
        "trakt",
        Arc::new(Trakt::new()),
        trakt_settings(),
        net.clone(),
    );
    let c = ctx(&r, "trakt");
    Trakt::new()
        .store_token(&c, &token("access-1", now, 100))
        .unwrap();
    // Within its lifetime: connected. After it: expired (status asks no network).
    let connected = r.runner.source_auth("trakt", "status").await.unwrap();
    assert_eq!(connected["state"], "connected");
    r.s.set_time(now.checked_add_seconds(101).unwrap());
    assert_eq!(
        r.runner.source_auth("trakt", "status").await.unwrap()["state"],
        "expired"
    );
    assert!(net.paths().is_empty());
    // A round with the expired token refreshes first (refresh_token grant), then uses the new one.
    let c = ctx(&r, "trakt");
    let source = Trakt::new();
    run_round(&source, &c).await.unwrap();
    let log = net.log.lock().unwrap();
    assert_eq!(log[0].1, "/oauth/token");
    assert_eq!(log[0].2.as_ref().unwrap()["grant_type"], "refresh_token");
    assert_eq!(log[0].2.as_ref().unwrap()["refresh_token"], "refresh-1");
    assert!(log[1..]
        .iter()
        .all(|l| l.3.get("authorization").as_deref() == Some("Bearer access-2")));
}

#[tokio::test]
async fn trakt_refresh_rejection_is_token_expired_and_disconnect_revokes_then_forgets() {
    let now = at();
    let net = Func::new(move |req, _| match req.url.path() {
        "/oauth/token" => (401, Value::Null),
        "/oauth/revoke" => (200, Value::Null),
        other => panic!("unexpected {other}"),
    });
    let r = rig(
        "trakt",
        Arc::new(Trakt::new()),
        trakt_settings(),
        net.clone(),
    );
    let c = ctx(&r, "trakt");
    Trakt::new()
        .store_token(&c, &token("access-1", now, 100))
        .unwrap();
    r.s.set_time(now.checked_add_seconds(200).unwrap());
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink = seen.clone();
    let mut c = ctx(&r, "trakt");
    c.publish = Arc::new(move |status| sink.lock().unwrap().push(status.to_value()));
    run_round(&Trakt::new(), &c).await.unwrap();
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last["reason"], "trakt_token_expired");
    // Disconnect while a token is stored: revoke call, then the secret is gone.
    let done = r.runner.source_auth("trakt", "disconnect").await.unwrap();
    assert_eq!(done["state"], "none");
    assert!(net.paths().contains(&"/oauth/revoke".to_owned()));
    assert_eq!(
        count(
            &r,
            "SELECT COUNT(*) FROM secrets WHERE name = 'trakt:oauth'"
        ),
        0
    );
}

// ---- Steam F07 -------------------------------------------------------------------------

fn steam_net() -> Arc<Func> {
    // GetOwnedGames grows by 50 minutes per call for game 10 and 5 for game 20.
    let owned = Arc::new(Mutex::new(0i64));
    Func::new(move |req, _| match req.url.path() {
        "/ISteamUser/GetPlayerSummaries/v2/" => (
            200,
            json!({"response": {"players": [{"communityvisibilitystate": 3, "steamid": "76561198000000001"}]}}),
        ),
        "/IPlayerService/GetOwnedGames/v1/" => {
            let mut step = owned.lock().unwrap();
            *step += 1;
            let games = json!([
                {"appid": 10, "name": "Gizli Oyun", "playtime_forever": 100 + 50 * *step},
                {"appid": 20, "name": "Acik Oyun", "playtime_forever": 50 + 5 * *step}]);
            (200, json!({"response": {"game_count": 2, "games": games}}))
        }
        "/IPlayerService/GetRecentlyPlayedGames/v1/" => {
            (200, json!({"response": {"games": [], "total_count": 0}}))
        }
        "/ISteamUserStats/GetPlayerAchievements/v1/" => {
            let id = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "appid")
                .unwrap()
                .1
                .into_owned();
            (
                200,
                json!({"playerstats": {"achievements": [{"achieved": 0, "apiname": "FIRST",
                "name": "Yapay", "unlocktime": 0}], "gameID": id, "success": true}}),
            )
        }
        other => panic!("unexpected {other}"),
    })
}
fn steam_settings() -> Value {
    json!({"api_key": "abcdef0123456789abcdef0123456789", "enabled": true, "steamid64": "76561198000000001"})
}
fn steam_events(r: &Rig, title: &str) -> i64 {
    r.s.db
        .read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM events WHERE source = 'steam' AND title = ?",
                [title],
                |row| row.get::<_, i64>(0),
            )?
            .unwrap())
        })
        .unwrap()
}

#[tokio::test]
async fn steam_tracks_a_new_game_when_historical_baselines_fill_the_limit() {
    let source = Arc::new(Steam::new());
    let r = rig("steam", source.clone(), steam_settings(), steam_net());
    let key = |id| format!("{GAME_PREFIX}{id:010}");
    let observed_at = at().checked_add_seconds(-300).unwrap().timestamp();
    let absent_game = json!({
        "appid": 11, "name": "Eski Oyun", "total": 50, "observed_at": observed_at,
    });
    r.s.db
        .transaction(|c| {
            for id in 11..=10_010 {
                let mut baseline = absent_game.clone();
                baseline["appid"] = id.into();
                c.put_setting_json(&key(id), &baseline)?;
            }
            Ok(())
        })
        .unwrap();

    run_round(source.as_ref(), &ctx(&r, "steam")).await.unwrap();
    r.s.db
        .read(|c| {
            assert_eq!(c.setting_json(&key(10))?.unwrap()["total"], 150);
            assert_eq!(c.setting_json(&key(11))?, Some(absent_game));
            assert_eq!(c.setting_json(STATE_KEY)?.unwrap()["library_cursor"], 20);
            Ok(())
        })
        .unwrap();
    assert_eq!(steam_events(&r, "Gizli Oyun"), 0);

    r.s.set_time(at().checked_add_seconds(300).unwrap());
    run_round(source.as_ref(), &ctx(&r, "steam")).await.unwrap();
    assert_eq!(steam_events(&r, "Gizli Oyun"), 1);
}

#[tokio::test]
async fn steam_never_store_game_is_withheld_then_rebaselined_after_removal() {
    let r = rig(
        "steam",
        Arc::new(Steam::new()),
        steam_settings(),
        steam_net(),
    );
    r.s.ingest.add_store_rule("game", "Gizli Oyun").unwrap();
    let source = Steam::new();
    let mut at_time = at();
    for _ in 0..3 {
        run_round(&source, &ctx(&r, "steam")).await.unwrap();
        at_time = at_time.checked_add_seconds(300).unwrap();
        r.s.set_time(at_time);
    }
    // While the rule holds nothing about the game is stored anywhere; the other game flows.
    assert_eq!(steam_events(&r, "Gizli Oyun"), 0);
    assert_eq!(
        count(
            &r,
            "SELECT COUNT(*) FROM events WHERE meta_json LIKE '%Gizli%' OR subtitle LIKE '%Gizli%'"
        ),
        0
    );
    assert!(steam_events(&r, "Acik Oyun") >= 1);
    // The rule is removed and the collector restarts: the playtime accrued while withheld
    // is rebaselined (no retroactive event), later growth is recorded.
    r.s.ingest.remove_store_rule("game", "Gizli Oyun").unwrap();
    let restarted = Steam::new();
    run_round(&restarted, &ctx(&r, "steam")).await.unwrap();
    assert_eq!(steam_events(&r, "Gizli Oyun"), 0);
    r.s.set_time(at_time.checked_add_seconds(300).unwrap());
    run_round(&restarted, &ctx(&r, "steam")).await.unwrap();
    assert_eq!(steam_events(&r, "Gizli Oyun"), 1);
}

#[tokio::test]
async fn steam_never_store_title_rule_also_withholds_the_game() {
    let r = rig(
        "steam",
        Arc::new(Steam::new()),
        steam_settings(),
        steam_net(),
    );
    r.s.ingest.add_store_rule("title", "Gizli Oyun").unwrap();
    let source = Steam::new();
    for step in 1..=3 {
        r.s.set_time(at().checked_add_seconds(300 * step).unwrap());
        run_round(&source, &ctx(&r, "steam")).await.unwrap();
    }
    assert_eq!(steam_events(&r, "Gizli Oyun"), 0);
    assert!(steam_events(&r, "Acik Oyun") >= 1);
}

// ---- Hardcover -------------------------------------------------------------------------

fn hardcover_net() -> Arc<Func> {
    Func::new(|req, _| {
        let body = req.json.as_ref().map(Value::to_string).unwrap_or_default();
        if body.contains("KapiMe") {
            (
                200,
                json!({"data": {"me": [{"id": 7, "user_books": [{"id": 1}]}]}}),
            )
        } else {
            (
                200,
                json!({"data": {"user_books": [{"book": {"id": 101, "title": "Kurgusal Kitap"}, "book_id": 101,
                    "id": 1, "rating": 4.5, "status_id": 3, "updated_at": "2026-11-14T13:00:00Z",
                    "user_book_reads": [{"finished_at": "2026-11-13", "finished_at_precision": 1, "id": 11,
                                         "user_book_id": 1}], "user_id": 7}]}}),
            )
        }
    })
}

#[tokio::test]
async fn hardcover_scan_is_idempotent_and_the_token_only_travels_as_a_bearer_header() {
    let net = hardcover_net();
    let r = rig(
        "hardcover",
        Arc::new(Hardcover::new()),
        json!({"enabled": true, "token": "synthetic-token"}),
        net.clone(),
    );
    let source = Hardcover::new();
    run_round(&source, &ctx(&r, "hardcover")).await.unwrap();
    let first = count(&r, "SELECT COUNT(*) FROM events WHERE source = 'hardcover'");
    assert!(first >= 1);
    r.s.set_time(at().checked_add_seconds(60).unwrap());
    run_round(&source, &ctx(&r, "hardcover")).await.unwrap();
    assert_eq!(
        count(&r, "SELECT COUNT(*) FROM events WHERE source = 'hardcover'"),
        first
    );
    for (_, _, body, headers) in net.log.lock().unwrap().iter() {
        assert_eq!(
            headers.get("authorization").as_deref(),
            Some("Bearer synthetic-token")
        );
        assert!(!body
            .as_ref()
            .unwrap()
            .to_string()
            .contains("synthetic-token"));
    }
    // The stored settings and the public view never contain the token.
    let public = r.runner.get_settings("hardcover").unwrap();
    assert!(!public.to_string().contains("synthetic-token"));
    assert_eq!(
        count(
            &r,
            "SELECT COUNT(*) FROM settings WHERE value_json LIKE '%synthetic-token%'"
        ),
        0
    );
    // Purge removes exactly this source's events.
    assert!(r.runner.purge("hardcover").unwrap() >= 1);
    assert_eq!(
        count(&r, "SELECT COUNT(*) FROM events WHERE source = 'hardcover'"),
        0
    );
}

#[tokio::test]
async fn hardcover_without_a_token_sends_nothing() {
    let net = Func::new(|_, _| panic!("no request expected"));
    let r = rig(
        "hardcover",
        Arc::new(Hardcover::new()),
        json!({"enabled": true}),
        net,
    );
    let err = run_round(&Hardcover::new(), &ctx(&r, "hardcover"))
        .await
        .unwrap_err();
    assert!(matches!(err, kapi_sources::PollError::Source(_)), "{err:?}");
}
