//! P0.2 end-to-end data-integrity tests over synthetic vaults only.
//!
//! No real user vault, keyring, ActivityWatch instance, socket or external service is touched.
//! Scenarios:
//! 1. A 180 s listen starting at 2025-12-31T23:59:00Z across day, month, and year boundaries
//!    via `/v1/stats/summary`, `/v1/summary`, and `/v1/wrapped/{2025,2026}`.
//! 2. Full vault backup copied to a separate directory, reopened with the same password, and
//!    checked for restricted-view isolation, identical NDJSON export, and zero secret leakage.
//!
//! Two-device folder sync resilience lives in `crates/kapi-sync-io/tests/folder.rs`.
use crate::common;

use base64::Engine;
use common::{Options, World, DEVICE, PASSWORD};
use kapi_model::Event;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;

// ---- Test 1: day / month / year boundary listen consistency ------------------------------------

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
    let day_2025 = world
        .get_final(&tokens.read, "/v1/stats/summary?period=2025-12-31")
        .await;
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

    let day_2026 = world
        .get_final(&tokens.read, "/v1/stats/summary?period=2026-01-01")
        .await;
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
    let month_2025 = world
        .get_final(&tokens.read, "/v1/summary?year=2025&month=12")
        .await;
    assert_eq!(month_2025.status, 200);
    assert_eq!(month_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(month_2025.json()["totals"]["listen"]["duration_s"], 60);

    let month_2026 = world
        .get_final(&tokens.read, "/v1/summary?year=2026&month=1")
        .await;
    assert_eq!(month_2026.status, 200);
    assert_eq!(month_2026.json()["totals"]["listen"]["count"], 0);
    assert_eq!(month_2026.json()["totals"]["listen"]["duration_s"], 120);

    // Year boundary: /v1/summary and /v1/wrapped for 2025 and 2026
    let year_2025 = world.get_final(&tokens.read, "/v1/summary?year=2025").await;
    assert_eq!(year_2025.status, 200);
    assert_eq!(year_2025.json()["totals"]["listen"]["count"], 1);
    assert_eq!(year_2025.json()["totals"]["listen"]["duration_s"], 60);

    let year_2026 = world.get_final(&tokens.read, "/v1/summary?year=2026").await;
    assert_eq!(year_2026.status, 200);
    assert_eq!(year_2026.json()["totals"]["listen"]["count"], 0);
    assert_eq!(year_2026.json()["totals"]["listen"]["duration_s"], 120);

    let wrapped_2025 = world.get_final(&tokens.read, "/v1/wrapped/2025").await;
    assert_eq!(wrapped_2025.status, 200);
    contract.check("GET", "/v1/wrapped/{year}", &wrapped_2025);
    assert_eq!(wrapped_2025.json()["music"]["total"]["count"], 1);
    assert_eq!(wrapped_2025.json()["music"]["total"]["duration_s"], 60);

    let wrapped_2026 = world.get_final(&tokens.read, "/v1/wrapped/2026").await;
    assert_eq!(wrapped_2026.status, 200);
    contract.check("GET", "/v1/wrapped/{year}", &wrapped_2026);
    assert_eq!(wrapped_2026.json()["music"]["total"]["count"], 0);
    assert_eq!(wrapped_2026.json()["music"]["total"]["duration_s"], 120);
}

// ---- Test 2: vault backup and restore in separate directory ------------------------------------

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

fn export_options() -> Options {
    Options {
        configure: Some(Box::new(|config| {
            config.export.burst = 100.0;
            config.export.rate = 100.0;
        })),
        ..Options::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn vault_backup_restore_separate_dir_preserves_views_and_export() {
    const LASTFM_KEY: &str = "SYNTH-BACKUP-LASTFM-KEY-4f8c1d2e";
    const TRAKT_OAUTH: &str = "SYNTH-BACKUP-TRAKT-OAUTH-9a2b7c3e";
    const TMDB_TOKEN: &str = "SYNTH-BACKUP-TMDB-TOKEN-7d1e5f0a";

    let original = World::with(export_options());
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
    let restored = World::open(backup_dir, export_options());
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
