//! K59: the anonymous pairing relay of the VDS (server role = group owner).
//!
//! `POST /v1/sync/pair/request`, `GET /v1/sync/pair/{pair_id}` and `POST /v1/sync/pair/confirm`
//! carry the joiner's `request`, the owner's `offer`, the joiner's `confirm` and the owner's
//! `complete` over HTTPS so that nobody copies five messages by hand. There is no session,
//! cookie or token: every message is already proven and sealed to the pairing channel (the
//! secret code of the invite, `kapi_sync::pairing`), and the owner's human still compares both
//! fingerprints and approves in the panel (`POST /v1/sync/approve`) before an `offer` exists.
//!
//! Only the server role (`Role::relays_pairing`)
//! answers; every other core, and every rejection that could say something about the invite's
//! state (no live invite, unknown or expired id, wrong code, wrong pair), is the SAME
//! `404 PAIR_UNKNOWN`. A malformed JSON body is the only other `400`. Admission comes first
//! (per client address token bucket and a server-wide in-flight cap, `AppState::pair_gate`);
//! a refused request changes nothing. No handler logs and no reply echoes a request value.
use crate::codes;
use crate::handlers::S;
use crate::http::{object, Ctx, Fail, R};
use crate::sync_helpers::{sync_fail, text, MAX_MESSAGE, MAX_SHORT};
use crate::util::json_response;
use kapi_store::sync_pairing as pairing;
use kapi_store::Error as StoreError;
use serde_json::json;

/// The one answer for everything that must not tell the caller more.
fn unknown() -> Fail {
    Fail::coded(404, codes::PAIR_UNKNOWN)
}

/// Server role only, then the admission gate; the permit lives until the handler returns.
fn admit(state: S, ctx: &Ctx) -> Result<kapi_sync_io::https::GlobalPermit, Fail> {
    if !state.cfg.role().relays_pairing() {
        return Err(unknown());
    }
    let key = crate::sessions::client_key(&ctx.peer);
    state
        .pair_gate
        .admit_anonymous(&key, state.clock().micros())
        .map_err(|reject| {
            Fail::with(
                reject.status,
                "retry-after",
                reject.retry_after.unwrap_or(1).to_string(),
            )
        })
}

/// A store rejection of the relay is the uniform answer; a database failure stays a 500.
fn relay_fail(error: StoreError) -> Fail {
    match error {
        StoreError::Value(_) | StoreError::Invalid => unknown(),
        other => sync_fail(other),
    }
}

/// `POST /v1/sync/pair/request` `{"request": "<armored>"}` → `202 {"pair_id"}`.
pub fn request(state: S, ctx: &Ctx) -> R {
    let _permit = admit(state, ctx)?;
    let body = object(ctx, &["request"])?;
    let request = text(&body, "request", MAX_MESSAGE)?;
    state.with_live(|live| {
        let info =
            pairing::owner_open_request(&live.db, &request, state.clock()).map_err(relay_fail)?;
        Ok(json_response(202, &json!({ "pair_id": info.pair_id })))
    })
}

/// `GET /v1/sync/pair/{pair_id}` → `{"state": "requested"|"approved"|"done"|"rejected",
/// "offer"?, "complete"?}`.
pub fn status(state: S, ctx: &Ctx) -> R {
    let _permit = admit(state, ctx)?;
    let pair_id = ctx.param(0);
    if pair_id.is_empty() || pair_id.len() > MAX_SHORT {
        return Err(unknown());
    }
    state.with_live(|live| {
        let at = state.clock();
        let view = live
            .db
            .read(|c| pairing::owner_relay_view(c, pair_id, at))
            .map_err(relay_fail)?
            .ok_or_else(unknown)?;
        let mut out = json!({ "state": view.state });
        if let Some(map) = out.as_object_mut() {
            if let Some(offer) = view.offer {
                map.insert("offer".into(), json!(offer));
            }
            if let Some(complete) = view.complete {
                map.insert("complete".into(), json!(complete));
            }
        }
        Ok(json_response(200, &out))
    })
}

/// `POST /v1/sync/pair/confirm` `{"pair_id", "confirm"}` → `200 {"complete"}`. The pairing
/// must already be approved by the owner; the same confirm again returns the same `complete`.
pub fn confirm(state: S, ctx: &Ctx) -> R {
    let _permit = admit(state, ctx)?;
    let body = object(ctx, &["pair_id", "confirm"])?;
    let pair_id = text(&body, "pair_id", MAX_SHORT)?;
    let confirm = text(&body, "confirm", MAX_MESSAGE)?;
    state.with_live(|live| {
        let at = state.clock();
        let view = live
            .db
            .read(|c| pairing::owner_relay_view(c, &pair_id, at))
            .map_err(relay_fail)?;
        if !view.is_some_and(|v| matches!(v.state, "approved" | "done")) {
            return Err(unknown());
        }
        let done = pairing::owner_finalize(&live.db, &confirm, at).map_err(relay_fail)?;
        // the confirm must belong to the pair the caller named
        let same = pairing::owner_resend_complete(&live.db, &pair_id, at)
            .is_ok_and(|complete| complete == done.complete);
        if !same {
            return Err(unknown());
        }
        state.wake_sync();
        Ok(json_response(200, &json!({ "complete": done.complete })))
    })
}
