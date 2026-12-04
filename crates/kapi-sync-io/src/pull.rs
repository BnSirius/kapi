//! HTTPS pull (roadmap 6.4b, `docs/SENKRON-HTTPS.md`): `GET /v1/sync/heads`,
//! `GET /v1/sync/control/{revision}`, `GET /v1/sync/keys` and the owner's
//! `POST /v1/sync/keys`, so a desktop in push mode needs no folder to stay current.
//!
//! No new cryptography and no session. Every `GET` carries `x-kapi-auth: <device>.<unix>.<sig>`
//! where `sig` is the device's Ed25519 signature over
//! `b"kapi-pull-v1\0" + CJ({group_id, device_id, method:"GET", path, ts})`: the same key the
//! device signs packets with, bound to one path and a 60 second window. The server only
//! relays public or sealed material:
//!
//! * `heads`: control head, per-device acknowledged positions and this caller's own signed
//!   receipt. No event data.
//! * `control/{rev}`: the owner-signed control document, byte for byte; the client verifies
//!   it against its pinned anchor exactly like a folder document.
//! * `keys`: the owner-signed, X25519-wrapped epoch capsule addressed to the caller (a
//!   10 minute mailbox filled by the owner's `POST`); only the target can open it.
//!
//! Every refusal is a fixed `{"code"}`; nothing from the request is echoed.
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::folder::{ReceiptDoc, MAX_CONTROL_BYTES};
use crate::https::{
    classify, reject_of, status_code, DeliverReport, Halt, PushFail, PushGate, PushKind,
    PushTransport, Reject,
};
use crate::importer::Importer;
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceRole, DeviceStatus, Trust};
use kapi_crypto::{sign, Key};
use kapi_store::sync_control::{self as control, ControlOutcome};
use kapi_store::sync_pairing::{self as pairing, ExportKey};
use kapi_store::sync_state::PushTarget;
use kapi_store::Database;
use kapi_sync::canonical::{cj, decode_b64url, encode_b64url};
use kapi_sync::pairing::{armor, unarmor, ArmorKind, Capsule, CapsulePurpose};
use serde_json::{json, Value};
use std::sync::Arc;

pub const HEADS_PATH: &str = "/v1/sync/heads";
pub const CONTROL_GET_PREFIX: &str = "/v1/sync/control/";
pub const KEYS_PATH: &str = "/v1/sync/keys";
pub const CAPSULE_CONTENT_TYPE: &str = "application/vnd.kapi.sync-capsule";
pub const AUTH_HEADER: &str = "x-kapi-auth";
/// One hybrid (K48) capsule is about 2.4 KiB (ML-KEM ciphertext 1088 bytes); the pairing layer
/// caps the parse at the same 8 KiB.
pub const MAX_CAPSULE_BYTES: usize = 8192;
/// Largest `heads` answer (device positions included) the client reads.
pub const MAX_HEADS_BYTES: usize = 16 * 1024;
const AUTH_DOMAIN: &[u8] = b"kapi-pull-v1\0";
/// 7.6 (K31 cache mode): the signature of a read-through request has its own domain, so a
/// signed pull can never be replayed as a read and the other way round.
const READ_DOMAIN: &[u8] = b"kapi-read-v1\0";
/// `GET /v1/sync/read?p=<target>`: the VDS runs the read-only `target` for the signing device.
pub const READ_PATH: &str = "/v1/sync/read";
/// Longest `target` (path and query) a read request may name, in bytes.
pub const MAX_READ_TARGET: usize = 1024;
/// Largest answer the client accepts from a read-through request.
pub const MAX_READ_BYTES: usize = 2 << 20;
const AUTH_SKEW_S: i64 = 60;
/// A mailbox capsule lives this long (SENKRON-PROTOKOL §8: TTL 10 minutes).
const MAILBOX_TTL_S: i64 = 600;
const MAILBOX_KEY: &str = "sync:capsule_box";
const MAX_MAILBOX: usize = 64;
/// Control documents fetched per round, capsules uploaded per round, positions listed.
const MAX_FETCH: usize = 16;
const MAX_UPLOAD: usize = 8;
const MAX_PEERS: usize = 64;

