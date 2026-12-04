//! Step 5.9: the end-to-end acceptance matrix of SENKRON-PROTOKOL §11.
//!
//! Three independent synthetic vaults (desktop-A = owner, laptop-B, receiver-S), one fixed
//! fake clock and one shared synthetic temp folder. Everything runs through the real
//! [`SyncWorker`] tick and the real pairing calls; nothing outside the temp directories
//! (no real vault, keyring, service, port or env) is touched.
//!
//! Rows that earlier suites already prove at record/packet level are not duplicated here;
//! the report (audit/2026-11-18/sync-5-9/REPORT.md) maps every §11 row to its test.
use kapi_crypto::Key;
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_hooks::{baseline_step, BaselineProgress};
use kapi_store::sync_outbox::{self as outbox, NewRecord};
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::control::{new_change_id, Change, ChangeBody, Role};
use kapi_sync_io::{Clock, SyncWorker, TickReport, WorkerConfig};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const S: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const PASSWORD: &str = "synthetic-password-1";
const DAY: &str = "2026-11-18T09:00:00Z";
const HOUR: &str = "2026-11-18T09:00:00Z";

// ---- fixed fake clock ---------------------------------------------------------------------------

struct Fixed(Mutex<Utc>);
impl Fixed {
    fn new(text: &str) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Utc::parse(text).unwrap())))
    }
    fn set(&self, text: &str) {
        *self.0.lock().unwrap() = Utc::parse(text).unwrap();
    }
    fn advance(&self, seconds: i64) {
        let mut now = self.0.lock().unwrap();
        *now = Utc::from_micros(now.micros() + seconds * 1_000_000).unwrap();
    }
}
impl Clock for Fixed {
    fn now(&self) -> Utc {
        *self.0.lock().unwrap()
    }
}

// ---- vault node ---------------------------------------------------------------------------------

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    id: &'static str,
    clock: Arc<Fixed>,
    w: SyncWorker,
}
fn worker(db: &Arc<Database>, clock: &Arc<Fixed>) -> SyncWorker {
    SyncWorker::new(
        db.clone(),
        clock.clone() as Arc<dyn Clock>,
        WorkerConfig {
            scan_every: Duration::ZERO,
            full_every: Duration::ZERO,
            export_wait: Duration::ZERO,
            ..WorkerConfig::default()
        },
    )
}
fn open_db(vault: &Arc<Vault>, id: &'static str) -> Arc<Database> {
    Arc::new(
        Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(id.to_owned()),
        )
        .unwrap(),
    )
}
impl Node {
    fn new(id: &'static str, clock: &Arc<Fixed>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (vault, recovery) = Vault::create(
            dir.path().join("data"),
            PASSWORD,
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = open_db(&vault, id);
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            w: worker(&db, clock),
            db,
            id,
            clock: clock.clone(),
        }
    }
    fn enable(&self, folder: &Path) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = self.clock.now();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, now)?;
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
        let clock = self.clock.clone();
        let ingest_clock: IngestClock = Arc::new(move || clock.now());
        Ingest::with_clock(self.db.clone(), ingest_clock)
    }
    fn event(&self, index: u32, started: &str, duration: i64) -> Event {
        Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": "lastfm", "device_id": self.id,
            "dedup_key": format!("lastfm:{}-{index}", self.id), "title": format!("Parça {index}"),
            "subtitle": "Örnek Grup", "started_at": started, "duration_s": duration,
            "meta": {"artist": "Örnek Grup"}}))
        .unwrap()
    }
    fn usage(&self, name: &str, seconds: i64) -> UsageHour {
        UsageHour::from_value(&json!({"hour": HOUR, "kind": "app", "name": name,
            "seconds": seconds, "device_id": self.id}))
        .unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }
    fn texts(&self, sql: &str) -> Vec<String> {
        self.db
            .read(|c| c.all(sql, [], |r| r.get::<_, String>(0)))
            .unwrap()
    }
    fn lastfm(&self) -> i64 {
        self.count("events WHERE source = 'lastfm'")
    }
    fn aw_seconds(&self, device: &str) -> i64 {
        self.db
            .query_row(
                "SELECT COALESCE(SUM(seconds), 0) FROM usage_hours WHERE device_id = ?",
                [device],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn tick(&mut self) -> TickReport {
        self.w.tick()
    }
    /// A restarted process: the worker and the database handle are rebuilt from disk.
    fn restart(&mut self) {
        self.w = worker(&self.db, &self.clock); // drops the old worker's handle
        self.db.close();
        self.db = open_db(&self.vault, self.id);
        self.w = worker(&self.db, &self.clock);
    }
    /// What the receiver visibly holds: data counts and per-author applied heads.
    fn fingerprint(&self) -> Vec<String> {
        let mut out = vec![
            self.count("events").to_string(),
            self.count("usage_hours").to_string(),
            self.count("sync_operations").to_string(),
            self.count("sync_purge_fences").to_string(),
        ];
        out.extend(
            self.texts("SELECT author || ':' || applied_seq FROM sync_peer_state ORDER BY author"),
        );
        out
    }
}

/// A file image of the vault as a killed process would leave it: the committed database
/// pages and the write-ahead log exactly as they are on disk right now (the `-shm` index is
/// rebuilt by SQLite), copied while a transaction may still be open.
fn crash_image(node: &Node) -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("data");
    fs::create_dir_all(&dst).unwrap();
    for entry in fs::read_dir(node.vault.data_dir()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with("-shm") || !entry.file_type().unwrap().is_file() {
            continue;
        }
        fs::copy(entry.path(), dst.join(&name)).unwrap();
    }
    let vault = Vault::open(&dst).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let id = node.id;
    let db = Arc::new(
        Database::open_with(vault.clone(), dst.join("kapi.db"), &move || {
            Ok(id.to_owned())
        })
        .unwrap(),
    );
    // Keep the vault alive as long as the database.
    std::mem::forget(vault);
    (dir, db)
}
fn count_in(db: &Database, sql: &str) -> i64 {
    db.query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
        .unwrap()
}

