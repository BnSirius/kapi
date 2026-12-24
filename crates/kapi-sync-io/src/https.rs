//! HTTPS push (roadmap step 6.4, SENKRON-PROTOKOL §8): the receiver and the sender driver.
//!
//! The wire carries nothing new. A push is **one existing sync packet** (or one owner-signed
//! control document); the signature of the packet from a known, active device is the only
//! authentication, and the same [`Importer`] as the folder transport verifies, decrypts and
//! applies it. This module only adds the framing around that:
//!
//! * [`receive_packet`] / [`receive_control`]: admission (size, rate), identity (fixed
//!   `401`/`403`), the importer, and an ACK that is the receiver's **signed [`ReceiptDoc`]**
//!   (the folder transport's receipt), produced only after the importer committed (SQLCipher
//!   `synchronous = FULL`), so a lost response is answered by a `duplicate` ACK on retry.
//! * [`PushGate`]: in-memory limits (per device and server wide); nothing is persisted.
//! * [`PushTransport`] + [`deliver_packets`] / [`push_controls`]: the sender. A packet counts
//!   as delivered only when the answer is `200` with a receipt signed by the pinned server
//!   key that covers it; only then are the outbox records released (same
//!   `store_receipt` + `release` as the folder path).
//!
//! Every failure is a fixed code; no content, key, path or URL is ever put into an error.
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::importer::{Importer, Outcome, Wait};
use crate::receipt::{release_acknowledged, store_receipt, ReceiptDoc};
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceStatus, MAX_CONTROL_BYTES};
use kapi_store::sync_control as control;
use kapi_store::sync_control::ControlOutcome;
use kapi_store::sync_outbox::MAX_PACKET_BYTES;
use kapi_store::sync_state::PushTarget;
use kapi_store::Database;
use kapi_sync::canonical::{decode_b64url, encode_b64url};
use kapi_sync::packet::{packet_sha256, Frame};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PACKET_PATH: &str = "/v1/sync/packets";
pub const CONTROL_PATH: &str = "/v1/sync/control";
pub const PACKET_CONTENT_TYPE: &str = "application/vnd.kapi.sync-packet";
pub const CONTROL_CONTENT_TYPE: &str = "application/vnd.kapi.sync-control";
/// A receipt, an ACK body and every error body are far smaller than this.
pub const MAX_REPLY_BYTES: usize = 16 * 1024;

// ---- receiver: limits -------------------------------------------------------------------

/// §8 numbers (the defaults); tests shrink them.
#[derive(Debug, Clone, Copy)]
pub struct PushLimits {
    /// One packet on the wire.
    pub max_packet_bytes: usize,
    /// Per device: refill rate (requests/s) and burst.
    pub device_rate: f64,
    pub device_burst: f64,
    /// Per device: bytes per minute.
    pub device_bytes_per_min: u64,
    /// Server wide: bodies being processed at once (counted before authentication) and bytes
    /// per minute (counted only for requests whose signature was verified).
    pub global_in_flight: u32,
    pub global_bytes_per_min: u64,
    /// Before authentication, per client address: refill rate (requests/s) and burst.
    pub anon_rate: f64,
    pub anon_burst: f64,
    /// `Retry-After` of every `429` (seconds).
    pub retry_after: u64,
    /// Read-through requests (K31 cache mode, `GET /v1/sync/read`) have their own per-device
    /// bucket (an app page asks for several answers at once): refill rate (requests/s), burst
    /// and answer bytes per minute. One read per device runs at a time.
    pub read_rate: f64,
    pub read_burst: f64,
    pub read_bytes_per_min: u64,
}
impl Default for PushLimits {
    fn default() -> Self {
        Self {
            max_packet_bytes: MAX_PACKET_BYTES,
            device_rate: 2.0,
            device_burst: 4.0,
            device_bytes_per_min: 8 << 20,
            global_in_flight: 2,
            global_bytes_per_min: 32 << 20,
            anon_rate: 10.0,
            anon_burst: 30.0,
            retry_after: 5,
            read_rate: 8.0,
            read_burst: 16.0,
            read_bytes_per_min: 64 << 20,
        }
    }
}

const WINDOW_US: i64 = 60_000_000;

