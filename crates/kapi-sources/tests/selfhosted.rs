//! S.1/S.2: Maloja and Koito readers. Yapay JSON fixture ve sahte aktarım; gerçek sunucu,
//! ağ, kasa veya servis yoktur. Ayrıştırma birim testleri `src/selfhosted.rs` içindedir;
//! burada çalıştırıcıyla birlikte sayfalama, imleç, bütçe, hata kodları, tek-müzik-kaynağı
//! kuralı, bağlantı testi ve sır/URL sözleşmeleri sınanır.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
mod support;

use kapi_sources::runner::{handle_outcome, run_round};
use kapi_sources::source::{Sleeper, SourceStatus};
use kapi_sources::{default_sources, RunnerError, SourceContext, SourceRunner, State, Transport};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const KEY: &str = "fixture-api-key-0123456789";
const PAGE: usize = 200;

fn fast_sleep() -> Sleeper {
    Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(1))))
}

fn make_runner(store: &Storage, transport: Arc<dyn Transport>) -> SourceRunner {
    SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport,
        fast_sleep(),
        default_sources(),
    )
}

type Sink = Arc<Mutex<Vec<SourceStatus>>>;

fn context(
    store: &Storage,
    runner: &SourceRunner,
    name: &str,
    transport: Arc<dyn Transport>,
) -> (SourceContext, Sink) {
    let sink: Sink = Arc::default();
    let handle = sink.clone();
    (
        SourceContext {
            db: store.db.clone(),
            ingest: store.ingest.clone(),
            settings: runner.settings(name).unwrap(),
            clock: store.clock.clone(),
            transport,
            publish: Arc::new(move |s| handle.lock().unwrap().push(s)),
            active: Arc::new(AtomicBool::new(true)),
            sleep: fast_sleep(),
        },
        sink,
    )
}

/// One scheduler round: poll, then publish the outcome like `run_source` does.
async fn round(runner: &SourceRunner, ctx: &SourceContext, name: &str) {
    let source = runner.source(name).unwrap().clone();
    let outcome = run_round(source.as_ref(), ctx).await;
    handle_outcome(source.as_ref(), ctx, outcome).await;
}

fn last(sink: &Sink) -> SourceStatus {
    let all = sink.lock().unwrap();
    all.last().unwrap().clone()
}

fn count(store: &Storage, sql: &str) -> i64 {
    store
        .db
        .read(|c| Ok(c.one(sql, [], |r| r.get(0))?.unwrap()))
        .unwrap()
}

fn now_seconds(store: &Storage) -> i64 {
    (store.clock)().micros() / 1_000_000
}

fn maloja_row(at: i64, n: usize) -> Value {
    json!({"time": at, "track": {"artists": ["Fixture Artist"], "title": format!("Song {n}"),
        "album": {"albumtitle": "Fixture Album", "artists": ["Fixture Artist"]}, "length": 200},
        "duration": 180, "origin": "client:fixture"})
}

fn maloja_page(newest: i64, first: usize, len: usize) -> Value {
    let rows: Vec<Value> = (0..len)
        .map(|i| maloja_row(newest - 10 * (first + i) as i64, first + i))
        .collect();
    json!({"status": "ok", "list": rows, "pagination": {"page": 0, "perpage": PAGE}})
}

fn koito_item(at: i64, n: usize) -> Value {
    let when = kapi_model::Utc::from_unix_seconds(at).unwrap().json();
    json!({"time": when, "track": {"id": n, "title": format!("Song {n}"), "image": {},
        "artists": [{"id": 1, "name": "Fixture Artist"}]}})
}

fn koito_page(newest: i64, first: usize, len: usize, page: i64, more: bool) -> Value {
    let items: Vec<Value> = (0..len)
        .map(|i| koito_item(newest - 10 * (first + i) as i64, first + i))
        .collect();
    json!({"items": items, "total_record_count": 999, "items_per_page": PAGE,
        "has_next_page": more, "current_page": page})
}

fn maloja_route(page: usize, body: Value) -> Value {
    json!({"eslesme": {"path": "/apis/mlj_1/scrobbles", "query": {"page": page.to_string()}},
           "yanitlar": [{"json": body}]})
}

