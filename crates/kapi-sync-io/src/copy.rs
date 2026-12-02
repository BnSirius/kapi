//! B mode "full copy" (roadmap 7.6, K31 option 2, `docs/ILK-ACILIS.md` §12.5): a computer
//! paired to a VDS also downloads the VDS's own sealed packets, applies them with the common
//! [`Importer`] and so keeps a complete local replica that works offline.
//!
//! No new format and no new cryptography. The VDS serves the exact packet bytes it sealed
//! (`sync_packets`, authored by the VDS device) to a paired, non-revoked member; every request
//! carries the same device signature as `heads`/`control`/`keys` (`x-kapi-auth`, bound to the
//! exact path, 60 s window). The member verifies and applies a packet exactly like a folder
//! packet (author signature, hash chain, key epoch, source ownership), so a source this
//! device owns is never overwritten by what the VDS sends.
//!
//! | Path | Answer |
//! | --- | --- |
//! | `GET /v1/sync/bundles/index/{after}` | JSON: the VDS's packets whose `last_seq > after` (at most 64: `first_seq`, `last_seq`, `bytes`, `hash`) |
//! | `GET /v1/sync/bundles/{first_seq}` | the raw packet that starts at `first_seq` (`vnd.kapi.sync-packet`, at most 4 MiB) |
//!
//! The cursor is the importer's own position for the VDS author (`sync_peer_state`), so a
//! re-import is idempotent by construction and needs no second counter. Only what the VDS
//! authored itself is served (cloud sources it collects); the VDS keeps no copies of other
//! devices' packets, so another computer's ActivityWatch data does not travel through it.
use crate::clock::Clock;
use crate::error::Error;
use crate::https::{
    status_code, Halt, PushFail, PushGate, PushTransport, Reject, PACKET_CONTENT_TYPE,
};
use crate::importer::{Importer, Outcome};
use crate::pull::PullBody;
use crate::pull::{now_s, sign_request, Caller};
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceStatus, Trust};
use kapi_store::sync_outbox::MAX_PACKET_BYTES;
use kapi_store::sync_state::PushTarget;
use kapi_store::Database;
use kapi_sync::packet::packet_sha256;
use serde_json::{json, Value};
use std::sync::Arc;

pub const BUNDLES_PREFIX: &str = "/v1/sync/bundles/";
pub const INDEX_PREFIX: &str = "/v1/sync/bundles/index/";
/// Most entries one index answer lists.
pub const MAX_INDEX: usize = 64;
/// Largest index answer the client reads.
pub const MAX_INDEX_BYTES: usize = 32 * 1024;
/// The read mode setting (owned by `kapi_store::vds_read_mode`).
pub use kapi_store::vds_read_mode::KEY as READ_MODE_KEY;
/// Encrypted vault setting holding this module's status record.
pub const STATUS_KEY: &str = "vds.copy_status";

/// Whether this vault asks for the full copy (absent, unknown or unreadable means `cache`).
pub fn full_mode(db: &Database) -> bool {
    db.read(kapi_store::vds_read_mode::get)
        .is_ok_and(|mode| mode == kapi_store::vds_read_mode::ReadMode::Full)
}

// ---- VDS side ---------------------------------------------------------------------------

