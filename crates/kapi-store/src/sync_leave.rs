//! K6b: a member leaves its sync group (roadmap P.6; SENKRON-PROTOKOL §4.8).
//!
//! Only the group owner signs the control chain, so a member cannot remove itself. It
//! *announces* the departure instead, and the owner (who sees the announcement) revokes it:
//!
//! 1. **Leaving device** ([`begin`]): in ONE transaction it hands each source it collects to a
//!    named active device (`handoff`: the normal addressed handoff records) or gives it up
//!    (`release`: no successor, the owner takes it over), refuses to start while a handoff is
//!    still in flight, while a baseline (history export) is unfinished or when it is the group
//!    owner, and freezes the export (`sync:leave` setting: from now on new local data stays
//!    local, only the queue drains). State `draining`.
//! 2. **Drain** ([`advance`], run by the worker and the CLI): once every queued record is sealed,
//!    published and acknowledged by all required receivers (or at once with `force`), the device
//!    appends ONE `device.leave` record, the last record of its chain (state `announced`). Nothing
//!    that was queued is dropped: the record is behind all of it.
//! 3. **Finish** ([`advance`]): when the packet carrying the record is published (folder file /
//!    the server's signed receipt) the device forgets the group ([`finish_in`]): all `sync_*`
//!    rows and every sync key are deleted, `sync:left` marks the vault, and the data it holds
//!    (its own and everything the group sent) stays in the vault. Joining a group again later
//!    uses a NEW device id ([`take_new_identity`]), because the chain refuses a revoked id.
//! 4. **Every importer** that applies the record stores it in `sync_left`; packets of that
//!    author past the record are refused (`DEVICE_LEFT`) and the author stops being a receiver
//!    to wait for.
//! 5. **Owner** ([`approve`]): grants the handoffs the leaving device made (the owner is the
//!    notary of `handoff`, see [`pending_handoffs`]), and once the `device.leave` record was
//!    applied it revokes the device, rotates the key epoch and takes over the sources nobody
//!    received with `forced` grants, all in one control revision. The capsules of the new epoch
//!    are returned for the remaining devices exactly like `kapi sync revoke`.
//!
//! The record has an empty body and the leaving identity is the packet signer, so a member can
//! only ever announce its own departure; nobody can make the owner revoke another device with it.
use crate::ownership::{self, ownership_in, SOURCES, TRANSFERABLE};
use crate::sync_control::{self as control, group_keys};
use crate::sync_outbox::{self as outbox, AppendOutcome, NewRecord};
use crate::sync_pairing::{self as pairing, Revocation};
use crate::sync_state;
use crate::{device, Conn, Database, Error, Result};
use kapi_model::Utc;
use kapi_sync::control::{new_change_id, Change, ChangeBody, GrantMode, SourceGrant};
use kapi_sync::packet::{packet_key, Frame};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const LEAVE_KEY: &str = "sync:leave";
const LEFT_KEY: &str = "sync:left";

fn code(text: &str) -> Error {
    Error::Value(text.to_owned())
}

/// What the leaving device wants for the sources it collects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeavePlan {
    /// `source -> device id` of an active member that takes it over.
    pub handoffs: BTreeMap<String, String>,
    /// Sources given up without a successor (the owner takes them over).
    pub released: BTreeSet<String>,
    /// Do not wait for the queue to drain and be acknowledged: announce now. Records already
    /// queued are still sent, but receivers may not have applied them when the owner revokes.
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub handed_off: Vec<(String, String)>,
    pub released: Vec<String>,
}

/// The device's own leave state (`None`: not leaving).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveStatus {
    /// `draining` (waiting for the queue) or `announced` (the record is queued/published).
    pub state: &'static str,
    pub seq: Option<u64>,
    pub force: bool,
    pub handoffs: Vec<(String, String)>,
    pub released: Vec<String>,
    pub queue_records: u64,
    pub baseline_pending: bool,
}

/// How far [`advance`] got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Not leaving.
    Idle,
    /// Waiting for the queue to drain (acknowledged by every required receiver).
    Draining { queue_records: u64 },
    /// The record is queued; waiting until its packet is published.
    Announced { seq: u64 },
    /// The group was forgotten on this device.
    Left,
}

fn stored(c: &Conn<'_>) -> Result<Option<Value>> {
    c.setting_json(LEAVE_KEY)
}