fn koito_route(page: i64, body: Value) -> Value {
    json!({"eslesme": {"path": "/apis/web/v1/listens", "query": {"page": page.to_string()}},
           "yanitlar": [{"json": body}]})
}

fn koito_idle() -> Value {
    json!({"eslesme": {"path": "/apis/web/v1/now-playing"},
           "yanitlar": [{"json": {"currently_playing": false, "track": {"id": 0, "title": ""}}}]})
}

fn enabled(name: &str, store: &Storage, extra: Value) -> (SourceRunner, Value) {
    let _ = name;
    let mut settings = json!({"enabled": true, "base_url": "http://127.0.0.1:4110",
                              "backfill_on_first_enable": "days", "backfill_days": 1});
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    (make_runner(store, Arc::new(Forbidden::default())), settings)
}

// ---- Maloja: history, paging, cursor -----------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn maloja_pages_the_window_and_keeps_only_music_fields() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        maloja_route(0, maloja_page(now - 100, 0, PAGE)),
        maloja_route(1, maloja_page(now - 100, PAGE, 5)),
    ]));
    let (runner, settings) = enabled("maloja", &store, json!({}));
    runner.set_settings("maloja", &settings).unwrap();
    let (ctx, sink) = context(&store, &runner, "maloja", script.clone());
    round(&runner, &ctx, "maloja").await;

    assert_eq!(last(&sink).state, State::Ok, "{:?}", last(&sink));
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        205
    );
    // mapped to the music event model: artist, title, album, time (no duration/origin)
    let (artist, album, meta): (String, String, String) = store
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT subtitle, json_extract(meta_json,'$.album'), meta_json FROM events \
                 WHERE source = 'maloja' AND title = 'Song 0'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(
        (artist.as_str(), album.as_str()),
        ("Fixture Artist", "Fixture Album")
    );
    assert!(
        !meta.contains("origin") && !meta.contains("duration"),
        "{meta}"
    );

    let requests = script.drain(0);
    assert_eq!(requests.len(), 2, "{requests:?}");
    // day-resolution lower bound, widened by two days (since = now - 1 day)
    let day = |s: i64| {
        let (y, m, d, ..) = kapi_model::Utc::from_unix_seconds(s).unwrap().civil();
        format!("{y:04}/{m:02}/{d:02}")
    };
    for (i, request) in requests.iter().enumerate() {
        assert_eq!(request["sorgu"]["perpage"][0], PAGE.to_string());
        assert_eq!(request["sorgu"]["page"][0], i.to_string());
        assert_eq!(request["sorgu"]["from"][0], day(now - 3 * 86_400));
        assert!(request["sorgu"].get("key").is_none());
        assert_eq!(request["basliklar"]["user-agent"], "kapi/<surum>");
        assert!(request["basliklar"].get("authorization").is_none());
    }

    // the cursor moved to "now"; the next round only re-reads the short overlap window
    let state: Value = serde_json::from_str(
        &store
            .db
            .read(|c| {
                Ok(c.one(
                    "SELECT value_json FROM settings WHERE key = 'source:maloja:state'",
                    [],
                    |r| r.get::<_, String>(0),
                )?
                .unwrap())
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(state["watermark"], now);
    assert!(state.get("pending").is_none(), "{state}");
    round(&runner, &ctx, "maloja").await;
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        205
    );
}

#[tokio::test(flavor = "current_thread")]
async fn maloja_backfill_resumes_from_the_saved_page_across_rounds() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let mut routes: Vec<Value> = (0..4)
        .map(|p| maloja_route(p, maloja_page(now - 100, p * PAGE, PAGE)))
        .collect();
    routes.push(maloja_route(4, maloja_page(now - 100, 4 * PAGE, 7)));
    let script = Script::new(&Value::Array(routes));
    let (runner, settings) = enabled("maloja", &store, json!({}));
    runner.set_settings("maloja", &settings).unwrap();
    let (ctx, sink) = context(&store, &runner, "maloja", script.clone());

    round(&runner, &ctx, "maloja").await;
    let status = last(&sink);
    assert_eq!(
        (status.state, status.reason.as_deref()),
        (State::Degraded, Some("maloja_backfill_pending"))
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        800
    );
    assert_eq!(script.len(), 4, "a round reads at most four pages");

    round(&runner, &ctx, "maloja").await;
    assert_eq!(last(&sink).state, State::Ok);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        807
    );
    let requests = script.drain(4);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["sorgu"]["page"][0], "4");
}

