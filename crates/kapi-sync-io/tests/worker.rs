//! The product worker (5.9) between synthetic vaults and one shared synthetic folder.
//! No real data, keyring, service or network exists here.
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{
    Error, FolderSync, PublishOutcome, SyncWorker, SystemClock, TickReport, WorkerConfig,
};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    id: &'static str,
}
impl Node {
    fn new(id: &'static str) -> Self {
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
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(id.to_owned()),
        )
        .unwrap();
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            db: Arc::new(db),
            id,
        }
    }
    /// What `kapi sync enable --folder` does.
    fn enable(&self, folder: &Path) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = Utc::now();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, control::Role::Desktop, now)?;
                sync_state::set_folder(c, folder.to_str().unwrap())?;
                sync_state::start_baselines(c, now)
            })
            .unwrap();
    }
    fn set_folder(&self, folder: &Path) {
        self.db
            .transaction(|c| sync_state::set_folder(c, folder.to_str().unwrap()))
            .unwrap();
    }
    fn ingest(&self) -> Ingest {
        let clock: IngestClock = Arc::new(Utc::now);
        Ingest::with_clock(self.db.clone(), clock)
    }
    fn lastfm_event(&self, index: u32) -> Event {
        Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": "lastfm", "device_id": self.id,
            "dedup_key": format!("lastfm:{}-{index}", self.id), "title": format!("Parça {index}"),
            "subtitle": "Örnek Grup", "started_at": "2026-11-18T09:00:00Z", "duration_s": 30,
            "meta": {"artist": "Örnek Grup"}}))
        .unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }
    fn rename(&self, name: &str) {
        kapi_store::device::rename_device(&self.db, name).unwrap();
    }
    fn worker(&self) -> SyncWorker {
        SyncWorker::new(
            self.db.clone(),
            Arc::new(SystemClock),
            WorkerConfig {
                scan_every: Duration::ZERO,
                full_every: Duration::ZERO,
                export_wait: Duration::ZERO,
                ..WorkerConfig::default()
            },
        )
    }
}

/// The honest pairing run through the library calls (the CLI test drives the same through
/// stdin); returns after `join_finish` and the owner reconciliation of the joiner.
fn pair(owner: &Node, joiner: &Node) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        "Dizüstü",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(&owner.db, &started.request, now).unwrap();
    let offer = pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now,
    )
    .unwrap();
    let confirm = pairing::join_confirm(&joiner.db, &offer, now).unwrap();
    let done = pairing::owner_finalize(&owner.db, &confirm, now).unwrap();
    pairing::join_finish(&joiner.db, &done.complete, now).unwrap();
}

fn settle(workers: &mut [(&Node, &mut SyncWorker)], rounds: usize) -> Vec<TickReport> {
    let mut last = Vec::new();
    for _ in 0..rounds {
        last = workers.iter_mut().map(|(_, w)| w.tick()).collect();
        for report in &last {
            assert_eq!(report.error, None, "{report:?}");
        }
    }
    last
}

#[test]
fn a_vault_without_sync_is_left_completely_alone() {
    let node = Node::new(A);
    let folder = tempfile::tempdir().unwrap();
    let before: i64 = node.count("settings");
    let mut worker = node.worker();
    for _ in 0..3 {
        assert_eq!(worker.tick(), TickReport::default());
    }
    assert!(!worker.baseline_active());
    assert_eq!(node.count("settings"), before, "no setting written");
    assert_eq!(node.count("settings WHERE key LIKE 'sync:%'"), 0);
    for table in [
        "sync_group",
        "sync_outbox",
        "sync_packets",
        "sync_controls",
        "sync_baseline",
        "sync_receipts",
    ] {
        assert_eq!(node.count(table), 0, "{table}");
    }
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn enabled_without_a_folder_does_no_folder_work_and_disable_releases_the_folder() {
    let a = Node::new(A);
    let folder = tempfile::tempdir().unwrap();
    a.db.transaction(|c| {
        control::create_group_in(
            c,
            &a.vault.verified_recovery_key(&a.recovery).unwrap(),
            control::Role::Desktop,
            Utc::now(),
        )
    })
    .unwrap();
    let mut worker = a.worker();
    let report = worker.tick();
    assert!(report.enabled && !report.active, "{report:?}");
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);

    a.set_folder(folder.path());
    let report = worker.tick();
    assert!(report.active && report.error.is_none(), "{report:?}");
    assert!(
        folder
            .path()
            .join(A)
            .join("control")
            .join("0000000000000001.control")
            .is_file(),
        "the owner's genesis revision is published"
    );
    // The device directory is locked while the worker holds it ...
    assert!(matches!(
        kapi_sync_io::Publisher::open(folder.path(), A),
        Err(Error::Locked)
    ));
    // ... and `kapi sync disable` lets go of it at the next round.
    a.db.transaction(|c| sync_state::set_worker_enabled(c, false))
        .unwrap();
    let report = worker.tick();
    assert!(report.enabled && !report.active);
    assert!(kapi_sync_io::Publisher::open(folder.path(), A).is_ok());
}

