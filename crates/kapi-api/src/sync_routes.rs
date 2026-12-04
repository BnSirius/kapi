//! Panel/API routes for the sync group (`/v1/sync/*`, mirrors `kapi sync …`) and the account
//! (`/v1/account/*`: password, recovery key). Every route is owner-only (`admin` scope on the
//! owner view; a panel session needs its CSRF token), takes a small JSON body and answers with
//! FIXED codes: `{"detail": <fixed text>, "code": "PAIR_FINGERPRINT"}`. No handler logs, and no
//! error ever contains a request value. Secrets (invite, pairing messages, recovery key) only
//! travel in bodies; the general `Cache-Control: no-store` of the boundary covers every reply.
//!
//! All sync behaviour lives in `kapi_store::{sync_control, sync_pairing, sync_state}` (the same
//! functions the CLI calls); this file only validates input and shapes JSON.
use crate::codes;
use crate::handlers::{no_content, ok, owner_only, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::state::{clock_seconds, dbf, Live};
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_leave as leave;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::Error as StoreError;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Arc;

/// Longest folder path / name / fingerprint / id accepted (characters).
const MAX_PATH: usize = 4096;
const MAX_SHORT: usize = 256;
/// A pairing message is at most one armored `MAX_MESSAGE_BYTES` (256 KiB).
const MAX_MESSAGE: usize = 360_000;
const MAX_SECRET: usize = 1024;
pub const MIN_PASSWORD: usize = 12;

fn static_code(code: &str) -> &'static str {
    codes::STORE_PASSTHROUGH
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or(codes::SYNC_FAILED)
}

/// A store failure as a content-free coded failure.
fn sync_fail(error: StoreError) -> Fail {
    match error {
        StoreError::Value(code) => Fail::coded(400, static_code(&code)),
        StoreError::Outbox(o) => Fail::coded(409, o.code()),
        StoreError::Invalid => Fail::coded(400, codes::SYNC_FAILED),
        other => dbf(other),
    }
}

fn require_on(live: &Live) -> Result<(), Fail> {
    match live.db.read(kapi_store::sync_outbox::is_enabled) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Fail::coded(409, codes::SYNC_OFF)),
        Err(error) => Err(dbf(error)),
    }
}

/// A string field within `1..=max` characters (400 `SYNC_INPUT` otherwise).
fn text(map: &Map<String, Value>, key: &str, max: usize) -> Result<String, Fail> {
    let value = req_str(map, key)?;
    let value = value.trim().to_owned();
    if value.is_empty() || value.chars().count() > max {
        return Err(Fail::coded(400, codes::SYNC_INPUT));
    }
    Ok(value)
}

fn now(state: S) -> Utc {
    state.clock()
}

/// Create (the user asked) and pin the sync folder on the machine running kapi. Mirrors
/// `kapi sync`'s `prepare_folder`; relative paths are refused because the server's working
/// directory is not something the panel user can see.
fn prepare_folder(raw: &str) -> Result<String, Fail> {
    use std::os::unix::fs::DirBuilderExt;
    let bad = || Fail::coded(400, codes::SYNC_FOLDER);
    let dir = Path::new(raw);
    if !dir.is_absolute() || raw.contains('\0') {
        return Err(bad());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| bad())?;
    let path = dir.canonicalize().map_err(|_| bad())?;
    if !path.is_dir() {
        return Err(bad());
    }
    path.to_str().map(str::to_owned).ok_or_else(bad)
}

// ---- status ------------------------------------------------------------------------------

