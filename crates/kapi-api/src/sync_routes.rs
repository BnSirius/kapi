//! Panel/API routes for the sync group (`/v1/sync/*`, mirrors `kapi sync …`) and VDS state
//! (`/v1/vds/*`). Every route is owner-only (`admin` or `read`/`control` scope on the owner
//! view; a panel session needs its CSRF token), takes a small JSON body and answers with FIXED
//! codes: `{"detail": <fixed text>, "code": "PAIR_FINGERPRINT"}`. No handler logs, and no error
//! ever contains a request value. Secrets (invite, pairing messages) only travel in bodies; the
//! general `Cache-Control: no-store` of the boundary covers every reply.
//!
//! All sync behaviour lives in `kapi_store::{sync_control, sync_pairing, sync_state}` (the same
//! functions the CLI calls); this file only validates input and shapes JSON.
use crate::codes;
use crate::disk_space::{disk_space, near_full};
use crate::handlers::{no_content, ok, S};
use crate::http::{object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::{dbf, Live};
use crate::sync_helpers::{
    after_install, bind_push_target, connect_origin, found_group, https_origin, limited, now,
    prepare_folder, push_json, require_on, sync_fail, text, wrong, MAX_MESSAGE, MAX_PATH,
    MAX_SECRET, MAX_SHORT,
};
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_leave as leave;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::Error as StoreError;
use serde_json::{json, Value};

// ---- status ------------------------------------------------------------------------------

/// The owner's live invite for the panel (K59): both fingerprints side by side once the
/// joiner's request arrived. Public keys and a device name only; nothing secret.
fn owner_pairing_json(view: pairing::OwnerPairView) -> Value {
    let mut out = json!({
        "state": view.state, "attempts": view.attempts, "pair_id": view.pair_id,
        "owner_fingerprint": view.owner_fingerprint,
    });
    if let (Some(map), Some(request)) = (out.as_object_mut(), view.request) {
        map.insert("device_name".into(), json!(request.device_name));
        map.insert("device_fingerprint".into(), json!(request.sign_fingerprint));
        map.insert("sign_fingerprint".into(), json!(request.sign_fingerprint));
        map.insert("kx_fingerprint".into(), json!(request.kx_fingerprint));
    }
    out
}

fn status_json(live: &Live, at: Utc, role: &'static str) -> Result<Value, Fail> {
    let (status, live_pair, join, missing, join_request, leave_json, left_group) = live
        .db
        .read(|c| {
            let status = sync_state::status(c)?;
            let leave_json = leave_status_json(c)?;
            let left_group = leave::has_left(c)?;
            let live_pair = pairing::owner_live_view(c, at)?;
            let join = pairing::join_pending_info(c)?
                .filter(|(_, s, _)| s == "requested" || s == "confirmed");
            let missing = if status.as_ref().is_some_and(|s| s.owner) {
                control::devices_without_activitywatch(c)?.len()
            } else {
                0
            };
            let join_request = if join.as_ref().is_some_and(|(_, s, _)| s == "requested") {
                pairing::join_request_again(c, at)?
            } else {
                None
            };
            Ok((
                status,
                live_pair,
                join,
                missing,
                join_request,
                leave_json,
                left_group,
            ))
        })
        .map_err(dbf)?;
    let folder = live.db.read(sync_state::folder).map_err(dbf)?;
    let pending = |(pair_id, state, attempts): (String, String, i64)| json!({"pair_id": pair_id, "state": state, "attempts": attempts});
    let mut join = join.map(pending);
    if let (Some(Value::Object(map)), Some(again)) = (join.as_mut(), join_request) {
        // Re-shown for a joiner that left the page (public keys only, sealed to the owner).
        map.insert("request".into(), json!(again.request));
        map.insert("owner_fingerprint".into(), json!(again.owner_fingerprint));
        map.insert("sign_fingerprint".into(), json!(again.sign_fingerprint));
        map.insert("kx_fingerprint".into(), json!(again.kx_fingerprint));
    }
    let push = push_json(live, status.as_ref().map(|s| s.device_id.as_str()))?;
    let mut out = json!({
        "enabled": status.is_some(),
        "folder": folder,
        "push": push,
        "pairing": live_pair.map(owner_pairing_json),
        "join": join,
        // K6b: this vault left a group (standalone now; joining a group again takes a new id).
        "left_group": left_group,
        "instance_role": role,
    });
    let Some(s) = status else { return Ok(out) };
    let worker = s.worker.as_ref();
    let devices: Vec<Value> = s
        .devices
        .iter()
        .map(|d| {
            json!({
                "device_id": d.device_id, "name": d.name, "role": d.role, "status": d.status,
                "is_self": d.is_self, "fingerprint": d.fingerprint,
            })
        })
        .collect();
    let object = out.as_object_mut().ok_or_else(|| Fail::new(500))?;
    object.insert("worker_on".into(), json!(s.worker_on));
    object.insert("fingerprint".into(), json!(s.fingerprint));
    object.insert("device_id".into(), json!(s.device_id));
    object.insert("owner".into(), json!(s.owner));
    object.insert("control_revision".into(), json!(s.control_revision));
    object.insert("key_epoch".into(), json!(s.key_epoch));
    object.insert("devices".into(), json!(devices));
    object.insert(
        "queue".into(),
        json!({
            "head": s.head, "sealed_through": s.sealed_through,
            "published_through": s.published_through, "records": s.queue_records,
            "bytes": s.queue_bytes, "privacy_blocked": s.privacy_blocked,
        }),
    );
    object.insert(
        "worker".into(),
        json!({
            "scan_at": worker.and_then(|w| w.get("scan_at")?.as_i64()),
            "applied_total": worker.and_then(|w| w.get("applied_total")?.as_u64()),
            "error": worker
                .and_then(|w| w.get("error")?.as_str())
                .and_then(codes::fixed_code),
        }),
    );
    object.insert("waits".into(), json!(s.waits));
    object.insert(
        "halted".into(),
        json!(s
            .halted
            .iter()
            .map(|(author, code)| json!({"author": author, "code": code}))
            .collect::<Vec<_>>()),
    );
    object.insert("fork_revision".into(), json!(s.fork_revision));
    object.insert(
        "baseline".into(),
        json!(s
            .baseline
            .iter()
            .map(|(source, phase)| json!({"source": source, "phase": phase}))
            .collect::<Vec<_>>()),
    );
    // K14: the pre-join cloud history job of this device; `null` without a grant.
    object.insert(
        "backfill".into(),
        match &s.history {
            None => Value::Null,
            Some(h) => json!({
                "state": h.state, "pending": h.pending, "sent": h.sent,
                "total": h.total, "skipped": h.skipped,
            }),
        },
    );
    object.insert("activitywatch_missing".into(), json!(missing));
    object.insert("leave".into(), leave_json.own);
    object.insert("leave_options".into(), leave_json.options);
    object.insert("leave_requests".into(), leave_json.requests);
    object.insert("leave_auto".into(), leave_json.auto);
    Ok(out)
}

/// The leave part of `status` (K6b): this device's own leave, what it could still choose, and (on
/// the group owner) the members that want to leave. Content-free: ids, source names, counters.
struct LeaveJson {
    own: Value,
    options: Value,
    requests: Value,
    /// Owner: what the worker completed on its own (`leave::auto_log`), `null` before the first.
    auto: Value,
}

fn leave_status_json(c: &kapi_store::Conn<'_>) -> kapi_store::Result<LeaveJson> {
    let own = match leave::status(c)? {
        None => Value::Null,
        Some(s) => json!({
            "state": s.state, "seq": s.seq, "force": s.force,
            "handoffs": s.handoffs.iter()
                .map(|(source, to)| json!({"source": source, "to_device_id": to}))
                .collect::<Vec<_>>(),
            "released": s.released,
            "queue_records": s.queue_records,
            "baseline_pending": s.baseline_pending,
        }),
    };
    let options = match leave::options(c)? {
        None => Value::Null,
        Some(o) => json!({
            "blocker": o.blocker,
            "sources": o.sources,
            "targets": o.targets.iter()
                .map(|(id, name, role)| json!({"device_id": id, "name": name, "role": role}))
                .collect::<Vec<_>>(),
        }),
    };
    let requests: Vec<Value> = leave::requests(c)?
        .iter()
        .map(|r| {
            json!({
                "device_id": r.device_id, "name": r.name, "left_seq": r.left_seq,
                "state": if r.left_seq.is_some() { "announced" } else { "handoff_pending" },
                "pending_handoffs": r.pending_handoffs.iter()
                    .map(|h| json!({
                        "source": h.source, "to_device_id": h.to_device_id,
                        "grantable": h.grantable,
                    }))
                    .collect::<Vec<_>>(),
                "sources": r.sources,
            })
        })
        .collect();
    Ok(LeaveJson {
        own,
        options,
        requests: json!(requests),
        auto: leave::auto_log(c)?.unwrap_or(Value::Null),
    })
}

pub fn status(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let mut out = status_json(&live, now(state), state.cfg.instance_role())?;
        if state.cfg.role().receives_push() {
            // K47: only the VDS (server role) reports what its relay keeps and how full the disk is
            let relay = live
                .db
                .read(kapi_store::sync_ledger::relay_stats)
                .map_err(dbf)?;
            if let Some(map) = out.as_object_mut() {
                map.insert(
                    "relay".into(),
                    relay_json(relay.packets, relay.bytes, disk_space(&state.cfg.data_dir)),
                );
            }
        }
        ok(&out)
    })
}