#[test]
fn baseline_pairing_and_data_flow_in_both_directions_through_the_folder() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    // History that exists before sync is switched on: only the baseline can carry it.
    a.ingest()
        .submit_events(&[a.lastfm_event(1), a.lastfm_event(2), a.lastfm_event(3)])
        .unwrap();
    assert_eq!(a.count("sync_outbox"), 0);
    a.enable(folder.path());
    let mut wa = a.worker();
    assert!(wa.baseline_active());
    let first = wa.tick();
    assert!(
        first.baseline_steps > 0 && !first.baseline_pending,
        "{first:?}"
    );
    assert!(first.sealed >= 1 && first.published >= 1, "{first:?}");
    assert!(!wa.baseline_active());
    // Alone in the group nobody is waited for: the queue empties by itself.
    wa.tick();
    assert_eq!(a.count("sync_outbox"), 0, "solo release");
    assert!(
        a.count("sync_packets") >= 1,
        "packets are kept for later devices"
    );

    // The second device joins; its own tick aligns the owners and needs no CLI help.
    let b = Node::new(B);
    pair(&a, &b);
    b.set_folder(folder.path());
    assert!(!b
        .db
        .read(sync_state::reconcile_candidates)
        .unwrap()
        .is_empty());
    let mut wb = b.worker();
    let report = wb.tick();
    assert!(
        report.reconciled.contains(&"lastfm".to_owned()),
        "{report:?}"
    );
    assert!(!report.reconciled.contains(&"activitywatch".to_owned()));
    assert!(b
        .db
        .read(sync_state::reconcile_candidates)
        .unwrap()
        .is_empty());
    let owner: String =
        b.db.query_row(
            "SELECT owner FROM source_owners WHERE source = 'lastfm'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owner, A, "B does not collect what the group gave to A");

    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 4);
    assert_eq!(
        b.count("events WHERE source = 'lastfm'"),
        3,
        "A to B (baseline)"
    );

    // Live data and back.
    a.ingest().submit_events(&[a.lastfm_event(4)]).unwrap();
    b.rename("Yeni Ad");
    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 4);
    assert_eq!(
        b.count("events WHERE source = 'lastfm'"),
        4,
        "A to B (live)"
    );
    let name: String =
        a.db.query_row("SELECT name FROM devices WHERE id = ?", [B], |r| r.get(0))
            .unwrap();
    assert_eq!(name, "Yeni Ad", "B to A");
    // Receipts came back: with B active, A's queue drains only through B's ACK.
    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 3);
    assert_eq!(a.count("sync_outbox"), 0);
    let status = a.db.read(sync_state::status).unwrap().unwrap();
    assert_eq!(status.devices.len(), 2);
    assert!(status.owner && status.baseline.is_empty());
    assert_eq!(status.queue_records, 0);
}

#[test]
fn a_new_control_revision_reaches_the_other_device_through_the_folder() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    a.enable(folder.path());
    let b = Node::new(B);
    pair(&a, &b);
    b.set_folder(folder.path());
    let (mut wa, mut wb) = (a.worker(), b.worker());
    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 2);
    // The owner admits a third device; B only learns about it from the folder.
    let c = Node::new(C);
    pair(&a, &c);
    c.set_folder(folder.path());
    let mut wc = c.worker();
    let reports = settle(&mut [(&a, &mut wa), (&b, &mut wb), (&c, &mut wc)], 1);
    assert_eq!(reports[0].controls_published, 1, "revision 3 published");
    assert!(folder
        .path()
        .join(A)
        .join("control")
        .join("0000000000000003.control")
        .is_file());
    settle(&mut [(&a, &mut wa), (&b, &mut wb), (&c, &mut wc)], 2);
    let revision: i64 =
        b.db.query_row("SELECT control_revision FROM sync_group", [], |r| r.get(0))
            .unwrap();
    assert_eq!(
        revision, 3,
        "B accepted the owner's document from the folder"
    );
    // C's data is accepted by B now that B knows C.
    c.rename("Üçüncü");
    settle(&mut [(&a, &mut wa), (&b, &mut wb), (&c, &mut wc)], 4);
    let name: String =
        b.db.query_row("SELECT name FROM devices WHERE id = ?", [C], |r| r.get(0))
            .unwrap();
    assert_eq!(name, "Üçüncü");
}

