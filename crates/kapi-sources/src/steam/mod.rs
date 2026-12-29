//! Public Steam Web API collector. Cumulative play counters are
//! never session clocks: a delta is an explicit estimate ending at observation time.
//!
//! F07: a never-store rule on a game or title removes that game's state under the same
//! lock as the policy check, and a paused / disabled / re-enabled collector re-baselines
//! instead of turning the gap into a play span. Every state/ingest write that depends on
//! "this round is still current" is one critical section ([`Database::exclusive`]) with its
//! readiness check, so purge / credential change / stop cannot be overtaken by a response
//! that was already in flight.
mod collect;
mod parse;
#[cfg(test)]
mod tests;

use crate::common::Invalid;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, BoxFuture, Method, ReadError, Request, Transport};
use crate::json::parse_unique;
use crate::settings::{err, Fields, Settings};
use crate::source::{ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext};
use kapi_model::{json_text, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use parse::{games, retry_seconds, summary};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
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
            Ingest::clear_source_state_in(c, "steam")?;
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

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("steam")?;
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
