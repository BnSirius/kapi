//! The common importer state machine (SENKRON-PROTOKOL §6), roadmap step 5.6.
//!
//! `Importer::accept(db, trust, bytes)` is the single entry for every transport (folder
//! now, HTTPS later); the transport context never raises authority. Order:
//!
//! 1. size/framing/canonical header ([`kapi_sync::packet::Frame::parse`], before any crypto);
//! 2. group, pinned device key and Ed25519 signature (nothing decrypted yet);
//! 3. one `Origin::Remote` transaction: sequence ledger → (`DUPLICATE`, `REPLAY_OR_FORK`,
//!    `OVERLAP`, `CHAIN_FORK`, `GAP`) → control revision / key epoch / format waits →
//!    AEAD open + schema → authorization of every record → apply of every record →
//!    ledger, peer state, receipt. One packet is one transaction: on any error nothing
//!    of it stays (staging included).
//!
//! Waiting packets (`GAP`, `WAIT_CONTROL`, `WAIT_KEY`, `UPGRADE_REQUIRED`, `WAIT_HANDOFF`)
//! are kept in the bounded `sync_pending` table with their exact bytes and retried by
//! [`Importer::drain_pending`] (also run automatically after every applied packet), so
//! the next packet in sequence advances the stream without a new delivery.
//!
//! The receipt returned after a commit is a value (author, highest applied seq, hash);
//! signing and shipping an ACK is transport work and not part of this module.
use crate::apply::{self, Ctx};
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::trust::{Check, DeviceStatus, Trust};
use kapi_model::Utc;
use kapi_store::sync_outbox::ZERO_HASH;
use kapi_store::{Conn, Database, Origin};
use kapi_sync::model::{Body, Header, Record};
use kapi_sync::packet::{packet_sha256, Frame};
use rusqlite::params;
use std::sync::Arc;

/// `highest applied` of one author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub author: String,
    pub applied_seq: u64,
    pub hash: String,
}

/// What a waiting packet waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// A newer control revision / unknown device, source, generation or authorization.
    Control,
    /// Epoch key not available.
    Key,
    /// Unknown protocol version, header field, record type or record version.
    Upgrade,
    /// Source handoff grant / earlier handoff chunks.
    Handoff,
}
impl Wait {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Control => "WAIT_CONTROL",
            Self::Key => "WAIT_KEY",
            Self::Upgrade => "UPGRADE_REQUIRED",
            Self::Handoff => "WAIT_HANDOFF",
        }
    }
    const fn column(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Key => "key",
            Self::Upgrade => "upgrade",
            Self::Handoff => "handoff",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Committed. The receipt is the author's highest applied position (waiting packets
    /// that became applicable are already included).
    Applied(Receipt),
    /// Already applied (same range and hash): no side effect, the receipt may be re-sent.
    Duplicate(Receipt),
    /// Not the next range: stored in `sync_pending`; `expected` is the next seq. No ACK.
    Gap { expected: u64 },
    /// Waiting; nothing advanced, no ACK.
    Waiting(Wait),
}

/// How long a packet may wait for a handoff grant / earlier handoff chunks (§6). A grant
/// that never arrives must not hold its bytes and slot forever; afterwards the content is
/// dropped and only a hash/range marker stays (see `Importer::expire_handoff_waits`).
pub const HANDOFF_WAIT_SECS: i64 = 7 * 24 * 3600;

/// Bounds of `sync_pending` (§6, "bounded quota").
#[derive(Debug, Clone, Copy)]
pub struct ImportLimits {
    pub pending_per_author: u64,
    /// Waiting bytes per author (§6: 64 MiB).
    pub pending_bytes: u64,
    /// Waiting bytes over all authors (§6: 256 MiB).
    pub pending_total_bytes: u64,
}
impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            pending_per_author: 64,
            pending_bytes: 64 << 20,
            pending_total_bytes: 256 << 20,
        }
    }
}

