//! Integration tests for `GET /v1/changes` (cursor change feed) and `/v1/webhooks`
//! (opt-in signed webhooks). Synthetic vaults only.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_crypto::local_identity::hmac_sha256;
use kapi_store::webhooks;
use serde_json::{json, Value};

fn make_event(id: &str, event_type: &str, source: &str, title: &str) -> kapi_model::Event {
    let val = json!({
        "id": id,
        "kind": "span",
        "type": event_type,
        "source": source,
        "device_id": "00000000-0000-4000-8000-000000000001",
        "dedup_key": format!("{source}:{id}"),
        "title": title,
        "started_at": "2026-11-01T20:00:00Z",
        "duration_s": 1800,
        "meta": {}
    });
    kapi_model::Event::from_value(&val).unwrap()
}

fn create_view_token(
    world: &World,
    admin: &str,
    name: &str,
    event_types: &[&str],
) -> (String, String) {
    let view_reply = world.send_sync(
        "POST",
        "/v1/views",
        &[("Authorization", admin)],
        Some(json!({
            "name": name,
            "event_types": event_types,
            "now_slots": [],
            "usage_kinds": [],
            "show_device_names": false
        })),
    );
    assert_eq!(view_reply.status, 201);
    let view_id = view_reply.json()["id"].as_str().unwrap().to_owned();
    let tok_reply = world.send_sync(
        "POST",
        "/v1/tokens",
        &[("Authorization", admin)],
        Some(json!({
            "name": format!("{name}-tok"),
            "scopes": ["read"],
            "view": view_id
        })),
    );
    assert_eq!(tok_reply.status, 201);
    let bearer = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());
    (view_id, bearer)
}

impl World {
    fn send_sync(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        futures_lite_block(self.send(method, path, headers, body))
    }
}