#[tokio::test(flavor = "current_thread")]
async fn maloja_sends_the_key_only_when_configured_and_never_stores_it_in_settings() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([maloja_route(0, maloja_page(now - 100, 0, 3))]));
    let (runner, settings) = enabled("maloja", &store, json!({"api_key": format!("  {KEY} ")}));
    let public = runner.set_settings("maloja", &settings).unwrap();
    assert_eq!(public["api_key_set"], true);
    assert!(public.get("api_key").is_none());
    assert!(!public.to_string().contains(KEY));
    let stored: String = store
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT value_json FROM settings WHERE key = 'source:maloja'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert!(
        !stored.contains(KEY) && !stored.contains("api_key"),
        "{stored}"
    );
    assert_eq!(
        store
            .db
            .secret("source:maloja:api_key")
            .unwrap()
            .unwrap()
            .to_string(),
        KEY
    );
    assert_eq!(runner.get_settings("maloja").unwrap()["api_key_set"], true);

    let (ctx, sink) = context(&store, &runner, "maloja", script.clone());
    round(&runner, &ctx, "maloja").await;
    assert_eq!(last(&sink).state, State::Ok);
    assert_eq!(script.drain(0)[0]["sorgu"]["key"][0], KEY);

    // an empty key clears it; the other fields stay
    let public = runner
        .set_settings("maloja", &json!({"api_key": ""}))
        .unwrap();
    assert_eq!(public["api_key_set"], false);
    assert_eq!(public["base_url"], "http://127.0.0.1:4110");
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn unrecognised_shapes_stop_with_a_fixed_code_and_write_nothing() {
    for (name, route, bad) in [
        (
            "maloja",
            "/apis/mlj_1/scrobbles",
            json!({"status": "ok", "list": [{"time": "yesterday", "track": {"artists": ["A"], "title": "T"}}]}),
        ),
        ("maloja", "/apis/mlj_1/scrobbles", json!({"hello": "world"})),
        ("maloja", "/apis/mlj_1/scrobbles", json!([1, 2, 3])),
        (
            "koito",
            "/apis/web/v1/listens",
            json!({"items": [{"time": 1700000000, "track": {"title": "T", "artists": [{"name": "A"}]}}],
                   "has_next_page": false, "current_page": 1}),
        ),
        ("koito", "/apis/web/v1/listens", json!({"results": []})),
    ] {
        let store = storage(DEVICE);
        let script = Script::new(&json!([
            koito_idle(),
            {"eslesme": {"path": route}, "yanitlar": [{"json": bad}]},
        ]));
        let (runner, settings) = enabled(name, &store, json!({"api_key": KEY}));
        runner.set_settings(name, &settings).unwrap();
        let (ctx, sink) = context(&store, &runner, name, script.clone());
        round(&runner, &ctx, name).await;
        let status = last(&sink);
        assert_eq!(
            (status.state, status.reason.as_deref()),
            (
                State::Error,
                Some(format!("{name}_invalid_response").as_str())
            ),
            "{name}: {bad}"
        );
        assert_eq!(
            count(
                &store,
                &format!("SELECT COUNT(*) FROM events WHERE source = '{name}'")
            ),
            0
        );
        // the cursor did not advance past the window it was reading
        let watermark: i64 = serde_json::from_str::<Value>(
            &store
                .db
                .read(|c| {
                    Ok(c.one(
                        &format!(
                            "SELECT value_json FROM settings WHERE key = 'source:{name}:state'"
                        ),
                        [],
                        |r| r.get::<_, String>(0),
                    )?
                    .unwrap())
                })
                .unwrap(),
        )
        .unwrap()["watermark"]
            .as_i64()
            .unwrap();
        assert!(watermark < now_seconds(&store), "{name}");
        // no remote or secret content in what the panel can see
        let shown = format!("{:?}", status.to_value());
        assert!(!shown.contains(KEY) && !shown.contains("yesterday") && !shown.contains("hello"));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn http_failures_map_to_fixed_codes() {
    let cases: [(Value, &str, State); 7] = [
        (json!({"durum": 401}), "auth_required", State::Error),
        (json!({"durum": 403}), "auth_required", State::Error),
        (json!({"durum": 404}), "not_found", State::Error),
        (
            json!({"durum": 429, "basliklar": {"retry-after": "120"}}),
            "rate_limited",
            State::Degraded,
        ),
        (json!({"durum": 503}), "unavailable", State::Unreachable),
        (
            json!({"durum": 302, "basliklar": {"location": "https://elsewhere.invalid/"}}),
            "http_error",
            State::Error,
        ),
        (
            json!({"ag_hatasi": true}),
            "unavailable",
            State::Unreachable,
        ),
    ];
    for name in ["maloja", "koito"] {
        for (spec, code, state) in &cases {
            let store = storage(DEVICE);
            let path = if name == "maloja" {
                "/apis/mlj_1/scrobbles"
            } else {
                "/apis/web/v1/listens"
            };
            let script = Script::new(&json!([
                koito_idle(),
                {"eslesme": {"path": path}, "yanitlar": [spec]},
            ]));
            let (runner, settings) = enabled(name, &store, json!({}));
            runner.set_settings(name, &settings).unwrap();
            let (ctx, sink) = context(&store, &runner, name, script);
            round(&runner, &ctx, name).await;
            let status = last(&sink);
            let want = format!("{name}_{code}");
            // Koito asks `now-playing` first; the idle route is fine, so the failure is the page's
            assert_eq!(
                (status.state, status.reason.as_deref()),
                (*state, Some(want.as_str())),
                "{name} {spec}"
            );
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_and_compressed_bodies_are_refused_as_invalid() {
    let store = storage(DEVICE);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/mlj_1/scrobbles"},
         "yanitlar": [{"ham": {"bayt": 32, "adet": 2 * 1024 * 1024 + 1, "onek_json": null}}]},
    ]));
    let (runner, settings) = enabled("maloja", &store, json!({}));
    runner.set_settings("maloja", &settings).unwrap();
    let (ctx, sink) = context(&store, &runner, "maloja", script);
    round(&runner, &ctx, "maloja").await;
    assert_eq!(
        last(&sink).reason.as_deref(),
        Some("maloja_invalid_response")
    );

    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/mlj_1/scrobbles"},
         "yanitlar": [{"json": {"status": "ok", "list": []}, "basliklar": {"content-encoding": "gzip"}}]},
    ]));
    let (ctx, sink) = context(&store, &runner, "maloja", script);
    round(&runner, &ctx, "maloja").await;
    assert_eq!(
        last(&sink).reason.as_deref(),
        Some("maloja_invalid_response")
    );
}

