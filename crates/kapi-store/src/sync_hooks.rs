//! Data paths → sync outbox (SENKRON-PROTOKOL §4, §5, §10.4 item 2; roadmap 5.4b).
//!
//! Every function runs **inside the caller's data transaction** and builds the record body
//! with the `kapi-sync` DTOs and canonical JSON, so the stored payload is exactly what a
//! packet will carry. The body is parsed back through the strict record parser before it is
//! queued: a value that could not be exported fails the whole transaction (data and cursor
//! roll back) instead of being dropped.
//!
//! * Emitter off (no `sync_group`) or `Origin::Remote` (importer): [`Emitter::open`] is `None`
//!   and the hook sites do nothing; the vault behaves exactly as before 5.4.
//! * Only the registered **owner** of a source exports its data (`owner_device_id` is the
//!   local device or unset). Other sources of the local vault are not forged.
//! * Privacy/deletion records are reserve class and never refused for capacity
//!   ([`outbox::append_privacy`]).
//! * The baseline machinery ([`baseline_start`], [`baseline_step`]) copies the existing
//!   normalized tables into the outbox in ≤256-row keyset chunks, advancing the persistent
//!   `sync_baseline` cursor in the same transaction.
use crate::ingest::{matches_rules, Ingest};
use crate::ownership::SOURCES;
use crate::sync_control;
use crate::sync_outbox::{
    self as outbox, AppendOutcome, Class, NewRecord, OutboxError, SourceRef, SourceVersion,
};
use crate::{device, Conn, Error, Origin, Result};
use kapi_model::{Event, ProductivityDay, ProductivityTask, UsageKind, Utc};
use kapi_sync::canonical::cj;
use kapi_sync::model::{
    validate_cursor, AbortReason, Authorization, Body, DeviceRename, EventPut, FollowSet,
    HandoffChunk, Purge, PurgeScope, Record, ReviewSet, SnapshotAbort, SnapshotBegin,
    SnapshotChunk, SnapshotCommit, SnapshotItem, SnapshotItemKind, SourceHandoff, SourceScope,
    SourceSnapshotFinish, SourceSnapshotPut, Target, Tombstone, UsageReplace, UsageRow,
    VectorEntry, EVENT_SOURCES, SNAPSHOT_CHUNK_BYTES, SNAPSHOT_CHUNK_ITEMS,
};
use rusqlite::params;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

/// Largest baseline keyset chunk (§10.4 item 2).
pub const BASELINE_CHUNK_ROWS: usize = 256;

fn invalid<T>(message: &'static str) -> Result<T> {
    Err(Error::Outbox(OutboxError::Invalid(message)))
}
/// A record body that the strict parser would refuse (`UNSUPPORTED_SCHEMA`/limits).
fn contract(error: kapi_sync::Error) -> Error {
    Error::Outbox(OutboxError::Invalid(match error {
        kapi_sync::Error::Limit => "Kayıt sınırı aşıldı (USAGE_LIMIT/boyut)",
        _ => "Kayıt senkron sözleşmesine uymuyor (UNSUPPORTED_SCHEMA)",
    }))
}

/// Handle for one transaction; exists only when records must really be produced.
pub struct Emitter {
    device_id: String,
    at: Utc,
}

impl Emitter {
    /// `None` when sync is off, the transaction is an import (`Origin::Remote`) or this device
    /// is leaving the group (K6b: from the moment it started to leave, new local data stays
    /// local; the queue only drains, so the `device.leave` record really is the last one).
    pub fn open(c: &Conn<'_>, at: Utc) -> Result<Option<Self>> {
        let Some(emitter) = Self::open_unfrozen(c, at)? else {
            return Ok(None);
        };
        if crate::sync_leave::is_leaving(c)? {
            return Ok(None);
        }
        Ok(Some(emitter))
    }

    /// [`Emitter::open`] without the leaving freeze: the baseline of history that existed
    /// before the leave started (the leave waits for it) uses this.
    pub(crate) fn open_unfrozen(c: &Conn<'_>, at: Utc) -> Result<Option<Self>> {
        if c.origin() == Origin::Remote || !outbox::is_enabled(c)? {
            return Ok(None);
        }
        Ok(Some(Self {
            device_id: device::device_id_in(c)?,
            at,
        }))
    }

    /// Registered version of `source`. `Ok(None)`: not a synced source, or (when
    /// `require_owner`) owned by another device. An eligible but unregistered source is
    /// `UnknownSource`: fail closed instead of silently never exporting it.
    fn version(
        &self,
        c: &Conn<'_>,
        source: &str,
        eligible: bool,
        require_owner: bool,
    ) -> Result<Option<SourceVersion>> {
        if !eligible {
            return Ok(None);
        }
        let id: Option<String> = c.one(
            "SELECT source_id FROM sync_source_versions WHERE source = ?1 \
             ORDER BY (owner_device_id IS ?2) DESC, source_id LIMIT 1",
            params![source, self.device_id],
            |r| r.get(0),
        )?;
        let Some(id) = id else {
            return Err(Error::Outbox(OutboxError::UnknownSource));
        };
        let Some(version) = outbox::source_version(c, &id)? else {
            return Err(Error::Outbox(OutboxError::UnknownSource));
        };
        if require_owner
            && version
                .owner_device_id
                .as_deref()
                .is_some_and(|owner| owner != self.device_id)
        {
            return Ok(None);
        }
        Ok(Some(version))
    }

