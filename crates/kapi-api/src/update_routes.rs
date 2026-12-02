//! 7.5a: `GET|PUT /v1/update`, the owner's view of the signed update check (K28).
//!
//! The check itself (fetch, signature, cache, package hints) lives in `kapi-server::update`; this
//! module only exposes it through [`UpdateHost`], so the API crate needs no HTTP client and tests
//! can inject a fake. Neither route touches the network: `GET` answers from the cache the
//! background check (or `kapi update check`) wrote, `PUT` flips the on/off setting.
use crate::handlers::{ok, owner_only, S};
use crate::http::{object, Ctx, Fail, R};
use serde_json::Value;

/// What the server provides for the update routes (`Config::update`).
pub trait UpdateHost: Send + Sync {
    /// The cached status as the JSON of `GET /v1/update`. Must not block on the network.
    fn status(&self) -> Value;
    /// Stores the on/off setting; returns the new status, `None` when it could not be saved.
    fn set_enabled(&self, enabled: bool) -> Option<Value>;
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
