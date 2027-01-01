//! Vault open/close lifecycle, startup/shutdown and device-key unlock retries.
use super::{AppState, Live};
use crate::http::Fail;
use crate::sessions::lock;
use crate::vault_session::blocking;
use kapi_store::ingest::Ingest;
use kapi_store::{Database, Vault};
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Why an unlock/open attempt failed. Only `Password` may count against the rate limiter:
/// the other two are reported without being a password oracle (the key file is read before
/// any password work, and storage failures happen after the password was accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFail {
    /// The password (or device key) did not open the key file.
    Password,
    /// The key file's `format_version` is not this build's (an older vault).
    KeyfileFormat,
    /// Anything else: rollback, database open, install, runner start.
    Storage,
}

impl OpenFail {
    /// The fixed HTTP answer for a non-password failure; `None` for `Password` (the caller
    /// counts it against the limiter and answers 401).
    pub(crate) fn fail(self) -> Option<Fail> {
        match self {
            Self::Password => None,
            Self::KeyfileFormat => Some(Fail::coded_text(
                409,
                crate::codes::VAULT_KEYFILE_OLD,
                "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
            )),
            Self::Storage => Some(Fail::coded_text(
                503,
                crate::codes::VAULT_OPEN_FAILED,
                "Kasa açılamadı (parola sorunu değil). Kayıtlara bak.",
            )),
        }
    }
}

impl AppState {
    // ---- lifecycle -------------------------------------------------------------------------

    fn install(&self, db: Arc<Database>) -> kapi_store::Result<()> {
        let gen = self.session.next_generation();
        let weak = self.me.clone();
        let callback_db = Arc::clone(&db);
        let ingest = Ingest::with_clock(Arc::clone(&db), self.cfg.clock.clone()).on_change(
            Arc::new(move |kind, ids| {
                if let Some(state) = weak.upgrade() {
                    state.changed(gen, &callback_db, kind, ids);
                }
            }),
        );
        let summaries: Arc<dyn crate::runner::SummaryBackend> = match &self.cfg.summary.backend {
            Some(backend) => Arc::clone(backend),
            None => Arc::new(crate::summary::StoreSummaries::new(
                Arc::clone(&db),
                self.cfg.summary.limits,
                self.cfg
                    .summary
                    .clock
                    .clone()
                    .unwrap_or_else(kapi_store::summary_jobs::monotonic_clock),
            )?),
        };
        let live = Arc::new(Live {
            gen,
            db,
            ingest: Arc::new(ingest),
            summaries,
        });
        self.session.install_live(Arc::clone(&live));
        // A `playing_now` of a push intake is short-lived and never survives a lock
        // or restart (its expiry timer is process-local).
        let _ = live.ingest.clear_now_if_source("listening", "scrobble");
        let _ = live.ingest.clear_now_if_source("game", "game_scrobble");
        for slot in ["listening", "watching", "game", "app"] {
            let _ = live.ingest.clear_now_if_source(slot, "ingest");
        }
        Ok(())
    }

    fn open_storage(
        &self,
        unlock: impl FnOnce(&Vault) -> kapi_store::Result<()>,
    ) -> kapi_store::Result<()> {
        self.with_state(|| {
            if !self.locked() {
                return Ok(());
            }
            let opened = (|| {
                unlock(&self.vault)?;
                let path = self.cfg.data_dir.join("kapi.db");
                let db = match &self.cfg.device.id_source {
                    Some(source) => Database::open_with(Arc::clone(&self.vault), path, &**source)?,
                    None => Database::open(Arc::clone(&self.vault), path)?,
                };
                self.install(Arc::new(db))?;
                Ok(())
            })();
            if opened.is_err() {
                self.lock_storage();
            }
            opened
        })
    }

    /// Clears all in-memory panel/webapp sessions and one-time grant codes.
    pub(crate) fn forget_all_sessions(&self) {
        self.panel.sessions.clear();
        self.webapp.clear();
        self.grants.codes.clear();
    }

    fn lock_storage(&self) {
        self.with_state(|| {
            self.forget_all_sessions();
            // Generators and partial groups have no authorization after the lock.
            if let Some(live) = self.session.take_live() {
                live.summaries.close();
            }
            self.vault.lock();
            self.session.set_closing(false);
        });
    }

