//! HTTPS push receiver (roadmap 6.4, `docs/SENKRON-HTTPS.md`): `POST /v1/sync/packets` takes
//! one sync packet, `POST /v1/sync/control` one owner-signed control document. The pull side
//! (6.4b): `GET /v1/sync/heads`, `/v1/sync/control/{revision}`, `/v1/sync/keys` (device-signed
//! `x-kapi-auth` header, see `kapi_sync_io::pull`) and the owner's `POST /v1/sync/keys`.
//!
//! There is no bearer token, cookie or panel session here: the packet's own Ed25519 signature
//! from a known, non-revoked device is the authentication, checked by the same importer as the
//! folder transport (`kapi_sync_io::https`). The routes exist only on the server role
//! (`AppState::sync_receiver`, built when `Role::receives_push` holds); otherwise they are a
//! plain `404`. Every refusal is `{"detail": <fixed text>, "code": FIXED}` (plus `expected_seq` / `expected_revision`
//! for gaps); no request value is ever echoed or logged. P.2 / V11: every refusal that comes
//! before the caller's signature is proven is the same `401 SYNC_AUTH` (`Reject::auth`).
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::util::{json_response, set_header};
use kapi_model::Utc;
use kapi_sync_io::https::{CONTROL_CONTENT_TYPE, PACKET_CONTENT_TYPE};
use kapi_sync_io::{Importer, Reject};
use std::sync::Arc;

pub(crate) struct Clock(pub(crate) crate::state::Clock);
impl kapi_sync_io::Clock for Clock {
    fn now(&self) -> Utc {
        (self.0)()
    }
}

pub(crate) fn refuse(reject: &Reject) -> R {
    // P.2: the receiver's own fixed `code` (plus `expected_*`) next to the generic `detail`.
    let mut body = reject.body();
    body["detail"] = serde_json::json!(crate::util::detail(reject.status));
    let mut response = json_response(reject.status, &body);
    if let Some(seconds) = reject.retry_after {
        set_header(&mut response, "retry-after", &seconds.to_string());
    }
    Ok(response)
}

fn wanted_type(ctx: &Ctx, want: &str) -> bool {
    ctx.header("content-type")
        .is_some_and(|ct| ct.split(';').next().unwrap_or("").trim() == want)
}

pub fn packet(state: S, ctx: &Ctx) -> R {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    if !wanted_type(ctx, PACKET_CONTENT_TYPE) {
        return Err(Fail::coded(400, crate::codes::BAD_CONTENT_TYPE));
    }
    state.with_live(|live| {
        let clock = Arc::new(Clock(state.cfg.clock.clone()));
        let importer = Importer::new(clock.clone()).with_relay();
        match kapi_sync_io::receive_packet_from(
            &live.db,
            &importer,
            &*clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            &ctx.body,
        ) {
            Ok(ack) => Ok(json_response(200, &ack.to_json())),
            Err(reject) => refuse(&reject),
        }
    })
}

pub fn control(state: S, ctx: &Ctx) -> R {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    if !wanted_type(ctx, CONTROL_CONTENT_TYPE) {
        return Err(Fail::coded(400, crate::codes::BAD_CONTENT_TYPE));
    }
    state.with_live(|live| {
        let clock: Arc<dyn kapi_sync_io::Clock> = Arc::new(Clock(state.cfg.clock.clone()));
        let importer = Importer::new(Arc::clone(&clock)).with_relay();
        match kapi_sync_io::receive_control_from(
            &live.db,
            &importer,
            &clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            &ctx.body,
        ) {
            Ok(ack) => Ok(json_response(200, &ack.to_json())),
            Err(reject) => refuse(&reject),
        }
    })
}

/// `GET /v1/sync/heads`, `/v1/sync/control/{revision}`, `/v1/sync/keys`.
pub fn pull(state: S, ctx: &Ctx) -> R {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    let clock = Clock(state.cfg.clock.clone());
    let auth = ctx.header(kapi_sync_io::pull::AUTH_HEADER);
    // Malformed or stale probes are refused before the global vault mutex and any DB read.
    if let Err(reject) = kapi_sync_io::precheck_pull(&clock, auth.as_deref()) {
        return refuse(&reject);
    }
    state.with_live(|live| {
        match kapi_sync_io::serve_pull_from(
            &live.db,
            &clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            auth.as_deref(),
            &ctx.path,
        ) {
            Ok(reply) => {
                let mut response = crate::util::raw_json(200, reply.body);
                set_header(&mut response, "content-type", reply.content_type);
                Ok(response)
            }
            Err(reject) => refuse(&reject),
        }
    })
}

/// `POST /v1/sync/keys`: the owner's capsule for the mailbox.
pub fn capsule(state: S, ctx: &Ctx) -> R {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    if !wanted_type(ctx, kapi_sync_io::pull::CAPSULE_CONTENT_TYPE) {
        return Err(Fail::coded(400, crate::codes::BAD_CONTENT_TYPE));
    }
    state.with_live(|live| {
        let clock = Clock(state.cfg.clock.clone());
        match kapi_sync_io::receive_capsule_from(
            &live.db,
            &clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            &ctx.body,
        ) {
            Ok(()) => Ok(json_response(200, &serde_json::json!({"status": "stored"}))),
            Err(reject) => refuse(&reject),
        }
    })
}
