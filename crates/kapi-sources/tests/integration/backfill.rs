//! K17 (23 Kasım 2026): tek kullanımlık geçmiş çekme (`backfill_on_first_enable` /
//! `backfill_days`), `previous_source` ile devir, durumdaki `handover` ve
//! `replace_music_source` ile atomik müzik kaynağı geçişi. Yapay fixture ve sahte aktarım;
//! gerçek ağ, kasa veya servis yoktur.
use crate::support;

use kapi_model::{Event, Utc};
use kapi_sources::source::Sleeper;
use kapi_sources::{default_sources, RunnerError, SourceContext, SourceRunner, State, Transport};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const KEY: &str = "abcdef0123456789abcdef0123456789";
const AGENT: &str = "kapi/1.0 (fixture@example.invalid)";

fn fast_sleep() -> Sleeper {
    Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(1))))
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

fn unix(at: Utc) -> i64 {
    at.micros() / 1_000_000
}

fn ago(days: i64) -> Utc {
    at().checked_add_seconds(-days * 86_400).unwrap()
}

/// A listen of `source` at `when` (synthetic).
fn put_listen(store: &Storage, source: &str, when: Utc, key: &str) {
    let event = Event::from_value(&json!({
        "kind": "instant", "type": "listen", "source": source, "device_id": DEVICE,
        "dedup_key": format!("{source}:{key}"), "title": "Parça", "subtitle": "Sanatçı",
        "started_at": when.json(), "meta": {"artist": "Sanatçı", "album": null},
    }))
    .unwrap();
    store.ingest.submit_events(&[event]).unwrap();
}

fn count(store: &Storage, sql: &str) -> i64 {
    store
        .db
        .read(|c| c.one(sql, [], |r| r.get::<_, i64>(0)))
        .unwrap()
        .unwrap()
}

fn stored(store: &Storage, key: &str) -> Value {
    store
        .db
        .read(|c| c.setting_json(key))
        .unwrap()
        .unwrap_or(Value::Null)
}

fn lastfm_body(page: i64, pages: i64, tracks: Vec<Value>) -> Value {
    json!({"recenttracks": {"track": tracks, "@attr": {"page": page.to_string(), "totalPages": pages.to_string()}}})
}

fn lastfm_track(uts: i64, title: &str) -> Value {
    json!({"artist": {"#text": "Sanatçı"}, "name": title, "album": {"#text": "Albüm"},
           "date": {"uts": uts.to_string(), "#text": "x"}})
}

fn lb_body(items: Vec<Value>, live: bool) -> Value {
    let mut payload = json!({"listens": items, "count": items.len()});
    if live {
        payload["playing_now"] = json!(true);
    }
    json!({"payload": payload})
}

fn lb_item(uts: i64) -> Value {
    json!({"listened_at": uts,
           "track_metadata": {"artist_name": "Sanatçı", "track_name": format!("Parça {uts}"), "release_name": "Albüm"}})
}

fn lastfm_on(extra: Value) -> Value {
    let mut settings = json!({"enabled": true, "username": "fixture-user", "api_key": KEY});
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    settings
}

fn lb_on(extra: Value) -> Value {
    let mut settings = json!({"enabled": true, "username": "fixture-user", "user_agent": AGENT});
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    settings
}

fn is_value_error(result: &Result<Value, RunnerError>) -> bool {
    matches!(result, Err(RunnerError::Value(_)))
}

// ---- validation ----------------------------------------------------------------------