// ---- Koito: auth, paging, now playing ----------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn koito_sends_the_token_header_pages_by_number_and_sets_now_playing() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/web/v1/now-playing"},
         "yanitlar": [{"json": {"currently_playing": true, "track": {"id": 7, "title": "Live Song",
            "artists": [{"id": 1, "name": "Live Artist"}], "album_id": 3}}}]},
        koito_route(1, koito_page(now - 100, 0, 2, 1, true)),
        koito_route(2, koito_page(now - 100, 2, 1, 2, false)),
    ]));
    let (runner, settings) = enabled("koito", &store, json!({"api_key": KEY}));
    runner.set_settings("koito", &settings).unwrap();
    let (ctx, sink) = context(&store, &runner, "koito", script.clone());
    round(&runner, &ctx, "koito").await;

    assert_eq!(last(&sink).state, State::Ok, "{:?}", last(&sink));
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM events WHERE source = 'koito'"),
        3
    );
    let payload: String = store
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT payload_json FROM now_state WHERE slot = 'listening' AND source = 'koito'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert!(
        payload.contains("Live Song") && payload.contains("Live Artist"),
        "{payload}"
    );

    let requests = script.drain(0);
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        assert_eq!(
            request["basliklar"]["authorization"],
            format!("Token {KEY}")
        );
        assert!(
            request["sorgu"].get("key").is_none(),
            "the key never goes into the URL"
        );
        assert_eq!(request["yontem"], "GET");
    }
    assert_eq!(requests[1]["sorgu"]["limit"][0], PAGE.to_string());
    assert_eq!(requests[1]["sorgu"]["page"][0], "1");
    assert_eq!(requests[2]["sorgu"]["page"][0], "2");
    // exact unix-second window: from = since (now - 1 day), to = now
    assert_eq!(requests[1]["sorgu"]["from"][0], (now - 86_400).to_string());
    assert_eq!(requests[1]["sorgu"]["to"][0], now.to_string());

    // nothing playing any more: the slot is cleared
    let script = Script::new(&json!([
        koito_idle(),
        koito_route(1, koito_page(now - 100, 0, 0, 1, false)),
    ]));
    let (ctx, _sink) = context(&store, &runner, "koito", script);
    round(&runner, &ctx, "koito").await;
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM now_state WHERE source = 'koito'"
        ),
        0
    );
}

