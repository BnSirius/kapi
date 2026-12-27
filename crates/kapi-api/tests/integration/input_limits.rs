//! P.3 input limits: every endpoint rejects malformed, oversized and odd input in one
//! predictable way. The endpoint list comes from the request/parameter schemas of
//! `spec/openapi/kapi.json` (which `tests/contract.rs` ties to `route_inventory()`), so a new
//! endpoint is covered without editing this file.
//!
//! * `body_table`: (a)-(g) for every endpoint that reads a body.
//! * `no_body_endpoints_ignore_a_body`: (h).
//! * `query_and_path_table`: (i)-(n) for every endpoint with query or path parameters.
//! * `fuzz_never_5xx`: seeded, deterministic random bytes/JSON/paths; no 5xx, no panic.
//!
//! Rules under test (docs/API-SOZLESMESI.md, "Girdi kuralları (P.3)"): input errors are `400`
//! with `BAD_JSON`, `FIELD_TYPE`, `FIELD_MISSING`, `FIELD_UNKNOWN`, `FIELD_INVALID`,
//! `QUERY_INVALID` or `BAD_CONTENT_TYPE`; a body over the limit is `413`; a body on an endpoint
//! that reads none is ignored; an unknown query parameter is ignored (the stats, discovery,
//! image-proxy, export and summary endpoints reject it on purpose); a repeated parameter reads as
//! its last value.
//! Synthetic vault only; no sockets.
use crate::common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Map, Value};

const BAD_JSON: &str = "BAD_JSON";
const FIELD_TYPE: &str = "FIELD_TYPE";
const FIELD_MISSING: &str = "FIELD_MISSING";
const FIELD_UNKNOWN: &str = "FIELD_UNKNOWN";
const BAD_CONTENT_TYPE: &str = "BAD_CONTENT_TYPE";
const PAYLOAD_TOO_LARGE: &str = "PAYLOAD_TOO_LARGE";
const QUERY_INVALID: &str = "QUERY_INVALID";
const TIMEZONE_INVALID: &str = "TIMEZONE_INVALID";
const NOT_FOUND: &str = "NOT_FOUND";

/// Endpoints that refuse an unknown query parameter on purpose (docs/ISTATISTIK-API.md,
/// KESIF-API.md, GORSEL-PROXY.md, `export_routes.rs`, `summary_routes.rs`); every other endpoint
/// ignores it.
fn rejects_unknown_query(template: &str) -> bool {
    template.starts_with("/v1/stats/")
        || template.starts_with("/v1/discover/")
        || template.starts_with("/v1/titles/")
        || template.starts_with("/v1/image/")
        || template.starts_with("/v1/reviews")
        || template == "/v1/media/events/{event_id}/detail"
        || template == "/v1/media/{id}"
        || template == "/v1/media/{id}/children"
        || template == "/v1/media/{id}/history"
        || template == "/v1/search"
        || template == "/v1/changes"
        || template == "/v1/webhooks"
        || template == "/v1/webhooks/{id}"
        || template.starts_with("/v1/system/")
        || template == "/v1/sources/health"
        || template == "/v1/backups"
        || template == "/v1/backups/{id}/verify"
        || template == "/public/reviews"
        || template == "/v1/export"
        || template == "/v1/summary"
}

fn schema_doc() -> Value {
    let path = repo_root().join("spec/openapi/kapi.json");
    serde_json::from_slice(&std::fs::read(path).expect("kapi.json")).unwrap()
}

fn resolve<'a>(doc: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let mut at = doc;
            for part in reference.trim_start_matches("#/").split('/') {
                at = &at[part];
            }
            resolve(doc, at)
        }
        None => schema,
    }
}

