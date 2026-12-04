//! Public Steam Web API collector. Cumulative play counters are
//! never session clocks: a delta is an explicit estimate ending at observation time.
//!
//! F07: a never-store rule on a game or title removes that game's state under the same
//! lock as the policy check, and a paused / disabled / re-enabled collector re-baselines
//! instead of turning the gap into a play span. Every state/ingest write that depends on
//! "this round is still current" is one critical section ([`Database::exclusive`]) with its
//! readiness check, so purge / credential change / stop cannot be overtaken by a response
//! that was already in flight.
use crate::common::Invalid;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, py_int, BoxFuture, Method, ReadError, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{json_text, py_len, py_strip, Event, Utc};
use kapi_store::ingest::{matches_rules, Ingest};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const STATE_KEY: &str = "source:steam:state";
pub const GAME_PREFIX: &str = "source:steam:game:";
pub const QUEUE_PREFIX: &str = "source:steam:queue:";
const SECRETS: [(&str, &str); 2] = [
    ("api_key", "source:steam:api_key"),
    ("steamid64", "source:steam:steamid64"),
];
const API_ROOT: &str = "https://api.steampowered.com";
const MAX_GAMES: i64 = 10_000;
const MAX_RECENT: usize = 100;
const MAX_ACHIEVEMENTS: usize = 5_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ACHIEVEMENT_REQUESTS: usize = 2;
const MAX_QUEUE_SCAN: i64 = 32;
const MAX_LIBRARY_BATCH: usize = 256;
const EVENT_BATCH: usize = 100;
const ROUND_TIMEOUT: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A failure inside a Steam round. `Bad` is a reference `ValueError/KeyError/TypeError`
/// (anything that does not validate), which the poll turns into `steam_invalid_response`.
enum Fail {
    Poll(PollError),
    Bad,
}
impl From<Invalid> for Fail {
    fn from(_: Invalid) -> Self {
        Self::Bad
    }
}
impl From<PollError> for Fail {
    fn from(e: PollError) -> Self {
        Self::Poll(e)
    }
}
impl From<SourceError> for Fail {
    fn from(e: SourceError) -> Self {
        Self::Poll(e.into())
    }
}
impl From<kapi_model::ModelError> for Fail {
    fn from(_: kapi_model::ModelError) -> Self {
        Self::Bad
    }
}
impl From<kapi_store::Error> for Fail {
    fn from(e: kapi_store::Error) -> Self {
        match e {
            kapi_store::Error::Value(_) | kapi_store::Error::Invalid => Self::Bad,
            other => Self::Poll(other.into()),
        }
    }
}
type R<T> = Result<T, Fail>;

fn invalid_response() -> SourceError {
    SourceError::new("steam_invalid_response")
}

// ---- validators ------------------------------------------------------------------------

