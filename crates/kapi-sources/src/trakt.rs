//! Trakt v2: OAuth device flow, token refresh, history/ratings/watchlist sweeps, show
//! progress and "watching now". All HTTP is bounded (F09) and all
//! collected data passes through [`Ingest`](kapi_store::ingest::Ingest).
//!
//! Lifecycle guard: every write that depends on "the source is still current" runs inside
//! [`Database::exclusive`] together with its readiness check, so a purge, credential change,
//! disconnect, pause or disable that happens while a response is in flight is observed before
//! the write (the invalidating change takes the same gate).
use crate::backfill;
use crate::common::{load_state, save_state, Check, Invalid, Need};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::{exchange, py_int, BoxFuture, Headers, Method, ReadError, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{json_text, py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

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

// ---- validators -----------------------

fn object(value: Option<&Value>) -> Check<&Map<String, Value>> {
    value.and_then(Value::as_object).need()
}
fn text(value: Option<&Value>, maximum: usize) -> Check<String> {
    let s = value.and_then(Value::as_str).need()?;
    if py_strip(s).is_empty() || py_len(s) > maximum {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}
fn integer(value: Option<&Value>, minimum: i64, maximum: i64) -> Check<i64> {
    let n = value.and_then(as_int).need()?;
    if !(minimum..=maximum).contains(&n) {
        return Err(Invalid);
    }
    Ok(n)
}
fn date(value: Option<&Value>) -> Check<Utc> {
    Utc::parse(&text(value, 64)?).map_err(|_| Invalid)
}
fn state_date(value: Option<&Value>) -> PollResult<Utc> {
    value
        .and_then(Value::as_str)
        .and_then(|t| Utc::parse(t).ok())
        .ok_or_else(|| PollError::Other("state date".into()))
}
fn credential(value: &Value) -> RunnerResult<String> {
    match value.as_str() {
        Some(s) if !py_strip(s).is_empty() && py_len(s) <= 512 => Ok(py_strip(s).to_owned()),
        _ => Err(err("Geçersiz Trakt uygulama bilgisi")),
    }
}

/// The reference `_media`: `(title, media object, meta)`.
type Media<'a> = (String, &'a Map<String, Value>, Map<String, Value>);
fn media(raw: &Value) -> Check<Media<'_>> {
    let raw = raw.as_object().need()?;
    let kind = raw.get("type").and_then(Value::as_str).need()?;
    if !["movie", "episode", "show", "season"].contains(&kind) {
        return Err(Invalid);
    }
    let media = object(raw.get(kind))?;
    let ids = object(media.get("ids"))?;
    let ident = integer(ids.get("trakt"), 1, i64::MAX)?;
    let show = if kind == "episode" || kind == "season" {
        Some(object(raw.get("show"))?)
    } else {
        None
    };
    let title = if kind == "season" {
        text(show.and_then(|s| s.get("title")), 500)?
    } else {
        text(media.get("title"), 500)?
    };
    let mut meta = Map::new();
    meta.insert("type".into(), kind.into());
    meta.insert("trakt_id".into(), ident.into());
    if kind == "show" {
        meta.insert("show".into(), title.clone().into());
    }
    if let Some(tmdb) = ids.get("tmdb").filter(|v| !v.is_null()) {
        meta.insert("tmdb_id".into(), integer(Some(tmdb), 1, i64::MAX)?.into());
    }
    if let Some(show) = show {
        meta.insert("show".into(), text(show.get("title"), 500)?.into());
        let show_ids = object(show.get("ids"))?;
        meta.insert(
            "show_trakt_id".into(),
            integer(show_ids.get("trakt"), 1, i64::MAX)?.into(),
        );
        if let Some(tmdb) = show_ids.get("tmdb").filter(|v| !v.is_null()) {
            meta.insert(
                "show_tmdb_id".into(),
                integer(Some(tmdb), 1, i64::MAX)?.into(),
            );
        }
        let season = media.get("season").or_else(|| media.get("number"));
        meta.insert("season".into(), integer(season, 0, 10000)?.into());
        if kind == "episode" {
            meta.insert(
                "episode".into(),
                integer(media.get("number"), 0, 100_000)?.into(),
            );
        }
    }
    Ok((title, media, meta))
}

fn meta_str<'a>(meta: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    meta.get(key).and_then(Value::as_str)
}

/// `{"group:field": timestamp}`.
fn activity(raw: &Map<String, Value>, field: &str, groups: &[&str]) -> Check<Value> {
    let mut values = Map::new();
    for group in groups {
        let found = match raw.get(*group) {
            None => None,
            Some(v) => object(Some(v))?.get(field),
        };
        if let Some(value) = found.filter(|v| !v.is_null()) {
            values.insert(
                format!("{group}:{field}"),
                date(Some(value))?.timestamp().into(),
            );
        }
    }
    Ok(Value::Object(values))
}

/// The reference `_retry_after`.
fn retry_after(now: Utc, header: Option<&str>) -> Utc {
    if let Some(n) = header.and_then(py_int) {
        let seconds = n.clamp(1, i64::MAX as i128) as i64;
        return now.checked_add_seconds(seconds).unwrap_or(Utc::MAX);
    }
    if let Some(at) = header.and_then(crate::superproductivity::http_date) {
        let floor = now.checked_add_seconds(1).unwrap_or(Utc::MAX);
        return at.max(floor);
    }
    now.checked_add_seconds(60).unwrap_or(Utc::MAX)
}

