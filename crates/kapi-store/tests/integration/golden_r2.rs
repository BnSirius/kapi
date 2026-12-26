//! Driver for spec/golden/r2: replay each case's `girdi` through the Rust store and
//! compare the normalized table dump with the reference's `beklenen`, JSON for JSON.
//!
//! `spec/` is not bound into the `--rust` sandbox, so the 30 cases are mirrored under
//! `tests/golden/r2` and pinned to the SHA-256 sums of `spec/golden/SHA256SUMS`; when
//! `spec/golden/r2` is visible it must be byte-identical to the mirror.
use crate::common;
use common::golden::{dump, normalized, secret_count, storage};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{device, ownership, Error};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const SENTINEL_KEY: &str = "synthetic_secret";

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn pinned() -> Vec<(String, String)> {
    fs::read_to_string(golden_dir().join("SHA256SUMS"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, name) = line.split_once("  r2/").expect("sum line");
            (hash.to_owned(), name.to_owned())
        })
        .collect()
}

fn load(name: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(golden_dir().join("r2").join(name)).unwrap()).unwrap()
}

fn error_of(error: &Error) -> Value {
    json!({"error": error.class_name(), "detail": error.to_string()})
}

// ---- ingest-operations ---------------------------------------------------------------

fn run_ingest(case: &Value) -> Result<(), String> {
    let input = &case["girdi"];
    let device_id = input["device_id"].as_str().unwrap();
    let base = Utc::parse(input["clock"].as_str().unwrap()).unwrap();
    let store = storage(device_id);
    let clock = Arc::new(Mutex::new(base));
    let shared = clock.clone();
    let ingest = Ingest::with_clock(store.db.clone(), Arc::new(move || *shared.lock().unwrap()));
    let expected = case["beklenen"].as_array().unwrap();
    let operations = input["operations"].as_array().unwrap();
    assert_eq!(expected.len(), operations.len());
    for (index, operation) in operations.iter().enumerate() {
        let apply = || -> kapi_store::Result<Value> {
            let text = |key: &str| operation[key].as_str().unwrap();
            Ok(match text("op") {
                "clock" => {
                    let seconds = operation["seconds"].as_i64().unwrap();
                    *clock.lock().unwrap() = base.checked_add_seconds(seconds).unwrap();
                    Value::Null
                }
                "events" => {
                    let items: Vec<Event> = operation["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(Event::from_value)
                        .collect::<Result<_, _>>()?;
                    ingest.submit_events(&items)?.to_value()
                }
                "usage" => {
                    let items: Vec<UsageHour> = operation["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(UsageHour::from_value)
                        .collect::<Result<_, _>>()?;
                    ingest.upsert_usage(&items)?.to_value()
                }
                "pause" => {
                    ingest.pause(operation["minutes"].as_i64())?;
                    Value::Null
                }
                "resume" => {
                    ingest.resume()?;
                    Value::Null
                }
                "never_store" => json!(ingest.add_store_rule(text("field"), text("value"))?),
                "rename_device" => device::rename_device(&store.db, text("name"))?,
                "now" => json!(ingest.set_now(
                    text("slot"),
                    text("source"),
                    Some(&operation["payload"]).filter(|p| !p.is_null())
                )?),
                "snapshot" => json!(ingest.put_snapshot(
                    text("source"),
                    text("kind"),
                    text("key"),
                    &operation["payload"],
                    text("generation")
                )?),
                "finish_snapshots" => {
                    ingest.finish_snapshots(text("source"), text("kind"), text("generation"))?;
                    Value::Null
                }
                other => panic!("unknown op {other}"),
            })
        };
        let (result, error) = match apply() {
            Ok(value) => (value, Value::Null),
            Err(e) => (Value::Null, Value::String(e.to_string())),
        };
        let actual = json!({"sonuc": result, "hata": error, "tablolar": dump(&store.db)});
        if normalized(actual.clone()) != normalized(expected[index].clone()) {
            return Err(format!(
                "step {index} ({}):\n actual:   {}\n expected: {}",
                operation["op"],
                diff_summary(&actual, &expected[index]),
                "(see above)"
            ));
        }
    }
    Ok(())
}

/// Smallest differing sub-tree, to keep failures readable.
fn diff_summary(actual: &Value, expected: &Value) -> String {
    let (a, e) = (normalized(actual.clone()), normalized(expected.clone()));
    if let (Value::Object(a), Value::Object(e)) = (&a, &e) {
        for (key, value) in a {
            if e.get(key) != Some(value) {
                return format!("{key}: {value} != {}", e.get(key).unwrap_or(&Value::Null));
            }
        }
    }
    format!("{a} != {e}")
}

// ---- ownership ------------------------------------------------------------------------

fn state(db: &kapi_store::Database) -> Value {
    json!({"tablolar": dump(db), "sir_sayisi": secret_count(db)})
}

fn run_checkpoint(case: &Value) -> Result<(), String> {
    let input = &case["girdi"];
    let (source, issuer, target) = (
        input["source"].as_str().unwrap(),
        input["issuer"].as_str().unwrap(),
        input["target"].as_str().unwrap(),
    );
    let (a, b) = (storage(issuer), storage(target));
    let sentinel = input[SENTINEL_KEY].as_str().unwrap();
    for (key, value) in input["settings"].as_object().unwrap() {
        a.db.set_setting(key, &serde_json::to_string(value).unwrap())
            .unwrap();
    }
    for db in [&a.db, &b.db] {
        db.set_secret(&format!("source:{source}:token"), sentinel)
            .unwrap();
    }
    let record = ownership::release(&a.db, source, target).unwrap();
    assert!(
        !record.to_string().contains(sentinel),
        "handoff exported the sentinel"
    );
    let claimed = ownership::claim(&b.db, source, &record).unwrap();
    let actual =
        json!({"record": record, "claim": claimed, "issuer": state(&a.db), "target": state(&b.db)});
    compare(&actual, &case["beklenen"])
}

fn run_handoff(case: &Value) -> Result<(), String> {
    let input = &case["girdi"];
    let (source, issuer, target) = (
        input["source"].as_str().unwrap(),
        input["issuer"].as_str().unwrap(),
        input["target"].as_str().unwrap(),
    );
    let (a, b) = (storage(issuer), storage(target));
    let record = ownership::release(&a.db, source, target).unwrap();
    let claimed = ownership::claim(&b.db, source, &record).unwrap();
    let replay = ownership::claim(&b.db, source, &record).expect_err("replay must be refused");
    let actual = json!({"record": record, "claim": claimed, "replay": error_of(&replay),
        "issuer": dump(&a.db), "target": dump(&b.db)});
    compare(&actual, &case["beklenen"])
}

fn run_rejections(case: &Value) -> Result<(), String> {
    let input = &case["girdi"];
    let (a, b) = (
        storage(input["issuer"].as_str().unwrap()),
        storage(input["target"].as_str().unwrap()),
    );
    let mut record: Option<Value> = None;
    let expected = case["beklenen"].as_array().unwrap();
    for (index, operation) in input["operations"].as_array().unwrap().iter().enumerate() {
        let db = if operation["db"] == "issuer" {
            &a.db
        } else {
            &b.db
        };
        let outcome = if operation["op"] == "release" {
            ownership::release(
                db,
                operation["source"].as_str().unwrap(),
                operation["target"].as_str().unwrap(),
            )
            .inspect(|r| record = Some(r.clone()))
        } else {
            let mut value = record.clone().expect("claim needs a prior release");
            if let Some(cursor) = operation.get("cursor") {
                value["cursor"] = cursor.clone();
            }
            ownership::claim(db, "trakt", &value)
        };
        let (result, error) = match outcome {
            Ok(value) => (value, Value::Null),
            Err(e) => (Value::Null, error_of(&e)),
        };
        let actual = json!({"result": result, "error": error, "issuer": state(&a.db), "target": state(&b.db)});
        compare(&actual, &expected[index]).map_err(|e| format!("step {index}: {e}"))?;
    }
    Ok(())
}

fn compare(actual: &Value, expected: &Value) -> Result<(), String> {
    if normalized(actual.clone()) == normalized(expected.clone()) {
        Ok(())
    } else {
        Err(diff_summary(actual, expected))
    }
}

#[test]
fn r2_golden_cases() {
    let mut failures = Vec::new();
    let mut passed = 0;
    let sums = pinned();
    for (_, name) in &sums {
        let case = load(name);
        let outcome = match case["adapter"].as_str().unwrap() {
            "ingest-operations" => run_ingest(&case),
            "ownership-checkpoint" => run_checkpoint(&case),
            "ownership-handoff" => run_handoff(&case),
            "ownership-rejections" => run_rejections(&case),
            other => panic!("unknown adapter {other}"),
        };
        match outcome {
            Ok(()) => passed += 1,
            Err(reason) => failures.push(format!("{}: {reason}", case["id"])),
        }
    }
    eprintln!("R2 golden: {passed}/{} pass", sums.len());
    assert!(
        failures.is_empty(),
        "R2 golden failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn mirror_is_identical_to_the_pinned_spec_hashes() {
    for (hash, name) in pinned() {
        let bytes = fs::read(golden_dir().join("r2").join(&name)).unwrap();
        assert_eq!(
            hex::encode(Sha256::digest(&bytes)),
            hash,
            "{name} drifted from spec"
        );
        let spec = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../spec/golden/r2")
            .join(&name);
        if let Ok(original) = fs::read(spec) {
            assert_eq!(original, bytes, "{name}: spec changed, refresh the mirror");
        }
    }
}

#[test]
fn golden_directory_has_no_unlisted_files() {
    let mut files: Vec<String> = fs::read_dir(golden_dir().join("r2"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    let mut listed: Vec<String> = pinned().into_iter().map(|(_, n)| n).collect();
    listed.sort();
    assert_eq!(files, listed);
    assert_eq!(listed.len(), 30);
}
