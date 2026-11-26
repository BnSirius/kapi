//! Super Productivity full-generation records (§4.3): begin / chunk / commit / abort,
//! plus [`verify_snapshot`], the pure set-level check the importer runs at commit.
use super::field::{text_in, Obj};
use super::{
    SNAPSHOT_CHUNK_BYTES, SNAPSHOT_CHUNK_ITEMS, SNAPSHOT_MAX_BYTES, SNAPSHOT_MAX_DAYS,
    SNAPSHOT_MAX_PARTS, SNAPSHOT_MAX_TASKS,
};
use crate::canonical::{cj, is_sha256_hex};
use crate::error::{Error, Result};
use kapi_model::{ProductivityDay, ProductivityTask};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotBegin {
    pub snapshot_id: String,
    pub generation: u64,
    pub task_count: u64,
    pub day_count: u64,
    pub part_count: u64,
    pub total_bytes: u64,
    pub content_sha256: String,
}

impl SnapshotBegin {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let begin = Self {
            snapshot_id: o.uuid("snapshot_id", Some(4))?,
            generation: o.counter("generation")?,
            task_count: o.counter0("task_count", SNAPSHOT_MAX_TASKS)?,
            day_count: o.counter0("day_count", SNAPSHOT_MAX_DAYS)?,
            part_count: o.counter0("part_count", SNAPSHOT_MAX_PARTS)?,
            total_bytes: o.counter0("total_bytes", SNAPSHOT_MAX_BYTES)?,
            content_sha256: o.sha256("content_sha256")?,
        };
        o.finish(Error::Schema)?;
        let items = begin.task_count + begin.day_count;
        let empty_hash = hex::encode(Sha256::digest(b""));
        let consistent = if begin.part_count == 0 {
            items == 0 && begin.total_bytes == 0 && begin.content_sha256 == empty_hash
        } else {
            items >= 1
                && begin.total_bytes >= 1
                && begin.part_count >= items.div_ceil(SNAPSHOT_CHUNK_ITEMS as u64)
                && begin.part_count <= items
        };
        if consistent {
            Ok(begin)
        } else {
            Err(Error::Schema)
        }
    }
    pub fn to_value(&self) -> Value {
        json!({
            "snapshot_id": self.snapshot_id, "generation": self.generation,
            "task_count": self.task_count, "day_count": self.day_count,
            "part_count": self.part_count, "total_bytes": self.total_bytes,
            "content_sha256": self.content_sha256,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotItemKind {
    Task,
    Workday,
}
impl SnapshotItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Workday => "workday",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotItem {
    pub kind: SnapshotItemKind,
    /// Task: `task_id`; workday: `task_id + ":" + day`.
    pub key: String,
    pub payload: Value,
}

impl SnapshotItem {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = match o.str("kind", 1, 16)? {
            "task" => SnapshotItemKind::Task,
            "workday" => SnapshotItemKind::Workday,
            _ => return Err(Error::Schema),
        };
        let key = o.str("key", 1, 400)?.to_owned();
        let payload = o.get("payload")?.clone();
        o.finish(Error::Schema)?;
        match kind {
            SnapshotItemKind::Task => {
                let task = ProductivityTask::from_value(&payload).map_err(|_| Error::Schema)?;
                // Wire form: not current, no parent estimate, normalized text.
                if task.is_current
                    || (task.is_parent && task.time_estimate_ms.is_some())
                    || task.to_value() != payload
                    || task.task_id != key
                {
                    return Err(Error::Schema);
                }
            }
            SnapshotItemKind::Workday => {
                let day = ProductivityDay::from_value(&payload).map_err(|_| Error::Schema)?;
                if day.to_value() != payload || format!("{}:{}", day.task_id, day.day) != key {
                    return Err(Error::Schema);
                }
            }
        }
        Ok(Self { kind, key, payload })
    }
    pub fn to_value(&self) -> Value {
        json!({"kind": self.kind.as_str(), "key": self.key, "payload": self.payload})
    }

    /// `(task_id, day)` ordering key: tasks first, then workdays.
    fn order(&self) -> (u8, String, String) {
        match self.kind {
            SnapshotItemKind::Task => (0, self.key.clone(), String::new()),
            SnapshotItemKind::Workday => (
                1,
                self.payload["task_id"].as_str().unwrap_or("").to_owned(),
                self.payload["day"].as_str().unwrap_or("").to_owned(),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotChunk {
    pub snapshot_id: String,
    pub generation: u64,
    pub part_index: u64,
    pub items: Vec<SnapshotItem>,
    /// `SHA256(CJ(items))`.
    pub part_sha256: String,
}

impl SnapshotChunk {
    pub fn items_value(&self) -> Value {
        Value::Array(self.items.iter().map(SnapshotItem::to_value).collect())
    }
    /// `CJ(items)`: the bytes `part_sha256` and `content_sha256` are computed over.
    pub fn items_bytes(&self) -> Result<Vec<u8>> {
        cj(&self.items_value())
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let snapshot_id = o.uuid("snapshot_id", Some(4))?;
        let generation = o.counter("generation")?;
        let part_index = o.counter0("part_index", SNAPSHOT_MAX_PARTS - 1)?;
        let raw_items = o.get("items")?.as_array().ok_or(Error::Schema)?;
        let part_sha256 = o.sha256("part_sha256")?;
        o.finish(Error::Schema)?;
        if raw_items.is_empty() {
            return Err(Error::Schema);
        }
        if raw_items.len() > SNAPSHOT_CHUNK_ITEMS {
            return Err(Error::Limit);
        }
        let items = raw_items
            .iter()
            .map(SnapshotItem::from_value)
            .collect::<Result<Vec<_>>>()?;
        if items.windows(2).any(|w| w[0].order() >= w[1].order()) {
            return Err(Error::Schema);
        }
        let chunk = Self {
            snapshot_id,
            generation,
            part_index,
            items,
            part_sha256,
        };
        let bytes = chunk.items_bytes()?;
        if bytes.len() > SNAPSHOT_CHUNK_BYTES {
            return Err(Error::Limit);
        }
        if hex::encode(Sha256::digest(&bytes)) != chunk.part_sha256 {
            return Err(Error::Schema);
        }
        Ok(chunk)
    }
    pub fn to_value(&self) -> Value {
        json!({
            "snapshot_id": self.snapshot_id, "generation": self.generation,
            "part_index": self.part_index, "items": self.items_value(),
            "part_sha256": self.part_sha256,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCommit {
    pub snapshot_id: String,
    pub generation: u64,
    pub part_count: u64,
    pub content_sha256: String,
}
impl SnapshotCommit {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let commit = Self {
            snapshot_id: o.uuid("snapshot_id", Some(4))?,
            generation: o.counter("generation")?,
            part_count: o.counter0("part_count", SNAPSHOT_MAX_PARTS)?,
            content_sha256: o.sha256("content_sha256")?,
        };
        o.finish(Error::Schema)?;
        Ok(commit)
    }
    pub fn to_value(&self) -> Value {
        json!({
            "snapshot_id": self.snapshot_id, "generation": self.generation,
            "part_count": self.part_count, "content_sha256": self.content_sha256,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    Superseded,
    Policy,
    Budget,
}
impl AbortReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Superseded => "superseded",
            Self::Policy => "policy",
            Self::Budget => "budget",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotAbort {
    pub snapshot_id: String,
    pub generation: u64,
    pub reason: AbortReason,
}
impl SnapshotAbort {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let snapshot_id = o.uuid("snapshot_id", Some(4))?;
        let generation = o.counter("generation")?;
        let reason = match o.str("reason", 1, 16)? {
            "superseded" => AbortReason::Superseded,
            "policy" => AbortReason::Policy,
            "budget" => AbortReason::Budget,
            _ => return Err(Error::Schema),
        };
        o.finish(Error::Schema)?;
        Ok(Self {
            snapshot_id,
            generation,
            reason,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({"snapshot_id": self.snapshot_id, "generation": self.generation,
            "reason": self.reason.as_str()})
    }
}

/// Set-level checks at commit time (§4.3): part order and hashes, counts, byte total,
/// unique keys, global ordering (tasks by id, then days by `(task_id, day)`), and the
/// task-parent / day-task relations. `chunks` must be ordered by `part_index`.
pub fn verify_snapshot(
    begin: &SnapshotBegin,
    chunks: &[SnapshotChunk],
    commit: &SnapshotCommit,
) -> Result<()> {
    let fail = Error::Snapshot;
    if commit.snapshot_id != begin.snapshot_id
        || commit.generation != begin.generation
        || commit.part_count != begin.part_count
        || commit.content_sha256 != begin.content_sha256
        || chunks.len() as u64 != begin.part_count
        || !is_sha256_hex(&commit.content_sha256)
    {
        return Err(fail);
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let (mut tasks, mut days) = (0u64, 0u64);
    let mut last: Option<(u8, String, String)> = None;
    let mut task_ids = HashSet::new();
    let mut parents = Vec::new();
    let mut day_tasks = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if chunk.part_index != index as u64
            || chunk.snapshot_id != begin.snapshot_id
            || chunk.generation != begin.generation
        {
            return Err(fail);
        }
        let bytes = chunk.items_bytes()?;
        hasher.update(&bytes);
        total += bytes.len() as u64;
        for item in &chunk.items {
            let order = item.order();
            if last.as_ref().is_some_and(|l| *l >= order) {
                return Err(fail);
            }
            last = Some(order);
            match item.kind {
                SnapshotItemKind::Task => {
                    tasks += 1;
                    task_ids.insert(item.key.clone());
                    if let Some(parent) = item.payload["parent_id"].as_str() {
                        parents.push(parent.to_owned());
                    }
                }
                SnapshotItemKind::Workday => {
                    days += 1;
                    day_tasks.push(
                        text_in(&item.payload["task_id"], 1, 128)
                            .map_err(|_| fail)?
                            .to_owned(),
                    );
                }
            }
        }
    }
    if tasks != begin.task_count
        || days != begin.day_count
        || total != begin.total_bytes
        || hex::encode(hasher.finalize()) != begin.content_sha256
        || parents.iter().any(|p| !task_ids.contains(p))
        || day_tasks.iter().any(|t| !task_ids.contains(t))
    {
        return Err(fail);
    }
    Ok(())
}
