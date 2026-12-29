//! The product worker (step 5.9, mode C, folder transport): one blocking [`SyncWorker::tick`]
//! per round, driven by the server's lifecycle (`kapi-api`) or directly by tests.
//!
//! A tick does, in this order, and every phase is independent of the others failing:
//! source-owner reconciliation (joiner), baseline chunks (`sync_baseline`), the pre-join history
//! job of a joiner (K14, `sync_history`), exporter,
//! control documents (owner publishes), pending packets, folder scan/import/receipts/prune
//! at the §7 cadence, and the control documents the scan found. With no `sync_group` row (or
//! after `kapi sync disable`) a tick is two or three small reads and nothing else: no folder
//! is opened, nothing is written.
//!
//! Errors surface as fixed codes only; nothing here ever formats event, title or path text.
mod delivery;
mod phases;
#[cfg(test)]
mod tests;

use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::exporter::RemoteHead;
use crate::folder::{FolderConfig, FolderSync};
use crate::https::{self, Halt, PushTransport};
use crate::importer::Importer;
use crate::stored_trust::StoredTrust;
use delivery::DeliveryMode;
use kapi_model::Utc;
use kapi_store::sync_outbox::OutboxError;
use kapi_store::sync_state;
use kapi_store::{Database, Error as StoreError};
use kapi_sync::model::{Authorization, Purge};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The HTTPS sender's transport (6.4). Without one a configured push target is an error
/// (`SYNC_NO_TRANSPORT`) and nothing is sent.
#[derive(Clone)]
pub struct PushHandle(pub Arc<dyn PushTransport>);
impl std::fmt::Debug for PushHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushHandle")
    }
}

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Base interval between ticks (about 5 s, jittered by +-1 s).
    pub poll: Duration,
    /// Folder scan interval (§7: 10 s).
    pub scan_every: Duration,
    /// A full multi-round scan every this long (§7: 5 minutes).
    pub full_every: Duration,
    /// Rounds of an ordinary / full scan (each applies at most one packet).
    pub scan_rounds: usize,
    pub full_rounds: usize,
    /// Baseline chunks advanced per tick.
    pub baseline_steps: usize,
    /// Longest a small batch waits for more records before it is sealed (§3.1: 5 s).
    pub export_wait: Duration,
    /// Persist the worker state at least this often.
    pub state_every: Duration,
    pub folder: FolderConfig,
    /// HTTPS push transport (6.4); `None` keeps the worker folder-only.
    pub push: Option<PushHandle>,
    /// Packets sent per tick at most.
    pub push_batch: usize,
    /// Owner only: complete the departures of members automatically (grant their handoffs,
    /// revoke once the `device.leave` record was applied). `kapi serve` turns it on; the
    /// default keeps the worker to its data duties so tests drive `leave::approve` by hand.
    pub auto_leave: bool,
    /// VDS (server role): with neither folder nor push target, still seal this device's own
    /// packets and keep them for paired members to download (full copy, K31). Nobody is
    /// waited for: the sealed packets stay in the vault, the outbox is released at once.
    pub serve_packets: bool,
    /// Full copy: pause between rounds while the VDS has nothing new (default 30 s).
    pub copy_poll: Duration,
}
impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(5),
            scan_every: Duration::from_secs(10),
            full_every: Duration::from_secs(300),
            scan_rounds: 8,
            full_rounds: 64,
            // One step is one chunk of one source; every source needs at least one, so the
            // budget grows with the source list (10 sources with S.3) to keep a fresh baseline
            // in one round.
            baseline_steps: 32,
            export_wait: crate::exporter::MAX_WAIT,
            state_every: Duration::from_secs(60),
            folder: FolderConfig::default(),
            push: None,
            push_batch: 16,
            auto_leave: false,
            serve_packets: false,
            copy_poll: Duration::from_secs(30),
        }
    }
}