// ---- pairing and the lab ------------------------------------------------------------------------

fn pair(owner: &Node, joiner: &Node) {
    let now = owner.clock.now();
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        "Cihaz",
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

struct Lab {
    folder: tempfile::TempDir,
    clock: Arc<Fixed>,
    a: Node,
    b: Node,
    s: Node,
}
impl Lab {
    fn new() -> Self {
        let clock = Fixed::new("2026-11-18T09:30:00Z");
        let folder = tempfile::tempdir().unwrap();
        let (a, b, s) = (
            Node::new(A, &clock),
            Node::new(B, &clock),
            Node::new(S, &clock),
        );
        a.enable(folder.path());
        pair(&a, &b);
        pair(&a, &s);
        b.set_folder(folder.path());
        s.set_folder(folder.path());
        let mut lab = Self {
            folder,
            clock,
            a,
            b,
            s,
        };
        lab.settle(4);
        lab
    }
    fn path(&self) -> &Path {
        self.folder.path()
    }
    fn round(&mut self) -> [TickReport; 3] {
        self.clock.advance(10);
        [self.a.tick(), self.b.tick(), self.s.tick()]
    }
    fn settle(&mut self, rounds: usize) {
        for _ in 0..rounds {
            for report in self.round() {
                assert_eq!(report.error, None, "{report:?}");
            }
        }
    }
}

fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, ext, out);
            } else if path.extension().is_some_and(|e| e == ext) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, ext, &mut out);
    out.sort_by_key(|p| p.file_name().map(|n| n.to_owned()));
    out
}
fn packets(folder: &Path, device: &str) -> Vec<PathBuf> {
    files(&folder.join(device), "packet")
}
fn hold(path: &Path) -> PathBuf {
    let held = path.with_extension("hold");
    fs::rename(path, &held).unwrap();
    held
}

// =================================================================================================
// §11 row 9 and the per-device ActivityWatch fix (sync-wiring open item 2)
// =================================================================================================

#[test]
fn aw_each_device_owns_its_own_source_and_b_usage_reaches_a_and_s_once() {
    let mut lab = Lab::new();
    // Control chain: three AW sources, one per device, each owned by its device.
    for node in [&lab.a, &lab.b, &lab.s] {
        let owners = node.texts(
            "SELECT owner_device_id FROM sync_source_versions WHERE source = 'activitywatch' \
             ORDER BY owner_device_id",
        );
        assert_eq!(owners, [A, B, S], "{}", node.id);
        // The joiner keeps its local AW collector ownership (reconcile never touches AW).
        assert_eq!(
            node.texts("SELECT owner FROM source_owners WHERE source = 'activitywatch'"),
            [node.id]
        );
    }
    // B's own AW baseline was started from the chain; its worker finishes it.
    assert_eq!(lab.b.count("sync_baseline WHERE final_head IS NULL"), 0);

    lab.b
        .ingest()
        .upsert_usage(&[lab.b.usage("firefox", 120), lab.b.usage("code", 60)])
        .unwrap();
    lab.a
        .ingest()
        .upsert_usage(&[lab.a.usage("terminal", 30)])
        .unwrap();
    lab.settle(4);
    for node in [&lab.a, &lab.s] {
        assert_eq!(node.aw_seconds(B), 180, "B's usage on {}", node.id);
    }
    for node in [&lab.b, &lab.s] {
        assert_eq!(node.aw_seconds(A), 30, "A's usage on {}", node.id);
    }
    // The total per device never multiplies, however often everything runs again.
    lab.b
        .ingest()
        .upsert_usage(&[lab.b.usage("firefox", 150)])
        .unwrap();
    lab.settle(6);
    for node in [&lab.a, &lab.s] {
        assert_eq!(node.aw_seconds(B), 210, "{}", node.id);
        assert_eq!(node.count("usage_hours WHERE device_id = 'x'"), 0);
    }
    // The control chain stays at one grant revision per device: nothing re-granted.
    let revisions = lab.a.count("sync_controls");
    lab.settle(3);
    assert_eq!(lab.a.count("sync_controls"), revisions);
}

// =================================================================================================
// K35: the watch list travels as `follow.set` records
// =================================================================================================

fn follow_state(node: &Node, kind: kapi_store::follows::Kind, id: i64) -> Option<String> {
    let list = node.db.read(kapi_store::follows::load).unwrap();
    list.get(kind, id).map(|e| e.state.name().to_owned())
}

