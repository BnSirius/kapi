//! Trakt v2: OAuth device flow, token refresh, history/ratings/watchlist sweeps, show
//! progress and "watching now". All HTTP is bounded (F09) and all
//! collected data passes through [`Ingest`](kapi_store::ingest::Ingest).
//!
//! Lifecycle guard: every write that depends on "the source is still current" runs inside
//! [`Database::exclusive`] together with its readiness check, so a purge, credential change,
//! disconnect, pause or disable that happens while a response is in flight is observed before
//! the write (the invalidating change takes the same gate).
mod auth;
mod client;
mod collect;
mod parse;
#[cfg(test)]
mod tests;

use crate::backfill;
use crate::common::{load_state, Invalid};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::BoxFuture;
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State,
};
use auth::Auth;
use client::{Call, Env, Inner};
use kapi_model::Utc;
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use parse::credential;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const STATE_KEY: &str = "source:trakt:state";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_LIMIT: usize = 100;
const MAX_PAGES: i128 = 100_000;
const PAGES_PER_ROUND: usize = 2;
const ROUND_TIMEOUT: Duration = Duration::from_secs(30);
const SECRET_ID: &str = "trakt:client_id";
const SECRET_SECRET: &str = "trakt:client_secret";
const SECRET_OAUTH: &str = "trakt:oauth";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The reference `_invalid()`: anything the remote sent that does not validate.
fn invalid() -> PollError {
    SourceError::unreachable("trakt_unavailable").into()
}
impl From<Invalid> for TraktError {
    fn from(_: Invalid) -> Self {
        TraktError(invalid())
    }
}
/// A [`PollError`] that also absorbs response-validation failures (`?` on [`Check`]).
struct TraktError(PollError);
impl From<PollError> for TraktError {
    fn from(e: PollError) -> Self {
        Self(e)
    }
}
impl From<kapi_store::Error> for TraktError {
    fn from(e: kapi_store::Error) -> Self {
        Self(e.into())
    }
}
impl From<kapi_model::ModelError> for TraktError {
    fn from(e: kapi_model::ModelError) -> Self {
        Self(e.into())
    }
}
impl From<SourceError> for TraktError {
    fn from(e: SourceError) -> Self {
        Self(e.into())
    }
}
type TResult<T> = Result<T, TraktError>;

pub struct Trakt {
    inner: Arc<Inner>,
}

impl Default for Trakt {
    fn default() -> Self {
        Self::new()
    }
}
impl Trakt {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                generation: AtomicU64::new(0),
                http_lock: tokio::sync::Mutex::new(()),
                requested: AtomicBool::new(false),
                retry_at: Mutex::new(None),
                auth: Mutex::new(Auth::new()),
            }),
        }
    }

    /// Persist an OAuth token response (the golden harness seeds a stored token with it).
    pub fn store_token(&self, ctx: &SourceContext, raw: &Value) -> PollResult {
        self.inner.store_token(&Env::of(ctx), raw).map_err(|e| e.0)
    }
}

fn state_map(db: &Database) -> PollResult<Map<String, Value>> {
    match load_state(db, STATE_KEY)? {
        None => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(PollError::Other("state".into())),
    }
}
fn oauth(db: &Database) -> PollResult<Option<Map<String, Value>>> {
    match db.secret(SECRET_OAUTH)? {
        None => Ok(None),
        Some(secret) => match serde_json::from_str::<Value>(&secret) {
            Ok(Value::Object(map)) => Ok(Some(map)),
            _ => Err(PollError::Other("oauth".into())),
        },
    }
}
fn oauth_expiry(oauth: &Map<String, Value>) -> PollResult<Utc> {
    parse::state_date(oauth.get("expires_at"))
}
fn oauth_field(oauth: &Map<String, Value>, key: &str) -> PollResult<String> {
    oauth
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| PollError::Other("oauth field".into()))
}

// ---- Source ---------------------------------------------------------------------------

