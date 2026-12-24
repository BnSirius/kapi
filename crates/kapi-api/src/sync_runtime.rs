//! Background sync worker coordination embedded in [`AppState`].
use crate::sessions::lock;
use crate::state::{AppState, Clock};
use crate::vault_session::blocking;
use kapi_model::Utc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// The running sync worker of this unlock (see [`SyncSupervisor::ensure`]).
pub(crate) struct SyncTask {
    handle: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
}

/// The server's injectable clock as the sync crate's time source.
struct SyncClock(Clock);

impl kapi_sync_io::Clock for SyncClock {
    fn now(&self) -> Utc {
        (self.0)()
    }
}

/// Owns the active sync worker task and baseline collector pause flag for an unlock.
pub(crate) struct SyncSupervisor {
    task: Mutex<Option<SyncTask>>,
    collectors_paused: AtomicBool,
}

impl SyncSupervisor {
    pub(crate) fn new() -> Self {
        Self {
            task: Mutex::new(None),
            collectors_paused: AtomicBool::new(false),
        }
    }

    /// Whether the sync worker task of this unlock exists.
    pub(crate) fn is_running(&self) -> bool {
        Self::clear_finished_sync(&mut lock(&self.task))
    }

    /// S-11: a worker task that panicked or ended on its own leaves a finished handle in
    /// the slot; it is dropped here so `ensure` can start a fresh one. `true` when a
    /// live task remains.
    pub(crate) fn clear_finished_sync(slot: &mut Option<SyncTask>) -> bool {
        if slot.as_ref().is_some_and(|task| task.handle.is_finished()) {
            *slot = None;
        }
        slot.is_some()
    }

    /// Whether the collectors are held back by an unfinished baseline.
    pub(crate) fn collectors_paused(&self) -> bool {
        self.collectors_paused.load(Ordering::SeqCst)
    }

    pub(crate) fn set_collectors_paused(&self, paused: bool) {
        self.collectors_paused.store(paused, Ordering::SeqCst);
    }

    fn swap_collectors_paused(&self, paused: bool) -> bool {
        self.collectors_paused.swap(paused, Ordering::SeqCst)
    }

    /// Run the worker's next tick now instead of after its idle delay: after enable, resume,
    /// folder change, join finish. Starts the worker when none runs (the group may just have
    /// been created); a running one is woken (`Notify` keeps one permit, so a wake that
    /// races the sleep is not lost). Callable from sync handlers; no-op outside a runtime.
    pub(crate) fn wake(&self, state: &Arc<AppState>) {
        if let Some(task) = lock(&self.task).as_ref() {
            if !task.handle.is_finished() {
                task.wake.notify_one();
                return;
            }
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let this = Arc::clone(state);
            runtime.spawn(async move { this.sync.ensure(&this).await });
        }
    }

    /// Start the sync worker when (and only when) a `sync_group` exists and the vault is
    /// unlocked. With sync off this is one single-row read; no task, no write, no folder.
    pub(crate) async fn ensure(&self, state: &Arc<AppState>) {
        if self.is_running() {
            return;
        }
        let Some(live) = state.live() else { return };
        let gen = live.gen;
        let db = Arc::clone(&live.db);
        let enabled = blocking(move || {
            db.read(kapi_store::sync_outbox::is_enabled)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if !enabled {
            return;
        }
        let mut slot = lock(&self.task);
        if Self::clear_finished_sync(&mut slot) || state.live().is_none_or(|now| now.gen != gen) {
            return;
        }
        let worker = kapi_sync_io::SyncWorker::new(
            Arc::clone(&live.db),
            Arc::new(SyncClock(state.cfg.clock.clone())),
            state.cfg.sync.worker.clone(),
        );
        let stop = worker.stop_flag();
        let wake = Arc::new(tokio::sync::Notify::new());
        let handle = tokio::spawn(Self::sync_loop(
            Arc::clone(state),
            worker,
            Arc::clone(&stop),
            Arc::clone(&wake),
        ));
        *slot = Some(SyncTask { handle, stop, wake });
    }

    async fn sync_loop(
        this: Arc<AppState>,
        mut worker: kapi_sync_io::SyncWorker,
        stop: Arc<AtomicBool>,
        wake: Arc<tokio::sync::Notify>,
    ) {
        let mut last_error: Option<&'static str> = None;
        while !stop.load(Ordering::SeqCst) {
            // §10.4: the collectors are stopped before the baseline chunks run.
            let probe = blocking(move || {
                let active = worker.baseline_active();
                (worker, active)
            })
            .await;
            let Ok((back, baseline)) = probe else { return };
            worker = back;
            if baseline && !this.sync.swap_collectors_paused(true) {
                if let Some(runner) = this.runner() {
                    runner.stop().await;
                }
            }
            let tick_out = blocking(move || {
                let report = worker.tick();
                (worker, report)
            })
            .await;
            let Ok((back, report)) = tick_out else { return };
            worker = back;
            if report.error != last_error {
                last_error = report.error;
                if let Some(code) = report.error {
                    // Fixed codes only; never any content.
                    eprintln!("kapi: senkron: {code}");
                }
            }
            this.sync.after_sync_tick(&this, &report).await;
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let delay = worker.next_delay(&report);
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = wake.notified() => {}
            }
        }
    }

    /// Collector resume after the baseline and reloads after owner reconciliation.
    async fn after_sync_tick(&self, state: &AppState, report: &kapi_sync_io::TickReport) {
        let Some(runner) = state.runner() else { return };
        if !report.baseline_pending && self.swap_collectors_paused(false) {
            runner.start().await;
        }
        for source in &report.reconciled {
            runner.reload(source).await;
        }
    }

    /// Stops the active sync worker task (waiting for its bounded tick) and clears pause state.
    pub(crate) async fn stop(&self) {
        let sync = lock(&self.task).take();
        if let Some(task) = sync {
            task.stop.store(true, Ordering::SeqCst);
            task.wake.notify_one();
            let _ = task.handle.await;
        }
        self.set_collectors_paused(false);
    }
}

#[cfg(test)]
mod sync_slot_tests {
    use super::*;

    fn task(handle: JoinHandle<()>) -> SyncTask {
        SyncTask {
            handle,
            stop: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// S-11: a worker that panicked (or ended) must not keep the slot occupied, or
    /// `ensure` would never start a replacement; a live worker stays.
    #[tokio::test]
    async fn s11_finished_or_panicked_worker_is_cleared_and_a_live_one_is_kept() {
        let mut slot = None;
        assert!(!SyncSupervisor::clear_finished_sync(&mut slot));

        let panicked = tokio::spawn(async { panic!("synthetic worker panic") });
        while !panicked.is_finished() {
            tokio::task::yield_now().await;
        }
        slot = Some(task(panicked));
        assert!(!SyncSupervisor::clear_finished_sync(&mut slot));
        assert!(slot.is_none(), "the dead handle is dropped");

        let ended = tokio::spawn(async {});
        while !ended.is_finished() {
            tokio::task::yield_now().await;
        }
        slot = Some(task(ended));
        assert!(!SyncSupervisor::clear_finished_sync(&mut slot));
        assert!(slot.is_none());

        let live = tokio::spawn(std::future::pending::<()>());
        slot = Some(task(live));
        assert!(SyncSupervisor::clear_finished_sync(&mut slot));
        assert!(slot.is_some(), "a running worker is left alone");
        slot.take().unwrap().handle.abort();
    }
}
