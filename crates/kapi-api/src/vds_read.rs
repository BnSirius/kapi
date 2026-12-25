//! 7.6 / K31 cache mode: how a computer paired to a VDS (B) reads through it.
//!
//! **VDS side** (`GET /v1/sync/read?p=<target>`, exists only where the server has a sync
//! receiver): the paired device signs `target` (an absolute `/v1/...` path with its canonical
//! query) in its own signature domain (`kapi_sync_io::pull::sign_read_request`). After the
//! signature, the device's standing (known, not revoked, not a server) and the budgets were
//! checked, the VDS runs `target` as an internal `GET` with the owner view's `read` scope and
//! wraps the answer in a small envelope `{"v":1,"status":<inner status>,"body":<inner JSON>}`
//! (the outer status is always 200, so a transport failure can never be mistaken for an answer
//! of the read). Only an explicit allowlist of read routes (see `app.rs`) may be named; a write
//! method, an admin, token, sync or control route is `403 READ_FORBIDDEN`.
//!
//! **Local side** ([`through`]): while this computer has an HTTPS push target and the vault
//! setting `vds.read_mode` is `cache`, an allowlisted `GET` of an owner-view caller is answered
//! from the VDS and the answer is kept encrypted in the vault ([`kapi_store::vds_cache`]).
//! When the VDS does not answer, the last kept copy is served with `X-Kapi-Stale: <fetched_at>`;
//! without a copy the answer is `503 VDS_UNAVAILABLE`. A view-bound (non-owner) caller is never
//! sent to the VDS: its filters are the local ones and the VDS cannot know them.
//!
//! K35 (watch list): a local follow change is queued as a `follow.set` record and the kept answer
//! of `/v1/discover/follows` is dropped; while that record is unacknowledged this one read is
//! answered by the local core (the change shows at once, also offline), afterwards by the VDS
//! again (which then holds the follows of every device). `calendar` and `continue` keep coming
//! from the VDS (the local core has no TMDB key or history in B), so they show the change once
//! the VDS has it (seconds online; offline they are the stale copy, marked as such).
use crate::codes;
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::state::{AppState, UnlockGen};
use crate::util::{raw_json, set_header, Query};
use crate::vault_session::{blocking, three_phase_async, IoStep, PlanStep};
use kapi_store::{sync_state, vds_cache, vds_read_mode};
use kapi_sync_io::pull::{read_request_path, sign_read_request, MAX_READ_BYTES, MAX_READ_TARGET};
use kapi_sync_io::{PushReply, PushRequest, PushTransport, StoredTrust};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Set on an answer taken from the local copy: the RFC 3339 time the VDS gave it.
pub const STALE_HEADER: &str = "x-kapi-stale";
/// Where an allowlisted read came from while this computer reads through a VDS:
/// `vds` (fresh) or `cache` (stale copy). Absent for local answers.
pub const SOURCE_HEADER: &str = "x-kapi-source";
/// After a failed attempt the VDS is not asked again for this long (the copy answers at once
/// instead of every request waiting out a network timeout).
const BACKOFF: Duration = Duration::from_secs(15);

/// Per-process state of the local side: one request to the VDS at a time (it admits one per
/// device anyway) and the back-off after a failure.
#[derive(Default)]
pub struct Reader {
    turn: tokio::sync::Mutex<()>,
    down_until: Mutex<Option<Instant>>,
}

impl Reader {
    fn is_down(&self) -> bool {
        self.down_until
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|until| Instant::now() < until)
    }
    fn mark_down(&self) {
        if let Ok(mut g) = self.down_until.lock() {
            *g = Some(Instant::now() + BACKOFF);
        }
    }
    fn mark_up(&self) {
        self.reset();
    }
    /// Forgets a back-off (the next read asks the VDS again). Tests and a changed target.
    pub fn reset(&self) {
        if let Ok(mut g) = self.down_until.lock() {
            *g = None;
        }
    }
}

// ---- target syntax (shared by both sides) -------------------------------------------------

fn path_ok(path: &str) -> bool {
    path.starts_with("/v1/")
        && path.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':')
        })
        && !path.contains("//")
        && !path.contains("/../")
        && !path.ends_with("/..")
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The canonical `target` of a request: its (already decoded) path plus its query pairs,
/// stably sorted by name and percent-encoded. `None` when it cannot be named safely.
pub fn target_of(ctx: &Ctx) -> Option<String> {
    target_of_with_tz(ctx, None)
}

