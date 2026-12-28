//! `SourceRunner`: scheduler, cancellation, status broadcast and the ownership gate.
//!
//! API for the server (R4/R7): build one runner over the shared `Database`, `Ingest`,
//! clock and a [`Transport`] ([`crate::ReqwestTransport`] in production), then
//!
//! * [`SourceRunner::start`] / [`SourceRunner::stop`] / [`SourceRunner::reload`] manage the
//!   per-source tasks (only sources that are enabled **and owned by this device** start);
//! * [`SourceRunner::get_settings`] / [`SourceRunner::set_settings`] read/write settings
//!   (secrets are persisted through the vault, never echoed back);
//! * [`SourceRunner::status`] is the panel's per-source status document;
//! * [`SourceRunner::test_connection`], [`SourceRunner::purge`], [`SourceRunner::release`]
//!   and [`SourceRunner::claim`] mirror the reference methods of the same names.
//!
//! **Ownership gate.** A source whose owner is not this device performs *zero* requests:
//! its task is never started, `set_settings`/`test_connection` refuse with
//! `OwnershipConflict`, and a round that finds the source foreign only publishes
//! `off / collected_elsewhere`. ActivityWatch is always local (a per-device collector).
mod loop_task;
mod settings;

pub use loop_task::{handle_outcome, run_round};

use crate::error::{RunnerError, RunnerResult};
use crate::http::Transport;
use crate::scheduler::{SchedulerState, SourceHealthSnapshot};
use crate::source::{
    Handover, Publisher, Sleeper, Source, SourceContext, SourceStatus, State, WatcherStatus,
};
use kapi_model::Utc;
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::{ownership, Database};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct Running {
    pub(super) handle: JoinHandle<()>,
    pub(super) cancel: watch::Sender<bool>,
    pub(super) wake: Arc<tokio::sync::Notify>,
    pub(super) context: Arc<SourceContext>,
}

#[derive(Default)]
pub(super) struct State_ {
    pub(super) running: HashMap<String, Running>,
    pub(super) statuses: HashMap<String, SourceStatus>,
    pub(super) schedulers: HashMap<String, SchedulerState>,
}

pub struct SourceRunner {
    pub(super) db: Arc<Database>,
    pub(super) ingest: Arc<Ingest>,
    pub(super) clock: Clock,
    transport: Arc<dyn Transport>,
    sleep: Sleeper,
    pub(super) sources: BTreeMap<String, Arc<dyn Source>>,
    pub(super) state: Arc<Mutex<State_>>,
    started: AtomicBool,
    gate: tokio::sync::Mutex<()>,
}

/// Sources that deliver listens; at most one may be enabled at a time. (`scrobble` is the
/// push intake of the ListenBrainz-compatible API, S.3.)
pub const MUSIC_SOURCES: [&str; 5] = ["lastfm", "listenbrainz", "scrobble", "maloja", "koito"];

/// Every collector (R5a: AW/LF/LB/SP; R5b: Trakt, Steam, Hardcover; self-hosted Jellyfin).
pub fn default_sources() -> Vec<Arc<dyn Source>> {
    vec![
        Arc::new(crate::activitywatch::ActivityWatch::new()),
        Arc::new(crate::lastfm::LastFm::new()),
        Arc::new(crate::listenbrainz::ListenBrainz::new()),
        Arc::new(crate::scrobble::Scrobble::new()),
        Arc::new(crate::game_scrobble::GameScrobble::new()),
        Arc::new(crate::selfhosted::SelfHosted::maloja()),
        Arc::new(crate::selfhosted::SelfHosted::koito()),
        Arc::new(crate::superproductivity::SuperProductivity::new()),
        Arc::new(crate::trakt::Trakt::new()),
        Arc::new(crate::jellyfin::Jellyfin::new()),
        Arc::new(crate::steam::Steam::new()),
        Arc::new(crate::heroic::Heroic::new()),
        Arc::new(crate::lutris::Lutris::new()),
        Arc::new(crate::retroachievements::RetroAchievements::new()),
        Arc::new(crate::hardcover::Hardcover::new()),
    ]
}