fn status_json(live: &Live, at: Utc) -> Result<Value, Fail> {
    let (status, live_pair, join, missing, join_request, leave_json, left_group) = live
        .db
        .read(|c| {
            let status = sync_state::status(c)?;
            let leave_json = leave_status_json(c)?;
            let left_group = leave::has_left(c)?;
            let live_pair = match pairing::owner_live_pair(c, at)? {
                Some((id, state)) => pairing::owner_pair_status(c, &id)?.map(|(_, a)| (state, a)),
                None => None,
            };
            let join =
                pairing::join_status(c)?.filter(|(s, _)| s == "requested" || s == "confirmed");
            let missing = if status.as_ref().is_some_and(|s| s.owner) {
                control::devices_without_activitywatch(c)?.len()
            } else {
                0
            };
            let join_request = if join.as_ref().is_some_and(|(s, _)| s == "requested") {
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
    let pending = |(state, attempts): (String, i64)| json!({"state": state, "attempts": attempts});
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
        "pairing": live_pair.map(pending),
        "join": join,
        // K6b: this vault left a group (standalone now; joining a group again takes a new id).
        "left_group": left_group,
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
                .filter(|e| e.len() <= 64 && e.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')),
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

/// HTTPS push target (6.4): set and cleared by the CLI or `PUT/DELETE /v1/sync/push-target`.
/// `null` while the folder transport is in use. The last worker error is `worker.error`
/// (`PUSH_*`).
fn push_json(live: &Live, me: Option<&str>) -> Result<Value, Fail> {
    live.db
        .read(|c| {
            let Some(target) = sync_state::push_target(c)? else {
                return Ok(Value::Null);
            };
            let acked: Option<i64> = match me {
                Some(me) => c.one(
                    "SELECT applied_seq FROM sync_receipts WHERE receiver = ? AND author = ?",
                    [target.server_device_id.as_str(), me],
                    |r| r.get(0),
                )?,
                None => None,
            };
            let server_status: Option<String> = c.one(
                "SELECT status FROM sync_devices WHERE device_id = ?",
                [target.server_device_id.as_str()],
                |r| r.get(0),
            )?;
            Ok(json!({
                "url": target.url,
                "server_device_id": target.server_device_id,
                "server_status": server_status,
                "acked_through": acked.unwrap_or(0),
            }))
        })
        .map_err(dbf)
}

pub fn status(state: S, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    let mut out = status_json(&live, now(state))?;
    if state.cfg.sync_receiver.is_some() {
        // K47: only the VDS (server role) reports what its relay keeps and how full the disk is
        let relay = live.db.read(kapi_sync_io::relay::stats).map_err(dbf)?;
        if let Some(map) = out.as_object_mut() {
            map.insert(
                "relay".into(),
                relay_json(relay.packets, relay.bytes, disk_space(&state.cfg.data_dir)),
            );
        }
    }
    ok(&out)
}

/// `near_full` when less than this share of the disk is free ...
const NEAR_FULL_PERCENT: u64 = 10;
/// ... or less than this many bytes are free (whichever fires first).
const NEAR_FULL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// `(free, total)` bytes of the file system holding `dir`; free is what an unprivileged
/// process may still use (`f_bavail`).
fn disk_space(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid NUL-terminated string and `stat` is a plain-data out struct.
    let stat = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return None;
        }
        stat
    };
    let unit = stat.f_frsize as u64;
    Some((
        (stat.f_bavail as u64).saturating_mul(unit),
        (stat.f_blocks as u64).saturating_mul(unit),
    ))
}

fn near_full(free: u64, total: u64) -> bool {
    free < NEAR_FULL_BYTES || free.saturating_mul(100) < total.saturating_mul(NEAR_FULL_PERCENT)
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

/// `scheme://host[:port]` of a validated HTTPS push URL, `None` for anything else (the CLI
/// also accepts loopback `http`, which is never an origin the shell may open).
pub(crate) fn https_origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("https://{authority}"))
}

/// A worker error that is a fixed `PUSH_*` style code (never free text).
fn fixed_code(code: Option<&str>) -> Option<String> {
    code.filter(|c| {
        c.len() <= 64
            && c.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
    .map(str::to_owned)
}

/// `GET /v1/vds` (7.6): which VDS this computer is bound to. Owner view; `read` or the shell's
/// local `control` credential. Content-free: the HTTPS origin the owner typed, ids, counters
/// and fixed codes. It never touches the network.
///
/// `mode`: `vds` once an HTTPS push target is set (B), `pairing` while a join is open without a
/// target yet, else `local` (C, or a VDS itself). `origin` is `null` unless the target is `https`.
/// `read_mode` (K31) is the stored `cache|full` choice (default `cache`). `reads_from_vds` is
/// `true` only in B mode with `read_mode` `cache`: the app's reads go through the VDS (see
/// `vds_read`); with `full` the app reads the local copy that this computer downloads, so
/// `reads_from_vds` stays `false`. `copy` (K31 full copy) is always an object (`active` is
/// `false` in cache mode or without a target; counters and the fixed `error` code of the last
/// round otherwise); it is content-free and never touches the network.
pub fn vds(state: S, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let info = state.authorize(ctx, "read", &["control"])?;
    if info.view != "owner" {
        return Err(Fail::new(403));
    }
    let live = state.require_unlocked()?;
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
    let error = fixed_code(
        status
            .as_ref()
            .and_then(|s| s.worker.as_ref())
            .and_then(|w| w.get("error"))
            .and_then(Value::as_str),
    )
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
}

/// `GET /v1/vds/read-mode` (K31): `{"read_mode": "cache"|"full"}`. Owner view; `read` or the
/// shell's local `control` credential, like `GET /v1/vds`. Never touches the network.
pub fn read_mode_get(state: S, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let info = state.authorize(ctx, "read", &["control"])?;
    if info.view != "owner" {
        return Err(Fail::new(403));
    }
    let live = state.require_unlocked()?;
    let mode = live.db.read(kapi_store::vds_read_mode::get).map_err(dbf)?;
    ok(&json!({"read_mode": mode.name()}))
}

/// `PUT /v1/vds/read-mode {"read_mode": "cache"|"full"}` (K31): owner view, `admin` scope (the
/// same gate as following a title; the wizard's setup session is allowed by
/// `webapp::setup_allowed`). Switching to `full` drops the kept answers. A change wakes the sync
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    live.db
        .transaction(|c| kapi_store::vds_read_mode::set(c, mode))
        .map_err(dbf)?;
    state.vds_reads.reset();
    state.wake_sync();
    ok(&json!({"read_mode": mode.name()}))
}

/// `DELETE /v1/vds/copy` (K37): removes the full copy this computer downloaded (everything the
/// importer wrote for authors other than this device) and rewinds the importer for them, so a
/// later switch to `full` downloads again from the start. Owner view, `admin` scope; the
/// passwordless local `/app` session and the setup session cannot call it (it is neither in
/// `webapp::read_allowed` nor in `setup_allowed`: `403 PASSWORD_REQUIRED`). Only while the read
/// mode is `cache` (`409 COPY_ACTIVE`, so the worker does not refill it) and without a sync
/// folder (`409 COPY_FOLDER`: that data came from the group, not from a VDS copy) and never on
/// the VDS itself (`409 COPY_SERVER`: what it holds is the group's data). One
/// transaction on the vault connection, the same one the importer's packet transactions use.
/// Answers the counters; repeating it answers zeros.
pub fn copy_delete(state: S, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    if state.cfg.sync_receiver.is_some() {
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
}

// ---- on/off, folder -------------------------------------------------------------------------

/// Retry-After gate shared with unlock/login: wrong secrets on these routes count there.
fn limited(state: S, ctx: &Ctx) -> Result<(), Fail> {
    match state
        .limiter
        .retry_after(&ctx.peer, clock_seconds(&state.cfg.clock))
    {
        Some(retry) => Err(Fail::with(429, "retry-after", retry.to_string())),
        None => Ok(()),
    }
}

fn wrong(state: S, ctx: &Ctx, code: &'static str) -> Fail {
    state
        .limiter
        .failed(&ctx.peer, clock_seconds(&state.cfg.clock));
    Fail::coded(400, code)
}

pub fn enable(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["folder", "recovery_key"])?;
    let folder = text(&body, "folder", MAX_PATH)?;
    let recovery = match body.get("recovery_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key)) if key.chars().count() <= MAX_SECRET => Some(key.clone()),
        Some(Value::String(_)) => return Err(Fail::coded(400, codes::SYNC_INPUT)),
        Some(_) => return Err(Fail::field_type()),
    };
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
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
        return ok(&status_json(&live, now(state))?);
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
    live.db
        .transaction(|c| {
            control::create_group_in(c, &key, at)?;
            sync_state::set_folder(c, &path)?;
            sync_state::set_worker_enabled(c, true)?;
            sync_state::start_baselines(c, at)?;
            Ok(())
        })
        .map_err(sync_fail)?;
    state.wake_sync();
    ok(&status_json(&live, at)?)
}

pub fn resume(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    if live.db.read(sync_state::folder).map_err(dbf)?.is_none() {
        return Err(Fail::coded(409, codes::SYNC_FOLDER_MISSING));
    }
    live.db
        .transaction(|c| sync_state::set_worker_enabled(c, true))
        .map_err(sync_fail)?;
    state.wake_sync();
    ok(&status_json(&live, now(state))?)
}

pub fn disable(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    live.db
        .transaction(|c| sync_state::set_worker_enabled(c, false))
        .map_err(sync_fail)?;
    ok(&status_json(&live, now(state))?)
}

pub fn folder(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["folder"])?;
    let folder = text(&body, "folder", MAX_PATH)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let path = prepare_folder(&folder)?;
    live.db
        .transaction(|c| sync_state::set_folder(c, &path))
        .map_err(sync_fail)?;
    state.wake_sync();
    ok(&status_json(&live, now(state))?)
}

// ---- owner pairing ------------------------------------------------------------------------

pub fn invite(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let invite = pairing::owner_create_invite(&live.db, now(state)).map_err(sync_fail)?;
    ok(&json!({
        "invite": invite.text.as_str(),
        "owner_fingerprint": invite.owner_fingerprint,
        "expires_at": invite.expires_at,
    }))
}

pub fn request(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["request"])?;
    let request = text(&body, "request", MAX_MESSAGE)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let info = pairing::owner_open_request(&live.db, &request, now(state)).map_err(sync_fail)?;
    ok(&json!({
        "pair_id": info.pair_id, "device_id": info.device_id, "device_name": info.device_name,
        "sign_fingerprint": info.sign_fingerprint, "kx_fingerprint": info.kx_fingerprint,
    }))
}

pub fn approve(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["pair_id", "fingerprint"])?;
    let pair_id = text(&body, "pair_id", MAX_SHORT)?;
    let typed = text(&body, "fingerprint", MAX_SHORT)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let offer =
        pairing::owner_approve(&live.db, &pair_id, &typed, true, now(state)).map_err(sync_fail)?;
    ok(&json!({ "offer": offer }))
}

