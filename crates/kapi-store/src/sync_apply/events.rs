//! Remote event, usage slice, and tombstone application.
use super::fence::{event_interval, fence_timed, fence_unknown_time, load_fences, HOUR};
use super::snapshots::snapshot_key;
use super::{
    put_tombstone, put_version, schema, stale, tombstoned, ApplyCtx, ApplyError, ApplyResult,
    OpResult, Sc, SP,
};
use crate::ingest::{EventWrite, Ingest};
use crate::Conn;
use kapi_model::{normalize, UsageKind, Utc};
use kapi_sync::canonical::cj;
use kapi_sync::model::{EventPut, Target, Tombstone, UsageReplace};
use rusqlite::params;

pub(super) fn event_put(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    put: &EventPut,
) -> ApplyResult<OpResult> {
    let event = &put.event;
    let dedup = event.dedup_key.as_str();
    if tombstoned(c, sc.id, "event", dedup)? {
        return Ok(OpResult::Filtered);
    }
    let fences = load_fences(c, sc.id)?;
    let ended = event.ended_at().map_err(|_| schema())?;
    let blocked = match event_interval(
        event.source.as_str(),
        event.event_type.as_str(),
        Some(&event.meta),
        event.started_at,
        ended,
    ) {
        Some((start, end)) => fence_timed(&fences, Some(&event.device_id), start, end),
        None => fence_unknown_time(&fences, Some(&event.device_id)),
    };
    if blocked {
        return Ok(OpResult::Filtered);
    }
    // K14 (§4.9): the author is not the source owner (the importer let it through only as an
    // admitted device's pre-join history). Such a record may add an event the vault does not
    // hold; it never changes, replaces or versions anything the source owner wrote.
    let history = !ctx
        .trust
        .generation_owner(sc.id, sc.gen)
        .is_some_and(|o| o.device_id == ctx.author && o.last_seq.is_none_or(|last| sc.seq <= last));
    if !history && stale(c, sc, "event", dedup)? {
        return Ok(OpResult::Applied);
    }
    if ctx.paused || Ingest::event_blocked(c, &ctx.rules, event, ctx.now)? {
        return Ok(OpResult::Filtered);
    }
    if history
        && c.one("SELECT 1 FROM events WHERE dedup_key = ?", [dedup], |_| {
            Ok(())
        })?
        .is_some()
    {
        return Ok(OpResult::Applied);
    }
    // An id already used as an alias for another dedup key is a conflict.
    let alias = c.one(
        "SELECT dedup_key FROM sync_event_aliases WHERE alias_id = ? AND source_id = ?",
        [&event.id, sc.id],
        |r| r.get::<_, String>(0),
    )?;
    if alias.is_some_and(|d| d != dedup) {
        return Err(ApplyError::EventConflict);
    }
    match Ingest::write_event(c, event, ctx.now, None)? {
        EventWrite::Conflict => return Err(ApplyError::EventConflict),
        EventWrite::Inserted => {}
        EventWrite::Updated { canonical_id } | EventWrite::Unchanged { canonical_id } => {
            if canonical_id != event.id {
                c.execute_cached(
                    "INSERT OR IGNORE INTO sync_event_aliases (alias_id, source_id, dedup_key, \
                     canonical_id) VALUES (?, ?, ?, ?)",
                    params![event.id, sc.id, dedup, canonical_id],
                )?;
            }
        }
    }
    if !history {
        put_version(c, sc, ctx.author, "event", dedup, None)?;
    }
    Ok(OpResult::Applied)
}

fn usage_key(device: &str, hour: &str, kind: UsageKind) -> String {
    format!("{device}|{hour}|{}", kind.as_str())
}