#[tokio::test(flavor = "current_thread")]
async fn koito_without_a_key_sends_no_authorization_header() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        koito_idle(),
        koito_route(1, koito_page(now - 100, 0, 1, 1, false)),
    ]));
    let (runner, settings) = enabled("koito", &store, json!({}));
    runner.set_settings("koito", &settings).unwrap();
    let (ctx, sink) = context(&store, &runner, "koito", script.clone());
    round(&runner, &ctx, "koito").await;
    assert_eq!(last(&sink).state, State::Ok);
    for request in script.drain(0) {
        assert!(request["basliklar"].get("authorization").is_none());
    }
}

// ---- one music source at a time -----------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn only_one_music_source_can_be_enabled() {
    let store = storage(DEVICE);
    let runner = make_runner(&store, Arc::new(Forbidden::default()));
    let lastfm = json!({"enabled": true, "username": "fixture-user",
                        "api_key": "abcdef0123456789abcdef0123456789"});
    let listenbrainz = json!({"enabled": true, "username": "fixture-user",
                              "user_agent": "kapi/0.0.1 (maintainer@example.org)"});
    let maloja = json!({"enabled": true, "base_url": "http://127.0.0.1:4110"});
    let koito = json!({"enabled": true, "base_url": "http://127.0.0.1:4111"});
    let conflict = |r: Result<Value, RunnerError>| matches!(&r, Err(RunnerError::Value(m)) if m.contains("yalnız bir müzik kaynağı"));

    runner.set_settings("maloja", &maloja).unwrap();
    for (other, settings) in [
        ("koito", &koito),
        ("lastfm", &lastfm),
        ("listenbrainz", &listenbrainz),
    ] {
        assert!(
            conflict(runner.set_settings(other, settings)),
            "{other} vs maloja"
        );
    }
    // the refused attempt left nothing enabled
    assert!(!runner.settings("koito").unwrap().enabled());

    runner
        .set_settings("maloja", &json!({"enabled": false}))
        .unwrap();
    runner.set_settings("koito", &koito).unwrap();
    for (other, settings) in [
        ("maloja", &maloja),
        ("lastfm", &lastfm),
        ("listenbrainz", &listenbrainz),
    ] {
        assert!(
            conflict(runner.set_settings(other, settings)),
            "{other} vs koito"
        );
    }
    // and the other way round
    runner
        .set_settings("koito", &json!({"enabled": false}))
        .unwrap();
    runner.set_settings("lastfm", &lastfm).unwrap();
    assert!(conflict(runner.set_settings("maloja", &maloja)));
    assert!(conflict(runner.set_settings("koito", &koito)));
    runner
        .set_settings("lastfm", &json!({"enabled": false}))
        .unwrap();
    runner.set_settings("listenbrainz", &listenbrainz).unwrap();
    assert!(conflict(runner.set_settings("maloja", &maloja)));
    assert!(conflict(runner.set_settings("koito", &koito)));
}