#[test]
fn every_mode_is_validated() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    let set = |name: &str, body: Value| runner.set_settings(name, &body);

    for name in ["lastfm", "listenbrainz", "maloja", "koito"] {
        for bad in [
            json!({"backfill_on_first_enable": "weekly"}),
            json!({"backfill_on_first_enable": 7}),
            json!({"backfill_on_first_enable": "days"}),
            json!({"backfill_on_first_enable": "days", "backfill_days": 0}),
            json!({"backfill_on_first_enable": "days", "backfill_days": -3}),
            json!({"backfill_on_first_enable": "days", "backfill_days": 36501}),
            json!({"backfill_on_first_enable": "days", "backfill_days": "7"}),
            json!({"backfill_days_on_first_enable": 7}),
        ] {
            assert!(set(name, bad.clone()).is_err(), "{name}: {bad}");
        }
        for good in [
            json!({"backfill_on_first_enable": "none"}),
            json!({"backfill_on_first_enable": "days", "backfill_days": 1}),
            json!({"backfill_on_first_enable": "days", "backfill_days": 36500}),
            json!({"backfill_on_first_enable": "all"}),
            json!({"backfill_on_first_enable": "previous_source"}),
        ] {
            assert!(set(name, good.clone()).is_ok(), "{name}: {good}");
        }
        // days outside mode `days` are reset to 0, never an error
        let public = set(
            name,
            json!({"backfill_on_first_enable": "all", "backfill_days": 12}),
        )
        .unwrap();
        assert_eq!(public["backfill_on_first_enable"], "all");
        assert_eq!(public["backfill_days"], 0, "{name}");
        let public = set(name, json!({"backfill_on_first_enable": "none"})).unwrap();
        assert_eq!(public["backfill_days"], 0);
    }

    // Trakt: `previous_source` is music-only, `all` is allowed
    assert!(set(
        "trakt",
        json!({"backfill_on_first_enable": "previous_source"})
    )
    .is_err());
    assert!(set("trakt", json!({"backfill_on_first_enable": "all"})).is_ok());
    assert!(set(
        "trakt",
        json!({"backfill_on_first_enable": "days", "backfill_days": 36501})
    )
    .is_err());
    assert!(set(
        "trakt",
        json!({"backfill_on_first_enable": "days", "backfill_days": 3650})
    )
    .is_ok());
    // ActivityWatch: local, hour-by-hour; `none`, `all` (from the oldest bucket) and `days` 1-90
    assert!(set("activitywatch", json!({"backfill_on_first_enable": "all"})).is_ok());
    assert!(set(
        "activitywatch",
        json!({"backfill_on_first_enable": "previous_source"})
    )
    .is_err());
    assert!(set(
        "activitywatch",
        json!({"backfill_on_first_enable": "days", "backfill_days": 91})
    )
    .is_err());
    assert!(set(
        "activitywatch",
        json!({"backfill_on_first_enable": "days", "backfill_days": 90})
    )
    .is_ok());
    // sources without a history backfill do not know the fields at all
    for name in ["hardcover", "steam", "superproductivity", "scrobble"] {
        assert!(
            set(name, json!({"backfill_on_first_enable": "none"})).is_err(),
            "{name}"
        );
    }
}

#[test]
fn previous_source_without_an_earlier_listen_is_refused_and_changes_nothing() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    // the source's own listens are not a "previous source"
    put_listen(&store, "lastfm", ago(1), "own");
    let result = runner.set_settings(
        "lastfm",
        &lastfm_on(json!({"backfill_on_first_enable": "previous_source"})),
    );
    match result {
        Err(RunnerError::Value(message)) => {
            assert_eq!(message, "Önceki müzik kaynağına ait dinleme yok");
        }
        other => panic!("{other:?}"),
    }
    assert!(is_value_error(&runner.set_settings(
        "lastfm",
        &lastfm_on(json!({"backfill_on_first_enable": "previous_source"}))
    )));
    let settings = runner.get_settings("lastfm").unwrap();
    assert_eq!(settings["enabled"], false, "the failed save rolled back");
    assert_eq!(settings["backfill_on_first_enable"], "none");
    assert_eq!(stored(&store, "source:lastfm:state"), Value::Null);
}

// ---- consumption --------------------------------------------------------------------

