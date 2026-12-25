//! Game scrobble / intake API (`POST /v1/games/scrobble` and `GET /v1/games/scrobble/validate`).
//!
//! Security shape (mirrors `scrobble.rs` for the `game_scrobble` push source):
//! * Credential: `Authorization: Bearer <kapi token>` or `Authorization: Token <kapi token>`;
//!   never a query parameter, so no secret lands in a URL or a log.
//! * Authority: the token must carry the explicit `game_scrobble.write` scope. `admin` does
//!   not imply it (tokens pasted into external game launchers/plugins must never carry admin
//!   or read authority), cookies, the local control token and every other scope are rejected,
//!   and a `game_scrobble.write`-only token receives `403` on every other API route.
//! * Source switch & ownership: `POST /v1/games/scrobble` requires `source:game_scrobble` to be
//!   enabled and owned by this device (`403` otherwise). `GET /v1/games/scrobble/validate`
//!   reports `{"valid": true, "enabled": <bool>, "source": "game_scrobble"}` for valid scoped
//!   tokens and `401`/`403` otherwise.
//! * Strict schema (`additionalProperties: false`), bounded body (`262_144` bytes), dedicated
//!   failed-auth limiter and admission gate, and fixed error bodies with zero secret leakage.
use crate::handlers::{ok, S};
use crate::http::{Ctx, Fail, R};
use crate::scrobble::is_format_char;
use crate::sessions::{Admission, AdmissionGuard, UnlockLimiter};
use crate::state::{clock_seconds, dbf};
use crate::vault_session::blocking_ctx as blocking;
use kapi_model::{json_text, normalize, py_len, py_strip, Event, Utc};
use kapi_store::ownership;
use kapi_store::tokens::{TokenInfo, GAME_SCROBBLE_WRITE};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::AbortHandle;

/// Game scrobble intake admission limits and optional `playing_now` TTL override (for tests).
#[derive(Clone, Debug)]
pub struct GameScrobbleConfig {
    pub burst: f64,
    pub rate: f64,
    pub now_ttl: Option<Duration>,
}

impl Default for GameScrobbleConfig {
    fn default() -> Self {
        Self {
            burst: 30.0,
            rate: 2.0,
            now_ttl: None,
        }
    }
}

/// Game scrobble failed-auth limiter, admission gate and `playing_now` timer state.
pub struct GameScrobbleState {
    pub limiter: UnlockLimiter,
    pub gate: Admission,
    pub now_gen: AtomicU64,
    pub now_timer: Mutex<Option<AbortHandle>>,
}

impl GameScrobbleState {
    pub fn new(cfg: &GameScrobbleConfig) -> Self {
        Self {
            limiter: UnlockLimiter::default(),
            gate: Admission::new(cfg.burst, cfg.rate, 4),
            now_gen: AtomicU64::new(0),
            now_timer: Mutex::new(None),
        }
    }

    /// Cancels any sleeping `playing_now` expiry task and stores `handle` (if any).
    pub fn replace_timer(&self, handle: Option<AbortHandle>) {
        let mut slot = self.now_timer.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        *slot = handle;
    }
}

impl Drop for GameScrobbleState {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.now_timer.lock() {
            if let Some(prev) = slot.take() {
                prev.abort();
            }
        }
    }
}

pub const SOURCE: &str = "game_scrobble";
/// Maximum request body size of `POST /v1/games/scrobble` (256 KiB).
pub const MAX_BODY_BYTES: usize = 262_144;
/// Maximum sessions accepted in one `import` batch.
pub const MAX_IMPORT_SESSIONS: usize = 100;

const MAX_GAME_CHARS: usize = 300;
const MAX_PLATFORM_CHARS: usize = 64;
const MAX_EXTERNAL_ID_CHARS: usize = 128;
const MAX_CLIENT_CHARS: usize = 64;
const MAX_SESSION_ID_CHARS: usize = 128;
/// One session may last at most 7 days (1..=604_800 s).
const MAX_DURATION_SECONDS: i64 = 86_400 * 7;
/// Same future horizon as `Ingest::submit_events`.
const MAX_FUTURE_MICROS: i64 = 86_400 * 1_000_000;
const DEFAULT_NOW_TTL_SECONDS: i64 = 7200;
const MIN_NOW_TTL_SECONDS: i64 = 60;
const MAX_NOW_TTL_SECONDS: i64 = 43_200;

