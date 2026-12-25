//! K59: the joiner half of the automatic pairing (`POST /v1/sync/join` with `connect`, and
//! `POST /v1/sync/join-step`), run by the desktop core against the VDS's anonymous relay
//! ([`crate::pair_relay`]).
//!
//! Every network call goes through the hardened `PushTransport` (`Config::sync_worker.push`:
//! HTTPS only except loopback, certificate checks, no redirects, no proxy, 20 s, bounded
//! answer) on the blocking pool and NEVER while the vault mutex is held. The step is
//! idempotent: the local join row (`requested` -> `confirmed` -> `installed`) says how far it
//! got, the relay says what the owner did, and a repeated call after a lost answer repeats
//! only the missing half (the same offer gives the same confirm; the same confirm gives the
//! same complete). A network failure changes nothing locally (`503 VDS_UNAVAILABLE`).
use crate::codes;
use crate::handlers::{ok, S};
use crate::http::{object, optional_object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::dbf;
use crate::sync_helpers as sh;
use crate::vault_session::blocking_ctx as blocking;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_sync_io::{PushRequest, PushTransport};
use serde_json::{json, Map, Value};
use std::sync::Arc;

type C = Arc<Ctx>;

/// Largest answer of the relay we read (one armored `complete` is at most 256 KiB).
const REPLY_MAX: usize = 400_000;
const MAX_CONNECT: usize = 32 * 1024;
const REQUEST_PATH: &str = "/v1/sync/pair/request";
const CONFIRM_PATH: &str = "/v1/sync/pair/confirm";

/// What the VDS answered.
struct Reply {
    status: u16,
    retry_after: Option<u64>,
    body: Value,
}

#[derive(Clone)]
struct Link {
    push: Arc<dyn PushTransport>,
    url: String,
}

impl Link {
    /// One request to the relay on the blocking pool. A transport failure is the fixed
    /// `503 VDS_UNAVAILABLE`.
    async fn call(&self, path: String, body: Option<Vec<u8>>) -> Result<Reply, Fail> {
        let link = self.clone();
        let sent = crate::vault_session::blocking(move || match body {
            Some(body) => link
                .push
                .send(PushRequest::post_json(&link.url, &path, &body, REPLY_MAX)),
            None => link
                .push
                .send(PushRequest::get_json(&link.url, &path, REPLY_MAX)),
        })
        .await?
        .map_err(|_| unavailable())?;
        Ok(Reply {
            status: sent.status,
            retry_after: sent.retry_after,
            body: serde_json::from_slice(&sent.body).unwrap_or(Value::Null),
        })
    }
}

fn unavailable() -> Fail {
    Fail::coded(503, codes::VDS_UNAVAILABLE)
}

/// An answer that is not part of the protocol: busy (`429`) or simply not there (`503`).
fn unexpected(reply: &Reply) -> Fail {
    match reply.status {
        429 => Fail::with(
            429,
            "retry-after",
            reply.retry_after.unwrap_or(5).min(3600).to_string(),
        ),
        _ => unavailable(),
    }
}

fn transport(state: S) -> Result<Arc<dyn PushTransport>, Fail> {
    state
        .cfg
        .sync
        .worker
        .push
        .as_ref()
        .map(|handle| Arc::clone(&handle.0))
        .ok_or_else(unavailable)
}

// ---- POST /v1/sync/join -------------------------------------------------------------------

enum Joined {
    Manual(Value),
    Auto {
        body: Value,
        link: Link,
        request: String,
        request_sha256: String,
    },
}

fn given(map: &Map<String, Value>, key: &str) -> bool {
    !matches!(map.get(key), None | Some(Value::Null))
}

/// Everything of `join` that touches the vault: the manual form answers at once, the
/// `connect` form stops after `join_begin` (the request still has to reach the VDS).
fn join_local(state: S, ctx: &Ctx) -> Result<Joined, Fail> {
    let body = object(ctx, &["folder", "invite", "fingerprint", "name", "connect"])?;
    for key in ["folder", "invite", "fingerprint", "name", "connect"] {
        if given(&body, key) && !body[key].is_string() {
            return Err(Fail::field_type());
        }
    }
    let connect = given(&body, "connect");
    let manual = given(&body, "invite") || given(&body, "fingerprint");
    if connect == manual {
        return Err(Fail::field_invalid());
    }
    let folder = match body.get("folder") {
        None | Some(Value::Null) => None,
        Some(_) => Some(sh::text(&body, "folder", sh::MAX_PATH)?),
    };
    let name = match body.get("name") {
        None | Some(Value::Null) => None,
        Some(_) => Some(sh::text(&body, "name", sh::MAX_SHORT)?),
    };
    let (invite, typed, auto) = if connect {
        let code = sh::text(&body, "connect", MAX_CONNECT).map_err(|fail| {
            // too long or empty is a bad code like any other (a wrong type keeps its own code)
            if fail.code == Some(codes::SYNC_INPUT) {
                Fail::field_invalid()
            } else {
                fail
            }
        })?;
        let decoded = pairing::decode_connect(&code).map_err(|_| Fail::field_invalid())?;
        let url = sh::connect_origin(state, &decoded.url)?;
        let push = transport(state)?;
        (
            decoded.invite,
            decoded.owner_fingerprint,
            Some(Link { push, url }),
        )
    } else {
        (
            sh::text(&body, "invite", sh::MAX_MESSAGE)?,
            sh::text(&body, "fingerprint", sh::MAX_SHORT)?,
            None,
        )
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let at = sh::now(state);
        let name = match name {
            Some(name) => name,
            None => live
                .db
                .read(|c| {
                    let id = kapi_store::device::device_id_in(c)?;
                    kapi_store::device::device_name_in(c, &id)
                })
                .unwrap_or_else(|_| "Yeni cihaz".to_owned()),
        };
        let path = folder.as_deref().map(sh::prepare_folder).transpose()?;
        let started =
            pairing::join_begin(&live.db, &invite, &typed, &name, at).map_err(sh::sync_fail)?;
        if let Some(path) = &path {
            live.db
                .transaction(|c| sync_state::set_folder(c, path))
                .map_err(sh::sync_fail)?;
        }
        // a manual join forgets the address of an earlier automatic one
        live.db
            .transaction(|c| pairing::join_set_url(c, auto.as_ref().map(|link| link.url.as_str())))
            .map_err(sh::sync_fail)?;
        let mut out = json!({
            "pair_id": started.pair_id,
            "request": started.request, "owner_fingerprint": started.owner_fingerprint,
            "sign_fingerprint": started.sign_fingerprint, "kx_fingerprint": started.kx_fingerprint,
            "folder": path,
        });
        match auto {
            None => Ok(Joined::Manual(out)),
            Some(link) => {
                if let Some(map) = out.as_object_mut() {
                    map.insert("auto".into(), json!(true));
                }
                Ok(Joined::Auto {
                    body: out,
                    link,
                    request: started.request,
                    request_sha256: started.request_sha256,
                })
            }
        }
    })
}