/// The reference `_integer`: an `int` in `0..=maximum`, or an ASCII digit string of ≤20 digits.
fn integer(value: Option<&Value>, maximum: u64) -> Result<u64, Invalid> {
    let number = match value.ok_or(Invalid)? {
        Value::String(s) if s.is_ascii() && !s.is_empty() && s.len() <= 20 => {
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Invalid);
            }
            s.parse::<u128>().map_err(|_| Invalid)?
        }
        Value::Number(n) => match (n.as_u64(), n.as_i64()) {
            (Some(u), _) => u128::from(u),
            (None, Some(i)) if i >= 0 => i as u128,
            _ => return Err(Invalid),
        },
        _ => return Err(Invalid),
    };
    if number > u128::from(maximum) {
        return Err(Invalid);
    }
    Ok(number as u64)
}
fn int_u32(value: Option<&Value>) -> Result<u64, Invalid> {
    integer(value, u64::from(u32::MAX))
}
fn text(value: Option<&Value>, maximum: usize) -> Result<String, Invalid> {
    let s = value.and_then(Value::as_str).ok_or(Invalid)?;
    if py_strip(s).is_empty() || py_len(s) > maximum {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}

#[derive(Clone)]
struct Game {
    appid: u64,
    name: String,
    total: u64,
    icon: String,
}
/// The reference `_game`.
fn game(item: &Value) -> Result<Game, Invalid> {
    let item = item.as_object().ok_or(Invalid)?;
    let appid = item.get("appid").and_then(as_int).ok_or(Invalid)?;
    let appid = int_u32(Some(&json!(appid)))?;
    if appid == 0 {
        return Err(Invalid);
    }
    let name = text(item.get("name"), 500)?;
    let total = int_u32(item.get("playtime_forever"))?;
    let icon = match item.get("img_icon_url") {
        None => String::new(),
        Some(Value::String(s))
            if s.is_empty() || (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            s.to_ascii_lowercase()
        }
        Some(_) => String::new(),
    };
    Ok(Game {
        appid,
        name,
        total,
        icon,
    })
}

/// The reference `_games`: validated games (and, for recent games, their two-week minutes).
fn games(value: &Value, recent: bool) -> R<Vec<(Game, u64)>> {
    let body = value
        .get("response")
        .and_then(Value::as_object)
        .ok_or(Fail::Bad)?;
    let count_name = if recent { "total_count" } else { "game_count" };
    let Some(count) = body.get(count_name) else {
        return Err(SourceError::degraded("steam_library_unavailable").into());
    };
    let count = int_u32(Some(count))?;
    let maximum = if recent {
        MAX_RECENT
    } else {
        MAX_GAMES as usize
    };
    if !recent && count > maximum as u64 {
        return Err(SourceError::degraded("steam_library_limit").into());
    }
    let list = match body.get("games") {
        Some(Value::Array(list)) => list.as_slice(),
        None if count == 0 => &[],
        _ => return Err(Fail::Bad),
    };
    if list.len() > maximum {
        return Err(Fail::Bad);
    }
    if (!recent && count != list.len() as u64)
        || (recent && list.len() as u64 != count.min(maximum as u64))
    {
        return Err(Fail::Bad);
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in list {
        let g = game(item)?;
        if !seen.insert(g.appid) {
            return Err(Fail::Bad);
        }
        let weeks = if recent {
            int_u32(item.get("playtime_2weeks"))?
        } else {
            0
        };
        result.push((g, weeks));
    }
    Ok(result)
}

/// The reference `_summary`: `(gameid, name)` of the game being played, if any.
fn summary(value: &Value, steamid: &str) -> R<Option<(u64, String)>> {
    let players = value
        .get("response")
        .and_then(|r| r.get("players"))
        .and_then(Value::as_array)
        .ok_or(Fail::Bad)?;
    if players.len() > 1 {
        return Err(Fail::Bad);
    }
    let Some(player) = players.first() else {
        return Err(SourceError::degraded("steam_profile_missing").into());
    };
    let player = player.as_object().ok_or(Fail::Bad)?;
    if player.get("steamid").ok_or(Fail::Bad)? != &Value::from(steamid) {
        return Err(Fail::Bad);
    }
    if int_u32(player.get("communityvisibilitystate"))? != 3 {
        return Err(SourceError::degraded("steam_profile_private").into());
    }
    let Some(gameid) = player.get("gameid") else {
        return Ok(None);
    };
    let gameid = integer(Some(gameid), u64::MAX)?;
    // Non-Steam shortcuts have large game IDs and are outside this source's scope.
    if gameid == 0 || gameid > u64::from(u32::MAX) {
        return Ok(None);
    }
    Ok(Some((
        gameid,
        text(Some(player.get("gameextrainfo").ok_or(Fail::Bad)?), 500)?,
    )))
}

fn retry_seconds(header: Option<&str>, now: Utc) -> i64 {
    let seconds = if let Some(n) = header.and_then(py_int) {
        n.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    } else if let Some(at) = header.and_then(crate::superproductivity::http_date) {
        at.micros_since(now) / 1_000_000
    } else {
        60
    };
    seconds.clamp(1, 86_400)
}

fn game_key(appid: u64) -> String {
    format!("{GAME_PREFIX}{appid:010}")
}
fn queue_key(appid: u64) -> String {
    format!("{QUEUE_PREFIX}{appid:010}")
}

// ---- Source ----------------------------------------------------------------------------

/// What a request/check runs against.
struct Env<'a> {
    db: &'a Database,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
    /// Live collector context; `None` for an explicit connection test.
    live: Option<&'a SourceContext>,
    settings: &'a Settings,
}
impl<'a> Env<'a> {
    fn of(ctx: &'a SourceContext) -> Self {
        Self {
            db: &ctx.db,
            transport: &ctx.transport,
            sleep: &ctx.sleep,
            clock: ctx.clock.as_ref(),
            live: Some(ctx),
            settings: &ctx.settings,
        }
    }
    fn now(&self) -> Utc {
        (self.clock)()
    }
}

pub struct Steam {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    http_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
    failures: Mutex<u32>,
    now_game: Mutex<Option<((u64, String), Utc)>>,
    rebaseline: AtomicBool,
}

impl Default for Steam {
    fn default() -> Self {
        Self::new()
    }
}

fn load(db: &Database, key: &str) -> kapi_store::Result<Option<Value>> {
    db.read(|c| c.setting_json(key))
}
fn save(db: &Database, key: &str, value: &Value) -> kapi_store::Result<()> {
    db.transaction(|c| c.put_setting_json(key, value))
}
fn delete_state(c: &Conn<'_>) -> kapi_store::Result<()> {
    c.execute(
        "DELETE FROM settings WHERE key = ? OR key GLOB ? OR key GLOB ?",
        [
            STATE_KEY,
            &format!("{GAME_PREFIX}*"),
            &format!("{QUEUE_PREFIX}*"),
        ],
    )?;
    Ok(())
}
fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}
fn sha_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

