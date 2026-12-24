//! P0.2 end-to-end data-integrity tests over synthetic vaults only.
//!
//! No real user vault, keyring, ActivityWatch instance, socket or external service is touched.
//! Scenarios:
//! 1. Two-device folder sync with out-of-order, gap/corrupt transient failure, and duplicate
//!    packet delivery.
//! 2. A 180 s listen starting at 2025-12-31T23:59:00Z across day, month, and year boundaries
//!    via `/v1/stats/summary`, `/v1/summary`, and `/v1/wrapped/{2025,2026}`.
//! 3. Full vault backup copied to a separate directory, reopened with the same password, and
//!    checked for restricted-view isolation, identical NDJSON export, and zero secret leakage.
mod common;

use base64::Engine;
use common::{test_config, Options, Reply, World, AT, DEVICE, PASSWORD, TEST_KDF};
use kapi_api::App;
use kapi_model::{Event, Utc};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::{Database, Vault};
use kapi_sync_io::{Clock, SyncWorker, TickReport, WorkerConfig};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const DEVICE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

// ---- manual clock for SyncWorker ---------------------------------------------------------------

struct FixedClock(Mutex<Utc>);

impl FixedClock {
    fn new(text: &str) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Utc::parse(text).unwrap())))
    }

    fn advance(&self, seconds: i64) {
        let mut now = self.0.lock().unwrap();
        *now = Utc::from_micros(now.micros() + seconds * 1_000_000).unwrap();
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Utc {
        *self.0.lock().unwrap()
    }
}

// ---- synthetic folder-sync peer ----------------------------------------------------------------

struct SyncPeer {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    folder: PathBuf,
    id: &'static str,
    clock: Arc<FixedClock>,
    worker: SyncWorker,
}

impl SyncPeer {
    fn new(id: &'static str, clock: &Arc<FixedClock>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("sync");
        fs::create_dir_all(&folder).unwrap();
        let (vault, recovery) = Vault::create(dir.path().join("data"), PASSWORD, TEST_KDF).unwrap();
        let device = id.to_owned();
        let db = Arc::new(
            Database::open_with(
                vault.clone(),
                vault.data_dir().join("kapi.db"),
                &move || Ok(device.clone()),
            )
            .unwrap(),
        );
        let worker = SyncWorker::new(
            db.clone(),
            clock.clone() as Arc<dyn Clock>,
            WorkerConfig {
                scan_every: Duration::ZERO,
                full_every: Duration::ZERO,
                export_wait: Duration::ZERO,
                ..WorkerConfig::default()
            },
        );
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            db,
            folder,
            id,
            clock: clock.clone(),
            worker,
        }
    }

    fn enable_owner(&self) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = self.clock.now();
        let folder = self.folder.to_str().unwrap().to_owned();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, control::Role::Desktop, now)?;
                sync_state::set_folder(c, &folder)?;
                sync_state::start_baselines(c, now)
            })
            .unwrap();
    }

    fn set_own_folder(&self) {
        let folder = self.folder.to_str().unwrap().to_owned();
        self.db
            .transaction(|c| sync_state::set_folder(c, &folder))
            .unwrap();
    }

    fn ingest_listen(&self, index: u32, started_at: &str) {
        let clock = self.clock.clone();
        let ingest =
            kapi_store::ingest::Ingest::with_clock(self.db.clone(), Arc::new(move || clock.now()));
        let event = Event::from_value(&json!({
            "id": kapi_store::new_id().unwrap(),
            "kind": "span",
            "type": "listen",
            "source": "lastfm",
            "device_id": self.id,
            "dedup_key": format!("lastfm:{}-{index}", self.id),
            "title": format!("Parça {index}"),
            "subtitle": "Örnek Grup",
            "started_at": started_at,
            "duration_s": 180,
            "meta": {"artist": "Örnek Grup", "album": "Örnek Albüm"},
        }))
        .unwrap();
        ingest.submit_events(&[event]).unwrap();
    }

    fn tick(&mut self) -> TickReport {
        self.clock.advance(10);
        let report = self.worker.tick();
        assert_eq!(report.error, None, "{}: {report:?}", self.id);
        report
    }

    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }

    fn applied_seq(&self, author: &str) -> u64 {
        kapi_sync_io::Importer::receipt(&self.db, author)
            .unwrap()
            .map_or(0, |r| r.applied_seq)
    }

    fn event_ids(&self) -> Vec<String> {
        self.db
            .read(|c| c.all("SELECT id FROM events ORDER BY id", [], |r| r.get(0)))
            .unwrap()
    }
}

