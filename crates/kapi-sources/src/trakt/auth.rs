// ---- authorization state --------------------------------------------------------------

use super::client::{Call, Env, Inner};
use super::parse::{integer, object, text};
use super::{invalid, lock, oauth, oauth_expiry, oauth_field, TResult, TraktError, SECRET_OAUTH};
use crate::common::Invalid;
use crate::error::{PollError, PollResult, SourceError};
use crate::source::SourceContext;
use kapi_model::{json_text, Utc};
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Auth {
    pub(super) state: &'static str,
    pub(super) reason: Option<String>,
    pub(super) pending_until: Option<Utc>,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
}
impl Auth {
    pub(super) fn new() -> Self {
        Self {
            state: "none",
            ..Self::default()
        }
    }
    pub(super) fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.pending_until = None;
        if self.state == "pending" {
            self.state = "none";
        }
    }
}

impl Inner {
    // -- tokens ------------------------------------------------------------------------

    /// The reference `_store_token`.
    pub(super) fn store_token(&self, env: &Env<'_>, raw: &Value) -> TResult<()> {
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

    pub(super) async fn access_token(&self, env: &Env<'_>, generation: u64) -> TResult<String> {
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

    pub(super) fn auth_status(&self, env: &Env<'_>) -> PollResult<Value> {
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

    pub(super) fn cancel_auth(&self) {
        lock(&self.auth).cancel();
    }
}

// ---- device authorization -----------------------------------------------------------

impl Inner {
    pub(super) async fn start_auth(self: &Arc<Self>, ctx: Arc<SourceContext>) -> TResult<Value> {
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

    pub(super) async fn disconnect(&self, ctx: &SourceContext) -> TResult<Value> {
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
