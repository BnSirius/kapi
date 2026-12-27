//! Generic scoped push ingest API:
//! * `POST /v1/ingest/events` — single event (65 536 B body limit)
//! * `POST /v1/ingest/batch`  — up to 100 events (262 144 B body limit)
//! * `POST /v1/ingest/now`    — expiring presence slot (16 384 B body limit)
//!
//! Security model:
//! * Credential: `Authorization: Bearer <kapi token>` or `Authorization: Token <kapi token>`.
//! * Authority: the token must carry **only** an explicit `ingest:<name>` scope where `<name>`
//!   matches `^[a-z][a-z0-9_-]{1,31}$` and is not a built-in source name. `admin` does NOT
//!   imply access, and `ingest:<name>` tokens receive `403` on every vault read/admin route.
//! * Source identity is always derived from the token's `ingest:<name>` scope, never from the
//!   request body. Stored events carry `source = "ingest"`, `dedup_key = "ingest:<name>:<external_id>"`,
//!   and `meta.ingest_source = "<name>"`.
//! * Authentication and rate-limit admission run before the request body is read.
use crate::handlers::{ok, S};
use crate::http::{Ctx, Fail, R};
use crate::scrobble::is_format_char;
use crate::scrobble_common::{live_token, parse_credential, ExpiringPresence, ScrobbleAdmission};
use crate::sessions::AdmissionGuard;
use crate::state::{clock_seconds, dbf, Live};
use crate::vault_session::blocking_ctx as blocking;
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::EventOutcome;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MAX_EVENT_BODY_BYTES: usize = 65_536;
pub const MAX_BATCH_BODY_BYTES: usize = 262_144;
pub const MAX_NOW_BODY_BYTES: usize = 16_384;
pub const MAX_BATCH_EVENTS: usize = 100;

const MAX_EXTERNAL_ID_BYTES: usize = 128;
const MAX_TITLE_CHARS: usize = 500;
const MAX_SUBTITLE_CHARS: usize = 500;
const MAX_DURATION_SECONDS: i64 = 86_400;
const MAX_DATA_BYTES: usize = 16_384;
const MAX_FUTURE_MICROS: i64 = 86_400 * 1_000_000;
const DEFAULT_NOW_TTL_SECONDS: i64 = 300;
const MIN_NOW_TTL_SECONDS: i64 = 60;
const MAX_NOW_TTL_SECONDS: i64 = 3_600;

const EVENT_KEYS: &[&str] = &[
    "type",
    "external_id",
    "title",
    "subtitle",
    "started_at",
    "duration_s",
    "data",
];
const BATCH_KEYS: &[&str] = &["events"];
const NOW_KEYS: &[&str] = &["slot", "title", "subtitle", "ttl_seconds", "active"];

/// Admission limits and optional TTL override (for tests) for `/v1/ingest/*`.
#[derive(Clone, Debug)]
pub struct IngestConfig {
    pub burst: f64,
    pub rate: f64,
    pub now_ttl: Option<Duration>,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            burst: 30.0,
            rate: 5.0,
            now_ttl: None,
        }
    }
}

/// Dedicated failed-auth limiter, admission gate, and per-slot expiration timers for ingest.
pub struct IngestState {
    pub admission: ScrobbleAdmission,
    presences: Mutex<HashMap<String, Arc<ExpiringPresence>>>,
}

impl IngestState {
    pub fn new(cfg: &IngestConfig) -> Self {
        Self {
            admission: ScrobbleAdmission::new(cfg.burst, cfg.rate, 4),
            presences: Mutex::new(HashMap::new()),
        }
    }

    fn presence(&self, key: &str) -> Arc<ExpiringPresence> {
        let mut map = self.presences.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(key.to_owned())
                .or_insert_with(|| Arc::new(ExpiringPresence::new())),
        )
    }

    /// Cancels all pending presence expiration timers (called on vault lock/shutdown).
    pub fn abort_all(&self) {
        if let Ok(map) = self.presences.lock() {
            for p in map.values() {
                p.abort_pending();
            }
        }
    }
}