/// This device started to leave: new local data is not exported any more.
pub(crate) fn is_leaving(c: &Conn<'_>) -> Result<bool> {
    Ok(stored(c)?.is_some())
}

/// This vault left a group earlier (and has not joined one since).
pub fn has_left(c: &Conn<'_>) -> Result<bool> {
    Ok(c.setting_json(LEFT_KEY)?.is_some())
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn status(c: &Conn<'_>) -> Result<Option<LeaveStatus>> {
    let Some(v) = stored(c)? else {
        return Ok(None);
    };
    let seq = v.get("seq").and_then(Value::as_u64);
    let handoffs = v
        .get("handoffs")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|d| (k.clone(), d.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(LeaveStatus {
        state: if seq.is_some() {
            "announced"
        } else {
            "draining"
        },
        seq,
        force: v.get("force").and_then(Value::as_bool).unwrap_or(false),
        handoffs,
        released: strings(v.get("released")),
        queue_records: outbox::status(c)?.map_or(0, |s| s.depth()),
        baseline_pending: sync_state::baseline_pending(c)? || crate::sync_history::pending(c)?,
    }))
}

// ---- the leaving device ---------------------------------------------------------------------

/// Start leaving (one transaction); see the module documentation. Errors are fixed codes:
/// `SYNC_OFF`, `LEAVE_ACTIVE`, `LEAVE_OWNER`, `CONTROL_DEVICE_NOT_ACTIVE`, `LEAVE_BASELINE`,
/// `LEAVE_HANDOFF_PENDING`, `LEAVE_SOURCE_PLAN`, `LEAVE_TARGET`. Nothing changes on an error.
pub fn begin(db: &Database, plan: &LeavePlan, at: Utc) -> Result<Started> {
    db.transaction(|c| begin_in(c, plan, at))
}

fn begin_in(c: &Conn<'_>, plan: &LeavePlan, at: Utc) -> Result<Started> {
    control::require_transaction(c)?;
    if !outbox::is_enabled(c)? {
        return Err(code("SYNC_OFF"));
    }
    if is_leaving(c)? {
        return Err(code("LEAVE_ACTIVE"));
    }
    if control::is_owner(c)? {
        return Err(code("LEAVE_OWNER"));
    }
    let state = control::load_state(c)?.ok_or_else(|| code("SYNC_OFF"))?;
    let me = device::device_id_in(c)?;
    if !state.is_active(&me) {
        return Err(code("CONTROL_DEVICE_NOT_ACTIVE"));
    }
    if sync_state::baseline_pending(c)? || crate::sync_history::pending(c)? {
        return Err(code("LEAVE_BASELINE"));
    }
    // Every transferable source this device collects must be planned exactly once; a source
    // whose handoff is still in flight blocks the leave until it finished.
    let (owned, in_flight) = owned_sources(c, &state, &me)?;
    if in_flight {
        return Err(code("LEAVE_HANDOFF_PENDING"));
    }
    let planned: BTreeSet<&String> = plan.handoffs.keys().chain(plan.released.iter()).collect();
    let duplicate = plan.handoffs.keys().any(|s| plan.released.contains(s));
    if duplicate
        || planned.len() != plan.handoffs.len() + plan.released.len()
        || planned.iter().any(|s| !owned.contains(*s))
        || owned.iter().any(|s| !planned.contains(s))
    {
        return Err(code("LEAVE_SOURCE_PLAN"));
    }
    for target in plan.handoffs.values() {
        if *target == me || !state.is_active(target) {
            return Err(code("LEAVE_TARGET"));
        }
    }
    let mut handed_off = Vec::new();
    for (source, target) in &plan.handoffs {
        ownership::release_in(c, source, target, &me, |_, _| Ok(()))?;
        handed_off.push((source.clone(), target.clone()));
    }
    let mut released = Vec::new();
    for source in &plan.released {
        ownership::abandon_in(c, source, &me)?;
        released.push(source.clone());
    }
    let handoffs: serde_json::Map<String, Value> = plan
        .handoffs
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    c.put_setting_json(
        LEAVE_KEY,
        &json!({
            "force": plan.force,
            "handoffs": handoffs,
            "released": plan.released,
            "started_at": at.timestamp(),
        }),
    )?;
    advance_in(c, at)?;
    Ok(Started {
        handed_off,
        released,
    })
}

/// `(transferable sources this device collects, a handoff of it is still in flight)`. "Owned"
/// means the control chain names this device and the local row agrees; "in flight" means it
/// released a source the chain still gives to it (no grant yet, or the grant is not applied).
fn owned_sources(
    c: &Conn<'_>,
    state: &kapi_sync::control::ControlState,
    me: &str,
) -> Result<(BTreeSet<String>, bool)> {
    let mut owned = BTreeSet::new();
    let mut in_flight = false;
    for source in TRANSFERABLE {
        let (owner, _) = ownership_in(c, source)?;
        // The control chain itself, not the `sync_source_versions` projection: a release
        // already moves that projection to the successor before the owner granted anything.
        let chain_is_me = state
            .sources()
            .any(|s| s.source == source && s.owner_device_id == me);
        match owner.as_deref() {
            None if chain_is_me => in_flight = true,
            Some(id) if id == me && chain_is_me => {
                owned.insert(source.to_owned());
            }
            _ => {}
        }
    }
    Ok((owned, in_flight))
}

/// What a device that could leave may choose from (panel/CLI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveOptions {
    /// Why leaving is not possible right now (a fixed `LEAVE_*` code), when it is not.
    pub blocker: Option<&'static str>,
    /// Transferable sources this device collects: each needs a handoff target or a release.
    pub sources: Vec<String>,
    /// Active other members, `(device_id, name, role)`: the possible handoff targets.
    pub targets: Vec<(String, Option<String>, String)>,
}

