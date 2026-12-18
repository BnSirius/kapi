//! Remote record application (SENKRON-PROTOKOL §4, §6 step 7).
//!
//! Everything here runs inside the importer's single `Origin::Remote` transaction: any `Err`
//! rolls the whole packet back, and `Origin::Remote` + `in_transaction()` are enforced at
//! entry so imported records can never be re-exported to the local outbox or committed
//! partially.
//!
//! The receiver's own rules always win over the sender: pause, never-store rules and the
//! 24 h future rule turn a record into `filtered` (consumed, nothing stored); tombstones
//! and purge fences are checked first and are permanent.
use crate::sync_import::{self as policy, EventWrite};
use crate::sync_outbox::OutboxError;
use crate::{Conn, Error, Origin, Result as StoreResult};
use kapi_model::{
    normalize, Event, EventType, ProductivityDay, ProductivityTask, Source, UsageKind, Utc,
};
use kapi_sync::canonical::{cj, parse_strict};
use kapi_sync::model::{
    assemble_cursor, verify_snapshot, Body, EventPut, HandoffChunk, Purge, Record, SnapshotAbort,
    SnapshotBegin, SnapshotChunk, SnapshotCommit, SnapshotItemKind, SourceHandoff,
    SourceSnapshotDelete, SourceSnapshotFinish, SourceSnapshotPut, Target, Tombstone, UsageReplace,
};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Per-source-total and per-device active SP generations / total staging (§4.3).
const MAX_ACTIVE_SNAPSHOTS: i64 = 4;
const MAX_STAGING_BYTES: i64 = 128 << 20;
/// Handoff cursors staged at once (§4.6).
const MAX_STAGED_HANDOFFS: i64 = 4;
/// Of those, at most this many may belong to one old owner (its `from_device_id`): one
/// device that never finishes its handoffs cannot take every slot (A.6).
const MAX_STAGED_HANDOFFS_PER_DEVICE: usize = 2;

pub const SP: &str = "superproductivity";
pub const AW: &str = "activitywatch";

/// Snapshot kinds each provider may send through `source_snapshot.*` (§4.4).
pub fn snapshot_kinds(provider: &str) -> &'static [&'static str] {
    match provider {
        "trakt" => &["watchlist", "progress"],
        "hardcover" => &["book", "book_read"],
        _ => &[],
    }
}

/// Verified trust view needed while applying remote records.
#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub provider: String,
}

#[derive(Debug, Clone)]
pub struct GenerationOwnerInfo {
    pub device_id: String,
    pub last_seq: Option<u64>,
}

/// Read-only trust lookups required by [`apply_record`].
pub trait RemoteTrust {
    fn source(&self, source_id: &str) -> Option<SourceInfo>;
    fn generation_owner(&self, source_id: &str, generation: u64) -> Option<GenerationOwnerInfo>;
    fn handoff_grant_from(&self, handoff_id: &str) -> Option<String>;
    fn is_handoff_from_revoked(&self, handoff_id: &str) -> bool;
}

/// Application failure inside an `Origin::Remote` transaction.
#[derive(Debug)]
pub enum ApplyError {
    Store(Error),
    Sync(kapi_sync::Error),
    Unauthorized,
    OpConflict,
    EventConflict,
    SnapshotConflict,
    HandoffConflict,
    PurgeConflict,
    Quota,
}
impl From<Error> for ApplyError {
    fn from(e: Error) -> Self {
        Self::Store(e)
    }
}
impl From<kapi_sync::Error> for ApplyError {
    fn from(e: kapi_sync::Error) -> Self {
        Self::Sync(e)
    }
}
pub type ApplyResult<T> = std::result::Result<T, ApplyError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpResult {
    Applied,
    Filtered,
    Staged,
    Redacted,
}
impl OpResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Filtered => "filtered",
            Self::Staged => "staged",
            Self::Redacted => "redacted",
        }
    }
}

pub struct ApplyCtx<'a> {
    pub author: &'a str,
    pub now: Utc,
    /// A privacy pause is active right now.
    pub paused: bool,
    pub rules: Vec<(String, String)>,
    pub trust: &'a dyn RemoteTrust,
}
impl<'a> ApplyCtx<'a> {
    /// Load the receiver's current pause status and never-store rules inside `c`'s transaction.
    pub fn load(
        c: &Conn<'_>,
        author: &'a str,
        now: Utc,
        trust: &'a dyn RemoteTrust,
    ) -> StoreResult<Self> {
        Ok(Self {
            author,
            now,
            paused: policy::paused(c, now)?,
            rules: policy::store_rules(c)?,
            trust,
        })
    }
}

