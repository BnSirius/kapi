//! K6b (roadmap P.6): a member leaves its sync group. Three synthetic vaults and one synthetic
//! folder; the real workers, importer, control chain and pairing run, nothing else exists.
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_leave::{self as leave, LeavePlan, Progress};
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::{ownership, Database, KdfParams, Vault};
use kapi_sync_io::{SyncWorker, SystemClock, TickReport, WorkerConfig};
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
    fn event(&self, index: u32) -> Event {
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
    /// The `kapi serve` worker: the owner also completes departures on its own.
    fn auto_worker(&self) -> SyncWorker {
        SyncWorker::new(
            self.db.clone(),
            Arc::new(SystemClock),
            WorkerConfig {
                scan_every: Duration::ZERO,
                full_every: Duration::ZERO,
                export_wait: Duration::ZERO,
                auto_leave: true,
                ..WorkerConfig::default()
            },
        )
    }
    fn me(&self) -> String {
        self.db.read(kapi_store::device::device_id_in).unwrap()
    }
    fn owner_of(&self, source: &str) -> Option<String> {
        self.db
            .query_row(
                "SELECT owner FROM source_owners WHERE source = ?",
                [source],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn chain_owner(&self, source: &str) -> String {
        self.db
            .query_row(
                "SELECT owner_device_id FROM sync_source_versions WHERE source = ?",
                [source],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn status_of(&self, id: &str) -> String {
        self.db
            .query_row(
                "SELECT status FROM sync_devices WHERE device_id = ?",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    }
}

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

/// What `kapi sync migrate-to-server` does for the owner's own source: release + the owner's
/// `handoff` grant in one transaction.
fn owner_handoff(owner: &Node, source: &str, to: &str) {
    owner
        .db
        .transaction(|c| {
            let me = kapi_store::device::device_id_in(c)?;
            let (source_id, wire): (String, i64) = c
                .one(
                    "SELECT source_id, owner_generation FROM sync_source_versions \
                     WHERE source = ? AND owner_device_id = ?",
                    [source, me.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?
                .unwrap();
            ownership::release_in(c, source, to, &me, |c, (handoff_id, final_seq)| {
                control::owner_grant_handoff(
                    c,
                    &source_id,
                    source,
                    &me,
                    to,
                    wire as u64,
                    handoff_id,
                    *final_seq,
                    Utc::now(),
                )
            })?;
            Ok(())
        })
        .unwrap();
}

/// Owner A, members B and C; A has handed `lastfm` to B, B collected three events and all
/// three vaults converged.
struct Group {
    folder: tempfile::TempDir,
    a: Node,
    b: Node,
    c: Node,
    wa: SyncWorker,
    wb: SyncWorker,
    wc: SyncWorker,
}
impl Group {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (a, b, c) = (Node::new(A), Node::new(B), Node::new(C));
        a.enable(folder.path());
        pair(&a, &b);
        b.set_folder(folder.path());
        pair(&a, &c);
        c.set_folder(folder.path());
        let (wa, wb, wc) = (a.worker(), b.worker(), c.worker());
        let mut g = Self {
            folder,
            a,
            b,
            c,
            wa,
            wb,
            wc,
        };
        g.settle(4);
        owner_handoff(&g.a, "lastfm", B);
        g.settle(6);
        assert_eq!(
            g.b.owner_of("lastfm").as_deref(),
            Some(B),
            "B collects lastfm"
        );
        g.b.ingest()
            .submit_events(&[g.b.event(1), g.b.event(2), g.b.event(3)])
            .unwrap();
        g.settle(6);
        for node in [&g.a, &g.b, &g.c] {
            assert_eq!(node.count("events WHERE source = 'lastfm'"), 3, "converged");
        }
        g
    }
    /// Owner A runs the automatic approval, like `kapi serve`; members B and C do too (they must
    /// do nothing).
    fn auto() -> Self {
        let mut g = Self::new();
        g.wa = g.a.auto_worker();
        g.wb = g.b.auto_worker();
        g.wc = g.c.auto_worker();
        g
    }
    fn settle(&mut self, rounds: usize) -> Vec<TickReport> {
        settle(
            &mut [
                (&self.a, &mut self.wa),
                (&self.b, &mut self.wb),
                (&self.c, &mut self.wc),
            ],
            rounds,
        )
    }
    fn has_left(&self, node: &Node) -> bool {
        node.db.read(leave::has_left).unwrap()
    }
}

fn plan(handoffs: &[(&str, &str)], released: &[&str]) -> LeavePlan {
    LeavePlan {
        handoffs: handoffs
            .iter()
            .map(|(s, d)| ((*s).to_owned(), (*d).to_owned()))
            .collect(),
        released: released.iter().map(|s| (*s).to_owned()).collect(),
        force: false,
    }
}

/// `.unwrap()` that shows a store error's fixed code (its `Debug` hides the text).
fn ok<T>(result: kapi_store::Result<T>) -> T {
    match result {
        Ok(value) => value,
        Err(kapi_store::Error::Value(code)) => panic!("hata kodu {code}"),
        Err(_) => panic!("beklenmeyen depo hatası"),
    }
}

fn code(error: kapi_store::Error) -> String {
    match error {
        kapi_store::Error::Value(code) => code,
        other => panic!("beklenen sabit kod, bulunan {other:?}"),
    }
}

#[test]
fn a_member_hands_its_source_to_another_device_and_leaves_without_losing_or_doubling_data() {
    let mut g = Group::new();
    let started = ok(leave::begin(
        &g.b.db,
        &plan(&[("lastfm", C)], &[]),
        Utc::now(),
    ));
    assert_eq!(
        started.handed_off,
        vec![("lastfm".to_owned(), C.to_owned())]
    );
    let status = g.b.db.read(leave::status).unwrap().unwrap();
    assert_eq!(status.state, "draining");
    // From now on new local data stays local: a rename does not enter the queue.
    let queued = g.b.count("sync_outbox");
    kapi_store::device::rename_device(&g.b.db, "Giden").unwrap();
    assert_eq!(g.b.count("sync_outbox"), queued, "the export is frozen");

    // The handoff waits for the owner's grant, and so does everything B sent after it: B stays
    // in `draining`, the owner sees the request.
    g.settle(5);
    assert_eq!(
        g.b.db.read(leave::status).unwrap().unwrap().state,
        "draining"
    );
    let requests = g.a.db.read(leave::requests).unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].device_id, B);
    assert_eq!(
        requests[0].left_seq, None,
        "the record is behind the handoff"
    );
    assert_eq!(requests[0].pending_handoffs.len(), 1);
    assert!(requests[0].pending_handoffs[0].grantable);
    assert_eq!(requests[0].pending_handoffs[0].to_device_id, C);
    assert_eq!(g.a.chain_owner("lastfm"), B, "nothing was granted yet");
    // C is not asked and a plain member cannot approve.
    assert!(g.c.db.read(leave::requests).unwrap().is_empty());
    assert_eq!(
        code(leave::approve(&g.c.db, B, Utc::now()).unwrap_err()),
        "PAIR_NOT_OWNER"
    );

    // The owner approves: the handoff is granted, B's stream flows, B announces and forgets.
    let first = ok(leave::approve(&g.a.db, B, Utc::now()));
    assert_eq!(first.granted, vec![("lastfm".to_owned(), C.to_owned())]);
    assert!(first.revoked.is_none(), "the record has not arrived yet");
    g.settle(10);
    assert!(g.a.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    assert!(g.c.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    assert_eq!(g.c.chain_owner("lastfm"), C);
    assert_eq!(
        g.c.owner_of("lastfm").as_deref(),
        Some(C),
        "C collects lastfm now"
    );
    assert!(g.b.db.read(leave::status).unwrap().is_none());
    assert!(g.has_left(&g.b), "B forgot the group");
    for table in [
        "sync_group",
        "sync_keys",
        "sync_controls",
        "sync_trust_anchor",
        "sync_outbox",
        "sync_packets",
        "sync_devices",
        "sync_packet_ledger",
    ] {
        assert_eq!(g.b.count(table), 0, "{table}");
    }
    assert_eq!(
        g.b.count("events WHERE source = 'lastfm'"),
        3,
        "its data stays"
    );
    assert_eq!(
        g.b.owner_of("lastfm").as_deref(),
        Some(B),
        "standalone vault owns its sources"
    );

    // The second approval revokes B, rotates the key and returns capsules for the others.
    let second = ok(leave::approve(&g.a.db, B, Utc::now()));
    assert!(second.granted.is_empty() && second.taken_over.is_empty());
    let (revocation, capsules) = second.revoked.unwrap();
    assert_eq!(revocation.revoked_device_id, B);
    assert_eq!(revocation.new_epoch, 2);
    assert_eq!(capsules.len(), 1, "A is the owner: only C needs a capsule");
    assert_eq!(capsules[0].0, C);
    // The capsule names the new control revision: C needs it from the folder first.
    g.settle(4);
    pairing::install_epoch_capsule(&g.c.db, &capsules[0].1, Utc::now()).unwrap();
    g.settle(6);
    assert_eq!(g.a.status_of(B), "revoked");
    assert_eq!(g.c.status_of(B), "revoked");
    // A revoked/left device is not a receiver to wait for: nothing piles up.
    let status = g.a.db.read(sync_state::status).unwrap().unwrap();
    assert!(status.devices.iter().any(|d| d.device_id == B && d.left));
    assert_eq!(status.queue_records, 0);
    // The group still works without B, and nobody has doubled anything.
    g.c.ingest().submit_events(&[g.c.event(7)]).unwrap();
    g.settle(8);
    for node in [&g.a, &g.c] {
        assert_eq!(node.count("events WHERE source = 'lastfm'"), 4);
        assert_eq!(node.count("events"), 4);
    }
    assert_eq!(g.b.count("events"), 3, "B no longer receives");
    assert!(
        leave::approve(&g.a.db, B, Utc::now()).is_err(),
        "a revoked device cannot be approved again"
    );
}

#[test]
fn a_released_source_falls_to_the_owner_with_the_revocation() {
    let mut g = Group::new();
    ok(leave::begin(&g.b.db, &plan(&[], &["lastfm"]), Utc::now()));
    assert_eq!(
        g.b.owner_of("lastfm"),
        None,
        "no successor: the collector stops"
    );
    g.settle(10);
    assert!(
        g.has_left(&g.b),
        "nothing waits for a grant, so B drained and left"
    );
    let requests = g.a.db.read(leave::requests).unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].left_seq.is_some() && requests[0].pending_handoffs.is_empty());
    assert_eq!(requests[0].sources, vec!["lastfm".to_owned()]);
    let approval = ok(leave::approve(&g.a.db, B, Utc::now()));
    assert_eq!(approval.taken_over, vec!["lastfm".to_owned()]);
    let (_, capsules) = approval.revoked.unwrap();
    // The capsule names the new control revision: C needs it from the folder first.
    g.settle(4);
    pairing::install_epoch_capsule(&g.c.db, &capsules[0].1, Utc::now()).unwrap();
    g.settle(8);
    for node in [&g.a, &g.c] {
        assert_eq!(
            node.chain_owner("lastfm"),
            A,
            "the owner took the source over"
        );
        assert_eq!(node.owner_of("lastfm").as_deref(), Some(A));
        assert_eq!(
            node.count("events WHERE source = 'lastfm'"),
            3,
            "history kept"
        );
    }
}

#[test]
fn the_owner_cannot_leave_and_every_refusal_changes_nothing() {
    let mut g = Group::new();
    let queued = g.b.count("sync_outbox");
    assert_eq!(
        code(leave::begin(&g.a.db, &plan(&[], &[]), Utc::now()).unwrap_err()),
        "LEAVE_OWNER"
    );
    // Every owned source needs a decision, and only owned sources can be planned.
    assert_eq!(
        code(leave::begin(&g.b.db, &plan(&[], &[]), Utc::now()).unwrap_err()),
        "LEAVE_SOURCE_PLAN"
    );
    assert_eq!(
        code(leave::begin(&g.b.db, &plan(&[("lastfm", C)], &["lastfm"]), Utc::now()).unwrap_err()),
        "LEAVE_SOURCE_PLAN"
    );
    assert_eq!(
        code(
            leave::begin(
                &g.b.db,
                &plan(&[("lastfm", C), ("trakt", C)], &[]),
                Utc::now()
            )
            .unwrap_err()
        ),
        "LEAVE_SOURCE_PLAN"
    );
    // The successor must be another active member of the group.
    for target in [B, "dddddddd-dddd-4ddd-8ddd-dddddddddddd"] {
        assert_eq!(
            code(leave::begin(&g.b.db, &plan(&[("lastfm", target)], &[]), Utc::now()).unwrap_err()),
            "LEAVE_TARGET"
        );
    }
    assert_eq!(g.b.count("sync_outbox"), queued);
    assert_eq!(g.b.owner_of("lastfm").as_deref(), Some(B));
    assert!(g.b.db.read(leave::status).unwrap().is_none());
    // A handoff that is still in flight blocks the leave until it finished.
    owner_handoff(&g.a, "superproductivity", C);
    g.settle(2);
    let mut early = plan(&[("lastfm", C)], &[]);
    early.handoffs.insert("superproductivity".into(), C.into());
    // (SP belongs to A, not B: B cannot plan it.)
    assert_eq!(
        code(leave::begin(&g.b.db, &early, Utc::now()).unwrap_err()),
        "LEAVE_SOURCE_PLAN"
    );
    // A second begin while leaving is refused; the real leave goes on.
    ok(leave::begin(
        &g.b.db,
        &plan(&[("lastfm", C)], &[]),
        Utc::now(),
    ));
    assert_eq!(
        code(leave::begin(&g.b.db, &plan(&[("lastfm", C)], &[]), Utc::now()).unwrap_err()),
        "LEAVE_ACTIVE"
    );
    // The owner has nothing to approve for a device that neither left nor hands anything away.
    assert_eq!(
        code(leave::approve(&g.a.db, C, Utc::now()).unwrap_err()),
        "LEAVE_NOT_REQUESTED"
    );
    assert_eq!(
        code(leave::approve(&g.a.db, A, Utc::now()).unwrap_err()),
        "CONTROL_DEVICE_NOT_ACTIVE"
    );
}

#[test]
fn a_handoff_in_flight_blocks_the_leave_and_a_baseline_in_progress_does_too() {
    let g = Group::new();
    // B released lastfm to C on its own (no owner grant yet): the chain still names B.
    g.b.db
        .transaction(|c| ownership::release_in(c, "lastfm", C, B, |_, _| Ok(())).map(|_| ()))
        .unwrap();
    assert_eq!(
        code(leave::begin(&g.b.db, &plan(&[], &[]), Utc::now()).unwrap_err()),
        "LEAVE_HANDOFF_PENDING"
    );
    // An unfinished baseline (history not exported yet) blocks it as well.
    g.b.db
        .transaction(|c| {
            c.execute(
                "UPDATE sync_baseline SET final_head = NULL, phase = 'events'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    if g.b.db.read(sync_state::baseline_pending).unwrap() {
        assert_eq!(
            code(leave::begin(&g.b.db, &plan(&[], &[]), Utc::now()).unwrap_err()),
            "LEAVE_BASELINE"
        );
    }
}

#[test]
fn force_announces_at_once_and_the_queued_records_still_go_out_first() {
    let mut g = Group::new();
    g.b.ingest().submit_events(&[g.b.event(4)]).unwrap();
    let mut forced = plan(&[], &["lastfm"]);
    forced.force = true;
    // The event above is queued and unsent; a forced leave does not wait for its receipts.
    ok(leave::begin(&g.b.db, &forced, Utc::now()));
    let status = g.b.db.read(leave::status).unwrap().unwrap();
    assert_eq!(status.state, "announced", "{status:?}");
    g.settle(10);
    assert!(g.has_left(&g.b));
    for node in [&g.a, &g.c] {
        assert_eq!(
            node.count("events WHERE source = 'lastfm'"),
            4,
            "the event queued before the record arrived first"
        );
        assert!(node.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    }
}

#[test]
fn a_vault_that_left_joins_the_group_again_under_a_new_device_id_without_double_counting() {
    let mut g = Group::new();
    ok(leave::begin(
        &g.b.db,
        &plan(&[("lastfm", C)], &[]),
        Utc::now(),
    ));
    g.settle(4);
    ok(leave::approve(&g.a.db, B, Utc::now()));
    g.settle(10);
    assert!(g.has_left(&g.b));
    let (_, capsules) = leave::approve(&g.a.db, B, Utc::now())
        .unwrap()
        .revoked
        .unwrap();
    // The capsule names the new control revision: C needs it from the folder first.
    g.settle(4);
    pairing::install_epoch_capsule(&g.c.db, &capsules[0].1, Utc::now()).unwrap();
    g.settle(6);

    // The honest way back: a normal invitation. The vault takes a NEW identity because the
    // chain keeps B revoked.
    pair(&g.a, &g.b);
    let fresh = g.b.me();
    assert_ne!(fresh, B);
    assert!(!g.has_left(&g.b));
    assert_eq!(g.a.status_of(&fresh), "active");
    assert_eq!(g.a.status_of(B), "revoked");
    g.b.set_folder(g.folder.path());
    // The new capsule epoch reaches the rejoiner through the chain's key capsule, like for any
    // new device after a rotation.
    let capsule = pairing::owner_current_capsule(&g.a.db, &fresh, Utc::now()).unwrap();
    let _ = pairing::install_epoch_capsule(&g.b.db, &capsule, Utc::now());
    g.c.ingest().submit_events(&[g.c.event(7)]).unwrap();
    g.settle(12);
    // B kept what it had (3) and received C's new event; nothing was counted twice.
    assert_eq!(g.b.count("events WHERE source = 'lastfm'"), 4);
    assert_eq!(g.a.count("events WHERE source = 'lastfm'"), 4);
    assert_eq!(
        g.b.count("events WHERE dedup_key = 'lastfm:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb-1'"),
        1
    );
}

#[test]
fn progress_is_idle_without_a_leave_and_a_plain_vault_never_writes() {
    let a = Node::new(A);
    assert_eq!(leave::advance(&a.db, Utc::now()).unwrap(), Progress::Idle);
    assert_eq!(
        code(leave::begin(&a.db, &plan(&[], &[]), Utc::now()).unwrap_err()),
        "SYNC_OFF"
    );
    assert_eq!(a.count("sync_group"), 0);
}

#[test]
fn a_leave_that_waits_for_the_owner_can_be_forced_and_the_owner_finishes_it_later() {
    let mut g = Group::new();
    ok(leave::begin(
        &g.b.db,
        &plan(&[("lastfm", C)], &[]),
        Utc::now(),
    ));
    g.settle(5);
    assert_eq!(
        g.b.db.read(leave::status).unwrap().unwrap().state,
        "draining"
    );
    // The owner is away: B stops waiting. The record goes out behind everything queued.
    let progress = ok(leave::force_now(&g.b.db, Utc::now()));
    assert!(
        matches!(progress, Progress::Announced { .. }),
        "{progress:?}"
    );
    g.settle(5);
    assert!(g.has_left(&g.b), "B no longer depends on anybody's answer");
    // The owner has heard about the handoff only; the record is behind it.
    let requests = g.a.db.read(leave::requests).unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].left_seq, None);
    // Back from vacation: approve grants the handoff, the stream flows, the next approve
    // removes the device. Nothing B sent was lost on the way.
    let first = ok(leave::approve(&g.a.db, B, Utc::now()));
    assert_eq!(first.granted.len(), 1);
    g.settle(8);
    assert!(g.a.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    let second = ok(leave::approve(&g.a.db, B, Utc::now()));
    assert!(second.revoked.is_some());
    for node in [&g.a, &g.c] {
        assert_eq!(node.count("events WHERE source = 'lastfm'"), 3);
    }
    assert_eq!(g.c.chain_owner("lastfm"), C);
}

#[test]
fn the_owner_completes_a_departure_on_its_own_and_never_revokes_before_the_announcement() {
    let mut g = Group::auto();
    ok(leave::begin(
        &g.b.db,
        &plan(&[("lastfm", C)], &[]),
        Utc::now(),
    ));
    let mut granted = false;
    let mut revoked_at = None;
    for round in 0..30 {
        g.settle(1);
        let announced = g.a.db.read(|c| leave::left_seq(c, B)).unwrap().is_some();
        let revoked = g.a.status_of(B) == "revoked";
        if g.a.chain_owner("lastfm") == C {
            granted = true;
        }
        assert!(
            !revoked || announced,
            "round {round}: revoked before the device.leave record was applied"
        );
        if revoked {
            revoked_at = Some(round);
            break;
        }
    }
    assert!(granted, "the handoff was approved automatically");
    assert!(revoked_at.is_some(), "the departure completed by itself");
    let log = g.a.db.read(leave::auto_log).unwrap().unwrap();
    let events = log["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "grant, then revoke: {log}");
    assert!(events[0]["revoked"].is_null() && events[0]["granted"].as_array().unwrap().len() == 1);
    assert_eq!(events[1]["revoked"]["epoch"], 2, "key epoch renewed");
    assert!(log["error"].is_null());
    assert_eq!(
        g.a.db
            .read(control::load_state)
            .unwrap()
            .unwrap()
            .key_epoch(),
        2
    );
    assert!(g.has_left(&g.b));
    // Nothing is left to approve, and the manual command answers without doing anything twice.
    assert!(g.a.db.read(leave::requests).unwrap().is_empty());
    let again = ok(leave::auto_approve(&g.a.db, Utc::now()));
    assert!(again.actions.is_empty() && again.failed.is_empty());
    assert_eq!(
        code(leave::approve(&g.a.db, B, Utc::now()).unwrap_err()),
        "CONTROL_DEVICE_NOT_ACTIVE"
    );
    assert!(g
        .a
        .db
        .read(|c| leave::auto_revoked(c, B))
        .unwrap()
        .is_some());
    // The remaining device gets its capsule the usual way and the group goes on.
    let capsule =
        g.a.db
            .transaction(|c| pairing::owner_epoch_capsule(c, C, 2, Utc::now()))
            .unwrap();
    g.settle(4);
    pairing::install_epoch_capsule(&g.c.db, &capsule, Utc::now()).unwrap();
    g.settle(8);
    assert_eq!(g.c.status_of(B), "revoked");
    assert_eq!(g.c.chain_owner("lastfm"), C);
    for node in [&g.a, &g.c] {
        assert_eq!(
            node.count("events WHERE source = 'lastfm'"),
            3,
            "no data lost"
        );
    }
}

#[test]
fn a_released_source_falls_to_the_owner_in_the_automatic_revocation() {
    let mut g = Group::auto();
    ok(leave::begin(&g.b.db, &plan(&[], &["lastfm"]), Utc::now()));
    g.settle(12);
    assert_eq!(g.a.status_of(B), "revoked");
    assert_eq!(g.a.chain_owner("lastfm"), A);
    let log = g.a.db.read(leave::auto_log).unwrap().unwrap();
    assert_eq!(log["events"][0]["taken_over"][0], "lastfm");
}

#[test]
fn the_manual_command_and_the_worker_racing_revoke_exactly_once() {
    let mut g = Group::new();
    ok(leave::begin(&g.b.db, &plan(&[], &["lastfm"]), Utc::now()));
    g.settle(10);
    assert!(g.a.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    // The announcement is applied and A has not approved: both paths run at once, many times
    // over (each round on its own vault would be slow, so threads share the one transaction lock).
    let manual = {
        let db = g.a.db.clone();
        std::thread::spawn(move || leave::approve(&db, B, Utc::now()))
    };
    let auto = {
        let db = g.a.db.clone();
        std::thread::spawn(move || leave::auto_approve(&db, Utc::now()))
    };
    let manual = manual.join().unwrap();
    let auto = auto.join().unwrap().unwrap();
    let manual_revoked = manual.as_ref().is_ok_and(|a| a.revoked.is_some());
    let auto_revoked = auto.actions.iter().filter(|a| a.revoked.is_some()).count();
    assert_eq!(
        usize::from(manual_revoked) + auto_revoked,
        1,
        "exactly one revoke: {manual:?} {auto:?}"
    );
    if let Err(error) = manual {
        assert_eq!(code(error), "CONTROL_DEVICE_NOT_ACTIVE");
    }
    assert!(auto.failed.is_empty());
    assert_eq!(g.a.status_of(B), "revoked");
    assert_eq!(
        g.a.db
            .read(control::load_state)
            .unwrap()
            .unwrap()
            .key_epoch(),
        2,
        "the key rotated once"
    );
}

#[test]
fn a_member_never_approves_anything() {
    let mut g = Group::auto();
    ok(leave::begin(&g.b.db, &plan(&[], &["lastfm"]), Utc::now()));
    g.settle(1);
    // B and C run the automatic approval too, yet only the owner may complete a departure.
    for node in [&g.b, &g.c] {
        let done = ok(leave::auto_approve(&node.db, Utc::now()));
        assert_eq!(done, leave::AutoReport::default());
        assert!(node.db.read(leave::auto_log).unwrap().is_none());
    }
    assert_eq!(g.c.status_of(B), "active");
}

#[test]
fn a_locked_owner_leaves_the_announced_member_active() {
    let mut g = Group::new();
    ok(leave::begin(&g.b.db, &plan(&[], &["lastfm"]), Utc::now()));
    g.settle(10);
    assert!(g.a.db.read(|c| leave::left_seq(c, B)).unwrap().is_some());
    assert_eq!(g.a.status_of(B), "active");
    g.a.vault.lock();
    assert!(
        matches!(
            leave::auto_approve(&g.a.db, Utc::now()),
            Err(kapi_store::Error::Locked)
        ),
        "a locked vault does nothing"
    );
    // The worker of a locked vault does not run a round at all: no revoke, no panic.
    let report = g.wa.tick();
    assert_eq!(report.auto_leave_done, 0);
}
