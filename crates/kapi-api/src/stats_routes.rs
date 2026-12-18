//! 7.0.1 statistics endpoints (`docs/ISTATISTIK-API.md`): `/v1/stats/summary`,
//! `/v1/stats/detail/{section}`, `/v1/stats/series` and `/v1/stats/top`.
//!
//! They are thin: the parameters become a [`StatsQuery`] and the request runs as a job of the
//! 4.1 summary machinery (`summary_routes::summary_exec`): same `read` authorization, same
//! principal/view-bound jobs and cache, same pages and SQL/row/group budgets (422 on overrun,
//! never a partial answer), same policy send barrier, and a pending job is polled at
//! `GET /v1/summary/jobs/{id}` (cancel with `DELETE`). All visibility decisions (view event
//! types, hide rules, usage kinds, work permission, device names) are taken inside the store
//! *before* anything is aggregated; this module never sees a hidden row.
//!
//! Authorization precedes parameter validation (401/403 before 400): an anonymous caller learns
//! nothing, not even which parameters are well-formed.
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::summary_routes::{summary_exec, Op};
use crate::util::ascii_int;
use crate::vault_session::blocking_ctx as blocking;
use kapi_model::Zone;
use kapi_store::stats::{top_kind, Grain, Period, Section, StatsQuery};
use std::sync::Arc;

type C = Arc<Ctx>;

/// Every route authorizes first (the job runner authorizes again under its own mutex hold) and
/// resolves the calendar of its boundaries: `?tz=` or the vault's time zone (P.4).
pub(crate) async fn authorized(state: S<'_>, ctx: &C) -> Result<Zone, Fail> {
    blocking(state, ctx, |state, ctx| {
        state.with_state(|| {
            state.authorize(ctx, "read", &[])?;
            let live = state.require_unlocked()?;
            state.zone_for(&live, ctx)
        })
    })
    .await
}

/// Query names a route understands; anything else is a 400 (typos must not pass silently).
pub(crate) fn only(ctx: &Ctx, allowed: &[&str]) -> Result<(), Fail> {
    if ctx
        .query
        .0
        .iter()
        .all(|(name, _)| allowed.contains(&name.as_str()))
    {
        Ok(())
    } else {
        Err(Fail::query_invalid())
    }
}

fn limit(ctx: &Ctx, default: i64) -> Result<i64, Fail> {
    ctx.query.get("limit").map_or(Ok(default), |text| {
        ascii_int(text).ok_or_else(Fail::query_invalid)
    })
}

fn compare(ctx: &Ctx) -> Result<bool, Fail> {
    match ctx.query.get("compare") {
        None | Some("true") | Some("1") => Ok(true),
        Some("false") | Some("0") => Ok(false),
        Some(_) => Err(Fail::query_invalid()),
    }
}

fn invalid<T>(result: Result<T, kapi_store::Error>) -> Result<T, Fail> {
    result.map_err(|_| Fail::query_invalid())
}

async fn run(state: S<'_>, ctx: C, query: StatsQuery) -> R {
    invalid(query.validate())?;
    summary_exec(state, ctx, Op::Stats(query)).await
}

/// `GET /v1/stats/summary?period=2026-W47[&limit=10][&device_id=][&compare=true]`
pub async fn summary(state: S<'_>, ctx: C) -> R {
    let zone = authorized(state, &ctx).await?;
    only(&ctx, &["period", "limit", "device_id", "compare", "tz"])?;
    let period = invalid(Period::parse(
        ctx.query.get("period").ok_or_else(Fail::query_invalid)?,
        &zone,
    ))?;
    let query = StatsQuery::for_period(
        Section::Summary,
        period,
        compare(&ctx)?,
        limit(&ctx, 10)?,
        ctx.query.get("device_id").map(str::to_owned),
        state.clock(),
    );
    run(state, ctx, query).await
}

/// `GET /v1/stats/detail/{music|watch|games|books|usage|work}?period=…`
pub async fn detail(state: S<'_>, ctx: C) -> R {
    let zone = authorized(state, &ctx).await?;
    only(&ctx, &["period", "limit", "device_id", "compare", "tz"])?;
    let section = Section::parse_detail(ctx.param(0)).ok_or_else(|| Fail::new(404))?;
    let period = invalid(Period::parse(
        ctx.query.get("period").ok_or_else(Fail::query_invalid)?,
        &zone,
    ))?;
    let query = StatsQuery::for_period(
        section,
        period,
        compare(&ctx)?,
        limit(&ctx, 10)?,
        ctx.query.get("device_id").map(str::to_owned),
        state.clock(),
    );
    run(state, ctx, query).await
}

/// `period=…` or `start=YYYY-MM-DD&end=YYYY-MM-DD` (end exclusive), never both.
fn range(ctx: &Ctx, zone: &Zone, allow_all: bool) -> Result<Period, Fail> {
    let (period, start, end) = (
        ctx.query.get("period"),
        ctx.query.get("start"),
        ctx.query.get("end"),
    );
    match (period, start, end) {
        (Some("all"), None, None) if allow_all => Ok(Period::all(zone)),
        (Some(text), None, None) => invalid(Period::parse(text, zone)),
        (None, Some(start), Some(end)) => invalid(Period::range(start, end, zone)),
        _ => Err(Fail::query_invalid()),
    }
}

/// `GET /v1/stats/series?(period=… | start=…&end=…)[&bucket=hour|day|week|month][&device_id=]`
pub async fn series(state: S<'_>, ctx: C) -> R {
    let zone = authorized(state, &ctx).await?;
    only(
        &ctx,
        &["period", "start", "end", "bucket", "device_id", "tz"],
    )?;
    let period = range(&ctx, &zone, false)?;
    let grain = match ctx.query.get("bucket") {
        None => period.kind.grain(),
        Some(text) => Grain::parse(text).ok_or_else(Fail::query_invalid)?,
    };
    let query = StatsQuery {
        section: Section::Series,
        period,
        previous: None,
        grain,
        limit: 1,
        device_id: ctx.query.get("device_id").map(str::to_owned),
    };
    run(state, ctx, query).await
}

/// `GET /v1/stats/top?kind=artists&(period=… | period=all | start=…&end=…)[&limit=10][&device_id=]`
pub async fn top(state: S<'_>, ctx: C) -> R {
    let zone = authorized(state, &ctx).await?;
    only(
        &ctx,
        &["kind", "period", "start", "end", "limit", "device_id", "tz"],
    )?;
    let kind = ctx
        .query
        .get("kind")
        .and_then(top_kind)
        .ok_or_else(Fail::query_invalid)?;
    let query = StatsQuery {
        section: Section::Top(kind),
        period: range(&ctx, &zone, true)?,
        previous: None,
        grain: Grain::None,
        limit: limit(&ctx, 10)?,
        device_id: ctx.query.get("device_id").map(str::to_owned),
    };
    run(state, ctx, query).await
}
