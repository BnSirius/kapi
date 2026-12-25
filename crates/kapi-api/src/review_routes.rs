//! Show, movie and game reviews & ratings routes and the embedded public showcase.
//!
//! * `GET /v1/reviews` — owner sees all (`private` + `public`); restricted views see only
//!   `public` reviews allowed by their `view_rules` (asking for `visibility=private` is `403`).
//! * `GET /v1/reviews/{kind}/{item_key}` — single review detail (restricted view gets `404` on
//!   `private` or rule-hidden reviews).
//! * `PUT /v1/reviews/{kind}/{item_key}` — owner-only upsert (default `visibility: "private"`),
//!   queues `review.set` in the same SQLite transaction.
//! * `DELETE /v1/reviews/{kind}/{item_key}` — owner-only idempotent tombstone delete (`204`),
//!   queues `review.set` in the same SQLite transaction.
//! * `GET /public/reviews` — anonymous read gated by the built-in `public` view (`404` when
//!   disabled or locked); returns only `visibility == 'public'`, non-tombstoned, non-rule-hidden
//!   rows with no internal fields (`by`, `device_id`, `changed_at`, `tombstone`).
//! * `GET /reviews`, `GET /reviews/`, `GET /reviews/app.js`, `GET /reviews/style.css` —
//!   zero-CDN, strict-CSP read-only showcase page gated by the built-in `public` view (`404`
//!   when disabled or locked).
use crate::handlers::{no_content, ok, S};
use crate::http::{object, opt_bool, req_str, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::{dbf, AppState};
use crate::util::{ascii_int, set_header, Resp};
use axum::body::Body;
use axum::http::Response;
use kapi_store::reviews::{
    self, Kind, ListFilter, Sort, UpsertInput, Visibility, DEFAULT_LIMIT, MAX_LIMIT,
    MAX_PUBLIC_LIMIT,
};
use kapi_store::Error as StoreError;
use serde_json::{json, Value};
use std::collections::HashSet;

/// Strict CSP for the embedded public reviews showcase: zero CDN, zero inline script/style.
pub const SHOWCASE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";

const SHOWCASE_HTML: &str = include_str!("reviews_showcase/index.html");
const SHOWCASE_JS: &str = include_str!("reviews_showcase/app.js");
const SHOWCASE_CSS: &str = include_str!("reviews_showcase/style.css");

/// Security headers applied to every response under `/reviews` and `/reviews/*`.
pub fn showcase_headers(response: &mut Resp) {
    set_header(response, "content-security-policy", SHOWCASE_CSP);
    set_header(response, "x-frame-options", "DENY");
    set_header(response, "cross-origin-resource-policy", "same-origin");
    set_header(response, "cross-origin-opener-policy", "same-origin");
    set_header(
        response,
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    );
}

fn strict_query(ctx: &Ctx, allowed: &[&str]) -> Result<(), Fail> {
    ctx.query.only(allowed)?;
    let mut seen = HashSet::new();
    for (name, _) in &ctx.query.0 {
        if !seen.insert(name.as_str()) {
            return Err(Fail::query_invalid());
        }
    }
    Ok(())
}

fn parse_kind_param(ctx: &Ctx) -> Result<Option<Kind>, Fail> {
    match ctx.query.get("kind") {
        None => Ok(None),
        Some(text) => Kind::parse(text).map(Some).ok_or_else(Fail::query_invalid),
    }
}

fn parse_visibility_param(ctx: &Ctx) -> Result<Option<Visibility>, Fail> {
    match ctx.query.get("visibility") {
        None => Ok(None),
        Some(text) => Visibility::parse(text)
            .map(Some)
            .ok_or_else(Fail::query_invalid),
    }
}

fn parse_sort_param(ctx: &Ctx) -> Result<Sort, Fail> {
    match ctx.query.get("sort") {
        None => Ok(Sort::Updated),
        Some(text) => Sort::parse(text).ok_or_else(Fail::query_invalid),
    }
}

fn parse_limit_param(ctx: &Ctx, max: usize) -> Result<usize, Fail> {
    match ctx.query.get("limit") {
        None => Ok(DEFAULT_LIMIT.min(max)),
        Some(text) => ascii_int(text)
            .filter(|n| *n >= 1 && *n <= max as i64)
            .map(|n| n as usize)
            .ok_or_else(Fail::query_invalid),
    }
}

fn parse_min_rating_param(ctx: &Ctx) -> Result<Option<u8>, Fail> {
    match ctx.query.get("min_rating") {
        None => Ok(None),
        Some(text) => ascii_int(text)
            .filter(|n| (1..=10).contains(n))
            .map(|n| Some(n as u8))
            .ok_or_else(Fail::query_invalid),
    }
}

fn review_target(ctx: &Ctx) -> Result<(Kind, String), Fail> {
    let kind = Kind::parse(ctx.param(0)).ok_or_else(|| Fail::new(404))?;
    let item_key = reviews::validate_item_key(ctx.param(1)).map_err(|_| Fail::new(404))?;
    Ok((kind, item_key))
}

struct ParsedBody {
    title: String,
    rating: Option<u8>,
    body: String,
    spoiler: bool,
    visibility: Visibility,
}

fn parse_put_body(ctx: &Ctx) -> Result<ParsedBody, Fail> {
    let map = object(ctx, &["title", "rating", "body", "spoiler", "visibility"])?;
    let raw_title = req_str(&map, "title")?;
    let rating = match map.get("rating") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(v) if (1..=10).contains(&v) => Some(v as u8),
            Some(_) => return Err(Fail::field_invalid()),
            None => return Err(Fail::field_type()),
        },
        Some(_) => return Err(Fail::field_type()),
    };
    let raw_body = match map.get("body") {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(_) => return Err(Fail::field_type()),
    };
    let spoiler = opt_bool(&map, "spoiler", false)?;
    let visibility = match map.get("visibility") {
        None => Visibility::Private,
        Some(Value::String(text)) => Visibility::parse(text).ok_or_else(Fail::field_invalid)?,
        Some(_) => return Err(Fail::field_type()),
    };
    let title = reviews::validate_title(&raw_title).map_err(|_| Fail::field_invalid())?;
    let body = reviews::validate_body(&raw_body).map_err(|_| Fail::field_invalid())?;
    if rating.is_none() && body.is_empty() {
        return Err(Fail::field_invalid());
    }
    Ok(ParsedBody {
        title,
        rating,
        body,
        spoiler,
        visibility,
    })
}