impl Steam {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            poll_lock: tokio::sync::Mutex::new(()),
            http_lock: tokio::sync::Mutex::new(()),
            retry_at: Mutex::new(None),
            failures: Mutex::new(0),
            now_game: Mutex::new(None),
            rebaseline: AtomicBool::new(false),
        }
    }
    fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// The reference `_check`.
    fn check(&self, env: &Env<'_>, generation: u64) -> PollResult {
        env.db.read(|_| Ok(()))?;
        if generation != self.gen() {
            return Err(PollError::Suspended);
        }
        if let Some(ctx) = env.live {
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.rebaseline.store(true, Ordering::SeqCst);
                return Err(PollError::Suspended);
            }
        }
        Ok(())
    }

    fn credentials(&self, env: &Env<'_>) -> PollResult<BTreeMap<&'static str, String>> {
        let mut result = BTreeMap::new();
        for (name, key) in SECRETS {
            let value = if env.live.is_none() {
                env.settings.secrets.get(name).cloned()
            } else {
                env.db.secret(key)?.map(|s| s.to_string())
            };
            match value {
                Some(v) => result.insert(name, v),
                None => return Err(SourceError::new("steam_credentials_missing").into()),
            };
        }
        Ok(result)
    }

    async fn request(
        &self,
        env: &Env<'_>,
        kind: &'static str,
        generation: u64,
        params: &[(&str, Value)],
    ) -> R<Value> {
        let path = match kind {
            "owned" => "/IPlayerService/GetOwnedGames/v1/",
            "recent" => "/IPlayerService/GetRecentlyPlayedGames/v1/",
            "summary" => "/ISteamUser/GetPlayerSummaries/v2/",
            _ => "/ISteamUserStats/GetPlayerAchievements/v1/",
        };
        let connection_test = env.live.is_none();
        let _http = self.http_lock.lock().await;
        self.check(env, generation)?;
        if lock(&self.retry_at).is_some_and(|at| env.now() < at) {
            return Err(SourceError::degraded("steam_backoff").into());
        }
        (env.sleep)(1).await;
        self.check(env, generation)?;
        let credentials = self.credentials(env)?;
        let steamid = credentials["steamid64"].clone();
        let mut args = Map::new();
        if kind == "summary" {
            args.insert("steamids".into(), steamid.into());
        } else {
            args.insert("steamid".into(), steamid.into());
            for (k, v) in params {
                args.insert((*k).to_owned(), v.clone());
            }
        }
        let mut url = Url::parse(&format!("{API_ROOT}{path}")).map_err(|_| Fail::Bad)?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("key", &credentials["api_key"]);
            query.append_pair("format", "json");
            if kind == "owned" || kind == "recent" {
                query.append_pair("input_json", &json_text(&Value::Object(args))?);
            } else {
                for (k, v) in &args {
                    query.append_pair(
                        k,
                        &match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        },
                    );
                }
            }
        }
        let agent = format!("kapi/{}", crate::VERSION);
        let request = Request::new(Method::Get, url, &[("user-agent", &agent)]);
        let outcome = exchange(
            env.transport.as_ref(),
            request,
            MAX_RESPONSE_BYTES,
            |status| status == 200 || (status == 400 && kind == "achievements"),
        )
        .await;
        let backoff = |failures: &mut u32| {
            *failures = (*failures + 1).min(10);
            30_i64.saturating_mul(1_i64 << *failures).min(3600)
        };
        let mut failure: Option<SourceError> = None;
        let mut result = None;
        match outcome {
            Err(_) => {
                failure = Some(SourceError::unreachable("steam_unavailable"));
                if !connection_test {
                    self.check(env, generation)?;
                    let seconds = backoff(&mut lock(&self.failures));
                    *lock(&self.retry_at) = env.now().checked_add_seconds(seconds);
                }
            }
            Ok(ex) => {
                let code = ex.status;
                if code == 429 || code >= 500 {
                    if !connection_test {
                        self.check(env, generation)?;
                        let seconds = if code == 429 {
                            let mut f = lock(&self.failures);
                            *f = (*f + 1).min(10);
                            retry_seconds(ex.headers.get("retry-after").as_deref(), env.now())
                        } else {
                            backoff(&mut lock(&self.failures))
                        };
                        *lock(&self.retry_at) = env.now().checked_add_seconds(seconds);
                    }
                    return Err(SourceError::with(
                        if code == 429 {
                            "steam_rate_limited"
                        } else {
                            "steam_unavailable"
                        },
                        code >= 500,
                        code == 429,
                    )
                    .into());
                }
                if code == 401 || code == 403 {
                    return Err(SourceError::new("steam_access_denied").into());
                }
                if code != 200 && !(code == 400 && kind == "achievements") {
                    return Err(SourceError::new("steam_http_error").into());
                }
                match ex.body {
                    Some(Ok(raw)) => match parse_unique(&raw) {
                        Ok(value) if value.is_object() => result = Some(value),
                        _ => failure = Some(invalid_response()),
                    },
                    Some(Err(ReadError::Transport | ReadError::Rejected)) | None => {
                        failure = Some(invalid_response());
                    }
                }
            }
        }
        self.check(env, generation)?;
        match failure {
            Some(failure) => Err(failure.into()),
            None => result.ok_or(Fail::Bad),
        }
    }

    // -- state --------------------------------------------------------------------------

    fn clear_now(&self, ingest: &Ingest) {
        *lock(&self.now_game) = None;
        let _ = ingest.set_now("game", "steam", None);
    }

    /// The reference `_guarded_state`: policy check and state mutation in one transaction (and, via
    /// [`Database::exclusive`], one critical section with the round-is-current check).
    fn guarded_state(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            Ok(Self::guarded_in_tx(ctx, appid, names, writes)?)
        })
    }
    fn guarded_in_tx(
        ctx: &SourceContext,
        appid: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> kapi_store::Result<bool> {
        ctx.db.transaction(|c| {
            let rules = Ingest::store_rules(c)?;
            let probe = [("game", names.to_vec()), ("title", names.to_vec())];
            if matches_rules(&rules, &probe) {
                c.execute(
                    "DELETE FROM settings WHERE key IN (?, ?)",
                    [game_key(appid), queue_key(appid)],
                )?;
                return Ok(false);
            }
            for (key, value) in writes {
                c.put_setting_json(key, value)?;
            }
            Ok(true)
        })
    }
    /// The reference `_submit_guarded`: policy check + submission under one lock.
    fn submit_guarded(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        names: &[String],
        events: &[Event],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            if !Self::guarded_in_tx(ctx, appid, names, &[])? {
                return Ok(false);
            }
            ctx.ingest.submit_events(events)?;
            Ok(true)
        })
    }

    fn set_now(&self, ctx: &SourceContext, live: Option<(u64, String)>) -> R<()> {
        let Some(live) = live else {
            self.clear_now(&ctx.ingest);
            return Ok(());
        };
        let since = {
            let mut now = lock(&self.now_game);
            match now.as_ref() {
                Some((current, since)) if *current == live => *since,
                _ => {
                    let since = ctx.now();
                    *now = Some((live.clone(), since));
                    since
                }
            }
        };
        ctx.ingest.set_now(
            "game",
            "steam",
            Some(&json!({"name": live.1, "since": since.json()})),
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn apply_library(
        &self,
        ctx: &SourceContext,
        games: &[(Game, u64)],
        recent: &BTreeMap<u64, u64>,
        state: &mut Map<String, Value>,
        generation: u64,
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let now = ctx.now();
        if self.rebaseline.swap(false, Ordering::SeqCst) {
            state.insert("library_cursor".into(), 0.into());
            state.insert("rebaseline".into(), true.into());
        }
        let rebaseline = state.get("rebaseline").and_then(Value::as_bool) == Some(true);
        let count: i64 = ctx.db.read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM settings WHERE key GLOB ?",
                [format!("{GAME_PREFIX}*")],
                |r| r.get(0),
            )?
            .unwrap_or(0))
        })?;
        // Steam does not paginate this endpoint. Only retain a bounded selection of
        // references, not a second full library. Resume in AppID order next round.
        let cursor = state
            .get("library_cursor")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut ordered: Vec<&Game> = games.iter().map(|(g, _)| g).collect();
        ordered.sort_by_key(|g| g.appid);
        let mut selected: Vec<&Game> = ordered
            .iter()
            .copied()
            .filter(|g| g.appid > cursor)
            .take(MAX_LIBRARY_BATCH)
            .collect();
        if selected.is_empty() {
            selected = ordered.iter().copied().take(MAX_LIBRARY_BATCH).collect();
        }
        let mut added = 0;
        for g in &selected {
            if load(&ctx.db, &game_key(g.appid))?.is_none()
                && !ctx.ingest.matches_store_rule(&[
                    ("game", vec![g.name.clone()]),
                    ("title", vec![g.name.clone()]),
                ])?
            {
                added += 1;
            }
        }
        if count + added > MAX_GAMES {
            return Err(SourceError::degraded("steam_library_limit").into());
        }
        let identity = kapi_store::device::device_id(&ctx.db)?;
        for item in &selected {
            self.check(&env, generation)?;
            let (appid, name, total, icon) =
                (item.appid, item.name.clone(), item.total, &item.icon);
            let key = game_key(appid);
            let mut previous = load(&ctx.db, &key)?.map(|v| object_of(Some(v)));
            let mut names = vec![name.clone()];
            if let Some(previous) = &previous {
                names.extend(
                    previous
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                );
                let pending = previous.get("pending_event");
                for field in ["title", "subtitle"] {
                    names.extend(
                        pending
                            .and_then(|p| p.get(field))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    );
                }
            }
            if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                continue;
            }
            // A write-ahead event survives a crash between Ingest and state save. Finish it
            // before deriving a later delta, even if Steam advanced again.
            if previous
                .as_ref()
                .is_some_and(|p| p.contains_key("pending_event"))
            {
                if !rebaseline {
                    let pending = previous
                        .as_ref()
                        .and_then(|p| p.get("pending_event"))
                        .cloned();
                    let event = Event::from_value(&pending.ok_or(Fail::Bad)?)?;
                    if !self.submit_guarded(ctx, generation, appid, &names, &[event])? {
                        continue;
                    }
                    self.check(&env, generation)?;
                }
                if let Some(p) = previous.as_mut() {
                    p.remove("pending_event");
                }
                let write = [(
                    key.clone(),
                    Value::Object(previous.clone().unwrap_or_default()),
                )];
                if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                    continue;
                }
            }
            let before = previous
                .as_ref()
                .map(|p| p.get("total").and_then(Value::as_u64).ok_or(Fail::Bad))
                .transpose()?;
            let high = before.map_or(total, |b| b.max(total));
            let paused_gap = match &previous {
                Some(p) => {
                    let observed = p
                        .get("observed_at")
                        .and_then(Value::as_str)
                        .ok_or(Fail::Bad)?
                        .to_owned();
                    ctx.db.read(|c| {
                        Ok(c.one(
                            "SELECT 1 FROM pause_intervals WHERE started_at <= ? \
                             AND (ended_at IS NULL OR ended_at >= ?) LIMIT 1",
                            [now.timestamp(), observed],
                            |_| Ok(()),
                        )?
                        .is_some())
                    })?
                }
                None => false,
            };
            // Queue once for initial import, then only when the high-water counter increases.
            if before.is_none_or(|b| total > b) {
                let qkey = queue_key(appid);
                if load(&ctx.db, &qkey)?.is_none() {
                    let write = [(qkey, json!({"attempt": 0, "retry_at": now.timestamp()}))];
                    if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                        continue;
                    }
                }
            }
            if let Some(b) = before.filter(|b| total > *b && !rebaseline && !paused_gap) {
                let delta = total - b;
                let observed_from = previous
                    .as_ref()
                    .and_then(|p| p.get("observed_at"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let mut meta = json!({
                    "appid": appid, "timing": "estimated", "estimated": true,
                    "observed_from": observed_from, "observed_until": now.timestamp(),
                    "playtime_before_minutes": b, "playtime_after_minutes": total,
                    "offline_or_deck_possible": true,
                });
                if !icon.is_empty() {
                    meta["icon_hash"] = icon.clone().into();
                }
                if let Some(minutes) = recent.get(&appid) {
                    meta["playtime_2weeks_minutes"] = (*minutes).into();
                }
                // An explicit estimate ending at observation time, never a claimed start clock.
                let started = now
                    .checked_add_seconds(-(delta as i64) * 60)
                    .ok_or(Fail::Bad)?;
                let event = Event::from_value(&json!({
                    "kind": "span", "type": "game", "source": "steam",
                    "device_id": identity,
                    "dedup_key": format!("steam:play:{account}:{appid}:{b}:{total}"),
                    "title": name, "started_at": started.json(),
                    "duration_s": delta * 60, "meta": meta,
                }))?;
                let write = [(
                    key.clone(),
                    json!({
                        "total": high, "observed_at": now.timestamp(), "name": name,
                        "appid": appid, "icon_hash": icon, "pending_event": event.to_value(),
                    }),
                )];
                if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                    continue;
                }
                if !self.submit_guarded(ctx, generation, appid, &names, &[event])? {
                    continue;
                }
                self.check(&env, generation)?;
            }
            let write = [(
                key,
                json!({
                    "total": high, "observed_at": now.timestamp(), "name": name,
                    "appid": appid, "icon_hash": icon,
                }),
            )];
            self.guarded_state(ctx, generation, appid, &names, &write)?;
        }
        let last = selected.last().map_or(0, |g| g.appid);
        state.insert("library_cursor".into(), last.into());
        // Keep rebaseline for a whole bounded pass (not just the first batch).
        let more = games.iter().any(|(g, _)| g.appid > last);
        state.insert("rebaseline".into(), (rebaseline && more).into());
        save(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
        Ok(())
    }

    /// The reference `_achievement_entries`.
    fn achievement_entries<'v>(
        value: &'v Value,
        appid: u64,
        now: Utc,
        account: &str,
    ) -> R<&'v Vec<Value>> {
        let stats = value
            .get("playerstats")
            .and_then(Value::as_object)
            .ok_or(Fail::Bad)?;
        if stats.get("success") != Some(&Value::Bool(true)) {
            return Err(SourceError::degraded("steam_achievements_unavailable").into());
        }
        // Bind optional identity fields when present; AppID is fixed by our request.
        if let Some(game_id) = stats.get("gameID") {
            let id = int_u32(Some(game_id))?;
            if id == 0 || id != appid {
                return Err(Fail::Bad);
            }
        }
        if let Some(remote) = stats.get("steamID") {
            if sha_hex(&text(Some(remote), 17)?) != account {
                return Err(Fail::Bad);
            }
        }
        static EMPTY: Vec<Value> = Vec::new();
        let entries = match stats.get("achievements") {
            None => &EMPTY,
            Some(Value::Array(entries)) if entries.len() <= MAX_ACHIEVEMENTS => entries,
            _ => return Err(Fail::Bad),
        };
        let mut seen = HashSet::new();
        for item in entries {
            let item = item.as_object().ok_or(Fail::Bad)?;
            let api_name = text(item.get("apiname"), 200)?;
            let achieved = integer(item.get("achieved"), 1)?;
            if !seen.insert(api_name.clone()) || achieved > 1 {
                return Err(Fail::Bad);
            }
            text(
                Some(item.get("name").unwrap_or(&Value::from(api_name))),
                500,
            )?;
            let unlocked = int_u32(Some(item.get("unlocktime").unwrap_or(&json!(0))))?;
            if unlocked as i64 > now.micros().div_euclid(1_000_000) {
                return Err(Fail::Bad);
            }
        }
        Ok(entries)
    }

    async fn achievements(
        &self,
        ctx: &SourceContext,
        state: &mut Map<String, Value>,
        generation: u64,
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let cursor = state
            .get("achievement_cursor")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let glob = format!("{QUEUE_PREFIX}*");
        let mut rows: Vec<(String, String)> = ctx.db.read(|c| {
            c.all(
                "SELECT key, value_json FROM settings WHERE key GLOB ? AND key > ? \
                 ORDER BY key LIMIT ?",
                (glob.as_str(), cursor.as_str(), MAX_QUEUE_SCAN),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })?;
        if rows.is_empty() && !cursor.is_empty() {
            rows = ctx.db.read(|c| {
                c.all(
                    "SELECT key, value_json FROM settings WHERE key GLOB ? ORDER BY key LIMIT ?",
                    (glob.as_str(), MAX_QUEUE_SCAN),
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })?;
        }
        let mut requested = 0;
        for (key, raw) in rows {
            self.check(&env, generation)?;
            state.insert("achievement_cursor".into(), key.clone().into());
            save(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
            let mut job: Map<String, Value> = serde_json::from_str(&raw)
                .map_err(|_| Fail::Poll(PollError::Other("queue".into())))?;
            let retry_at = job
                .get("retry_at")
                .and_then(Value::as_str)
                .and_then(|t| Utc::parse(t).ok())
                .ok_or_else(|| Fail::Poll(PollError::Other("retry_at".into())))?;
            if retry_at > ctx.now() {
                continue;
            }
            let appid: u64 = key[QUEUE_PREFIX.len()..]
                .parse()
                .map_err(|_| Fail::Poll(PollError::Other("queue key".into())))?;
            let Some(game_state) = load(&ctx.db, &game_key(appid))? else {
                // A process may stop between initial queue and baseline writes. A removed
                // game can leave an orphan; never dereference or request it.
                ctx.db
                    .execute("DELETE FROM settings WHERE key = ?", [&key])?;
                continue;
            };
            let game_name = game_state
                .get("name")
                .and_then(Value::as_str)
                .ok_or(Fail::Bad)?
                .to_owned();
            let names = [game_name.clone()];
            if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                continue;
            }
            requested += 1;
            let request = self
                .request(
                    &env,
                    "achievements",
                    generation,
                    &[("appid", appid.into()), ("l", "english".into())],
                )
                .await;
            let value = match request {
                Ok(value) => value,
                Err(Fail::Bad) => return Err(Fail::Poll(invalid_response().into())),
                Err(other) => return Err(other),
            };
            match Self::achievement_entries(&value, appid, ctx.now(), account) {
                Err(Fail::Bad) => return Err(Fail::Poll(invalid_response().into())),
                Err(Fail::Poll(PollError::Source(e)))
                    if e.reason == "steam_achievements_unavailable" =>
                {
                    let attempt =
                        (job.get("attempt").and_then(Value::as_i64).unwrap_or(0) + 1).min(10);
                    job.insert("attempt".into(), attempt.into());
                    let wait = 86_400.min(300 * (1_i64 << attempt));
                    let retry = ctx.now().checked_add_seconds(wait).ok_or(Fail::Bad)?;
                    job.insert("retry_at".into(), retry.timestamp().into());
                    self.guarded_state(
                        ctx,
                        generation,
                        appid,
                        &names,
                        &[(key.clone(), Value::Object(job))],
                    )?;
                }
                Err(other) => return Err(other),
                Ok(entries) => {
                    self.check(&env, generation)?;
                    if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                        continue;
                    }
                    self.import_achievements(ctx, generation, appid, &game_name, entries, account)?;
                    self.check(&env, generation)?;
                    ctx.db
                        .execute("DELETE FROM settings WHERE key = ?", [&key])?;
                }
            }
            if requested >= MAX_ACHIEVEMENT_REQUESTS {
                break;
            }
        }
        Ok(())
    }

    fn import_achievements(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        game_name: &str,
        entries: &[Value],
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let names = [game_name.to_owned()];
        let identity = kapi_store::device::device_id(&ctx.db)?;
        let mut batch: Vec<Event> = Vec::new();
        let mut stopped = false;
        for item in entries {
            let unlocked = int_u32(Some(item.get("unlocktime").unwrap_or(&json!(0))))?;
            // Old APIs sometimes report achieved=1 with no date. Never invent one.
            if integer(item.get("achieved"), 1)? == 0 || unlocked == 0 {
                continue;
            }
            let api_name = item["apiname"].as_str().ok_or(Fail::Bad)?;
            let digest = sha_hex(api_name);
            let title = item.get("name").and_then(Value::as_str).unwrap_or(api_name);
            let at = Utc::from_unix_seconds(unlocked as i64).ok_or(Fail::Bad)?;
            batch.push(Event::from_value(&json!({
                "kind": "instant", "type": "achievement", "source": "steam",
                "device_id": identity,
                "dedup_key": format!("steam:achievement:{account}:{appid}:{digest}"),
                "title": title, "subtitle": game_name, "started_at": at.json(),
                "meta": {"appid": appid, "achievement_id": api_name, "game": game_name},
            }))?);
            if batch.len() == EVENT_BATCH {
                self.check(&env, generation)?;
                if !self.submit_guarded(ctx, generation, appid, &names, &batch)? {
                    stopped = true;
                    break;
                }
                batch.clear();
            }
        }
        let _ = stopped;
        if !batch.is_empty() {
            self.check(&env, generation)?;
            self.submit_guarded(ctx, generation, appid, &names, &batch)?;
        }
        Ok(())
    }

    async fn collect(&self, ctx: &SourceContext) -> R<()> {
        let generation = self.gen();
        let env = Env::of(ctx);
        self.check(&env, generation)?;
        let steamid = self
            .credentials(&env)?
            .remove("steamid64")
            .unwrap_or_default();
        let account = sha_hex(&steamid);
        let value = self.request(&env, "summary", generation, &[]).await?;
        let live = summary(&value, &steamid)?;
        self.check(&env, generation)?;
        self.set_now(ctx, live)?;
        let owned = games(
            &self
                .request(
                    &env,
                    "owned",
                    generation,
                    &[
                        ("include_appinfo", true.into()),
                        ("include_played_free_games", true.into()),
                    ],
                )
                .await?,
            false,
        )?;
        let recent_games = games(
            &self
                .request(&env, "recent", generation, &[("count", MAX_RECENT.into())])
                .await?,
            true,
        )?;
        let recent: BTreeMap<u64, u64> = recent_games
            .iter()
            .map(|(g, weeks)| (g.appid, *weeks))
            .collect();
        self.check(&env, generation)?;
        let mut state = object_of(load(&ctx.db, STATE_KEY)?);
        self.apply_library(ctx, &owned, &recent, &mut state, generation, &account)?;
        self.achievements(ctx, &mut state, generation, &account)
            .await?;
        self.check(&env, generation)?;
        let pending = ctx.db.read(|c| {
            Ok(c.one(
                "SELECT 1 FROM settings WHERE key GLOB ? LIMIT 1",
                [format!("{QUEUE_PREFIX}*")],
                |_| Ok(()),
            )?
            .is_some())
        })?;
        *lock(&self.failures) = 0;
        let status = SourceStatus::new(
            "steam",
            true,
            if pending { State::Degraded } else { State::Ok },
        )
        .last_sync(ctx.now());
        ctx.publish(if pending {
            status.reason("steam_achievement_import_pending")
        } else {
            status
        });
        Ok(())
    }
}