fn relay_json(packets: u64, bytes: u64, disk: Option<(u64, u64)>) -> Value {
    json!({
        "packets": packets,
        "bytes": bytes,
        "disk_free_bytes": disk.map(|d| d.0),
        "disk_total_bytes": disk.map(|d| d.1),
        "near_full": disk.is_some_and(|(free, total)| near_full(free, total)),
    })
}

/// `GET /v1/vds` (7.6): which VDS this computer is bound to. Owner view; `read` or the shell's
/// local `control` credential. Content-free: the HTTPS origin the owner typed, ids, counters
/// and fixed codes. It never touches the network.
pub fn vds(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live =
            OwnerGate::require(state, ctx, "read", &["control"], OwnerDenied::Forbidden)?.live;
        let (status, join, read_mode) = live
            .db
            .read(|c| {
                Ok((
                    sync_state::status(c)?,
                    pairing::join_status(c)?.map(|(s, _)| s),
                    kapi_store::vds_read_mode::get(c)?,
                ))
            })
            .map_err(dbf)?;
        let copy = kapi_sync_io::copy::status(&live.db).map_err(dbf)?;
        let me = status.as_ref().map(|s| s.device_id.as_str());
        let push = push_json(&live, me)?;
        let joining = join.filter(|s| s == "requested" || s == "confirmed");
        let mode = if !push.is_null() {
            "vds"
        } else if joining.is_some() {
            "pairing"
        } else {
            "local"
        };
        let origin = push
            .get("url")
            .and_then(Value::as_str)
            .and_then(https_origin);
        let error = status
            .as_ref()
            .and_then(|s| s.worker.as_ref())
            .and_then(|w| w.get("error"))
            .and_then(Value::as_str)
            .and_then(codes::fixed_code)
            .filter(|_| !push.is_null());
        // K36: whether this computer stored a one-click panel grant for this VDS (a vault marker,
        // never the keyring itself; no secret)
        let panel_grant = match push.get("server_device_id").and_then(Value::as_str) {
            Some(id) => live
                .db
                .read(|c| kapi_store::panel_grants::local_present(c, id))
                .map_err(dbf)?,
            None => false,
        };
        ok(&json!({
            "mode": mode,
            "origin": origin,
            "panel_grant": panel_grant,
            "server_device_id": push.get("server_device_id").cloned().unwrap_or(Value::Null),
            "server_status": push.get("server_status").cloned().unwrap_or(Value::Null),
            "acked_through": push.get("acked_through").cloned().unwrap_or(Value::Null),
            "push_error": error,
            "joining": joining,
            "read_mode": read_mode.name(),
            "reads_from_vds": mode == "vds" && read_mode == kapi_store::vds_read_mode::ReadMode::Cache,
            "copy": copy.to_json(),
        }))
    })
}

