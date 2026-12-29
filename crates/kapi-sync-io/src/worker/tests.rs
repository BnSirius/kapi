use super::delivery::DeliveryMode;
use super::*;
use crate::https::{PushFail, PushMethod, PushReply, PushRequest};
use kapi_store::sync_control as control;
use kapi_store::sync_state::PushTarget;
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