/// Read-only. `None` while sync is off.
pub fn options(c: &Conn<'_>) -> Result<Option<LeaveOptions>> {
    if !outbox::is_enabled(c)? {
        return Ok(None);
    }
    let Some(state) = control::load_state(c)? else {
        return Ok(None);
    };
    let me = device::device_id_in(c)?;
    let (owned, in_flight) = owned_sources(c, &state, &me)?;
    let blocker = if is_leaving(c)? {
        Some("LEAVE_ACTIVE")
    } else if control::is_owner(c)? {
        Some("LEAVE_OWNER")
    } else if !state.is_active(&me) {
        Some("CONTROL_DEVICE_NOT_ACTIVE")
    } else if sync_state::baseline_pending(c)? || crate::sync_history::pending(c)? {
        Some("LEAVE_BASELINE")
    } else if in_flight {
        Some("LEAVE_HANDOFF_PENDING")
    } else {
        None
    };
    let mut targets = Vec::new();
    for d in state.devices() {
        if d.device_id != me && state.is_active(&d.device_id) {
            targets.push((
                d.device_id.clone(),
                device::device_name_in(c, &d.device_id).ok(),
                d.role.as_str().to_owned(),
            ));
        }
    }
    Ok(Some(LeaveOptions {
        blocker,
        sources: owned.into_iter().collect(),
        targets,
    }))
}

/// Give up waiting while a leave is `draining` (the owner is away, a device never
/// acknowledges): the `device.leave` record is queued now, behind everything already queued.
/// Receivers that have not applied the last records yet may lose them when the owner removes
/// the device. `LEAVE_NOT_ACTIVE` without a leave.
pub fn force_now(db: &Database, at: Utc) -> Result<Progress> {
    db.transaction(|c| {
        let Some(mut v) = stored(c)? else {
            return Err(code("LEAVE_NOT_ACTIVE"));
        };
        v["force"] = json!(true);
        c.put_setting_json(LEAVE_KEY, &v)?;
        advance_in(c, at)
    })
}

/// One step of the leave state machine (cheap, idempotent). `Idle` without a leave.
pub fn advance(db: &Database, at: Utc) -> Result<Progress> {
    if !db.read(is_leaving)? {
        return Ok(Progress::Idle);
    }
    db.transaction(|c| advance_in(c, at))
}