impl Source for Steam {
    fn name(&self) -> &'static str {
        "steam"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["api_key", "steamid64"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "steam_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "api_key", "steamid64", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let poll = f.integer("poll_seconds", 300, 60, 3600)?;
        let mut settings = Settings::default();
        settings.values.insert("enabled".into(), enabled.into());
        settings.values.insert("poll_seconds".into(), poll.into());
        for name in ["api_key", "steamid64"] {
            let Some(value) = f.secret(name)? else {
                continue;
            };
            let ascii_digits = value.bytes().all(|b| b.is_ascii_digit());
            let ok = if name == "api_key" {
                value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
            } else {
                value.len() == 17 && ascii_digits
            };
            if !ok {
                return Err(err(if name == "api_key" {
                    "Geçersiz Steam API anahtarı"
                } else {
                    "Geçersiz SteamID64"
                }));
            }
            if name == "steamid64" {
                // Public universe, individual desktop account (not clan/lobby IDs).
                let number: u64 = value.parse().map_err(|_| err("Geçersiz SteamID64"))?;
                if number >> 32 != 0x0110_0001 || number & 0xFFFF_FFFF == 0 {
                    return Err(err("Geçersiz SteamID64"));
                }
            }
            settings.secrets.insert(name.into(), value);
        }
        Ok(settings)
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        for (name, key) in SECRETS {
            values.insert(format!("{name}_set"), db.has_secret(key)?.into());
        }
        Ok(Value::Object(values))
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let changed_account = new.secrets.get("steamid64").is_some_and(|id| {
            c.secret(SECRETS[1].1)
                .ok()
                .flatten()
                .map(|s| s.to_string())
                .as_deref()
                != Some(id.as_str())
        });
        if changed_account {
            delete_state(c)?;
        }
        for (name, key) in SECRETS {
            if let Some(value) = new.secrets.remove(name) {
                c.set_secret(key, &value)?;
            }
        }
        if old.enabled() != new.enabled() {
            let mut state = object_of(c.setting_json(STATE_KEY)?);
            state.insert("rebaseline".into(), true.into());
            state.insert("library_cursor".into(), 0.into());
            c.put_setting_json(STATE_KEY, &Value::Object(state))?;
        }
        *lock(&self.retry_at) = None;
        *lock(&self.failures) = 0;
        *lock(&self.now_game) = None;
        Ok(ConfigureEffects::default())
    }