/// What one tick did. Counters and codes only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickReport {
    /// A `sync_group` row exists.
    pub enabled: bool,
    /// Enabled, not disabled by the user, and a folder is configured: the worker did work.
    pub active: bool,
    pub baseline_pending: bool,
    pub baseline_steps: usize,
    /// K14: the pre-join cloud history job (joiner) has work left / chunks advanced this tick.
    pub history_pending: bool,
    pub history_steps: usize,
    /// Sources whose local owner was aligned with the control chain.
    pub reconciled: Vec<String>,
    pub sealed: usize,
    pub published: usize,
    pub controls_published: usize,
    /// HTTPS push (6.4): a push target is configured; packets the server acknowledged this
    /// tick; control documents the server accepted.
    pub push: bool,
    pub pushed: usize,
    pub controls_pushed: usize,
    /// HTTPS pull (6.4b): control documents fetched from the server, a key capsule installed
    /// from its mailbox, capsules the owner uploaded for devices that asked.
    pub controls_pulled: usize,
    pub capsule_installed: bool,
    pub capsules_sent: usize,
    /// Full copy (K31): packets downloaded from the VDS and applied this tick; the fixed code
    /// of a failed copy round (it never stops the push).
    pub copy_imported: usize,
    pub copy_error: Option<&'static str>,
    pub scanned: bool,
    pub applied: usize,
    pub controls_accepted: usize,
    pub controls_rejected: usize,
    /// Control-chain purges applied ahead of the data stream.
    pub control_purges: usize,
    pub waits: usize,
    pub wait_key: bool,
    pub fork: bool,
    /// K6b: the device is leaving; `waiting` while the queue drains, `announced` once the
    /// `device.leave` record is queued, `left` the tick the group was forgotten.
    pub leave: Option<&'static str>,
    /// Owner: members whose departure was completed this tick (devices handled, revocations).
    pub auto_leave_done: usize,
    pub auto_leave_revoked: usize,
    pub error: Option<&'static str>,
}

/// Apply every purge the control chain authorizes that is not fenced yet; returns how many
/// were applied. Used by the folder worker and by the HTTPS control receiver.
pub fn apply_control_purges(db: &Database, clock: &Arc<dyn Clock>) -> Result<usize> {
    let Some(trust) = StoredTrust::load(db)? else {
        return Ok(0);
    };
    let known = db.read(kapi_store::sync_ledger::purge_fence_ids)?;
    let importer = Importer::new(Arc::clone(clock));
    let mut applied = 0;
    for auth in trust.state().purges() {
        if known.contains(&auth.purge_id) {
            continue;
        }
        let purge = Purge {
            purge_id: auth.purge_id.clone(),
            scope: auth.scope.clone(),
            new_data_epoch: auth.new_data_epoch,
            cutoff: auth.cutoff.clone(),
            authorization: Authorization {
                control_revision: auth.control_revision,
                change_id: auth.change_id.clone(),
            },
        };
        if importer.apply_control_purge(db, &trust, &purge).is_ok() {
            applied += 1;
        }
    }
    Ok(applied)
}

const REJECTED_WAIT: Duration = Duration::from_secs(15 * 60);
const RETRY_AFTER_CAP_SECS: u64 = 300;

fn add_duration(at: Utc, d: Duration) -> Utc {
    let micros = i64::try_from(d.as_micros()).unwrap_or(i64::MAX);
    at.checked_add_micros(micros).unwrap_or(Utc::MAX)
}

fn elapsed_reached(since: Utc, now: Utc, interval: Duration) -> bool {
    if now < since {
        // Wall clock jumped backwards: do not stall scans or state persistence until the old time passes again.
        return true;
    }
    let need = i64::try_from(interval.as_micros()).unwrap_or(i64::MAX);
    now.micros_since(since) >= need
}

#[derive(Debug, Default, Clone)]
struct BackoffState {
    failures: u32,
    set_at: Option<Utc>,
    next: Option<Utc>,
}

impl BackoffState {
    fn reset(&mut self) {
        self.failures = 0;
        self.set_at = None;
        self.next = None;
    }

    fn is_due(&self, now: Utc) -> bool {
        self.set_at.is_some_and(|at| now < at) || self.next.is_none_or(|at| now >= at)
    }