#[test]
fn a_request_is_consumed_when_applied_and_never_sticks() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    // stored while disabled: kept until the source is enabled
    let public = runner
        .set_settings(
            "lastfm",
            &json!({"username": "fixture-user", "backfill_on_first_enable": "days", "backfill_days": 7}),
        )
        .unwrap();
    assert_eq!(public["backfill_on_first_enable"], "days");
    assert_eq!(public["backfill_days"], 7);
    assert_eq!(stored(&store, "source:lastfm:state"), Value::Null);

    let public = runner
        .set_settings("lastfm", &json!({"enabled": true, "api_key": KEY}))
        .unwrap();
    assert_eq!(public["backfill_on_first_enable"], "none");
    assert_eq!(public["backfill_days"], 0);
    let state = stored(&store, "source:lastfm:state");
    let start = Utc::parse(state["collect_since"].as_str().unwrap()).unwrap();
    assert_eq!(start, ago(7));
    assert_eq!(
        runner
            .settings("lastfm")
            .unwrap()
            .str("backfill_on_first_enable"),
        "none"
    );

    // `all` while already enabled is an explicit new request: epoch, then consumed
    let public = runner
        .set_settings("lastfm", &json!({"backfill_on_first_enable": "all"}))
        .unwrap();
    assert_eq!(public["backfill_on_first_enable"], "none");
    let state = stored(&store, "source:lastfm:state");
    assert_eq!(
        unix(Utc::parse(state["collect_since"].as_str().unwrap()).unwrap()),
        0
    );
    assert_eq!(state["watermark"], 0);

    // a later plain save does not restart anything
    runner
        .set_settings("lastfm", &json!({"poll_seconds": 60}))
        .unwrap();
    assert_eq!(stored(&store, "source:lastfm:state"), state);
}

// ---- "all" ---------------------------------------------------------------------------

type Queries = Arc<std::sync::Mutex<Vec<Vec<(String, String)>>>>;

/// Records every request's query pairs, then answers with `answer`.
fn recording(
    answer: impl Fn(&kapi_sources::http::Request, &[(String, String)]) -> (u16, Value)
        + Send
        + Sync
        + 'static,
) -> (Arc<Func>, Queries) {
    let seen: Queries = Arc::default();
    let sink = seen.clone();
    let transport = Func::new(move |request, _| {
        let pairs: Vec<(String, String)> = request
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        sink.lock().unwrap().push(pairs.clone());
        answer(request, &pairs)
    });
    (transport, seen)
}