    fn scope(version: &SourceVersion) -> SourceScope {
        SourceScope {
            source_id: version.source_id.clone(),
            owner_generation: version.owner_generation,
            data_epoch: version.data_epoch,
        }
    }

    /// Validate `body` through the strict record parser and queue it.
    fn emit(
        &self,
        c: &Conn<'_>,
        version: &SourceVersion,
        body: Body,
        privacy: Option<&str>,
    ) -> Result<AppendOutcome> {
        let op_id = outbox::new_op_id()?;
        let seq = match &body {
            Body::SourceHandoff(h) => h.final_seq,
            _ => 1,
        };
        let record = Record {
            seq,
            op_id: op_id.clone(),
            source: Some(Self::scope(version)),
            body,
        };
        Record::from_value(&record.to_value()).map_err(contract)?;
        let payload = cj(&record.body.to_value()).map_err(contract)?;
        let new = NewRecord {
            op_id: &op_id,
            record_type: record.body.type_name(),
            version: 1,
            source: Some(SourceRef {
                source_id: &version.source_id,
                owner_generation: version.owner_generation,
                data_epoch: version.data_epoch,
            }),
            payload: &payload,
            at: self.at,
        };
        match privacy {
            Some(summary) => outbox::append_privacy(c, &new, summary),
            None => outbox::append(c, &new),
        }
    }

    // ---- events / usage ----------------------------------------------------------------

    /// `event.put` (§4.1): the full current event after an insert or a dedup update.
    pub(crate) fn event_put(&self, c: &Conn<'_>, event: &Event) -> Result<()> {
        let eligible = EVENT_SOURCES
            .iter()
            .any(|(name, _)| *name == event.source.as_str());
        let Some(v) = self.version(c, event.source.as_str(), eligible, true)? else {
            return Ok(());
        };
        self.emit(
            c,
            &v,
            Body::EventPut(EventPut {
                event: event.clone(),
            }),
            None,
        )?;
        Ok(())
    }

    /// K14 (§4.9): `event.put` of an event this device collected before it joined, for a source
    /// another device owns (the grant-bound history job, `sync_history`). The record is the
    /// ordinary one; its `device_id` is this device (the importer requires the author), whatever
    /// identity the vault had when the event was written.
    pub(crate) fn history_event_put(
        &self,
        c: &Conn<'_>,
        version: &SourceVersion,
        event: &Event,
    ) -> Result<()> {
        let mut event = event.clone();
        event.device_id.clone_from(&self.device_id);
        self.emit(c, version, Body::EventPut(EventPut { event }), None)?;
        Ok(())
    }

    /// `usage.replace` (§4.2) for every touched `(hour, kind, device)` slice: the whole
    /// slice as it now is in the table, never the single changed row.
    pub(crate) fn usage_slices(
        &self,
        c: &Conn<'_>,
        slices: &BTreeSet<(String, String, String)>,
    ) -> Result<()> {
        if slices.is_empty() {
            return Ok(());
        }
        let Some(v) = self.version(c, "activitywatch", true, true)? else {
            return Ok(());
        };
        for (hour, kind, device_id) in slices {
            // Only the AW owner writes its own device slices (§4.2).
            if *device_id != self.device_id {
                continue;
            }
            self.usage_slice(c, &v, hour, kind, device_id)?;
        }
        Ok(())
    }

    fn usage_slice(
        &self,
        c: &Conn<'_>,
        v: &SourceVersion,
        hour: &str,
        kind: &str,
        device_id: &str,
    ) -> Result<()> {
        let kind = UsageKind::parse(kind).ok_or(Error::Invalid)?;
        let rows = usage_rows(c, hour, kind.as_str(), device_id)?;
        let body = Body::UsageReplace(UsageReplace {
            hour: hour.to_owned(),
            kind,
            device_id: device_id.to_owned(),
            rows,
        });
        self.emit(c, v, body, None)?;
        Ok(())
    }

    // ---- snapshots -----------------------------------------------------------------------

    /// `source_snapshot.put` (§4.4).
    pub(crate) fn source_snapshot_put(
        &self,
        c: &Conn<'_>,
        source: &str,
        kind: &str,
        key: &str,
        generation: &str,
        payload: &Value,
    ) -> Result<()> {
        let Some(v) = self.version(c, source, snapshot_source(source), true)? else {
            return Ok(());
        };
        let body = Body::SourceSnapshotPut(SourceSnapshotPut {
            kind: kind.to_owned(),
            key: key.to_owned(),
            generation: generation.to_owned(),
            payload: payload.clone(),
        });
        self.emit(c, &v, body, None)?;
        Ok(())
    }

    /// `source_snapshot.finish` (§4.4): only after a completed scan.
    pub(crate) fn source_snapshot_finish(
        &self,
        c: &Conn<'_>,
        source: &str,
        kind: &str,
        generation: &str,
    ) -> Result<()> {
        let Some(v) = self.version(c, source, snapshot_source(source), true)? else {
            return Ok(());
        };
        let body = Body::SourceSnapshotFinish(SourceSnapshotFinish {
            kind: kind.to_owned(),
            generation: generation.to_owned(),
        });
        self.emit(c, &v, body, None)?;
        Ok(())
    }