    /// Update failure counter and schedule the next attempt on `now`.
    /// `idle_wait` sets the delay for non-backoff completions (`Halt::None` on failure or
    /// clean success); `None` makes the next round immediately due.
    fn record(&mut self, now: Utc, failed: bool, halt: Halt, idle_wait: Option<Duration>) {
        if !failed {
            self.failures = 0;
            self.set_at = idle_wait.map(|_| now);
            self.next = idle_wait.map(|wait| add_duration(now, wait));
            return;
        }
        let wait = match halt {
            Halt::Rejected => {
                self.failures = self.failures.saturating_add(1);
                REJECTED_WAIT
            }
            Halt::Retry(after) => {
                self.failures = self.failures.saturating_add(1);
                let jitter = now.micros().rem_euclid(2001) - 1000;
                let mut delay = https::retry_delay(self.failures, jitter);
                if let Some(after) = after {
                    delay = delay.max(Duration::from_secs(after.min(RETRY_AFTER_CAP_SECS)));
                }
                delay
            }
            Halt::None => idle_wait.unwrap_or(Duration::ZERO),
        };
        self.set_at = Some(now);
        self.next = Some(add_duration(now, wait));
    }
}

#[derive(Default)]
struct HttpsState {
    push: BackoffState,
    copy: BackoffState,
    controls_pushed: u64,
}

impl HttpsState {
    fn reset_push(&mut self) {
        self.push.reset();
        self.controls_pushed = 0;
    }
}

pub struct SyncWorker {
    db: Arc<Database>,
    clock: Arc<dyn Clock>,
    config: WorkerConfig,
    stop: Arc<AtomicBool>,
    folder: Option<FolderSync>,
    root: Option<String>,
    remote: Option<RemoteHead>,
    control_published: u64,
    last_scan: Option<Utc>,
    last_full: Option<Utc>,
    last_state: Option<(Value, Utc)>,
    applied_total: u64,
    failures: u32,
    /// HTTPS push and full-copy backoff state (memory only).
    https: HttpsState,
}

fn code_of(error: &Error) -> &'static str {
    match error {
        Error::Store(StoreError::Outbox(OutboxError::Full { .. })) => "SYNC_QUEUE_FULL",
        Error::Store(StoreError::Locked) => "SYNC_LOCKED",
        other => other.code(),
    }
}
fn store_code(error: &StoreError) -> &'static str {
    match error {
        StoreError::Outbox(OutboxError::Full { .. }) => "SYNC_QUEUE_FULL",
        StoreError::Locked => "SYNC_LOCKED",
        _ => "SYNC_STORE",
    }
}

impl SyncWorker {
    pub fn new(db: Arc<Database>, clock: Arc<dyn Clock>, config: WorkerConfig) -> Self {
        Self {
            db,
            clock,
            config,
            stop: Arc::new(AtomicBool::new(false)),
            folder: None,
            root: None,
            remote: None,
            control_published: 0,
            last_scan: None,
            last_full: None,
            last_state: None,
            applied_total: 0,
            failures: 0,
            https: HttpsState::default(),
        }
    }

    /// Set to `true` to make the running tick return at the next phase boundary.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Whether a tick would now advance a baseline (sync on, worker on, folder set, an
    /// unfinished `sync_baseline` row). The server stops the collectors *before* such a tick.
    pub fn baseline_active(&self) -> bool {
        self.db
            .read(|c| {
                let gate = sync_state::gate(c)?;
                Ok(gate.enabled
                    && gate.worker_on
                    && gate.folder.is_some()
                    && sync_state::baseline_pending(c)?)
            })
            .unwrap_or(false)
    }

    /// Delay before the next tick: fast while a baseline is moving, otherwise the poll
    /// interval with +-1 s jitter, doubling (up to 2 minutes) while ticks keep failing.
    pub fn next_delay(&self, last: &TickReport) -> Duration {
        if (last.baseline_pending || last.history_pending) && last.error.is_none() && last.active {
            return Duration::from_millis(200);
        }
        let base = self.config.poll * 2u32.pow(self.failures.min(5));
        let base = base.min(Duration::from_secs(120).max(self.config.poll));
        let jitter_ms = (self.clock.now().micros().rem_euclid(2000)) as u64;
        (base + Duration::from_millis(jitter_ms))
            .saturating_sub(Duration::from_millis(1000).min(base))
    }