// ---- authorization state --------------------------------------------------------------

#[derive(Default)]
struct Auth {
    state: &'static str,
    reason: Option<String>,
    pending_until: Option<Utc>,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Auth {
    fn new() -> Self {
        Self {
            state: "none",
            ..Self::default()
        }
    }
    fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.pending_until = None;
        if self.state == "pending" {
            self.state = "none";
        }
    }
}

/// What a request runs against: the collector's live context (checks readiness, pause,
/// rate-limit backoff) or a bare connection test (checks nothing).
struct Env<'a> {
    db: &'a Database,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
    live: Option<&'a SourceContext>,
}
impl<'a> Env<'a> {
    fn of(ctx: &'a SourceContext) -> Self {
        Self {
            db: &ctx.db,
            transport: &ctx.transport,
            sleep: &ctx.sleep,
            clock: ctx.clock.as_ref(),
            live: Some(ctx),
        }
    }
    fn now(&self) -> Utc {
        (self.clock)()
    }
}

struct Call<'a> {
    method: Method,
    path: &'a str,
    body: Option<Value>,
    params: Vec<(&'static str, String)>,
    token: Option<&'a str>,
    allowed: &'a [u16],
    generation: Option<u64>,
    parse_json: bool,
    client_id: Option<&'a str>,
}
impl<'a> Call<'a> {
    fn get(path: &'a str) -> Self {
        Self {
            method: Method::Get,
            path,
            body: None,
            params: Vec::new(),
            token: None,
            allowed: &[200],
            generation: None,
            parse_json: true,
            client_id: None,
        }
    }
    fn post(path: &'a str, body: Value) -> Self {
        Self {
            method: Method::Post,
            body: Some(body),
            ..Self::get(path)
        }
    }
}

struct Reply {
    status: u16,
    json: Option<Value>,
    headers: Headers,
}

pub struct Trakt {
    inner: Arc<Inner>,
}
struct Inner {
    generation: AtomicU64,
    http_lock: tokio::sync::Mutex<()>,
    requested: AtomicBool,
    retry_at: Mutex<Option<Utc>>,
    auth: Mutex<Auth>,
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
    state_date(oauth.get("expires_at"))
}
fn oauth_field(oauth: &Map<String, Value>, key: &str) -> PollResult<String> {
    oauth
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| PollError::Other("oauth field".into()))
}

impl Inner {
    fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    // -- readiness ---------------------------------------------------------------------

    /// The reference `_ready`: still active, not paused, not rate-limit backed off.
    fn ready(&self, env: &Env<'_>) -> PollResult {
        let Some(ctx) = env.live else {
            return Ok(());
        };
        if !ctx.is_active() || ctx.ingest.is_paused()? {
            return Err(PollError::Suspended);
        }
        if lock(&self.retry_at).is_some_and(|at| env.now() < at) {
            return Err(SourceError::new("trakt_rate_limited").into());
        }
        Ok(())
    }
    fn same_generation(&self, generation: Option<u64>) -> PollResult {
        match generation {
            Some(g) if g != self.gen() => Err(PollError::Suspended),
            _ => Ok(()),
        }
    }
    /// A write that depends on the round still being current: check and write are one
    /// critical section against purge / settings / credential changes.
    fn guarded<T>(
        &self,
        env: &Env<'_>,
        generation: u64,
        write: impl FnOnce() -> TResult<T>,
    ) -> TResult<T> {
        env.db.exclusive(|| {
            self.ready(env)?;
            self.same_generation(Some(generation))?;
            write()
        })
    }

    // -- credentials -------------------------------------------------------------------

    fn credentials(&self, db: &Database) -> PollResult<(String, Option<String>)> {
        let id = db.secret(SECRET_ID)?.map(|s| s.to_string());
        let secret = db.secret(SECRET_SECRET)?.map(|s| s.to_string());
        match id {
            Some(id) if !id.is_empty() => Ok((id, secret.filter(|s| !s.is_empty()))),
            _ => Err(SourceError::new("trakt_invalid_client").into()),
        }
    }
    fn oauth_credentials(&self, db: &Database) -> PollResult<Map<String, Value>> {
        let (id, secret) = self.credentials(db)?;
        let mut body = Map::new();
        body.insert("client_id".into(), id.into());
        if let Some(secret) = secret {
            body.insert("client_secret".into(), secret.into());
        }
        Ok(body)
    }

    // -- HTTP --------------------------------------------------------------------------

