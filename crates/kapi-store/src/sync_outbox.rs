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
//! * **Everything runs inside the caller's transaction** ([`Database::transaction`]).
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
use crate::{device, Conn, Error, Result};
use kapi_model::Utc;
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::fmt;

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
pub const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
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

struct TypeSpec {
    name: &'static str,
    class: Class,
    /// §4: only `device.rename`, `follow.set` and `redacted` have null source fields.
    sourced: bool,
}
/// Appendable record types. `redacted` is produced only by [`redact_unsealed`].
///
/// Reserve = deletion/privacy records.
const TYPES: &[TypeSpec] = &[
    TypeSpec {
        name: "event.put",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "usage.replace",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "snapshot.begin",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "snapshot.chunk",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "snapshot.commit",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "snapshot.abort",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "source_snapshot.put",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "source_snapshot.delete",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "source_snapshot.finish",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "handoff.chunk",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "source.handoff",
        class: Class::Normal,
        sourced: true,
    },
    TypeSpec {
        name: "tombstone",
        class: Class::Reserve,
        sourced: true,
    },
    TypeSpec {
        name: "purge",
        class: Class::Reserve,
        sourced: true,
    },
    TypeSpec {
        name: "device.rename",
        class: Class::Normal,
        sourced: false,
    },
    // K35: a watch-list change; sourceless like `device.rename`.
    TypeSpec {
        name: "follow.set",
        class: Class::Normal,
        sourced: false,
    },
    // K6b: the last record of a leaving member. Reserve class: it must fit even when the
    // ordinary queue is full, otherwise a device with a full queue could never leave.
    TypeSpec {
        name: "device.leave",
        class: Class::Reserve,
        sourced: false,
    },
];
fn spec(record_type: &str) -> Option<&'static TypeSpec> {
    TYPES.iter().find(|t| t.name == record_type)
}
/// Budget class of an appendable type (`None`: unknown or not appendable).
pub fn class_of(record_type: &str) -> Option<Class> {
    spec(record_type).map(|t| t.class)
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

fn is_lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// Lowercase hyphenated UUIDv4 (§3.1/§4).
pub fn is_uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|&i| bytes[i] == b'-')
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && text.bytes().enumerate().all(|(i, b)| {
            [8, 13, 18, 23].contains(&i) || b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
        })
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

/// Whether sync is enabled (a `sync_group` row exists).
pub fn is_enabled(c: &Conn<'_>) -> Result<bool> {
    Ok(
        c.one("SELECT 1 FROM sync_group WHERE id = 1", [], |_| Ok(()))?
            .is_some(),
    )
}

/// Create the singleton group row (`next_seq = 1`). Minimal bootstrap used by the
/// enablement flow (5.5+) and by tests; the real flow also fills control/key state.
pub fn init_group(c: &Conn<'_>, group_id: &str, root_fingerprint: &str, at: Utc) -> Result<()> {
    require_transaction(c)?;
    if group_id.is_empty() || group_id.len() > 128 || root_fingerprint.is_empty() {
        return invalid("Geçersiz senkron grubu");
    }
    if is_enabled(c)? {
        return fail(OutboxError::GroupExists);
    }
    c.execute(
        "INSERT INTO sync_group (id, group_id, root_fingerprint, created_at) VALUES (1, ?, ?, ?)",
        params![group_id, root_fingerprint, at.timestamp()],
    )?;
    Ok(())
}

/// Registered source version (`sync_source_versions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceVersion {
    pub source_id: String,
    pub source: String,
    pub owner_device_id: Option<String>,
    pub owner_generation: u64,
    pub data_epoch: u64,
}
pub fn source_version(c: &Conn<'_>, source_id: &str) -> Result<Option<SourceVersion>> {
    let row = c.one(
        "SELECT source, owner_device_id, owner_generation, data_epoch \
         FROM sync_source_versions WHERE source_id = ?",
        [source_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        },
    )?;
    row.map(|(source, owner_device_id, generation, epoch)| {
        Ok(SourceVersion {
            source_id: source_id.to_owned(),
            source,
            owner_device_id,
            owner_generation: from_i64(generation)?,
            data_epoch: from_i64(epoch)?,
        })
    })
    .transpose()
}
/// Register a source instance or advance its version. `owner_generation` is the **wire**
/// generation (local + 1). Versions never go backwards and the provider name never
/// changes (§2.2: a new account is a new `source_id`).
pub fn register_source(
    c: &Conn<'_>,
    source_id: &str,
    source: &str,
    owner_device_id: Option<&str>,
    owner_generation: u64,
    data_epoch: u64,
) -> Result<()> {
    require_transaction(c)?;
    if !is_uuid_v4(source_id) || source.is_empty() || source.len() > 64 {
        return invalid("Geçersiz kaynak kaydı");
    }
    if owner_generation < 1 || data_epoch < 1 || owner_generation > MAX_SEQ || data_epoch > MAX_SEQ
    {
        return invalid("Geçersiz kaynak sürümü");
    }
    match source_version(c, source_id)? {
        None => {
            c.execute(
                "INSERT INTO sync_source_versions \
                 (source_id, source, owner_device_id, owner_generation, data_epoch) \
                 VALUES (?, ?, ?, ?, ?)",
                params![
                    source_id,
                    source,
                    owner_device_id,
                    to_i64(owner_generation)?,
                    to_i64(data_epoch)?
                ],
            )?;
        }
        Some(current) => {
            if current.source != source
                || owner_generation < current.owner_generation
                || data_epoch < current.data_epoch
            {
                return fail(OutboxError::SourceMismatch);
            }
            c.execute(
                "UPDATE sync_source_versions SET owner_device_id = ?, owner_generation = ?, \
                 data_epoch = ? WHERE source_id = ?",
                params![
                    owner_device_id,
                    to_i64(owner_generation)?,
                    to_i64(data_epoch)?,
                    source_id
                ],
            )?;
        }
    }
    Ok(())
}