fn advance_in(c: &Conn<'_>, at: Utc) -> Result<Progress> {
    control::require_transaction(c)?;
    let Some(mut v) = stored(c)? else {
        return Ok(Progress::Idle);
    };
    let me = device::device_id_in(c)?;
    if let Some(seq) = v.get("seq").and_then(Value::as_u64) {
        let published = c
            .one(
                "SELECT 1 FROM sync_packets WHERE author = ? AND last_seq >= ? \
                 AND publication_state = 'published' LIMIT 1",
                params![me, seq as i64],
                |_| Ok(()),
            )?
            .is_some();
        if !published {
            return Ok(Progress::Announced { seq });
        }
        finish_in(c, at)?;
        return Ok(Progress::Left);
    }
    let force = v.get("force").and_then(Value::as_bool).unwrap_or(false);
    let queue = outbox::status(c)?.map_or(0, |s| s.depth());
    let unpublished = c
        .one(
            "SELECT 1 FROM sync_packets WHERE author = ? AND publication_state = 'sealed' LIMIT 1",
            [me.as_str()],
            |_| Ok(()),
        )?
        .is_some();
    let drained = queue == 0
        && !unpublished
        && !sync_state::baseline_pending(c)?
        && !crate::sync_history::pending(c)?;
    if !drained && !force {
        return Ok(Progress::Draining {
            queue_records: queue,
        });
    }
    let op_id = outbox::new_op_id()?;
    let seq = match outbox::append(
        c,
        &NewRecord {
            op_id: &op_id,
            record_type: "device.leave",
            version: 1,
            source: None,
            payload: b"{}",
            at,
        },
    )? {
        AppendOutcome::Appended { seq } => seq,
        AppendOutcome::Replayed { seq } => seq,
        _ => return Err(code("SYNC_OFF")),
    };
    v["seq"] = json!(seq);
    c.put_setting_json(LEAVE_KEY, &v)?;
    Ok(Progress::Announced { seq })
}

/// Tables forgotten when the group is left, children before parents. Three of them are guarded
/// by "permanent" triggers; those are dropped for the delete and created again from the SQL
/// kept in `sqlite_master`.
const WIPE: [&str; 28] = [
    "panel_grants",
    "sync_baseline",
    "sync_outbox",
    "sync_packets",
    "sync_relay",
    "sync_peer_state",
    "sync_packet_ledger",
    "sync_operations",
    "sync_entity_versions",
    "sync_event_aliases",
    "sync_tombstones",
    "sync_purge_fences",
    "sync_snapshot_parts",
    "sync_snapshot_stage",
    "sync_snapshot_heads",
    "sync_pending",
    "sync_receipts",
    "sync_handoff_parts",
    "sync_handoffs",
    "sync_pair_owner",
    "sync_pair_join",
    "sync_controls",
    "sync_control_forks",
    "sync_devices",
    "sync_keys",
    "sync_owner",
    "sync_trust_anchor",
    "sync_left",
];

/// Forget the group on this device (see the module documentation).
fn finish_in(c: &Conn<'_>, at: Utc) -> Result<()> {
    control::require_transaction(c)?;
    let me = device::device_id_in(c)?;
    let permanent = ["sync_packet_ledger", "sync_controls", "sync_trust_anchor"];
    let triggers: Vec<(String, String)> = c.all(
        "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' \
         AND tbl_name IN ('sync_packet_ledger', 'sync_controls', 'sync_trust_anchor')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    debug_assert!(!triggers.is_empty() && permanent.len() == 3);
    for (name, _) in &triggers {
        c.execute(&format!("DROP TRIGGER IF EXISTS \"{name}\""), [])?;
    }
    for table in WIPE {
        c.execute(&format!("DELETE FROM {table}"), [])?;
    }
    c.execute("DELETE FROM sync_source_versions", [])?;
    c.execute("DELETE FROM sync_group", [])?;
    for (_, sql) in &triggers {
        c.execute(sql, [])?;
    }
    for key in [
        sync_state::FOLDER_KEY,
        sync_state::WORKER_KEY,
        sync_state::WORKER_STATE_KEY,
        sync_state::PUSH_TARGET_KEY,
        LEAVE_KEY,
        crate::sync_history::KEY,
        crate::panel_grants::LOCAL_KEY,
    ] {
        c.execute("DELETE FROM settings WHERE key = ?", [key])?;
    }
    crate::vds_cache::clear(c)?;
    // A standalone vault again: every source is collected here (credentials were wiped when it
    // was released; whatever the user connects again dedups on the upstream key).
    for source in SOURCES {
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = 0 WHERE source = ?",
            params![me, source],
        )?;
    }
    c.put_setting_json(LEFT_KEY, &json!({"at": at.timestamp(), "device_id": me}))?;
    Ok(())
}