pub fn reject(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let at = now(state);
    let pending = live
        .db
        .read(|c| pairing::owner_live_pair(c, at))
        .map_err(sync_fail)?;
    let Some((pair_id, _)) = pending else {
        return Err(Fail::coded(409, codes::PAIR_UNKNOWN));
    };
    pairing::owner_reject(&live.db, &pair_id, at).map_err(sync_fail)?;
    no_content()
}

pub fn finalize(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["confirm"])?;
    let confirm = text(&body, "confirm", MAX_MESSAGE)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let done = pairing::owner_finalize(&live.db, &confirm, now(state)).map_err(sync_fail)?;
    ok(&json!({
        "device_id": done.device_id, "revision": done.revision, "complete": done.complete,
    }))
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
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
    let started = pairing::join_begin(&live.db, &invite, &typed, &name, at).map_err(sync_fail)?;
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
        "request": started.request, "owner_fingerprint": started.owner_fingerprint,
        "sign_fingerprint": started.sign_fingerprint, "kx_fingerprint": started.kx_fingerprint,
        "folder": path,
    }))
}

pub fn join_confirm(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["offer"])?;
    let offer = text(&body, "offer", MAX_MESSAGE)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    let confirm = pairing::join_confirm(&live.db, &offer, now(state)).map_err(sync_fail)?;
    ok(&json!({ "confirm": confirm }))
}