impl Source for Trakt {
    fn name(&self) -> &'static str {
        "trakt"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["client_id", "client_secret"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "trakt_unavailable"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "poll_seconds",
                backfill::MODE_KEY,
                backfill::DAYS_KEY,
            ],
        )?;
        let mut settings = Settings::default();
        settings
            .values
            .insert("enabled".into(), f.boolean("enabled", false)?.into());
        settings.values.insert(
            "poll_seconds".into(),
            f.integer("poll_seconds", 60, 30, 600)?.into(),
        );
        let (mode, days) = backfill::validate(&f, backfill::Rules::HISTORY)?;
        backfill::insert(&mut settings, mode, days);
        Ok(settings)
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert("client_id_set".into(), db.has_secret(SECRET_ID)?.into());
        values.insert(
            "client_secret_set".into(),
            db.has_secret(SECRET_SECRET)?.into(),
        );
        Ok(Value::Object(values))
    }

    fn prepare_settings(&self, c: &Conn<'_>, values: &mut Map<String, Value>) -> RunnerResult<()> {
        let mut credentials = Vec::new();
        for (key, secret) in [("client_id", SECRET_ID), ("client_secret", SECRET_SECRET)] {
            if let Some(value) = values.remove(key) {
                credentials.push((secret, credential(&value)?));
            }
        }
        // Validate before changing any in-memory lifecycle state.
        let mut merged = match c.setting_json("source:trakt")? {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        merged.extend(values.clone());
        self.validate(merged)?;
        let mut changed = false;
        for (secret, value) in &credentials {
            if c.secret(secret)?.map(|s| s.to_string()).as_deref() != Some(value.as_str()) {
                changed = true;
            }
        }
        if changed {
            self.inner.cancel_auth();
            c.delete_secret(SECRET_OAUTH)?;
            {
                let mut auth = lock(&self.inner.auth);
                auth.state = "none";
                auth.reason = None;
            }
            self.inner.generation.fetch_add(1, Ordering::SeqCst);
            c.delete_setting(STATE_KEY)?;
        }
        for (secret, value) in credentials {
            c.set_secret(secret, &value)?;
        }
        Ok(())
    }

    fn connection_settings(
        &self,
        settings: &Settings,
        candidate: &Map<String, Value>,
    ) -> RunnerResult<Settings> {
        for value in candidate.values() {
            credential(value)?;
        }
        Ok(settings.clone())
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        let request = backfill::requested(new);
        if new.enabled() && (!old.enabled() || request != backfill::Request::None) {
            let mut state = match c.setting_json(STATE_KEY)? {
                Some(Value::Object(map)) => map,
                _ => Map::new(),
            };
            let start = backfill::start(c, "trakt", request, now)?.unwrap_or(now);
            if request != backfill::Request::None || !state.contains_key("since") {
                state.insert("since".into(), start.timestamp().into());
                state.insert("collect_since".into(), start.timestamp().into());
                state.remove("history_job");
                state.remove("history_activity");
            }
            c.put_setting_json(STATE_KEY, &Value::Object(state))?;
            backfill::reset(new);
        }
        Ok(ConfigureEffects::default())
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("trakt")?;
        self.clear_now(ingest);
        Ok(count)
    }

    fn clear_now(&self, ingest: &Ingest) {
        self.inner.clear_now(ingest);
    }

    fn stop(&self) {
        self.inner.cancel_auth();
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let inner = &self.inner;
            match inner.collect(ctx).await {
                Ok(()) => Ok(()),
                Err(TraktError(PollError::Suspended)) => Err(PollError::Suspended),
                Err(TraktError(PollError::Source(e))) => {
                    if e.reason == "trakt_token_expired" {
                        lock(&inner.auth).reason = Some(e.reason.clone());
                    }
                    inner.clear_now(&ctx.ingest);
                    let state = if [
                        "trakt_auth_required",
                        "trakt_token_expired",
                        "trakt_rate_limited",
                    ]
                    .contains(&e.reason.as_str())
                    {
                        State::Degraded
                    } else if e.unreachable {
                        State::Unreachable
                    } else {
                        State::Error
                    };
                    ctx.publish(SourceStatus::new("trakt", true, state).reason(&e.reason));
                    Ok(())
                }
                Err(TraktError(PollError::Other(_))) => {
                    inner.clear_now(&ctx.ingest);
                    ctx.publish(
                        SourceStatus::new("trakt", true, State::Unreachable)
                            .reason("trakt_unavailable"),
                    );
                    Ok(())
                }
            }
        })
    }

    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.inner.clear_now(&ctx.ingest) })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.inner.clear_now(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.inner.clear_now(&ctx.ingest) })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let inner = &self.inner;
            let env = Env {
                db: &ctx.db,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock: ctx.clock.as_ref(),
                live: None,
            };
            let client_id = match candidate.get("client_id") {
                Some(value) => Some(credential(value)?),
                None => ctx.db.secret(SECRET_ID)?.map(|s| s.to_string()),
            };
            let stored = oauth(&ctx.db).map_err(RunnerError::from)?;
            let mut result = json!({
                "ok": false, "reason": null, "client_ok": false,
                "connected": stored.is_some(), "connected_ok": false, "secret_checked": false,
            });
            let outcome: TResult<()> = async {
                let Some(client_id) = client_id.filter(|c| !c.is_empty()) else {
                    return Err(SourceError::new("trakt_invalid_client").into());
                };
                let mut call = Call::get("/movies/trending");
                call.params = vec![("limit", "1".into())];
                call.parse_json = false;
                call.client_id = Some(&client_id);
                inner.request(&env, call).await?;
                result["client_ok"] = true.into();
                if let Some(stored) = &stored {
                    (env.sleep)(1).await;
                    let access = oauth_field(stored, "access_token")?;
                    let mut call = Call::get("/users/settings");
                    call.token = Some(&access);
                    call.parse_json = false;
                    call.client_id = Some(&client_id);
                    inner.request(&env, call).await?;
                    result["connected_ok"] = true.into();
                }
                result["ok"] = true.into();
                Ok(())
            }
            .await;
            match outcome {
                Ok(()) => {}
                Err(TraktError(PollError::Source(e))) => {
                    let client_ok = result["client_ok"] == true;
                    result["reason"] = if !client_ok && e.reason == "trakt_token_expired" {
                        "trakt_invalid_client".into()
                    } else {
                        e.reason.into()
                    };
                }
                Err(TraktError(other)) => return Err(other.into()),
            }
            Ok(result)
        })
    }

    fn auth<'a>(
        &'a self,
        ctx: Arc<SourceContext>,
        action: &'a str,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let inner = &self.inner;
            match action {
                "status" => Ok(inner.auth_status(&Env::of(&ctx))?),
                "start" => Ok(inner.start_auth(ctx).await.map_err(|e| e.0)?),
                "disconnect" => {
                    let result = inner.disconnect(&ctx).await.map_err(|e| e.0)?;
                    let enabled = ctx.settings.enabled();
                    let status = SourceStatus::new(
                        "trakt",
                        enabled,
                        if enabled { State::Degraded } else { State::Off },
                    );
                    ctx.publish(if enabled {
                        status.reason("trakt_auth_required")
                    } else {
                        status
                    });
                    Ok(result)
                }
                _ => Err(err("Geçersiz yetkilendirme işlemi")),
            }
        })
    }
}
