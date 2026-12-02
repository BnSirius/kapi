//! Asynchronous handlers: lock/unlock/login, sources, summaries, media.
//!
//! They serialize with the lifecycle lock, run their synchronous parts on the blocking pool
//! under the API mutex, and send summary/media bodies through the policy send barrier.
use crate::bridge::{kview, KView};
use crate::handlers::{append_cookie, login_cookies, no_content, ok, owner_only, S};
use crate::http::{any_object, object, optional_object, req_str, Ctx, Fail, R};
use crate::runner::{SourceFail, SourceHost, SummaryFail, SummaryParams};
use crate::state::{clock_seconds, dbf, Live};
use crate::util::{ascii_int, empty, json_response, percent_encode, raw_json, set_header, Resp};
use kapi_model::{json_text, Event};
use kapi_store::queries;
use kapi_store::views::View as StoreView;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type C = Arc<Ctx>;

/// Runs a synchronous section on the blocking pool; a panic is a 500.
pub async fn blocking<T: Send + 'static>(
    state: S<'_>,
    ctx: &C,
    work: impl FnOnce(&Arc<crate::state::AppState>, &Ctx) -> Result<T, Fail> + Send + 'static,
) -> Result<T, Fail> {
    let (state, ctx) = (Arc::clone(state), Arc::clone(ctx));
    tokio::task::spawn_blocking(move || work(&state, &ctx))
        .await
        .map_err(|_| Fail::new(500))?
}

// ---- unlock / lock / panel login -------------------------------------------------------------------

pub async fn unlock(state: S<'_>, ctx: C) -> R {
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    let _lifecycle = state.lifecycle.lock().await;
    let retry = state
        .limiter
        .retry_after(&ctx.peer, clock_seconds(&state.cfg.clock));
    if let Some(retry) = retry {
        return Err(Fail::with(429, "retry-after", retry.to_string()));
    }
    // Already unlocked: the password is still verified (same answers as when locked), so
    // `204` is never an unauthenticated "is the vault open" oracle.
    let opened = if state.locked() {
        state.unlock(&password).await.is_ok()
    } else {
        let vault = Arc::clone(&state.vault);
        tokio::task::spawn_blocking(move || vault.verify_password(&password))
            .await
            .unwrap_or(false)
    };
    if !opened {
        state
            .limiter
            .failed(&ctx.peer, clock_seconds(&state.cfg.clock));
        return Err(Fail::new(401));
    }
    no_content()
}

pub async fn lock(state: S<'_>, ctx: C) -> R {
    let _lifecycle = state.lifecycle.lock().await;
    blocking(state, &ctx, |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, "control", &[]).map(|_| ())
    })
    .await?;
    state.lock(true).await;
    no_content()
}

pub async fn panel_login(state: S<'_>, ctx: C) -> R {
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    let _lifecycle = state.lifecycle.lock().await;
    let retry = state
        .limiter
        .retry_after(&ctx.peer, clock_seconds(&state.cfg.clock));
    if let Some(retry) = retry {
        return Err(Fail::with(429, "retry-after", retry.to_string()));
    }
    let verified = if state.locked() {
        state.unlock(&password).await.is_ok()
    } else {
        let vault = Arc::clone(&state.vault);
        tokio::task::spawn_blocking(move || vault.verify_password(&password))
            .await
            .unwrap_or(false)
    };
    if !verified {
        state
            .limiter
            .failed(&ctx.peer, clock_seconds(&state.cfg.clock));
        return Err(Fail::new(401));
    }
    let (identifier, csrf) = blocking(state, &ctx, |state, ctx| {
        let _guard = state.mutex.lock();
        state.require_unlocked()?;
        state.sessions.remove(
            ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                .as_deref(),
        );
        state.sessions.create().ok_or_else(|| Fail::new(500))
    })
    .await?;
    let mut response = empty(204);
    login_cookies(&mut response, &identifier, &csrf, ctx.scheme == "https");
    Ok(response)
}

// ---- sources ------------------------------------------------------------------------------------------------

/// Defense in depth: source settings are configuration, never credentials.
pub fn safe_settings(value: &Value) -> Value {
    const SENSITIVE: [&str; 7] = [
        "secret",
        "token",
        "password",
        "api_key",
        "client_id",
        "authorization",
        "credential",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, item)| {
                    (key.ends_with("_set") && item.is_boolean())
                        || !SENSITIVE
                            .iter()
                            .any(|part| key.to_lowercase().contains(part))
                })
                .map(|(key, item)| (key.clone(), safe_settings(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(safe_settings).collect()),
        other => other.clone(),
    }
}

fn source(state: S<'_>, name: &str) -> Result<Arc<dyn SourceHost>, Fail> {
    match state.runner() {
        Some(runner) if runner.available().iter().any(|n| n == name) => Ok(runner),
        _ => Err(Fail::new(404)),
    }
}

