//! 7.0.2 discovery routes (`docs/KESIF-API.md`): `GET /v1/discover/{continue,calendar,
//! recommendations,similar}`.
//!
//! Everything is derived from the caller's *own, visible* watch history: the history is read
//! through the caller's view (`queries::timeline` + the view policy), so a title the view
//! hides is never a seed, never in the calendar and never excluded from or named in an answer.
//! A client cannot ask about an arbitrary TMDB id: `tmdb_id` must be a title of that history,
//! so these routes are not an open TMDB proxy. Public mode has no discovery route at all;
//! the identity is the owner session or a `read` token bound to a view.
//!
//! The TMDB token is read under the API mutex, handed to the [`DiscoveryBackend`] per call and
//! never stored, logged or returned. The backend owns the request budget and the RAM cache
//! (`kapi-sources::discover`); nothing here holds the mutex over the network. The answer is
//! sent through the policy barrier, which re-checks that the view is still the one used.
use crate::bridge::{kview, Policy};
use crate::handlers::S;
use crate::handlers2::{blocking, gated};
use crate::http::{Ctx, Fail, R};
use crate::runner::BoxFuture;
use crate::state::dbf;
use crate::util::ascii_int;
use kapi_model::{json_text, EventType, Source, Utc};
use kapi_store::queries::{self, Timeline};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

type C = Arc<Ctx>;

/// Name of the stored TMDB read access token (same secret as the media enrichment).
const SECRET: &str = "media.tmdb.read_access_token";
/// History window and size that discovery derives from.
const WINDOW_DAYS: i64 = 365;
const PAGE: i64 = 500;
const MAX_PAGES: usize = 4;
/// Most shows a single request may ask TMDB about (bounds the upstream cost of one call).
const MAX_SHOWS: usize = 12;
/// Total time one request may spend waiting for upstream answers.
const BATCH_DEADLINE: Duration = Duration::from_secs(15);
/// Season stepping bound: a pathological season table never costs unbounded work.
const MAX_STEPS: usize = 5000;

// ---- per-token budget --------------------------------------------------------------------------

/// Discovery requests one token (or the owner session) may make per minute. Each request can
/// cost several upstream TMDB calls, so this sits in front of the backend's own global budget
/// and keeps one client from starving the others.
const REQUESTS_PER_MINUTE: usize = 60;
const MAX_TRACKED: usize = 256;

/// In-memory sliding one-minute window of request times per token id.
#[derive(Default)]
pub struct Budget {
    windows: std::sync::Mutex<std::collections::HashMap<String, std::collections::VecDeque<i64>>>,
}

impl Budget {
    /// Records a request; `Some(retry_after_seconds)` when the token is over its budget.
    pub fn take(&self, id: &str, now_micros: i64) -> Option<u64> {
        const WINDOW: i64 = 60_000_000;
        let mut windows = crate::sessions::lock(&self.windows);
        if windows.len() > MAX_TRACKED {
            windows.retain(|_, w| w.back().is_some_and(|at| *at > now_micros - WINDOW));
        }
        let window = windows.entry(id.to_owned()).or_default();
        while window.front().is_some_and(|at| *at <= now_micros - WINDOW) {
            window.pop_front();
        }
        if window.len() >= REQUESTS_PER_MINUTE {
            let wait = window[0] + WINDOW - now_micros;
            return Some(((wait + 999_999) / 1_000_000).max(1) as u64);
        }
        window.push_back(now_micros);
        None
    }
}

// ---- backend seam ------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    Movie,
    Show,
}

impl TitleKind {
    fn name(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Show => "show",
        }
    }
}

/// One TMDB question; the id is the only thing that varies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverCall {
    Recommendations { kind: TitleKind, id: i64 },
    Similar { kind: TitleKind, id: i64 },
    Show { id: i64 },
}

/// Content-free failure of a backend call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverFail {
    NotFound,
    Busy,
    Budget { retry_after_s: u64 },
    Upstream,
}

/// Network, request budget and RAM cache of discovery; wired in `kapi-server`. Answers are
/// already normalized (`kapi-sources::discover` documents the shapes).
pub trait DiscoveryBackend: Send + Sync {
    fn fetch(&self, token: &str, call: DiscoverCall) -> BoxFuture<'_, Result<Value, DiscoverFail>>;
}