fn pair_peers(owner: &SyncPeer, joiner: &SyncPeer) {
    let now = owner.clock.now();
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        "Cihaz B",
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

fn collect_relative(root: &Path, device: &str, ext: &str) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, ext: &str, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, ext, out);
            } else if path.extension().is_some_and(|e| e == ext) {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &root.join(device), ext, &mut out);
    out.sort();
    out
}

fn copy_rel(from_root: &Path, to_root: &Path, rel: &str) {
    let dst = to_root.join(rel);
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::copy(from_root.join(rel), dst).unwrap();
}

// ---- Test 1: two-device sync resilience --------------------------------------------------------

#[test]
fn two_device_sync_resilience() {
    let clock = FixedClock::new("2026-11-18T10:00:00Z");
    let mut a = SyncPeer::new(DEVICE_A, &clock);
    let mut b = SyncPeer::new(DEVICE_B, &clock);

    a.enable_owner();
    pair_peers(&a, &b);
    b.set_own_folder();

    // Settle control documents and initial empty baseline on separate device folders.
    a.tick();
    a.tick();
    for rel in collect_relative(&a.folder, DEVICE_A, "control") {
        copy_rel(&a.folder, &b.folder, &rel);
    }
    let baseline_packets = collect_relative(&a.folder, DEVICE_A, "packet");
    for rel in &baseline_packets {
        copy_rel(&a.folder, &b.folder, rel);
    }
    for _ in 0..3 {
        b.tick();
    }
    let baseline_set: BTreeSet<String> = baseline_packets.into_iter().collect();
    let base_applied = b.applied_seq(DEVICE_A);
    let base_ledger = b.count("sync_packet_ledger");
    assert_eq!(b.count("sync_pending"), 0);

    // Device A produces 3 distinct packets (one listen per tick with export_wait = 0).
    for (idx, ts) in [
        (1, "2026-11-18T10:01:00Z"),
        (2, "2026-11-18T10:02:00Z"),
        (3, "2026-11-18T10:03:00Z"),
    ] {
        a.ingest_listen(idx, ts);
        a.tick();
    }
    let new_packets: Vec<String> = collect_relative(&a.folder, DEVICE_A, "packet")
        .into_iter()
        .filter(|rel| !baseline_set.contains(rel))
        .collect();
    assert!(
        new_packets.len() >= 3,
        "expected >= 3 packets from device A, got {new_packets:?}"
    );
    let p1 = &new_packets[0];
    let p2 = &new_packets[1];
    let p3 = &new_packets[2];

    // 1. Out-of-order delivery with a gap: deliver packet 3 then packet 2, omitting packet 1.
    copy_rel(&a.folder, &b.folder, p3);
    copy_rel(&a.folder, &b.folder, p2);
    b.tick();
    assert_eq!(b.applied_seq(DEVICE_A), base_applied);
    assert_eq!(b.count("sync_pending"), 2);
    assert!(b.event_ids().is_empty(), "gap must hold back events");

    // 2. Transient failure: deliver a truncated (corrupt) packet 1; nothing advances.
    let raw_p1 = fs::read(a.folder.join(p1)).unwrap();
    let p1_dst = b.folder.join(p1);
    fs::create_dir_all(p1_dst.parent().unwrap()).unwrap();
    fs::write(&p1_dst, &raw_p1[..raw_p1.len() / 2]).unwrap();
    b.tick();
    assert_eq!(b.applied_seq(DEVICE_A), base_applied);
    assert_eq!(b.count("sync_pending"), 2);
    assert!(b.event_ids().is_empty());

    // 3. Complete delivery: replace truncated packet 1 with valid bytes and deliver any tail.
    copy_rel(&a.folder, &b.folder, p1);
    for rel in &new_packets[3..] {
        copy_rel(&a.folder, &b.folder, rel);
    }
    b.tick();
    b.tick();

    let expected_packets = new_packets.len() as i64;
    let expected_last_seq =
        a.db.query_row(
            "SELECT COALESCE(MAX(last_seq), 0) FROM sync_packets WHERE author = ?",
            [DEVICE_A],
            |r| r.get::<_, i64>(0),
        )
        .unwrap() as u64;
    assert_eq!(b.count("sync_pending"), 0);
    assert_eq!(
        b.count("sync_packet_ledger"),
        base_ledger + expected_packets
    );
    assert_eq!(b.count("sync_packet_ledger"), a.count("sync_packets"));
    assert_eq!(b.applied_seq(DEVICE_A), expected_last_seq);
    assert_eq!(b.event_ids(), a.event_ids());
    assert_eq!(b.event_ids().len(), 3);

    // 4. Duplicate delivery: re-copy every packet and scan again; state must stay identical.
    for rel in &new_packets {
        copy_rel(&a.folder, &b.folder, rel);
    }
    let before_applied = b.applied_seq(DEVICE_A);
    let before_ledger = b.count("sync_packet_ledger");
    let before_events = b.event_ids();
    b.tick();
    b.tick();

    assert_eq!(b.count("sync_pending"), 0);
    assert_eq!(b.applied_seq(DEVICE_A), before_applied);
    assert_eq!(b.count("sync_packet_ledger"), before_ledger);
    assert_eq!(b.event_ids(), before_events);
    assert_eq!(b.count("events"), 3);
}

