//! Store-side primitives for the sync importer (roadmap 5.6, SENKRON-PROTOKOL §4, §6).
//!
//! Thin, in-transaction wrappers over the receiver's own privacy rules and the event
//! dedup behaviour of `submit_events`, so the importer applies **exactly** the same
//! rules as a local write without duplicating them. Nothing here emits to the outbox:
//! the importer runs under [`crate::Origin::Remote`].
use crate::ingest::{event_from_row, matches_rules, Ingest, EVENT_COLUMNS};
use crate::{Conn, Error, Result};
use kapi_model::{normalize, Event, EventKind, ProductivityTask, Utc};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const HOUR_MICROS: i64 = 3_600_000_000;

/// The receiver's never-store rules (`store_rules`).
pub(crate) fn store_rules(c: &Conn<'_>) -> Result<Vec<(String, String)>> {
    Ingest::store_rules(c)
}

/// A privacy pause is active at `now`.
pub(crate) fn paused(c: &Conn<'_>, now: Utc) -> Result<bool> {
    Ingest::paused_in(c, now)
}

/// A local privacy action (pause, source data deletion, new never-store rule) makes every
/// staged, not yet committed SP generation `policy_discarded` and drops the staged parts,
/// so no plain task title outlives the action in staging (§4.3). Runs in the caller's
/// transaction.
pub(crate) fn discard_sp_staging(c: &Conn<'_>) -> Result<()> {
    c.execute(
        "UPDATE sync_snapshot_stage SET status = 'policy_discarded' WHERE status = 'staging'",
        [],
    )?;
    c.execute(
        "DELETE FROM sync_snapshot_parts WHERE snapshot_id IN \
         (SELECT snapshot_id FROM sync_snapshot_stage WHERE status = 'policy_discarded')",
        [],
    )?;
    Ok(())
}

/// The UTC hour starting at `hour` intersects a pause interval (conservative: the whole
/// hour is excluded, as in `upsert_usage`).
pub(crate) fn usage_hour_paused(c: &Conn<'_>, hour: Utc) -> Result<bool> {
    Ingest::usage_hour_paused_in(c, hour)
}

/// `[start, end)` intersects a pause interval.
pub(crate) fn interval_paused(c: &Conn<'_>, start: Utc, end: Utc) -> Result<bool> {
    Ok(c.one(
        "SELECT 1 FROM pause_intervals WHERE started_at < ? \
         AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
        [end.timestamp(), start.timestamp()],
        |_| Ok(()),
    )?
    .is_some())
}

/// Receiver policy for one event: more than 24 h in the future, an instant inside a
/// historical pause, or a never-store rule (artist/title/show/game paths).
pub(crate) fn event_blocked(
    c: &Conn<'_>,
    rules: &[(String, String)],
    event: &Event,
    now: Utc,
) -> Result<bool> {
    let future = event.started_at.micros_since(now) > 24 * HOUR_MICROS;
    Ok(future
        || (event.kind == EventKind::Instant && Ingest::moment_paused_in(c, event.started_at)?)
        || matches_rules(rules, &Ingest::event_probe_of(event)))
}

/// A never-store rule matches a general snapshot payload.
pub(crate) fn snapshot_blocked(rules: &[(String, String)], payload: &Value) -> bool {
    matches_rules(rules, &Ingest::snapshot_probe_of(payload))
}

/// A usage name matches a never-store rule (`kind` is `app` or `domain`).
pub(crate) fn usage_name_blocked(rules: &[(String, String)], kind: &str, name: &str) -> bool {
    let field = if kind == "domain" { "domain" } else { "app" };
    matches_rules(rules, &[(field, vec![name.to_owned()])])
}

/// Task ids excluded by the rules, including every descendant of a blocked parent.
pub(crate) fn blocked_tasks(
    rules: &[(String, String)],
    tasks: &[ProductivityTask],
) -> Result<HashSet<String>> {
    let by_id: HashMap<&str, &ProductivityTask> =
        tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
    Ok(Ingest::blocked_tasks(rules, tasks, &by_id)?
        .into_iter()
        .map(str::to_owned)
        .collect())
}

