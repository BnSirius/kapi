//! Persistence for `webhook_delivery_state` cursor and retry metadata.
use super::WebhookDeliveryState;
use crate::{Conn, Database, Result};
use rusqlite::params;

fn load_delivery_state_in(c: &Conn<'_>, webhook_id: &str) -> Result<Option<WebhookDeliveryState>> {
    c.one(
        "SELECT last_seq, failures, next_retry_at FROM webhook_delivery_state WHERE webhook_id = ?",
        [webhook_id],
        |r| {
            let failures: i64 = r.get(1)?;
            Ok(WebhookDeliveryState {
                last_seq: r.get(0)?,
                failures: u32::try_from(failures).unwrap_or(0),
                next_retry_at: r.get(2)?,
            })
        },
    )
}

pub(super) fn upsert_delivery_state_in(
    c: &Conn<'_>,
    webhook_id: &str,
    state: &WebhookDeliveryState,
) -> Result<()> {
    c.execute(
        "INSERT INTO webhook_delivery_state (webhook_id, last_seq, failures, next_retry_at) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(webhook_id) DO UPDATE SET \
           last_seq = excluded.last_seq, \
           failures = excluded.failures, \
           next_retry_at = excluded.next_retry_at",
        params![
            webhook_id,
            state.last_seq,
            i64::from(state.failures),
            state.next_retry_at,
        ],
    )?;
    Ok(())
}

/// Load a single webhook's delivery state, if present (`O(1)` indexed lookup).
pub fn load_delivery_state(
    db: &Database,
    webhook_id: &str,
) -> Result<Option<WebhookDeliveryState>> {
    db.read(|c| load_delivery_state_in(c, webhook_id))
}

/// Check whether a webhook is still enabled with the exact `updated_at` generation observed
/// when the delivery tick began.
pub fn is_webhook_active(
    db: &Database,
    webhook_id: &str,
    expected_updated_at: i64,
) -> Result<bool> {
    db.read(|c| {
        Ok(c.one(
            "SELECT 1 FROM webhooks WHERE id = ? AND enabled = 1 AND updated_at = ?",
            params![webhook_id, expected_updated_at],
            |_| Ok(()),
        )?
        .is_some())
    })
}

/// Persist a single webhook's delivery state only if the webhook is still enabled with the same
/// `updated_at` generation, and never rewind `last_seq` backwards.
pub fn save_delivery_state_if_active(
    db: &Database,
    webhook_id: &str,
    expected_updated_at: i64,
    state: &WebhookDeliveryState,
) -> Result<bool> {
    db.transaction(|c| {
        let active = c
            .one(
                "SELECT 1 FROM webhooks WHERE id = ? AND enabled = 1 AND updated_at = ?",
                params![webhook_id, expected_updated_at],
                |_| Ok(()),
            )?
            .is_some();
        if !active {
            return Ok(false);
        }
        let mut next = state.clone();
        if let Some(existing) = load_delivery_state_in(c, webhook_id)? {
            next.last_seq = next.last_seq.max(existing.last_seq);
        }
        upsert_delivery_state_in(c, webhook_id, &next)?;
        Ok(true)
    })
}

/// Persist a single webhook's delivery state inside a transaction.
///
/// If the webhook no longer exists (e.g. deleted while delivery was in flight), nothing is written
/// and `Ok(false)` is returned.
pub fn save_delivery_state(
    db: &Database,
    webhook_id: &str,
    state: &WebhookDeliveryState,
) -> Result<bool> {
    db.transaction(|c| {
        let exists = c
            .one("SELECT 1 FROM webhooks WHERE id = ?", [webhook_id], |_| {
                Ok(())
            })?
            .is_some();
        if !exists {
            return Ok(false);
        }
        upsert_delivery_state_in(c, webhook_id, state)?;
        Ok(true)
    })
}
