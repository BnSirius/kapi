//! Incremental change feed (`GET /v1/changes`) and opt-in signed webhooks (`/v1/webhooks`).
use crate::bridge::{kview, Policy};
use crate::codes;
use crate::handlers::{no_content, ok, S};
use crate::http::{object, opt_bool, parse_limit, req_str, str_list, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::dbf;
use crate::util::json_response;
use kapi_store::changes::{self, ChangesError, DEFAULT_LIMIT, MAX_LIMIT};
use kapi_store::webhooks;
use kapi_store::Error as StoreError;
use serde_json::json;

/// `GET /v1/changes?cursor=<fp>:<seq>&limit=<1..=200>`
pub fn list_changes(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        ctx.query.only(&["cursor", "limit"])?;
        let cursor = ctx.query.get("cursor");
        let limit = parse_limit(ctx, DEFAULT_LIMIT, MAX_LIMIT)?;
        let policy = Policy(kview(&view)?);
        let page = changes::list_changes(&live.db, &view, Some(&policy), cursor, limit).map_err(
            |err| match err {
                ChangesError::InvalidCursor => Fail::query_invalid(),
                ChangesError::CursorExpired => Fail::coded(409, codes::CURSOR_EXPIRED),
                ChangesError::Store(store_err) => dbf(store_err),
            },
        )?;
        ok(&json!({
            "changes": page.changes,
            "next_cursor": page.next_cursor,
            "has_more": page.has_more,
        }))
    })
}

/// `GET /v1/webhooks` (owner/admin only; never exposes `secret_hex`).
pub fn list_webhooks(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ctx.query.only(&[])?;
        let items = webhooks::list_webhooks(&live.db).map_err(dbf)?;
        ok(&json!({ "webhooks": items }))
    })
}

/// `POST /v1/webhooks` (owner/admin only; returns `secret` once at creation).
pub fn create_webhook(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ctx.query.only(&[])?;
        let body = object(
            ctx,
            &["name", "url", "events", "allow_local", "enabled", "view_id"],
        )?;
        let name = req_str(&body, "name")?;
        let url = req_str(&body, "url")?;
        let events = str_list(&body, "events")?;
        let allow_local = opt_bool(&body, "allow_local", false)?;
        let enabled = opt_bool(&body, "enabled", false)?;
        let view_id = match body.get("view_id") {
            None => None,
            Some(serde_json::Value::String(v)) => Some(v.as_str()),
            Some(_) => return Err(Fail::field_type()),
        };
        let created = webhooks::create_webhook_with_view(
            &live.db,
            &name,
            &url,
            &events,
            allow_local,
            enabled,
            view_id,
        )
        .map_err(|err| match err {
            StoreError::Value(_) | StoreError::Invalid => Fail::field_invalid(),
            other => dbf(other),
        })?;
        Ok(json_response(201, &json!(created)))
    })
}

/// `DELETE /v1/webhooks/{id}` (owner/admin only; `404` when absent).
pub fn delete_webhook(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
        ctx.query.only(&[])?;
        let id = ctx.param(0);
        let deleted = state.delete_webhook(id).map_err(dbf)?;
        if !deleted {
            return Err(Fail::new(404));
        }
        no_content()
    })
}