fn parse_number(text: &str) -> Option<u64> {
    (!text.is_empty() && text.len() <= 12 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Answer one `bundles` GET for an authenticated caller (already checked: known, active,
/// not a server, signature valid for exactly `path`).
pub(crate) fn serve(
    db: &Database,
    gate: &PushGate,
    caller: &Caller,
    now_s: i64,
    path: &str,
) -> std::result::Result<PullBody, Reject> {
    let store = || Reject::new(503, "SYNC_STORE");
    let now_us = now_s.saturating_mul(1_000_000);
    if let Some(after) = path.strip_prefix(INDEX_PREFIX) {
        let after = parse_number(after).ok_or_else(|| Reject::new(400, "BAD_CURSOR"))?;
        let (items, through): (Vec<Value>, u64) = db
            .read(|c| {
                let items = c.all(
                    "SELECT first_seq, last_seq, hash, length(packet) FROM sync_packets \
                     WHERE author = ?1 AND last_seq > ?2 ORDER BY first_seq LIMIT ?3",
                    rusqlite::params![caller.me, after as i64, MAX_INDEX as i64],
                    |r| {
                        Ok(json!({
                            "first_seq": r.get::<_, i64>(0)?,
                            "last_seq": r.get::<_, i64>(1)?,
                            "hash": r.get::<_, String>(2)?,
                            "bytes": r.get::<_, i64>(3)?,
                        }))
                    },
                )?;
                let through = c
                    .one(
                        "SELECT COALESCE(MAX(last_seq), 0) FROM sync_packets WHERE author = ?",
                        [caller.me.as_str()],
                        |r| r.get::<_, i64>(0),
                    )?
                    .unwrap_or(0);
                Ok((items, through as u64))
            })
            .map_err(|_| store())?;
        let body = json!({
            "group_id": caller.trust.group_id(),
            "author": caller.me,
            "through": through,
            "items": items,
        });
        return Ok(PullBody {
            content_type: "application/json",
            body: serde_json::to_vec(&body).map_err(|_| Reject::new(500, "SYNC_FAILED"))?,
        });
    }
    let first = path
        .strip_prefix(BUNDLES_PREFIX)
        .and_then(parse_number)
        .filter(|n| *n >= 1)
        .ok_or_else(|| Reject::new(400, "BAD_CURSOR"))?;
    // Size first (cheap), so the byte budgets are charged before the blob is read.
    let size: Option<i64> = db
        .read(|c| {
            c.one(
                "SELECT length(packet) FROM sync_packets WHERE author = ?1 AND first_seq = ?2",
                rusqlite::params![caller.me, first as i64],
                |r| r.get(0),
            )
        })
        .map_err(|_| store())?;
    let size = size.ok_or_else(|| Reject::new(404, "BUNDLE_UNKNOWN"))? as usize;
    if size == 0 || size > MAX_PACKET_BYTES {
        return Err(Reject::new(404, "BUNDLE_UNKNOWN"));
    }
    gate.charge_global(now_us, size)?;
    gate.charge_device(&caller.id, now_us, size)?;
    let packet: Option<Vec<u8>> = db
        .read(|c| {
            c.one(
                "SELECT packet FROM sync_packets WHERE author = ?1 AND first_seq = ?2",
                rusqlite::params![caller.me, first as i64],
                |r| r.get(0),
            )
        })
        .map_err(|_| store())?;
    packet
        .map(|body| PullBody {
            content_type: PACKET_CONTENT_TYPE,
            body,
        })
        .ok_or_else(|| Reject::new(404, "BUNDLE_UNKNOWN"))
}

// ---- computer side ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct CopyLimits {
    /// Packets applied per round.
    pub max_packets: usize,
    /// Bytes downloaded per round.
    pub max_bytes: usize,
}
impl Default for CopyLimits {
    fn default() -> Self {
        Self {
            max_packets: 8,
            max_bytes: 16 << 20,
        }
    }
}

/// What one round did. Counters and fixed codes only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyReport {
    pub imported: usize,
    pub bytes: usize,
    /// The VDS has more packets than this round took.
    pub behind: bool,
    /// Position of the VDS author after the round.
    pub through: u64,
    pub error: Option<&'static str>,
    pub halt: Halt,
}
impl CopyReport {
    fn new() -> Self {
        Self {
            imported: 0,
            bytes: 0,
            behind: false,
            through: 0,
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

fn fail_halt(fail: PushFail) -> Halt {
    if fail == PushFail::Url {
        Halt::Rejected
    } else {
        Halt::Retry(None)
    }
}

fn applied_of(db: &Database, author: &str) -> std::result::Result<u64, Error> {
    Ok(Importer::receipt(db, author)?.map_or(0, |r| r.applied_seq))
}

/// One download round: list what the VDS has beyond our position, fetch the next packets in
/// order, verify the size and hash the index promised, and apply each through the importer.
/// Stops at the first problem; whatever was applied stays (each packet is one transaction).
pub fn copy_round(
    db: &Database,
    clock: &Arc<dyn Clock>,
    importer: &Importer,
    transport: &dyn PushTransport,
    target: &PushTarget,
    limits: CopyLimits,
) -> crate::error::Result<CopyReport> {
    let mut report = CopyReport::new();
    let Some(trust) = StoredTrust::load(db)? else {
        return Err(Error::NotEnabled);
    };
    let me = kapi_store::device::device_id(db)?;
    let keys = db
        .read(kapi_store::sync_control::device_keys)?
        .ok_or(Error::NotEnabled)?;
    let group_id = trust.group_id();
    let server = target.server_device_id.as_str();
    if !matches!(trust.device(server), Some(d) if d.status == DeviceStatus::Active) {
        return Ok(report.stop("COPY_SERVER_UNKNOWN", Halt::Rejected));
    }
    let get = |path: &str, max: usize| -> std::result::Result<_, (&'static str, Halt)> {
        let auth = sign_request(&keys.sign_seed, &group_id, &me, path, now_s(&**clock))
            .map_err(|_| ("COPY_AUTH", Halt::Rejected))?;
        let reply = transport
            .get(&target.url, path, &auth, max)
            .map_err(|fail| (fail.code(), fail_halt(fail)))?;
        if reply.status != 200 {
            return Err((status_code(reply.status), crate::https::classify(&reply)));
        }
        Ok(reply)
    };

    let mut applied = applied_of(db, server)?;
    report.through = applied;
    let reply = match get(&format!("{INDEX_PREFIX}{applied}"), MAX_INDEX_BYTES) {
        Ok(reply) => reply,
        Err((code, halt)) => return Ok(report.stop(code, halt)),
    };
    let Ok(index) = serde_json::from_slice::<Value>(&reply.body) else {
        return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
    };
    if index["group_id"].as_str() != Some(group_id.as_str())
        || index["author"].as_str() != Some(server)
    {
        return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
    }
    let Some(items) = index["items"].as_array().filter(|a| a.len() <= MAX_INDEX) else {
        return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
    };
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let (Some(first), Some(last), Some(hash), Some(bytes)) = (
            item["first_seq"].as_u64(),
            item["last_seq"].as_u64(),
            item["hash"].as_str().filter(|h| h.len() == 64),
            item["bytes"].as_u64(),
        ) else {
            return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
        };
        if first == 0 || last < first || bytes == 0 || bytes as usize > MAX_PACKET_BYTES {
            return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
        }
        entries.push((first, last, hash.to_owned(), bytes as usize));
    }
    if entries.is_empty() {
        return Ok(report);
    }
    for (i, (first, last, hash, size)) in entries.iter().enumerate() {
        if report.imported >= limits.max_packets || report.bytes + size > limits.max_bytes {
            report.behind = true;
            break;
        }
        // The list must continue exactly where this device stands: no gap, no replay.
        if *first != applied + 1 {
            return Ok(report.stop("COPY_GAP", Halt::Rejected));
        }
        let reply = match get(&format!("{BUNDLES_PREFIX}{first}"), MAX_PACKET_BYTES) {
            Ok(reply) => reply,
            Err((code, halt)) => return Ok(report.stop(code, halt)),
        };
        if reply.body.len() != *size || packet_sha256(&reply.body) != *hash {
            return Ok(report.stop("COPY_BAD_BUNDLE", Halt::Rejected));
        }
        report.bytes += size;
        // Trust is read again per packet: a control document or key applied meanwhile counts.
        let Some(fresh) = StoredTrust::load(db)? else {
            return Err(Error::NotEnabled);
        };
        match importer.accept(db, &fresh, &reply.body) {
            Ok(Outcome::Applied(receipt)) => {
                report.imported += 1;
                applied = receipt.applied_seq;
                report.through = applied;
            }
            Ok(Outcome::Duplicate(receipt)) => {
                applied = receipt.applied_seq.max(*last);
                report.through = applied;
            }
            Ok(Outcome::Gap { .. }) => return Ok(report.stop("COPY_GAP", Halt::Rejected)),
            // Control revision or epoch key still on its way: the control/key pull of the same
            // tick brings them; the packet is kept by the importer and retried.
            Ok(Outcome::Waiting(wait)) => return Ok(report.stop(wait.code(), Halt::Retry(None))),
            Err(Error::Store(_) | Error::Quota | Error::ImportInjected(_)) => {
                return Ok(report.stop("COPY_STORE", Halt::Retry(None)))
            }
            Err(_) => return Ok(report.stop("COPY_REJECTED", Halt::Rejected)),
        }
        if applied < *last {
            // Applied, but not up to the range the index named: the VDS lied or lags.
            return Ok(report.stop("COPY_BAD_BUNDLE", Halt::Rejected));
        }
        if i + 1 == entries.len() && items.len() == MAX_INDEX {
            report.behind = true;
        }
    }
    Ok(report)
}

// ---- status -----------------------------------------------------------------------------

/// What `GET /v1/vds` can show. Fixed codes and counters only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyStatus {
    /// Read mode is `full` and a push target is set: the worker pulls.
    pub active: bool,
    pub last_attempt_at: Option<i64>,
    pub last_ok_at: Option<i64>,
    pub error: Option<String>,
    pub imported_total: u64,
    /// Position of the VDS author in this vault.
    pub through: u64,
}
impl CopyStatus {
    pub fn to_json(&self) -> Value {
        json!({
            "active": self.active,
            "last_attempt_at": self.last_attempt_at,
            "last_ok_at": self.last_ok_at,
            "error": self.error,
            "imported_total": self.imported_total,
            "through": self.through,
        })
    }
}

/// Current status; works in every mode (`active: false` once the mode is `cache`).
pub fn status(db: &Database) -> kapi_store::Result<CopyStatus> {
    let stored = db.read(|c| c.setting_json(STATUS_KEY))?;
    let value = stored.unwrap_or(Value::Null);
    let target = db.read(kapi_store::sync_state::push_target)?;
    let through = match &target {
        Some(t) => db
            .read(|c| {
                c.one(
                    "SELECT applied_seq FROM sync_peer_state WHERE author = ?",
                    [t.server_device_id.as_str()],
                    |r| r.get::<_, i64>(0),
                )
            })?
            .unwrap_or(0) as u64,
        None => 0,
    };
    Ok(CopyStatus {
        active: target.is_some() && full_mode(db),
        last_attempt_at: value["last_attempt_at"].as_i64(),
        last_ok_at: value["last_ok_at"].as_i64(),
        error: value["error"].as_str().map(str::to_owned),
        imported_total: value["imported_total"].as_u64().unwrap_or(0),
        through,
    })
}

/// Persist the outcome of a round. Written when something changed or at most once a minute,
/// never per idle tick.
pub fn record(db: &Database, clock: &dyn Clock, report: &CopyReport) -> kapi_store::Result<()> {
    let now = now_s(clock);
    let old = db
        .read(|c| c.setting_json(STATUS_KEY))?
        .unwrap_or(Value::Null);
    let old_error = old["error"].as_str();
    let changed = old_error != report.error || report.imported > 0;
    let stale = old["last_attempt_at"]
        .as_i64()
        .is_none_or(|at| now - at >= 60);
    if !changed && !stale {
        return Ok(());
    }
    let last_ok = if report.error.is_none() {
        Some(now)
    } else {
        old["last_ok_at"].as_i64()
    };
    let total = old["imported_total"].as_u64().unwrap_or(0) + report.imported as u64;
    db.transaction(|c| {
        c.put_setting_json(
            STATUS_KEY,
            &json!({
                "last_attempt_at": now,
                "last_ok_at": last_ok,
                "error": report.error,
                "imported_total": total,
            }),
        )
    })
}