#[derive(Default)]
struct DeviceState {
    read_in_flight: bool,
    read_tokens: f64,
    read_refilled_at: i64,
    read_window_start: i64,
    read_window_bytes: u64,
    in_flight: bool,
    tokens: f64,
    refilled_at: i64,
    window_start: i64,
    window_bytes: u64,
}
/// Most distinct anonymous client addresses tracked; when full the least recently
/// *admitted* one is evicted (a new client always gets its own bucket).
const MAX_CLIENTS: usize = 4096;
/// Most client addresses remembered as "carried a verified device signature". They live in a
/// separate table that anonymous traffic can never evict.
const MAX_TRUSTED: usize = 256;
/// A trusted address that has not verified a signature for this long is forgotten.
const TRUSTED_TTL_US: i64 = 24 * 3600 * 1_000_000;

#[derive(Default)]
struct ClientBucket {
    tokens: f64,
    refilled_at: i64,
    /// Last time a request of this client was admitted (rejections do not refresh it).
    last_admitted: i64,
}
#[derive(Default)]
struct TrustedClient {
    bucket: ClientBucket,
    /// Last time a request from this address passed signature verification.
    verified_at: i64,
}
#[derive(Default)]
struct GateState {
    clients: HashMap<String, ClientBucket>,
    trusted: HashMap<String, TrustedClient>,
    in_flight: u32,
    window_start: i64,
    window_bytes: u64,
    devices: HashMap<String, DeviceState>,
    /// Devices that asked for a key capsule and found none (device id -> unix seconds).
    wanted: HashMap<String, i64>,
    panel_replays: crate::panel_auth::ReplayCache,
}

/// Process-wide admission state of the receiver. Cheap to clone (shared state).
#[derive(Clone)]
pub struct PushGate {
    limits: PushLimits,
    state: Arc<Mutex<GateState>>,
}
impl Default for PushGate {
    fn default() -> Self {
        Self::new(PushLimits::default())
    }
}
impl std::fmt::Debug for PushGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushGate")
            .field("limits", &self.limits)
            .finish()
    }
}

/// Releases one server-wide in-flight slot when dropped.
pub struct GlobalPermit(Arc<Mutex<GateState>>);
impl std::fmt::Debug for GlobalPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GlobalPermit")
    }
}
impl Drop for GlobalPermit {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.in_flight = state.in_flight.saturating_sub(1);
        }
    }
}
/// Releases one device's single in-flight slot when dropped.
pub struct DevicePermit(Arc<Mutex<GateState>>, String, bool);
impl std::fmt::Debug for DevicePermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DevicePermit")
    }
}
impl Drop for DevicePermit {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            if let Some(device) = state.devices.get_mut(&self.1) {
                if self.2 {
                    device.read_in_flight = false;
                } else {
                    device.in_flight = false;
                }
            }
        }
    }
}