/// Joining a group again after leaving: the chain refuses a revoked device id, so the vault takes
/// a new device id (and fresh sync keys, which `finish_in` deleted). The old id keeps owning the
/// events and usage it wrote; their display name is carried over. Returns whether it rotated.
pub(crate) fn take_new_identity(c: &Conn<'_>) -> Result<bool> {
    control::require_transaction(c)?;
    if !has_left(c)? {
        return Ok(false);
    }
    let old = device::device_id_in(c)?;
    let name = device::device_name_in(c, &old)?;
    let fresh = kapi_crypto::ids::new_device_id()?;
    // K14: events written under the old id are still this vault's own (pre-join history).
    crate::sync_history::remember_prior_device(c, &old)?;
    c.put_setting_json("device_id", &json!(fresh))?;
    c.execute(
        "INSERT OR IGNORE INTO devices (id, name) VALUES (?, ?)",
        params![fresh, name],
    )?;
    for source in SOURCES {
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = 0 WHERE source = ? AND owner = ?",
            params![fresh, source, old],
        )?;
    }
    c.execute("DELETE FROM settings WHERE key = ?", [LEFT_KEY])?;
    Ok(true)
}

// ---- every importer -------------------------------------------------------------------------

/// Record that `device_id` announced its departure with the record at `seq` (importer apply).
pub(crate) fn note_left(c: &Conn<'_>, device_id: &str, seq: u64, at: Utc) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO sync_left (device_id, seq, noted_at) VALUES (?, ?, ?)",
        params![device_id, seq as i64, at.timestamp()],
    )?;
    Ok(())
}

/// The `seq` of the `device.leave` record of `device_id`, when it announced one.
pub fn left_seq(c: &Conn<'_>, device_id: &str) -> Result<Option<u64>> {
    Ok(c.one(
        "SELECT seq FROM sync_left WHERE device_id = ?",
        [device_id],
        |r| r.get::<_, i64>(0),
    )?
    .map(|s| s as u64))
}

/// Devices that announced their departure (not receivers to wait for any more).
pub fn left_devices(c: &Conn<'_>) -> Result<Vec<String>> {
    c.all(
        "SELECT device_id FROM sync_left ORDER BY device_id",
        [],
        |r| r.get(0),
    )
}

// ---- the owner ------------------------------------------------------------------------------

/// A handoff of `device_id` that waits for the owner's grant (its packet is parked with
/// `dependency = 'handoff'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHandoff {
    pub source_id: String,
    pub source: String,
    pub handoff_id: String,
    pub final_seq: u64,
    pub from_generation: u64,
    pub to_device_id: String,
    /// The chain would accept the grant now (sender owns the source at that generation, the
    /// target is another active device).
    pub grantable: bool,
}

/// Handoffs `device_id` made that wait for the owner's grant. The parked packets are read
/// here (signature + AEAD verified like the importer does) because that is the only place the
/// owner can learn of them: the sender's whole stream is held up behind them.
fn pending_handoffs(c: &Conn<'_>, device_id: &str) -> Result<Vec<PendingHandoff>> {
    let Some(state) = control::load_state(c)? else {
        return Ok(Vec::new());
    };
    let Some(pk) = state.device_sign_pk(device_id).copied() else {
        return Ok(Vec::new());
    };
    let packets: Vec<Vec<u8>> = c.all(
        "SELECT packet FROM sync_pending WHERE author = ? AND dependency = 'handoff' \
         AND length(packet) > 0 ORDER BY first_seq",
        [device_id],
        |r| r.get(0),
    )?;
    let keys = group_keys(c)?;
    let mut out = Vec::new();
    for bytes in packets {
        let Ok(frame) = Frame::parse(&bytes) else {
            continue;
        };
        let Some(group_key) = keys.get(&frame.header().key_epoch) else {
            continue;
        };
        let Ok(key) = packet_key(group_key) else {
            continue;
        };
        let Ok(verified) = frame.verify(&pk) else {
            continue;
        };
        let Ok(opened) = verified.open(&key) else {
            continue;
        };
        for record in &opened.records {
            let kapi_sync::model::Body::SourceHandoff(h) = &record.body else {
                continue;
            };
            let Some(entry) = state.source(&h.source_id) else {
                continue;
            };
            if h.from_device_id != device_id {
                continue;
            }
            let grantable = entry.owner_device_id == device_id
                && entry.owner_generation == h.from_generation
                && h.to_generation == h.from_generation + 1
                && h.to_device_id != device_id
                && state.is_active(&h.to_device_id)
                && TRANSFERABLE.contains(&entry.source.as_str());
            out.push(PendingHandoff {
                source_id: h.source_id.clone(),
                source: entry.source.clone(),
                handoff_id: h.handoff_id.clone(),
                final_seq: h.final_seq,
                from_generation: h.from_generation,
                to_device_id: h.to_device_id.clone(),
                grantable,
            });
        }
    }
    Ok(out)
}