// ---- settings and URL contract -----------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn settings_validate_the_address_and_never_send_a_request() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = make_runner(&store, forbidden.clone());
    for name in ["maloja", "koito"] {
        for bad in [
            "ftp://example.org",
            "http://user:secret@example.org",
            "https://example.org?x=1",
            "https://example.org/#frag",
            "http://169.254.169.254/",
            "http://0.0.0.0:80",
            "http://[fe80::1]/",
            "example.org",
        ] {
            let result = runner.set_settings(name, &json!({"enabled": true, "base_url": bad}));
            assert!(
                matches!(&result, Err(RunnerError::Value(m)) if !m.contains("secret")),
                "{name} {bad}: {result:?}"
            );
        }
        assert!(
            runner
                .set_settings(name, &json!({"enabled": true}))
                .is_err(),
            "address required"
        );
        assert!(runner
            .set_settings(name, &json!({"base_url": "http://x", "api_key": "a b"}))
            .is_err());
        assert!(runner.set_settings(name, &json!({"unknown": 1})).is_err());
        assert!(runner
            .set_settings(name, &json!({"poll_seconds": 5}))
            .is_err());
        assert!(runner
            .set_settings(name, &json!({"backfill_on_first_enable": "weekly"}))
            .is_err());
        // a private LAN address is the normal case and is accepted (and normalised)
        let ok = runner
            .set_settings(name, &json!({"base_url": " https://nas.lan:8443/music/ "}))
            .unwrap();
        assert_eq!(ok["base_url"], "https://nas.lan:8443/music");
        assert_eq!(ok["enabled"], false);
        assert_eq!(ok["poll_seconds"], 30);
    }
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn a_changed_address_restarts_the_history_window() {
    let store = storage(DEVICE);
    let (runner, settings) = enabled("maloja", &store, json!({}));
    runner.set_settings("maloja", &settings).unwrap();
    let state = |store: &Storage| -> Value {
        serde_json::from_str(
            &store
                .db
                .read(|c| {
                    Ok(c.one(
                        "SELECT value_json FROM settings WHERE key = 'source:maloja:state'",
                        [],
                        |r| r.get::<_, String>(0),
                    )?
                    .unwrap())
                })
                .unwrap(),
        )
        .unwrap()
    };
    let first = state(&store);
    store.set_time(kapi_model::Utc::from_unix_seconds(now_seconds(&store) + 3600).unwrap());
    runner
        .set_settings("maloja", &json!({"poll_seconds": 60}))
        .unwrap();
    assert_eq!(state(&store), first, "unrelated edits keep the cursor");
    runner
        .set_settings("maloja", &json!({"base_url": "https://other.example.org"}))
        .unwrap();
    assert_ne!(state(&store), first);
}

#[tokio::test(flavor = "current_thread")]
async fn a_changed_address_drops_the_stored_key_unless_a_new_one_is_sent() {
    let store = storage(DEVICE);
    let (runner, settings) = enabled("maloja", &store, json!({"api_key": KEY}));
    runner.set_settings("maloja", &settings).unwrap();
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_some());
    // same address (different spelling): the key stays
    runner
        .set_settings("maloja", &json!({"base_url": "HTTP://127.0.0.1:4110/"}))
        .unwrap();
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_some());
    // new address without a key: the key is dropped
    let public = runner
        .set_settings("maloja", &json!({"base_url": "https://other.example.org"}))
        .unwrap();
    assert_eq!(public["api_key_set"], false);
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_none());
    // new address with a new key: the new key is kept
    runner
        .set_settings(
            "maloja",
            &json!({"base_url": "https://third.example.org", "api_key": KEY}),
        )
        .unwrap();
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn the_connection_test_never_sends_the_stored_key_to_a_candidate_address() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/mlj_1/test"}, "yanitlar": [{"json": {"status": "ok"}}]},
        maloja_route(0, maloja_page(now - 100, 0, 1)),
    ]));
    let runner = make_runner(&store, script.clone());
    let (_, settings) = enabled("maloja", &store, json!({"api_key": KEY}));
    runner.set_settings("maloja", &settings).unwrap();
    let stored = settings["base_url"].as_str().unwrap().to_owned();
    // candidate address: no key is sent (Maloja without a key skips the key check)
    let result = runner
        .test_connection("maloja", &json!({"base_url": "http://127.0.0.1:4999"}))
        .await
        .unwrap();
    assert_eq!(result["ok"], true);
    let requests = script.drain(0);
    assert_eq!(requests.len(), 1);
    assert!(requests[0]["sorgu"].get("key").is_none(), "{requests:?}");
    // the stored address keeps using the stored key
    let result = runner
        .test_connection("maloja", &json!({"base_url": stored}))
        .await
        .unwrap();
    assert_eq!(result["ok"], true);
    let requests = script.drain(1);
    assert_eq!(requests[0]["sorgu"]["key"][0], KEY, "{requests:?}");
}

