//! Shared authentication, admission gating, and expiring `now` presence management
//! for the ListenBrainz (`scrobble.rs`) and game (`game_scrobble.rs`) intake endpoints.
use crate::handlers::S;
use crate::http::{Ctx, Fail};
use crate::sessions::{Admission, AdmissionGuard, UnlockLimiter};
use crate::state::{clock_seconds, dbf, Live};
use kapi_store::ownership;
use kapi_store::tokens::TokenInfo;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::AbortHandle;

/// Parsed `Authorization` header for write-only scrobble intake endpoints.
pub(crate) enum Credential {
    Missing,
    Malformed,
    Token(String),
}

/// Parses a single `Authorization: Token <tok>` or `Authorization: Bearer <tok>` header.
/// Query parameters, cookies, and the local control token are never accepted.
pub(crate) fn parse_credential(ctx: &Ctx) -> Credential {
    let all = ctx.header_all("authorization");
    match all.as_slice() {
        [] => Credential::Missing,
        [one] => match one.split_once(' ') {
            Some((scheme, token))
                if (scheme.eq_ignore_ascii_case("token")
                    || scheme.eq_ignore_ascii_case("bearer"))
                    && !token.is_empty()
                    && !token.contains(' ') =>
            {
                Credential::Token(token.to_owned())
            }
            _ => Credential::Malformed,
        },
        _ => Credential::Malformed,
    }
}

/// Looks up a live scoped token without consulting cookies or the local control token.
pub(crate) fn live_token(
    state: S,
    live: &Live,
    credential: &Credential,
) -> Result<Option<TokenInfo>, Fail> {
    let Credential::Token(secret) = credential else {
        return Ok(None);
    };
    state.tokens(live).authenticate(secret).map_err(dbf)
}

/// Reads a push source's settings blob, `enabled` flag, and local-ownership status.
pub(crate) fn source_status(
    live: &Live,
    source: &str,
) -> Result<(Option<Value>, bool, bool), Fail> {
    let settings = live
        .db
        .read(|c| c.setting_json(&format!("source:{source}")))
        .map_err(dbf)?;
    let setting_enabled = settings
        .as_ref()
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true);
    let local = ownership::is_local(&live.db, source).map_err(dbf)?;
    Ok((settings, setting_enabled, local))
}

/// Reason an intake request was refused during authentication.
pub(crate) enum AuthFailure {
    /// Failed-auth limiter is active; carries `Retry-After` seconds.
    Throttled(u64),
    Missing,
    Invalid,
    WrongScope,
}

/// Independent failed-auth limiter and concurrency/rate admission gate for one intake endpoint.
pub struct ScrobbleAdmission {
    pub limiter: UnlockLimiter,
    pub gate: Admission,
}

impl ScrobbleAdmission {
    pub fn new(burst: f64, rate: f64, max_inflight: usize) -> Self {
        Self {
            limiter: UnlockLimiter::default(),
            gate: Admission::new(burst, rate, max_inflight),
        }
    }

    pub(crate) fn check_throttled(
        &self,
        now: f64,
        peer: &str,
        make_error: impl FnOnce(AuthFailure) -> Fail,
    ) -> Result<(), Fail> {
        match self.limiter.retry_after(peer, now) {
            Some(retry) => Err(make_error(AuthFailure::Throttled(retry))),
            None => Ok(()),
        }
    }

    pub(crate) fn failed_auth(&self, now: f64, peer: &str) {
        self.limiter.failed(peer, now);
    }

    /// Requires an unlocked vault, passes the failed-auth limiter, parses the Authorization
    /// header, validates the token, and runs `check` against the token metadata.
    pub(crate) fn authenticate_with<T>(
        &self,
        state: S,
        ctx: &Ctx,
        check: impl FnOnce(&TokenInfo) -> Option<T>,
        make_error: impl Fn(AuthFailure) -> Fail,
    ) -> Result<(Arc<Live>, T), Fail> {
        let live = state.require_unlocked()?;
        let now = clock_seconds(&state.cfg.clock);
        self.check_throttled(now, &ctx.peer, &make_error)?;
        let credential = parse_credential(ctx);
        match &credential {
            Credential::Missing => return Err(make_error(AuthFailure::Missing)),
            Credential::Malformed => {
                self.failed_auth(now, &ctx.peer);
                return Err(make_error(AuthFailure::Invalid));
            }
            Credential::Token(_) => {}
        }
        let Some(info) = live_token(state, &live, &credential)? else {
            self.failed_auth(now, &ctx.peer);
            return Err(make_error(AuthFailure::Invalid));
        };
        let Some(authorized) = check(&info) else {
            return Err(make_error(AuthFailure::WrongScope));
        };
        Ok((live, authorized))
    }

    /// Requires an unlocked vault, passes the failed-auth limiter, parses the Authorization
    /// header, validates the token, and enforces the explicit `scope` (never implied by `admin`).
    pub(crate) fn authenticate(
        &self,
        state: S,
        ctx: &Ctx,
        scope: &str,
        make_error: impl Fn(AuthFailure) -> Fail,
    ) -> Result<Arc<Live>, Fail> {
        let (live, ()) = self.authenticate_with(
            state,
            ctx,
            |info| info.has_explicit(scope).then_some(()),
            make_error,
        )?;
        Ok(live)
    }

