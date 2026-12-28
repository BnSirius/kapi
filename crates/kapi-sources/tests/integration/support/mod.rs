//! Shared test fixtures: synthetic storage, a scripted HTTP transport (no sockets), the
//! normalized table dump of the golden harness. Nothing here touches a real
//! network, vault, keyring or service.
#![allow(dead_code)]
use kapi_model::Utc;
use kapi_sources::http::{
    Body, BoxFuture, Headers, Method, Request, Response, Transport, TransportError,
};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::{Conn, Database, KdfParams, Vault};
use rusqlite::types::Value as Sql;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const PASSWORD: &str = "synthetic-password-1";
pub const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};
pub const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
pub const PEER: &str = "00000000-0000-4000-8000-000000000002";

/// The frozen cases predate K17's `backfill_on_first_enable`/`backfill_days` (23 Kasım 2026): the
/// one-shot day count `backfill_days_on_first_enable: N` of their input becomes mode `days` (or
/// `none` for 0). The case files stay untouched.
pub fn current_settings(settings: &Value) -> Value {
    let mut settings = settings.clone();
    if let Some(map) = settings.as_object_mut() {
        if let Some(days) = map.remove("backfill_days_on_first_enable") {
            let days = days.as_i64().unwrap();
            if days > 0 {
                map.insert("backfill_on_first_enable".into(), "days".into());
                map.insert("backfill_days".into(), days.into());
            }
        }
    }
    settings
}

pub fn at() -> Utc {
    Utc::from_civil(2026, 11, 15, 12, 30, 0, 0).unwrap()
}

pub struct Storage {
    pub _directory: tempfile::TempDir,
    pub vault: Arc<Vault>,
    pub db: Arc<Database>,
    pub ingest: Arc<Ingest>,
    pub now: Arc<Mutex<Utc>>,
    pub clock: Clock,
}

pub fn storage(device_id: &str) -> Storage {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(directory.path().join("data"), PASSWORD, KDF).unwrap();
    let identity = device_id.to_owned();
    let db = Arc::new(
        Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(identity.clone()),
        )
        .unwrap(),
    );
    let now = Arc::new(Mutex::new(at()));
    let handle = now.clone();
    let clock: Clock = Arc::new(move || *handle.lock().unwrap());
    let ingest = Arc::new(Ingest::with_clock(db.clone(), clock.clone()));
    Storage {
        _directory: directory,
        vault,
        db,
        ingest,
        now,
        clock,
    }
}

impl Storage {
    pub fn set_time(&self, at: Utc) {
        *self.now.lock().unwrap() = at;
    }
}

// ---- scripted transport ----------------------------------------------------------------

const CHUNK: usize = 65536;

#[derive(Default)]
pub struct Wire {
    pub reads: AtomicUsize,
    pub closed: AtomicBool,
}

struct ScriptedBody {
    data: Vec<u8>,
    at: usize,
    wire: Arc<Wire>,
}
impl Body for ScriptedBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move {
            if self.at >= self.data.len() {
                return Ok(None);
            }
            let end = (self.at + CHUNK).min(self.data.len());
            let chunk = self.data[self.at..end].to_vec();
            self.at = end;
            self.wire.reads.fetch_add(1, Ordering::SeqCst);
            Ok(Some(chunk))
        })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.wire.closed.store(true, Ordering::SeqCst);
        })
    }
}

struct Route {
    matcher: Value,
    queue: VecDeque<Value>,
}

pub struct Logged {
    pub entry: Map<String, Value>,
    pub wire: Option<(u16, Arc<Wire>)>,
    pub network_error: bool,
}

