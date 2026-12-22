//! 7.0.2 discovery: TMDB recommendations, similar titles, show details (seasons, next
//! episode) and movie details (release date, 7.2) for the `/v1/discover/*` routes (`docs/KESIF-API.md`).
//!
//! Only content identifiers (a TMDB id) ever leave the process; the application's TMDB read
//! access token is handed in per call by the API (read under its lock) and goes to
//! `api.themoviedb.org` only, as a bearer header. Nothing here stores, logs or returns it:
//! every error is a content-free enum.
//!
//! Budgets (all process-wide, in RAM): a sliding per-minute and per-hour limit on upstream
//! requests (an upstream 429/503 opens a 60 s - 1 h cooldown with no further requests), a
//! concurrency gate that never queues, a per-request timeout, a response size limit, and a
//! bounded, expiring cache of the *normalized* answers (never raw upstream bodies, never on
//! disk). Cache hits cost no upstream request and no budget.
//!
//! Answers are small on purpose: id, title, year, up to three genre names, an excerpt of the
//! overview and the TMDB `poster_path` as a *reference* (`/<alnum>.jpg|png`), never a CDN URL.
use crate::http::{exchange, Method, ReadError, Request, Transport};
use kapi_model::Utc;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Largest upstream JSON body accepted.
pub const MAX_JSON_BYTES: usize = 256 * 1024;
/// Hard cap on items in one list answer.
pub const MAX_LIST: usize = 20;
const OVERVIEW_CHARS: usize = 240;
const DETAIL_OVERVIEW_CHARS: usize = 1000;
const TITLE_CHARS: usize = 200;
const MAX_SEASONS: usize = 100;

/// Which kind of title (`Show` is TMDB `tv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Movie,
    Show,
}

impl Kind {
    fn path(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Show => "tv",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Show => "show",
        }
    }
}

/// One upstream question. The id is the only thing a caller can vary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Call {
    Recommendations {
        kind: Kind,
        id: i64,
    },
    Similar {
        kind: Kind,
        id: i64,
    },
    Show {
        id: i64,
    },
    /// Movie details: the primary release date of a followed movie (7.2 calendar).
    Movie {
        id: i64,
    },
}

impl Call {
    fn id(self) -> i64 {
        match self {
            Self::Recommendations { id, .. }
            | Self::Similar { id, .. }
            | Self::Show { id }
            | Self::Movie { id } => id,
        }
    }

    /// The one URL this call stands for: fixed host, fixed path shape, no query.
    fn url(self) -> Option<url::Url> {
        let id = self.id();
        if !(1..=2_147_483_647).contains(&id) {
            return None;
        }
        let path = match self {
            Self::Recommendations { kind, .. } => format!("{}/{id}/recommendations", kind.path()),
            Self::Similar { kind, .. } => format!("{}/{id}/similar", kind.path()),
            Self::Show { .. } => format!("tv/{id}"),
            Self::Movie { .. } => format!("movie/{id}"),
        };
        url::Url::parse(&format!("https://api.themoviedb.org/3/{path}")).ok()
    }
}

/// Content-free failure of a discovery call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverError {
    /// TMDB has no such title (or the id is not a valid TMDB id).
    NotFound,
    /// Too many upstream requests in flight.
    Busy,
    /// A request budget (per minute/hour) or an upstream cooldown is exhausted; retry after
    /// this many seconds.
    Budget { retry_after_s: u64 },
    /// Upstream failed, timed out, answered something unusable or exceeded a size limit.
    Upstream,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub per_minute: usize,
    pub per_hour: usize,
    pub max_in_flight: usize,
    pub request_timeout: Duration,
    pub cache_entries: usize,
    pub cache_ttl: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_minute: 30,
            per_hour: 300,
            max_in_flight: 3,
            request_timeout: Duration::from_secs(5),
            cache_entries: 256,
            cache_ttl: Duration::from_secs(6 * 3600),
        }
    }
}

/// Monotonic seconds (injected in tests).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn real_clock() -> Clock {
    let origin = std::time::Instant::now();
    Arc::new(move || origin.elapsed().as_secs_f64())
}

#[derive(Default)]
struct State {
    minute: VecDeque<f64>,
    hour: VecDeque<f64>,
    blocked_until: f64,
    tick: u64,
    cache: HashMap<Call, (Value, f64, u64)>,
}

