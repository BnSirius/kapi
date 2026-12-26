//! Tasarım kararı: **TOCTOU kapanışı**. Bir kaynağın "hâlâ güncel mi?" denetimi ile buna
//! bağlı yazım `Database::exclusive` altında tek parçadır; purge / ayar-kimlik bilgisi
//! değişikliği / durdurma / duraklatma (ve kilit) aynı kapıyı alır. Bu dosya kaynak yaşam döngüsü
//! testlerindeki uçuştaki purge/duraklatma/devre dışı bırakma/kilit
//! senaryolarının portudur ve kapının kendisini kanıtlar.
//!
//! Her senaryo bir altın vakanın sahte yanıtlarını kullanır; seçilen istek aktarımda
//! **tutulur** (uçuşta), sırada ilgili değişiklik yapılır, sonra yanıt bırakılır. Beklenen:
//! yanıt kabul edilir ama hiçbir şey yazılmaz. Gerçek ağ/servis yoktur.
use crate::support;

use kapi_model::Utc;
use kapi_sources::activitywatch::ActivityWatch;
use kapi_sources::hardcover::Hardcover;
use kapi_sources::http::{BoxFuture, Request, Response, Transport, TransportError};
use kapi_sources::lastfm::LastFm;
use kapi_sources::listenbrainz::ListenBrainz;
use kapi_sources::source::Sleeper;
use kapi_sources::steam::Steam;
use kapi_sources::superproductivity::SuperProductivity;
use kapi_sources::trakt::Trakt;
use kapi_sources::{DesktopNames, PollError, Source, SourceContext, SourceRunner};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use support::*;

fn golden(id: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../spec/golden/r5")
        .join(format!("{id}.json"));
    serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap()["girdi"].clone()
}

fn make_source(name: &str) -> Arc<dyn Source> {
    match name {
        "activitywatch" => Arc::new(ActivityWatch::with_options(
            DesktopNames::new(
                Some(vec![PathBuf::from("/nonexistent-kapi-lifecycle")]),
                None,
            ),
            None,
        )),
        "lastfm" => Arc::new(LastFm::new()),
        "listenbrainz" => Arc::new(ListenBrainz::new()),
        "superproductivity" => Arc::new(SuperProductivity::new()),
        "trakt" => Arc::new(Trakt::new()),
        "steam" => Arc::new(Steam::new()),
        "hardcover" => Arc::new(Hardcover::new()),
        other => panic!("unknown source {other}"),
    }
}

/// Holds the first request whose URL or body contains `needle` until released.
struct Hold {
    inner: Arc<Script>,
    needle: String,
    armed: AtomicBool,
    held: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}
impl Transport for Hold {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let haystack = format!(
                "{} {}",
                request.url,
                request
                    .json
                    .as_ref()
                    .map(Value::to_string)
                    .unwrap_or_default()
            );
            if haystack.contains(&self.needle) && self.armed.swap(false, Ordering::SeqCst) {
                self.held.fetch_add(1, Ordering::SeqCst);
                self.entered.notify_one();
                self.release.acquire().await.unwrap().forget();
            }
            self.inner.send(request).await
        })
    }
}

struct Fixture {
    store: Storage,
    name: String,
    source: Arc<dyn Source>,
    runner: Arc<SourceRunner>,
    ctx: Arc<SourceContext>,
    hold: Arc<Hold>,
}

fn fixture(name: &str, case: &str, needle: &str) -> Fixture {
    let scenario = golden(case);
    let store = storage(DEVICE);
    let script = Script::new(&scenario["rotalar"]);
    let hold = Arc::new(Hold {
        inner: script,
        needle: needle.to_owned(),
        armed: AtomicBool::new(true),
        held: AtomicUsize::new(0),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
    });
    let transport: Arc<dyn Transport> = hold.clone();
    let sleep: Sleeper = Arc::new(|_| Box::pin(async {}));
    // One instance, shared by the runner (purge / settings) and the hand-driven poll.
    let source = make_source(name);
    let runner = Arc::new(SourceRunner::new(
        store.db.clone(),
        store.ingest.clone(),
        store.clock.clone(),
        transport.clone(),
        sleep.clone(),
        vec![source.clone()],
    ));
    runner
        .set_settings(name, &current_settings(&scenario["ayarlar"]))
        .unwrap();
    store.set_time(at().checked_add_seconds(0).unwrap());
    let ctx = Arc::new(SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings: runner.settings(name).unwrap(),
        clock: store.clock.clone(),
        transport,
        publish: Arc::new(|_| {}),
        active: Arc::new(AtomicBool::new(true)),
        sleep,
    });
    if name == "trakt" {
        if let Some(token) = scenario.get("trakt_jeton").filter(|v| !v.is_null()) {
            Trakt::new().store_token(&ctx, token).unwrap();
        }
    }
    Fixture {
        store,
        name: name.to_owned(),
        source,
        runner,
        ctx,
        hold,
    }
}

