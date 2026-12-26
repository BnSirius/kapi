//! Driver for `spec/golden/r4` (`http-testclient`): replay each case against the Rust server
//! in-process (no sockets) and compare status, selected headers, cookies and body with the
//! reference, JSON for JSON. `spec/` is bound read-only into the sandbox.
//!
//! All 79 cases must match exactly (R6 removed the provisional `501` exception of the five
//! summary cases). The two summary-job cases ran in the reference with `PAGES_PER_TURN = 1`; the driver
//! sets the same limit through `Config::summary_limits`, and the `{is}` placeholder of their
//! paths is the job id of the latest `job_id` answer.
//! Deliberate normalizations (same as the generator'''s own):
//! * The view/token identifiers are random in Rust; they are normalized to the generator's
//!   fixed values before comparison (as the generator itself scrubs token ids and job ids).
//! * P.2 (single error shape): every error body now also carries a `code`. The reference
//!   bodies are pinned (`spec/golden/SHA256SUMS`) and have none, so the driver drops a `code`
//!   that is only the generic status code (`kapi_api::codes::for_status`) or one of the P.3
//!   input codes (`BAD_JSON`, `FIELD_*`, `QUERY_INVALID`, `BAD_CONTENT_TYPE`: all `400`); a
//!   specific code (`SYNC_*`, `PAIR_*`, ...) would stay and fail the comparison.
//! * G3 (`/openapi.json` → 404) has no unlocked case in the set; the locked case (503) matches.
//! * `r4-panel-html`: the panel page evolves with the panel, so its body hash and size are
//!   compared with the current `spec/openapi/panel-assets.json` entry for `index.html` (itself
//!   checked byte-for-byte by `kabul`) instead of the frozen reference value; status and security
//!   headers are still compared with the reference.
//! * `r4-summary-job-lifecycle`: since commit `63bf1a0` added a 4th event scan range
//!   (`range == 3`: listens in `[lo - track_length::MAX_LENGTH_S, lo)` with `ended_at IS NULL`)
//!   to carry cached track-length estimates across period boundaries, a full owner summary with
//!   `pages_per_turn = 1` runs 6 bounded pages instead of 5. The driver replays one extra
//!   `GET /v1/summary/jobs/{is}` poll expecting `202 pending` before the final `200` step, keeping
//!   the frozen reference untouched.
use crate::common;
use common::*;
use kapi_model::{Event, UsageHour};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;

const HEADERS: [&str; 12] = [
    "cache-control",
    "x-content-type-options",
    "referrer-policy",
    "retry-after",
    "content-type",
    "content-security-policy",
    "www-authenticate",
    "x-frame-options",
    "permissions-policy",
    "cross-origin-resource-policy",
    "cross-origin-opener-policy",
    "allow",
];
const PRIVATE_VIEW: &str = "00000000-0000-4000-8000-000000000002";

fn cases() -> Vec<(String, Value)> {
    let dir = repo_root().join("spec/golden/r4");
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let case: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            (case["id"].as_str().unwrap().to_owned(), case)
        })
        .collect()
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

fn scrub(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let v = match (k.as_str(), &v) {
                        ("job_id", Value::String(_)) => json!("<is-kimligi>"),
                        ("version", Value::String(_)) => json!("<surum>"),
                        _ => scrub(v),
                    };
                    (k, v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub).collect()),
        other => other,
    }
}

fn swap_view_id(value: Value, actual: &str) -> Value {
    match value {
        Value::String(text) if text == actual => json!(PRIVATE_VIEW),
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|v| swap_view_id(v, actual)).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, swap_view_id(v, actual)))
                .collect(),
        ),
        other => other,
    }
}

fn scrub_cookie(cookie: &str) -> String {
    let mut parts = cookie.split("; ");
    let first = parts.next().unwrap();
    let name = first.split('=').next().unwrap();
    let mut out = vec![format!("{name}=<deger>")];
    for part in parts {
        out.push(if part.starts_with("expires=") {
            "expires=<tarih>".to_owned()
        } else {
            part.to_owned()
        });
    }
    out.join("; ")
}

struct Run {
    /// `job_id` of the latest summary answer (the `{is}` of later paths).
    last_job: String,
    world: World,
    tokens: Option<Tokens>,
    jar: BTreeMap<String, String>,
    private_view: String,
}

