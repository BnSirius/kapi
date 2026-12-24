//! Remote source handoff cursor staging and completion (§4.6).
use super::{i, ApplyCtx, ApplyError, ApplyResult, OpResult, Sc};
use crate::Conn;
use kapi_sync::canonical::cj;
use kapi_sync::model::{assemble_cursor, HandoffChunk, SourceHandoff};
use rusqlite::params;
use sha2::{Digest, Sha256};

/// Handoff cursors staged at once (§4.6).
const MAX_STAGED_HANDOFFS: i64 = 4;
/// Of those, at most this many may belong to one old owner (its `from_device_id`): one
/// device that never finishes its handoffs cannot take every slot (A.6).
const MAX_STAGED_HANDOFFS_PER_DEVICE: usize = 2;

pub(super) fn handoff_chunk(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    chunk: &HandoffChunk,
) -> ApplyResult<OpResult> {
    let known = c.one(
        "SELECT status FROM sync_handoffs WHERE handoff_id = ?",
        [&chunk.handoff_id],
        |r| r.get::<_, String>(0),
    )?;
    if known.is_some() {
        // Already assembled: a repeated chunk is harmless, no new staging.
        return Ok(OpResult::Staged);
    }
    let existing = c.one(
        "SELECT part_sha256 FROM sync_handoff_parts WHERE handoff_id = ? AND part_index = ?",
        params![chunk.handoff_id, i(chunk.part_index)],
        |r| r.get::<_, String>(0),
    )?;
    if let Some(hash) = existing {
        return if hash == chunk.part_sha256 {
            Ok(OpResult::Staged)
        } else {
            Err(ApplyError::HandoffConflict)
        };
    }
    let started: i64 = c
        .one(
            "SELECT COUNT(*) FROM sync_handoff_parts WHERE handoff_id = ?",
            [&chunk.handoff_id],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    if started == 0 {
        let mut staged: Vec<String> = c.all(
            "SELECT DISTINCT handoff_id FROM sync_handoff_parts",
            [],
            |r| r.get(0),
        )?;
        // Staging of a revoked old owner can never be completed (its packets are refused):
        // free those slots first.
        let (dead, live): (Vec<String>, Vec<String>) = staged
            .drain(..)
            .partition(|id| ctx.trust.is_handoff_from_revoked(id));
        for id in &dead {
            c.execute("DELETE FROM sync_handoff_parts WHERE handoff_id = ?", [id])?;
        }
        staged = live;
        let own = staged
            .iter()
            .filter(|id| ctx.trust.handoff_grant_from(id).as_deref() == Some(ctx.author))
            .count();
        if staged.len() as i64 >= MAX_STAGED_HANDOFFS || own >= MAX_STAGED_HANDOFFS_PER_DEVICE {
            return Err(ApplyError::Quota);
        }
    }
    c.execute(
        "INSERT INTO sync_handoff_parts (handoff_id, part_index, part_count, part_sha256, data) \
         VALUES (?, ?, ?, ?, ?)",
        params![
            chunk.handoff_id,
            i(chunk.part_index),
            i(chunk.part_count),
            chunk.part_sha256,
            chunk.data
        ],
    )?;
    Ok(OpResult::Staged)
}

pub(super) fn handoff(
    c: &Conn<'_>,
    ctx: &ApplyCtx<'_>,
    sc: &Sc<'_>,
    h: &SourceHandoff,
) -> ApplyResult<OpResult> {
    let hash = hex::encode(Sha256::digest(cj(&h.to_value())?));
    let known = c.one(
        "SELECT content_hash FROM sync_handoffs WHERE handoff_id = ?",
        [&h.handoff_id],
        |r| r.get::<_, String>(0),
    )?;
    if let Some(previous) = known {
        // One-shot id: the same handoff is a no-op, any other content never reopens it.
        return if previous == hash {
            Ok(OpResult::Applied)
        } else {
            Err(ApplyError::HandoffConflict)
        };
    }
    let parts: Vec<(i64, i64, String, Vec<u8>)> = c.all(
        "SELECT part_index, part_count, part_sha256, data FROM sync_handoff_parts \
         WHERE handoff_id = ? ORDER BY part_index",
        [&h.handoff_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let chunks: Vec<HandoffChunk> = parts
        .iter()
        .map(|(index, count, _, data)| {
            HandoffChunk::new(&h.handoff_id, *index as u64, *count as u64, data)
        })
        .collect();
    let cursor = assemble_cursor(sc.provider, h, &chunks)?;
    let cursor = cj(&cursor)?;
    c.execute(
        "INSERT INTO sync_handoffs (handoff_id, source_id, from_device_id, to_device_id, \
         from_generation, to_generation, final_seq, status, content_hash, cursor, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'ready', ?, ?, ?)",
        params![
            h.handoff_id,
            sc.id,
            h.from_device_id,
            h.to_device_id,
            i(h.from_generation),
            i(h.to_generation),
            i(h.final_seq),
            hash,
            cursor,
            ctx.now.timestamp()
        ],
    )?;
    c.execute(
        "DELETE FROM sync_handoff_parts WHERE handoff_id = ?",
        [&h.handoff_id],
    )?;
    Ok(OpResult::Applied)
}
