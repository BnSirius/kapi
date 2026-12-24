//! Remote Super Productivity snapshot staging (§4.3) and source snapshots (§4.4).
use super::events::tombstone_apply;
use super::fence::{
    fence_timed, fence_unknown_time, fence_untimed, load_fences, snapshot_interval,
};
use super::{
    i, put_version, schema, stale, tombstoned, ApplyCtx, ApplyError, ApplyResult, OpResult, Sc, SP,
};
use crate::ingest::Ingest;
use crate::Conn;
use kapi_model::{ProductivityDay, ProductivityTask};
use kapi_sync::canonical::{cj, parse_strict};
use kapi_sync::model::{
    verify_snapshot, SnapshotAbort, SnapshotBegin, SnapshotChunk, SnapshotCommit, SnapshotItemKind,
    SourceSnapshotDelete, SourceSnapshotFinish, SourceSnapshotPut, Target,
};
use rusqlite::params;
use serde_json::Value;
use std::collections::HashMap;

/// Per-source-total and per-device active SP generations / total staging (§4.3).
const MAX_ACTIVE_SNAPSHOTS: i64 = 4;
const MAX_STAGING_BYTES: i64 = 128 << 20;

struct Stage {
    snapshot_id: String,
    owner_generation: u64,
    generation: u64,
    data_epoch: u64,
    status: String,
    begin_json: String,
}

fn load_stage(c: &Conn<'_>, snapshot_id: &str) -> ApplyResult<Option<Stage>> {
    Ok(c.one(
        "SELECT snapshot_id, owner_generation, generation, data_epoch, status, begin_json \
         FROM sync_snapshot_stage WHERE snapshot_id = ?",
        [snapshot_id],
        |r| {
            Ok(Stage {
                snapshot_id: r.get(0)?,
                owner_generation: r.get::<_, i64>(1)? as u64,
                generation: r.get::<_, i64>(2)? as u64,
                data_epoch: r.get::<_, i64>(3)? as u64,
                status: r.get(4)?,
                begin_json: r.get(5)?,
            })
        },
    )?)
}

fn head(c: &Conn<'_>, source_id: &str) -> ApplyResult<Option<(u64, u64, String)>> {
    Ok(c.one(
        "SELECT owner_generation, generation, snapshot_id FROM sync_snapshot_heads \
         WHERE source_id = ?",
        [source_id],
        |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, String>(2)?,
            ))
        },
    )?)
}

pub(super) fn clear_parts(c: &Conn<'_>, snapshot_id: &str) -> ApplyResult<()> {
    c.execute(
        "DELETE FROM sync_snapshot_parts WHERE snapshot_id = ?",
        [snapshot_id],
    )?;
    Ok(())
}

pub(super) fn set_stage(c: &Conn<'_>, snapshot_id: &str, status: &str) -> ApplyResult<()> {
    c.execute(
        "UPDATE sync_snapshot_stage SET status = ? WHERE snapshot_id = ?",
        [status, snapshot_id],
    )?;
    Ok(())
}

/// A stream for a generation that can no longer become visible: older than the visible
/// head, or an older generation than one already staging. Its records are no-ops.
fn obsolete(c: &Conn<'_>, sc: &Sc<'_>, generation: u64) -> ApplyResult<bool> {
    if let Some((gen, g, _)) = head(c, sc.id)? {
        if (sc.gen, generation) <= (gen, g) {
            return Ok(true);
        }
    }
    Ok(c.one(
        "SELECT 1 FROM sync_snapshot_stage WHERE source_id = ? AND status = 'staging' AND \
         (owner_generation > ? OR (owner_generation = ? AND generation > ?)) LIMIT 1",
        params![sc.id, i(sc.gen), i(sc.gen), i(generation)],
        |_| Ok(()),
    )?
    .is_some())
}