// ---- history derivation ------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct Show {
    name: String,
    /// `(started_at, season, episode)` of the most recent watch.
    last: Option<(String, i64, i64)>,
    watched: BTreeSet<(i64, i64)>,
}

#[derive(Debug, Clone)]
struct Movie {
    name: String,
    last: String,
}

#[derive(Debug, Default, Clone)]
struct Watched {
    shows: BTreeMap<i64, Show>,
    movies: BTreeMap<i64, Movie>,
}

fn id_of(value: Option<&Value>) -> Option<i64> {
    value?.as_i64().filter(|n| (1..=2_147_483_647).contains(n))
}

fn number(value: Option<&Value>, max: i64) -> Option<i64> {
    value?.as_i64().filter(|n| (0..=max).contains(n))
}

impl Watched {
    fn add(&mut self, event: &kapi_model::Event) {
        if event.source != Source::Trakt || event.event_type != EventType::Watch {
            return;
        }
        let meta = &event.meta;
        let at = event.started_at.timestamp();
        match meta.get("type").and_then(Value::as_str) {
            Some("movie") => {
                let Some(id) = id_of(meta.get("tmdb_id")) else {
                    return;
                };
                let entry = self.movies.entry(id).or_insert_with(|| Movie {
                    name: event.title.clone(),
                    last: at.clone(),
                });
                if at > entry.last {
                    entry.last = at;
                }
            }
            Some("episode") => {
                let (Some(id), Some(season), Some(episode)) = (
                    id_of(meta.get("show_tmdb_id")),
                    number(meta.get("season"), 10_000),
                    number(meta.get("episode"), 100_000),
                ) else {
                    return;
                };
                let name = meta
                    .get("show")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| event.subtitle.clone())
                    .unwrap_or_default();
                let show = self.shows.entry(id).or_default();
                if show.name.is_empty() {
                    show.name = name;
                }
                show.watched.insert((season, episode));
                let newer = match &show.last {
                    None => true,
                    Some((last, s, e)) => (&at, season, episode) > (last, *s, *e),
                };
                if newer {
                    show.last = Some((at, season, episode));
                }
            }
            _ => {}
        }
    }

    /// Shows, most recently watched first, at most [`MAX_SHOWS`].
    fn recent_shows(&self) -> Vec<(i64, &Show)> {
        let mut shows: Vec<(i64, &Show)> = self
            .shows
            .iter()
            .filter(|(_, s)| s.last.is_some())
            .map(|(id, s)| (*id, s))
            .collect();
        shows.sort_by(|(ia, a), (ib, b)| {
            let (la, lb) = (a.last.as_ref(), b.last.as_ref());
            lb.map(|l| &l.0).cmp(&la.map(|l| &l.0)).then(ia.cmp(ib))
        });
        shows.truncate(MAX_SHOWS);
        shows
    }

    /// The most recent title of either kind (the seed of an unqualified recommendation).
    fn latest_seed(&self) -> Option<(TitleKind, i64, String)> {
        let show = self.recent_shows().first().map(|(id, s)| {
            (
                s.last.clone().map(|l| l.0).unwrap_or_default(),
                *id,
                s.name.clone(),
            )
        });
        let movie = self
            .movies
            .iter()
            .max_by(|a, b| a.1.last.cmp(&b.1.last).then(b.0.cmp(a.0)))
            .map(|(id, m)| (m.last.clone(), *id, m.name.clone()));
        match (show, movie) {
            (Some(s), Some(m)) if m.0 > s.0 => Some((TitleKind::Movie, m.1, m.2)),
            (Some(s), _) => Some((TitleKind::Show, s.1, s.2)),
            (None, Some(m)) => Some((TitleKind::Movie, m.1, m.2)),
            (None, None) => None,
        }
    }

    fn name_of(&self, kind: TitleKind, id: i64) -> Option<String> {
        match kind {
            TitleKind::Movie => self.movies.get(&id).map(|m| m.name.clone()),
            TitleKind::Show => self.shows.get(&id).map(|s| s.name.clone()),
        }
    }
}

/// First unwatched episode after `last` according to the season table `(season, episodes)`.
/// `None`: nothing left (or the table is too large to walk).
fn next_unwatched(
    last: (i64, i64),
    watched: &BTreeSet<(i64, i64)>,
    seasons: &[(i64, i64)],
) -> Option<(i64, i64)> {
    let mut steps = 0;
    for (number, count) in seasons {
        // specials (season 0) only matter when the user is already inside them
        if *number < last.0 || (*number == 0 && last.0 != 0) {
            continue;
        }
        let first = if *number == last.0 { last.1 + 1 } else { 1 };
        for episode in first..=*count {
            steps += 1;
            if steps > MAX_STEPS {
                return None;
            }
            if !watched.contains(&(*number, episode)) {
                return Some((*number, episode));
            }
        }
    }
    None
}