// ---- append -------------------------------------------------------------------------

struct Prepared {
    spec: &'static TypeSpec,
    bytes: i64,
}
fn prepare(record: &NewRecord<'_>) -> Result<Prepared> {
    if !is_uuid_v4(record.op_id) {
        return invalid("Geçersiz işlem kimliği");
    }
    let Some(spec) = spec(record.record_type) else {
        return invalid("Bilinmeyen kayıt türü");
    };
    if record.version != 1 {
        return invalid("Desteklenmeyen kayıt sürümü");
    }
    match (&record.source, spec.sourced) {
        (Some(source), true) => {
            if !is_uuid_v4(source.source_id)
                || source.owner_generation < 1
                || source.data_epoch < 1
                || source.owner_generation > MAX_SEQ
                || source.data_epoch > MAX_SEQ
            {
                return invalid("Geçersiz kaynak bağlantısı");
            }
        }
        (None, false) => {}
        _ => return invalid("Kaynak alanları tür ile uyumsuz"),
    }
    let payload = record.payload;
    if payload.len() < 2
        || payload.first() != Some(&b'{')
        || payload.last() != Some(&b'}')
        || std::str::from_utf8(payload).is_err()
    {
        return invalid("Kayıt gövdesi JSON nesnesi olmalı");
    }
    let bytes = line_upper_bound(record.record_type, spec.sourced, payload.len());
    if bytes as u64 > MAX_LINE_BYTES {
        return invalid("Kayıt satırı 64 KiB sınırını aşıyor");
    }
    Ok(Prepared {
        spec,
        bytes: bytes as i64,
    })
}

type StoredOp = (
    i64,
    String,
    i64,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Vec<u8>,
    Option<i64>,
);
/// Existing row with this `op_id`: `Some(seq)` for an identical retry.
fn replayed(c: &Conn<'_>, record: &NewRecord<'_>) -> Result<Option<u64>> {
    let stored: Option<StoredOp> = c.one(
        "SELECT seq, type, version, source_id, owner_generation, data_epoch, payload, \
         sealed_packet_id FROM sync_outbox WHERE op_id = ?",
        [record.op_id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        },
    )?;
    let Some((seq, stored_type, version, source_id, generation, epoch, payload, sealed)) = stored
    else {
        return Ok(None);
    };
    // A redacted row keeps its `op_id` but not its content (§4.7): a retry of the original
    // operation is the same operation.
    if stored_type == "redacted" {
        return Ok(Some(from_i64(seq)?));
    }
    let want = record.source.as_ref();
    let same_source = match (want, source_id.as_deref()) {
        (None, None) => true,
        (Some(w), Some(id)) => {
            w.source_id == id
                && Some(w.owner_generation) == generation.and_then(|g| u64::try_from(g).ok())
                && Some(w.data_epoch) == epoch.and_then(|e| u64::try_from(e).ok())
        }
        _ => false,
    };
    // Sealed rows no longer keep the payload (the packet does); metadata still has to match.
    let same_payload = sealed.is_some() || payload == record.payload;
    if stored_type == record.record_type
        && version == i64::from(record.version)
        && same_source
        && same_payload
    {
        Ok(Some(from_i64(seq)?))
    } else {
        fail(OutboxError::OpConflict)
    }
}

fn check_source(c: &Conn<'_>, record: &NewRecord<'_>) -> Result<()> {
    let Some(want) = &record.source else {
        return Ok(());
    };
    match source_version(c, want.source_id)? {
        None => fail(OutboxError::UnknownSource),
        Some(v)
            if v.owner_generation != want.owner_generation || v.data_epoch != want.data_epoch =>
        {
            fail(OutboxError::SourceMismatch)
        }
        Some(_) => Ok(()),
    }
}

fn usage(group: &Group, class: Class) -> (u64, u64) {
    let (r, b) = match class {
        Class::Normal => (group.normal_records, group.normal_bytes),
        Class::Reserve => (group.reserve_records, group.reserve_bytes),
    };
    (r.max(0) as u64, b.max(0) as u64)
}
fn capacity(
    group: &Group,
    class: Class,
    records: u64,
    bytes: u64,
    limits: &Limits,
) -> std::result::Result<(), OutboxError> {
    if class == Class::Normal {
        if group.blocked {
            return Err(OutboxError::PrivacyBlocked);
        }
        if group.archive_bytes.max(0) as u64 >= limits.archive_bytes {
            return Err(OutboxError::Full {
                class,
                reason: FullReason::Archive,
            });
        }
    }
    let (used_records, used_bytes) = usage(group, class);
    let (max_records, max_bytes) = match class {
        Class::Normal => (limits.normal_records, limits.normal_bytes),
        Class::Reserve => (limits.reserve_records, limits.reserve_bytes),
    };
    if used_records.saturating_add(records) > max_records {
        return Err(OutboxError::Full {
            class,
            reason: FullReason::Records,
        });
    }
    if used_bytes.saturating_add(bytes) > max_bytes {
        return Err(OutboxError::Full {
            class,
            reason: FullReason::Bytes,
        });
    }
    Ok(())
}