fn futures_lite_block<F: std::future::Future>(fut: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_feed_cursor_pagination_and_view_isolation() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let owner_read = tokens.read.as_str();

    let (view_id, restricted_read) = create_view_token(&world, admin, "watch-only", &["watch"]);

    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[
            make_event("chg-w1", "watch", "trakt", "Dune"),
            make_event("chg-w2", "watch", "trakt", "Hidden Movie"),
            make_event("chg-l1", "listen", "lastfm", "Secret Track"),
        ])
        .unwrap();

    // Private and public reviews
    let r_priv = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:100",
            &[("Authorization", admin)],
            Some(json!({"title": "Private Film", "rating": 7, "body": "Gizli", "visibility": "private"})),
        )
        .await;
    assert_eq!(r_priv.status, 200);
    let r_pub = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:200",
            &[("Authorization", admin)],
            Some(json!({"title": "Public Film", "rating": 9, "body": "Açık", "visibility": "public"})),
        )
        .await;
    assert_eq!(r_pub.status, 200);
    let r_del = world
        .send(
            "DELETE",
            "/v1/reviews/movie/tmdb:100",
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(r_del.status, 204);

    // Owner paginates with limit=2 across all 6 changes
    let mut seen_ids = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let path = match &cursor {
            Some(c) => format!("/v1/changes?limit=2&cursor={c}"),
            None => "/v1/changes?limit=2".to_owned(),
        };
        let reply = world
            .send("GET", &path, &[("Authorization", owner_read)], None)
            .await;
        assert_eq!(reply.status, 200);
        contract.check("GET", "/v1/changes", &reply);
        let body = reply.json();
        for ch in body["changes"].as_array().unwrap() {
            seen_ids.push((
                ch["type"].as_str().unwrap().to_owned(),
                ch["id"].as_str().unwrap().to_owned(),
            ));
        }
        pages += 1;
        let next = body["next_cursor"].as_str().unwrap().to_owned();
        if !body["has_more"].as_bool().unwrap() {
            cursor = Some(next);
            break;
        }
        cursor = Some(next);
    }
    assert_eq!(pages, 3);
    assert_eq!(seen_ids.len(), 6);
    assert!(seen_ids
        .iter()
        .any(|(t, id)| t == "review.deleted" && id == "movie:tmdb:100"));

    // Polling again with last cursor yields empty page
    let tail = world
        .send(
            "GET",
            &format!("/v1/changes?cursor={}", cursor.unwrap()),
            &[("Authorization", owner_read)],
            None,
        )
        .await;
    assert_eq!(tail.status, 200);
    assert_eq!(tail.json()["changes"].as_array().unwrap().len(), 0);
    assert_eq!(tail.json()["has_more"], false);

    // Restricted view sees watch events + public review only (no listen, no private review, no delete)
    let r_reply = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(r_reply.status, 200);
    let r_body = r_reply.json();
    let r_items: Vec<(String, String)> = r_body["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["type"].as_str().unwrap().to_owned(),
                c["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        r_items,
        vec![
            ("event.created".to_owned(), "chg-w1".to_owned()),
            ("event.created".to_owned(), "chg-w2".to_owned()),
            ("review.updated".to_owned(), "movie:tmdb:200".to_owned()),
        ]
    );
    let restricted_cursor = r_body["next_cursor"].as_str().unwrap().to_owned();

    // Mutate view rules -> old cursor must return 409 CURSOR_EXPIRED
    let rule_reply = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("Authorization", admin)],
            Some(json!({"field": "title", "value": "Hidden Movie"})),
        )
        .await;
    assert_eq!(rule_reply.status, 201);

    let expired = world
        .send(
            "GET",
            &format!("/v1/changes?cursor={restricted_cursor}"),
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(expired.status, 409);
    assert_eq!(expired.json()["code"], "CURSOR_EXPIRED");

    // Re-reading without cursor hides "Hidden Movie"
    let fresh = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(fresh.status, 200);
    let fresh_body = fresh.json();
    let fresh_ids: Vec<&str> = fresh_body["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(!fresh_ids.contains(&"chg-w2"));
    assert!(fresh_ids.contains(&"chg-w1"));

    // Auth and malformed cursor checks
    assert_eq!(
        world.send("GET", "/v1/changes", &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/changes?cursor=badcursor",
                &[("Authorization", owner_read)],
                None
            )
            .await
            .status,
        400
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_feed_enforces_full_kapi_views_hide_rules() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let (view_id, restricted_read) = create_view_token(
        &world,
        admin,
        "full-media-restricted",
        &["listen", "watch", "game"],
    );

    // Add rules targeting kapi-views field paths that Ingest::event_probe_of did not inspect:
    // meta.album -> title, subtitle -> artist, subtitle/meta.episode_title -> show/title,
    // meta.game -> game, and meta.app/meta.domain -> app/domain.
    for (field, value) in [
        ("title", "Hidden Album"),
        ("artist", "Hidden Subtitle Artist"),
        ("show", "Hidden Subtitle Show"),
        ("title", "Hidden Episode Subtitle"),
        ("game", "Hidden Meta Game"),
        ("app", "SecretApp"),
        ("domain", "secret.example"),
    ] {
        let r = world
            .send(
                "POST",
                &format!("/v1/views/{view_id}/rules"),
                &[("Authorization", admin)],
                Some(json!({"field": field, "value": value})),
            )
            .await;
        assert_eq!(r.status, 201, "rule {field}={value}");
    }

    let make = |id: &str,
                event_type: &str,
                source: &str,
                title: &str,
                subtitle: Option<&str>,
                meta: Value| {
        let mut val = json!({
            "id": id,
            "kind": "span",
            "type": event_type,
            "source": source,
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": format!("{source}:{id}"),
            "title": title,
            "started_at": "2026-11-01T20:00:00Z",
            "duration_s": 600,
            "meta": meta,
        });
        if let Some(sub) = subtitle {
            val["subtitle"] = json!(sub);
        }
        kapi_model::Event::from_value(&val).unwrap()
    };

    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[
            make(
                "chg-hide-album",
                "listen",
                "lastfm",
                "Benign Track",
                Some("Benign Artist"),
                json!({"album": "Hidden Album"}),
            ),
            make(
                "chg-hide-sub-artist",
                "listen",
                "lastfm",
                "Another Track",
                Some("Hidden Subtitle Artist"),
                json!({}),
            ),
            make(
                "chg-hide-sub-show",
                "watch",
                "trakt",
                "Episode One",
                Some("Hidden Subtitle Show"),
                json!({}),
            ),
            make(
                "chg-hide-ep-title",
                "watch",
                "trakt",
                "Benign Show",
                None,
                json!({"episode_title": "Hidden Episode Subtitle"}),
            ),
            make(
                "chg-hide-meta-game",
                "game",
                "steam",
                "Generic Launcher",
                None,
                json!({"game": "Hidden Meta Game"}),
            ),
            make(
                "chg-hide-app",
                "watch",
                "ingest",
                "Window Event",
                None,
                json!({"app": "SecretApp"}),
            ),
            make(
                "chg-hide-domain",
                "watch",
                "ingest",
                "Browser Event",
                None,
                json!({"domain": "secret.example"}),
            ),
            make(
                "chg-visible-ok",
                "listen",
                "lastfm",
                "Allowed Track",
                Some("Allowed Artist"),
                json!({"album": "Allowed Album"}),
            ),
        ])
        .unwrap();

    // Verify /v1/timeline and /v1/changes agree: only `chg-visible-ok` is visible.
    let timeline = world
        .send(
            "GET",
            "/v1/timeline",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(timeline.status, 200);
    let timeline_json = timeline.json();
    let tl_ids: Vec<&str> = timeline_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(tl_ids, vec!["chg-visible-ok"]);

    let changes = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(changes.status, 200);
    let changes_json = changes.json();
    let ch_ids: Vec<&str> = changes_json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ch_ids, vec!["chg-visible-ok"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn webhooks_auth_one_time_secret_validation_signing_and_delete() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // 401 without auth, 403/404 with read-only token
    assert_eq!(
        world.send("GET", "/v1/webhooks", &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send("POST", "/v1/webhooks", &[], Some(json!({})))
            .await
            .status,
        401
    );
    assert_eq!(
        world
            .send("GET", "/v1/webhooks", &[("Authorization", read)], None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", read)],
                Some(json!({"name": "h", "url": "https://example.com/hook", "events": ["event.created"]})),
            )
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/webhooks/missing",
                &[("Authorization", read)],
                None
            )
            .await
            .status,
        403
    );

    // Reject public http://, userinfo, invalid event, port 0, metadata, and SSRF targets
    for bad in [
        json!({"name": "h1", "url": "http://example.com/hook", "events": ["event.created"]}),
        json!({"name": "h2", "url": "https://user:pass@example.com/hook", "events": ["event.created"]}),
        json!({"name": "h3", "url": "https://example.com/hook", "events": ["unknown.event"]}),
        json!({"name": "h4", "url": "http://127.0.0.1:9999/hook", "events": ["event.created"]}),
        json!({"name": "h5", "url": "https://169.254.169.254/hook", "events": ["event.created"]}),
        json!({"name": "h6", "url": "https://127.0.0.1/hook", "events": ["event.created"]}),
        json!({"name": "h7", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"]}),
        json!({"name": "h8", "url": "https://example.com:0/hook", "events": ["event.created"]}),
        json!({"name": "h9", "url": "https://169.254.169.254/hook", "events": ["event.created"], "allow_local": true}),
        json!({"name": "h10", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"], "allow_local": true}),
    ] {
        let r = world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", admin)],
                Some(bad),
            )
            .await;
        assert_eq!(r.status, 400);
    }

    // Valid https:// webhook: disabled by default, secret returned once
    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "primary",
                "url": "https://example.com/kapi-hook",
                "events": ["event.created", "review.updated"]
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    contract.check("POST", "/v1/webhooks", &created);
    let cbody = created.json();
    let id = cbody["id"].as_str().unwrap().to_owned();
    let secret = cbody["secret"].as_str().unwrap().to_owned();
    assert_eq!(secret.len(), 64);
    assert_eq!(cbody["enabled"], false);

    // Local http:// allowed explicitly with allow_local: true
    let local_wh = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "local",
                "url": "http://127.0.0.1:8088/hook",
                "events": ["sync.completed"],
                "allow_local": true
            })),
        )
        .await;
    assert_eq!(local_wh.status, 201);

    // GET /v1/webhooks never leaks secret or secret_hex
    let listed = world
        .send("GET", "/v1/webhooks", &[("Authorization", admin)], None)
        .await;
    assert_eq!(listed.status, 200);
    contract.check("GET", "/v1/webhooks", &listed);
    let raw_list = serde_json::to_string(&listed.json()).unwrap();
    assert!(!raw_list.contains(&secret));
    assert!(!raw_list.contains("secret_hex"));
    assert!(!raw_list.contains("\"secret\""));

    // HMAC signature verification
    let ts = 1_766_000_000_i64;
    let payload = br#"{"type":"event.created","id":"e1"}"#;
    let sig = webhooks::sign_payload(&secret, ts, payload).unwrap();
    let mut msg = format!("{ts}.").into_bytes();
    msg.extend_from_slice(payload);
    let expected = format!(
        "sha256={}",
        hex::encode(hmac_sha256(&hex::decode(&secret).unwrap(), &msg))
    );
    assert_eq!(sig, expected);

    // DELETE existing -> 204, missing -> 404
    let del = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del.status, 204);
    let del_again = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del_again.status, 404);
}

