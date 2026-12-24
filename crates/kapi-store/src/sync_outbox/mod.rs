//! Store side of the sync outbox (docs/SENKRON-PROTOKOL.md §3.2, §4, §5, §10.3; roadmap 5.4a).
//!
//! This module is a *foundation*: it owns the durable queue, its budgets and the
//! sealing/ack bookkeeping. It knows nothing about packet crypto, canonical JSON or the
//! record DTOs (`kapi-sync`), and nothing here is called from ingest yet (5.4b).
//!
//! # Contract
//!
//! * **Sync is off until a `sync_group` row exists.** Every write function is then a
//!   no-op returning [`AppendOutcome::Disabled`] / `Ok(())`; the vault behaves exactly
//!   as it did before migration 12.
//! * **Everything runs inside the caller's transaction** ([`crate::Database::transaction`]).
//!   The data mutation, the source cursor and the outbox row commit or roll back together
//!   (§5). The functions refuse to run outside a transaction
//!   ([`OutboxError::NotInTransaction`]): in a `Database::read` every statement would
//!   autocommit and a failure halfway would leave partial state.
//! * `seq` is allocated from `sync_group.next_seq` inside that transaction, so a rollback
//!   gives the number back. `op_id` is chosen by the *caller* (see [`new_op_id`]) and must
//!   be reused when the surrounding transaction is retried; an identical retry is answered
//!   with [`AppendOutcome::Replayed`] and a different content with
//!   [`OutboxError::OpConflict`] (§4).
//! * **Backpressure is explicit.** A full queue is [`OutboxError::Full`]
//!   (`SYNC_QUEUE_FULL`); the caller must propagate it so that its data and cursor roll
//!   back. Nothing is ever dropped or evicted. Only [`append_privacy`] never fails for
//!   capacity: it records the persistent `privacy_sync_blocked` marker instead (§5).
//! * The **payload** is the canonical JSON of the record `body` (opaque to the store); the
//!   other envelope fields (`type, version, source_id, owner_generation, data_epoch,
//!   op_id, seq`) are columns, because `seq` is only known inside the transaction and the
//!   exporter composes `CJ(record)` at sealing time. `bytes` is a conservative upper bound
//!   of that JSONL line (LF included), used for every budget and packet limit.
//!
//! Debug output never contains payload bytes.
use crate::{Conn, Error, Result};
use kapi_model::Utc;
use kapi_sync::canonical::is_uuid;
use kapi_sync::model::{record_type_meta, RecordTypeMeta};
use std::fmt;

mod packets;
mod queue;

pub use packets::{
    ack_through, export_head, mark_all_sealed_published, mark_packet_published,
    mark_packets_published_through, newest_packet, packet_bytes, packet_required_receivers,
    packets_after, published_packet_headers, seal, sealed_packets, verify, ExportHead, PacketHead,
    PublishedPacketHeader, Released, SealedPacket, StoredPacketRow,
};
pub(crate) use queue::{abort_unsealed_commit, record_privacy_block, redact_unsealed};
pub use queue::{
    append, append_privacy, append_privacy_with, append_with, ensure_capacity,
    ensure_capacity_with, head, init_group, is_enabled, next_batch, register_source,
    source_version, status, SourceVersion,
};
#[allow(unused_imports)]
pub(crate) use queue::{resolve_privacy_block, resolve_privacy_block_with};

/// Protocol counters are `1…2^53-1` (§3.1).
const MAX_SEQ: u64 = 9_007_199_254_740_991;
/// One JSONL line including its LF (§3.1).
pub const MAX_LINE_BYTES: u64 = 64 * 1024;
/// Records per packet (§3.1).
pub const MAX_BATCH_RECORDS: u64 = 1024;
/// Plain JSONL bytes per packet (§3.1).
pub const MAX_BATCH_BYTES: u64 = 3 * 1024 * 1024;
/// Canonical header (§3.1: 1…4096 bytes).
const MAX_HEADER_BYTES: usize = 4096;
/// Whole packet (§3.1).
pub const MAX_PACKET_BYTES: usize = 4 * 1024 * 1024;
/// `prev_packet_sha256` of a device's first packet (§3.1).
pub const ZERO_HASH: &str = kapi_sync::canonical::ZERO_SHA256;
const MAX_INTENT_BYTES: usize = 1024;
const MAX_INTENT_ENTRIES: usize = 256;
const INTENT_OVERFLOW: &str = "overflow";