const PLAYING_NOW_KEYS: &[&str] = &["kind", "game", "platform", "external_id"];
const STOPPED_KEYS: &[&str] = &["kind"];
const SESSION_TOP_KEYS: &[&str] = &[
    "kind",
    "game",
    "started_at",
    "duration_s",
    "platform",
    "external_id",
    "client",
    "estimated",
    "session_id",
];
const SESSION_ITEM_KEYS: &[&str] = &[
    "game",
    "started_at",
    "duration_s",
    "platform",
    "external_id",
    "client",
    "estimated",
    "session_id",
];
const IMPORT_KEYS: &[&str] = &["kind", "sessions"];
const ALL_TOP_KEYS: &[&str] = &[
    "kind",
    "game",
    "platform",
    "external_id",
    "started_at",
    "duration_s",
    "client",
    "estimated",
    "session_id",
    "sessions",
];

// ---- credential, intake switch ----------------------------------------------------------

enum Credential {
    Missing,
    Malformed,
    Token(String),
}

fn credential(ctx: &Ctx) -> Credential {
    let all = ctx.header_all("authorization");
    match all.as_slice() {
        [] => Credential::Missing,
        [one] => match one.split_once(' ') {
            Some((scheme, token))
                if (scheme.eq_ignore_ascii_case("bearer")
                    || scheme.eq_ignore_ascii_case("token"))
                    && !token.is_empty()
                    && !token.contains(' ') =>
            {
                Credential::Token(token.to_owned())
            }
            _ => Credential::Malformed,
        },
        _ => Credential::Malformed,
    }
}

fn live_token(
    state: S,
    live: &crate::state::Live,
    credential: &Credential,
) -> Result<Option<TokenInfo>, Fail> {
    let Credential::Token(secret) = credential else {
        return Ok(None);
    };
    // Cookies and the local control credential are deliberately not consulted.
    state.tokens(live).authenticate(secret).map_err(dbf)
}

fn throttled(gs: &GameScrobbleState, now: f64, peer: &str) -> Result<(), Fail> {
    match gs.limiter.retry_after(peer, now) {
        Some(retry) => Err(Fail::with(429, "retry-after", retry.to_string())),
        None => Ok(()),
    }
}

fn failed_auth(gs: &GameScrobbleState, now: f64, peer: &str) {
    gs.limiter.failed(peer, now);
}

struct Intake {
    enabled: bool,
    now_ttl_seconds: i64,
}

fn intake_status(live: &crate::state::Live) -> Result<Intake, Fail> {
    let settings = live
        .db
        .read(|c| c.setting_json(&format!("source:{SOURCE}")))
        .map_err(dbf)?;
    let setting_enabled = settings
        .as_ref()
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    let local = ownership::is_local(&live.db, SOURCE).map_err(dbf)?;
    let now_ttl_seconds = settings
        .as_ref()
        .and_then(|s| s.get("now_ttl_seconds"))
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_NOW_TTL_SECONDS)
        .clamp(MIN_NOW_TTL_SECONDS, MAX_NOW_TTL_SECONDS);
    Ok(Intake {
        enabled: setting_enabled && local,
        now_ttl_seconds,
    })
}

/// Authenticate the bearer/token credential and require explicit `game_scrobble.write` scope.
fn authenticate(state: S, ctx: &Ctx) -> Result<Arc<crate::state::Live>, Fail> {
    let live = state.require_unlocked()?;
    let now = clock_seconds(&state.cfg.clock);
    throttled(&state.game_scrobble, now, &ctx.peer)?;
    let cred = credential(ctx);
    match &cred {
        Credential::Missing => return Err(Fail::unauthorized()),
        Credential::Malformed => {
            failed_auth(&state.game_scrobble, now, &ctx.peer);
            return Err(Fail::unauthorized());
        }
        Credential::Token(_) => {}
    }
    let Some(info) = live_token(state, &live, &cred)? else {
        failed_auth(&state.game_scrobble, now, &ctx.peer);
        return Err(Fail::unauthorized());
    };
    if !info.has_explicit(GAME_SCROBBLE_WRITE) {
        return Err(Fail::new(403));
    }
    Ok(live)
}