fn param(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

fn history_calls(seen: &Queries, key: &str) -> Vec<Vec<(String, String)>> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|pairs| param(pairs, key).is_some() || param(pairs, "page").is_some())
        .cloned()
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn lastfm_all_starts_at_the_epoch_and_resumes_across_rounds() {
    let store = storage(DEVICE);
    let (transport, seen) = recording(|_, pairs| match param(pairs, "page") {
        None => (200, lastfm_body(1, 1, vec![])), // the now-playing probe
        Some(page) => {
            let page: i64 = page.parse().unwrap();
            let track = lastfm_track(1_262_304_000 + page, &format!("T{page}"));
            (200, lastfm_body(page, 6, vec![track]))
        }
    });
    let runner = runner(&store, transport.clone());
    runner
        .set_settings(
            "lastfm",
            &lastfm_on(json!({"backfill_on_first_enable": "all"})),
        )
        .unwrap();
    let source = runner.source("lastfm").unwrap().clone();
    let ctx = context(&store, &runner, "lastfm", transport.clone());

    source.poll(&ctx).await.unwrap();
    let calls = history_calls(&seen, "from");
    assert_eq!(calls.len(), 4, "four history pages per round");
    assert_eq!(param(&calls[0], "from").as_deref(), Some("0"));
    assert_eq!(param(&calls[0], "page").as_deref(), Some("1"));
    assert_eq!(count(&store, "SELECT COUNT(*) FROM events"), 4);
    let state = stored(&store, "source:lastfm:state");
    assert_eq!(state["pending"]["page"], 5, "{state}");
    assert_eq!(state["pending"]["from"], 0);
    assert_eq!(
        unix(Utc::parse(state["collect_since"].as_str().unwrap()).unwrap()),
        0
    );
    assert_eq!(
        runner.get_settings("lastfm").unwrap()["backfill_on_first_enable"],
        "none"
    );

    // the next round resumes at page 5 of the same window, then the window is done
    source.poll(&ctx).await.unwrap();
    let calls = history_calls(&seen, "from");
    assert_eq!(param(&calls[4], "page").as_deref(), Some("5"));
    assert_eq!(param(&calls[4], "from").as_deref(), Some("0"));
    assert_eq!(
        param(&calls[4], "to"),
        param(&calls[0], "to"),
        "same window"
    );
    assert_eq!(calls.len(), 6);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM events"), 6);
    assert!(stored(&store, "source:lastfm:state")
        .get("pending")
        .is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn listenbrainz_all_walks_back_from_the_newest_with_max_ts() {
    let store = storage(DEVICE);
    let newest = unix(at()) - 100;
    let (transport, seen) = recording(move |request, pairs| {
        if request.url.path().ends_with("playing-now") {
            return (200, lb_body(vec![], true));
        }
        match param(pairs, "max_ts") {
            Some(max) => {
                let max: i64 = max.parse().unwrap();
                if max > newest {
                    // first page: a full page, newest first
                    (
                        200,
                        lb_body((0..1000).map(|i| lb_item(newest - i)).collect(), false),
                    )
                } else {
                    // the rest: a short page ends the walk
                    (
                        200,
                        lb_body(vec![lb_item(max - 2), lb_item(max - 3)], false),
                    )
                }
            }
            None => panic!("`all` must not use the min_ts-only first request: {pairs:?}"),
        }
    });
    let runner = runner(&store, transport.clone());
    runner
        .set_settings(
            "listenbrainz",
            &lb_on(json!({"backfill_on_first_enable": "all"})),
        )
        .unwrap();
    let source = runner.source("listenbrainz").unwrap().clone();
    let ctx = context(&store, &runner, "listenbrainz", transport.clone());
    source.poll(&ctx).await.unwrap();

    let calls = history_calls(&seen, "max_ts");
    assert_eq!(calls.len(), 2);
    assert_eq!(
        param(&calls[0], "max_ts"),
        Some((unix(at()) + 1).to_string())
    );
    assert_eq!(param(&calls[0], "min_ts"), None);
    assert_eq!(param(&calls[0], "count").as_deref(), Some("1000"));
    // the second page continues below the oldest listen of the first one
    assert_eq!(
        param(&calls[1], "max_ts"),
        Some((newest - 999 + 1).to_string())
    );
    assert_eq!(count(&store, "SELECT COUNT(*) FROM events"), 1002);
    let state = stored(&store, "source:listenbrainz:state");
    assert!(state.get("pending").is_none(), "{state}");
    assert_eq!(
        unix(Utc::parse(state["collect_since"].as_str().unwrap()).unwrap()),
        0
    );
}

// ---- previous_source -------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn previous_source_starts_right_after_the_newest_listen_of_the_other_sources() {
    let store = storage(DEVICE);
    let last = ago(3);
    put_listen(&store, "listenbrainz", ago(10), "old");
    put_listen(&store, "maloja", last, "newest");
    put_listen(&store, "scrobble", ago(5), "mid");
    // the source's own (newer) listens never count
    put_listen(&store, "lastfm", ago(1), "own");

    let (transport, seen) = recording(|_, pairs| match param(pairs, "page") {
        None => (200, lastfm_body(1, 1, vec![])),
        Some(_) => (200, lastfm_body(1, 1, vec![])),
    });
    let runner = runner(&store, transport.clone());
    let public = runner
        .set_settings(
            "lastfm",
            &lastfm_on(json!({"backfill_on_first_enable": "previous_source"})),
        )
        .unwrap();
    assert_eq!(public["backfill_on_first_enable"], "none", "consumed");
    let state = stored(&store, "source:lastfm:state");
    let start = Utc::parse(state["collect_since"].as_str().unwrap()).unwrap();
    assert_eq!(start, last.checked_add_seconds(1).unwrap());
    assert_eq!(state["watermark"], unix(last) + 1);

    let source = runner.source("lastfm").unwrap().clone();
    let ctx = context(&store, &runner, "lastfm", transport.clone());
    source.poll(&ctx).await.unwrap();
    let calls = history_calls(&seen, "from");
    // Last.fm's `from` is inclusive of the second before: exactly the previous source's last listen
    assert_eq!(param(&calls[0], "from"), Some(unix(last).to_string()));

    // Maloja resolves it the same way (its own state key)
    let other = storage(DEVICE);
    let runner2 = self::runner(&other, Arc::new(Forbidden::default()));
    put_listen(&other, "lastfm", last, "x");
    runner2
        .set_settings(
            "maloja",
            &json!({"enabled": true, "base_url": "http://127.0.0.1:4110",
                    "backfill_on_first_enable": "previous_source"}),
        )
        .unwrap();
    let state = stored(&other, "source:maloja:state");
    assert_eq!(state["watermark"], unix(last) + 1);
}

// ---- handover --------------------------------------------------------------------------

#[test]
fn status_carries_the_handover_of_music_sources_only() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    let handover = |name: &str| runner.status().unwrap()[name].handover.clone();

    for name in ["lastfm", "listenbrainz", "scrobble", "maloja", "koito"] {
        assert!(handover(name).is_none(), "{name}: no listens yet");
    }
    put_listen(&store, "listenbrainz", ago(9), "a");
    put_listen(&store, "maloja", ago(4), "b");
    let lastfm = handover("lastfm").unwrap();
    assert_eq!(
        (lastfm.source.as_str(), lastfm.last_event_at),
        ("maloja", ago(4)),
        "the newest listen among the OTHER music sources"
    );
    assert_eq!(handover("listenbrainz").unwrap().source, "maloja");
    // a source's own listens do not count for itself
    assert_eq!(handover("maloja").unwrap().source, "listenbrainz");
    put_listen(&store, "lastfm", ago(1), "own");
    assert_eq!(handover("lastfm").unwrap().source, "maloja");
    assert_eq!(handover("maloja").unwrap().source, "lastfm");
    assert_eq!(handover("listenbrainz").unwrap().last_event_at, ago(1));
    // the push intake is a music source too
    put_listen(&store, "scrobble", ago(0), "push");
    assert_eq!(handover("lastfm").unwrap().source, "scrobble");

    // wire form: present on every collector's status, `null` outside music
    let wire = runner.status_value().unwrap();
    assert_eq!(
        wire["lastfm"]["handover"],
        json!({"source": "scrobble", "last_event_at": ago(0).json()})
    );
    assert!(wire["trakt"]["handover"].is_null());
    assert!(wire["activitywatch"]
        .as_object()
        .unwrap()
        .contains_key("handover"));
    // other listen-less sources never produce a handover, even with a listen event
    put_listen(&store, "trakt", ago(0), "not-music");
    assert!(handover("trakt").is_none());
    assert_eq!(handover("lastfm").unwrap().source, "scrobble");
}

