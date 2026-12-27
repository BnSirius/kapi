//! Unified persistent media catalog & local search routes:
//!
//! * `GET /v1/media/{id}` — unified item detail (metadata + cache merge + children/history
//!   summaries + matching review).
//! * `GET /v1/media/{id}/children` — optional `?season=N` (strict query).
//! * `GET /v1/media/{id}/history` — optional `?limit=&cursor=` (indexed cursor pagination).
//! * `GET /v1/search` — required `?q=`, optional `&kind=&limit=` (strict query, view-scoped).
use crate::bridge::{kview, Policy};
use crate::handlers::{ok, S};
use crate::http::{Ctx, Fail, R};
use crate::state::dbf;
use crate::util::ascii_int;
use kapi_store::catalog::{
    self, Catalog, MediaKind, DEFAULT_HISTORY_LIMIT, DEFAULT_SEARCH_LIMIT, MAX_HISTORY_LIMIT,
    MAX_ITEM_ID_CHARS, MAX_SEARCH_LIMIT,
};
use kapi_store::Error as StoreError;

const MAX_SEASON: i64 = 10_000;
const MAX_SEARCH_QUERY_CHARS: usize = 200;

fn strict_query(ctx: &Ctx, allowed: &[&str]) -> Result<(), Fail> {
    ctx.query.only(allowed)
}

fn media_item_id(ctx: &Ctx) -> Result<&str, Fail> {
    let id = ctx.param(0);
    if id.is_empty()
        || id.chars().count() > MAX_ITEM_ID_CHARS
        || id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(Fail::new(404));
    }
    Ok(id)
}

fn parse_season(ctx: &Ctx) -> Result<Option<i64>, Fail> {
    match ctx.query.get("season") {
        None => Ok(None),
        Some(text) => ascii_int(text)
            .filter(|n| (1..=MAX_SEASON).contains(n))
            .map(Some)
            .ok_or_else(Fail::query_invalid),
    }
}

fn parse_limit(ctx: &Ctx, default: usize, max: usize) -> Result<usize, Fail> {
    match ctx.query.get("limit") {
        None => Ok(default),
        Some(text) => ascii_int(text)
            .filter(|n| *n >= 1 && *n <= max as i64)
            .map(|n| n as usize)
            .ok_or_else(Fail::query_invalid),
    }
}

fn parse_kind(ctx: &Ctx) -> Result<Option<MediaKind>, Fail> {
    match ctx.query.get("kind") {
        None => Ok(None),
        Some(text) => MediaKind::parse(text)
            .map(Some)
            .ok_or_else(Fail::query_invalid),
    }
}

fn map_catalog_err(err: StoreError) -> Fail {
    match err {
        StoreError::Value(_) | StoreError::Invalid => Fail::query_invalid(),
        StoreError::ViewMissing => Fail::new(404),
        other => dbf(other),
    }
}

/// `GET /v1/media/{id}`
pub fn get_item(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(ctx, &[])?;
        let id = media_item_id(ctx)?;
        let policy = Policy(kview(&view)?);
        let detail = live
            .db
            .read(|c| Catalog::get_detail(c, id, &view, Some(&policy)))
            .map_err(map_catalog_err)?
            .ok_or_else(|| Fail::new(404))?;
        ok(&detail)
    })
}

/// `GET /v1/media/{id}/children`
pub fn get_children(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(ctx, &["season"])?;
        let id = media_item_id(ctx)?;
        let season = parse_season(ctx)?;
        let policy = Policy(kview(&view)?);
        let payload = live
            .db
            .read(|c| Catalog::list_children(c, id, season, &view, Some(&policy)))
            .map_err(map_catalog_err)?
            .ok_or_else(|| Fail::new(404))?;
        ok(&payload)
    })
}

/// `GET /v1/media/{id}/history`
pub fn get_history(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(ctx, &["limit", "cursor"])?;
        let id = media_item_id(ctx)?;
        let limit = parse_limit(ctx, DEFAULT_HISTORY_LIMIT, MAX_HISTORY_LIMIT)?;
        let cursor = ctx.query.get("cursor");
        let policy = Policy(kview(&view)?);
        let payload = live
            .db
            .read(|c| Catalog::list_history(c, id, &view, Some(&policy), limit, cursor))
            .map_err(map_catalog_err)?
            .ok_or_else(|| Fail::new(404))?;
        ok(&payload)
    })
}

/// `GET /v1/search`
pub fn search(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        strict_query(ctx, &["q", "kind", "limit"])?;
        let q = ctx.query.get("q").ok_or_else(Fail::query_invalid)?;
        let trimmed = q.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > MAX_SEARCH_QUERY_CHARS
            || trimmed.chars().any(char::is_control)
        {
            return Err(Fail::query_invalid());
        }
        let kind = parse_kind(ctx)?;
        let limit = parse_limit(ctx, DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT)?;
        let payload = live
            .db
            .read(|c| catalog::search(c, trimmed, kind, &view, limit))
            .map_err(map_catalog_err)?;
        ok(&payload)
    })
}