/// Deterministic fault points inside the apply transaction (tests only in practice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportPoint {
    /// Every record applied, ledger/peer state not yet written.
    AfterRecords,
    /// Everything written, `COMMIT` not yet issued.
    BeforeCommit,
}
pub type ImportProbe = Arc<dyn Fn(ImportPoint) -> bool + Send + Sync>;

pub struct Importer {
    clock: Arc<dyn Clock>,
    limits: ImportLimits,
    probe: Option<ImportProbe>,
    /// K37: keep the bytes of every applied packet for the full-copy download (VDS only).
    relay: bool,
}

#[derive(Debug, Clone)]
struct Peer {
    applied: u64,
    hash: String,
    halted: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Class {
    Next,
    Duplicate,
    Replay,
    Overlap,
    Fork,
    Gap(u64),
}

fn load_peer(c: &Conn<'_>, author: &str) -> Result<Peer> {
    Ok(c.one(
        "SELECT applied_seq, last_packet_hash, halted FROM sync_peer_state WHERE author = ?",
        [author],
        |r| {
            Ok(Peer {
                applied: r.get::<_, i64>(0)? as u64,
                hash: r.get(1)?,
                halted: r.get(2)?,
            })
        },
    )?
    .unwrap_or(Peer {
        applied: 0,
        hash: ZERO_HASH.to_owned(),
        halted: None,
    }))
}

/// §6 table, evaluated from the (signature-verified) header only.
fn classify(c: &Conn<'_>, header: &Header, hash: &str, peer: &Peer) -> Result<Class> {
    let by_hash = c.one(
        "SELECT 1 FROM sync_packet_ledger WHERE hash = ?",
        [hash],
        |_| Ok(()),
    )?;
    if by_hash.is_some() {
        return Ok(Class::Duplicate);
    }
    let same_range = c.one(
        "SELECT 1 FROM sync_packet_ledger WHERE author = ? AND first_seq = ? AND last_seq = ?",
        params![
            header.device_id,
            header.first_seq as i64,
            header.last_seq as i64
        ],
        |_| Ok(()),
    )?;
    if same_range.is_some() {
        return Ok(Class::Fork);
    }
    if header.last_seq <= peer.applied {
        return Ok(Class::Replay);
    }
    if header.first_seq <= peer.applied {
        return Ok(Class::Overlap);
    }
    if header.first_seq > peer.applied + 1 {
        return Ok(Class::Gap(peer.applied + 1));
    }
    if header.prev_packet_sha256 != peer.hash {
        return Ok(Class::Fork);
    }
    Ok(Class::Next)
}

fn receipt(author: &str, peer: &Peer) -> Receipt {
    Receipt {
        author: author.to_owned(),
        applied_seq: peer.applied,
        hash: peer.hash.clone(),
    }
}

/// Authorization of every record before anything is applied (§6 steps 3 and 5). A hard
/// failure wins over a wait; `Ok(Some(wait))` parks the whole packet.
fn precheck(trust: &dyn Trust, author: &str, records: &[Record]) -> Result<Option<Wait>> {
    let mut wait = None;
    let mut note = |w: Wait| {
        if wait.is_none() {
            wait = Some(w);
        }
    };
    for record in records {
        let Some(scope) = &record.source else {
            continue;
        };
        let Some(source) = trust.source(&scope.source_id) else {
            note(Wait::Control);
            continue;
        };
        if scope.owner_generation > source.generation || scope.data_epoch > source.data_epoch {
            note(Wait::Control);
            continue;
        }
        let Some(owner) = trust.generation_owner(&scope.source_id, scope.owner_generation) else {
            note(Wait::Control);
            continue;
        };
        // The signing device is the only identity the content can speak for: a past
        // owner counts only up to its signed closing `last_seq`.
        let is_owner = owner.device_id == author && owner.last_seq.is_none_or(|l| record.seq <= l);
        let provider = source.provider.as_str();
        match &record.body {
            Body::EventPut(b) => {
                if b.event.source.as_str() != provider {
                    return Err(Error::Unauthorized);
                }
                if !is_owner {
                    // K14 (§4.9): not the source owner. Only the pre-join history of an
                    // admitted device the group owner signed a `history_grant` for: its own
                    // events (never another device's), started no later than the grant's
                    // cutoff. The apply step makes it insert-only.
                    let within = trust
                        .history_cutoff(author)
                        .is_some_and(|cutoff| b.event.started_at.micros() <= cutoff.micros());
                    if !within || b.event.device_id != author {
                        return Err(Error::Unauthorized);
                    }
                    continue;
                }
                // The first writer's device id survives a handoff (§4.1), so the id must
                // be the author, an owner of an earlier generation or a device whose
                // history the group owner admitted (its events live on under its id): never
                // a bystander.
                let origin_ok = b.event.device_id == author
                    || trust.history_cutoff(&b.event.device_id).is_some()
                    || (1..=scope.owner_generation).any(|g| {
                        trust
                            .generation_owner(&scope.source_id, g)
                            .is_some_and(|o| o.device_id == b.event.device_id)
                    });
                if !origin_ok {
                    return Err(Error::Unauthorized);
                }
            }
            Body::UsageReplace(b) => {
                if !is_owner || provider != apply::AW || b.device_id != author {
                    return Err(Error::Unauthorized);
                }
            }
            Body::SnapshotBegin(_)
            | Body::SnapshotChunk(_)
            | Body::SnapshotCommit(_)
            | Body::SnapshotAbort(_) => {
                if !is_owner || provider != apply::SP {
                    return Err(Error::Unauthorized);
                }
            }
            Body::SourceSnapshotPut(b) => {
                if !is_owner || !apply::snapshot_kinds(provider).contains(&b.kind.as_str()) {
                    return Err(Error::Unauthorized);
                }
            }
            Body::SourceSnapshotDelete(b) => {
                if !is_owner || !apply::snapshot_kinds(provider).contains(&b.kind.as_str()) {
                    return Err(Error::Unauthorized);
                }
            }
            Body::SourceSnapshotFinish(b) => {
                if !is_owner || !apply::snapshot_kinds(provider).contains(&b.kind.as_str()) {
                    return Err(Error::Unauthorized);
                }
            }
            Body::HandoffChunk(chunk) => {
                if !is_owner {
                    return Err(Error::Unauthorized);
                }
                // Only a cursor the owner granted to this author for this source is staged
                // (§4.6); an unknown id waits for the control chain.
                match trust.handoff_chunk_granted(&scope.source_id, &chunk.handoff_id, author) {
                    Check::Yes => {}
                    Check::No => return Err(Error::Unauthorized),
                    Check::Unknown => note(Wait::Handoff),
                }
            }
            Body::SourceHandoff(h) => {
                if !is_owner
                    || h.from_device_id != author
                    || h.from_generation != scope.owner_generation
                {
                    return Err(Error::Unauthorized);
                }
                match trust.handoff_granted(&scope.source_id, h, author, record.seq) {
                    Check::Yes => {}
                    Check::No => return Err(Error::Unauthorized),
                    Check::Unknown => note(Wait::Handoff),
                }
            }
            Body::Tombstone(t) => {
                use kapi_sync::model::Target;
                let allowed = match &t.target {
                    Target::Event { .. } => true,
                    Target::Usage { .. } => provider == apply::AW,
                    Target::Snapshot { kind, .. } => {
                        apply::snapshot_kinds(provider).contains(&kind.as_str())
                    }
                    Target::SpTask { .. } | Target::SpDay { .. } => provider == apply::SP,
                };
                if !allowed {
                    return Err(Error::Unauthorized);
                }
                // The source owner deletes its own targets (a usage slice is its own only
                // when it carries the generation owner's device id); anyone else needs the
                // root-signed `tombstone_authorize` for exactly this target.
                let own_target = match &t.target {
                    Target::Usage { device_id, .. } => *device_id == owner.device_id,
                    _ => true,
                };
                if !is_owner || !own_target {
                    match &t.authorization {
                        None => return Err(Error::Unauthorized),
                        Some(auth) => {
                            match trust.tombstone_authorized(auth, &scope.source_id, &t.target) {
                                Check::Yes => {}
                                Check::No => return Err(Error::Unauthorized),
                                Check::Unknown => note(Wait::Control),
                            }
                        }
                    }
                }
            }
            Body::Purge(p) => {
                if p.scope.source_id != scope.source_id {
                    return Err(Error::Unauthorized);
                }
                match trust.purge_authorized(&p.authorization, &scope.source_id, p) {
                    Check::Yes => {}
                    Check::No => return Err(Error::Unauthorized),
                    Check::Unknown => note(Wait::Control),
                }
            }
            Body::DeviceRename(_)
            | Body::DeviceLeave(_)
            | Body::FollowSet(_)
            | Body::Redacted(_) => {}
        }
    }
    Ok(wait)
}

impl Importer {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            limits: ImportLimits::default(),
            probe: None,
            relay: false,
        }
    }
    /// Relay every packet this importer applies (K37, see [`crate::relay`]). Only the VDS's
    /// HTTPS receiver turns this on; the bytes are stored in the apply transaction itself, so
    /// packets applied later from the waiting queue are relayed too.
    pub fn with_relay(mut self) -> Self {
        self.relay = true;
        self
    }
    pub fn with_limits(mut self, limits: ImportLimits) -> Self {
        self.limits = limits;
        self
    }
    pub fn with_probe(mut self, probe: ImportProbe) -> Self {
        self.probe = Some(probe);
        self
    }

    fn fire(&self, point: ImportPoint) -> Result<()> {
        match &self.probe {
            Some(probe) if probe(point) => Err(Error::ImportInjected(match point {
                ImportPoint::AfterRecords => "after_records",
                ImportPoint::BeforeCommit => "before_commit",
            })),
            _ => Ok(()),
        }
    }

    /// Verify and (when it is next in sequence) apply one packet; then retry waiting
    /// packets. See the module documentation for the order and the outcomes.
    pub fn accept(&self, db: &Database, trust: &dyn Trust, bytes: &[u8]) -> Result<Outcome> {
        let outcome = self.process(db, trust, bytes)?;
        if let Outcome::Applied(first) = outcome {
            self.drain_pending(db, trust)?;
            let peer = db.read(|c| Ok(load_peer(c, &first.author)))??;
            return Ok(Outcome::Applied(receipt(&first.author, &peer)));
        }
        Ok(outcome)
    }

    /// Retry every waiting packet (after a control update, a key, an upgrade or an
    /// applied packet) until no more progress. Permanently invalid waiting packets are
    /// dropped; infrastructure errors stop the run and keep everything. Returns the
    /// number of packets applied.
    pub fn drain_pending(&self, db: &Database, trust: &dyn Trust) -> Result<usize> {
        self.expire_handoff_waits(db)?;
        let mut total = 0;
        loop {
            let rows: Vec<(String, Vec<u8>)> = db.read(|c| {
                c.all(
                    "SELECT hash, packet FROM sync_pending WHERE length(packet) > 0 \
                     ORDER BY author, first_seq",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })?;
            let mut progress = false;
            for (hash, packet) in rows {
                match self.process(db, trust, &packet) {
                    Ok(Outcome::Applied(_)) => {
                        progress = true;
                        total += 1;
                    }
                    Ok(Outcome::Gap { .. } | Outcome::Waiting(_)) => {}
                    Ok(Outcome::Duplicate(_)) => forget(db, &hash)?,
                    Err(error @ (Error::Store(_) | Error::ImportInjected(_) | Error::Quota)) => {
                        return Err(error)
                    }
                    Err(_) => forget(db, &hash)?,
                }
            }
            if !progress {
                return Ok(total);
            }
        }
    }

    /// A packet that waits for a handoff grant longer than `HANDOFF_WAIT_SECS` loses its
    /// content: the blob is emptied and `bytes` set to 1, the row (hash and range) stays.
    /// The marker keeps the folder importer from parking the same file again with a fresh
    /// clock, is not retried by `drain_pending`, and frees the author's byte quota and slot.
    /// If the grant does arrive later, the file is offered again from the folder and
    /// applies normally. Returns the number of packets dropped.
    pub fn expire_handoff_waits(&self, db: &Database) -> Result<usize> {
        let now = self.clock.now();
        let cutoff = Utc::from_micros(now.micros() - HANDOFF_WAIT_SECS * 1_000_000)
            .ok_or(Error::BadPacket("clock"))?
            .timestamp();
        db.transaction_as(Origin::Remote, |c| {
            c.execute(
                "UPDATE sync_pending SET packet = x'', bytes = 1 WHERE dependency = 'handoff' \
                 AND length(packet) > 0 AND created_at <= ?",
                [cutoff],
            )
        })
        .map_err(Into::into)
    }

    /// Highest applied position of `author`, if any packet was applied.
    pub fn receipt(db: &Database, author: &str) -> Result<Option<Receipt>> {
        let peer = db.read(|c| Ok(load_peer(c, author)))??;
        Ok((peer.applied > 0).then(|| receipt(author, &peer)))
    }

    /// Apply a purge that the control chain delivered before the data stream (§4.5: the
    /// local delete and fence must not wait behind a sequence gap). The later `purge`
    /// record with the same id and content is a no-op.
    pub fn apply_control_purge(
        &self,
        db: &Database,
        trust: &dyn Trust,
        purge: &kapi_sync::model::Purge,
    ) -> Result<()> {
        let source_id = purge.scope.source_id.as_str();
        let source = trust.source(source_id).ok_or(Error::Unauthorized)?;
        if trust.purge_authorized(&purge.authorization, source_id, purge) != Check::Yes {
            return Err(Error::Unauthorized);
        }
        let hash = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(kapi_sync::canonical::cj(&purge.to_value())?))
        };
        let now = self.clock.now();
        let owner = trust
            .generation_owner(source_id, source.generation)
            .map(|o| o.device_id);
        run(db, |c| {
            apply::purge(
                c,
                now,
                source_id,
                &source.provider,
                owner.as_deref(),
                purge,
                &hash,
                None,
            )
            .map(|_| ())
        })
    }

    fn process(&self, db: &Database, trust: &dyn Trust, bytes: &[u8]) -> Result<Outcome> {
        // 1. Size, magic, header: before any key or database is touched.
        let frame = match Frame::parse(bytes) {
            Ok(frame) => frame,
            Err(kapi_sync::Error::UpgradeRequired) => return Ok(Outcome::Waiting(Wait::Upgrade)),
            Err(error) => return Err(error.into()),
        };
        let header = frame.header().clone();
        // 2. Group, pinned key, signature. An unknown device's key is never taken from
        // the packet: wait for the control chain (not stored: nothing is authenticated).
        if header.group_id != trust.group_id() {
            return Err(Error::WrongGroup);
        }
        let Some(device) = trust.device(&header.device_id) else {
            return Ok(Outcome::Waiting(Wait::Control));
        };
        if device.status == DeviceStatus::Revoked {
            return Err(Error::Revoked);
        }
        let verified = frame.verify(&device.sign_pk)?;
        let hash = packet_sha256(bytes);
        let result = run(db, |c| {
            let local = kapi_store::device::device_id_in(c)?;
            if header.device_id == local {
                return Err(Error::Unauthorized);
            }
            let peer = load_peer(c, &header.device_id)?;
            if peer.halted.is_some() {
                return Err(Error::AuthorHalted);
            }
            // K6b: nothing past a `device.leave` record is accepted. Packets at or before it
            // (replays, duplicates) still classify normally below.
            if kapi_store::sync_leave::left_seq(c, &header.device_id)?
                .is_some_and(|left| header.first_seq > left)
            {
                return Err(Error::DeviceLeft);
            }
            match classify(c, &header, &hash, &peer)? {
                Class::Duplicate => {
                    c.execute("DELETE FROM sync_pending WHERE hash = ?", [&hash])?;
                    let stored = load_peer(c, &header.device_id)?;
                    return Ok(Outcome::Duplicate(receipt(&header.device_id, &stored)));
                }
                Class::Replay => return Err(Error::ReplayOrFork),
                Class::Overlap => return Err(Error::Overlap),
                Class::Fork => return Err(Error::ChainFork),
                Class::Gap(expected) => {
                    self.park(c, &header, &hash, bytes, "gap")?;
                    return Ok(Outcome::Gap { expected });
                }
                Class::Next => {}
            }
            // 3./4. control revision and epoch key; then AEAD + schema.
            if header.control_revision > trust.control_revision() {
                self.park(c, &header, &hash, bytes, Wait::Control.column())?;
                return Ok(Outcome::Waiting(Wait::Control));
            }
            let Some(key) = trust.packet_key(header.key_epoch) else {
                self.park(c, &header, &hash, bytes, Wait::Key.column())?;
                return Ok(Outcome::Waiting(Wait::Key));
            };
            let opened = match verified.open(&key) {
                Ok(opened) => opened,
                Err(kapi_sync::Error::UpgradeRequired) => {
                    self.park(c, &header, &hash, bytes, Wait::Upgrade.column())?;
                    return Ok(Outcome::Waiting(Wait::Upgrade));
                }
                Err(error) => return Err(error.into()),
            };
            // The leave record closes the author's chain: it is the last record of its packet.
            if opened
                .records
                .iter()
                .rev()
                .skip(1)
                .any(|r| matches!(r.body, Body::DeviceLeave(_)))
            {
                return Err(Error::Sync(kapi_sync::Error::Schema));
            }
            // 5. Authorization of the content.
            if let Some(wait) = precheck(trust, &header.device_id, &opened.records)? {
                self.park(c, &header, &hash, bytes, wait.column())?;
                return Ok(Outcome::Waiting(wait));
            }
            // 7. Apply every record, then the permanent bookkeeping, in this transaction.
            let now = self.clock.now();
            let ctx = Ctx {
                author: &header.device_id,
                now,
                paused: kapi_store::sync_import::paused(c, now)?,
                rules: kapi_store::sync_import::store_rules(c)?,
                trust,
            };
            for record in &opened.records {
                apply::apply_record(c, &ctx, record)?;
            }
            self.fire(ImportPoint::AfterRecords)?;
            let stamp = now.timestamp();
            c.execute(
                "INSERT INTO sync_packet_ledger (author, first_seq, last_seq, hash, result, \
                 applied_at) VALUES (?, ?, ?, ?, 'applied', ?)",
                params![
                    header.device_id,
                    header.first_seq as i64,
                    header.last_seq as i64,
                    hash,
                    stamp
                ],
            )?;
            c.execute(
                "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
                 VALUES (?, ?, ?, ?) ON CONFLICT(author) DO UPDATE SET \
                 applied_seq = excluded.applied_seq, last_packet_hash = excluded.last_packet_hash, \
                 updated_at = excluded.updated_at",
                params![header.device_id, header.last_seq as i64, hash, stamp],
            )?;
            c.execute(
                "INSERT INTO sync_receipts (receiver, author, applied_seq, hash, signed, updated_at) \
                 VALUES (?, ?, ?, ?, NULL, ?) ON CONFLICT(receiver, author) DO UPDATE SET \
                 applied_seq = excluded.applied_seq, hash = excluded.hash, \
                 updated_at = excluded.updated_at",
                params![local, header.device_id, header.last_seq as i64, hash, stamp],
            )?;
            if self.relay {
                // A failed store fails the whole apply: no packet is applied but unrelayed.
                crate::relay::store_in(
                    c,
                    &header.device_id,
                    (header.first_seq, header.last_seq),
                    &hash,
                    bytes,
                    &stamp,
                )?;
            }
            c.execute("DELETE FROM sync_pending WHERE hash = ?", [&hash])?;
            self.fire(ImportPoint::BeforeCommit)?;
            Ok(Outcome::Applied(Receipt {
                author: header.device_id.clone(),
                applied_seq: header.last_seq,
                hash: hash.clone(),
            }))
        });
        if matches!(result, Err(Error::ChainFork)) {
            // The rolled-back transaction wrote nothing; halting the author is its own
            // small transaction.
            halt(db, &header.device_id, "CHAIN_FORK", self.clock.now())?;
        }
        result
    }

    /// Keep the exact bytes of a waiting packet (bounded).
    fn park(
        &self,
        c: &Conn<'_>,
        header: &Header,
        hash: &str,
        bytes: &[u8],
        dependency: &str,
    ) -> Result<()> {
        let exists = c
            .one("SELECT 1 FROM sync_pending WHERE hash = ?", [hash], |_| {
                Ok(())
            })?
            .is_some();
        if exists {
            c.execute(
                "UPDATE sync_pending SET dependency = ? WHERE hash = ?",
                [dependency, hash],
            )?;
            return Ok(());
        }
        let (count, total): (i64, i64) = c
            .one(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM sync_pending WHERE author = ? \
                 AND length(packet) > 0",
                [&header.device_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .unwrap_or((0, 0));
        let all: i64 = c
            .one(
                "SELECT COALESCE(SUM(bytes), 0) FROM sync_pending",
                [],
                |r| r.get(0),
            )?
            .unwrap_or(0);
        let size = bytes.len() as u64;
        if count as u64 >= self.limits.pending_per_author
            || (total as u64).saturating_add(size) > self.limits.pending_bytes
            || (all as u64).saturating_add(size) > self.limits.pending_total_bytes
        {
            return Err(Error::Quota);
        }
        c.execute(
            "INSERT INTO sync_pending (hash, author, first_seq, last_seq, dependency, packet, \
             bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                hash,
                header.device_id,
                header.first_seq as i64,
                header.last_seq as i64,
                dependency,
                bytes,
                bytes.len() as i64,
                self.clock.now().timestamp()
            ],
        )?;
        Ok(())
    }
}