    fn clear_now(&self, ingest: &Ingest) {
        Steam::clear_now(self, ingest);
    }

    fn purge(&self, db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("steam")?;
        db.transaction(delete_state_tx)?;
        Steam::clear_now(self, ingest);
        Ok(count)
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            match self.collect(ctx).await {
                Ok(()) => Ok(()),
                Err(Fail::Bad) => {
                    Steam::clear_now(self, &ctx.ingest);
                    Err(invalid_response().into())
                }
                Err(Fail::Poll(e @ (PollError::Suspended | PollError::Source(_)))) => {
                    Steam::clear_now(self, &ctx.ingest);
                    Err(e)
                }
                Err(Fail::Poll(other)) => Err(other),
            }
        })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let generation = self.gen();
            let env = Env {
                db: &ctx.db,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock: ctx.clock.as_ref(),
                live: None,
                settings: &ctx.settings,
            };
            let outcome: R<Value> = async {
                let steamid = self
                    .credentials(&env)?
                    .remove("steamid64")
                    .unwrap_or_default();
                let live = summary(
                    &self.request(&env, "summary", generation, &[]).await?,
                    &steamid,
                )?;
                let owned = games(
                    &self
                        .request(
                            &env,
                            "owned",
                            generation,
                            &[
                                ("include_appinfo", true.into()),
                                ("include_played_free_games", true.into()),
                            ],
                        )
                        .await?,
                    false,
                )?;
                Ok(json!({
                    "ok": true, "reason": null, "library_visible": true,
                    "game_count": owned.len(), "now_playing": live.is_some(),
                }))
            }
            .await;
            let reason = match outcome {
                Ok(value) => return Ok(value),
                Err(Fail::Poll(PollError::Source(e))) => e.reason,
                Err(Fail::Bad) => "steam_invalid_response".to_owned(),
                Err(Fail::Poll(other)) => return Err(other.into()),
            };
            Ok(json!({
                "ok": false, "reason": reason, "library_visible": false,
                "game_count": null, "now_playing": false,
            }))
        })
    }

    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.rebaseline.store(true, Ordering::SeqCst);
            Steam::clear_now(self, &ctx.ingest);
        })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { Steam::clear_now(self, &ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { Steam::clear_now(self, &ctx.ingest) })
    }
}

fn delete_state_tx(c: &Conn<'_>) -> kapi_store::Result<()> {
    delete_state(c)
}