pub(super) fn to_store(error: RunnerError) -> kapi_store::Error {
    match error {
        RunnerError::Value(m) => kapi_store::Error::Value(m),
        RunnerError::Conflict(m) => kapi_store::Error::Conflict(m),
        RunnerError::Store(e) => e,
        RunnerError::Timeout => kapi_store::Error::Value("Zaman aşımı".into()),
        RunnerError::Reason(m) => kapi_store::Error::Value(m),
        RunnerError::Suspended => kapi_store::Error::Value("Toplama duraklatıldı".into()),
    }
}

impl SourceRunner {
    pub fn new(
        db: Arc<Database>,
        ingest: Arc<Ingest>,
        clock: Clock,
        transport: Arc<dyn Transport>,
        sleep: Sleeper,
        sources: Vec<Arc<dyn Source>>,
    ) -> Self {
        let now = (clock)();
        let sources: BTreeMap<String, Arc<dyn Source>> = sources
            .into_iter()
            .map(|s| (s.name().to_owned(), s))
            .collect();
        let schedulers = sources
            .keys()
            .map(|name| (name.clone(), SchedulerState::new(name, 5, now)))
            .collect();
        Self {
            db,
            ingest,
            clock,
            transport,
            sleep,
            sources,
            state: Arc::new(Mutex::new(State_ {
                running: HashMap::new(),
                statuses: HashMap::new(),
                schedulers,
            })),
            started: AtomicBool::new(false),
            gate: tokio::sync::Mutex::new(()),
        }
    }

    pub fn source(&self, name: &str) -> RunnerResult<&Arc<dyn Source>> {
        self.sources
            .get(name)
            .ok_or_else(|| RunnerError::value("Bilinmeyen kaynak"))
    }

    pub fn available(&self) -> Vec<String> {
        self.sources.keys().cloned().collect()
    }

    /// [`Self::status`] as the wire JSON `{name: SourceStatus}` the HTTP layer serves.
    pub fn status_value(&self) -> RunnerResult<Value> {
        Ok(Value::Object(
            self.status()?
                .into_iter()
                .map(|(name, status)| (name, status.to_value()))
                .collect(),
        ))
    }

    /// The panel's per-source status document.
    pub fn status(&self) -> RunnerResult<BTreeMap<String, SourceStatus>> {
        let mut result = BTreeMap::new();
        for name in self.available() {
            let enabled = self.settings(&name)?.enabled();
            let current = lock(&self.state).statuses.get(&name).cloned();
            let status = if !ownership::is_local(&self.db, &name)? {
                SourceStatus::new(&name, enabled, State::Off).reason("collected_elsewhere")
            } else {
                match current {
                    Some(current) if enabled => current,
                    _ => SourceStatus::new(&name, enabled, State::Off).watchers(
                        self.source(&name)?
                            .watcher_names()
                            .iter()
                            .map(|k| ((*k).to_owned(), WatcherStatus::default()))
                            .collect(),
                    ),
                }
            };
            result.insert(name, status);
        }
        for (name, status) in &mut result {
            status.handover = self.handover(name)?;
        }
        Ok(result)
    }

    /// Music sources: the other music source whose newest listen is the most recent. One index
    /// seek per other source (`events_source_type_time`), never a scan of the events.
    fn handover(&self, name: &str) -> RunnerResult<Option<Handover>> {
        if !MUSIC_SOURCES.contains(&name) {
            return Ok(None);
        }
        let others = MUSIC_SOURCES.into_iter().filter(|other| *other != name);
        let latest = self
            .db
            .read(|c| kapi_store::queries::latest_listen_among(c, others))?;
        Ok(latest.map(|(source, last_event_at)| Handover {
            source: source.to_owned(),
            last_event_at,
        }))
    }

    fn publisher(&self, name: &str) -> Publisher {
        let (db, state, name) = (self.db.clone(), self.state.clone(), name.to_owned());
        let watchers = self
            .sources
            .get(&name)
            .map(|s| s.watcher_names())
            .unwrap_or(&[]);
        Arc::new(move |mut status: SourceStatus| {
            if status.last_sync.is_some() {
                let _ = db.delete_setting(&format!("source:{name}:resume"));
            }
            let mut state = lock(&state);
            let previous = state.statuses.get(&name);
            if status.last_sync.is_none() {
                status.last_sync = previous.and_then(|p| p.last_sync);
            }
            if status.watchers.is_empty() {
                status.watchers = watchers
                    .iter()
                    .map(|key| {
                        (
                            (*key).to_owned(),
                            WatcherStatus {
                                ok: false,
                                last_seen: previous
                                    .and_then(|p| p.watchers.get(*key))
                                    .and_then(|w| w.last_seen),
                            },
                        )
                    })
                    .collect();
            }
            state.statuses.insert(name.clone(), status);
        })
    }