// ---- HTTP helper for async summary/wrapped/stats endpoints -------------------------------------

async fn get_final(world: &World, token: &str, path: &str) -> Reply {
    let headers = [("Authorization", token)];
    let mut reply = world.send("GET", path, &headers, None).await;
    for _ in 0..60 {
        if reply.status != 202 {
            return reply;
        }
        let job = reply.json()["job_id"].as_str().unwrap().to_owned();
        reply = world
            .send("GET", &format!("/v1/summary/jobs/{job}"), &headers, None)
            .await;
    }
    panic!("summary job did not finish for {path}: {}", reply.status);
}

// ---- Test 2: day / month / year boundary listen consistency ------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn boundary_listen_consistency_api_summary_wrapped() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let contract = common::contract::Contract::load();

    // A 180 s listen starting at 2025-12-31T23:59:00Z crosses day, month, and year boundaries:
    // 60 s in 2025-12-31 (with 1 play) and 120 s in 2026-01-01 (with 0 extra plays).
    let listen = Event::from_value(&json!({
        "id": "boundary-2025-12-31",
        "kind": "span",
        "type": "listen",
        "source": "lastfm",
        "device_id": DEVICE,
        "dedup_key": "lastfm:boundary-2025-12-31",
        "title": "Yılbaşı Parçası",
        "subtitle": "Sınır Grup",
        "started_at": "2025-12-31T23:59:00Z",
        "duration_s": 180,
        "meta": {"artist": "Sınır Grup", "album": "Sınır Albümü"},
    }))
    .unwrap();
    world.live().ingest.submit_events(&[listen]).unwrap();

    // Day boundary: /v1/stats/summary for 2025-12-31 and 2026-01-01
    let day_2025 = get_final(&world, &tokens.read, "/v1/stats/summary?period=2025-12-31").await;
    assert_eq!(day_2025.status, 200);
    contract.check("GET", "/v1/stats/summary", &day_2025);
    assert_eq!(
        day_2025.json()["totals"]["listen"],
        json!({
            "count": 1,
            "duration_s": 60,
            "duration_known_count": 1,
            "estimated_count": 0,
        })
    );
    assert_eq!(day_2025.json()["series"][23]["counts"]["listen"], 1);
    assert_eq!(day_2025.json()["series"][23]["seconds"]["listen"], 60);

    let day_2026 = get_final(&world, &tokens.read, "/v1/stats/summary?period=2026-01-01").await;
    assert_eq!(day_2026.status, 200);
    contract.check("GET", "/v1/stats/summary", &day_2026);
    assert_eq!(
        day_2026.json()["totals"]["listen"],
        json!({
            "count": 0,
            "duration_s": 120,
            "duration_known_count": 1,
            "estimated_count": 0,
        })
    );
    assert_eq!(day_2026.json()["series"][0]["counts"]["listen"], 0);
    assert_eq!(day_2026.json()["series"][0]["seconds"]["listen"], 120);

    // Month boundary: /v1/summary for 2025-12 and 2026-01
    let month_2025 = get_final(&world, &tokens.read, "/v1/summary?year=2025&month=12").await;
    assert_eq!(month_2025.status, 200);
    assert_eq!(month_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(month_2025.json()["totals"]["listen"]["duration_s"], 60);

    let month_2026 = get_final(&world, &tokens.read, "/v1/summary?year=2026&month=1").await;
    assert_eq!(month_2026.status, 200);
    assert_eq!(month_2026.json()["totals"]["listen"]["count"], 0);
    assert_eq!(month_2026.json()["totals"]["listen"]["duration_s"], 120);

    // Year boundary: /v1/summary and /v1/wrapped for 2025 and 2026
    let year_2025 = get_final(&world, &tokens.read, "/v1/summary?year=2025").await;
    assert_eq!(year_2025.status, 200);
    assert_eq!(year_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(year_2025.json()["totals"]["listen"]["duration_s"], 60);

    let year_2026 = get_final(&world, &tokens.read, "/v1/summary?year=2026").await;
    assert_eq!(year_2026.status, 200);
    assert_eq!(year_2026.json()["totals"]["listen"]["count"], 0);
    assert_eq!(year_2026.json()["totals"]["listen"]["duration_s"], 120);

    let wrapped_2025 = get_final(&world, &tokens.read, "/v1/wrapped/2025").await;
    assert_eq!(wrapped_2025.status, 200);
    contract.check("GET", "/v1/wrapped/{year}", &wrapped_2025);
    assert_eq!(wrapped_2025.json()["music"]["total"]["count"], 1);
    assert_eq!(wrapped_2025.json()["music"]["total"]["duration_s"], 60);

    let wrapped_2026 = get_final(&world, &tokens.read, "/v1/wrapped/2026").await;
    assert_eq!(wrapped_2026.status, 200);
    contract.check("GET", "/v1/wrapped/{year}", &wrapped_2026);
    assert_eq!(wrapped_2026.json()["music"]["total"]["count"], 0);
    assert_eq!(wrapped_2026.json()["music"]["total"]["duration_s"], 120);
}

// ---- Test 3: vault backup and restore in separate directory ------------------------------------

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
        .expect("UTF-8 export")
        .lines()
        .map(|line| serde_json::from_str(line).expect("NDJSON line"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn vault_backup_restore_separate_dir_preserves_views_and_export() {
    const LASTFM_KEY: &str = "SYNTH-BACKUP-LASTFM-KEY-4f8c1d2e";
    const TRAKT_OAUTH: &str = "SYNTH-BACKUP-TRAKT-OAUTH-9a2b7c3e";
    const TMDB_TOKEN: &str = "SYNTH-BACKUP-TMDB-TOKEN-7d1e5f0a";

    let original = World::with(Options {
        configure: Some(Box::new(|config| {
            config.export.burst = 100.0;
            config.export.rate = 100.0;
        })),
        ..Options::default()
    });
    original.unlock().await;
    original.seed();
    let tokens = original.tokens();

    {
        let live = original.live();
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

    let admin_hdr = [("Authorization", tokens.admin.as_str())];
    let private_hdr = [("Authorization", tokens.private.as_str())];

    let orig_private_events = original
        .send("GET", "/v1/timeline", &private_hdr, None)
        .await;
    assert_eq!(orig_private_events.status, 200);
    let orig_private_json = orig_private_events.json();
    let orig_private_text = orig_private_events.body.to_vec();
    assert!(
        String::from_utf8_lossy(&orig_private_text).contains("Bakır Rüzgâr"),
        "allowed event must be visible"
    );
    assert!(
        !String::from_utf8_lossy(&orig_private_text).contains("Gizli Grup"),
        "hidden artist must not be visible"
    );
    assert!(
        !String::from_utf8_lossy(&orig_private_text).contains("Film"),
        "disallowed event type must not be visible"
    );

    let orig_export = original.send("GET", "/v1/export", &admin_hdr, None).await;
    assert_eq!(orig_export.status, 200);
    let orig_lines = normalize_export(&orig_export.body);
    assert_eq!(orig_lines[0]["type"], "meta");
    assert_eq!(orig_lines.last().unwrap()["type"], "end");

    // Collect secret sentinels (plaintext secrets, password, bearer tokens and their digests).
    let mut secrets: Vec<String> = [LASTFM_KEY, TRAKT_OAUTH, TMDB_TOKEN, PASSWORD]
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

    // Lock cleanly so SQLite checkpoints before copying vault files to a separate directory.
    original.app.state.lifecycle().await.lock(true).await;

    let backup_dir = tempfile::tempdir().unwrap();
    let backup_runtime = tempfile::tempdir().unwrap();
    fs::set_permissions(backup_runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut copied = 0usize;
    for entry in fs::read_dir(original.data.path()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with("-shm") || !entry.file_type().unwrap().is_file() {
            continue;
        }
        fs::copy(entry.path(), backup_dir.path().join(&name)).unwrap();
        copied += 1;
    }
    assert!(
        backup_dir.path().join("kapi.db").is_file() && copied >= 2,
        "expected kapi.db and vault metadata in backup dir (copied {copied})"
    );

    // Reopen the backup in the separate directory with the exact same password.
    let restored_vault = Vault::open(backup_dir.path()).unwrap();
    let clock = Arc::new(AtomicI64::new(Utc::parse(AT).unwrap().micros()));
    let mut config = test_config(backup_dir.path(), backup_runtime.path(), &clock);
    config.export.burst = 100.0;
    config.export.rate = 100.0;
    let restored = World {
        app: App::new(restored_vault, config),
        clock,
        data: backup_dir,
        runtime: backup_runtime,
    };
    restored.unlock().await;

    // Restricted view boundaries remain intact after restore.
    let restored_private_events = restored
        .send("GET", "/v1/timeline", &private_hdr, None)
        .await;
    assert_eq!(restored_private_events.status, 200);
    assert_eq!(restored_private_events.json(), orig_private_json);
    let restored_private_text = String::from_utf8_lossy(&restored_private_events.body);
    assert!(restored_private_text.contains("Bakır Rüzgâr"));
    assert!(!restored_private_text.contains("Gizli Grup"));
    assert!(!restored_private_text.contains("Film"));

    // JSON (NDJSON) export matches the original vault identically.
    let restored_export = restored.send("GET", "/v1/export", &admin_hdr, None).await;
    assert_eq!(restored_export.status, 200);
    let restored_lines = normalize_export(&restored_export.body);
    assert_eq!(restored_lines, orig_lines);

    // Secrets are still stored inside the restored vault, yet never leak into the export.
    {
        let live = restored.live();
        assert_eq!(
            live.db
                .secret("source:lastfm:api_key")
                .unwrap()
                .map(|s| s.as_str().to_owned())
                .as_deref(),
            Some(LASTFM_KEY)
        );
        assert_eq!(
            live.db
                .secret("source:trakt:oauth")
                .unwrap()
                .map(|s| s.as_str().to_owned())
                .as_deref(),
            Some(TRAKT_OAUTH)
        );
        assert_eq!(
            live.db
                .secret("media.tmdb.read_access_token")
                .unwrap()
                .map(|s| s.as_str().to_owned())
                .as_deref(),
            Some(TMDB_TOKEN)
        );
    }
    for secret in &secrets {
        for form in secret_forms(secret.as_bytes()) {
            assert!(
                !find_bytes(&restored_export.body, &form),
                "secret `{}…` leaked in restored export",
                &secret[..secret.len().min(12)]
            );
        }
    }
}