fn forget(db: &Database, hash: &str) -> Result<()> {
    db.transaction_as(Origin::Remote, |c| {
        c.execute("DELETE FROM sync_pending WHERE hash = ?", [hash])?;
        Ok(())
    })?;
    Ok(())
}

fn halt(db: &Database, author: &str, reason: &str, now: Utc) -> Result<()> {
    db.transaction_as(Origin::Remote, |c| {
        c.execute(
            "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, halted, \
             updated_at) VALUES (?, 0, ?, ?, ?) ON CONFLICT(author) DO UPDATE SET halted = ?",
            params![author, ZERO_HASH, reason, now.timestamp(), reason],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// One `BEGIN IMMEDIATE ... COMMIT` as `Origin::Remote`; any error rolls everything back
/// and is returned as is.
fn run<T>(db: &Database, f: impl FnOnce(&Conn<'_>) -> Result<T>) -> Result<T> {
    let mut failure: Option<Error> = None;
    let outcome = db.transaction_as(Origin::Remote, |c| match f(c) {
        Ok(value) => Ok(value),
        Err(error) => {
            failure = Some(error);
            Err(kapi_store::Error::Invalid)
        }
    });
    match (outcome, failure) {
        (Ok(value), _) => Ok(value),
        (Err(_), Some(error)) => Err(error),
        (Err(error), None) => Err(error.into()),
    }
}
