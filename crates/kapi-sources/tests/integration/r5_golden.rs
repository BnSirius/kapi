//! R5 altın vakalar: `spec/golden/r5/*.json` içindeki 166 vaka (ActivityWatch, Last.fm,
//! ListenBrainz, Super Productivity; R5b: Trakt, Steam, Hardcover) kayıtlı referans çıktılarıyla birebir
//! aynı kayıt/durum/istek dizisini üretmeli. Atlanan vaka yoktur.
//!
//! Her vaka sahte yanıt dizisiyle (soket yok) yeniden oynatılır; gerçek ağ, anahtarlık,
//! kasa veya servis kullanılmaz.
use crate::support;

use kapi_model::Utc;
use kapi_sources::activitywatch::{ActivityWatch, STATE_KEY as ACTIVITYWATCH_STATE_KEY};
use kapi_sources::hardcover::Hardcover;
use kapi_sources::lastfm::LastFm;
use kapi_sources::listenbrainz::ListenBrainz;
use kapi_sources::source::{Sleeper, SourceStatus};
use kapi_sources::steam::Steam;
use kapi_sources::superproductivity::SuperProductivity;
use kapi_sources::trakt::Trakt;
use kapi_sources::{DesktopNames, PollError, Source, SourceContext, SourceRunner, Transport};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const SOURCES: [&str; 7] = [
    "activitywatch",
    "lastfm",
    "listenbrainz",
    "superproductivity",
    "hardcover",
    "steam",
    "trakt",
];

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/golden")
}

fn make_source(name: &str) -> Arc<dyn Source> {
    match name {
        "activitywatch" => Arc::new(ActivityWatch::with_options(
            DesktopNames::new(Some(vec![PathBuf::from("/nonexistent-kapi-golden")]), None),
            None,
        )),
        "lastfm" => Arc::new(LastFm::new()),
        "listenbrainz" => Arc::new(ListenBrainz::new()),
        "superproductivity" => Arc::new(SuperProductivity::new()),
        "trakt" => Arc::new(Trakt::new()),
        "steam" => Arc::new(Steam::new()),
        "hardcover" => Arc::new(Hardcover::new()),
        other => panic!("not a golden source: {other}"),
    }
}

/// Before comparing: the one-shot fields must be back at `none`/`0` wherever a stored source
/// setting appears (the frozen dumps carry the old `backfill_days_on_first_enable: 0` instead),
/// and a status carries `handover: null` (no other music source has a listen here).
/// The ActivityWatch baseline is collector state absent from the frozen dumps. Its contents
/// and lifetime are covered by the partial-hour behavior tests.
fn strip_new_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.contains_key("backfill_on_first_enable") {
                assert_eq!(map["backfill_on_first_enable"], "none", "{map:?}");
                assert_eq!(map["backfill_days"], 0, "{map:?}");
                map.remove("backfill_on_first_enable");
                map.remove("backfill_days");
            }
            if map.contains_key("handover") && map.contains_key("last_sync") {
                assert_eq!(map["handover"], Value::Null, "{map:?}");
                map.remove("handover");
            }
            if map.get("key").and_then(Value::as_str) == Some(ACTIVITYWATCH_STATE_KEY) {
                map.get_mut("value_json")
                    .and_then(Value::as_object_mut)
                    .expect("ActivityWatch state is an object")
                    .remove("partial_base");
            }
            map.values_mut().for_each(strip_new_fields);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_new_fields),
        _ => {}
    }
}

fn error_dump(source: &dyn Source, error: &PollError) -> Value {
    match error {
        PollError::Source(e) => json!({
            "neden": e.reason, "ulasilamaz": e.unreachable, "dusuk": e.degraded, "durum": e.state(),
        }),
        _ => json!({
            "neden": source.failure_reason(), "ulasilamaz": false, "dusuk": false,
            "durum": "error", "beklenmeyen_istisna": true,
        }),
    }
}