fn message(domain: &[u8], group_id: &str, device_id: &str, path: &str, ts: i64) -> Result<Vec<u8>> {
    let body = cj(&json!({
        "group_id": group_id, "device_id": device_id, "method": "GET", "path": path, "ts": ts,
    }))?;
    Ok([domain, &body].concat())
}

/// The `x-kapi-auth` value of a `GET` of `path` at unix second `ts`.
pub fn sign_request(
    seed: &Key,
    group_id: &str,
    device_id: &str,
    path: &str,
    ts: i64,
) -> Result<String> {
    let signature = sign(seed, &message(AUTH_DOMAIN, group_id, device_id, path, ts)?);
    Ok(format!("{device_id}.{ts}.{}", encode_b64url(&signature)))
}

/// The `x-kapi-auth` value of a read-through `GET` of `target` (an absolute `/v1/...` path with
/// its canonical query), signed in the read domain.
pub fn sign_read_request(
    seed: &Key,
    group_id: &str,
    device_id: &str,
    target: &str,
    ts: i64,
) -> Result<String> {
    let signature = sign(
        seed,
        &message(READ_DOMAIN, group_id, device_id, target, ts)?,
    );
    Ok(format!("{device_id}.{ts}.{}", encode_b64url(&signature)))
}

/// The request path (with its query) that carries `target`: `/v1/sync/read?p=<percent-encoded>`.
pub fn read_request_path(target: &str) -> String {
    let mut out = String::with_capacity(READ_PATH.len() + 3 + target.len() * 3);
    out.push_str(READ_PATH);
    out.push_str("?p=");
    for byte in target.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---- receiver -------------------------------------------------------------------------

/// What a pull endpoint answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullBody {
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

pub(crate) struct Caller {
    pub(crate) trust: StoredTrust,
    pub(crate) id: String,
    pub(crate) me: String,
    keys: control::DeviceKeys,
    _global: crate::https::GlobalPermit,
    _device: crate::https::DevicePermit,
}

pub(crate) fn now_s(clock: &dyn Clock) -> i64 {
    clock.now().micros().div_euclid(1_000_000)
}

/// The parts of an `x-kapi-auth` header that can be checked without any state: shape, a
/// numeric timestamp inside the 60 s window. Cheap; runs before the vault is touched.
pub(crate) struct Header<'a> {
    pub(crate) id: &'a str,
    pub(crate) ts: i64,
    pub(crate) signature: &'a str,
}

pub(crate) fn parse_header<'a>(
    clock: &dyn Clock,
    header: Option<&'a str>,
) -> std::result::Result<Header<'a>, Reject> {
    let auth = Reject::auth;
    let header = header.filter(|h| h.len() <= 400).ok_or_else(auth)?;
    let mut parts = header.splitn(3, '.');
    let (id, ts, signature) = (
        parts.next().ok_or_else(auth)?,
        parts.next().ok_or_else(auth)?,
        parts.next().ok_or_else(auth)?,
    );
    let ts: i64 = ts.parse().map_err(|_| auth())?;
    if now_s(clock).saturating_sub(ts).unsigned_abs() > AUTH_SKEW_S as u64 {
        return Err(Reject::auth());
    }
    Ok(Header { id, ts, signature })
}

/// Stateless pre-check of a pull request (header shape and timestamp window). The HTTP
/// layer calls it BEFORE it takes the vault mutex, so malformed or stale probes cost
/// neither the global lock nor a database read.
pub fn precheck_pull(clock: &dyn Clock, header: Option<&str>) -> std::result::Result<(), Reject> {
    parse_header(clock, header).map(|_| ())
}

/// Order: concurrency + client bucket, header shape and timestamp (no state), vault/trust,
/// known and active device, signature, server-wide byte budget, per-device budget.
fn authenticate(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    header: Option<&str>,
    domain: &[u8],
    path: &str,
) -> std::result::Result<Caller, Reject> {
    let now = clock.now().micros();
    let global = gate.admit_anonymous(client, now)?;
    let Header { id, ts, signature } = parse_header(clock, header)?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&e))?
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
    let auth = Reject::auth;
    let Some(device) = trust.device(id) else {
        return Err(Reject::auth());
    };
    if device.status == DeviceStatus::Revoked || id == me || device.role == DeviceRole::Server {
        return Err(Reject::auth());
    }
    let signature: [u8; 64] = decode_b64url(signature)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(auth)?;
    let bad = Reject::auth;
    let msg = message(domain, &trust.group_id(), id, path, ts).map_err(|_| bad())?;
    kapi_crypto::verify(&device.sign_pk, &msg, &signature).map_err(|_| bad())?;
    gate.note_verified(client, now);
    // Authenticated: only now is the server-wide byte budget spent.
    gate.charge_global(now, 512)?;
    let device_permit = if domain == READ_DOMAIN {
        gate.admit_device_read(id, now)?
    } else {
        gate.admit_device(id, now, 512)?
    };
    Ok(Caller {
        trust,
        id: id.to_owned(),
        me,
        keys,
        _global: global,
        _device: device_permit,
    })
}