/// Budget class (§5). `Reserve` is the control/deletion reserve ordinary data may not use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Normal,
    Reserve,
}
impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Reserve => "reserve",
        }
    }
    fn parse(text: &str) -> Option<Self> {
        match text {
            "normal" => Some(Self::Normal),
            "reserve" => Some(Self::Reserve),
            _ => None,
        }
    }
}

/// Hard budgets (§5 table). Tests and a future "controlled setting" (§12) can lower or
/// raise them through the `*_with` functions; the plain functions use [`LIMITS_V1`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub normal_records: u64,
    pub normal_bytes: u64,
    pub reserve_records: u64,
    pub reserve_bytes: u64,
    /// Local packet archive; above it new *normal* writes stop, the reserve is kept.
    pub archive_bytes: u64,
}
const LIMITS_V1: Limits = Limits {
    normal_records: 100_000,
    normal_bytes: 512 * 1024 * 1024,
    reserve_records: 10_000,
    reserve_bytes: 64 * 1024 * 1024,
    archive_bytes: 4 * 1024 * 1024 * 1024,
};

/// Why the queue refused a record (the panel shows the counters/quota with it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullReason {
    Records,
    Bytes,
    Archive,
}

/// Outbox contract failures. `Debug` carries only variant names and static text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxError {
    /// `SYNC_QUEUE_FULL`: roll the caller's data and cursor back; retry on the next round.
    Full {
        class: Class,
        reason: FullReason,
    },
    /// `privacy_sync_blocked` is set: ordinary export is stopped (§5).
    PrivacyBlocked,
    /// `next_seq` would pass `2^53-1`: a new sync group is required.
    SeqExhausted,
    Invalid(&'static str),
    UnknownSource,
    /// `owner_generation`/`data_epoch` differ from the registered source version.
    SourceMismatch,
    /// Same `op_id`, different content (`OP_CONFLICT`).
    OpConflict,
    NotInTransaction,
    NotEnabled,
    GroupExists,
    /// A redaction happened between [`next_batch`] and [`seal`]; select again.
    BatchChanged,
    Seal(&'static str),
    Ack(&'static str),
    /// Stored state violates an invariant (never produced by this module's own writes).
    Corrupt(&'static str),
}
impl OutboxError {
    /// Stable machine code (panel/API).
    pub fn code(self) -> &'static str {
        match self {
            Self::Full { .. } => "SYNC_QUEUE_FULL",
            Self::PrivacyBlocked => "SYNC_PRIVACY_BLOCKED",
            Self::SeqExhausted => "SYNC_SEQ_EXHAUSTED",
            Self::Invalid(_) => "SYNC_INVALID_RECORD",
            Self::UnknownSource => "SYNC_UNKNOWN_SOURCE",
            Self::SourceMismatch => "SYNC_SOURCE_MISMATCH",
            Self::OpConflict => "OP_CONFLICT",
            Self::NotInTransaction => "SYNC_NOT_IN_TRANSACTION",
            Self::NotEnabled => "SYNC_NOT_ENABLED",
            Self::GroupExists => "SYNC_GROUP_EXISTS",
            Self::BatchChanged => "SYNC_BATCH_CHANGED",
            Self::Seal(_) => "SYNC_SEAL_REJECTED",
            Self::Ack(_) => "SYNC_ACK_REJECTED",
            Self::Corrupt(_) => "SYNC_OUTBOX_CORRUPT",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Full { .. } => "Senkron kuyruğu dolu",
            Self::PrivacyBlocked => "Senkron ihracı mahremiyet işlemi nedeniyle durdu",
            Self::SeqExhausted => "Senkron sırası tükendi; yeni grup gerekir",
            Self::Invalid(message) | Self::Seal(message) | Self::Ack(message) => message,
            Self::UnknownSource => "Senkron kaynağı kayıtlı değil",
            Self::SourceMismatch => "Kaynak sahiplik nesli veya veri dönemi değişmiş",
            Self::OpConflict => "Aynı işlem kimliği farklı içerikle kullanıldı",
            Self::NotInTransaction => "Senkron kuyruğu yalnız bir işlem içinde yazılır",
            Self::NotEnabled => "Senkron açık değil",
            Self::GroupExists => "Senkron grubu zaten var",
            Self::BatchChanged => "Kuyruk seçimden sonra değişti",
            Self::Corrupt(message) => message,
        }
    }
}
impl fmt::Display for OutboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for OutboxError {}

fn fail<T>(error: OutboxError) -> Result<T> {
    Err(Error::Outbox(error))
}
fn invalid<T>(message: &'static str) -> Result<T> {
    fail(OutboxError::Invalid(message))
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Outbox(OutboxError::Invalid("sayı aralık dışı")))
}
fn from_i64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Outbox(OutboxError::Corrupt("negatif sayaç")))
}

