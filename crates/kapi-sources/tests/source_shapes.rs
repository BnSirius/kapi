//! P.8a: the connection-test results and settings documented in `spec/openapi/kapi.json`
//! (`SourceTestResult`, `SourceStatus`, `TraktSettings`) match what the real collectors
//! produce. Every source runs behind a synthetic scripted transport: no socket, no real
//! service, fake credentials only.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
mod support;

use kapi_sources::source::Sleeper;
use kapi_sources::{default_sources, SourceRunner};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

const KEY: &str = "abcdef0123456789abcdef0123456789";
const STEAM_ID: &str = "76561198000000001";

fn instant() -> Sleeper {
    Arc::new(|_| Box::pin(async {}))
}

/// One scripted world for every source; `fail` makes each endpoint answer 401.
fn world(fail: bool) -> Arc<Func> {
    Func::new(move |req, _| {
        if fail {
            return (401, json!({"error": "denied"}));
        }
        let host = req.url.host_str().unwrap_or("");
        match (host, req.url.path()) {
            (_, "/api/0/info") => (200, json!({"hostname": "fixture-host"})),
            (_, "/api/0/buckets/") => (
                200,
                json!({
                    "aw-watcher-window_fixture-host": {"hostname": "fixture-host",
                        "type": "currentwindow", "last_updated": "2026-11-15T12:29:00+00:00"},
                    "aw-watcher-afk_fixture-host": {"hostname": "fixture-host",
                        "type": "afkstatus", "last_updated": "2026-11-15T12:29:30+00:00"},
                }),
            ),
            ("ws.audioscrobbler.com", _) => (
                200,
                json!({"recenttracks": {"track": [{
                    "artist": {"#text": "Örnek Grup"}, "name": "Parça",
                    "album": {"#text": "Albüm"},
                    "date": {"uts": "1763209800", "#text": "x"}}],
                    "@attr": {"page": "1", "totalPages": "1"}}}),
            ),
            ("api.listenbrainz.org", _) => (
                200,
                json!({"payload": {"listens": [{"listened_at": 1763209800,
                    "track_metadata": {"artist_name": "Örnek Grup", "track_name": "Parça",
                                       "release_name": "Albüm"}}], "count": 1}}),
            ),
            ("api.steampowered.com", "/ISteamUser/GetPlayerSummaries/v2/") => (
                200,
                json!({"response": {"players": [{"communityvisibilitystate": 3,
                                                  "steamid": STEAM_ID}]}}),
            ),
            ("api.steampowered.com", "/IPlayerService/GetOwnedGames/v1/") => (
                200,
                json!({"response": {"game_count": 1, "games": [
                    {"appid": 10, "name": "Oyun", "playtime_forever": 5}]}}),
            ),
            ("retroachievements.org", "/API/API_GetUserRecentlyPlayedGames.php") => (
                200,
                json!([{
                    "GameID": 100,
                    "Title": "Chrono Trigger",
                    "ConsoleName": "SNES",
                    "LastPlayed": "2026-11-15 12:20:00",
                    "NumAchieved": 5,
                    "NumPossibleAchievements": 50
                }]),
            ),
            ("api.trakt.tv", _) => (200, json!([])),
            ("api.hardcover.app", _) => (
                200,
                json!({"data": {"me": [{"id": 7, "user_books": [{"id": 1}]}]}}),
            ),
            (_, "/status") => (
                200,
                json!({"ok": true, "data": {"currentTaskId": "task-1"}}),
            ),
            (host, path) => panic!("unscripted request {host}{path}"),
        }
    })
}

