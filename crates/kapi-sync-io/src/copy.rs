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
/// K37: `from/{author}/index/{after}` and `from/{author}/{first_seq}` serve a relayed member's packets.
pub const FROM_PREFIX: &str = "/v1/sync/bundles/from/";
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

/// A device id as it appears in a path: lowercase hex and dashes, at most 36 bytes.
fn parse_author(text: &str) -> Option<&str> {
    (!text.is_empty()
        && text.len() <= 36
        && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && !text.bytes().any(|b| b.is_ascii_uppercase()))
    .then_some(text)
}

/// What a `bundles` path asks for.
enum Ask<'a> {
    Index { author: &'a str, after: u64 },
    Packet { author: &'a str, first: u64 },
}

/// The VDS's own packets are asked with the original two paths; a relayed member's with the
/// `from/{author}` forms. `server` is this VDS's device id.
fn parse_ask<'a>(path: &'a str, server: &'a str) -> Option<Ask<'a>> {
    if let Some(after) = path.strip_prefix(INDEX_PREFIX) {
        return Some(Ask::Index {
            author: server,
            after: parse_number(after)?,
        });
    }
    if let Some(rest) = path.strip_prefix(FROM_PREFIX) {
        let mut parts = rest.split('/');
        let author = parse_author(parts.next()?)?;
        let ask = match (parts.next()?, parts.next(), parts.next()) {
            ("index", Some(after), None) => Ask::Index {
                author,
                after: parse_number(after)?,
            },
            (first, None, None) => Ask::Packet {
                author,
                first: parse_number(first).filter(|n| *n >= 1)?,
            },
            _ => return None,
        };
        return Some(ask);
    }
    let first = path
        .strip_prefix(BUNDLES_PREFIX)
        .and_then(parse_number)
        .filter(|n| *n >= 1)?;
    Some(Ask::Packet {
        author: server,
        first,
    })
}

/// Which table holds `author`'s packets for this caller, or `None` when nothing may be
/// served: a caller never gets its own packets back, and a relayed author must be a known,
/// active device.
fn source_of(caller: &Caller, author: &str) -> Option<&'static str> {
    if author == caller.me {
        return Some("sync_packets");
    }
    if author == caller.id {
        return None;
    }
    matches!(caller.trust.device(author), Some(d) if d.status == DeviceStatus::Active)
        .then_some("sync_relay")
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
    let ask = parse_ask(path, &caller.me).ok_or_else(|| Reject::new(400, "BAD_CURSOR"))?;
    let (Ask::Index { author, .. } | Ask::Packet { author, .. }) = &ask;
    let author = *author;
    let table = source_of(caller, author).ok_or_else(|| Reject::new(404, "BUNDLE_UNKNOWN"))?;
    match ask {
        Ask::Index { after, .. } => {
            let (items, through): (Vec<Value>, u64) = db
                .read(|c| {
                    let items = c.all(
                        &format!(
                            "SELECT first_seq, last_seq, hash, length(packet) FROM {table} \
                             WHERE author = ?1 AND last_seq > ?2 ORDER BY first_seq LIMIT ?3"
                        ),
                        rusqlite::params![author, after as i64, MAX_INDEX as i64],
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
                            &format!(
                                "SELECT COALESCE(MAX(last_seq), 0) FROM {table} WHERE author = ?"
                            ),
                            [author],
                            |r| r.get::<_, i64>(0),
                        )?
                        .unwrap_or(0);
                    Ok((items, through as u64))
                })
                .map_err(|_| store())?;
            let body = json!({
                "group_id": caller.trust.group_id(),
                "author": author,
                "through": through,
                "items": items,
            });
            Ok(PullBody {
                content_type: "application/json",
                body: serde_json::to_vec(&body).map_err(|_| Reject::new(500, "SYNC_FAILED"))?,
            })
        }
        Ask::Packet { first, .. } => {
            // Size first (cheap), so the byte budgets are charged before the blob is read.
            let size: Option<i64> = db
                .read(|c| {
                    c.one(
                        &format!(
                            "SELECT length(packet) FROM {table} WHERE author = ?1 AND first_seq = ?2"
                        ),
                        rusqlite::params![author, first as i64],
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
                        &format!("SELECT packet FROM {table} WHERE author = ?1 AND first_seq = ?2"),
                        rusqlite::params![author, first as i64],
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
    }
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

fn note(error: &mut Option<(&'static str, Halt)>, code: &'static str, halt: Halt) {
    error.get_or_insert((code, halt));
}

/// One listed packet the VDS promised.
struct Entry {
    first: u64,
    last: u64,
    hash: String,
    size: usize,
}

/// One author's queue in a round: what the VDS lists beyond this device's position.
struct Lane {
    author: String,
    applied: u64,
    entries: std::collections::VecDeque<Entry>,
    /// The index answer was full: more may follow in the next round.
    full: bool,
}
impl Lane {
    /// Request path of the packet that starts at `first` (the VDS's own packets keep the
    /// original `bundles/{first}` form, relayed members' use `bundles/from/{author}/...`).
    fn packet_path(&self, server: &str, first: u64) -> String {
        if self.author == server {
            format!("{BUNDLES_PREFIX}{first}")
        } else {
            format!("{FROM_PREFIX}{}/{first}", self.author)
        }
    }
    fn index_path(&self, server: &str) -> String {
        if self.author == server {
            format!("{INDEX_PREFIX}{}", self.applied)
        } else {
            format!("{FROM_PREFIX}{}/index/{}", self.author, self.applied)
        }
    }
}

/// An error that ends one author's lane (`fatal` ends the whole round).
struct LaneError {
    code: &'static str,
    halt: Halt,
    fatal: bool,
}
impl LaneError {
    fn lane(code: &'static str, halt: Halt) -> Self {
        Self {
            code,
            halt,
            fatal: false,
        }
    }
    fn fatal(code: &'static str, halt: Halt) -> Self {
        Self {
            code,
            halt,
            fatal: true,
        }
    }
}

type Getter<'a> =
    dyn Fn(&str, usize) -> std::result::Result<crate::https::PushReply, (&'static str, Halt)> + 'a;

/// List `author`'s packets beyond `applied`. `vds_applied` is how far the VDS itself applied
/// that author (from `heads`; `None` for the VDS's own packets): a list that ends before it
/// means the relay could not keep those packets (`COPY_RELAY_GAP`, docs/ILK-ACILIS.md §12.6).
fn fetch_lane(
    get: &Getter<'_>,
    group_id: &str,
    server: &str,
    author: &str,
    applied: u64,
    vds_applied: Option<u64>,
) -> std::result::Result<Lane, LaneError> {
    let mut lane = Lane {
        author: author.to_owned(),
        applied,
        entries: std::collections::VecDeque::new(),
        full: false,
    };
    let reply = match get(&lane.index_path(server), MAX_INDEX_BYTES) {
        Ok(reply) => reply,
        // The VDS no longer relays this author (revoked there): this lane only.
        Err((code @ "PUSH_404", halt)) if author != server => {
            return Err(LaneError::lane(code, halt))
        }
        Err((code, halt)) => return Err(LaneError::fatal(code, halt)),
    };
    let bad = || LaneError::lane("COPY_BAD_REPLY", Halt::Retry(None));
    let index = serde_json::from_slice::<Value>(&reply.body).map_err(|_| bad())?;
    if index["group_id"].as_str() != Some(group_id) || index["author"].as_str() != Some(author) {
        return Err(bad());
    }
    let items = index["items"]
        .as_array()
        .filter(|a| a.len() <= MAX_INDEX)
        .ok_or_else(bad)?;
    for item in items {
        let (Some(first), Some(last), Some(hash), Some(bytes)) = (
            item["first_seq"].as_u64(),
            item["last_seq"].as_u64(),
            item["hash"].as_str().filter(|h| h.len() == 64),
            item["bytes"].as_u64(),
        ) else {
            return Err(bad());
        };
        if first == 0 || last < first || bytes == 0 || bytes as usize > MAX_PACKET_BYTES {
            return Err(bad());
        }
        lane.entries.push_back(Entry {
            first,
            last,
            hash: hash.to_owned(),
            size: bytes as usize,
        });
    }
    lane.full = items.len() == MAX_INDEX;
    if lane.entries.is_empty() && vds_applied.is_some_and(|v| v > applied) {
        return Err(LaneError::lane("COPY_RELAY_GAP", Halt::Rejected));
    }
    Ok(lane)
}

/// One download round: list what the VDS has beyond our position for the VDS's own packets and
/// for every other member it relays (K37), then take packets author by author in turn (one per
/// author per pass) until the round limits are reached; verify the size and hash the index
/// promised and apply each through the importer. A problem ends only that author's lane for
/// the round (the first one is reported); a transport or authentication failure ends the round.
/// Whatever was applied stays (each packet is one transaction).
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

    // First error of the round (reported at the end); lanes that failed are dropped.
    let mut first_error: Option<(&'static str, Halt)> = None;

    // 1. The VDS's own packets (listed first, as before K37).
    let server_applied = applied_of(db, server)?;
    report.through = server_applied;
    let mut lanes: Vec<Lane> = Vec::new();
    match fetch_lane(&get, &group_id, server, server, server_applied, None) {
        Ok(lane) => lanes.push(lane),
        Err(e) if e.fatal => return Ok(report.stop(e.code, e.halt)),
        Err(e) => note(&mut first_error, e.code, e.halt),
    }
    // 2. Relayed members: every other author the VDS applied that is still ahead of us.
    {
        let heads = match get(crate::pull::HEADS_PATH, crate::pull::MAX_HEADS_BYTES) {
            Ok(reply) => reply,
            Err((code, halt)) => return Ok(report.stop(code, halt)),
        };
        let Ok(heads) = serde_json::from_slice::<Value>(&heads.body) else {
            return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
        };
        if heads["group_id"].as_str() != Some(group_id.as_str()) {
            return Ok(report.stop("COPY_BAD_REPLY", Halt::Retry(None)));
        }
        let mut members: Vec<(String, u64)> = heads["peers"]
            .as_object()
            .map(|peers| {
                peers
                    .iter()
                    .filter_map(|(author, seq)| Some((author.clone(), seq.as_u64()?)))
                    .collect()
            })
            .unwrap_or_default();
        members.sort();
        for (author, vds_applied) in members {
            // Never ourselves, never the VDS twice, only devices this vault trusts as active.
            if author == me
                || author == server
                || !matches!(trust.device(&author), Some(d) if d.status == DeviceStatus::Active)
            {
                continue;
            }
            let applied = applied_of(db, &author)?;
            if vds_applied <= applied {
                continue;
            }
            match fetch_lane(&get, &group_id, server, &author, applied, Some(vds_applied)) {
                Ok(lane) => lanes.push(lane),
                Err(e) if e.fatal => return Ok(report.stop(e.code, e.halt)),
                Err(e) => note(&mut first_error, e.code, e.halt),
            }
        }
    }

    // 3. Take packets in turns: one per author per pass, so no author starves the others.
    let mut stopped = false;
    'round: loop {
        let mut progress = false;
        for lane in lanes.iter_mut() {
            let Some(entry) = lane.entries.front() else {
                continue;
            };
            if report.imported >= limits.max_packets || report.bytes + entry.size > limits.max_bytes
            {
                report.behind = true;
                break 'round;
            }
            progress = true;
            let entry = lane.entries.pop_front().expect("front was Some");
            // The list must continue exactly where this device stands: no gap, no replay.
            if entry.first != lane.applied + 1 {
                note(&mut first_error, "COPY_GAP", Halt::Rejected);
                lane.entries.clear();
                continue;
            }
            let path = lane.packet_path(server, entry.first);
            let reply = match get(&path, MAX_PACKET_BYTES) {
                Ok(reply) => reply,
                Err((code, halt)) => {
                    note(&mut first_error, code, halt);
                    stopped = true;
                    break 'round;
                }
            };
            if reply.body.len() != entry.size || packet_sha256(&reply.body) != entry.hash {
                note(&mut first_error, "COPY_BAD_BUNDLE", Halt::Rejected);
                lane.entries.clear();
                continue;
            }
            report.bytes += entry.size;
            // Trust is read again per packet: a control document or key applied meanwhile counts.
            let Some(fresh) = StoredTrust::load(db)? else {
                return Err(Error::NotEnabled);
            };
            let lane_error = match importer.accept(db, &fresh, &reply.body) {
                Ok(Outcome::Applied(receipt)) => {
                    report.imported += 1;
                    lane.applied = receipt.applied_seq;
                    None
                }
                Ok(Outcome::Duplicate(receipt)) => {
                    lane.applied = receipt.applied_seq.max(entry.last);
                    None
                }
                Ok(Outcome::Gap { .. }) => Some(("COPY_GAP", Halt::Rejected)),
                // Control revision or epoch key still on its way: the control/key pull of the
                // same tick brings them; the packet is kept by the importer and retried.
                Ok(Outcome::Waiting(wait)) => Some((wait.code(), Halt::Retry(None))),
                Err(Error::Store(_) | Error::Quota | Error::ImportInjected(_)) => {
                    note(&mut first_error, "COPY_STORE", Halt::Retry(None));
                    stopped = true;
                    break 'round;
                }
                Err(_) => Some(("COPY_REJECTED", Halt::Rejected)),
            };
            if lane.author == server {
                report.through = lane.applied;
            }
            if let Some((code, halt)) = lane_error {
                note(&mut first_error, code, halt);
                lane.entries.clear();
            } else if lane.applied < entry.last {
                // Applied, but not up to the range the index named: the VDS lied or lags.
                note(&mut first_error, "COPY_BAD_BUNDLE", Halt::Rejected);
                lane.entries.clear();
            }
        }
        if !progress {
            break;
        }
    }
    if !stopped {
        // A full index answer fully taken means more may follow.
        report.behind |= lanes.iter().any(|l| l.full && l.entries.is_empty());
    }
    report.behind |= lanes.iter().any(|l| !l.entries.is_empty());
    Ok(match first_error {
        Some((code, halt)) => report.stop(code, halt),
        None => report,
    })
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
