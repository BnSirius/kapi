//! Self-hosted scrobble readers: Maloja (S.1) and Koito (S.2). The user names the server of
//! their own installation; kapi reads their listening history from it, like the ListenBrainz
//! collector does (config, cursor, backfill, paging and budgets follow `listenbrainz.rs`).
//!
//! Wire shapes (public project documentation/source; no live server is ever queried):
//!
//! * Maloja `GET <base>/apis/mlj_1/scrobbles?perpage=&page=&from=YYYY/MM/DD[&key=]` answers
//!   `{"status":"ok","list":[{"time":<unix s>,"track":{"artists":[..],"title":..,
//!   "album":{"albumtitle":..}|null,..},"duration":..,"origin":..}],"pagination":{..}}`,
//!   newest first, `page` 0-based. Its time filter has **day** resolution in the server's time
//!   zone, so the lower bound is widened by two days and exact filtering happens here.
//! * Koito `GET <base>/apis/web/v1/listens?limit=&page=&from=&to=` (`from`/`to` unix seconds,
//!   `page` 1-based, `limit` ≤ 500) answers `{"items":[{"time":<RFC 3339>,"track":{"title":..,
//!   "artists":[{"name":..}]}}],"has_next_page":bool,"current_page":n,..}`, newest first.
//!   `GET …/now-playing` answers `{"currently_playing":bool,"track":{..}}`. With the server's
//!   login gate on, the API key travels as `Authorization: Token <key>`.
//!
//! Only artist(s), title, album and time are stored. Both readers fail with a fixed reason
//! code on any shape they do not recognise and write nothing from such a response (Koito
//! documents its API as unstable). Reasons never carry remote or secret content.
use crate::backfill::{self, Rules};
use crate::common::{
    from_unix, initial_state, listen_event, load_state, save_state, save_state_in, stable_key,
    state_int, state_time, unix_seconds, Check, Invalid, Need,
};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::{
    exchange, is_blocked_target, py_int, BoxFuture, Headers, Method, Request, Transport,
};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::{Host, Url};

pub const MALOJA_SECRET: &str = "source:maloja:api_key";
pub const KOITO_SECRET: &str = "source:koito:api_key";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HISTORY_PAGES: usize = 4;
/// Rows per request. Both servers accept more; this keeps a response far below the budget.
const PAGE_SIZE: usize = 200;
/// Pages of one history window before the reader gives up (a server ignoring `page`).
const MAX_WINDOW_PAGES: i64 = 1000;
const ROUND_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_URL_CHARS: usize = 256;
/// Maloja filters by calendar day in its own time zone (up to UTC±14h).
const MALOJA_DAY_MARGIN: i64 = 2 * 86_400;
/// A reported listen longer than a day is a bad value, not a duration.
const MAX_LISTEN_SECONDS: i64 = 86_400;

type Track = (String, String, Option<String>);
/// `(track, listened_at, reported duration in seconds)`; only Maloja reports a duration.
type Listens = Vec<(Track, i64, Option<i64>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Maloja,
    Koito,
}

#[derive(Clone, Copy)]
enum Reason {
    Unavailable,
    RateLimited,
    InvalidResponse,
    HttpError,
    AuthRequired,
    NotFound,
    PageLimit,
    BackfillPending,
    SettingsRequired,
    InvalidKey,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Maloja => "maloja",
            Self::Koito => "koito",
        }
    }
    pub fn state_key(self) -> &'static str {
        match self {
            Self::Maloja => "source:maloja:state",
            Self::Koito => "source:koito:state",
        }
    }
    pub fn secret_name(self) -> &'static str {
        match self {
            Self::Maloja => MALOJA_SECRET,
            Self::Koito => KOITO_SECRET,
        }
    }
    fn reason(self, reason: Reason) -> &'static str {
        use Reason::*;
        match (self, reason) {
            (Self::Maloja, Unavailable) => "maloja_unavailable",
            (Self::Maloja, RateLimited) => "maloja_rate_limited",
            (Self::Maloja, InvalidResponse) => "maloja_invalid_response",
            (Self::Maloja, HttpError) => "maloja_http_error",
            (Self::Maloja, AuthRequired) => "maloja_auth_required",
            (Self::Maloja, NotFound) => "maloja_not_found",
            (Self::Maloja, PageLimit) => "maloja_page_limit",
            (Self::Maloja, BackfillPending) => "maloja_backfill_pending",
            (Self::Maloja, SettingsRequired) => "maloja_settings_required",
            (Self::Maloja, InvalidKey) => "maloja_invalid_key",
            (Self::Koito, Unavailable) => "koito_unavailable",
            (Self::Koito, RateLimited) => "koito_rate_limited",
            (Self::Koito, InvalidResponse) => "koito_invalid_response",
            (Self::Koito, HttpError) => "koito_http_error",
            (Self::Koito, AuthRequired) => "koito_auth_required",
            (Self::Koito, NotFound) => "koito_not_found",
            (Self::Koito, PageLimit) => "koito_page_limit",
            (Self::Koito, BackfillPending) => "koito_backfill_pending",
            (Self::Koito, SettingsRequired) => "koito_settings_required",
            (Self::Koito, InvalidKey) => "koito_invalid_key",
        }
    }
    fn error(self, reason: Reason) -> SourceError {
        SourceError::new(self.reason(reason))
    }
}

