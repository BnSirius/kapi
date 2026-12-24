//! Remote purge fence application (§4.5).
use super::fence::{
    event_interval, fence_timed, fence_unknown_time, snapshot_interval, Fence, HOUR,
};
use super::snapshots::{clear_parts, set_stage, snapshot_key};
use super::{
    i, put_tombstone, require_remote_tx, schema, ApplyError, ApplyResult, OpResult, AW, SP,
};
use crate::Conn;
use kapi_model::{ProductivityDay, Utc};
use kapi_sync::canonical::cj;
use kapi_sync::model::Purge;
use rusqlite::params;
use serde_json::Value;

/// Apply a purge (from a data record, or from a control purge arriving before the data:
/// then `origin` is `None`) inside an `Origin::Remote` transaction. Idempotent by `purge_id`.
#[allow(clippy::too_many_arguments)]
pub fn purge(
    c: &Conn<'_>,
    now: Utc,
    source_id: &str,
    provider: &str,
    owner_device: Option<&str>,
    p: &Purge,
    content_hash: &str,
    origin: Option<(&str, u64)>,
) -> ApplyResult<OpResult> {
    require_remote_tx(c)?;
    let known = c.one(
        "SELECT content_hash FROM sync_purge_fences WHERE purge_id = ?",
        [&p.purge_id],
        |r| r.get::<_, String>(0),
    )?;
    if let Some(previous) = known {
        return if previous == content_hash {
            Ok(OpResult::Applied)
        } else {
            Err(ApplyError::PurgeConflict)
        };
    }
    let micros = |text: &Option<String>| -> ApplyResult<Option<i64>> {
        text.as_deref()
            .map(|t| Utc::parse(t).map(Utc::micros).map_err(|_| schema()))
            .transpose()
    };
    let (from, to) = (micros(&p.scope.from)?, micros(&p.scope.to)?);
    // An ActivityWatch source holds one device's slices (every device has its own
    // source_id): a whole-source purge reaches only the owner device, never the slices
    // other devices imported under their own sources.
    let scope_device: Option<String> = match (&p.scope.device_id, provider == AW) {
        (Some(d), _) => Some(d.clone()),
        (None, true) => Some(owner_device.ok_or(ApplyError::Unauthorized)?.to_owned()),
        (None, false) => None,
    };
    let cutoff = String::from_utf8(cj(&Value::Array(
        p.cutoff
            .iter()
            .map(|e| serde_json::json!({"device_id": e.device_id, "last_seq": e.last_seq}))
            .collect(),
    ))?)
    .map_err(|_| schema())?;
    let authorization = String::from_utf8(cj(&serde_json::json!({
        "control_revision": p.authorization.control_revision,
        "change_id": p.authorization.change_id
    }))?)
    .map_err(|_| schema())?;
    c.execute(
        "INSERT INTO sync_purge_fences (purge_id, source_id, device_id, from_at, to_at, from_us, \
         to_us, new_data_epoch, cutoff, authorization, content_hash, author, seq, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            p.purge_id,
            source_id,
            scope_device,
            p.scope.from,
            p.scope.to,
            from,
            to,
            i(p.new_data_epoch),
            cutoff,
            authorization,
            content_hash,
            origin.map(|o| o.0),
            origin.map(|o| i(o.1)),
            now.timestamp()
        ],
    )?;
    let fence = Fence {
        device: scope_device,
        from,
        to,
        epoch: p.new_data_epoch,
    };
    let full = fence.device.is_none() && fence.from.is_none();
    let tomb = |entity: &str, key: &str| -> ApplyResult<()> {
        put_tombstone(
            c,
            now,
            origin.map(|(a, s)| (a, s, 0)),
            source_id,
            entity,
            key,
            Some(&authorization),
        )
    };

    // Events.
    let events = c.all(
        "SELECT id, dedup_key, started_at, ended_at, meta_json, device_id, type \
         FROM events WHERE source = ?",
        [provider],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        },
    )?;
    for (id, dedup, started, ended, meta, device, etype) in events {
        if fence.device.as_deref().is_some_and(|d| d != device) {
            continue;
        }
        let hit = if full && fence.to.is_none() {
            true
        } else {
            let meta = if provider == "hardcover" && etype == "read" {
                serde_json::from_str(&meta).map_err(|_| schema())?
            } else {
                Value::Null
            };
            let start = Utc::parse(&started).map_err(|_| schema())?;
            let end = ended
                .as_deref()
                .map(Utc::parse)
                .transpose()
                .map_err(|_| schema())?;
            match event_interval(provider, &etype, meta.as_object(), start, end) {
                Some((s, e)) => fence_timed(std::slice::from_ref(&fence), Some(&device), s, e),
                // Unknown finish time: protective drop.
                None => true,
            }
        };
        if hit {
            c.execute_cached("DELETE FROM events WHERE id = ?", [&id])?;
            c.execute_cached(
                "DELETE FROM sync_event_aliases WHERE source_id = ? AND dedup_key = ?",
                [source_id, &dedup],
            )?;
            tomb("event", &dedup)?;
        }
    }

    // Usage (activitywatch).
    if provider == AW {
        let slices: Vec<(String, String)> = c.all(
            "SELECT DISTINCT hour, device_id FROM usage_hours",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (hour, device) in slices {
            if fence.device.as_deref().is_some_and(|d| d != device) {
                continue;
            }
            let start = Utc::parse(&hour).map_err(|_| schema())?.micros();
            if fence_timed(
                std::slice::from_ref(&fence),
                Some(&device),
                start,
                start + HOUR,
            ) {
                c.execute_cached(
                    "DELETE FROM usage_hours WHERE hour = ? AND device_id = ?",
                    [&hour, &device],
                )?;
            }
        }
    }

    // Snapshot rows.
    let rows = c.all(
        "SELECT kind, item_key, payload_json, device_id FROM source_snapshots WHERE source = ?",
        [provider],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )?;
    for (kind, key, payload, device) in rows {
        if fence.device.as_deref().is_some_and(|d| d != device) {
            continue;
        }
        let payload: Value = serde_json::from_str(&payload).map_err(|_| schema())?;
        let (hit, tomb_entity) = if provider == SP && kind == "workday" {
            let day = ProductivityDay::from_value(&payload).map_err(|_| schema())?;
            let (s, e) = day.bounds().map_err(|_| schema())?;
            (
                fence_timed(
                    std::slice::from_ref(&fence),
                    Some(&device),
                    s.micros(),
                    e.micros(),
                ),
                None,
            )
        } else if let Some(interval) = snapshot_interval(&kind, &payload) {
            let hit = match interval {
                Some((s, e)) => fence_timed(std::slice::from_ref(&fence), Some(&device), s, e),
                None => fence_unknown_time(std::slice::from_ref(&fence), Some(&device)),
            };
            (hit, None)
        } else if provider == SP {
            (full, Some(("sp_task", key.clone())))
        } else {
            (full, Some(("snapshot", snapshot_key(&kind, &key))))
        };
        if hit {
            c.execute_cached(
                "DELETE FROM source_snapshots WHERE source = ? AND kind = ? AND item_key = ?",
                [provider, &kind, &key],
            )?;
            if let Some((entity, tomb_key)) = tomb_entity {
                tomb(entity, &tomb_key)?;
            }
        }
    }

    // Staging of a full-source purge goes too.
    if full {
        let ids: Vec<String> = c.all(
            "SELECT snapshot_id FROM sync_snapshot_stage WHERE source_id = ? AND status = 'staging'",
            [source_id],
            |r| r.get(0),
        )?;
        for id in ids {
            set_stage(c, &id, "superseded")?;
            clear_parts(c, &id)?;
        }
    }
    Ok(OpResult::Applied)
}
