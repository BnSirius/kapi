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
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::exporter::{ExportConfig, Exporter, Keys, RemoteHead};
use crate::folder::{ControlFile, DeviceKeys, FolderConfig, FolderSync, ScanReport};
use crate::https::{self, Halt, PushTransport};
use crate::importer::Importer;
use crate::stored_trust::StoredTrust;
use kapi_model::Utc;
use kapi_store::sync_control::{self as control, ControlOutcome};
use kapi_store::sync_history::{self, StepOutcome as HistoryStep};
use kapi_store::sync_hooks::{baseline_step, BaselineProgress, BASELINE_CHUNK_ROWS};
use kapi_store::sync_outbox::OutboxError;
use kapi_store::sync_pairing::{self as pairing, ExportKey};
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, Error as StoreError};
use kapi_sync::control::Status;
use kapi_sync::model::{Authorization, Purge};
use kapi_sync::packet::packet_key;
use serde_json::{json, Value};
use std::path::Path;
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

/// The three concrete delivery modes a tick can run in.
/// Conflicting or incomplete flag combinations (`push_target`, `gate.folder`, `serve_packets`)
/// are collapsed at this single boundary via [`DeliveryMode::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum DeliveryMode {
    Folder(String),
    Https(PushTarget),
    Serve,
}

impl DeliveryMode {
    fn resolve(
        target: Option<PushTarget>,
        folder: Option<String>,
        serve_packets: bool,
    ) -> Option<Self> {
        if let Some(target) = target {
            Some(Self::Https(target))
        } else if let Some(path) = folder {
            Some(Self::Folder(path))
        } else if serve_packets {
            Some(Self::Serve)
        } else {
            None
        }
    }
}

trait DeliveryAdapter {
    fn required_receivers(
        &self,
        db: &Database,
        trust: &StoredTrust,
        device_id: &str,
    ) -> Result<Vec<String>>;

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        db: &Arc<Database>,
        device: &control::DeviceKeys,
        device_id: &str,
        trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()>;
}

struct FolderAdapter {
    path: String,
}

impl DeliveryAdapter for FolderAdapter {
    fn required_receivers(
        &self,
        db: &Database,
        trust: &StoredTrust,
        device_id: &str,
    ) -> Result<Vec<String>> {
        let left = db.read(kapi_store::sync_leave::left_devices)?;
        Ok(trust
            .state()
            .devices()
            .filter(|d| {
                d.status == Status::Active
                    && d.device_id != device_id
                    && !left.contains(&d.device_id)
            })
            .map(|d| d.device_id.clone())
            .collect())
    }

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        db: &Arc<Database>,
        device: &control::DeviceKeys,
        device_id: &str,
        _trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()> {
        worker.ensure_folder(&self.path, device_id)?;
        worker.publish_controls(report)?;
        let published = worker
            .folder
            .as_ref()
            .ok_or(Error::NotEnabled)?
            .publish_pending(db)?;
        report.published = published.len();
        if worker.stopped() {
            return Ok(());
        }
        let now = worker.clock.now();
        let due = worker
            .last_scan
            .is_none_or(|at| elapsed_reached(at, now, worker.config.scan_every));
        if due {
            worker.scan(device, device_id, report)?;
        }
        Ok(())
    }
}

struct HttpsAdapter {
    target: PushTarget,
}

impl DeliveryAdapter for HttpsAdapter {
    fn required_receivers(
        &self,
        _db: &Database,
        _trust: &StoredTrust,
        _device_id: &str,
    ) -> Result<Vec<String>> {
        // HTTPS push: the server is the only receiver to wait for.
        Ok(vec![self.target.server_device_id.clone()])
    }

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        _db: &Arc<Database>,
        _device: &control::DeviceKeys,
        _device_id: &str,
        _trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()> {
        worker.push(&self.target, report)
    }
}

struct ServeAdapter;

impl DeliveryAdapter for ServeAdapter {
    fn required_receivers(
        &self,
        _db: &Database,
        _trust: &StoredTrust,
        _device_id: &str,
    ) -> Result<Vec<String>> {
        // VDS serving packets to pulling members: nobody is waited for.
        Ok(Vec::new())
    }

