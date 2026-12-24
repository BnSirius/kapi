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
use crate::sync_import as policy;
use crate::sync_outbox::OutboxError;
use crate::{Conn, Error, Origin, Result as StoreResult};
use kapi_model::Utc;
use kapi_sync::canonical::cj;
use kapi_sync::model::{Body, Record};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};

mod events;
mod fence;
mod handoff;
mod purge;
mod snapshots;

pub use purge::purge;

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
        Body::EventPut(b) => events::event_put(c, ctx, &sc, b),
        Body::UsageReplace(b) => events::usage_replace(c, ctx, &sc, b),
        Body::SnapshotBegin(b) => snapshots::sp_begin(c, ctx, &sc, b),
        Body::SnapshotChunk(b) => snapshots::sp_chunk(c, ctx, &sc, b),
        Body::SnapshotCommit(b) => snapshots::sp_commit(c, ctx, &sc, b),
        Body::SnapshotAbort(b) => snapshots::sp_abort(c, &sc, b),
        Body::SourceSnapshotPut(b) => snapshots::snapshot_put(c, ctx, &sc, b),
        Body::SourceSnapshotDelete(b) => snapshots::snapshot_delete(c, ctx, &sc, b),
        Body::SourceSnapshotFinish(b) => snapshots::snapshot_finish(c, ctx, &sc, b),
        Body::Tombstone(b) => events::tombstone(c, ctx, &sc, b),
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
        Body::HandoffChunk(b) => handoff::handoff_chunk(c, ctx, b),
        Body::SourceHandoff(b) => handoff::handoff(c, ctx, &sc, b),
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
