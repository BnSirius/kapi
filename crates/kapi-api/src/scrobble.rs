//! ListenBrainz-compatible scrobble intake (roadmap S.3/S.4).
//!
//! `POST /apis/listenbrainz/1/submit-listens` and `GET …/1/validate-token` (plus two harmless
//! read stubs) let multi-scrobbler, Navidrome, Web Scrobbler, Pano Scrobbler or a Koito relay
//! use kapi as a ListenBrainz-style target. Only the *protocol* of ListenBrainz is followed
//! (public docs); nothing here is derived from its server code.
//!
//! Security shape:
//! * Credential: `Authorization: Token <kapi token>` (a `Bearer` scheme is accepted too);
//!   never a query parameter, so no secret lands in a URL or a log.
//! * Authority: the token must carry the explicit `scrobble.write` scope. `admin` does not
//!   imply it (the token is pasted into third-party configs; an admin token must not be),
//!   cookies, the local control token and every other scope are not accepted here, and a
//!   `scrobble.write`-only token is refused by every other route (`authorize` → `403`).
//! * The intake is a *music source* named `scrobble`: it is off until the owner enables it
//!   (`PUT /v1/sources/scrobble`), obeys the single-music-source rule and the source
//!   ownership check, and answers with a fixed `403` otherwise.
//! * Failures use ListenBrainz's shape `{"code": <status>, "error": <text>}`. Texts are fixed
//!   or built from structure (index, limit); they never echo submitted content or secrets.
use crate::handlers::{ok, S};
use crate::http::{Ctx, Fail, R};
use crate::sessions::{Admission, AdmissionGuard, UnlockLimiter};
use crate::state::{clock_seconds, dbf};
use crate::util::{json_response, set_header, Resp};
use crate::vault_session::blocking_ctx as blocking;
use axum::body::Body;
use kapi_model::{json_text, py_len, py_strip, Event, Utc};
use kapi_store::ownership;
use kapi_store::tokens::{TokenInfo, SCROBBLE_WRITE};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// ListenBrainz-compatible intake limits and `playing_now` lifetime override.
#[derive(Clone, Debug)]
pub struct ScrobbleConfig {
    pub burst: f64,
    pub rate: f64,
    pub now_ttl: Option<Duration>,
}

impl Default for ScrobbleConfig {
    fn default() -> Self {
        Self {
            burst: 30.0,
            rate: 2.0,
            now_ttl: None,
        }
    }
}

/// Scrobble intake limiter, admission gate and `playing_now` timer generation.
pub struct ScrobbleState {
    pub limiter: UnlockLimiter,
    pub gate: Admission,
    pub now_gen: AtomicU64,
}

impl ScrobbleState {
    pub fn new(cfg: &ScrobbleConfig) -> Self {
        Self {
            limiter: UnlockLimiter::default(),
            gate: Admission::new(cfg.burst, cfg.rate, 4),
            now_gen: AtomicU64::new(0),
        }
    }
}

pub const PREFIX: &str = "/apis/listenbrainz/";
pub const SOURCE: &str = "scrobble";
const DEFAULT_USERNAME: &str = "kapi";

/// ListenBrainz `MAX_LISTEN_SIZE`: one serialized listen.
pub const MAX_LISTEN_BYTES: usize = 10_240;
/// ListenBrainz `MAX_LISTENS_PER_REQUEST`.
pub const MAX_IMPORT_LISTENS: usize = 1000;
/// Whole-body bound of `submit-listens` (stricter than ListenBrainz's 10 MB; with 1000 listens
/// it still allows ~2 KiB per listen).
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Body bound of a `single`/`playing_now` request: one listen plus the envelope.
pub const MAX_SINGLE_BODY_BYTES: usize = 16 * 1024;
const MAX_TEXT_CHARS: usize = 500;
/// ListenBrainz `LISTEN_MINIMUM_TS`.
const MIN_LISTENED_AT: i64 = 1_033_430_400;
/// Same horizon as `Ingest::submit_events` (a listen later than this is refused up front).
const MAX_FUTURE_SECONDS: i64 = 86_400;
const MARKER: &str = "x-kapi-lb";