/// Authenticate a bearer/token credential and require an isolated `ingest:<name>` scope.
fn authenticate(state: S, ctx: &Ctx) -> Result<(Arc<Live>, String), Fail> {
    let live = state.require_unlocked()?;
    let now = clock_seconds(&state.cfg.clock);
    if let Some(retry) = state
        .ingest_api
        .admission
        .limiter
        .retry_after(&ctx.peer, now)
    {
        return Err(Fail::with(429, "retry-after", retry.to_string()));
    }
    let credential = parse_credential(ctx);
    match &credential {
        crate::scrobble_common::Credential::Missing => return Err(Fail::unauthorized()),
        crate::scrobble_common::Credential::Malformed => {
            state.ingest_api.admission.failed_auth(now, &ctx.peer);
            return Err(Fail::unauthorized());
        }
        crate::scrobble_common::Credential::Token(_) => {}
    }
    let Some(info) = live_token(state, &live, &credential)? else {
        state.ingest_api.admission.failed_auth(now, &ctx.peer);
        return Err(Fail::unauthorized());
    };
    let Some(source_name) = info.ingest_source() else {
        return Err(Fail::new(403));
    };
    Ok((live, source_name.to_owned()))
}

/// Header-only pre-authentication and admission slot acquisition before body reading.
pub async fn preauth(state: S<'_>, ctx: &Arc<Ctx>) -> Result<AdmissionGuard, Fail> {
    blocking(state, ctx, |state, ctx| {
        state.with_state(|| {
            authenticate(state, ctx)?;
            state
                .ingest_api
                .admission
                .acquire_slot(|| Fail::with(429, "retry-after", "1"))
        })
    })
    .await
}

fn clean_text(raw: &str, max_chars: usize) -> Result<String, Fail> {
    let spaced: String = raw
        .chars()
        .filter(|c| !is_format_char(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let stripped = py_strip(&spaced);
    if stripped.is_empty() || py_len(stripped) > max_chars {
        return Err(Fail::field_invalid());
    }
    Ok(stripped.to_owned())
}

fn is_valid_custom_type(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn is_valid_external_id(raw: &str) -> bool {
    let len = raw.len();
    (1..=MAX_EXTERNAL_ID_BYTES).contains(&len) && raw.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn parse_started_at(value: &Value, now: Utc) -> Result<Utc, Fail> {
    let ts = match value {
        Value::String(s) => Utc::parse(s).map_err(|_| Fail::field_invalid())?,
        Value::Number(n) => {
            let secs = n.as_i64().ok_or_else(Fail::field_type)?;
            Utc::from_micros(
                secs.checked_mul(1_000_000)
                    .ok_or_else(Fail::field_invalid)?,
            )
            .ok_or_else(Fail::field_invalid)?
        }
        _ => return Err(Fail::field_type()),
    };
    if ts.micros() < 0 || ts.micros_since(now) > MAX_FUTURE_MICROS {
        return Err(Fail::field_invalid());
    }
    Ok(ts)
}

fn parse_event(
    map: &Map<String, Value>,
    ingest_name: &str,
    device: &str,
    now: Utc,
) -> Result<Event, Fail> {
    if map.keys().any(|k| !EVENT_KEYS.contains(&k.as_str())) {
        return Err(Fail::field_unknown());
    }
    let raw_type = match map.get("type") {
        None => return Err(Fail::field_missing()),
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(Fail::field_type()),
    };
    let (event_type, custom_type) = match raw_type {
        "listen" | "watch" | "game" | "read" => (raw_type, None),
        "work" => ("custom", Some("work")),
        other if is_valid_custom_type(other) => ("custom", Some(other)),
        _ => return Err(Fail::field_invalid()),
    };
    let external_id = match map.get("external_id") {
        None => return Err(Fail::field_missing()),
        Some(Value::String(s)) if is_valid_external_id(s) => s.as_str(),
        Some(Value::String(_)) => return Err(Fail::field_invalid()),
        Some(_) => return Err(Fail::field_type()),
    };
    let title = match map.get("title") {
        None => return Err(Fail::field_missing()),
        Some(Value::String(s)) => clean_text(s, MAX_TITLE_CHARS)?,
        Some(_) => return Err(Fail::field_type()),
    };
    let subtitle = match map.get("subtitle") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, MAX_SUBTITLE_CHARS)?),
        Some(_) => return Err(Fail::field_type()),
    };
    let started_at = match map.get("started_at") {
        None => return Err(Fail::field_missing()),
        Some(v) => parse_started_at(v, now)?,
    };
    let duration_s = match map.get("duration_s") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let secs = n.as_i64().ok_or_else(Fail::field_type)?;
            if !(0..=MAX_DURATION_SECONDS).contains(&secs) {
                return Err(Fail::field_invalid());
            }
            if started_at.checked_add_seconds(secs).is_none() {
                return Err(Fail::field_invalid());
            }
            Some(secs)
        }
        Some(_) => return Err(Fail::field_type()),
    };
    let mut meta = match map.get("data") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(obj)) => {
            let encoded = serde_json::to_vec(obj).map_err(|_| Fail::field_invalid())?;
            if encoded.len() > MAX_DATA_BYTES {
                return Err(Fail::field_invalid());
            }
            obj.clone()
        }
        Some(_) => return Err(Fail::field_type()),
    };
    // Always stamp server-derived provenance; caller `data` cannot spoof these keys.
    meta.insert(
        "ingest_source".into(),
        Value::String(ingest_name.to_owned()),
    );
    if let Some(custom) = custom_type {
        meta.insert("custom_type".into(), Value::String(custom.to_owned()));
    } else {
        meta.remove("custom_type");
    }
    let kind = if duration_s.is_some() {
        "span"
    } else {
        "instant"
    };
    let dedup_key = format!("ingest:{ingest_name}:{external_id}");
    let event_value = json!({
        "kind": kind,
        "type": event_type,
        "source": "ingest",
        "device_id": device,
        "dedup_key": dedup_key,
        "title": title,
        "subtitle": subtitle,
        "started_at": started_at.json(),
        "duration_s": duration_s,
        "meta": meta,
    });
    Event::from_value(&event_value).map_err(|_| Fail::field_invalid())
}