    /// The whole Super Productivity generation (§4.3): `begin`, every `chunk`, `commit`,
    /// all in this transaction, after a capacity check for the entire sequence. The wire
    /// generation is a per-ownership counter kept in a hidden setting.
    pub(crate) fn sp_generation(
        &self,
        c: &Conn<'_>,
        tasks: &[ProductivityTask],
        days: &[ProductivityDay],
    ) -> Result<()> {
        let Some(v) = self.version(c, "superproductivity", true, true)? else {
            return Ok(());
        };
        let mut items: Vec<SnapshotItem> = Vec::with_capacity(tasks.len() + days.len());
        let mut sorted: Vec<&ProductivityTask> = tasks.iter().collect();
        sorted.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        for task in sorted {
            let mut wire = task.clone();
            wire.is_current = false;
            if wire.is_parent {
                wire.time_estimate_ms = None;
            }
            items.push(SnapshotItem {
                kind: SnapshotItemKind::Task,
                key: wire.task_id.clone(),
                payload: wire.to_value(),
            });
        }
        let mut sorted_days: Vec<&ProductivityDay> = days.iter().collect();
        sorted_days.sort_by(|a, b| (&a.task_id, &a.day).cmp(&(&b.task_id, &b.day)));
        for day in sorted_days {
            items.push(SnapshotItem {
                kind: SnapshotItemKind::Workday,
                key: format!("{}:{}", day.task_id, day.day),
                payload: day.to_value(),
            });
        }
        // Chunks of ≤64 items and ≤48 KiB of CJ(items).
        let mut parts: Vec<Vec<SnapshotItem>> = Vec::new();
        let mut current: Vec<SnapshotItem> = Vec::new();
        let mut current_bytes = 2usize;
        for item in items {
            let length = cj(&item.to_value()).map_err(contract)?.len();
            let added = length + usize::from(!current.is_empty());
            if !current.is_empty()
                && (current.len() >= SNAPSHOT_CHUNK_ITEMS
                    || current_bytes + added > SNAPSHOT_CHUNK_BYTES)
            {
                parts.push(std::mem::take(&mut current));
                current_bytes = 2;
            }
            current_bytes += length + usize::from(!current.is_empty());
            current.push(item);
        }
        if !current.is_empty() {
            parts.push(current);
        }
        let snapshot_id = outbox::new_op_id()?;
        let generation = next_sp_generation(c, &v)?;
        let (mut hasher, mut total) = (Sha256::new(), 0u64);
        let (mut task_count, mut day_count) = (0u64, 0u64);
        let mut chunks = Vec::with_capacity(parts.len());
        for (index, items) in parts.into_iter().enumerate() {
            for item in &items {
                match item.kind {
                    SnapshotItemKind::Task => task_count += 1,
                    SnapshotItemKind::Workday => day_count += 1,
                }
            }
            let mut chunk = SnapshotChunk {
                snapshot_id: snapshot_id.clone(),
                generation,
                part_index: index as u64,
                items,
                part_sha256: String::new(),
            };
            let bytes = chunk.items_bytes().map_err(contract)?;
            hasher.update(&bytes);
            total += bytes.len() as u64;
            chunk.part_sha256 = hex::encode(Sha256::digest(&bytes));
            chunks.push(chunk);
        }
        let content_sha256 = hex::encode(hasher.finalize());
        // §5: capacity for the whole generation up front, so it is never half-queued.
        let estimate = total + 512 * (chunks.len() as u64 + 2);
        outbox::ensure_capacity(c, Class::Normal, chunks.len() as u64 + 2, estimate)?;
        let begin = SnapshotBegin {
            snapshot_id: snapshot_id.clone(),
            generation,
            task_count,
            day_count,
            part_count: chunks.len() as u64,
            total_bytes: total,
            content_sha256: content_sha256.clone(),
        };
        let part_count = begin.part_count;
        self.emit(c, &v, Body::SnapshotBegin(begin), None)?;
        for chunk in chunks {
            self.emit(c, &v, Body::SnapshotChunk(chunk), None)?;
        }
        let commit = SnapshotCommit {
            snapshot_id,
            generation,
            part_count,
            content_sha256,
        };
        self.emit(c, &v, Body::SnapshotCommit(commit), None)?;
        Ok(())
    }

    // ---- privacy -------------------------------------------------------------------------

    /// `tombstone{sp_day}` for a cached workday dropped by a pause (privacy: reserve class,
    /// never refused for capacity). Only the source owner deletes its own targets
    /// (`authorization: null`); on a non-owner a pause is a local policy-drop (§4.5).
    pub(crate) fn sp_day_tombstone(&self, c: &Conn<'_>, task_id: &str, day: &str) -> Result<()> {
        let summary = "pause: superproductivity workday dropped";
        let Some(v) = self.privacy_version(c, "superproductivity", true, summary)? else {
            return Ok(());
        };
        let body = Body::Tombstone(Tombstone {
            target: Target::SpDay {
                task_id: task_id.to_owned(),
                day: day.to_owned(),
            },
            authorization: None,
        });
        self.emit(c, &v, body, Some(summary))?;
        Ok(())
    }

    /// Like [`Emitter::version`] for a privacy action: an unregistered source must not stop the
    /// local deletion, so it is recorded as a persistent privacy block instead.
    fn privacy_version(
        &self,
        c: &Conn<'_>,
        source: &str,
        require_owner: bool,
        summary: &str,
    ) -> Result<Option<SourceVersion>> {
        match self.version(c, source, SOURCES.contains(&source), require_owner) {
            Err(Error::Outbox(OutboxError::UnknownSource)) => {
                outbox::record_privacy_block(c, summary)?;
                Ok(None)
            }
            other => other,
        }
    }