/// Check, **without writing**, that `records` more records of `bytes` logical bytes fit
/// (§5: snapshot capacity is verified up front so a generation is never half-queued).
/// `Ok(())` when sync is off.
pub fn ensure_capacity(c: &Conn<'_>, class: Class, records: u64, bytes: u64) -> Result<()> {
    ensure_capacity_with(c, class, records, bytes, &LIMITS_V1)
}
pub fn ensure_capacity_with(
    c: &Conn<'_>,
    class: Class,
    records: u64,
    bytes: u64,
    limits: &Limits,
) -> Result<()> {
    let Some(group) = group(c)? else {
        return Ok(());
    };
    let next = from_i64(group.next_seq)?;
    if next.saturating_add(records.saturating_sub(1)) > MAX_SEQ {
        return fail(OutboxError::SeqExhausted);
    }
    capacity(&group, class, records, bytes, limits).map_err(Error::Outbox)
}

/// Enqueue `record` in the caller's transaction. See the module contract.
pub fn append(c: &Conn<'_>, record: &NewRecord<'_>) -> Result<AppendOutcome> {
    append_with(c, record, &LIMITS_V1)
}
pub fn append_with(c: &Conn<'_>, record: &NewRecord<'_>, limits: &Limits) -> Result<AppendOutcome> {
    require_transaction(c)?;
    let prepared = prepare(record)?;
    let Some(group) = group(c)? else {
        return Ok(AppendOutcome::Disabled);
    };
    insert(c, record, &prepared, &group, limits)
}

fn insert(
    c: &Conn<'_>,
    record: &NewRecord<'_>,
    prepared: &Prepared,
    group: &Group,
    limits: &Limits,
) -> Result<AppendOutcome> {
    if let Some(seq) = replayed(c, record)? {
        return Ok(AppendOutcome::Replayed { seq });
    }
    check_source(c, record)?;
    capacity(group, prepared.spec.class, 1, prepared.bytes as u64, limits)
        .map_err(Error::Outbox)?;
    if group.next_seq as u64 > MAX_SEQ {
        return fail(OutboxError::SeqExhausted);
    }
    let seq = group.next_seq;
    let (source_id, generation, epoch) = match &record.source {
        Some(s) => (
            Some(s.source_id),
            Some(to_i64(s.owner_generation)?),
            Some(to_i64(s.data_epoch)?),
        ),
        None => (None, None, None),
    };
    c.execute(
        "INSERT INTO sync_outbox (seq, op_id, type, version, class, source_id, owner_generation, \
         data_epoch, payload, bytes, sealed_packet_id, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)",
        params![
            seq,
            record.op_id,
            record.record_type,
            record.version,
            prepared.spec.class.as_str(),
            source_id,
            generation,
            epoch,
            record.payload,
            prepared.bytes,
            record.at.timestamp()
        ],
    )?;
    let counters = match prepared.spec.class {
        Class::Normal => {
            "UPDATE sync_group SET next_seq = next_seq + 1, normal_records = normal_records + 1, \
             normal_bytes = normal_bytes + ? WHERE id = 1"
        }
        Class::Reserve => {
            "UPDATE sync_group SET next_seq = next_seq + 1, reserve_records = reserve_records + 1, \
             reserve_bytes = reserve_bytes + ? WHERE id = 1"
        }
    };
    c.execute(counters, [prepared.bytes])?;
    Ok(AppendOutcome::Appended { seq: seq as u64 })
}

/// Enqueue a deletion/privacy record (reserve class) that must **never** fail for
/// capacity (§5). When the reserve (or the sequence space) cannot take it, the
/// persistent `privacy_sync_blocked` marker and a summarized purge intent are stored and
/// [`AppendOutcome::PrivacyBlocked`] is returned: the caller commits its local deletion
/// or fence anyway and must not report the propagation as complete. `summary` is a short
/// non-secret description (≤ 1 KiB, e.g. `purge source=<uuid> to=<UTC>`).
pub fn append_privacy(
    c: &Conn<'_>,
    record: &NewRecord<'_>,
    summary: &str,
) -> Result<AppendOutcome> {
    append_privacy_with(c, record, summary, &LIMITS_V1)
}
pub fn append_privacy_with(
    c: &Conn<'_>,
    record: &NewRecord<'_>,
    summary: &str,
    limits: &Limits,
) -> Result<AppendOutcome> {
    require_transaction(c)?;
    let prepared = prepare(record)?;
    if prepared.spec.class != Class::Reserve {
        return invalid("Mahremiyet kaydı rezerv türünde olmalı");
    }
    let Some(group) = group(c)? else {
        return Ok(AppendOutcome::Disabled);
    };
    match insert(c, record, &prepared, &group, limits) {
        Err(Error::Outbox(OutboxError::Full { .. } | OutboxError::SeqExhausted)) => {
            record_privacy_block(c, summary)?;
            Ok(AppendOutcome::PrivacyBlocked)
        }
        other => other,
    }
}