pub struct SelfHosted {
    kind: Kind,
    generation: AtomicU64,
    now: Mutex<Option<(Track, Utc)>>,
    poll_lock: tokio::sync::Mutex<()>,
    http_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
}

impl SelfHosted {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            generation: AtomicU64::new(0),
            now: Mutex::new(None),
            poll_lock: tokio::sync::Mutex::new(()),
            http_lock: tokio::sync::Mutex::new(()),
            retry_at: Mutex::new(None),
        }
    }
    pub fn maloja() -> Self {
        Self::new(Kind::Maloja)
    }
    pub fn koito() -> Self {
        Self::new(Kind::Koito)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- settings validators ---------------------------------------------------------------

/// `base_url` of a self-hosted server: `http`/`https`, a host (name or IP), an optional port
/// and an optional path prefix (reverse proxy); no credentials, query or fragment. Loopback
/// and private addresses are allowed (the server normally lives on the user's network);
/// unspecified, multicast, broadcast and link-local addresses (cloud metadata) never are.
/// The value is stored without a trailing slash.
pub fn base_url(value: &str) -> RunnerResult<String> {
    let bad = || err("Geçersiz sunucu adresi");
    let text = value.trim();
    if text.is_empty()
        || text.chars().count() > MAX_URL_CHARS
        || !text.is_ascii()
        || text.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'\\')
    {
        return Err(bad());
    }
    // The URL parser also accepts `https:/x`, `https:x` and `https:///x`; only the plain
    // `scheme://host` form is a server address.
    let lower = text.to_ascii_lowercase();
    let after = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(bad)?;
    if after.is_empty() || after.starts_with(['/', ':']) {
        return Err(bad());
    }
    let url = Url::parse(text).map_err(|_| bad())?;
    if !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(bad());
    }
    let host = match url.host().ok_or_else(bad)? {
        Host::Domain(domain) if !domain.is_empty() => domain.to_owned(),
        Host::Domain(_) => return Err(bad()),
        Host::Ipv4(ip) if is_blocked_target(ip.into()) => return Err(bad()),
        Host::Ipv6(ip) if is_blocked_target(ip.into()) => return Err(bad()),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => format!("[{ip}]"),
    };
    let path = url.path().trim_end_matches('/');
    if path
        .split('/')
        .skip(1)
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'~' | b'-'))
    {
        return Err(bad());
    }
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{}://{host}{port}{path}", url.scheme()))
}

/// Optional API key: printable ASCII without spaces, ≤ 512 characters. The empty string
/// clears a stored key.
fn api_key(value: &str) -> RunnerResult<String> {
    let key = py_strip(value);
    if py_len(key) > 512 || key.chars().any(|c| !('!'..='~').contains(&c)) {
        return Err(err("Geçersiz API anahtarı"));
    }
    Ok(key.to_owned())
}

// ---- wire parsing ----------------------------------------------------------------------

fn text(value: Option<&Value>, optional: bool) -> Check<String> {
    let s = value.and_then(Value::as_str).need()?;
    if py_len(s) > 500 || (!optional && py_strip(s).is_empty()) {
        return Err(Invalid);
    }
    if s.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}

/// Artist names of one track joined into the single artist text kapi stores.
fn join_artists(names: Vec<String>) -> Check<String> {
    if names.is_empty() {
        return Err(Invalid);
    }
    let joined = names.join(", ");
    if py_len(&joined) > 500 {
        return Err(Invalid);
    }
    Ok(joined)
}

fn unix_time(value: Option<&Value>) -> Check<i64> {
    let at = value
        .filter(|v| v.is_i64() || v.is_u64())
        .and_then(as_int)
        .need()?;
    if !(0..=253_402_300_799).contains(&at) {
        return Err(Invalid);
    }
    Ok(at)
}

/// History rows must be newest first, as both servers sort them.
fn check_order(rows: &Listens) -> Check<()> {
    if rows.windows(2).any(|pair| pair[1].1 > pair[0].1) {
        return Err(Invalid);
    }
    Ok(())
}

/// Maloja `scrobbles` page.
fn parse_maloja(data: &Value, limit: usize) -> Check<Listens> {
    let root = data.as_object().need()?;
    if root.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(Invalid);
    }
    let list = root.get("list").need()?.as_array().need()?;
    if list.len() > limit {
        return Err(Invalid);
    }
    let mut rows = Vec::new();
    for entry in list {
        let entry = entry.as_object().need()?;
        let at = unix_time(entry.get("time"))?;
        let track = entry.get("track").need()?.as_object().need()?;
        let names = track
            .get("artists")
            .need()?
            .as_array()
            .need()?
            .iter()
            .map(|a| text(Some(a), false))
            .collect::<Check<Vec<_>>>()?;
        let title = text(track.get("title"), false)?;
        let album = match track.get("album") {
            None | Some(Value::Null) => None,
            Some(Value::Object(album)) => match album.get("albumtitle") {
                None | Some(Value::Null) => None,
                Some(v) => Some(text(Some(v), true)?).filter(|a| !a.is_empty()),
            },
            Some(_) => return Err(Invalid),
        };
        // `duration`: how long the listen lasted, when the client told Maloja (else null).
        let duration = entry
            .get("duration")
            .and_then(Value::as_i64)
            .filter(|d| (1..=MAX_LISTEN_SECONDS).contains(d));
        rows.push(((join_artists(names)?, title, album), at, duration));
    }
    check_order(&rows)?;
    Ok(rows)
}