pub struct Discovery {
    transport: Arc<dyn Transport>,
    limits: Limits,
    clock: Clock,
    gate: Semaphore,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Discovery {
    pub fn new(transport: Arc<dyn Transport>, limits: Limits) -> Self {
        Self::with_clock(transport, limits, real_clock())
    }

    pub fn with_clock(transport: Arc<dyn Transport>, limits: Limits, clock: Clock) -> Self {
        Self {
            transport,
            limits,
            clock,
            gate: Semaphore::new(limits.max_in_flight.max(1)),
            state: Mutex::new(State::default()),
        }
    }

    /// Entries currently cached (tests, diagnostics).
    pub fn cached_entries(&self) -> usize {
        lock(&self.state).cache.len()
    }

    fn cached(&self, call: Call) -> Option<Value> {
        let now = (self.clock)();
        let mut state = lock(&self.state);
        state.tick += 1;
        let tick = state.tick;
        match state.cache.get_mut(&call) {
            Some((value, expires, used)) if *expires > now => {
                *used = tick;
                Some(value.clone())
            }
            Some(_) => {
                state.cache.remove(&call);
                None
            }
            None => None,
        }
    }

    fn remember(&self, call: Call, value: &Value) {
        let now = (self.clock)();
        let mut state = lock(&self.state);
        state.cache.retain(|_, (_, expires, _)| *expires > now);
        while state.cache.len() >= self.limits.cache_entries.max(1) {
            let Some(oldest) = state
                .cache
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            state.cache.remove(&oldest);
        }
        state.tick += 1;
        let tick = state.tick;
        state.cache.insert(
            call,
            (
                value.clone(),
                now + self.limits.cache_ttl.as_secs_f64(),
                tick,
            ),
        );
    }

    /// Account one upstream request against the cooldown and both windows.
    fn admit(&self) -> Result<(), DiscoverError> {
        let now = (self.clock)();
        let mut state = lock(&self.state);
        let wait = |seconds: f64| DiscoverError::Budget {
            retry_after_s: seconds.ceil().max(1.0) as u64,
        };
        if state.blocked_until > now {
            return Err(wait(state.blocked_until - now));
        }
        while state.minute.front().is_some_and(|t| now - t >= 60.0) {
            state.minute.pop_front();
        }
        while state.hour.front().is_some_and(|t| now - t >= 3600.0) {
            state.hour.pop_front();
        }
        if state.minute.len() >= self.limits.per_minute {
            let oldest = state.minute.front().copied().unwrap_or(now);
            return Err(wait(oldest + 60.0 - now));
        }
        if state.hour.len() >= self.limits.per_hour {
            let oldest = state.hour.front().copied().unwrap_or(now);
            return Err(wait(oldest + 3600.0 - now));
        }
        state.minute.push_back(now);
        state.hour.push_back(now);
        Ok(())
    }

    fn cool_down(&self, retry_after: Option<&str>, wall_now: Utc) -> DiscoverError {
        let seconds = retry_after
            .map(str::trim)
            .and_then(|value| {
                if value.len() < 8 && value.bytes().all(|b| b.is_ascii_digit()) {
                    value.parse::<f64>().ok()
                } else {
                    crate::superproductivity::http_date(value)
                        .map(|at| (at.micros_since(wall_now) as f64 / 1_000_000.0).ceil())
                }
            })
            .unwrap_or(60.0)
            .clamp(60.0, 3600.0);
        let until = (self.clock)() + seconds;
        let mut state = lock(&self.state);
        state.blocked_until = state.blocked_until.max(until);
        DiscoverError::Budget {
            retry_after_s: seconds as u64,
        }
    }

    /// Answer one call: cache, else one budgeted upstream request. `token` is the TMDB read
    /// access token; it is sent to `api.themoviedb.org` only and never stored or returned.
    pub async fn get(&self, token: &str, call: Call) -> Result<Value, DiscoverError> {
        let url = call.url().ok_or(DiscoverError::NotFound)?;
        if let Some(hit) = self.cached(call) {
            return Ok(hit);
        }
        let _permit = self.gate.try_acquire().map_err(|_| DiscoverError::Busy)?;
        self.admit()?;
        let request = Request::new(
            Method::Get,
            url,
            &[
                ("accept", "application/json"),
                ("authorization", &format!("Bearer {token}")),
                (
                    "user-agent",
                    concat!("kapi/", env!("CARGO_PKG_VERSION"), " (discovery)"),
                ),
            ],
        );
        let done = tokio::time::timeout(
            self.limits.request_timeout,
            exchange(self.transport.as_ref(), request, MAX_JSON_BYTES, |s| {
                s == 200
            }),
        )
        .await
        .map_err(|_| DiscoverError::Upstream)?
        .map_err(|_| DiscoverError::Upstream)?;
        match done.status {
            200 => {}
            404 => return Err(DiscoverError::NotFound),
            429 | 503 => {
                return Err(self.cool_down(done.headers.get("retry-after").as_deref(), Utc::now()))
            }
            _ => return Err(DiscoverError::Upstream),
        }
        let mime = done
            .headers
            .get("content-type")
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let body = match done.body {
            Some(Ok(body)) if mime == "application/json" => body,
            Some(Err(ReadError::Rejected | ReadError::Transport)) | Some(Ok(_)) | None => {
                return Err(DiscoverError::Upstream)
            }
        };
        let raw: Value = serde_json::from_slice(&body).map_err(|_| DiscoverError::Upstream)?;
        let value = match call {
            Call::Recommendations { kind, .. } | Call::Similar { kind, .. } => list(&raw, kind)?,
            Call::Show { id } => show(&raw, id)?,
            Call::Movie { id } => movie(&raw, id)?,
        };
        self.remember(call, &value);
        Ok(value)
    }
}

// ---- normalization -----------------------------------------------------------------------------

fn text(value: Option<&Value>, chars: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(chars).collect())
}

