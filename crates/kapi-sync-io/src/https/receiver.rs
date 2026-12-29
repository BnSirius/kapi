// ---- receiver: results ------------------------------------------------------------------

use super::{PushGate, AUTH_CODE, IN_PROCESS_CLIENT};
use crate::clock::Clock;
use crate::error::Error;
use crate::importer::{Importer, Outcome, Wait};
use crate::receipt::ReceiptDoc;
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceStatus, MAX_CONTROL_BYTES};
use kapi_store::sync_control as control;
use kapi_store::sync_control::ControlOutcome;
use kapi_store::Database;
use kapi_sync::canonical::encode_b64url;
use kapi_sync::packet::Frame;
use serde_json::{json, Value};
use std::sync::Arc;

/// A refusal: HTTP status plus a fixed code. Never carries content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    pub status: u16,
    pub code: &'static str,
    /// `GAP`: the next sequence number the receiver expects from this author.
    pub expected_seq: Option<u64>,
    /// Control `WAIT_CONTROL`: the next revision the receiver expects.
    pub expected_revision: Option<u64>,
    pub retry_after: Option<u64>,
}
impl Reject {
    pub fn new(status: u16, code: &'static str) -> Self {
        Self {
            status,
            code,
            expected_seq: None,
            expected_revision: None,
            retry_after: None,
        }
    }
    /// P.2 / V11: every refusal that happens before the caller's signature is proven (unknown
    /// device, revoked device, wrong group, own or server id, bad signature, malformed or stale
    /// `x-kapi-auth`) is this one answer, so a stranger learns nothing about the trust set.
    pub fn auth() -> Self {
        Self::new(401, AUTH_CODE)
    }
    pub fn body(&self) -> Value {
        let mut body = json!({ "code": self.code });
        if let Some(seq) = self.expected_seq {
            body["expected_seq"] = json!(seq);
        }
        if let Some(revision) = self.expected_revision {
            body["expected_revision"] = json!(revision);
        }
        body
    }
}

/// The acknowledgement of a durably applied packet. `receipt` is the receiver's signed
/// [`ReceiptDoc`]; `ack_seq`/`ack_id` repeat its position (highest applied seq and the hash
/// of that packet) for readers that do not parse it. A sender trusts only the receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    pub duplicate: bool,
    pub ack_seq: u64,
    pub ack_id: String,
    pub receipt: Vec<u8>,
}
impl Ack {
    pub fn to_json(&self) -> Value {
        json!({
            "status": if self.duplicate { "duplicate" } else { "applied" },
            "ack_seq": self.ack_seq,
            "ack_id": self.ack_id,
            "receipt": encode_b64url(&self.receipt),
        })
    }
}

pub(crate) fn reject_of(error: &Error) -> Reject {
    use kapi_sync::Error as Wire;
    match error {
        Error::Store(kapi_store::Error::Locked) => Reject::new(503, "SYNC_LOCKED"),
        Error::Store(_) => Reject::new(503, "SYNC_STORE"),
        Error::Quota => Reject {
            retry_after: Some(5),
            ..Reject::new(429, "QUOTA")
        },
        Error::Sync(Wire::UpgradeRequired) => Reject::new(426, "UPGRADE_REQUIRED"),
        Error::Sync(Wire::BadSignature) => Reject::new(401, "BAD_SIGNATURE"),
        Error::Sync(e) => Reject::new(400, e.code()),
        Error::WrongGroup => Reject::new(401, "WRONG_GROUP"),
        Error::Revoked => Reject::new(403, "DEVICE_REVOKED"),
        Error::DeviceLeft => Reject::new(403, "DEVICE_LEFT"),
        Error::Unauthorized => Reject::new(403, "NOT_AUTHORIZED"),
        Error::NotEnabled => Reject::new(409, "SYNC_NOT_ENABLED"),
        Error::ChainFork
        | Error::Overlap
        | Error::ReplayOrFork
        | Error::AuthorHalted
        | Error::OpConflict
        | Error::EventConflict
        | Error::SnapshotConflict
        | Error::HandoffConflict
        | Error::PurgeConflict => Reject::new(409, error.code()),
        _ => Reject::new(500, "SYNC_FAILED"),
    }
}

pub(crate) fn wait_reject(wait: Wait) -> Reject {
    match wait {
        Wait::Upgrade => Reject::new(426, "UPGRADE_REQUIRED"),
        other => Reject::new(409, other.code()),
    }
}

/// Receive one packet. Order: size, concurrency + client bucket, vault/trust, frame, group, known and
/// active device, signature, server-wide byte budget, per-device budget, importer. The returned [`Ack`] exists only
/// after the importer committed the packet (or recognized it as already applied).
pub fn receive_packet(
    db: &Database,
    importer: &Importer,
    clock: &dyn Clock,
    gate: &PushGate,
    bytes: &[u8],
) -> std::result::Result<Ack, Reject> {
    receive_packet_from(db, importer, clock, gate, IN_PROCESS_CLIENT, bytes)
}