// ---- connection test ---------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn maloja_connection_test_checks_the_key_then_reads_one_row() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/mlj_1/test", "query": {"key": KEY}},
         "yanitlar": [{"json": {"status": "ok"}}]},
        {"eslesme": {"path": "/apis/mlj_1/test"}, "yanitlar": [{"durum": 403, "json": {"status": "error"}}]},
        maloja_route(0, maloja_page(now - 100, 0, 1)),
    ]));
    let runner = make_runner(&store, script.clone());
    runner
        .set_settings("maloja", &json!({"base_url": "http://127.0.0.1:4110"}))
        .unwrap();
    let result = runner
        .test_connection("maloja", &json!({"api_key": KEY}))
        .await
        .unwrap();
    assert_eq!(
        result,
        json!({"ok": true, "reason": null, "has_history": true,
               "latest_at": kapi_model::Utc::from_unix_seconds(now - 100).unwrap().timestamp()})
    );
    let requests = script.drain(0);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["sorgu"]["perpage"][0], "1");
    // nothing was saved by a test
    assert!(store.db.secret("source:maloja:api_key").unwrap().is_none());
    assert_eq!(runner.get_settings("maloja").unwrap()["api_key_set"], false);

    let wrong = runner
        .test_connection("maloja", &json!({"api_key": "wrong-key"}))
        .await
        .unwrap();
    assert_eq!(wrong["ok"], false);
    assert_eq!(wrong["reason"], "maloja_invalid_key");

    // a candidate address replaces the saved one without being saved
    let other = runner
        .test_connection("maloja", &json!({"base_url": "ftp://x"}))
        .await;
    assert!(other.is_err());
    // no address at all
    let empty = runner.test_connection("koito", &json!({})).await.unwrap();
    assert_eq!(
        (empty["ok"].clone(), empty["reason"].clone()),
        (json!(false), json!("koito_settings_required"))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn koito_connection_test_reports_history_and_auth_failures() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/web/v1/listens", "query": {"limit": "1"}},
         "yanitlar": [{"json": koito_page(now - 100, 0, 1, 1, true)}]},
    ]));
    let runner = make_runner(&store, script.clone());
    runner
        .set_settings("koito", &json!({"base_url": "http://127.0.0.1:4111"}))
        .unwrap();
    let ok = runner
        .test_connection("koito", &json!({"api_key": KEY}))
        .await
        .unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["has_history"], true);
    contract::Contract::load().check_schema("SourceTestResult", &ok);
    let requests = script.drain(0);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["basliklar"]["authorization"],
        format!("Token {KEY}")
    );
    assert_eq!(requests[0]["sorgu"]["page"][0], "1");

    for (spec, reason) in [
        (json!({"durum": 401}), "koito_auth_required"),
        (json!({"durum": 404}), "koito_not_found"),
        (
            json!({"json": {"surprise": true}}),
            "koito_invalid_response",
        ),
        (json!({"ag_hatasi": true}), "koito_unavailable"),
    ] {
        let script = Script::new(
            &json!([{"eslesme": {"path": "/apis/web/v1/listens"}, "yanitlar": [spec]}]),
        );
        let failing = make_runner(&store, script);
        let result = failing.test_connection("koito", &json!({})).await.unwrap();
        assert_eq!(result["ok"], false, "{reason}");
        assert_eq!(result["reason"], reason);
        assert_eq!(result["has_history"], false);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn empty_history_is_a_valid_connection() {
    let store = storage(DEVICE);
    let script = Script::new(&json!([
        {"eslesme": {"path": "/apis/mlj_1/scrobbles"}, "yanitlar": [{"json": {"status": "ok", "list": []}}]},
    ]));
    let runner = make_runner(&store, script);
    runner
        .set_settings("maloja", &json!({"base_url": "http://127.0.0.1:4110"}))
        .unwrap();
    let result = runner.test_connection("maloja", &json!({})).await.unwrap();
    assert_eq!(
        result,
        json!({"ok": true, "reason": null, "has_history": false, "latest_at": null})
    );
    contract::Contract::load().check_schema("SourceTestResult", &result);
}

// ---- ownership ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn handoff_carries_only_a_time_cursor_and_wipes_the_key() {
    for name in ["maloja", "koito"] {
        let store = storage(DEVICE);
        let now = now_seconds(&store);
        let script = Script::new(&json!([
            koito_idle(),
            maloja_route(0, maloja_page(now - 100, 0, 2)),
            koito_route(1, koito_page(now - 100, 0, 2, 1, false)),
        ]));
        let (runner, settings) = enabled(name, &store, json!({"api_key": KEY}));
        runner.set_settings(name, &settings).unwrap();
        let (ctx, sink) = context(&store, &runner, name, script);
        round(&runner, &ctx, name).await;
        assert_eq!(last(&sink).state, State::Ok);

        let record = runner.release(name, "server").await.unwrap();
        let cursor = record["cursor"].as_object().unwrap();
        let mut keys: Vec<&str> = cursor.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["collect_since", "watermark"], "{name}");
        assert!(!record.to_string().contains(KEY));
        assert!(store
            .db
            .secret(&format!("source:{name}:api_key"))
            .unwrap()
            .is_none());
        // released: settings are off, the address stays, the source is collected elsewhere
        let status = runner.status().unwrap();
        assert_eq!(status[name].reason.as_deref(), Some("collected_elsewhere"));
        assert!(!runner.settings(name).unwrap().enabled());

        // an addressed record: a cursor with an account binding is not part of this contract
        let cursor = json!({"collect_since": kapi_model::Utc::from_unix_seconds(now - 3600).unwrap().timestamp(),
                            "watermark": now - 3600});
        let record = |cursor: Value| {
            json!({"version": 1, "source": name, "issuer": PEER, "target": DEVICE,
                                            "generation": 5, "cursor": cursor})
        };
        let mut bound = cursor.clone();
        bound["account"] = json!("0".repeat(64));
        assert!(runner.claim(name, &record(bound)).await.is_err());
        runner.claim(name, &record(cursor)).await.unwrap();
        assert_eq!(runner.ownership(name).unwrap()["local"], true);
        // enabling resumes from the carried cursor
        runner
            .set_settings(
                name,
                &json!({"enabled": true, "base_url": "http://127.0.0.1:4110"}),
            )
            .unwrap();
        let state: String = store
            .db
            .read(|c| {
                Ok(c.one(
                    &format!("SELECT value_json FROM settings WHERE key = 'source:{name}:state'"),
                    [],
                    |r| r.get(0),
                )?
                .unwrap())
            })
            .unwrap();
        assert!(
            state.contains(&format!("\"watermark\":{}", now - 3600)),
            "{state}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn foreign_owner_means_zero_requests() {
    let store = storage(DEVICE);
    let forbidden = Arc::new(Forbidden::default());
    let runner = make_runner(&store, forbidden.clone());
    runner
        .set_settings(
            "koito",
            &json!({"enabled": true, "base_url": "http://127.0.0.1:4111"}),
        )
        .unwrap();
    runner.release("koito", "server").await.unwrap();
    runner.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(forbidden.calls.load(Ordering::SeqCst), 0);
    assert!(matches!(
        runner.test_connection("koito", &json!({})).await,
        Err(RunnerError::Conflict(_))
    ));
    runner.stop().await.unwrap();
}

// ---- purge -------------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn purge_removes_events_and_the_cursor_but_keeps_the_settings() {
    let store = storage(DEVICE);
    let now = now_seconds(&store);
    let script = Script::new(&json!([maloja_route(0, maloja_page(now - 100, 0, 3))]));
    let (runner, settings) = enabled("maloja", &store, json!({"api_key": KEY}));
    runner.set_settings("maloja", &settings).unwrap();
    let (ctx, _sink) = context(&store, &runner, "maloja", script);
    round(&runner, &ctx, "maloja").await;
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        3
    );
    assert_eq!(runner.purge("maloja").unwrap(), 3);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM events WHERE source = 'maloja'"
        ),
        0
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM settings WHERE key = 'source:maloja:state'"
        ),
        0
    );
    assert_eq!(
        runner.get_settings("maloja").unwrap()["base_url"],
        "http://127.0.0.1:4110"
    );
}
