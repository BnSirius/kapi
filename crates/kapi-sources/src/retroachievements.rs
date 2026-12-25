//! Read-only RetroAchievements Web API collector (recently played games + earned achievements).
//!
//! Cloud collector: transferable and eligible for the server role (no desktop state).
//! Every state and ingest write that depends on the round still being current runs inside a
//! single [`Database::exclusive`] critical section with the never-store policy check, so a
//! concurrent purge, credential change, pause or stop cannot be overtaken by an in-flight
//! response.
use crate::common::Invalid;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, py_int, BoxFuture, Method, ReadError, Request, Transport};
use crate::json::parse_unique;
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{casefold, py_len, py_strip, Event, Utc};
use kapi_store::ingest::{matches_rules, Ingest};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const STATE_KEY: &str = "source:retroachievements:state";
pub const GAME_PREFIX: &str = "source:retroachievements:game:";
pub const SECRET_NAME: &str = "source:retroachievements:api_key";

const API_ROOT: &str = "https://retroachievements.org/API";
const MAX_RECENT: usize = 50;
const MAX_ACHIEVEMENTS: usize = 5_000;
const MAX_PROGRESS_REQUESTS: usize = 3;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const EVENT_BATCH: usize = 100;
const ROUND_TIMEOUT: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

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
    SourceError::new("retroachievements_invalid_response")
}

fn game_key(game_id: u64) -> String {
    format!("{GAME_PREFIX}{game_id:010}")
}

fn sha_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn load(db: &Database, key: &str) -> kapi_store::Result<Option<Value>> {
    db.read(|c| c.setting_json(key))
}

fn save(db: &Database, key: &str, value: &Value) -> kapi_store::Result<()> {
    db.transaction(|c| c.put_setting_json(key, value))
}

fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

// ---- wire parsing ----------------------------------------------------------------------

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

fn optional_count(value: Option<&Value>) -> Result<u64, Invalid> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(v) => integer(Some(v), 100_000),
    }
}

fn required_text(value: Option<&Value>, maximum: usize) -> Result<String, Invalid> {
    let s = value.and_then(Value::as_str).ok_or(Invalid)?;
    let stripped = py_strip(s);
    if stripped.is_empty() || py_len(s) > maximum {
        return Err(Invalid);
    }
    Ok(stripped.to_owned())
}

fn optional_text(value: Option<&Value>, maximum: usize) -> Result<String, Invalid> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) if py_len(s) <= maximum => Ok(py_strip(s).to_owned()),
        Some(_) => Err(Invalid),
    }
}

/// RetroAchievements timestamps arrive as `"YYYY-MM-DD HH:MM:SS"` (UTC) or ISO-8601 UTC.
fn parse_ra_time(value: Option<&Value>) -> Result<Utc, Invalid> {
    let raw = value.and_then(Value::as_str).ok_or(Invalid)?;
    let text = py_strip(raw);
    if text.is_empty() || text.len() > 40 || text.starts_with("0000-00-00") {
        return Err(Invalid);
    }
    if text.len() == 19 && text.as_bytes().get(10) == Some(&b' ') {
        let iso = format!("{}T{}Z", &text[..10], &text[11..]);
        Utc::parse(&iso).map_err(|_| Invalid)
    } else {
        Utc::parse(text).map_err(|_| Invalid)
    }
}

fn parse_optional_ra_time(value: Option<&Value>) -> Result<Option<Utc>, Invalid> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if py_strip(s).is_empty() => Ok(None),
        Some(v) => parse_ra_time(Some(v)).map(Some),
    }
}

#[derive(Debug, Clone)]
struct RecentGame {
    game_id: u64,
    title: String,
    console: String,
    last_played: Utc,
    num_achieved: u64,
    num_possible: u64,
}

fn parse_recent_games(value: &Value) -> Result<Vec<RecentGame>, Invalid> {
    let list = value.as_array().ok_or(Invalid)?;
    if list.len() > MAX_RECENT {
        return Err(Invalid);
    }
    let mut seen = HashSet::new();
    let mut games = Vec::with_capacity(list.len());
    for item in list {
        let obj = item.as_object().ok_or(Invalid)?;
        let game_id = integer(obj.get("GameID"), u64::from(u32::MAX))?;
        if game_id == 0 || !seen.insert(game_id) {
            return Err(Invalid);
        }
        let title = required_text(obj.get("Title"), 500)?;
        let console = optional_text(obj.get("ConsoleName"), 200)?;
        let last_played = parse_ra_time(obj.get("LastPlayed"))?;
        let softcore = optional_count(obj.get("NumAchieved"))?;
        let hardcore = optional_count(obj.get("NumAchievedHardcore"))?;
        let num_achieved = softcore.max(hardcore);
        let num_possible = optional_count(obj.get("NumPossibleAchievements"))?;
        if let Some(icon) = obj.get("ImageIcon") {
            let _ = optional_text(Some(icon), 256)?;
        }
        games.push(RecentGame {
            game_id,
            title,
            console,
            last_played,
            num_achieved,
            num_possible,
        });
    }
    Ok(games)
}

