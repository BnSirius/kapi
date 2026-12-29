// ---- receiver: limits -------------------------------------------------------------------

use super::Reject;
use kapi_store::sync_outbox::MAX_PACKET_BYTES;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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