/// Like [`target_of`], additionally appending `tz=default_tz` when provided and the caller did
/// not pass `?tz=` explicitly.
fn target_of_with_tz(ctx: &Ctx, default_tz: Option<&str>) -> Option<String> {
    if !path_ok(&ctx.path) {
        return None;
    }
    let mut pairs: Vec<(&str, &str)> = ctx
        .query
        .0
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if ctx.query.get("tz").is_none() {
        if let Some(tz) = default_tz {
            pairs.push(("tz", tz));
        }
    }
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let mut target = ctx.path.clone();
    for (index, (name, value)) in pairs.into_iter().enumerate() {
        target.push(if index == 0 { '?' } else { '&' });
        target.push_str(&encode(name));
        target.push('=');
        target.push_str(&encode(value));
    }
    (target.len() <= MAX_READ_TARGET).then_some(target)
}

/// `(path, query)` of a target the VDS was asked to run; `None` when it is malformed.
pub(crate) fn split_target(target: &str) -> Option<(String, Query)> {
    if target.len() > MAX_READ_TARGET {
        return None;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    if !path_ok(path)
        || !query.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'%' | b'=' | b'&')
        })
    {
        return None;
    }
    Some((path.to_owned(), Query::parse(query)))
}

// ---- VDS side -----------------------------------------------------------------------------

/// The `p` parameter and nothing else (`""` when absent or accompanied by anything: such a
/// request cannot carry a valid signature, so it ends in the generic `401`).
fn raw_target(ctx: &Ctx) -> String {
    match ctx.query.0.as_slice() {
        [(name, value)] if name == "p" => value.clone(),
        _ => String::new(),
    }
}

/// Authenticates a read-through request (blocking). `Ok(Err(reject))` is a refusal answered by
/// the caller, `Err` an ordinary failure.
pub(crate) fn authenticate(
    state: &Arc<AppState>,
    ctx: &Ctx,
) -> Result<Result<(String, kapi_sync_io::ReadPermit), kapi_sync_io::Reject>, Fail> {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    let clock = crate::sync_push::Clock(state.cfg.clock.clone());
    let auth = ctx.header(kapi_sync_io::pull::AUTH_HEADER);
    if let Err(reject) = kapi_sync_io::precheck_pull(&clock, auth.as_deref()) {
        return Ok(Err(reject));
    }
    let target = raw_target(ctx);
    state.with_live(|live| {
        Ok(kapi_sync_io::authenticate_read(
            &live.db,
            &clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            auth.as_deref(),
            &target,
        )
        .map(|permit| (target, permit)))
    })
}

/// The envelope of an inner answer.
pub(crate) fn envelope(status: u16, body: &[u8]) -> Vec<u8> {
    let inner: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body).unwrap_or(Value::Null)
    };
    serde_json::to_vec(&json!({"v": 1, "status": status, "body": inner})).unwrap_or_default()
}

/// Largest inner body the VDS will wrap.
pub(crate) const MAX_INNER: usize = MAX_READ_BYTES - 1024;

// ---- local side ---------------------------------------------------------------------------

struct Plan {
    gen: UnlockGen,
    url: String,
    auth: String,
    transport: Arc<dyn PushTransport>,
}

enum PlanTarget<'a> {
    /// Resolve canonical target (optionally reading local `timezone` in the same DB snapshot).
    Resolve { with_tz: bool },
    /// Target is already resolved; sign it right before sending I/O.
    Fixed(&'a str),
}

