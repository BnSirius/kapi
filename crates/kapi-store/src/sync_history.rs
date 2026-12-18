//! K14: the cloud-source events a device collected **before** it joined the group, published
//! to the group after the group owner signed a `history_grant` for it (SENKRON-PROTOKOL §4.9).
//!
//! Why this is needed: a joiner does not own the cloud sources (the group owner holds the
//! single owner slot of every provider), and a non-owner never exports a source's events, so
//! what a joiner had collected earlier stayed on that device only. The history job queues
//! exactly those events as ordinary `event.put` records of the source the owner holds. No new
//! record type exists; the importer accepts them from a non-owner only under the grant and
//! applies them insert-only (an existing event is never changed; see `kapi-sync-io`).
//!
//! * **What is sent** (per provider of `EVENT_SOURCES`, except a source this device owns: its
//!   baseline already covers that): events of the local vault the group has not told us about
//!   (no `sync_entity_versions` row from an import), started no later than the grant's
//!   cutoff, written by this device (or by one of its earlier identities, or by an unknown
//!   device), minus what the current store rules/pause filter. Events imported from the group
//!   are never sent back.
//! * **Once**: the job's progress lives in the `sync:history` setting and is never reset while
//!   the device stays in the group. Leaving the group forgets it (a new membership has a new
//!   device id and gets its own grant).
//! * **Bounded**: one step reads at most 256 rows by keyset (`id`), inside one transaction with
//!   the queued records and the cursor; a full outbox rolls the step back and it is retried
//!   after the exporter drained the queue (same back-pressure as the baseline).
use crate::ingest::{matches_rules, Ingest, EVENT_COLUMNS};
use crate::sync_control;
use crate::sync_hooks::{Emitter, BASELINE_CHUNK_ROWS};
use crate::sync_outbox::{self as outbox, OutboxError};
use crate::{device, Conn, Error, Result};
use kapi_model::{Event, EventKind, Utc};
use kapi_sync::control::{Role, Status as DeviceStatus};
use kapi_sync::model::EVENT_SOURCES;
use rusqlite::params;
use serde_json::{json, Map, Value};

/// Progress of the job (`sync:history`).
pub(crate) const KEY: &str = "sync:history";
/// Earlier identities of this vault (a vault that left and joined again takes a new device id).
const PRIOR_KEY: &str = "sync:prior_devices";

fn providers() -> impl Iterator<Item = &'static str> {
    EVENT_SOURCES.iter().map(|(name, _)| *name)
}

fn stored(c: &Conn<'_>) -> Result<Option<Value>> {
    c.setting_json(KEY)
}

