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
use crate::error::{PollError, RunnerError, RunnerResult};
use crate::http::Transport;
use crate::scheduler::{classify_poll_error, RoundOutcome, SchedulerState, SourceHealthSnapshot};
use crate::settings::Settings;
use crate::source::{
    ConfigureEffects, Handover, Publisher, Sleeper, Source, SourceContext, SourceStatus, State,
    WatcherStatus,
};
use kapi_model::Utc;
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::{ownership, Database};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio::task::JoinHandle;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

struct Running {
    handle: JoinHandle<()>,
    cancel: watch::Sender<bool>,
    wake: Arc<tokio::sync::Notify>,
    context: Arc<SourceContext>,
}

#[derive(Default)]
struct State_ {
    running: HashMap<String, Running>,
    statuses: HashMap<String, SourceStatus>,
    schedulers: HashMap<String, SchedulerState>,
}

pub struct SourceRunner {
    db: Arc<Database>,
    ingest: Arc<Ingest>,
    clock: Clock,
    transport: Arc<dyn Transport>,
    sleep: Sleeper,
    sources: BTreeMap<String, Arc<dyn Source>>,
    state: Arc<Mutex<State_>>,
    started: AtomicBool,
    gate: tokio::sync::Mutex<()>,
}

/// Sources that deliver listens; at most one may be enabled at a time. (`scrobble` is the
/// push intake of the ListenBrainz-compatible API, S.3.)
pub const MUSIC_SOURCES: [&str; 5] = ["lastfm", "listenbrainz", "scrobble", "maloja", "koito"];

/// Every collector (R5a: AW/LF/LB/SP; R5b: Trakt, Steam, Hardcover).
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
        Arc::new(crate::steam::Steam::new()),
        Arc::new(crate::heroic::Heroic::new()),
        Arc::new(crate::lutris::Lutris::new()),
        Arc::new(crate::retroachievements::RetroAchievements::new()),
        Arc::new(crate::hardcover::Hardcover::new()),
    ]
}