/// Ordered response queues per route; the last response of a queue repeats; an unrouted
/// request is a test failure (it panics inside the transport, surfacing as a failed case).
#[derive(Default)]
pub struct Script {
    routes: Mutex<Vec<Route>>,
    pub log: Mutex<Vec<Logged>>,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn body_bytes(spec: &Value) -> Vec<u8> {
    if let Some(json) = spec.get("json") {
        return serde_json::to_vec(json).unwrap();
    }
    if let Some(text) = spec.get("metin").and_then(Value::as_str) {
        return text.as_bytes().to_vec();
    }
    if let Some(raw) = spec.get("ham") {
        let byte = raw["bayt"].as_u64().unwrap() as u8;
        let count = raw["adet"].as_u64().unwrap() as usize;
        if raw["bicim"] == "gzip_tekrar" {
            // The body is never decoded (the encoding is refused first); a small stand-in
            // replaces the 16 MiB-of-repeats gzip stream without needing a gzip encoder.
            return vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        }
        let mut data = raw
            .get("onek_json")
            .filter(|v| !v.is_null())
            .map(|v| serde_json::to_vec(v).unwrap())
            .unwrap_or_default();
        data.extend(std::iter::repeat_n(byte, count));
        return data;
    }
    Vec::new()
}

fn matches(matcher: &Value, request: &Request) -> bool {
    let get = |k: &str| matcher.get(k).and_then(Value::as_str);
    if get("method").is_some_and(|m| m != request.method.as_str()) {
        return false;
    }
    let url = &request.url;
    if get("host").is_some_and(|h| Some(h) != url.host_str()) {
        return false;
    }
    let path = percent_decode(url.path());
    if get("path").is_some_and(|p| p != path) {
        return false;
    }
    if get("yol_sonu").is_some_and(|s| !path.ends_with(s)) {
        return false;
    }
    if let Some(query) = matcher.get("query").and_then(Value::as_object) {
        for (key, wanted) in query {
            let found = url
                .query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned());
            match (wanted, found) {
                (Value::Null, Some(_)) => return false,
                (Value::Null, None) => {}
                (_, None) => return false,
                (Value::String(w), Some(v)) => {
                    if w != "*" && *w != v {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }
    if let Some(needle) = get("govde_icerir") {
        let body = request
            .json
            .as_ref()
            .map(|j| j.to_string())
            .unwrap_or_default();
        if !body.contains(needle) {
            return false;
        }
    }
    true
}

fn describe(request: &Request) -> Map<String, Value> {
    let mut headers = Map::new();
    let names: std::collections::BTreeSet<String> =
        request.headers.iter().map(|(k, _)| k.to_owned()).collect();
    for name in names {
        if ["host", "connection", "content-length"].contains(&name.as_str()) {
            continue;
        }
        let mut value = request.headers.get(&name).unwrap_or_default();
        if name == "user-agent" {
            value = replace_version(&value);
        }
        headers.insert(name, Value::String(value));
    }
    let mut query: Map<String, Value> = Map::new();
    for (k, v) in request.url.query_pairs() {
        query
            .entry(k.into_owned())
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(Value::String(v.into_owned()));
    }
    let mut entry = Map::new();
    entry.insert("yontem".into(), request.method.as_str().into());
    entry.insert("sunucu".into(), request.url.host_str().unwrap_or("").into());
    entry.insert("yol".into(), percent_decode(request.url.path()).into());
    entry.insert("sorgu".into(), Value::Object(query));
    entry.insert("basliklar".into(), Value::Object(headers));
    entry.insert("govde".into(), request.json.clone().unwrap_or(Value::Null));
    entry
}

/// `kapi/<digits…>` → `kapi/<surum>`; the old default `python-httpx/<v>` agent (Super
/// Productivity) is treated as the same "our client" marker.
pub fn replace_version(agent: &str) -> String {
    for prefix in ["kapi/", "python-httpx/"] {
        if let Some(rest) = agent.strip_prefix(prefix) {
            let end = rest.find(' ').unwrap_or(rest.len());
            return format!("kapi/<surum>{}", &rest[end..]);
        }
    }
    agent.to_owned()
}

impl Script {
    pub fn new(routes: &Value) -> Arc<Self> {
        let routes = routes
            .as_array()
            .unwrap()
            .iter()
            .map(|r| Route {
                matcher: r.get("eslesme").cloned().unwrap_or_else(|| json!({})),
                queue: r["yanitlar"].as_array().unwrap().iter().cloned().collect(),
            })
            .collect();
        Arc::new(Self {
            routes: Mutex::new(routes),
            log: Mutex::new(Vec::new()),
        })
    }
    pub fn len(&self) -> usize {
        self.log.lock().unwrap().len()
    }
    /// Requests from `start`, with the body-read/closed evidence of F09.
    pub fn drain(&self, start: usize) -> Vec<Value> {
        self.log.lock().unwrap()[start..]
            .iter()
            .map(|l| {
                let mut entry = l.entry.clone();
                entry.insert(
                    "yanit".into(),
                    if l.network_error {
                        json!({"ag_hatasi": true})
                    } else {
                        let (status, wire) = l.wire.as_ref().unwrap();
                        json!({
                            "durum": status,
                            "govde_okundu": wire.reads.load(Ordering::SeqCst) > 0,
                            "kapandi": wire.closed.load(Ordering::SeqCst),
                        })
                    },
                );
                Value::Object(entry)
            })
            .collect()
    }
}

impl Transport for Script {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let mut entry = Logged {
                entry: describe(&request),
                wire: None,
                network_error: false,
            };
            let spec = {
                let mut routes = self.routes.lock().unwrap();
                let route = routes.iter_mut().find(|r| matches(&r.matcher, &request));
                let Some(route) = route else {
                    panic!("script has no route for {}", Value::Object(entry.entry));
                };
                if route.queue.len() > 1 {
                    route.queue.pop_front().unwrap()
                } else {
                    route.queue[0].clone()
                }
            };
            if spec.get("ag_hatasi").is_some() {
                entry.network_error = true;
                self.log.lock().unwrap().push(entry);
                return Err(TransportError("network"));
            }
            let data = body_bytes(&spec);
            let mut headers = Headers::new();
            if spec.get("json").is_some() {
                headers.insert("content-type", "application/json");
            }
            if let Some(map) = spec.get("basliklar").and_then(Value::as_object) {
                for (k, v) in map {
                    let v = v.as_str().unwrap();
                    let value = if v == "auto" {
                        data.len().to_string()
                    } else {
                        v.to_owned()
                    };
                    // `setdefault` semantics for the implicit content type.
                    if k.eq_ignore_ascii_case("content-type")
                        && headers.get("content-type").is_some()
                    {
                        continue;
                    }
                    headers.insert(k, &value);
                }
            }
            let status = spec.get("durum").and_then(Value::as_u64).unwrap_or(200) as u16;
            let wire = Arc::new(Wire::default());
            entry.wire = Some((status, wire.clone()));
            self.log.lock().unwrap().push(entry);
            Ok(Response {
                status,
                headers,
                body: Box::new(ScriptedBody { data, at: 0, wire }),
            })
        })
    }
}

/// Transport for tests that must prove *no request is ever sent*.
#[derive(Default)]
pub struct Forbidden {
    pub calls: AtomicUsize,
}
impl Transport for Forbidden {
    fn send(&self, _request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(TransportError("forbidden")) })
    }
}

