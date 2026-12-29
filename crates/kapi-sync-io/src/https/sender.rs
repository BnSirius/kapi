// ---- sender -----------------------------------------------------------------------------

use super::{
    CONTROL_CONTENT_TYPE, CONTROL_PATH, MAX_REPLY_BYTES, PACKET_CONTENT_TYPE, PACKET_PATH,
};
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::receipt::{release_acknowledged, store_receipt, ReceiptDoc};
use crate::stored_trust::StoredTrust;
use crate::trust::DeviceStatus;
use kapi_store::sync_control as control;
use kapi_store::sync_state::PushTarget;
use kapi_store::Database;
use kapi_sync::canonical::decode_b64url;
use kapi_sync::packet::packet_sha256;
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushKind {
    Packet,
    Control,
    /// Owner only: a key capsule for the server's mailbox (`POST /v1/sync/keys`).
    Capsule,
}
impl PushKind {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Packet => PACKET_PATH,
            Self::Control => CONTROL_PATH,
            Self::Capsule => crate::pull::KEYS_PATH,
        }
    }
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Packet => PACKET_CONTENT_TYPE,
            Self::Control => CONTROL_CONTENT_TYPE,
            Self::Capsule => crate::pull::CAPSULE_CONTENT_TYPE,
        }
    }
}

/// What came back. `body` is at most [`MAX_REPLY_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushReply {
    pub status: u16,
    pub body: Vec<u8>,
    pub retry_after: Option<u64>,
}

/// A failure before an answer existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushFail {
    /// The target URL is not acceptable (not `https`, no host, query, ...).
    Url,
    Network,
    Timeout,
    /// The answer was larger than [`MAX_REPLY_BYTES`] or compressed.
    Reply,
}
impl PushFail {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Url => "PUSH_URL",
            Self::Network => "PUSH_NETWORK",
            Self::Timeout => "PUSH_TIMEOUT",
            Self::Reply => "PUSH_REPLY",
        }
    }
}

/// Blocking transport of the sender. `base_url` is the target as configured; the
/// implementation appends `path` (and optional query), applies any `content_type` /
/// `x-kapi-auth` / `body`, and must not follow redirects, fall back to plain HTTP (loopback
/// excepted) or read more than `max_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushMethod {
    Get,
    Post,
}

#[derive(Debug, Clone, Copy)]
pub struct PushRequest<'a> {
    pub base_url: &'a str,
    pub method: PushMethod,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub auth: Option<&'a str>,
    pub body: Option<&'a [u8]>,
    pub max_bytes: usize,
    /// Packet/control/capsule uploads use the upload timeout instead of the short RPC timeout.
    pub long_timeout: bool,
}

impl<'a> PushRequest<'a> {
    pub fn post_push(base_url: &'a str, kind: PushKind, body: &'a [u8]) -> Self {
        Self {
            base_url,
            method: PushMethod::Post,
            path: kind.path(),
            content_type: Some(kind.content_type()),
            auth: None,
            body: Some(body),
            max_bytes: MAX_REPLY_BYTES,
            long_timeout: true,
        }
    }

    pub fn get(base_url: &'a str, path: &'a str, auth: &'a str, max_bytes: usize) -> Self {
        Self {
            base_url,
            method: PushMethod::Get,
            path,
            content_type: None,
            auth: Some(auth),
            body: None,
            max_bytes,
            long_timeout: false,
        }
    }

    pub fn post_signed(
        base_url: &'a str,
        path: &'a str,
        auth: &'a str,
        body: &'a [u8],
        max_bytes: usize,
    ) -> Self {
        Self {
            base_url,
            method: PushMethod::Post,
            path,
            content_type: Some("application/json"),
            auth: Some(auth),
            body: Some(body),
            max_bytes,
            long_timeout: false,
        }
    }

    pub fn post_json(base_url: &'a str, path: &'a str, body: &'a [u8], max_bytes: usize) -> Self {
        Self {
            base_url,
            method: PushMethod::Post,
            path,
            content_type: Some("application/json"),
            auth: None,
            body: Some(body),
            max_bytes,
            long_timeout: false,
        }
    }

    pub fn get_json(base_url: &'a str, path: &'a str, max_bytes: usize) -> Self {
        Self {
            base_url,
            method: PushMethod::Get,
            path,
            content_type: None,
            auth: None,
            body: None,
            max_bytes,
            long_timeout: false,
        }
    }
}