    async fn request(&self, env: &Env<'_>, call: Call<'_>) -> TResult<Reply> {
        let connection_test = env.live.is_none();
        let _http = self.http_lock.lock().await;
        if !connection_test {
            self.ready(env)?;
        }
        self.same_generation(call.generation)?;
        if self.requested.load(Ordering::SeqCst) && !connection_test {
            (env.sleep)(1).await;
            self.ready(env)?;
            self.same_generation(call.generation)?;
        }
        let client_id = if connection_test {
            call.client_id.unwrap_or_default().to_owned()
        } else {
            self.requested.store(true, Ordering::SeqCst);
            self.credentials(env.db)?.0
        };
        let host = if call.path.starts_with("/oauth/") {
            "https://auth.trakt.tv"
        } else {
            "https://api.trakt.tv"
        };
        let mut url = Url::parse(&format!("{host}{}", call.path)).map_err(|_| invalid())?;
        if !call.params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(call.params.iter().map(|(k, v)| (*k, v.as_str())));
        }
        let agent = format!("kapi/{}", crate::VERSION);
        let mut headers: Vec<(&str, &str)> = vec![
            ("trakt-api-version", "2"),
            ("trakt-api-key", &client_id),
            ("content-type", "application/json"),
            ("user-agent", &agent),
        ];
        let bearer = call.token.map(|t| format!("Bearer {t}"));
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer));
        }
        let mut request = Request::new(call.method, url, &headers);
        request.json = call.body.clone();
        let allowed = call.allowed;
        let outcome = exchange(
            env.transport.as_ref(),
            request,
            MAX_RESPONSE_BYTES,
            |status| status != 429 && allowed.contains(&status),
        )
        .await;
        let exchanged = match outcome {
            Ok(x) => x,
            Err(_) => return Err(invalid().into()),
        };
        let code = exchanged.status;
        if code == 429 {
            if !connection_test {
                let wait = retry_after(env.now(), exchanged.headers.get("retry-after").as_deref());
                *lock(&self.retry_at) = Some(wait);
            }
            return Err(SourceError::new("trakt_rate_limited").into());
        }
        if !allowed.contains(&code) {
            let reason = match code {
                401 => "trakt_token_expired",
                403 => "trakt_invalid_client",
                _ => "trakt_unavailable",
            };
            return Err(SourceError::with(reason, code >= 500, false).into());
        }
        let raw = match exchanged.body {
            Some(Ok(raw)) => raw,
            Some(Err(ReadError::Rejected | ReadError::Transport)) | None => {
                return Err(invalid().into())
            }
        };
        if !connection_test {
            self.ready(env)?;
        }
        self.same_generation(call.generation)?;
        if code != 200 || !call.parse_json {
            return Ok(Reply {
                status: code,
                json: None,
                headers: exchanged.headers,
            });
        }
        let json = parse_unique(&raw).map_err(|_| invalid())?;
        Ok(Reply {
            status: code,
            json: Some(json),
            headers: exchanged.headers,
        })
    }

    // -- tokens ------------------------------------------------------------------------

    /// The reference `_store_token`.
    fn store_token(&self, env: &Env<'_>, raw: &Value) -> TResult<()> {
        let raw = object(Some(raw))?;
        let access = text(raw.get("access_token"), 4096)?;
        let refresh = text(raw.get("refresh_token"), 4096)?;
        let seconds = integer(raw.get("expires_in"), 1, 366 * 86400)?;
        let now = env.now();
        let at = match raw.get("created_at") {
            None | Some(Value::Null) => now,
            Some(created) => {
                Utc::from_unix_seconds(integer(Some(created), 0, i64::MAX)?).ok_or(Invalid)?
            }
        };
        let expires = at.checked_add_seconds(seconds).ok_or(Invalid)?;
        if expires <= now {
            return Err(SourceError::new("trakt_token_expired").into());
        }
        let stored = json_text(&json!({
            "access_token": access, "refresh_token": refresh, "expires_at": expires.timestamp(),
        }))?;
        env.db.set_secret(SECRET_OAUTH, &stored)?;
        let mut auth = lock(&self.auth);
        auth.state = "connected";
        auth.reason = None;
        Ok(())
    }

    async fn access_token(&self, env: &Env<'_>, generation: u64) -> TResult<String> {
        let current = oauth(env.db)?
            .ok_or_else(|| PollError::from(SourceError::new("trakt_auth_required")))?;
        let expires = oauth_expiry(&current)?;
        if expires > env.now().checked_add_seconds(300).unwrap_or(Utc::MAX) {
            return Ok(oauth_field(&current, "access_token")?);
        }
        let mut body = Map::new();
        body.insert(
            "refresh_token".into(),
            oauth_field(&current, "refresh_token")?.into(),
        );
        body.extend(self.oauth_credentials(env.db)?);
        body.insert("grant_type".into(), "refresh_token".into());
        body.insert("redirect_uri".into(), "urn:ietf:wg:oauth:2.0:oob".into());
        let mut call = Call::post("/oauth/token", Value::Object(body));
        call.allowed = &[200, 400, 401, 403];
        call.generation = Some(generation);
        let reply = self.request(env, call).await?;
        if reply.status != 200 {
            lock(&self.auth).reason = Some("trakt_token_expired".into());
            return Err(SourceError::new("trakt_token_expired").into());
        }
        let raw = reply.json.ok_or_else(invalid)?;
        self.store_token(env, &raw)?;
        let refreshed = oauth(env.db)?.ok_or_else(invalid)?;
        Ok(oauth_field(&refreshed, "access_token")?)
    }

    fn auth_status(&self, env: &Env<'_>) -> PollResult<Value> {
        let stored = oauth(env.db)?;
        let (mut state, reason, pending_until) = {
            let auth = lock(&self.auth);
            (auth.state, auth.reason.clone(), auth.pending_until)
        };
        if state == "pending" {
            if pending_until.is_none_or(|until| env.now() >= until) {
                state = "expired";
            }
        } else if let Some(stored) = stored {
            state = if oauth_expiry(&stored)? > env.now()
                && reason.as_deref() != Some("trakt_token_expired")
            {
                "connected"
            } else {
                "expired"
            };
        }
        Ok(json!({"state": state, "reason": reason}))
    }

    fn cancel_auth(&self) {
        lock(&self.auth).cancel();
    }
}

// ---- device authorization -----------------------------------------------------------