/// `GET /v1/vds/read-mode` (K31): `{"read_mode": "cache"|"full"}`. Owner view; `read` or the
/// shell's local `control` credential, like `GET /v1/vds`. Never touches the network.
pub fn read_mode_get(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live =
            OwnerGate::require(state, ctx, "read", &["control"], OwnerDenied::Forbidden)?.live;
        let mode = live.db.read(kapi_store::vds_read_mode::get).map_err(dbf)?;
        ok(&json!({"read_mode": mode.name()}))
    })
}

/// `PUT /v1/vds/read-mode {"read_mode": "cache"|"full"}` (K31): owner view, `admin` scope (the
/// same gate as following a title; the wizard's setup session is allowed by
/// `setup_session: true` in `app::TABLE`). Switching to `full` drops the kept answers. A change wakes the sync
/// worker, which the full copy hooks into. Answers like the `GET`.
pub fn read_mode_put(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["read_mode"])?;
    let mode = match body.get("read_mode") {
        Some(Value::String(text)) => {
            kapi_store::vds_read_mode::ReadMode::parse(text).ok_or_else(Fail::field_invalid)?
        }
        None => return Err(Fail::field_missing()),
        Some(_) => return Err(Fail::field_type()),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        live.db
            .transaction(|c| kapi_store::vds_read_mode::set(c, mode))
            .map_err(dbf)?;
        state.vds_reads.reset();
        state.wake_sync();
        ok(&json!({"read_mode": mode.name()}))
    })
}

