//! Generic Ingest API (`POST /v1/ingest/{events,batch,now}`) and admin source health
//! (`GET /v1/sources/health`) integration tests. Synthetic vault, manual clock, no network.
use crate::common;
use common::*;
use kapi_api::runner::{BoxFuture, SourceFail, SourceHost};
use kapi_store::ingest::Ingest;
use kapi_store::tokens::RESERVED_INGEST_NAMES;
use kapi_store::Database;
use serde_json::{json, Value};
use std::sync::Arc;

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn create_token(world: &World, name: &str, scopes: &[&str], view: &str) -> String {
    let live = world.live();
    let token = world
        .app
        .state
        .tokens(&live)
        .create_token(name, scopes, view)
        .unwrap();
    token
}

struct HealthRunner;

impl SourceHost for HealthRunner {
    fn available(&self) -> Vec<String> {
        vec!["demo_source".into()]
    }
    fn status(&self) -> Value {
        json!({"demo_source": {"enabled": true, "state": "ok"}})
    }
    fn health_snapshots(&self) -> Value {
        json!([
            {
                "name": "demo_source",
                "enabled": true,
                "state": "healthy",
                "consecutive_failures": 0
            }
        ])
    }
    fn settings(&self, _name: &str) -> Value {
        json!({"enabled": true})
    }
    fn set_settings(&self, _name: &str, _settings: &Value) -> Result<(), SourceFail> {
        Ok(())
    }
    fn reload<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn purge(&self, _name: &str) -> usize {
        0
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ingest_scope_rules_and_isolation() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();

    // Create valid isolated ingest token via HTTP API.
    let created = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            Some(json!({"name": "my-sensor", "scopes": ["ingest:my_sensor"], "view": "owner"})),
        )
        .await;
    assert_eq!(created.status, 201, "{:?}", created.body);
    let ingest_tok = created.json()["token"].as_str().unwrap().to_owned();

    // Reserved built-in source names are rejected fail-closed.
    for reserved in RESERVED_INGEST_NAMES {
        let scope = format!("ingest:{reserved}");
        let res = world
            .send(
                "POST",
                "/v1/tokens",
                &[("authorization", &tokens.admin)],
                Some(json!({"name": format!("bad-{reserved}"), "scopes": [scope]})),
            )
            .await;
        assert_eq!(res.status, 400, "reserved name {reserved} must fail");
    }

    // Invalid syntax names are rejected.
    for bad in [
        "ingest:a",
        "ingest:1abc",
        "ingest:UPPER",
        "ingest:a b",
        "ingest:",
    ] {
        let res = world
            .send(
                "POST",
                "/v1/tokens",
                &[("authorization", &tokens.admin)],
                Some(json!({"name": format!("bad-{bad}"), "scopes": [bad]})),
            )
            .await;
        assert_eq!(res.status, 400, "invalid scope {bad} must fail");
    }

    // Cannot combine ingest:<name> with any other scope (including another ingest:*).
    for combo in [
        vec!["ingest:my_app", "read"],
        vec!["ingest:my_app", "admin"],
        vec!["ingest:my_app", "control"],
        vec!["ingest:my_app", "ingest:other_app"],
    ] {
        let res = world
            .send(
                "POST",
                "/v1/tokens",
                &[("authorization", &tokens.admin)],
                Some(json!({"name": format!("combo-{}", combo.join("-")), "scopes": combo})),
            )
            .await;
        assert_eq!(res.status, 400, "combo {combo:?} must fail");
    }

    // ingest:<name> token cannot read the vault or call admin routes.
    for path in [
        "/v1/timeline",
        "/v1/status",
        "/v1/now",
        "/v1/media/config",
        "/v1/sources/health",
    ] {
        let res = world
            .send(
                "GET",
                path,
                &[("authorization", &bearer(&ingest_tok))],
                None,
            )
            .await;
        assert_eq!(res.status, 403, "ingest token must get 403 on {path}");
    }

    // admin / read / control tokens do NOT grant access to /v1/ingest/*.
    for tok in [&tokens.admin, &tokens.read, &tokens.control] {
        let res = world
            .send(
                "POST",
                "/v1/ingest/events",
                &[("authorization", tok)],
                Some(json!({
                    "type": "watch",
                    "external_id": "x1",
                    "title": "Blocked",
                    "started_at": "2026-11-15T11:00:00Z"
                })),
            )
            .await;
        assert_eq!(res.status, 403);
    }