/// Set the persistent `privacy_sync_blocked` marker and remember `summary` (deduplicated,
/// at most 256 entries; beyond that one `"overflow"` entry stands for "scope unknown,
/// treat as a full-source purge"). No-op when sync is off.
pub(crate) fn record_privacy_block(c: &Conn<'_>, summary: &str) -> Result<()> {
    require_transaction(c)?;
    if summary.is_empty() || summary.len() > MAX_INTENT_BYTES {
        return invalid("Geçersiz purge niyeti özeti");
    }
    let Some(group) = group(c)? else {
        return Ok(());
    };
    let mut intents: Vec<String> = serde_json::from_str(&group.intent)
        .map_err(|_| Error::Outbox(OutboxError::Corrupt("purge niyeti bozuk")))?;
    if !intents.iter().any(|i| i == summary) {
        intents.push(summary.to_owned());
        if intents.len() > MAX_INTENT_ENTRIES {
            intents.truncate(MAX_INTENT_ENTRIES - 1);
            if !intents.iter().any(|i| i == INTENT_OVERFLOW) {
                intents.push(INTENT_OVERFLOW.to_owned());
            }
        }
    }
    c.execute(
        "UPDATE sync_group SET privacy_sync_blocked = 1, privacy_blocked_intent = ? WHERE id = 1",
        [serde_json::to_string(&intents)?],
    )?;
    Ok(())
}

/// Leave the `privacy_sync_blocked` state. Normal export only resumes once the intent is
/// turned into an **owner-authorized fence/record** (§5), so this *requires* a reserve
/// record (`tombstone`/`purge`) that fits now; it is appended and the marker is cleared in
/// one step. Returns the record's `seq`. Errors with [`OutboxError::Invalid`] when no block
/// is set, and with `Full` when the reserve has not drained yet.
#[allow(dead_code)]
pub(crate) fn resolve_privacy_block(c: &Conn<'_>, record: &NewRecord<'_>) -> Result<u64> {
    resolve_privacy_block_with(c, record, &LIMITS_V1)
}
#[allow(dead_code)]
pub(crate) fn resolve_privacy_block_with(
    c: &Conn<'_>,
    record: &NewRecord<'_>,
    limits: &Limits,
) -> Result<u64> {
    require_transaction(c)?;
    let prepared = prepare(record)?;
    if prepared.spec.class != Class::Reserve {
        return invalid("Çözüm kaydı rezerv türünde olmalı");
    }
    let Some(group) = group(c)? else {
        return fail(OutboxError::NotEnabled);
    };
    if !group.blocked {
        return invalid("Mahremiyet bloğu yok");
    }
    let seq = match insert(c, record, &prepared, &group, limits)? {
        AppendOutcome::Appended { seq } | AppendOutcome::Replayed { seq } => seq,
        _ => return invalid("Beklenmeyen sonuç"),
    };
    c.execute(
        "UPDATE sync_group SET privacy_sync_blocked = 0, privacy_blocked_intent = '[]' WHERE id = 1",
        [],
    )?;
    Ok(seq)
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
/// Highest allocated `seq`; `None` when sync is off.
pub fn head(c: &Conn<'_>) -> Result<Option<u64>> {
    group(c)?
        .map(|g| from_i64(g.next_seq).map(|n| n - 1))
        .transpose()
}
/// All counters; `None` when sync is off.
pub fn status(c: &Conn<'_>) -> Result<Option<Status>> {
    let Some(g) = group(c)? else {
        return Ok(None);
    };
    let (records, bytes, oldest) = c
        .one(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0), MIN(created_at) \
         FROM sync_outbox WHERE sealed_packet_id IS NULL",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )?
        .unwrap_or((0, 0, None));
    Ok(Some(Status {
        head: from_i64(g.next_seq)? - 1,
        next_seq: from_i64(g.next_seq)?,
        normal: Usage {
            records: from_i64(g.normal_records)?,
            bytes: from_i64(g.normal_bytes)?,
        },
        reserve: Usage {
            records: from_i64(g.reserve_records)?,
            bytes: from_i64(g.reserve_bytes)?,
        },
        unsealed: Usage {
            records: from_i64(records)?,
            bytes: from_i64(bytes)?,
        },
        oldest_unsealed_at: oldest,
        archive_bytes: from_i64(g.archive_bytes)?,
        privacy_sync_blocked: g.blocked,
        privacy_blocked_intent: g.intent,
        last_sealed_hash: g.last_sealed_hash,
    }))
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

/// The next unsealed batch: the longest prefix of the unsealed queue within `limits`
/// (clamped to ≤ 1024 records and ≤ 3 MiB). It always contains at least one record when
/// the queue is non-empty (a single record is ≤ 64 KiB by construction). `None` when
/// sync is off or nothing is waiting. Read-only.
pub fn next_batch(c: &Conn<'_>, limits: &BatchLimits) -> Result<Option<Batch>> {
    let Some(g) = group(c)? else {
        return Ok(None);
    };
    let max_records = limits.max_records.clamp(1, MAX_BATCH_RECORDS);
    let max_bytes = limits.max_bytes.clamp(1, MAX_BATCH_BYTES);
    // Sizes first: a 1024-record batch of 64 KiB lines must not be loaded to be sized.
    let sizes: Vec<(i64, i64)> = c.all(
        "SELECT seq, bytes FROM sync_outbox WHERE sealed_packet_id IS NULL ORDER BY seq LIMIT ?",
        [to_i64(max_records)?],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some(&(first, _)) = sizes.first() else {
        return Ok(None);
    };
    let (mut count, mut total) = (0u64, 0u64);
    for (offset, &(seq, bytes)) in sizes.iter().enumerate() {
        if seq != first + offset as i64 {
            return fail(OutboxError::Corrupt("outbox sırasında boşluk"));
        }
        let bytes = from_i64(bytes)?;
        if count > 0 && total + bytes > max_bytes {
            break;
        }
        count += 1;
        total += bytes;
    }
    let last = first + count as i64 - 1;
    let records = c.all(
        "SELECT seq, op_id, type, version, class, source_id, owner_generation, data_epoch, \
         payload, bytes, created_at FROM sync_outbox WHERE seq BETWEEN ? AND ? ORDER BY seq",
        [first, last],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Vec<u8>>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, String>(10)?,
            ))
        },
    )?;
    let corrupt = || Error::Outbox(OutboxError::Corrupt("outbox satırı bozuk"));
    let records = records
        .into_iter()
        .map(
            |(
                seq,
                op_id,
                record_type,
                version,
                class,
                source,
                generation,
                epoch,
                payload,
                bytes,
                created_at,
            )| {
                let source = match (source, generation, epoch) {
                    (Some(source_id), Some(g), Some(e)) => Some(SourceBinding {
                        source_id,
                        owner_generation: from_i64(g)?,
                        data_epoch: from_i64(e)?,
                    }),
                    (None, None, None) => None,
                    _ => return Err(corrupt()),
                };
                Ok(OutboxRecord {
                    seq: from_i64(seq)?,
                    op_id,
                    record_type,
                    version: u32::try_from(version).map_err(|_| corrupt())?,
                    class: Class::parse(&class).ok_or_else(corrupt)?,
                    source,
                    payload,
                    bytes: from_i64(bytes)?,
                    created_at,
                })
            },
        )
        .collect::<Result<Vec<_>>>()?;
    if records.len() as u64 != count {
        return fail(OutboxError::Corrupt("outbox sırasında boşluk"));
    }
    Ok(Some(Batch {
        records,
        total_bytes: total,
        redact_epoch: from_i64(g.redact_epoch)?,
    }))
}

