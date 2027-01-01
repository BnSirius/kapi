//! Integration tests for admin system diagnostics (`/v1/system/*`) and encrypted backup
//! endpoints (`/v1/backups`, `/v1/backups/{id}/verify`). Synthetic vault only.
use crate::common::*;
use kapi_store::backups::BACKUPS_DIR_NAME;
use serde_json::{json, Value};

const ALL_ROUTES: [(&str, &str); 7] = [
    ("GET", "/v1/system/health"),
    ("GET", "/v1/system/storage"),
    ("GET", "/v1/system/jobs"),
    ("GET", "/v1/system/metrics"),
    ("GET", "/v1/backups"),
    ("POST", "/v1/backups"),
    ("POST", "/v1/backups/20261115T120000Z-abcdef/verify"),
];

#[tokio::test(flavor = "multi_thread")]
async fn all_seven_routes_enforce_owner_admin_gate_before_parsing() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let restricted_admin = {
        let live = world.live();
        world
            .app
            .state
            .views(&live)
            .create("limited-view", &["listen"], &[], &["app"], false)
            .unwrap();
        let views = world.app.state.views(&live);
        let id = views
            .list()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "limited-view")
            .unwrap()
            .id;
        let tok = world
            .app
            .state
            .tokens(&live)
            .create_token("restricted-admin", &["admin"], &id)
            .unwrap();
        tok
    };
    let restricted_auth = format!("Bearer {restricted_admin}");

    for (method, path) in ALL_ROUTES {
        // Include an unknown query parameter to prove the gate runs before query parsing.
        let with_query = format!("{path}?bogus=1");
        let body = if method == "POST" {
            Some(json!({"unknown_field": true}))
        } else {
            None
        };

        let anon = world.send(method, &with_query, &[], body.clone()).await;
        assert_eq!(anon.status, 401, "{method} {path} anon");

        let read = world
            .send(
                method,
                &with_query,
                &[("authorization", tokens.read.as_str())],
                body.clone(),
            )
            .await;
        assert_eq!(read.status, 403, "{method} {path} read");

        let restricted = world
            .send(
                method,
                &with_query,
                &[("authorization", restricted_auth.as_str())],
                body,
            )
            .await;
        assert_eq!(restricted.status, 404, "{method} {path} restricted view");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backup_create_list_verify_cycle_and_invalid_ids() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let tokens = world.tokens();
    let auth = [("authorization", tokens.admin.as_str())];

    // Initially empty backup list.
    let listed = world.send("GET", "/v1/backups", &auth, None).await;
    assert_eq!(listed.status, 200);
    assert_eq!(listed.json()["backups"].as_array().unwrap().len(), 0);

    // Create backup with explicit empty object body.
    let created = world
        .send("POST", "/v1/backups", &auth, Some(json!({})))
        .await;
    assert_eq!(
        created.status,
        200,
        "{}",
        String::from_utf8_lossy(&created.body)
    );
    let body = created.json();
    let id = body["backup"]["id"].as_str().unwrap().to_owned();
    assert_eq!(body["pruned"], 0);
    assert!(body["backup"]["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(body["backup"]["sha256"].as_str().unwrap().len(), 64);

    // Create another backup with prune: true.
    let created2 = world
        .send("POST", "/v1/backups", &auth, Some(json!({"prune": true})))
        .await;
    assert_eq!(created2.status, 200);
    let c2 = created2.json();
    let id2 = c2["backup"]["id"].as_str().unwrap().to_owned();
    assert!(c2["pruned"].is_u64());

    // List now contains at least one newly created backup (same-second prune keeps the
    // highest-sorting id for the day).
    let listed = world.send("GET", "/v1/backups", &auth, None).await;
    assert_eq!(listed.status, 200);
    let items = listed.json()["backups"].as_array().unwrap().clone();
    let id = items
        .iter()
        .find(|e| e["id"] == id || e["id"] == id2)
        .expect("at least one newly created backup must remain")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Verify succeeds for the real encrypted backup.
    let verified = world
        .send(
            "POST",
            &format!("/v1/backups/{id}/verify"),
            &auth,
            Some(json!({})),
        )
        .await;
    assert_eq!(
        verified.status,
        200,
        "{}",
        String::from_utf8_lossy(&verified.body)
    );
    let vj = verified.json();
    assert_eq!(vj["ok"], true);
    assert_eq!(vj["id"], id);
    assert_eq!(vj["encrypted"], true);
    assert_eq!(vj["integrity"], "ok");
    assert!(vj["schema_version"].as_i64().unwrap() >= 1);
    assert!(vj["events_count"].as_u64().unwrap() >= 1);

    // Missing backup -> 404.
    let missing = world
        .send(
            "POST",
            "/v1/backups/20261115T000000Z-000000/verify",
            &auth,
            Some(json!({})),
        )
        .await;
    assert_eq!(missing.status, 404);

    // Path traversal (encoded and literal) is rejected.
    let traversal_encoded = world
        .send(
            "POST",
            "/v1/backups/..%2Fkapi.db/verify",
            &auth,
            Some(json!({})),
        )
        .await;
    assert!(
        matches!(traversal_encoded.status, 400 | 404),
        "unexpected status {}",
        traversal_encoded.status
    );
    let traversal_literal = world
        .send(
            "POST",
            "/v1/backups/../kapi.db/verify",
            &auth,
            Some(json!({})),
        )
        .await;
    assert!(
        matches!(traversal_literal.status, 400 | 404),
        "unexpected status {}",
        traversal_literal.status
    );
    let dot_id = world
        .send("POST", "/v1/backups/.hidden/verify", &auth, Some(json!({})))
        .await;
    assert_eq!(dot_id.status, 400);

    // Corrupt (plaintext SQLite header) backup file -> 422.
    let corrupt_path = world.data.path().join(BACKUPS_DIR_NAME).join("corrupt.db");
    std::fs::write(&corrupt_path, b"SQLite format 3\0not-encrypted-data").unwrap();
    let corrupt = world
        .send("POST", "/v1/backups/corrupt/verify", &auth, Some(json!({})))
        .await;
    assert_eq!(corrupt.status, 422);
}

#[tokio::test(flavor = "multi_thread")]
async fn system_endpoints_return_expected_shape_and_no_personal_content() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let tokens = world.tokens();
    let auth = [("authorization", tokens.admin.as_str())];

    // Anonymous /health must stay minimal.
    let anon_health = world.send("GET", "/health", &[], None).await;
    assert_eq!(anon_health.status, 200);
    assert_eq!(anon_health.json(), json!({"status": "ok"}));

    // /v1/system/health
    let health = world.send("GET", "/v1/system/health", &auth, None).await;
    assert_eq!(health.status, 200);
    let hj = health.json();
    assert_eq!(hj["status"], "ok");
    assert_eq!(hj["vault"], "unlocked");
    assert!(hj["schema_version"].as_i64().unwrap() >= 1);
    assert!(hj["role"].is_string());
    assert!(hj["sources"].is_array());
    assert_eq!(hj["webhook_transport"], "disabled");
    assert_no_secrets(&hj);

    // /v1/system/storage
    let storage = world.send("GET", "/v1/system/storage", &auth, None).await;
    assert_eq!(storage.status, 200);
    let sj = storage.json();
    for key in [
        "db_bytes",
        "wal_bytes",
        "backups_count",
        "backups_total_bytes",
        "events_count",
        "reviews_count",
        "media_items_count",
        "schema_version",
    ] {
        assert!(sj.get(key).is_some(), "missing {key} in storage");
    }
    assert!(sj["events_count"].as_u64().unwrap() >= 1);
    assert_no_secrets(&sj);

    // /v1/system/jobs
    let jobs = world.send("GET", "/v1/system/jobs", &auth, None).await;
    assert_eq!(jobs.status, 200);
    let jj = jobs.json();
    let list = jj["jobs"].as_array().unwrap();
    assert!(!list.is_empty());
    for item in list {
        assert!(item["kind"].is_string());
        assert!(item["active"].is_u64());
        assert!(matches!(item["state"].as_str(), Some("idle" | "running")));
    }
    assert_no_secrets(&jj);

    // /v1/system/metrics
    let metrics = world.send("GET", "/v1/system/metrics", &auth, None).await;
    assert_eq!(metrics.status, 200);
    let mj = metrics.json();
    for key in [
        "schema_version",
        "events_count",
        "reviews_count",
        "media_items_count",
        "backups_count",
        "sources_count",
    ] {
        assert!(mj.get(key).is_some(), "missing {key} in metrics");
    }
    assert_no_secrets(&mj);
}

#[tokio::test(flavor = "multi_thread")]
async fn system_health_reports_webhook_transport_init_failed() {
    let world = World::with(Options {
        configure: Some(Box::new(|cfg| {
            cfg.webhook_transport = kapi_api::webhook_worker::WebhookTransport::InitFailed;
        })),
        ..Default::default()
    });
    world.unlock().await;
    let tokens = world.tokens();
    let auth = [("authorization", tokens.admin.as_str())];

    let health = world.send("GET", "/v1/system/health", &auth, None).await;
    assert_eq!(health.status, 200);
    let hj = health.json();
    assert_eq!(hj["webhook_transport"], "init_failed");
    assert_no_secrets(&hj);
}

fn assert_no_secrets(value: &Value) {
    let text = value.to_string().to_lowercase();
    for needle in [
        "kapi_live",
        "password",
        "secret",
        "gizli",
        "title",
        "artist",
    ] {
        assert!(
            !text.contains(needle),
            "unexpected sensitive key/value {needle:?} in {text}"
        );
    }
}