pub fn join_finish(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["complete"])?;
    let complete = text(&body, "complete", MAX_MESSAGE)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    let joined = pairing::join_finish(&live.db, &complete, now(state)).map_err(sync_fail)?;
    // This device must not collect what the group gave to the owner (5.8c item 7).
    let changed = live
        .db
        .transaction(sync_state::reconcile_source_owners)
        .map_err(sync_fail)?;
    state.wake_sync();
    ok(&json!({
        "head_revision": joined.head_revision, "key_epoch": joined.key_epoch,
        "reconciled_sources": changed,
    }))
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let (revocation, capsules) =
        pairing::owner_revoke_with_capsules(&live.db, &target, now(state)).map_err(sync_fail)?;
    let capsules: Vec<Value> = capsules
        .into_iter()
        .map(|(id, capsule)| json!({"device_id": id, "name": name_of(&live, &id), "capsule": capsule}))
        .collect();
    ok(&json!({
        "revoked_device_id": revocation.revoked_device_id, "revision": revocation.revision,
        "new_epoch": revocation.new_epoch, "capsules": capsules,
    }))
}

/// A store failure of the leave routes: request mistakes stay 400, state conflicts are 409.
fn leave_fail(error: StoreError) -> Fail {
    match &error {
        StoreError::Value(code) if code.starts_with("LEAVE_") => {
            let known = codes::STORE_PASSTHROUGH
                .iter()
                .copied()
                .find(|known| known == code)
                .unwrap_or(codes::SYNC_FAILED);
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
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
            return ok(&json!({
                "device_id": target, "granted": [],
                "taken_over": event.get("taken_over").cloned().unwrap_or(json!([])),
                "revoked": null, "already_done": true,
            }));
        }
        Err(error) => return Err(leave_fail(error)),
    };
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
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let validate = state
        .cfg
        .push_target_validator
        .as_ref()
        .ok_or_else(|| Fail::coded(409, codes::SYNC_FAILED))?;
    let url = validate(&url).ok_or_else(|| Fail::coded(400, codes::SYNC_PUSH_URL))?;
    let server = live
        .db
        .read(|c| kapi_store::sync_migration::server_device(c, wanted.as_deref()))
        .map_err(dbf)?
        .map_err(|_| Fail::coded(409, codes::SYNC_PUSH_SERVER))?;
    live.db
        .transaction(|c| {
            // answers kept from another VDS must never be shown for this one
            kapi_store::vds_cache::clear(c)?;
            sync_state::set_push_target(
                c,
                &sync_state::PushTarget {
                    url,
                    server_device_id: server,
                },
            )
        })
        .map_err(sync_fail)?;
    state.vds_reads.reset();
    state.wake_sync();
    let me = live.db.read(sync_state::status).map_err(dbf)?;
    ok(&push_json(
        &live,
        me.as_ref().map(|s| s.device_id.as_str()),
    )?)
}

