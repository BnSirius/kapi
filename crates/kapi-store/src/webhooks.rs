//! Opt-in signed webhook registration and HMAC-SHA256 payload signing.
//!
//! Secrets are generated randomly (32 bytes, hex-encoded) and returned only once at creation.
//! `list_webhooks` never exposes `secret_hex`.
use crate::{Conn, Database, Error, Result};
use kapi_crypto::local_identity::hmac_sha256;
use kapi_model::{is_global_ip, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::IpAddr;
use url::{Host, Url};
use zeroize::Zeroizing;

pub const SIGNATURE_HEADER: &str = "x-kapi-signature-256";
pub const TIMESTAMP_HEADER: &str = "x-kapi-timestamp";
pub const DELIVERY_STATE_SETTING: &str = "webhooks.delivery_state";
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
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CreatedWebhook {
    #[serde(flatten)]
    pub webhook: WebhookPublic,
    pub secret: String,
}

/// Internal delivery target for the background webhook runner.
///
/// Deliberately never implements `Serialize` and redacts `secret_hex` in `Debug`.
#[derive(Clone)]
pub struct WebhookDeliveryTarget {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub allow_local: bool,
    pub updated_at: i64,
    pub secret_hex: Zeroizing<String>,
}

impl fmt::Debug for WebhookDeliveryTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDeliveryTarget")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("events", &self.events)
            .field("allow_local", &self.allow_local)
            .field("updated_at", &self.updated_at)
            .field("secret_hex", &"<redacted>")
            .finish()
    }
}

/// Per-webhook delivery cursor and retry state persisted in `settings["webhooks.delivery_state"]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookDeliveryState {
    #[serde(default)]
    pub last_seq: i64,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub next_retry_at: i64,
}

fn load_delivery_states_in(c: &Conn<'_>) -> Result<BTreeMap<String, WebhookDeliveryState>> {
    let Some(value) = c.setting_json(DELIVERY_STATE_SETTING)? else {
        return Ok(BTreeMap::new());
    };
    let Some(obj) = value.as_object() else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (id, entry) in obj {
        if let Ok(state) = serde_json::from_value::<WebhookDeliveryState>(entry.clone()) {
            out.insert(id.clone(), state);
        }
    }
    Ok(out)
}

fn save_delivery_states_in(
    c: &Conn<'_>,
    states: &BTreeMap<String, WebhookDeliveryState>,
) -> Result<()> {
    let value = serde_json::to_value(states)?;
    c.put_setting_json(DELIVERY_STATE_SETTING, &value)
}

/// Load the per-webhook delivery state map from `settings["webhooks.delivery_state"]`.
pub fn load_delivery_states(db: &Database) -> Result<BTreeMap<String, WebhookDeliveryState>> {
    db.read(load_delivery_states_in)
}

/// Load a single webhook's delivery state, if present.
pub fn load_delivery_state(
    db: &Database,
    webhook_id: &str,
) -> Result<Option<WebhookDeliveryState>> {
    let states = load_delivery_states(db)?;
    Ok(states.get(webhook_id).cloned())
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
        let mut states = load_delivery_states_in(c)?;
        let mut next = state.clone();
        if let Some(existing) = states.get(webhook_id) {
            next.last_seq = next.last_seq.max(existing.last_seq);
        }
        states.insert(webhook_id.to_owned(), next);
        save_delivery_states_in(c, &states)?;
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
        let mut states = load_delivery_states_in(c)?;
        states.insert(webhook_id.to_owned(), state.clone());
        save_delivery_states_in(c, &states)?;
        Ok(true)
    })
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

fn is_always_forbidden_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => {
            v4.octets()[0] == 0
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_link_local()
        }
        IpAddr::V6(v6) => {
            kapi_model::net::is_transition_address(v6)
                || v6.is_multicast()
                || v6.is_unicast_link_local()
        }
    }
}

fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

fn is_metadata_hostname(domain: &str) -> bool {
    matches!(
        domain,
        "metadata.google.internal" | "metadata.goog" | "metadata" | "instance-data"
    )
}

fn is_local_hostname(domain: &str) -> bool {
    domain == "localhost" || domain.ends_with(".localhost") || domain.ends_with(".local")
}

fn check_webhook_ip(ip: IpAddr, allow_local: bool) -> Result<bool> {
    if is_always_forbidden_ip(ip) {
        return Err(Error::Value("Bu webhook adresi kullanılamaz".into()));
    }
    if !allow_local && !is_global_ip(ip) {
        return Err(Error::Value(
            "Yerel ağ webhook adresi allow_local gerektirir".into(),
        ));
    }
    Ok(is_private_or_loopback_ip(ip))
}