fn excerpt(value: Option<&Value>, max_chars: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut cut: String = text.chars().take(max_chars - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

fn bounded_int(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    value?.as_i64().filter(|n| (min..=max).contains(n))
}

fn imdb_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let digits = text.strip_prefix("tt")?;
    ((7..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.to_owned())
}

fn detail_genres(value: Option<&Value>) -> Vec<&'static str> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_i64))
                .filter_map(genre)
                .take(5)
                .collect()
        })
        .unwrap_or_default()
}

/// `YYYY` of a `YYYY-MM-DD` date.
fn year(value: Option<&Value>) -> Value {
    let date = value.and_then(Value::as_str).unwrap_or("");
    match date
        .get(..4)
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
    {
        Some(y) => y.parse::<i64>().map_or(Value::Null, |y| json!(y)),
        None => Value::Null,
    }
}

/// Strict `YYYY-MM-DD` (shape only; the caller compares dates as text).
fn date(value: Option<&Value>) -> Option<String> {
    let d = value?.as_str()?;
    let b = d.as_bytes();
    (b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        }))
    .then(|| d.to_owned())
}

/// A TMDB `poster_path` kept only as the reference `/<alnum>.(jpg|png)`.
fn poster(value: Option<&Value>) -> Value {
    let path = value.and_then(Value::as_str).unwrap_or("");
    let ok = path
        .strip_prefix('/')
        .and_then(|f| f.rsplit_once('.'))
        .is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && stem.len() <= 64
                && stem.bytes().all(|b| b.is_ascii_alphanumeric())
                && matches!(ext, "jpg" | "png")
        });
    if ok {
        json!(path)
    } else {
        Value::Null
    }
}

/// Stable TMDB genre ids (movie and tv lists).
fn genre(id: i64) -> Option<&'static str> {
    Some(match id {
        28 => "Action",
        12 => "Adventure",
        16 => "Animation",
        35 => "Comedy",
        80 => "Crime",
        99 => "Documentary",
        18 => "Drama",
        10751 => "Family",
        14 => "Fantasy",
        36 => "History",
        27 => "Horror",
        10402 => "Music",
        9648 => "Mystery",
        10749 => "Romance",
        878 => "Science Fiction",
        10770 => "TV Movie",
        53 => "Thriller",
        10752 => "War",
        37 => "Western",
        10759 => "Action & Adventure",
        10762 => "Kids",
        10763 => "News",
        10764 => "Reality",
        10765 => "Sci-Fi & Fantasy",
        10766 => "Soap",
        10767 => "Talk",
        10768 => "War & Politics",
        _ => return None,
    })
}

fn list(raw: &Value, kind: Kind) -> Result<Value, DiscoverError> {
    let results = raw
        .get("results")
        .and_then(Value::as_array)
        .ok_or(DiscoverError::Upstream)?;
    let mut items = Vec::new();
    for item in results.iter().take(MAX_LIST) {
        let Some(map) = item.as_object() else {
            continue;
        };
        let Some(id) = map
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| (1..=2_147_483_647).contains(id))
        else {
            continue;
        };
        let (title_key, date_key) = match kind {
            Kind::Movie => ("title", "release_date"),
            Kind::Show => ("name", "first_air_date"),
        };
        let Some(title) = text(map.get(title_key), TITLE_CHARS) else {
            continue;
        };
        let genres: Vec<&str> = map
            .get("genre_ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_i64)
                    .filter_map(genre)
                    .take(3)
                    .collect()
            })
            .unwrap_or_default();
        items.push(json!({
            "tmdb_id": id,
            "kind": kind.name(),
            "title": title,
            "year": year(map.get(date_key)),
            "genres": genres,
            "overview": excerpt(map.get("overview"), OVERVIEW_CHARS),
            "poster_path": poster(map.get("poster_path")),
        }));
    }
    Ok(json!({ "results": items }))
}