/// `DELETE /v1/vds/copy` (K37): removes the full copy this computer downloaded (everything the
/// importer wrote for authors other than this device) and rewinds the importer for them, so a
/// later switch to `full` downloads again from the start. Owner view, `admin` scope; the
/// passwordless local `/app` session and the setup session cannot call it (it is neither in
/// `AppAccess::Read` nor `setup_session: true` in `app::TABLE`: `403 PASSWORD_REQUIRED`). Only while the read
/// mode is `cache` (`409 COPY_ACTIVE`, so the worker does not refill it) and without a sync
/// folder (`409 COPY_FOLDER`: that data came from the group, not from a VDS copy) and never on
/// the VDS itself (`409 COPY_SERVER`: what it holds is the group's data). One
/// transaction on the vault connection, the same one the importer's packet transactions use.
/// Answers the counters; repeating it answers zeros.
pub fn copy_delete(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        if state.cfg.role().receives_push() {
            // a core that receives pushes is the VDS: what it holds is the group's data
            return Err(Fail::coded(409, codes::COPY_SERVER));
        }
        let removed = match kapi_store::vds_copy::delete_copy(&live.db).map_err(dbf)? {
            Ok(removed) => removed,
            Err(kapi_store::vds_copy::Refusal::Active) => {
                return Err(Fail::coded(409, codes::COPY_ACTIVE))
            }
            Err(kapi_store::vds_copy::Refusal::Folder) => {
                return Err(Fail::coded(409, codes::COPY_FOLDER))
            }
            Err(kapi_store::vds_copy::Refusal::Server) => {
                return Err(Fail::coded(409, codes::COPY_SERVER))
            }
        };
        ok(&json!({
            "events_removed": removed.events,
            "usage_removed": removed.usage_hours,
            "snapshots_removed": removed.snapshots,
            "authors_reset": removed.authors,
        }))
    })
}

// ---- on/off, folder -------------------------------------------------------------------------