/// Identity of the record's source for the duration of one apply.
struct Sc<'a> {
    id: &'a str,
    provider: &'a str,
    gen: u64,
    epoch: u64,
    seq: u64,
}

fn require_remote_tx(c: &Conn<'_>) -> StoreResult<()> {
    if !c.in_transaction() {
        return Err(Error::Outbox(OutboxError::NotInTransaction));
    }
    if c.origin() != Origin::Remote {
        return Err(Error::Value("SYNC_REMOTE_ORIGIN_REQUIRED".into()));
    }
    Ok(())
}

fn schema() -> ApplyError {
    ApplyError::Sync(kapi_sync::Error::Schema)
}
fn i(n: u64) -> i64 {
    n as i64
}

fn payload_hash(record: &Record) -> ApplyResult<String> {
    let mut value = record.to_value();
    value["seq"] = Value::from(0);
    Ok(hex::encode(Sha256::digest(cj(&value)?)))
}

/// Apply one already-authorized record inside an `Origin::Remote` transaction.
/// A repeated `op_id` is a no-op when the content is identical (also after a policy drop)
/// and `OpConflict` otherwise.
pub fn apply_record(c: &Conn<'_>, ctx: &ApplyCtx<'_>, record: &Record) -> ApplyResult<()> {
    require_remote_tx(c)?;
    let hash = payload_hash(record)?;
    let known = c.one(
        "SELECT payload_hash FROM sync_operations WHERE op_id = ?",
        [&record.op_id],
        |r| r.get::<_, String>(0),
    )?;
    if let Some(previous) = known {
        return if previous == hash {
            Ok(())
        } else {
            Err(ApplyError::OpConflict)
        };
    }
    let result = dispatch(c, ctx, record)?;
    c.execute(
        "INSERT INTO sync_operations (author, seq, op_id, payload_hash, result) \
         VALUES (?, ?, ?, ?, ?)",
        params![
            ctx.author,
            i(record.seq),
            record.op_id,
            hash,
            result.as_str()
        ],
    )?;
    Ok(())
}

fn dispatch(c: &Conn<'_>, ctx: &ApplyCtx<'_>, record: &Record) -> ApplyResult<OpResult> {
    match &record.body {
        Body::Redacted(_) => return Ok(OpResult::Redacted),
        Body::DeviceRename(rename) => return device_rename(c, ctx, record.seq, &rename.name),
        Body::FollowSet(set) => {
            // K35: per-title last-writer-wins inside the follows document; a full list drops
            // the change instead of failing the packet.
            crate::follows::apply_remote(c, set, ctx.author)?;
            return Ok(OpResult::Applied);
        }
        Body::DeviceLeave(_) => {
            crate::sync_leave::note_left(c, ctx.author, record.seq, ctx.now)?;
            return Ok(OpResult::Applied);
        }
        _ => {}
    }
    let scope = record.source.as_ref().ok_or_else(schema)?;
    let source = ctx
        .trust
        .source(&scope.source_id)
        .ok_or(ApplyError::Unauthorized)?;
    let sc = Sc {
        id: &scope.source_id,
        provider: &source.provider,
        gen: scope.owner_generation,
        epoch: scope.data_epoch,
        seq: record.seq,
    };
    match &record.body {
        Body::EventPut(b) => event_put(c, ctx, &sc, b),
        Body::UsageReplace(b) => usage_replace(c, ctx, &sc, b),
        Body::SnapshotBegin(b) => sp_begin(c, ctx, &sc, b),
        Body::SnapshotChunk(b) => sp_chunk(c, ctx, &sc, b),
        Body::SnapshotCommit(b) => sp_commit(c, ctx, &sc, b),
        Body::SnapshotAbort(b) => sp_abort(c, &sc, b),
        Body::SourceSnapshotPut(b) => snapshot_put(c, ctx, &sc, b),
        Body::SourceSnapshotDelete(b) => snapshot_delete(c, ctx, &sc, b),
        Body::SourceSnapshotFinish(b) => snapshot_finish(c, ctx, &sc, b),
        Body::Tombstone(b) => tombstone(c, ctx, &sc, b),
        Body::Purge(b) => {
            let hash = hex::encode(Sha256::digest(cj(&b.to_value())?));
            let owner = ctx
                .trust
                .generation_owner(sc.id, sc.gen)
                .map(|o| o.device_id);
            purge(
                c,
                ctx.now,
                sc.id,
                sc.provider,
                owner.as_deref(),
                b,
                &hash,
                Some((ctx.author, sc.seq)),
            )
        }
        Body::HandoffChunk(b) => handoff_chunk(c, ctx, b),
        Body::SourceHandoff(b) => handoff(c, ctx, &sc, b),
        Body::DeviceRename(_) | Body::DeviceLeave(_) | Body::FollowSet(_) | Body::Redacted(_) => {
            Err(schema())
        }
    }
}