/// `DELETE /v1/sync/push-target`: back to the folder transport (`kapi sync push-clear`). The
/// queue and the sealed packets stay. Idempotent.
pub fn push_target_delete(state: S, ctx: &Ctx) -> R {
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    live.db
        .transaction(|c| {
            kapi_store::vds_cache::clear(c)?;
            sync_state::clear_push_target(c)
        })
        .map_err(sync_fail)?;
    state.vds_reads.reset();
    state.wake_sync();
    no_content()
}

pub fn capsule(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["device_id"])?;
    let target = text(&body, "device_id", MAX_SHORT)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let capsule =
        pairing::owner_current_capsule(&live.db, &target, now(state)).map_err(sync_fail)?;
    ok(&json!({ "device_id": target, "capsule": capsule }))
}

pub fn capsule_install(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["capsule"])?;
    let capsule = text(&body, "capsule", MAX_MESSAGE)?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
    require_on(&live)?;
    let done = pairing::install_epoch_capsule(&live.db, &capsule, now(state)).map_err(sync_fail)?;
    ok(&json!({ "epoch": done.epoch, "installed": done.installed }))
}

pub fn grant_activitywatch(state: S, ctx: &Ctx) -> R {
    object(ctx, &[])?;
    let _guard = state.mutex.lock();
    let live = owner_only(state, ctx)?;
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
}