#[test]
fn k35_a_follow_made_on_one_device_reaches_the_others_and_conflicts_resolve_the_same_everywhere() {
    use kapi_store::follows::{self, Kind};
    let mut lab = Lab::new();
    // A follows a show and a movie (with a title), B follows another show
    let now = lab.clock.now().timestamp();
    lab.a
        .db
        .transaction(|c| {
            follows::put(c, Kind::Show, 100, Some("Dizi Yüz"), &now)?;
            follows::put(c, Kind::Movie, 200, None, &now)
        })
        .unwrap();
    lab.clock.advance(1);
    let now = lab.clock.now().timestamp();
    lab.b
        .db
        .transaction(|c| follows::put(c, Kind::Show, 300, None, &now))
        .unwrap();
    lab.settle(6);
    for node in [&lab.a, &lab.b, &lab.s] {
        let list = node.db.read(follows::load).unwrap();
        assert_eq!(list.followed().len(), 3, "device {}", node.id);
        assert_eq!(
            list.get(Kind::Show, 100).unwrap().title.as_deref(),
            Some("Dizi Yüz")
        );
        assert_eq!(list.get(Kind::Show, 100).unwrap().by, A);
    }
    // an applied record is not queued again: A's outbox holds only what A wrote
    assert_eq!(
        lab.b.count("sync_outbox WHERE type = 'follow.set'"),
        0,
        "B's own record was acknowledged and released, nothing was echoed"
    );

    // concurrent changes while nobody has synced: A and B both drop show 100 and movie 200,
    // B later than A; the later writer's record is the one every device ends up holding
    lab.clock.advance(5);
    let t1 = lab.clock.now().timestamp();
    lab.a
        .db
        .transaction(|c| {
            follows::delete(c, Kind::Show, 100, &t1)?;
            follows::delete(c, Kind::Movie, 200, &t1)
        })
        .unwrap();
    lab.clock.advance(5);
    let t2 = lab.clock.now().timestamp();
    lab.b
        .db
        .transaction(|c| {
            follows::delete(c, Kind::Show, 100, &t2)?;
            follows::delete(c, Kind::Movie, 200, &t2)
        })
        .unwrap();
    lab.settle(8);
    for node in [&lab.a, &lab.b, &lab.s] {
        let list = node.db.read(follows::load).unwrap();
        assert!(list.is_muted(Kind::Show, 100), "{}", node.id);
        assert_eq!(list.raw(Kind::Show, 100).unwrap().by, B, "{}", node.id);
        assert_eq!(list.raw(Kind::Show, 100).unwrap().changed_at, t2);
        assert_eq!(follow_state(node, Kind::Movie, 200), None, "{}", node.id);
        // the tombstone of the movie is there, hidden
        assert_eq!(
            list.raw(Kind::Movie, 200).unwrap().state,
            follows::State::Removed
        );
    }
    // S follows the dropped show again, later than both: it comes back everywhere
    lab.clock.advance(5);
    let t3 = lab.clock.now().timestamp();
    lab.s
        .db
        .transaction(|c| follows::put(c, Kind::Show, 100, None, &t3))
        .unwrap();
    lab.settle(6);
    for node in [&lab.a, &lab.b, &lab.s] {
        assert_eq!(
            follow_state(node, Kind::Show, 100).as_deref(),
            Some("follow"),
            "{}",
            node.id
        );
    }
}

#[test]
fn an_owner_grants_the_missing_aw_source_to_devices_admitted_before_the_fix() {
    let clock = Fixed::new("2026-11-18T09:30:00Z");
    let folder = tempfile::tempdir().unwrap();
    let mut a = Node::new(A, &clock);
    a.enable(folder.path());
    // A device admitted the old way: active, but with no AW source of its own.
    let legacy = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
    let now = clock.now();
    a.db.transaction(|c| {
        control::owner_commit(
            c,
            vec![Change {
                id: new_change_id().unwrap(),
                body: ChangeBody::Admit {
                    device_id: legacy.to_owned(),
                    sign_pk: kapi_crypto::signing_public_key(&Key::random().unwrap()),
                    kx_pk: kapi_crypto::kx_public_key(&Key::random().unwrap()),
                    kx_pq_pk: *kapi_crypto::pq::MlKemKeypair::generate()
                        .unwrap()
                        .public_key(),
                    role: Role::Desktop,
                },
            }],
            now,
        )
    })
    .unwrap();
    assert_eq!(
        a.db.read(control::devices_without_activitywatch).unwrap(),
        [legacy]
    );
    let revision = a.count("sync_controls");
    // One worker round grants it, in one new revision, and publishes that revision.
    let report = a.tick();
    assert_eq!(report.error, None, "{report:?}");
    assert!(a
        .db
        .read(control::devices_without_activitywatch)
        .unwrap()
        .is_empty());
    assert_eq!(a.count("sync_controls"), revision + 1);
    assert_eq!(
        a.texts("SELECT owner_device_id FROM sync_source_versions WHERE source = 'activitywatch' ORDER BY 1"),
        [A, legacy]
    );
    for _ in 0..3 {
        assert_eq!(a.tick().error, None);
    }
    assert_eq!(a.count("sync_controls"), revision + 1, "idempotent");
    assert!(folder
        .path()
        .join(A)
        .join("control")
        .join(format!("{:016}.control", revision + 1))
        .is_file());
}