fn map_query_err(err: StoreError) -> Fail {
    match err {
        StoreError::Value(_) | StoreError::Invalid => Fail::query_invalid(),
        StoreError::ViewMissing => Fail::new(404),
        other => dbf(other),
    }
}

/// `GET /v1/reviews`
pub fn list_reviews(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(
            ctx,
            &[
                "kind",
                "visibility",
                "min_rating",
                "sort",
                "limit",
                "cursor",
            ],
        )?;
        let kind = parse_kind_param(ctx)?;
        let visibility = parse_visibility_param(ctx)?;
        let min_rating = parse_min_rating_param(ctx)?;
        let sort = parse_sort_param(ctx)?;
        let limit = parse_limit_param(ctx, MAX_LIMIT)?;
        let cursor = ctx.query.get("cursor").map(str::to_owned);
        if view.id != "owner" && visibility == Some(Visibility::Private) {
            return Err(Fail::new(403));
        }
        let filter = ListFilter {
            kind,
            visibility,
            min_rating,
            sort,
            limit,
            cursor,
        };
        let page = live
            .db
            .read(|c| reviews::list(c, &view, &filter))
            .map_err(map_query_err)?;
        let items: Vec<Value> = page
            .items
            .iter()
            .map(reviews::Review::to_api_value)
            .collect();
        ok(&json!({
            "items": items,
            "next_cursor": page.next_cursor,
        }))
    })
}