// ---- redaction (§4.7, §5) -------------------------------------------------------------

/// Turn an **unsealed** record into `redacted` with an empty body, keeping its `seq` and
/// `op_id` (the current sender store rule/pause no longer allows the content). Returns
/// `false` for a sealed record (a sealed packet is immutable history) or a `seq` that is
/// no longer queued, `true` once the record is (or already was) redacted. Bumps the
/// redaction epoch so a batch selected earlier cannot be sealed with stale content.
pub(crate) fn redact_unsealed(c: &Conn<'_>, seq: u64) -> Result<bool> {
    require_transaction(c)?;
    if group(c)?.is_none() {
        return Ok(false);
    }
    let row: Option<(String, String, i64, Option<i64>)> = c.one(
        "SELECT type, class, bytes, sealed_packet_id FROM sync_outbox WHERE seq = ?",
        [to_i64(seq)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let Some((record_type, class, bytes, sealed)) = row else {
        return Ok(false);
    };
    if sealed.is_some() {
        return Ok(false);
    }
    if record_type == "redacted" {
        return Ok(true);
    }
    let class = Class::parse(&class).ok_or(Error::Outbox(OutboxError::Corrupt("sınıf bozuk")))?;
    let new_bytes = line_upper_bound("redacted", false, 2) as i64;
    c.execute(
        "UPDATE sync_outbox SET type = 'redacted', version = 1, source_id = NULL, \
         owner_generation = NULL, data_epoch = NULL, payload = x'7b7d', bytes = ? WHERE seq = ?",
        params![new_bytes, to_i64(seq)?],
    )?;
    let counters = match class {
        Class::Normal => {
            "UPDATE sync_group SET normal_bytes = normal_bytes - ?, redact_epoch = redact_epoch + 1 WHERE id = 1"
        }
        Class::Reserve => {
            "UPDATE sync_group SET reserve_bytes = reserve_bytes - ?, redact_epoch = redact_epoch + 1 WHERE id = 1"
        }
    };
    c.execute(counters, [bytes - new_bytes])?;
    Ok(true)
}

/// Convert an **unsealed** `snapshot.commit` in place (same `seq`, `op_id` and source
/// binding) into a `snapshot.abort` carrying `payload` (canonical body bytes, §5: a
/// filtered Super Productivity generation is aborted, never edited). Returns `false` for a
/// sealed record, a missing `seq`, or a record that is not a `snapshot.commit`. Counters
/// follow the byte change and the redaction epoch is bumped like [`redact_unsealed`].
pub(crate) fn abort_unsealed_commit(c: &Conn<'_>, seq: u64, payload: &[u8]) -> Result<bool> {
    require_transaction(c)?;
    if group(c)?.is_none() {
        return Ok(false);
    }
    let row: Option<(String, i64, Option<i64>)> = c.one(
        "SELECT type, bytes, sealed_packet_id FROM sync_outbox WHERE seq = ?",
        [to_i64(seq)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let Some((record_type, bytes, sealed)) = row else {
        return Ok(false);
    };
    if sealed.is_some() || record_type != "snapshot.commit" {
        return Ok(false);
    }
    let new_bytes = line_upper_bound("snapshot.abort", true, payload.len()) as i64;
    // Both types are normal class; the commit's queue accounting stays in that class.
    c.execute(
        "UPDATE sync_outbox SET type = 'snapshot.abort', payload = ?, bytes = ? WHERE seq = ?",
        params![payload, new_bytes, to_i64(seq)?],
    )?;
    c.execute(
        "UPDATE sync_group SET normal_bytes = normal_bytes - ?, redact_epoch = redact_epoch + 1 \
         WHERE id = 1",
        [bytes - new_bytes],
    )?;
    Ok(true)
}

// ---- sealing and acknowledgement ------------------------------------------------------

/// A finished packet to persist (§3.2: bytes and range are committed to SQLCipher
/// **before** any file is written). The store verifies range, chain and hash; it does not
/// parse the header or open the ciphertext.
#[derive(Clone, Copy)]
pub struct SealedPacket<'a> {
    pub first_seq: u64,
    pub last_seq: u64,
    /// `SHA256(F)` of `packet`, lowercase hex.
    pub hash: &'a str,
    /// Previous packet hash of this device ([`ZERO_HASH`] for the first one).
    pub prev_hash: &'a str,
    /// Canonical header bytes (1…4096).
    pub header: &'a [u8],
    /// Exact packet bytes `F` (≤ 4 MiB).
    pub packet: &'a [u8],
    /// JSON array of receiver ids whose ACK is needed before the records are released.
    pub required_receivers_json: &'a str,
    /// [`Batch::redact_epoch`] of the batch the packet was built from.
    pub batch_redact_epoch: u64,
    pub at: Utc,
}
impl fmt::Debug for SealedPacket<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedPacket")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .finish_non_exhaustive()
    }
}
fn reject<T>(message: &'static str) -> Result<T> {
    fail(OutboxError::Seal(message))
}

/// Persist `packet` and mark its records sealed (`sealed_packet_id = first_seq`), in one
/// step inside the caller's transaction. Verified: the range is exactly the lowest
/// unsealed run; ≤ 1024 records and ≤ 3 MiB; chain (`prev_hash` equals the group's last
/// sealed hash); `hash = SHA256(packet)`; no redaction since the batch; ranges never
/// overlap (also a table trigger). Sealed records drop their payload (the packet holds the
/// exact bytes) but keep `bytes`, so they stay counted until [`ack_through`].
pub fn seal(c: &Conn<'_>, packet: &SealedPacket<'_>) -> Result<()> {
    require_transaction(c)?;
    let Some(g) = group(c)? else {
        return fail(OutboxError::NotEnabled);
    };
    if g.redact_epoch != to_i64(packet.batch_redact_epoch)? {
        return fail(OutboxError::BatchChanged);
    }
    if packet.first_seq < 1 || packet.last_seq < packet.first_seq || packet.last_seq > MAX_SEQ {
        return reject("Geçersiz paket aralığı");
    }
    if !is_lower_hex(packet.hash, 64) || !is_lower_hex(packet.prev_hash, 64) {
        return reject("Geçersiz paket özeti");
    }
    if packet.header.is_empty() || packet.header.len() > MAX_HEADER_BYTES {
        return reject("Geçersiz paket başlığı");
    }
    if packet.packet.is_empty() || packet.packet.len() > MAX_PACKET_BYTES {
        return reject("Geçersiz paket boyutu");
    }
    if hex::encode(Sha256::digest(packet.packet)) != packet.hash {
        return reject("Paket özeti baytlarla uyuşmuyor");
    }
    if packet.prev_hash != g.last_sealed_hash {
        return reject("Paket zinciri kopuk");
    }
    if serde_json::from_str::<Vec<String>>(packet.required_receivers_json).is_err() {
        return reject("Geçersiz alıcı listesi");
    }
    let lowest: Option<i64> = c
        .one(
            "SELECT MIN(seq) FROM sync_outbox WHERE sealed_packet_id IS NULL",
            [],
            |r| r.get(0),
        )?
        .flatten();
    if lowest != Some(to_i64(packet.first_seq)?) {
        return reject("Paket en eski mühürsüz kayıttan başlamıyor");
    }
    let wanted = packet.last_seq - packet.first_seq + 1;
    let (count, bytes) = c
        .one(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox \
             WHERE seq BETWEEN ? AND ? AND sealed_packet_id IS NULL",
            [to_i64(packet.first_seq)?, to_i64(packet.last_seq)?],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?
        .unwrap_or((0, 0));
    if from_i64(count)? != wanted {
        return reject("Paket aralığında mühürsüz olmayan veya eksik kayıt var");
    }
    if wanted > MAX_BATCH_RECORDS || from_i64(bytes)? > MAX_BATCH_BYTES {
        return reject("Paket kayıt/bayt sınırını aşıyor");
    }
    let author = device::device_id_in(c)?;
    c.execute(
        "INSERT INTO sync_packets (author, first_seq, last_seq, hash, prev_hash, header, packet, \
         publication_state, required_receivers, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'sealed', ?, ?)",
        params![
            author,
            to_i64(packet.first_seq)?,
            to_i64(packet.last_seq)?,
            packet.hash,
            packet.prev_hash,
            packet.header,
            packet.packet,
            packet.required_receivers_json,
            packet.at.timestamp()
        ],
    )?;
    c.execute(
        "UPDATE sync_outbox SET sealed_packet_id = ?, payload = x'' WHERE seq BETWEEN ? AND ?",
        [
            to_i64(packet.first_seq)?,
            to_i64(packet.first_seq)?,
            to_i64(packet.last_seq)?,
        ],
    )?;
    c.execute(
        "UPDATE sync_group SET last_sealed_hash = ?, archive_bytes = archive_bytes + ? WHERE id = 1",
        params![packet.hash, packet.packet.len() as i64],
    )?;
    Ok(())
}

/// What an acknowledgement released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Released {
    pub normal: Usage,
    pub reserve: Usage,
}

/// Release every sealed record up to `through_seq` once **all required receivers** have
/// acknowledged (§5: the caller decides that; receipts live in a later step). `through_seq`
/// must be the `last_seq` of one of this device's sealed packets. The packets themselves
/// stay in the archive (they are the history and the retry source). Replaying an
/// already-applied acknowledgement releases nothing.
pub fn ack_through(c: &Conn<'_>, through_seq: u64) -> Result<Released> {
    require_transaction(c)?;
    if group(c)?.is_none() {
        return fail(OutboxError::NotEnabled);
    }
    let author = device::device_id_in(c)?;
    let boundary = c
        .one(
            "SELECT 1 FROM sync_packets WHERE author = ? AND last_seq = ?",
            params![author, to_i64(through_seq)?],
            |_| Ok(()),
        )?
        .is_some();
    if !boundary {
        return fail(OutboxError::Ack("Onay bir paket sınırında değil"));
    }
    if c.one(
        "SELECT 1 FROM sync_outbox WHERE seq <= ? AND sealed_packet_id IS NULL LIMIT 1",
        [to_i64(through_seq)?],
        |_| Ok(()),
    )?
    .is_some()
    {
        return fail(OutboxError::Ack("Mühürsüz kayıt onaylanamaz"));
    }
    let rows: Vec<(String, i64, i64)> = c.all(
        "SELECT class, COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox WHERE seq <= ? GROUP BY class",
        [to_i64(through_seq)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut released = Released::default();
    for (class, records, bytes) in rows {
        let usage = Usage {
            records: from_i64(records)?,
            bytes: from_i64(bytes)?,
        };
        match Class::parse(&class) {
            Some(Class::Normal) => released.normal = usage,
            Some(Class::Reserve) => released.reserve = usage,
            None => return fail(OutboxError::Corrupt("sınıf bozuk")),
        }
    }
    c.execute(
        "DELETE FROM sync_outbox WHERE seq <= ?",
        [to_i64(through_seq)?],
    )?;
    c.execute(
        "UPDATE sync_group SET normal_records = normal_records - ?, normal_bytes = normal_bytes - ?, \
         reserve_records = reserve_records - ?, reserve_bytes = reserve_bytes - ? WHERE id = 1",
        [
            to_i64(released.normal.records)?,
            to_i64(released.normal.bytes)?,
            to_i64(released.reserve.records)?,
            to_i64(released.reserve.bytes)?,
        ],
    )?;
    Ok(released)
}

// ---- invariants -----------------------------------------------------------------------

/// Recompute the counters and structural invariants from the tables and fail with
/// [`OutboxError::Corrupt`] on any drift: counters equal the rows, queued `seq`s are
/// contiguous and below `next_seq`, sealed rows form a prefix, sealed ranges are covered by
/// non-overlapping packets, `archive_bytes` equals the stored packet bytes. `Ok(())` when
/// sync is off. Used by tests and the future `doctor`; read-only.
pub fn verify(c: &Conn<'_>) -> Result<()> {
    let Some(g) = group(c)? else {
        return Ok(());
    };
    let corrupt = |m| fail(OutboxError::Corrupt(m));
    for class in [Class::Normal, Class::Reserve] {
        let (records, bytes) = c
            .one(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_outbox WHERE class = ?",
                [class.as_str()],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?
            .unwrap_or((0, 0));
        let expected = match class {
            Class::Normal => (g.normal_records, g.normal_bytes),
            Class::Reserve => (g.reserve_records, g.reserve_bytes),
        };
        if (records, bytes) != expected {
            return corrupt("sayaçlar satırlarla uyuşmuyor");
        }
    }
    let (min, max, count): (Option<i64>, Option<i64>, i64) = c
        .one(
            "SELECT MIN(seq), MAX(seq), COUNT(*) FROM sync_outbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
        .unwrap_or((None, None, 0));
    if let (Some(min), Some(max)) = (min, max) {
        if max - min + 1 != count || max >= g.next_seq || min < 1 {
            return corrupt("outbox sırası kesintisiz değil");
        }
    }
    let unsealed_before_sealed = c
        .one(
            "SELECT 1 FROM sync_outbox a JOIN sync_outbox b ON a.seq < b.seq \
             WHERE a.sealed_packet_id IS NULL AND b.sealed_packet_id IS NOT NULL LIMIT 1",
            [],
            |_| Ok(()),
        )?
        .is_some();
    if unsealed_before_sealed {
        return corrupt("mühürlü kayıtlar önek oluşturmuyor");
    }
    let uncovered = c
        .one(
            "SELECT 1 FROM sync_outbox o WHERE o.sealed_packet_id IS NOT NULL AND NOT EXISTS \
             (SELECT 1 FROM sync_packets p WHERE p.first_seq = o.sealed_packet_id \
              AND o.seq BETWEEN p.first_seq AND p.last_seq) LIMIT 1",
            [],
            |_| Ok(()),
        )?
        .is_some();
    if uncovered {
        return corrupt("mühürlü kayıt pakete bağlı değil");
    }
    let archive: i64 = c
        .one(
            "SELECT COALESCE(SUM(length(packet)), 0) FROM sync_packets",
            [],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    if archive != g.archive_bytes {
        return corrupt("arşiv sayacı paketlerle uyuşmuyor");
    }
    Ok(())
}

// ---- packet archive queries & publication state ---------------------------------------

/// Group-level sealing counters needed by the exporter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportHead {
    pub group_id: String,
    pub control_revision: i64,
    pub key_epoch: i64,
    pub last_sealed_hash: String,
}

/// Highest sequence and hash of an author's stored packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketHead {
    pub last_seq: u64,
    pub hash: String,
}

/// Stored packet row from `sync_packets` (debug output omits packet bytes).
#[derive(Clone, PartialEq, Eq)]
pub struct StoredPacketRow {
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: String,
    pub packet: Vec<u8>,
}
impl fmt::Debug for StoredPacketRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredPacketRow")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .field("packet_bytes", &self.packet.len())
            .finish_non_exhaustive()
    }
}

/// Published packet metadata and canonical header bytes for folder integrity re-checks.
#[derive(Clone, PartialEq, Eq)]
pub struct PublishedPacketHeader {
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: String,
    pub header: Vec<u8>,
}
impl fmt::Debug for PublishedPacketHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublishedPacketHeader")
            .field("first_seq", &self.first_seq)
            .field("last_seq", &self.last_seq)
            .field("header_bytes", &self.header.len())
            .finish_non_exhaustive()
    }
}

