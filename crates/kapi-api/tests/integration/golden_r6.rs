//! Driver for `spec/golden/r6` (`summary-queries`, `summary-queries-hashed`): every case is
//! replayed through the Rust store — each query twice, through the synchronous compatibility
//! path (groups in RAM) and through the 4.1 job path (groups in encrypted `summary_groups`,
//! the way the API serves them) — and compared with the reference's `beklenen`, JSON for JSON (or by
//! the SHA-256 of the reference's canonical text for the large generated year).
//!
//! `spec/` is bound read-only into the sandbox; the files are also pinned to
//! `spec/golden/SHA256SUMS` so a silently edited expectation cannot make a test pass.
#[path = "../common/synth.rs"]
mod synth;

use kapi_api::bridge::{kview, Policy};
use kapi_model::{json_text, Event, UsageHour, Utc, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::summaries::{summary, SummaryQuery};
use kapi_store::summary_jobs::SummaryJobs;
use kapi_store::views::{event_type_names, View, ViewStore, NOW_SLOTS, USAGE_KINDS};
use kapi_store::{Database, KdfParams, Vault};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

const PASSWORD: &str = "golden-synthetic-password";
const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};
const AT: &str = "2026-11-15T12:30:00Z";
const BATCH: usize = 500;

fn golden_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/golden")
}

fn load_case(id: &str) -> Value {
    let path = golden_root().join("r6").join(format!("{id}.json"));
    let bytes = fs::read(&path).unwrap();
    let sums = fs::read_to_string(golden_root().join("SHA256SUMS")).unwrap();
    let wanted = sums
        .lines()
        .find_map(|line| {
            line.split_once("  r6/")
                .filter(|(_, n)| *n == format!("{id}.json"))
        })
        .unwrap_or_else(|| panic!("{id} is not pinned in SHA256SUMS"))
        .0;
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        wanted,
        "{id} differs from its pin"
    );
    serde_json::from_slice(&bytes).unwrap()
}

struct Store {
    _dir: tempfile::TempDir,
    _vault: Arc<Vault>,
    db: Arc<Database>,
    ingest: Ingest,
}

fn store() -> Store {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(dir.path().join("data"), PASSWORD, KDF).unwrap();
    let device = synth::DEVICE.to_owned();
    let db = Arc::new(
        Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(device.clone()),
        )
        .unwrap(),
    );
    let at = Utc::parse(AT).unwrap();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || at));
    Store {
        _dir: dir,
        _vault: vault,
        db,
        ingest,
    }
}

fn load(store: &Store, events: &[Value], usage: &[Value]) {
    for chunk in events.chunks(BATCH) {
        let batch: Vec<Event> = chunk
            .iter()
            .map(|e| Event::from_value(e).unwrap())
            .collect();
        let result = store.ingest.submit_events(&batch).unwrap();
        assert_eq!(
            result.inserted as usize,
            batch.len(),
            "synthetic events were lost: {result:?}"
        );
    }
    for chunk in usage.chunks(BATCH) {
        let rows: Vec<UsageHour> = chunk
            .iter()
            .map(|u| UsageHour::from_value(u).unwrap())
            .collect();
        store.ingest.upsert_usage(&rows).unwrap();
    }
    let count = |table: &str| -> i64 {
        store
            .db
            .read(|c| c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)))
            .unwrap()
            .unwrap()
    };
    assert_eq!(count("events"), events.len() as i64);
    assert_eq!(count("usage_hours"), usage.len() as i64);
}

