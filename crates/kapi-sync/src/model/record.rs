//! Record envelope `{type, version:1, seq, op_id, source_id, owner_generation,
//! data_epoch, body}` and the closed set of record types (§4).
use super::field::{uint_in, Obj};
use super::*;
use crate::canonical::{cj, MAX_SAFE_INT};
use crate::error::{Error, Result};
use serde_json::{json, Value};
use std::fmt;

/// Canonical envelope and budget metadata for one v1 record type (§4, §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordTypeMeta {
    pub name: &'static str,
    /// Must carry `source_id`, `owner_generation`, and `data_epoch` (§4).
    pub sourced: bool,
    /// Uses the control/deletion reserve budget (§5).
    pub reserve: bool,
    /// Directly appendable by callers (`redacted` is produced only by redaction).
    pub appendable: bool,
}

/// Every v1 record type in canonical order with its metadata.
pub const RECORD_TYPE_META: [RecordTypeMeta; 18] = [
    RecordTypeMeta {
        name: "event.put",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "usage.replace",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "snapshot.begin",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "snapshot.chunk",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "snapshot.commit",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "snapshot.abort",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "source_snapshot.put",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "source_snapshot.delete",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "source_snapshot.finish",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "tombstone",
        sourced: true,
        reserve: true,
        appendable: true,
    },
    RecordTypeMeta {
        name: "purge",
        sourced: true,
        reserve: true,
        appendable: true,
    },
    RecordTypeMeta {
        name: "handoff.chunk",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "source.handoff",
        sourced: true,
        reserve: false,
        appendable: true,
    },
    RecordTypeMeta {
        name: "device.rename",
        sourced: false,
        reserve: false,
        appendable: true,
    },
    // K6b: the last record of a leaving member. Reserve class so a device with a full
    // queue can still leave.
    RecordTypeMeta {
        name: "device.leave",
        sourced: false,
        reserve: true,
        appendable: true,
    },
    // K35: a watch-list change; sourceless like `device.rename`.
    RecordTypeMeta {
        name: "follow.set",
        sourced: false,
        reserve: false,
        appendable: true,
    },
    // Show/movie/game review & rating change; sourceless like `follow.set`.
    RecordTypeMeta {
        name: "review.set",
        sourced: false,
        reserve: false,
        appendable: true,
    },
    // Produced only by outbox redaction (§4.7).
    RecordTypeMeta {
        name: "redacted",
        sourced: false,
        reserve: false,
        appendable: false,
    },
];

/// Every v1 record type. Anything else is `UpgradeRequired`.
pub const RECORD_TYPES: [&str; 18] = [
    "event.put",
    "usage.replace",
    "snapshot.begin",
    "snapshot.chunk",
    "snapshot.commit",
    "snapshot.abort",
    "source_snapshot.put",
    "source_snapshot.delete",
    "source_snapshot.finish",
    "tombstone",
    "purge",
    "handoff.chunk",
    "source.handoff",
    "device.rename",
    "device.leave",
    "follow.set",
    "review.set",
    "redacted",
];