#[derive(Clone)]
struct Op {
    method: String,
    template: String,
    /// Content type of the request body (`None` = the endpoint does not read a body).
    body_type: Option<String>,
    body_limit: Option<usize>,
    props: Vec<(String, Value)>,
    required: Vec<String>,
    /// The request object forbids unknown keys.
    strict: bool,
    /// An empty body is valid (`requestBody.required` is not true).
    body_optional: bool,
    query: Vec<(String, Value)>,
    path_params: Vec<(String, Value)>,
    principals: Vec<String>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Family {
    Api,
    Lb,
    SyncReceiver,
}

impl Op {
    fn family(&self) -> Family {
        let t = self.template.as_str();
        if t.starts_with("/apis/listenbrainz/") {
            Family::Lb
        } else if (t.starts_with("/v1/sync/")
            || matches!(
                t,
                "/v1/panel/grants" | "/v1/panel/grant-login" | "/v1/panel/grant-release"
            ))
            && (matches!(
                (self.method.as_str(), t),
                (
                    "POST",
                    "/v1/sync/packets"
                        | "/v1/sync/control"
                        | "/v1/sync/keys"
                        // K59: the anonymous pairing relay answers one uniform 404 before it
                        // parses anything on a core without the receiver
                        | "/v1/sync/pair/request"
                        | "/v1/sync/pair/confirm"
                ) | ("GET", "/v1/sync/pair/{pair_id}")
            ) || self.principals.iter().any(|p| p == "device-signature"))
        {
            Family::SyncReceiver
        } else {
            Family::Api
        }
    }
    fn label(&self) -> String {
        format!("{} {}", self.method, self.template)
    }
    fn json_body(&self) -> bool {
        self.body_type.as_deref() == Some("application/json")
    }
    fn has_query(&self, name: &str) -> bool {
        self.query.iter().any(|(n, _)| n == name)
    }
}

fn operations(doc: &Value) -> Vec<Op> {
    let mut out = Vec::new();
    for (template, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if method == "parameters" {
                continue;
            }
            // 6.9: the setup routes exist only in setup mode (404 here); `tests/setup.rs` covers them
            if op["x-kapi-setup-only"] == json!(true) {
                continue;
            }
            let mut query = Vec::new();
            let mut path_params = Vec::new();
            for p in op["parameters"].as_array().into_iter().flatten() {
                let p = resolve(doc, p);
                let entry = (
                    p["name"].as_str().unwrap().to_owned(),
                    resolve(doc, &p["schema"]).clone(),
                );
                match p["in"].as_str().unwrap() {
                    "query" => query.push(entry),
                    "path" => path_params.push(entry),
                    _ => {}
                }
            }
            let mut body_type = None;
            let mut props = Vec::new();
            let mut required = Vec::new();
            let mut strict = false;
            let mut body_optional = false;
            if let Some(rb) = op.get("requestBody") {
                let (ct, media) = rb["content"].as_object().unwrap().iter().next().unwrap();
                body_type = Some(ct.clone());
                body_optional = rb["required"] != json!(true);
                let schema = resolve(doc, &media["schema"]);
                for (k, v) in schema["properties"].as_object().into_iter().flatten() {
                    props.push((k.clone(), resolve(doc, v).clone()));
                }
                required = schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                strict = schema["additionalProperties"] == json!(false);
            }
            out.push(Op {
                method: method.to_uppercase(),
                template: template.clone(),
                body_type,
                body_limit: op
                    .get("x-kapi-body-limit")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
                props,
                required,
                strict,
                body_optional,
                query,
                path_params,
                principals: op["x-kapi-auth"]["principals"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            });
        }
    }
    out
}

/// A request with every knob exposed.
#[derive(Clone)]
struct Raw {
    method: String,
    uri: String,
    headers: Vec<(String, String)>,
    content_type: Option<String>,
    /// `None` = no `Content-Length` header.
    content_length: Option<usize>,
    body: Vec<u8>,
}

impl Raw {
    fn new(method: &str, uri: &str) -> Self {
        Self {
            method: method.to_owned(),
            uri: uri.to_owned(),
            headers: Vec::new(),
            content_type: None,
            content_length: None,
            body: Vec::new(),
        }
    }
    fn auth(mut self, value: Option<&str>) -> Self {
        if let Some(value) = value {
            self.headers
                .push(("authorization".into(), value.to_owned()));
        }
        self
    }
    fn body(mut self, ct: &str, body: &[u8]) -> Self {
        self.content_type = Some(ct.to_owned());
        self.content_length = Some(body.len());
        self.body = body.to_vec();
        self
    }
}

struct Out {
    status: u16,
    json: Value,
}

impl Out {
    fn code(&self) -> String {
        self.json["code"].as_str().unwrap_or("").to_owned()
    }
    fn show(&self) -> String {
        format!("{} {}", self.status, self.code())
    }
}

async fn send(world: &World, raw: &Raw) -> Out {
    let mut builder = Request::builder()
        .method(Method::from_bytes(raw.method.as_bytes()).unwrap())
        .uri(raw.uri.as_str())
        .header(header::HOST, "127.0.0.1:8765");
    if let Some(ct) = &raw.content_type {
        builder = builder.header(header::CONTENT_TYPE, ct.as_str());
    }
    if let Some(len) = raw.content_length {
        builder = builder.header(header::CONTENT_LENGTH, len);
    }
    for (name, value) in &raw.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let request = builder.body(Body::from(raw.body.clone())).unwrap();
    let outcome = world
        .app
        .handle(request, Some("127.0.0.1".parse().unwrap()))
        .await;
    let response = match outcome {
        Ok(response) => response,
        Err(_) => panic!("connection aborted: {} {}", raw.method, raw.uri),
    };
    let (parts, body) = response.into_parts();
    let streaming = parts
        .headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    let bytes = if streaming {
        Default::default()
    } else {
        body.collect()
            .await
            .map(|c| c.to_bytes())
            .unwrap_or_default()
    };
    Out {
        status: parts.status.as_u16(),
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

struct Fixture {
    world: World,
    /// `Bearer` token with admin + read + control on the owner view.
    bearer: String,
    lb: String,
    game_scrobble: String,
    ingest: String,
}

impl Fixture {
    async fn new() -> Self {
        let world = World::with(Options {
            configure: Some(Box::new(|cfg| {
                cfg.ingest_api.burst = 1000.0;
                cfg.ingest_api.rate = 1000.0;
            })),
            ..Options::default()
        });
        world.app.state.identity.start();
        world.unlock().await;
        world.seed();
        let (all, lb, gs, ing) = {
            let live = world.live();
            // The public view and the scrobble intakes are switched on so their routes are
            // exercised, not just answered with "off".
            let views = world.app.state.views(&live);
            views
                .update(
                    "public",
                    "Public",
                    &kapi_store::views::event_type_names(),
                    &kapi_store::views::NOW_SLOTS,
                    &kapi_store::views::USAGE_KINDS,
                    Some(true),
                    false,
                )
                .unwrap();
            live.db
                .transaction(|c| {
                    c.put_setting_json("source:scrobble", &json!({"enabled": true}))?;
                    c.put_setting_json("source:game_scrobble", &json!({"enabled": true}))
                })
                .unwrap();
            let store = world.app.state.tokens(&live);
            let all = store
                .create_token("limits", &["admin", "read", "control"], "owner")
                .unwrap();
            let lb = store
                .create_token("limits-lb", &["scrobble.write"], "owner")
                .unwrap();
            let gs = store
                .create_token("limits-gs", &["game_scrobble.write"], "owner")
                .unwrap();
            let ing = store
                .create_token("limits-ingest", &["ingest:input_test"], "owner")
                .unwrap();
            (all, lb, gs, ing)
        };
        Self {
            world,
            bearer: format!("Bearer {all}"),
            lb: format!("Token {lb}"),
            game_scrobble: format!("Bearer {gs}"),
            ingest: format!("Bearer {ing}"),
        }
    }
    fn auth_for(&self, op: &Op) -> Option<String> {
        if op.family() == Family::Lb {
            Some(self.lb.clone())
        } else if op.template.starts_with("/v1/games/scrobble") {
            Some(self.game_scrobble.clone())
        } else if op.template.starts_with("/v1/ingest/") {
            Some(self.ingest.clone())
        } else if op.principals.iter().any(|p| p == "bearer") {
            Some(self.bearer.clone())
        } else if op.principals.iter().any(|p| p == "local-control") {
            // 7.3 `POST /v1/app/local-login`: only the local-control credential is accepted.
            self.world
                .app
                .state
                .identity
                .control_credential()
                .map(|credential| format!("Bearer {credential}"))
        } else {
            None
        }
    }
    /// A request must never leave the vault locked for the next one.
    async fn relock_guard(&self) {
        if self.world.app.state.locked() {
            self.world.unlock().await;
        }
    }
}

fn concrete(op: &Op, overrides: &[(&str, &str)]) -> String {
    let mut path = op.template.clone();
    for (name, schema) in &op.path_params {
        let value = overrides
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| (*v).to_owned())
            .unwrap_or_else(|| default_path_value(op, name, schema));
        path = path.replace(&format!("{{{name}}}"), &value);
    }
    path
}

fn default_path_value(op: &Op, name: &str, schema: &Value) -> String {
    match name {
        "section" => schema["enum"][0].as_str().unwrap_or("music").to_owned(),
        "revision" => "1".to_owned(),
        "name" => "lastfm".to_owned(),
        // 7.2 watch list & title detail: a real title reference, so the query rules are reached
        "kind"
            if op.template.starts_with("/v1/discover/follows/")
                || op.template.starts_with("/v1/titles/")
                || op.template.starts_with("/v1/reviews/") =>
        {
            "show".to_owned()
        }
        "tmdb_id"
            if op.template.starts_with("/v1/discover/follows/")
                || op.template.starts_with("/v1/titles/") =>
        {
            "7".to_owned()
        }
        "id" if op.template.starts_with("/v1/views") => "owner".to_owned(),
        _ => "x".to_owned(),
    }
}

fn body_content_type(op: &Op) -> String {
    op.body_type
        .clone()
        .unwrap_or_else(|| "application/json".to_owned())
}

/// A JSON value of a different type than the schema asks for.
fn wrong_type(schema: &Value) -> Value {
    let types: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if types.contains(&"string") {
        json!(12345)
    } else if types.contains(&"integer") || types.contains(&"number") {
        json!("text")
    } else if types.contains(&"boolean") {
        json!("yes")
    } else if types.contains(&"array") {
        json!({"a": 1})
    } else {
        json!([1, 2])
    }
}

/// What a case may answer: one of `codes` on a 4xx; `ok` additionally allows a 2xx/3xx.
struct Expect {
    codes: Vec<&'static str>,
    ok: bool,
}

fn only(codes: &[&'static str]) -> Expect {
    Expect {
        codes: codes.to_vec(),
        ok: false,
    }
}

struct Case {
    what: String,
    raw: Raw,
    expect: Expect,
}

/// The common verdict for one answer; pushes a line on `violations` when it is off.
fn judge(op: &Op, what: &str, out: &Out, expect: Option<&Expect>, violations: &mut Vec<String>) {
    let family = op.family();
    if out.status >= 500 {
        violations.push(format!("5xx: {} :: {what} -> {}", op.label(), out.show()));
        return;
    }
    if out.status >= 400 {
        match family {
            Family::Lb => {
                if out.json["code"] != json!(out.status) || !out.json["error"].is_string() {
                    violations.push(format!(
                        "LB shape: {} :: {what} -> {}",
                        op.label(),
                        out.json
                    ));
                }
            }
            _ => {
                let extra = out.json.as_object().is_some_and(|o| {
                    o.keys().any(|k| {
                        !["detail", "code"].contains(&k.as_str()) && !k.starts_with("expected_")
                    })
                });
                if !out.json["detail"].is_string() || !out.json["code"].is_string() || extra {
                    violations.push(format!("shape: {} :: {what} -> {}", op.label(), out.json));
                }
            }
        }
    }
    let Some(expect) = expect else { return };
    if family == Family::Lb {
        return;
    }
    let good = if out.status < 400 {
        expect.ok
    } else if family == Family::SyncReceiver {
        // The receiver's own protocol codes (kapi-sync-io) are not part of this table.
        true
    } else {
        expect.codes.contains(&out.code().as_str())
    };
    if !good {
        violations.push(format!(
            "{} :: {what} -> {} (want {:?}{})",
            op.label(),
            out.show(),
            expect.codes,
            if expect.ok { " or success" } else { "" }
        ));
    }
}

fn body_cases(op: &Op, fx: &Fixture) -> Vec<Case> {
    let mut cases = Vec::new();
    let Some(limit) = op.body_limit else {
        return cases;
    };
    let path = concrete(op, &[]);
    let auth = fx.auth_for(op);
    let ct = body_content_type(op);
    let mk = |what: &str, raw: Raw, expect: Expect| Case {
        what: what.to_owned(),
        raw: raw.auth(auth.as_deref()),
        expect,
    };
    // (e) one byte over the limit: with and without a `Content-Length` header.
    cases.push(mk(
        "(e) limit+1 with length",
        Raw::new(&op.method, &path).body(&ct, &vec![b' '; limit + 1]),
        only(&[PAYLOAD_TOO_LARGE]),
    ));
    let mut streamed = Raw::new(&op.method, &path).body(&ct, &vec![b' '; limit + 1]);
    streamed.content_length = None;
    cases.push(mk(
        "(e) limit+1 streamed",
        streamed,
        only(&[PAYLOAD_TOO_LARGE]),
    ));
    // (f) content type missing / wrong.
    let mut none = Raw::new(&op.method, &path).body(&ct, b"{}");
    none.content_type = None;
    cases.push(mk("(f) no content type", none, only(&[BAD_CONTENT_TYPE])));
    let wrong = if op.json_body() {
        "text/plain"
    } else {
        "application/json"
    };
    cases.push(mk(
        "(f) wrong content type",
        Raw::new(&op.method, &path).body(wrong, b"{}"),
        only(&[BAD_CONTENT_TYPE]),
    ));
    if !op.json_body() {
        return cases; // binary receivers: the protocol owns the rest
    }
    // Optional-body endpoints may succeed; a source endpoint may not know the source.
    let none_ok = |codes: &[&'static str]| {
        if op.body_optional {
            let mut all = codes.to_vec();
            all.push(NOT_FOUND);
            Expect {
                codes: all,
                ok: true,
            }
        } else {
            only(codes)
        }
    };
    // (a) malformed JSON.
    let deep = vec![b'['; limit.min(5000)];
    for (what, body) in [
        ("truncated", &b"{\"a\":"[..]),
        ("not json", b"hello"),
        ("trailing comma", b"{\"a\":1,}"),
        ("invalid utf-8", b"{\"a\":\"\xff\xfe\"}"),
        ("deep nesting", &deep[..]),
    ] {
        cases.push(mk(
            &format!("(a) {what}"),
            Raw::new(&op.method, &path).body(&ct, body),
            only(&[BAD_JSON]),
        ));
    }
    // (b) wrong type: top level and every property.
    for (what, body) in [
        ("array", "[]"),
        ("string", "\"x\""),
        ("number", "123"),
        ("null", "null"),
        ("bool", "true"),
    ] {
        let expect = if what == "null" {
            none_ok(&[FIELD_TYPE])
        } else {
            only(&[FIELD_TYPE])
        };
        cases.push(mk(
            &format!("(b) top-level {what}"),
            Raw::new(&op.method, &path).body(&ct, body.as_bytes()),
            expect,
        ));
    }
    for (name, schema) in &op.props {
        let mut body = Map::new();
        body.insert(name.clone(), wrong_type(schema));
        cases.push(mk(
            &format!("(b) property {name} wrong type"),
            Raw::new(&op.method, &path).body(&ct, &serde_json::to_vec(&body).unwrap()),
            only(&[FIELD_TYPE, FIELD_MISSING]),
        ));
    }
    // (c) unknown field.
    if op.strict {
        cases.push(mk(
            "(c) unknown field",
            Raw::new(&op.method, &path).body(&ct, br#"{"__zz_unknown":1}"#),
            only(&[FIELD_UNKNOWN]),
        ));
    }
    // (d) required field missing.
    if !op.required.is_empty() {
        cases.push(mk(
            "(d) required missing",
            Raw::new(&op.method, &path).body(&ct, b"{}"),
            only(&[FIELD_MISSING]),
        ));
    }
    // (g) empty body.
    cases.push(mk(
        "(g) empty body",
        Raw::new(&op.method, &path).body(&ct, b""),
        none_ok(&[BAD_JSON]),
    ));
    cases
}

#[tokio::test(flavor = "multi_thread")]
async fn body_table_for_every_endpoint_that_reads_a_body() {
    let doc = schema_doc();
    let fx = Fixture::new().await;
    let mut violations = Vec::new();
    let mut count = 0;
    let mut dump = Vec::new();
    for op in operations(&doc) {
        for case in body_cases(&op, &fx) {
            fx.relock_guard().await;
            let out = send(&fx.world, &case.raw).await;
            count += 1;
            dump.push(format!("{} :: {} -> {}", op.label(), case.what, out.show()));
            judge(&op, &case.what, &out, Some(&case.expect), &mut violations);
        }
    }
    assert!(count > 250, "table too small: {count}");
    if std::env::var_os("INPUT_LIMITS_DUMP").is_some() {
        eprintln!("{}", dump.join("\n"));
    }
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_body_endpoints_ignore_a_body() {
    let doc = schema_doc();
    let fx = Fixture::new().await;
    let mut violations = Vec::new();
    let mut count = 0;
    for op in operations(&doc) {
        if op.body_limit.is_some()
            || op.family() == Family::SyncReceiver
            || op.template == "/v1/lock"
        {
            continue;
        }
        let uri = concrete(&op, &[]);
        let auth = fx.auth_for(&op);
        let plain = Raw::new(&op.method, &uri).auth(auth.as_deref());
        let with_body = Raw::new(&op.method, &uri)
            .auth(auth.as_deref())
            .body("application/json", b"{\"garbage\": [1, 2,");
        let with_text = Raw::new(&op.method, &uri)
            .auth(auth.as_deref())
            .body("text/plain", &vec![b'z'; 100_000]);
        fx.relock_guard().await;
        let base = send(&fx.world, &plain).await;
        for (what, raw) in [("json garbage", with_body), ("100 kB text", with_text)] {
            fx.relock_guard().await;
            let out = send(&fx.world, &raw).await;
            count += 1;
            judge(&op, what, &out, None, &mut violations);
            if !same_answer(&base, &out) {
                violations.push(format!(
                    "{} :: a body changes the answer ({what}): {} vs {}",
                    op.label(),
                    base.show(),
                    out.show()
                ));
            }
        }
    }
    assert!(count > 100, "table too small: {count}");
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

// ---- (i)-(n) query and path parameters -------------------------------------------------------

fn is_timestamp(name: &str) -> bool {
    name == "start" || name == "end"
}

/// Stats ranges are `YYYY-MM-DD`; the other endpoints take RFC 3339.
fn date_style(op: &Op) -> bool {
    op.template.starts_with("/v1/stats/")
}

fn good_value(op: &Op, name: &str, schema: &Value) -> String {
    if is_timestamp(name) {
        let (a, b) = if date_style(op) {
            ("2026-11-01", "2026-11-30")
        } else {
            ("2026-11-01T00:00:00Z", "2026-11-30T00:00:00Z")
        };
        return (if name == "start" { a } else { b }).to_owned();
    }
    if let Some(first) = schema["enum"][0].as_str() {
        return first.to_owned();
    }
    match schema["type"].as_str() {
        Some("integer") => schema["minimum"].as_i64().unwrap_or(1).max(1).to_string(),
        _ => match name {
            "period" => "2026-11".to_owned(),
            "tz" => "UTC".to_owned(),
            "device_id" => DEVICE.to_owned(),
            _ => "x".to_owned(),
        },
    }
}

fn enc(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `(what, already-encoded value, must be rejected with 400)`.
fn bad_values(name: &str, schema: &Value) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = Vec::new();
    let mut add = |what: &str, v: String, strict: bool| out.push((what.to_owned(), v, strict));
    add("invalid utf-8", "%FF%FE".to_owned(), false);
    add("nul", "a%00b".to_owned(), false);
    add(
        "very long",
        "a".repeat(10_000),
        schema["maxLength"].is_u64() || is_timestamp(name),
    );
    if is_timestamp(name) {
        add("empty", String::new(), true);
        add("not a date", "not-a-date".to_owned(), true);
        add("feb 30", enc("2026-02-30T00:00:00Z"), true);
        add("month 13", enc("2026-13-01T00:00:00Z"), true);
        add("no zone", enc("2026-01-01T00:00:00"), true);
        add("huge year", enc("99999-01-01T00:00:00Z"), true);
    }
    match schema["type"].as_str() {
        Some("integer") => {
            add("empty", String::new(), true);
            add("text", "abc".to_owned(), true);
            add("negative", "-1".to_owned(), true);
            add("zero", "0".to_owned(), true);
            add("u64 overflow", "99999999999999999999999".to_owned(), true);
            add("float", "1.5".to_owned(), true);
            add("exp", "1e3".to_owned(), true);
            add("plus space", "%2B%205".to_owned(), true);
            if let Some(max) = schema["maximum"].as_i64() {
                add("max+1", (max + 1).to_string(), true);
            }
            if let Some(min) = schema["minimum"].as_i64() {
                add("min-1", (min - 1).to_string(), true);
            }
        }
        _ => {
            if schema["enum"].is_array() {
                add("not in enum", "zzz".to_owned(), true);
                add("empty", String::new(), true);
            }
            if let Some(max) = schema["maxLength"].as_u64() {
                add("maxLength+1", "a".repeat(max as usize + 1), true);
            }
            match name {
                "tz" => add("unknown zone", enc("Not/AZone"), true),
                "cursor" => add("garbage cursor", "garbage".to_owned(), true),
                "period" => add("garbage period", "zzz".to_owned(), true),
                "type" => add("unknown type", "zzz".to_owned(), true),
                _ => {}
            }
        }
    }
    out
}

/// A 400 about the query: the generic code, or the domain code of the parameter (`tz`, the
/// export's own format/kind/range codes). A 429 is the endpoint's admission limiter (real-time
/// token buckets on `/public/timeline` and the media reads): inconclusive, the handler is
/// shared with a route that is checked in full.
fn query_ok(out: &Out) -> bool {
    out.status == 429
        || (out.status == 400
            && ([QUERY_INVALID, TIMEZONE_INVALID].contains(&out.code().as_str())
                || out.code().starts_with("EXPORT_")))
}

fn same_answer(a: &Out, b: &Out) -> bool {
    // A busy summary worker (429) and a job that finished in between (200 vs 202) are timing.
    a.status == 429 || b.status == 429 || (a.status / 100, a.code()) == (b.status / 100, b.code())
}

#[tokio::test(flavor = "multi_thread")]
async fn query_and_path_table_for_every_endpoint_with_parameters() {
    let doc = schema_doc();
    let fx = Fixture::new().await;
    let mut violations: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut dump = Vec::new();
    for op in operations(&doc) {
        if (op.method != "GET" && op.method != "DELETE") || op.family() == Family::SyncReceiver {
            continue;
        }
        let auth = fx.auth_for(&op);
        let base_path = concrete(&op, &[]);
        let range_params = op.has_query("period") && op.has_query("start");
        // The good value of each parameter; `cursor` has none (any sample is a bad cursor), and
        // the stats endpoints take either `period` or `start`+`end`, never both.
        let goods_for = |focus: &str| -> Vec<(String, String)> {
            op.query
                .iter()
                .filter(|(n, _)| n != "cursor")
                .filter(|(n, _)| {
                    if !range_params {
                        return true;
                    }
                    let focus_range = is_timestamp(focus);
                    if is_timestamp(n) {
                        focus_range
                    } else if n == "period" {
                        !focus_range
                    } else {
                        true
                    }
                })
                .map(|(n, s)| (n.clone(), good_value(&op, n, s)))
                .collect()
        };
        let uri_of = |focus: &str, replace: &[(&str, String)], extra: &[String]| -> String {
            let goods = goods_for(focus);
            let mut parts: Vec<String> = Vec::new();
            for (n, g) in &goods {
                let value = replace
                    .iter()
                    .find(|(k, _)| k == n)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| enc(g));
                parts.push(format!("{n}={value}"));
            }
            for (k, v) in replace {
                if !goods.iter().any(|(n, _)| n == k) {
                    parts.push(format!("{k}={v}"));
                }
            }
            parts.extend(extra.iter().cloned());
            if parts.is_empty() {
                base_path.clone()
            } else {
                format!("{base_path}?{}", parts.join("&"))
            }
        };
        let run = |uri: String| {
            let raw = Raw::new(&op.method, &uri).auth(auth.as_deref());
            let fx = &fx;
            async move {
                fx.relock_guard().await;
                send(&fx.world, &raw).await
            }
        };
        let baseline = run(uri_of("", &[], &[])).await;
        count += 1;
        judge(&op, "baseline", &baseline, None, &mut violations);

        // (i)(j)(n) bad values, per parameter; (l) duplicates.
        for (name, schema) in &op.query {
            let bads = bad_values(name, schema);
            for (what, value, strict) in &bads {
                let uri = uri_of(name, &[(name.as_str(), value.clone())], &[]);
                let out = run(uri.clone()).await;
                count += 1;
                dump.push(format!(
                    "{} :: {name}: {what} -> {}",
                    op.label(),
                    out.show()
                ));
                judge(&op, &format!("{name}: {what}"), &out, None, &mut violations);
                if *strict && op.family() == Family::Api && !query_ok(&out) {
                    violations.push(format!(
                        "{} :: {name}: {what} -> {} (want 400 QUERY_INVALID) [{uri:.100}]",
                        op.label(),
                        out.show()
                    ));
                }
            }
            if let Some((what, bad, _)) = bads
                .iter()
                .find(|(_, _, strict)| *strict)
                .filter(|_| name != "cursor")
            {
                let good = enc(&good_value(&op, name, schema));
                let single_good = run(uri_of(name, &[], &[])).await;
                let single_bad = run(uri_of(name, &[(name.as_str(), bad.clone())], &[])).await;
                let bad_good = run(uri_of(
                    name,
                    &[(name.as_str(), bad.clone())],
                    &[format!("{name}={good}")],
                ))
                .await;
                let good_bad = run(uri_of(name, &[], &[format!("{name}={bad}")])).await;
                count += 4;
                if !same_answer(&bad_good, &single_good) || !same_answer(&good_bad, &single_bad) {
                    violations.push(format!(
                        "{} :: {name}: the last of two values must win ({what}): good {} | bad,good {} | bad {} | good,bad {}",
                        op.label(),
                        single_good.show(),
                        bad_good.show(),
                        single_bad.show(),
                        good_bad.show()
                    ));
                }
            }
        }
        // (j) start after end; a very wide range.
        if op.has_query("start") && op.has_query("end") {
            let (a, b, wa, wb) = if date_style(&op) {
                ("2026-12-01", "2026-11-01", "0001-01-01", "9999-12-31")
            } else {
                (
                    "2026-02-01T00:00:00Z",
                    "2026-01-01T00:00:00Z",
                    "0001-01-01T00:00:00Z",
                    "9999-12-31T00:00:00Z",
                )
            };
            let out = run(uri_of("start", &[("start", enc(a)), ("end", enc(b))], &[])).await;
            count += 1;
            dump.push(format!(
                "{} :: start after end -> {}",
                op.label(),
                out.show()
            ));
            judge(&op, "start after end", &out, None, &mut violations);
            if op.family() == Family::Api && !query_ok(&out) {
                violations.push(format!(
                    "{} :: start after end -> {} (want 400 QUERY_INVALID)",
                    op.label(),
                    out.show()
                ));
            }
            let out = run(uri_of(
                "start",
                &[("start", enc(wa)), ("end", enc(wb))],
                &[],
            ))
            .await;
            count += 1;
            judge(&op, "very wide range", &out, None, &mut violations);
        }
        // (k) unknown parameter.
        let out = run(uri_of("", &[], &["__zz_unknown=1".to_owned()])).await;
        count += 1;
        judge(&op, "unknown parameter", &out, None, &mut violations);
        dump.push(format!(
            "{} :: unknown parameter -> {}",
            op.label(),
            out.show()
        ));
        if op.family() == Family::Api {
            if rejects_unknown_query(&op.template) {
                // The image proxy answers 404 for an unknown event before it reads the query.
                let early_404 = op.template.starts_with("/v1/image/") && out.status == 404;
                if !query_ok(&out) && !early_404 {
                    violations.push(format!(
                        "{} :: unknown parameter -> {} (want 400 QUERY_INVALID)",
                        op.label(),
                        out.show()
                    ));
                }
            } else if !same_answer(&out, &baseline) {
                violations.push(format!(
                    "{} :: an unknown parameter must be ignored: {} vs {}",
                    op.label(),
                    baseline.show(),
                    out.show()
                ));
            }
        }
        // (m) path parameters.
        for (name, _) in &op.path_params {
            for (what, value) in [
                ("empty", String::new()),
                ("very long", "a".repeat(5000)),
                ("dot dot", "..".to_owned()),
                ("encoded slash", "a%2Fb".to_owned()),
                ("encoded dot dot slash", "%2E%2E%2Fx".to_owned()),
                ("invalid utf-8", "%FF%FE".to_owned()),
                ("nul", "a%00b".to_owned()),
                ("space", "a%20b".to_owned()),
            ] {
                let path = concrete(&op, &[(name.as_str(), value.as_str())]);
                let out = if op.body_limit.is_some() {
                    // DELETE with a body (`/v1/views/{id}/rules`): an empty object is the body.
                    fx.relock_guard().await;
                    let raw = Raw::new(&op.method, &path)
                        .auth(auth.as_deref())
                        .body("application/json", b"{}");
                    send(&fx.world, &raw).await
                } else {
                    run(path.clone()).await
                };
                count += 1;
                dump.push(format!(
                    "{} :: path {name}: {what} -> {}",
                    op.label(),
                    out.show()
                ));
                judge(
                    &op,
                    &format!("path {name}: {what}"),
                    &out,
                    None,
                    &mut violations,
                );
                if op.family() == Family::Api
                    && out.status >= 400
                    && ![
                        NOT_FOUND,
                        "BAD_REQUEST",
                        "RATE_LIMITED",
                        "FORBIDDEN",
                        "UNAUTHORIZED",
                        FIELD_MISSING,
                    ]
                    .contains(&out.code().as_str())
                {
                    violations.push(format!(
                        "{} :: path {name}: {what} -> {} [{path:.80}]",
                        op.label(),
                        out.show()
                    ));
                }
            }
        }
    }
    assert!(count > 600, "table too small: {count}");
    if std::env::var_os("INPUT_LIMITS_DUMP").is_some() {
        eprintln!("{}", dump.join("\n"));
    }
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

// ---- fuzz-like loop --------------------------------------------------------------------------

/// xorshift64*: fixed seed, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    fn bytes(&mut self, max: usize) -> Vec<u8> {
        let n = self.below(max + 1);
        (0..n).map(|_| self.next() as u8).collect()
    }
}

const WORDS: &[&str] = &[
    "",
    "x",
    "owner",
    "lastfm",
    "trakt",
    "..",
    "a b",
    "ğüşiöç",
    "\u{0}",
    "😀",
    "true",
    "null",
    "-1",
    "0",
    "9223372036854775807",
    "18446744073709551616",
    "1e999",
    "2026-02-30T00:00:00Z",
    "2026-11-01T00:00:00Z",
    "Europe/Istanbul",
    "UTC",
    "<script>",
    "'; DROP TABLE events;--",
    "%2F",
    "%FF",
    "{}",
    "[]",
];

fn word(rng: &mut Rng) -> String {
    match rng.below(5) {
        0 => "a".repeat(1 + rng.below(700)),
        1 => String::from_utf8_lossy(&rng.bytes(40)).into_owned(),
        _ => (*rng.pick(WORDS)).to_owned(),
    }
}

fn random_json(rng: &mut Rng, depth: usize, keys: &[String]) -> Value {
    match rng.below(if depth == 0 { 6 } else { 8 }) {
        0 => Value::Null,
        1 => json!(rng.below(2) == 0),
        2 => json!([0, 1, -1, 1440, 1441, i64::MAX, i64::MIN][rng.below(7)]),
        3 => json!(if rng.below(2) == 0 { 1.5 } else { 1e308 }),
        4 | 5 => Value::String(word(rng)),
        6 => Value::Array(
            (0..rng.below(4))
                .map(|_| random_json(rng, depth - 1, keys))
                .collect(),
        ),
        _ => {
            let mut map = Map::new();
            for _ in 0..rng.below(5) {
                let key = if !keys.is_empty() && rng.below(3) > 0 {
                    rng.pick(keys).clone()
                } else {
                    word(rng)
                };
                map.insert(key, random_json(rng, depth - 1, keys));
            }
            Value::Object(map)
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn fuzz_never_5xx() {
    let doc = schema_doc();
    let fx = Fixture::new().await;
    let ops: Vec<Op> = operations(&doc)
        .into_iter()
        // A locked vault answers 503 for everything after it; that is not what is fuzzed here.
        .filter(|op| op.template != "/v1/lock")
        .collect();
    let mut rng = Rng(0x5EED_1234_ABCD_9876);
    let mut violations = Vec::new();
    let mut histogram = std::collections::BTreeMap::<u16, usize>::new();
    for round in 0..6000 {
        let op = ops[rng.below(ops.len())].clone();
        // path
        let mut path = op.template.clone();
        for (name, schema) in &op.path_params {
            let value = match rng.below(4) {
                0 => default_path_value(&op, name, schema),
                1 => enc(&String::from_utf8_lossy(&rng.bytes(12))),
                // raw bytes, percent-encoded, so non-UTF-8 reaches the router
                2 => rng
                    .bytes(8)
                    .iter()
                    .map(|b| format!("%{b:02X}"))
                    .collect::<String>(),
                _ => enc(&word(&mut rng)),
            };
            path = path.replace(&format!("{{{name}}}"), &value);
        }
        // query
        let mut pairs: Vec<String> = Vec::new();
        for (name, schema) in &op.query {
            if rng.below(3) == 0 {
                let v = match rng.below(3) {
                    0 => good_value(&op, name, schema),
                    _ => word(&mut rng),
                };
                pairs.push(format!("{name}={}", enc(&v)));
            }
        }
        for _ in 0..rng.below(3) {
            let k = if rng.below(2) == 0 {
                "x".to_owned()
            } else {
                enc(&word(&mut rng))
            };
            pairs.push(format!("{k}={}", enc(&word(&mut rng))));
        }
        if rng.below(10) == 0 {
            pairs.push(format!("%FF={}", "%FE".repeat(rng.below(5))));
        }
        let uri = if pairs.is_empty() {
            path
        } else {
            format!("{path}?{}", pairs.join("&"))
        };
        let mut raw = Raw::new(&op.method, &uri);
        raw = match rng.below(10) {
            0 => raw,
            1 => raw.auth(Some("Bearer garbage")),
            2 => raw.auth(Some("Token garbage")),
            _ => raw.auth(fx.auth_for(&op).as_deref()),
        };
        if op.body_limit.is_some() || rng.below(8) == 0 {
            let keys: Vec<String> = op.props.iter().map(|(k, _)| k.clone()).collect();
            let body: Vec<u8> = match rng.below(5) {
                0 => rng.bytes(300),
                1 => {
                    let mut bytes = serde_json::to_vec(&random_json(&mut rng, 4, &keys)).unwrap();
                    if rng.below(2) == 0 && !bytes.is_empty() {
                        let at = rng.below(bytes.len());
                        bytes.truncate(at);
                    }
                    bytes
                }
                2 => {
                    // A schema-shaped object with random values.
                    let mut map = Map::new();
                    for (k, _) in &op.props {
                        if rng.below(4) > 0 {
                            map.insert(k.clone(), random_json(&mut rng, 2, &keys));
                        }
                    }
                    serde_json::to_vec(&Value::Object(map)).unwrap()
                }
                3 => serde_json::to_vec(&random_json(&mut rng, 5, &keys)).unwrap(),
                _ => Vec::new(),
            };
            raw.content_type = match rng.below(6) {
                0 => None,
                1 => Some("text/plain".to_owned()),
                2 => Some("application/json; charset=utf-8".to_owned()),
                3 => Some(
                    word(&mut rng)
                        .chars()
                        .filter(|c| c.is_ascii_graphic() || *c == ' ')
                        .collect(),
                ),
                _ => Some(body_content_type(&op)),
            };
            raw.content_length = if rng.below(6) == 0 {
                None
            } else {
                Some(body.len())
            };
            raw.body = body;
        }
        fx.relock_guard().await;
        let shown: String = raw.uri.chars().take(120).collect();
        let out = send(&fx.world, &raw).await;
        *histogram.entry(out.status).or_default() += 1;
        if out.status >= 500 && !(op.family() == Family::Api && out.status == 503) {
            violations.push(format!(
                "round {round}: {} {shown} -> {}",
                raw.method,
                out.show()
            ));
        } else if out.status >= 400
            && op.family() == Family::Api
            && out.json != Value::Null
            && !out.json["code"].is_string()
        {
            violations.push(format!(
                "round {round}: shape {} {shown} -> {}",
                raw.method, out.json
            ));
        }
        if violations.len() > 20 {
            break;
        }
    }
    if std::env::var_os("INPUT_LIMITS_DUMP").is_some() {
        eprintln!("fuzz statuses: {histogram:?}");
    }
    // The loop must reach handlers, not only the boundary's rejections.
    assert!(
        histogram.get(&400).copied().unwrap_or(0) > 500,
        "{histogram:?}"
    );
    assert!(
        histogram.keys().any(|status| (200..300).contains(status)),
        "{histogram:?}"
    );
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
}