/// Mutating source routes: a listed-but-never-collected source (K5) answers a fixed 409.
fn collectable_source(state: S<'_>, name: &str) -> Result<Arc<dyn SourceHost>, Fail> {
    let runner = source(state, name)?;
    if runner.server_role_disabled(name).is_some() {
        return Err(Fail::coded(409, crate::codes::SERVER_ROLE_LOCAL_SOURCE));
    }
    Ok(runner)
}

fn mark_server_role(target: &mut Map<String, Value>, runner: &Arc<dyn SourceHost>, name: &str) {
    if let Some(Value::Object(extra)) = runner.server_role_disabled(name) {
        target.insert("server_role_disabled".into(), json!(true));
        target.extend(extra);
    }
}

fn source_detail(runner: &Arc<dyn SourceHost>, name: &str, owner_view: bool) -> Value {
    let mut detail = Map::new();
    mark_server_role(&mut detail, runner, name);
    detail.insert("settings".into(), safe_settings(&runner.settings(name)));
    detail.insert(
        "status".into(),
        runner.status().get(name).cloned().unwrap_or(Value::Null),
    );
    if owner_view {
        if let Some(ownership) = runner.ownership(name) {
            detail.insert("ownership".into(), ownership);
        }
    }
    Value::Object(detail)
}

pub fn list_sources(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let info = state.authorize(ctx, "admin", &[])?;
    let Some(runner) = state.runner() else {
        return ok(&json!([]));
    };
    let statuses = runner.status();
    let items: Vec<Value> = runner
        .available()
        .iter()
        .map(|name| {
            let status = statuses.get(name).cloned().unwrap_or(Value::Null);
            let mut item = Map::new();
            item.insert("name".into(), json!(name));
            mark_server_role(&mut item, &runner, name);
            if info.view == "owner" {
                if let Some(ownership) = runner.ownership(name) {
                    item.insert("ownership".into(), ownership);
                }
            }
            item.insert(
                "enabled".into(),
                status.get("enabled").cloned().unwrap_or(Value::Null),
            );
            item.insert("status".into(), status);
            Value::Object(item)
        })
        .collect();
    ok(&Value::Array(items))
}

pub fn get_source(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let info = state.authorize(ctx, "admin", &[])?;
    let runner = source(state, ctx.param(0))?;
    ok(&source_detail(&runner, ctx.param(0), info.view == "owner"))
}

fn runner_error(fail: SourceFail) -> Fail {
    match fail {
        SourceFail::Conflict => Fail::new(409),
        SourceFail::Timeout => Fail::new(504),
        SourceFail::Invalid => Fail::field_invalid(),
        _ => Fail::new(400),
    }
}

/// Request flag of `PUT /v1/sources/{name}` (never a stored setting): switch the other enabled
/// music source off in the same transaction. Only `true` is accepted.
const REPLACE_MUSIC_SOURCE: &str = "replace_music_source";

pub async fn put_source(state: S<'_>, ctx: C) -> R {
    let mut settings = any_object(&ctx)?;
    let replace = match settings.remove(REPLACE_MUSIC_SOURCE) {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(Fail::field_invalid()),
    };
    let _lifecycle = state.lifecycle.lock().await;
    let (runner, closed) = blocking(state, &ctx, move |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, "admin", &[])?;
        let runner = collectable_source(state, ctx.param(0))?;
        let settings = Value::Object(settings);
        let closed = if replace {
            runner.set_settings_replacing(ctx.param(0), &settings)
        } else {
            runner
                .set_settings(ctx.param(0), &settings)
                .map(|()| Vec::new())
        }
        .map_err(|_| Fail::field_invalid())?;
        Ok((runner, closed))
    })
    .await?;
    // A replaced source ends exactly like a disabled one: its task is awaited and not restarted.
    for other in &closed {
        runner.reload(other).await;
    }
    runner.reload(ctx.param(0)).await;
    blocking(state, &ctx, move |state, ctx| {
        let _guard = state.mutex.lock();
        state.require_unlocked()?;
        state.publish_status()?;
        let info = state.authorize(ctx, "admin", &[])?;
        Ok(source_detail(&runner, ctx.param(0), info.view == "owner"))
    })
    .await
    .map(|detail| json_response(200, &detail))
}

pub async fn delete_source(state: S<'_>, ctx: C) -> R {
    let _lifecycle = state.lifecycle.lock().await;
    let deleted = blocking(state, &ctx, |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, "admin", &[])?;
        let runner = collectable_source(state, ctx.param(0))?;
        let live = state.require_unlocked()?;
        let deleted = runner.purge(ctx.param(0));
        // Purged source data is output policy data: invalidate queued old frames, then close
        // streams (same order as `put_device`; the ACK barrier in `app.rs` drains the rest).
        live.ingest.advance_privacy_revision();
        state.bus.close("source_data_purged", Value::Null);
        Ok(deleted)
    })
    .await?;
    ok(&json!({ "deleted": deleted }))
}