pub trait PushTransport: Send + Sync {
    fn send(&self, request: PushRequest<'_>) -> std::result::Result<PushReply, PushFail>;
}

/// Delay before attempt number `failures` (1-based): 1, 2, 4, 8, 16, 32, then 60 seconds,
/// with up to +-20 % jitter. `jitter_permille` is in `-1000..=1000`.
pub fn retry_delay(failures: u32, jitter_permille: i64) -> Duration {
    let base_ms = (1000u64 << failures.saturating_sub(1).min(6)).min(60_000);
    let jitter = jitter_permille.clamp(-1000, 1000);
    let ms = base_ms as i64 + base_ms as i64 * jitter / 5000;
    Duration::from_millis(ms.max(0) as u64)
}

/// How a round ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// Everything pending was delivered (or nothing was pending).
    None,
    /// Network error, `429`, `503`, an answer that is not a valid ACK: retry with backoff.
    Retry(Option<u64>),
    /// `400/401/403/404/409/413/426...`: not retried quickly; the owner has to look.
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliverReport {
    pub delivered: usize,
    pub released_records: u64,
    pub error: Option<&'static str>,
    pub halt: Halt,
}
impl DeliverReport {
    fn new() -> Self {
        Self {
            delivered: 0,
            released_records: 0,
            error: None,
            halt: Halt::None,
        }
    }
    fn stop(mut self, error: &'static str, halt: Halt) -> Self {
        self.error = Some(error);
        self.halt = halt;
        self
    }
}

pub(crate) fn status_code(status: u16) -> &'static str {
    match status {
        400 => "PUSH_400",
        401 => "PUSH_401",
        403 => "PUSH_403",
        404 => "PUSH_404",
        409 => "PUSH_409",
        413 => "PUSH_413",
        426 => "PUSH_426",
        429 => "PUSH_429",
        500..=599 => "PUSH_5XX",
        _ => "PUSH_HTTP",
    }
}
pub(crate) fn classify(reply: &PushReply) -> Halt {
    match reply.status {
        429 | 500..=599 => Halt::Retry(reply.retry_after),
        _ => Halt::Rejected,
    }
}

/// Verify the `200` answer to the packet `[first, last]` with hash `hash`. The receipt must
/// carry the pinned server's signature, name this device as author and this group, and cover
/// the packet: at least `last`, and the packet's own hash when it ends exactly there.
fn verify_ack(
    body: &[u8],
    server: &str,
    server_pk: &[u8; 32],
    me: &str,
    group_id: &str,
    last: u64,
    hash: &str,
) -> Option<(ReceiptDoc, Vec<u8>)> {
    let value: Value = serde_json::from_slice(body).ok()?;
    if !matches!(value["status"].as_str(), Some("applied" | "duplicate")) {
        return None;
    }
    let signed = decode_b64url(value["receipt"].as_str()?)?;
    let doc = ReceiptDoc::open(&signed, server_pk).ok()?;
    if doc.receiver != server
        || doc.author != me
        || doc.group_id != group_id
        || doc.applied_seq < last
        || (doc.applied_seq == last && doc.hash != hash)
    {
        return None;
    }
    // The informational copies may not contradict the signed receipt.
    if value.get("ack_seq").and_then(Value::as_u64) != Some(doc.applied_seq)
        || value.get("ack_id").and_then(Value::as_str) != Some(doc.hash.as_str())
    {
        return None;
    }
    Some((doc, signed))
}