impl Run {
    fn cookie_header(&self) -> Option<String> {
        (!self.jar.is_empty()).then(|| {
            self.jar
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    fn absorb(&mut self, reply: &Reply) {
        for cookie in reply.headers.get_all("set-cookie") {
            let text = cookie.to_str().unwrap();
            let (pair, rest) = text.split_once(';').unwrap_or((text, ""));
            let (name, value) = pair.split_once('=').unwrap();
            if rest.contains("Max-Age=0") {
                self.jar.remove(name);
            } else {
                self.jar.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    async fn setup(id: &str, setup: &Value) -> Self {
        let world = if id.starts_with("r4-summary-job-") {
            World::with(Options {
                configure: Some(Box::new(|config| config.summary.limits.pages_per_turn = 1)),
                ..Options::default()
            })
        } else {
            World::new()
        };
        let mut run = Run {
            last_job: String::new(),
            world,
            tokens: None,
            jar: BTreeMap::new(),
            private_view: String::new(),
        };
        if setup["kilitli"].as_bool() == Some(false) {
            run.world.unlock().await;
            let tokens = run.world.tokens();
            run.private_view = tokens.private_view.clone();
            run.tokens = Some(tokens);
            if let Some(events) = setup.get("olaylar") {
                let live = run.world.live();
                let items: Vec<Event> = events
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| Event::from_value(e).unwrap())
                    .collect();
                live.ingest.submit_events(&items).unwrap();
                let rows: Vec<UsageHour> = setup["kullanim"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| UsageHour::from_value(e).unwrap())
                    .collect();
                live.ingest.upsert_usage(&rows).unwrap();
                for (slot, payload) in setup["simdi"].as_object().unwrap() {
                    live.ingest.set_now(slot, "lastfm", Some(payload)).unwrap();
                }
            }
            if let Some(public) = setup.get("public") {
                let live = run.world.live();
                let views = run.world.app.state.views(&live);
                let all: Vec<&str> = kapi_store::views::event_type_names();
                let enabled = public["etkin"].as_bool().unwrap();
                views
                    .update(
                        "public",
                        "Public",
                        &all,
                        &kapi_store::views::NOW_SLOTS,
                        &kapi_store::views::USAGE_KINDS,
                        Some(enabled),
                        false,
                    )
                    .unwrap();
                if enabled {
                    views.rule("public", "artist", "Gizli Grup", false).unwrap();
                }
            }
        }
        run
    }

    fn bearer(&self, name: &str) -> Option<String> {
        let t = self.tokens.as_ref()?;
        Some(match name {
            "read" => t.read.clone(),
            "control" => t.control.clone(),
            "admin" => t.admin.clone(),
            "private" => t.private.clone(),
            _ => return None,
        })
    }

    async fn step(&mut self, step: &Value) -> Option<Value> {
        match step["islem"].as_str().unwrap() {
            "saat_ileri" => {
                self.world.advance(step["saniye"].as_i64().unwrap());
                None
            }
            "jeton_iptal" => {
                let live = self.world.live();
                let store = self.world.app.state.tokens(&live);
                let wanted = format!("golden-{}", step["ad"].as_str().unwrap());
                for token in store.list_tokens().unwrap() {
                    if token.name == wanted {
                        store.revoke_token_id(&token.id).unwrap();
                    }
                }
                None
            }
            "istek" => Some(self.request(step).await),
            other => panic!("unknown step {other}"),
        }
    }

    async fn request(&mut self, step: &Value) -> Value {
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(token) = self.bearer(step["yetki"].as_str().unwrap_or("none")) {
            headers.push(("Authorization".into(), token));
        }
        match step.get("csrf").and_then(Value::as_str) {
            Some("dogru") => headers.push((
                "X-Kapi-CSRF".into(),
                self.jar.get("kapi_csrf").cloned().unwrap_or_default(),
            )),
            Some("yanlis") => headers.push(("X-Kapi-CSRF".into(), "wrong".into())),
            _ => {}
        }
        for (name, value) in step["basliklar"].as_object().unwrap() {
            headers.push((name.clone(), value.as_str().unwrap().to_owned()));
        }
        if let Some(cookie) = self.cookie_header() {
            headers.push(("Cookie".into(), cookie));
        }
        let refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        let body = step.get("json").filter(|v| !v.is_null()).cloned();
        let path = step["yol"]
            .as_str()
            .unwrap()
            .replace("{is}", &self.last_job);
        let path = path.as_str();
        let reply = self
            .world
            .send(step["yontem"].as_str().unwrap(), path, &refs, body)
            .await;
        self.absorb(&reply);
        if let Some(job) = reply.json().get("job_id").and_then(Value::as_str) {
            self.last_job = job.to_owned();
        }
        describe(&reply, path.split('?').next().unwrap(), &self.private_view)
    }
}

fn describe(reply: &Reply, path: &str, private_view: &str) -> Value {
    let mut out = Map::new();
    out.insert("durum".into(), json!(reply.status));
    let headers: Map<String, Value> = HEADERS
        .iter()
        .filter_map(|name| reply.header(name).map(|v| ((*name).to_owned(), json!(v))))
        .collect();
    out.insert("basliklar".into(), Value::Object(headers));
    let mut cookies: Vec<String> = reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|c| scrub_cookie(c.to_str().unwrap()))
        .collect();
    if !cookies.is_empty() {
        cookies.sort();
        out.insert("cerezler".into(), json!(cookies));
    }
    if reply.body.is_empty() {
        out.insert("govde".into(), Value::Null);
    } else if reply
        .header("content-type")
        .is_some_and(|c| c.starts_with("application/json"))
    {
        let mut body = swap_view_id(scrub(reply.json()), private_view);
        if reply.status >= 400 {
            if let Value::Object(map) = &mut body {
                let code = map.get("code").and_then(Value::as_str);
                // P.3 input codes are 400s the reference reported as a bare `geçersiz istek`.
                let input_code = reply.status == 400
                    && code.is_some_and(|c| {
                        [
                            "BAD_JSON",
                            "FIELD_TYPE",
                            "FIELD_MISSING",
                            "FIELD_UNKNOWN",
                            "FIELD_INVALID",
                            "QUERY_INVALID",
                            "BAD_CONTENT_TYPE",
                        ]
                        .contains(&c)
                    });
                if code == Some(kapi_api::codes::for_status(reply.status)) || input_code {
                    map.remove("code");
                }
            }
        }
        // Rust-native addition (docs/API-SOZLESMESI.md §5.3): `/v1/now` slots carry `image_event`,
        // which the reference never had. Only `/v1/now` is stripped: every other path
        // (`/public/now`, panel overview) must match the reference exactly.
        if path.split('?').next() == Some("/v1/now") {
            for slot in ["listening", "watching", "game"] {
                if let Some(item) = body.get_mut(slot).and_then(Value::as_object_mut) {
                    item.remove("image_event");
                }
            }
        }
        // Rust-native addition: `/v1/panel/session` carries `instance_role` (server | desktop) so
        // the panel can tell a VDS from a desktop before a sync group exists. The golden cases run
        // a desktop node, so the value must be "desktop"; asserted in `tests/sync_panel.rs` too.
        if path.split('?').next() == Some("/v1/panel/session") {
            // Only the success shape has it; rejected requests (host, CSRF) answer an error body.
            if let Some(map) = body
                .as_object_mut()
                .filter(|m| m.contains_key("authenticated"))
            {
                let role = map.remove("instance_role").expect("instance_role");
                assert_eq!(role, json!("desktop"));
            }
        }
        if body
            .get("totals")
            .is_some_and(|t| t.get("watch").is_some_and(|w| w.get("movies").is_some()))
        {
            strip_watch_split(&mut body);
        }
        if path.starts_with("/v1/tokens") {
            if let Value::Array(items) = &mut body {
                for item in items {
                    item["id"] = json!("<jeton-kimligi>");
                }
            }
        }
        out.insert("govde".into(), body);
    } else {
        use sha2::{Digest, Sha256};
        out.insert(
            "govde_sha256".into(),
            json!(hex::encode(Sha256::digest(&reply.body))),
        );
        out.insert("govde_bayt".into(), json!(reply.body.len()));
    }
    Value::Object(out)
}

/// Removes from a frozen `/public/timeline` expectation what the public projection drops.
fn strip_public_timeline(step: &mut Value) {
    let Some(items) = step
        .get_mut("govde")
        .and_then(|b| b.get_mut("items"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for item in items {
        let Some(map) = item.as_object_mut() else {
            continue;
        };
        map.remove("device_id");
        map.remove("dedup_key");
        let allowed: &[&str] = match map.get("type").and_then(Value::as_str) {
            Some("listen") => &["artist", "album"],
            Some("watch") => &[
                "type",
                "show",
                "season",
                "episode",
                "episode_title",
                "year",
                "genres",
            ],
            Some("rating") => &[
                "type",
                "show",
                "season",
                "episode",
                "episode_title",
                "year",
                "genres",
                "rating",
            ],
            Some("read") => &["status", "rating", "rating_scale"],
            Some("game") => &["game", "appid", "estimated"],
            _ => &[],
        };
        if let Some(meta) = map.get_mut("meta").and_then(Value::as_object_mut) {
            meta.retain(|key, _| allowed.contains(&key.as_str()));
        }
    }
}

/// The current `index.html` hash and size from the panel asset manifest.
fn panel_index_manifest() -> (String, u64) {
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("spec/openapi/panel-assets.json")).unwrap(),
    )
    .unwrap();
    let entry = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "index.html")
        .expect("index.html in the panel manifest");
    (
        entry["sha256"].as_str().unwrap().to_string(),
        entry["size"].as_u64().unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn every_r4_golden_case_matches_reference() {
    let all = cases();
    assert_eq!(all.len(), 79, "the r4 set has 79 cases");
    let mut matched = 0;
    let mut failures = Vec::new();
    for (id, case) in &all {
        assert_eq!(case["adapter"], "http-testclient", "{id}");
        let mut run = Run::setup(id, &case["girdi"]["kurulum"]).await;
        let mut steps = case["girdi"]["adimlar"].as_array().unwrap().clone();
        let mut expected = case["beklenen"]["adimlar"].as_array().unwrap().clone();
        // Rust-native change (63bf1a0): summary jobs gained a 4th event scan range (`range == 3`)
        // to carry cached track-length estimates across period boundaries, so `pages_per_turn = 1`
        // needs 6 bounded pages instead of 5 before `Finish`. Replay one extra poll and assert it
        // returns the same `202 pending` response as the earlier polls.
        if id.as_str() == "r4-summary-job-lifecycle" {
            let poll_step = steps[1].clone();
            let poll_expected = expected[1].clone();
            steps.insert(5, poll_step);
            expected.insert(5, poll_expected);
        }
        let mut actual = Vec::new();
        for step in &steps {
            if let Some(result) = run.step(step).await {
                actual.push(result);
            } else {
                actual.push(Value::Null);
            }
        }
        if id.as_str() == "r4-panel-html" {
            let (sha, size) = panel_index_manifest();
            for step in &mut expected {
                if step.get("govde_sha256").is_some() {
                    step["govde_sha256"] = json!(sha);
                    step["govde_bayt"] = json!(size);
                }
            }
        }
        // Rust-native change (K17, 6.8): `/public/timeline` events are an allow-listed projection.
        // The frozen reference still carries `device_id`, `dedup_key` and every `meta` key; the new
        // behaviour itself is asserted in `tests/public_projection.rs`. Before comparing, drop from
        // the expectation exactly what the public surface no longer shows (an independent copy of
        // the allow-list, not the production code).
        for (step, want) in steps.iter().zip(expected.iter_mut()) {
            if step["yol"].as_str().map(|p| p.split('?').next()) == Some(Some("/public/timeline")) {
                strip_public_timeline(want);
            }
        }
        if actual.len() != expected.len() || actual.iter().zip(&expected).any(|(a, e)| a != e) {
            let first = actual
                .iter()
                .zip(&expected)
                .position(|(a, e)| a != e)
                .unwrap_or(0);
            failures.push(format!(
                "{id} step {first}:\n  got      {}\n  expected {}",
                actual.get(first).cloned().unwrap_or(Value::Null),
                expected.get(first).cloned().unwrap_or(Value::Null)
            ));
        } else {
            matched += 1;
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} golden cases differ:\n{}",
        failures.len(),
        all.len(),
        failures.join("\n")
    );
    assert_eq!(matched, 79, "79 exact matches, no exceptions");
}