/// How the world changes while the response is in flight.
#[derive(Clone, Copy, Debug)]
enum Change {
    Purge,
    Disable,
    Pause,
    PauseThenResume,
    Credentials,
}

fn apply(f: &Fixture, change: Change) {
    match change {
        Change::Purge => {
            f.runner.purge(&f.name).unwrap();
        }
        Change::Disable => {
            f.runner
                .set_settings(&f.name, &json!({"enabled": false}))
                .unwrap();
            // The runner flips the *running* context; this fixture drives `poll` by hand.
            f.ctx.active.store(false, Ordering::SeqCst);
        }
        Change::Pause => f.store.ingest.pause(None).unwrap(),
        Change::PauseThenResume => {
            f.store.ingest.pause(None).unwrap();
            f.store.ingest.resume().unwrap();
        }
        Change::Credentials => {
            let change = match f.name.as_str() {
                "listenbrainz" => json!({"username": "andre-kullanici"}),
                "lastfm" => json!({"username": "other-user"}),
                "superproductivity" => json!({"token": "another-token"}),
                "trakt" => json!({"client_id": "other-client-id"}),
                "steam" => json!({"api_key": "0123456789abcdef0123456789abcdef"}),
                "hardcover" => json!({"token": "other-token"}),
                _ => json!({"hostname": "other-host"}),
            };
            f.runner.set_settings(&f.name, &change).unwrap();
            if f.name == "activitywatch" {
                // ActivityWatch has no credential generation: a settings change is a reload
                // (the runner deactivates the running context, as `Disable` does above).
                f.ctx.active.store(false, Ordering::SeqCst);
            }
        }
    }
}

fn count(f: &Fixture, table: &str) -> usize {
    normalized(&f.store.db)[table].as_array().unwrap().len()
}

fn source_state_keys(f: &Fixture) -> Vec<String> {
    let prefix = format!("source:{}:", f.name);
    normalized(&f.store.db)["settings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["key"].as_str())
        .filter(|k| k.starts_with(&prefix))
        .map(str::to_owned)
        .collect()
}

fn run(name: &str, case: &str, needle: &str, change: Change) -> Fixture {
    let f = fixture(name, case, needle);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = runtime.block_on(async {
        let source = f.source.clone();
        let ctx = f.ctx.clone();
        let poll = tokio::spawn(async move { source.poll(&ctx).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            f.hold.entered.notified(),
        )
        .await
        .expect("the held request was never made");
        assert_eq!(f.hold.held.load(Ordering::SeqCst), 1);
        apply(&f, change);
        f.hold.release.add_permits(1);
        tokio::time::timeout(std::time::Duration::from_secs(20), poll)
            .await
            .expect("poll did not finish")
            .unwrap()
    });
    // The round ends either as `Suspended` or quietly; never with a write after the change.
    match outcome {
        Ok(()) | Err(PollError::Suspended) => {}
        Err(PollError::Source(_) | PollError::Other(_)) => {}
    }
    f
}

/// Source, golden case that writes, request to hold (written *after* it), tables that must
/// stay empty after the in-flight response is released.
const CASES: &[(&str, &str, &str, &[&str])] = &[
    (
        "listenbrainz",
        "r5-listenbrainz-history-dedup-now",
        "/listens",
        &["events"],
    ),
    (
        "lastfm",
        "r5-lastfm-scrobble-dedup-now",
        "page=1",
        &["events"],
    ),
    (
        "listenbrainz",
        "r5-listenbrainz-history-dedup-now",
        "/listens",
        &["events"],
    ),
    (
        "activitywatch",
        "r5-activitywatch-discovery-hourly-growth-now",
        "/query/",
        &["usage_hours"],
    ),
    (
        "superproductivity",
        "r5-superproductivity-snapshot-generations-replace",
        "/status",
        &["source_snapshots"],
    ),
    (
        "trakt",
        "r5-trakt-history-and-progress",
        "sync/history",
        &["events", "source_snapshots"],
    ),
    (
        "steam",
        "r5-steam-baseline-delta-dedup",
        "GetRecentlyPlayedGames",
        &["events"],
    ),
    (
        "hardcover",
        "r5-hardcover-library-scan-and-dedup",
        "KapiLibrary",
        &["events", "source_snapshots"],
    ),
];

#[test]
fn in_flight_response_never_lands_after_purge_disable_pause_or_credential_change() {
    for (name, case, needle, tables) in CASES {
        for change in [
            Change::Purge,
            Change::Disable,
            Change::Pause,
            Change::PauseThenResume,
            Change::Credentials,
        ] {
            // The pause-and-resume epoch only exists for sources that track it. ActivityWatch
            // (like the reference) relies on Ingest rejecting usage hours that overlap a pause
            // interval, so a pause that ended before the write is not a leak: unaffected hours
            // are legitimately collected (`pause_resume_never_backfills_…` covers the rest).
            if matches!(change, Change::PauseThenResume)
                && ["lastfm", "trakt", "steam", "activitywatch"].contains(name)
            {
                continue;
            }
            let f = run(name, case, needle, change);
            for table in *tables {
                assert_eq!(
                    count(&f, table),
                    0,
                    "{name} wrote into {table} after {change:?} while its response was in flight"
                );
            }
            if matches!(change, Change::Purge) {
                assert_eq!(
                    source_state_keys(&f),
                    Vec::<String>::new(),
                    "{name}: purge left source state behind"
                );
            }
        }
    }
}

#[test]
fn without_a_change_the_same_scenario_does_write() {
    // Control: the harness is not vacuous — releasing the held request with nothing
    // happening in between produces the rows the tests above insist are absent.
    for (name, case, needle, tables) in CASES {
        let f = fixture(name, case, needle);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let source = f.source.clone();
            let ctx = f.ctx.clone();
            let poll = tokio::spawn(async move { source.poll(&ctx).await });
            f.hold.entered.notified().await;
            f.hold.release.add_permits(1);
            let _ = poll.await.unwrap();
        });
        let total: usize = tables.iter().map(|t| count(&f, t)).sum();
        assert!(
            total > 0,
            "{name}: control scenario wrote nothing ({tables:?})"
        );
    }
}