fn names(list: &Value, default: &[&str]) -> Vec<String> {
    match list.as_array() {
        Some(items) => items
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect(),
        None => default.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn make_view(db: &Database, spec: &Value) -> View {
    let views = ViewStore::new(db);
    if spec["id"] == "owner" {
        return views.resolve("owner").unwrap();
    }
    let allow = &spec["izin"];
    let (types, slots, kinds) = (
        names(&allow["event_types"], &event_type_names()),
        names(&allow["now_slots"], &NOW_SLOTS),
        names(&allow["usage_kinds"], &USAGE_KINDS),
    );
    fn refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }
    let created = views
        .create(
            "golden-view",
            &refs(&types),
            &refs(&slots),
            &refs(&kinds),
            false,
        )
        .unwrap();
    for rule in spec["kurallar"].as_array().unwrap() {
        views
            .rule(
                &created.id,
                rule[0].as_str().unwrap(),
                rule[1].as_str().unwrap(),
                false,
            )
            .unwrap();
    }
    views.get(&created.id).unwrap()
}

fn query(q: &Value) -> SummaryQuery {
    SummaryQuery {
        year: q["yil"].as_i64().unwrap(),
        month: q["ay"].as_i64(),
        limit: q["limit"].as_i64().unwrap(),
        device_id: q["cihaz"].as_str().map(str::to_owned),
        zone: Zone::utc(),
    }
}

/// Run the 4.1 job to completion exactly like repeated `GET /v1/summary/jobs/{id}`.
fn through_job(jobs: &SummaryJobs, view: &View, q: &SummaryQuery) -> Value {
    let policy = Arc::new(Policy(kview(view).unwrap()));
    let id = jobs.start("reader", view, policy, q).unwrap();
    for _ in 0..100_000 {
        jobs.get(&id, "reader", view).unwrap();
        if let Some(text) = jobs.advance(&id).unwrap() {
            return serde_json::from_str(&text).unwrap();
        }
    }
    panic!("the job never settled");
}

/// The reference `json.dumps(sort_keys=True, indent=2, ensure_ascii=False) + "\n"`.
fn canonical(value: &Value) -> String {
    fn walk(value: &Value, indent: usize, out: &mut String) {
        let pad = |n: usize, out: &mut String| out.push_str(&" ".repeat(n));
        match value {
            Value::Array(items) if !items.is_empty() => {
                out.push_str("[\n");
                for (index, item) in items.iter().enumerate() {
                    pad(indent + 2, out);
                    walk(item, indent + 2, out);
                    out.push_str(if index + 1 < items.len() { ",\n" } else { "\n" });
                }
                pad(indent, out);
                out.push(']');
            }
            Value::Object(map) if !map.is_empty() => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(b.0));
                out.push_str("{\n");
                for (index, (key, item)) in entries.iter().enumerate() {
                    pad(indent + 2, out);
                    out.push_str(&json_text(&Value::String((*key).clone())).unwrap());
                    out.push_str(": ");
                    walk(item, indent + 2, out);
                    out.push_str(if index + 1 < entries.len() {
                        ",\n"
                    } else {
                        "\n"
                    });
                }
                pad(indent, out);
                out.push('}');
            }
            other => out.push_str(&json_text(other).unwrap()),
        }
    }
    let mut out = String::new();
    walk(value, 0, &mut out);
    out.push('\n');
    out
}