#[derive(Debug, Clone)]
struct EarnedAchievement {
    id: u64,
    title: String,
    points: u64,
    hardcore: bool,
    earned_at: Utc,
}

fn parse_game_progress(
    value: &Value,
    expected_game_id: u64,
) -> Result<Vec<EarnedAchievement>, Invalid> {
    let obj = value.as_object().ok_or(Invalid)?;
    if let Some(id_val) = obj.get("ID").filter(|v| !v.is_null()) {
        let id = integer(Some(id_val), u64::from(u32::MAX))?;
        if id != expected_game_id {
            return Err(Invalid);
        }
    }
    let entries: Vec<&Value> = match obj.get("Achievements") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) if arr.is_empty() => Vec::new(),
        Some(Value::Object(map)) if map.len() <= MAX_ACHIEVEMENTS => map.values().collect(),
        _ => return Err(Invalid),
    };
    let mut seen = HashSet::new();
    let mut earned = Vec::new();
    for entry in entries {
        let item = entry.as_object().ok_or(Invalid)?;
        let id = integer(item.get("ID"), u64::from(u32::MAX))?;
        if id == 0 || !seen.insert(id) {
            return Err(Invalid);
        }
        let title = required_text(item.get("Title"), 500)?;
        let points = optional_count(item.get("Points"))?;
        let hc_at = parse_optional_ra_time(item.get("DateEarnedHardcore"))?;
        let sc_at = parse_optional_ra_time(item.get("DateEarned"))?;
        let (earned_at, hardcore) = match (hc_at, sc_at) {
            (Some(at), _) => (at, true),
            (None, Some(at)) => (at, false),
            (None, None) => continue,
        };
        earned.push(EarnedAchievement {
            id,
            title,
            points,
            hardcore,
            earned_at,
        });
    }
    earned.sort_by_key(|a| a.id);
    Ok(earned)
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

// ---- Source ----------------------------------------------------------------------------

struct Env<'a> {
    db: &'a Database,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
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

pub struct RetroAchievements {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    http_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
    failures: Mutex<u32>,
    rebaseline: AtomicBool,
}

impl Default for RetroAchievements {
    fn default() -> Self {
        Self::new()
    }
}

