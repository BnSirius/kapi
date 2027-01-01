//! Opt-in signed webhook registration and HMAC-SHA256 payload signing.
//!
//! Secrets are generated randomly (32 bytes, hex-encoded) and returned only once at creation.
//! `list_webhooks` never exposes `secret_hex`.
mod policy;
mod state;
mod store;
#[cfg(test)]
mod tests;

pub use policy::{
    is_always_forbidden_ip, is_webhook_ip_allowed, validate_webhook_events, validate_webhook_name,
    validate_webhook_url, WebhookTargetPolicy,
};
pub use state::{
    is_webhook_active, load_delivery_state, save_delivery_state, save_delivery_state_if_active,
};
pub use store::{
    create_webhook, create_webhook_with_view, delete_webhook, list_enabled_webhooks, list_webhooks,
    set_webhook_enabled,
};

use crate::{Error, Result};
use kapi_crypto::local_identity::hmac_sha256;
use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::Zeroizing;

pub const SIGNATURE_HEADER: &str = "x-kapi-signature-256";
pub const TIMESTAMP_HEADER: &str = "x-kapi-timestamp";
pub const MAX_WEBHOOKS: usize = 64;
pub const MAX_WEBHOOK_NAME_CHARS: usize = 120;
pub const MAX_WEBHOOK_URL_CHARS: usize = 2048;

pub const WEBHOOK_EVENTS: [&str; 5] = [
    "event.created",
    "review.updated",
    "review.deleted",
    "source.failed",
    "sync.completed",
];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WebhookPublic {
    pub id: String,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    #[serde(skip)]
    pub allow_local: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct CreatedWebhook {
    #[serde(flatten)]
    pub webhook: WebhookPublic,
    pub secret: String,
}

impl fmt::Debug for CreatedWebhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedWebhook")
            .field("id", &self.webhook.id)
            .field("name", &self.webhook.name)
            .field("url", &"<redacted>")
            .field("events", &self.webhook.events)
            .field("enabled", &self.webhook.enabled)
            .field("allow_local", &self.webhook.allow_local)
            .field("view_id", &self.webhook.view_id)
            .field("created_at", &self.webhook.created_at)
            .field("updated_at", &self.webhook.updated_at)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Internal delivery target for the background webhook runner.
///
/// Deliberately never implements `Serialize` and redacts `url` and `secret_hex` in `Debug`.
#[derive(Clone)]
pub struct WebhookDeliveryTarget {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub allow_local: bool,
    pub view_id: Option<String>,
    pub updated_at: i64,
    pub secret_hex: Zeroizing<String>,
}

impl fmt::Debug for WebhookDeliveryTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDeliveryTarget")
            .field("id", &self.id)
            .field("url", &"<redacted>")
            .field("events", &self.events)
            .field("allow_local", &self.allow_local)
            .field("view_id", &self.view_id)
            .field("updated_at", &self.updated_at)
            .field("secret_hex", &"<redacted>")
            .finish()
    }
}

/// Per-webhook delivery cursor and retry state persisted in `webhook_delivery_state`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookDeliveryState {
    #[serde(default)]
    pub last_seq: i64,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub next_retry_at: i64,
}

/// Sign a webhook payload body using HMAC-SHA256: `sha256=<hex>`.
pub fn sign_payload(secret_hex: &str, timestamp: i64, body: &[u8]) -> Result<String> {
    let key = Zeroizing::new(hex::decode(secret_hex).map_err(|_| Error::Invalid)?);
    if key.len() != 32 {
        return Err(Error::Invalid);
    }
    let mut message = format!("{timestamp}.").into_bytes();
    message.extend_from_slice(body);
    let mac = hmac_sha256(&key, &message);
    Ok(format!("sha256={}", hex::encode(mac)))
}