/// An authenticated read-through caller: the permits (one request in flight per device, two
/// server wide) are held until this is dropped, i.e. while the VDS runs the read.
pub struct ReadPermit {
    pub device_id: String,
    _global: crate::https::GlobalPermit,
    _device: crate::https::DevicePermit,
}

/// Authenticates a read-through request for `target` exactly like a pull (known, active,
/// non-server device; Ed25519 signature in the read domain over group, device, `GET`, target
/// and a 60 second timestamp; the same budgets). A revoked device gets the generic `401`.
pub fn authenticate_read(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    auth: Option<&str>,
    target: &str,
) -> std::result::Result<ReadPermit, Reject> {
    let caller = authenticate(db, clock, gate, client, auth, READ_DOMAIN, target)?;
    Ok(ReadPermit {
        device_id: caller.id,
        _global: caller._global,
        _device: caller._device,
    })
}

impl ReadPermit {
    /// Counts the answer's bytes against the device's per-minute read budget.
    pub fn spend(&self, bytes: usize) {
        self._device.spend_read(bytes);
    }
}

fn mailbox(db: &Database) -> std::result::Result<serde_json::Map<String, Value>, Reject> {
    let value = db
        .read(|c| c.setting_json(MAILBOX_KEY))
        .map_err(|_| Reject::new(503, "SYNC_STORE"))?;
    Ok(match value {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    })
}

/// Serve one `GET` (`heads`, `control/{revision}` or `keys`) for an authenticated device.
pub fn serve_pull(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    auth: Option<&str>,
    path: &str,
) -> std::result::Result<PullBody, Reject> {
    serve_pull_from(db, clock, gate, crate::https::IN_PROCESS_CLIENT, auth, path)
}

/// [`serve_pull`] for the request of network client `client`.
pub fn serve_pull_from(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    auth: Option<&str>,
    path: &str,
) -> std::result::Result<PullBody, Reject> {
    let caller = authenticate(db, clock, gate, client, auth, AUTH_DOMAIN, path)?;
    let now = now_s(clock);
    if path.starts_with(crate::copy::BUNDLES_PREFIX) {
        return crate::copy::serve(db, gate, &caller, now, path);
    }
    if path == HEADS_PATH {
        return heads(db, &caller, gate, now);
    }
    if path == KEYS_PATH {
        return key_of(db, &caller, gate, now);
    }
    if let Some(revision) = path.strip_prefix(CONTROL_GET_PREFIX) {
        let revision: u64 = revision
            .parse()
            .ok()
            .filter(|r| *r >= 1 && revision.len() <= 12)
            .ok_or_else(|| Reject::new(400, "BAD_REVISION"))?;
        let doc: Option<Vec<u8>> = db
            .read(|c| {
                c.one(
                    "SELECT doc FROM sync_controls WHERE revision = ?",
                    [revision as i64],
                    |r| r.get(0),
                )
            })
            .map_err(|_| Reject::new(503, "SYNC_STORE"))?;
        return doc
            .map(|body| PullBody {
                content_type: crate::https::CONTROL_CONTENT_TYPE,
                body,
            })
            .ok_or_else(|| Reject::new(404, "CONTROL_UNKNOWN"));
    }
    Err(Reject::new(404, "NOT_FOUND"))
}