impl PushGate {
    pub fn new(limits: PushLimits) -> Self {
        Self {
            limits,
            state: Arc::default(),
        }
    }
    pub fn limits(&self) -> &PushLimits {
        &self.limits
    }
    fn busy(&self) -> Reject {
        let mut reject = Reject::new(429, "RATE_LIMITED");
        reject.retry_after = Some(self.limits.retry_after);
        reject
    }
    fn lock(&self) -> std::result::Result<std::sync::MutexGuard<'_, GateState>, Reject> {
        self.state.lock().map_err(|_| Reject::new(503, "SYNC_BUSY"))
    }

    pub(crate) fn check_panel_nonce(
        &self,
        device: &str,
        nonce: [u8; 16],
    ) -> std::result::Result<(), Reject> {
        self.lock()?
            .panel_replays
            .check(device, nonce, std::time::Instant::now())
    }

    pub(crate) fn record_panel_nonce(
        &self,
        device: &str,
        nonce: [u8; 16],
    ) -> std::result::Result<(), Reject> {
        self.lock()?
            .panel_replays
            .record(device, nonce, std::time::Instant::now())
            .map_err(|reject| {
                if reject.status == 429 {
                    self.busy()
                } else {
                    reject
                }
            })
    }

    /// Before anything is parsed or verified: a server-wide concurrency cap and a small
    /// per-client-address token bucket. **No byte budget is spent here**: an unauthenticated
    /// stranger must not be able to use up the budget of the real devices.
    pub fn admit_anonymous(
        &self,
        client: &str,
        now_us: i64,
    ) -> std::result::Result<GlobalPermit, Reject> {
        let mut state = self.lock()?;
        if state.in_flight >= self.limits.global_in_flight {
            return Err(self.busy());
        }
        let burst = self.limits.anon_burst;
        let rate = self.limits.anon_rate;
        let state = &mut *state;
        let trusted = state
            .trusted
            .get(client)
            .is_some_and(|t| now_us - t.verified_at < TRUSTED_TTL_US && now_us >= t.verified_at);
        let bucket = if trusted {
            // Reserved path: an address that proved a device signature before has its own
            // bucket, independent of the anonymous table (and of its churn).
            &mut state.trusted.get_mut(client).expect("checked above").bucket
        } else {
            if !state.clients.contains_key(client) && state.clients.len() >= MAX_CLIENTS {
                // True LRU: drop the least recently admitted client.
                if let Some(oldest) = state
                    .clients
                    .iter()
                    .min_by_key(|(_, b)| b.last_admitted)
                    .map(|(k, _)| k.clone())
                {
                    state.clients.remove(&oldest);
                }
            }
            state
                .clients
                .entry(client.to_owned())
                .or_insert_with(|| ClientBucket {
                    tokens: burst,
                    refilled_at: now_us,
                    last_admitted: now_us,
                })
        };
        if now_us >= bucket.refilled_at {
            let gained = (now_us - bucket.refilled_at) as f64 / 1e6 * rate;
            bucket.tokens = (bucket.tokens + gained).min(burst);
        }
        bucket.refilled_at = now_us;
        if bucket.tokens < 1.0 {
            return Err(self.busy());
        }
        bucket.tokens -= 1.0;
        bucket.last_admitted = now_us;
        state.in_flight += 1;
        Ok(GlobalPermit(Arc::clone(&self.state)))
    }

    /// Call **only after a device signature verified**: remembers the client address in the
    /// reserved table so that later requests from it no longer depend on the anonymous
    /// table. An unauthenticated request can never get an address in here, so spoofing a
    /// device id cannot move or drain anybody's bucket.
    pub fn note_verified(&self, client: &str, now_us: i64) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if !state.trusted.contains_key(client) {
            if state.trusted.len() >= MAX_TRUSTED {
                state
                    .trusted
                    .retain(|_, t| now_us - t.verified_at < TRUSTED_TTL_US);
            }
            if state.trusted.len() >= MAX_TRUSTED {
                // Evict the least recently verified one.
                if let Some(oldest) = state
                    .trusted
                    .iter()
                    .min_by_key(|(_, t)| t.verified_at)
                    .map(|(k, _)| k.clone())
                {
                    state.trusted.remove(&oldest);
                }
            }
            let moved = state.clients.remove(client);
            state.trusted.insert(
                client.to_owned(),
                TrustedClient {
                    bucket: moved.unwrap_or(ClientBucket {
                        tokens: self.limits.anon_burst,
                        refilled_at: now_us,
                        last_admitted: now_us,
                    }),
                    verified_at: now_us,
                },
            );
        } else if let Some(t) = state.trusted.get_mut(client) {
            t.verified_at = now_us;
        }
    }

    fn roll_window(state: &mut GateState, now_us: i64) {
        if now_us - state.window_start >= WINDOW_US || now_us < state.window_start {
            state.window_start = now_us;
            state.window_bytes = 0;
        }
    }

    /// Whether `bytes` still fit the server-wide per-minute budget (nothing is spent).
    pub fn global_room(&self, now_us: i64, bytes: usize) -> std::result::Result<(), Reject> {
        let mut state = self.lock()?;
        Self::roll_window(&mut state, now_us);
        if state.window_bytes + bytes as u64 > self.limits.global_bytes_per_min {
            return Err(self.busy());
        }
        Ok(())
    }

    /// Spend `bytes` of the server-wide per-minute budget. Only for a request whose
    /// signature was verified.
    pub fn charge_global(&self, now_us: i64, bytes: usize) -> std::result::Result<(), Reject> {
        let mut state = self.lock()?;
        Self::roll_window(&mut state, now_us);
        if state.window_bytes + bytes as u64 > self.limits.global_bytes_per_min {
            return Err(self.busy());
        }
        state.window_bytes += bytes as u64;
        Ok(())
    }

    /// Spend `bytes` of one device's per-minute budget after its signature was verified (an
    /// answer whose size is only known after the request was admitted).
    pub fn charge_device(
        &self,
        device_id: &str,
        now_us: i64,
        bytes: usize,
    ) -> std::result::Result<(), Reject> {
        let mut state = self.lock()?;
        let device = state.devices.entry(device_id.to_owned()).or_default();
        if now_us - device.window_start >= WINDOW_US || now_us < device.window_start {
            device.window_start = now_us;
            device.window_bytes = 0;
        }
        if device.window_bytes + bytes as u64 > self.limits.device_bytes_per_min {
            return Err(self.busy());
        }
        device.window_bytes += bytes as u64;
        Ok(())
    }

    /// After the signature of a known, active device was verified (so a stranger cannot
    /// spend somebody else's budget): one request in flight, request rate, bytes per minute.
    pub fn admit_device(
        &self,
        device_id: &str,
        now_us: i64,
        bytes: usize,
    ) -> std::result::Result<DevicePermit, Reject> {
        let mut state = self.lock()?;
        let device = state
            .devices
            .entry(device_id.to_owned())
            .or_insert_with(|| DeviceState {
                tokens: self.limits.device_burst,
                refilled_at: now_us,
                window_start: now_us,
                ..DeviceState::default()
            });
        if now_us >= device.refilled_at {
            let gained = (now_us - device.refilled_at) as f64 / 1e6 * self.limits.device_rate;
            device.tokens = (device.tokens + gained).min(self.limits.device_burst);
            device.refilled_at = now_us;
        }
        if now_us - device.window_start >= WINDOW_US || now_us < device.window_start {
            device.window_start = now_us;
            device.window_bytes = 0;
        }
        if device.in_flight
            || device.tokens < 1.0
            || device.window_bytes + bytes as u64 > self.limits.device_bytes_per_min
        {
            return Err(self.busy());
        }
        device.in_flight = true;
        device.tokens -= 1.0;
        device.window_bytes += bytes as u64;
        Ok(DevicePermit(
            Arc::clone(&self.state),
            device_id.to_owned(),
            false,
        ))
    }

    /// [`Self::admit_device`] for a read-through request: its own bucket, one at a time, and a
    /// per-minute budget of answer bytes that [`DevicePermit::spend_read`] fills afterwards.
    pub fn admit_device_read(
        &self,
        device_id: &str,
        now_us: i64,
    ) -> std::result::Result<DevicePermit, Reject> {
        let mut state = self.lock()?;
        let limits = self.limits;
        let device = state
            .devices
            .entry(device_id.to_owned())
            .or_insert_with(|| DeviceState {
                tokens: limits.device_burst,
                refilled_at: now_us,
                window_start: now_us,
                ..DeviceState::default()
            });
        if device.read_refilled_at == 0 {
            device.read_tokens = limits.read_burst;
            device.read_refilled_at = now_us;
            device.read_window_start = now_us;
        }
        if now_us >= device.read_refilled_at {
            let gained = (now_us - device.read_refilled_at) as f64 / 1e6 * limits.read_rate;
            device.read_tokens = (device.read_tokens + gained).min(limits.read_burst);
            device.read_refilled_at = now_us;
        }
        if now_us - device.read_window_start >= WINDOW_US || now_us < device.read_window_start {
            device.read_window_start = now_us;
            device.read_window_bytes = 0;
        }
        if device.read_in_flight
            || device.read_tokens < 1.0
            || device.read_window_bytes >= limits.read_bytes_per_min
        {
            return Err(self.busy());
        }
        device.read_in_flight = true;
        device.read_tokens -= 1.0;
        Ok(DevicePermit(
            Arc::clone(&self.state),
            device_id.to_owned(),
            true,
        ))
    }
}