    fn deliver(
        &self,
        _worker: &mut SyncWorker,
        db: &Arc<Database>,
        _device: &control::DeviceKeys,
        device_id: &str,
        trust: &StoredTrust,
        _report: &mut TickReport,
    ) -> Result<()> {
        // Serve mode: sealed packets are already durable in the vault; mark them
        // available and release the outbox.
        db.transaction(|c| kapi_store::sync_outbox::mark_all_sealed_published(c, device_id))?;
        crate::receipt::release_acknowledged(db, device_id, trust, None)?;
        Ok(())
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

    /// K6b: move a leave along after this tick's seal/publish/push: queue drained -> the
    /// `device.leave` record; record published -> the group is forgotten on this device.
    fn advance_leave(&mut self, report: &mut TickReport) {
        use kapi_store::sync_leave::{advance, Progress};
        let at = self.clock.now();
        match advance(&self.db, at) {
            Ok(Progress::Idle) => {}
            Ok(Progress::Draining { .. }) => report.leave = Some("waiting"),
            Ok(Progress::Announced { .. }) => report.leave = Some("announced"),
            Ok(Progress::Left) => {
                report.leave = Some("left");
                self.release_folder();
            }
            Err(error) => report.error = report.error.or(Some(store_code(&error))),
        }
    }

    /// Owner: finish the departures members announced (SENKRON-PROTOKOL §4.8). It runs after the
    /// tick's import, so a `device.leave` record applied this tick is revoked in the same tick;
    /// the control revision it writes goes out with the next tick's control publish. The store
    /// function is the manual command's own `approve_in`: a revoke happens only for a record
    /// that was applied, and an error rolls everything back and is tried again next tick.
    fn auto_leave(&mut self, report: &mut TickReport) {
        if !self.config.auto_leave {
            return;
        }
        match kapi_store::sync_leave::auto_approve(&self.db, self.clock.now()) {
            Ok(done) => {
                for a in &done.actions {
                    let who = a.name.as_deref().unwrap_or(&a.device_id);
                    match a.revoked {
                        Some((revision, epoch)) => eprintln!(
                            "kapi sync: {who} gruptan ayrıldı (otomatik): cihaz çıkarıldı, kontrol revizyonu {revision}, anahtar dönemi {epoch}"
                        ),
                        None => eprintln!(
                            "kapi sync: {who} gruptan ayrılıyor (otomatik): {} devir onaylandı",
                            a.granted.len()
                        ),
                    }
                    report.auto_leave_done += 1;
                    report.auto_leave_revoked += usize::from(a.revoked.is_some());
                }
                for (device, code) in &done.failed {
                    eprintln!("kapi sync: otomatik ayrılma onayı başarısız ({device}): {code}; sonraki turda yeniden denenecek");
                }
                if !done.failed.is_empty() {
                    report.error = report.error.or(Some("LEAVE_AUTO_FAILED"));
                }
            }
            Err(error) => report.error = report.error.or(Some(store_code(&error))),
        }
    }

    fn release_folder(&mut self) {
        self.folder = None;
        self.root = None;
        self.control_published = 0;
    }

    fn reconcile(&mut self, report: &mut TickReport) {
        match self.db.read(sync_state::reconcile_pending) {
            Ok(false) => {}
            Ok(true) => match self.db.transaction(sync_state::reconcile_source_owners) {
                Ok(changed) => report.reconciled = changed,
                Err(error) => report.error = Some(store_code(&error)),
            },
            Err(error) => report.error = Some(store_code(&error)),
        }
        // K14: a grant for this device's pre-join cloud history arrived: the job begins.
        if self.db.read(sync_history::start_pending).unwrap_or(false) {
            let at = self.clock.now();
            if let Err(error) = self
                .db
                .transaction(|c| sync_history::start(c, at).map(|_| ()))
            {
                report.error = Some(store_code(&error));
            }
        }
        // This device's own ActivityWatch source (granted at pairing) has no baseline yet.
        if self
            .db
            .read(sync_state::activitywatch_baseline_missing)
            .unwrap_or(false)
        {
            let at = self.clock.now();
            if let Err(error) = self
                .db
                .transaction(|c| sync_state::start_activitywatch_baseline(c, at).map(|_| ()))
            {
                report.error = Some(store_code(&error));
            }
        }
    }

    /// Owner: groups paired before ActivityWatch became per-device get the missing grants
    /// (one revision); the revision is published by `publish_controls` right after.
    fn grant_missing_activitywatch(&mut self) {
        let Ok((owner, missing)) = self.db.read(|c| {
            let owner = control::is_owner(c)?;
            let missing = owner && !control::devices_without_activitywatch(c)?.is_empty();
            Ok((owner, missing))
        }) else {
            return;
        };
        if owner && missing {
            let at = self.clock.now();
            let _ = self
                .db
                .transaction(|c| control::owner_grant_missing_activitywatch(c, at));
        }
    }

    /// Owner: groups created before a source existed (Maloja, Koito) get its `initial` grant
    /// (one revision); the revision is published by `publish_controls` right after.
    fn grant_missing_sources(&mut self) {
        let Ok((owner, missing)) = self.db.read(|c| {
            let owner = control::is_owner(c)?;
            let missing = owner && !control::sources_without_grant(c)?.is_empty();
            Ok((owner, missing))
        }) else {
            return;
        };
        if owner && missing {
            let at = self.clock.now();
            let _ = self
                .db
                .transaction(|c| control::owner_grant_missing_sources(c, at));
        }
    }

    /// §4.5: an authorized purge in the control chain is applied now, without waiting for
    /// the data stream's sequence gap to close. Already fenced purges are skipped.
    fn apply_control_purges(&mut self, report: &mut TickReport) -> Result<()> {
        report.control_purges += apply_control_purges(&self.db, &self.clock)?;
        Ok(())
    }

    fn ensure_folder(&mut self, path: &str, device_id: &str) -> Result<()> {
        if self.folder.is_some() && self.root.as_deref() == Some(path) {
            return Ok(());
        }
        self.release_folder();
        let folder = FolderSync::open_with(
            Path::new(path),
            device_id,
            Arc::clone(&self.clock),
            self.config.folder.clone(),
        )?;
        self.folder = Some(folder);
        self.root = Some(path.to_owned());
        Ok(())
    }

    fn run_mode(&mut self, mode: DeliveryMode, report: &mut TickReport) -> Result<()> {
        match mode {
            DeliveryMode::Folder(path) => self.run(&FolderAdapter { path }, report),
            DeliveryMode::Https(target) => self.run(&HttpsAdapter { target }, report),
            DeliveryMode::Serve => self.run(&ServeAdapter, report),
        }
    }

    /// One round driven through the resolved [`DeliveryAdapter`].
    fn run(&mut self, adapter: &dyn DeliveryAdapter, report: &mut TickReport) -> Result<()> {
        let db = Arc::clone(&self.db);
        let device_id = kapi_store::device::device_id(&db)?;
        report.baseline_pending = db.read(sync_state::baseline_pending)?;
        if report.baseline_pending {
            self.baseline(report)?;
        }
        report.history_pending = db.read(sync_history::pending)?;
        if report.history_pending {
            self.history(report)?;
        }
        if self.stopped() {
            return Ok(());
        }
        let (export, device) =
            db.read(|c| Ok((pairing::export_key(c)?, control::device_keys(c)?)))?;
        let Some(device) = device else {
            return Err(Error::NotEnabled);
        };
        let trust = StoredTrust::load(&db)?.ok_or(Error::NotEnabled)?;
        self.apply_control_purges(report)?;
        self.grant_missing_activitywatch();
        self.grant_missing_sources();
        match export {
            Some(ExportKey::Ready { group_key, .. }) => {
                let others = adapter.required_receivers(&db, &trust, &device_id)?;
                let mut exporter = Exporter::new(
                    Arc::clone(&self.clock),
                    ExportConfig {
                        required_receivers_json: json!(others).to_string(),
                        max_wait: self.config.export_wait,
                        ..ExportConfig::default()
                    },
                );
                exporter.set_remote_head(self.remote.clone());
                let packet = packet_key(&group_key).map_err(Error::from)?;
                report.sealed = exporter
                    .produce_all(
                        &db,
                        &Keys {
                            packet_key: &packet,
                            signing_seed: &device.sign_seed,
                        },
                        false,
                    )?
                    .len();
            }
            Some(ExportKey::WaitKey { .. }) => report.wait_key = true,
            None => return Ok(()),
        }
        if self.stopped() {
            return Ok(());
        }
        adapter.deliver(self, &db, &device, &device_id, &trust, report)
    }

    /// HTTPS delivery (6.4): owner control documents first (a packet may need the revision),
    /// then the sealed packets the server has not acknowledged. Failures back off
    /// (1/2/4/8/16/32/60 s, +-20 %); a refusal (`401/403/409/426`...) is retried only every
    /// quarter of an hour so a revoked device does not hammer the server.
    fn push(&mut self, target: &PushTarget, report: &mut TickReport) -> Result<()> {
        let push_due = self.https.push.is_due(self.clock.now());
        let Some(transport) = self.config.push.as_ref().map(|h| Arc::clone(&h.0)) else {
            return if push_due {
                Err(Error::BadPacket("no transport"))
            } else {
                Ok(())
            };
        };
        let db = Arc::clone(&self.db);
        let importer = Importer::new(Arc::clone(&self.clock));
        if !push_due {
            // Copy tracks its own backoff; a failing push must not starve it.
            self.copy(&db, &importer, &*transport, target, report);
            return Ok(());
        }
        // Stay current without the folder: control chain, key capsule, owner's capsule uploads.
        let pulled = crate::pull::pull_round(&db, &self.clock, &importer, &*transport, target)?;
        report.controls_pulled = pulled.controls;
        report.capsule_installed = pulled.capsule_installed;
        report.capsules_sent = pulled.capsules_sent;
        self.copy(&db, &importer, &*transport, target, report);
        // A server without the pull endpoints (6.4a) answers 404: push-only keeps working.
        let pull_failed = pulled.error.filter(|code| *code != "PUSH_404");
        let controls = https::push_controls(
            &db,
            &*transport,
            target,
            &mut self.https.controls_pushed,
            self.config.push_batch,
        )?;
        report.controls_pushed = controls.delivered;
        let mut delivered = if controls.error.is_none() {
            https::deliver_packets(
                &db,
                &*self.clock,
                &*transport,
                target,
                self.config.push_batch,
            )?
        } else {
            controls
        };
        if delivered.error.is_none() {
            if let Some(code) = pull_failed {
                delivered.error = Some(code);
                delivered.halt = pulled.halt;
            }
        }
        report.pushed = delivered.delivered;
        self.https.push.record(
            self.clock.now(),
            delivered.error.is_some(),
            delivered.halt,
            None,
        );
        if let Some(code) = delivered.error {
            report.error = Some(code);
        }
        Ok(())
    }

    /// Full copy (K31): while the vault's read mode is `full`, download and apply what the VDS
    /// sealed. Its own backoff (a failing copy never delays the push); in `cache` mode nothing
    /// is requested and the state is reset, so switching back and forth starts clean. Data
    /// pulled earlier stays in the vault.
    fn copy(
        &mut self,
        db: &Arc<Database>,
        importer: &Importer,
        transport: &dyn PushTransport,
        target: &PushTarget,
        report: &mut TickReport,
    ) {
        use crate::copy;
        if !copy::full_mode(db) {
            self.https.copy.reset();
            return;
        }
        if !self.https.copy.is_due(self.clock.now()) {
            return;
        }
        let round = copy::copy_round(
            db,
            &self.clock,
            importer,
            transport,
            target,
            copy::CopyLimits::default(),
        );
        let round = match round {
            Ok(round) => round,
            Err(error) => {
                report.copy_error = Some(code_of(&error));
                self.https.copy.record(
                    self.clock.now(),
                    true,
                    Halt::Retry(None),
                    Some(self.config.copy_poll),
                );
                return;
            }
        };
        report.copy_imported = round.imported;
        report.copy_error = round.error;
        let _ = copy::record(db, &*self.clock, &round);
        let idle_wait = if round.error.is_none() && round.behind {
            None
        } else {
            Some(self.config.copy_poll)
        };
        self.https.copy.record(
            self.clock.now(),
            round.error.is_some(),
            round.halt,
            idle_wait,
        );
    }

    /// Advance the unfinished baselines chunk by chunk (each chunk is one transaction that
    /// moves the cursor with its rows). A full queue ends the round; the exporter that runs
    /// right after drains it.
    fn baseline(&mut self, report: &mut TickReport) -> Result<()> {
        for _ in 0..self.config.baseline_steps {
            if self.stopped() {
                break;
            }
            let pending = self.db.read(sync_state::baseline_pending_sources)?;
            let Some(source_id) = pending.first() else {
                break;
            };
            let at = self.clock.now();
            let step = self
                .db
                .transaction(|c| baseline_step(c, source_id, BASELINE_CHUNK_ROWS, at));
            match step {
                Ok(BaselineProgress::Continue { .. }) | Ok(BaselineProgress::Done { .. }) => {
                    report.baseline_steps += 1;
                }
                Err(StoreError::Outbox(OutboxError::Full { .. })) => {
                    report.error = Some("SYNC_QUEUE_FULL");
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        report.baseline_pending = self.db.read(sync_state::baseline_pending)?;
        Ok(())
    }

    /// K14: advance the pre-join history job chunk by chunk, like [`Self::baseline`]: a full
    /// queue ends the round (the exporter drains it right after), a blocked source waits.
    fn history(&mut self, report: &mut TickReport) -> Result<()> {
        for _ in 0..self.config.baseline_steps {
            if self.stopped() {
                break;
            }
            let at = self.clock.now();
            let step = self
                .db
                .transaction(|c| sync_history::step(c, BASELINE_CHUNK_ROWS, at));
            match step {
                Ok(HistoryStep::Continue { .. }) => report.history_steps += 1,
                Ok(HistoryStep::Done) => {
                    report.history_steps += 1;
                    break;
                }
                Ok(HistoryStep::Blocked) => break,
                Err(StoreError::Outbox(OutboxError::Full { .. })) => {
                    report.error = Some("SYNC_QUEUE_FULL");
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        report.history_pending = self.db.read(sync_history::pending)?;
        Ok(())
    }

    /// Owner: every stored control revision goes to `<me>/control/<revision:016>.control`.
    /// Idempotent; a file already holding the same bytes is fine.
    fn publish_controls(&mut self, report: &mut TickReport) -> Result<()> {
        let (owner, docs) = self
            .db
            .read(|c| Ok((control::is_owner(c)?, control::documents(c)?)))?;
        if !owner {
            return Ok(());
        }
        let folder = self.folder.as_ref().ok_or(Error::NotEnabled)?;
        for (index, doc) in docs.iter().enumerate() {
            let revision = index as u64 + 1;
            if revision <= self.control_published {
                continue;
            }
            folder.publish_control(revision, doc)?;
            self.control_published = revision;
            report.controls_published += 1;
        }
        Ok(())
    }

    fn scan(
        &mut self,
        device: &control::DeviceKeys,
        device_id: &str,
        report: &mut TickReport,
    ) -> Result<()> {
        let db = Arc::clone(&self.db);
        let now = self.clock.now();
        let full = self
            .last_full
            .is_none_or(|at| elapsed_reached(at, now, self.config.full_every));
        let rounds = if full {
            self.config.full_rounds
        } else {
            self.config.scan_rounds
        };
        let keys = DeviceKeys {
            signing_seed: &device.sign_seed,
        };
        let _ = device_id;
        // S-08: pending control documents (a revoke!) are accepted before any data packet
        // of this tick is applied.
        if self.accept_controls(&db, None, report)? {
            self.apply_control_purges(report)?;
        }
        let mut total = self.scan_once(&db, &keys, rounds)?;
        // Control documents found while scanning (normally none left): validate and
        // advance; a new revision can unblock waiting packets, so scan again right away.
        let late = std::mem::take(&mut total.control_files);
        if self.accept_controls(&db, Some(late), report)? {
            self.apply_control_purges(report)?;
            let again = self.scan_once(&db, &keys, rounds)?;
            total.applied += again.applied;
            total.waiting = again.waiting;
            total.rejected = again.rejected;
        }
        report.scanned = true;
        report.applied = total.applied;
        report.waits = total.waiting.len();
        self.applied_total += total.applied as u64;
        self.last_scan = Some(self.clock.now());
        if full {
            self.last_full = self.last_scan;
        }
        Ok(())
    }

    /// Validate and store control documents: `files` found by a data scan, or (`None`)
    /// asked from the folder now, before the data scan. `true` when the chain advanced.
    fn accept_controls(
        &mut self,
        db: &Arc<Database>,
        files: Option<Vec<ControlFile>>,
        report: &mut TickReport,
    ) -> Result<bool> {
        let files = match files {
            Some(files) => files,
            None => {
                let trust = StoredTrust::load(db)?.ok_or(Error::NotEnabled)?;
                let folder = self.folder.as_mut().ok_or(Error::NotEnabled)?;
                folder.scan_controls(&trust)?
            }
        };
        let mut advanced = false;
        for file in files {
            let at = self.clock.now();
            match db.transaction(|c| control::accept_control(c, &file.bytes, at)) {
                Ok(ControlOutcome::Advanced { .. }) => {
                    advanced = true;
                    report.controls_accepted += 1;
                }
                Ok(ControlOutcome::Fork) => report.fork = true,
                Ok(_) => {}
                Err(_) => {
                    report.controls_rejected += 1;
                    if let Some(folder) = self.folder.as_mut() {
                        folder.mark_control_rejected(&file.bytes);
                    }
                }
            }
        }
        Ok(advanced)
    }

    fn scan_once(
        &mut self,
        db: &Database,
        keys: &DeviceKeys<'_>,
        rounds: usize,
    ) -> Result<ScanReport> {
        let trust = StoredTrust::load(db)?.ok_or(Error::NotEnabled)?;
        let folder = self.folder.as_mut().ok_or(Error::NotEnabled)?;
        let mut scan = folder.sync(db, &trust, keys, rounds)?;
        if let Some(head) = scan.own_remote_head.take() {
            self.remote = Some(head);
        }
        Ok(scan)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::{PushFail, PushMethod, PushReply, PushRequest};
    use kapi_store::{KdfParams, Vault};
    use std::sync::atomic::{AtomicI64, AtomicU16, AtomicUsize};
    use tempfile::TempDir;

    struct FakeClock(AtomicI64);

    impl FakeClock {
        fn new(at: Utc) -> Self {
            Self(AtomicI64::new(at.micros()))
        }

        fn advance(&self, d: Duration) {
            let delta = i64::try_from(d.as_micros()).unwrap_or(i64::MAX);
            self.0.fetch_add(delta, Ordering::SeqCst);
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Utc {
            Utc::from_micros(self.0.load(Ordering::SeqCst)).unwrap_or(Utc::MAX)
        }
    }

    struct StubTransport {
        get_status: AtomicU16,
        post_status: AtomicU16,
        gets: AtomicUsize,
        posts: AtomicUsize,
    }

    impl StubTransport {
        fn new(status: u16) -> Self {
            Self {
                get_status: AtomicU16::new(status),
                post_status: AtomicU16::new(status),
                gets: AtomicUsize::new(0),
                posts: AtomicUsize::new(0),
            }
        }

        fn set_status(&self, get_status: u16, post_status: u16) {
            self.get_status.store(get_status, Ordering::SeqCst);
            self.post_status.store(post_status, Ordering::SeqCst);
        }
    }

    impl PushTransport for StubTransport {
        fn send(&self, req: PushRequest<'_>) -> std::result::Result<PushReply, PushFail> {
            let status = match req.method {
                PushMethod::Post => {
                    self.posts.fetch_add(1, Ordering::SeqCst);
                    self.post_status.load(Ordering::SeqCst)
                }
                PushMethod::Get => {
                    self.gets.fetch_add(1, Ordering::SeqCst);
                    self.get_status.load(Ordering::SeqCst)
                }
            };
            Ok(PushReply {
                status,
                body: Vec::new(),
                retry_after: None,
            })
        }
    }

    fn t0() -> Utc {
        // 1_000_000_000_000_000 + 1000 micros => rem_euclid(2001) - 1000 == 0 (zero jitter).
        Utc::from_micros(1_700_000_000_000_000 + 511).unwrap()
    }

    #[test]
    fn backoff_transitions_for_rejected_retry_and_none_with_fake_clock() {
        let clock = FakeClock::new(t0());
        let mut backoff = BackoffState::default();
        assert!(backoff.is_due(clock.now()));

        // Halt::None with no idle wait (push): failures stay 0, immediately due.
        backoff.record(clock.now(), true, Halt::None, None);
        assert_eq!(backoff.failures, 0);
        assert!(backoff.is_due(clock.now()));

        // Halt::None with idle wait (copy): failures stay 0, waits copy_poll.
        let copy_poll = Duration::from_secs(30);
        backoff.record(clock.now(), true, Halt::None, Some(copy_poll));
        assert_eq!(backoff.failures, 0);
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_secs(29));
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_secs(1));
        assert!(backoff.is_due(clock.now()));

        // Halt::Retry(None): exponential 1s, 2s, ... within +-20% jitter bounds.
        backoff.record(clock.now(), true, Halt::Retry(None), None);
        assert_eq!(backoff.failures, 1);
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_millis(799));
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_millis(401));
        assert!(backoff.is_due(clock.now()));

        // Halt::Retry(Some(after)) respects Retry-After capped at 300s.
        backoff.record(clock.now(), true, Halt::Retry(Some(999)), None);
        assert_eq!(backoff.failures, 2);
        clock.advance(Duration::from_secs(299));
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_secs(1));
        assert!(backoff.is_due(clock.now()));

        // Halt::Rejected waits 15 minutes (900s).
        backoff.record(clock.now(), true, Halt::Rejected, None);
        assert_eq!(backoff.failures, 3);
        clock.advance(Duration::from_secs(899));
        assert!(!backoff.is_due(clock.now()));
        clock.advance(Duration::from_secs(1));
        assert!(backoff.is_due(clock.now()));

        // Clean success resets failures and clears delay when idle_wait is None.
        backoff.record(clock.now(), false, Halt::None, None);
        assert_eq!(backoff.failures, 0);
        assert!(backoff.is_due(clock.now()));

        // Clean success with idle_wait schedules next poll without counting a failure.
        backoff.record(clock.now(), false, Halt::None, Some(copy_poll));
        assert_eq!(backoff.failures, 0);
        assert!(!backoff.is_due(clock.now()));
        clock.advance(copy_poll);
        assert!(backoff.is_due(clock.now()));

        // Wall clock jumping backwards never stalls backoff or elapsed intervals.
        backoff.record(clock.now(), true, Halt::Rejected, None);
        assert!(!backoff.is_due(clock.now()));
        let earlier = Utc::from_micros(clock.now().micros() - 1_000_000).unwrap();
        assert!(backoff.is_due(earlier));
        assert!(elapsed_reached(
            clock.now(),
            earlier,
            Duration::from_secs(10)
        ));
    }

    #[test]
    fn delivery_mode_resolve_collapses_flags_at_one_point() {
        let target = PushTarget {
            url: "https://sync.example.test".into(),
            server_device_id: "11111111-1111-4111-8111-111111111111".into(),
        };
        assert_eq!(
            DeliveryMode::resolve(Some(target.clone()), Some("/sync".into()), true),
            Some(DeliveryMode::Https(target))
        );
        assert_eq!(
            DeliveryMode::resolve(None, Some("/sync".into()), true),
            Some(DeliveryMode::Folder("/sync".into()))
        );
        assert_eq!(
            DeliveryMode::resolve(None, None, true),
            Some(DeliveryMode::Serve)
        );
        assert_eq!(DeliveryMode::resolve(None, None, false), None);
    }

    fn open_owner_db(id: &str, at: Utc) -> (TempDir, Arc<Database>) {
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
        let key = vault.verified_recovery_key(&recovery).unwrap();
        let id_owned = id.to_owned();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(id_owned.clone()),
        )
        .unwrap();
        db.transaction(|c| control::create_group_in(c, &key, control::Role::Desktop, at))
            .unwrap();
        (dir, Arc::new(db))
    }

    #[test]
    fn worker_scheduler_drives_push_backoff_and_folder_scan_via_fake_clock() {
        let clock = Arc::new(FakeClock::new(t0()));
        let (_dir, db) = open_owner_db("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", clock.now());
        let target = PushTarget {
            url: "https://sync.example.test".into(),
            server_device_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
        };
        db.transaction(|c| sync_state::set_push_target(c, &target))
            .unwrap();

        let transport = Arc::new(StubTransport::new(503));
        let mut worker = SyncWorker::new(
            Arc::clone(&db),
            clock.clone(),
            WorkerConfig {
                export_wait: Duration::ZERO,
                ..WorkerConfig::default()
            },
        );
        worker.config.push = Some(PushHandle(transport.clone()));

        // First tick hits the transport, receives 503 -> Halt::Retry.
        let r1 = worker.tick();
        assert_eq!(r1.error, Some("PUSH_5XX"));
        assert_eq!(transport.gets.load(Ordering::SeqCst), 1);
        assert_eq!(transport.posts.load(Ordering::SeqCst), 1);

        // Immediate second tick is gated by FakeClock backoff without hitting transport.
        let r2 = worker.tick();
        assert_eq!(r2.error, None);
        assert_eq!(transport.gets.load(Ordering::SeqCst), 1);
        assert_eq!(transport.posts.load(Ordering::SeqCst), 1);

        // Advance past max 1.2s jittered delay -> next tick tries again; 403 -> Halt::Rejected.
        transport.set_status(403, 403);
        clock.advance(Duration::from_secs(2));
        let r3 = worker.tick();
        assert_eq!(r3.error, Some("PUSH_403"));
        assert_eq!(transport.gets.load(Ordering::SeqCst), 2);
        assert_eq!(transport.posts.load(Ordering::SeqCst), 2);

        // Still gated at +899s; released at +900s.
        clock.advance(Duration::from_secs(899));
        let _ = worker.tick();
        assert_eq!(transport.gets.load(Ordering::SeqCst), 2);

        clock.advance(Duration::from_secs(1));
        transport.set_status(404, 200);
        let r4 = worker.tick();
        // 404 on pull is tolerated and 200 on control push succeeds -> Halt::None resets backoff.
        assert_eq!(r4.error, None);
        assert_eq!(transport.gets.load(Ordering::SeqCst), 3);
        assert_eq!(transport.posts.load(Ordering::SeqCst), 3);
        assert_eq!(worker.https.push.failures, 0);
        assert!(worker.https.push.is_due(clock.now()));

        // Switching to folder mode verifies scan_every cadence with FakeClock (no sleep).
        let folder_dir = tempfile::tempdir().unwrap();
        db.transaction(|c| {
            sync_state::clear_push_target(c)?;
            sync_state::set_folder(c, folder_dir.path().to_str().unwrap())
        })
        .unwrap();
        worker.config.scan_every = Duration::from_secs(10);

        let f1 = worker.tick();
        assert!(f1.scanned, "{f1:?}");
        clock.advance(Duration::from_secs(9));
        let f2 = worker.tick();
        assert!(!f2.scanned, "{f2:?}");
        clock.advance(Duration::from_secs(1));
        let f3 = worker.tick();
        assert!(f3.scanned, "{f3:?}");
    }

    #[test]
    fn push_backoff_does_not_starve_copy_schedule() {
        let clock = Arc::new(FakeClock::new(t0()));
        let (_dir, db) = open_owner_db("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", clock.now());
        let target = PushTarget {
            url: "https://sync.example.test".into(),
            server_device_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
        };
        db.transaction(|c| {
            sync_state::set_push_target(c, &target)?;
            kapi_store::vds_read_mode::set(c, kapi_store::vds_read_mode::ReadMode::Full)
        })
        .unwrap();

        let transport = Arc::new(StubTransport::new(503));
        let mut worker = SyncWorker::new(
            Arc::clone(&db),
            clock.clone(),
            WorkerConfig {
                export_wait: Duration::ZERO,
                ..WorkerConfig::default()
            },
        );
        worker.config.push = Some(PushHandle(transport.clone()));

        // Put push into long rejected backoff (900s) while copy remains due.
        worker
            .https
            .push
            .record(clock.now(), true, Halt::Rejected, None);
        assert!(!worker.https.push.is_due(clock.now()));
        assert!(worker.https.copy.is_due(clock.now()));

        // Copy still runs on its own schedule even though push is in backoff.
        let r1 = worker.tick();
        assert_eq!(r1.error, None);
        assert_eq!(r1.copy_error, Some("PUSH_5XX"));
        assert_eq!(transport.posts.load(Ordering::SeqCst), 0);
        assert_eq!(transport.gets.load(Ordering::SeqCst), 1);

        // Immediate retry is gated by copy's own backoff.
        let r2 = worker.tick();
        assert_eq!(r2.error, None);
        assert_eq!(r2.copy_error, None);
        assert_eq!(transport.posts.load(Ordering::SeqCst), 0);
        assert_eq!(transport.gets.load(Ordering::SeqCst), 1);

        // Advance past copy's ~1s retry delay while push is still in 900s backoff.
        clock.advance(Duration::from_secs(2));
        assert!(!worker.https.push.is_due(clock.now()));
        assert!(worker.https.copy.is_due(clock.now()));

        let r3 = worker.tick();
        assert_eq!(r3.error, None);
        assert_eq!(r3.copy_error, Some("PUSH_5XX"));
        assert_eq!(transport.posts.load(Ordering::SeqCst), 0);
        assert_eq!(transport.gets.load(Ordering::SeqCst), 2);
    }
}
