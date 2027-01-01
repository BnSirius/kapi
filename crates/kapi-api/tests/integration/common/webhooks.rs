//! Shared synthetic helpers for `/v1/changes`, `/v1/webhooks`, and webhook delivery worker tests.
#![allow(dead_code)]

use crate::common::World;
use kapi_api::runner::BoxFuture;
use kapi_api::webhook_worker::{
    WebhookDeliveryBackend, WebhookDeliveryOutcome, WebhookDeliveryRequest,
};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub fn make_event(id: &str, event_type: &str, source: &str, title: &str) -> kapi_model::Event {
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

pub async fn create_view_token(
    world: &World,
    admin: &str,
    name: &str,
    event_types: &[&str],
) -> (String, String) {
    let view_reply = world
        .send(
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
        )
        .await;
    assert_eq!(view_reply.status, 201);
    let view_id = view_reply.json()["id"].as_str().unwrap().to_owned();
    let tok_reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("Authorization", admin)],
            Some(json!({
                "name": format!("{name}-tok"),
                "scopes": ["read"],
                "view": view_id
            })),
        )
        .await;
    assert_eq!(tok_reply.status, 201);
    let bearer = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());
    (view_id, bearer)
}

#[derive(Default)]
pub struct MockWebhookBackend {
    requests: Mutex<Vec<WebhookDeliveryRequest>>,
    outcomes: Mutex<VecDeque<WebhookDeliveryOutcome>>,
}

impl MockWebhookBackend {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn push_outcomes(&self, list: &[WebhookDeliveryOutcome]) {
        let mut q = self.outcomes.lock().unwrap();
        for o in list {
            q.push_back(*o);
        }
    }

    pub fn take_requests(&self) -> Vec<WebhookDeliveryRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl WebhookDeliveryBackend for MockWebhookBackend {
    fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome> {
        self.requests.lock().unwrap().push(req);
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(WebhookDeliveryOutcome::Delivered);
        Box::pin(async move { outcome })
    }
}

pub struct HangingBackend {
    started: Arc<Notify>,
    debug_snapshot: Mutex<Option<String>>,
}

impl HangingBackend {
    pub fn new() -> (Arc<Self>, Arc<Notify>) {
        let started = Arc::new(Notify::new());
        let backend = Arc::new(Self {
            started: Arc::clone(&started),
            debug_snapshot: Mutex::new(None),
        });
        (backend, started)
    }

    pub fn debug_snapshot(&self) -> Option<String> {
        self.debug_snapshot.lock().unwrap().clone()
    }
}

impl WebhookDeliveryBackend for HangingBackend {
    fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome> {
        *self.debug_snapshot.lock().unwrap() = Some(format!("{req:?}"));
        let started = Arc::clone(&self.started);
        Box::pin(async move {
            started.notify_one();
            std::future::pending::<WebhookDeliveryOutcome>().await
        })
    }
}