pub async fn test_source(state: S<'_>, ctx: C) -> R {
    let candidate = optional_object(&ctx)?.unwrap_or_default();
    let _lifecycle = state.lifecycle.lock().await;
    let runner = blocking(state, &ctx, |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, "admin", &[])?;
        collectable_source(state, ctx.param(0))
    })
    .await?;
    let name = ctx.param(0).to_owned();
    let Some(test) = runner.test_connection(&name, Value::Object(candidate)) else {
        return Err(Fail::new(404));
    };
    {
        let now = clock_seconds(&state.cfg.clock);
        let mut attempts = crate::sessions::lock(&state.test_attempts);
        if attempts.get(&name).is_some_and(|last| now - last < 3.0) {
            return Err(Fail::with(429, "retry-after", "3"));
        }
        attempts.insert(name.clone(), now);
    }
    ok(&test.await.map_err(runner_error)?)
}

pub async fn trakt_auth(state: S<'_>, ctx: C, action: &'static str) -> R {
    let _lifecycle = state.lifecycle.lock().await;
    let runner = blocking(state, &ctx, |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, "admin", &[])?;
        source(state, "trakt")
    })
    .await?;
    let Some(call) = runner.source_auth("trakt", action) else {
        return Err(Fail::new(404));
    };
    match call.await {
        Ok(result) => {
            if action != "status" {
                blocking(state, &ctx, |state, _| state.publish_status().map(|_| ())).await?;
            }
            ok(&result)
        }
        Err(SourceFail::Suspended) => {
            let mut fail = Fail::new(409);
            fail.text = Some("Toplama duraklatıldı");
            fail.code = Some(crate::codes::SOURCE_SUSPENDED);
            Err(fail)
        }
        Err(SourceFail::Reason(reason)) => {
            // The panel reads `detail` as the machine reason (`trakt_*`); `code` is its stable
            // upper-case twin.
            use crate::codes as c;
            const REASONS: [(&str, &str); 6] = [
                ("trakt_auth_required", c::TRAKT_AUTH_REQUIRED),
                ("trakt_auth_denied", c::TRAKT_AUTH_DENIED),
                ("trakt_token_expired", c::TRAKT_TOKEN_EXPIRED),
                ("trakt_rate_limited", c::TRAKT_RATE_LIMITED),
                ("trakt_unavailable", c::TRAKT_UNAVAILABLE),
                ("trakt_invalid_client", c::TRAKT_INVALID_CLIENT),
            ];
            let (text, code) = REASONS
                .iter()
                .copied()
                .find(|(text, _)| *text == reason.as_str())
                .unwrap_or(("trakt_unavailable", c::TRAKT_UNAVAILABLE));
            let mut fail = Fail::new(400);
            fail.text = Some(text);
            fail.code = Some(code);
            Err(fail)
        }
        Err(_) => Err(Fail::new(400)),
    }
}

/// The claim body is a hand-off record: exactly its six keys with their JSON types (the values
/// are judged by the store, which answers `FIELD_INVALID`). Checked after the owner gate (an
/// unprivileged caller gets 403 whatever it sent) and before the source lookup, so a malformed
/// body is the same `400` whatever the source name.
fn check_handoff_record(map: &Map<String, Value>) -> Result<(), Fail> {
    const KEYS: [&str; 6] = [
        "version",
        "source",
        "issuer",
        "target",
        "generation",
        "cursor",
    ];
    if map.keys().any(|k| !KEYS.contains(&k.as_str())) {
        return Err(Fail::field_unknown());
    }
    for (key, fits) in [
        (
            "version",
            (|v: &Value| v.is_i64() || v.is_u64()) as fn(&Value) -> bool,
        ),
        ("source", Value::is_string),
        ("issuer", Value::is_string),
        ("target", Value::is_string),
        ("generation", |v: &Value| v.is_i64() || v.is_u64()),
        ("cursor", Value::is_object),
    ] {
        match map.get(key) {
            None => return Err(Fail::field_missing()),
            Some(value) if fits(value) => {}
            Some(_) => return Err(Fail::field_type()),
        }
    }
    Ok(())
}

pub async fn transfer(state: S<'_>, ctx: C, action: &'static str) -> R {
    let value = if action == "release" {
        let body = object(&ctx, &["target"])?;
        Value::String(req_str(&body, "target")?)
    } else {
        Value::Object(any_object(&ctx)?)
    };
    let _lifecycle = state.lifecycle.lock().await;
    let checked = value.clone();
    let runner = blocking(state, &ctx, move |state, ctx| {
        let _guard = state.mutex.lock();
        owner_only(state, ctx)?;
        if let Value::Object(record) = &checked {
            check_handoff_record(record)?;
        }
        collectable_source(state, ctx.param(0))
    })
    .await?;
    let name = ctx.param(0).to_owned();
    let Some(call) = runner.transfer(&name, action, value) else {
        return Err(Fail::new(404));
    };
    let result = call.await.map_err(runner_error)?;
    blocking(state, &ctx, |state, _| {
        let _guard = state.mutex.lock();
        state.require_unlocked()?;
        state.publish_status().map(|_| ())
    })
    .await?;
    ok(&result)
}