#[test]
fn the_handover_lookup_is_an_index_seek() {
    let store = storage(DEVICE);
    let plan: Vec<String> = store
        .db
        .read(|c| {
            c.all(
                "EXPLAIN QUERY PLAN SELECT started_at FROM events WHERE source = 'lastfm' \
                 AND type = 'listen' ORDER BY started_at DESC LIMIT 1",
                [],
                |r| r.get::<_, String>(3),
            )
        })
        .unwrap();
    let plan = plan.join("; ");
    assert!(plan.contains("events_source_type_time"), "{plan}");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
}

// ---- replace_music_source ----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn replace_closes_the_old_source_atomically_and_its_task_stops() {
    let store = storage(DEVICE);
    let (transport, seen) = recording(|request, pairs| {
        if request.url.host_str() == Some("api.listenbrainz.org") {
            return (
                200,
                lb_body(vec![], request.url.path().ends_with("playing-now")),
            );
        }
        match param(pairs, "page") {
            None | Some(_) => (200, lastfm_body(1, 1, vec![])),
        }
    });
    let runner = runner(&store, transport.clone());
    runner
        .set_settings("lastfm", &lastfm_on(json!({})))
        .unwrap();
    runner.start().await.unwrap();
    for _ in 0..400 {
        if runner.status().unwrap()["lastfm"].state == State::Ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(runner.status().unwrap()["lastfm"].state, State::Ok);

    // without the flag the existing refusal stays, and nothing changed
    let refused = runner.set_settings("listenbrainz", &lb_on(json!({})));
    assert!(
        matches!(&refused, Err(RunnerError::Value(m)) if m == "Aynı anda yalnız bir müzik kaynağı etkin olabilir")
    );
    assert!(runner.settings("lastfm").unwrap().enabled());

    // a failing new source leaves the old one untouched (one transaction)
    let failing = runner.set_settings_replacing(
        "listenbrainz",
        &json!({"enabled": true, "username": "", "user_agent": ""}),
        true,
    );
    assert!(failing.is_err());
    assert!(runner.settings("lastfm").unwrap().enabled());

    // the flag is for music sources only
    assert!(runner
        .set_settings_replacing("trakt", &json!({"enabled": true}), true)
        .is_err());

    let (public, closed) = runner
        .set_settings_replacing("listenbrainz", &lb_on(json!({})), true)
        .unwrap();
    assert_eq!(closed, vec!["lastfm".to_owned()]);
    assert_eq!(public["enabled"], true);
    assert!(!runner.settings("lastfm").unwrap().enabled());
    assert!(runner.settings("listenbrainz").unwrap().enabled());
    // the flag is a request flag, never a stored setting
    assert!(runner
        .get_settings("listenbrainz")
        .unwrap()
        .get("replace_music_source")
        .is_none());
    // old source's data stays
    put_listen(&store, "lastfm", ago(2), "kept");

    // the caller reloads each closed source exactly like after a plain disable
    for name in &closed {
        runner.reload(name).await.unwrap();
    }
    runner.reload("listenbrainz").await.unwrap();
    assert_eq!(runner.status().unwrap()["lastfm"].state, State::Off);
    let lastfm_requests = |seen: &Queries| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|pairs| param(pairs, "method").is_some())
            .count()
    };
    let before = lastfm_requests(&seen);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        lastfm_requests(&seen),
        before,
        "the old source's task is gone"
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'lastfm'"
        ),
        1
    );
    runner.stop().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn replace_and_previous_source_continue_after_the_old_sources_last_listen() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    runner
        .set_settings("lastfm", &lastfm_on(json!({})))
        .unwrap();
    put_listen(&store, "lastfm", ago(2), "last");
    let (_, closed) = runner
        .set_settings_replacing(
            "listenbrainz",
            &lb_on(json!({"backfill_on_first_enable": "previous_source"})),
            true,
        )
        .unwrap();
    assert_eq!(closed, vec!["lastfm".to_owned()]);
    let state = stored(&store, "source:listenbrainz:state");
    assert_eq!(state["watermark"], unix(ago(2)) + 1);
    // a replace with nothing to replace is a plain save
    let (_, closed) = runner
        .set_settings_replacing("listenbrainz", &json!({"poll_seconds": 60}), true)
        .unwrap();
    assert!(closed.is_empty());
}

