//! Transport-independent signed receipts and outbox ACK release (§7, §8).
//!
//! Both the folder transport (`root/<receiver>/receipts/<author>.ack`) and the HTTPS push
//! transport (`POST /v1/sync/packets` ACK body) carry the exact same [`ReceiptDoc`] and
//! advance the outbox through [`store_receipt`] + [`release_acknowledged`].
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::stored_trust::StoredTrust;
use crate::trust::DeviceStatus;
use kapi_crypto::{sign, Key};
use kapi_store::sync_outbox::{self as outbox, ZERO_HASH};
use kapi_store::Database;
use kapi_sync::canonical::{
    cj, decode_b64url, encode_b64url, is_sha256_hex, is_uuid, parse_strict,
};
use serde_json::{json, Value};

/// Receipt documents are at most 4 KiB (§7).
pub const MAX_RECEIPT_BYTES: usize = 4096;
const RECEIPT_DOMAIN: &[u8] = b"kapi-receipt-v1\0";

/// The signed receipt document (§7). Public, 4 KiB at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptDoc {
    pub group_id: String,
    pub receiver: String,
    pub control_revision: u64,
    pub author: String,
    pub applied_seq: u64,
    pub hash: String,
}

impl ReceiptDoc {
    fn unsigned(&self) -> Value {
        json!({
            "v": 1,
            "group_id": self.group_id,
            "receiver_device_id": self.receiver,
            "control_revision": self.control_revision,
            "author_device_id": self.author,
            "applied_seq": self.applied_seq,
            "last_packet_sha256": self.hash,
        })
    }

    fn message(&self) -> Result<Vec<u8>> {
        Ok([RECEIPT_DOMAIN, &cj(&self.unsigned())?].concat())
    }

    /// Canonical signed bytes.
    pub fn sign(&self, seed: &Key) -> Result<Vec<u8>> {
        let signature = sign(seed, &self.message()?);
        let mut value = self.unsigned();
        value["signature"] = Value::String(encode_b64url(&signature));
        let bytes = cj(&value)?;
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(Error::BadPacket("receipt size"));
        }
        Ok(bytes)
    }

    /// Strict parse and signature check against `public`.
    pub fn open(bytes: &[u8], public: &[u8; 32]) -> Result<Self> {
        let bad = Error::BadPacket("receipt");
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(bad);
        }
        let value = parse_strict(bytes, MAX_RECEIPT_BYTES)?;
        let object = value.as_object().ok_or(Error::BadPacket("receipt"))?;
        const KEYS: [&str; 8] = [
            "v",
            "group_id",
            "receiver_device_id",
            "control_revision",
            "author_device_id",
            "applied_seq",
            "last_packet_sha256",
            "signature",
        ];
        if object.len() != KEYS.len() || KEYS.iter().any(|k| !object.contains_key(*k)) {
            return Err(Error::BadPacket("receipt fields"));
        }
        let text = |k: &str| -> Result<String> {
            object[k]
                .as_str()
                .map(str::to_owned)
                .ok_or(Error::BadPacket("receipt field"))
        };
        let number = |k: &str| -> Result<u64> {
            object[k].as_u64().ok_or(Error::BadPacket("receipt number"))
        };
        if number("v")? != 1 {
            return Err(Error::BadPacket("receipt version"));
        }
        let doc = Self {
            group_id: text("group_id")?,
            receiver: text("receiver_device_id")?,
            control_revision: number("control_revision")?,
            author: text("author_device_id")?,
            applied_seq: number("applied_seq")?,
            hash: text("last_packet_sha256")?,
        };
        if !is_uuid(&doc.group_id, None)
            || !is_uuid(&doc.receiver, None)
            || !is_uuid(&doc.author, None)
            || !is_sha256_hex(&doc.hash)
            || (doc.applied_seq == 0) != (doc.hash == ZERO_HASH)
        {
            return Err(Error::BadPacket("receipt values"));
        }
        let signature: [u8; 64] = decode_b64url(&text("signature")?)
            .and_then(|b| b.try_into().ok())
            .ok_or(Error::BadPacket("receipt signature"))?;
        kapi_crypto::verify(public, &doc.message()?, &signature)
            .map_err(|_| Error::BadPacket("receipt signature"))?;
        Ok(doc)
    }
}

/// Never lowers the stored ACK; equal seq with another hash and positions that are
/// not one of our own packet boundaries are rejected. `true` when something advanced.
pub(crate) fn store_receipt(
    db: &Database,
    clock: &dyn Clock,
    device_id: &str,
    doc: &ReceiptDoc,
    signed: &[u8],
) -> Result<bool> {
    let at = clock.now();
    db.transaction(|c| {
        kapi_store::sync_ledger::store_receipt(
            c,
            &doc.receiver,
            device_id,
            doc.applied_seq,
            &doc.hash,
            signed,
            at,
        )
    })
    .map_err(Error::from)
}

/// Release the outbox through the newest own packet that every *required* receiver
/// acknowledged with a verified receipt. Own packets (DB) and files are never deleted:
/// v1.0 prunes no history (§7). An unreadable receiver set releases nothing; an empty one
/// (nobody to wait for) releases; receivers the control chain revoked leave the set, unknown
/// ones stay in it.
pub(crate) fn release_acknowledged(
    db: &Database,
    device_id: &str,
    trust: &StoredTrust,
    only: Option<&str>,
) -> Result<u64> {
    let packets = db.read(|c| outbox::packet_required_receivers(c, device_id))?;
    let acks = db.read(|c| kapi_store::sync_ledger::receipts_for_author(c, device_id))?;
    // K6b: a member that announced its departure no longer acknowledges anything.
    let left: Vec<String> = db.read(kapi_store::sync_leave::left_devices)?;
    let mut through = None;
    for (last, receivers) in packets {
        let Ok(required) = serde_json::from_str::<Vec<String>>(&receivers) else {
            break;
        };
        // HTTPS push (6.4): the server alone acknowledges, whatever receivers were named when
        // the packet was sealed (folder era, or alone in the group).
        let required = match only {
            Some(server) => vec![server.to_owned()],
            None => required,
        };
        let required: Vec<String> = required
            .into_iter()
            .filter(|r| {
                !left.contains(r)
                    && trust
                        .device(r)
                        .is_none_or(|d| d.status != DeviceStatus::Revoked)
            })
            .collect();
        // No required receiver left (sealed while this device was alone, or every
        // receiver was revoked): nobody can acknowledge, so nobody is waited for. The
        // packet itself stays in the DB and the folder for later devices.
        if required
            .iter()
            .any(|r| acks.get(r).is_none_or(|a| *a < last))
        {
            break;
        }
        through = Some(last);
    }
    let Some(through) = through else {
        return Ok(0);
    };
    let released = db.transaction(|c| outbox::ack_through(c, through))?;
    Ok(released.normal.records + released.reserve.records)
}