// ---- error shape ------------------------------------------------------------------------

/// `{"code": status, "error": message}` marked as already ListenBrainz-shaped.
pub fn lb_error(status: u16, message: &str) -> Resp {
    let mut response = json_response(status, &json!({"code": status, "error": message}));
    set_header(&mut response, MARKER, "1");
    response
}

fn generic_text(status: u16) -> &'static str {
    match status {
        400 | 422 => "Invalid request.",
        401 => "Invalid authorization token.",
        403 => "Forbidden.",
        404 => "Not found.",
        405 => "Method not allowed.",
        409 => "Conflict.",
        413 => "Request body too large.",
        429 => "Rate limit exceeded.",
        503 => "Service unavailable.",
        _ => "Internal server error.",
    }
}

/// Final pass over every response of an `/apis/listenbrainz/*` path: a failure produced
/// elsewhere (request boundary, router, store) gets the ListenBrainz body with a fixed text;
/// one built by this module is only unmarked.
pub fn finish(response: &mut Resp) {
    let marked = response.headers_mut().remove(MARKER).is_some();
    let status = response.status().as_u16();
    if status >= 400 && !marked {
        let body = json!({"code": status, "error": generic_text(status)});
        *response.body_mut() = Body::from(serde_json::to_vec(&body).unwrap_or_default());
        set_header(response, "content-type", "application/json");
    }
}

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
                if (scheme.eq_ignore_ascii_case("token")
                    || scheme.eq_ignore_ascii_case("bearer"))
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

/// The live token of the request (`None`: absent, malformed, unknown or revoked).
fn live_token(
    state: S,
    live: &crate::state::Live,
    credential: &Credential,
) -> Result<Option<TokenInfo>, Fail> {
    let Credential::Token(secret) = credential else {
        return Ok(None);
    };
    // The local control token and cookie sessions are deliberately not consulted.
    state.tokens(live).authenticate(secret).map_err(dbf)
}

struct Intake {
    username: String,
}