// ---- the policy send gate for non-streaming bodies -----------------------------------------------------------------

/// Drops a registered send at the first body poll that yields data: the hand-off to hyper.
struct GuardedBody {
    inner: axum::body::Body,
    guard: Option<crate::stream::SendGuard>,
}

impl http_body::Body for GuardedBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, axum::Error>>> {
        let polled = std::pin::Pin::new(&mut self.inner).poll_frame(cx);
        if polled.is_ready() {
            self.guard.take();
        }
        polled
    }
}

/// The reference `MediaResponse`: register BEFORE the final policy read; a failed read answers
/// with the original status and a fixed detail (401/403/503 keep theirs, G9: others read
/// `bulunamadı`); the registration ends at hand-off.
pub async fn gated(
    state: S<'_>,
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    headers: &[(&str, &str)],
    valid: impl FnOnce() -> Result<(), Fail> + Send + 'static,
) -> R {
    let guard = state.policy_sends.begin();
    let checked = tokio::task::spawn_blocking(valid)
        .await
        .map_err(|_| Fail::new(500))?;
    let mut response = match checked {
        Err(fail) => {
            let text = match fail.status {
                401 | 403 | 503 => None,
                _ => Some("bulunamadı"),
            };
            let mut failure = Fail::new(fail.status);
            failure.text = text;
            failure.into_response(false)
        }
        Ok(()) => {
            let mut response = raw_json(status, body);
            set_header(&mut response, "content-type", content_type);
            for (name, value) in headers {
                set_header(&mut response, name, value);
            }
            response
        }
    };
    let (parts, inner) = response.into_parts();
    response = Resp::from_parts(
        parts,
        axum::body::Body::new(GuardedBody {
            inner,
            guard: Some(guard),
        }),
    );
    Ok(response)
}

// ---- summaries ---------------------------------------------------------------------------------------------------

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

/// Authentication only (no view or input checks): rejects an unauthenticated or unauthorized
/// caller before it can take a shared admission slot.
pub(crate) async fn preauthorize(state: S<'_>, ctx: &C, scope: &'static str) -> Result<(), Fail> {
    blocking(state, ctx, move |state, ctx| {
        let _guard = state.mutex.lock();
        state.authorize(ctx, scope, &[]).map(|_| ())
    })
    .await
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
        let _guard = state.mutex.lock();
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
            return Ok((info.id, job, None, live, true, backend));
        }
        let result = backend.advance(&job).map_err(summary_fail)?;
        Ok((info.id, job, result, live, false, backend))
    })
    .await?;
    let (principal, job, result, live, cancelled, backend) = outcome;
    drop(live);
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
    let checker = Arc::clone(state);
    let check_ctx = Arc::clone(&ctx);
    gated(
        state,
        status,
        "application/json",
        text.into_bytes(),
        &[],
        move || {
            let _guard = checker.mutex.lock();
            let current = checker.authorize(&check_ctx, "read", &[])?;
            let (_, _, view) = checker.read_view(&check_ctx)?;
            // The reference: `state.summaries is not service` (a lock/unlock in between) → 403.
            let current_live = checker.live().ok_or_else(|| Fail::new(403))?;
            if !Arc::ptr_eq(&current_live.summaries, &backend) || current.id != principal {
                return Err(Fail::new(403));
            }
            backend
                .get(&job, &current.id, &view)
                .map_err(|_| Fail::new(409))
        },
    )
    .await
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
    let auth = {
        let ctx = Arc::clone(&ctx);
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || {
            let _guard = state.mutex.lock();
            state.authorize(&ctx, "read", &[])?;
            let live = state.require_unlocked()?;
            state.zone_for(&live, &ctx)
        })
        .await
        .map_err(|_| Fail::new(500))?
    };
    let zone = auth?;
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

// ---- media -----------------------------------------------------------------------------------------------------------

/// Content-only identity of a media target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub provider: &'static str,
    pub kind: String,
    pub ids: Vec<i64>,
    pub artist: String,
    pub title: String,
    pub album: String,
}

impl Target {
    pub fn to_value(&self) -> Value {
        json!({
            "provider": self.provider, "kind": self.kind, "ids": self.ids,
            "artist": self.artist, "title": self.title, "album": self.album,
        })
    }
    /// Never trust an event's arbitrary content key: derive it from the content.
    pub fn key(&self) -> String {
        use sha2::{Digest, Sha256};
        if self.kind == "track_length" {
            // K33: the track length cache is keyed by the normalized artist and title alone.
            return kapi_store::track_length::key(&self.artist, &self.title);
        }
        hex::encode(Sha256::digest(
            json_text(&self.to_value()).unwrap_or_default().as_bytes(),
        ))
    }
}

fn integer(value: Option<&Value>, minimum: i64, maximum: i64) -> Option<i64> {
    let number = value?.as_i64()?;
    (minimum..=maximum).contains(&number).then_some(number)
}

fn text(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (!kapi_model::py_strip(text).is_empty() && text.chars().count() <= 500)
        .then(|| kapi_model::normalize(text))
}

