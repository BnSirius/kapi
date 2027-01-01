//! CRUD operations for webhook registrations.
use super::policy::{validate_webhook_events, validate_webhook_name, validate_webhook_url};
use super::state::upsert_delivery_state_in;
use super::{
    CreatedWebhook, WebhookDeliveryState, WebhookDeliveryTarget, WebhookPublic, MAX_WEBHOOKS,
};
use crate::{Database, Error, Result};
use kapi_model::Utc;
use rusqlite::params;
use zeroize::Zeroizing;

/// Create a new webhook (disabled by default unless `enabled = true`).
/// The returned `secret` is shown only once.
///
/// Inside the same transaction, initializes the webhook's delivery cursor `last_seq` to the
/// current `MAX(seq)` of `change_log` (or `0` when empty) so creating a webhook never replays
/// historical events.
pub fn create_webhook(
    db: &Database,
    name: &str,
    url: &str,
    events: &[String],
    allow_local: bool,
    enabled: bool,
) -> Result<CreatedWebhook> {
    create_webhook_with_view(db, name, url, events, allow_local, enabled, None)
}

/// Create a new webhook optionally scoped to a specific enabled view (`view_id`).
pub fn create_webhook_with_view(
    db: &Database,
    name: &str,
    url: &str,
    events: &[String],
    allow_local: bool,
    enabled: bool,
    view_id: Option<&str>,
) -> Result<CreatedWebhook> {
    let name = validate_webhook_name(name)?;
    let url = validate_webhook_url(url, allow_local)?;
    let events = validate_webhook_events(events)?;
    let events_json = serde_json::to_string(&events)?;
    let view_id = view_id.map(str::to_owned);
    let id = kapi_crypto::ids::new_id()?;
    let secret = hex::encode(kapi_crypto::random_bytes::<32>()?);
    let now = Utc::now().micros().div_euclid(1_000_000);
    db.transaction(|c| {
        if let Some(vid) = view_id.as_deref() {
            let view = crate::views::get_in(c, vid).map_err(|err| match err {
                Error::ViewMissing => Error::Value("Geçersiz görünüm".into()),
                other => other,
            })?;
            if !view.enabled {
                return Err(Error::Value("Geçersiz görünüm".into()));
            }
        }
        let count: i64 = c
            .one("SELECT COUNT(*) FROM webhooks", [], |r| r.get(0))?
            .unwrap_or(0);
        if count >= MAX_WEBHOOKS as i64 {
            return Err(Error::Value("Webhook üst sınırına ulaşıldı".into()));
        }
        c.execute(
            "INSERT INTO webhooks (id, name, url, events_json, secret_hex, enabled, created_at, updated_at, allow_local, view_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                name,
                url,
                events_json,
                secret,
                i64::from(enabled),
                now,
                now,
                allow_local,
                view_id
            ],
        )?;
        let last_seq = crate::changes::latest_change_seq_in(c)?;
        upsert_delivery_state_in(
            c,
            &id,
            &WebhookDeliveryState {
                last_seq,
                failures: 0,
                next_retry_at: 0,
            },
        )?;
        Ok(())
    })?;
    Ok(CreatedWebhook {
        webhook: WebhookPublic {
            id,
            name,
            url,
            events,
            enabled,
            allow_local,
            view_id,
            created_at: now,
            updated_at: now,
        },
        secret,
    })
}

/// List all enabled webhooks (`enabled = 1`) with their signing secrets for the background runner.
pub fn list_enabled_webhooks(db: &Database) -> Result<Vec<WebhookDeliveryTarget>> {
    db.read(|c| {
        c.all(
            "SELECT id, url, events_json, allow_local, view_id, updated_at, secret_hex \
             FROM webhooks WHERE enabled = 1 ORDER BY created_at ASC, id ASC",
            [],
            |r| {
                let events_json: String = r.get(2)?;
                let events: Vec<String> = serde_json::from_str(&events_json).unwrap_or_default();
                let secret_hex: String = r.get(6)?;
                Ok(WebhookDeliveryTarget {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    events,
                    allow_local: r.get(3)?,
                    view_id: r.get(4)?,
                    updated_at: r.get(5)?,
                    secret_hex: Zeroizing::new(secret_hex),
                })
            },
        )
    })
}

/// List all webhooks without exposing `secret_hex`.
pub fn list_webhooks(db: &Database) -> Result<Vec<WebhookPublic>> {
    db.read(|c| {
        c.all(
            "SELECT id, name, url, events_json, enabled, created_at, updated_at, allow_local, view_id \
             FROM webhooks ORDER BY created_at ASC, id ASC",
            [],
            |r| {
                let events_json: String = r.get(3)?;
                let events: Vec<String> = serde_json::from_str(&events_json).unwrap_or_default();
                Ok(WebhookPublic {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    url: r.get(2)?,
                    events,
                    enabled: r.get::<_, i64>(4)? != 0,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                    allow_local: r.get(7)?,
                    view_id: r.get(8)?,
                })
            },
        )
    })
}

/// Enable or disable an existing webhook. Returns `false` if not found.
///
/// Re-enabling a previously disabled webhook advances its delivery cursor to the current latest
/// `change_log` sequence and resets failure backoff so events accumulated while disabled are
/// never replayed, and strictly bumps `updated_at` so any in-flight tick from an earlier state
/// cannot commit stale cursor values.
pub fn set_webhook_enabled(db: &Database, id: &str, enabled: bool) -> Result<bool> {
    let now = Utc::now().micros().div_euclid(1_000_000);
    db.transaction(|c| {
        let Some((prev_enabled, prev_updated_at)) = c.one(
            "SELECT enabled, updated_at FROM webhooks WHERE id = ?",
            [id],
            |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)?)),
        )?
        else {
            return Ok(false);
        };
        let next_updated_at = now.max(prev_updated_at.saturating_add(1));
        c.execute(
            "UPDATE webhooks SET enabled = ?, updated_at = ? WHERE id = ?",
            params![i64::from(enabled), next_updated_at, id],
        )?;
        if enabled && !prev_enabled {
            let latest = crate::changes::latest_change_seq_in(c)?;
            upsert_delivery_state_in(
                c,
                id,
                &WebhookDeliveryState {
                    last_seq: latest,
                    failures: 0,
                    next_retry_at: 0,
                },
            )?;
        }
        Ok(true)
    })
}

/// Delete a webhook by id and remove its delivery state inside the same transaction.
/// Returns `false` if not found.
pub fn delete_webhook(db: &Database, id: &str) -> Result<bool> {
    let deleted = db.transaction(|c| {
        let deleted = c.execute("DELETE FROM webhooks WHERE id = ?", [id])?;
        if deleted > 0 {
            c.execute(
                "DELETE FROM webhook_delivery_state WHERE webhook_id = ?",
                [id],
            )?;
        }
        Ok(deleted)
    })?;
    Ok(deleted > 0)
}