// ---- the other sources ---------------------------------------------------------------------

#[test]
fn selfhosted_and_trakt_all_start_at_the_epoch_and_days_at_now_minus_days() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    let epoch = Utc::from_unix_seconds(0).unwrap().timestamp();
    for (name, key) in [
        ("maloja", "source:maloja:state"),
        ("koito", "source:koito:state"),
    ] {
        runner
            .set_settings(
                name,
                &json!({"enabled": true, "base_url": "http://127.0.0.1:4110",
                        "backfill_on_first_enable": "all"}),
            )
            .unwrap();
        let state = stored(&store, key);
        assert_eq!(state["collect_since"], epoch.as_str(), "{name}");
        assert_eq!(state["watermark"], 0);
        assert_eq!(
            runner.get_settings(name).unwrap()["backfill_on_first_enable"],
            "none"
        );
        runner
            .set_settings(
                name,
                &json!({"backfill_on_first_enable": "days", "backfill_days": 400}),
            )
            .unwrap();
        let state = stored(&store, key);
        assert_eq!(state["watermark"], unix(ago(400)), "{name}");
        runner
            .set_settings(name, &json!({"enabled": false}))
            .unwrap();
    }
    runner
        .set_settings(
            "trakt",
            &json!({"enabled": true, "backfill_on_first_enable": "all"}),
        )
        .unwrap();
    let state = stored(&store, "source:trakt:state");
    assert_eq!(state["since"], epoch.as_str(), "{state}");
    assert_eq!(runner.get_settings("trakt").unwrap()["backfill_days"], 0);
    runner
        .set_settings(
            "trakt",
            &json!({"backfill_on_first_enable": "days", "backfill_days": 36500}),
        )
        .unwrap();
    let state = stored(&store, "source:trakt:state");
    assert_eq!(state["since"], ago(36500).timestamp().as_str(), "{state}");
}

// ---- Maloja / Koito: a history beyond the page limit of one window ------------------------------

const BIG: i64 = 200_400; // more than 1000 pages of 200
const STEP: i64 = 60; // one listen a minute (a realistic density for Maloja's day filter)