pub fn target_for(event: &Event) -> Option<Target> {
    use kapi_model::{EventType, Source};
    let meta = &event.meta;
    if event.source == Source::Trakt
        && matches!(event.event_type, EventType::Watch | EventType::Rating)
    {
        let kind = meta.get("type").and_then(Value::as_str);
        let blank = |kind: &str, ids: Vec<i64>| Target {
            provider: "tmdb",
            kind: kind.to_owned(),
            ids,
            artist: String::new(),
            title: String::new(),
            album: String::new(),
        };
        match kind {
            Some(kind @ ("movie" | "show")) => {
                return integer(meta.get("tmdb_id"), 1, 2_147_483_647)
                    .map(|id| blank(kind, vec![id]));
            }
            Some(kind @ ("episode" | "season")) => {
                let mut ids = vec![
                    integer(meta.get("show_tmdb_id"), 1, 2_147_483_647)?,
                    integer(meta.get("season"), 0, 10_000)?,
                ];
                if kind == "episode" {
                    ids.push(integer(meta.get("episode"), 0, 100_000)?);
                }
                return Some(blank(kind, ids));
            }
            _ => {}
        }
    }
    if matches!(
        event.source,
        Source::Lastfm | Source::Listenbrainz | Source::Scrobble | Source::Maloja | Source::Koito
    ) && event.event_type == EventType::Listen
    {
        let album = match meta.get("album") {
            Some(v)
                if v.as_str().is_some_and(|s| !s.is_empty())
                    || !v.is_null() && v.as_str().is_none() && is_truthy(v) =>
            {
                text(Some(v))?
            }
            _ => String::new(),
        };
        let artist_source = match meta.get("artist") {
            Some(v) if is_truthy(v) => Some(v.clone()),
            _ => event.subtitle.clone().map(Value::String),
        };
        return Some(Target {
            provider: "musicbrainz",
            kind: "album_cover".into(),
            ids: Vec::new(),
            artist: text(artist_source.as_ref())?,
            title: if album.is_empty() {
                text(Some(&Value::String(event.title.clone())))?
            } else {
                String::new()
            },
            album,
        });
    }
    None
}

/// K33: the track length lookup of a listen whose source reported no duration (`None` for any
/// other event: a reported duration is never estimated, and nothing is asked without a name).
pub fn length_target_for(event: &Event) -> Option<Target> {
    use kapi_model::{EventType, Source};
    if !matches!(
        event.source,
        Source::Lastfm | Source::Listenbrainz | Source::Scrobble | Source::Maloja | Source::Koito
    ) || event.event_type != EventType::Listen
        || event.duration_s.is_some()
    {
        return None;
    }
    let (artist, title) = kapi_store::track_length::event_track(event)?;
    Some(Target {
        provider: "musicbrainz",
        kind: "track_length".into(),
        ids: Vec::new(),
        artist,
        title,
        album: String::new(),
    })
}

/// The reference truthiness of a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// The reference `event_target`: the event the caller may see and its media target (all `404` on miss).
pub fn event_target(
    state: S<'_>,
    ctx: &Ctx,
    event_id: &str,
    owner: bool,
) -> Result<(Arc<Live>, StoreView, Target), Fail> {
    if state.locked() && ctx.is_public() {
        return Err(Fail::new(404));
    }
    state.require_unlocked()?;
    let (live, view) = if owner {
        let info = state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        let view = state.view_for(&live, &info)?;
        if view.id != "owner" {
            return Err(Fail::new(404));
        }
        (live, view)
    } else {
        let (live, _, view) = state.read_view(ctx)?;
        (live, view)
    };
    if event_id.chars().count() > 200 {
        return Err(Fail::new(404));
    }
    let event = queries::event_by_id(&live.db, event_id)
        .map_err(dbf)?
        .ok_or_else(|| Fail::new(404))?;
    let kv: KView = kview(&view)?;
    if !kv.event_allowed(&event.to_value()) {
        return Err(Fail::new(404));
    }
    let target = target_for(&event).ok_or_else(|| Fail::new(404))?;
    Ok((live, view, target))
}

/// A JPEG the panel may render: the SOI marker, and the cache's own 512 KiB bound.
fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() <= 512 * 1024 && bytes.starts_with(&[0xff, 0xd8, 0xff])
}