/// The intake is usable: switched on, collected on this device.
fn intake(live: &crate::state::Live) -> Result<Intake, Fail> {
    let settings = live
        .db
        .read(|c| c.setting_json(&format!("source:{SOURCE}")))
        .map_err(dbf)?;
    let enabled = settings
        .as_ref()
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    if !enabled {
        return Err(Fail::lb(403, "Scrobble intake is disabled."));
    }
    if !ownership::is_local(&live.db, SOURCE).map_err(dbf)? {
        return Err(Fail::lb(403, "Scrobbles are collected on another device."));
    }
    let username = settings
        .as_ref()
        .and_then(|s| s.get("username"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_USERNAME)
        .to_owned();
    Ok(Intake { username })
}

/// 429 while this client has too many recent failed token authentications (the panel's
/// 5-per-client / 20-overall 15-minute window, kept separate from panel login).
fn throttled(scrobble: &ScrobbleState, now: f64, peer: &str) -> Result<(), Fail> {
    match scrobble.limiter.retry_after(peer, now) {
        Some(retry) => {
            let mut fail = Fail::lb(429, "Rate limit exceeded.");
            fail.headers.push(("retry-after", retry.to_string()));
            Err(fail)
        }
        None => Ok(()),
    }
}

fn failed_auth(scrobble: &ScrobbleState, now: f64, peer: &str) {
    scrobble.limiter.failed(peer, now);
}

/// Auth + intake switch for a request that needs `scrobble.write` (401 invalid, 403 scope).
fn admit(state: S, ctx: &Ctx) -> Result<(Arc<crate::state::Live>, Intake), Fail> {
    let live = state.require_unlocked()?;
    let now = clock_seconds(&state.cfg.clock);
    throttled(&state.scrobble, now, &ctx.peer)?;
    let credential = credential(ctx);
    match &credential {
        Credential::Missing => {
            return Err(Fail::lb(
                401,
                "You need to provide an Authorization header.",
            ))
        }
        Credential::Malformed => {
            failed_auth(&state.scrobble, now, &ctx.peer);
            return Err(Fail::lb(401, "Invalid authorization token."));
        }
        Credential::Token(_) => {}
    }
    let Some(info) = live_token(state, &live, &credential)? else {
        failed_auth(&state.scrobble, now, &ctx.peer);
        return Err(Fail::lb(401, "Invalid authorization token."));
    };
    if !info.has_explicit(SCROBBLE_WRITE) {
        return Err(Fail::lb(403, "The token lacks the scrobble.write scope."));
    }
    let intake = intake(&live)?;
    Ok((live, intake))
}

// ---- validate-token and the read stubs --------------------------------------------------

pub fn validate_token(state: S, ctx: &Ctx) -> R {
    state.with_live(|live| {
        let credential = credential(ctx);
        if matches!(credential, Credential::Missing) {
            return Err(Fail::lb(
                400,
                "You need to provide an Authorization header.",
            ));
        }
        let now = clock_seconds(&state.cfg.clock);
        throttled(&state.scrobble, now, &ctx.peer)?;
        let usable = live_token(state, live, &credential)?
            .is_some_and(|info| info.has_explicit(SCROBBLE_WRITE));
        if !usable {
            failed_auth(&state.scrobble, now, &ctx.peer);
            return ok(&json!({"code": 200, "message": "Token invalid.", "valid": false}));
        }
        let intake = intake(live)?;
        ok(&json!({
            "code": 200, "message": "Token valid.", "valid": true, "user_name": intake.username,
        }))
    })
}

/// `GET 1/user/<name>/playing-now` and `…/listens` (multi-scrobbler calls them on a ListenBrainz
/// target for duplicate detection). kapi is a sink, not a ListenBrainz source: the answer is
/// always an empty page, so a write-only token can never read the history. Duplicates are
/// absorbed by the idempotent `submit-listens`.
fn user_page(state: S, ctx: &Ctx, playing_now: bool) -> R {
    state.with_state(|| {
        let (_, intake) = admit(state, ctx)?;
        if ctx.param(0) != intake.username {
            return Err(Fail::lb(404, "User not found."));
        }
        let mut payload = Map::new();
        payload.insert("count".into(), json!(0));
        payload.insert("listens".into(), json!([]));
        payload.insert("user_id".into(), json!(intake.username));
        if playing_now {
            payload.insert("playing_now".into(), json!(true));
        }
        ok(&json!({ "payload": payload }))
    })
}

pub fn user_listens(state: S, ctx: &Ctx) -> R {
    user_page(state, ctx, false)
}

pub fn user_playing_now(state: S, ctx: &Ctx) -> R {
    user_page(state, ctx, true)
}

// ---- submit-listens ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Single,
    PlayingNow,
    Import,
}

struct Listen {
    at: Option<i64>,
    artist: String,
    title: String,
    album: Option<String>,
    /// Track length in seconds from `additional_info` (`duration_ms` / `duration`). In the
    /// ListenBrainz format this is the length of the track, not the time listened: a stored
    /// listen stays an instant and the length only feeds the track length cache (an *estimated*
    /// duration at read time); `playing_now` also uses it as the lifetime.
    duration: Option<i64>,
}

fn invalid(message: impl Into<String>) -> Fail {
    Fail::lb(400, message)
}