    // Missing/invalid credentials get 401 before body parsing.
    let res = world
        .send("POST", "/v1/ingest/events", &[], Some(json!({})))
        .await;
    assert_eq!(res.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn ingest_events_dedup_custom_type_and_pause() {
    let world = World::new();
    world.unlock().await;
    let tok = create_token(&world, "tracker", &["ingest:my_tracker"], "owner");
    let auth = bearer(&tok);

    // 1. Known type `watch` with RFC 3339 timestamp and caller attempting to spoof `ingest_source`.
    let r1 = world
        .send(
            "POST",
            "/v1/ingest/events",
            &[("authorization", &auth)],
            Some(json!({
                "type": "watch",
                "external_id": "ep-42",
                "title": "Severance",
                "subtitle": "S02E01",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 3000,
                "data": {"ingest_source": "spoofed", "note": "great"}
            })),
        )
        .await;
    assert_eq!(r1.status, 200, "{:?}", r1.body);
    let j1 = r1.json();
    assert_eq!(j1["accepted"], 1);
    assert_eq!(j1["deduplicated"], 0);
    assert_eq!(j1["paused"], 0);
    let event_id = j1["event_id"].as_str().unwrap().to_owned();

    // Verify server-derived provenance overwrote spoofed value.
    let meta: Value = world
        .live()
        .db
        .read(|c| {
            let raw = c
                .one(
                    "SELECT meta_json FROM events WHERE id = ?",
                    [&event_id],
                    |r| r.get::<_, String>(0),
                )?
                .unwrap();
            Ok(serde_json::from_str(&raw)?)
        })
        .unwrap();
    assert_eq!(meta["ingest_source"], "my_tracker");
    assert_eq!(meta["note"], "great");

    // 2. Submitting the same external_id is deduplicated.
    let r2 = world
        .send(
            "POST",
            "/v1/ingest/events",
            &[("authorization", &auth)],
            Some(json!({
                "type": "watch",
                "external_id": "ep-42",
                "title": "Severance",
                "subtitle": "S02E01",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 3000,
                "data": {"ingest_source": "spoofed", "note": "great"}
            })),
        )
        .await;
    assert_eq!(r2.status, 200);
    assert_eq!(r2.json()["accepted"], 0);
    assert_eq!(r2.json()["deduplicated"], 1);
    assert_eq!(r2.json()["event_id"], event_id);

    // 3. Custom type `study_session` with epoch seconds timestamp.
    let r3 = world
        .send(
            "POST",
            "/v1/ingest/events",
            &[("authorization", &auth)],
            Some(json!({
                "type": "study_session",
                "external_id": "pomodoro-1",
                "title": "Rust Ownership",
                "started_at": 1_794_733_200,
                "duration_s": 1500
            })),
        )
        .await;
    assert_eq!(r3.status, 200, "{:?}", r3.body);
    assert_eq!(r3.json()["accepted"], 1);
    let custom_id = r3.json()["event_id"].as_str().unwrap().to_owned();
    let (ev_type, raw_meta): (String, String) = world
        .live()
        .db
        .read(|c| {
            c.one(
                "SELECT type, meta_json FROM events WHERE id = ?",
                [&custom_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .ok_or(kapi_store::Error::Invalid)
        })
        .unwrap();
    let ev_meta: Value = serde_json::from_str(&raw_meta).unwrap();
    assert_eq!(ev_type, "custom");
    assert_eq!(ev_meta["custom_type"], "study_session");

    // 4. Historical pause interval blocks overlapping event.
    world
        .live()
        .db
        .transaction(|c| {
            c.execute(
                "INSERT INTO pause_intervals (started_at, ended_at) VALUES (?, ?)",
                ["2026-11-15T08:00:00Z", "2026-11-15T09:00:00Z"],
            )
        })
        .unwrap();
    let r_hist = world
        .send(
            "POST",
            "/v1/ingest/events",
            &[("authorization", &auth)],
            Some(json!({
                "type": "read",
                "external_id": "paused-hist",
                "title": "Secret Book",
                "started_at": "2026-11-15T08:15:00Z",
                "duration_s": 600
            })),
        )
        .await;
    assert_eq!(r_hist.status, 200);
    assert_eq!(r_hist.json()["accepted"], 0);
    assert_eq!(r_hist.json()["paused"], 1);
    assert!(r_hist.json()["event_id"].is_null());

    // 5. Batch: > 100 rejected with 400.
    let too_many: Vec<Value> = (0..101)
        .map(|i| {
            json!({
                "type": "read",
                "external_id": format!("b-{i}"),
                "title": format!("Book {i}"),
                "started_at": "2026-11-15T11:00:00Z"
            })
        })
        .collect();
    let r_big = world
        .send(
            "POST",
            "/v1/ingest/batch",
            &[("authorization", &auth)],
            Some(json!({ "events": too_many })),
        )
        .await;
    assert_eq!(r_big.status, 400);

    // 6. Batch: mixed accepted / deduplicated / paused.
    let r_batch = world
        .send(
            "POST",
            "/v1/ingest/batch",
            &[("authorization", &auth)],
            Some(json!({
                "events": [
                    {
                        "type": "watch",
                        "external_id": "ep-42",
                        "title": "Severance",
                        "subtitle": "S02E01",
                        "started_at": "2026-11-15T10:00:00Z",
                        "duration_s": 3000,
                        "data": {"ingest_source": "spoofed", "note": "great"}
                    },
                    {
                        "type": "read",
                        "external_id": "paused-hist-2",
                        "title": "Private Note",
                        "started_at": "2026-11-15T08:30:00Z"
                    },
                    {
                        "type": "game",
                        "external_id": "balatro-1",
                        "title": "Balatro",
                        "started_at": "2026-11-15T11:30:00Z",
                        "duration_s": 1200
                    }
                ]
            })),
        )
        .await;
    assert_eq!(r_batch.status, 200, "{:?}", r_batch.body);
    assert_eq!(r_batch.json()["accepted"], 1);
    assert_eq!(r_batch.json()["deduplicated"], 1);
    assert_eq!(r_batch.json()["paused"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ingest_now_set_and_clear() {
    let world = World::new();
    world.unlock().await;
    let tok = create_token(&world, "player", &["ingest:my_player"], "owner");
    let auth = bearer(&tok);

    let set = world
        .send(
            "POST",
            "/v1/ingest/now",
            &[("authorization", &auth)],
            Some(json!({
                "slot": "music",
                "title": "Midnight City",
                "subtitle": "M83",
                "ttl_seconds": 120,
                "active": true
            })),
        )
        .await;
    assert_eq!(set.status, 200, "{:?}", set.body);
    assert_eq!(set.json()["active"], true);

    let slot_count = || {
        world
            .live()
            .db
            .read(|c| {
                Ok(c.one(
                    "SELECT COUNT(*) FROM now_state WHERE slot = 'listening' AND source = 'ingest'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?
                .unwrap_or(0))
            })
            .unwrap()
    };
    assert_eq!(slot_count(), 1);

    let clear = world
        .send(
            "POST",
            "/v1/ingest/now",
            &[("authorization", &auth)],
            Some(json!({ "slot": "music", "active": false })),
        )
        .await;
    assert_eq!(clear.status, 200);
    assert_eq!(clear.json()["active"], false);
    assert_eq!(slot_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_health_gates_and_response() {
    let world = World::with(Options {
        configure: Some(Box::new(|cfg| {
            cfg.runner_factory = Some(Arc::new(
                |_db: Arc<Database>, _ingest: Arc<Ingest>, _clock| {
                    Arc::new(HealthRunner) as Arc<dyn SourceHost>
                },
            ));
        })),
        ..Options::default()
    });
    world.unlock().await;
    let tokens = world.tokens();

    // Unauthenticated -> 401
    assert_eq!(
        world
            .send("GET", "/v1/sources/health", &[], None)
            .await
            .status,
        401
    );
    // Read token -> 403
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/sources/health",
                &[("authorization", &tokens.read)],
                None,
            )
            .await
            .status,
        403
    );
    // Admin token on restricted (non-owner) view -> 404
    let public_admin = create_token(&world, "pub-adm", &["admin"], &tokens.private_view);
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/sources/health",
                &[("authorization", &bearer(&public_admin))],
                None,
            )
            .await
            .status,
        404
    );
    // Owner + admin -> 200 with runner health snapshots
    let ok_res = world
        .send(
            "GET",
            "/v1/sources/health",
            &[("authorization", &tokens.admin)],
            None,
        )
        .await;
    assert_eq!(ok_res.status, 200, "{:?}", ok_res.body);
    let body = ok_res.json();
    assert_eq!(body["sources"][0]["name"], "demo_source");
    assert_eq!(body["sources"][0]["state"], "healthy");
}

#[tokio::test(flavor = "multi_thread")]
async fn ingest_rejects_unexpected_query_before_writing() {
    let world = World::new();
    world.unlock().await;
    let auth = bearer(&create_token(
        &world,
        "tracker",
        &["ingest:my_tracker"],
        "owner",
    ));
    let event = json!({"type":"watch", "title":"Fixture", "started_at":"2026-11-15T10:00:00Z"});
    for (path, body) in [
        ("events", event.clone()),
        ("batch", json!({"events":[event]})),
        (
            "now",
            json!({"slot":"music", "title":"Fixture", "active":true, "ttl_seconds":120}),
        ),
    ] {
        let response = world
            .send(
                "POST",
                &format!("/v1/ingest/{path}?unexpected=1"),
                &[("authorization", &auth)],
                Some(body),
            )
            .await;
        assert_eq!(response.status, 400, "{path}");
    }
}