pub fn enable(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["folder", "recovery_key"])?;
    let folder = text(&body, "folder", MAX_PATH)?;
    let recovery = match body.get("recovery_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key)) if key.chars().count() <= MAX_SECRET => Some(key.clone()),
        Some(Value::String(_)) => return Err(Fail::coded(400, codes::SYNC_INPUT)),
        Some(_) => return Err(Fail::field_type()),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let gate = live.db.read(sync_state::gate).map_err(dbf)?;
        if gate.enabled {
            // A group exists: this is "resume" (after disable) or a missing folder. No key needed.
            let path = prepare_folder(&folder)?;
            live.db
                .transaction(|c| {
                    sync_state::set_folder(c, &path)?;
                    sync_state::set_worker_enabled(c, true)
                })
                .map_err(sync_fail)?;
            state.wake_sync();
            return ok(&status_json(&live, now(state), state.cfg.instance_role())?);
        }
        let Some(recovery) = recovery.filter(|k| !k.trim().is_empty()) else {
            return Err(Fail::coded(400, codes::SYNC_INPUT));
        };
        limited(state, ctx)?;
        // The owner root seed is wrapped with the recovery key: prove it before anything else.
        let Ok(key) = state.vault.verified_recovery_key(recovery.trim()) else {
            return Err(wrong(state, ctx, codes::RECOVERY_WRONG));
        };
        let path = prepare_folder(&folder)?;
        let at = now(state);
        let founder = state.cfg.role().group_device_role();
        live.db
            .transaction(|c| found_group(c, &key, founder, &path, at))
            .map_err(sync_fail)?;
        state.wake_sync();
        ok(&status_json(&live, at, state.cfg.instance_role())?)
    })
}

pub fn resume(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        if live.db.read(sync_state::folder).map_err(dbf)?.is_none() {
            return Err(Fail::coded(409, codes::SYNC_FOLDER_MISSING));
        }
        live.db
            .transaction(|c| sync_state::set_worker_enabled(c, true))
            .map_err(sync_fail)?;
        state.wake_sync();
        ok(&status_json(&live, now(state), state.cfg.instance_role())?)
    })
}

pub fn disable(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        live.db
            .transaction(|c| sync_state::set_worker_enabled(c, false))
            .map_err(sync_fail)?;
        ok(&status_json(&live, now(state), state.cfg.instance_role())?)
    })
}

pub fn folder(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["folder"])?;
    let folder = text(&body, "folder", MAX_PATH)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let path = prepare_folder(&folder)?;
        live.db
            .transaction(|c| sync_state::set_folder(c, &path))
            .map_err(sync_fail)?;
        state.wake_sync();
        ok(&status_json(&live, now(state), state.cfg.instance_role())?)
    })
}

// ---- owner pairing ------------------------------------------------------------------------

/// `POST /v1/sync/invite` `{"url"?}`. With `url` (the VDS origin the panel sends as
/// `location.origin`) the answer also carries `connect`: the one-line connection code (K59).
pub fn invite(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["url"])?;
    let url = match body.get("url") {
        None | Some(Value::Null) => None,
        Some(Value::String(url)) => Some(url.clone()),
        Some(_) => return Err(Fail::field_type()),
    };
    let url = url.map(|url| connect_origin(state, &url)).transpose()?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let invite = pairing::owner_create_invite(&live.db, now(state)).map_err(sync_fail)?;
        let mut out = json!({
            "pair_id": invite.pair_id,
            "invite": invite.text.as_str(),
            "owner_fingerprint": invite.owner_fingerprint,
            "expires_at": invite.expires_at,
        });
        if let (Some(url), Some(map)) = (url, out.as_object_mut()) {
            let connect =
                pairing::encode_connect(&url, invite.text.as_str(), &invite.owner_fingerprint)
                    .map_err(|_| Fail::field_invalid())?;
            map.insert("connect".into(), json!(connect));
        }
        ok(&out)
    })
}

pub fn request(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["request"])?;
    let request = text(&body, "request", MAX_MESSAGE)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let info =
            pairing::owner_open_request(&live.db, &request, now(state)).map_err(sync_fail)?;
        ok(&json!({
            "pair_id": info.pair_id, "device_id": info.device_id, "device_name": info.device_name,
            "sign_fingerprint": info.sign_fingerprint, "kx_fingerprint": info.kx_fingerprint,
        }))
    })
}

pub fn approve(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["pair_id", "fingerprint"])?;
    let pair_id = text(&body, "pair_id", MAX_SHORT)?;
    let typed = text(&body, "fingerprint", MAX_SHORT)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let offer = pairing::owner_approve(&live.db, &pair_id, &typed, true, now(state))
            .map_err(sync_fail)?;
        ok(&json!({ "offer": offer }))
    })
}