    /// Operational health snapshot for every registered source (secret-free).
    pub fn health_snapshots(&self) -> Vec<SourceHealthSnapshot> {
        let now = (self.clock)();
        let names = self.available();
        let enabled_map: HashMap<String, (bool, u64)> = names
            .iter()
            .filter_map(|name| {
                self.settings(name)
                    .ok()
                    .map(|s| (name.clone(), (s.enabled(), s.poll_seconds())))
            })
            .collect();
        let mut state = lock(&self.state);
        names
            .into_iter()
            .map(|name| {
                let scheduler = state
                    .schedulers
                    .entry(name.clone())
                    .or_insert_with(|| SchedulerState::new(&name, 5, now));
                if let Some(&(enabled, poll_seconds)) = enabled_map.get(&name) {
                    scheduler.set_base_poll_seconds(poll_seconds);
                    scheduler.set_enabled(enabled);
                }
                scheduler.snapshot(now)
            })
            .collect()
    }

    /// Manually trigger an immediate poll for `name`, clearing `auth_halted` and idle backoff.
    pub fn trigger(&self, name: &str) -> RunnerResult<()> {
        self.source(name)?;
        let now = (self.clock)();
        let mut state = lock(&self.state);
        let scheduler = state
            .schedulers
            .entry(name.to_owned())
            .or_insert_with(|| SchedulerState::new(name, 5, now));
        scheduler.trigger(now);
        if let Some(running) = state.running.get(name) {
            running.wake.notify_waiters();
        }
        Ok(())
    }

    async fn stop_source(&self, name: &str) -> RunnerResult<()> {
        let source = self.source(name)?.clone();
        let running = {
            let mut state = lock(&self.state);
            if let Some(scheduler) = state.schedulers.get_mut(name) {
                scheduler.set_enabled(false);
            }
            state.running.remove(name)
        };
        // Deactivate + invalidate under the gate so no guarded write can slip in after.
        self.db.exclusive(|| {
            if let Some(running) = &running {
                running.context.active.store(false, Ordering::SeqCst);
                let _ = running.cancel.send(true);
                running.wake.notify_waiters();
            }
            source.stop();
        });
        if let Some(running) = running {
            let _ = running.handle.await;
            source.close(&running.context).await;
        }
        source.clear_now(&self.ingest);
        lock(&self.state).statuses.remove(name);
        Ok(())
    }

    fn start_source(&self, name: &str) -> RunnerResult<()> {
        let source = self.source(name)?.clone();
        let settings = self.settings(name)?;
        if !settings.enabled() || !ownership::is_local(&self.db, name)? {
            return Ok(());
        }
        let now = (self.clock)();
        let wake = Arc::new(tokio::sync::Notify::new());
        {
            let mut state = lock(&self.state);
            let scheduler = state
                .schedulers
                .entry(name.to_owned())
                .or_insert_with(|| SchedulerState::new(name, settings.poll_seconds(), now));
            scheduler.set_base_poll_seconds(settings.poll_seconds());
            scheduler.set_enabled(true);
        }
        let context = Arc::new(SourceContext {
            db: self.db.clone(),
            ingest: self.ingest.clone(),
            settings,
            clock: self.clock.clone(),
            transport: self.transport.clone(),
            publish: self.publisher(name),
            active: Arc::new(AtomicBool::new(true)),
            sleep: self.sleep.clone(),
        });
        let (cancel, receiver) = watch::channel(false);
        let handle = tokio::spawn(loop_task::run_source(
            source,
            context.clone(),
            receiver,
            self.state.clone(),
            wake.clone(),
        ));
        lock(&self.state).running.insert(
            name.to_owned(),
            Running {
                handle,
                cancel,
                wake,
                context,
            },
        );
        Ok(())
    }