fn map_stored_packet_row(
    (first_seq, last_seq, hash, packet): (i64, i64, String, Vec<u8>),
) -> Result<StoredPacketRow> {
    Ok(StoredPacketRow {
        first_seq: from_i64(first_seq)?,
        last_seq: from_i64(last_seq)?,
        hash,
        packet,
    })
}

/// Group header needed to seal the next packet; `None` when sync is off.
pub fn export_head(c: &Conn<'_>) -> Result<Option<ExportHead>> {
    c.one(
        "SELECT group_id, control_revision, key_epoch, last_sealed_hash FROM sync_group WHERE id = 1",
        [],
        |r| {
            Ok(ExportHead {
                group_id: r.get(0)?,
                control_revision: r.get(1)?,
                key_epoch: r.get(2)?,
                last_sealed_hash: r.get(3)?,
            })
        },
    )
}

/// Newest packet sealed by `author`, if any.
pub fn newest_packet(c: &Conn<'_>, author: &str) -> Result<Option<PacketHead>> {
    let row = c.one(
        "SELECT last_seq, hash FROM sync_packets WHERE author = ? ORDER BY first_seq DESC LIMIT 1",
        [author],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    row.map(|(last_seq, hash)| {
        Ok(PacketHead {
            last_seq: from_i64(last_seq)?,
            hash,
        })
    })
    .transpose()
}

/// Every `sealed` (not yet published) packet of `author`, in sequence order.
pub fn sealed_packets(c: &Conn<'_>, author: &str) -> Result<Vec<StoredPacketRow>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, packet FROM sync_packets \
         WHERE author = ? AND publication_state = 'sealed' ORDER BY first_seq",
        [author],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    rows.into_iter().map(map_stored_packet_row).collect()
}

/// Up to `limit` packets of `author` whose `last_seq > after_last_seq`, oldest first.
pub fn packets_after(
    c: &Conn<'_>,
    author: &str,
    after_last_seq: u64,
    limit: usize,
) -> Result<Vec<StoredPacketRow>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, packet FROM sync_packets \
         WHERE author = ?1 AND last_seq > ?2 ORDER BY first_seq LIMIT ?3",
        params![author, to_i64(after_last_seq)?, to_i64(limit as u64)?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    rows.into_iter().map(map_stored_packet_row).collect()
}

/// Headers of all `published` packets of `author`, in sequence order.
pub fn published_packet_headers(c: &Conn<'_>, author: &str) -> Result<Vec<PublishedPacketHeader>> {
    let rows = c.all(
        "SELECT first_seq, last_seq, hash, header FROM sync_packets \
         WHERE author = ? AND publication_state = 'published' ORDER BY first_seq",
        [author],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(first, last, hash, header)| {
            Ok(PublishedPacketHeader {
                first_seq: from_i64(first)?,
                last_seq: from_i64(last)?,
                hash,
                header,
            })
        })
        .collect()
}

/// Exact stored bytes of `author`'s packet starting at `first_seq`.
pub fn packet_bytes(c: &Conn<'_>, author: &str, first_seq: u64) -> Result<Option<Vec<u8>>> {
    c.one(
        "SELECT packet FROM sync_packets WHERE author = ? AND first_seq = ?",
        params![author, to_i64(first_seq)?],
        |r| r.get(0),
    )
}

/// `(last_seq, required_receivers_json)` for all packets of `author` in sequence order.
pub fn packet_required_receivers(c: &Conn<'_>, author: &str) -> Result<Vec<(u64, String)>> {
    let rows = c.all(
        "SELECT last_seq, required_receivers FROM sync_packets WHERE author = ? ORDER BY first_seq",
        [author],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    rows.into_iter()
        .map(|(last, receivers)| Ok((from_i64(last)?, receivers)))
        .collect()
}

/// Mark one packet of `author` as `published`. Must run inside a transaction.
pub fn mark_packet_published(c: &Conn<'_>, author: &str, first_seq: u64, hash: &str) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ?1 AND first_seq = ?2 AND hash = ?3",
        params![author, to_i64(first_seq)?, hash],
    )?;
    Ok(())
}

/// Mark every `sealed` packet of `author` as `published`. Must run inside a transaction.
pub fn mark_all_sealed_published(c: &Conn<'_>, author: &str) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ? AND publication_state = 'sealed'",
        [author],
    )?;
    Ok(())
}

/// Mark every packet of `author` with `last_seq <= through_seq` as `published`.
/// Must run inside a transaction.
pub fn mark_packets_published_through(c: &Conn<'_>, author: &str, through_seq: u64) -> Result<()> {
    require_transaction(c)?;
    c.execute(
        "UPDATE sync_packets SET publication_state = 'published' \
         WHERE author = ?1 AND last_seq <= ?2",
        params![author, to_i64(through_seq)?],
    )?;
    Ok(())
}