// ---- shared tables -----------------------------------------------------------------

fn tombstoned(c: &Conn<'_>, source_id: &str, entity: &str, key: &str) -> ApplyResult<bool> {
    Ok(c.one(
        "SELECT 1 FROM sync_tombstones WHERE source_id = ? AND entity = ? AND key = ?",
        [source_id, entity, key],
        |_| Ok(()),
    )?
    .is_some())
}

fn put_tombstone(
    c: &Conn<'_>,
    now: Utc,
    origin: Option<(&str, u64, u64)>,
    source_id: &str,
    entity: &str,
    key: &str,
    authorization: Option<&str>,
) -> ApplyResult<()> {
    // `(author, seq, owner_generation)`; a control-originated purge has none.
    let (author, seq, gen) = origin.unwrap_or(("", 0, 0));
    c.execute_cached(
        "INSERT OR IGNORE INTO sync_tombstones (source_id, entity, key, author, seq, \
         owner_generation, authorization, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            source_id,
            entity,
            key,
            author,
            i(seq),
            i(gen),
            authorization,
            now.timestamp()
        ],
    )?;
    Ok(())
}

/// A newer `(owner_generation, seq)` was already applied for this entity.
fn stale(c: &Conn<'_>, sc: &Sc<'_>, entity: &str, key: &str) -> ApplyResult<bool> {
    let row = c.one(
        "SELECT owner_generation, seq FROM sync_entity_versions \
         WHERE source_id = ? AND entity = ? AND key = ?",
        [sc.id, entity, key],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    Ok(row.is_some_and(|(gen, seq)| (gen, seq) > (i(sc.gen), i(sc.seq))))
}

fn put_version(
    c: &Conn<'_>,
    sc: &Sc<'_>,
    author: &str,
    entity: &str,
    key: &str,
    tag: Option<&str>,
) -> ApplyResult<()> {
    c.execute_cached(
        "INSERT INTO sync_entity_versions (source_id, entity, key, owner_generation, writer, \
         seq, tag) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT(source_id, entity, key) DO UPDATE \
         SET owner_generation = excluded.owner_generation, writer = excluded.writer, \
         seq = excluded.seq, tag = excluded.tag",
        params![sc.id, entity, key, i(sc.gen), author, i(sc.seq), tag],
    )?;
    Ok(())
}

// ---- purge fences --------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Fence {
    device: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    epoch: u64,
}

fn load_fences(c: &Conn<'_>, source_id: &str) -> ApplyResult<Vec<Fence>> {
    Ok(c.all(
        "SELECT device_id, from_us, to_us, new_data_epoch FROM sync_purge_fences \
         WHERE source_id = ?",
        [source_id],
        |r| {
            Ok(Fence {
                device: r.get(0)?,
                from: r.get(1)?,
                to: r.get(2)?,
                epoch: r.get::<_, i64>(3)? as u64,
            })
        },
    )?)
}

fn device_matches(fence: &Fence, device: Option<&str>) -> bool {
    match (&fence.device, device) {
        (None, _) => true,
        (Some(f), Some(d)) => f == d,
        (Some(_), None) => false,
    }
}

/// A timed record `[start, end)` inside a fenced range is blocked for good, whatever its
/// epoch (the new owner re-collecting the same old period included).
fn fence_timed(fences: &[Fence], device: Option<&str>, start: i64, end: i64) -> bool {
    let end = end.max(start + 1);
    fences.iter().any(|f| {
        device_matches(f, device)
            && f.from.is_none_or(|from| from < end)
            && f.to.is_none_or(|to| start < to)
    })
}