fn pair_cancel_fail(error: StoreError) -> Fail {
    match &error {
        StoreError::Value(code)
            if matches!(
                code.as_str(),
                "PAIR_UNKNOWN" | "PAIR_NO_JOIN" | "PAIR_STATE" | "PAIR_EXPIRED"
            ) =>
        {
            Fail::coded(409, codes::passthrough(code))
        }
        _ => sync_fail(error),
    }
}

pub fn reject(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let body = object(ctx, &["pair_id"])?;
        let pair_id = match body.get("pair_id") {
            None | Some(Value::Null) => None,
            Some(_) => Some(text(&body, "pair_id", MAX_SHORT)?),
        };
        require_on(&live)?;
        let at = now(state);
        let pair_id = match pair_id {
            Some(pair_id) => pair_id,
            None => {
                let pending = live
                    .db
                    .read(|c| pairing::owner_live_pair(c, at))
                    .map_err(sync_fail)?;
                let Some((pair_id, _)) = pending else {
                    return Err(Fail::coded(409, codes::PAIR_UNKNOWN));
                };
                pair_id
            }
        };
        pairing::owner_reject(&live.db, &pair_id, at).map_err(pair_cancel_fail)?;
        no_content()
    })
}

pub fn finalize(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["confirm"])?;
    let confirm = text(&body, "confirm", MAX_MESSAGE)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let done = pairing::owner_finalize(&live.db, &confirm, now(state)).map_err(sync_fail)?;
        ok(&json!({
            "device_id": done.device_id, "revision": done.revision, "complete": done.complete,
        }))
    })
}

// ---- joiner -------------------------------------------------------------------------------

pub fn join(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["folder", "invite", "fingerprint", "name"])?;
    // 7.6: B mode needs no folder (packets go to the VDS over HTTPS); `null`/absent keeps the
    // folder unset. A present folder is validated as before.
    let folder = match body.get("folder") {
        None | Some(Value::Null) => None,
        Some(_) => Some(text(&body, "folder", MAX_PATH)?),
    };
    let invite = text(&body, "invite", MAX_MESSAGE)?;
    let typed = text(&body, "fingerprint", MAX_SHORT)?;
    let name = match body.get("name") {
        None | Some(Value::Null) => None,
        Some(_) => Some(text(&body, "name", MAX_SHORT)?),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let at = now(state);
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
        let started =
            pairing::join_begin(&live.db, &invite, &typed, &name, at).map_err(sync_fail)?;
        let path = match folder {
            Some(folder) => {
                let path = prepare_folder(&folder)?;
                live.db
                    .transaction(|c| sync_state::set_folder(c, &path))
                    .map_err(sync_fail)?;
                Some(path)
            }
            None => None,
        };
        ok(&json!({
            "pair_id": started.pair_id,
            "request": started.request, "owner_fingerprint": started.owner_fingerprint,
            "sign_fingerprint": started.sign_fingerprint, "kx_fingerprint": started.kx_fingerprint,
            "folder": path,
        }))
    })
}

pub fn join_cancel(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let body = object(ctx, &["pair_id"])?;
        let pair_id = text(&body, "pair_id", MAX_SHORT)?;
        pairing::join_cancel(&live.db, &pair_id).map_err(pair_cancel_fail)?;
        no_content()
    })
}

pub fn join_confirm(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["offer"])?;
    let offer = text(&body, "offer", MAX_MESSAGE)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let confirm = pairing::join_confirm(&live.db, &offer, now(state)).map_err(sync_fail)?;
        ok(&json!({ "confirm": confirm }))
    })
}

pub fn join_finish(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["complete"])?;
    let complete = text(&body, "complete", MAX_MESSAGE)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let joined = pairing::join_finish(&live.db, &complete, now(state)).map_err(sync_fail)?;
        let changed = after_install(state, &live)?;
        ok(&json!({
            "head_revision": joined.head_revision, "key_epoch": joined.key_epoch,
            "reconciled_sources": changed,
        }))
    })
}

// ---- revoke, capsules, ActivityWatch ----------------------------------------------------------

fn name_of(live: &Live, id: &str) -> Option<String> {
    live.db
        .read(|c| kapi_store::device::device_name_in(c, id))
        .ok()
}