/// Look up canonical metadata for a v1 record type name.
pub fn record_type_meta(name: &str) -> Option<RecordTypeMeta> {
    RECORD_TYPE_META.iter().copied().find(|m| m.name == name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceScope {
    pub source_id: String,
    pub owner_generation: u64,
    pub data_epoch: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    EventPut(EventPut),
    UsageReplace(UsageReplace),
    SnapshotBegin(SnapshotBegin),
    SnapshotChunk(SnapshotChunk),
    SnapshotCommit(SnapshotCommit),
    SnapshotAbort(SnapshotAbort),
    SourceSnapshotPut(SourceSnapshotPut),
    SourceSnapshotDelete(SourceSnapshotDelete),
    SourceSnapshotFinish(SourceSnapshotFinish),
    Tombstone(Tombstone),
    Purge(Purge),
    HandoffChunk(HandoffChunk),
    SourceHandoff(SourceHandoff),
    DeviceRename(DeviceRename),
    DeviceLeave(DeviceLeave),
    FollowSet(FollowSet),
    ReviewSet(ReviewSet),
    Redacted(Redacted),
}

impl Body {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::EventPut(_) => "event.put",
            Self::UsageReplace(_) => "usage.replace",
            Self::SnapshotBegin(_) => "snapshot.begin",
            Self::SnapshotChunk(_) => "snapshot.chunk",
            Self::SnapshotCommit(_) => "snapshot.commit",
            Self::SnapshotAbort(_) => "snapshot.abort",
            Self::SourceSnapshotPut(_) => "source_snapshot.put",
            Self::SourceSnapshotDelete(_) => "source_snapshot.delete",
            Self::SourceSnapshotFinish(_) => "source_snapshot.finish",
            Self::Tombstone(_) => "tombstone",
            Self::Purge(_) => "purge",
            Self::HandoffChunk(_) => "handoff.chunk",
            Self::SourceHandoff(_) => "source.handoff",
            Self::DeviceRename(_) => "device.rename",
            Self::DeviceLeave(_) => "device.leave",
            Self::FollowSet(_) => "follow.set",
            Self::ReviewSet(_) => "review.set",
            Self::Redacted(_) => "redacted",
        }
    }

    /// `device.rename`, `device.leave`, `follow.set`, `review.set` and `redacted` carry no source scope; every other type
    /// must.
    pub fn is_sourceless(&self) -> bool {
        !record_type_meta(self.type_name()).is_some_and(|m| m.sourced)
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::EventPut(b) => b.to_value(),
            Self::UsageReplace(b) => b.to_value(),
            Self::SnapshotBegin(b) => b.to_value(),
            Self::SnapshotChunk(b) => b.to_value(),
            Self::SnapshotCommit(b) => b.to_value(),
            Self::SnapshotAbort(b) => b.to_value(),
            Self::SourceSnapshotPut(b) => b.to_value(),
            Self::SourceSnapshotDelete(b) => b.to_value(),
            Self::SourceSnapshotFinish(b) => b.to_value(),
            Self::Tombstone(b) => b.to_value(),
            Self::Purge(b) => b.to_value(),
            Self::HandoffChunk(b) => b.to_value(),
            Self::SourceHandoff(b) => b.to_value(),
            Self::DeviceRename(b) => b.to_value(),
            Self::DeviceLeave(b) => b.to_value(),
            Self::FollowSet(b) => b.to_value(),
            Self::ReviewSet(b) => b.to_value(),
            Self::Redacted(b) => b.to_value(),
        }
    }

    fn from_value(kind: &str, value: &Value) -> Result<Self> {
        Ok(match kind {
            "event.put" => Self::EventPut(EventPut::from_value(value)?),
            "usage.replace" => Self::UsageReplace(UsageReplace::from_value(value)?),
            "snapshot.begin" => Self::SnapshotBegin(SnapshotBegin::from_value(value)?),
            "snapshot.chunk" => Self::SnapshotChunk(SnapshotChunk::from_value(value)?),
            "snapshot.commit" => Self::SnapshotCommit(SnapshotCommit::from_value(value)?),
            "snapshot.abort" => Self::SnapshotAbort(SnapshotAbort::from_value(value)?),
            "source_snapshot.put" => Self::SourceSnapshotPut(SourceSnapshotPut::from_value(value)?),
            "source_snapshot.delete" => {
                Self::SourceSnapshotDelete(SourceSnapshotDelete::from_value(value)?)
            }
            "source_snapshot.finish" => {
                Self::SourceSnapshotFinish(SourceSnapshotFinish::from_value(value)?)
            }
            "tombstone" => Self::Tombstone(Tombstone::from_value(value)?),
            "purge" => Self::Purge(Purge::from_value(value)?),
            "handoff.chunk" => Self::HandoffChunk(HandoffChunk::from_value(value)?),
            "source.handoff" => Self::SourceHandoff(SourceHandoff::from_value(value)?),
            "device.rename" => Self::DeviceRename(DeviceRename::from_value(value)?),
            "device.leave" => Self::DeviceLeave(DeviceLeave::from_value(value)?),
            "follow.set" => Self::FollowSet(FollowSet::from_value(value)?),
            "review.set" => Self::ReviewSet(ReviewSet::from_value(value)?),
            "redacted" => Self::Redacted(Redacted::from_value(value)?),
            _ => return Err(Error::UpgradeRequired),
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct Record {
    pub seq: u64,
    /// Random UUIDv4, identical on retries.
    pub op_id: String,
    pub source: Option<SourceScope>,
    pub body: Body,
}

/// Bodies may hold personal data: Debug shows the envelope only.
impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("type", &self.body.type_name())
            .field("seq", &self.seq)
            .field("op_id", &self.op_id)
            .finish_non_exhaustive()
    }
}

impl Record {
    /// Envelope rules a constructed record must satisfy before it is serialized.
    pub fn validate(&self) -> Result<()> {
        use crate::canonical::is_uuid;
        if !(1..=MAX_SAFE_INT).contains(&self.seq) || !is_uuid(&self.op_id, Some(4)) {
            return Err(Error::Schema);
        }
        match (&self.source, self.body.is_sourceless()) {
            (None, true) => {}
            (Some(scope), false) => {
                if !is_uuid(&scope.source_id, Some(4))
                    || !(1..=MAX_SAFE_INT).contains(&scope.owner_generation)
                    || !(1..=MAX_SAFE_INT).contains(&scope.data_epoch)
                {
                    return Err(Error::Schema);
                }
            }
            _ => return Err(Error::Schema),
        }
        match (&self.body, &self.source) {
            // §4.6: `final_seq` is the seq of the handoff record itself, and the
            // body names the same source instance as the envelope.
            (Body::SourceHandoff(h), Some(scope))
                if h.final_seq != self.seq || h.source_id != scope.source_id =>
            {
                Err(Error::Schema)
            }
            _ => Ok(()),
        }
    }

    pub fn to_value(&self) -> Value {
        let (source_id, owner_generation, data_epoch) = match &self.source {
            Some(s) => (
                json!(s.source_id),
                json!(s.owner_generation),
                json!(s.data_epoch),
            ),
            None => (Value::Null, Value::Null, Value::Null),
        };
        json!({
            "type": self.body.type_name(),
            "version": 1,
            "seq": self.seq,
            "op_id": self.op_id,
            "source_id": source_id,
            "owner_generation": owner_generation,
            "data_epoch": data_epoch,
            "body": self.body.to_value(),
        })
    }

    /// One JSONL line: `CJ(record) || LF`.
    pub fn line(&self) -> Result<Vec<u8>> {
        let mut line = cj(&self.to_value())?;
        line.push(b'\n');
        Ok(line)
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = o.str("type", 1, 64)?;
        if record_type_meta(kind).is_none() {
            return Err(Error::UpgradeRequired);
        }
        if uint_in(o.get("version")?, 0, MAX_SAFE_INT)? != 1 {
            return Err(Error::UpgradeRequired);
        }
        let seq = o.counter("seq")?;
        let op_id = o.uuid("op_id", Some(4))?;
        let source_id = o.nullable("source_id")?;
        let owner_generation = o.nullable("owner_generation")?;
        let data_epoch = o.nullable("data_epoch")?;
        let body = Body::from_value(kind, o.get("body")?)?;
        o.finish(Error::Schema)?;
        let source = match (source_id, owner_generation, data_epoch) {
            (None, None, None) => None,
            (Some(id), Some(generation), Some(epoch)) => Some(SourceScope {
                source_id: id.as_str().ok_or(Error::Schema)?.to_owned(),
                owner_generation: uint_in(generation, 1, MAX_SAFE_INT)?,
                data_epoch: uint_in(epoch, 1, MAX_SAFE_INT)?,
            }),
            _ => return Err(Error::Schema),
        };
        let record = Self {
            seq,
            op_id,
            source,
            body,
        };
        record.validate()?;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_type_meta_matches_record_types() {
        let names: Vec<&str> = RECORD_TYPE_META.iter().map(|m| m.name).collect();
        assert_eq!(names.as_slice(), RECORD_TYPES.as_slice());
        for name in RECORD_TYPES {
            let meta = record_type_meta(name).expect("meta exists");
            assert_eq!(meta.name, name);
            assert_eq!(
                !meta.sourced,
                matches!(
                    name,
                    "device.rename" | "device.leave" | "follow.set" | "review.set" | "redacted"
                )
            );
            assert_eq!(meta.appendable, name != "redacted");
            assert_eq!(
                meta.reserve,
                matches!(name, "tombstone" | "purge" | "device.leave")
            );
        }
        assert!(record_type_meta("unknown").is_none());
    }
}