fn revision(node: &Node) -> i64 {
    node.db
        .query_row("SELECT control_revision FROM sync_group", [], |r| r.get(0))
        .unwrap()
}

fn device_name(node: &Node, id: &str) -> String {
    node.db
        .query_row("SELECT name FROM devices WHERE id = ?", [id], |r| r.get(0))
        .unwrap()
}

/// S-01 PoC through the worker: 70 unknown directories, each carrying the next control
/// revision, no longer keep the owner's real document from reaching B.
#[test]
fn s01_junk_directories_do_not_starve_the_owners_control_document() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    a.enable(folder.path());
    let b = Node::new(B);
    pair(&a, &b);
    b.set_folder(folder.path());
    let (mut wa, mut wb) = (a.worker(), b.worker());
    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 2);
    for n in 0..70 {
        let dir = folder
            .path()
            .join(format!("00000000-0000-4000-8000-{n:012}"))
            .join("control");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0000000000000003.control"), format!("junk {n}")).unwrap();
    }
    let c = Node::new(C);
    pair(&a, &c);
    c.set_folder(folder.path());
    settle(&mut [(&a, &mut wa), (&b, &mut wb)], 3);
    assert_eq!(revision(&b), 3, "B accepted the owner's revision 3");
}

/// S-08: a revoke document and a packet of the revoked author are in the folder together;
/// the packet is refused in the very tick that reads the document.
#[test]
fn s08_a_revoke_is_accepted_before_the_revoked_authors_packet_is_applied() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    a.enable(folder.path());
    let b = Node::new(B);
    pair(&a, &b);
    b.set_folder(folder.path());
    let c = Node::new(C);
    pair(&a, &c);
    c.set_folder(folder.path());
    let (mut wa, mut wb, mut wc) = (a.worker(), b.worker(), c.worker());
    settle(&mut [(&a, &mut wa), (&b, &mut wb), (&c, &mut wc)], 4);
    assert_eq!(revision(&b), 3);
    // Control: one tick of B is enough to apply a live packet of C.
    c.rename("Birinci");
    settle(&mut [(&c, &mut wc)], 2);
    settle(&mut [(&b, &mut wb)], 1);
    assert_eq!(device_name(&b, C), "Birinci", "one tick delivers a packet");
    // Now the revoke and a new packet of C appear before B looks again.
    c.rename("Ikinci");
    settle(&mut [(&c, &mut wc)], 2);
    a.db.transaction(|conn| pairing::revoke_device(conn, C, Utc::now()))
        .unwrap();
    settle(&mut [(&a, &mut wa)], 1);
    assert!(folder
        .path()
        .join(A)
        .join("control")
        .join("0000000000000004.control")
        .is_file());
    let report = settle(&mut [(&b, &mut wb)], 1);
    assert_eq!(revision(&b), 4, "{report:?}");
    assert_eq!(
        device_name(&b, C),
        "Birinci",
        "the revoked author's packet was refused in the same tick"
    );
}

#[test]
fn control_publication_is_atomic_idempotent_and_never_overwrites() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    a.enable(folder.path());
    let doc = a.db.read(control::documents).unwrap().remove(0);
    let sync = FolderSync::open(folder.path(), A, Arc::new(SystemClock)).unwrap();
    assert_eq!(
        sync.publish_control(1, &doc).unwrap(),
        PublishOutcome::Written
    );
    assert_eq!(
        sync.publish_control(1, &doc).unwrap(),
        PublishOutcome::AlreadyPresent
    );
    let mut other = doc.clone();
    other[0] ^= 1;
    assert!(matches!(
        sync.publish_control(1, &other),
        Err(Error::LocalFork)
    ));
    let dir = folder.path().join(A).join("control");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["0000000000000001.control".to_owned()],
        "no .tmp left"
    );
    assert_eq!(std::fs::read(dir.join(&names[0])).unwrap(), doc);
    assert!(sync.publish_control(0, &doc).is_err());
}

#[test]
fn the_pending_outbox_never_grows_unbounded_while_alone_and_a_stop_flag_ends_a_tick() {
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A);
    a.enable(folder.path());
    let mut wa = a.worker();
    wa.tick();
    for index in 0..5 {
        a.ingest().submit_events(&[a.lastfm_event(index)]).unwrap();
        wa.tick();
    }
    assert_eq!(a.count("sync_outbox"), 0);
    wa.stop_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    a.ingest().submit_events(&[a.lastfm_event(9)]).unwrap();
    let report = wa.tick();
    assert_eq!(
        report.sealed + report.published,
        0,
        "stopped before exporting"
    );
    assert_eq!(a.count("sync_outbox"), 1);
}