pub fn request(method: Method, url: &str) -> Request {
    Request::new(method, url::Url::parse(url).unwrap(), &[])
}

// ---- table dump ------------------------------------------------------------------------

pub const TABLES: [&str; 5] = [
    "events",
    "usage_hours",
    "now_state",
    "source_snapshots",
    "settings",
];

fn sql_to_json(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(i) => i.into(),
        Sql::Real(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
        Sql::Text(t) => Value::String(t),
        Sql::Blob(b) => Value::String(hex::encode(b)),
    }
}

fn table_dump(c: &Conn<'_>, table: &str) -> Vec<Value> {
    let columns: Vec<String> = c
        .all(&format!("PRAGMA table_info({table})"), [], |r| r.get(1))
        .unwrap();
    // K38: the key-file anti-rollback mark is bookkeeping with no golden twin.
    let filter = if table == "settings" {
        " WHERE key <> 'keyfile_generation'"
    } else {
        ""
    };
    c.all(&format!("SELECT * FROM {table}{filter}"), [], |row| {
        let mut item = Map::new();
        for (index, name) in columns.iter().enumerate() {
            // Migration 32 adds a local catalog UUIDv7 pointer not present in frozen R5 goldens.
            if table == "events" && name == "media_item_id" {
                continue;
            }
            let value = sql_to_json(row.get::<_, Sql>(index)?);
            let value = match (&value, name.ends_with("_json")) {
                (Value::String(text), true) => serde_json::from_str(text).unwrap(),
                _ => value,
            };
            item.insert(name.clone(), value);
        }
        Ok(Value::Object(item))
    })
    .unwrap()
}

/// `common.canonical`: sorted keys, 2-space indent, trailing newline.
pub fn canonical(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap() + "\n"
}