    /// Local "purge source history" (`delete_source_data`).
    ///
    /// * With the root-signed `authorization` (`purge_authorize` reference, §4.5): a
    ///   `purge{scope: whole source up to now}` is queued, `data_epoch` is raised by 1 (the
    ///   record already carries the new epoch) and the cutoff names this device's last seq.
    /// * Without it the purge cannot be expressed on the wire yet: the local deletion
    ///   commits and the persistent `privacy_sync_blocked` marker + purge intent are stored
    ///   (§5). Ordinary export stays stopped until an authorized record resolves it.
    pub(crate) fn purge_source(
        &self,
        c: &Conn<'_>,
        source: &str,
        authorization: Option<&Authorization>,
    ) -> Result<()> {
        let to = self.at.timestamp();
        let Some(v) = self
            .version(c, source, SOURCES.contains(&source), false)
            .or_else(|e| match e {
                Error::Outbox(OutboxError::UnknownSource) => Ok(None),
                other => Err(other),
            })?
        else {
            // Not a synced source, or not registered: keep a durable intent when it is a
            // synced provider so the deletion cannot be forgotten.
            if SOURCES.contains(&source) {
                outbox::record_privacy_block(c, &format!("purge source={source} to={to}"))?;
            }
            return Ok(());
        };
        let summary = format!("purge source={} to={to}", v.source_id);
        let head = outbox::head(c)?.unwrap_or(0);
        let cutoff = if head >= 1 {
            vec![VectorEntry {
                device_id: self.device_id.clone(),
                last_seq: head,
            }]
        } else {
            Vec::new()
        };
        let new_epoch = v.data_epoch + 1;
        let purge_id = outbox::new_op_id()?;
        let scope = PurgeScope {
            source_id: v.source_id.clone(),
            device_id: None,
            from: None,
            to: Some(to),
        };
        // The group owner signs its own purge authorization in this very transaction
        // (control revision and purge record commit or roll back together, §4.5).
        let authorization = match authorization {
            Some(given) => Some(given.clone()),
            None if sync_control::is_owner(c)? => Some(sync_control::authorize_purge(
                c, &purge_id, &scope, new_epoch, &cutoff, self.at,
            )?),
            None => None,
        };
        let Some(authorization) = authorization else {
            outbox::record_privacy_block(c, &summary)?;
            return Ok(());
        };
        outbox::register_source(
            c,
            &v.source_id,
            &v.source,
            v.owner_device_id.as_deref(),
            v.owner_generation,
            new_epoch,
        )?;
        let bumped = SourceVersion {
            data_epoch: new_epoch,
            ..v.clone()
        };
        let body = Body::Purge(Purge {
            purge_id,
            scope,
            new_data_epoch: new_epoch,
            cutoff,
            authorization,
        });
        self.emit(c, &bumped, body, Some(&summary))?;
        Ok(())
    }

    // ---- ownership / device ----------------------------------------------------------------

    /// `handoff.chunk`* + `source.handoff` (§4.6): the cursor in ≤32 KiB parts, then the
    /// final record whose `final_seq` is its own seq. Afterwards the local source version
    /// points at the new owner/generation, so this device cannot write the source again.
    pub(crate) fn handoff(
        &self,
        c: &Conn<'_>,
        source: &str,
        target: &str,
        cursor: &Map<String, Value>,
        local_generation: i64,
    ) -> Result<Option<(String, u64)>> {
        let Some(v) = self.version(c, source, SOURCES.contains(&source), true)? else {
            return Ok(None);
        };
        if i64::try_from(v.owner_generation).ok() != Some(local_generation + 1) {
            return Err(Error::Outbox(OutboxError::SourceMismatch));
        }
        if target == "server" {
            return invalid("Devir hedefi eşlenmiş VDS cihaz kimliğine çözülmeli");
        }
        let cursor = Value::Object(cursor.clone());
        validate_cursor(source, &cursor).map_err(contract)?;
        let bytes = cj(&cursor).map_err(contract)?;
        let handoff_id = outbox::new_op_id()?;
        let (chunks, cursor_ref) = HandoffChunk::split(&handoff_id, &bytes).map_err(contract)?;
        outbox::ensure_capacity(
            c,
            Class::Normal,
            chunks.len() as u64 + 1,
            64 * 1024 * (chunks.len() as u64 + 1),
        )?;
        for chunk in chunks {
            self.emit(c, &v, Body::HandoffChunk(chunk), None)?;
        }
        let final_seq = outbox::head(c)?.unwrap_or(0) + 1;
        let granted = (handoff_id.clone(), final_seq);
        let body = Body::SourceHandoff(SourceHandoff {
            handoff_id,
            source_id: v.source_id.clone(),
            from_device_id: self.device_id.clone(),
            to_device_id: target.to_owned(),
            from_generation: v.owner_generation,
            to_generation: v.owner_generation + 1,
            final_seq,
            cursor_ref,
        });
        self.emit(c, &v, body, None)?;
        outbox::register_source(
            c,
            &v.source_id,
            &v.source,
            Some(target),
            v.owner_generation + 1,
            v.data_epoch,
        )?;
        // `(handoff_id, final_seq)`: what the owner's `handoff` source grant must name.
        Ok(Some(granted))
    }

