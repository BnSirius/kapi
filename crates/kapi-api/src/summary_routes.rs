//! Summary and stats/wrapped job endpoints (`/v1/summary`, `/v1/summary/jobs/{id}`).
use crate::auth_routes::preauthorize;
use crate::handlers::{no_content, S};
use crate::http::{Ctx, Fail, R};
use crate::runner::{SummaryFail, SummaryParams};
use crate::util::ascii_int;
use crate::vault_session::{blocking_ctx as blocking, gated};
use kapi_model::json_text;
use serde_json::json;
use std::sync::Arc;

type C = Arc<Ctx>;

pub(crate) enum Op {
    Start(SummaryParams),
    /// A 7.0.1 stats request (`stats_routes.rs`); it shares the summary job store and gates.
    Stats(kapi_store::stats::StatsQuery),
    Get(String),
    Cancel(String),
}

fn summary_fail(fail: SummaryFail) -> Fail {
    match fail {
        SummaryFail::Missing => Fail::new(404),
        SummaryFail::Stale => Fail::new(409),
        SummaryFail::Busy => Fail::with(429, "retry-after", "1"),
        SummaryFail::Invalid => Fail::query_invalid(),
        SummaryFail::Budget => Fail::budget(),
        SummaryFail::Locked => Fail::new(503),
        SummaryFail::Internal => Fail::new(500),
    }
}

/// One real worker, no queue; the slot is freed by the worker, not by its awaiter.
pub(crate) async fn summary_exec(state: S<'_>, ctx: C, op: Op) -> R {
    // P7-05: poll/cancel come here without an earlier authorization hop. The single worker
    // slot must not be spent (or held while waiting for the global mutex) by a caller that is
    // not even authenticated: authenticate first, then take the slot.
    if matches!(op, Op::Get(_) | Op::Cancel(_)) {
        preauthorize(state, &ctx, "read").await?;
    }
    let Some(slot) = state.summary_worker.acquire() else {
        return Err(Fail::with(429, "retry-after", "1"));
    };
    let outcome = blocking(state, &ctx, move |state, ctx| {
        let _slot = slot;
        state.with_state(|| {
            let info = state.authorize(ctx, "read", &[])?;
            let (live, _, view) = state.read_view(ctx)?;
            if let Op::Start(params) = &op {
                // Parameter rules of `SummaryJobs.start`; invalid → 400 whatever backend is wired.
                let valid = (1970..=9998).contains(&params.year)
                    && params.month.is_none_or(|m| (1..=12).contains(&m))
                    && (1..=20).contains(&params.limit)
                    && kapi_store::device::validate_filter(params.device_id.as_deref()).is_ok();
                if !valid {
                    return Err(Fail::query_invalid());
                }
            }
            let backend = Arc::clone(&live.summaries);
            let job = match &op {
                Op::Start(params) => backend
                    .start(&info.id, &view, params)
                    .map_err(summary_fail)?,
                Op::Stats(query) => {
                    // a ranking the view may not show is refused, never silently emptied
                    if !query.allowed_for(&view) {
                        return Err(Fail::new(403));
                    }
                    backend
                        .start_stats(&info.id, &view, query)
                        .map_err(summary_fail)?
                }
                Op::Get(id) | Op::Cancel(id) => {
                    backend.get(id, &info.id, &view).map_err(summary_fail)?;
                    id.clone()
                }
            };
            if matches!(op, Op::Cancel(_)) {
                backend.discard(&job);
                return Ok((info.id, job, None, live.gen, true, backend));
            }
            let result = backend.advance(&job).map_err(summary_fail)?;
            Ok((info.id, job, result, live.gen, false, backend))
        })
    })
    .await?;
    let (principal, job, result, gen, cancelled, backend) = outcome;
    if cancelled {
        // The cancelled job's frames are policy-relevant: wait for in-flight writes first.
        state
            .policy_sends
            .drain()
            .await
            .map_err(|_| Fail::new(500))?;
        return no_content();
    }
    let (status, text) = match result {
        Some(text) => (200, text),
        None => (
            202,
            json_text(&json!({"status": "pending", "job_id": job})).unwrap_or_default(),
        ),
    };
    let check_ctx = Arc::clone(&ctx);
    gated(
        state,
        status,
        "application/json",
        text.into_bytes(),
        &[],
        move |checker| {
            let current = checker.authorize(&check_ctx, "read", &[])?;
            let (_, _, view) = checker.read_view(&check_ctx)?;
            // The reference: `state.summaries is not service` (a lock/unlock in between) → 403.
            let current_live = checker.live().ok_or_else(|| Fail::new(403))?;
            if current_live.gen != gen || current.id != principal {
                return Err(Fail::new(403));
            }
            backend
                .get(&job, &current.id, &view)
                .map_err(|_| Fail::new(409))
        },
    )
    .await
}

const ALLOWED_QUERY: &[&str] = &["year", "month", "limit", "device_id", "tz"];

fn check_query(ctx: &Ctx) -> Result<(), Fail> {
    crate::stats_routes::only(ctx, ALLOWED_QUERY)
}

pub async fn get_summary(state: S<'_>, ctx: C) -> R {
    // Validation: `year` is a required query parameter → 400 before auth.
    let year = ctx
        .query
        .get("year")
        .ok_or_else(Fail::query_invalid)?
        .to_owned();
    let parse = |value: Option<&str>| -> Result<Option<i64>, Fail> {
        value
            .map(|v| ascii_int(v).ok_or_else(Fail::query_invalid))
            .transpose()
    };
    // authorization precedes parameter conversion errors (the reference converts inside `run`)
    let zone = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            state.authorize(ctx, "read", &[])?;
            let live = state.require_unlocked()?;
            state.zone_for(&live, ctx)
        })
    })
    .await?;
    check_query(&ctx)?;
    let params = SummaryParams {
        year: parse(Some(&year))?.unwrap_or_default(),
        month: parse(ctx.query.get("month"))?,
        limit: parse(Some(ctx.query.get("limit").unwrap_or("10")))?.unwrap_or(10),
        device_id: ctx.query.get("device_id").map(str::to_owned),
        zone,
    };
    summary_exec(state, ctx, Op::Start(params)).await
}

pub async fn get_job(state: S<'_>, ctx: C) -> R {
    let id = ctx.param(0).to_owned();
    summary_exec(state, ctx, Op::Get(id)).await
}

pub async fn cancel_job(state: S<'_>, ctx: C) -> R {
    let id = ctx.param(0).to_owned();
    summary_exec(state, ctx, Op::Cancel(id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Query;
    use axum::http::HeaderMap;
    use bytes::Bytes;

    fn ctx(query: &str) -> Ctx {
        Ctx {
            method: "GET".into(),
            path: "/v1/summary".into(),
            query: Query::parse(query),
            headers: HeaderMap::new(),
            body: Bytes::new(),
            peer: "127.0.0.1".into(),
            scheme: "http",
            params: Vec::new(),
            owner_read: false,
            policy: None,
        }
    }

    #[test]
    fn unknown_query_parameters_are_rejected() {
        for bad in ["year=2026&mont=5", "year=2026&view=owner"] {
            let fail = check_query(&ctx(bad)).expect_err(bad);
            assert_eq!(fail.status, 400, "{bad}");
            assert_eq!(fail.code, Some(crate::codes::QUERY_INVALID), "{bad}");
        }
        assert!(check_query(&ctx("year=2026&month=5&limit=10&device_id=dev-1&tz=UTC")).is_ok());
    }
}