impl Inner {
    async fn start_auth(self: &Arc<Self>, ctx: Arc<SourceContext>) -> TResult<Value> {
        let env = Env::of(&ctx);
        self.ready(&env)?;
        self.cancel_auth();
        let (client_id, _) = self.credentials(env.db)?;
        let mut call = Call::post("/oauth/device/code", json!({"client_id": client_id}));
        call.allowed = &[200, 400, 401, 403];
        let reply = self.request(&env, call).await?;
        let Some(raw) = reply.json else {
            return Err(SourceError::new("trakt_invalid_client").into());
        };
        let raw = object(Some(&raw))?;
        let device_code = text(raw.get("device_code"), 4096)?;
        let user_code = text(raw.get("user_code"), 128)?;
        let url = text(raw.get("verification_url"), 256)?;
        if url != "https://auth.trakt.tv/activate" && url != "https://trakt.tv/activate" {
            return Err(invalid().into());
        }
        let seconds = integer(raw.get("expires_in"), 1, 3600)?;
        let interval = integer(raw.get("interval"), 1, 300)?;
        let until = env.now().checked_add_seconds(seconds).ok_or_else(invalid)?;
        {
            let mut auth = lock(&self.auth);
            auth.pending_until = Some(until);
            auth.state = "pending";
            auth.reason = None;
        }
        let inner = self.clone();
        let task = tokio::spawn(async move {
            inner.device_poll(ctx, device_code, interval).await;
        });
        lock(&self.auth).task = Some(task);
        Ok(json!({"user_code": user_code, "verification_url": url, "expires_in": seconds}))
    }

    /// Background poll of `/oauth/device/token` until approved, denied or expired.
    async fn device_poll(&self, ctx: Arc<SourceContext>, code: String, mut interval: i64) {
        let env = Env::of(&ctx);
        let result: PollResult<()> = async {
            loop {
                let Some(until) = lock(&self.auth).pending_until else {
                    break;
                };
                if env.now() >= until {
                    break;
                }
                (env.sleep)(interval as u64).await;
                match lock(&self.auth).pending_until {
                    Some(until) if env.now() < until => {}
                    _ => break,
                }
                if ctx.ingest.is_paused()? {
                    continue;
                }
                let mut body = Map::new();
                body.insert("code".into(), code.clone().into());
                body.extend(self.oauth_credentials(env.db)?);
                let mut call = Call::post("/oauth/device/token", Value::Object(body));
                call.allowed = &[200, 400, 404, 409, 410, 418];
                let reply = match self.request(&env, call).await {
                    Ok(reply) => reply,
                    Err(TraktError(PollError::Source(e))) if e.reason == "trakt_rate_limited" => {
                        interval = (interval + 5).min(300);
                        continue;
                    }
                    Err(e) => return Err(e.0),
                };
                match reply.status {
                    200 => {
                        let raw = reply.json.ok_or_else(invalid)?;
                        self.store_token(&env, &raw).map_err(|e| e.0)?;
                        lock(&self.auth).pending_until = None;
                        return Ok(());
                    }
                    400 => continue,
                    status => {
                        let connected = status == 409 && oauth(env.db)?.is_some();
                        let mut auth = lock(&self.auth);
                        auth.state = if connected {
                            "connected"
                        } else if status == 409 || status == 410 {
                            "expired"
                        } else {
                            "none"
                        };
                        auth.reason = if status == 418 {
                            Some("trakt_auth_denied".into())
                        } else if connected {
                            None
                        } else {
                            Some("trakt_auth_required".into())
                        };
                        auth.pending_until = None;
                        return Ok(());
                    }
                }
            }
            let mut auth = lock(&self.auth);
            auth.state = "expired";
            auth.reason = Some("trakt_auth_required".into());
            Ok(())
        }
        .await;
        let mut auth = lock(&self.auth);
        match result {
            Ok(()) => {}
            Err(PollError::Suspended) => {
                auth.state = "none";
                auth.reason = Some("trakt_auth_required".into());
            }
            Err(PollError::Source(e)) => {
                auth.state = "none";
                auth.reason = Some(e.reason);
            }
            Err(PollError::Other(_)) => {
                auth.state = "none";
                auth.reason = Some("trakt_unavailable".into());
            }
        }
        auth.pending_until = None;
    }

    async fn disconnect(&self, ctx: &SourceContext) -> TResult<Value> {
        let env = Env::of(ctx);
        self.ready(&env)?;
        self.cancel_auth();
        if let Some(stored) = oauth(env.db)? {
            let mut body = Map::new();
            body.insert("token".into(), oauth_field(&stored, "access_token")?.into());
            body.extend(self.oauth_credentials(env.db)?);
            let mut call = Call::post("/oauth/revoke", Value::Object(body));
            call.allowed = &[200, 204, 401, 404];
            call.parse_json = false;
            self.request(&env, call).await?;
        }
        env.db.exclusive(|| -> TResult<()> {
            env.db.delete_secret(SECRET_OAUTH)?;
            {
                let mut auth = lock(&self.auth);
                auth.state = "none";
                auth.reason = None;
            }
            self.generation.fetch_add(1, Ordering::SeqCst);
            ctx.ingest.set_now("watching", "trakt", None)?;
            Ok(())
        })?;
        Ok(self.auth_status(&env)?)
    }
}

// ---- collection ---------------------------------------------------------------------

struct Round<'a> {
    env: Env<'a>,
    ctx: &'a SourceContext,
    token: String,
    generation: u64,
}