/// Auth + enabled + local-ownership check for `POST /v1/games/scrobble`.
fn admit(state: S, ctx: &Ctx) -> Result<(Arc<crate::state::Live>, Intake), Fail> {
    let live = authenticate(state, ctx)?;
    let intake = intake_status(&live)?;
    if !intake.enabled {
        return Err(Fail::new(403));
    }
    Ok((live, intake))
}

// ---- validate ---------------------------------------------------------------------------

/// `GET /v1/games/scrobble/validate`.
pub fn validate(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = authenticate(state, ctx)?;
        if ctx.query.get("token").is_some() {
            return Err(Fail::query_invalid());
        }
        let intake = intake_status(&live)?;
        ok(&json!({
            "valid": true,
            "enabled": intake.enabled,
            "source": SOURCE,
        }))
    })
}

// ---- submission parsing -----------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct PlayingNow {
    game: String,
    platform: Option<String>,
    external_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct GameSession {
    game: String,
    started_at: Utc,
    duration_s: i64,
    platform: Option<String>,
    external_id: Option<String>,
    client: Option<String>,
    estimated: bool,
    session_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Submission {
    PlayingNow(Option<PlayingNow>),
    Stopped,
    Sessions(Vec<GameSession>),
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

fn req_text(map: &Map<String, Value>, key: &str, max_chars: usize) -> Result<String, Fail> {
    match map.get(key) {
        None => Err(Fail::field_missing()),
        Some(Value::String(raw)) => clean_text(raw, max_chars),
        Some(_) => Err(Fail::field_type()),
    }
}

fn opt_text(map: &Map<String, Value>, key: &str, max_chars: usize) -> Result<Option<String>, Fail> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => clean_text(raw, max_chars).map(Some),
        Some(_) => Err(Fail::field_type()),
    }
}