/// `GET /v1/reviews/{kind}/{item_key}`
pub fn get_review(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(ctx, &[])?;
        let (kind, item_key) = review_target(ctx)?;
        let review = live
            .db
            .read(|c| reviews::get_for_view(c, &view, kind, &item_key))
            .map_err(dbf)?
            .ok_or_else(|| Fail::new(404))?;
        ok(&review.to_api_value())
    })
}

/// `PUT /v1/reviews/{kind}/{item_key}`
pub fn put_review(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        strict_query(ctx, &[])?;
        let parsed = parse_put_body(ctx)?;
        let (kind, item_key) = review_target(ctx)?;
        let now = state.clock().timestamp();
        let input = UpsertInput {
            kind,
            item_key,
            title: parsed.title,
            rating: parsed.rating,
            body: parsed.body,
            spoiler: parsed.spoiler,
            visibility: parsed.visibility,
        };
        let saved = live
            .db
            .transaction(|c| reviews::upsert(c, &input, &now))
            .map_err(|err| match err {
                StoreError::Value(_) | StoreError::Invalid => Fail::field_invalid(),
                other => dbf(other),
            })?;
        ok(&saved.to_api_value())
    })
}

/// `DELETE /v1/reviews/{kind}/{item_key}`
pub fn delete_review(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        strict_query(ctx, &[])?;
        let (kind, item_key) = review_target(ctx)?;
        let now = state.clock().timestamp();
        live.db
            .transaction(|c| reviews::delete(c, kind, &item_key, &now))
            .map_err(dbf)?;
        no_content()
    })
}

/// `GET /public/reviews`
pub fn public_reviews(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, _) = state.read_view(ctx)?;
        strict_query(ctx, &["kind", "sort", "limit", "cursor"])?;
        let kind = parse_kind_param(ctx)?;
        let sort = parse_sort_param(ctx)?;
        let limit = parse_limit_param(ctx, MAX_PUBLIC_LIMIT)?;
        let cursor = ctx.query.get("cursor").map(str::to_owned);
        let filter = ListFilter {
            kind,
            visibility: Some(Visibility::Public),
            min_rating: None,
            sort,
            limit,
            cursor,
        };
        let page = live
            .db
            .read(|c| reviews::list_public(c, &filter))
            .map_err(map_query_err)?;
        let items: Vec<Value> = page
            .items
            .iter()
            .map(reviews::Review::to_public_value)
            .collect();
        ok(&json!({
            "items": items,
            "next_cursor": page.next_cursor,
        }))
    })
}

// ---- VDS Public Reviews Showcase (`/reviews`, `/reviews/`, `/reviews/app.js`, `/reviews/style.css`)

fn require_public_view(state: &AppState) -> Result<(), Fail> {
    let live = state.live().ok_or_else(|| Fail::new(404))?;
    let resolved = state.views(&live).resolve("public");
    match resolved {
        Ok(_) => Ok(()),
        Err(StoreError::ViewMissing) => Err(Fail::new(404)),
        Err(other) => Err(dbf(other)),
    }
}

fn static_reply(bytes: &'static str, content_type: &'static str) -> Resp {
    let mut response = Response::new(Body::from(bytes.as_bytes().to_vec()));
    set_header(&mut response, "content-type", content_type);
    response
}

/// `GET /reviews` and `GET /reviews/`
pub fn showcase_page(state: S, _ctx: &Ctx) -> R {
    state.with_state(|| {
        require_public_view(state)?;
        Ok(static_reply(SHOWCASE_HTML, "text/html; charset=utf-8"))
    })
}

/// `GET /reviews/app.js`
pub fn showcase_js(state: S, _ctx: &Ctx) -> R {
    state.with_state(|| {
        require_public_view(state)?;
        Ok(static_reply(SHOWCASE_JS, "text/javascript; charset=utf-8"))
    })
}

/// `GET /reviews/style.css`
pub fn showcase_css(state: S, _ctx: &Ctx) -> R {
    state.with_state(|| {
        require_public_view(state)?;
        Ok(static_reply(SHOWCASE_CSS, "text/css; charset=utf-8"))
    })
}