// =================================================================================================
// §11 rows 1-3: offline authors, retry/lost ACK/restart, replay and old folder restore
// =================================================================================================

#[test]
fn row01_offline_authors_arrive_in_another_order_gap_then_progress_by_itself() {
    let mut lab = Lab::new();
    let base = lab.s.lastfm();
    // A and B collect while S is offline (S does not tick). A produces two packets.
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30), lab.a.event(2, DAY, 30)])
        .unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(3, DAY, 30)])
        .unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    lab.b
        .ingest()
        .upsert_usage(&[lab.b.usage("firefox", 90)])
        .unwrap();
    lab.clock.advance(10);
    lab.b.tick();
    // The files reach S in another order: B's first, A's newest before A's older one.
    let a_files = packets(lab.path(), A);
    let (older, newer) = (&a_files[a_files.len() - 2], &a_files[a_files.len() - 1]);
    let held = hold(older);
    let report = lab.s.tick();
    assert_eq!(report.error, None);
    assert_eq!(
        report.applied, 1,
        "only B's packet applies; A's newer one is parked as a GAP"
    );
    assert_eq!(lab.s.lastfm(), base, "nothing of A past the gap is applied");
    assert_eq!(
        lab.s.aw_seconds(B),
        90,
        "B's chain is independent of A's gap"
    );
    assert!(newer.exists());
    // The missing file arrives: the gap closes on its own, every author in sequence.
    fs::rename(&held, older).unwrap();
    for _ in 0..3 {
        lab.clock.advance(10);
        assert_eq!(lab.s.tick().error, None);
    }
    assert_eq!(lab.s.lastfm(), base + 3);
    assert_eq!(lab.s.count("sync_pending"), 0);
    lab.settle(4);
    assert_eq!(lab.s.lastfm(), base + 3, "applied once");
    assert_eq!(lab.s.aw_seconds(B), 90, "AW totals do not multiply");
    assert_eq!(lab.a.aw_seconds(B), 90);
}

#[test]
fn row02_lost_ack_and_restart_keep_the_same_bytes_and_apply_once() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.settle(4);
    let before_files: Vec<(PathBuf, Vec<u8>)> = packets(lab.path(), A)
        .into_iter()
        .map(|p| {
            let bytes = fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect();
    let before = lab.s.fingerprint();
    let ack = lab.path().join(S).join("receipts").join(format!("{A}.ack"));
    assert!(ack.is_file());
    let received = lab
        .a
        .count("sync_receipts WHERE receiver = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc'");
    // The ACK is lost, then both processes restart.
    fs::remove_file(&ack).unwrap();
    lab.a.restart();
    lab.s.restart();
    lab.settle(3);
    assert!(ack.is_file(), "the signed ACK is written again");
    for (path, bytes) in &before_files {
        assert_eq!(&fs::read(path).unwrap(), bytes, "same bytes, same hash");
    }
    assert_eq!(
        lab.s.fingerprint(),
        before,
        "one apply, same seq and cursor"
    );
    assert_eq!(
        lab.a
            .count("sync_receipts WHERE receiver = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc'"),
        received
    );
    assert_eq!(lab.s.lastfm(), 1);
}

#[test]
fn row03_old_folder_restore_replay_and_a_clock_going_back_never_lower_the_head() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.settle(3);
    // A snapshot of the folder files now, new data in the next month afterwards.
    let snapshot: Vec<(PathBuf, Vec<u8>)> = ["packet", "ack", "control"]
        .iter()
        .flat_map(|e| files(lab.path(), e))
        .map(|p| {
            let bytes = fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect();
    lab.clock.set("2026-12-03T10:00:00Z");
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(2, "2026-12-03T09:00:00Z", 30)])
        .unwrap();
    lab.settle(3);
    assert_eq!(lab.s.lastfm(), 2);
    let head = lab.s.fingerprint();
    // The old folder comes back (a stale cloud restore): newer files vanish, old ones return.
    for ext in ["packet", "ack", "control"] {
        for path in files(lab.path(), ext) {
            fs::remove_file(path).unwrap();
        }
    }
    for (path, bytes) in &snapshot {
        fs::write(path, bytes).unwrap();
    }
    lab.settle(4);
    assert_eq!(lab.s.fingerprint(), head, "the durable head never drops");
    assert_eq!(lab.s.lastfm(), 2);
    // A republishes what the restore removed, from its own database bytes.
    let december: Vec<_> = packets(lab.path(), A)
        .into_iter()
        .filter(|p| p.to_string_lossy().contains("2026-12"))
        .collect();
    assert!(!december.is_empty(), "republished from the DB");
    // The wall clock jumps back to November: the higher sequence is found in the old month.
    lab.clock.set("2026-11-20T10:00:00Z");
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(3, "2026-11-20T09:00:00Z", 30)])
        .unwrap();
    lab.settle(4);
    assert_eq!(lab.s.lastfm(), 3, "applied although created_at went back");
    let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
    let old_max = snapshot
        .iter()
        .filter(|(p, _)| p.extension().is_some_and(|e| e == "packet"))
        .filter(|(p, _)| p.to_string_lossy().contains(&format!("/{A}/")))
        .map(|(p, _)| name(p))
        .max()
        .unwrap();
    let newest = packets(lab.path(), A);
    assert!(
        newest
            .iter()
            .any(|p| p.to_string_lossy().contains("2026-11") && name(p) > old_max),
        "the higher sequence lives in the old month"
    );
}