/// What the owner sees about one member that wants to leave (or hands sources away).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveRequest {
    pub device_id: String,
    pub name: Option<String>,
    /// The `device.leave` record was applied here (its seq); `None` while it is still behind a
    /// pending handoff.
    pub left_seq: Option<u64>,
    pub pending_handoffs: Vec<PendingHandoff>,
    /// Transferable sources the chain still gives to this device (they will be taken over by
    /// the owner when the device is revoked).
    pub sources: Vec<String>,
}

/// Owner: the active members that announced a departure or wait for a handoff grant. Empty on
/// any other device.
pub fn requests(c: &Conn<'_>) -> Result<Vec<LeaveRequest>> {
    if !control::is_owner(c)? {
        return Ok(Vec::new());
    }
    let Some(state) = control::load_state(c)? else {
        return Ok(Vec::new());
    };
    let me = device::device_id_in(c)?;
    let mut out = Vec::new();
    for d in state.devices() {
        if d.device_id == me || !state.is_active(&d.device_id) {
            continue;
        }
        let left_seq = left_seq(c, &d.device_id)?;
        let pending = pending_handoffs(c, &d.device_id)?;
        if left_seq.is_none() && pending.is_empty() {
            continue;
        }
        let sources = state
            .sources()
            .filter(|s| {
                s.owner_device_id == d.device_id && TRANSFERABLE.contains(&s.source.as_str())
            })
            .map(|s| s.source.clone())
            .collect();
        out.push(LeaveRequest {
            name: device::device_name_in(c, &d.device_id).ok(),
            device_id: d.device_id.clone(),
            left_seq,
            pending_handoffs: pending,
            sources,
        });
    }
    Ok(out)
}

/// What [`approve`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// `(source, to_device_id)` handoffs granted now.
    pub granted: Vec<(String, String)>,
    /// Sources taken over by the owner (`forced`) when the device was revoked.
    pub taken_over: Vec<String>,
    /// Present once the device was revoked: the revision, and a capsule of the new epoch for
    /// every remaining active device.
    pub revoked: Option<(Revocation, Vec<(String, String)>)>,
}

/// Owner: act on a member's departure (see the module documentation). Safe to run repeatedly:
/// the first run grants the handoffs, the run after the `device.leave` record arrived revokes.
/// Errors: `PAIR_NOT_OWNER`, `CONTROL_DEVICE_NOT_ACTIVE`, `LEAVE_NOT_REQUESTED`.
pub fn approve(db: &Database, device_id: &str, at: Utc) -> Result<Approval> {
    db.transaction(|c| approve_in(c, device_id, at))
}