/// Unicode format characters (category Cf) that can hide or reorder text: soft hyphen, Arabic
/// marks, zero-width and bidi controls, word joiner/invisible operators, bidi isolates,
/// BOM, interlinear annotation and tag characters. They are dropped, not replaced.
pub fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// Control characters become spaces (a stray newline in a tag must not sink a whole import),
/// then the text is stripped; empty or over-long values are refused.
fn clean(value: &Value, field: &str, index: usize, required: bool) -> Result<Option<String>, Fail> {
    let Value::String(raw) = value else {
        return Err(invalid(format!(
            "payload[{index}]: {field} must be a string."
        )));
    };
    let spaced: String = raw
        .chars()
        .filter(|c| !is_format_char(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = py_strip(&spaced);
    if text.is_empty() {
        return if required {
            Err(invalid(format!(
                "payload[{index}]: {field} must not be empty."
            )))
        } else {
            Ok(None)
        };
    }
    if py_len(text) > MAX_TEXT_CHARS {
        return Err(invalid(format!(
            "payload[{index}]: {field} is longer than {MAX_TEXT_CHARS} characters."
        )));
    }
    Ok(Some(text.to_owned()))
}

fn parse_listen(entry: &Value, index: usize, kind: Kind, now: i64) -> Result<Listen, Fail> {
    let Value::Object(map) = entry else {
        return Err(invalid(format!("payload[{index}] must be an object.")));
    };
    if serde_json::to_vec(entry).map_or(usize::MAX, |bytes| bytes.len()) > MAX_LISTEN_BYTES {
        return Err(Fail::lb(
            413,
            format!("payload[{index}] is larger than {MAX_LISTEN_BYTES} bytes."),
        ));
    }
    let at = match (kind, map.get("listened_at")) {
        (Kind::PlayingNow, None | Some(Value::Null)) => None,
        (Kind::PlayingNow, Some(_)) => {
            return Err(invalid(format!(
                "payload[{index}]: listened_at must be omitted for playing_now."
            )))
        }
        (_, Some(value)) if value.is_i64() || value.is_u64() => {
            let at = value.as_i64().unwrap_or(i64::MAX);
            if at < MIN_LISTENED_AT {
                return Err(invalid(format!(
                    "payload[{index}]: listened_at is too small."
                )));
            }
            if at > now + MAX_FUTURE_SECONDS {
                return Err(invalid(format!(
                    "payload[{index}]: listened_at is in the future."
                )));
            }
            Some(at)
        }
        _ => {
            return Err(invalid(format!(
                "payload[{index}]: listened_at is required and must be an integer."
            )))
        }
    };
    let Some(Value::Object(meta)) = map.get("track_metadata") else {
        return Err(invalid(format!(
            "payload[{index}]: track_metadata is required."
        )));
    };
    let require = |field: &str| -> Result<String, Fail> {
        match meta.get(field) {
            None | Some(Value::Null) => {
                Err(invalid(format!("payload[{index}]: {field} is required.")))
            }
            Some(value) => Ok(clean(value, field, index, true)?.unwrap_or_default()),
        }
    };
    let artist = require("artist_name")?;
    let title = require("track_name")?;
    let album = match meta.get("release_name") {
        None | Some(Value::Null) => None,
        Some(value) => clean(value, "release_name", index, false)?,
    };
    let duration = match meta.get("additional_info") {
        None | Some(Value::Null) => None,
        Some(Value::Object(info)) => {
            let as_i64 = |v: &Value| {
                v.as_i64().or_else(|| {
                    v.as_f64()
                        .filter(|f| f.is_finite() && *f >= 0.0 && *f < i64::MAX as f64)
                        .map(|f| f.trunc() as i64)
                })
            };
            let ms = info.get("duration_ms").and_then(as_i64).map(|m| m / 1000);
            let secs = info.get("duration").and_then(as_i64);
            ms.filter(|d| *d > 0).or(secs).filter(|d| *d > 0)
        }
        Some(_) => {
            return Err(invalid(format!(
                "payload[{index}]: additional_info must be an object."
            )))
        }
    };
    Ok(Listen {
        at,
        artist,
        title,
        album,
        duration,
    })
}

fn parse_submission(body: &[u8], now: i64) -> Result<(Kind, Vec<Listen>), Fail> {
    let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(body) else {
        return Err(invalid("Invalid JSON: the body must be a JSON object."));
    };
    if top.keys().any(|k| k != "listen_type" && k != "payload") {
        return Err(invalid("Only listen_type and payload are accepted."));
    }
    let kind = match top.get("listen_type").and_then(Value::as_str) {
        Some("single") => Kind::Single,
        Some("playing_now") => Kind::PlayingNow,
        Some("import") => Kind::Import,
        _ => {
            return Err(invalid(
                "listen_type must be one of single, playing_now, import.",
            ))
        }
    };
    let Some(Value::Array(payload)) = top.get("payload") else {
        return Err(invalid("payload must be an array."));
    };
    if payload.is_empty() {
        return Err(invalid("payload must contain at least one listen."));
    }
    match kind {
        Kind::Import if payload.len() > MAX_IMPORT_LISTENS => {
            return Err(Fail::lb(
                413,
                format!("An import takes at most {MAX_IMPORT_LISTENS} listens."),
            ))
        }
        Kind::Single | Kind::PlayingNow => {
            if payload.len() != 1 {
                return Err(invalid("single and playing_now take exactly one listen."));
            }
            if body.len() > MAX_SINGLE_BODY_BYTES {
                return Err(Fail::lb(413, "Request body too large."));
            }
        }
        Kind::Import => {}
    }
    let listens = payload
        .iter()
        .enumerate()
        .map(|(index, entry)| parse_listen(entry, index, kind, now))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((kind, listens))
}

fn dedup_key(at: i64, artist: &str, title: &str) -> Result<String, Fail> {
    let text = json_text(&json!([at, artist, title])).map_err(|_| Fail::new(500))?;
    Ok(format!(
        "scrobble:{}",
        hex::encode(Sha256::digest(text.as_bytes()))
    ))
}

fn listen_event(device: &str, listen: &Listen, at: i64) -> Result<Event, Fail> {
    let moment =
        Utc::from_unix_seconds(at).ok_or_else(|| invalid("listened_at is out of range."))?;
    // Always an instant: a client-sent length is the track length, not the time listened, so it
    // never becomes a known duration (user decision, 2 December; it is cached as a length).
    let value = json!({
        "kind": "instant",
        "type": "listen",
        "source": SOURCE,
        "device_id": device,
        "dedup_key": dedup_key(at, &listen.artist, &listen.title)?,
        "title": listen.title,
        "subtitle": listen.artist,
        "started_at": moment.json(),
        "meta": {"artist": listen.artist, "album": listen.album},
    });
    Event::from_value(&value).map_err(|_| invalid("A listen is not valid."))
}

/// Put the track lengths clients sent into the track length cache, so the read-time estimate
/// (and `media_auto`, which skips keys that already have a length) picks them up. Only listens
/// that really were stored count (not paused, filtered by a rule or too far in the future). The
/// cache is derived data: a failure here never fails the submission.
fn remember_lengths(state: S, live: &crate::state::Live, events: &[Event], listens: &[Listen]) {
    let now = clock_seconds(&state.cfg.clock);
    for (event, listen) in events.iter().zip(listens) {
        let Some(seconds) = listen
            .duration
            .filter(|d| (1..=kapi_store::track_length::MAX_LENGTH_S).contains(d))
        else {
            continue;
        };
        let Some(key) = kapi_store::track_length::event_key(event) else {
            continue;
        };
        let stored =
            kapi_store::queries::has_event_dedup_key(&live.db, &event.dedup_key).unwrap_or(false);
        if stored {
            let _ = kapi_store::track_length::put_client(&live.db, &key, seconds, now);
        }
    }
}

/// How long a `playing_now` stays: the track length when given, otherwise five minutes, never
/// below 30 s or above 30 min. Nothing about it is stored (the slot is cleared by a timer).
pub fn now_ttl(duration: Option<i64>) -> Duration {
    Duration::from_secs(duration.unwrap_or(300).clamp(30, 1800) as u64)
}

/// What the blocking part of a submission leaves for the async side.
struct Armed {
    generation: u64,
    ttl: Duration,
}

fn submit_blocking(state: S, ctx: &Ctx) -> Result<Option<Armed>, Fail> {
    state.with_state(|| {
        let (live, _) = admit(state, ctx)?;
        let now = state.clock();
        let (kind, listens) = parse_submission(&ctx.body, now.micros().div_euclid(1_000_000))?;
        match kind {
            Kind::PlayingNow => {
                let listen = &listens[0];
                let ttl = state
                    .cfg
                    .scrobble
                    .now_ttl
                    .unwrap_or_else(|| now_ttl(listen.duration));
                let generation = state.scrobble.now_gen.fetch_add(1, Ordering::SeqCst) + 1;
                live.ingest
                    .set_now(
                        "listening",
                        SOURCE,
                        Some(&json!({
                            "title": listen.title, "artist": listen.artist,
                            "album": listen.album, "since": now.json(),
                        })),
                    )
                    .map_err(dbf)?;
                Ok(Some(Armed { generation, ttl }))
            }
            Kind::Single | Kind::Import => {
                let device = kapi_store::device::device_id(&live.db).map_err(dbf)?;
                let events = listens
                    .iter()
                    .map(|listen| listen_event(&device, listen, listen.at.unwrap_or_default()))
                    .collect::<Result<Vec<_>, _>>()?;
                live.ingest.submit_events(&events).map_err(dbf)?;
                remember_lengths(state, &live, &events, &listens);
                Ok(None)
            }
        }
    })
}

/// Runs before the request body is read: authenticates the token from the headers alone (a
/// failure is counted by the failed-auth limiter) and only then takes a submission slot. The
/// returned guard is held by the caller until the request is finished, so the concurrency cap
/// really bounds in-flight submissions (it used to be taken under the global mutex).
pub async fn preauth(state: S<'_>, ctx: &Arc<Ctx>) -> Result<AdmissionGuard, Fail> {
    blocking(state, ctx, |state, ctx| {
        state.with_state(|| {
            admit(state, ctx)?;
            state.scrobble.gate.acquire().ok_or_else(|| {
                let mut fail = Fail::lb(429, "Rate limit exceeded.");
                fail.headers.push(("retry-after", "1".to_owned()));
                fail
            })
        })
    })
    .await
}

/// `POST 1/submit-listens`.
pub async fn submit_listens(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let armed = blocking(state, &ctx, submit_blocking).await?;
    if let Some(Armed { generation, ttl }) = armed {
        let state = Arc::clone(state);
        tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let _ = crate::vault_session::blocking(move || {
                state.with_state(|| {
                    if state.scrobble.now_gen.load(Ordering::SeqCst) == generation {
                        if let Some(live) = state.live() {
                            let _ = live.ingest.clear_now_if_source("listening", SOURCE);
                        }
                    }
                });
            })
            .await;
        });
    }
    ok(&json!({"status": "ok"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn body(value: Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    fn single(extra: Value) -> Value {
        let mut listen = json!({
            "listened_at": 1_799_999_000,
            "track_metadata": {"artist_name": "Artist", "track_name": "Track"},
        });
        for (k, v) in extra.as_object().unwrap() {
            listen[k] = v.clone();
        }
        json!({"listen_type": "single", "payload": [listen]})
    }

    fn rejected(value: Value) -> (u16, String) {
        match parse_submission(&body(value), NOW) {
            Err(fail) => (fail.status, fail.lb.unwrap_or_default()),
            Ok(_) => panic!("accepted"),
        }
    }

    #[test]
    fn format_characters_are_stripped() {
        let (_, listens) = parse_submission(
            &body(single(json!({"track_metadata": {
                "artist_name": "\u{202E}Art\u{200B}ist\u{FEFF}", "track_name": "T\u{2066}r\u{2069}ack\u{E0041}"}}))),
            NOW,
        )
        .unwrap();
        assert_eq!(
            (listens[0].artist.as_str(), listens[0].title.as_str()),
            ("Artist", "Track")
        );
        let (status, _) = rejected(single(json!({"track_metadata": {
            "artist_name": "\u{200B}\u{202E}", "track_name": "T"}})));
        assert_eq!(status, 400);
    }

    #[test]
    fn accepts_the_documented_shapes() {
        let (kind, listens) = parse_submission(
            &body(json!({"listen_type": "playing_now", "payload": [
                {"track_metadata": {"artist_name": " A ", "track_name": "T\n2",
                    "release_name": null,
                    "additional_info": {"duration_ms": 180_000, "media_player": "x"}}}]})),
            NOW,
        )
        .unwrap();
        assert_eq!(kind, Kind::PlayingNow);
        assert_eq!(
            (listens[0].artist.as_str(), listens[0].title.as_str()),
            ("A", "T 2")
        );
        assert_eq!(
            (listens[0].album.clone(), listens[0].duration),
            (None, Some(180))
        );
        let (kind, listens) = parse_submission(
            &body(json!({"listen_type": "import", "payload": [
                {"listened_at": 1_700_000_000, "track_metadata": {"artist_name": "A", "track_name": "T"}},
                {"listened_at": 1_700_000_240, "track_metadata": {"artist_name": "A", "track_name": "U",
                    "release_name": "R", "additional_info": {"duration": 240}}}]})),
            NOW,
        )
        .unwrap();
        assert_eq!((kind, listens.len()), (Kind::Import, 2));
        assert_eq!(listens[1].duration, Some(240));
    }

    #[test]
    fn schema_matrix() {
        let cases: Vec<(Value, u16)> = vec![
            (json!([]), 400),
            (json!({"listen_type": "single"}), 400),
            (json!({"listen_type": "other", "payload": []}), 400),
            (json!({"listen_type": "single", "payload": []}), 400),
            (
                json!({"listen_type": "single", "payload": [], "extra": 1}),
                400,
            ),
            (json!({"listen_type": "single", "payload": {}}), 400),
            (json!({"listen_type": "single", "payload": [1]}), 400),
            // required fields and types
            (single(json!({"track_metadata": {"track_name": "T"}})), 400),
            (single(json!({"track_metadata": {"artist_name": "A"}})), 400),
            (
                single(json!({"track_metadata": {"artist_name": "", "track_name": "T"}})),
                400,
            ),
            (
                single(json!({"track_metadata": {"artist_name": " \t", "track_name": "T"}})),
                400,
            ),
            (
                single(json!({"track_metadata": {"artist_name": 5, "track_name": "T"}})),
                400,
            ),
            (
                single(
                    json!({"track_metadata": {"artist_name": "A", "track_name": "T", "release_name": 1}}),
                ),
                400,
            ),
            (
                single(
                    json!({"track_metadata": {"artist_name": "A", "track_name": "T", "additional_info": []}}),
                ),
                400,
            ),
            (single(json!({"track_metadata": "x"})), 400),
            // listened_at
            (single(json!({"listened_at": null})), 400),
            (single(json!({"listened_at": "1700000000"})), 400),
            (single(json!({"listened_at": 1.5})), 400),
            (single(json!({"listened_at": 1_033_430_399})), 400),
            (single(json!({"listened_at": NOW + 86_401})), 400),
            // lengths
            (
                single(
                    json!({"track_metadata": {"artist_name": "a".repeat(501), "track_name": "T"}}),
                ),
                400,
            ),
            (
                single(
                    json!({"track_metadata": {"artist_name": "A", "track_name": "T",
                "additional_info": {"blob": "x".repeat(10_300)}}}),
                ),
                413,
            ),
            // counts
            (
                json!({"listen_type": "single", "payload": [
                single(json!({}))["payload"][0].clone(), single(json!({}))["payload"][0].clone()]}),
                400,
            ),
            (
                json!({"listen_type": "playing_now", "payload": [
                {"listened_at": 1_799_999_000, "track_metadata": {"artist_name": "A", "track_name": "T"}}]}),
                400,
            ),
        ];
        for (value, status) in cases {
            let (got, text) = rejected(value.clone());
            assert_eq!(got, status, "{value} -> {text}");
            assert!(!text.is_empty());
        }
        let many: Vec<Value> = (0..1001)
            .map(|i| json!({"listened_at": 1_700_000_000 + i, "track_metadata": {"artist_name": "A", "track_name": "T"}}))
            .collect();
        assert_eq!(
            rejected(json!({"listen_type": "import", "payload": many})).0,
            413
        );
        let edge = |n: usize| {
            single(json!({"track_metadata": {"artist_name": "é".repeat(n), "track_name": "T"}}))
        };
        assert!(parse_submission(&body(edge(500)), NOW).is_ok());
        assert_eq!(rejected(edge(501)).0, 400);
        // `listened_at` exactly at both ends is accepted
        for at in [1_033_430_400, NOW + 86_400] {
            assert!(parse_submission(&body(single(json!({"listened_at": at}))), NOW).is_ok());
        }
    }

    #[test]
    fn messages_never_echo_content() {
        let secret = "ÇOK-GİZLİ-PARÇA";
        let (_, text) = rejected(single(json!({"track_metadata": {
            "artist_name": secret.repeat(100), "track_name": "T"}})));
        assert!(!text.contains("GİZLİ"), "{text}");
        let (_, text) = rejected(single(json!({"track_metadata": {
            "artist_name": "A", "track_name": "T", "release_name": 7, "x": secret}})));
        assert!(!text.contains("GİZLİ"), "{text}");
    }

    #[test]
    fn dedup_key_ignores_album_and_is_stable() {
        let a = dedup_key(1_700_000_000, "Artist", "Track").unwrap();
        assert_eq!(a, dedup_key(1_700_000_000, "Artist", "Track").unwrap());
        assert_ne!(a, dedup_key(1_700_000_001, "Artist", "Track").unwrap());
        assert_ne!(a, dedup_key(1_700_000_000, "Artist", "Track 2").unwrap());
        assert!(a.starts_with("scrobble:") && a.len() == "scrobble:".len() + 64);
    }

    #[test]
    fn duration_falls_back_and_accepts_floats() {
        let cases = [
            (json!({"duration_ms": 0, "duration": 210}), Some(210)),
            (json!({"duration_ms": 500, "duration": 180}), Some(180)),
            (json!({"duration_ms": 215_000, "duration": 180}), Some(215)),
            (json!({"duration": 185.7}), Some(185)),
            (json!({"duration_ms": 0, "duration": 0}), None),
        ];
        for (info, expected) in cases {
            let (_, listens) = parse_submission(
                &body(single(json!({"track_metadata": {
                    "artist_name": "Artist",
                    "track_name": "Track",
                    "additional_info": info,
                }}))),
                NOW,
            )
            .unwrap();
            assert_eq!(listens[0].duration, expected, "{info}");
        }
    }

    #[test]
    fn now_ttl_is_clamped() {
        assert_eq!(now_ttl(None), Duration::from_secs(300));
        assert_eq!(now_ttl(Some(1)), Duration::from_secs(30));
        assert_eq!(now_ttl(Some(200)), Duration::from_secs(200));
        assert_eq!(now_ttl(Some(99_999)), Duration::from_secs(1800));
    }
}