// ---- shared preparation ------------------------------------------------------------------------

struct Prep {
    watched: Watched,
    token: Option<String>,
    view: Value,
    today: String,
    now: Utc,
}

fn tmdb_ready(db: &kapi_store::Database) -> Result<bool, Fail> {
    let stored = db.read(|c| c.setting_json("media.config")).map_err(dbf)?;
    let enabled = stored
        .as_ref()
        .and_then(|v| v.get("tmdb_enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    Ok(enabled && db.has_secret(SECRET).map_err(dbf)?)
}

fn not_configured() -> Fail {
    Fail::coded(409, crate::codes::TMDB_NOT_CONFIGURED)
}

fn only(ctx: &Ctx, allowed: &[&str]) -> Result<(), Fail> {
    if ctx
        .query
        .0
        .iter()
        .all(|(name, _)| allowed.contains(&name.as_str()))
    {
        Ok(())
    } else {
        Err(Fail::query_invalid())
    }
}

fn bounded(ctx: &Ctx, name: &str, default: i64, max: i64) -> Result<i64, Fail> {
    let value = ctx.query.get(name).map_or(Ok(default), |text| {
        ascii_int(text).ok_or_else(Fail::query_invalid)
    })?;
    if (1..=max).contains(&value) {
        Ok(value)
    } else {
        Err(Fail::query_invalid())
    }
}

/// Authorize (read scope + view), validate the query, require TMDB when `need_tmdb`, and
/// derive the visible history — all under one hold of the API mutex, in that order
/// (401/403 before 400 before 409 before any data).
async fn prepare<P: Send + 'static>(
    state: S<'_>,
    ctx: &C,
    need_tmdb: bool,
    want_token: bool,
    parse: fn(&Ctx) -> Result<P, Fail>,
) -> Result<(Prep, P), Fail> {
    blocking(state, ctx, move |state, ctx| {
        let _guard = state.mutex.lock();
        let (live, info, store_view) = state.read_view(ctx)?;
        let params = parse(ctx)?;
        if let Some(retry) = state.discover_budget.take(&info.id, state.clock().micros()) {
            return Err(Fail::with(429, "retry-after", retry.to_string()));
        }
        let ready = tmdb_ready(&live.db)?;
        if need_tmdb && !ready {
            return Err(not_configured());
        }
        let token = if ready && want_token {
            live.db
                .secret(SECRET)
                .map_err(dbf)?
                .map(|secret| (*secret).clone())
        } else {
            None
        };
        let now = state.clock();
        let view = kview(&store_view)?;
        let policy = Policy(view);
        let start = Utc::from_micros(now.micros() - WINDOW_DAYS * 86_400 * 1_000_000);
        let mut watched = Watched::default();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let query = Timeline {
                start,
                end: None,
                types: Some(vec!["watch"]),
                limit: Some(PAGE),
                cursor: cursor.as_deref(),
                view: Some(&store_view),
            };
            let (events, next) = queries::timeline(&live.db, &query, Some(&policy)).map_err(dbf)?;
            for event in &events {
                watched.add(event);
            }
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok((
            Prep {
                watched,
                token,
                view: store_view.payload(),
                today: now.timestamp()[..10].to_owned(),
                now,
            },
            params,
        ))
    })
    .await
}

fn backend(state: S<'_>) -> Result<Arc<dyn DiscoveryBackend>, Fail> {
    state.cfg.discovery.clone().ok_or_else(not_configured)
}

fn upstream_fail(fail: DiscoverFail) -> Fail {
    match fail {
        DiscoverFail::NotFound => Fail::new(404),
        DiscoverFail::Busy => {
            let mut fail = Fail::with(429, "retry-after", "1");
            fail.code = Some(crate::codes::DISCOVER_BUSY);
            fail
        }
        DiscoverFail::Budget { retry_after_s } => {
            let mut fail = Fail::with(429, "retry-after", retry_after_s.clamp(1, 3600).to_string());
            fail.code = Some(crate::codes::DISCOVER_BUDGET);
            fail
        }
        DiscoverFail::Upstream => Fail::coded(502, crate::codes::DISCOVER_UPSTREAM),
    }
}

/// Send through the policy barrier; the view must still be the one the answer was built from.
async fn send(state: S<'_>, ctx: &C, prep: &Prep, value: &Value) -> R {
    let text = json_text(value).map_err(|_| Fail::new(500))?;
    let checker = Arc::clone(state);
    let check_ctx = Arc::clone(ctx);
    let expected = prep.view.clone();
    gated(
        state,
        200,
        "application/json",
        text.into_bytes(),
        &[],
        move || {
            let _guard = checker.mutex.lock();
            let (_, _, view) = checker.read_view(&check_ctx)?;
            if view.payload() == expected {
                Ok(())
            } else {
                Err(Fail::new(404))
            }
        },
    )
    .await
}

fn poster(details: Option<&Value>) -> Value {
    details
        .and_then(|d| d.get("poster_path"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn show_ref(id: i64, name: &str, details: Option<&Value>) -> Value {
    json!({"tmdb_id": id, "name": name, "poster_path": poster(details)})
}

fn coords(value: &Value) -> Option<(i64, i64)> {
    Some((
        value.get("season")?.as_i64()?,
        value.get("episode")?.as_i64()?,
    ))
}

/// Details of the recent shows, sequentially under one deadline. `Err` only when the very
/// first outcome is a hard failure of a kind the caller must see; otherwise unreachable
/// shows are simply absent (`complete == false`).
struct Fetched {
    details: BTreeMap<i64, Value>,
    complete: bool,
    /// First budget/busy failure, kept so a fully starved request can answer 429.
    starved: Option<DiscoverFail>,
}

async fn show_details(backend: &dyn DiscoveryBackend, token: &str, ids: &[i64]) -> Fetched {
    let started = Instant::now();
    let mut out = Fetched {
        details: BTreeMap::new(),
        complete: true,
        starved: None,
    };
    for id in ids {
        if started.elapsed() >= BATCH_DEADLINE {
            out.complete = false;
            break;
        }
        match backend.fetch(token, DiscoverCall::Show { id: *id }).await {
            Ok(value) => {
                out.details.insert(*id, value);
            }
            Err(fail @ (DiscoverFail::Budget { .. } | DiscoverFail::Busy)) => {
                out.complete = false;
                out.starved.get_or_insert(fail);
                break;
            }
            Err(_) => out.complete = false,
        }
    }
    out
}

// ---- continue ----------------------------------------------------------------------------------

/// `GET /v1/discover/continue[?limit=10]` — shows left half-way, with the next episode.
/// Needs no TMDB: without it (or when it cannot answer) the next episode is the plain
/// successor of the last one watched and `state` is `unknown`.
pub async fn continue_watching(state: S<'_>, ctx: C) -> R {
    let (prep, limit) = prepare(state, &ctx, false, true, |ctx| {
        only(ctx, &["limit"])?;
        bounded(ctx, "limit", 10, MAX_SHOWS as i64)
    })
    .await?;
    // `limit` bounds the upstream calls too: only that many recent shows are looked up.
    let mut shows = prep.watched.recent_shows();
    shows.truncate(limit as usize);
    let ids: Vec<i64> = shows.iter().map(|(id, _)| *id).collect();
    let backend = state.cfg.discovery.clone();
    let fetched = match (&backend, &prep.token) {
        (Some(backend), Some(token)) => show_details(backend.as_ref(), token, &ids).await,
        _ => Fetched {
            details: BTreeMap::new(),
            complete: false,
            starved: None,
        },
    };
    let mut items = Vec::new();
    for (id, show) in &shows {
        let Some((at, season, episode)) = &show.last else {
            continue;
        };
        let details = fetched.details.get(id);
        let seasons: Vec<(i64, i64)> = details
            .and_then(|d| d.get("seasons")?.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|s| {
                        Some((s.get("season")?.as_i64()?, s.get("episodes")?.as_i64()?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut state_name = "unknown";
        let mut next = Value::Null;
        if details.is_some() && !seasons.is_empty() {
            let last_aired = details.and_then(|d| coords(d.get("last_episode")?));
            let upcoming = details.and_then(|d| d.get("next_episode").filter(|n| !n.is_null()));
            match next_unwatched((*season, *episode), &show.watched, &seasons) {
                Some(found) => {
                    let aired = last_aired.is_some_and(|last| found <= last);
                    let air_date = upcoming
                        .filter(|u| coords(u) == Some(found))
                        .and_then(|u| u.get("air_date").cloned())
                        .unwrap_or(Value::Null);
                    state_name = if aired { "ready" } else { "upcoming" };
                    next = json!({"season": found.0, "episode": found.1, "air_date": air_date});
                }
                None => match upcoming.and_then(|u| coords(u).map(|c| (c, u))) {
                    Some((found, u)) if !show.watched.contains(&found) => {
                        state_name = "upcoming";
                        next = json!({"season": found.0, "episode": found.1,
                                      "air_date": u.get("air_date").cloned().unwrap_or(Value::Null)});
                    }
                    _ => continue, // caught up: nothing to continue
                },
            }
        } else {
            let found = (*season, episode + 1);
            if !show.watched.contains(&found) {
                next = json!({"season": found.0, "episode": found.1, "air_date": null});
            }
        }
        items.push(json!({
            "show": show_ref(*id, &show.name, details),
            "last_watched": {"season": season, "episode": episode, "watched_at": at},
            "next": next,
            "state": state_name,
        }));
    }
    items.truncate(limit as usize);
    let enriched = fetched.complete && backend.is_some() && prep.token.is_some();
    let body = json!({"items": items, "enriched": enriched});
    send(state, &ctx, &prep, &body).await
}

// ---- calendar ----------------------------------------------------------------------------------

/// `GET /v1/discover/calendar[?days=30]` — upcoming episodes (TMDB's next episode to air) of
/// the shows in the caller's recent history, within `days` days from today (1–90).
pub async fn calendar(state: S<'_>, ctx: C) -> R {
    let (prep, days) = prepare(state, &ctx, true, true, |ctx| {
        only(ctx, &["days"])?;
        bounded(ctx, "days", 30, 90)
    })
    .await?;
    let backend = backend(state)?;
    let token = prep.token.clone().ok_or_else(not_configured)?;
    let shows = prep.watched.recent_shows();
    let ids: Vec<i64> = shows.iter().map(|(id, _)| *id).collect();
    let fetched = show_details(backend.as_ref(), &token, &ids).await;
    if fetched.details.is_empty() && !ids.is_empty() {
        return Err(upstream_fail(
            fetched.starved.unwrap_or(DiscoverFail::Upstream),
        ));
    }
    let end = Utc::from_micros(prep.now.micros() + days * 86_400 * 1_000_000)
        .map(|t| t.timestamp()[..10].to_owned())
        .ok_or_else(|| Fail::new(500))?;
    let mut items: Vec<(String, String, i64, i64, Value)> = Vec::new();
    for (id, show) in &shows {
        let Some(details) = fetched.details.get(id) else {
            continue;
        };
        let Some(next) = details.get("next_episode").filter(|n| !n.is_null()) else {
            continue;
        };
        let (Some(date), Some((season, episode))) =
            (next.get("air_date").and_then(Value::as_str), coords(next))
        else {
            continue;
        };
        if date < prep.today.as_str() || date > end.as_str() {
            continue;
        }
        items.push((
            date.to_owned(),
            show.name.clone(),
            season,
            episode,
            json!({
                "show": show_ref(*id, &show.name, Some(details)),
                "season": season, "episode": episode, "air_date": date,
                "episode_name": next.get("name").cloned().unwrap_or(Value::Null),
            }),
        ));
    }
    items.sort_by(|a, b| (&a.0, &a.1, a.2, a.3).cmp(&(&b.0, &b.1, b.2, b.3)));
    let body = json!({
        "from": prep.today, "to": end,
        "items": items.into_iter().map(|i| i.4).collect::<Vec<_>>(),
        "partial": !fetched.complete,
    });
    send(state, &ctx, &prep, &body).await
}

// ---- recommendations / similar -----------------------------------------------------------------

struct TitleParams {
    seed: Option<(TitleKind, i64)>,
    limit: i64,
}

fn title_params(ctx: &Ctx, seed_required: bool) -> Result<TitleParams, Fail> {
    only(ctx, &["kind", "tmdb_id", "limit"])?;
    let limit = bounded(ctx, "limit", 10, kapi_title_max())?;
    let kind = match ctx.query.get("kind") {
        None => None,
        Some("movie") => Some(TitleKind::Movie),
        Some("show") => Some(TitleKind::Show),
        Some(_) => return Err(Fail::query_invalid()),
    };
    let id = match ctx.query.get("tmdb_id") {
        None => None,
        Some(text) => Some(
            ascii_int(text)
                .filter(|n| (1..=2_147_483_647).contains(n) && text.len() <= 10)
                .ok_or_else(Fail::query_invalid)?,
        ),
    };
    let seed = match (kind, id) {
        (Some(kind), Some(id)) => Some((kind, id)),
        (None, None) if !seed_required => None,
        _ => return Err(Fail::query_invalid()),
    };
    Ok(TitleParams { seed, limit })
}

fn params_similar(ctx: &Ctx) -> Result<TitleParams, Fail> {
    title_params(ctx, true)
}

fn params_recommendations(ctx: &Ctx) -> Result<TitleParams, Fail> {
    title_params(ctx, false)
}

/// Hard cap on list answers (matches `kapi-sources::discover::MAX_LIST`).
const fn kapi_title_max() -> i64 {
    20
}

async fn titles(state: S<'_>, ctx: C, similar: bool) -> R {
    let parse: fn(&Ctx) -> Result<TitleParams, Fail> = if similar {
        params_similar
    } else {
        params_recommendations
    };
    let (prep, params) = prepare(state, &ctx, true, true, parse).await?;
    let backend = backend(state)?;
    let token = prep.token.clone().ok_or_else(not_configured)?;
    let seed = match params.seed {
        Some((kind, id)) => {
            // only a title of the caller's visible history may be asked about
            if prep.watched.name_of(kind, id).is_none() {
                return Err(Fail::new(404));
            }
            Some((kind, id))
        }
        None => prep.watched.latest_seed().map(|(kind, id, _)| (kind, id)),
    };
    let Some((kind, id)) = seed else {
        let body = json!({"seed": null, "results": []});
        return send(state, &ctx, &prep, &body).await;
    };
    let call = if similar {
        DiscoverCall::Similar { kind, id }
    } else {
        DiscoverCall::Recommendations { kind, id }
    };
    let answer = backend.fetch(&token, call).await.map_err(upstream_fail)?;
    let results: Vec<Value> = answer
        .get("results")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|item| {
                    let tmdb = item.get("tmdb_id").and_then(Value::as_i64);
                    // the seed and what the caller already watched (visible history only)
                    tmdb.is_some_and(|t| t != id && prep.watched.name_of(kind, t).is_none())
                })
                .take(params.limit as usize)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut seed_ref = Map::new();
    seed_ref.insert("kind".into(), json!(kind.name()));
    seed_ref.insert("tmdb_id".into(), json!(id));
    seed_ref.insert(
        "title".into(),
        prep.watched
            .name_of(kind, id)
            .map_or(Value::Null, Value::String),
    );
    let body = json!({"seed": seed_ref, "results": results});
    send(state, &ctx, &prep, &body).await
}

/// `GET /v1/discover/recommendations[?kind=movie|show&tmdb_id=ID][&limit=10]` — TMDB
/// recommendations for a title of the caller's history (default: the most recently watched).
pub async fn recommendations(state: S<'_>, ctx: C) -> R {
    titles(state, ctx, false).await
}

/// `GET /v1/discover/similar?kind=movie|show&tmdb_id=ID[&limit=10]` — TMDB similar titles.
pub async fn similar(state: S<'_>, ctx: C) -> R {
    titles(state, ctx, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_skips_watched_specials_and_crosses_seasons() {
        let seasons = [(0, 2), (1, 3), (2, 2)];
        let mut watched: BTreeSet<(i64, i64)> = [(1, 1), (1, 2), (1, 3)].into();
        assert_eq!(next_unwatched((1, 3), &watched, &seasons), Some((2, 1)));
        watched.insert((2, 1));
        watched.insert((2, 2));
        assert_eq!(next_unwatched((2, 1), &watched, &seasons), None);
        // a gap: episode 2 was skipped and the last watched is 3
        let gap: BTreeSet<(i64, i64)> = [(1, 1), (1, 3)].into();
        assert_eq!(next_unwatched((1, 3), &gap, &seasons), Some((2, 1)));
        // inside the specials the walk continues in season 0, then season 1
        assert_eq!(
            next_unwatched((0, 2), &BTreeSet::new(), &seasons),
            Some((1, 1))
        );
    }
}