impl Inner {
    async fn watching(&self, r: &Round<'_>) -> TResult<()> {
        let mut call = Call::get("/users/me/watching");
        call.token = Some(&r.token);
        call.allowed = &[200, 204];
        call.generation = Some(r.generation);
        let reply = self.request(&r.env, call).await?;
        let mut payload = None;
        if reply.status == 200 {
            let raw = reply.json.ok_or_else(invalid)?;
            let (title, _, meta) = media(&raw)?;
            let kind = meta_str(&meta, "type").need()?;
            if kind != "movie" && kind != "episode" {
                return Err(invalid().into());
            }
            let obj = object(Some(&raw))?;
            let started = date(obj.get("started_at"))?;
            let expires = date(obj.get("expires_at"))?;
            if expires <= started {
                return Err(invalid().into());
            }
            if expires > r.env.now() {
                payload = Some(json!({
                    "title": title,
                    "since": started.json(),
                    "started_at": started.json(),
                    "expires_at": expires.json(),
                    "type": kind,
                    "show": meta.get("show"),
                    "season": meta.get("season"),
                    "episode_number": meta.get("episode"),
                    "episode": if kind == "episode" { Value::from(title) } else { Value::Null },
                }));
            }
        }
        r.env.db.exclusive(|| -> TResult<()> {
            self.ready(&r.env)?;
            self.same_generation(Some(r.generation))?;
            r.ctx
                .ingest
                .set_now("watching", "trakt", payload.as_ref())?;
            Ok(())
        })
    }

    fn history_event(&self, r: &Round<'_>, raw: &Value) -> TResult<Option<Event>> {
        let (title, media_obj, mut meta) = media(raw)?;
        let kind = meta_str(&meta, "type").need()?.to_owned();
        if kind != "movie" && kind != "episode" {
            return Err(invalid().into());
        }
        let obj = object(Some(raw))?;
        let watched = date(obj.get("watched_at"))?;
        let history_id = integer(obj.get("id"), 1, i64::MAX)?;
        let seconds = match media_obj.get("runtime").filter(|v| !v.is_null()) {
            Some(runtime) => integer(Some(runtime), 0, 10080)? * 60,
            None => 0,
        };
        meta.insert("watched_at".into(), watched.timestamp().into());
        meta.insert(
            "duration_basis".into(),
            if seconds > 0 {
                "content_runtime"
            } else {
                "unknown"
            }
            .into(),
        );
        meta.insert(
            "runtime_s".into(),
            if seconds > 0 {
                seconds.into()
            } else {
                Value::Null
            },
        );
        if r.ctx.ingest.moment_paused(watched)? {
            return Ok(None);
        }
        let started = watched.checked_add_seconds(-seconds).ok_or(Invalid)?;
        let subtitle = meta.get("show").cloned().unwrap_or(Value::Null);
        Ok(Some(Event::from_value(&json!({
            "kind": if seconds > 0 { "span" } else { "instant" },
            "type": "watch",
            "source": "trakt",
            "device_id": kapi_store::device::device_id(&r.ctx.db)?,
            "dedup_key": format!("trakt:history:{history_id}"),
            "title": title,
            "subtitle": subtitle,
            "started_at": started.json(),
            "duration_s": if seconds > 0 { Value::from(seconds) } else { Value::Null },
            "meta": meta,
        }))?))
    }

    fn rating_event(&self, r: &Round<'_>, raw: &Value) -> TResult<Option<Event>> {
        let (title, _, mut meta) = media(raw)?;
        let obj = object(Some(raw))?;
        let rated = date(obj.get("rated_at"))?;
        meta.insert("rating".into(), integer(obj.get("rating"), 1, 10)?.into());
        if r.ctx.ingest.moment_paused(rated)? {
            return Ok(None);
        }
        let key = format!(
            "trakt:rating:{}:{}:{}",
            meta_str(&meta, "type").need()?,
            meta.get("trakt_id").and_then(Value::as_i64).need()?,
            rated.timestamp()
        );
        let subtitle = meta.get("show").cloned().unwrap_or(Value::Null);
        Ok(Some(Event::from_value(&json!({
            "kind": "instant",
            "type": "rating",
            "source": "trakt",
            "device_id": kapi_store::device::device_id(&r.ctx.db)?,
            "dedup_key": key,
            "title": title,
            "subtitle": subtitle,
            "started_at": rated.json(),
            "meta": meta,
        }))?))
    }

    fn queue_show(state: &mut Map<String, Value>, item: &Value) -> TResult<()> {
        let (_, _, meta) = media(item)?;
        let show_id = meta.get("show_trakt_id").cloned().or_else(|| {
            (meta_str(&meta, "type") == Some("show")).then(|| meta["trakt_id"].clone())
        });
        if let Some(show_id) = show_id {
            let pending = state
                .entry("progress_pending")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .ok_or_else(|| PollError::Other("progress_pending".into()))?;
            if !pending.contains(&show_id) {
                pending.push(show_id);
                if pending.len() > 10_000 {
                    return Err(invalid().into());
                }
            }
        }
        Ok(())
    }