#[test]
fn locking_the_vault_during_a_request_blocks_every_write() {
    // The reference `test_vault_lock_during_request_blocks_all_writes`: after the lock the
    // database handle is dead, so the in-flight response can only fail closed; reopening
    // the file shows nothing was written.
    let f = fixture(
        "listenbrainz",
        "r5-listenbrainz-history-dedup-now",
        "/listens",
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = runtime.block_on(async {
        let source = f.source.clone();
        let ctx = f.ctx.clone();
        let poll = tokio::spawn(async move { source.poll(&ctx).await });
        f.hold.entered.notified().await;
        f.store.vault.lock();
        f.hold.release.add_permits(1);
        poll.await.unwrap()
    });
    assert!(
        matches!(outcome, Err(PollError::Suspended)),
        "a locked vault must suspend the round, got {outcome:?}"
    );
    f.store.vault.unlock(PASSWORD).unwrap();
    let reopened = kapi_store::Database::open(f.store.vault.clone(), f.store.db.path()).unwrap();
    let events = reopened
        .read(|c| Ok(c.all("SELECT 1 FROM events", [], |_| Ok(()))?.len()))
        .unwrap();
    assert_eq!(
        events, 0,
        "nothing may be written while the vault is locked"
    );
}

// ---- the gate itself --------------------------------------------------------------------

#[test]
fn exclusive_gate_is_mutual_and_reentrant() {
    let f = storage(DEVICE);
    let db = f.db.clone();
    let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (db_a, order_a) = (db.clone(), order.clone());
    let holder = std::thread::spawn(move || {
        db_a.exclusive(|| {
            // Re-entrant on the same thread.
            db_a.exclusive(|| entered_tx.send(()).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(200));
            order_a.lock().unwrap().push("holder-done");
        });
    });
    entered_rx.recv().unwrap();
    let (db_b, order_b) = (db.clone(), order.clone());
    std::thread::spawn(move || db_b.exclusive(|| order_b.lock().unwrap().push("purge")))
        .join()
        .unwrap();
    holder.join().unwrap();
    assert_eq!(*order.lock().unwrap(), ["holder-done", "purge"]);
    // The store stays usable inside the gate (gate → vault → connection order).
    db.exclusive(|| db.read(|c| c.one("SELECT 1", [], |r| r.get::<_, i64>(0))))
        .unwrap();
}

/// Race a purge against the write of an already-received response, many times: whatever the
/// interleaving, a response that was in flight when the purge began never survives it.
#[test]
fn purge_racing_an_inflight_write_never_leaves_rows() {
    for round in 0..40 {
        let f = fixture(
            "listenbrainz",
            "r5-listenbrainz-history-dedup-now",
            "/listens",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let source = f.source.clone();
            let ctx = f.ctx.clone();
            let poll = tokio::spawn(async move { source.poll(&ctx).await });
            f.hold.entered.notified().await;
            let runner = f.runner.clone();
            let name = f.name.clone();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let b = barrier.clone();
            let purger = std::thread::spawn(move || {
                b.wait();
                runner.purge(&name).unwrap();
            });
            barrier.wait();
            f.hold.release.add_permits(1);
            let _ = poll.await.unwrap();
            purger.join().unwrap();
        });
        assert_eq!(
            count(&f, "events"),
            0,
            "round {round}: events survived the purge"
        );
        assert_eq!(
            source_state_keys(&f),
            Vec::<String>::new(),
            "round {round}: state survived the purge"
        );
        let _ = Utc::MIN;
    }
}