/// `{"title":..,"artists":[{"name":..}]}` of Koito.
fn koito_track(value: Option<&Value>) -> Check<Track> {
    let track = value.need()?.as_object().need()?;
    let names = track
        .get("artists")
        .need()?
        .as_array()
        .need()?
        .iter()
        .map(|a| text(a.as_object().need()?.get("name"), false))
        .collect::<Check<Vec<_>>>()?;
    Ok((join_artists(names)?, text(track.get("title"), false)?, None))
}

/// Koito `listens` page and its `has_next_page`.
fn parse_koito(data: &Value, page: i64, limit: usize) -> Check<(Listens, bool)> {
    let root = data.as_object().need()?;
    let more = root.get("has_next_page").need()?.as_bool().need()?;
    let current = root
        .get("current_page")
        .filter(|v| v.is_i64() || v.is_u64())
        .and_then(as_int)
        .need()?;
    if current != page {
        return Err(Invalid);
    }
    // Go serializes an empty slice as `null`.
    let items: &[Value] = match root.get("items").need()? {
        Value::Null => &[],
        Value::Array(items) => items,
        _ => return Err(Invalid),
    };
    if items.len() > limit {
        return Err(Invalid);
    }
    let mut rows = Vec::new();
    for item in items {
        let item = item.as_object().need()?;
        let when = item.get("time").and_then(Value::as_str).need()?;
        let at = unix_seconds(Utc::parse(when).map_err(|_| Invalid)?);
        if !(0..=253_402_300_799).contains(&at) {
            return Err(Invalid);
        }
        rows.push((koito_track(item.get("track"))?, at, None));
    }
    check_order(&rows)?;
    Ok((rows, more))
}

/// Koito `now-playing`: `None` when nothing is playing.
fn parse_koito_now(data: &Value) -> Check<Option<Track>> {
    let root = data.as_object().need()?;
    if root.get("currently_playing").need()?.as_bool().need()? {
        Ok(Some(koito_track(root.get("track"))?))
    } else {
        Ok(None)
    }
}

/// `Retry-After` seconds clamped to 1..=3600 (60 when absent or not a number).
fn retry_seconds(headers: &Headers) -> i64 {
    headers
        .get("retry-after")
        .as_deref()
        .and_then(py_int)
        .map_or(60, |n| n.clamp(1, 3600) as i64)
}

/// `YYYY/MM/DD` (Maloja time filter) of the UTC day `seconds` falls on.
fn maloja_day(seconds: i64) -> String {
    let at = from_unix(seconds.max(0)).unwrap_or(Utc::MIN);
    let (y, m, d, ..) = at.civil();
    format!("{y:04}/{m:02}/{d:02}")
}

// ---- request ---------------------------------------------------------------------------

struct Env<'a> {
    settings: &'a Settings,
    key: Option<String>,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
}

struct Guard {
    generation: u64,
    epoch: i64,
}

fn pause_epoch(db: &Database) -> kapi_store::Result<i64> {
    db.read(|c| {
        Ok(c.one(
            "SELECT COALESCE(MAX(id), 0) FROM pause_intervals",
            [],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0))
    })
}

/// One history request: `page` is 1-based; `from`/`to` are unix seconds.
struct Window {
    /// A window narrowed after a page-limit split: Maloja then needs its upper day bound too
    /// (an unsplit window is read from `from` to now and cut locally).
    split: bool,
    page: i64,
    from: Option<i64>,
    to: Option<i64>,
    limit: usize,
}

impl SelfHosted {
    fn ready(&self, ctx: &SourceContext, guard: &Guard) -> PollResult {
        if guard.generation != self.generation.load(Ordering::SeqCst)
            || !ctx.is_active()
            || !ctx.settings.enabled()
            || ctx.ingest.is_paused()?
            || pause_epoch(&ctx.db)? != guard.epoch
        {
            return Err(PollError::Suspended);
        }
        Ok(())
    }