/// Validate a webhook destination URL with strict SSRF checks.
///
/// Unspecified (`0.0.0.0/8`), multicast, broadcast, link-local (`169.254.0.0/16`, `fe80::/10`),
/// cloud metadata hostnames (including IPv4-mapped IPv6 forms), userinfo, fragments, non-ASCII
/// or control characters, and port `0` are always rejected. When `allow_local` is `false`, any
/// non-global IP (`!is_global_ip`) as well as `localhost` and `.local` destinations are rejected
/// for both `http://` and `https://`. `http://` is permitted only when `allow_local` is `true`
/// and the destination is loopback/LAN.
pub fn validate_webhook_url(raw: &str, allow_local: bool) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > MAX_WEBHOOK_URL_CHARS {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    if !url.is_ascii()
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    let parsed = Url::parse(url).map_err(|_| Error::Value("Geçersiz webhook URL".into()))?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(Error::Value("Webhook URL yalnız https:// olabilir".into()));
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.port() == Some(0)
        || parsed.cannot_be_a_base()
    {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    let Some(host) = parsed.host() else {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    };
    let is_local_target = match host {
        Host::Ipv4(v4) => check_webhook_ip(IpAddr::V4(v4), allow_local)?,
        Host::Ipv6(v6) => check_webhook_ip(IpAddr::V6(v6), allow_local)?,
        Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty() {
                return Err(Error::Value("Geçersiz webhook URL".into()));
            }
            if is_metadata_hostname(&lower) {
                return Err(Error::Value("Bu webhook adresi kullanılamaz".into()));
            }
            let local = is_local_hostname(&lower);
            if !allow_local && local {
                return Err(Error::Value(
                    "Yerel webhook adresi allow_local gerektirir".into(),
                ));
            }
            local
        }
    };
    if scheme == "http" && !(allow_local && is_local_target) {
        return Err(Error::Value(
            "http:// webhook yalnız yerel ağda allow_local ile kullanılabilir".into(),
        ));
    }
    Ok(url.to_owned())
}

pub fn validate_webhook_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_WEBHOOK_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(Error::Value("Geçersiz webhook adı".into()));
    }
    Ok(name.to_owned())
}