// =================================================================================================
// §11 rows 4-7: tamper, impersonation, restored database, junk files
// =================================================================================================

#[test]
fn row04_tampered_packets_change_nothing_and_the_canonical_file_applies_later() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    let path = packets(lab.path(), A).pop().unwrap();
    let good = fs::read(&path).unwrap();
    let before = lab.s.fingerprint();
    let mut variants: Vec<Vec<u8>> = Vec::new();
    for at in [
        0,
        5,
        12,
        good.len() / 3,
        good.len() / 2,
        good.len() - 20,
        good.len() - 1,
    ] {
        let mut bad = good.clone();
        bad[at] ^= 0x01;
        variants.push(bad);
    }
    let mut trailing = good.clone();
    trailing.push(0);
    variants.push(trailing);
    variants.push(good[..good.len() - 7].to_vec());
    for bad in &variants {
        fs::write(&path, bad).unwrap();
        lab.clock.advance(10);
        lab.s.tick();
        assert_eq!(
            lab.s.fingerprint(),
            before,
            "no data, staging or head moved"
        );
        assert_eq!(lab.s.lastfm(), 0);
    }
    fs::write(&path, &good).unwrap();
    for _ in 0..2 {
        lab.clock.advance(10);
        lab.s.tick();
    }
    assert_eq!(lab.s.lastfm(), 1);
}

#[test]
fn row05_b_cannot_pose_as_a_and_a_copied_packet_is_refused() {
    let mut lab = Lab::new();
    lab.b
        .ingest()
        .upsert_usage(&[lab.b.usage("firefox", 40)])
        .unwrap();
    lab.clock.advance(10);
    lab.b.tick();
    let b_packet = packets(lab.path(), B).pop().unwrap();
    // B's validly signed packet placed under A's directory (A's name for the next seq).
    let next = packets(lab.path(), A).len();
    let _ = next;
    let a_dir = packets(lab.path(), A).pop().unwrap();
    let forged = a_dir.parent().unwrap().join(b_packet.file_name().unwrap());
    fs::copy(&b_packet, &forged).unwrap();
    let before = lab.s.fingerprint();
    for _ in 0..2 {
        lab.clock.advance(10);
        lab.s.tick();
    }
    // S applies B's own file once (usage 40), the forged copy under A adds nothing.
    assert_eq!(lab.s.aw_seconds(B), 40);
    assert_eq!(lab.s.aw_seconds(A), 0);
    let after = lab.s.fingerprint();
    let of_a = |v: &[String]| {
        v.iter()
            .filter(|l| l.starts_with(A))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of_a(&after),
        of_a(&before),
        "A's chain head is untouched by the forgery"
    );
    assert_eq!(
        lab.s.texts("SELECT author FROM sync_peer_state WHERE author = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' AND applied_seq > 1000000"),
        Vec::<String>::new()
    );
    // The own-source rule for put/purge/handoff of a foreign source_id is enforced by the
    // importer: tests/import.rs `impersonation_and_foreign_sources_are_rejected_without_a_trace`.
}

#[test]
fn row06_a_restored_database_backup_stops_production_and_changes_no_published_file() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.settle(2);
    // A backup of A's vault, then A moves on and publishes more.
    let (_keep, backup) = crash_image(&lab.a);
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(2, DAY, 30)])
        .unwrap();
    lab.settle(3);
    assert_eq!(lab.s.lastfm(), 2);
    let published: Vec<(PathBuf, Vec<u8>)> = packets(lab.path(), A)
        .into_iter()
        .map(|p| {
            let b = fs::read(&p).unwrap();
            (p, b)
        })
        .collect();
    let s_before = lab.s.fingerprint();
    // The restored copy (same device, older state) is started in A's place and collects.
    let clock = lab.clock.clone();
    lab.a.w = worker(&lab.a.db, &clock); // release A's folder lock first
    lab.a.db.close();
    let mut restored = SyncWorker::new(
        backup.clone(),
        clock.clone() as Arc<dyn Clock>,
        WorkerConfig {
            scan_every: Duration::ZERO,
            full_every: Duration::ZERO,
            export_wait: Duration::ZERO,
            ..WorkerConfig::default()
        },
    );
    let ingest = {
        let c = clock.clone();
        Ingest::with_clock(backup.clone(), Arc::new(move || c.now()) as IngestClock)
    };
    let ev = Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "listen", "source": "lastfm", "device_id": A, "dedup_key": "lastfm:other",
        "title": "Başka", "subtitle": "x", "started_at": DAY, "duration_s": 5,
        "meta": {"artist": "x"}}))
    .unwrap();
    ingest.submit_events(&[ev]).unwrap();
    backup
        .transaction(|c| sync_state::set_folder(c, lab.folder.path().to_str().unwrap()))
        .unwrap();
    let mut errors = 0;
    for _ in 0..3 {
        clock.advance(10);
        if restored.tick().error.is_some() {
            errors += 1;
        }
        lab.s.tick();
    }
    assert!(
        errors >= 1,
        "the behind-the-chain database stops production"
    );
    for (path, bytes) in &published {
        assert_eq!(&fs::read(path).unwrap(), bytes, "published file untouched");
    }
    assert_eq!(
        lab.s.fingerprint(),
        s_before,
        "S never sees the divergent history"
    );
}

