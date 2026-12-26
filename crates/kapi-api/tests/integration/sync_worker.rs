//! The sync worker inside the server lifecycle (5.9): off means off, lock stops it, a
//! baseline holds the collectors back and releases them. Synthetic vaults only.
use kapi_api::runner::{BoxFuture, SourceHost};
use kapi_api::state::Config;
use kapi_api::App;
use kapi_model::Utc;
use kapi_store::{sync_control, sync_state, Database, KdfParams, Vault};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PASSWORD: &str = "synthetic-password-1";
const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

#[derive(Default)]
struct Counting {
    starts: AtomicUsize,
    stops: AtomicUsize,
}
impl SourceHost for Counting {
    fn available(&self) -> Vec<String> {
        vec![]
    }
    fn status(&self) -> Value {
        json!({})
    }
    fn settings(&self, _: &str) -> Value {
        Value::Null
    }
    fn set_settings(&self, _: &str, _: &Value) -> Result<(), kapi_api::runner::SourceFail> {
        Ok(())
    }
    fn reload<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn purge(&self, _: &str) -> usize {
        0
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.starts.fetch_add(1, Ordering::SeqCst);
        })
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.stops.fetch_add(1, Ordering::SeqCst);
        })
    }
}

struct Rig {
    app: App,
    runner: Arc<Counting>,
    data: tempfile::TempDir,
    folder: tempfile::TempDir,
}

/// `mode`: 0 = sync off, 1 = enabled with folder, baseline finished, 2 = baseline pending.
fn rig(mode: u8) -> Rig {
    rig_with(mode, Duration::from_millis(20))
}

/// [`rig`] with the worker's idle delay (`poll`) chosen.
fn rig_with(mode: u8, poll: Duration) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let (vault, recovery) = Vault::create(
        data.path(),
        PASSWORD,
        KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    if mode > 0 {
        let db = Database::open_with(vault.clone(), data.path().join("kapi.db"), &|| {
            Ok(DEVICE.to_owned())
        })
        .unwrap();
        let key = vault.verified_recovery_key(&recovery).unwrap();
        db.transaction(|c| {
            sync_control::create_group_in(c, &key, sync_control::Role::Desktop, Utc::now())?;
            sync_state::set_folder(c, folder.path().to_str().unwrap())?;
            if mode == 2 {
                sync_state::start_baselines(c, Utc::now())?;
            }
            Ok(())
        })
        .unwrap();
        db.close();
    }
    vault.lock();
    let runner = Arc::new(Counting::default());
    let shared = Arc::clone(&runner);
    let mut config = Config::new(data.path());
    config.device.id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
    config.runner_factory = Some(Arc::new(move |_, _, _| {
        Arc::clone(&shared) as Arc<dyn SourceHost>
    }));
    config.sync.worker.poll = poll;
    config.sync.worker.scan_every = Duration::ZERO;
    config.sync.worker.export_wait = Duration::ZERO;
    config.network.status_interval = Duration::from_millis(50);
    Rig {
        app: App::new(vault, config),
        runner,
        data,
        folder,
    }
}

impl Rig {
    async fn unlock(&self) {
        let lc = self.app.state.lifecycle().await;
        lc.unlock(PASSWORD).await.unwrap();
    }
    async fn lock(&self) {
        let lc = self.app.state.lifecycle().await;
        lc.lock(true).await;
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timeout: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_off_spawns_no_worker_and_writes_nothing() {
    let rig = rig(0);
    rig.unlock().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let state = &rig.app.state;
    assert!(!state.sync_running() && !state.collectors_paused());
    assert_eq!(
        rig.runner.starts.load(Ordering::SeqCst),
        1,
        "collectors run as always"
    );
    let live = state.live().unwrap();
    let count = |sql: &str| -> i64 {
        live.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count("settings WHERE key LIKE 'sync:%'"), 0);
    for table in [
        "sync_group",
        "sync_outbox",
        "sync_packets",
        "sync_controls",
        "sync_baseline",
    ] {
        assert_eq!(count(table), 0, "{table}");
    }
    assert_eq!(std::fs::read_dir(rig.folder.path()).unwrap().count(), 0);
    drop(live);
    rig.lock().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_runs_while_unlocked_and_lock_stops_it() {
    let rig = rig(1);
    rig.unlock().await;
    let state = Arc::clone(&rig.app.state);
    assert!(state.sync_running());
    let genesis = rig
        .folder
        .path()
        .join(DEVICE)
        .join("control/0000000000000001.control");
    until("control document published", || genesis.is_file()).await;
    rig.lock().await;
    assert!(!state.sync_running());
    // the folder lock is gone: nothing of the worker survives the lock
    assert!(kapi_sync_io::Publisher::open(rig.folder.path(), DEVICE).is_ok());
    let _ = &rig.data;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_baseline_holds_the_collectors_back_and_releases_them() {
    // pending at unlock: the runner is created but not started until the baseline is done
    let rig = rig(2);
    rig.unlock().await;
    let state = Arc::clone(&rig.app.state);
    until("collectors released", || {
        !state.collectors_paused() && rig.runner.starts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(
        rig.runner.stops.load(Ordering::SeqCst),
        0,
        "never started, never stopped"
    );
    let live = state.live().unwrap();
    assert!(!live.db.read(sync_state::baseline_pending).unwrap());
    drop(live);
    rig.lock().await;

    // started while the collectors already run: stopped before the chunks, started after
    let rig = self::rig(1);
    rig.unlock().await;
    let state = Arc::clone(&rig.app.state);
    until("worker up", || state.sync_running()).await;
    assert_eq!(rig.runner.starts.load(Ordering::SeqCst), 1);
    let live = state.live().unwrap();
    live.db
        .transaction(|c| sync_state::start_baselines(c, Utc::now()))
        .unwrap();
    until("baseline done and collectors back", || {
        rig.runner.starts.load(Ordering::SeqCst) == 2 && !state.collectors_paused()
    })
    .await;
    assert_eq!(rig.runner.stops.load(Ordering::SeqCst), 1);
    assert!(!live.db.read(sync_state::baseline_pending).unwrap());
    drop(live);
    rig.lock().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_sync_runs_the_next_tick_without_waiting_for_the_idle_delay() {
    // An idle delay of an hour: only the wake-up can make the worker act in this test.
    let rig = rig_with(1, Duration::from_secs(3600));
    rig.unlock().await;
    let state = Arc::clone(&rig.app.state);
    let genesis = rig
        .folder
        .path()
        .join(DEVICE)
        .join("control/0000000000000001.control");
    until("first tick done", || genesis.is_file()).await;
    let live = state.live().unwrap();
    live.db
        .transaction(|c| sync_state::start_baselines(c, Utc::now()))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        live.db.read(sync_state::baseline_pending).unwrap(),
        "the worker sleeps: nothing ran yet"
    );
    state.wake_sync();
    until("woken tick finished the baseline", || {
        !live.db.read(sync_state::baseline_pending).unwrap_or(true)
    })
    .await;
    drop(live);
    rig.lock().await;
}