/// An undated record is closed by a full-source purge of a later epoch only.
fn fence_untimed(fences: &[Fence], epoch: u64) -> bool {
    fences
        .iter()
        .any(|f| f.device.is_none() && f.from.is_none() && epoch < f.epoch)
}

/// Time of the record is unknown: be conservative whenever a fence has a time bound.
fn fence_unknown_time(fences: &[Fence], device: Option<&str>) -> bool {
    fences
        .iter()
        .any(|f| device_matches(f, device) && (f.from.is_some() || f.to.is_some()))
}

fn day_floor(micros: i64) -> i64 {
    micros - micros.rem_euclid(DAY)
}

/// Effective interval of a book-finished instant. Date-only text, or any stated
/// precision (the code table of `source_finished_at_precision` is not specified), covers
/// the whole day: protective.
fn finished_interval(text: &str, wide: bool) -> Option<(i64, i64)> {
    let parsed = if text.len() == 10 {
        Utc::parse(&format!("{text}T00:00:00Z")).ok()?
    } else {
        Utc::parse(text).ok()?
    };
    let start = parsed.micros();
    Some(if text.len() == 10 || wide {
        let day = day_floor(start);
        (day, day + DAY)
    } else {
        (start, start + 1)
    })
}

fn precise(value: Option<&Value>) -> bool {
    value.is_some_and(|v| !v.is_null())
}

/// `None`: unknown time (a Hardcover read without a usable `source_finished_at`).
fn event_interval(event: &Event) -> ApplyResult<Option<(i64, i64)>> {
    if event.source == Source::Hardcover && event.event_type == EventType::Read {
        let text = event.meta.get("source_finished_at").and_then(Value::as_str);
        let wide = precise(event.meta.get("source_finished_at_precision"));
        return Ok(text.and_then(|t| finished_interval(t, wide)));
    }
    let start = event.started_at.micros();
    let end = event
        .ended_at()
        .map_err(|_| schema())?
        .map(Utc::micros)
        .unwrap_or(start + 1);
    Ok(Some((start, end.max(start + 1))))
}

// ---- event.put -------------------------------------------------------------------------