#[derive(Default)]
struct MockWebhookBackend {
    requests: std::sync::Mutex<Vec<kapi_api::webhook_worker::WebhookDeliveryRequest>>,
    outcomes: std::sync::Mutex<
        std::collections::VecDeque<kapi_api::webhook_worker::WebhookDeliveryOutcome>,
    >,
}

impl MockWebhookBackend {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    fn push_outcomes(&self, list: &[kapi_api::webhook_worker::WebhookDeliveryOutcome]) {
        let mut q = self.outcomes.lock().unwrap();
        for o in list {
            q.push_back(*o);
        }
    }

    fn take_requests(&self) -> Vec<kapi_api::webhook_worker::WebhookDeliveryRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl kapi_api::webhook_worker::WebhookDeliveryBackend for MockWebhookBackend {
    fn deliver(
        &self,
        req: kapi_api::webhook_worker::WebhookDeliveryRequest,
    ) -> kapi_api::runner::BoxFuture<'_, kapi_api::webhook_worker::WebhookDeliveryOutcome> {
        self.requests.lock().unwrap().push(req);
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(kapi_api::webhook_worker::WebhookDeliveryOutcome::Delivered);
        Box::pin(async move { outcome })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_delivers_signed_events_skips_disabled_unsubscribed_and_history() {
    use kapi_api::webhook_worker::{run_once, WebhookDeliveryOptions};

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
    let r0 = run_once(&world.app.state, backend.as_ref(), &opts).await;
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
    let r1 = run_once(&world.app.state, backend.as_ref(), &opts).await;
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

    let r2 = run_once(&world.app.state, backend.as_ref(), &opts).await;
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
    let r3 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(r3.delivered, 0);
    assert!(backend.take_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_runner_exponential_backoff_retry_and_poison_advancement() {
    use kapi_api::webhook_worker::{run_once, WebhookDeliveryOptions, WebhookDeliveryOutcome};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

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
    let t1 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t1.retryable_failures, 1);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance only 5s -> still in backoff, must NOT re-attempt.
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t_wait = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t_wait.delivered, 0);
    assert_eq!(t_wait.retryable_failures, 0);
    assert!(backend.take_requests().is_empty());

    // Advance another 5s (total +10s) -> Attempt 2 on ev-retry -> RetryableFailure (failures=2, backoff=20s).
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t2 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t2.retryable_failures, 1);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance 15s (< 20s) -> still in backoff.
    world.clock.fetch_add(15_000_000, Ordering::SeqCst);
    assert!(backend.take_requests().is_empty());
    let t_wait2 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t_wait2.retryable_failures, 0);
    assert!(backend.take_requests().is_empty());

