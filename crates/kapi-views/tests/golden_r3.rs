//! Driver for spec/golden/r3: every case that is pure logic must match the
//! Python reference byte-for-byte (JSON equality).
//!
//! `view-projection`: the golden `now` input is the raw payload the Python
//! generator handed to the `NowState` pydantic model, whose defaults/canonical
//! timestamps appear in `beklenen`. `kapi-model` (R2) will own that model; here
//! `complete_now` is a *test-only* stand-in for exactly those two things.
mod common;
use kapi_views::{normalize, View};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

/// `spec/` is not bound into the `--rust` sandbox (only crates/vendor/...), so
/// the 16 R3 cases are mirrored under `tests/golden/` and pinned to the SHA-256
/// sums recorded in `spec/golden/SHA256SUMS`. If `spec/golden/r3` ever becomes
/// visible it is compared byte-for-byte with the mirror.
fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/r3")
}

fn sums() -> Vec<(String, String)> {
    let text = fs::read_to_string(golden_dir().join("../SHA256SUMS")).unwrap();
    text.lines()
        .map(|line| {
            let (hash, name) = line.split_once("  r3/").expect("sum line");
            (hash.to_owned(), name.to_owned())
        })
        .collect()
}

/// What `NowState.model_validate(...).model_dump(mode="json")` adds.
fn complete_now(now: &Value) -> Value {
    fn stamp(value: &Value) -> Value {
        match value.as_str() {
            Some(text) => Value::String(text.replace("+00:00", "Z")),
            None => value.clone(),
        }
    }
    fn fill(item: &Value, required: &[&str], optional: &[&str]) -> Value {
        if item.is_null() {
            return Value::Null;
        }
        let mut out = Map::new();
        for key in required.iter().chain(optional) {
            let value = item.get(*key).cloned().unwrap_or(Value::Null);
            let timestamp = matches!(*key, "since" | "started_at" | "expires_at");
            out.insert(
                (*key).to_owned(),
                if timestamp { stamp(&value) } else { value },
            );
        }
        Value::Object(out)
    }
    let slot = |name: &str| now.get(name).cloned().unwrap_or(Value::Null);
    json!({
        "listening": fill(&slot("listening"), &["title", "artist", "since"], &["album"]),
        "watching": fill(
            &slot("watching"),
            &["title", "since"],
            &["episode", "type", "show", "season", "episode_number", "started_at", "expires_at"],
        ),
        "app": fill(&slot("app"), &["name", "since"], &[]),
        "game": fill(&slot("game"), &["name", "since"], &[]),
        "updated_at": stamp(&now["updated_at"]),
    })
}

fn project(input: &Value) -> Value {
    let view = View::from_value(&input["view"]).expect("golden view parses");
    let devices = input["devices"].as_array().unwrap();
    let name_of = |id: &str| {
        devices
            .iter()
            .find(|d| d["id"] == id)
            .and_then(|d| d["name"].as_str())
    };
    let events: Vec<Value> = input["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| view.event_payload(event, name_of(event["device_id"].as_str()?)))
        .collect();
    let usage: Vec<Value> = input["usage"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| view.usage_allowed(u["kind"].as_str().unwrap(), u["name"].as_str().unwrap()))
        .cloned()
        .collect();
    json!({"events": events, "now": view.filter_now(&complete_now(&input["now"])), "usage": usage})
}

#[test]
fn r3_golden_cases() {
    let listed: Vec<String> = sums()
        .into_iter()
        .map(|(_, name)| name.trim_end_matches(".json").to_owned())
        .collect();
    assert_eq!(listed.len(), 16, "R3 case count changed");

    let (mut passed, mut failed, mut deferred) = (0, Vec::new(), Vec::new());
    for id in &listed {
        let case: Value = serde_json::from_str(
            &fs::read_to_string(golden_dir().join(format!("{id}.json"))).unwrap(),
        )
        .unwrap();
        match case["adapter"].as_str().unwrap() {
            "view-projection" => {
                let got = project(&case["girdi"]);
                if got == case["beklenen"] {
                    passed += 1;
                } else {
                    failed.push(format!("{id}:\n got {got}\nwant {}", case["beklenen"]));
                }
            }
            "normalize-text" => {
                let got: Vec<Value> = case["girdi"]["texts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| json!(normalize(t.as_str().unwrap())))
                    .collect();
                if Value::Array(got.clone()) == case["beklenen"] {
                    passed += 1;
                } else {
                    failed.push(format!("{id}: {got:?} != {}", case["beklenen"]));
                }
            }
            other => deferred.push(format!("{id} ({other})")),
        }
    }
    eprintln!(
        "R3 golden: {passed}/{} pass, {} deferred to R4: {deferred:?}",
        listed.len(),
        deferred.len()
    );
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
    assert!(
        deferred.is_empty(),
        "unexpected non-R3-logic adapters: {deferred:?}"
    );
    assert_eq!(passed, 16);
}

#[test]
fn mirror_is_identical_to_the_pinned_spec_hashes() {
    use sha2::{Digest, Sha256};
    for (hash, name) in sums() {
        let bytes = fs::read(golden_dir().join(&name)).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            hash,
            "{name} drifted from spec"
        );
        let spec = common::root().join("spec/golden/r3").join(&name);
        if let Ok(original) = fs::read(spec) {
            assert_eq!(original, bytes, "{name}: spec changed, refresh the mirror");
        }
    }
}

#[test]
fn golden_directory_has_no_unlisted_r3_files() {
    let mut files: Vec<String> = fs::read_dir(golden_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files.len(), 16, "{files:?}");
}

#[test]
fn golden_cases_pin_the_documented_defaults() {
    // r3-01-public / r3-03-device-names-off: the golden inputs themselves carry
    // the view; these assertions pin the *derived* expectations that matter
    // most for privacy, independently of the byte-level comparison above.
    let load = |id: &str| -> Value {
        serde_json::from_str(&fs::read_to_string(golden_dir().join(format!("{id}.json"))).unwrap())
            .unwrap()
    };
    let public = load("r3-01-public");
    let types: Vec<&str> = public["beklenen"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert!(!types.contains(&"achievement"), "achievement never public");
    let off = load("r3-03-device-names-off");
    assert!(off["beklenen"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e.get("device_name").is_none()));
}
