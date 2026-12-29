use super::auth::Auth;
use super::parse::retry_after;
use super::{invalid, lock, TResult, MAX_RESPONSE_BYTES, SECRET_ID, SECRET_SECRET};
use crate::error::{PollError, PollResult, SourceError};
use crate::http::{exchange, Headers, Method, ReadError, Request, Transport};
use crate::json::parse_unique;
use crate::source::{Sleeper, SourceContext};
use kapi_model::Utc;
use kapi_store::Database;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

/// What a request runs against: the collector's live context (checks readiness, pause,
/// rate-limit backoff) or a bare connection test (checks nothing).
pub(super) struct Env<'a> {
    pub(super) db: &'a Database,
    pub(super) transport: &'a Arc<dyn Transport>,
    pub(super) sleep: &'a Sleeper,
    pub(super) clock: &'a (dyn Fn() -> Utc + Send + Sync),
    pub(super) live: Option<&'a SourceContext>,
}
impl<'a> Env<'a> {
    pub(super) fn of(ctx: &'a SourceContext) -> Self {
        Self {
            db: &ctx.db,
            transport: &ctx.transport,
            sleep: &ctx.sleep,
            clock: ctx.clock.as_ref(),
            live: Some(ctx),
        }
    }
    pub(super) fn now(&self) -> Utc {
        (self.clock)()
    }
}

pub(super) struct Call<'a> {
    pub(super) method: Method,
    pub(super) path: &'a str,
    pub(super) body: Option<Value>,
    pub(super) params: Vec<(&'static str, String)>,
    pub(super) token: Option<&'a str>,
    pub(super) allowed: &'a [u16],
    pub(super) generation: Option<u64>,
    pub(super) parse_json: bool,
    pub(super) client_id: Option<&'a str>,
}
impl<'a> Call<'a> {
    pub(super) fn get(path: &'a str) -> Self {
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
    pub(super) fn post(path: &'a str, body: Value) -> Self {
        Self {
            method: Method::Post,
            body: Some(body),
            ..Self::get(path)
        }
    }
}

pub(super) struct Reply {
    pub(super) status: u16,
    pub(super) json: Option<Value>,
    pub(super) headers: Headers,
}

pub(super) struct Inner {
    pub(super) generation: AtomicU64,
    pub(super) http_lock: tokio::sync::Mutex<()>,
    pub(super) requested: AtomicBool,
    pub(super) retry_at: Mutex<Option<Utc>>,
    pub(super) auth: Mutex<Auth>,
}

impl Inner {
    pub(super) fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    // -- readiness ---------------------------------------------------------------------

    /// The reference `_ready`: still active, not paused, not rate-limit backed off.
    pub(super) fn ready(&self, env: &Env<'_>) -> PollResult {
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
    pub(super) fn same_generation(&self, generation: Option<u64>) -> PollResult {
        match generation {
            Some(g) if g != self.gen() => Err(PollError::Suspended),
            _ => Ok(()),
        }
    }
    /// A write that depends on the round still being current: check and write are one
    /// critical section against purge / settings / credential changes.
    pub(super) fn guarded<T>(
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

    pub(super) fn credentials(&self, db: &Database) -> PollResult<(String, Option<String>)> {
        let id = db.secret(SECRET_ID)?.map(|s| s.to_string());
        let secret = db.secret(SECRET_SECRET)?.map(|s| s.to_string());
        match id {
            Some(id) if !id.is_empty() => Ok((id, secret.filter(|s| !s.is_empty()))),
            _ => Err(SourceError::new("trakt_invalid_client").into()),
        }
    }
    pub(super) fn oauth_credentials(&self, db: &Database) -> PollResult<Map<String, Value>> {
        let (id, secret) = self.credentials(db)?;
        let mut body = Map::new();
        body.insert("client_id".into(), id.into());
        if let Some(secret) = secret {
            body.insert("client_secret".into(), secret.into());
        }
        Ok(body)
    }

    // -- HTTP --------------------------------------------------------------------------

    pub(super) async fn request(&self, env: &Env<'_>, call: Call<'_>) -> TResult<Reply> {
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
}