    pub async fn start(&self) -> RunnerResult<()> {
        let _guard = self.gate.lock().await;
        if self.started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        for name in self.available() {
            self.start_source(&name)?;
        }
        Ok(())
    }

    pub async fn stop(&self) -> RunnerResult<()> {
        let _guard = self.gate.lock().await;
        self.started.store(false, Ordering::SeqCst);
        for name in self.available() {
            self.stop_source(&name).await?;
        }
        Ok(())
    }

    pub async fn reload(&self, name: &str) -> RunnerResult<()> {
        self.source(name)?;
        let _guard = self.gate.lock().await;
        self.stop_source(name).await?;
        let now = (self.clock)();
        if let Some(scheduler) = lock(&self.state).schedulers.get_mut(name) {
            scheduler.on_settings_changed(now);
        }
        if self.started.load(Ordering::SeqCst) {
            self.start_source(name)?;
        }
        Ok(())
    }

    pub fn purge(&self, name: &str) -> RunnerResult<usize> {
        let source = self.source(name)?;
        // Mutually exclusive with guarded source writes.
        self.db.exclusive(|| source.purge(&self.db, &self.ingest))
    }

    pub async fn source_auth(&self, name: &str, action: &str) -> RunnerResult<Value> {
        let source = self.source(name)?.clone();
        if !ownership::is_local(&self.db, name)? {
            return Err(RunnerError::Conflict(
                "Kaynak başka cihazda toplanıyor".into(),
            ));
        }
        let context = Arc::new(SourceContext {
            db: self.db.clone(),
            ingest: self.ingest.clone(),
            settings: self.settings(name)?,
            clock: self.clock.clone(),
            transport: self.transport.clone(),
            publish: self.publisher(name),
            active: Arc::new(AtomicBool::new(true)),
            sleep: self.sleep.clone(),
        });
        source.auth(context, action).await
    }

    /// Explicit connection test with candidate settings (may read even while paused).
    pub async fn test_connection(&self, name: &str, candidate: &Value) -> RunnerResult<Value> {
        let source = self.source(name)?.clone();
        if !ownership::is_local(&self.db, name)? {
            return Err(RunnerError::Conflict(
                "Kaynak başka cihazda toplanıyor".into(),
            ));
        }
        let bad = || RunnerError::value("Geçersiz bağlantı ayarı");
        let Value::Object(candidate) = candidate else {
            return Err(bad());
        };
        if candidate
            .keys()
            .any(|k| !source.test_fields().contains(&k.as_str()))
        {
            return Err(bad());
        }
        let settings = source.connection_settings(&self.settings(name)?, candidate)?;
        let context = crate::source::ConnectionContext {
            db: self.db.clone(),
            settings,
            clock: self.clock.clone(),
            transport: self.transport.clone(),
            sleep: self.sleep.clone(),
        };
        match tokio::time::timeout(
            source.round_timeout(),
            source.test_connection(&context, candidate),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(RunnerError::Timeout),
        }
    }

    pub fn ownership(&self, name: &str) -> RunnerResult<Value> {
        self.source(name)?;
        Ok(ownership::describe(&self.db, name)?)
    }

    pub async fn release(&self, name: &str, target: &str) -> RunnerResult<Value> {
        self.source(name)?;
        let _guard = self.gate.lock().await;
        self.stop_source(name).await?;
        match ownership::release(&self.db, name, target) {
            Ok(record) => Ok(record),
            Err(error) => {
                if self.started.load(Ordering::SeqCst) {
                    self.start_source(name)?;
                }
                Err(error.into())
            }
        }
    }

    pub async fn claim(&self, name: &str, record: &Value) -> RunnerResult<Value> {
        self.source(name)?;
        let _guard = self.gate.lock().await;
        self.stop_source(name).await?;
        match ownership::claim(&self.db, name, record) {
            Ok(result) => Ok(result),
            Err(error) => {
                if self.started.load(Ordering::SeqCst) {
                    self.start_source(name)?;
                }
                Err(error.into())
            }
        }
    }
}

/// UTC "now" helper for callers that do not carry a clock.
pub fn utc_now() -> Utc {
    Utc::now()
}