fn heads(
    db: &Database,
    caller: &Caller,
    gate: &PushGate,
    now: i64,
) -> std::result::Result<PullBody, Reject> {
    let peers: Vec<(String, u64, String)> = db
        .read(|c| {
            c.all(
                "SELECT author, applied_seq, last_packet_hash FROM sync_peer_state \
                 ORDER BY author LIMIT ?",
                [MAX_PEERS as i64],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
        })
        .map_err(|_| Reject::new(503, "SYNC_STORE"))?;
    let state = caller.trust.state();
    let mut positions = serde_json::Map::new();
    let mut receipt = Value::Null;
    for (author, applied, hash) in peers {
        if author == caller.id && applied > 0 {
            let doc = ReceiptDoc {
                group_id: caller.trust.group_id(),
                receiver: caller.me.clone(),
                control_revision: state.head_revision().max(1),
                author: author.clone(),
                applied_seq: applied,
                hash,
            };
            let signed = doc
                .sign(&caller.keys.sign_seed)
                .map_err(|_| Reject::new(500, "SYNC_FAILED"))?;
            receipt = json!(encode_b64url(&signed));
        }
        positions.insert(author, json!(applied));
    }
    let body = json!({
        "group_id": caller.trust.group_id(),
        "control_revision": state.head_revision(),
        "control_sha256": state.head_sha256(),
        "key_epoch": state.key_epoch(),
        "peers": positions,
        "receipt": receipt,
        "keys_wanted": gate.keys_wanted(now),
    });
    Ok(PullBody {
        content_type: "application/json",
        body: serde_json::to_vec(&body).map_err(|_| Reject::new(500, "SYNC_FAILED"))?,
    })
}

fn key_of(
    db: &Database,
    caller: &Caller,
    gate: &PushGate,
    now: i64,
) -> std::result::Result<PullBody, Reject> {
    let held = mailbox(db)?.remove(&caller.id).and_then(|entry| {
        let at = entry.get("at")?.as_i64()?;
        let bytes = decode_b64url(entry.get("capsule")?.as_str()?)?;
        (now - at <= MAILBOX_TTL_S).then_some(bytes)
    });
    match held {
        Some(body) => Ok(PullBody {
            content_type: CAPSULE_CONTENT_TYPE,
            body,
        }),
        None => {
            gate.note_key_wanted(&caller.id, now);
            Err(Reject::new(404, "NO_CAPSULE"))
        }
    }
}

/// Owner uploads one capsule for the mailbox. No device is involved: the capsule's own owner
/// signature (checked against the pinned anchor) and its target decide. The server cannot
/// open it.
pub fn receive_capsule(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    bytes: &[u8],
) -> std::result::Result<(), Reject> {
    receive_capsule_from(db, clock, gate, crate::https::IN_PROCESS_CLIENT, bytes)
}

/// [`receive_capsule`] for the request of network client `client`.
pub fn receive_capsule_from(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    bytes: &[u8],
) -> std::result::Result<(), Reject> {
    if bytes.is_empty() || bytes.len() > MAX_CAPSULE_BYTES {
        return Err(Reject::new(413, "CAPSULE_TOO_LARGE"));
    }
    let now = clock.now().micros();
    let _global = gate.admit_anonymous(client, now)?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&e))?
        .ok_or_else(|| Reject::new(409, "SYNC_NOT_ENABLED"))?;
    let capsule = Capsule::parse(bytes).map_err(|_| Reject::new(400, "CAPSULE_INVALID"))?;
    let header = &capsule.header;
    if header.purpose != CapsulePurpose::EpochKey {
        return Err(Reject::new(400, "CAPSULE_INVALID"));
    }
    let state = trust.state();
    capsule
        .verify_owner(state.owner_pk(), &trust.group_id())
        .map_err(|_| Reject::auth())?;
    // The owner's signature is verified: only now is the server-wide byte budget spent.
    gate.charge_global(now, bytes.len())?;
    let target = header.target_device_id.clone();
    match trust.device(&target) {
        None => return Err(Reject::new(401, "DEVICE_UNKNOWN")),
        Some(d) if d.status == DeviceStatus::Revoked => {
            return Err(Reject::new(403, "DEVICE_REVOKED"))
        }
        Some(d) if d.role == DeviceRole::Server => return Err(Reject::new(403, "NOT_AUTHORIZED")),
        Some(_) => {}
    }
    let at = now_s(clock);
    let encoded = encode_b64url(bytes);
    db.transaction(|c| {
        let mut map = match c.setting_json(MAILBOX_KEY)? {
            Some(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        map.retain(|_, v| {
            v.get("at")
                .and_then(Value::as_i64)
                .is_some_and(|t| at - t <= MAILBOX_TTL_S)
        });
        if map.len() >= MAX_MAILBOX && !map.contains_key(&target) {
            return Err(kapi_store::Error::Invalid);
        }
        map.insert(target.clone(), json!({"at": at, "capsule": encoded}));
        c.put_setting_json(MAILBOX_KEY, &Value::Object(map))
    })
    .map_err(|e| match e {
        kapi_store::Error::Invalid => Reject::new(429, "MAILBOX_FULL"),
        kapi_store::Error::Locked => Reject::new(503, "SYNC_LOCKED"),
        _ => Reject::new(503, "SYNC_STORE"),
    })?;
    gate.clear_key_wanted(&target);
    Ok(())
}

// ---- client ---------------------------------------------------------------------------

/// What one pull round did. Counters and fixed codes only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullReport {
    pub controls: usize,
    pub capsule_installed: bool,
    pub capsules_sent: usize,
    pub error: Option<&'static str>,
    pub halt: Halt,
}
impl PullReport {
    fn new() -> Self {
        Self {
            controls: 0,
            capsule_installed: false,
            capsules_sent: 0,
            error: None,
            halt: Halt::None,
        }
    }
    fn stop(mut self, error: &'static str, halt: Halt) -> Self {
        self.error = Some(error);
        self.halt = halt;
        self
    }
    /// As the delivery report the worker's retry logic understands.
    pub fn as_delivery(&self) -> DeliverReport {
        DeliverReport {
            delivered: 0,
            released_records: 0,
            error: self.error,
            halt: self.halt,
        }
    }
}