pub fn revoke(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["device_id"])?;
    let target = text(&body, "device_id", MAX_SHORT)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let (revocation, capsules) =
            pairing::owner_revoke_with_capsules(&live.db, &target, now(state))
                .map_err(sync_fail)?;
        crate::panel_grant::revoke_device(state, &live, &target)?;
        let capsules: Vec<Value> = capsules
            .into_iter()
            .map(|(id, capsule)| {
                json!({"device_id": id, "name": name_of(&live, &id), "capsule": capsule})
            })
            .collect();
        ok(&json!({
            "revoked_device_id": revocation.revoked_device_id, "revision": revocation.revision,
            "new_epoch": revocation.new_epoch, "capsules": capsules,
        }))
    })
}

/// A store failure of the leave routes: request mistakes stay 400, state conflicts are 409.
fn leave_fail(error: StoreError) -> Fail {
    match &error {
        StoreError::Value(code) if code.starts_with("LEAVE_") => {
            let known = codes::passthrough(code);
            let status = if matches!(known, "LEAVE_SOURCE_PLAN" | "LEAVE_TARGET") {
                400
            } else {
                409
            };
            Fail::coded(status, known)
        }
        _ => sync_fail(error),
    }
}

/// K6b: this device leaves the group. `handoff` maps each source it collects to the device that
/// takes it over, `release` lists the sources it gives up (the group owner takes them over); every
/// source it collects needs exactly one decision (`status.leave_options.sources`). `force` does not
/// wait for the queue to be acknowledged by the other devices.
pub fn leave(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["handoff", "release", "force"])?;
    let bad = || Fail::coded(400, codes::SYNC_INPUT);
    let mut plan = leave::LeavePlan::default();
    match body.get("handoff") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) if map.len() <= 16 => {
            for (source, target) in map {
                let Some(target) = target.as_str() else {
                    return Err(Fail::field_type());
                };
                let target = Some(target)
                    .filter(|t| t.len() <= MAX_SHORT)
                    .ok_or_else(bad)?;
                if source.len() > 64 {
                    return Err(bad());
                }
                plan.handoffs.insert(source.clone(), target.to_owned());
            }
        }
        Some(Value::Object(_)) => return Err(bad()),
        Some(_) => return Err(Fail::field_type()),
    }
    match body.get("release") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) if list.len() <= 16 => {
            for source in list {
                let Some(source) = source.as_str() else {
                    return Err(Fail::field_type());
                };
                let source = Some(source).filter(|s| s.len() <= 64).ok_or_else(bad)?;
                plan.released.insert(source.to_owned());
            }
        }
        Some(Value::Array(_)) => return Err(bad()),
        Some(_) => return Err(Fail::field_type()),
    }
    plan.force = match body.get("force") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(Fail::field_type()),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        // A leave that is already running: `{"force": true}` alone stops waiting for the other
        // devices' receipts (the owner is away, a device never answers).
        let running = live.db.read(leave::status).map_err(dbf)?.is_some();
        if running && plan.force && plan.handoffs.is_empty() && plan.released.is_empty() {
            leave::force_now(&live.db, now(state)).map_err(leave_fail)?;
            state.wake_sync();
            return ok(&json!({
                "handed_off": [], "released": [], "leave": leave_status_json_of(&live)?,
            }));
        }
        let started = leave::begin(&live.db, &plan, now(state)).map_err(leave_fail)?;
        state.wake_sync();
        ok(&json!({
            "handed_off": started.handed_off.iter()
                .map(|(source, to)| json!({"source": source, "to_device_id": to}))
                .collect::<Vec<_>>(),
            "released": started.released,
            "leave": leave_status_json_of(&live)?,
        }))
    })
}

fn leave_status_json_of(live: &Live) -> Result<Value, Fail> {
    Ok(live.db.read(leave_status_json).map_err(dbf)?.own)
}