fn replace_uuids(value: &Value, mapper: &mut dyn FnMut(&str) -> String) -> Value {
    match value {
        Value::String(text) => {
            let (bytes, mut out, mut i) = (text.as_bytes(), String::new(), 0);
            let is_uuid = |s: &[u8]| {
                s.len() == 36
                    && s.iter().enumerate().all(|(n, b)| {
                        if [8, 13, 18, 23].contains(&n) {
                            *b == b'-'
                        } else {
                            b.is_ascii_digit() || (b'a'..=b'f').contains(b)
                        }
                    })
            };
            while i < bytes.len() {
                if i + 36 <= bytes.len() && is_uuid(&bytes[i..i + 36]) {
                    out.push_str(&mapper(&text[i..i + 36]));
                    i += 36;
                } else {
                    let ch = text[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
            Value::String(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| replace_uuids(v, mapper)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), replace_uuids(v, mapper)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `harness.normalized`: event ids → `id:<dedup_key>`, other UUIDs → `uuid#N` by first
/// appearance in canonically ordered rows; the fixed fixture devices stay.
pub fn normalized(db: &Database) -> Value {
    let mut tables: Vec<(&str, Vec<Value>)> = db
        .read(|c| Ok(TABLES.iter().map(|t| (*t, table_dump(c, t))).collect()))
        .unwrap();
    for (name, rows) in &mut tables {
        if *name == "events" {
            for row in rows.iter_mut() {
                let key = row["dedup_key"].as_str().unwrap().to_owned();
                row["id"] = Value::String(format!("id:{key}"));
            }
        }
    }
    let mut numbers: Vec<String> = Vec::new();
    let mut result = Map::new();
    for (name, rows) in tables {
        let mut keyed: Vec<(String, Value)> = rows
            .into_iter()
            .map(|row| {
                let probe = replace_uuids(&row, &mut |f| {
                    if f == DEVICE || f == PEER {
                        f.to_owned()
                    } else {
                        "uuid".to_owned()
                    }
                });
                (canonical(&probe), row)
            })
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        let mut rows: Vec<Value> = keyed
            .into_iter()
            .map(|(_, row)| {
                replace_uuids(&row, &mut |f| {
                    if f == DEVICE || f == PEER {
                        return f.to_owned();
                    }
                    let index = numbers.iter().position(|n| n == f).unwrap_or_else(|| {
                        numbers.push(f.to_owned());
                        numbers.len() - 1
                    });
                    format!("uuid#{}", index + 1)
                })
            })
            .collect();
        if name == "events" {
            rows.sort_by(|a, b| {
                (a["started_at"].as_str(), a["dedup_key"].as_str())
                    .cmp(&(b["started_at"].as_str(), b["dedup_key"].as_str()))
            });
        }
        result.insert(name.to_owned(), Value::Array(rows));
    }
    Value::Object(result)
}

// ---- closure-driven transport (unit tests) -----------------------------------------------

pub struct One(Option<Vec<u8>>);
impl Body for One {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move { Ok(self.0.take()) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// `(host, path, json body, headers)` of one request seen by a [`Func`].
pub type FuncCall = (String, String, Option<Value>, Headers);
pub type Handler = Box<dyn Fn(&Request, usize) -> (u16, Value) + Send + Sync>;
pub struct Func {
    pub handler: Handler,
    pub log: Mutex<Vec<FuncCall>>,
}
impl Func {
    pub fn new(
        handler: impl Fn(&Request, usize) -> (u16, Value) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            log: Mutex::new(Vec::new()),
        })
    }
    pub fn paths(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|l| l.1.clone())
            .collect()
    }
}
impl Transport for Func {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let n = self.log.lock().unwrap().len();
            let (status, body) = (self.handler)(&request, n);
            self.log.lock().unwrap().push((
                request.url.host_str().unwrap_or("").to_owned(),
                request.url.path().to_owned(),
                request.json.clone(),
                request.headers.clone(),
            ));
            let bytes = if body.is_null() {
                Vec::new()
            } else {
                serde_json::to_vec(&body).unwrap()
            };
            Ok(Response {
                status,
                headers: Headers::from_pairs([("content-type", "application/json")]),
                body: Box::new(One(Some(bytes))),
            })
        })
    }
}
