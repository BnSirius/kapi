//! Outbox queue writes, capacity checks, reads, and unsealed redaction.
use super::{
    class_of_meta, fail, from_i64, group, invalid, is_uuid_v4, line_upper_bound,
    require_transaction, spec, to_i64, AppendOutcome, Batch, BatchLimits, Class, FullReason, Group,
    Limits, NewRecord, OutboxError, OutboxRecord, SourceBinding, Status, Usage, INTENT_OVERFLOW,
    LIMITS_V1, MAX_BATCH_BYTES, MAX_BATCH_RECORDS, MAX_INTENT_BYTES, MAX_INTENT_ENTRIES,
    MAX_LINE_BYTES, MAX_SEQ,
};
use crate::{Conn, Error, Result};
use kapi_model::Utc;
use rusqlite::params;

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
    class: Class,
    bytes: i64,
}
fn prepare(record: &NewRecord<'_>) -> Result<Prepared> {
    if !is_uuid_v4(record.op_id) {
        return invalid("Geçersiz işlem kimliği");
    }
    let Some(meta) = spec(record.record_type) else {
        return invalid("Bilinmeyen kayıt türü");
    };
    if record.version != 1 {
        return invalid("Desteklenmeyen kayıt sürümü");
    }
    match (&record.source, meta.sourced) {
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
    let bytes = line_upper_bound(record.record_type, meta.sourced, payload.len());
    if bytes as u64 > MAX_LINE_BYTES {
        return invalid("Kayıt satırı 64 KiB sınırını aşıyor");
    }
    Ok(Prepared {
        class: class_of_meta(meta),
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
    capacity(group, prepared.class, 1, prepared.bytes as u64, limits).map_err(Error::Outbox)?;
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
            prepared.class.as_str(),
            source_id,
            generation,
            epoch,
            record.payload,
            prepared.bytes,
            record.at.timestamp()
        ],
    )?;
    let counters = match prepared.class {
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
    if prepared.class != Class::Reserve {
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
    if prepared.class != Class::Reserve {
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