// ---- account ---------------------------------------------------------------------------------

pub fn change_password(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["current", "new"])?;
    let current = req_str(&body, "current")?;
    let new = req_str(&body, "new")?;
    if current.chars().count() > MAX_SECRET || new.chars().count() > MAX_SECRET {
        return Err(Fail::coded(400, codes::ACCOUNT_INPUT));
    }
    if new.chars().count() < MIN_PASSWORD {
        return Err(Fail::coded(400, codes::ACCOUNT_PASSWORD_SHORT));
    }
    {
        let _guard = state.mutex.lock();
        owner_only(state, ctx)?;
        limited(state, ctx)?;
    }
    // The KDF runs without the API mutex so other requests are not held up.
    match state.vault.change_password(&current, &new) {
        Ok(()) => {
            // Other panel sessions log in again with the new password; the caller stays in.
            // Passwordless local sessions (7.3) end too.
            state.app_sessions.clear_local();
            state.sessions.clear_others(
                ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                    .as_deref(),
            );
            no_content()
        }
        Err(StoreError::Unlock) => Err(wrong(state, ctx, codes::ACCOUNT_PASSWORD_WRONG)),
        Err(StoreError::PasswordTooShort) => Err(Fail::coded(400, codes::ACCOUNT_PASSWORD_SHORT)),
        Err(other) => Err(dbf(other)),
    }
}

pub fn rotate_recovery_key(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    if password.chars().count() > MAX_SECRET {
        return Err(Fail::coded(400, codes::ACCOUNT_INPUT));
    }
    let live: Arc<Live> = {
        let _guard = state.mutex.lock();
        let live = owner_only(state, ctx)?;
        limited(state, ctx)?;
        live
    };
    match control::rotate_recovery_key(&live.db, &state.vault, &password) {
        Ok(key) => ok(&json!({ "recovery_key": key.as_str() })),
        Err(StoreError::Unlock) => Err(wrong(state, ctx, codes::ACCOUNT_PASSWORD_WRONG)),
        Err(other) => Err(dbf(other)),
    }
}

#[cfg(test)]
mod vds_tests {
    use super::{fixed_code, https_origin, near_full};

    #[test]
    fn near_full_is_under_two_gib_or_under_ten_percent_free() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert!(near_full(GIB, 1000 * GIB));
        assert!(near_full(50 * GIB, 1000 * GIB));
        assert!(!near_full(150 * GIB, 1000 * GIB));
        assert!(!near_full(5 * GIB, 20 * GIB));
        assert!(near_full(0, 0));
    }

    #[test]
    fn the_origin_is_scheme_host_and_port_of_an_https_target_only() {
        assert_eq!(
            https_origin("https://kapi.example.test/vds/x").as_deref(),
            Some("https://kapi.example.test")
        );
        assert_eq!(
            https_origin("https://kapi.example.test:8443").as_deref(),
            Some("https://kapi.example.test:8443")
        );
        for bad in [
            "http://127.0.0.1:8080",
            "https://",
            "https:///x",
            "https://u:p@kapi.example.test",
            "ftp://kapi.example.test",
            "kapi.example.test",
        ] {
            assert_eq!(https_origin(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_fixed_codes_pass() {
        assert_eq!(fixed_code(Some("PUSH_403")).as_deref(), Some("PUSH_403"));
        assert_eq!(fixed_code(Some("push failed at 10.0.0.1")), None);
        assert_eq!(fixed_code(None), None);
    }
}