fn runner(store: &Storage, transport: Arc<Func>) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        instant(),
        default_sources(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn connection_test_results_satisfy_the_documented_schema() {
    let contract = contract::Contract::load();
    let check = |name: &str, result: &Value| {
        contract.check_schema("SourceTestResult", result);
        assert!(result["ok"].is_boolean(), "{name}: {result}");
    };
    let local_dir = tempfile::tempdir().unwrap();
    let heroic_dir = local_dir.path().join("heroic");
    std::fs::create_dir_all(heroic_dir.join("store")).unwrap();
    std::fs::write(
        heroic_dir.join("store/timestamp.json"),
        br#"{"demo-app":{"totalPlayed":15}}"#,
    )
    .unwrap();
    let lutris_db = local_dir.path().join("lutris.db");
    {
        let conn = rusqlite::Connection::open(&lutris_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE games (id INTEGER PRIMARY KEY, slug TEXT, name TEXT, runner TEXT, playtime REAL, lastplayed INTEGER);
             INSERT INTO games VALUES (1, 'g', 'Game', 'wine', 1.0, 1763200000);",
        )
        .unwrap();
    }
    let missing_dir = local_dir.path().join("missing-heroic");
    let missing_db = local_dir.path().join("missing-lutris.db");
    for fail in [false, true] {
        let store = storage(DEVICE);
        let runner = runner(&store, world(fail));
        runner
            .set_settings(
                "lastfm",
                &json!({"username": "fixture-user", "api_key": KEY}),
            )
            .unwrap();
        runner
            .set_settings(
                "listenbrainz",
                &json!({"username": "fixture-user",
                        "user_agent": "kapi/1.0 (fixture@example.invalid)"}),
            )
            .unwrap();
        runner
            .set_settings(
                "steam",
                &json!({"enabled": true, "api_key": KEY, "steamid64": STEAM_ID}),
            )
            .unwrap();
        runner
            .set_settings(
                "retroachievements",
                &json!({"enabled": true, "username": "fixture_player", "api_key": "ra_fixture_key_123"}),
            )
            .unwrap();
        runner
            .set_settings(
                "hardcover",
                &json!({"enabled": true, "token": "fixture-token"}),
            )
            .unwrap();
        runner
            .set_settings(
                "trakt",
                &json!({"enabled": true, "client_id": "fixture-client-id",
                        "client_secret": "fixture-secret"}),
            )
            .unwrap();
        for (name, candidate) in [
            ("activitywatch", json!({})),
            ("lastfm", json!({})),
            ("listenbrainz", json!({})),
            // Steam's test reads credentials from the candidate only; saved ones are not used
            // (reported separately: docs/STEAM.md promises the saved secrets for an empty body).
            ("steam", json!({"api_key": KEY, "steamid64": STEAM_ID})),
            (
                "heroic",
                json!({"config_dir": if fail { missing_dir.to_str().unwrap() } else { heroic_dir.to_str().unwrap() }}),
            ),
            (
                "lutris",
                json!({"db_path": if fail { missing_db.to_str().unwrap() } else { lutris_db.to_str().unwrap() }}),
            ),
            ("retroachievements", json!({})),
            ("hardcover", json!({})),
            ("trakt", json!({})),
            ("superproductivity", json!({"token": "fixture-token"})),
        ] {
            let result = runner.test_connection(name, &candidate).await.unwrap();
            assert_eq!(result["ok"], !fail, "{name}: {result}");
            check(name, &result);
        }
        // Fixed failures that never reach the network.
        let empty = storage(DEVICE);
        let offline = self::runner(&empty, world(true));
        for name in [
            "lastfm",
            "listenbrainz",
            "steam",
            "retroachievements",
            "hardcover",
            "trakt",
        ] {
            let result = offline.test_connection(name, &json!({})).await.unwrap();
            assert_eq!(result["ok"], false, "{name}: {result}");
            check(name, &result);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn trakt_credentials_are_accepted_write_only_and_the_status_is_documented() {
    let contract = contract::Contract::load();
    let store = storage(DEVICE);
    let runner = runner(&store, world(false));
    let body = json!({"enabled": true, "poll_seconds": 60, "backfill_on_first_enable": "none", "backfill_days": 0,
                      "client_id": "fixture-client-id", "client_secret": "fixture-secret"});
    contract.check_schema("TraktSettings", &body);
    runner.set_settings("trakt", &body).unwrap();
    let public = runner.get_settings("trakt").unwrap();
    assert_eq!(public["client_id_set"], true);
    assert_eq!(public["client_secret_set"], true);
    let text = public.to_string();
    assert!(!text.contains("fixture-client-id") && !text.contains("fixture-secret"));
    // The documented bounds are the real ones.
    for bad in [
        json!({"client_id": ""}),
        json!({"client_id": "x".repeat(513)}),
    ] {
        assert!(runner.set_settings("trakt", &bad).is_err());
    }
    assert!(runner
        .set_settings("trakt", &json!({"client_id": "x".repeat(512)}))
        .is_ok());
    // Every status the runner serves matches `SourceStatus`.
    for (name, status) in runner.status_value().unwrap().as_object().unwrap() {
        contract.check_schema("SourceStatus", status);
        assert_eq!(status["name"], *name);
    }
}