#[test]
fn row07_conflict_copies_tmp_sockets_and_symlinks_have_no_effect() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    let canonical = packets(lab.path(), A).pop().unwrap();
    let good = fs::read(&canonical).unwrap();
    let dir = canonical.parent().unwrap().to_owned();
    let name = canonical
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let before = lab.s.fingerprint();
    // Move the canonical file away; only junk stays at/near its place.
    fs::remove_file(&canonical).unwrap();
    fs::write(dir.join(format!("{name} (conflicted copy)")), &good).unwrap();
    fs::write(dir.join(format!("{name}.tmp")), &good).unwrap();
    fs::write(dir.join(format!(".{name}.tmp")), &good[..good.len() / 2]).unwrap();
    std::os::unix::fs::symlink("/nonexistent-synthetic", &canonical).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(
        dir.join("0000000000000099-0000000000000099.packet"),
    )
    .unwrap();
    for _ in 0..3 {
        lab.clock.advance(10);
        lab.s.tick();
    }
    assert_eq!(lab.s.fingerprint(), before, "no side effect");
    assert_eq!(lab.s.lastfm(), 0);
    assert!(
        !lab.path()
            .join(S)
            .join("receipts")
            .join(format!("{A}.ack"))
            .exists()
            || lab.s.lastfm() == 0
    );
    // The canonical file comes back: the very same packet applies.
    fs::remove_file(&canonical).unwrap();
    fs::write(&canonical, &good).unwrap();
    for _ in 0..3 {
        lab.clock.advance(10);
        lab.s.tick();
    }
    assert_eq!(lab.s.lastfm(), 1);
}

// =================================================================================================
// §11 row 12: purge, control purge fast path (sync-wiring open item 1)
// =================================================================================================

#[test]
fn row12_a_control_purge_deletes_without_waiting_for_the_sequence_gap() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[
            lab.a.event(1, "2026-11-05T09:00:00Z", 30),
            lab.a.event(2, DAY, 30),
        ])
        .unwrap();
    lab.settle(3);
    assert_eq!(lab.s.lastfm(), 2);
    // A newer record (packet X1), then the owner's purge (control revision + packet X2).
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(3, DAY, 30)])
        .unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    lab.a.ingest().delete_source_data("lastfm").unwrap();
    lab.clock.advance(10);
    lab.a.tick();
    let files = packets(lab.path(), A);
    let x1 = &files[files.len() - 2];
    let _held = hold(x1);
    // S receives the control revision and X2, but X1 is missing: a GAP for the data stream.
    let mut purged = 0;
    for _ in 0..3 {
        lab.clock.advance(10);
        let report = lab.s.tick();
        assert_eq!(report.error, None, "{report:?}");
        purged += report.control_purges;
    }
    assert!(
        purged >= 1,
        "the control chain purge ran ahead of the stream"
    );
    assert_eq!(lab.s.lastfm(), 0, "deleted without waiting");
    assert_eq!(lab.s.count("sync_purge_fences"), 1);
    // The gap closes later: the old-epoch record cannot revive the data; the purge record
    // is a no-op.
    fs::rename(&_held, x1).unwrap();
    lab.settle(4);
    assert_eq!(lab.s.lastfm(), 0);
    assert_eq!(lab.a.lastfm(), 0);
    assert_eq!(lab.s.count("sync_purge_fences"), 1);
    assert_eq!(lab.s.count("sync_pending"), 0);
    // New data of the new epoch flows again.
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(9, "2026-11-18T10:30:00Z", 30)])
        .unwrap();
    lab.settle(4);
    assert_eq!(lab.s.lastfm(), 1);
}

// =================================================================================================
// §11 rows 17/18: pairing crash (h), revoke + rotation end to end
// =================================================================================================

#[test]
fn crash_h_owner_restart_between_pair_consumption_and_complete_delivery() {
    let clock = Fixed::new("2026-11-18T09:30:00Z");
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (Node::new(A, &clock), Node::new(B, &clock));
    a.enable(folder.path());
    let now = clock.now();
    let invite = pairing::owner_create_invite(&a.db, now).unwrap();
    let started =
        pairing::join_begin(&b.db, &invite.text, &invite.owner_fingerprint, "Cihaz", now).unwrap();
    let info = pairing::owner_open_request(&a.db, &started.request, now).unwrap();
    let offer =
        pairing::owner_approve(&a.db, &info.pair_id, &started.sign_fingerprint, true, now).unwrap();
    let confirm = pairing::join_confirm(&b.db, &offer, now).unwrap();
    let done = pairing::owner_finalize(&a.db, &confirm, now).unwrap();
    // The process dies after the invite was consumed and before `complete` was delivered.
    let (_keep, restarted) = crash_image(&a);
    assert_eq!(count_in(&restarted, "sync_devices"), 2, "admitted durably");
    assert_eq!(b.count("sync_devices"), 0, "the joiner has no key yet");
    // The same confirm after the restart returns the very same complete message.
    let again = pairing::owner_finalize(&restarted, &confirm, now).unwrap();
    assert_eq!(again.complete, done.complete);
    assert_eq!(again.revision, done.revision);
    pairing::join_finish(&b.db, &again.complete, now).unwrap();
    assert_eq!(b.count("sync_devices"), 2);
    // Nothing was admitted twice.
    assert_eq!(count_in(&restarted, "sync_controls"), 2);
}