/// Earlier device ids of this vault.
fn prior_devices(c: &Conn<'_>) -> Result<Vec<String>> {
    Ok(c.setting_json(PRIOR_KEY)?
        .and_then(|v| {
            v.as_array().map(|a| {
                a.iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default())
}
/// Remember `old` as an earlier identity (called when the vault takes a new device id).
pub(crate) fn remember_prior_device(c: &Conn<'_>, old: &str) -> Result<()> {
    let mut all = prior_devices(c)?;
    if !all.iter().any(|d| d == old) {
        all.push(old.to_owned());
    }
    c.put_setting_json(PRIOR_KEY, &json!(all))
}

/// The grant this device holds in the control chain: its cutoff. `None`: not in a group, not an
/// active desktop of it, or no grant (yet).
fn grant_cutoff(c: &Conn<'_>) -> Result<Option<Utc>> {
    if !outbox::is_enabled(c)? {
        return Ok(None);
    }
    let Some(state) = sync_control::load_state(c)? else {
        return Ok(None);
    };
    let me = device::device_id_in(c)?;
    if state.device_status(&me) != Some(DeviceStatus::Active)
        || state.device_role(&me) != Some(Role::Desktop)
    {
        return Ok(None);
    }
    Ok(state
        .history_grant(&me)
        .and_then(|g| kapi_sync::canonical::parse_timestamp(&g.cutoff).ok()))
}

/// Whether [`start`] would begin the job now (a grant, no job yet, not leaving). The worker
/// asks this every round, so it first reads the cheap setting.
pub fn start_pending(c: &Conn<'_>) -> Result<bool> {
    if stored(c)?.is_some()
        || !outbox::is_enabled(c)?
        || sync_control::is_owner(c)?
        || crate::sync_leave::is_leaving(c)?
    {
        return Ok(false);
    }
    Ok(grant_cutoff(c)?.is_some())
}

/// Candidate rows: the one predicate [`start`] counts and [`step`] reads.
const CANDIDATES: &str = "FROM events e WHERE e.source = ?1 AND e.started_at <= ?2 \
     AND NOT EXISTS (SELECT 1 FROM sync_entity_versions v WHERE v.source_id = ?3 \
                     AND v.entity = 'event' AND v.key = e.dedup_key) \
     AND (e.device_id = ?4 OR e.device_id IN (SELECT value FROM json_each(?5)) \
          OR e.device_id NOT IN (SELECT device_id FROM sync_devices))";

fn priors_json(c: &Conn<'_>) -> Result<String> {
    Ok(json!(prior_devices(c)?).to_string())
}

/// Begin the job (idempotent: a job that exists is left alone). Counts the candidates per
/// provider once, so the status can show `pending`. Returns whether it started.
pub fn start(c: &Conn<'_>, at: Utc) -> Result<bool> {
    if !c.in_transaction() {
        return Err(Error::Outbox(OutboxError::NotInTransaction));
    }
    if stored(c)?.is_some() {
        return Ok(false);
    }
    let Some(cutoff) = grant_cutoff(c)? else {
        return Ok(false);
    };
    let me = device::device_id_in(c)?;
    let priors = priors_json(c)?;
    let cutoff_text = cutoff.timestamp();
    let mut progress = Map::new();
    for provider in providers() {
        let Some(version) = source_of(c, provider)? else {
            continue;
        };
        if version.owner_device_id.as_deref() == Some(me.as_str()) {
            continue;
        }
        let total: i64 = c
            .one(
                &format!("SELECT COUNT(*) {CANDIDATES}"),
                params![provider, cutoff_text, version.source_id, me, priors],
                |r| r.get(0),
            )?
            .unwrap_or(0);
        if total == 0 {
            continue;
        }
        progress.insert(
            provider.to_owned(),
            json!({"cursor": "", "total": total, "scanned": 0, "sent": 0, "skipped": 0,
                   "done": false}),
        );
    }
    let done = progress.is_empty();
    c.put_setting_json(
        KEY,
        &json!({
            "v": 1, "cutoff": cutoff_text, "started_at": at.timestamp(),
            "finished_at": if done { json!(at.timestamp()) } else { Value::Null },
            "done": done, "providers": progress,
        }),
    )?;
    Ok(true)
}

fn source_of(c: &Conn<'_>, provider: &str) -> Result<Option<outbox::SourceVersion>> {
    let id: Option<String> = c.one(
        "SELECT source_id FROM sync_source_versions WHERE source = ? ORDER BY source_id LIMIT 1",
        [provider],
        |r| r.get(0),
    )?;
    id.map(|id| outbox::source_version(c, &id))
        .transpose()
        .map(Option::flatten)
}

/// The job exists and is not finished (the leave waits for it, like for a baseline).
pub fn pending(c: &Conn<'_>) -> Result<bool> {
    Ok(stored(c)?
        .and_then(|v| v.get("done").and_then(Value::as_bool))
        .is_some_and(|done| !done))
}

/// Result of one [`step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// `queued` records were queued; call again.
    Continue { queued: u64 },
    /// The job is finished.
    Done,
    /// Nothing can move now (the source's handoff is in flight); try again next round.
    Blocked,
}

fn num(entry: &Value, key: &str) -> u64 {
    entry.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Queue at most `rows` (clamped to 1..=256) candidate events of the first unfinished provider
/// and advance its cursor in the same transaction (call inside `Database::transaction`).
pub fn step(c: &Conn<'_>, rows: usize, at: Utc) -> Result<StepOutcome> {
    if !c.in_transaction() {
        return Err(Error::Outbox(OutboxError::NotInTransaction));
    }
    let Some(mut job) = stored(c)? else {
        return Ok(StepOutcome::Done);
    };
    if job.get("done").and_then(Value::as_bool).unwrap_or(true) {
        return Ok(StepOutcome::Done);
    }
    let limit = rows.clamp(1, BASELINE_CHUNK_ROWS);
    let Some(sync) = Emitter::open_unfrozen(c, at)? else {
        return Err(Error::Outbox(OutboxError::NotEnabled));
    };
    let cutoff = job
        .get("cutoff")
        .and_then(Value::as_str)
        .ok_or(Error::Invalid)?
        .to_owned();
    let me = device::device_id_in(c)?;
    let priors = priors_json(c)?;
    let rules = Ingest::store_rules(c)?;
    let next = job["providers"].as_object().and_then(|m| {
        providers().find(|p| m.get(*p).is_some_and(|e| e["done"] == Value::Bool(false)))
    });
    let Some(provider) = next else {
        finish(&mut job, at);
        c.put_setting_json(KEY, &job)?;
        return Ok(StepOutcome::Done);
    };
    let entry = job["providers"][provider].clone();
    let version = source_of(c, provider)?;
    let version = match version {
        // A source this device owns now: its baseline/live export covers the events.
        Some(v) if v.owner_device_id.as_deref() == Some(me.as_str()) => None,
        Some(v) if v.owner_device_id.is_none() => return Ok(StepOutcome::Blocked),
        Some(v) => Some(v),
        None => None,
    };
    let (mut scanned, mut sent, mut skipped) = (
        num(&entry, "scanned"),
        num(&entry, "sent"),
        num(&entry, "skipped"),
    );
    let mut cursor = entry["cursor"].as_str().unwrap_or_default().to_owned();
    let mut finished = version.is_none();
    let mut queued = 0;
    if let Some(version) = &version {
        let sql =
            format!("SELECT {EVENT_COLUMNS} {CANDIDATES} AND e.id > ?6 ORDER BY e.id LIMIT ?7");
        let batch: Vec<Result<Event>> = c.all(
            &sql,
            params![
                provider,
                cutoff,
                version.source_id,
                me,
                priors,
                cursor,
                limit as i64
            ],
            crate::ingest::event_from_row,
        )?;
        finished = batch.len() < limit;
        for event in batch {
            let event = event?;
            cursor.clone_from(&event.id);
            scanned += 1;
            let paused =
                event.kind == EventKind::Instant && Ingest::moment_paused_in(c, event.started_at)?;
            if paused || matches_rules(&rules, &Ingest::event_probe_of(&event)) {
                skipped += 1;
                continue;
            }
            match sync.history_event_put(c, version, &event) {
                Ok(()) => {
                    sent += 1;
                    queued += 1;
                }
                // An event that cannot be exported (an old meta key the contract does not
                // know) is skipped, never wedges the job; a full queue does.
                Err(Error::Outbox(OutboxError::Invalid(_))) => skipped += 1,
                Err(error) => return Err(error),
            }
        }
    }
    let entry = &mut job["providers"][provider];
    entry["cursor"] = json!(cursor);
    entry["scanned"] = json!(scanned);
    entry["sent"] = json!(sent);
    entry["skipped"] = json!(skipped);
    if finished {
        entry["done"] = json!(true);
        // The scan reached the end: whatever the count said, nothing is left.
        entry["scanned"] = json!(scanned.max(num(entry, "total")));
    }
    if job["providers"]
        .as_object()
        .is_some_and(|m| m.values().all(|e| e["done"] == Value::Bool(true)))
    {
        finish(&mut job, at);
    }
    c.put_setting_json(KEY, &job)?;
    if job["done"] == Value::Bool(true) {
        return Ok(StepOutcome::Done);
    }
    Ok(StepOutcome::Continue { queued })
}

fn finish(job: &mut Value, at: Utc) {
    job["done"] = json!(true);
    job["finished_at"] = json!(at.timestamp());
}

/// What the status shows. Content-free: counters only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// `running` or `done`.
    pub state: &'static str,
    /// Candidate events counted when the job began.
    pub total: u64,
    /// Candidates not read yet.
    pub pending: u64,
    /// Events queued for the group so far.
    pub sent: u64,
    /// Candidates the store rules/pause filtered or the contract cannot carry.
    pub skipped: u64,
}

/// `None`: this device holds no grant and never ran the job (the group owner, an old group).
pub fn status(c: &Conn<'_>) -> Result<Option<Status>> {
    let Some(job) = stored(c)? else {
        return Ok(None);
    };
    let entries: Vec<&Value> = job["providers"]
        .as_object()
        .map(|m| m.values().collect())
        .unwrap_or_default();
    let total: u64 = entries.iter().map(|e| num(e, "total")).sum();
    let scanned: u64 = entries.iter().map(|e| num(e, "scanned")).sum();
    let done = job["done"] == Value::Bool(true);
    Ok(Some(Status {
        state: if done { "done" } else { "running" },
        total,
        pending: if done {
            0
        } else {
            total.saturating_sub(scanned)
        },
        sent: entries.iter().map(|e| num(e, "sent")).sum(),
        skipped: entries.iter().map(|e| num(e, "skipped")).sum(),
    }))
}
