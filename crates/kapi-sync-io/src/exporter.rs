//! Exporter (§3.1, §3.2): the next unsealed outbox batch becomes one exact packet.
//!
//! Packet rows, sealed outbox rows and `last_sealed_hash` change in **one** transaction;
//! a retry never re-encrypts because the stored bytes are what gets published.
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::probe::{NoProbe, Point, Probe};
use kapi_crypto::Key;
use kapi_store::sync_outbox::{
    self as outbox, BatchLimits, OutboxRecord, SealedPacket as StoredPacket, MAX_BATCH_RECORDS,
    ZERO_HASH,
};
use kapi_store::{Conn, Database};
use kapi_sync::canonical::{parse_strict, parse_timestamp};
use kapi_sync::model::Record;
use kapi_sync::packet::{header_bytes, seal, SealParams};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// §3.1 packet target: 256 KiB of JSONL or 5 s since the first queued record.
pub const TARGET_BYTES: u64 = 256 * 1024;
pub const MAX_WAIT: Duration = Duration::from_secs(5);

/// Keys are supplied by the caller (no keyring access here).
pub struct Keys<'a> {
    /// `K_packet[key_epoch]` (see `kapi_sync::packet::packet_key`).
    pub packet_key: &'a Key,
    /// Device Ed25519 seed.
    pub signing_seed: &'a Key,
}