impl RetroAchievements {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            poll_lock: tokio::sync::Mutex::new(()),
            http_lock: tokio::sync::Mutex::new(()),
            retry_at: Mutex::new(None),
            failures: Mutex::new(0),
            rebaseline: AtomicBool::new(false),
        }
    }

    fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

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

    fn credentials(&self, env: &Env<'_>) -> PollResult<(String, String)> {
        let username = env.settings.str("username").to_owned();
        if username.is_empty() {
            return Err(SourceError::new("retroachievements_credentials_missing").into());
        }
        let api_key = match (env.live.is_none(), env.settings.secrets.get("api_key")) {
            (true, Some(candidate)) => Some(candidate.clone()),
            _ => env.db.secret(SECRET_NAME)?.map(|s| s.to_string()),
        };
        let Some(api_key) = api_key else {
            return Err(SourceError::new("retroachievements_credentials_missing").into());
        };
        Ok((username, api_key))
    }

    async fn request(
        &self,
        env: &Env<'_>,
        endpoint: &str,
        generation: u64,
        params: &[(&str, String)],
    ) -> R<Value> {
        let connection_test = env.live.is_none();
        let _http = self.http_lock.lock().await;
        self.check(env, generation)?;
        if !connection_test && lock(&self.retry_at).is_some_and(|at| env.now() < at) {
            return Err(SourceError::degraded("retroachievements_backoff").into());
        }
        (env.sleep)(1).await;
        self.check(env, generation)?;
        let (username, api_key) = self.credentials(env)?;
        let mut url = Url::parse(&format!("{API_ROOT}/{endpoint}")).map_err(|_| Fail::Bad)?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("u", &username);
            query.append_pair("y", &api_key);
            for (k, v) in params {
                query.append_pair(k, v);
            }
        }
        let agent = format!("kapi/{}", crate::VERSION);
        let request = Request::new(Method::Get, url, &[("user-agent", &agent)]);
        let outcome = exchange(
            env.transport.as_ref(),
            request,
            MAX_RESPONSE_BYTES,
            |status| status == 200,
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
                failure = Some(SourceError::unreachable("retroachievements_unavailable"));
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
                            "retroachievements_rate_limited"
                        } else {
                            "retroachievements_unavailable"
                        },
                        code >= 500,
                        code == 429,
                    )
                    .into());
                }
                if code == 401 || code == 403 {
                    return Err(SourceError::new("retroachievements_access_denied").into());
                }
                if code != 200 {
                    return Err(SourceError::new("retroachievements_http_error").into());
                }
                match ex.body {
                    Some(Ok(raw)) => match parse_unique(&raw) {
                        Ok(value) => result = Some(value),
                        Err(()) => failure = Some(invalid_response()),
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

    // ---- guarded state & ingest --------------------------------------------------------

    fn guarded_in_tx(
        ctx: &SourceContext,
        game_id: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> kapi_store::Result<bool> {
        ctx.db.transaction(|c| {
            let rules = Ingest::store_rules(c)?;
            let probe = [("game", names.to_vec()), ("title", names.to_vec())];
            if matches_rules(&rules, &probe) {
                c.delete_setting(&game_key(game_id))?;
                return Ok(false);
            }
            for (key, value) in writes {
                c.put_setting_json(key, value)?;
            }
            Ok(true)
        })
    }

    fn guarded_state(
        &self,
        ctx: &SourceContext,
        generation: u64,
        game_id: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            Ok(Self::guarded_in_tx(ctx, game_id, names, writes)?)
        })
    }

    fn submit_guarded(
        &self,
        ctx: &SourceContext,
        generation: u64,
        game_id: u64,
        names: &[String],
        events: &[Event],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            if !Self::guarded_in_tx(ctx, game_id, names, &[])? {
                return Ok(false);
            }
            ctx.ingest.submit_events(events)?;
            Ok(true)
        })
    }

    fn game_state_json(game: &RecentGame, achievements_synced: u64) -> Value {
        json!({
            "game_id": game.game_id,
            "last_played": game.last_played.timestamp(),
            "num_achieved": game.num_achieved,
            "achievements_synced": achievements_synced,
            "title": game.title,
            "console": game.console,
        })
    }

    async fn collect(&self, ctx: &SourceContext) -> R<()> {
        let generation = self.gen();
        let env = Env::of(ctx);
        self.check(&env, generation)?;
        let (username, _) = self.credentials(&env)?;
        let account = sha_hex(&casefold(&username));
        let identity = kapi_store::device::device_id(&ctx.db)?;

        let raw_recent = self
            .request(
                &env,
                "API_GetUserRecentlyPlayedGames.php",
                generation,
                &[("c", MAX_RECENT.to_string())],
            )
            .await?;
        let recent = parse_recent_games(&raw_recent)?;
        self.check(&env, generation)?;

        let mut state = object_of(load(&ctx.db, STATE_KEY)?);
        if self.rebaseline.swap(false, Ordering::SeqCst) {
            state.insert("rebaseline".into(), true.into());
        }
        let rebaseline = state.get("rebaseline").and_then(Value::as_bool) == Some(true);

        let mut need_progress: Vec<(RecentGame, Vec<String>, u64)> = Vec::new();

        for game in &recent {
            self.check(&env, generation)?;
            let key = game_key(game.game_id);
            let previous = load(&ctx.db, &key)?.map(|v| object_of(Some(v)));
            let mut names = vec![game.title.clone()];
            if let Some(prev) = &previous {
                if let Some(old_title) = prev.get("title").and_then(Value::as_str) {
                    if !old_title.is_empty() && old_title != game.title {
                        names.push(old_title.to_owned());
                    }
                }
            }
            if !self.guarded_state(ctx, generation, game.game_id, &names, &[])? {
                continue;
            }
            let prev_last_played = previous
                .as_ref()
                .and_then(|p| p.get("last_played").and_then(Value::as_str))
                .and_then(|s| Utc::parse(s).ok());
            let prev_synced = previous
                .as_ref()
                .and_then(|p| {
                    p.get("achievements_synced")
                        .or_else(|| p.get("num_achieved"))
                        .and_then(Value::as_u64)
                })
                .unwrap_or(0);

            let advanced = prev_last_played.is_none_or(|prev| game.last_played > prev);
            if advanced && !rebaseline {
                let subtitle = if game.console.is_empty() {
                    Value::Null
                } else {
                    Value::String(game.console.clone())
                };
                let play_event = Event::from_value(&json!({
                    "kind": "instant",
                    "type": "game",
                    "source": "retroachievements",
                    "device_id": identity,
                    "dedup_key": format!(
                        "retroachievements:play:{account}:{}:{}",
                        game.game_id,
                        game.last_played.json()
                    ),
                    "title": game.title,
                    "subtitle": subtitle,
                    "started_at": game.last_played.json(),
                    "meta": {
                        "ra_game_id": game.game_id,
                        "console": game.console,
                        "num_achieved": game.num_achieved,
                        "num_possible": game.num_possible,
                    },
                }))?;
                if !self.submit_guarded(ctx, generation, game.game_id, &names, &[play_event])? {
                    continue;
                }
            }

            let synced = if rebaseline {
                game.num_achieved
            } else {
                prev_synced.min(game.num_achieved)
            };
            let write = [(key, Self::game_state_json(game, synced))];
            if !self.guarded_state(ctx, generation, game.game_id, &names, &write)? {
                continue;
            }

            if !rebaseline && game.num_achieved > synced {
                need_progress.push((game.clone(), names, synced));
            }
        }

        let mut progress_fetched = 0usize;
        let mut remaining_pending = false;
        for (game, names, _synced) in need_progress {
            if progress_fetched >= MAX_PROGRESS_REQUESTS {
                remaining_pending = true;
                break;
            }
            self.check(&env, generation)?;
            if !self.guarded_state(ctx, generation, game.game_id, &names, &[])? {
                continue;
            }
            progress_fetched += 1;
            let raw_progress = self
                .request(
                    &env,
                    "API_GetGameInfoAndUserProgress.php",
                    generation,
                    &[("g", game.game_id.to_string())],
                )
                .await?;
            let achievements = parse_game_progress(&raw_progress, game.game_id)?;
            self.check(&env, generation)?;

            let mut blocked = false;
            let mut batch: Vec<Event> = Vec::new();
            for ach in achievements {
                let event = Event::from_value(&json!({
                    "kind": "instant",
                    "type": "achievement",
                    "source": "retroachievements",
                    "device_id": identity,
                    "dedup_key": format!(
                        "retroachievements:ach:{account}:{}:{}",
                        game.game_id,
                        ach.id
                    ),
                    "title": ach.title,
                    "subtitle": game.title,
                    "started_at": ach.earned_at.json(),
                    "meta": {
                        "game": game.title,
                        "ra_game_id": game.game_id,
                        "achievement_id": ach.id,
                        "points": ach.points,
                        "hardcore": ach.hardcore,
                        "console": game.console,
                    },
                }))?;
                batch.push(event);
                if batch.len() == EVENT_BATCH {
                    if !self.submit_guarded(ctx, generation, game.game_id, &names, &batch)? {
                        blocked = true;
                        break;
                    }
                    batch.clear();
                }
            }
            if !blocked
                && !batch.is_empty()
                && !self.submit_guarded(ctx, generation, game.game_id, &names, &batch)?
            {
                blocked = true;
            }
            if !blocked {
                let write = [(
                    game_key(game.game_id),
                    Self::game_state_json(&game, game.num_achieved),
                )];
                self.guarded_state(ctx, generation, game.game_id, &names, &write)?;
            }
        }

        self.check(&env, generation)?;
        state.insert("rebaseline".into(), false.into());
        save(&ctx.db, STATE_KEY, &Value::Object(state))?;
        *lock(&self.failures) = 0;

        let status = SourceStatus::new(
            "retroachievements",
            true,
            if remaining_pending {
                State::Degraded
            } else {
                State::Ok
            },
        )
        .last_sync(ctx.now());
        ctx.publish(if remaining_pending {
            status.reason("retroachievements_progress_pending")
        } else {
            status
        });
        Ok(())
    }
}

