//! P0 #02 data-accuracy integration tests (scenarios 2, 3, and 4) over synthetic vaults only.
//!
//! No real user vault, keyring, ActivityWatch instance, socket, or external service is touched.
//! Scenario 1 (ActivityWatch same-hour rescan idempotency) lives in
//! `crates/kapi-sources/tests/aw_idempotency_p0.rs`.
//!
//! Scenarios covered here:
//! - Scenario 2: Two-device sync resilience (pairing, out-of-order delivery, duplicate redelivery,
//!   disconnect/outage recovery, leave & re-pair under a new device identity, final equality,
//!   correct counts, empty pending & outbox queues).
//! - Scenario 3: Day, month, and year boundary duration splitting (23:59:00 + 180s -> 60s + 120s)
//!   across listen, watch, and game events, plus fractional-second and Europe/Istanbul timezone
//!   checks, verifying API, period summary, and Wrapped consistency.
//! - Scenario 4: Synthetic vault backup & restore into a separate temp directory: password unlock,
//!   recovery-key unlock + password rotation, view-scoped token isolation (no leaked hidden data
//!   or secrets), and exact NDJSON export equality.
use crate::common;

use base64::Engine;
use common::{Options, World, DEVICE, PASSWORD};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_leave::{self as leave, LeavePlan};
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{DeviceKeys, FolderSync, StoredTrust, SyncWorker, SystemClock, WorkerConfig};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const SYNC_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const SYNC_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const SYNC_AT: &str = "2026-11-18T10:00:00Z";
const NEW_PASSWORD: &str = "rotated-synthetic-password-99";

// ---- Scenario 2: two-device sync resilience --------------------------------------------------

struct SyncNode {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    id: &'static str,
}

impl SyncNode {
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
        let owned = id.to_owned();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(owned.clone()),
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

    fn me(&self) -> String {
        self.db.read(kapi_store::device::device_id_in).unwrap()
    }