fn event_put(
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
    let blocked = match event_interval(event)? {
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
    if ctx.paused || policy::event_blocked(c, &ctx.rules, event, ctx.now)? {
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
    match policy::upsert_event(c, event, ctx.now)? {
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

// ---- usage.replace ----------------------------------------------------------------------

fn usage_key(device: &str, hour: &str, kind: UsageKind) -> String {
    format!("{device}|{hour}|{}", kind.as_str())
}

fn usage_replace(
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
    if ctx.paused || policy::usage_hour_paused(c, hour)? {
        return Ok(OpResult::Filtered);
    }
    let kind = usage.kind.as_str();
    let mut kept = Vec::new();
    for row in &usage.rows {
        let name_key = normalize(&row.name);
        let entity_key = format!("{slice}|{name_key}");
        if tombstoned(c, sc.id, "usage", &entity_key)?
            || policy::usage_name_blocked(&ctx.rules, kind, &row.name)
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
                i(row.seconds),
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

// ---- SP snapshots (§4.3) -----------------------------------------------------------------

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

fn clear_parts(c: &Conn<'_>, snapshot_id: &str) -> ApplyResult<()> {
    c.execute(
        "DELETE FROM sync_snapshot_parts WHERE snapshot_id = ?",
        [snapshot_id],
    )?;
    Ok(())
}

fn set_stage(c: &Conn<'_>, snapshot_id: &str, status: &str) -> ApplyResult<()> {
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

fn sp_begin(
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

fn sp_chunk(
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

fn sp_abort(c: &Conn<'_>, sc: &Sc<'_>, abort: &SnapshotAbort) -> ApplyResult<OpResult> {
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

fn sp_commit(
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
    let mut removed: HashSet<String> = policy::blocked_tasks(&ctx.rules, &parsed)?;
    let fences = load_fences(c, sc.id)?;
    for (_, task, _) in &tasks {
        if tombstoned(c, sc.id, "sp_task", &task.task_id)?
            || fence_untimed(&fences, stage.data_epoch)
        {
            removed.insert(task.task_id.clone());
        }
    }
    loop {
        let before = removed.len();
        for (_, task, _) in &tasks {
            if task
                .parent_id
                .as_ref()
                .is_some_and(|parent| removed.contains(parent))
            {
                removed.insert(task.task_id.clone());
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
        if removed.contains(&task.task_id) {
            continue;
        }
        insert_snapshot_row(c, SP, "task", key, payload, "current", ctx.author)?;
    }
    for (key, day, payload) in &days {
        if removed.contains(&day.task_id) || tombstoned(c, sc.id, "sp_day", key)? {
            continue;
        }
        let (start, end) = day.bounds().map_err(|_| schema())?;
        if fence_timed(&fences, Some(ctx.author), start.micros(), end.micros())
            || policy::interval_paused(c, start, end)?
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

fn snapshot_key(kind: &str, key: &str) -> String {
    format!("{kind}|{key}")
}

fn snapshot_interval(kind: &str, payload: &Value) -> Option<Option<(i64, i64)>> {
    // `Some(None)`: timed but unknown; `None`: untimed.
    if kind != "book_read" {
        return None;
    }
    let text = payload.get("source_finished_at").and_then(Value::as_str);
    let wide = precise(payload.get("source_finished_at_precision"));
    Some(text.and_then(|t| finished_interval(t, wide)))
}

fn snapshot_put(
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
    if ctx.paused || policy::snapshot_blocked(&ctx.rules, &put.payload) {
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

fn snapshot_delete(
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

fn snapshot_finish(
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

// ---- tombstone (§4.5) --------------------------------------------------------------------

fn tombstone(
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

fn tombstone_apply(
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

// ---- purge (§4.5) -------------------------------------------------------------------------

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
        "SELECT id, dedup_key, kind, started_at, ended_at, meta_json, device_id, type, source \
         FROM events WHERE source = ?",
        [provider],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        },
    )?;
    for (id, dedup, _kind, started, ended, meta, device, etype) in events {
        if fence.device.as_deref().is_some_and(|d| d != device) {
            continue;
        }
        let hit = if full && fence.to.is_none() {
            true
        } else {
            let interval = if provider == "hardcover" && etype == "read" {
                let meta: Value = serde_json::from_str(&meta).map_err(|_| schema())?;
                meta.get("source_finished_at")
                    .and_then(Value::as_str)
                    .and_then(|t| {
                        finished_interval(t, precise(meta.get("source_finished_at_precision")))
                    })
            } else {
                let start = Utc::parse(&started).map_err(|_| schema())?.micros();
                let end = match &ended {
                    Some(e) => Utc::parse(e).map_err(|_| schema())?.micros(),
                    None => start + 1,
                };
                Some((start, end.max(start + 1)))
            };
            match interval {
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

// ---- handoff (§4.6) ------------------------------------------------------------------------

fn handoff_chunk(c: &Conn<'_>, ctx: &ApplyCtx<'_>, chunk: &HandoffChunk) -> ApplyResult<OpResult> {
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

fn handoff(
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

// ---- device.rename (§4.7) --------------------------------------------------------------------

fn device_rename(c: &Conn<'_>, ctx: &ApplyCtx<'_>, seq: u64, name: &str) -> ApplyResult<OpResult> {
    let name = crate::device::validate_name(name).map_err(|_| schema())?;
    let known = c.one(
        "SELECT seq FROM sync_entity_versions WHERE source_id = '' AND entity = 'device.name' \
         AND key = ?",
        [ctx.author],
        |r| r.get::<_, i64>(0),
    )?;
    if known.is_some_and(|k| k > i(seq)) {
        return Ok(OpResult::Applied);
    }
    c.execute(
        "INSERT INTO devices (id, name) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET \
         name = excluded.name",
        params![ctx.author, name],
    )?;
    c.execute(
        "INSERT INTO sync_entity_versions (source_id, entity, key, owner_generation, writer, \
         seq, tag) VALUES ('', 'device.name', ?, 0, ?, ?, NULL) ON CONFLICT(source_id, entity, \
         key) DO UPDATE SET seq = excluded.seq",
        params![ctx.author, ctx.author, i(seq)],
    )?;
    Ok(OpResult::Applied)
}