#[test]
fn row18_revoke_rotation_old_key_device_gets_nothing_and_active_peers_wait_for_the_key() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.settle(3);
    assert_eq!((lab.b.lastfm(), lab.s.lastfm()), (1, 1));
    // The owner revokes B and rotates the key; S has not received the capsule yet.
    let now = lab.clock.now();
    let revocation = lab
        .a
        .db
        .transaction(|c| pairing::revoke_device(c, B, now))
        .unwrap();
    assert_eq!(revocation.new_epoch, 2);
    let capsule = lab
        .a
        .db
        .read(|c| pairing::owner_epoch_capsule(c, S, 2, now))
        .unwrap();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(2, DAY, 30)])
        .unwrap();
    let mut waited_for_key = false;
    for _ in 0..3 {
        lab.clock.advance(10);
        lab.a.tick();
        lab.b.tick();
        let report = lab.s.tick();
        waited_for_key |= report.waits > 0 || report.wait_key;
    }
    assert!(waited_for_key, "S waits for the epoch-2 key");
    assert_eq!(lab.s.lastfm(), 1, "WAIT_KEY: nothing new applied");
    // The key capsule reaches S out of band; epoch-2 data then applies. B never gets it.
    let installed = pairing::install_epoch_capsule(&lab.s.db, &capsule, lab.clock.now()).unwrap();
    assert!(installed.installed);
    for _ in 0..4 {
        lab.clock.advance(10);
        lab.a.tick();
        lab.b.tick();
        lab.s.tick();
    }
    assert_eq!(lab.s.lastfm(), 2);
    assert_eq!(
        lab.b.lastfm(),
        1,
        "the revoked device with the old key gets nothing new"
    );
    // B keeps writing with its old key: S accepts nothing from it.
    let s_before = lab.s.fingerprint();
    lab.b
        .ingest()
        .upsert_usage(&[lab.b.usage("firefox", 55)])
        .unwrap();
    for _ in 0..4 {
        lab.clock.advance(10);
        lab.b.tick();
        lab.s.tick();
    }
    assert_eq!(lab.s.aw_seconds(B), 0);
    assert_eq!(lab.s.fingerprint(), s_before);
}

// =================================================================================================
// Crash injection (a), (b), (c) and (g) with real file images
// =================================================================================================

fn seed_history(node: &Node, count: u32) {
    for chunk in (0..count).collect::<Vec<_>>().chunks(500) {
        let events: Vec<Event> = chunk
            .iter()
            .map(|i| node.event(*i, "2026-11-10T09:00:00Z", 30))
            .collect();
        node.ingest().submit_events(&events).unwrap();
    }
}