    async fn pages(
        &self,
        r: &Round<'_>,
        state: &mut Map<String, Value>,
        kind: &str,
        activity: Value,
    ) -> TResult<()> {
        let db = r.env.db;
        let (job_key, activity_key) = (format!("{kind}_job"), format!("{kind}_activity"));
        let mut job = match state.get(&job_key) {
            Some(Value::Object(job)) => job.clone(),
            Some(_) => return Err(PollError::Other("job".into()).into()),
            None => {
                if state.get(&activity_key) == Some(&activity) {
                    return Ok(());
                }
                let mut job = Map::new();
                job.insert("page".into(), 1.into());
                job.insert("activity".into(), activity.clone());
                job.insert("end".into(), r.env.now().timestamp().into());
                if kind == "watchlist" {
                    job.insert("generation".into(), kapi_store::new_id()?.into());
                }
                if kind == "history" {
                    job.insert(
                        "start".into(),
                        state.get("since").cloned().ok_or_else(invalid)?,
                    );
                }
                state.insert(job_key.clone(), Value::Object(job.clone()));
                job
            }
        };
        let jstr = |job: &Map<String, Value>, key: &str| -> PollResult<String> {
            job.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| PollError::Other(format!("job.{key}")))
        };
        for _ in 0..PAGES_PER_ROUND {
            let page = job
                .get("page")
                .and_then(Value::as_i64)
                .ok_or_else(|| PollError::Other("job.page".into()))?;
            let mut call = Call::get("");
            let path = format!("/sync/{kind}");
            call.path = &path;
            call.token = Some(&r.token);
            call.generation = Some(r.generation);
            call.params = vec![
                ("page", page.to_string()),
                ("limit", PAGE_LIMIT.to_string()),
                ("extended", "full".into()),
            ];
            if kind == "history" {
                call.params.push(("start_at", jstr(&job, "start")?));
                call.params.push(("end_at", jstr(&job, "end")?));
            }
            let reply = self.request(&r.env, call).await?;
            let items = match reply.json {
                Some(Value::Array(items)) if items.len() <= PAGE_LIMIT => items,
                _ => return Err(invalid().into()),
            };
            if let Some(current) = reply.headers.get("x-pagination-page") {
                if py_int(&current) != Some(i128::from(page)) {
                    return Err(invalid().into());
                }
            }
            let last_page = match reply.headers.get("x-pagination-page-count") {
                Some(count) => {
                    let count = py_int(&count)
                        .filter(|n| (0..=MAX_PAGES).contains(n))
                        .ok_or_else(invalid)?;
                    i128::from(page) >= count
                }
                // A full page without a count leaves the end of the scan unknown.
                None => items.len() < PAGE_LIMIT,
            };
            if !last_page && i128::from(page) >= MAX_PAGES {
                return Err(invalid().into());
            }
            for item in &items {
                let mut accepted = false;
                let mut event = None;
                match kind {
                    "history" => {
                        let watched = date(object(Some(item))?.get("watched_at"))?;
                        let start = state_date(job.get("start"))?;
                        let end = state_date(job.get("end"))?;
                        if !(start <= watched && watched <= end) {
                            continue;
                        }
                        event = self.history_event(r, item)?;
                    }
                    "ratings" => event = self.rating_event(r, item)?,
                    _ => {
                        let (title, _, meta) = media(item)?;
                        let listed = date(object(Some(item))?.get("listed_at"))?;
                        if r.ctx.ingest.moment_paused(listed)? {
                            continue;
                        }
                        let mut payload = Map::new();
                        payload.insert("title".into(), title.into());
                        payload.extend(meta.clone());
                        let key = format!(
                            "{}:{}",
                            meta_str(&meta, "type").need()?,
                            meta.get("trakt_id").and_then(Value::as_i64).need()?
                        );
                        let generation = jstr(&job, "generation")?;
                        accepted = self.guarded(&r.env, r.generation, || {
                            Ok(r.ctx.ingest.put_snapshot(
                                "trakt",
                                "watchlist",
                                &key,
                                &Value::Object(payload),
                                &generation,
                            )?)
                        })?;
                    }
                }
                if let Some(event) = event {
                    let result = self.guarded(&r.env, r.generation, || {
                        Ok(r.ctx.ingest.submit_events(&[event])?)
                    })?;
                    accepted = result.inserted > 0 || result.updated > 0;
                }
                if accepted && (kind == "history" || kind == "watchlist") {
                    Self::queue_show(state, item)?;
                }
            }
            if last_page {
                if kind == "history" {
                    let known = kapi_store::queries::trakt_known_show_ids(db, 10_000)?;
                    let pending = state
                        .entry("progress_pending")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .ok_or_else(|| PollError::Other("progress_pending".into()))?;
                    for ident in known {
                        let value = Value::from(ident);
                        if !pending.contains(&value) && pending.len() < 10_000 {
                            pending.push(value);
                        }
                    }
                    let collect = state_date(state.get("collect_since").or(job.get("start")))?;
                    let floor = state_date(job.get("end"))?
                        .checked_add_seconds(-86_400)
                        .ok_or_else(invalid)?;
                    state.insert("since".into(), collect.max(floor).timestamp().into());
                }
                if kind == "watchlist" {
                    let generation = jstr(&job, "generation")?;
                    r.ctx
                        .ingest
                        .finish_snapshots("trakt", "watchlist", &generation)?;
                }
                state.insert(
                    activity_key.clone(),
                    job.get("activity").cloned().unwrap_or(Value::Null),
                );
                state.remove(&job_key);
                save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
                return Ok(());
            }
            job.insert("page".into(), (page + 1).into());
            state.insert(job_key.clone(), Value::Object(job.clone()));
            save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
        }
        Ok(())
    }

    async fn progress(&self, r: &Round<'_>, state: &mut Map<String, Value>) -> TResult<()> {
        let db = r.env.db;
        let count = state
            .entry("progress_pending")
            .or_insert_with(|| json!([]))
            .as_array()
            .map_or(0, Vec::len);
        for _ in 0..count.min(2) {
            let first = state["progress_pending"][0].clone();
            let ident = integer(Some(&first), 1, i64::MAX)?;
            let path = format!("/shows/{ident}/progress/watched");
            let mut call = Call::get(&path);
            call.allowed = &[200, 404];
            call.token = Some(&r.token);
            call.generation = Some(r.generation);
            let reply = self.request(&r.env, call).await?;
            if reply.status == 200 {
                let raw = reply.json.ok_or_else(invalid)?;
                let raw = object(Some(&raw))?;
                // The progress endpoint has no title: use only previously ingested show names.
                let row: Option<String> = kapi_store::queries::trakt_show_event_meta(db, ident)?;
                let mut title: Option<String> = match row {
                    Some(meta) => {
                        let meta: Value = serde_json::from_str(&meta)
                            .map_err(|_| PollError::Other("meta".into()))?;
                        Some(
                            meta.get("show")
                                .and_then(Value::as_str)
                                .ok_or_else(|| PollError::Other("show".into()))?
                                .to_owned(),
                        )
                    }
                    None => None,
                };
                if title.is_none() {
                    let snapshot: Option<String> = kapi_store::queries::source_snapshot_payload(
                        db,
                        "trakt",
                        "watchlist",
                        &format!("show:{ident}"),
                    )?;
                    if let Some(payload) = snapshot {
                        let payload: Value = serde_json::from_str(&payload)
                            .map_err(|_| PollError::Other("snapshot".into()))?;
                        title = Some(
                            payload
                                .get("title")
                                .and_then(Value::as_str)
                                .ok_or_else(|| PollError::Other("title".into()))?
                                .to_owned(),
                        );
                    }
                }
                if let Some(title) = title.filter(|t| !t.is_empty()) {
                    let mut payload = json!({
                        "title": title, "show": title, "trakt_id": ident,
                        "aired": integer(raw.get("aired"), 0, i64::MAX)?,
                        "completed": integer(raw.get("completed"), 0, i64::MAX)?,
                    });
                    if let Some(last) = raw.get("last_watched_at").filter(|v| !v.is_null()) {
                        payload["last_watched_at"] = date(Some(last))?.timestamp().into();
                    }
                    let generation = r.env.now().timestamp();
                    self.guarded(&r.env, r.generation, || {
                        Ok(r.ctx.ingest.put_snapshot(
                            "trakt",
                            "progress",
                            &ident.to_string(),
                            &payload,
                            &generation,
                        )?)
                    })?;
                }
            }
            if let Some(pending) = state
                .get_mut("progress_pending")
                .and_then(Value::as_array_mut)
            {
                pending.remove(0);
            }
            save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
        }
        Ok(())
    }

    async fn collect(&self, ctx: &SourceContext) -> TResult<()> {
        let generation = self.gen();
        let env = Env::of(ctx);
        self.ready(&env)?;
        let token = self.access_token(&env, generation).await?;
        let round = Round {
            env,
            ctx,
            token,
            generation,
        };
        self.watching(&round).await?;
        let mut call = Call::get("/sync/last_activities");
        call.token = Some(&round.token);
        call.generation = Some(generation);
        let reply = self.request(&round.env, call).await?;
        let raw = reply.json.ok_or_else(invalid)?;
        let raw = object(Some(&raw))?.clone();
        let mut state = state_map(&ctx.db)?;
        let now = ctx.now().timestamp();
        let since = state
            .entry("since")
            .or_insert_with(|| now.clone().into())
            .clone();
        state.entry("collect_since").or_insert(since);
        for (kind, field, groups) in [
            ("history", "watched_at", &["movies", "episodes"][..]),
            (
                "ratings",
                "rated_at",
                &["movies", "shows", "seasons", "episodes"][..],
            ),
            (
                "watchlist",
                "watchlisted_at",
                &["movies", "shows", "seasons", "episodes"][..],
            ),
        ] {
            let activity = activity(&raw, field, groups)?;
            self.pages(&round, &mut state, kind, activity).await?;
        }
        self.progress(&round, &mut state).await?;
        save_state(&ctx.db, STATE_KEY, &Value::Object(state))?;
        lock(&self.auth).reason = None;
        ctx.publish(SourceStatus::new("trakt", true, State::Ok).last_sync(ctx.now()));
        Ok(())
    }

    fn clear_now(&self, ingest: &Ingest) {
        let _ = ingest.set_now("watching", "trakt", None);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Body, Response, TransportError};
    use std::path::Path;

    struct MemBody(Option<Vec<u8>>);
    impl Body for MemBody {
        fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
            let chunk = self.0.take();
            Box::pin(async move { Ok(chunk) })
        }
        fn close(&mut self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    struct ProgressTransport {
        seen: Arc<Mutex<Vec<String>>>,
    }
    impl Transport for ProgressTransport {
        fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            let path = request.url.path().to_owned();
            lock(&self.seen).push(path.clone());
            let (status, body) = if path == "/shows/101/progress/watched" {
                (404, b"{}".to_vec())
            } else {
                (200, br#"{"aired":10,"completed":3}"#.to_vec())
            };
            Box::pin(async move {
                Ok(Response {
                    status,
                    headers: Headers::from_pairs([("content-type", "application/json")]),
                    body: Box::new(MemBody(Some(body))),
                })
            })
        }
    }

    fn context(dir: &Path, transport: Arc<dyn Transport>) -> SourceContext {
        let (vault, _) = kapi_store::Vault::create(
            dir,
            "synthetic-test-password-123",
            kapi_store::KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Arc::new(Database::open(vault, dir.join("db.sqlite")).unwrap());
        db.set_secret(SECRET_ID, "fixture-client-id").unwrap();
        let ingest = Arc::new(Ingest::new(db.clone()));
        let clock = Arc::new(|| Utc::from_unix_seconds(1_700_000_000).unwrap());
        SourceContext {
            db,
            ingest,
            settings: Settings::default(),
            clock,
            transport,
            publish: Arc::new(|_| {}),
            active: Arc::new(AtomicBool::new(true)),
            sleep: Arc::new(|_| Box::pin(async {})),
        }
    }

    #[tokio::test]
    async fn progress_404_removes_show_and_continues() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let ctx = context(
            dir.path(),
            Arc::new(ProgressTransport { seen: seen.clone() }),
        );
        let db = &ctx.db;
        let trakt = Trakt::new();
        let generation = trakt.inner.gen();
        let round = Round {
            env: Env::of(&ctx),
            ctx: &ctx,
            token: "fixture-token".into(),
            generation,
        };
        let mut state = json!({"progress_pending": [101, 202]})
            .as_object()
            .cloned()
            .unwrap();
        save_state(db, STATE_KEY, &Value::Object(state.clone())).unwrap();
        assert!(trakt.inner.progress(&round, &mut state).await.is_ok());
        assert_eq!(state["progress_pending"], json!([]));
        assert_eq!(
            load_state(db, STATE_KEY).unwrap().unwrap()["progress_pending"],
            json!([])
        );
        assert_eq!(
            *lock(&seen),
            vec![
                "/shows/101/progress/watched".to_owned(),
                "/shows/202/progress/watched".to_owned(),
            ]
        );
    }

    struct HeaderlessPages;

    impl Transport for HeaderlessPages {
        fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            assert!(matches!(
                request.url.path(),
                "/sync/history" | "/sync/watchlist"
            ));
            let params: std::collections::HashMap<_, _> = request.url.query_pairs().collect();
            assert_eq!(params["limit"], "100");
            let ids = match params["page"].as_ref() {
                "1" => 1..=100,
                "2" => 101..=200,
                "3" => 201..=201,
                page => panic!("unexpected page {page}"),
            };
            let items: Vec<_> = ids
                .map(|id| {
                    json!({
                        "id": id,
                        "type": "movie",
                        "watched_at": "2023-11-14T10:00:00Z",
                        "listed_at": "2023-11-14T10:00:00Z",
                        "movie": {"title": "Fixture", "ids": {"trakt": id}},
                    })
                })
                .collect();
            Box::pin(async move {
                Ok(Response {
                    status: 200,
                    headers: Headers::from_pairs([("content-type", "application/json")]),
                    body: Box::new(MemBody(Some(serde_json::to_vec(&items).unwrap()))),
                })
            })
        }
    }

    #[tokio::test]
    async fn full_headerless_pages_preserve_snapshots_and_history_cursor_until_short_page() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path(), Arc::new(HeaderlessPages));
        let trakt = Trakt::new();
        let round = Round {
            env: Env::of(&ctx),
            ctx: &ctx,
            token: "fixture-token".into(),
            generation: trakt.inner.gen(),
        };
        let prior_snapshot = json!({"title": "Prior fixture", "type": "movie", "trakt_id": 201});
        assert!(ctx
            .ingest
            .put_snapshot("trakt", "watchlist", "movie:201", &prior_snapshot, "prior")
            .unwrap());
        let snapshot = || {
            kapi_store::queries::source_snapshot_payload(&ctx.db, "trakt", "watchlist", "movie:201")
                .unwrap()
                .map(|payload| serde_json::from_str::<Value>(&payload).unwrap())
                .unwrap()
        };
        let since = "2023-11-01T00:00:00Z";
        let mut state = Map::from_iter([("since".into(), since.into())]);
        let activity = json!({"movies:watched_at": "2023-11-14T10:00:00Z"});
        for kind in ["watchlist", "history"] {
            assert!(trakt
                .inner
                .pages(&round, &mut state, kind, activity.clone())
                .await
                .is_ok());
        }
        assert_eq!(snapshot(), prior_snapshot);
        let mut state = state_map(&ctx.db).unwrap();
        assert_eq!(state["watchlist_job"]["page"], 3);
        assert_eq!(state["history_job"]["page"], 3);
        assert_eq!(state["since"], since);
        assert!(!state.contains_key("watchlist_activity"));
        assert!(!state.contains_key("history_activity"));

        for kind in ["watchlist", "history"] {
            assert!(trakt
                .inner
                .pages(&round, &mut state, kind, activity.clone())
                .await
                .is_ok());
        }
        let state = state_map(&ctx.db).unwrap();
        assert_eq!(snapshot()["title"], "Fixture");
        assert_eq!(state["watchlist_activity"], activity);
        assert_eq!(state["history_activity"], activity);
        assert!(!state.contains_key("watchlist_job"));
        assert!(!state.contains_key("history_job"));
        assert_eq!(state["since"], "2023-11-13T22:13:20.000000Z");
    }
}