fn approve_in(c: &Conn<'_>, device_id: &str, at: Utc) -> Result<Approval> {
    control::require_transaction(c)?;
    if !control::is_owner(c)? {
        return Err(code("PAIR_NOT_OWNER"));
    }
    let state = control::load_state(c)?.ok_or_else(|| code("SYNC_OFF"))?;
    let me = device::device_id_in(c)?;
    if device_id == me || !state.is_active(device_id) {
        return Err(code("CONTROL_DEVICE_NOT_ACTIVE"));
    }
    let left = left_seq(c, device_id)?;
    let pending: Vec<PendingHandoff> = pending_handoffs(c, device_id)?
        .into_iter()
        .filter(|h| h.grantable)
        .collect();
    if left.is_none() && pending.is_empty() {
        return Err(code("LEAVE_NOT_REQUESTED"));
    }
    let mut approval = Approval {
        granted: Vec::new(),
        taken_over: Vec::new(),
        revoked: None,
    };
    if !pending.is_empty() {
        let changes: Vec<Change> = pending
            .iter()
            .map(|h| -> Result<Change> {
                Ok(Change {
                    id: new_change_id().map_err(|_| Error::Invalid)?,
                    body: ChangeBody::SourceGrant(SourceGrant {
                        source_id: h.source_id.clone(),
                        source: h.source.clone(),
                        from_device_id: Some(device_id.to_owned()),
                        to_device_id: h.to_device_id.clone(),
                        from_generation: h.from_generation,
                        to_generation: h.from_generation + 1,
                        final_seq: Some(h.final_seq),
                        handoff_id: Some(h.handoff_id.clone()),
                        mode: GrantMode::Handoff,
                    }),
                })
            })
            .collect::<Result<_>>()?;
        control::owner_commit(c, changes, at)?;
        approval.granted = pending
            .iter()
            .map(|h| (h.source.clone(), h.to_device_id.clone()))
            .collect();
    }
    let Some(left_seq) = left else {
        return Ok(approval);
    };
    // The `device.leave` record was applied here, so everything the device sent is applied
    // too: revoke it, rotate, and take over what nobody received. The state is reloaded: the
    // grants above changed it.
    let state = control::load_state(c)?.ok_or_else(|| code("SYNC_OFF"))?;
    let mut forced = Vec::new();
    for entry in state.sources().filter(|s| s.owner_device_id == device_id) {
        if !TRANSFERABLE.contains(&entry.source.as_str()) {
            continue;
        }
        forced.push(Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::SourceGrant(SourceGrant {
                source_id: entry.source_id.clone(),
                source: entry.source.clone(),
                from_device_id: Some(device_id.to_owned()),
                to_device_id: me.clone(),
                from_generation: entry.owner_generation,
                to_generation: entry.owner_generation + 1,
                final_seq: Some(left_seq),
                handoff_id: None,
                mode: GrantMode::Forced,
            }),
        });
        approval.taken_over.push(entry.source.clone());
    }
    let revocation = pairing::revoke_device_with(c, device_id, forced, at)?;
    // The forced grants have no handoff record, so the usual cursor install does not run: this
    // device (the new collector) aligns its own source rows with the chain right here. The
    // source stays disabled and without credentials until the user connects it again.
    for entry in state
        .sources()
        .filter(|s| approval.taken_over.contains(&s.source) && s.owner_device_id == device_id)
    {
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = ? WHERE source = ?",
            params![me, entry.owner_generation as i64, entry.source],
        )?;
    }
    let mut capsules = Vec::new();
    for id in sync_state::active_other_devices(c)? {
        capsules.push((
            id.clone(),
            pairing::owner_epoch_capsule(c, &id, revocation.new_epoch, at)?,
        ));
    }
    approval.revoked = Some((revocation, capsules));
    // The owner's own source rows follow the chain (the new collector is this device).
    sync_state::reconcile_source_owners(c)?;
    Ok(approval)
}

// ---- the owner, automatically ---------------------------------------------------------------

/// Setting that keeps what the owner did on its own (last [`AUTO_KEEP`] events + the last error).
const AUTO_KEY: &str = "sync:leave-auto";
const AUTO_KEEP: usize = 20;

/// One departure the owner completed (partly) without being asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAction {
    pub device_id: String,
    pub name: Option<String>,
    pub granted: Vec<(String, String)>,
    pub taken_over: Vec<String>,
    /// `(control revision, new key epoch)` once the device was revoked.
    pub revoked: Option<(u64, u64)>,
}

/// What one [`auto_approve`] round did. `failed` holds `(device id, fixed error code)`; the next
/// round tries again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoReport {
    pub actions: Vec<AutoAction>,
    pub failed: Vec<(String, String)>,
}

/// The stored automatic-approval log: `{"events": [...], "error": null | {...}}`.
pub fn auto_log(c: &Conn<'_>) -> Result<Option<Value>> {
    c.setting_json(AUTO_KEY)
}

/// The automatic event of `device_id` that revoked it (`None` when it was not revoked by it).
pub fn auto_revoked(c: &Conn<'_>, device_id: &str) -> Result<Option<Value>> {
    Ok(auto_log(c)?
        .and_then(|v| v.get("events").and_then(Value::as_array).cloned())
        .and_then(|events| {
            events.into_iter().rev().find(|e| {
                e.get("device_id").and_then(Value::as_str) == Some(device_id)
                    && e.get("revoked").is_some_and(|r| !r.is_null())
            })
        }))
}