    // Advance 5s (total +20s) -> Attempt 3 on ev-retry succeeds, then immediately attempts ev-poison (Attempt 1 -> fails).
    world.clock.fetch_add(5_000_000, Ordering::SeqCst);
    let t3 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t3.delivered, 1);
    assert_eq!(t3.retryable_failures, 1);
    let reqs = backend.take_requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].delivery_id, format!("{wh_id}:1"));
    assert_eq!(reqs[1].delivery_id, format!("{wh_id}:2"));

    // Advance 10s -> Attempt 2 on ev-poison fails (backoff 20s).
    world.clock.fetch_add(10_000_000, Ordering::SeqCst);
    let t4 = run_once(&world.app.state, backend.as_ref(), &opts).await;
    assert_eq!(t4.retryable_failures, 1);
    assert_eq!(t4.dropped_poison, 0);
    assert_eq!(backend.take_requests().len(), 1);

    // Advance 20s -> Attempt 3 on ev-poison hits max_attempts=3 -> advances cursor past seq 2 and resets failures!
    world.clock.fetch_add(20_000_000, Ordering::SeqCst);
    let t5 = run_once(&world.app.state, backend.as_ref(), &opts).await;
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
    use kapi_api::webhook_worker::{run_once, WebhookDeliveryOptions};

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
        backend.as_ref(),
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
    use kapi_api::runner::BoxFuture;
    use kapi_api::webhook_worker::{
        run_once, WebhookDeliveryBackend, WebhookDeliveryOptions, WebhookDeliveryOutcome,
        WebhookDeliveryRequest,
    };
    use kapi_store::webhooks;
    use std::sync::Arc;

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

    let backend = DisablingBackend {
        db: Arc::clone(&db),
        webhook_id: wh_id.clone(),
        delivered: std::sync::Mutex::new(Vec::new()),
    };
    let report = run_once(
        &world.app.state,
        &backend,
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
        plain_backend.as_ref(),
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
        plain_backend.as_ref(),
        &WebhookDeliveryOptions::default(),
    )
    .await;
    assert_eq!(after_new.delivered, 1);
    let reqs = plain_backend.take_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].delivery_id, format!("{wh_id}:4"));
}