    /// One bounded round. Never panics; failures end up in `report.error`.
    pub fn tick(&mut self) -> TickReport {
        let mut report = TickReport::default();
        let gate = match self.db.read(sync_state::gate) {
            Ok(gate) => gate,
            Err(error) => {
                report.error = Some(store_code(&error));
                self.failures = self.failures.saturating_add(1);
                return report;
            }
        };
        report.enabled = gate.enabled;
        if !gate.enabled || !gate.worker_on {
            self.release_folder();
            self.failures = 0;
            return report;
        }
        // The joiner's owner alignment needs no folder.
        self.reconcile(&mut report);
        let target = match self.db.read(sync_state::push_target) {
            Ok(target) => target,
            Err(error) => {
                report.error = Some(store_code(&error));
                self.failures = self.failures.saturating_add(1);
                return report;
            }
        };
        let Some(mode) = DeliveryMode::resolve(target, gate.folder, self.config.serve_packets)
        else {
            self.https.reset_push();
            self.release_folder();
            return report;
        };
        let advances_leave = !matches!(mode, DeliveryMode::Serve);
        let is_folder = matches!(mode, DeliveryMode::Folder(_));
        match &mode {
            DeliveryMode::Https(_) => {
                // HTTPS instead of the folder (6.4): the folder is not opened or scanned.
                self.release_folder();
                report.push = true;
            }
            DeliveryMode::Folder(_) => {
                self.https.reset_push();
            }
            DeliveryMode::Serve => {
                self.https.reset_push();
                self.release_folder();
            }
        }
        report.active = true;
        match self.run_mode(mode, &mut report) {
            Ok(()) => self.failures = 0,
            Err(error) => {
                report.error = Some(code_of(&error));
                if is_folder
                    && matches!(
                        error,
                        Error::Locked | Error::UnsafePath(_) | Error::Io { .. }
                    )
                {
                    // The folder handle may be stale (unmounted, replaced): reopen next round.
                    self.release_folder();
                }
                self.failures = self.failures.saturating_add(1);
            }
        }
        if advances_leave {
            self.advance_leave(&mut report);
        }
        self.auto_leave(&mut report);
        self.persist(&report);
        report
    }

    /// Persist the content-free state for `kapi sync status` (other process) when it
    /// changed, or at most once per `state_every`.
    fn persist(&mut self, report: &TickReport) {
        let now = self.clock.now();
        let state = json!({
            "scan_at": self.last_scan.map(|at| at.micros().div_euclid(1_000_000)),
            "applied_total": self.applied_total,
            "waits": report.waits,
            "wait_key": report.wait_key,
            "fork": report.fork,
            "error": report.error,
            "baseline_pending": report.baseline_pending,
            "history_pending": report.history_pending,
            "controls_rejected": report.controls_rejected,
        });
        let mut comparable = state.clone();
        if let Some(object) = comparable.as_object_mut() {
            object.remove("scan_at");
            object.remove("applied_total");
        }
        let due = match &self.last_state {
            None => true,
            Some((previous, at)) => {
                let mut old = previous.clone();
                if let Some(object) = old.as_object_mut() {
                    object.remove("scan_at");
                    object.remove("applied_total");
                }
                old != comparable
                    || (report.scanned && elapsed_reached(*at, now, self.config.state_every))
            }
        };
        if !due {
            return;
        }
        let mut stored = state.clone();
        if let Some(object) = stored.as_object_mut() {
            object.insert("at".into(), json!(now.micros().div_euclid(1_000_000)));
        }
        if self
            .db
            .transaction(|c| sync_state::put_worker_state(c, &stored))
            .is_ok()
        {
            self.last_state = Some((state, now));
        }
    }
}