/// [`receive_packet`] for the request of network client `client` (the resolved client
/// address; it keys the pre-authentication token bucket).
pub fn receive_packet_from(
    db: &Database,
    importer: &Importer,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    bytes: &[u8],
) -> std::result::Result<Ack, Reject> {
    if bytes.is_empty() || bytes.len() > gate.limits().max_packet_bytes {
        return Err(Reject::new(413, "PACKET_TOO_LARGE"));
    }
    let now = clock.now().micros();
    let _global = gate.admit_anonymous(client, now)?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&Error::from(e)))?
        .ok_or_else(|| Reject::new(409, "SYNC_NOT_ENABLED"))?;
    let (me, keys) = db
        .read(|c| {
            Ok((
                kapi_store::device::device_id_in(c)?,
                control::device_keys(c)?,
            ))
        })
        .map_err(|_| Reject::new(503, "SYNC_STORE"))?;
    let keys = keys.ok_or_else(|| Reject::new(409, "SYNC_NOT_ENABLED"))?;
    let frame = Frame::parse(bytes).map_err(|e| reject_of(&Error::from(e)))?;
    let header = frame.header().clone();
    if header.group_id != trust.group_id() {
        return Err(Reject::auth());
    }
    let Some(device) = trust.device(&header.device_id) else {
        return Err(Reject::auth());
    };
    if device.status == DeviceStatus::Revoked || header.device_id == me {
        return Err(Reject::auth());
    }
    frame.verify(&device.sign_pk).map_err(|_| Reject::auth())?;
    // Authenticated from here on: only now is the server-wide byte budget spent.
    gate.charge_global(now, bytes.len())?;
    gate.note_verified(client, now);
    let _device = gate.admit_device(&header.device_id, now, bytes.len())?;

    let outcome = importer
        .accept(db, &trust, bytes)
        .map_err(|e| reject_of(&e))?;
    let (receipt, duplicate) = match outcome {
        Outcome::Applied(r) => (r, false),
        Outcome::Duplicate(r) => (r, true),
        Outcome::Gap { expected } => {
            return Err(Reject {
                expected_seq: Some(expected),
                ..Reject::new(409, "SEQUENCE_GAP")
            })
        }
        Outcome::Waiting(wait) => return Err(wait_reject(wait)),
    };
    // Importing may have advanced the chain (a waiting packet unblocked): sign with the
    // revision the receiver holds now.
    let revision = StoredTrust::load(db)
        .ok()
        .flatten()
        .map_or_else(|| trust.control_revision(), |t| t.control_revision());
    let doc = ReceiptDoc {
        group_id: trust.group_id(),
        receiver: me,
        control_revision: revision.max(1),
        author: receipt.author.clone(),
        applied_seq: receipt.applied_seq,
        hash: receipt.hash.clone(),
    };
    let signed = doc
        .sign(&keys.sign_seed)
        .map_err(|_| Reject::new(500, "SYNC_FAILED"))?;
    Ok(Ack {
        duplicate,
        ack_seq: receipt.applied_seq,
        ack_id: receipt.hash,
        receipt: signed,
    })
}

/// What a control document did at the receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlAck {
    pub duplicate: bool,
    pub revision: u64,
}
impl ControlAck {
    pub fn to_json(&self) -> Value {
        json!({
            "status": if self.duplicate { "duplicate" } else { "applied" },
            "revision": self.revision,
        })
    }
}

/// Receive one owner-signed control document. No session or device is involved: the root
/// signature (checked by the pinned anchor) and the chain rules decide. A document that
/// advanced the chain also retries waiting packets and applies authorized purges.
pub fn receive_control(
    db: &Database,
    importer: &Importer,
    clock: &Arc<dyn Clock>,
    gate: &PushGate,
    bytes: &[u8],
) -> std::result::Result<ControlAck, Reject> {
    receive_control_from(db, importer, clock, gate, IN_PROCESS_CLIENT, bytes)
}

/// [`receive_control`] for the request of network client `client`.
pub fn receive_control_from(
    db: &Database,
    importer: &Importer,
    clock: &Arc<dyn Clock>,
    gate: &PushGate,
    client: &str,
    bytes: &[u8],
) -> std::result::Result<ControlAck, Reject> {
    if bytes.is_empty() || bytes.len() > MAX_CONTROL_BYTES {
        return Err(Reject::new(413, "CONTROL_TOO_LARGE"));
    }
    let now = clock.now();
    let _global = gate.admit_anonymous(client, now.micros())?;
    // The owner signature is checked inside `accept_control`; refuse early when the budget
    // is already used up, but spend it only for a document that advanced the chain.
    gate.global_room(now.micros(), bytes.len())?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&Error::from(e)))?
        .ok_or_else(|| Reject::new(409, "SYNC_NOT_ENABLED"))?;
    let outcome = db
        .transaction(|c| control::accept_control(c, bytes, now))
        .map_err(|e| match e {
            kapi_store::Error::Locked => Reject::new(503, "SYNC_LOCKED"),
            kapi_store::Error::Value(_) | kapi_store::Error::Invalid => {
                Reject::new(400, "CONTROL_INVALID")
            }
            _ => Reject::new(503, "SYNC_STORE"),
        })?;
    match outcome {
        ControlOutcome::Advanced { revision } => {
            // Only a fresh, owner-signed advance spends the budget (replays of the stored
            // head, forks and gaps are no proof of the owner's hand).
            let _ = gate.charge_global(now.micros(), bytes.len());
            if let Ok(Some(fresh)) = StoredTrust::load(db) {
                let _ = importer.drain_pending(db, &fresh);
            }
            let _ = crate::worker::apply_control_purges(db, clock);
            Ok(ControlAck {
                duplicate: false,
                revision,
            })
        }
        ControlOutcome::Duplicate | ControlOutcome::Stale => Ok(ControlAck {
            duplicate: true,
            revision: trust.control_revision(),
        }),
        ControlOutcome::Fork => Err(Reject::new(409, "CONTROL_FORK")),
        ControlOutcome::WaitControl => Err(Reject {
            expected_revision: Some(trust.control_revision() + 1),
            ..Reject::new(409, "WAIT_CONTROL")
        }),
    }
}