pub(super) fn sp_begin(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    begin: &SnapshotBegin,
) -> ApplyResult<OpResult> {
    if sc.provider != SP {
        return Err(ApplyError::Unauthorized);
    }
    let text = cj(&begin.to_value())?;
    let text = String::from_utf8(text).map_err(|_| schema())?;
    if let Some(existing) = load_stage(c, &begin.snapshot_id)? {
        return if existing.begin_json == text && existing.owner_generation == sc.gen {
            Ok(OpResult::Staged)
        } else {
            Err(ApplyError::SnapshotConflict)
        };
    }
    if let Some((gen, generation, id)) = head(c, sc.id)? {
        if (sc.gen, begin.generation) == (gen, generation) && id != begin.snapshot_id {
            return Err(ApplyError::SnapshotConflict);
        }
        if (sc.gen, begin.generation) <= (gen, generation) {
            return Ok(OpResult::Applied);
        }
    }
    // Equal generation, another snapshot id: rejected (the first one stays).
    let same = c.one(
        "SELECT 1 FROM sync_snapshot_stage WHERE source_id = ? AND owner_generation = ? \
         AND generation = ? AND snapshot_id != ? AND status IN ('staging', 'committed') LIMIT 1",
        params![sc.id, i(sc.gen), i(begin.generation), begin.snapshot_id],
        |_| Ok(()),
    )?;
    if same.is_some() {
        return Err(ApplyError::SnapshotConflict);
    }
    if obsolete(c, sc, begin.generation)? {
        return Ok(OpResult::Applied);
    }
    // A newer begin supersedes every older staging one; a new owner generation
    // invalidates the old staging completely.
    let old: Vec<String> = c.all(
        "SELECT snapshot_id FROM sync_snapshot_stage WHERE source_id = ? AND status = 'staging' \
         AND (owner_generation < ? OR (owner_generation = ? AND generation < ?))",
        params![sc.id, i(sc.gen), i(sc.gen), i(begin.generation)],
        |r| r.get(0),
    )?;
    for id in old {
        set_stage(c, &id, "superseded")?;
        clear_parts(c, &id)?;
    }
    let status = if ctx.paused {
        "policy_discarded"
    } else {
        let active: i64 = c
            .one(
                "SELECT COUNT(*) FROM sync_snapshot_stage WHERE status = 'staging'",
                [],
                |r| r.get(0),
            )?
            .unwrap_or(0);
        let mine: i64 = c
            .one(
                "SELECT COUNT(*) FROM sync_snapshot_stage WHERE status = 'staging' AND author = ?",
                [ctx.author],
                |r| r.get(0),
            )?
            .unwrap_or(0);
        if active >= MAX_ACTIVE_SNAPSHOTS || mine >= 1 {
            return Err(ApplyError::Quota);
        }
        "staging"
    };
    c.execute(
        "INSERT INTO sync_snapshot_stage (source_id, generation, snapshot_id, owner_generation, \
         data_epoch, author, status, begin_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            sc.id,
            i(begin.generation),
            begin.snapshot_id,
            i(sc.gen),
            i(sc.epoch),
            ctx.author,
            status,
            text,
            ctx.now.timestamp()
        ],
    )?;
    Ok(if ctx.paused {
        OpResult::Filtered
    } else {
        OpResult::Staged
    })
}