/// `POST /v1/sync/join`: `{invite, fingerprint}` (manual, five messages) or `{connect}`
/// (automatic: the request goes to the VDS here, the rest is `join-step`). Exactly one form.
pub async fn join(state: S<'_>, ctx: C) -> R {
    match blocking(state, &ctx, join_local).await? {
        Joined::Manual(body) => ok(&body),
        Joined::Auto {
            body,
            link,
            request,
            request_sha256,
        } => {
            let sent = link
                .call(
                    REQUEST_PATH.to_owned(),
                    Some(
                        serde_json::to_vec(&json!({"request": request}))
                            .map_err(|_| Fail::new(500))?,
                    ),
                )
                .await;
            let failure = match sent {
                Ok(reply) if reply.status == 202 => return ok(&body),
                // a stale or wrong code: the VDS knows no such invite
                Ok(reply) if reply.status == 404 => Fail::coded(409, codes::PAIR_UNKNOWN),
                Ok(reply) => unexpected(&reply),
                Err(fail) => fail,
            };
            // A retry may have replaced this request while the relay call was in flight.
            blocking(state, &ctx, move |state, ctx| {
                state.with_state(|| {
                    let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
                    pairing::join_abort(&live.db, &request_sha256).map_err(sh::sync_fail)
                })
            })
            .await?;
            Err(failure)
        }
    }
}

// ---- POST /v1/sync/join-step --------------------------------------------------------------

/// A protocol outcome: the value, or the fixed code the step ended with.
type Outcome<T> = Result<T, &'static str>;

struct Pending {
    pair_id: String,
    local: String,
    url: String,
    /// The stored request, while the VDS may not have it yet.
    request: Option<String>,
}