    pub(crate) fn acquire_slot(
        &self,
        on_throttled: impl FnOnce() -> Fail,
    ) -> Result<AdmissionGuard, Fail> {
        self.gate.acquire().ok_or_else(on_throttled)
    }
}

/// Generation-fenced, abortable expiration state for a transient `now` slot.
///
/// Store mutations (`set_now` / `clear_now_if_source`) MUST commit before advancing the
/// generation or cancelling the previous expiration timer, so a failed database write never
/// leaves a previously persisted presence orphaned without its timer.
pub struct ExpiringPresence {
    pub now_gen: AtomicU64,
    pub now_timer: Mutex<Option<AbortHandle>>,
}

impl Default for ExpiringPresence {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpiringPresence {
    pub fn new() -> Self {
        Self {
            now_gen: AtomicU64::new(0),
            now_timer: Mutex::new(None),
        }
    }

    /// Commits `set_now` first; only after `Ok(_)` advances the generation and aborts any
    /// previous expiration timer under the slot lock.
    pub fn commit_set<T>(&self, commit: impl FnOnce() -> Result<T, Fail>) -> Result<u64, Fail> {
        commit()?;
        let mut slot = self.now_timer.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.now_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        Ok(generation)
    }

    /// Commits `clear_now_if_source` first; only after `Ok(_)` advances the generation and
    /// aborts any pending expiration timer under the slot lock.
    pub fn commit_clear<T>(&self, commit: impl FnOnce() -> Result<T, Fail>) -> Result<(), Fail> {
        commit()?;
        let mut slot = self.now_timer.lock().unwrap_or_else(|e| e.into_inner());
        self.now_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(prev) = slot.take() {
            prev.abort();
        }
        Ok(())
    }

    /// Installs the newly spawned expiration timer for `generation`, aborting it immediately
    /// if a newer mutation has already superseded `generation`.
    pub fn install_timer(&self, generation: u64, handle: AbortHandle) {
        let mut slot = self.now_timer.lock().unwrap_or_else(|e| e.into_inner());
        if self.now_gen.load(Ordering::SeqCst) == generation {
            if let Some(prev) = slot.replace(handle) {
                prev.abort();
            }
        } else {
            handle.abort();
        }
    }

    /// Runs `clear` and clears the timer handle only if `generation` is still current.
    pub fn clear_if_current(&self, generation: u64, clear: impl FnOnce()) {
        let mut slot = self.now_timer.lock().unwrap_or_else(|e| e.into_inner());
        if self.now_gen.load(Ordering::SeqCst) == generation {
            clear();
            *slot = None;
        }
    }

    /// Cancels any pending expiration timer.
    pub fn abort_pending(&self) {
        if let Ok(mut slot) = self.now_timer.lock() {
            if let Some(prev) = slot.take() {
                prev.abort();
            }
        }
    }
}

impl Drop for ExpiringPresence {
    fn drop(&mut self) {
        self.abort_pending();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn failed_commit_preserves_previous_generation_and_timer() {
        let presence = ExpiringPresence::new();

        // Install an initial presence and its expiration timer.
        let gen1 = presence.commit_set(|| Ok(())).unwrap();
        assert_eq!(gen1, 1);
        let task1 = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let handle1 = task1.abort_handle();
        presence.install_timer(gen1, handle1.clone());

        // A failing replacement write must NOT bump the generation or abort the active timer.
        let err = presence
            .commit_set::<()>(|| Err(Fail::new(500)))
            .unwrap_err();
        assert_eq!(err.status, 500);
        assert_eq!(presence.now_gen.load(Ordering::SeqCst), gen1);
        assert!(!handle1.is_finished(), "active timer must stay alive");
        assert!(presence.now_timer.lock().unwrap().is_some());

        // A failing clear write must also leave the active generation and timer intact.
        let err = presence
            .commit_clear::<()>(|| Err(Fail::new(500)))
            .unwrap_err();
        assert_eq!(err.status, 500);
        assert_eq!(presence.now_gen.load(Ordering::SeqCst), gen1);
        assert!(!handle1.is_finished(), "active timer must stay alive");
        assert!(presence.now_timer.lock().unwrap().is_some());

        // A succeeding replacement advances generation and aborts the previous timer.
        let gen2 = presence.commit_set(|| Ok(())).unwrap();
        assert_eq!(gen2, 2);
        tokio::task::yield_now().await;
        assert!(
            handle1.is_finished(),
            "previous timer must abort after commit"
        );
        assert!(presence.now_timer.lock().unwrap().is_none());

        // Installing a timer for the stale generation aborts it immediately.
        let stale_task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let stale_handle = stale_task.abort_handle();
        presence.install_timer(gen1, stale_handle.clone());
        tokio::task::yield_now().await;
        assert!(stale_handle.is_finished());

        // clear_if_current ignores stale generations and clears the current one.
        let mut cleared = false;
        presence.clear_if_current(gen1, || cleared = true);
        assert!(!cleared);
        let task2 = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        presence.install_timer(gen2, task2.abort_handle());
        presence.clear_if_current(gen2, || cleared = true);
        assert!(cleared);
        assert!(presence.now_timer.lock().unwrap().is_none());
    }
}