fn play(scenario: &Value) -> Vec<Value> {
    let name = scenario["kaynak"].as_str().unwrap();
    let store = storage(DEVICE);
    let script = Script::new(&scenario["rotalar"]);
    let transport: Arc<dyn Transport> = script.clone();
    let sleeps: Arc<Mutex<Vec<u64>>> = Arc::default();
    let recorder = sleeps.clone();
    let sleep: Sleeper = Arc::new(move |seconds| {
        recorder.lock().unwrap().push(seconds);
        Box::pin(async {})
    });
    let statuses: Arc<Mutex<Vec<SourceStatus>>> = Arc::default();
    let runner_source = make_source(name);
    let runner = SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport.clone(),
        sleep.clone(),
        vec![runner_source],
    );
    runner
        .set_settings(name, &current_settings(&scenario["ayarlar"]))
        .unwrap();
    let collector = statuses.clone();
    let mut ctx = SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings: runner.settings(name).unwrap(),
        clock: store.clock.clone(),
        transport: transport.clone(),
        publish: Arc::new(move |s| collector.lock().unwrap().push(s)),
        active: Arc::new(AtomicBool::new(true)),
        sleep: sleep.clone(),
    };
    let mut source = make_source(name);
    if name == "trakt" {
        if let Some(token) = scenario.get("trakt_jeton").filter(|v| !v.is_null()) {
            Trakt::new().store_token(&ctx, token).unwrap();
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut turns = Vec::new();
    for (index, turn) in scenario["turlar"].as_array().unwrap().iter().enumerate() {
        let seconds = turn.get("saniye").and_then(Value::as_i64).unwrap_or(0);
        store.set_time(at().checked_add_seconds(seconds).unwrap());
        if turn.get("yeniden_baslat").and_then(Value::as_bool) == Some(true) {
            source = make_source(name);
        }
        for (key, add) in [
            ("saklama_kurali_ekle", true),
            ("saklama_kurali_kaldir", false),
        ] {
            for pair in turn
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (field, value) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
                if add {
                    store.ingest.add_store_rule(field, value).unwrap();
                } else {
                    store.ingest.remove_store_rule(field, value).unwrap();
                }
            }
        }
        if let Some(settings) = turn.get("ayar").filter(|v| !v.is_null()) {
            runner
                .set_settings(name, &current_settings(settings))
                .unwrap();
            ctx.settings = runner.settings(name).unwrap();
        }
        match turn.get("duraklat").and_then(Value::as_bool) {
            Some(true) => store.ingest.pause(None).unwrap(),
            Some(false) => store.ingest.resume().unwrap(),
            None => {}
        }
        let (start, status_start, sleep_start) = (
            script.len(),
            statuses.lock().unwrap().len(),
            sleeps.lock().unwrap().len(),
        );
        let outcome = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), source.poll(&ctx)).await
        });
        let error = match outcome {
            Ok(Ok(())) => Value::Null,
            Ok(Err(e)) => error_dump(source.as_ref(), &e),
            Err(_) => error_dump(source.as_ref(), &PollError::Other("timeout".into())),
        };
        turns.push(json!({
            "tur": index,
            "saat": Utc::json(*store.now.lock().unwrap()),
            "hata": error,
            "yayinlanan_durumlar": statuses.lock().unwrap()[status_start..].iter().map(SourceStatus::to_value).collect::<Vec<_>>(),
            "istekler": script.drain(start),
            "bekleme": sleeps.lock().unwrap()[sleep_start..].to_vec(),
            "tablolar": normalized(&store.db),
        }));
    }
    let mut turns = Value::Array(turns);
    strip_new_fields(&mut turns);
    turns.as_array().unwrap().clone()
}

/// The reference's default Super Productivity agent counts as our client marker in `beklenen`.
fn normalize_expected(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(agent)) = map.get_mut("user-agent") {
                *agent = replace_version(agent);
            }
            // The old one-shot is always consumed (0) in the frozen dumps; see `strip_new_fields`.
            if let Some(old) = map.remove("backfill_days_on_first_enable") {
                assert_eq!(old, 0);
            }
            for v in map.values_mut() {
                normalize_expected(v);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_expected),
        _ => {}
    }
}

fn first_difference(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys().chain(y.keys()) {
                match (x.get(key), y.get(key)) {
                    (Some(l), Some(r)) => {
                        if let Some(d) = first_difference(&format!("{path}.{key}"), l, r) {
                            return Some(d);
                        }
                    }
                    _ => return Some(format!("{path}.{key}: only on one side")),
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path}: length {} vs {}", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (l, r))| first_difference(&format!("{path}[{i}]"), l, r))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: rust={a} reference={b}")),
    }
}

#[test]
fn r5_golden_cases_replay_identically() {
    let dir = golden_dir();
    let index: Value =
        serde_json::from_slice(&std::fs::read(dir.join("INDEX.json")).unwrap()).unwrap();
    let (mut passed, mut failures) = (Vec::new(), Vec::new());
    for entry in index["vakalar"].as_array().unwrap() {
        if entry["faz"] != "R5" {
            continue;
        }
        let id = entry["id"].as_str().unwrap();
        let bytes = std::fs::read(dir.join(entry["dosya"].as_str().unwrap())).unwrap();
        assert_eq!(
            hex::encode(Sha256::digest(&bytes)),
            entry["sha256"].as_str().unwrap(),
            "{id} sha256"
        );
        let case: Value = serde_json::from_slice(&bytes).unwrap();
        let source = case["girdi"]["kaynak"].as_str().unwrap().to_owned();
        assert!(SOURCES.contains(&source.as_str()), "{id}: unknown source");
        let scenario = case["girdi"].clone();
        let result = std::panic::catch_unwind(move || play(&scenario));
        let mut expected = case["beklenen"].clone();
        normalize_expected(&mut expected);
        match result {
            Ok(actual) => match first_difference(id, &Value::Array(actual), &expected) {
                None => passed.push(id.to_owned()),
                Some(diff) => failures.push(diff),
            },
            Err(_) => failures.push(format!("{id}: panicked")),
        }
    }
    eprintln!(
        "R5 golden: {} passed, {} failed",
        passed.len(),
        failures.len()
    );
    assert!(failures.is_empty(), "failures:\n{}", failures.join("\n"));
    assert_eq!(passed.len(), 166, "every R5 golden case must replay");
}