fn opt_bool_field(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool, Fail> {
    match map.get(key) {
        None => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(Fail::field_type()),
    }
}

fn parse_session(map: &Map<String, Value>, now: Utc) -> Result<GameSession, Fail> {
    let game = req_text(map, "game", MAX_GAME_CHARS)?;
    let started_raw = match map.get("started_at") {
        None => return Err(Fail::field_missing()),
        Some(Value::String(s)) => s,
        Some(_) => return Err(Fail::field_type()),
    };
    let started_at = Utc::parse(started_raw).map_err(|_| Fail::field_invalid())?;
    if started_at.micros() < 0 || started_at.micros_since(now) > MAX_FUTURE_MICROS {
        return Err(Fail::field_invalid());
    }
    let duration_s = match map.get("duration_s") {
        None => return Err(Fail::field_missing()),
        Some(Value::Number(n)) => n.as_i64().ok_or_else(Fail::field_type)?,
        Some(_) => return Err(Fail::field_type()),
    };
    if !(1..=MAX_DURATION_SECONDS).contains(&duration_s) {
        return Err(Fail::field_invalid());
    }
    if started_at.checked_add_seconds(duration_s).is_none() {
        return Err(Fail::field_invalid());
    }
    let platform = opt_text(map, "platform", MAX_PLATFORM_CHARS)?;
    let external_id = opt_text(map, "external_id", MAX_EXTERNAL_ID_CHARS)?;
    let client = opt_text(map, "client", MAX_CLIENT_CHARS)?;
    let estimated = opt_bool_field(map, "estimated", false)?;
    let session_id = opt_text(map, "session_id", MAX_SESSION_ID_CHARS)?;
    Ok(GameSession {
        game,
        started_at,
        duration_s,
        platform,
        external_id,
        client,
        estimated,
        session_id,
    })
}

fn parse_submission(body: &[u8], now: Utc) -> Result<Submission, Fail> {
    let value: Value = serde_json::from_slice(body).map_err(|_| Fail::bad_json())?;
    let Value::Object(top) = value else {
        return Err(Fail::field_type());
    };
    if top.keys().any(|k| !ALL_TOP_KEYS.contains(&k.as_str())) {
        return Err(Fail::field_unknown());
    }
    let kind = match top.get("kind") {
        None => return Err(Fail::field_missing()),
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(Fail::field_type()),
    };
    match kind {
        "playing_now" => {
            if top.keys().any(|k| !PLAYING_NOW_KEYS.contains(&k.as_str())) {
                return Err(Fail::field_unknown());
            }
            let platform = opt_text(&top, "platform", MAX_PLATFORM_CHARS)?;
            let external_id = opt_text(&top, "external_id", MAX_EXTERNAL_ID_CHARS)?;
            match top.get("game") {
                None => Err(Fail::field_missing()),
                Some(Value::Null) => Ok(Submission::PlayingNow(None)),
                Some(Value::String(raw)) => {
                    let game = clean_text(raw, MAX_GAME_CHARS)?;
                    Ok(Submission::PlayingNow(Some(PlayingNow {
                        game,
                        platform,
                        external_id,
                    })))
                }
                Some(_) => Err(Fail::field_type()),
            }
        }
        "stopped" => {
            if top.keys().any(|k| !STOPPED_KEYS.contains(&k.as_str())) {
                return Err(Fail::field_unknown());
            }
            Ok(Submission::Stopped)
        }
        "session" => {
            if top.keys().any(|k| !SESSION_TOP_KEYS.contains(&k.as_str())) {
                return Err(Fail::field_unknown());
            }
            Ok(Submission::Sessions(vec![parse_session(&top, now)?]))
        }
        "import" => {
            if top.keys().any(|k| !IMPORT_KEYS.contains(&k.as_str())) {
                return Err(Fail::field_unknown());
            }
            let items = match top.get("sessions") {
                None => return Err(Fail::field_missing()),
                Some(Value::Array(items)) => items,
                Some(_) => return Err(Fail::field_type()),
            };
            if items.is_empty() || items.len() > MAX_IMPORT_SESSIONS {
                return Err(Fail::field_invalid());
            }
            let mut sessions = Vec::with_capacity(items.len());
            for item in items {
                let Value::Object(map) = item else {
                    return Err(Fail::field_type());
                };
                if map.keys().any(|k| !SESSION_ITEM_KEYS.contains(&k.as_str())) {
                    return Err(Fail::field_unknown());
                }
                sessions.push(parse_session(map, now)?);
            }
            Ok(Submission::Sessions(sessions))
        }
        _ => Err(Fail::field_invalid()),
    }
}

fn dedup_key(session: &GameSession) -> Result<String, Fail> {
    if let Some(sid) = &session.session_id {
        return Ok(format!(
            "game_scrobble:sid:{}",
            hex::encode(Sha256::digest(sid.as_bytes()))
        ));
    }
    let text = json_text(&json!([
        normalize(&session.game),
        session.started_at.timestamp(),
        session.duration_s,
        session.platform.as_deref().unwrap_or(""),
    ]))
    .map_err(|_| Fail::new(500))?;
    Ok(format!(
        "game_scrobble:s:{}",
        hex::encode(Sha256::digest(text.as_bytes()))
    ))
}

fn session_event(device: &str, session: &GameSession) -> Result<Event, Fail> {
    let timing = if session.estimated {
        "estimated"
    } else {
        "exact"
    };
    let value = json!({
        "kind": "span",
        "type": "game",
        "source": SOURCE,
        "device_id": device,
        "dedup_key": dedup_key(session)?,
        "title": session.game,
        "started_at": session.started_at.json(),
        "duration_s": session.duration_s,
        "meta": {
            "game": session.game,
            "platform": session.platform,
            "external_id": session.external_id,
            "client": session.client,
            "estimated": session.estimated,
            "timing": timing,
        },
    });
    Event::from_value(&value).map_err(|_| Fail::field_invalid())
}

const PRESERVED_META_KEYS: &[&str] = &["platform", "external_id", "client"];

fn merge_missing_meta(target: &mut Map<String, Value>, fallback: &Map<String, Value>) {
    for key in PRESERVED_META_KEYS {
        if matches!(target.get(*key), None | Some(Value::Null)) {
            if let Some(prev) = fallback.get(*key).filter(|v| !v.is_null()) {
                target.insert((*key).to_owned(), prev.clone());
            }
        }
    }
}

fn preserve_existing_meta(live: &crate::state::Live, event: &mut Event) -> Result<(), Fail> {
    let existing = live
        .db
        .read(|c| {
            c.one(
                "SELECT meta_json FROM events WHERE dedup_key = ? AND source = ?",
                [event.dedup_key.as_str(), SOURCE],
                |r| r.get::<_, String>(0),
            )
        })
        .map_err(dbf)?;
    let Some(raw) = existing else {
        return Ok(());
    };
    let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    merge_missing_meta(&mut event.meta, &stored);
    Ok(())
}

// ---- submit -----------------------------------------------------------------------------

struct Armed {
    generation: u64,
    ttl: Duration,
}

fn submit_blocking(state: S, ctx: &Ctx) -> Result<Option<Armed>, Fail> {
    state.with_state(|| {
        let (live, intake) = admit(state, ctx)?;
        if ctx.query.get("token").is_some() {
            return Err(Fail::query_invalid());
        }
        let now = state.clock();
        match parse_submission(&ctx.body, now)? {
            Submission::PlayingNow(Some(pn)) => {
                let ttl = state
                    .cfg
                    .game_scrobble
                    .now_ttl
                    .unwrap_or_else(|| Duration::from_secs(intake.now_ttl_seconds as u64));
                let generation = state.game_scrobble.now_gen.fetch_add(1, Ordering::SeqCst) + 1;
                state.game_scrobble.replace_timer(None);
                let mut payload = json!({
                    "name": pn.game,
                    "since": now.json(),
                });
                if let Some(platform) = &pn.platform {
                    payload["platform"] = json!(platform);
                }
                let _ = &pn.external_id;
                live.ingest
                    .set_now("game", SOURCE, Some(&payload))
                    .map_err(dbf)?;
                Ok(Some(Armed { generation, ttl }))
            }
            Submission::PlayingNow(None) | Submission::Stopped => {
                state.game_scrobble.now_gen.fetch_add(1, Ordering::SeqCst);
                state.game_scrobble.replace_timer(None);
                live.ingest
                    .clear_now_if_source("game", SOURCE)
                    .map_err(dbf)?;
                Ok(None)
            }
            Submission::Sessions(sessions) => {
                let device = kapi_store::device::device_id(&live.db).map_err(dbf)?;
                let mut events = Vec::with_capacity(sessions.len());
                let mut batch_meta: HashMap<String, Map<String, Value>> = HashMap::new();
                for session in &sessions {
                    let mut event = session_event(&device, session)?;
                    if let Some(prev) = batch_meta.get(&event.dedup_key) {
                        merge_missing_meta(&mut event.meta, prev);
                    }
                    preserve_existing_meta(&live, &mut event)?;
                    batch_meta.insert(event.dedup_key.clone(), event.meta.clone());
                    events.push(event);
                }
                live.ingest.submit_events(&events).map_err(dbf)?;
                Ok(None)
            }
        }
    })
}

/// Runs before the request body is read: authenticates the token from the headers alone, checks
/// source enablement/ownership, and acquires an admission slot held for the request lifetime.
pub async fn preauth(state: S<'_>, ctx: &Arc<Ctx>) -> Result<AdmissionGuard, Fail> {
    blocking(state, ctx, |state, ctx| {
        state.with_state(|| {
            admit(state, ctx)?;
            state
                .game_scrobble
                .gate
                .acquire()
                .ok_or_else(|| Fail::with(429, "retry-after", "1"))
        })
    })
    .await
}

/// `POST /v1/games/scrobble`.
pub async fn submit(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let armed = blocking(state, &ctx, submit_blocking).await?;
    if let Some(Armed { generation, ttl }) = armed {
        let task_state = Arc::clone(state);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let _ = crate::vault_session::blocking(move || {
                task_state.with_state(|| {
                    if task_state.game_scrobble.now_gen.load(Ordering::SeqCst) == generation {
                        if let Some(live) = task_state.live() {
                            let _ = live.ingest.clear_now_if_source("game", SOURCE);
                        }
                        let mut slot = task_state
                            .game_scrobble
                            .now_timer
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        *slot = None;
                    }
                });
            })
            .await;
        });
        let abort = handle.abort_handle();
        let mut slot = state
            .game_scrobble
            .now_timer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.game_scrobble.now_gen.load(Ordering::SeqCst) == generation {
            if let Some(prev) = slot.replace(abort) {
                prev.abort();
            }
        } else {
            abort.abort();
        }
    }
    ok(&json!({"status": "ok"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Utc {
        Utc::parse("2026-11-15T12:00:00Z").unwrap()
    }

    fn body(v: Value) -> Vec<u8> {
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn parses_all_valid_kinds_and_strips_format_chars() {
        let parsed = parse_submission(
            &body(json!({
                "kind": "playing_now",
                "game": " \u{202E}Hades\u{200B} II\n ",
                "platform": " Lutris ",
                "external_id": "lutris-42",
            })),
            now(),
        )
        .unwrap();
        assert_eq!(
            parsed,
            Submission::PlayingNow(Some(PlayingNow {
                game: "Hades II".into(),
                platform: Some("Lutris".into()),
                external_id: Some("lutris-42".into()),
            }))
        );
        assert_eq!(
            parse_submission(&body(json!({"kind": "playing_now", "game": null})), now()).unwrap(),
            Submission::PlayingNow(None)
        );
        assert_eq!(
            parse_submission(&body(json!({"kind": "stopped"})), now()).unwrap(),
            Submission::Stopped
        );
        let parsed = parse_submission(
            &body(json!({
                "kind": "session",
                "game": "Celeste",
                "started_at": "2026-11-15T11:00:00Z",
                "duration_s": 1800,
                "platform": "Heroic",
                "client": "kapi-game-wrap",
                "estimated": false,
                "session_id": "run-1",
            })),
            now(),
        )
        .unwrap();
        match parsed {
            Submission::Sessions(list) => {
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].game, "Celeste");
                assert_eq!(list[0].duration_s, 1800);
                assert!(!list[0].estimated);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_shapes_dates_durations_and_extra_fields() {
        let cases: Vec<(Value, &'static str)> = vec![
            (json!([]), crate::codes::FIELD_TYPE),
            (json!({}), crate::codes::FIELD_MISSING),
            (json!({"__extra": 1}), crate::codes::FIELD_UNKNOWN),
            (json!({"kind": 123}), crate::codes::FIELD_TYPE),
            (json!({"kind": "unknown"}), crate::codes::FIELD_INVALID),
            (
                json!({"kind": "stopped", "game": "x"}),
                crate::codes::FIELD_UNKNOWN,
            ),
            (
                json!({"kind": "playing_now", "game": ""}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "playing_now", "game": "x".repeat(301)}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "playing_now", "game": "Hades", "duration_s": 60}),
                crate::codes::FIELD_UNKNOWN,
            ),
            (
                json!({"kind": "session", "game": "Hades", "started_at": "2026-11-15T11:00:00Z", "duration_s": 0}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "session", "game": "Hades", "started_at": "2026-11-15T11:00:00Z", "duration_s": 86_400 * 7 + 1}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "session", "game": "Hades", "started_at": "2026-11-16T12:00:01Z", "duration_s": 60}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "session", "game": "Hades", "started_at": "not-a-date", "duration_s": 60}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "session", "game": "Hades", "started_at": "2026-11-15T11:00:00Z", "duration_s": 60, "estimated": "no"}),
                crate::codes::FIELD_TYPE,
            ),
            (
                json!({"kind": "import", "sessions": []}),
                crate::codes::FIELD_INVALID,
            ),
            (
                json!({"kind": "import", "sessions": [1]}),
                crate::codes::FIELD_TYPE,
            ),
            (
                json!({"kind": "import", "sessions": [{
                    "game": "Hades", "started_at": "2026-11-15T11:00:00Z", "duration_s": 60, "extra": 1
                }]}),
                crate::codes::FIELD_UNKNOWN,
            ),
        ];
        for (value, expected_code) in cases {
            let err = parse_submission(&body(value.clone()), now()).unwrap_err();
            assert_eq!(err.status, 400, "{value}");
            assert_eq!(err.code, Some(expected_code), "{value}");
        }
        let too_many: Vec<Value> = (0..101)
            .map(|i| {
                json!({
                    "game": format!("Game {i}"),
                    "started_at": "2026-11-15T11:00:00Z",
                    "duration_s": 60,
                })
            })
            .collect();
        let err = parse_submission(
            &body(json!({"kind": "import", "sessions": too_many})),
            now(),
        )
        .unwrap_err();
        assert_eq!(
            (err.status, err.code),
            (400, Some(crate::codes::FIELD_INVALID))
        );
    }
}