fn first_difference(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys().chain(y.keys()) {
                let (l, r) = (x.get(key), y.get(key));
                match (l, r) {
                    (Some(l), Some(r)) => {
                        if let Some(found) = first_difference(l, r, &format!("{path}.{key}")) {
                            return Some(found);
                        }
                    }
                    _ => return Some(format!("{path}.{key}: missing on one side")),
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
                .find_map(|(i, (l, r))| first_difference(l, r, &format!("{path}[{i}]")))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: {a} vs {b}")),
    }
}

/// Rust-native addition: `totals.watch` carries movies/episodes/other, which the frozen reference
/// answers never had. Checks that the three add up to the main total, then removes them so the
/// rest compares exactly.
fn strip_watch_split(body: &mut Value) {
    for place in [Some("totals"), Some("comparison")] {
        let totals = match place {
            Some("comparison") => body.get_mut("comparison").and_then(|c| c.get_mut("totals")),
            _ => body.get_mut("totals"),
        };
        let Some(watch) = totals
            .and_then(|t| t.get_mut("watch"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        // the distinct counts are Rust-native too: frozen reference answers never had them
        watch.remove("shows_count").expect("shows_count");
        let mut split: Vec<Value> = ["movies", "episodes", "other"]
            .iter()
            .map(|k| watch.remove(*k).expect("watch split part"))
            .collect();
        split[0]
            .as_object_mut()
            .and_then(|m| m.remove("distinct_count"))
            .expect("distinct_count");
        for field in ["count", "duration_known_count", "estimated_count"] {
            let sum: i64 = split.iter().map(|p| p[field].as_i64().unwrap()).sum();
            assert_eq!(json!(sum), watch[field], "watch split {field}");
        }
    }
}

fn run(id: &str) {
    let case = load_case(id);
    assert_eq!(case["faz"], "R6");
    let input = &case["girdi"];
    let hashed = case["adapter"] == "summary-queries-hashed";
    assert!(hashed || case["adapter"] == "summary-queries");
    let store = store();
    let (events, usage): (Vec<Value>, Vec<Value>) = if input["olaylar"] == "uretici" {
        let params = synth::Params::from_value(&input["uretici"][0]);
        (synth::synth_events(params), synth::synth_usage(params))
    } else {
        (
            input["olaylar"].as_array().unwrap().clone(),
            input["kullanim"].as_array().unwrap().clone(),
        )
    };
    load(&store, &events, &usage);
    if let Some(tasks) = input.get("gorevler") {
        let days = input["gunler"].as_array().unwrap();
        assert!(store
            .ingest
            .replace_productivity(tasks.as_array().unwrap(), days)
            .unwrap());
    }
    let view = make_view(&store.db, &input["gorunum"]);
    let policy = Policy(kview(&view).unwrap());
    let jobs = SummaryJobs::new(store.db.clone()).unwrap();
    let expected = case["beklenen"]["ozetler"].as_array().unwrap();
    let plan = input["sorgular"].as_array().unwrap();
    assert_eq!(plan.len(), expected.len());
    let mut failures = Vec::new();
    for (index, (q, want)) in plan.iter().zip(expected).enumerate() {
        assert_eq!(&want["sorgu"], q);
        let request = query(q);
        let direct = summary(&store.db, &request, &view, &policy).unwrap();
        let job = through_job(&jobs, &view, &request);
        let (mut direct, mut job) = (direct, job);
        strip_watch_split(&mut direct);
        strip_watch_split(&mut job);
        for (path, got) in [("sync", &direct), ("job", &job)] {
            let problem = if hashed {
                let digest = hex::encode(Sha256::digest(canonical(got).as_bytes()));
                (digest != want["ozet_sha256"].as_str().unwrap())
                    .then(|| format!("sha256 {digest} != {}", want["ozet_sha256"]))
                    .or_else(|| first_difference(&got["totals"], &want["toplamlar"], "totals"))
            } else {
                first_difference(got, &want["ozet"], "ozet")
            };
            if let Some(problem) = problem {
                failures.push(format!("{id} query {index} ({path}): {problem}"));
            }
        }
        assert_eq!(direct, job, "{id} query {index}: the two paths disagree");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // finished jobs leave no partial groups behind
    let groups: i64 = store
        .db
        .read(|c| c.one("SELECT COUNT(*) FROM summary_groups", [], |r| r.get(0)))
        .unwrap()
        .unwrap();
    assert_eq!(
        groups, 0,
        "{id}: summary_groups is not empty after the jobs"
    );
}

macro_rules! golden {
    ($($name:ident => $id:literal),+ $(,)?) => {
        $(#[test] fn $name() { run($id) })+
    };
}

golden! {
    small_year_owner => "r6-small-year-owner",
    small_year_hide_title_app => "r6-small-year-hide-title-app",
    small_year_listen_only => "r6-small-year-listen-only",
    medium_year_owner => "r6-medium-year-owner",
    medium_year_hide_title_app => "r6-medium-year-hide-title-app",
    large_year_generator => "r6-large-year-generator",
    boundaries_work_owner => "r6-boundaries-work-owner",
    boundaries_work_restricted => "r6-boundaries-work-restricted",
    boundaries_work_no_work => "r6-boundaries-work-no-work",
}

#[test]
fn the_r6_set_has_exactly_these_nine_cases() {
    let mut files: Vec<String> = fs::read_dir(golden_root().join("r6"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files.len(), 9, "{files:?}");
    for file in &files {
        let id = file.strip_suffix(".json").unwrap();
        let case = load_case(id);
        assert_eq!(case["id"], id);
    }
}