/// Newest packet of this device known from outside the DB (receipt, ACK, later a folder
/// scan). Production stops if it is ahead of, or different from, what the DB holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHead {
    pub last_seq: u64,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub struct ExportConfig {
    pub target_bytes: u64,
    pub max_records: u64,
    pub max_wait: Duration,
    /// JSON array of receiver ids whose ACK releases the records.
    pub required_receivers_json: String,
}
impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            target_bytes: TARGET_BYTES,
            max_records: MAX_BATCH_RECORDS,
            max_wait: MAX_WAIT,
            required_receivers_json: "[]".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketInfo {
    pub first_seq: u64,
    pub last_seq: u64,
    pub hash: String,
    pub bytes: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Produced {
    Sealed(PacketInfo),
    /// Nothing unsealed (or sync off).
    Idle,
    /// Batch below target and younger than `max_wait`.
    Waiting(Duration),
}

pub struct Exporter {
    clock: Arc<dyn Clock>,
    config: ExportConfig,
    probe: Arc<dyn Probe>,
    remote: Option<RemoteHead>,
}

impl Exporter {
    pub fn new(clock: Arc<dyn Clock>, config: ExportConfig) -> Self {
        Self {
            clock,
            config,
            probe: Arc::new(NoProbe),
            remote: None,
        }
    }
    pub fn with_probe(mut self, probe: Arc<dyn Probe>) -> Self {
        self.probe = probe;
        self
    }
    pub fn set_remote_head(&mut self, head: Option<RemoteHead>) {
        self.remote = head;
    }

    /// Seal at most one packet. `flush` ignores the 5 s wait (shutdown, tests).
    pub fn produce_next(&self, db: &Database, keys: &Keys<'_>, flush: bool) -> Result<Produced> {
        let mut failure: Option<Error> = None;
        let outcome = db.transaction(|c| match self.in_tx(c, keys, flush) {
            Ok(produced) => Ok(produced),
            Err(error) => {
                failure = Some(error);
                // Any error rolls the whole transaction back.
                Err(kapi_store::Error::Invalid)
            }
        });
        match (outcome, failure) {
            (Ok(produced), _) => Ok(produced),
            (Err(_), Some(error)) => Err(error),
            (Err(error), None) => Err(error.into()),
        }
    }

    /// Seal packets until the queue is idle or waiting.
    pub fn produce_all(
        &self,
        db: &Database,
        keys: &Keys<'_>,
        flush: bool,
    ) -> Result<Vec<PacketInfo>> {
        let mut all = Vec::new();
        while let Produced::Sealed(info) = self.produce_next(db, keys, flush)? {
            all.push(info);
        }
        Ok(all)
    }

    fn in_tx(&self, c: &Conn<'_>, keys: &Keys<'_>, flush: bool) -> Result<Produced> {
        let Some((group_id, control_revision, key_epoch, last_hash)) = c.one(
            "SELECT group_id, control_revision, key_epoch, last_sealed_hash FROM sync_group WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?
        else {
            return Ok(Produced::Idle);
        };
        if control_revision < 1 || key_epoch < 1 {
            // Header counters start at 1 (§3.1); revision 0 means no signed control record yet.
            return Err(Error::ChainBroken("control_revision/key_epoch below 1"));
        }
        let device_id = kapi_store::device::device_id_in(c)?;
        let limits = BatchLimits {
            max_records: self.config.max_records,
            max_bytes: self.config.target_bytes,
        };
        let Some(batch) = outbox::next_batch(c, &limits)? else {
            return Ok(Produced::Idle);
        };
        let status = outbox::status(c)?.ok_or(Error::NotEnabled)?;
        let now = self.clock.now();
        let count = batch.records.len() as u64;
        let full = count >= self.config.max_records.min(MAX_BATCH_RECORDS)
            || batch.total_bytes >= self.config.target_bytes
            || status.unsealed.records > count;
        if !full && !flush {
            let waited = status
                .oldest_unsealed_at
                .as_deref()
                .and_then(|t| parse_timestamp(t).ok())
                .map_or(0, |t| now.micros_since(t).max(0));
            let wait = i64::try_from(self.config.max_wait.as_micros()).unwrap_or(i64::MAX);
            if waited < wait {
                let left = u64::try_from(wait - waited).unwrap_or(0);
                return Ok(Produced::Waiting(Duration::from_micros(left)));
            }
        }
        self.check_chain(c, &device_id, &last_hash, batch.first_seq())?;

        let records = batch
            .records
            .iter()
            .map(to_record)
            .collect::<Result<Vec<_>>>()?;
        let created_at = now.timestamp();
        let params = SealParams {
            group_id: &group_id,
            device_id: &device_id,
            control_revision: u64::try_from(control_revision)
                .map_err(|_| Error::ChainBroken("control_revision"))?,
            key_epoch: u64::try_from(key_epoch).map_err(|_| Error::ChainBroken("key_epoch"))?,
            created_at: &created_at,
            prev_packet_sha256: &last_hash,
        };
        let sealed = seal(&params, &records, keys.packet_key, keys.signing_seed)?;
        let header = header_bytes(&sealed.header)?;
        outbox::seal(
            c,
            &StoredPacket {
                first_seq: batch.first_seq(),
                last_seq: batch.last_seq(),
                hash: &sealed.packet_sha256,
                prev_hash: &last_hash,
                header: &header,
                packet: &sealed.bytes,
                required_receivers_json: &self.config.required_receivers_json,
                batch_redact_epoch: batch.redact_epoch,
                at: now,
            },
        )?;
        if self.probe.hit(Point::DbCommit).is_some() {
            return Err(Error::Injected(Point::DbCommit));
        }
        Ok(Produced::Sealed(PacketInfo {
            first_seq: batch.first_seq(),
            last_seq: batch.last_seq(),
            hash: sealed.packet_sha256,
            bytes: sealed.bytes.len(),
            created_at,
        }))
    }

    /// §3.2: stop when the DB is behind or inconsistent with its own chain.
    fn check_chain(
        &self,
        c: &Conn<'_>,
        device_id: &str,
        last_hash: &str,
        first_seq: u64,
    ) -> Result<()> {
        let newest = c.one(
            "SELECT last_seq, hash FROM sync_packets WHERE author = ? ORDER BY first_seq DESC LIMIT 1",
            [device_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        let (db_last, db_hash) = match newest {
            Some((last, hash)) => (u64::try_from(last).unwrap_or(0), hash),
            None => (0, ZERO_HASH.to_owned()),
        };
        if db_hash != last_hash {
            return Err(Error::ChainBroken(
                "last_sealed_hash does not match newest packet",
            ));
        }
        if first_seq != db_last + 1 {
            return Err(Error::ChainBroken("gap between newest packet and queue"));
        }
        if let Some(remote) = &self.remote {
            if remote.last_seq > db_last {
                return Err(Error::DbBehindChain);
            }
            if remote.last_seq == db_last && remote.hash != db_hash {
                return Err(Error::LocalFork);
            }
        }
        Ok(())
    }
}

/// Outbox row -> wire record. The stored payload is the canonical body JSON.
fn to_record(row: &OutboxRecord) -> Result<Record> {
    let body = parse_strict(&row.payload, 64 * 1024)?;
    let (source_id, generation, epoch) = match &row.source {
        Some(s) => (
            json!(s.source_id),
            json!(s.owner_generation),
            json!(s.data_epoch),
        ),
        None => (json!(null), json!(null), json!(null)),
    };
    let envelope = json!({
        "type": row.record_type,
        "version": row.version,
        "seq": row.seq,
        "op_id": row.op_id,
        "source_id": source_id,
        "owner_generation": generation,
        "data_epoch": epoch,
        "body": body,
    });
    Ok(Record::from_value(&envelope)?)
}
