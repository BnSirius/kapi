//! Account management endpoints (`/v1/account/password`, `/v1/account/recovery-key`).
use crate::codes;
use crate::handlers::{no_content, ok, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::{dbf, Live};
use crate::sync_helpers::{limited, wrong, MAX_SECRET};
use kapi_store::sync_control as control;
use kapi_store::Error as StoreError;
use serde_json::json;
use std::sync::Arc;

pub fn change_password(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["current", "new"])?;
    let current = req_str(&body, "current")?;
    let new = req_str(&body, "new")?;
    if current.chars().count() > MAX_SECRET || new.chars().count() > MAX_SECRET {
        return Err(Fail::coded(400, codes::ACCOUNT_INPUT));
    }
    if new.chars().count() < crate::MIN_PASSWORD {
        return Err(Fail::coded(400, codes::ACCOUNT_PASSWORD_SHORT));
    }
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
        limited(state, ctx)
    })?;
    // The KDF runs without the API mutex so other requests are not held up.
    match state.vault.change_password(&current, &new) {
        Ok(()) => {
            // Other panel sessions log in again with the new password; the caller stays in.
            // Passwordless local sessions (7.3) end too.
            state.webapp.sessions.clear_local();
            state.panel.sessions.clear_others(
                ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                    .as_deref(),
            );
            no_content()
        }
        Err(StoreError::Unlock) => Err(wrong(state, ctx, codes::ACCOUNT_PASSWORD_WRONG)),
        Err(StoreError::PasswordTooShort) => Err(Fail::coded(400, codes::ACCOUNT_PASSWORD_SHORT)),
        Err(other) => Err(dbf(other)),
    }
}

pub fn rotate_recovery_key(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if password.chars().count() > MAX_SECRET {
        return Err(Fail::coded(400, codes::ACCOUNT_INPUT));
    }
    let live: Arc<Live> = state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        limited(state, ctx)?;
        Ok(live)
    })?;
    match control::rotate_recovery_key(&live.db, &state.vault, &password) {
        Ok(key) => ok(&json!({ "recovery_key": key.as_str() })),
        Err(StoreError::Unlock) => Err(wrong(state, ctx, codes::ACCOUNT_PASSWORD_WRONG)),
        Err(other) => Err(dbf(other)),
    }
}