    /// `device.rename` (§4.7): sourceless.
    pub(crate) fn device_rename(&self, c: &Conn<'_>, name: &str) -> Result<()> {
        let op_id = outbox::new_op_id()?;
        let body = Body::DeviceRename(DeviceRename {
            name: name.to_owned(),
        });
        let record = Record {
            seq: 1,
            op_id: op_id.clone(),
            source: None,
            body,
        };
        Record::from_value(&record.to_value()).map_err(contract)?;
        let payload = cj(&record.body.to_value()).map_err(contract)?;
        outbox::append(
            c,
            &NewRecord {
                op_id: &op_id,
                record_type: "device.rename",
                version: 1,
                source: None,
                payload: &payload,
                at: self.at,
            },
        )?;
        Ok(())
    }

    /// `follow.set` (§4.10, K35): sourceless. `body` is the entry's state after a local change.
    pub(crate) fn follow_set(&self, c: &Conn<'_>, body: FollowSet) -> Result<()> {
        let op_id = outbox::new_op_id()?;
        let record = Record {
            seq: 1,
            op_id: op_id.clone(),
            source: None,
            body: Body::FollowSet(body),
        };
        Record::from_value(&record.to_value()).map_err(contract)?;
        let payload = cj(&record.body.to_value()).map_err(contract)?;
        outbox::append(
            c,
            &NewRecord {
                op_id: &op_id,
                record_type: "follow.set",
                version: 1,
                source: None,
                payload: &payload,
                at: self.at,
            },
        )?;
        Ok(())
    }

    /// `review.set` (§4.11): sourceless. `body` is the review's full state after a local change.
    pub(crate) fn review_set(&self, c: &Conn<'_>, body: ReviewSet) -> Result<()> {
        let op_id = outbox::new_op_id()?;
        let record = Record {
            seq: 1,
            op_id: op_id.clone(),
            source: None,
            body: Body::ReviewSet(body),
        };
        Record::from_value(&record.to_value()).map_err(contract)?;
        let payload = cj(&record.body.to_value()).map_err(contract)?;
        outbox::append(
            c,
            &NewRecord {
                op_id: &op_id,
                record_type: "review.set",
                version: 1,
                source: None,
                payload: &payload,
                at: self.at,
            },
        )?;
        Ok(())
    }