/// Group owner: act on a member's departure. The first call grants the handoffs the member made;
/// once its `device.leave` record has arrived, the call revokes it, rotates the key epoch and
/// returns the capsules of the new epoch (like `/v1/sync/revoke`). Safe to repeat.
pub fn leave_approve(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["device_id"])?;
    let target = text(&body, "device_id", MAX_SHORT)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let approval = match leave::approve(&live.db, &target, now(state)) {
            Ok(approval) => approval,
            // The worker finished it first (automatic approval): not an error, nothing left to do.
            Err(StoreError::Value(code)) if code == "CONTROL_DEVICE_NOT_ACTIVE" => {
                let done = live
                    .db
                    .read(|c| leave::auto_revoked(c, &target))
                    .map_err(dbf)?;
                let Some(event) = done else {
                    return Err(leave_fail(StoreError::Value(code)));
                };
                crate::panel_grant::revoke_device(state, &live, &target)?;
                return ok(&json!({
                    "device_id": target, "granted": [],
                    "taken_over": event.get("taken_over").cloned().unwrap_or(json!([])),
                    "revoked": null, "already_done": true,
                }));
            }
            Err(error) => return Err(leave_fail(error)),
        };
        if approval.revoked.is_some() {
            crate::panel_grant::revoke_device(state, &live, &target)?;
        }
        state.wake_sync();
        let revoked = approval.revoked.map(|(revocation, capsules)| {
            let capsules: Vec<Value> = capsules
                .into_iter()
                .map(|(id, capsule)| json!({"device_id": id, "name": name_of(&live, &id), "capsule": capsule}))
                .collect();
            json!({
                "revoked_device_id": revocation.revoked_device_id, "revision": revocation.revision,
                "new_epoch": revocation.new_epoch, "capsules": capsules,
            })
        });
        ok(&json!({
            "device_id": target,
            "granted": approval.granted.iter()
                .map(|(source, to)| json!({"source": source, "to_device_id": to}))
                .collect::<Vec<_>>(),
            "taken_over": approval.taken_over,
            "revoked": revoked,
        }))
    })
}

/// `PUT /v1/sync/push-target {"url": "https://…", "server_device_id"?: "…"}` (the CLI's
/// `kapi sync push-target`): packets go to a kapi server over HTTPS instead of the folder. The
/// URL passes the same validation as the CLI's plus HTTPS only (`Config::push_target_validator`);
/// the server device is the given active member or else the one active `role=server` member.
/// Answers the `status.push` object. Changing the target does not touch the queue.
pub fn push_target_put(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["url", "server_device_id"])?;
    let url = text(&body, "url", 2048)?;
    let wanted = match body.get("server_device_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.is_empty() && id.len() <= MAX_SHORT => Some(id.clone()),
        Some(Value::String(_)) => return Err(Fail::coded(400, codes::SYNC_INPUT)),
        Some(_) => return Err(Fail::field_type()),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        bind_push_target(state, &live, &url, wanted.as_deref())?;
        let me = live.db.read(sync_state::status).map_err(dbf)?;
        ok(&push_json(
            &live,
            me.as_ref().map(|s| s.device_id.as_str()),
        )?)
    })
}

/// `DELETE /v1/sync/push-target`: back to the folder transport (`kapi sync push-clear`). The
/// queue and the sealed packets stay. Idempotent.
pub fn push_target_delete(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        live.db
            .transaction(sync_state::clear_push_target)
            .map_err(sync_fail)?;
        state.vds_reads.reset();
        state.wake_sync();
        no_content()
    })
}

pub fn capsule(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["device_id"])?;
    let target = text(&body, "device_id", MAX_SHORT)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let capsule =
            pairing::owner_current_capsule(&live.db, &target, now(state)).map_err(sync_fail)?;
        ok(&json!({ "device_id": target, "capsule": capsule }))
    })
}

pub fn capsule_install(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["capsule"])?;
    let capsule = text(&body, "capsule", MAX_MESSAGE)?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let done =
            pairing::install_epoch_capsule(&live.db, &capsule, now(state)).map_err(sync_fail)?;
        ok(&json!({ "epoch": done.epoch, "installed": done.installed }))
    })
}

pub fn grant_activitywatch(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        require_on(&live)?;
        let at = now(state);
        let granted = live
            .db
            .transaction(|c| {
                if !control::is_owner(c)? {
                    return Err(StoreError::Value(codes::PAIR_NOT_OWNER.into()));
                }
                control::owner_grant_missing_activitywatch(c, at)
            })
            .map_err(sync_fail)?;
        ok(&json!({ "granted": granted }))
    })
}