    async fn start_runner(self: &Arc<Self>) -> Result<(), ()> {
        let Some(live) = self.session.current_live() else {
            return Err(());
        };
        if let Some(factory) = &self.cfg.runner_factory {
            let runner = factory(
                Arc::clone(&live.db),
                Arc::clone(&live.ingest),
                self.cfg.clock.clone(),
            );
            *lock(&self.runner) = Some(Arc::clone(&runner));
            // §10.4: while this device's baseline runs the collectors stay stopped (the
            // sync worker starts them when it is done). Without sync this is one failed
            // lookup and nothing else.
            let db = Arc::clone(&live.db);
            let paused = blocking(move || {
                db.read(|c| {
                    let gate = kapi_store::sync_state::gate(c)?;
                    Ok(gate.enabled
                        && gate.worker_on
                        && gate.folder.is_some()
                        && kapi_store::sync_state::baseline_pending(c)?)
                })
                .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            self.sync.set_collectors_paused(paused);
            if !paused {
                runner.start().await;
            }
        }
        let this = Arc::clone(self);
        let status = blocking(move || this.status()).await.map_err(|_| ())?;
        *lock(&self.last_status) = status.ok();
        let this = Arc::clone(self);
        let interval = self.cfg.network.status_interval;
        *lock(&self.poll_task) = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let worker = Arc::clone(&this);
                // Runner failures must never kill polling or leak their text.
                let _ = blocking(move || worker.publish_status()).await;
                // `kapi sync enable` may have run since the unlock: the cheap check.
                this.sync.ensure(&this).await;
            }
        }));
        self.sync.ensure(self).await;
        *lock(&self.auto_task) = crate::media_auto::spawn(self);
        *lock(&self.webhook_task) = crate::webhook_worker::spawn(self);
        Ok(())
    }

    /// Whether the sync worker task of this unlock exists.
    pub fn sync_running(&self) -> bool {
        self.sync.is_running()
    }

    /// Run the worker's next tick now instead of after its idle delay: after enable, resume,
    /// folder change, join finish. Starts the worker when none runs (the group may just have
    /// been created); a running one is woken (`Notify` keeps one permit, so a wake that
    /// races the sleep is not lost). Callable from sync handlers; no-op outside a runtime.
    pub fn wake_sync(self: &Arc<Self>) {
        self.sync.wake(self);
    }

    /// Whether the collectors are held back by an unfinished baseline.
    pub fn collectors_paused(&self) -> bool {
        self.sync.collectors_paused()
    }

    /// Only callable via [`LifecycleGuard::unlock`].
    pub(crate) async fn unlock_under_lifecycle(
        self: &Arc<Self>,
        password: &str,
    ) -> Result<(), OpenFail> {
        let password = password.to_owned();
        self.open(move |vault| vault.unlock(&password)).await?;
        self.startup_device_unlock_allowed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Only callable via [`LifecycleGuard::unlock_with_device`].
    /// `device_unlock` is the injected keyring path (R7 wires the real one).
    pub(crate) async fn unlock_with_device_under_lifecycle(
        self: &Arc<Self>,
    ) -> Result<(), OpenFail> {
        let Some(unlock) = self.cfg.device.unlock.clone() else {
            return Err(OpenFail::Storage);
        };
        self.open(move |vault| unlock(vault)).await?;
        self.startup_device_unlock_allowed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    async fn open(
        self: &Arc<Self>,
        unlock: impl FnOnce(&Vault) -> kapi_store::Result<()> + Send + 'static,
    ) -> Result<(), OpenFail> {
        if !self.locked() {
            return Ok(());
        }
        let this = Arc::clone(self);
        let opened = blocking(move || this.open_storage(unlock)).await;
        match opened {
            Ok(Ok(())) => {}
            other => {
                self.lock_under_lifecycle(false).await;
                return Err(match other {
                    Ok(Err(kapi_store::Error::Unlock)) => OpenFail::Password,
                    Ok(Err(kapi_store::Error::KeyfileFormat)) => OpenFail::KeyfileFormat,
                    _ => OpenFail::Storage,
                });
            }
        }
        if self.start_runner().await.is_err() {
            self.lock_under_lifecycle(false).await;
            return Err(OpenFail::Storage);
        }
        Ok(())
    }

    /// Only callable via [`LifecycleGuard::lock`]. Runs to completion even if the caller is
    /// cancelled.
    pub(crate) async fn lock_under_lifecycle(self: &Arc<Self>, user_requested: bool) {
        if user_requested {
            self.startup_device_unlock_allowed
                .store(false, Ordering::SeqCst);
        }
        let this = Arc::clone(self);
        let _ = tokio::spawn(async move { this.close().await }).await;
    }

    async fn close(self: &Arc<Self>) {
        self.with_state(|| {
            // Unavailable before the runner is awaited; the DB stays open until it stops.
            self.session.set_closing(true);
            self.webhook_cancellations.cancel_all();
            self.bus.close("locked", Value::Null);
            self.forget_all_sessions();
        });
        self.ingest_api.abort_all();
        let poll = lock(&self.poll_task).take();
        if let Some(poll) = poll {
            poll.abort();
            let _ = poll.await;
        }
        // Background media enrichment next: a round in flight finds the vault gone (the
        // `closing` flag is set) and writes nothing.
        let auto = lock(&self.auto_task).take();
        if let Some(auto) = auto {
            auto.abort();
            let _ = auto.await;
        }
        let webhook = lock(&self.webhook_task).take();
        if let Some(webhook) = webhook {
            webhook.abort();
            let _ = webhook.await;
        }
        if let Some(backend) = &self.cfg.media.backend {
            backend.clear_igdb_token();
        }
        // The worker first: its tick finishes (bounded), then the vault may lock.
        self.sync.stop().await;
        let runner = lock(&self.runner).take();
        if let Some(runner) = runner {
            runner.stop().await;
        }
        *lock(&self.last_status) = None;
        let this = Arc::clone(self);
        let _ = blocking(move || this.lock_storage()).await;
    }

    // ---- startup / shutdown (the reference lifespan) -------------------------------------------------

    /// Starts the identity file and the one-shot, revocable device unlock with bounded retries.
    pub async fn startup(self: &Arc<Self>, unlock_with_device: bool) {
        self.identity.start();
        if unlock_with_device && !self.try_device_unlock().await {
            let this = Arc::clone(self);
            if self.cfg.device.unlock_retries > 0 {
                *lock(&self.retry_task) = Some(tokio::spawn(async move {
                    for _ in 0..this.cfg.device.unlock_retries {
                        tokio::time::sleep(this.cfg.device.unlock_delay).await;
                        if this.try_device_unlock().await {
                            return;
                        }
                    }
                }));
            }
        }
    }

    /// `true` = done (unlocked, or a newer user decision revoked the authority).
    pub async fn try_device_unlock(self: &Arc<Self>) -> bool {
        let lc = self.lifecycle().await;
        // Recheck after acquiring the lifecycle: an explicit lock/unlock decision wins (F03).
        if !self.startup_device_unlock_allowed.load(Ordering::SeqCst) || !self.locked() {
            return true;
        }
        match lc.unlock_with_device().await {
            Ok(()) => true,
            Err(OpenFail::KeyfileFormat) => {
                // Retrying cannot help: the key file stays in the old format.
                eprintln!("kapi: kasa anahtar dosyası eski biçimde; bu sürüm açamıyor");
                true
            }
            Err(_) => false,
        }
    }

    pub async fn shutdown(self: &Arc<Self>) {
        self.identity.close();
        if let Some(task) = lock(&self.retry_task).take() {
            task.abort();
        }
        let lc = self.lifecycle().await;
        lc.lock(false).await;
    }
}

#[cfg(test)]
mod config_tests {
    use super::super::{AppState, Config, DEFAULT_MAX_CONNECTIONS};
    use kapi_store::Vault;
    use std::time::Duration;

    #[test]
    fn default_config_and_limiter_constants_stay_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::pending(dir.path()).unwrap();
        let cfg = Config::new(dir.path());

        assert_eq!(cfg.network.max_connections, DEFAULT_MAX_CONNECTIONS);
        assert_eq!(cfg.network.max_connections, 256);
        assert_eq!(cfg.network.ping_interval, Duration::from_secs(15));
        assert_eq!(cfg.network.status_interval, Duration::from_secs(5));
        assert_eq!(cfg.network.identity_port, 8765);
        assert_eq!(cfg.device.unlock_retries, 6);
        assert_eq!(cfg.device.unlock_delay, Duration::from_secs(10));
        assert_eq!(cfg.device.enroll_timeout, Duration::from_secs(20));
        assert_eq!(cfg.scrobble.burst, 30.0);
        assert_eq!(cfg.scrobble.rate, 2.0);
        assert_eq!(cfg.scrobble.now_ttl, None);
        assert_eq!(cfg.export.burst, 5.0);
        assert_eq!(cfg.export.rate, 5.0 / 60.0);
        assert_eq!(cfg.sync.pair_limits.anon_rate, 2.0);
        assert_eq!(cfg.sync.pair_limits.anon_burst, 8.0);
        assert_eq!(cfg.sync.pair_limits.global_in_flight, 2);
        let receiver_defaults = kapi_sync_io::PushLimits::default();
        assert_eq!(
            cfg.sync.receiver_limits.anon_rate,
            receiver_defaults.anon_rate
        );
        assert_eq!(
            cfg.sync.receiver_limits.anon_burst,
            receiver_defaults.anon_burst
        );
        assert_eq!(
            cfg.sync.receiver_limits.global_in_flight,
            receiver_defaults.global_in_flight
        );

        let state = AppState::new(vault, cfg);
        assert_eq!(state.panel.limiter.limits(), (5, 200, 900.0));
        assert_eq!(state.grants.limiter.limits(), (5, 20, 900.0));
        assert_eq!(state.scrobble.limiter.limits(), (5, 20, 900.0));
        assert_eq!(state.webapp.login_gate.limits(), (32.0, 4.0, 4));
        assert_eq!(state.grants.gate.limits(), (16.0, 2.0, 4));
        assert_eq!(state.public.timeline.limits(), (4.0, 1.0, 1));
        assert_eq!(state.public.usage.limits(), (4.0, 1.0, 1));
        assert_eq!(state.media.jobs.limits(), (4.0, 1.0, 1));
        assert_eq!(state.media.reads.limits(), (32.0, 8.0, 4));
        assert_eq!(state.media.reads_public.limits(), (32.0, 8.0, 4));
        assert_eq!(state.summary_worker.limits(), (1.0e9, 0.0, 1));
        assert_eq!(state.scrobble.gate.limits(), (30.0, 2.0, 4));
        assert_eq!(state.export.active.limits(), (1.0e9, 0.0, 1));
        assert_eq!(state.export.budget.limits(), (5.0, 5.0 / 60.0, usize::MAX));
    }
}
