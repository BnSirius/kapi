//! Product wiring state of sync (step 5.9): where the folder is, whether this device's
//! worker runs, baseline progress, source-owner reconciliation and the content-free status.
//!
//! Everything here lives in the vault's own settings/sync tables. With no `sync_group` row
//! every reader answers "off" after one cheap query and nothing is ever written.
use crate::sync_hooks::{baseline_start, baseline_state};
use crate::sync_outbox as outbox;
use crate::{device, Conn, Result};
use kapi_model::Utc;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const FOLDER_KEY: &str = "sync:folder";
pub(crate) const WORKER_KEY: &str = "sync:worker";
pub(crate) const WORKER_STATE_KEY: &str = "sync:worker_state";
pub(crate) const PUSH_TARGET_KEY: &str = "sync:push_target";

/// The configured sync folder (absolute path), if any.
pub fn folder(c: &Conn<'_>) -> Result<Option<String>> {
    Ok(c.setting_json(FOLDER_KEY)?
        .and_then(|v| v.get("path").and_then(Value::as_str).map(str::to_owned)))
}
pub fn set_folder(c: &Conn<'_>, path: &str) -> Result<()> {
    c.put_setting_json(FOLDER_KEY, &json!({"path": path}))
}
/// `false` only after `kapi sync disable`; the default is on.
fn worker_enabled(c: &Conn<'_>) -> Result<bool> {
    Ok(c.setting_json(WORKER_KEY)?
        .and_then(|v| v.get("enabled").and_then(Value::as_bool))
        .unwrap_or(true))
}
pub fn set_worker_enabled(c: &Conn<'_>, enabled: bool) -> Result<()> {
    c.put_setting_json(WORKER_KEY, &json!({"enabled": enabled}))
}
/// Last state the worker persisted (for `kapi sync status` from another process).
fn worker_state(c: &Conn<'_>) -> Result<Option<Value>> {
    c.setting_json(WORKER_STATE_KEY)
}
pub fn put_worker_state(c: &Conn<'_>, state: &Value) -> Result<()> {
    c.put_setting_json(WORKER_STATE_KEY, state)
}

/// HTTPS push target (step 6.4): the receiver's base URL and its pinned device id. While one
/// is set, packets go there instead of the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    pub url: String,
    pub server_device_id: String,
}
pub fn push_target(c: &Conn<'_>) -> Result<Option<PushTarget>> {
    Ok(c.setting_json(PUSH_TARGET_KEY)?.and_then(|v| {
        Some(PushTarget {
            url: v.get("url")?.as_str()?.to_owned(),
            server_device_id: v.get("server_device_id")?.as_str()?.to_owned(),
        })
    }))
}
pub fn set_push_target(c: &Conn<'_>, target: &PushTarget) -> Result<()> {
    // answers kept from another VDS must never be shown for this one, whichever door (HTTP,
    // CLI, join) changed the target
    crate::vds_cache::clear(c)?;
    c.put_setting_json(
        PUSH_TARGET_KEY,
        &json!({"url": target.url, "server_device_id": target.server_device_id}),
    )
}
/// Back to the folder transport.
pub fn clear_push_target(c: &Conn<'_>) -> Result<()> {
    crate::vds_cache::clear(c)?;
    c.put_setting_json(PUSH_TARGET_KEY, &Value::Null)
}

/// What the worker needs every round; three tiny queries, no writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub enabled: bool,
    pub worker_on: bool,
    pub folder: Option<String>,
}
pub fn gate(c: &Conn<'_>) -> Result<Gate> {
    if !outbox::is_enabled(c)? {
        return Ok(Gate {
            enabled: false,
            worker_on: false,
            folder: None,
        });
    }
    Ok(Gate {
        enabled: true,
        worker_on: worker_enabled(c)?,
        folder: folder(c)?,
    })
}

// ---- baseline ---------------------------------------------------------------------------

