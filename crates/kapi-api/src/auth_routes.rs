//! Asynchronous authentication and vault lock/unlock handlers.
use crate::handlers::{login_cookies, no_content, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::vault_access::verify_or_unlock;
use crate::vault_session::blocking_ctx as blocking;
use std::sync::Arc;

type C = Arc<Ctx>;

/// Authentication only (no view or input checks): rejects an unauthenticated or unauthorized
/// caller before it can take a shared admission slot.
pub(crate) async fn preauthorize(state: S<'_>, ctx: &C, scope: &'static str) -> Result<(), Fail> {
    blocking(state, ctx, move |state, ctx| {
        state.with_state(|| state.authorize(ctx, scope, &[]).map(|_| ()))
    })
    .await
}

pub async fn unlock(state: S<'_>, ctx: C) -> R {
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    let lc = state.lifecycle().await;
    verify_or_unlock(state, &lc, &ctx.peer, &password).await?;
    no_content()
}

pub async fn lock(state: S<'_>, ctx: C) -> R {
    let lc = state.lifecycle().await;
    blocking(state, &ctx, |state, ctx| {
        state.with_state(|| state.authorize(ctx, "control", &[]).map(|_| ()))
    })
    .await?;
    lc.lock(true).await;
    no_content()
}

pub async fn panel_login(state: S<'_>, ctx: C) -> R {
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    let lc = state.lifecycle().await;
    verify_or_unlock(state, &lc, &ctx.peer, &password).await?;
    let (identifier, csrf) = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            state.require_unlocked()?;
            state.panel.sessions.remove(
                ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                    .as_deref(),
            );
            state.panel.sessions.create().ok_or_else(|| Fail::new(500))
        })
    })
    .await?;
    let mut response = crate::util::empty(204);
    login_cookies(&mut response, &identifier, &csrf, ctx.scheme == "https");
    Ok(response)
}