pub fn validate_webhook_events(events: &[String]) -> Result<Vec<String>> {
    if events.is_empty() {
        return Err(Error::Value("En az bir olay türü seçilmeli".into()));
    }
    let mut set = BTreeSet::new();
    for ev in events {
        if !WEBHOOK_EVENTS.contains(&ev.as_str()) {
            return Err(Error::Value("Geçersiz webhook olay türü".into()));
        }
        set.insert(ev.clone());
    }
    Ok(set.into_iter().collect())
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
    let name = validate_webhook_name(name)?;
    let url = validate_webhook_url(url, allow_local)?;
    let events = validate_webhook_events(events)?;
    let events_json = serde_json::to_string(&events)?;
    let id = kapi_crypto::ids::new_id()?;
    let secret = hex::encode(kapi_crypto::random_bytes::<32>()?);
    let now = Utc::now().micros().div_euclid(1_000_000);
    db.transaction(|c| {
        c.execute(
            "INSERT INTO webhooks (id, name, url, events_json, secret_hex, enabled, created_at, updated_at, allow_local) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                name,
                url,
                events_json,
                secret,
                i64::from(enabled),
                now,
                now,
                allow_local
            ],
        )?;
        let last_seq = crate::changes::latest_change_seq_in(c)?;
        let mut states = load_delivery_states_in(c)?;
        states.insert(
            id.clone(),
            WebhookDeliveryState {
                last_seq,
                failures: 0,
                next_retry_at: 0,
            },
        );
        save_delivery_states_in(c, &states)?;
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
            "SELECT id, url, events_json, allow_local, updated_at, secret_hex \
             FROM webhooks WHERE enabled = 1 ORDER BY created_at ASC, id ASC",
            [],
            |r| {
                let events_json: String = r.get(2)?;
                let events: Vec<String> = serde_json::from_str(&events_json).unwrap_or_default();
                let secret_hex: String = r.get(5)?;
                Ok(WebhookDeliveryTarget {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    events,
                    allow_local: r.get(3)?,
                    updated_at: r.get(4)?,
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
            "SELECT id, name, url, events_json, enabled, created_at, updated_at, allow_local \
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
            let mut states = load_delivery_states_in(c)?;
            states.insert(
                id.to_owned(),
                WebhookDeliveryState {
                    last_seq: latest,
                    failures: 0,
                    next_retry_at: 0,
                },
            );
            save_delivery_states_in(c, &states)?;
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
            let mut states = load_delivery_states_in(c)?;
            if states.remove(id).is_some() {
                save_delivery_states_in(c, &states)?;
            }
        }
        Ok(deleted)
    })?;
    Ok(deleted > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::append_change_in;
    use crate::{KdfParams, Vault};
    use std::sync::Arc;

    fn test_db() -> (tempfile::TempDir, Arc<Database>) {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(
            dir.path(),
            "synthetic-webhook-pass",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Arc::new(
            Database::open_with(vault, dir.path().join("kapi.db"), &|| {
                Ok("00000000-0000-4000-8000-000000000001".into())
            })
            .unwrap(),
        );
        (dir, db)
    }

    #[test]
    fn transition_targets_are_never_eligible_for_webhooks() {
        for address in [
            "64:ff9b::7f00:1",
            "::7f00:1",
            "2002:7f00:1::",
            "64:ff9b:1::1",
        ] {
            assert!(!is_global_ip(address.parse().unwrap()));
            for local in [false, true] {
                assert!(validate_webhook_url(&format!("https://[{address}]/"), local).is_err());
            }
        }
        assert!(validate_webhook_url("http://[::1]/", true).is_ok());
    }

    #[test]
    fn create_initializes_cursor_to_latest_seq_and_delete_cleans_state() {
        let (_dir, db) = test_db();

        // Append two historical changes before creating the webhook.
        let seq2 = db
            .transaction(|c| {
                append_change_in(c, "event.created", "ev-1", Some("listen"))?;
                append_change_in(c, "event.created", "ev-2", Some("listen"))
            })
            .unwrap();
        assert_eq!(seq2, 2);

        let created = create_webhook(
            &db,
            "hook-a",
            "https://example.com/hook",
            &["event.created".to_owned()],
            false,
            true,
        )
        .unwrap();

        let state = load_delivery_state(&db, &created.webhook.id)
            .unwrap()
            .expect("delivery state initialized on create");
        assert_eq!(
            state,
            WebhookDeliveryState {
                last_seq: 2,
                failures: 0,
                next_retry_at: 0,
            }
        );

        assert!(delete_webhook(&db, &created.webhook.id).unwrap());
        assert!(load_delivery_state(&db, &created.webhook.id)
            .unwrap()
            .is_none());

        // Saving state for a deleted webhook must be a no-op and not resurrect the entry.
        let saved = save_delivery_state(&db, &created.webhook.id, &state).unwrap();
        assert!(!saved);
        assert!(load_delivery_state(&db, &created.webhook.id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn list_enabled_webhooks_skips_disabled_and_redacts_secret_in_debug() {
        let (_dir, db) = test_db();
        let enabled = create_webhook(
            &db,
            "enabled-hook",
            "https://example.com/enabled",
            &["event.created".to_owned()],
            false,
            true,
        )
        .unwrap();
        let _disabled = create_webhook(
            &db,
            "disabled-hook",
            "https://example.com/disabled",
            &["event.created".to_owned()],
            false,
            false,
        )
        .unwrap();

        let targets = list_enabled_webhooks(&db).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, enabled.webhook.id);
        assert_eq!(targets[0].secret_hex.as_str(), enabled.secret.as_str());

        let dbg = format!("{:?}", targets[0]);
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains(&enabled.secret));
    }

    #[test]
    fn reenabling_webhook_skips_disabled_period_events_and_invalidates_old_generation() {
        let (_dir, db) = test_db();
        let created = create_webhook(
            &db,
            "toggle-hook",
            "https://example.com/toggle",
            &["event.created".to_owned()],
            false,
            true,
        )
        .unwrap();
        let old_gen = created.webhook.updated_at;

        assert!(set_webhook_enabled(&db, &created.webhook.id, false).unwrap());
        // Disabled hook rejects stale active-state writes.
        assert!(!save_delivery_state_if_active(
            &db,
            &created.webhook.id,
            old_gen,
            &WebhookDeliveryState {
                last_seq: 1,
                failures: 0,
                next_retry_at: 0,
            }
        )
        .unwrap());

        // Accumulate events while disabled.
        let seq2 = db
            .transaction(|c| {
                append_change_in(c, "event.created", "disabled-1", Some("listen"))?;
                append_change_in(c, "event.created", "disabled-2", Some("listen"))
            })
            .unwrap();
        assert_eq!(seq2, 2);

        // Re-enabling advances cursor past disabled-period events and bumps generation.
        assert!(set_webhook_enabled(&db, &created.webhook.id, true).unwrap());
        let state = load_delivery_state(&db, &created.webhook.id)
            .unwrap()
            .unwrap();
        assert_eq!(state.last_seq, 2);
        assert_eq!(state.failures, 0);
        assert_eq!(state.next_retry_at, 0);

        let targets = list_enabled_webhooks(&db).unwrap();
        assert_eq!(targets.len(), 1);
        assert!(targets[0].updated_at > old_gen);
        // Old generation cannot rewind cursor.
        assert!(!save_delivery_state_if_active(
            &db,
            &created.webhook.id,
            old_gen,
            &WebhookDeliveryState {
                last_seq: 1,
                failures: 0,
                next_retry_at: 0,
            }
        )
        .unwrap());
        assert_eq!(
            load_delivery_state(&db, &created.webhook.id)
                .unwrap()
                .unwrap()
                .last_seq,
            2
        );
    }
}