/// `POST /v1/ingest/events`
pub fn submit_event(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, ingest_name) = authenticate(state, ctx)?;
        let value: Value = serde_json::from_slice(&ctx.body).map_err(|_| Fail::bad_json())?;
        let Value::Object(map) = value else {
            return Err(Fail::field_type());
        };
        let device = kapi_store::device::device_id(&live.db).map_err(dbf)?;
        let event = parse_event(&map, &ingest_name, &device, state.clock())?;
        let outcomes = live.ingest.submit_events_detailed(&[event]).map_err(dbf)?;
        let (accepted, deduplicated, paused, event_id) = match outcomes.into_iter().next() {
            Some(EventOutcome::Inserted { event_id })
            | Some(EventOutcome::Updated { event_id }) => (1, 0, 0, Some(event_id)),
            Some(EventOutcome::Deduplicated { event_id }) => (0, 1, 0, Some(event_id)),
            Some(EventOutcome::Paused) => (0, 0, 1, None),
            Some(EventOutcome::Blocked) | None => (0, 0, 0, None),
        };
        ok(&json!({
            "accepted": accepted,
            "deduplicated": deduplicated,
            "paused": paused,
            "event_id": event_id,
        }))
    })
}

/// `POST /v1/ingest/batch`
pub fn submit_batch(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, ingest_name) = authenticate(state, ctx)?;
        let value: Value = serde_json::from_slice(&ctx.body).map_err(|_| Fail::bad_json())?;
        let Value::Object(top) = value else {
            return Err(Fail::field_type());
        };
        if top.keys().any(|k| !BATCH_KEYS.contains(&k.as_str())) {
            return Err(Fail::field_unknown());
        }
        let items = match top.get("events") {
            None => return Err(Fail::field_missing()),
            Some(Value::Array(items)) => items,
            Some(_) => return Err(Fail::field_type()),
        };
        if items.is_empty() || items.len() > MAX_BATCH_EVENTS {
            return Err(Fail::field_invalid());
        }
        let device = kapi_store::device::device_id(&live.db).map_err(dbf)?;
        let now = state.clock();
        let mut events = Vec::with_capacity(items.len());
        for item in items {
            let Value::Object(map) = item else {
                return Err(Fail::field_type());
            };
            events.push(parse_event(map, &ingest_name, &device, now)?);
        }
        let outcomes = live.ingest.submit_events_detailed(&events).map_err(dbf)?;
        let (mut accepted, mut deduplicated, mut paused) = (0u64, 0u64, 0u64);
        for outcome in outcomes {
            match outcome {
                EventOutcome::Inserted { .. } | EventOutcome::Updated { .. } => accepted += 1,
                EventOutcome::Deduplicated { .. } => deduplicated += 1,
                EventOutcome::Paused => paused += 1,
                EventOutcome::Blocked => {}
            }
        }
        ok(&json!({
            "accepted": accepted,
            "deduplicated": deduplicated,
            "paused": paused,
        }))
    })
}

fn map_now_slot(raw: &str) -> Option<&'static str> {
    match raw {
        "music" => Some("listening"),
        "watch" => Some("watching"),
        "game" => Some("game"),
        "read" | "custom" => Some("app"),
        _ => None,
    }
}