fn to_store(error: RunnerError) -> kapi_store::Error {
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

    fn read_settings(&self, c: &kapi_store::Conn<'_>, name: &str) -> RunnerResult<Settings> {
        let source = self.source(name)?;
        let stored = c.setting_json(&format!("source:{name}"))?;
        let map = match stored {
            None => Map::new(),
            Some(Value::Object(map)) => map,
            Some(_) => return Err(RunnerError::value("Geçersiz kaynak ayarı")),
        };
        source.validate(map)
    }

    /// The validated stored settings of `name` (secrets are not part of them).
    pub fn settings(&self, name: &str) -> RunnerResult<Settings> {
        self.source(name)?;
        Ok(self
            .db
            .read(|c| self.read_settings(c, name).map_err(to_store))?)
    }

    pub fn get_settings(&self, name: &str) -> RunnerResult<Value> {
        let source = self.source(name)?;
        source.public_settings(&self.db, &self.settings(name)?)
    }

    pub fn set_settings(&self, name: &str, settings: &Value) -> RunnerResult<Value> {
        self.set_settings_replacing(name, settings, false)
            .map(|(public, _)| public)
    }

    /// [`Self::set_settings`]; with `replace` (music sources only, the request flag
    /// `replace_music_source`, never stored) another enabled music source is switched off in the
    /// same transaction instead of refusing. Returns the public settings and the names of the
    /// sources that were closed: the caller must [`Self::reload`] each of them (the same step
    /// that follows a normal disable) so their running task ends.
    pub fn set_settings_replacing(
        &self,
        name: &str,
        settings: &Value,
        replace: bool,
    ) -> RunnerResult<(Value, Vec<String>)> {
        let source = self.source(name)?.clone();
        if !ownership::is_local(&self.db, name)? {
            return Err(RunnerError::Conflict(
                "Kaynak başka cihazda toplanıyor".into(),
            ));
        }
        if replace && !MUSIC_SOURCES.contains(&name) {
            return Err(RunnerError::value(
                "Kaynak değiştirme yalnız müzik kaynaklarında kullanılabilir",
            ));
        }
        let Value::Object(values) = settings else {
            return Err(RunnerError::value("Geçersiz kaynak ayarı"));
        };
        let now = (self.clock)();
        // The whole change (validation, generation bump, persistence, cancelling the
        // running round) is one critical section against `Database::exclusive` users:
        // an in-flight round either finished its guarded write before it, or sees the
        // new generation / inactive context afterwards (the reference holds `vault._mutex`).
        self.db
            .exclusive(|| self.set_settings_exclusive(name, &source, values, now, replace))
    }

    /// Validate, configure and persist `values` of `name` (the body of the settings
    /// transaction). Enabling a music source while another one is enabled is refused, or, with
    /// `replace`, reported in the returned list (those sources still have to be disabled).
    fn apply_settings(
        &self,
        c: &kapi_store::Conn<'_>,
        name: &str,
        source: &Arc<dyn Source>,
        values: &Map<String, Value>,
        now: Utc,
        replace: bool,
    ) -> RunnerResult<(Settings, ConfigureEffects, Vec<String>)> {
        let old = self.read_settings(c, name)?;
        let mut values = values.clone();
        source.prepare_settings(c, &mut values)?;
        let mut merged = old.values.clone();
        merged.extend(values);
        let mut new = source.validate(merged)?;
        let mut enabled_others = Vec::new();
        if new.enabled() && MUSIC_SOURCES.contains(&name) {
            for other in MUSIC_SOURCES.iter().filter(|other| **other != name) {
                if self.sources.contains_key(*other) && self.read_settings(c, other)?.enabled() {
                    if !replace {
                        return Err(RunnerError::value(
                            "Aynı anda yalnız bir müzik kaynağı etkin olabilir",
                        ));
                    }
                    enabled_others.push((*other).to_owned());
                }
            }
        }
        let effects = source.configure(c, &old, &mut new, now)?;
        c.put_setting_json(
            &format!("source:{name}"),
            &Value::Object(new.values.clone()),
        )?;
        ownership::restore_checkpoint_in(c, name, new.enabled())?;
        Ok((new, effects, enabled_others))
    }

    fn set_settings_exclusive(
        &self,
        name: &str,
        source: &Arc<dyn Source>,
        values: &Map<String, Value>,
        now: Utc,
        replace: bool,
    ) -> RunnerResult<(Value, Vec<String>)> {
        let (closed, new, effects) = self.db.transaction(|c| {
            let run = || -> RunnerResult<_> {
                let (new, effects, enabled_others) =
                    self.apply_settings(c, name, source, values, now, replace)?;
                // The old source goes through the very same path as a plain disable.
                let mut closed = Vec::new();
                for other in enabled_others {
                    if !ownership::is_local_in(c, &other)? {
                        return Err(RunnerError::Conflict(
                            "Kaynak başka cihazda toplanıyor".into(),
                        ));
                    }
                    let other_source = self.source(&other)?.clone();
                    let disable = Map::from_iter([("enabled".to_owned(), Value::Bool(false))]);
                    let (settings, effects, _) =
                        self.apply_settings(c, &other, &other_source, &disable, now, false)?;
                    closed.push((other, other_source, settings, effects));
                }
                Ok((closed, new, effects))
            };
            run().map_err(to_store)
        })?;
        for (other, other_source, settings, effects) in &closed {
            self.after_settings_commit(other, other_source, settings, *effects)?;
        }
        self.after_settings_commit(name, source, &new, effects)?;
        Ok((
            source.public_settings(&self.db, &new)?,
            closed.into_iter().map(|(other, ..)| other).collect(),
        ))
    }

    /// After the settings transaction committed: effects that must not re-enter the store.
    fn after_settings_commit(
        &self,
        name: &str,
        source: &Arc<dyn Source>,
        new: &Settings,
        effects: ConfigureEffects,
    ) -> RunnerResult<()> {
        if effects.clear_productivity {
            self.ingest.clear_productivity_current()?;
        }
        // Synchronous cancellation prevents an old in-flight request being applied after
        // disabling; `reload` awaits the cleanup before starting a replacement.
        let now = (self.clock)();
        {
            let mut state = lock(&self.state);
            let scheduler = state
                .schedulers
                .entry(name.to_owned())
                .or_insert_with(|| SchedulerState::new(name, new.poll_seconds(), now));
            scheduler.set_base_poll_seconds(new.poll_seconds());
            scheduler.set_enabled(new.enabled());
            scheduler.on_settings_changed(now);
            if let Some(running) = state.running.get(name) {
                running.context.active.store(false, Ordering::SeqCst);
                let _ = running.cancel.send(true);
                running.wake.notify_waiters();
            }
            state.statuses.remove(name);
        }
        if !new.enabled() {
            source.clear_now(&self.ingest);
        }
        Ok(())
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
        let handle = tokio::spawn(run_source(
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

/// One round: foreign → `off/collected_elsewhere`; paused → `paused`;
/// else `poll`.
pub async fn run_round(source: &dyn Source, ctx: &SourceContext) -> Result<(), PollError> {
    let name = source.name();
    if !ownership::is_local(&ctx.db, name)? {
        ctx.publish(
            SourceStatus::new(name, ctx.settings.enabled(), State::Off)
                .reason("collected_elsewhere"),
        );
        Ok(())
    } else if !ctx.ingest.is_paused()? {
        source.poll(ctx).await
    } else {
        source.paused(ctx).await;
        Ok(())
    }
}

/// Publish a failed round and let the source clean up.
pub async fn handle_outcome(
    source: &dyn Source,
    ctx: &SourceContext,
    outcome: Result<(), PollError>,
) {
    let name = source.name();
    match outcome {
        Ok(()) => {}
        Err(PollError::Suspended) => source.paused(ctx).await,
        Err(PollError::Source(error)) => {
            ctx.publish(
                SourceStatus::new(name, true, State::parse(error.state())).reason(&error.reason),
            );
            source.failed(ctx).await;
        }
        Err(PollError::Other(_)) => {
            ctx.publish(
                SourceStatus::new(name, true, State::Error).reason(source.failure_reason()),
            );
            source.failed(ctx).await;
        }
    }
}

async fn cancelled(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

fn source_event_count(db: &Database, source: &str) -> Option<u64> {
    db.read(|c| {
        c.one(
            "SELECT COUNT(*) FROM events WHERE source = ?1",
            rusqlite::params![source],
            |r| r.get::<_, i64>(0),
        )
    })
    .ok()
    .flatten()
    .map(|count| count.max(0) as u64)
}

fn source_has_active_now(db: &Database, source: &str) -> bool {
    db.read(|c| {
        c.one(
            "SELECT 1 FROM now_state WHERE source = ?1 LIMIT 1",
            rusqlite::params![source],
            |_| Ok(()),
        )
    })
    .ok()
    .flatten()
    .is_some()
}

async fn wait_for_next(
    cancel: &mut watch::Receiver<bool>,
    wake: &tokio::sync::Notify,
    ctx: &SourceContext,
    delay: Option<u64>,
) -> bool {
    match delay {
        Some(seconds) => {
            tokio::select! {
                () = cancelled(cancel) => false,
                () = wake.notified() => true,
                () = ctx.sleep(seconds) => true,
            }
        }
        None => {
            tokio::select! {
                () = cancelled(cancel) => false,
                () = wake.notified() => true,
            }
        }
    }
}

async fn run_source(
    source: Arc<dyn Source>,
    ctx: Arc<SourceContext>,
    mut cancel: watch::Receiver<bool>,
    state: Arc<Mutex<State_>>,
    wake: Arc<tokio::sync::Notify>,
) {
    let name = source.name();
    while ctx.is_active() && !*cancel.borrow() {
        let now = ctx.now();
        let (can_poll, pre_delay) = {
            let mut guard = lock(&state);
            let scheduler = guard
                .schedulers
                .entry(name.to_owned())
                .or_insert_with(|| SchedulerState::new(name, ctx.settings.poll_seconds(), now));
            (scheduler.can_poll(now), scheduler.next_delay(now))
        };
        if !can_poll {
            if !wait_for_next(&mut cancel, &wake, &ctx, pre_delay).await {
                break;
            }
            continue;
        }
        let is_local = ownership::is_local(&ctx.db, name).unwrap_or(false);
        let is_paused = ctx.ingest.is_paused().unwrap_or(false);
        let before_events = if is_local && !is_paused {
            source_event_count(&ctx.db, name)
        } else {
            None
        };
        let round = async {
            tokio::time::timeout(source.round_timeout(), run_round(source.as_ref(), &ctx))
                .await
                .unwrap_or_else(|_| Err(PollError::Other("timeout".into())))
        };
        let next_delay = tokio::select! {
            () = cancelled(&mut cancel) => break,
            outcome = round => {
                let scheduler_outcome = if !is_local {
                    None
                } else if is_paused {
                    Some(RoundOutcome::Paused)
                } else {
                    match &outcome {
                        Ok(()) => {
                            let after_events = source_event_count(&ctx.db, name);
                            let new_events = match (before_events, after_events) {
                                (Some(before), Some(after)) => after.saturating_sub(before),
                                _ => 0,
                            };
                            let active = source_has_active_now(&ctx.db, name);
                            Some(RoundOutcome::Success { new_events, active })
                        }
                        Err(err) => Some(classify_poll_error(source.failure_reason(), err)),
                    }
                };
                handle_outcome(source.as_ref(), &ctx, outcome).await;
                let finish = ctx.now();
                let mut guard = lock(&state);
                let scheduler = guard
                    .schedulers
                    .entry(name.to_owned())
                    .or_insert_with(|| {
                        SchedulerState::new(name, ctx.settings.poll_seconds(), finish)
                    });
                match scheduler_outcome {
                    Some(item) => scheduler.record_outcome(item, finish),
                    None => Some(ctx.settings.poll_seconds()),
                }
            }
        };
        if !wait_for_next(&mut cancel, &wake, &ctx, next_delay).await {
            break;
        }
    }
    source.close(&ctx).await;
}

/// UTC "now" helper for callers that do not carry a clock.
pub fn utc_now() -> Utc {
    Utc::now()
}