// ---- record types -------------------------------------------------------------------

fn spec(record_type: &str) -> Option<RecordTypeMeta> {
    record_type_meta(record_type).filter(|m| m.appendable)
}
fn class_of_meta(meta: RecordTypeMeta) -> Class {
    if meta.reserve {
        Class::Reserve
    } else {
        Class::Normal
    }
}
/// Budget class of an appendable type (`None`: unknown or not appendable).
pub fn class_of(record_type: &str) -> Option<Class> {
    spec(record_type).map(class_of_meta)
}

/// Conservative size of the JSONL line `CJ({body,data_epoch,op_id,owner_generation,seq,
/// source_id,type,version})+LF` (keys are sorted; numbers counted at 16 digits).
fn line_upper_bound(record_type: &str, sourced: bool, payload_len: usize) -> usize {
    let source_part = if sourced {
        // owner_generation/data_epoch digits + a quoted UUID.
        16 + 16 + 38
    } else {
        4 + 4 + 4
    };
    "{\"body\":".len()
        + payload_len
        + ",\"data_epoch\":".len()
        + ",\"op_id\":\"".len()
        + 36
        + "\",\"owner_generation\":".len()
        + ",\"seq\":".len()
        + 16
        + ",\"source_id\":".len()
        + source_part
        + ",\"type\":\"".len()
        + record_type.len()
        + "\",\"version\":".len()
        + 3
        + "}\n".len()
}

/// Lowercase hyphenated UUIDv4 (§3.1/§4).
pub fn is_uuid_v4(text: &str) -> bool {
    is_uuid(text, Some(4))
}
/// Fresh `op_id` (UUIDv4). Generate it once per logical operation, **outside** any
/// transaction retry loop, and pass the same value on every retry.
pub fn new_op_id() -> Result<String> {
    Ok(kapi_crypto::ids::new_device_id()?)
}

// ---- inputs -------------------------------------------------------------------------

/// Registered source binding carried by a record (§4: `source_id, owner_generation,
/// data_epoch`). Wire generation = local generation + 1 is the caller's mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRef<'a> {
    pub source_id: &'a str,
    pub owner_generation: u64,
    pub data_epoch: u64,
}

/// A record to enqueue. `payload` is the canonical JSON of the record body.
#[derive(Clone, Copy)]
pub struct NewRecord<'a> {
    pub op_id: &'a str,
    pub record_type: &'a str,
    pub version: u32,
    /// `Some` for every type except `device.rename` and `follow.set`, which must pass `None` (§4).
    pub source: Option<SourceRef<'a>>,
    pub payload: &'a [u8],
    pub at: Utc,
}
impl fmt::Debug for NewRecord<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewRecord")
            .field("record_type", &self.record_type)
            .field("payload_bytes", &self.payload.len())
            .finish_non_exhaustive()
    }
}

/// Result of an append.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    /// Sync is not enabled (no `sync_group` row): nothing was written.
    Disabled,
    Appended {
        seq: u64,
    },
    /// The same `op_id` with the same content was already queued (transaction retry).
    Replayed {
        seq: u64,
    },
    /// [`append_privacy`] only: the reserve could not take the record, the persistent
    /// `privacy_sync_blocked` marker was set instead. The local deletion must still commit.
    PrivacyBlocked,
}