/// Everything needed to ask the VDS, when this request qualifies (blocking, takes the vault
/// mutex once): an owner-view caller with `read`, an HTTPS push target and read mode `cache`.
fn plan_inner(state: &Arc<AppState>, ctx: &Ctx, req: PlanTarget<'_>) -> Option<(String, Plan)> {
    let transport = Arc::clone(&state.cfg.sync.worker.push.as_ref()?.0);
    let want_tz =
        matches!(req, PlanTarget::Resolve { with_tz: true }) && ctx.query.get("tz").is_none();
    state.with_state(|| {
        let live = crate::owner_gate::OwnerGate::require(
            state,
            ctx,
            "read",
            &[],
            crate::owner_gate::OwnerDenied::Forbidden,
        )
        .ok()?
        .live;
        let (push, mode, keys, me, pending_follows, pending_reviews, tz) = live
            .db
            .read(|c| {
                Ok((
                    sync_state::push_target(c)?,
                    vds_read_mode::get(c)?,
                    kapi_store::sync_control::device_keys(c)?,
                    kapi_store::device::device_id_in(c)?,
                    kapi_store::follows::has_pending(c)?,
                    kapi_store::reviews::has_pending(c)?,
                    if want_tz {
                        c.setting_json("timezone")?
                    } else {
                        None
                    },
                ))
            })
            .ok()?;
        let target = match req {
            PlanTarget::Resolve { .. } => {
                target_of_with_tz(ctx, tz.as_ref().and_then(Value::as_str))?
            }
            PlanTarget::Fixed(t) => t.to_owned(),
        };
        let target_path = target.split('?').next().unwrap_or_default();
        // K35: a follow change of this computer that the VDS has not acknowledged yet is not in
        // the VDS's answer; the watch-list read is served locally until it is.
        if pending_follows && target_path == vds_cache::FOLLOWS_PATH {
            return None;
        }
        // Same for pending local review writes/deletes.
        if pending_reviews
            && (target_path == vds_cache::REVIEWS_PREFIX
                || target_path.starts_with(&format!("{}/", vds_cache::REVIEWS_PREFIX)))
        {
            return None;
        }
        let push = push?;
        if mode != vds_read_mode::ReadMode::Cache {
            return None;
        }
        let keys = keys?;
        let group = StoredTrust::load(&live.db).ok()??.group_id();
        let ts = state.clock().micros().div_euclid(1_000_000);
        let auth = sign_read_request(&keys.sign_seed, &group, &me, &target, ts).ok()?;
        Some((
            target,
            Plan {
                gen: live.gen,
                url: push.url,
                auth,
                transport,
            },
        ))
    })
}

fn plan(state: &Arc<AppState>, ctx: &Ctx, target: &str) -> Option<Plan> {
    plan_inner(state, ctx, PlanTarget::Fixed(target)).map(|(_, planned)| planned)
}

/// What the VDS said.
enum Verdict {
    /// An answer of the read itself: its status and JSON body.
    Answer(u16, Vec<u8>),
    /// No usable answer (network, timeout, refusal of the device, overload, 5xx, bad shape).
    Unavailable,
}

fn judge(reply: Result<PushReply, kapi_sync_io::PushFail>) -> Verdict {
    let Ok(reply) = reply else {
        return Verdict::Unavailable;
    };
    if reply.status != 200 {
        return Verdict::Unavailable;
    }
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&reply.body) else {
        return Verdict::Unavailable;
    };
    let status = map
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|s| u16::try_from(s).ok());
    let (Some(1), Some(status), Some(body)) = (
        map.get("v").and_then(Value::as_u64),
        status,
        map.get("body"),
    ) else {
        return Verdict::Unavailable;
    };
    match status {
        200 | 202 | 400 | 403 | 404 | 409 | 410 | 413 | 422 => match serde_json::to_vec(body) {
            Ok(bytes) => Verdict::Answer(status, bytes),
            Err(_) => Verdict::Unavailable,
        },
        // 401/403 of a wrong device, 408, 429, 5xx, anything odd: not an answer of the read
        _ => Verdict::Unavailable,
    }
}

fn respond(status: u16, body: Vec<u8>, source: &str, stale: Option<&str>) -> R {
    let mut response = raw_json(status, body);
    set_header(&mut response, SOURCE_HEADER, source);
    if let Some(at) = stale {
        set_header(&mut response, STALE_HEADER, at);
    }
    Ok(response)
}

/// The local copy (or `503 VDS_UNAVAILABLE`).
async fn fallback(state: S<'_>, target: String) -> R {
    let worker = Arc::clone(state);
    let cached = blocking(move || {
        worker.with_state(|| {
            let live = worker.live()?;
            let used = worker.clock().micros();
            live.db
                .transaction(|c| vds_cache::get(c, &target, used))
                .ok()
                .flatten()
        })
    })
    .await?;
    match cached {
        Some(copy) => respond(200, copy.body, "cache", Some(&copy.fetched_at)),
        None => Err(Fail::coded_text(
            503,
            codes::VDS_UNAVAILABLE,
            "VDS'ye ulaşılamadı ve bu veri için kayıtlı kopya yok",
        )),
    }
}