pub async fn media_read(state: S<'_>, ctx: C, image: bool) -> R {
    let event_id = ctx.param(0).to_owned();
    let (entry, target, public) = {
        let (state, ctx, event_id) = (Arc::clone(state), Arc::clone(&ctx), event_id.clone());
        tokio::task::spawn_blocking(move || -> Result<_, Fail> {
            let _guard = state.mutex.lock();
            let (live, _, target) = event_target(&state, &ctx, &event_id, false)?;
            let mut cached = kapi_store::media::cached(&live.db, &target.key()).map_err(dbf)?;
            // P7-07: the route labels the bytes `image/jpeg` and the panel trusts that (and the
            // 512 KiB bound). Whatever else the cache may hold is not an image to anyone.
            if let Some(entry) = cached.as_mut() {
                if entry.image.as_deref().is_some_and(|bytes| !is_jpeg(bytes)) {
                    entry.image = None;
                }
            }
            match cached {
                Some(entry) if !(image && entry.image.is_none()) => {
                    Ok((entry, target, ctx.is_public()))
                }
                _ => Err(Fail::new(404)),
            }
        })
        .await
        .map_err(|_| Fail::new(500))??
    };
    let checker = Arc::clone(state);
    let check_ctx = Arc::clone(&ctx);
    let expected = target.clone();
    let valid = move || {
        let _guard = checker.mutex.lock();
        let (_, _, current) = event_target(&checker, &check_ctx, &event_id, false)?;
        if current == expected {
            Ok(())
        } else {
            Err(Fail::new(404))
        }
    };
    if image {
        let bytes = entry.image.unwrap_or_default();
        return gated(
            state,
            200,
            "image/jpeg",
            bytes,
            &[
                ("content-security-policy", "default-src 'none'; sandbox"),
                ("content-disposition", "inline; filename=\"cover.jpg\""),
                ("cross-origin-resource-policy", "same-origin"),
            ],
            valid,
        )
        .await;
    }
    let mut metadata = entry.metadata;
    if public {
        // display fields only: no provider catalog paths/ids or unknown keys
        metadata = kapi_views::public::project_media(&metadata);
    }
    if entry.image.is_some() {
        let prefix = if public { "/public" } else { "/v1" };
        if let Some(map) = metadata.as_object_mut() {
            map.insert(
                "image".into(),
                json!({
                    "url": format!("{prefix}/media/events/{}/image", percent_encode(ctx.param(0))),
                    "content_type": "image/jpeg",
                    "width": entry.width,
                    "height": entry.height,
                }),
            );
        }
    }
    let text = json_text(&metadata).map_err(|_| Fail::new(500))?;
    gated(
        state,
        200,
        "application/json",
        text.into_bytes(),
        &[],
        valid,
    )
    .await
}

// ---- settings (P.4) ---------------------------------------------------------------------------------------------

fn settings_payload(live: &Live, state: S<'_>) -> Result<Value, Fail> {
    let zone = state.vault_zone(live)?;
    Ok(json!({"timezone": zone.name()}))
}

/// `GET /v1/settings`: owner-view admin access (like `/v1/media/config`; other views read `404`).
pub fn get_settings(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = media_owner(state, ctx)?;
    ok(&settings_payload(&live, state)?)
}

/// `PUT /v1/settings` `{"timezone": "<IANA name>"}`: the vault's reporting time zone. Stored in
/// the vault, never synchronized (per device). A name the tz database lacks is
/// `400 TIMEZONE_INVALID`; periods are computed per request, so no cache needs clearing (the
/// summary job key carries the zone).
pub fn put_settings(state: S<'_>, ctx: &Ctx) -> R {
    let body = object(ctx, &["timezone"])?;
    let name = match body.get("timezone") {
        Some(Value::String(name)) => name.clone(),
        None => return Err(Fail::field_missing()),
        Some(_) => return Err(Fail::field_type()),
    };
    let _guard = state.mutex.lock();
    let live = media_owner(state, ctx)?;
    let zone = kapi_model::Zone::parse(&name)
        .ok_or_else(|| Fail::coded(400, crate::codes::TIMEZONE_INVALID))?;
    live.db
        .transaction(|c| c.put_setting_json("timezone", &json!(zone.name())))
        .map_err(dbf)?;
    ok(&settings_payload(&live, state)?)
}

/// What the media service sends to MusicBrainz when the owner left the field empty (the same
/// text as `kapi-sources::media::DEFAULT_AGENT`; both crates share the workspace version).
pub(crate) const DEFAULT_USER_AGENT: &str = concat!(
    "kapi/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/BnSirius/kapi)"
);

pub(crate) const MEDIA_SECRET: &str = "media.tmdb.read_access_token";