fn fail_halt(fail: PushFail) -> Halt {
    if fail == PushFail::Url {
        Halt::Rejected
    } else {
        Halt::Retry(None)
    }
}

/// One pull round against the configured server: heads, missing control documents (verified
/// and applied by the same rules as a folder document), this device's key capsule when it
/// lacks the current epoch key, and (owner) capsules for devices that asked.
pub fn pull_round(
    db: &Database,
    clock: &Arc<dyn Clock>,
    importer: &Importer,
    transport: &dyn PushTransport,
    target: &PushTarget,
) -> Result<PullReport> {
    let mut report = PullReport::new();
    let Some(trust) = StoredTrust::load(db)? else {
        return Err(Error::NotEnabled);
    };
    let me = kapi_store::device::device_id(db)?;
    let (keys, owner) = db.read(|c| Ok((control::device_keys(c)?, control::is_owner(c)?)))?;
    let keys = keys.ok_or(Error::NotEnabled)?;
    let group_id = trust.group_id();
    if !matches!(trust.device(&target.server_device_id),
        Some(d) if d.status == DeviceStatus::Active)
    {
        return Ok(report.stop("PUSH_SERVER_UNKNOWN", Halt::Rejected));
    }
    let get = |path: &str, max: usize| -> std::result::Result<_, (&'static str, Halt)> {
        let auth = sign_request(&keys.sign_seed, &group_id, &me, path, now_s(&**clock))
            .map_err(|_| ("PUSH_AUTH", Halt::Rejected))?;
        let reply = transport
            .get(&target.url, path, &auth, max)
            .map_err(|fail| (fail.code(), fail_halt(fail)))?;
        Ok(reply)
    };

    // heads
    let reply = match get(HEADS_PATH, MAX_HEADS_BYTES) {
        Ok(reply) => reply,
        Err((code, halt)) => return Ok(report.stop(code, halt)),
    };
    if reply.status != 200 {
        return Ok(report.stop(status_code(reply.status), classify(&reply)));
    }
    let Ok(heads) = serde_json::from_slice::<Value>(&reply.body) else {
        return Ok(report.stop("PUSH_BAD_REPLY", Halt::Retry(None)));
    };
    if heads["group_id"].as_str() != Some(group_id.as_str()) {
        return Ok(report.stop("PUSH_BAD_REPLY", Halt::Retry(None)));
    }
    let server_revision = heads["control_revision"].as_u64().unwrap_or(0);

    // control chain
    let mut local = trust.control_revision();
    let mut advanced = false;
    while local < server_revision && report.controls < MAX_FETCH {
        let path = format!("{CONTROL_GET_PREFIX}{}", local + 1);
        let reply = match get(&path, MAX_CONTROL_BYTES) {
            Ok(reply) => reply,
            Err((code, halt)) => return Ok(report.stop(code, halt)),
        };
        if reply.status != 200 {
            return Ok(report.stop(status_code(reply.status), classify(&reply)));
        }
        let at = clock.now();
        let outcome = db.transaction(|c| control::accept_control(c, &reply.body, at));
        match outcome {
            Ok(ControlOutcome::Advanced { revision }) => {
                local = revision;
                advanced = true;
                report.controls += 1;
            }
            Ok(ControlOutcome::Duplicate | ControlOutcome::Stale) => break,
            Ok(ControlOutcome::Fork) => return Ok(report.stop("PUSH_CONTROL_FORK", Halt::Rejected)),
            Ok(ControlOutcome::WaitControl) => break,
            Err(_) => return Ok(report.stop("PUSH_CONTROL_INVALID", Halt::Rejected)),
        }
    }
    if advanced {
        if let Ok(Some(fresh)) = StoredTrust::load(db) {
            let _ = importer.drain_pending(db, &fresh);
        }
        let _ = crate::worker::apply_control_purges(db, clock);
    }

    // this device's capsule
    if !owner {
        let needs_key = db.read(|c| {
            let waiting: i64 = c
                .one(
                    "SELECT COUNT(*) FROM sync_pending WHERE dependency = 'key'",
                    [],
                    |r| r.get(0),
                )?
                .unwrap_or(0);
            Ok(waiting > 0 || matches!(pairing::export_key(c)?, Some(ExportKey::WaitKey { .. })))
        })?;
        if needs_key {
            let reply = match get(KEYS_PATH, 8 * 1024) {
                Ok(reply) => reply,
                Err((code, halt)) => return Ok(report.stop(code, halt)),
            };
            match reply.status {
                200 => {
                    let text = armor(ArmorKind::Capsule, &reply.body);
                    match pairing::install_epoch_capsule(db, &text, clock.now()) {
                        Ok(done) => {
                            report.capsule_installed = done.installed;
                            if let Ok(Some(fresh)) = StoredTrust::load(db) {
                                let _ = importer.drain_pending(db, &fresh);
                            }
                        }
                        Err(_) => return Ok(report.stop("PUSH_CAPSULE", Halt::Retry(None))),
                    }
                }
                // Nothing in the mailbox yet: the server told the owner through `heads`.
                404 => {}
                status => return Ok(report.stop(status_code(status), classify(&reply))),
            }
        }
    }

    // owner: capsules for devices that asked
    if owner {
        let wanted: Vec<String> = heads["keys_wanted"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .take(MAX_UPLOAD)
                    .collect()
            })
            .unwrap_or_default();
        for id in wanted {
            let usable = trust.device(&id).is_some_and(|d| {
                d.status == DeviceStatus::Active && d.role == DeviceRole::Member && id != me
            });
            if !usable {
                continue;
            }
            let Ok(text) = pairing::owner_current_capsule(db, &id, clock.now()) else {
                continue;
            };
            let Ok(bytes) = unarmor(&text, ArmorKind::Capsule) else {
                continue;
            };
            match transport.post(&target.url, PushKind::Capsule, &bytes) {
                Ok(reply) if reply.status == 200 => report.capsules_sent += 1,
                Ok(reply) => {
                    return Ok(report.stop(status_code(reply.status), classify(&reply)));
                }
                Err(fail) => return Ok(report.stop(fail.code(), fail_halt(fail))),
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod read_tests {
    use super::*;

    #[test]
    fn the_read_request_path_encodes_every_reserved_byte() {
        assert_eq!(
            read_request_path("/v1/stats/top?limit=5&period=2026-W47"),
            "/v1/sync/read?p=%2Fv1%2Fstats%2Ftop%3Flimit%3D5%26period%3D2026-W47"
        );
        assert_eq!(
            read_request_path("/v1/x y"),
            "/v1/sync/read?p=%2Fv1%2Fx%20y"
        );
    }

    #[test]
    fn a_read_signature_is_not_a_pull_signature() {
        let seed = Key::random().unwrap();
        let (group, device, path) = ("g", "d", "/v1/sync/heads");
        let pull = sign_request(&seed, group, device, path, 100).unwrap();
        let read = sign_read_request(&seed, group, device, path, 100).unwrap();
        assert_ne!(pull, read);
        assert!(read.starts_with("d.100."));
    }
}