    fn url(&self, env: &Env<'_>, path: &str, params: &[(&str, String)]) -> PollResult<Url> {
        let mut url = Url::parse(&format!("{}{path}", env.settings.str("base_url")))
            .map_err(|_| PollError::Other("url".into()))?;
        if !params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(params.iter().map(|(k, v)| (*k, v.as_str())));
        }
        Ok(url)
    }

    fn get(&self, env: &Env<'_>, path: &str, params: &[(&str, String)]) -> PollResult<Request> {
        let agent = format!("kapi/{}", crate::VERSION);
        let url = self.url(env, path, params)?;
        Ok(match (self.kind, env.key.as_deref()) {
            (Kind::Koito, Some(key)) => {
                let token = format!("Token {key}");
                Request::new(
                    Method::Get,
                    url,
                    &[("user-agent", &agent), ("authorization", &token)],
                )
            }
            _ => Request::new(Method::Get, url, &[("user-agent", &agent)]),
        })
    }

    fn history_request(&self, env: &Env<'_>, w: &Window) -> PollResult<Request> {
        match self.kind {
            Kind::Maloja => {
                let mut params = vec![
                    ("perpage", w.limit.to_string()),
                    ("page", (w.page - 1).to_string()),
                ];
                if let Some(from) = w.from {
                    params.push(("from", maloja_day(from - MALOJA_DAY_MARGIN)));
                }
                if let (true, Some(to)) = (w.split, w.to) {
                    // Day resolution in the server's zone: widened like `from`, cut locally.
                    params.push(("to", maloja_day(to + MALOJA_DAY_MARGIN)));
                }
                // Maloja reads the key from the query string (it has no header form); it
                // only ever travels to the user's own server and is never logged here.
                if let Some(key) = &env.key {
                    params.push(("key", key.clone()));
                }
                self.get(env, "/apis/mlj_1/scrobbles", &params)
            }
            Kind::Koito => {
                let mut params = vec![("limit", w.limit.to_string()), ("page", w.page.to_string())];
                if let Some(from) = w.from {
                    params.push(("from", from.max(1).to_string()));
                }
                if let Some(to) = w.to {
                    params.push(("to", to.to_string()));
                }
                self.get(env, "/apis/web/v1/listens", &params)
            }
        }
    }

    /// Send one request and return its JSON body; status handling is a fixed reason table.
    async fn send(
        &self,
        env: &Env<'_>,
        guarded: Option<(&SourceContext, &Guard)>,
        request: Request,
    ) -> PollResult<Value> {
        let kind = self.kind;
        let _http = self.http_lock.lock().await;
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        if lock(&self.retry_at).is_some_and(|at| (env.clock)() < at) {
            return Err(SourceError::degraded(kind.reason(Reason::RateLimited)).into());
        }
        (env.sleep)(1).await;
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        let mut retry: Option<i64> = None;
        let invalid = (kind.reason(Reason::InvalidResponse), false, false);
        let outcome: Result<Value, (&'static str, bool, bool)> =
            match exchange(env.transport.as_ref(), request, MAX_RESPONSE_BYTES, |s| {
                s == 200
            })
            .await
            {
                Err(_) => Err((kind.reason(Reason::Unavailable), true, false)),
                Ok(ex) => match ex.status {
                    200 => match ex.body {
                        Some(Ok(raw)) => parse_unique(&raw).map_err(|_| invalid),
                        _ => Err(invalid),
                    },
                    401 | 403 => Err((kind.reason(Reason::AuthRequired), false, false)),
                    404 => Err((kind.reason(Reason::NotFound), false, false)),
                    429 => {
                        retry = Some(retry_seconds(&ex.headers));
                        Err((kind.reason(Reason::RateLimited), false, true))
                    }
                    s if s >= 500 => Err((kind.reason(Reason::Unavailable), true, false)),
                    _ => Err((kind.reason(Reason::HttpError), false, false)),
                },
            };
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        if let Some(seconds) = retry {
            *lock(&self.retry_at) = (env.clock)().checked_add_seconds(seconds);
        }
        outcome.map_err(|(reason, unreachable, degraded)| {
            SourceError::with(reason, unreachable, degraded).into()
        })
    }

    /// One page of history, newest first, and whether more may follow.
    async fn history(
        &self,
        env: &Env<'_>,
        guarded: Option<(&SourceContext, &Guard)>,
        window: &Window,
    ) -> PollResult<(Listens, bool)> {
        let request = self.history_request(env, window)?;
        let data = self.send(env, guarded, request).await?;
        let parsed = match self.kind {
            Kind::Maloja => parse_maloja(&data, window.limit)
                .map(|rows| (rows.len() == window.limit, rows))
                .map(|(more, rows)| (rows, more)),
            Kind::Koito => parse_koito(&data, window.page, window.limit),
        };
        parsed.map_err(|Invalid| self.kind.error(Reason::InvalidResponse).into())
    }

    fn set_now(&self, ctx: &SourceContext, track: Option<Track>) -> PollResult {
        let Some(track) = track else {
            self.clear_now(&ctx.ingest);
            return Ok(());
        };
        let since = {
            let mut now = lock(&self.now);
            match now.as_ref() {
                Some((current, since)) if *current == track => *since,
                _ => {
                    let since = ctx.now();
                    *now = Some((track.clone(), since));
                    since
                }
            }
        };
        let (artist, title, album) = track;
        ctx.ingest.set_now(
            "listening",
            self.kind.name(),
            Some(&json!({"artist": artist, "title": title, "album": album, "since": since.json()})),
        )?;
        Ok(())
    }

    fn events(
        &self,
        ctx: &SourceContext,
        tracks: &Listens,
        since: Utc,
        from: i64,
        to: i64,
    ) -> PollResult<Vec<Event>> {
        let identity = kapi_store::device::device_id(&ctx.db)?;
        let name = self.kind.name();
        let mut events = Vec::new();
        for ((artist, title, album), at, duration) in tracks {
            let moment = from_unix(*at)?;
            if moment < since || !(from <= *at && *at <= to) {
                continue;
            }
            // The server address is not part of the key: the same history read through a
            // different address (LAN/public) must not be stored twice.
            let key = stable_key(&json!([name, at, artist, title, album]))?;
            events.push(listen_event(
                name,
                &identity,
                &format!("{name}:{key}"),
                title,
                artist,
                album.as_deref(),
                moment,
                *duration,
            )?);
        }
        Ok(events)
    }
}