fn content_key(event: &Event) -> String {
    let text = [
        normalize(event.event_type.as_str()),
        normalize(&event.title),
        normalize(event.subtitle.as_deref().unwrap_or("")),
    ]
    .join("\0");
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Result of [`upsert_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EventWrite {
    /// New row; the event id is the canonical id.
    Inserted,
    /// Same dedup key, duration/meta changed. Carries the canonical (stored) id.
    Updated { canonical_id: String },
    /// Same dedup key, nothing to change. Carries the canonical id.
    Unchanged { canonical_id: String },
    /// Immutable field (source, kind, type, title, subtitle, start; first device except for cloud
    /// sources, see K6) differs
    /// from the stored row, or the id belongs to another dedup key: `EVENT_CONFLICT`.
    Conflict,
}

/// `submit_events` dedup semantics without any privacy filtering: kind, type, title,
/// subtitle, start and the first device never change; the duration only grows; the meta
/// is replaced whole. `updated_at`/`created_at` are the receiver's `now`.
pub(crate) fn upsert_event(c: &Conn<'_>, event: &Event, now: Utc) -> Result<EventWrite> {
    let key = content_key(event);
    let metadata = kapi_model::json_text(&Value::Object(event.meta.clone()))?;
    let at = now.timestamp();
    let existing = c.one(
        &format!("SELECT {EVENT_COLUMNS}, content_key FROM events WHERE dedup_key = ?"),
        [&event.dedup_key],
        |r| {
            Ok((
                event_from_row(r)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(11)?,
            ))
        },
    )?;
    let Some((stored, stored_source, stored_key)) = existing else {
        // The id must be free: an id owned by another dedup key is a conflict, never an
        // overwrite.
        if c.one("SELECT 1 FROM events WHERE id = ?", [&event.id], |_| Ok(()))?
            .is_some()
        {
            return Ok(EventWrite::Conflict);
        }
        let ended = event.ended_at()?.map(Utc::timestamp);
        c.execute(
            "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
             title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
             updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                event.id,
                event.kind.as_str(),
                event.event_type.as_str(),
                event.source.as_str(),
                event.device_id,
                event.dedup_key,
                key,
                event.title,
                event.subtitle,
                event.started_at.timestamp(),
                event.duration_s,
                ended,
                metadata,
                at,
                at
            ],
        )?;
        return Ok(EventWrite::Inserted);
    };
    let stored = stored?;
    if stored_source != event.source.as_str()
        || stored_key != key
        || stored.kind != event.kind
        || stored.started_at != event.started_at
        // K6/6.7: a cloud account collected on two devices (a joiner's pre-join history, the
        // desktop's and then the server's collection) yields the same upstream record under
        // different `device_id`s. The first writer's id stays; nothing is duplicated (the
        // dedup key is unique). Per-device sources (ActivityWatch, ...) keep the strict rule.
        || (stored.device_id != event.device_id
            && !crate::sync_migration::CLOUD.contains(&event.source.as_str()))
    {
        return Ok(EventWrite::Conflict);
    }
    let canonical_id = stored.id.clone();
    let duration = match (stored.duration_s, event.duration_s) {
        (Some(old), Some(new)) => Some(old.max(new)),
        (old, _) => old,
    };
    let stored_meta = kapi_model::json_text(&Value::Object(stored.meta.clone()))?;
    if duration == stored.duration_s && metadata == stored_meta {
        return Ok(EventWrite::Unchanged { canonical_id });
    }
    let ended = match duration {
        Some(seconds) => Some(
            stored
                .started_at
                .checked_add_seconds(seconds)
                .ok_or(Error::Invalid)?
                .timestamp(),
        ),
        None => None,
    };
    c.execute(
        "UPDATE events SET duration_s = ?, ended_at = ?, meta_json = ?, updated_at = ? \
         WHERE id = ?",
        params![duration, ended, metadata, at, stored.id],
    )?;
    Ok(EventWrite::Updated { canonical_id })
}