pub(super) fn sp_chunk(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    chunk: &SnapshotChunk,
) -> ApplyResult<OpResult> {
    if sc.provider != SP {
        return Err(ApplyError::Unauthorized);
    }
    let Some(stage) = load_stage(c, &chunk.snapshot_id)? else {
        return if obsolete(c, sc, chunk.generation)? {
            Ok(OpResult::Applied)
        } else {
            Err(ApplyError::Sync(kapi_sync::Error::Snapshot))
        };
    };
    if stage.generation != chunk.generation || stage.owner_generation != sc.gen {
        return Err(ApplyError::Sync(kapi_sync::Error::Snapshot));
    }
    match stage.status.as_str() {
        "policy_discarded" => return Ok(OpResult::Filtered),
        "staging" => {}
        _ => return Ok(OpResult::Applied),
    }
    if ctx.paused {
        set_stage(c, &stage.snapshot_id, "policy_discarded")?;
        clear_parts(c, &stage.snapshot_id)?;
        return Ok(OpResult::Filtered);
    }
    let begin = SnapshotBegin::from_value(&parse_strict(stage.begin_json.as_bytes(), 1 << 20)?)?;
    if chunk.part_index >= begin.part_count {
        return Err(ApplyError::Sync(kapi_sync::Error::Snapshot));
    }
    let existing = c.one(
        "SELECT part_sha256 FROM sync_snapshot_parts WHERE snapshot_id = ? AND part_index = ?",
        params![stage.snapshot_id, i(chunk.part_index)],
        |r| r.get::<_, String>(0),
    )?;
    if let Some(hash) = existing {
        return if hash == chunk.part_sha256 {
            Ok(OpResult::Staged)
        } else {
            Err(ApplyError::SnapshotConflict)
        };
    }
    let bytes = chunk.items_bytes()?.len() as i64;
    let staged: i64 = c
        .one(
            "SELECT COALESCE(SUM(bytes), 0) FROM sync_snapshot_parts",
            [],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    if staged + bytes > MAX_STAGING_BYTES {
        return Err(ApplyError::Quota);
    }
    let json = String::from_utf8(cj(&chunk.to_value())?).map_err(|_| schema())?;
    c.execute(
        "INSERT INTO sync_snapshot_parts (snapshot_id, part_index, part_sha256, chunk_json, bytes) \
         VALUES (?, ?, ?, ?, ?)",
        params![
            stage.snapshot_id,
            i(chunk.part_index),
            chunk.part_sha256,
            json,
            bytes
        ],
    )?;
    Ok(OpResult::Staged)
}

pub(super) fn sp_abort(c: &Conn<'_>, sc: &Sc<'_>, abort: &SnapshotAbort) -> ApplyResult<OpResult> {
    if sc.provider != SP {
        return Err(ApplyError::Unauthorized);
    }
    if let Some(stage) = load_stage(c, &abort.snapshot_id)? {
        if stage.status == "staging" || stage.status == "policy_discarded" {
            set_stage(c, &stage.snapshot_id, "aborted")?;
            clear_parts(c, &stage.snapshot_id)?;
        }
    }
    Ok(OpResult::Applied)
}

pub(super) fn sp_commit(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    commit: &SnapshotCommit,
) -> ApplyResult<OpResult> {
    if sc.provider != SP {
        return Err(ApplyError::Unauthorized);
    }
    let Some(stage) = load_stage(c, &commit.snapshot_id)? else {
        return if obsolete(c, sc, commit.generation)? {
            Ok(OpResult::Applied)
        } else {
            Err(ApplyError::Sync(kapi_sync::Error::Snapshot))
        };
    };
    if stage.generation != commit.generation || stage.owner_generation != sc.gen {
        return Err(ApplyError::Sync(kapi_sync::Error::Snapshot));
    }
    match stage.status.as_str() {
        "policy_discarded" => return Ok(OpResult::Filtered),
        "staging" => {}
        _ => return Ok(OpResult::Applied),
    }
    if let Some((gen, g, _)) = head(c, sc.id)? {
        if (sc.gen, commit.generation) <= (gen, g) {
            set_stage(c, &stage.snapshot_id, "superseded")?;
            clear_parts(c, &stage.snapshot_id)?;
            return Ok(OpResult::Applied);
        }
    }
    if ctx.paused {
        set_stage(c, &stage.snapshot_id, "policy_discarded")?;
        clear_parts(c, &stage.snapshot_id)?;
        return Ok(OpResult::Filtered);
    }
    // Whole-set verification. On failure the transaction rolls back: the old visible
    // generation and the staging rows stay exactly as they were.
    let begin = SnapshotBegin::from_value(&parse_strict(stage.begin_json.as_bytes(), 1 << 20)?)?;
    let raw: Vec<String> = c.all(
        "SELECT chunk_json FROM sync_snapshot_parts WHERE snapshot_id = ? ORDER BY part_index",
        [&stage.snapshot_id],
        |r| r.get(0),
    )?;
    let mut chunks = Vec::with_capacity(raw.len());
    for text in &raw {
        chunks.push(SnapshotChunk::from_value(&parse_strict(
            text.as_bytes(),
            1 << 20,
        )?)?);
    }
    verify_snapshot(&begin, &chunks, commit)?;

    let mut tasks: Vec<(String, ProductivityTask, Value)> = Vec::new();
    let mut days: Vec<(String, ProductivityDay, Value)> = Vec::new();
    for chunk in &chunks {
        for item in &chunk.items {
            match item.kind {
                SnapshotItemKind::Task => tasks.push((
                    item.key.clone(),
                    ProductivityTask::from_value(&item.payload).map_err(|_| schema())?,
                    item.payload.clone(),
                )),
                SnapshotItemKind::Workday => days.push((
                    item.key.clone(),
                    ProductivityDay::from_value(&item.payload).map_err(|_| schema())?,
                    item.payload.clone(),
                )),
            }
        }
    }
    // Receiver policy is applied again at commit time (§4.3).
    let parsed: Vec<ProductivityTask> = tasks.iter().map(|t| t.1.clone()).collect();
    let by_id: HashMap<_, _> = parsed
        .iter()
        .map(|task| (task.task_id.as_str(), task))
        .collect();
    let mut removed = Ingest::blocked_tasks(&ctx.rules, &parsed, &by_id)?;
    let fences = load_fences(c, sc.id)?;
    for (_, task, _) in &tasks {
        if tombstoned(c, sc.id, "sp_task", &task.task_id)?
            || fence_untimed(&fences, stage.data_epoch)
        {
            removed.insert(task.task_id.as_str());
        }
    }
    loop {
        let before = removed.len();
        for (_, task, _) in &tasks {
            if task
                .parent_id
                .as_ref()
                .is_some_and(|parent| removed.contains(parent.as_str()))
            {
                removed.insert(task.task_id.as_str());
            }
        }
        if removed.len() == before {
            break;
        }
    }
    c.execute(
        "DELETE FROM source_snapshots WHERE source = ? AND kind IN ('task', 'workday')",
        [SP],
    )?;
    for (key, task, payload) in &tasks {
        if removed.contains(task.task_id.as_str()) {
            continue;
        }
        insert_snapshot_row(c, SP, "task", key, payload, "current", ctx.author)?;
    }
    for (key, day, payload) in &days {
        if removed.contains(day.task_id.as_str()) || tombstoned(c, sc.id, "sp_day", key)? {
            continue;
        }
        let (start, end) = day.bounds().map_err(|_| schema())?;
        if fence_timed(&fences, Some(ctx.author), start.micros(), end.micros())
            || Ingest::interval_paused(c, start, end)?
        {
            continue;
        }
        insert_snapshot_row(c, SP, "workday", key, payload, "current", ctx.author)?;
    }
    c.execute(
        "INSERT INTO sync_snapshot_heads (source_id, owner_generation, generation, snapshot_id, \
         committed_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT(source_id) DO UPDATE SET \
         owner_generation = excluded.owner_generation, generation = excluded.generation, \
         snapshot_id = excluded.snapshot_id, committed_at = excluded.committed_at",
        params![
            sc.id,
            i(sc.gen),
            i(commit.generation),
            stage.snapshot_id,
            ctx.now.timestamp()
        ],
    )?;
    set_stage(c, &stage.snapshot_id, "committed")?;
    clear_parts(c, &stage.snapshot_id)?;
    Ok(OpResult::Applied)
}

/// Imported rows carry `device_id` = the packet author explicitly (§10.3): the local
/// `snapshot_device_insert` trigger never relabels them as this device's data.
fn insert_snapshot_row(
    c: &Conn<'_>,
    source: &str,
    kind: &str,
    key: &str,
    payload: &Value,
    generation: &str,
    author: &str,
) -> ApplyResult<()> {
    let text = kapi_model::json_text(payload).map_err(|_| schema())?;
    c.execute_cached(
        "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation, \
         device_id) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(source, kind, item_key) DO UPDATE SET \
         payload_json = excluded.payload_json, generation = excluded.generation, \
         device_id = excluded.device_id",
        params![source, kind, key, text, generation, author],
    )?;
    Ok(())
}

// ---- source_snapshot.put / delete / finish (§4.4) ----------------------------------------

pub(super) fn snapshot_key(kind: &str, key: &str) -> String {
    format!("{kind}|{key}")
}

pub(super) fn snapshot_put(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    put: &SourceSnapshotPut,
) -> ApplyResult<OpResult> {
    let key = snapshot_key(&put.kind, &put.key);
    if tombstoned(c, sc.id, "snapshot", &key)? {
        return Ok(OpResult::Filtered);
    }
    let fences = load_fences(c, sc.id)?;
    let blocked = match snapshot_interval(&put.kind, &put.payload) {
        Some(Some((start, end))) => fence_timed(&fences, Some(ctx.author), start, end),
        Some(None) => fence_unknown_time(&fences, Some(ctx.author)),
        None => fence_untimed(&fences, sc.epoch),
    };
    if blocked {
        return Ok(OpResult::Filtered);
    }
    if stale(c, sc, "snapshot", &key)? {
        return Ok(OpResult::Applied);
    }
    if ctx.paused || Ingest::snapshot_blocked(&ctx.rules, &put.payload) {
        return Ok(OpResult::Filtered);
    }
    insert_snapshot_row(
        c,
        sc.provider,
        &put.kind,
        &put.key,
        &put.payload,
        &put.generation,
        ctx.author,
    )?;
    put_version(c, sc, ctx.author, "snapshot", &key, Some(&put.generation))?;
    Ok(OpResult::Applied)
}

pub(super) fn snapshot_delete(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    delete: &SourceSnapshotDelete,
) -> ApplyResult<OpResult> {
    tombstone_apply(
        c,
        ctx,
        sc,
        &Target::Snapshot {
            kind: delete.kind.clone(),
            key: delete.key.clone(),
        },
        None,
    )?;
    Ok(OpResult::Applied)
}

pub(super) fn snapshot_finish(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    finish: &SourceSnapshotFinish,
) -> ApplyResult<OpResult> {
    if ctx.paused {
        return Ok(OpResult::Filtered);
    }
    // Only rows put earlier by this same owner generation, from another scan.
    c.execute(
        "DELETE FROM source_snapshots WHERE source = ?1 AND kind = ?2 AND generation != ?3 \
         AND EXISTS (SELECT 1 FROM sync_entity_versions v WHERE v.source_id = ?4 \
         AND v.entity = 'snapshot' AND v.key = source_snapshots.kind || '|' || \
         source_snapshots.item_key AND v.owner_generation = ?5)",
        params![
            sc.provider,
            finish.kind,
            finish.generation,
            sc.id,
            i(sc.gen)
        ],
    )?;
    Ok(OpResult::Applied)
}