pub(crate) fn media_config(db: &kapi_store::Database) -> Result<(bool, bool, String), Fail> {
    let stored = db.read(|c| c.setting_json("media.config")).map_err(dbf)?;
    let flag = |key: &str| {
        stored
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let agent = stored
        .as_ref()
        .and_then(|v| v.get("user_agent"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok((flag("tmdb_enabled"), flag("music_enabled"), agent))
}

fn media_payload(db: &kapi_store::Database) -> Result<Value, Fail> {
    let (tmdb, music, agent) = media_config(db)?;
    let token_set = db.has_secret(MEDIA_SECRET).map_err(dbf)?;
    Ok(json!({
        "tmdb_enabled": tmdb, "music_enabled": music, "user_agent": agent,
        "tmdb_token_set": token_set, "artist_image_supported": false,
        "default_user_agent": DEFAULT_USER_AGENT,
        "auto_enabled": crate::media_auto::auto_enabled(db),
        "auto": crate::media_auto::status(db),
    }))
}

/// `kapi/<digit>[A-Za-z0-9.-]* (https://…|name@host)` — the contact `User-Agent` shape.
fn contact_ok(agent: &str) -> bool {
    let Some(rest) = agent.strip_prefix("kapi/") else {
        return false;
    };
    let Some((version, tail)) = rest.split_once(' ') else {
        return false;
    };
    let mut chars = version.chars();
    let version_ok = chars.next().is_some_and(|c| c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let Some(inner) = tail.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else {
        return false;
    };
    let plain = |s: &str| !s.chars().any(|c| c.is_whitespace() || c == '(' || c == ')');
    let https = inner
        .strip_prefix("https://")
        .is_some_and(|u| !u.is_empty() && plain(u));
    let mail = inner.split_once('@').is_some_and(|(l, r)| {
        !l.is_empty()
            && !r.is_empty()
            && plain(l)
            && plain(r)
            && !l.contains('@')
            && !r.contains('@')
    });
    version_ok && (https || mail)
}

/// Owner-view admin access (`config_action`): other views read `404`.
pub(crate) fn media_owner(state: S<'_>, ctx: &Ctx) -> Result<Arc<Live>, Fail> {
    let info = state.authorize(ctx, "admin", &[])?;
    let live = state.require_unlocked()?;
    if state.view_for(&live, &info)?.id != "owner" {
        return Err(Fail::new(404));
    }
    Ok(live)
}

pub fn get_media_config(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = media_owner(state, ctx)?;
    ok(&media_payload(&live.db)?)
}

pub fn put_media_config(state: S<'_>, ctx: &Ctx) -> R {
    let body = object(
        ctx,
        &[
            "tmdb_enabled",
            "music_enabled",
            "user_agent",
            "tmdb_token",
            "auto_enabled",
        ],
    )?;
    let flag = |key: &str| match body.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(Fail::field_type()),
    };
    let (tmdb, music) = (flag("tmdb_enabled")?, flag("music_enabled")?);
    // Absent keeps the stored choice (the other flags are a full write, this one is not).
    let auto = match body.get("auto_enabled") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err(Fail::field_type()),
    };
    let agent = match body.get("user_agent") {
        None => String::new(),
        Some(Value::String(s)) if s.chars().count() <= 256 => s.clone(),
        Some(Value::String(_)) => return Err(Fail::field_invalid()),
        Some(_) => return Err(Fail::field_type()),
    };
    let token = match body.get("tmdb_token") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.chars().count() <= 4096 => Some(s.clone()),
        Some(Value::String(_)) => return Err(Fail::field_invalid()),
        Some(_) => return Err(Fail::field_type()),
    };
    let _guard = state.mutex.lock();
    let live = media_owner(state, ctx)?;
    // ValueError → 400 (config_action)
    if !agent.is_empty()
        && (!agent.is_ascii() || agent.chars().any(|c| (c as u32) < 32 || c as u32 == 127))
    {
        return Err(Fail::field_invalid());
    }
    // Empty is fine: the service then sends `DEFAULT_USER_AGENT`.
    if music && !agent.is_empty() && !contact_ok(&agent) {
        return Err(Fail::field_invalid());
    }
    if let Some(token) = &token {
        let valid = (16..=4096).contains(&token.len())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
        if !valid {
            return Err(Fail::field_invalid());
        }
    }
    let config = json!({"tmdb_enabled": tmdb, "music_enabled": music, "user_agent": agent});
    live.db
        .transaction(|c| {
            if let Some(token) = &token {
                c.set_secret(MEDIA_SECRET, token)?;
            }
            if tmdb && !c.has_secret(MEDIA_SECRET)? {
                return Err(kapi_store::Error::Value("Token gerekli".into()));
            }
            c.put_setting_json("media.config", &config)
        })
        .map_err(|e| match e {
            kapi_store::Error::Value(_) => Fail::field_invalid(),
            other => dbf(other),
        })?;
    if let Some(enabled) = auto {
        crate::media_auto::set_enabled(&live.db, enabled).map_err(dbf)?;
    }
    state
        .media_revision
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    ok(&media_payload(&live.db)?)
}

pub fn delete_media_token(state: S<'_>, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = media_owner(state, ctx)?;
    let (_, music, agent) = media_config(&live.db)?;
    let config = json!({"tmdb_enabled": false, "music_enabled": music, "user_agent": agent});
    live.db
        .transaction(|c| c.put_setting_json("media.config", &config))
        .map_err(dbf)?;
    state
        .media_revision
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    live.db.delete_secret(MEDIA_SECRET).map_err(dbf)?;
    no_content()
}

/// The lock-guarded facts a media job re-verifies after its network phase.
struct Snapshot {
    live: Arc<Live>,
    target: Option<Target>,
    config: (bool, bool, String),
    revision: u64,
}

fn media_fail(fail: crate::runner::MediaFail) -> Fail {
    match fail {
        crate::runner::MediaFail::RateLimited => Fail::new(429),
        crate::runner::MediaFail::Other => Fail::new(409),
    }
}

/// Must run under the API mutex: same unlocked vault, same event/target, same media
/// settings and revision, collector not paused (`404` on identity, `409` on policy).
fn media_verify(state: S<'_>, ctx: &Ctx, event_id: &str, snap: &Snapshot) -> Result<(), Fail> {
    let live = match &snap.target {
        Some(expected) => {
            let (live, _, current) = event_target(state, ctx, event_id, true)?;
            if &current != expected {
                return Err(Fail::new(404));
            }
            live
        }
        None => media_owner(state, ctx)?,
    };
    if !Arc::ptr_eq(&live, &snap.live) {
        return Err(Fail::new(404));
    }
    if snap.target.is_some()
        && (media_config(&live.db)? != snap.config
            || state
                .media_revision
                .load(std::sync::atomic::Ordering::SeqCst)
                != snap.revision
            || live.ingest.is_paused().map_err(dbf)?)
    {
        return Err(Fail::new(409));
    }
    Ok(())
}

/// Owner media jobs have no waiting queue: admission first, then the worker owns the slot.
/// The API mutex is held only to plan and to re-verify/commit, never over the network.
pub async fn media_job(state: S<'_>, ctx: C, enrich: bool) -> R {
    let _ = object(&ctx, &[])?;
    // P7-05: the process-wide job budget (4 burst, 1 per second) is spent by callers that
    // passed authentication only; otherwise an anonymous trickle would starve the owner.
    preauthorize(state, &ctx, "admin").await?;
    let Some(slot) = state.media_jobs.acquire() else {
        return Err(Fail::with(429, "retry-after", "1"));
    };
    let event_id = ctx.param(0).to_owned();
    let job_event = event_id.clone();
    let outcome = blocking(state, &ctx, move |state, ctx| {
        let _slot = slot;
        let event_id = job_event;
        let backend = state.cfg.media.clone();
        // 1. under the lock: authorize, validate, read the inputs
        let (snap, plan) = {
            let _guard = state.mutex.lock();
            let (live, target) = if enrich {
                let (live, _, target) = event_target(state, ctx, &event_id, true)?;
                (live, Some(target))
            } else {
                (media_owner(state, ctx)?, None)
            };
            if !enrich && !live.db.has_secret(MEDIA_SECRET).map_err(dbf)? {
                return Err(Fail::new(409));
            }
            let config = media_config(&live.db)?;
            if enrich && (live.ingest.is_paused().map_err(dbf)? || !(config.0 || config.1)) {
                return Err(Fail::new(409));
            }
            let backend = backend.as_ref().ok_or_else(|| Fail::new(409))?;
            let plan = match &target {
                Some(target) => backend
                    .plan_enrich(&live.db, &target.key(), &target.to_value())
                    .map_err(media_fail)?,
                None => crate::runner::MediaPlan::Fetch(
                    backend.plan_test(&live.db).map_err(media_fail)?,
                ),
            };
            let revision = state
                .media_revision
                .load(std::sync::atomic::Ordering::SeqCst);
            (
                Snapshot {
                    live,
                    target,
                    config,
                    revision,
                },
                plan,
            )
        };
        let backend = backend.ok_or_else(|| Fail::new(409))?;
        // 2. no lock: the network
        let fetched = match plan {
            crate::runner::MediaPlan::Ready(value) => return Ok((value, snap.target)),
            crate::runner::MediaPlan::Fetch(task) if enrich => {
                backend.fetch_enrich(task).map_err(media_fail)?
            }
            crate::runner::MediaPlan::Fetch(task) => {
                let value = backend.fetch_test(task).map_err(media_fail)?;
                let _guard = state.mutex.lock();
                media_verify(state, ctx, &event_id, &snap)?;
                return Ok((value, None));
            }
        };
        // 3. relock, re-verify the exact event, then write
        let _guard = state.mutex.lock();
        media_verify(state, ctx, &event_id, &snap)?;
        let value = backend
            .commit_enrich(&snap.live.db, fetched)
            .map_err(media_fail)?;
        Ok((value, snap.target))
    })
    .await?;
    let (value, target) = outcome;
    let text = json_text(&value).map_err(|_| Fail::new(500))?;
    let checker = Arc::clone(state);
    let check_ctx = Arc::clone(&ctx);
    let event_id = ctx.param(0).to_owned();
    gated(
        state,
        200,
        "application/json",
        text.into_bytes(),
        &[],
        move || {
            let _guard = checker.mutex.lock();
            match &target {
                Some(expected) => {
                    let (_, _, current) = event_target(&checker, &check_ctx, &event_id, true)?;
                    if &current == expected {
                        Ok(())
                    } else {
                        Err(Fail::new(404))
                    }
                }
                None => media_owner(&checker, &check_ctx).map(|_| ()),
            }
        },
    )
    .await
}

pub fn append(response: &mut Resp, cookie: &str) {
    append_cookie(response, cookie);
}