impl Source for RetroAchievements {
    fn name(&self) -> &'static str {
        "retroachievements"
    }

    fn test_fields(&self) -> &'static [&'static str] {
        &["username", "api_key"]
    }

    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }

    fn failure_reason(&self) -> &'static str {
        "retroachievements_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "username", "api_key", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let username = f.string("username", "", 64)?;
        if !username.is_empty()
            && (!(1..=64).contains(&py_len(&username))
                || !username.is_ascii()
                || username
                    .bytes()
                    .any(|b| !(b.is_ascii_alphanumeric() || b == b'_')))
        {
            return Err(err("Geçersiz RetroAchievements kullanıcı adı"));
        }
        let api_key = f.secret("api_key")?;
        if let Some(key) = &api_key {
            if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| (0x21..=0x7e).contains(&b))
            {
                return Err(err("Geçersiz RetroAchievements API anahtarı"));
            }
        }
        let poll = f.integer("poll_seconds", 300, 60, 86_400)?;
        if enabled && username.is_empty() {
            return Err(err("RetroAchievements kullanıcı adı gerekli"));
        }
        let mut settings = Settings::default();
        settings.values.insert("enabled".into(), enabled.into());
        settings.values.insert("username".into(), username.into());
        settings.values.insert("poll_seconds".into(), poll.into());
        if let Some(key) = api_key {
            settings.secrets.insert("api_key".into(), key);
        }
        Ok(settings)
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert("api_key_set".into(), db.has_secret(SECRET_NAME)?.into());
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
        let changed_account = !old.str("username").is_empty()
            && casefold(old.str("username")) != casefold(new.str("username"));
        if changed_account {
            Ingest::clear_source_state_in(c, "retroachievements")?;
        }
        if let Some(key) = new.secrets.remove("api_key") {
            c.set_secret(SECRET_NAME, &key)?;
        }
        if old.enabled() && !new.enabled() {
            let mut state = object_of(c.setting_json(STATE_KEY)?);
            state.insert("rebaseline".into(), true.into());
            c.put_setting_json(STATE_KEY, &Value::Object(state))?;
        }
        *lock(&self.retry_at) = None;
        *lock(&self.failures) = 0;
        Ok(ConfigureEffects::default())
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("retroachievements")?;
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
                Err(Fail::Bad) => Err(invalid_response().into()),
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
                let raw = self
                    .request(
                        &env,
                        "API_GetUserRecentlyPlayedGames.php",
                        generation,
                        &[("c", "5".into())],
                    )
                    .await?;
                let games = parse_recent_games(&raw)?;
                let latest = games.iter().map(|g| g.last_played).max();
                Ok(json!({
                    "ok": true,
                    "reason": null,
                    "has_history": !games.is_empty(),
                    "latest_at": latest.map(Utc::timestamp),
                }))
            }
            .await;
            let reason = match outcome {
                Ok(value) => return Ok(value),
                Err(Fail::Poll(PollError::Source(e))) => e.reason,
                Err(Fail::Bad) => "retroachievements_invalid_response".to_owned(),
                Err(Fail::Poll(other)) => return Err(other.into()),
            };
            Ok(json!({
                "ok": false,
                "reason": reason,
                "has_history": false,
                "latest_at": null,
            }))
        })
    }

    fn paused<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.rebaseline.store(true, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ra_timestamps_accept_space_and_iso_utc_and_reject_zero_dates() {
        let a = parse_ra_time(Some(&json!("2026-11-15 12:30:00"))).unwrap();
        let b = parse_ra_time(Some(&json!("2026-11-15T12:30:00Z"))).unwrap();
        assert_eq!(a, b);
        assert!(parse_ra_time(Some(&json!("0000-00-00 00:00:00"))).is_err());
        assert!(parse_ra_time(Some(&json!(""))).is_err());
        assert!(parse_ra_time(Some(&json!("not-a-date"))).is_err());
    }

    #[test]
    fn progress_parser_prefers_hardcore_and_handles_empty_array() {
        let empty = json!({"ID": 100, "Achievements": []});
        assert!(parse_game_progress(&empty, 100).unwrap().is_empty());

        let filled = json!({
            "ID": 100,
            "Achievements": {
                "10": {"ID": 10, "Title": "Soft", "Points": 5, "DateEarned": "2026-11-15 10:00:00"},
                "11": {"ID": 11, "Title": "Hard", "Points": 25, "DateEarned": "2026-11-15 10:00:00", "DateEarnedHardcore": "2026-11-15 11:00:00"},
                "12": {"ID": 12, "Title": "Locked", "Points": 50}
            }
        });
        let got = parse_game_progress(&filled, 100).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].id, got[0].hardcore, got[0].points), (10, false, 5));
        assert_eq!((got[1].id, got[1].hardcore, got[1].points), (11, true, 25));
    }
}
