//! Integration tests for the background webhook delivery worker (`WebhookDeliveryRunner`):
//! delivery, backoff/poison handling, concurrency, cancellation, and view-policy scoping.
//! Synthetic vaults only.
use crate::common;
use crate::webhook_helpers::{create_view_token, make_event, HangingBackend, MockWebhookBackend};
use common::contract::{load, Contract};
use common::*;
use kapi_api::runner::BoxFuture;
use kapi_api::webhook_worker::{
    run_once, WebhookDeliveryBackend, WebhookDeliveryOptions, WebhookDeliveryOutcome,
    WebhookDeliveryRequest,
};
use kapi_store::webhooks;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_delivers_signed_events_skips_disabled_unsubscribed_and_history() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    // 1. Pre-existing change_log entry before any webhook exists must NOT be replayed.
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("pre-history-1", "listen", "lastfm", "Old Track")])
            .unwrap();
    }

    // 2. Create one enabled webhook subscribed only to `event.created`, and one disabled webhook.
    let enabled_res = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "enabled-events",
                "url": "https://example.com/hook-enabled",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(enabled_res.status, 201);
    let enabled_id = enabled_res.json()["id"].as_str().unwrap().to_owned();
    let enabled_secret = enabled_res.json()["secret"].as_str().unwrap().to_owned();

    let disabled_res = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "disabled-events",
                "url": "https://example.com/hook-disabled",
                "events": ["event.created"],
                "enabled": false
            })),
        )
        .await;
    assert_eq!(disabled_res.status, 201);

    let backend = MockWebhookBackend::new();
    let opts = WebhookDeliveryOptions::default();

    // Tick immediately after creation -> historical event must not be delivered.
    let r0 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(r0.delivered, 0);
    assert!(backend.take_requests().is_empty());

    // 3. Emit a non-subscribed event (`review.updated`) followed by a subscribed event (`event.created`).
    let rev = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:901",
            &[("Authorization", admin)],
            Some(json!({"title": "Arrival", "rating": 9, "body": "Great", "visibility": "public"})),
        )
        .await;
    assert_eq!(rev.status, 200);

    // Tick with only the non-subscribed review change -> nothing delivered, cursor advances!
    let r1 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(r1.delivered, 0);
    assert_eq!(r1.skipped, 1);
    assert!(backend.take_requests().is_empty());
    {
        let live = world.app.state.live().unwrap();
        let state = webhooks::load_delivery_state(&live.db, &enabled_id)
            .unwrap()
            .unwrap();
        assert_eq!(state.last_seq, 2);
    }

    // Now emit a subscribed `event.created`.
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("live-ev-1", "watch", "trakt", "Dune 2")])
            .unwrap();
    }

    let r2 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(r2.delivered, 1);
    let reqs = backend.take_requests();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.url, "https://example.com/hook-enabled");
    assert_eq!(req.event_type, "event.created");
    assert_eq!(req.delivery_id, format!("{enabled_id}:3"));

    // Verify HMAC-SHA256 signature and payload schema.
    let expected_sig = webhooks::sign_payload(&enabled_secret, req.timestamp, &req.body).unwrap();
    assert_eq!(req.signature, expected_sig);
    let body_json: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(body_json["event"], "event.created");
    assert_eq!(body_json["id"], "live-ev-1");
    assert_eq!(body_json["seq"], 3);
    assert_eq!(body_json["delivered_at"], req.timestamp);
    assert!(body_json["created_at"].as_i64().is_some());

    // Subsequent tick has nothing new to deliver.
    let r3 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(r3.delivered, 0);
    assert!(backend.take_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_exponential_backoff_retry_and_poison_advancement() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "retry-hook",
                "url": "https://example.com/retry",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    let wh_id = created.json()["id"].as_str().unwrap().to_owned();

    // Emit two events: ev-retry (succeeds on 3rd attempt) and ev-poison (fails max_attempts times).
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[
                make_event("ev-retry", "listen", "lastfm", "Retry Track"),
                make_event("ev-poison", "listen", "lastfm", "Poison Track"),
            ])
            .unwrap();
    }

    let backend = MockWebhookBackend::new();
    let opts = WebhookDeliveryOptions {
        poll_interval: Duration::from_secs(1),
        base_backoff: Duration::from_secs(10),
        max_backoff: Duration::from_secs(60),
        max_attempts: 3,
        batch_size: 50,
        max_concurrency: 4,
    };

    // Script: ev-retry fails twice (10s, 20s backoff) then succeeds; ev-poison fails 3 times -> dropped.
    backend.push_outcomes(&[
        WebhookDeliveryOutcome::RetryableFailure,
        WebhookDeliveryOutcome::RetryableFailure,
        WebhookDeliveryOutcome::Delivered,
        WebhookDeliveryOutcome::RetryableFailure,
        WebhookDeliveryOutcome::RetryableFailure,
        WebhookDeliveryOutcome::RetryableFailure,
    ]);

    // Attempt 1 on ev-retry -> RetryableFailure (failures=1, backoff=10s).
    let t1 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t1.retryable_failures, 1);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance only 5s -> still in backoff, must NOT re-attempt.
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t_wait = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t_wait.delivered, 0);
    assert_eq!(t_wait.retryable_failures, 0);
    assert!(backend.take_requests().is_empty());

    // Advance another 5s (total +10s) -> Attempt 2 on ev-retry -> RetryableFailure (failures=2, backoff=20s).
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t2 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t2.retryable_failures, 1);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance 15s (< 20s) -> still in backoff.
    world.clock.fetch_add(15_000_000, Ordering::SeqCst);
    assert!(backend.take_requests().is_empty());
    let t_wait2 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t_wait2.retryable_failures, 0);
    assert!(backend.take_requests().is_empty());

    // Advance 5s (total +20s) -> Attempt 3 on ev-retry succeeds, then immediately attempts ev-poison (Attempt 1 -> fails).
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t3 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t3.delivered, 1);
    assert_eq!(t3.retryable_failures, 1);
    let reqs = backend.take_requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].delivery_id, format!("{wh_id}:1"));
    assert_eq!(reqs[1].delivery_id, format!("{wh_id}:2"));

    // Advance 10s -> Attempt 2 on ev-poison fails (backoff 20s).
    world.clock.fetch_add(10_000_000, Ordering::SeqCst);
    let t4 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t4.retryable_failures, 1);
    assert_eq!(t4.dropped_poison, 0);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance 20s -> Attempt 3 on ev-poison hits max_attempts=3 -> advances cursor past seq 2 and resets failures!
    world.clock.fetch_add(20_000_000, Ordering::SeqCst);
    let t5 = run_once(&world.app.state, backend.clone(), &opts).await;
    assert_eq!(t5.retryable_failures, 1);
    assert_eq!(t5.dropped_poison, 1);
    assert_eq!(backend.take_requests().len(), 1);

    {
        let live = world.app.state.live().unwrap();
        let st = webhooks::load_delivery_state(&live.db, &wh_id)
            .unwrap()
            .unwrap();
        assert_eq!(st.last_seq, 2);
        assert_eq!(st.failures, 0);
        assert_eq!(st.next_retry_at, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_stops_cleanly_when_vault_locked() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "lock-hook",
                "url": "https://example.com/lock",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);

    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("ev-before-lock", "listen", "lastfm", "Locked")])
            .unwrap();
    }

    // Lock the vault before running a tick.
    world.app.state.lifecycle().await.lock(true).await;

    let backend = MockWebhookBackend::new();
    let report = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(report.delivered, 0);
    assert_eq!(report.retryable_failures, 0);
    assert_eq!(report.permanent_failures, 0);
    assert!(backend.take_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_stops_mid_batch_when_hook_disabled_and_skips_disabled_period_on_reenable() {
    struct DisablingBackend {
        db: Arc<kapi_store::Database>,
        webhook_id: String,
        delivered: std::sync::Mutex<Vec<String>>,
    }

    impl WebhookDeliveryBackend for DisablingBackend {
        fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome> {
            self.delivered.lock().unwrap().push(req.delivery_id);
            // Simulate operator disabling the webhook while the first delivery is in flight.
            let _ = webhooks::set_webhook_enabled(&self.db, &self.webhook_id, false);
            Box::pin(async { WebhookDeliveryOutcome::Delivered })
        }
    }

    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "mid-batch-disable",
                "url": "https://example.com/disable",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    let wh_id = created.json()["id"].as_str().unwrap().to_owned();

    let db = {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[
                make_event("ev-mb-1", "listen", "lastfm", "First"),
                make_event("ev-mb-2", "listen", "lastfm", "Second"),
            ])
            .unwrap();
        Arc::clone(&live.db)
    };

    let backend = Arc::new(DisablingBackend {
        db: Arc::clone(&db),
        webhook_id: wh_id.clone(),
        delivered: std::sync::Mutex::new(Vec::new()),
    });
    let report = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    // Only the first event was attempted; disabling mid-flight stopped the second delivery.
    assert_eq!(report.delivered, 1);
    assert_eq!(
        *backend.delivered.lock().unwrap(),
        vec![format!("{wh_id}:1")]
    );

    // Another event arrives while disabled; re-enabling must NOT replay it or ev-mb-2.
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("ev-mb-3", "listen", "lastfm", "WhileDisabled")])
            .unwrap();
    }
    assert!(webhooks::set_webhook_enabled(&db, &wh_id, true).unwrap());
    let plain_backend = MockWebhookBackend::new();
    let after_reenable = run_once(
        &world.app.state,
        plain_backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(after_reenable.delivered, 0);
    assert!(plain_backend.take_requests().is_empty());

    // A brand-new event after re-enabling IS delivered.
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("ev-mb-4", "listen", "lastfm", "AfterReenable")])
            .unwrap();
    }
    let after_new = run_once(
        &world.app.state,
        plain_backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(after_new.delivered, 1);
    let reqs = plain_backend.take_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].delivery_id, format!("{wh_id}:4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_excludes_private_reviews_and_delivers_public_reviews() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "review-hook",
                "url": "https://example.com/reviews",
                "events": ["review.updated", "review.deleted"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);

    // 1. Create and delete a private review -> zero deliveries.
    let priv_put = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:701",
            &[("Authorization", admin)],
            Some(json!({"title": "Secret Film", "rating": 8, "body": "Private note", "visibility": "private"})),
        )
        .await;
    assert_eq!(priv_put.status, 200);
    let priv_del = world
        .send(
            "DELETE",
            "/v1/reviews/movie/tmdb:701",
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(priv_del.status, 204);

    let backend = MockWebhookBackend::new();
    let r_priv = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(r_priv.delivered, 0);
    assert_eq!(r_priv.skipped, 2);
    assert!(backend.take_requests().is_empty());

    // 2. Create and delete a public review -> both review.updated and review.deleted delivered.
    let pub_put = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:702",
            &[("Authorization", admin)],
            Some(json!({"title": "Open Film", "rating": 9, "body": "Public note", "visibility": "public"})),
        )
        .await;
    assert_eq!(pub_put.status, 200);
    let pub_del = world
        .send(
            "DELETE",
            "/v1/reviews/movie/tmdb:702",
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(pub_del.status, 204);

    let r_pub = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(r_pub.delivered, 2);
    let reqs = backend.take_requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].event_type, "review.updated");
    assert_eq!(reqs[1].event_type, "review.deleted");
    let b0: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    let b1: Value = serde_json::from_slice(&reqs[1].body).unwrap();
    assert_eq!(b0["id"], "movie:tmdb:702");
    assert_eq!(b1["id"], "movie:tmdb:702");

    // 3. Legacy rows with visibility IS NULL: review.deleted fails closed; review.updated checks live review.
    let live_pub = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:703",
            &[("Authorization", admin)],
            Some(json!({"title": "Legacy Pub", "rating": 8, "body": "ok", "visibility": "public"})),
        )
        .await;
    assert_eq!(live_pub.status, 200);
    let _ = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    backend.take_requests();

    {
        let live = world.app.state.live().unwrap();
        live.db
            .transaction(|c| {
                kapi_store::changes::append_change_in(c, "review.deleted", "movie:tmdb:703", None)?;
                kapi_store::changes::append_change_in(c, "review.updated", "movie:tmdb:703", None)
            })
            .unwrap();
    }
    let r_leg = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(r_leg.delivered, 1);
    assert_eq!(r_leg.skipped, 1);
    let leg_reqs = backend.take_requests();
    assert_eq!(leg_reqs.len(), 1);
    assert_eq!(leg_reqs[0].event_type, "review.updated");
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_delivers_targets_concurrently_without_head_of_line_blocking() {
    struct BarrierBackend {
        slow_url: String,
        fast_done_tx: watch::Sender<bool>,
        fast_done_rx: watch::Receiver<bool>,
        fast_order: std::sync::Mutex<Vec<String>>,
        slow_order: std::sync::Mutex<Vec<String>>,
    }

    impl WebhookDeliveryBackend for BarrierBackend {
        fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome> {
            let is_slow = req.url == self.slow_url;
            let mut rx = self.fast_done_rx.clone();
            let delivery_id = req.delivery_id;
            Box::pin(async move {
                if is_slow {
                    // Would deadlock if targets ran sequentially! Only unblocks once the fast
                    // target finishes its deliveries concurrently.
                    let _ = rx.wait_for(|done| *done).await;
                    self.slow_order.lock().unwrap().push(delivery_id);
                } else {
                    let mut fast = self.fast_order.lock().unwrap();
                    fast.push(delivery_id);
                    if fast.len() == 2 {
                        let _ = self.fast_done_tx.send(true);
                    }
                }
                WebhookDeliveryOutcome::Delivered
            })
        }
    }

    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    // Register slow target first so sequential execution would stall on it before fast target.
    let slow = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "slow-hook",
                "url": "https://example.com/slow",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(slow.status, 201);
    let slow_id = slow.json()["id"].as_str().unwrap().to_owned();

    let fast = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "fast-hook",
                "url": "https://example.com/fast",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(fast.status, 201);
    let fast_id = fast.json()["id"].as_str().unwrap().to_owned();

    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[
                make_event("hol-1", "listen", "lastfm", "Track 1"),
                make_event("hol-2", "listen", "lastfm", "Track 2"),
            ])
            .unwrap();
    }

    let (fast_done_tx, fast_done_rx) = watch::channel(false);
    let backend = Arc::new(BarrierBackend {
        slow_url: "https://example.com/slow".to_owned(),
        fast_done_tx,
        fast_done_rx,
        fast_order: std::sync::Mutex::new(Vec::new()),
        slow_order: std::sync::Mutex::new(Vec::new()),
    });

    let report = tokio::time::timeout(
        Duration::from_secs(5),
        run_once(
            &world.app.state,
            backend.clone(),
            &WebhookDeliveryOptions::default(),
        ),
    )
    .await
    .expect("fast target must not be blocked by slow target");

    assert_eq!(report.delivered, 4);
    // Per-target ordering remains strictly sequential.
    assert_eq!(
        *backend.fast_order.lock().unwrap(),
        vec![format!("{fast_id}:1"), format!("{fast_id}:2")]
    );
    assert_eq!(
        *backend.slow_order.lock().unwrap(),
        vec![format!("{slow_id}:1"), format!("{slow_id}:2")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_cancels_in_flight_delivery_on_delete_and_redacts_request_debug() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "cancel-hook",
                "url": "https://example.com/secret-path-token",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    let wh_id = created.json()["id"].as_str().unwrap().to_owned();

    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("cancel-ev-1", "listen", "lastfm", "Track")])
            .unwrap();
    }

    let (backend, started) = HangingBackend::new();

    let state = Arc::clone(&world.app.state);
    let run_backend = Arc::clone(&backend);
    let handle = tokio::spawn(async move {
        run_once(&state, run_backend, &WebhookDeliveryOptions::default()).await
    });

    // Wait until delivery enters `backend.deliver`, then delete the webhook via HTTP API.
    started.notified().await;
    let del = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{wh_id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del.status, 204);

    // `run_once` must abort the hanging delivery promptly and commit nothing.
    let report = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("in-flight delivery must be cancelled on DELETE")
        .unwrap();
    assert_eq!(report.delivered, 0);
    assert_eq!(report.retryable_failures, 0);
    assert_eq!(report.permanent_failures, 0);

    // Delivery state must remain absent (not resurrected).
    {
        let live = world.app.state.live().unwrap();
        assert!(webhooks::load_delivery_state(&live.db, &wh_id)
            .unwrap()
            .is_none());
    }

    // KAPI-311: WebhookDeliveryRequest::fmt(Debug) must redact URL, signature, and body.
    let dbg = backend.debug_snapshot().unwrap();
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains("secret-path-token"));
    assert!(!dbg.contains("sha256="));
    assert!(!dbg.contains("cancel-ev-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_scoped_to_restricted_view_enforces_hide_rules_and_excludes_private_reviews() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    // Create a restricted view that only allows `listen` events and hides a specific artist.
    let (view_id, _) = create_view_token(&world, admin, "listen-filtered", &["listen"]).await;
    let rule = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("Authorization", admin)],
            Some(json!({"field": "artist", "value": "Hidden Artist"})),
        )
        .await;
    assert_eq!(rule.status, 201);

    // Invalid/unknown view_id must be rejected with 400.
    let bad_view = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "bad-view-hook",
                "url": "https://example.com/bad-view",
                "events": ["event.created"],
                "enabled": true,
                "view_id": "nonexistent-view"
            })),
        )
        .await;
    assert_eq!(bad_view.status, 400);

    // Create webhook bound to the restricted view and verify OpenAPI contract.
    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "view-scoped-hook",
                "url": "https://example.com/view-hook",
                "events": ["event.created", "review.updated", "review.deleted"],
                "enabled": true,
                "view_id": view_id
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    contract.check("POST", "/v1/webhooks", &created);
    assert_eq!(created.json()["view_id"], view_id);

    let listed = world
        .send("GET", "/v1/webhooks", &[("Authorization", admin)], None)
        .await;
    assert_eq!(listed.status, 200);
    contract.check("GET", "/v1/webhooks", &listed);
    assert_eq!(listed.json()["webhooks"][0]["view_id"], view_id);

    // Emit: hidden-artist listen, visible-artist listen, disallowed watch event, and a private review.
    let make_listen = |id: &str, title: &str, artist: &str| {
        kapi_model::Event::from_value(&json!({
            "id": id,
            "kind": "span",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": format!("lastfm:{id}"),
            "title": title,
            "subtitle": artist,
            "started_at": "2026-11-01T20:00:00Z",
            "duration_s": 210,
            "meta": {"artist": artist}
        }))
        .unwrap()
    };
    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[
                make_listen("vw-hidden", "Secret Song", "Hidden Artist"),
                make_listen("vw-visible", "Public Song", "Visible Artist"),
                make_event("vw-watch", "watch", "trakt", "Disallowed Watch"),
            ])
            .unwrap();
    }
    let priv_rev = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:810",
            &[("Authorization", admin)],
            Some(json!({"title": "Private Review", "rating": 7, "body": "Secret", "visibility": "private"})),
        )
        .await;
    assert_eq!(priv_rev.status, 200);

    let backend = MockWebhookBackend::new();
    let report = run_once(
        &world.app.state,
        backend.clone(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(report.delivered, 1);
    let reqs = backend.take_requests();
    assert_eq!(reqs.len(), 1);
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["event"], "event.created");
    assert_eq!(body["id"], "vw-visible");
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_cancels_in_flight_delivery_on_disable() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "disable-cancel-hook",
                "url": "https://example.com/disable-cancel",
                "events": ["event.created"],
                "enabled": true
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    let wh_id = created.json()["id"].as_str().unwrap().to_owned();

    {
        let live = world.app.state.live().unwrap();
        live.ingest
            .submit_events(&[make_event("disable-ev-1", "listen", "lastfm", "Track")])
            .unwrap();
    }

    let (backend, started) = HangingBackend::new();

    let state = Arc::clone(&world.app.state);
    let handle =
        tokio::spawn(
            async move { run_once(&state, backend, &WebhookDeliveryOptions::default()).await },
        );

    // Wait until delivery is in flight, then disable via AppState::set_webhook_enabled.
    started.notified().await;
    assert!(world.app.state.set_webhook_enabled(&wh_id, false).unwrap());

    // Delivery must abort promptly without advancing cursor.
    let report = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("in-flight delivery must be cancelled on disable")
        .unwrap();
    assert_eq!(report.delivered, 0);
    assert_eq!(report.retryable_failures, 0);
    assert_eq!(report.permanent_failures, 0);

    {
        let live = world.app.state.live().unwrap();
        let st = webhooks::load_delivery_state(&live.db, &wh_id)
            .unwrap()
            .unwrap();
        assert_eq!(st.last_seq, 0);
    }
}