fn load(state: S, ctx: &Ctx) -> Result<Pending, Fail> {
    if optional_object(ctx)?.is_some_and(|map| !map.is_empty()) {
        return Err(Fail::field_unknown());
    }
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let at = sh::now(state);
        let (auto, request) = live
            .db
            .read(|c| {
                let auto = pairing::join_auto(c)?;
                let request = match &auto {
                    Some((_, local, _)) if local == "requested" => {
                        pairing::join_request_again(c, at)?.map(|started| started.request)
                    }
                    _ => None,
                };
                Ok((auto, request))
            })
            .map_err(dbf)?;
        // a failed join is over: nothing is pending (404, like any route without its subject)
        let Some((pair_id, local, url)) = auto.filter(|(_, local, _)| local != "failed") else {
            return Err(Fail::new(404));
        };
        Ok(Pending {
            pair_id,
            local,
            url,
            request,
        })
    })
}

fn step(state: &str, code: Option<&str>) -> Value {
    match code {
        Some(code) => json!({"state": state, "code": code}),
        None => json!({"state": state}),
    }
}

/// A protocol failure ends the join bound to `pair_id`: it must not stay "pending" forever,
/// and a late failure must never touch a newer join attempt.
async fn failed(state: S<'_>, ctx: &C, pair_id: String, code: &'static str) -> R {
    blocking(state, ctx, move |state, ctx| {
        state.with_state(|| {
            let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
            match pairing::join_cancel(&live.db, &pair_id) {
                Ok(()) => Ok(()),
                Err(kapi_store::Error::Value(code))
                    if matches!(
                        code.as_str(),
                        "PAIR_NO_JOIN" | "PAIR_UNKNOWN" | "PAIR_STATE"
                    ) =>
                {
                    Ok(())
                }
                Err(other) => Err(sh::sync_fail(other)),
            }
        })
    })
    .await?;
    ok(&step("failed", Some(code)))
}

/// The joiner side of `confirm`: open the owner's offer, answer with the confirm.
fn confirm_local(
    state: S,
    ctx: &Ctx,
    expected_pair_id: &str,
    offer: &str,
) -> Result<Outcome<String>, Fail> {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let current = live.db.read(pairing::join_pending_info).map_err(dbf)?;
        if !matches!(current, Some((ref id, _, _)) if id == expected_pair_id) {
            return Ok(Err(codes::PAIR_UNKNOWN));
        }
        match pairing::join_confirm(&live.db, offer, sh::now(state)) {
            Ok(confirm) => Ok(Ok(confirm)),
            Err(kapi_store::Error::Value(code)) => Ok(Err(codes::passthrough(&code))),
            Err(other) => Err(dbf(other)),
        }
    })
}

/// Install the group and bind the HTTPS target to the VDS this pairing went through.
fn finish_local(
    state: S,
    ctx: &Ctx,
    expected_pair_id: Option<&str>,
    complete: Option<&str>,
    url: &str,
) -> Result<Outcome<Value>, Fail> {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let joined = match complete {
            Some(complete) => {
                if let Some(expected) = expected_pair_id {
                    let current = live.db.read(pairing::join_pending_info).map_err(dbf)?;
                    if !matches!(current, Some((ref id, _, _)) if id == expected) {
                        return Ok(Err(codes::PAIR_UNKNOWN));
                    }
                }
                match pairing::join_finish(&live.db, complete, sh::now(state)) {
                    Ok(joined) => joined,
                    Err(kapi_store::Error::Value(code)) => {
                        return Ok(Err(codes::passthrough(&code)))
                    }
                    Err(other) => return Err(dbf(other)),
                }
            }
            None => live.db.read(pairing::joined_info).map_err(dbf)?,
        };
        let changed = sh::after_install(state, &live)?;
        let have = live
            .db
            .read(|c| Ok(sync_state::push_target(c)?.is_some_and(|t| t.url == url)))
            .map_err(dbf)?;
        if !have {
            let server = live
                .db
                .read(pairing::join_server_device)
                .map_err(dbf)?
                .ok_or_else(|| Fail::coded(409, codes::SYNC_PUSH_SERVER))?;
            sh::bind_push_target(state, &live, url, Some(&server))?;
        }
        let me = live.db.read(sync_state::status).map_err(dbf)?;
        let push = sh::push_json(&live, me.as_ref().map(|s| s.device_id.as_str()))?;
        Ok(Ok(json!({
            "state": "done", "head_revision": joined.head_revision, "key_epoch": joined.key_epoch,
            "reconciled_sources": changed, "push": push,
        })))
    })
}