    fn enable_owner(&self, folder: &Path) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = Utc::parse(SYNC_AT).unwrap();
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
        let at = Utc::parse(SYNC_AT).unwrap();
        let clock: IngestClock = Arc::new(move || at);
        Ingest::with_clock(self.db.clone(), clock)
    }

    fn listen_event(&self, key: &str, title: &str, duration_s: i64) -> Event {
        let device = self.me();
        Event::from_value(&json!({
            "id": kapi_store::new_id().unwrap(),
            "kind": "span",
            "type": "listen",
            "source": "lastfm",
            "device_id": device,
            "dedup_key": format!("lastfm:{key}"),
            "title": title,
            "subtitle": "Senkron Grup",
            "started_at": "2026-11-18T09:00:00Z",
            "duration_s": duration_s,
            "meta": {"artist": "Senkron Grup"},
        }))
        .unwrap()
    }

    fn rename_device(&self, name: &str) {
        self.db
            .transaction(|c| {
                kapi_store::sync_outbox::append(
                    c,
                    &kapi_store::sync_outbox::NewRecord {
                        op_id: &kapi_crypto::ids::new_device_id().unwrap(),
                        record_type: "device.rename",
                        version: 1,
                        source: None,
                        payload: format!("{{\"name\":\"{name}\"}}").as_bytes(),
                        at: Utc::parse(SYNC_AT).unwrap(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }

    fn event_snapshot(&self) -> Vec<(String, String, i64, String)> {
        self.db
            .read(|c| {
                c.all(
                    "SELECT dedup_key, title, duration_s, started_at \
                     FROM events ORDER BY dedup_key",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
            })
            .unwrap()
    }

    fn trust(&self) -> StoredTrust {
        StoredTrust::load(&self.db).unwrap().unwrap()
    }

    fn signing_seed(&self) -> kapi_crypto::Key {
        self.db
            .read(control::device_keys)
            .unwrap()
            .unwrap()
            .sign_seed
    }

    fn worker(&self, auto_leave: bool) -> SyncWorker {
        SyncWorker::new(
            self.db.clone(),
            Arc::new(SystemClock),
            WorkerConfig {
                scan_every: Duration::ZERO,
                full_every: Duration::ZERO,
                export_wait: Duration::ZERO,
                auto_leave,
                ..WorkerConfig::default()
            },
        )
    }

    fn pending_outbox(&self) -> i64 {
        self.count("sync_outbox")
    }

    fn pending_import(&self) -> i64 {
        self.count("sync_pending")
    }

    fn folder_sync(&self, folder: &Path) -> FolderSync {
        FolderSync::open(folder, &self.me(), Arc::new(SystemClock)).unwrap()
    }
}

fn pair_nodes(owner: &SyncNode, joiner: &SyncNode, name: &str, now: Utc) {
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        name,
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

fn packet_files(root: &Path, device: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(months) = fs::read_dir(root.join(device)) else {
        return out;
    };
    for month in months {
        let month = month.unwrap();
        if !month.file_type().unwrap().is_dir() || month.file_name() == "receipts" {
            continue;
        }
        for file in fs::read_dir(month.path()).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".packet") && !name.starts_with('.') {
                out.push(format!(
                    "{device}/{}/{name}",
                    month.file_name().to_str().unwrap()
                ));
            }
        }
    }
    out.sort();
    out
}

fn copy_rel(from: &Path, to: &Path, rel: &str) {
    let target = to.join(rel);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(from.join(rel), target).unwrap();
}

#[test]
fn two_device_sync_resilience_ooo_dup_disconnect_and_repair() {
    let shared_dir = tempfile::tempdir().unwrap();
    let shared = shared_dir.path();
    let staging_a_dir = tempfile::tempdir().unwrap();
    let staging_b_dir = tempfile::tempdir().unwrap();
    let staging_a = staging_a_dir.path();
    let staging_b = staging_b_dir.path();

    let a = SyncNode::new(SYNC_A);
    let b = SyncNode::new(SYNC_B);
    let t0 = Utc::parse(SYNC_AT).unwrap();

    // 1) Initial pairing and baseline completion.
    a.enable_owner(shared);
    pair_nodes(&a, &b, "Dizüstü B", t0);
    b.set_folder(shared);
    let mut wa = a.worker(true);
    let mut wb = b.worker(true);
    for _ in 0..4 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let rb = wb.tick();
        assert_eq!(rb.error, None, "{rb:?}");
    }
    assert_eq!(a.count("sync_devices"), 2);
    assert_eq!(b.count("sync_devices"), 2);
    assert_eq!(a.pending_outbox(), 0);
    assert_eq!(b.pending_outbox(), 0);

    // 2) Out-of-order delivery & duplicate redelivery using isolated per-device staging folders.
    // Remember any packets A already published (e.g. genesis/reconcile/baseline), then produce
    // 3 separate listen packets on A (one event per tick).
    let pre_a_files = packet_files(shared, &a.me());
    a.set_folder(staging_a);
    let mut new_a_files = Vec::new();
    for (key, title, dur) in [
        ("a-1", "Birinci Parça", 110),
        ("a-2", "İkinci Parça", 120),
        ("a-3", "Üçüncü Parça", 130),
    ] {
        a.ingest()
            .submit_events(&[a.listen_event(key, title, dur)])
            .unwrap();
        wa = a.worker(true);
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let latest: Vec<String> = packet_files(staging_a, &a.me())
            .into_iter()
            .filter(|f| !pre_a_files.contains(f) && !new_a_files.contains(f))
            .collect();
        assert_eq!(
            latest.len(),
            1,
            "expected one new packet for {key}, got {latest:?}"
        );
        new_a_files.push(latest.into_iter().next().unwrap());
    }

    let a_files = new_a_files;
    assert_eq!(a_files.len(), 3);
    // Keep staging_b synced with A's control docs (already applied) and deliver A's packets
    // strictly out of order: [2] then [1], holding back [0].
    let mut fb = b.folder_sync(staging_b);
    let b_seed = b.signing_seed();
    let b_keys = DeviceKeys {
        signing_seed: &b_seed,
    };
    copy_rel(staging_a, staging_b, &a_files[2]);
    copy_rel(staging_a, staging_b, &a_files[1]);
    let report = fb.sync(&b.db, &b.trust(), &b_keys, 20).unwrap();
    assert_eq!(report.applied, 0, "gap must hold back out-of-order packets");
    assert_eq!(b.pending_import(), 2, "two out-of-order packets parked");
    assert_eq!(b.event_snapshot().len(), 0, "events wait until gap closes");

    // Duplicate redelivery of the parked packets changes nothing.
    copy_rel(staging_a, staging_b, &a_files[2]);
    copy_rel(staging_a, staging_b, &a_files[1]);
    let dup_report = fb.sync(&b.db, &b.trust(), &b_keys, 20).unwrap();
    assert_eq!(dup_report.applied, 0);
    assert_eq!(b.pending_import(), 2);

    // Now deliver missing packet [0]: all 3 drain and apply in sequence.
    copy_rel(staging_a, staging_b, &a_files[0]);
    let drained = fb.sync(&b.db, &b.trust(), &b_keys, 20).unwrap();
    assert_eq!(drained.applied, 3, "missing head drains entire chain");
    assert_eq!(b.pending_import(), 0);
    assert_eq!(b.event_snapshot().len(), 3);
    assert_eq!(b.event_snapshot(), a.event_snapshot());

    // Redeliver all 3 packets again: strictly idempotent (zero new applies, identical rows).
    for rel in &a_files {
        copy_rel(staging_a, staging_b, rel);
    }
    let replay = fb.sync(&b.db, &b.trust(), &b_keys, 20).unwrap();
    assert_eq!(replay.applied, 0);
    assert_eq!(b.pending_import(), 0);
    assert_eq!(b.event_snapshot().len(), 3);
    assert_eq!(b.event_snapshot(), a.event_snapshot());

    // Copy B's ack receipts back to A so A's outbox drains cleanly.
    let b_ack = format!("{}/receipts/{}.ack", b.me(), a.me());
    copy_rel(staging_b, staging_a, &b_ack);
    let ra = wa.tick();
    assert_eq!(ra.error, None, "{ra:?}");
    assert_eq!(a.pending_outbox(), 0, "A outbox drains after B acks");

    // 3) Disconnect / outage recovery: both devices point at separate offline folders while
    // producing new records, then reconnect to the shared folder and converge.
    let offline_a = tempfile::tempdir().unwrap();
    let offline_b = tempfile::tempdir().unwrap();
    a.set_folder(offline_a.path());
    b.set_folder(offline_b.path());
    wa = a.worker(true);
    wb = b.worker(true);

    a.ingest()
        .submit_events(&[a.listen_event("a-offline", "Çevrimdışı Parça", 140)])
        .unwrap();
    b.rename_device("Yeniden Adlandırılan B");
    // While isolated, both publish locally but cannot ack each other, so outboxes stay populated.
    let ra = wa.tick();
    assert_eq!(ra.error, None, "{ra:?}");
    let rb = wb.tick();
    assert_eq!(rb.error, None, "{rb:?}");
    assert!(a.pending_outbox() > 0, "A retains unacked offline record");
    assert!(b.pending_outbox() > 0, "B retains unacked offline rename");
    assert_eq!(
        b.event_snapshot().len(),
        3,
        "B has not received offline event"
    );

    // Reconnect both to the shared folder (copy existing staging packets + offline packets).
    for (src, dev) in [
        (staging_a, a.me()),
        (offline_a.path(), a.me()),
        (offline_b.path(), b.me()),
    ] {
        for rel in packet_files(src, &dev) {
            copy_rel(src, shared, &rel);
        }
    }
    a.set_folder(shared);
    b.set_folder(shared);
    wa = a.worker(true);
    wb = b.worker(true);
    for _ in 0..8 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let rb = wb.tick();
        assert_eq!(rb.error, None, "{rb:?}");
    }
    assert_eq!(a.event_snapshot(), b.event_snapshot());
    assert_eq!(a.event_snapshot().len(), 4);
    assert_eq!(
        a.db.query_row("SELECT name FROM devices WHERE id = ?", [b.me()], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "Yeniden Adlandırılan B"
    );
    assert_eq!(a.pending_import(), 0);
    assert_eq!(b.pending_import(), 0);
    assert_eq!(a.pending_outbox(), 0, "A outbox empty after recovery");
    assert_eq!(b.pending_outbox(), 0, "B outbox empty after recovery");

    // 4) Leave and re-pair under a fresh device identity, then verify continued convergence.
    let old_b_id = b.me();
    leave::begin(
        &b.db,
        &LeavePlan {
            force: true,
            ..LeavePlan::default()
        },
        t0.checked_add_seconds(60).unwrap(),
    )
    .unwrap();
    let mut left = false;
    for _ in 0..10 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let res = wb.tick();
        assert_eq!(res.error, None, "{res:?}");
        if res.leave == Some("left") || b.db.read(kapi_store::sync_leave::has_left).unwrap_or(false)
        {
            left = true;
            break;
        }
    }
    assert!(left, "B must finish leaving cleanly");
    // Let A auto-revoke the departed member.
    for _ in 0..6 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
    }
    let b_status: String =
        a.db.query_row(
            "SELECT status FROM sync_devices WHERE device_id = ?",
            [old_b_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(b_status, "revoked");

    // Re-pair B with A (automatically mints a new device_id for B).
    let repaired_shared_dir = tempfile::tempdir().unwrap();
    let repaired_shared = repaired_shared_dir.path();
    a.set_folder(repaired_shared);
    pair_nodes(
        &a,
        &b,
        "Dizüstü B (Yeni)",
        t0.checked_add_seconds(120).unwrap(),
    );
    let new_b_id = b.me();
    assert_ne!(
        new_b_id, old_b_id,
        "re-pair assigns a fresh device identity"
    );
    b.set_folder(repaired_shared);
    wa = a.worker(true);
    wb = b.worker(true);
    for _ in 0..4 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let rb = wb.tick();
        assert_eq!(rb.error, None, "{rb:?}");
    }

    // Exchange one post-repair event from A to B and confirm full convergence + empty queues.
    a.ingest()
        .submit_events(&[a.listen_event("a-post-repair", "Yeniden Katılım", 150)])
        .unwrap();
    for _ in 0..8 {
        let ra = wa.tick();
        assert_eq!(ra.error, None, "{ra:?}");
        let rb = wb.tick();
        assert_eq!(rb.error, None, "{rb:?}");
    }
    assert_eq!(a.event_snapshot(), b.event_snapshot());
    assert_eq!(a.event_snapshot().len(), 5);
    assert_eq!(a.pending_import(), 0);
    assert_eq!(b.pending_import(), 0);
    assert_eq!(a.pending_outbox(), 0);
    assert_eq!(b.pending_outbox(), 0);
    assert_eq!(b.id, SYNC_B); // original static fixture label unchanged
}

// ---- Scenario 3: day / month / year boundary duration splitting -------------------------------

fn make_span(id: &str, event_type: &str, source: &str, started_at: &str, duration_s: i64) -> Event {
    let (title, meta) = match event_type {
        "listen" => (
            format!("Parça {id}"),
            json!({"artist": "Sınır Sanatçı", "album": "Sınır Albüm"}),
        ),
        "watch" => (format!("Film {id}"), json!({"type": "movie"})),
        "game" => (format!("Oyun {id}"), json!({"game": format!("Oyun {id}")})),
        other => panic!("unexpected event type: {other}"),
    };
    Event::from_value(&json!({
        "id": id,
        "kind": "span",
        "type": event_type,
        "source": source,
        "device_id": DEVICE,
        "dedup_key": format!("{source}:{id}"),
        "title": title,
        "subtitle": "Sınır",
        "started_at": started_at,
        "duration_s": duration_s,
        "meta": meta,
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn boundary_split_day_month_year_all_span_types_and_consistency() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let contract = common::contract::Contract::load();

    // Year + month + day boundary: 2025-12-31T23:59:00Z + 180s -> 60s in 2025-12-31, 120s in 2026-01-01.
    // Month + day boundary:        2026-06-30T23:59:00Z + 180s -> 60s in 2026-06-30, 120s in 2026-07-01.
    // Day boundary:                2026-06-15T23:59:00Z + 180s -> 60s in 2026-06-15, 120s in 2026-06-16.
    // Fractional start (year):     2024-12-31T23:59:00.500Z + 180s -> 59s in 2024, 121s in 2025 (sum 180s).
    let events = vec![
        make_span("y-listen", "listen", "lastfm", "2025-12-31T23:59:00Z", 180),
        make_span("y-watch", "watch", "trakt", "2025-12-31T23:59:00Z", 180),
        make_span("y-game", "game", "steam", "2025-12-31T23:59:00Z", 180),
        make_span("m-listen", "listen", "lastfm", "2026-06-30T23:59:00Z", 180),
        make_span("m-watch", "watch", "trakt", "2026-06-30T23:59:00Z", 180),
        make_span("m-game", "game", "steam", "2026-06-30T23:59:00Z", 180),
        make_span("d-listen", "listen", "lastfm", "2026-06-15T23:59:00Z", 180),
        make_span("d-watch", "watch", "trakt", "2026-06-15T23:59:00Z", 180),
        make_span("d-game", "game", "steam", "2026-06-15T23:59:00Z", 180),
        make_span(
            "f-listen",
            "listen",
            "lastfm",
            "2024-12-31T23:59:00.500Z",
            180,
        ),
    ];
    world.live().ingest.submit_events(&events).unwrap();

    // Helper: check both totals and hour series for a given day.
    for (before, after, types) in [
        ("2026-06-15", "2026-06-16", ["listen", "watch", "game"]),
        ("2026-06-30", "2026-07-01", ["listen", "watch", "game"]),
        ("2025-12-31", "2026-01-01", ["listen", "watch", "game"]),
    ] {
        let r_before = world
            .get_final(&tokens.read, &format!("/v1/stats/summary?period={before}"))
            .await;
        assert_eq!(r_before.status, 200);
        contract.check("GET", "/v1/stats/summary", &r_before);
        let j_before = r_before.json();

        let r_after = world
            .get_final(&tokens.read, &format!("/v1/stats/summary?period={after}"))
            .await;
        assert_eq!(r_after.status, 200);
        contract.check("GET", "/v1/stats/summary", &r_after);
        let j_after = r_after.json();

        for kind in types {
            assert_eq!(
                j_before["totals"][kind]["count"], 1,
                "{before} {kind} count"
            );
            assert_eq!(
                j_before["totals"][kind]["duration_s"], 60,
                "{before} {kind} duration_s"
            );
            assert_eq!(
                j_before["series"][23]["counts"][kind], 1,
                "{before} {kind} hour 23 count"
            );
            assert_eq!(
                j_before["series"][23]["seconds"][kind], 60,
                "{before} {kind} hour 23 seconds"
            );
            assert_eq!(j_after["totals"][kind]["count"], 0, "{after} {kind} count");
            assert_eq!(
                j_after["totals"][kind]["duration_s"], 120,
                "{after} {kind} duration_s"
            );
            assert_eq!(
                j_after["series"][0]["counts"][kind], 0,
                "{after} {kind} hour 0 count"
            );
            assert_eq!(
                j_after["series"][0]["seconds"][kind], 120,
                "{after} {kind} hour 0 seconds"
            );
        }
    }

    // Month boundary consistency via /v1/summary:
    // 2026-06 holds day-boundary (180s) + month-boundary start (60s) = 240s, count 2.
    // 2026-07 holds month-boundary spillover (120s), count 0.
    let june = world
        .get_final(&tokens.read, "/v1/summary?year=2026&month=6")
        .await;
    assert_eq!(june.status, 200);
    let july = world
        .get_final(&tokens.read, "/v1/summary?year=2026&month=7")
        .await;
    assert_eq!(july.status, 200);
    for kind in ["listen", "watch", "game"] {
        assert_eq!(june.json()["totals"][kind]["count"], 2);
        assert_eq!(june.json()["totals"][kind]["duration_s"], 240);
        assert_eq!(july.json()["totals"][kind]["count"], 0);
        assert_eq!(july.json()["totals"][kind]["duration_s"], 120);
    }

    // Fractional-second year boundary (2024-12-31T23:59:00.500Z + 180s -> 59s + 121s = 180s).
    let d_2024 = world
        .get_final(&tokens.read, "/v1/stats/summary?period=2024-12-31")
        .await;
    let d_2025 = world
        .get_final(&tokens.read, "/v1/stats/summary?period=2025-01-01")
        .await;
    assert_eq!(d_2024.json()["totals"]["listen"]["count"], 1);
    assert_eq!(d_2024.json()["totals"]["listen"]["duration_s"], 59);
    assert_eq!(d_2025.json()["totals"]["listen"]["count"], 0);
    assert_eq!(d_2025.json()["totals"]["listen"]["duration_s"], 121);

    // Year boundary consistency across /v1/summary and /v1/wrapped/{2025,2026}.
    let sum_2025 = world.get_final(&tokens.read, "/v1/summary?year=2025").await;
    let sum_2026 = world.get_final(&tokens.read, "/v1/summary?year=2026").await;
    let w_2025 = world.get_final(&tokens.read, "/v1/wrapped/2025").await;
    let w_2026 = world.get_final(&tokens.read, "/v1/wrapped/2026").await;
    contract.check("GET", "/v1/wrapped/{year}", &w_2025);
    contract.check("GET", "/v1/wrapped/{year}", &w_2026);

    // 2025 listen = 121s spillover from 2024 fractional + 60s start of 2025-12-31 = 181s (count 1).
    assert_eq!(sum_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(sum_2025.json()["totals"]["listen"]["duration_s"], 181);
    assert_eq!(w_2025.json()["music"]["total"]["count"], 1);
    assert_eq!(w_2025.json()["music"]["total"]["duration_s"], 181);
    assert_eq!(sum_2025.json()["totals"]["watch"]["count"], 1);
    assert_eq!(sum_2025.json()["totals"]["watch"]["duration_s"], 60);
    assert_eq!(w_2025.json()["watch"]["total"]["count"], 1);
    assert_eq!(w_2025.json()["watch"]["total"]["duration_s"], 60);
    assert_eq!(sum_2025.json()["totals"]["game"]["count"], 1);
    assert_eq!(sum_2025.json()["totals"]["game"]["duration_s"], 60);
    assert_eq!(w_2025.json()["games"]["total"]["count"], 1);
    assert_eq!(w_2025.json()["games"]["total"]["duration_s"], 60);

    // 2026 totals: 120s spillover from 2025 + 180s (2026-06-15) + 180s (2026-06-30) = 480s, count 2.
    for (summary_key, wrapped_key) in [("listen", "music"), ("watch", "watch"), ("game", "games")] {
        assert_eq!(sum_2026.json()["totals"][summary_key]["count"], 2);
        assert_eq!(sum_2026.json()["totals"][summary_key]["duration_s"], 480);
        assert_eq!(w_2026.json()[wrapped_key]["total"]["count"], 2);
        assert_eq!(w_2026.json()[wrapped_key]["total"]["duration_s"], 480);
    }

    // Spillover-only highlight rule (documented in wrapped.rs::top_rows):
    // 2026-01 has count=0, duration_s=120 for all 3 types; in /v1/wrapped/2026,
    // `music.top_tracks` omits the 2025 spillover track, while `games.top_games` keeps its 120s.
    let w_2026_json = w_2026.json();
    let tracks_2026 = w_2026_json["music"]["top_tracks"].as_array().unwrap();
    assert!(
        tracks_2026.iter().all(|t| t["name"] != "Parça y-listen"),
        "count-0 spillover track must not appear in wrapped top_tracks: {tracks_2026:?}"
    );
    let games_2026 = w_2026_json["games"]["top_games"].as_array().unwrap();
    let spillover_game = games_2026
        .iter()
        .find(|g| g["name"] == "Oyun y-game")
        .expect("games keep spillover duration in wrapped top_games");
    assert_eq!(spillover_game["count"], 0);
    assert_eq!(spillover_game["seconds"], 120);
}

#[tokio::test(flavor = "multi_thread")]
async fn boundary_split_respects_local_timezone_midnight() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();

    // 2025-12-31T20:59:00Z == 2025-12-31T23:59:00+03:00 in Europe/Istanbul.
    let listen = make_span(
        "tz-istanbul",
        "listen",
        "lastfm",
        "2025-12-31T20:59:00Z",
        180,
    );
    world.live().ingest.submit_events(&[listen]).unwrap();

    let tr_2025 = world
        .get_final(
            &tokens.read,
            "/v1/stats/summary?period=2025-12-31&tz=Europe%2FIstanbul",
        )
        .await;
    let tr_2026 = world
        .get_final(
            &tokens.read,
            "/v1/stats/summary?period=2026-01-01&tz=Europe%2FIstanbul",
        )
        .await;
    assert_eq!(tr_2025.status, 200);
    assert_eq!(tr_2026.status, 200);
    assert_eq!(tr_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(tr_2025.json()["totals"]["listen"]["duration_s"], 60);
    assert_eq!(tr_2026.json()["totals"]["listen"]["count"], 0);
    assert_eq!(tr_2026.json()["totals"]["listen"]["duration_s"], 120);

    // Meanwhile in UTC the whole 180s belongs to 2025-12-31.
    let utc_2025 = world
        .get_final(&tokens.read, "/v1/stats/summary?period=2025-12-31&tz=UTC")
        .await;
    assert_eq!(utc_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(utc_2025.json()["totals"]["listen"]["duration_s"], 180);
}

// ---- Scenario 4: backup restore with password + recovery key + view isolation + export --------

fn find_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn secret_forms(secret: &[u8]) -> Vec<Vec<u8>> {
    let std = base64::engine::general_purpose::STANDARD;
    let url = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    vec![
        secret.to_vec(),
        hex::encode(secret).into_bytes(),
        hex::encode_upper(secret).into_bytes(),
        std.encode(secret).into_bytes(),
        url.encode(secret).into_bytes(),
    ]
}

fn normalize_export(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8(bytes.to_vec())
        .expect("UTF-8 NDJSON export")
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid NDJSON line"))
        .collect()
}

fn export_options() -> Options {
    Options {
        configure: Some(Box::new(|config| {
            config.export.burst = 100.0;
            config.export.rate = 100.0;
        })),
        ..Options::default()
    }
}

fn assert_no_secrets_leaked(bytes: &[u8], secrets: &[String]) {
    for secret in secrets {
        for form in secret_forms(secret.as_bytes()) {
            assert!(
                !find_bytes(bytes, &form),
                "secret `{}…` leaked in export",
                &secret[..secret.len().min(12)]
            );
        }
    }
}

fn copy_vault_dir(from: &Path, to: &Path) {
    let mut copied = 0usize;
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with("-shm") || !entry.file_type().unwrap().is_file() {
            continue;
        }
        fs::copy(entry.path(), to.join(&name)).unwrap();
        copied += 1;
    }
    assert!(
        to.join("kapi.db").is_file() && copied >= 2,
        "expected kapi.db and vault metadata in backup dir (copied {copied})"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn backup_restore_password_recovery_view_isolation_and_export() {
    const LASTFM_KEY: &str = "SYNTH-P0-LASTFM-KEY-4f8c1d2e";
    const TRAKT_OAUTH: &str = "SYNTH-P0-TRAKT-OAUTH-9a2b7c3e";
    const TMDB_TOKEN: &str = "SYNTH-P0-TMDB-TOKEN-7d1e5f0a";

    // Create vault directly so we retain the recovery key for the restore test.
    let orig_dir = tempfile::tempdir().unwrap();
    let (orig_vault, recovery) =
        Vault::create(orig_dir.path(), PASSWORD, common::TEST_KDF).unwrap();
    let recovery_str = recovery.to_string();
    orig_vault.lock();

    let original = World::open(orig_dir, export_options());
    original.unlock().await;
    original.seed();
    // Add an extra game event and store synthetic secrets.
    {
        let live = original.live();
        live.ingest
            .submit_events(&[make_span("backup-game-1", "game", "steam", common::AT, 600)])
            .unwrap();
        live.ingest
            .upsert_usage(&[UsageHour::from_value(&json!({
                "hour": "2026-11-15T12:00:00Z",
                "kind": "app",
                "name": "Yedek Uygulama",
                "seconds": 420,
                "device_id": DEVICE,
                "source": "activitywatch",
            }))
            .unwrap()])
            .unwrap();
        live.db
            .set_secret("source:lastfm:api_key", LASTFM_KEY)
            .unwrap();
        live.db
            .set_secret("source:trakt:oauth", TRAKT_OAUTH)
            .unwrap();
        live.db
            .set_secret("media.tmdb.read_access_token", TMDB_TOKEN)
            .unwrap();
    }
    let tokens = original.tokens();
    let admin_hdr = [("Authorization", tokens.admin.as_str())];
    let private_hdr = [("Authorization", tokens.private.as_str())];

    let orig_timeline = original
        .send("GET", "/v1/timeline", &private_hdr, None)
        .await;
    assert_eq!(orig_timeline.status, 200);
    let orig_private_summary = original
        .get_final(&tokens.private, "/v1/stats/summary?period=2026-11-15")
        .await;
    assert_eq!(orig_private_summary.status, 200);
    let orig_export = original.send("GET", "/v1/export", &admin_hdr, None).await;
    assert_eq!(orig_export.status, 200);
    let orig_export_lines = normalize_export(&orig_export.body);
    assert_eq!(orig_export_lines[0]["type"], "meta");
    assert_eq!(orig_export_lines.last().unwrap()["type"], "end");

    let mut secrets: Vec<String> = [LASTFM_KEY, TRAKT_OAUTH, TMDB_TOKEN, PASSWORD, &recovery_str]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    for bearer in [
        &tokens.admin,
        &tokens.private,
        &tokens.read,
        &tokens.control,
    ] {
        let plain = bearer.strip_prefix("Bearer ").unwrap();
        secrets.push(plain.to_owned());
        secrets.push(format!("{:x}", Sha256::digest(plain.as_bytes())));
    }

    // Lock cleanly before copying vault files into an isolated backup directory.
    original.app.state.lifecycle().await.lock(true).await;
    let backup_dir = tempfile::tempdir().unwrap();
    copy_vault_dir(original.data.path(), backup_dir.path());

    // Restore in the separate directory and verify password unlock.
    let restored = World::open(backup_dir, export_options());
    let wrong_pw = restored
        .send(
            "POST",
            "/v1/unlock",
            &[],
            Some(json!({"password": "wrong-password-123"})),
        )
        .await;
    assert!(matches!(wrong_pw.status, 401 | 403), "{}", wrong_pw.status);
    restored.unlock().await;

    // View-scoped token boundaries stay exact after password unlock.
    let restored_timeline = restored
        .send("GET", "/v1/timeline", &private_hdr, None)
        .await;
    assert_eq!(restored_timeline.status, 200);
    assert_eq!(restored_timeline.json(), orig_timeline.json());
    let timeline_text = String::from_utf8_lossy(&restored_timeline.body);
    assert!(timeline_text.contains("Bakır Rüzgâr"));
    assert!(!timeline_text.contains("Gizli Grup"));
    assert!(!timeline_text.contains("Film"));
    assert!(!timeline_text.contains("Oyun backup-game-1"));

    let restored_private_summary = restored
        .get_final(&tokens.private, "/v1/stats/summary?period=2026-11-15")
        .await;
    assert_eq!(restored_private_summary.status, 200);
    assert_eq!(restored_private_summary.json(), orig_private_summary.json());
    let restored_summary_json = restored_private_summary.json();
    assert_eq!(restored_summary_json["totals"]["listen"]["count"], 1);
    assert_eq!(restored_summary_json["totals"]["watch"]["count"], 0);
    assert!(restored_summary_json["totals"]["watch"]["duration_s"].is_null());
    assert_eq!(restored_summary_json["totals"]["game"]["count"], 0);
    assert!(restored_summary_json["totals"]["game"]["duration_s"].is_null());
    assert_eq!(restored_summary_json["usage"]["domain"], 0);
    assert!(restored_summary_json["usage"]["app"].as_i64().unwrap() > 0);
    let summary_text = String::from_utf8_lossy(&restored_private_summary.body);
    assert!(!summary_text.contains("Gizli Grup"));
    assert!(!summary_text.contains("example.invalid"));
    assert!(!summary_text.contains("Oyun backup-game-1"));

    // Private token cannot invoke admin export.
    let denied = restored.send("GET", "/v1/export", &private_hdr, None).await;
    assert_eq!(denied.status, 403);

    // Admin export matches the original identically with zero leaked secrets.
    let restored_export = restored.send("GET", "/v1/export", &admin_hdr, None).await;
    assert_eq!(restored_export.status, 200);
    assert_eq!(normalize_export(&restored_export.body), orig_export_lines);
    assert_no_secrets_leaked(&restored_export.body, &secrets);

    // Lock and verify recovery-key unlock on the restored vault.
    restored.app.state.lifecycle().await.lock(true).await;
    assert!(restored
        .app
        .state
        .vault
        .unlock_with_recovery("invalid-recovery-key", NEW_PASSWORD)
        .is_err());
    restored
        .app
        .state
        .vault
        .unlock_with_recovery(&recovery_str, NEW_PASSWORD)
        .unwrap();
    restored.app.state.vault.lock();

    // Old password must fail; new password rotated via recovery key must unlock cleanly.
    let old_pw = restored
        .send(
            "POST",
            "/v1/unlock",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert!(matches!(old_pw.status, 401 | 403), "{}", old_pw.status);
    let new_pw = restored
        .send(
            "POST",
            "/v1/unlock",
            &[],
            Some(json!({"password": NEW_PASSWORD})),
        )
        .await;
    assert_eq!(new_pw.status, 204);

    // View isolation, export equality, and stored secrets remain intact after recovery unlock.
    let after_rec_timeline = restored
        .send("GET", "/v1/timeline", &private_hdr, None)
        .await;
    assert_eq!(after_rec_timeline.status, 200);
    assert_eq!(after_rec_timeline.json(), orig_timeline.json());
    let after_rec_export = restored.send("GET", "/v1/export", &admin_hdr, None).await;
    assert_eq!(after_rec_export.status, 200);
    assert_eq!(normalize_export(&after_rec_export.body), orig_export_lines);
    assert_no_secrets_leaked(&after_rec_export.body, &secrets);
    let live = restored.live();
    for (k, expected) in [
        ("source:lastfm:api_key", LASTFM_KEY),
        ("source:trakt:oauth", TRAKT_OAUTH),
        ("media.tmdb.read_access_token", TMDB_TOKEN),
    ] {
        assert_eq!(
            live.db
                .secret(k)
                .unwrap()
                .map(|s| s.as_str().to_owned())
                .as_deref(),
            Some(expected),
            "secret {k} must survive backup restore + recovery unlock"
        );
    }
}