/// Deliver this device's sealed packets that the server has not acknowledged, oldest first,
/// at most `max_packets`. Stops at the first packet that is not acknowledged.
pub fn deliver_packets(
    db: &Database,
    clock: &dyn Clock,
    transport: &dyn PushTransport,
    target: &PushTarget,
    max_packets: usize,
) -> Result<DeliverReport> {
    let mut report = DeliverReport::new();
    let Some(trust) = StoredTrust::load(db)? else {
        return Err(Error::NotEnabled);
    };
    let me = kapi_store::device::device_id(db)?;
    let server_pk = match trust.device(&target.server_device_id) {
        Some(d) if d.status == DeviceStatus::Active => d.sign_pk,
        _ => return Ok(report.stop("PUSH_SERVER_UNKNOWN", Halt::Rejected)),
    };
    let group_id = trust.group_id();
    let acked = |db: &Database| -> Result<u64> {
        Ok(db.read(|c| {
            kapi_store::sync_ledger::receipt_applied_seq(c, &target.server_device_id, &me)
        })?)
    };
    let mut from = acked(db)?;
    let mut budget = max_packets;
    let mut rewinds = 0;
    'round: loop {
        let rows = db.read(|c| kapi_store::sync_outbox::packets_after(c, &me, from, budget))?;
        for row in rows {
            let (first, last, hash, bytes) = (row.first_seq, row.last_seq, row.hash, row.packet);
            if packet_sha256(&bytes) != hash {
                return Err(Error::BadPacket("stored bytes do not match stored hash"));
            }
            budget = budget.saturating_sub(1);
            let reply = match transport.send(PushRequest::post_push(
                &target.url,
                PushKind::Packet,
                &bytes,
            )) {
                Ok(reply) => reply,
                Err(fail) => {
                    let halt = if fail == PushFail::Url {
                        Halt::Rejected
                    } else {
                        Halt::Retry(None)
                    };
                    return Ok(report.stop(fail.code(), halt));
                }
            };
            if reply.status == 409 {
                // The server expects an earlier position than our receipt says (restored
                // backup): rewind once to its position and resend from there (bounded by the
                // round's packet budget). Our packets are never deleted, so they exist.
                if let Some(expected) = gap_position(&reply.body, first) {
                    if rewinds == 0
                        && budget > 0
                        && rewind_receipt(db, &target.server_device_id, &me, expected)?
                    {
                        rewinds += 1;
                        from = expected - 1;
                        continue 'round;
                    }
                    return Ok(report.stop("PUSH_GAP", Halt::Rejected));
                }
            }
            if reply.status != 200 {
                let halt = classify(&reply);
                return Ok(report.stop(status_code(reply.status), halt));
            }
            let Some((doc, signed)) = verify_ack(
                &reply.body,
                &target.server_device_id,
                &server_pk,
                &me,
                &group_id,
                last,
                &hash,
            ) else {
                return Ok(report.stop("PUSH_BAD_ACK", Halt::Retry(None)));
            };
            store_receipt(db, clock, &me, &doc, &signed)?;
            if acked(db)? < last {
                // The receipt names a position that is not one of our packet boundaries.
                return Ok(report.stop("PUSH_BAD_ACK", Halt::Retry(None)));
            }
            let through = acked(db)?;
            db.transaction(|c| {
                kapi_store::sync_outbox::mark_packets_published_through(c, &me, through)
            })?;
            report.released_records +=
                release_acknowledged(db, &me, &trust, Some(&target.server_device_id))?;
            report.delivered += 1;
        }
        break;
    }
    Ok(report)
}

/// `SEQUENCE_GAP` answer: the position the server expects, if it is a plausible rewind (at
/// least 1 and before the packet that was refused).
fn gap_position(body: &[u8], refused_first: u64) -> Option<u64> {
    let value: Value = serde_json::from_slice(body).ok()?;
    if value["code"].as_str() != Some("SEQUENCE_GAP") {
        return None;
    }
    value["expected_seq"]
        .as_u64()
        .filter(|e| *e >= 1 && *e < refused_first)
}

/// Lower the stored server receipt to the packet boundary just before `expected` (or remove
/// it for 1), so the resend starts where the server really is. `false` when one of our own
/// packets does not start at `expected` (nothing sensible to resend).
fn rewind_receipt(db: &Database, server: &str, me: &str, expected: u64) -> Result<bool> {
    Ok(db.transaction(|c| kapi_store::sync_ledger::rewind_receipt(c, server, me, expected))?)
}

/// Owner only: push every control revision after `*pushed` (in order); `*pushed` advances
/// with each accepted one. A `409 WAIT_CONTROL` rewinds to what the receiver asks for.
pub fn push_controls(
    db: &Database,
    transport: &dyn PushTransport,
    target: &PushTarget,
    pushed: &mut u64,
    max_documents: usize,
) -> Result<DeliverReport> {
    let mut report = DeliverReport::new();
    let (owner, docs) = db.read(|c| Ok((control::is_owner(c)?, control::documents(c)?)))?;
    if !owner {
        return Ok(report);
    }
    let mut sent = 0;
    let mut index = *pushed as usize;
    while index < docs.len() && sent < max_documents {
        let revision = index as u64 + 1;
        let reply = match transport.send(PushRequest::post_push(
            &target.url,
            PushKind::Control,
            &docs[index],
        )) {
            Ok(reply) => reply,
            Err(fail) => {
                let halt = if fail == PushFail::Url {
                    Halt::Rejected
                } else {
                    Halt::Retry(None)
                };
                return Ok(report.stop(fail.code(), halt));
            }
        };
        sent += 1;
        match reply.status {
            200 => {
                *pushed = revision;
                report.delivered += 1;
                index += 1;
            }
            409 => {
                let expected = serde_json::from_slice::<Value>(&reply.body)
                    .ok()
                    .and_then(|v| v["expected_revision"].as_u64())
                    .filter(|e| *e >= 1 && *e <= revision);
                match expected {
                    Some(expected) if expected < revision => {
                        *pushed = expected - 1;
                        index = *pushed as usize;
                    }
                    _ => return Ok(report.stop("PUSH_409", Halt::Rejected)),
                }
            }
            _ => {
                let halt = classify(&reply);
                return Ok(report.stop(status_code(reply.status), halt));
            }
        }
    }
    Ok(report)
}