/// `POST /v1/sync/join-step` (empty body): one poll of the automatic join. `waiting` until the
/// owner approved on the VDS panel, then confirms, installs the group and sets the HTTPS
/// target (`done`); `failed` + a fixed `code` when the owner refused or the VDS no longer
/// knows the pairing; `503 VDS_UNAVAILABLE` (nothing changed) when the VDS cannot be reached.
pub async fn join_step(state: S<'_>, ctx: C) -> R {
    let pending = blocking(state, &ctx, load).await?;
    let url = pending.url.clone();
    match pending.local.as_str() {
        // installed earlier; a repeated call only makes sure the target is bound
        "installed" => {
            let done = blocking(state, &ctx, move |state, ctx| {
                finish_local(state, ctx, None, None, &url)
            })
            .await?;
            return match done {
                Ok(body) => ok(&body),
                Err(code) => ok(&step("failed", Some(code))),
            };
        }
        // the invite's ten minutes ran out before the owner approved
        "requested" if pending.request.is_none() => {
            return failed(state, &ctx, pending.pair_id, "PAIR_EXPIRED").await;
        }
        "requested" | "confirmed" => {}
        _ => return ok(&step("failed", Some("PAIR_STATE"))),
    }
    let link = Link {
        push: transport(state)?,
        url: pending.url.clone(),
    };
    let got = link
        .call(format!("/v1/sync/pair/{}", pending.pair_id), None)
        .await?;
    match got.status {
        200 => {}
        404 => {
            // the VDS never got the request (a lost answer): send it again once
            if let (true, Some(request)) = (pending.local == "requested", &pending.request) {
                let body =
                    serde_json::to_vec(&json!({"request": request})).map_err(|_| Fail::new(500))?;
                let again = link.call(REQUEST_PATH.to_owned(), Some(body)).await?;
                return match again.status {
                    202 => ok(&step("waiting", None)),
                    404 => failed(state, &ctx, pending.pair_id, codes::PAIR_UNKNOWN).await,
                    _ => Err(unexpected(&again)),
                };
            }
            return failed(state, &ctx, pending.pair_id, codes::PAIR_UNKNOWN).await;
        }
        _ => return Err(unexpected(&got)),
    }
    let text = |key: &str| got.body.get(key).and_then(Value::as_str).map(str::to_owned);
    let complete = match got.body.get("state").and_then(Value::as_str) {
        Some("requested") => return ok(&step("waiting", None)),
        Some("rejected") => {
            return failed(state, &ctx, pending.pair_id, codes::PAIR_REJECTED).await
        }
        Some("approved") => {
            let Some(offer) = text("offer") else {
                return Err(unavailable());
            };
            let expected_id = pending.pair_id.clone();
            let confirm = blocking(state, &ctx, move |state, ctx| {
                confirm_local(state, ctx, &expected_id, &offer)
            })
            .await?;
            let confirm = match confirm {
                Ok(confirm) => confirm,
                Err(code) => return failed(state, &ctx, pending.pair_id, code).await,
            };
            let body = serde_json::to_vec(&json!({"pair_id": pending.pair_id, "confirm": confirm}))
                .map_err(|_| Fail::new(500))?;
            let sent = link.call(CONFIRM_PATH.to_owned(), Some(body)).await?;
            match sent.status {
                200 => {}
                404 => return failed(state, &ctx, pending.pair_id, codes::PAIR_UNKNOWN).await,
                _ => return Err(unexpected(&sent)),
            }
            let Some(complete) = sent.body.get("complete").and_then(Value::as_str) else {
                return Err(unavailable());
            };
            complete.to_owned()
        }
        // the owner finished (our confirm was answered but the answer got lost)
        Some("done") if pending.local == "confirmed" => {
            let Some(complete) = text("complete") else {
                return Err(unavailable());
            };
            complete
        }
        Some("done") => return failed(state, &ctx, pending.pair_id, "PAIR_STATE").await,
        _ => return Err(unavailable()),
    };
    let expected_id = pending.pair_id.clone();
    let done = blocking(state, &ctx, move |state, ctx| {
        finish_local(state, ctx, Some(&expected_id), Some(&complete), &url)
    })
    .await?;
    match done {
        Ok(body) => ok(&body),
        Err(code) => failed(state, &ctx, pending.pair_id, code).await,
    }
}