#[test]
fn crash_a_b_c_data_outbox_cursor_and_commit_are_atomic_in_real_file_images() {
    let clock = Fixed::new("2026-11-18T09:30:00Z");
    let folder = tempfile::tempdir().unwrap();
    let a = Node::new(A, &clock);
    seed_history(&a, 600);
    a.enable(folder.path());
    let lastfm: String =
        a.db.query_row(
            "SELECT source_id FROM sync_source_versions WHERE source = 'lastfm'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let at = clock.now();

    // (a) data written, outbox not yet / (c) before commit.
    let mut images = Vec::new();
    a.db.transaction(|c| {
        c.execute("UPDATE devices SET name = 'Yeni Ad' WHERE id = ?", [A])?;
        images.push(crash_image(&a)); // a: data written, outbox not
        outbox::append(
            c,
            &NewRecord {
                op_id: "00000000-0000-4000-8000-0000000000a1",
                record_type: "device.rename",
                version: 1,
                source: None,
                payload: br#"{"name":"Yeni Ad"}"#,
                at,
            },
        )?;
        images.push(crash_image(&a)); // c: all written, COMMIT not yet
        Ok(())
    })
    .unwrap();
    images.push(crash_image(&a)); // c: after COMMIT
    let name = |db: &Database| -> String {
        db.query_row("SELECT name FROM devices WHERE id = ?", [A], |r| r.get(0))
            .unwrap()
    };
    for (index, (_dir, db)) in images.iter().enumerate() {
        let after_commit = index == 2;
        assert_eq!(
            count_in(db, "sync_outbox WHERE type = 'device.rename'"),
            i64::from(after_commit),
            "image {index}"
        );
        assert_eq!(
            name(db) == "Yeni Ad",
            after_commit,
            "data and outbox agree: {index}"
        );
    }

    // (b) outbox rows written, cursor moved: both or neither.
    let mut before_commit = None;
    a.db.transaction(|c| {
        let step = baseline_step(c, &lastfm, 256, at)?;
        assert!(matches!(step, BaselineProgress::Continue { .. }));
        before_commit = Some(crash_image(&a));
        Ok(())
    })
    .unwrap();
    let (_dir, image) = before_commit.unwrap();
    let queued = |db: &Database| count_in(db, "sync_outbox WHERE type = 'event.put'");
    assert_eq!(queued(&image), 0, "rows rolled back with the cursor");
    assert_eq!(
        image
            .read(|c| c.all(
                "SELECT cursor FROM sync_baseline WHERE source_id = ?",
                [&lastfm],
                |r| r.get::<_, String>(0)
            ))
            .unwrap(),
        [String::new()]
    );
    // The restarted process resumes from the stored cursor: no gap, no duplicate.
    loop {
        let step = image
            .transaction(|c| baseline_step(c, &lastfm, 256, at))
            .unwrap();
        if matches!(step, BaselineProgress::Done { .. }) {
            break;
        }
    }
    assert_eq!(queued(&image), 600);
    assert_eq!(
        count_in(
            &image,
            "(SELECT DISTINCT op_id FROM sync_outbox WHERE type = 'event.put')"
        ),
        600
    );
    // The original, which committed the first chunk, ends in the same place.
    loop {
        let step =
            a.db.transaction(|c| baseline_step(c, &lastfm, 256, at))
                .unwrap();
        if matches!(step, BaselineProgress::Done { .. }) {
            break;
        }
    }
    assert_eq!(queued(&a.db), 600);
}

#[test]
fn crash_g_release_survives_a_restart_without_a_second_handoff_or_a_collector() {
    let mut lab = Lab::new();
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(1, DAY, 30)])
        .unwrap();
    lab.settle(2);
    lab.a
        .db
        .transaction(|c| {
            c.put_setting_json(
                "source:lastfm:state",
                &json!({"collect_since": "2026-11-01T00:00:00Z", "watermark": 5}),
            )
        })
        .unwrap();
    kapi_store::ownership::release(&lab.a.db, "lastfm", B).unwrap();
    let handoffs = lab.a.count("sync_outbox WHERE type = 'source.handoff'");
    assert_eq!(handoffs, 1);
    // Killed before the root's grant exists: the restarted device has the same closed state.
    let (_keep, image) = crash_image(&lab.a);
    assert_eq!(
        count_in(&image, "sync_outbox WHERE type = 'source.handoff'"),
        1
    );
    assert_eq!(
        image
            .read(|c| c.all(
                "SELECT COALESCE(owner, 'none') FROM source_owners WHERE source = 'lastfm'",
                [],
                |r| r.get::<_, String>(0)
            ))
            .unwrap(),
        ["none"]
    );
    // A second release (a retry after the restart) is refused: one handoff only.
    assert!(kapi_store::ownership::release(&image, "lastfm", S).is_err());
    assert_eq!(
        count_in(&image, "sync_outbox WHERE type = 'source.handoff'"),
        1
    );
    // The released source is closed for A's live collection too.
    let before = lab.a.count("sync_outbox");
    lab.a
        .ingest()
        .submit_events(&[lab.a.event(2, DAY, 30)])
        .unwrap();
    assert_eq!(lab.a.count("sync_outbox"), before);
    lab.settle(3);
}

// =================================================================================================
// §11 row 21: 109,500-event baseline and the 100,000-record outbox limit
// =================================================================================================

#[test]
fn row21_109500_event_baseline_is_bounded_by_the_100000_record_outbox() {
    const EVENTS: u32 = 109_500;
    let clock = Fixed::new("2026-11-18T09:30:00Z");
    let folder = tempfile::tempdir().unwrap();
    let (mut a, mut b) = (Node::new(A, &clock), Node::new(B, &clock));
    seed_history(&a, EVENTS);
    assert_eq!(a.lastfm(), i64::from(EVENTS));
    a.enable(folder.path());
    pair(&a, &b);
    b.set_folder(folder.path());
    // B is an active required receiver but does not run: nothing is acknowledged.
    let mut peak = 0;
    let mut full_seen = false;
    for _ in 0..60 {
        clock.advance(10);
        let report = a.tick();
        peak = peak.max(a.count("sync_outbox"));
        if report.error == Some("SYNC_QUEUE_FULL") {
            full_seen = true;
            break;
        }
    }
    assert!(
        full_seen,
        "the 100,000 record limit is reached and reported as FULL"
    );
    assert!(
        peak <= 100_000,
        "the whole history is never one queue: {peak}"
    );
    assert!(
        a.count("sync_baseline WHERE final_head IS NULL") >= 1,
        "baseline still pending, cursor persisted"
    );
    // B starts: it acknowledges bounded packets, A releases and the baseline continues.
    let mut rounds = 0;
    while (b.lastfm() < i64::from(EVENTS) || a.count("sync_baseline WHERE final_head IS NULL") > 0)
        && rounds < 400
    {
        clock.advance(10);
        let ra = a.tick();
        let rb = b.tick();
        assert!(
            ra.error.is_none() || ra.error == Some("SYNC_QUEUE_FULL"),
            "{ra:?}"
        );
        assert_eq!(rb.error, None, "{rb:?}");
        peak = peak.max(a.count("sync_outbox"));
        rounds += 1;
    }
    assert!(peak <= 100_000);
    assert_eq!(
        b.lastfm(),
        i64::from(EVENTS),
        "every event arrived exactly once (rounds {rounds}, peak {peak})"
    );
    assert_eq!(
        a.count("sync_baseline WHERE final_head IS NULL"),
        0,
        "baseline finished (rounds {rounds})"
    );
    for _ in 0..3 {
        clock.advance(10);
        a.tick();
        b.tick();
    }
    assert_eq!(a.count("sync_outbox"), 0, "ACK released the queue");
}
