//! 8.3 yearly highlights: `GET /v1/wrapped/{year}` (`docs/WRAPPED.md`).
//!
//! No new calculation lives here. The year becomes a [`StatsQuery`] of the wrapped section and
//! runs as a job of the 4.1 summary machinery (`handlers2::summary_exec`): same `read`
//! authorization, view filter *before* any aggregation, principal-bound jobs and cache, bounded
//! pages and budgets (422 on overrun, never a partial answer), the same policy send barrier, and
//! a pending job is polled at `GET /v1/summary/jobs/{id}`.
//!
//! Authorization precedes the year and parameter checks (401/403 before 400).
use crate::handlers::S;
use crate::handlers2::{summary_exec, Op};
use crate::http::{Ctx, Fail, R};
use crate::stats_routes::{authorized, only};
use kapi_model::Utc;
use kapi_store::stats::{Period, StatsQuery};
use std::sync::Arc;

type C = Arc<Ctx>;

const MINUTE: i64 = 60_000_000;

/// `{year}` must be exactly four ASCII digits.
fn year_of(text: &str) -> Option<i64> {
    (text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.bytes().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
}

/// `GET /v1/wrapped/{year}[?tz=]`: 1970 up to the current local year (the year in progress is
/// `partial`); anything else is `400 BAD_REQUEST` (a bad path value, not a query one).
pub async fn wrapped(state: S<'_>, ctx: C) -> R {
    let zone = authorized(state, &ctx).await?;
    let text = ctx.param(0);
    let year = year_of(text).ok_or_else(|| Fail::new(400))?;
    let now = state.clock();
    if year > zone.local(now).0 {
        return Err(Fail::new(400));
    }
    let period = Period::parse(text, &zone).map_err(|_| Fail::new(400))?;
    only(&ctx, &["tz"])?;
    // the answer says how far the data runs; a whole minute keeps equal requests on one job
    let through = (now < period.end)
        .then(|| Utc::from_micros(now.micros() - now.micros().rem_euclid(MINUTE)))
        .flatten();
    let query = StatsQuery::wrapped(period, through);
    query.validate().map_err(|_| Fail::new(400))?;
    summary_exec(state, ctx, Op::Stats(query)).await
}