pub(super) fn usage_replace(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    usage: &UsageReplace,
) -> ApplyResult<OpResult> {
    let hour = Utc::parse(&usage.hour).map_err(|_| schema())?;
    let start = hour.micros();
    let fences = load_fences(c, sc.id)?;
    if fence_timed(&fences, Some(&usage.device_id), start, start + HOUR) {
        return Ok(OpResult::Filtered);
    }
    let slice = usage_key(&usage.device_id, &usage.hour, usage.kind);
    if stale(c, sc, "usage", &slice)? {
        return Ok(OpResult::Applied);
    }
    if ctx.paused || Ingest::usage_hour_paused_in(c, hour)? {
        return Ok(OpResult::Filtered);
    }
    let kind = usage.kind.as_str();
    let mut kept = Vec::new();
    for row in &usage.rows {
        let name_key = normalize(&row.name);
        let entity_key = format!("{slice}|{name_key}");
        if tombstoned(c, sc.id, "usage", &entity_key)?
            || Ingest::usage_name_blocked(&ctx.rules, usage.kind, &row.name)
        {
            continue;
        }
        kept.push((name_key, row));
    }
    c.execute(
        "DELETE FROM usage_hours WHERE hour = ? AND kind = ? AND device_id = ?",
        params![usage.hour, kind, usage.device_id],
    )?;
    let at = ctx.now.timestamp();
    for (name_key, row) in &kept {
        c.execute_cached(
            "INSERT INTO usage_hours (hour, kind, name_key, name, device_id, seconds, \
             updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                usage.hour,
                kind,
                name_key,
                row.name,
                usage.device_id,
                super::i(row.seconds),
                at
            ],
        )?;
    }
    put_version(c, sc, ctx.author, "usage", &slice, None)?;
    Ok(if !usage.rows.is_empty() && kept.is_empty() {
        OpResult::Filtered
    } else {
        OpResult::Applied
    })
}

pub(super) fn tombstone(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    t: &Tombstone,
) -> ApplyResult<OpResult> {
    let auth = match &t.authorization {
        Some(a) => Some(
            String::from_utf8(cj(&serde_json::json!({
                "control_revision": a.control_revision, "change_id": a.change_id
            }))?)
            .map_err(|_| schema())?,
        ),
        None => None,
    };
    tombstone_apply(c, ctx, sc, &t.target, auth.as_deref())?;
    Ok(OpResult::Applied)
}

pub(super) fn tombstone_apply(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    target: &Target,
    authorization: Option<&str>,
) -> ApplyResult<()> {
    let (entity, key) = match target {
        Target::Event { dedup_key } => {
            c.execute(
                "DELETE FROM events WHERE dedup_key = ? AND source = ?",
                [dedup_key, sc.provider],
            )?;
            c.execute(
                "DELETE FROM sync_event_aliases WHERE source_id = ? AND dedup_key = ?",
                [sc.id, dedup_key],
            )?;
            ("event", dedup_key.clone())
        }
        Target::Usage {
            device_id,
            hour,
            kind,
            name_key,
        } => {
            c.execute(
                "DELETE FROM usage_hours WHERE hour = ? AND kind = ? AND name_key = ? \
                 AND device_id = ?",
                params![hour, kind.as_str(), name_key, device_id],
            )?;
            (
                "usage",
                format!("{}|{name_key}", usage_key(device_id, hour, *kind)),
            )
        }
        Target::Snapshot { kind, key } => {
            c.execute(
                "DELETE FROM source_snapshots WHERE source = ? AND kind = ? AND item_key = ?",
                [sc.provider, kind, key],
            )?;
            ("snapshot", snapshot_key(kind, key))
        }
        Target::SpTask { task_id } => {
            c.execute(
                "DELETE FROM source_snapshots WHERE source = ? AND ((kind = 'task' AND \
                 item_key = ?) OR (kind = 'workday' AND json_extract(payload_json, '$.task_id') \
                 = ?))",
                [SP, task_id, task_id],
            )?;
            ("sp_task", task_id.clone())
        }
        Target::SpDay { task_id, day } => {
            let key = format!("{task_id}:{day}");
            c.execute(
                "DELETE FROM source_snapshots WHERE source = ? AND kind = 'workday' \
                 AND item_key = ?",
                [SP, &key],
            )?;
            ("sp_day", key)
        }
    };
    put_tombstone(
        c,
        ctx.now,
        Some((ctx.author, sc.seq, sc.gen)),
        sc.id,
        entity,
        &key,
        authorization,
    )
}