impl DevicePermit {
    /// Counts the bytes of a read-through answer against the device's per-minute budget.
    pub fn spend_read(&self, bytes: usize) {
        if let Ok(mut state) = self.0.lock() {
            if let Some(device) = state.devices.get_mut(&self.1) {
                device.read_window_bytes = device.read_window_bytes.saturating_add(bytes as u64);
            }
        }
    }
}

impl PushGate {
    /// Remember (in memory only) that `device` found no capsule; the owner learns it from
    /// `heads`. At most 64 devices, entries live 10 minutes.
    pub(crate) fn note_key_wanted(&self, device: &str, now_s: i64) {
        if let Ok(mut state) = self.state.lock() {
            state.wanted.retain(|_, at| now_s - *at <= 600);
            if state.wanted.len() < 64 || state.wanted.contains_key(device) {
                state.wanted.insert(device.to_owned(), now_s);
            }
        }
    }
    pub(crate) fn clear_key_wanted(&self, device: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.wanted.remove(device);
        }
    }
    pub(crate) fn keys_wanted(&self, now_s: i64) -> Vec<String> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let mut ids: Vec<String> = state
            .wanted
            .iter()
            .filter(|(_, at)| now_s - **at <= 600)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }
}

// ---- receiver: results ------------------------------------------------------------------