// ---- source ----------------------------------------------------------------------------

#[derive(Clone)]
struct Pending {
    from: i64,
    to: i64,
    page: i64,
    /// Set once a window was split below the page limit: the `to` of the whole round, which
    /// becomes the watermark when the last slice is done.
    end: Option<i64>,
}

fn save(
    kind: Kind,
    ctx: &SourceContext,
    since: Utc,
    watermark: i64,
    pending: Option<&Pending>,
) -> PollResult {
    let mut state = json!({"collect_since": since.timestamp(), "watermark": watermark});
    if let Some(p) = pending {
        state["pending"] = json!({"from": p.from, "to": p.to, "page": p.page});
        if let Some(end) = p.end {
            state["pending"]["end"] = end.into();
        }
    }
    save_state(&ctx.db, kind.state_key(), &state)?;
    Ok(())
}

impl Source for SelfHosted {
    fn name(&self) -> &'static str {
        self.kind.name()
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["base_url", "api_key"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        self.kind.reason(Reason::Unavailable)
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "base_url",
                "api_key",
                "poll_seconds",
                backfill::MODE_KEY,
                backfill::DAYS_KEY,
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let raw = f.string("base_url", "", usize::MAX)?;
        let url = if py_strip(&raw).is_empty() {
            String::new()
        } else {
            base_url(&raw)?
        };
        let key = f.secret("api_key")?.map(|k| api_key(&k)).transpose()?;
        let poll = f.integer("poll_seconds", 30, 15, 300)?;
        let (mode, days) = backfill::validate(&f, Rules::MUSIC)?;
        if enabled && url.is_empty() {
            return Err(err("Sunucu adresi gerekli"));
        }
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("base_url", url.into()),
            ("poll_seconds", poll.into()),
        ] {
            settings.values.insert(k.into(), v);
        }
        backfill::insert(&mut settings, mode, days);
        if let Some(key) = key {
            settings.secrets.insert("api_key".into(), key);
        }
        Ok(settings)
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert(
            "api_key_set".into(),
            db.has_secret(self.kind.secret_name())?.into(),
        );
        Ok(Value::Object(values))
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        // The stored key belongs to the stored server: a different address never inherits it
        // (it would be sent to the new host); a key supplied in the same request is kept.
        if old.str("base_url") != new.str("base_url") && !new.secrets.contains_key("api_key") {
            c.delete_secret(self.kind.secret_name())?;
        }
        if let Some(key) = new.secrets.remove("api_key") {
            if key.is_empty() {
                c.delete_secret(self.kind.secret_name())?;
            } else {
                c.set_secret(self.kind.secret_name(), &key)?;
            }
        }
        let request = backfill::requested(new);
        if new.enabled()
            && (!old.enabled()
                || old.str("base_url") != new.str("base_url")
                || request != backfill::Request::None)
        {
            let start = backfill::start(c, self.kind.name(), request, now)?.unwrap_or(now);
            save_state_in(c, self.kind.state_key(), &initial_state(start))?;
            backfill::reset(new);
        }
        *lock(&self.retry_at) = None;
        Ok(ConfigureEffects::default())
    }

    fn clear_now(&self, ingest: &Ingest) {
        *lock(&self.now) = None;
        let _ = ingest.clear_now_if_source("listening", self.kind.name());
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn purge(&self, db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data(self.kind.name())?;
        db.execute(
            "DELETE FROM settings WHERE key = ?",
            [self.kind.state_key()],
        )?;
        self.clear_now(ingest);
        Ok(count)
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let kind = self.kind;
            let _poll = self.poll_lock.lock().await;
            let guard = Guard {
                generation: self.generation.load(Ordering::SeqCst),
                epoch: pause_epoch(&ctx.db)?,
            };
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.clear_now(&ctx.ingest);
                return Ok(());
            }
            self.ready(ctx, &guard)?;
            let now = ctx.now();
            let state = match load_state(&ctx.db, kind.state_key())? {
                Some(Value::Object(map)) => map,
                Some(_) => return Err(PollError::Other("state".into())),
                None => initial_state(now).as_object().cloned().unwrap_or_default(),
            };
            let since = state_time(&state, "collect_since")?;
            let mut watermark = state_int(&state, "watermark")?;
            let mut pending = match state.get("pending") {
                None => None,
                Some(p) => {
                    let p = p
                        .as_object()
                        .ok_or_else(|| PollError::Other("pending".into()))?;
                    Some(Pending {
                        from: state_int(p, "from")?,
                        to: state_int(p, "to")?,
                        page: state_int(p, "page")?,
                        end: match p.get("end") {
                            None => None,
                            Some(_) => Some(state_int(p, "end")?),
                        },
                    })
                }
            };
            if pending.as_ref().is_some_and(|p| p.page < 1) {
                return Err(PollError::Other("pending".into()));
            }
            let key = ctx.db.secret(kind.secret_name())?.map(|s| s.to_string());
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                settings: &ctx.settings,
                key,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock,
            };
            let round = async {
                // Maloja has no "now playing"; Koito does.
                let live = if kind == Kind::Koito {
                    let request = self.get(&env, "/apis/web/v1/now-playing", &[])?;
                    let data = self.send(&env, Some((ctx, &guard)), request).await?;
                    Some(parse_koito_now(&data).map_err(|Invalid| {
                        SourceError::new(kind.reason(Reason::InvalidResponse))
                    })?)
                } else {
                    None
                };
                // Readiness check and the writes it protects are one critical section:
                // purge/settings/stop cannot slip in between.
                ctx.db.exclusive(|| -> PollResult {
                    self.ready(ctx, &guard)?;
                    self.set_now(ctx, live.flatten())?;
                    if pending.is_none() {
                        let created = Pending {
                            from: unix_seconds(since).max(watermark - 300),
                            to: unix_seconds(now),
                            page: 1,
                            end: None,
                        };
                        save(kind, ctx, since, watermark, Some(&created))?;
                        pending = Some(created);
                    }
                    Ok(())
                })?;
                for _ in 0..MAX_HISTORY_PAGES {
                    let Some(current) = pending.clone() else {
                        break;
                    };
                    let window = Window {
                        split: current.end.is_some(),
                        page: current.page,
                        from: Some(current.from),
                        to: Some(current.to),
                        limit: PAGE_SIZE,
                    };
                    let (tracks, more) = self.history(&env, Some((ctx, &guard)), &window).await?;
                    let done = ctx.db.exclusive(|| -> PollResult<bool> {
                        self.ready(ctx, &guard)?;
                        // Ingest owns its transaction. A crash before saving the cursor
                        // repeats this page; its stable keys deduplicate it.
                        ctx.ingest.submit_events(&self.events(
                            ctx,
                            &tracks,
                            since,
                            current.from,
                            current.to,
                        )?)?;
                        let last = tracks.last().map(|row| row.1);
                        if !more || tracks.is_empty() || last.is_some_and(|at| at < current.from) {
                            watermark = current.end.unwrap_or(current.to);
                            pending = None;
                        } else if current.page >= MAX_WINDOW_PAGES {
                            // Newest first: continue below the oldest second read (that second
                            // is read again, dedup absorbs it). One second holding a whole
                            // window of listens cannot be split any further.
                            let oldest = last.unwrap_or(current.to);
                            if oldest >= current.to {
                                return Err(kind.error(Reason::PageLimit).into());
                            }
                            pending = Some(Pending {
                                to: oldest,
                                page: 1,
                                end: Some(current.end.unwrap_or(current.to)),
                                ..current
                            });
                        } else {
                            pending = Some(Pending {
                                page: current.page + 1,
                                ..current
                            });
                        }
                        save(kind, ctx, since, watermark, pending.as_ref())?;
                        Ok(pending.is_none())
                    })?;
                    if done {
                        break;
                    }
                }
                ctx.db.exclusive(|| -> PollResult {
                    self.ready(ctx, &guard)?;
                    let catching_up = pending.is_some();
                    let status = SourceStatus::new(
                        kind.name(),
                        true,
                        if catching_up {
                            State::Degraded
                        } else {
                            State::Ok
                        },
                    )
                    .last_sync(now);
                    ctx.publish(if catching_up {
                        status.reason(kind.reason(Reason::BackfillPending))
                    } else {
                        status
                    });
                    Ok(())
                })?;
                Ok(())
            };
            match tokio::time::timeout(ROUND_TIMEOUT, round).await {
                Ok(result) => result,
                Err(_) => Err(SourceError::unreachable(kind.reason(Reason::Unavailable)).into()),
            }
        })
    }

    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let kind = self.kind;
            let failed = |reason: &str| json!({"ok": false, "reason": reason, "has_history": false, "latest_at": null});
            if ctx.settings.str("base_url").is_empty() {
                return Ok(failed(kind.reason(Reason::SettingsRequired)));
            }
            // A candidate key (even an empty one) replaces the stored key for this test. The
            // stored key is only used for the stored address, never for a candidate one.
            let stored_url = ctx
                .db
                .read(|c| c.setting_json(&format!("source:{}", kind.name())))?
                .and_then(|v| v.get("base_url").and_then(Value::as_str).map(str::to_owned));
            let key = match ctx.settings.secrets.get("api_key") {
                Some(candidate) => Some(candidate.clone()),
                None if stored_url.as_deref() == Some(ctx.settings.str("base_url")) => {
                    ctx.db.secret(kind.secret_name())?.map(|s| s.to_string())
                }
                None => None,
            }
            .filter(|k| !k.is_empty());
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                settings: &ctx.settings,
                key,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock,
            };
            let result = async {
                if kind == Kind::Maloja && env.key.is_some() {
                    // Maloja's key check endpoint: a wrong key is a 403.
                    let params: Vec<(&str, String)> =
                        env.key.iter().map(|k| ("key", k.clone())).collect();
                    let request = self.get(&env, "/apis/mlj_1/test", &params)?;
                    match self.send(&env, None, request).await {
                        Ok(_) => {}
                        Err(PollError::Source(e))
                            if e.reason == kind.reason(Reason::AuthRequired) =>
                        {
                            return Err(kind.error(Reason::InvalidKey).into());
                        }
                        Err(other) => return Err(other),
                    }
                }
                let window = Window {
                    split: false,
                    page: 1,
                    from: (kind == Kind::Koito).then_some(1),
                    to: None,
                    limit: 1,
                };
                let (tracks, _) = self.history(&env, None, &window).await?;
                let first = tracks.first().map(|row| row.1);
                let latest = first.map(from_unix).transpose()?.map(Utc::timestamp);
                Ok::<_, PollError>(json!({
                    "ok": true, "reason": null, "has_history": first.is_some(), "latest_at": latest,
                }))
            };
            match result.await {
                Ok(value) => Ok(value),
                Err(PollError::Source(e)) => Ok(failed(&e.reason)),
                Err(PollError::Suspended) => Err(RunnerError::value("Kaynak durduruldu")),
                Err(PollError::Other(m)) => Err(RunnerError::value(&m)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_rules() {
        for (input, want) in [
            ("https://maloja.example.org", "https://maloja.example.org"),
            (
                "  http://192.168.1.20:42010/  ",
                "http://192.168.1.20:42010",
            ),
            ("http://localhost:4110", "http://localhost:4110"),
            ("http://127.0.0.1:4110/", "http://127.0.0.1:4110"),
            ("http://[::1]:4110", "http://[::1]:4110"),
            ("HTTP://NAS.lan/koito/", "http://nas.lan/koito"),
            (
                "https://example.org:443/a/b-c_d.e",
                "https://example.org/a/b-c_d.e",
            ),
            ("http://100.64.0.7:4110", "http://100.64.0.7:4110"),
            // dot segments are resolved by the URL parser, never kept
            ("https://example.org/a/../x", "https://example.org/x"),
            ("https://example.org/%2e%2e/x", "https://example.org/x"),
        ] {
            assert_eq!(base_url(input).unwrap(), want, "{input}");
        }
        for bad in [
            "",
            "   ",
            "maloja.example.org",
            "ftp://example.org",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://user@example.org",
            "http://user:pass@example.org",
            "https://example.org?x=1",
            "https://example.org?",
            "https://example.org#f",
            "https://example.org/#",
            "https://example.org:0",
            "https://example.org:99999",
            "https://example.org/a//b",
            "https://example.org/a b",
            "https://example.org/a\\b",
            "https://example.org/ü",
            "http://0.0.0.0:4110",
            "http://169.254.169.254/latest",
            "http://[fe80::1]",
            "http://[::ffff:169.254.169.254]",
            "http://[::]:80",
            "http://224.0.0.1",
            "http://255.255.255.255",
            "http://2852039166",
            "http://0xa9fea9fe",
            "https://",
            "https:///x",
        ] {
            assert!(base_url(bad).is_err(), "{bad}");
        }
        assert!(base_url(&format!("https://{}.example.org", "a".repeat(260))).is_err());
    }

    #[test]
    fn api_key_rules() {
        assert_eq!(api_key("  abc-123_XYZ ").unwrap(), "abc-123_XYZ");
        assert_eq!(api_key("").unwrap(), "");
        for bad in ["a b", "ü", "a\nb", &"x".repeat(513)] {
            assert!(api_key(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_reported_duration_makes_a_known_span_and_none_stays_an_instant() {
        let at = from_unix(1_700_000_200).unwrap();
        let span = listen_event("maloja", "d", "maloja:k", "T", "A", None, at, Some(180)).unwrap();
        assert_eq!((span.duration_s, span.kind.as_str()), (Some(180), "span"));
        let instant = listen_event("maloja", "d", "maloja:k", "T", "A", None, at, None).unwrap();
        assert_eq!(
            (instant.duration_s, instant.kind.as_str()),
            (None, "instant")
        );
        // a zero duration is not a duration
        let zero = listen_event("maloja", "d", "maloja:k", "T", "A", None, at, Some(0)).unwrap();
        assert_eq!(zero.duration_s, None);
        // Maloja rows: only a positive whole number of seconds is kept
        let page = json!({"status": "ok", "list": [
            {"time": 1700000300, "track": {"artists": ["A"], "title": "T"}, "duration": 0},
            {"time": 1700000200, "track": {"artists": ["A"], "title": "T"}, "duration": "x"},
            {"time": 1700000100, "track": {"artists": ["A"], "title": "T"}, "duration": 99999999},
        ]});
        let rows = parse_maloja(&page, 200).unwrap();
        assert!(rows.iter().all(|row| row.2.is_none()));
    }

    #[test]
    fn maloja_pages() {
        let page = json!({"status": "ok", "list": [
            {"time": 1700000200, "track": {"artists": ["A", "B"], "title": "T2",
              "album": {"albumtitle": "Alb", "artists": ["A"]}, "length": 200},
             "duration": 180, "origin": "client:x"},
            {"time": 1700000100, "track": {"artists": ["A"], "title": "T1", "album": null, "length": null},
             "duration": null, "origin": "default"},
            {"time": 1700000100, "track": {"artists": ["C"], "title": "T0"}},
        ], "pagination": {"page": 0, "perpage": 3, "next_page": null, "prev_page": null}});
        let rows = parse_maloja(&page, 200).unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    ("A, B".into(), "T2".into(), Some("Alb".into())),
                    1_700_000_200,
                    Some(180)
                ),
                (("A".into(), "T1".into(), None), 1_700_000_100, None),
                (("C".into(), "T0".into(), None), 1_700_000_100, None),
            ]
        );
        assert!(parse_maloja(&json!({"status": "ok", "list": []}), 200)
            .unwrap()
            .is_empty());
        // wrong shapes: nothing is accepted
        for bad in [
            json!([]),
            json!({"list": []}),
            json!({"status": "error", "list": []}),
            json!({"status": "ok"}),
            json!({"status": "ok", "list": {}}),
            json!({"status": "ok", "list": [{"time": "1", "track": {"artists": ["A"], "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": 1.5, "track": {"artists": ["A"], "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": -1, "track": {"artists": ["A"], "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": [], "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": "A", "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": ["A"], "title": ""}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": ["A"]}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": ["A"], "title": "T", "album": "x"}}]}),
            json!({"status": "ok", "list": [{"time": 1, "track": {"artists": ["A\u{0}"], "title": "T"}}]}),
            json!({"status": "ok", "list": [{"time": 1}]}),
            // ascending order is not what the server sends
            json!({"status": "ok", "list": [
                {"time": 1, "track": {"artists": ["A"], "title": "T"}},
                {"time": 2, "track": {"artists": ["A"], "title": "T"}}]}),
        ] {
            assert!(parse_maloja(&bad, 200).is_err(), "{bad}");
        }
        // more rows than asked for
        assert!(parse_maloja(&page, 2).is_err());
    }

    #[test]
    fn koito_pages() {
        let page = json!({"items": [
            {"time": "2023-11-14T22:16:40Z", "track": {"id": 3, "title": "T2", "image": {},
              "artists": [{"id": 1, "name": "A"}, {"id": 2, "name": "B"}]}},
            {"time": "2023-11-14T22:15:00.123456789+00:00", "track": {"id": 4, "title": "T1",
              "artists": [{"id": 1, "name": "A"}]}},
        ], "total_record_count": 2, "items_per_page": 200, "has_next_page": true, "current_page": 1});
        let (rows, more) = parse_koito(&page, 1, 200).unwrap();
        assert!(more);
        assert_eq!(
            rows,
            vec![
                (("A, B".into(), "T2".into(), None), 1_700_000_200, None),
                (("A".into(), "T1".into(), None), 1_700_000_100, None),
            ]
        );
        let empty = json!({"items": null, "has_next_page": false, "current_page": 1});
        assert_eq!(parse_koito(&empty, 1, 200).unwrap(), (vec![], false));
        for bad in [
            json!({"items": [], "current_page": 1}),
            json!({"items": [], "has_next_page": "no", "current_page": 1}),
            json!({"items": [], "has_next_page": false}),
            json!({"items": [], "has_next_page": false, "current_page": 2}),
            json!({"has_next_page": false, "current_page": 1}),
            json!({"items": {}, "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": 1700000200, "track": {"title": "T", "artists": [{"name": "A"}]}}],
                   "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": "yesterday", "track": {"title": "T", "artists": [{"name": "A"}]}}],
                   "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": "2023-11-14T22:16:40", "track": {"title": "T", "artists": [{"name": "A"}]}}],
                   "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": "2023-11-14T22:16:40Z", "track": {"title": "T", "artists": ["A"]}}],
                   "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": "2023-11-14T22:16:40Z", "track": {"title": "T", "artists": []}}],
                   "has_next_page": false, "current_page": 1}),
            json!({"items": [{"time": "2023-11-14T22:16:40Z", "track": null}],
                   "has_next_page": false, "current_page": 1}),
        ] {
            assert!(parse_koito(&bad, 1, 200).is_err(), "{bad}");
        }
        assert!(parse_koito(&page, 1, 1).is_err());
    }

    #[test]
    fn koito_now_playing() {
        let playing = json!({"currently_playing": true, "track": {"id": 1, "title": "T",
            "artists": [{"id": 1, "name": "A"}], "album_id": 5, "listen_count": 9}});
        assert_eq!(
            parse_koito_now(&playing).unwrap(),
            Some(("A".into(), "T".into(), None))
        );
        let idle =
            json!({"currently_playing": false, "track": {"id": 0, "title": "", "artists": null}});
        assert_eq!(parse_koito_now(&idle).unwrap(), None);
        for bad in [
            json!({}),
            json!({"currently_playing": "yes"}),
            json!({"currently_playing": true}),
            json!({"currently_playing": true, "track": {"title": "T", "artists": []}}),
            json!([]),
        ] {
            assert!(parse_koito_now(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn day_and_retry_helpers() {
        assert_eq!(maloja_day(1_700_000_200), "2023/11/14");
        assert_eq!(maloja_day(-5), "1970/01/01");
        let h = |v: &str| Headers::from_pairs([("Retry-After", v)]);
        assert_eq!(retry_seconds(&h("5")), 5);
        assert_eq!(retry_seconds(&h("0")), 1);
        assert_eq!(retry_seconds(&h("999999")), 3600);
        assert_eq!(retry_seconds(&h("soon")), 60);
        assert_eq!(retry_seconds(&Headers::new()), 60);
    }
}