/// Synthetic history: listen `i` happened at `newest - i * STEP` (newest first).
fn big_history_transport(koito: bool, newest: i64) -> Arc<Func> {
    Func::new(move |request, _| {
        let pairs: Vec<(String, String)> = request
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let get = |k: &str| param(&pairs, k);
        if koito && request.url.path().ends_with("now-playing") {
            return (
                200,
                json!({"currently_playing": false, "track": {"id": 0, "title": ""}}),
            );
        }
        let day = |text: String| -> i64 {
            let part: Vec<i64> = text.split('/').map(|p| p.parse().unwrap()).collect();
            unix(Utc::from_civil(part[0], part[1], part[2], 0, 0, 0, 0).unwrap())
        };
        let (lower, upper, page, limit) = if koito {
            (
                get("from").map_or(0, |v| v.parse().unwrap()),
                get("to").map_or(i64::MAX, |v| v.parse().unwrap()),
                get("page").unwrap().parse::<i64>().unwrap(),
                200,
            )
        } else {
            (
                get("from").map_or(0, day),
                get("to").map_or(i64::MAX, |v| day(v) + 86_399),
                get("page").unwrap().parse::<i64>().unwrap() + 1,
                200,
            )
        };
        // indices i with lower <= newest - i <= upper
        let first = (newest - upper.min(newest) + STEP - 1)
            .div_euclid(STEP)
            .max(0);
        let last = (newest - lower).div_euclid(STEP).min(BIG - 1);
        let start = first + (page - 1) * limit;
        let end = (start + limit - 1).min(last);
        let rows: Vec<Value> = (start..=end)
            .map(|i| {
                let at = newest - i * STEP;
                if koito {
                    json!({"time": Utc::from_unix_seconds(at).unwrap().json(),
                           "track": {"title": format!("T{at}"), "artists": [{"name": "A"}]}})
                } else {
                    json!({"time": at, "track": {"title": format!("T{at}"), "artists": ["A"], "album": null}})
                }
            })
            .collect();
        if koito {
            (
                200,
                json!({"items": rows, "has_next_page": end < last, "current_page": page}),
            )
        } else {
            (200, json!({"status": "ok", "list": rows}))
        }
    })
}

#[tokio::test(flavor = "current_thread")]
async fn selfhosted_all_beyond_the_page_limit_is_split_and_completes_across_rounds() {
    for name in ["koito", "maloja"] {
        let store = storage(DEVICE);
        let newest = unix(at()) - 1_000;
        let transport = big_history_transport(name == "koito", newest);
        let runner = runner(&store, transport.clone());
        runner
            .set_settings(
                name,
                &json!({"enabled": true, "base_url": "http://127.0.0.1:4110",
                        "backfill_on_first_enable": "all"}),
            )
            .unwrap();
        let source = runner.source(name).unwrap().clone();
        let ctx = context(&store, &runner, name, transport.clone());
        let key = format!("source:{name}:state");
        let mut rounds = 0;
        loop {
            rounds += 1;
            assert!(rounds < 400, "{name}: never finished");
            source.poll(&ctx).await.unwrap();
            if stored(&store, &key).get("pending").is_none() {
                break;
            }
        }
        assert!(
            rounds > 250,
            "{name}: {rounds} rounds, the window really was split"
        );
        assert_eq!(
            count(
                &store,
                &format!("SELECT COUNT(*) FROM events WHERE source = '{name}'")
            ),
            BIG,
            "{name}: nothing skipped, nothing written twice"
        );
        assert_eq!(
            stored(&store, &key)["watermark"],
            unix(at()),
            "{name}: the whole round's end"
        );
    }
}

#[test]
fn a_migrated_legacy_setting_still_validates() {
    let store = storage(DEVICE);
    let runner = runner(&store, Arc::new(Forbidden::default()));
    store
        .db
        .transaction(|c| {
            c.put_setting_json(
                "source:activitywatch",
                &json!({"enabled": false, "base_url": "http://127.0.0.1:5600", "backfill_on_first_enable": "days", "backfill_days": 90}),
            )?;
            c.put_setting_json("source:lastfm", &json!({"enabled": false, "username": "uu"}))
        })
        .unwrap();
    assert_eq!(
        runner.get_settings("activitywatch").unwrap()["backfill_days"],
        90
    );
    assert_eq!(
        runner.get_settings("lastfm").unwrap()["backfill_on_first_enable"],
        "none"
    );
}