/// Answers an allowlisted owner-view `GET` through the VDS when this computer is in cache
/// mode; `None` leaves the request to the ordinary (local) handler.
pub(crate) async fn through(state: S<'_>, ctx: &Arc<Ctx>, with_tz: bool) -> Option<R> {
    state.cfg.sync.worker.push.as_ref()?;
    if !path_ok(&ctx.path) {
        return None;
    }
    let target = {
        let (state, ctx) = (Arc::clone(state), Arc::clone(ctx));
        blocking(move || {
            plan_inner(&state, &ctx, PlanTarget::Resolve { with_tz }).map(|(target, _)| target)
        })
        .await
        .ok()?
    }?;
    Some(read_through(state, ctx, target).await)
}

async fn read_through(state: S<'_>, ctx: &Arc<Ctx>, target: String) -> R {
    let reader = &state.vds_reads;
    if reader.is_down() {
        return fallback(state, target).await;
    }
    let _turn = reader.turn.lock().await;
    if reader.is_down() {
        return fallback(state, target).await;
    }
    let plan_target = target.clone();
    let io_target = target.clone();
    let commit_target = target.clone();
    let outcome = three_phase_async(
        state,
        ctx,
        move |state, ctx| {
            // signed right before sending (the window is 60 seconds)
            let Some(planned) = plan(state, ctx, &plan_target) else {
                return Ok(PlanStep::Done(None));
            };
            let asked_url = planned.url.clone();
            Ok(PlanStep::Io(((planned.gen, asked_url), planned)))
        },
        move |planned| async move {
            let path = read_request_path(&io_target);
            let reply = blocking(move || {
                planned.transport.send(PushRequest::get(
                    &planned.url,
                    &path,
                    &planned.auth,
                    MAX_READ_BYTES,
                ))
            })
            .await?;
            match judge(reply) {
                Verdict::Answer(200, body) => Ok(IoStep::Commit(body)),
                other => Ok(IoStep::Done(Some(other))),
            }
        },
        move |state, _, (gen, asked_url), body| {
            if let Some(live) = state.live().filter(|live| live.gen == gen) {
                let (at, used) = (state.clock().timestamp(), state.clock().micros());
                // The target, mode, or unlock session may have changed while the request was out:
                // an answer of the old VDS/session is not kept.
                let _ = live.db.transaction(|c| {
                    let same = sync_state::push_target(c)?
                        .is_some_and(|target| target.url == asked_url)
                        && vds_read_mode::get(c)? == vds_read_mode::ReadMode::Cache;
                    if same {
                        vds_cache::put(c, &commit_target, &at, &body, used)?;
                    }
                    Ok(())
                });
            }
            Ok(Some(Verdict::Answer(200, body)))
        },
    )
    .await?;
    match outcome {
        None => fallback(state, target).await,
        Some(Verdict::Answer(status, body)) => {
            reader.mark_up();
            respond(status, body, "vds", None)
        }
        Some(Verdict::Unavailable) => {
            reader.mark_down();
            fallback(state, target).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_canonical_and_only_safe_paths_are_named() {
        assert!(path_ok("/v1/stats/summary"));
        assert!(path_ok("/v1/wrapped/2026/monthly-top"));
        for bad in [
            "/v1",
            "/public/timeline",
            "/v1/../x",
            "/v1//x",
            "/v1/a%2Fb",
            "/v1/a b",
            "/v1/a?b",
            "/v1/a#b",
            "/v1/ä",
        ] {
            assert!(!path_ok(bad), "{bad}");
        }
        let (path, query) = split_target("/v1/stats/top?period=2026-W47&limit=5").unwrap();
        assert_eq!(path, "/v1/stats/top");
        assert_eq!(query.get("limit"), Some("5"));
        assert!(split_target("/v1/x?a=b c").is_none());
        assert!(split_target("/v1/x?a=b#c").is_none());
        assert!(split_target(&format!("/v1/{}", "a".repeat(MAX_READ_TARGET))).is_none());
    }

    #[test]
    fn the_envelope_keeps_the_inner_status_and_json() {
        let wrapped = envelope(202, br#"{"status":"pending"}"#);
        let value: Value = serde_json::from_slice(&wrapped).unwrap();
        assert_eq!(value["v"], 1);
        assert_eq!(value["status"], 202);
        assert_eq!(value["body"]["status"], "pending");
        let empty: Value = serde_json::from_slice(&envelope(204, b"")).unwrap();
        assert!(empty["body"].is_null());
    }

    #[test]
    fn only_a_well_formed_envelope_is_an_answer() {
        let ok = |status: u16, body: &str| PushReply {
            status: 200,
            body: envelope(status, body.as_bytes()),
            retry_after: None,
        };
        // outer 200 + inner 200
        assert!(matches!(
            judge(Ok(ok(200, "{\"a\":1}"))),
            Verdict::Answer(200, _)
        ));
        assert!(matches!(judge(Ok(ok(400, "{}"))), Verdict::Answer(400, _)));
        // an inner 5xx/429 is not an answer
        assert!(matches!(judge(Ok(ok(503, "{}"))), Verdict::Unavailable));
        assert!(matches!(judge(Ok(ok(429, "{}"))), Verdict::Unavailable));
        // outer failures
        for status in [401, 404, 429, 500, 502] {
            let reply = PushReply {
                status,
                body: br#"{"code":"X"}"#.to_vec(),
                retry_after: None,
            };
            assert!(matches!(judge(Ok(reply)), Verdict::Unavailable), "{status}");
        }
        let junk = PushReply {
            status: 200,
            body: b"not json".to_vec(),
            retry_after: None,
        };
        assert!(matches!(judge(Ok(junk)), Verdict::Unavailable));
        assert!(matches!(
            judge(Err(kapi_sync_io::PushFail::Network)),
            Verdict::Unavailable
        ));
    }

    fn ctx_for(path: &str, query: &str) -> Ctx {
        Ctx {
            method: "GET".into(),
            path: path.into(),
            query: Query::parse(query),
            headers: axum::http::HeaderMap::new(),
            body: bytes::Bytes::new(),
            peer: "127.0.0.1".into(),
            scheme: "http",
            params: Vec::new(),
            owner_read: false,
            policy: None,
        }
    }

    #[test]
    fn target_of_with_tz_forwards_local_tz_only_where_accepted() {
        let tz = Some("Europe/Istanbul");
        assert_eq!(
            target_of_with_tz(&ctx_for("/v1/stats/summary", "period=2026-W47"), tz).as_deref(),
            Some("/v1/stats/summary?period=2026-W47&tz=Europe%2FIstanbul")
        );
        assert_eq!(
            target_of_with_tz(&ctx_for("/v1/usage", ""), tz).as_deref(),
            Some("/v1/usage?tz=Europe%2FIstanbul")
        );
        assert_eq!(
            target_of_with_tz(&ctx_for("/v1/summary", "period=day"), tz).as_deref(),
            Some("/v1/summary?period=day&tz=Europe%2FIstanbul")
        );
        assert_eq!(
            target_of_with_tz(&ctx_for("/v1/wrapped/2026", ""), tz).as_deref(),
            Some("/v1/wrapped/2026?tz=Europe%2FIstanbul")
        );
        // Explicit ?tz= always wins.
        assert_eq!(
            target_of_with_tz(&ctx_for("/v1/stats/summary", "period=2026-W47&tz=UTC"), tz)
                .as_deref(),
            Some("/v1/stats/summary?period=2026-W47&tz=UTC")
        );
        // Without a default tz (e.g., route policy is VdsRead::Plain or local tz is unset),
        // the target is left untouched.
        for (path, query, expected) in [
            (
                "/v1/stats/summary",
                "period=2026-W47",
                "/v1/stats/summary?period=2026-W47",
            ),
            ("/v1/timeline", "limit=10", "/v1/timeline?limit=10"),
            ("/v1/summary/jobs/abc", "", "/v1/summary/jobs/abc"),
            ("/v1/discover/continue", "", "/v1/discover/continue"),
        ] {
            assert_eq!(
                target_of_with_tz(&ctx_for(path, query), None).as_deref(),
                Some(expected),
                "{path}"
            );
        }
    }
}
