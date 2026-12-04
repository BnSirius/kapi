//! 7.5a: `GET|PUT /v1/update`, the owner's view of the signed update check (K28).
//!
//! The check itself (fetch, signature, cache, package hints) lives in `kapi-server::update`; this
//! module only exposes it through [`UpdateHost`], so the API crate needs no HTTP client and tests
//! can inject a fake. `GET` and `PUT` never touch the network: `GET` answers from the cache the
//! background check (or `kapi update check`) wrote, `PUT` flips the on/off setting.
use crate::codes;
use crate::handlers::{ok, owner_only, S};
use crate::http::{object, Ctx, Fail, R};
use serde_json::Value;

/// What the server provides for the update routes (`Config::update`).
pub trait UpdateHost: Send + Sync {
    /// The cached status as the JSON of `GET /v1/update`. Must not block on the network.
    fn status(&self) -> Value;
    /// Stores the on/off setting; returns the new status, `None` when it could not be saved.
    fn set_enabled(&self, enabled: bool) -> Option<Value>;
    /// 7.5c "Şimdi denetle": runs one check now (the same fetch, signature and stored result as
    /// the periodic one; blocks on the network up to the fetch timeouts). The default (a host
    /// that cannot check) is `Unavailable`.
    fn check_now(&self) -> CheckNow {
        CheckNow::Unavailable
    }
}

/// The outcome of [`UpdateHost::check_now`].
pub enum CheckNow {
    /// A check ran (it may have failed: the status then carries `error`); the new status.
    Done(Value),
    /// The automatic check is switched off: `409 UPDATE_DISABLED`.
    Disabled,
    /// Another manual check ran less than a minute ago: `429` with this `Retry-After`.
    TooSoon { retry_after_s: u64 },
    /// This host cannot check: `404`.
    Unavailable,
}

/// `GET /v1/update` (owner): the cached status; `404` when this core has no update service.
///
/// 7.5b: the tray's local control credential may read it too (it only learns the cached status;
/// `PUT` stays `admin`).
pub fn get(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let info = state.authorize(ctx, "admin", &["control"])?;
    if info.view != "owner" {
        return Err(Fail::new(403));
    }
    state.require_unlocked()?;
    let Some(host) = state.cfg.update.as_ref() else {
        return Err(Fail::new(404));
    };
    ok(&host.status())
}

/// `PUT /v1/update {"enabled": bool}` (owner): turns the automatic check on or off.
pub fn put(state: S<'_>, ctx: &Ctx) -> R {
    let body = object(ctx, &["enabled"])?;
    let enabled = match body.get("enabled") {
        Some(Value::Bool(flag)) => *flag,
        None => return Err(Fail::field_missing()),
        Some(_) => return Err(Fail::field_type()),
    };
    let _guard = state.mutex.lock();
    owner_only(state, ctx)?;
    let Some(host) = state.cfg.update.as_ref() else {
        return Err(Fail::new(404));
    };
    let status = host.set_enabled(enabled).ok_or_else(|| Fail::new(500))?;
    ok(&status)
}

/// `POST /v1/update/check` (owner): "Şimdi denetle", one check now; answers like `GET`.
///
/// Same callers as `GET` (admin, the tray's `control` credential, the passwordless local app
/// session): it changes no stored data beyond the cached check result, it only triggers the
/// outbound request the background task makes anyway. The API mutex is released before the
/// fetch (up to ~40 s), so a slow network never stalls other routes.
pub fn check(state: S<'_>, ctx: &Ctx) -> R {
    let host = {
        let _guard = state.mutex.lock();
        let info = state.authorize(ctx, "admin", &["control"])?;
        if info.view != "owner" {
            return Err(Fail::new(403));
        }
        state.require_unlocked()?;
        state.cfg.update.clone().ok_or_else(|| Fail::new(404))?
    };
    match host.check_now() {
        CheckNow::Done(status) => ok(&status),
        CheckNow::Disabled => {
            let mut fail = Fail::coded(409, codes::UPDATE_DISABLED);
            fail.text = Some("Otomatik güncelleme denetimi kapalı; önce aç.");
            Err(fail)
        }
        CheckNow::TooSoon { retry_after_s } => Err(Fail::with(
            429,
            "retry-after",
            retry_after_s.clamp(1, 60).to_string(),
        )),
        CheckNow::Unavailable => Err(Fail::new(404)),
    }
}