    /// §5: until sealed, queued items are filtered again against the current never-store
    /// rules; a matching item keeps its `seq` as `redacted`. Covers `event.put`,
    /// `usage.replace` and `source_snapshot.put`, plus unsealed Super Productivity snapshot
    /// generations (see [`Emitter::refilter_sp_generations`]). Returns the number of
    /// redacted or aborted records.
    pub(crate) fn refilter_unsealed(
        &self,
        c: &Conn<'_>,
        rules: &[(String, String)],
    ) -> Result<u64> {
        let (mut after, mut redacted) = (0i64, 0u64);
        loop {
            let rows: Vec<(i64, String, Vec<u8>)> = c.all(
                "SELECT seq, type, payload FROM sync_outbox WHERE sealed_packet_id IS NULL \
                 AND seq > ? AND type IN ('event.put', 'usage.replace', 'source_snapshot.put') \
                 ORDER BY seq LIMIT 256",
                [after],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let Some(last) = rows.last() else { break };
            after = last.0;
            for (seq, kind, payload) in rows {
                let value: Value = serde_json::from_slice(&payload)?;
                let hit = match kind.as_str() {
                    "event.put" => EventPut::from_value(&value)
                        .map(|put| matches_rules(rules, &Ingest::event_probe_of(&put.event)))
                        .map_err(contract)?,
                    "usage.replace" => UsageReplace::from_value(&value)
                        .map(|usage| {
                            usage.rows.iter().any(|row| {
                                matches_rules(
                                    rules,
                                    &[(usage.kind.as_str(), vec![row.name.clone()])],
                                )
                            })
                        })
                        .map_err(contract)?,
                    _ => SourceSnapshotPut::from_value(&value)
                        .map(|put| matches_rules(rules, &Ingest::snapshot_probe_of(&put.payload)))
                        .map_err(contract)?,
                };
                if hit && outbox::redact_unsealed(c, seq as u64)? {
                    redacted += 1;
                }
            }
        }
        redacted += self.refilter_sp_generations(c, rules)?;
        Ok(redacted)
    }

    /// §5: Super Productivity is never filtered per part. A generation whose commit is still
    /// unsealed and whose unsealed chunks carry an item matching the new rules is dropped
    /// whole: its unsealed `chunk`/`begin` records become `redacted`, the unsealed `commit`
    /// becomes `snapshot.abort{policy}` at the same seq, and a fresh filtered full
    /// generation is queued from the stored (already locally filtered) rows with the
    /// current rules applied. A sealed commit means the generation is history and is left
    /// alone, as is every sealed record. Returns the number of changed records.
    fn refilter_sp_generations(&self, c: &Conn<'_>, rules: &[(String, String)]) -> Result<u64> {
        let commits: Vec<(i64, Vec<u8>)> = c.all(
            "SELECT seq, payload FROM sync_outbox WHERE sealed_packet_id IS NULL \
             AND type = 'snapshot.commit' ORDER BY seq",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut changed = 0u64;
        let mut aborted = false;
        for (commit_seq, payload) in commits {
            let commit =
                SnapshotCommit::from_value(&serde_json::from_slice(&payload)?).map_err(contract)?;
            let rows: Vec<(i64, String, Vec<u8>)> = c.all(
                "SELECT seq, type, payload FROM sync_outbox WHERE sealed_packet_id IS NULL \
                 AND seq < ? AND type IN ('snapshot.begin', 'snapshot.chunk') ORDER BY seq",
                [commit_seq],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let mut mine: Vec<(i64, String)> = Vec::new();
            let mut hit = false;
            for (seq, kind, body) in rows {
                let value: Value = serde_json::from_slice(&body)?;
                if kind == "snapshot.begin" {
                    let begin = SnapshotBegin::from_value(&value).map_err(contract)?;
                    if begin.snapshot_id == commit.snapshot_id {
                        mine.push((seq, kind));
                    }
                    continue;
                }
                let chunk = SnapshotChunk::from_value(&value).map_err(contract)?;
                if chunk.snapshot_id != commit.snapshot_id {
                    continue;
                }
                mine.push((seq, kind));
                hit |= chunk.items.iter().any(|item| {
                    let field = |k: &str| item.payload.get(k).and_then(Value::as_str);
                    let titles: Vec<String> = ["title", "project_title", "parent_title"]
                        .into_iter()
                        .filter_map(|k| field(k).map(str::to_owned))
                        .collect();
                    matches_rules(rules, &[("title", titles)])
                });
            }
            if !hit {
                continue;
            }
            for (seq, _) in mine {
                if outbox::redact_unsealed(c, seq as u64)? {
                    changed += 1;
                }
            }
            let abort = SnapshotAbort {
                snapshot_id: commit.snapshot_id,
                generation: commit.generation,
                reason: AbortReason::Policy,
            };
            let body = cj(&abort.to_value()).map_err(contract)?;
            if outbox::abort_unsealed_commit(c, commit_seq as u64, &body)? {
                changed += 1;
                aborted = true;
            }
        }
        if aborted {
            // A full queue must not undo the privacy rule: the replacement is then simply
            // left to the next SP scan (its generation counter is already past the aborted one).
            match self.reemit_sp_generation(c, rules) {
                Ok(()) | Err(Error::Outbox(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(changed)
    }

    /// Queue a new full generation from the stored SP rows minus what the rules now block.
    fn reemit_sp_generation(&self, c: &Conn<'_>, rules: &[(String, String)]) -> Result<()> {
        let stored = |kind: &str| -> Result<Vec<Value>> {
            c.all(
                "SELECT payload_json FROM source_snapshots WHERE source = 'superproductivity' \
                 AND kind = ? ORDER BY item_key",
                [kind],
                |r| r.get::<_, String>(0),
            )?
            .iter()
            .map(|text| Ok(serde_json::from_str(text)?))
            .collect()
        };
        let tasks = stored("task")?
            .iter()
            .map(|v| ProductivityTask::from_value(v).map_err(|_| Error::Invalid))
            .collect::<Result<Vec<_>>>()?;
        let days = stored("workday")?
            .iter()
            .map(|v| ProductivityDay::from_value(v).map_err(|_| Error::Invalid))
            .collect::<Result<Vec<_>>>()?;
        let by_id: HashMap<&str, &ProductivityTask> =
            tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
        let blocked = Ingest::blocked_tasks(rules, &tasks, &by_id)?;
        let kept_tasks: Vec<ProductivityTask> = tasks
            .iter()
            .filter(|t| !blocked.contains(t.task_id.as_str()))
            .cloned()
            .collect();
        let kept_days: Vec<ProductivityDay> = days
            .into_iter()
            .filter(|d| !blocked.contains(d.task_id.as_str()))
            .collect();
        self.sp_generation(c, &kept_tasks, &kept_days)
    }
}

fn snapshot_source(source: &str) -> bool {
    SOURCES.contains(&source) && source != "superproductivity" && source != "activitywatch"
}

fn usage_rows(c: &Conn<'_>, hour: &str, kind: &str, device_id: &str) -> Result<Vec<UsageRow>> {
    c.all(
        "SELECT name, seconds FROM usage_hours WHERE hour = ? AND kind = ? AND device_id = ? \
         ORDER BY name_key",
        params![hour, kind, device_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )?
    .into_iter()
    .map(|(name, seconds)| {
        Ok(UsageRow {
            name,
            seconds: u64::try_from(seconds).map_err(|_| Error::Invalid)?,
        })
    })
    .collect()
}

/// Wire SP generation: `1…` within one ownership generation, persisted in a hidden
/// setting (not a column: no migration beyond 12).
fn next_sp_generation(c: &Conn<'_>, v: &SourceVersion) -> Result<u64> {
    let key = format!("sync_sp_generation:{}", v.source_id);
    let stored = c.setting_json(&key)?;
    let next = match stored.as_ref().and_then(Value::as_object) {
        Some(o)
            if o.get("owner_generation").and_then(Value::as_u64) == Some(v.owner_generation) =>
        {
            o.get("generation").and_then(Value::as_u64).unwrap_or(0) + 1
        }
        _ => 1,
    };
    c.put_setting_json(
        &key,
        &json!({"owner_generation": v.owner_generation, "generation": next}),
    )?;
    Ok(next)
}

// ---- baseline (§10.4 item 2) --------------------------------------------------------------

/// Persistent baseline progress of one source (`sync_baseline`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineState {
    pub phase: String,
    pub cursor: String,
    pub final_head: Option<u64>,
}

/// Result of one [`baseline_step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineProgress {
    /// `rows` source rows were queued in this step (policy-dropped rows count as read, not
    /// queued); call again.
    Continue { rows: u64 },
    /// Baseline complete. `final_head` is the outbox head the owner signs as the final
    /// target vector (§10.4); collectors may start again.
    Done { final_head: u64 },
}

fn phases(source: &str) -> &'static [&'static str] {
    match source {
        "activitywatch" => &["usage"],
        "superproductivity" => &["snapshot"],
        _ => &["events", "snapshots"],
    }
}

pub fn baseline_state(c: &Conn<'_>, source_id: &str) -> Result<Option<BaselineState>> {
    c.one(
        "SELECT phase, cursor, final_head FROM sync_baseline WHERE source_id = ?",
        [source_id],
        |r| {
            Ok(BaselineState {
                phase: r.get(0)?,
                cursor: r.get(1)?,
                final_head: r.get::<_, Option<i64>>(2)?.map(|h| h as u64),
            })
        },
    )
}

/// Begin (or no-op if begun) the baseline of a registered source. Idempotent.
pub fn baseline_start(c: &Conn<'_>, source_id: &str, at: Utc) -> Result<()> {
    if !c.in_transaction() {
        return Err(Error::Outbox(OutboxError::NotInTransaction));
    }
    let Some(v) = outbox::source_version(c, source_id)? else {
        return Err(Error::Outbox(OutboxError::UnknownSource));
    };
    c.execute(
        "INSERT INTO sync_baseline (source_id, phase, cursor, final_head, updated_at) \
         VALUES (?, ?, '', NULL, ?) ON CONFLICT(source_id) DO NOTHING",
        params![source_id, phases(&v.source)[0], at.timestamp()],
    )?;
    Ok(())
}

/// Queue at most `rows` (clamped to 1…[`BASELINE_CHUNK_ROWS`]) existing rows of the source
/// and advance the persistent cursor **in the same transaction**; call inside
/// `Database::transaction` once per step. A crash or a `Full` error rolls rows and cursor
/// back together, so resuming from the stored cursor produces neither gaps nor duplicates.
/// Rows excluded by the current store rules/pause are skipped like a live write (§10.4).
/// Super Productivity is one full generation in a single step (§5).
pub fn baseline_step(
    c: &Conn<'_>,
    source_id: &str,
    rows: usize,
    at: Utc,
) -> Result<BaselineProgress> {
    if !c.in_transaction() {
        return Err(Error::Outbox(OutboxError::NotInTransaction));
    }
    let limit = rows.clamp(1, BASELINE_CHUNK_ROWS);
    let Some(sync) = Emitter::open_unfrozen(c, at)? else {
        return Err(Error::Outbox(OutboxError::NotEnabled));
    };
    let Some(v) = outbox::source_version(c, source_id)? else {
        return Err(Error::Outbox(OutboxError::UnknownSource));
    };
    let Some(state) = baseline_state(c, source_id)? else {
        return invalid("Baseline başlatılmadı");
    };
    if let Some(head) = state.final_head {
        return Ok(BaselineProgress::Done { final_head: head });
    }
    let order = phases(&v.source);
    let index = order
        .iter()
        .position(|p| *p == state.phase)
        .ok_or(Error::Outbox(OutboxError::Corrupt("baseline evresi bozuk")))?;
    let rules = Ingest::store_rules(c)?;
    let (queued, exhausted, cursor) = match state.phase.as_str() {
        "events" => baseline_events(c, &sync, &v, &state.cursor, limit, &rules)?,
        "snapshots" => baseline_snapshots(c, &sync, &v, &state.cursor, limit, &rules)?,
        "usage" => baseline_usage(c, &sync, &state.cursor, limit, &rules)?,
        _ => baseline_sp(c, &sync, &rules)?,
    };
    if !exhausted {
        c.execute(
            "UPDATE sync_baseline SET cursor = ?, updated_at = ? WHERE source_id = ?",
            params![cursor, at.timestamp(), source_id],
        )?;
        return Ok(BaselineProgress::Continue { rows: queued });
    }
    match order.get(index + 1) {
        Some(next) => {
            c.execute(
                "UPDATE sync_baseline SET phase = ?, cursor = '', updated_at = ? WHERE source_id = ?",
                params![next, at.timestamp(), source_id],
            )?;
            Ok(BaselineProgress::Continue { rows: queued })
        }
        None => {
            let head = outbox::head(c)?.unwrap_or(0);
            c.execute(
                "UPDATE sync_baseline SET phase = 'done', cursor = '', final_head = ?, \
                 updated_at = ? WHERE source_id = ?",
                params![head as i64, at.timestamp(), source_id],
            )?;
            Ok(BaselineProgress::Done { final_head: head })
        }
    }
}

type StepOutcome = (u64, bool, String);

fn baseline_events(
    c: &Conn<'_>,
    sync: &Emitter,
    v: &SourceVersion,
    cursor: &str,
    limit: usize,
    rules: &[(String, String)],
) -> Result<StepOutcome> {
    let sql = format!(
        "SELECT {} FROM events WHERE source = ? AND id > ? ORDER BY id LIMIT ?",
        crate::ingest::EVENT_COLUMNS
    );
    let rows: Vec<Result<Event>> = c.all(&sql, params![v.source, cursor, limit as i64], |r| {
        crate::ingest::event_from_row(r)
    })?;
    let (mut queued, mut last) = (0, cursor.to_owned());
    let read = rows.len();
    for event in rows {
        let event = event?;
        last = event.id.clone();
        let paused = event.kind == kapi_model::EventKind::Instant
            && Ingest::moment_paused_in(c, event.started_at)?;
        if paused || matches_rules(rules, &Ingest::event_probe_of(&event)) {
            continue;
        }
        sync.event_put(c, &event)?;
        queued += 1;
    }
    Ok((queued, read < limit, last))
}

fn baseline_snapshots(
    c: &Conn<'_>,
    sync: &Emitter,
    v: &SourceVersion,
    cursor: &str,
    limit: usize,
    rules: &[(String, String)],
) -> Result<StepOutcome> {
    let (after_kind, after_key): (String, String) = if cursor.is_empty() {
        (String::new(), String::new())
    } else {
        serde_json::from_str(cursor)?
    };
    let rows: Vec<(String, String, String, String)> = c.all(
        "SELECT kind, item_key, payload_json, generation FROM source_snapshots \
         WHERE source = ? AND (kind, item_key) > (?, ?) ORDER BY kind, item_key LIMIT ?",
        params![v.source, after_kind, after_key, limit as i64],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let read = rows.len();
    let mut queued = 0;
    let mut last = (after_kind, after_key);
    for (kind, key, payload, generation) in rows {
        last = (kind.clone(), key.clone());
        let payload: Value = serde_json::from_str(&payload)?;
        if matches_rules(rules, &Ingest::snapshot_probe_of(&payload)) {
            continue;
        }
        sync.source_snapshot_put(c, &v.source, &kind, &key, &generation, &payload)?;
        queued += 1;
    }
    Ok((queued, read < limit, serde_json::to_string(&last)?))
}

fn baseline_usage(
    c: &Conn<'_>,
    sync: &Emitter,
    cursor: &str,
    limit: usize,
    rules: &[(String, String)],
) -> Result<StepOutcome> {
    let (after_hour, after_kind): (String, String) = if cursor.is_empty() {
        (String::new(), String::new())
    } else {
        serde_json::from_str(cursor)?
    };
    let slices: Vec<(String, String)> = c.all(
        "SELECT DISTINCT hour, kind FROM usage_hours WHERE device_id = ? \
         AND (hour, kind) > (?, ?) ORDER BY hour, kind LIMIT ?",
        params![sync.device_id, after_hour, after_kind, limit as i64],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let read = slices.len();
    let Some(v) = sync.version(c, "activitywatch", true, true)? else {
        let last = slices.last().cloned().unwrap_or((after_hour, after_kind));
        return Ok((0, read < limit, serde_json::to_string(&last)?));
    };
    let mut queued = 0;
    let mut last = (after_hour, after_kind);
    for (hour, kind) in slices {
        last = (hour.clone(), kind.clone());
        let parsed = Utc::parse(&hour)?;
        if Ingest::usage_hour_paused_in(c, parsed)? {
            continue;
        }
        let kind_enum = UsageKind::parse(&kind).ok_or(Error::Invalid)?;
        let kept: Vec<UsageRow> = usage_rows(c, &hour, &kind, &sync.device_id)?
            .into_iter()
            .filter(|row| !matches_rules(rules, &[(kind_enum.as_str(), vec![row.name.clone()])]))
            .collect();
        if kept.is_empty() {
            continue;
        }
        let body = Body::UsageReplace(UsageReplace {
            hour,
            kind: kind_enum,
            device_id: sync.device_id.clone(),
            rows: kept,
        });
        sync.emit(c, &v, body, None)?;
        queued += 1;
    }
    Ok((queued, read < limit, serde_json::to_string(&last)?))
}

fn baseline_sp(c: &Conn<'_>, sync: &Emitter, rules: &[(String, String)]) -> Result<StepOutcome> {
    let mut tasks = Vec::new();
    let mut days = Vec::new();
    let stored: Vec<(String, String)> = c.all(
        "SELECT kind, payload_json FROM source_snapshots WHERE source = 'superproductivity' \
         AND kind IN ('task', 'workday') ORDER BY kind, item_key",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    for (kind, payload) in stored {
        let value: Value = serde_json::from_str(&payload)?;
        if kind == "task" {
            tasks.push(ProductivityTask::from_value(&value)?);
        } else {
            days.push(ProductivityDay::from_value(&value)?);
        }
    }
    let by_id: HashMap<&str, &ProductivityTask> =
        tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
    let blocked = Ingest::blocked_tasks(rules, &tasks, &by_id)?;
    let kept_tasks: Vec<ProductivityTask> = tasks
        .iter()
        .filter(|t| !blocked.contains(t.task_id.as_str()))
        .cloned()
        .collect();
    let mut kept_days = Vec::new();
    for day in days
        .iter()
        .filter(|d| !blocked.contains(d.task_id.as_str()))
    {
        let (start, end) = day.bounds()?;
        if !Ingest::interval_paused(c, start, end)? {
            kept_days.push(day.clone());
        }
    }
    let queued = (kept_tasks.len() + kept_days.len()) as u64;
    sync.sp_generation(c, &kept_tasks, &kept_days)?;
    Ok((queued, true, String::new()))
}