fn episode_ref(value: Option<&Value>) -> Value {
    let Some(map) = value.and_then(Value::as_object) else {
        return Value::Null;
    };
    let number = |key: &str, max: i64| {
        map.get(key)
            .and_then(Value::as_i64)
            .filter(|n| (0..=max).contains(n))
    };
    let (Some(season), Some(episode)) = (
        number("season_number", 10_000),
        number("episode_number", 100_000),
    ) else {
        return Value::Null;
    };
    json!({
        "season": season,
        "episode": episode,
        "air_date": date(map.get("air_date")),
        "name": text(map.get("name"), TITLE_CHARS),
    })
}

fn show(raw: &Value, id: i64) -> Result<Value, DiscoverError> {
    let map = raw.as_object().ok_or(DiscoverError::Upstream)?;
    if map.get("id").and_then(Value::as_i64) != Some(id) {
        return Err(DiscoverError::Upstream);
    }
    let mut seasons: Vec<Value> = Vec::new();
    if let Some(list) = map.get("seasons").and_then(Value::as_array) {
        for item in list.iter().take(MAX_SEASONS) {
            let number = item.get("season_number").and_then(Value::as_i64);
            let count = item.get("episode_count").and_then(Value::as_i64);
            if let (Some(number), Some(count)) = (number, count) {
                if (0..=10_000).contains(&number) && (0..=100_000).contains(&count) {
                    seasons.push(json!({"season": number, "episodes": count}));
                }
            }
        }
    }
    let first_air_date = map.get("first_air_date");
    let episode_runtime_min = bounded_int(
        map.get("episode_run_time")
            .and_then(Value::as_array)
            .and_then(|items| items.first()),
        0,
        10_080,
    );
    let mut out = Map::new();
    out.insert("tmdb_id".into(), json!(id));
    out.insert(
        "name".into(),
        text(map.get("name"), TITLE_CHARS).map_or(Value::Null, Value::String),
    );
    out.insert("year".into(), year(first_air_date));
    out.insert("poster_path".into(), poster(map.get("poster_path")));
    out.insert(
        "status".into(),
        text(map.get("status"), 40).map_or(Value::Null, Value::String),
    );
    out.insert("genres".into(), json!(detail_genres(map.get("genres"))));
    out.insert(
        "overview".into(),
        json!(excerpt(map.get("overview"), DETAIL_OVERVIEW_CHARS)),
    );
    out.insert("first_air_date".into(), json!(date(first_air_date)));
    out.insert("episode_runtime_min".into(), json!(episode_runtime_min));
    out.insert(
        "number_of_episodes".into(),
        json!(bounded_int(map.get("number_of_episodes"), 0, 100_000)),
    );
    out.insert("seasons".into(), Value::Array(seasons));
    out.insert(
        "next_episode".into(),
        episode_ref(map.get("next_episode_to_air")),
    );
    out.insert(
        "last_episode".into(),
        episode_ref(map.get("last_episode_to_air")),
    );
    Ok(Value::Object(out))
}

/// Movie details: display fields and the primary release date (`release_date`).
fn movie(raw: &Value, id: i64) -> Result<Value, DiscoverError> {
    let map = raw.as_object().ok_or(DiscoverError::Upstream)?;
    if map.get("id").and_then(Value::as_i64) != Some(id) {
        return Err(DiscoverError::Upstream);
    }
    Ok(json!({
        "tmdb_id": id,
        "title": text(map.get("title"), TITLE_CHARS),
        "year": year(map.get("release_date")),
        "poster_path": poster(map.get("poster_path")),
        "status": text(map.get("status"), 40),
        "release_date": date(map.get("release_date")),
        "genres": detail_genres(map.get("genres")),
        "overview": excerpt(map.get("overview"), DETAIL_OVERVIEW_CHARS),
        "runtime_min": bounded_int(map.get("runtime"), 0, 10_080),
        "imdb_id": imdb_id(map.get("imdb_id")),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{BoxFuture, Response, TransportError};

    struct NoTransport;

    impl Transport for NoTransport {
        fn send(&self, _: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            panic!("cooldown must not make an HTTP request")
        }
    }

    #[test]
    fn retry_after_cooldown_accepts_http_date_and_seconds() {
        let wall_now = Utc::parse("2026-11-15T12:00:00.500000Z").unwrap();
        for (header, retry_after_s) in [
            ("Sun, 15 Nov 2026 12:02:00 GMT", 120),
            (" 180 ", 180),
            ("malformed", 60),
            ("Sun, 15 Nov 2026 11:00:00 GMT", 60),
            ("Sun, 15 Nov 2026 14:00:00 GMT", 3600),
        ] {
            let discovery =
                Discovery::with_clock(Arc::new(NoTransport), Limits::default(), Arc::new(|| 10.0));
            let expected = DiscoverError::Budget { retry_after_s };
            assert_eq!(discovery.cool_down(Some(header), wall_now), expected);
            assert_eq!(discovery.admit(), Err(expected));
        }
    }
}