fn record_auto_in(c: &Conn<'_>, action: &AutoAction, at: Utc) -> Result<()> {
    let mut log = auto_log(c)?.unwrap_or_else(|| json!({"events": [], "error": null}));
    let mut events: Vec<Value> = log
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    events.push(json!({
        "device_id": action.device_id, "name": action.name, "at": at.timestamp(),
        "granted": action.granted.iter()
            .map(|(source, to)| json!({"source": source, "to_device_id": to}))
            .collect::<Vec<_>>(),
        "taken_over": action.taken_over,
        "revoked": action.revoked.map(|(revision, epoch)| json!({"revision": revision, "epoch": epoch})),
    }));
    let excess = events.len().saturating_sub(AUTO_KEEP);
    events.drain(..excess);
    log["events"] = Value::Array(events);
    log["error"] = Value::Null;
    c.put_setting_json(AUTO_KEY, &log)
}

fn record_auto_error(db: &Database, failed: &[(String, String)], at: Utc) {
    let _ = db.transaction(|c| {
        let mut log = auto_log(c)?.unwrap_or_else(|| json!({"events": [], "error": null}));
        let error = match failed.first() {
            Some((device_id, code)) => {
                json!({"device_id": device_id, "code": code, "at": at.timestamp()})
            }
            None => Value::Null,
        };
        if log["error"].get("code") == error.get("code")
            && log["error"].get("device_id") == error.get("device_id")
        {
            return Ok(());
        }
        log["error"] = error;
        c.put_setting_json(AUTO_KEY, &log)
    });
}

/// Owner, run by the sync worker on every tick: completes the departures [`requests`] lists, with
/// the very same [`approve_in`] the manual `leave-approve` uses (grants the handoffs; revokes
/// only once the `device.leave` record was applied, so nothing the member sent is lost). Each
/// device is one transaction together with its log entry: a failure (a capsule that could not be
/// sealed...) changes nothing, shows up in `failed` and in the log, and is retried next round.
/// A device that was approved meanwhile (manual command racing the worker) is skipped silently.
/// Does nothing on a device that is not the owner.
pub fn auto_approve(db: &Database, at: Utc) -> Result<AutoReport> {
    let ids: Vec<String> = db.read(|c| {
        Ok(requests(c)?
            .into_iter()
            .map(|r| r.device_id)
            .collect::<Vec<_>>())
    })?;
    let mut report = AutoReport::default();
    for id in ids {
        let done = db.transaction(|c| {
            let name = device::device_name_in(c, &id).ok();
            let approval = approve_in(c, &id, at)?;
            let action = AutoAction {
                device_id: id.clone(),
                name,
                granted: approval.granted,
                taken_over: approval.taken_over,
                revoked: approval.revoked.map(|(r, _)| (r.revision, r.new_epoch)),
            };
            record_auto_in(c, &action, at)?;
            Ok(action)
        });
        match done {
            Ok(action) => report.actions.push(action),
            Err(Error::Value(code))
                if matches!(
                    code.as_str(),
                    "LEAVE_NOT_REQUESTED" | "CONTROL_DEVICE_NOT_ACTIVE" | "PAIR_NOT_OWNER"
                ) => {}
            Err(Error::Value(code)) => report.failed.push((id, code)),
            Err(Error::Locked) => return Err(Error::Locked),
            Err(_) => report.failed.push((id, "LEAVE_AUTO_FAILED".to_owned())),
        }
    }
    if !report.failed.is_empty() || db.read(auto_log)?.is_some_and(|l| !l["error"].is_null()) {
        record_auto_error(db, &report.failed, at);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KdfParams, Vault};

    #[test]
    fn finish_in_clears_vds_cache() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(
            dir.path().join("data"),
            "synthetic-password-1",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
        db.transaction(|c| {
            sync_state::set_push_target(
                c,
                &sync_state::PushTarget {
                    url: "https://kapi.example.test".into(),
                    server_device_id: "00000000-0000-4000-8000-0000000000aa".into(),
                },
            )?;
            crate::vds_cache::put(c, "/v1/timeline", "2026-11-18T09:00:00Z", b"{}", 1)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(db.read(crate::vds_cache::count).unwrap(), 1);

        db.transaction(|c| finish_in(c, Utc::now())).unwrap();
        assert_eq!(db.read(crate::vds_cache::count).unwrap(), 0);
        assert_eq!(db.read(sync_state::push_target).unwrap(), None);
        assert!(db.read(has_left).unwrap());
    }
}