/// The single code of every pre-authentication refusal (see [`Reject::auth`]).
pub const AUTH_CODE: &str = "SYNC_AUTH";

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

/// Client label of in-process callers (tests, tools) that have no network peer.
pub const IN_PROCESS_CLIENT: &str = "in-process";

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

// ---- sender -----------------------------------------------------------------------------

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

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::Utc;
    use kapi_store::sync_pairing as pairing;
    use kapi_store::{KdfParams, Vault};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const OWNER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const JOINER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    struct ScriptedTransport {
        statuses: Vec<u16>,
        calls: AtomicUsize,
    }
    impl PushTransport for ScriptedTransport {
        fn send(&self, _request: PushRequest<'_>) -> std::result::Result<PushReply, PushFail> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(PushReply {
                status: self.statuses[idx],
                body: Vec::new(),
                retry_after: None,
            })
        }
    }

    fn synthetic_db(id: &'static str) -> (tempfile::TempDir, Arc<Vault>, String, Database) {
        let dir = tempfile::tempdir().unwrap();
        let (vault, recovery) = Vault::create(
            dir.path().join("data"),
            "synthetic-password-1",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(id.to_owned()),
        )
        .unwrap();
        (dir, vault, recovery.to_string(), db)
    }

    #[test]
    fn push_controls_reports_partial_delivery_when_later_revision_fails() {
        let (_od, owner_vault, owner_recovery, owner_db) = synthetic_db(OWNER);
        let (_jd, _joiner_vault, _joiner_recovery, joiner_db) = synthetic_db(JOINER);
        let key = owner_vault.verified_recovery_key(&owner_recovery).unwrap();
        let now = Utc::now();
        owner_db
            .transaction(|c| control::create_group_in(c, &key, control::Role::Desktop, now))
            .unwrap();
        let invite = pairing::owner_create_invite(&owner_db, now).unwrap();
        let started = pairing::join_begin(
            &joiner_db,
            &invite.text,
            &invite.owner_fingerprint,
            "Cihaz",
            now,
        )
        .unwrap();
        let info = pairing::owner_open_request(&owner_db, &started.request, now).unwrap();
        let offer = pairing::owner_approve(
            &owner_db,
            &info.pair_id,
            &started.sign_fingerprint,
            true,
            now,
        )
        .unwrap();
        let confirm = pairing::join_confirm(&joiner_db, &offer, now).unwrap();
        pairing::owner_finalize(&owner_db, &confirm, now).unwrap();
        assert!(owner_db.read(control::documents).unwrap().len() >= 2);

        let target = PushTarget {
            url: "https://kapi.example.test".into(),
            server_device_id: JOINER.into(),
        };

        for fail_status in [503u16, 429u16] {
            let transport = ScriptedTransport {
                statuses: vec![200, fail_status],
                calls: AtomicUsize::new(0),
            };
            let mut pushed = 0;
            let report = push_controls(&owner_db, &transport, &target, &mut pushed, 16).unwrap();
            assert_eq!(report.delivered, 1);
            assert_eq!(pushed, 1);
            assert_eq!(report.error, Some(status_code(fail_status)));
        }
    }
}