/// Start the baseline of every source this device owns (idempotent). Called by `enable`.
pub fn start_baselines(c: &Conn<'_>, at: Utc) -> Result<usize> {
    let me = device::device_id_in(c)?;
    let sources: Vec<String> = c.all(
        "SELECT source_id FROM sync_source_versions WHERE owner_device_id = ? ORDER BY source",
        [me.as_str()],
        |r| r.get(0),
    )?;
    for id in &sources {
        baseline_start(c, id, at)?;
    }
    Ok(sources.len())
}
/// Source ids whose baseline was started and is not finished.
pub fn baseline_pending_sources(c: &Conn<'_>) -> Result<Vec<String>> {
    c.all(
        "SELECT b.source_id FROM sync_baseline b WHERE b.final_head IS NULL ORDER BY b.source_id",
        [],
        |r| r.get(0),
    )
}
pub fn baseline_pending(c: &Conn<'_>) -> Result<bool> {
    Ok(c.one(
        "SELECT 1 FROM sync_baseline WHERE final_head IS NULL LIMIT 1",
        [],
        |_| Ok(()),
    )?
    .is_some())
}

/// Start the baseline of this device's own ActivityWatch source when it has none yet
/// (a joiner owns it from the control chain on; its earlier history is not exported by
/// anything else). Idempotent; returns whether a baseline was started.
pub fn start_activitywatch_baseline(c: &Conn<'_>, at: Utc) -> Result<bool> {
    let me = device::device_id_in(c)?;
    let ids: Vec<String> = c.all(
        "SELECT v.source_id FROM sync_source_versions v WHERE v.source = 'activitywatch' \
         AND v.owner_device_id = ? AND NOT EXISTS \
         (SELECT 1 FROM sync_baseline b WHERE b.source_id = v.source_id)",
        [me.as_str()],
        |r| r.get(0),
    )?;
    for id in &ids {
        baseline_start(c, id, at)?;
    }
    Ok(!ids.is_empty())
}
/// Read-only twin of [`start_activitywatch_baseline`] for the worker's cheap check.
pub fn activitywatch_baseline_missing(c: &Conn<'_>) -> Result<bool> {
    let me = device::device_id_in(c)?;
    Ok(c.one(
        "SELECT 1 FROM sync_source_versions v WHERE v.source = 'activitywatch' \
         AND v.owner_device_id = ? AND NOT EXISTS \
         (SELECT 1 FROM sync_baseline b WHERE b.source_id = v.source_id) LIMIT 1",
        [me.as_str()],
        |_| Ok(()),
    )?
    .is_some())
}

// ---- source owners ----------------------------------------------------------------------

/// Align the local `source_owners` with the owners the control chain gave
/// (`sync_source_versions`, projected by `accept_control`), so a joined device does not
/// collect a source it does not own (5.8c item 7). ActivityWatch is per device and never
/// touched; a handoff in flight (`owner IS NULL`) and a local generation that is already
/// ahead are left alone. Returns the sources that changed.
pub fn reconcile_source_owners(c: &Conn<'_>) -> Result<Vec<String>> {
    let rows = reconcile_candidates(c)?;
    for (source, owner, wire) in &rows {
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = ? WHERE source = ?",
            rusqlite::params![owner, wire - 1, source],
        )?;
    }
    let mut changed: Vec<String> = rows.into_iter().map(|(source, _, _)| source).collect();
    // C -> B (6.7): sources handed to this device by a sync handoff get their cursor here.
    changed.extend(crate::ownership::accept_sync_handoffs(c)?);
    Ok(changed)
}
/// Whether [`reconcile_source_owners`] would change anything (read-only).
pub fn reconcile_pending(c: &Conn<'_>) -> Result<bool> {
    Ok(!reconcile_candidates(c)?.is_empty() || crate::ownership::sync_handoffs_pending(c)?)
}
/// `(source, chain owner, wire generation)` rows [`reconcile_source_owners`] would change;
/// read-only, so the worker can check it every round without a write transaction.
pub fn reconcile_candidates(c: &Conn<'_>) -> Result<Vec<(String, String, i64)>> {
    c.all(
        "SELECT o.source, v.owner_device_id, v.owner_generation \
         FROM source_owners o JOIN sync_source_versions v ON v.source = o.source \
         WHERE o.source != 'activitywatch' AND o.owner IS NOT NULL \
           AND v.owner_device_id IS NOT NULL \
           AND o.generation <= v.owner_generation - 1 \
           AND (o.owner != v.owner_device_id OR o.generation < v.owner_generation - 1) \
         ORDER BY o.source",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
}

/// Active devices other than this one (the owner CLI issues key capsules for them).
pub(crate) fn active_other_devices(c: &Conn<'_>) -> Result<Vec<String>> {
    let me = device::device_id_in(c)?;
    c.all(
        "SELECT device_id FROM sync_devices WHERE status = 'active' AND device_id != ? \
         ORDER BY admitted_revision, device_id",
        [me.as_str()],
        |r| r.get(0),
    )
}

// ---- status -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLine {
    pub device_id: String,
    pub name: Option<String>,
    pub role: String,
    pub status: String,
    pub is_self: bool,
    /// `SHA256(sign_pk)`: the same value pairing shows as the device's signature fingerprint.
    pub fingerprint: String,
    /// The device announced that it leaves the group (`device.leave` applied here).
    pub left: bool,
}