struct ArmedNow {
    presence_key: String,
    db_slot: &'static str,
    generation: u64,
    ttl: Duration,
}

fn submit_now_blocking(state: S, ctx: &Ctx) -> Result<(String, bool, Option<ArmedNow>), Fail> {
    state.with_state(|| {
        let (live, ingest_name) = authenticate(state, ctx)?;
        let value: Value = serde_json::from_slice(&ctx.body).map_err(|_| Fail::bad_json())?;
        let Value::Object(top) = value else {
            return Err(Fail::field_type());
        };
        if top.keys().any(|k| !NOW_KEYS.contains(&k.as_str())) {
            return Err(Fail::field_unknown());
        }
        let raw_slot = match top.get("slot") {
            None => return Err(Fail::field_missing()),
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err(Fail::field_type()),
        };
        let Some(db_slot) = map_now_slot(raw_slot) else {
            return Err(Fail::field_invalid());
        };
        let active = match top.get("active") {
            None => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(Fail::field_type()),
        };
        let presence_key = format!("{ingest_name}:{db_slot}");
        let presence = state.ingest_api.presence(&presence_key);
        if !active {
            presence.commit_clear(|| {
                live.ingest
                    .clear_now_if_source(db_slot, "ingest")
                    .map_err(dbf)
            })?;
            return Ok((raw_slot.to_owned(), false, None));
        }
        let title = match top.get("title") {
            None => return Err(Fail::field_missing()),
            Some(Value::String(s)) => clean_text(s, MAX_TITLE_CHARS)?,
            Some(_) => return Err(Fail::field_type()),
        };
        let subtitle = match top.get("subtitle") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(clean_text(s, MAX_SUBTITLE_CHARS)?),
            Some(_) => return Err(Fail::field_type()),
        };
        let ttl_seconds = match top.get("ttl_seconds") {
            None => DEFAULT_NOW_TTL_SECONDS,
            Some(Value::Number(n)) => {
                let s = n.as_i64().ok_or_else(Fail::field_type)?;
                if !(MIN_NOW_TTL_SECONDS..=MAX_NOW_TTL_SECONDS).contains(&s) {
                    return Err(Fail::field_invalid());
                }
                s
            }
            Some(_) => return Err(Fail::field_type()),
        };
        let now = state.clock();
        let ttl = state
            .cfg
            .ingest_api
            .now_ttl
            .unwrap_or_else(|| Duration::from_secs(ttl_seconds as u64));
        let payload = match db_slot {
            "listening" => json!({
                "title": title,
                "artist": subtitle.unwrap_or_else(|| ingest_name.clone()),
                "since": now.json(),
            }),
            "watching" => {
                let mut obj = json!({
                    "title": title,
                    "since": now.json(),
                });
                if let Some(ep) = subtitle {
                    obj["episode"] = json!(ep);
                }
                if let Some(expires) = now.checked_add_seconds(ttl_seconds) {
                    obj["expires_at"] = json!(expires.json());
                }
                obj
            }
            "game" => {
                let mut obj = json!({
                    "name": title,
                    "since": now.json(),
                });
                if let Some(platform) = subtitle {
                    let platform: String = platform.chars().take(64).collect();
                    obj["platform"] = json!(platform);
                }
                obj
            }
            _ => json!({
                "name": title,
                "since": now.json(),
            }),
        };
        let generation = presence.commit_set(|| {
            live.ingest
                .set_now(db_slot, "ingest", Some(&payload))
                .map_err(dbf)
        })?;
        Ok((
            raw_slot.to_owned(),
            true,
            Some(ArmedNow {
                presence_key,
                db_slot,
                generation,
                ttl,
            }),
        ))
    })
}

/// `POST /v1/ingest/now`
pub async fn submit_now(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let (slot, active, armed) = blocking(state, &ctx, submit_now_blocking).await?;
    if let Some(ArmedNow {
        presence_key,
        db_slot,
        generation,
        ttl,
    }) = armed
    {
        let task_state = Arc::clone(state);
        let presence = state.ingest_api.presence(&presence_key);
        let timer_presence = Arc::clone(&presence);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let _ = crate::vault_session::blocking(move || {
                task_state.with_state(|| {
                    timer_presence.clear_if_current(generation, || {
                        if let Some(live) = task_state.live() {
                            let _ = live.ingest.clear_now_if_source(db_slot, "ingest");
                        }
                    });
                });
            })
            .await;
        });
        presence.install_timer(generation, handle.abort_handle());
    }
    ok(&json!({
        "status": "ok",
        "slot": slot,
        "active": active,
    }))
}