// ---- group state --------------------------------------------------------------------

struct Group {
    next_seq: i64,
    normal_records: i64,
    normal_bytes: i64,
    reserve_records: i64,
    reserve_bytes: i64,
    archive_bytes: i64,
    redact_epoch: i64,
    blocked: bool,
    last_sealed_hash: String,
    intent: String,
}
fn group(c: &Conn<'_>) -> Result<Option<Group>> {
    c.one(
        "SELECT next_seq, normal_records, normal_bytes, reserve_records, reserve_bytes, \
         archive_bytes, redact_epoch, privacy_sync_blocked, last_sealed_hash, \
         privacy_blocked_intent FROM sync_group WHERE id = 1",
        [],
        |r| {
            Ok(Group {
                next_seq: r.get(0)?,
                normal_records: r.get(1)?,
                normal_bytes: r.get(2)?,
                reserve_records: r.get(3)?,
                reserve_bytes: r.get(4)?,
                archive_bytes: r.get(5)?,
                redact_epoch: r.get(6)?,
                blocked: r.get::<_, i64>(7)? == 1,
                last_sealed_hash: r.get(8)?,
                intent: r.get(9)?,
            })
        },
    )
}
fn require_transaction(c: &Conn<'_>) -> Result<()> {
    if c.in_transaction() {
        Ok(())
    } else {
        fail(OutboxError::NotInTransaction)
    }
}

// ---- reads --------------------------------------------------------------------------

/// Records/bytes of one class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub records: u64,
    pub bytes: u64,
}
/// Queue counters for the panel, the exporter and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Highest allocated `seq` (0 before the first record).
    pub head: u64,
    pub next_seq: u64,
    /// Unsealed + sealed-but-not-yet-acknowledged records, per class.
    pub normal: Usage,
    pub reserve: Usage,
    pub unsealed: Usage,
    pub oldest_unsealed_at: Option<String>,
    pub archive_bytes: u64,
    pub privacy_sync_blocked: bool,
    /// JSON array of summarized purge intents.
    pub privacy_blocked_intent: String,
    pub last_sealed_hash: String,
}
impl Status {
    /// Queue depth: every record still counted against the budget.
    pub fn depth(&self) -> u64 {
        self.normal.records + self.reserve.records
    }
    pub fn depth_bytes(&self) -> u64 {
        self.normal.bytes + self.reserve.bytes
    }
}

/// Soft per-packet limits (§3.1 target); clamped to the hard maxima.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchLimits {
    pub max_records: u64,
    pub max_bytes: u64,
}
pub const BATCH_LIMITS_V1: BatchLimits = BatchLimits {
    max_records: MAX_BATCH_RECORDS,
    max_bytes: MAX_BATCH_BYTES,
};

/// Source binding of a stored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBinding {
    pub source_id: String,
    pub owner_generation: u64,
    pub data_epoch: u64,
}
/// A stored, unsealed outbox record.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxRecord {
    pub seq: u64,
    pub op_id: String,
    pub record_type: String,
    pub version: u32,
    pub class: Class,
    pub source: Option<SourceBinding>,
    /// Canonical JSON of the record body.
    pub payload: Vec<u8>,
    /// Upper bound of the JSONL line (LF included).
    pub bytes: u64,
    pub created_at: String,
}
impl fmt::Debug for OutboxRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxRecord")
            .field("seq", &self.seq)
            .field("record_type", &self.record_type)
            .field("payload_bytes", &self.payload.len())
            .finish_non_exhaustive()
    }
}
/// A contiguous run of unsealed records starting at the lowest unsealed `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub records: Vec<OutboxRecord>,
    pub total_bytes: u64,
    /// Pass back to [`SealedPacket::batch_redact_epoch`].
    pub redact_epoch: u64,
}
impl Batch {
    pub fn first_seq(&self) -> u64 {
        self.records[0].seq
    }
    pub fn last_seq(&self) -> u64 {
        self.records[self.records.len() - 1].seq
    }
}