/// Content-free overview: counters, ids, codes. No event, title or task text.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncStatus {
    pub fingerprint: String,
    pub device_id: String,
    pub owner: bool,
    pub worker_on: bool,
    pub folder: Option<String>,
    pub control_revision: u64,
    pub key_epoch: u64,
    pub devices: Vec<DeviceLine>,
    pub head: u64,
    pub sealed_through: u64,
    pub published_through: u64,
    pub queue_records: u64,
    pub queue_bytes: u64,
    pub privacy_blocked: bool,
    /// `sync_pending` rows per dependency (`gap`, `control`, `key`, ...).
    pub waits: BTreeMap<String, u64>,
    /// `(author, code)` of halted authors.
    pub halted: Vec<(String, String)>,
    pub fork_revision: Option<u64>,
    /// `(source, phase)` of unfinished baselines.
    pub baseline: Vec<(String, String)>,
    /// K14: the pre-join cloud history job of this device (`None`: no grant, never ran).
    pub history: Option<crate::sync_history::Status>,
    pub worker: Option<Value>,
}

pub fn status(c: &Conn<'_>) -> Result<Option<SyncStatus>> {
    let Some(queue) = outbox::status(c)? else {
        return Ok(None);
    };
    let me = device::device_id_in(c)?;
    let (fingerprint, revision, epoch): (String, i64, i64) = c
        .one(
            "SELECT root_fingerprint, control_revision, key_epoch FROM sync_group WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
        .unwrap_or_default();
    let rows: Vec<(String, String, String, Vec<u8>)> = c.all(
        "SELECT device_id, role, status, sign_pk FROM sync_devices ORDER BY admitted_revision, device_id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut devices = Vec::new();
    let left = crate::sync_leave::left_devices(c)?;
    for (device_id, role, status, sign_pk) in rows {
        let name = device::device_name_in(c, &device_id).ok();
        devices.push(DeviceLine {
            left: left.contains(&device_id),
            is_self: device_id == me,
            device_id,
            name,
            role,
            status,
            fingerprint: kapi_sync::control::sha256_hex(&sign_pk),
        });
    }
    let through = |sql: &str| -> Result<u64> {
        Ok(c.one(sql, [me.as_str()], |r| r.get::<_, Option<i64>>(0))?
            .flatten()
            .unwrap_or(0) as u64)
    };
    let sealed_through = through("SELECT MAX(last_seq) FROM sync_packets WHERE author = ?")?;
    let published_through = through(
        "SELECT MAX(last_seq) FROM sync_packets WHERE author = ? AND publication_state = 'published'",
    )?;
    let waits: Vec<(String, i64)> = c.all(
        "SELECT dependency, COUNT(*) FROM sync_pending GROUP BY dependency",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let halted: Vec<(String, String)> = c.all(
        "SELECT author, halted FROM sync_peer_state WHERE halted IS NOT NULL ORDER BY author",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let fork_revision = crate::sync_control::fork(c)?.map(|(revision, _)| revision);
    let mut baseline = Vec::new();
    for id in baseline_pending_sources(c)? {
        if let Some(state) = baseline_state(c, &id)? {
            let source = outbox::source_version(c, &id)?
                .map(|v| v.source)
                .unwrap_or_default();
            baseline.push((source, state.phase));
        }
    }
    Ok(Some(SyncStatus {
        fingerprint,
        owner: crate::sync_control::is_owner(c)?,
        worker_on: worker_enabled(c)?,
        folder: folder(c)?,
        control_revision: revision as u64,
        key_epoch: epoch as u64,
        devices,
        head: queue.head,
        sealed_through,
        published_through,
        queue_records: queue.depth(),
        queue_bytes: queue.depth_bytes(),
        privacy_blocked: queue.privacy_sync_blocked,
        waits: waits.into_iter().map(|(k, n)| (k, n as u64)).collect(),
        halted,
        fork_revision,
        baseline,
        history: crate::sync_history::status(c)?,
        worker: worker_state(c)?,
        device_id: me,
    }))
}
