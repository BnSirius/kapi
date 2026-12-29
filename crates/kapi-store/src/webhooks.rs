//! Opt-in signed webhook registration and HMAC-SHA256 payload signing.
//!
//! Secrets are generated randomly (32 bytes, hex-encoded) and returned only once at creation.
//! `list_webhooks` never exposes `secret_hex`.
use crate::{Database, Error, Result};
use kapi_crypto::local_identity::hmac_sha256;
use kapi_model::{is_global_ip, Utc};
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeSet;
use std::net::IpAddr;
use url::{Host, Url};

pub const SIGNATURE_HEADER: &str = "x-kapi-signature-256";
pub const TIMESTAMP_HEADER: &str = "x-kapi-timestamp";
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
    let key = hex::decode(secret_hex).map_err(|_| Error::Invalid)?;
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
pub fn set_webhook_enabled(db: &Database, id: &str, enabled: bool) -> Result<bool> {
    let now = Utc::now().micros().div_euclid(1_000_000);
    let updated = db.transaction(|c| {
        c.execute(
            "UPDATE webhooks SET enabled = ?, updated_at = ? WHERE id = ?",
            params![i64::from(enabled), now, id],
        )
    })?;
    Ok(updated > 0)
}

/// Delete a webhook by id. Returns `false` if not found.
pub fn delete_webhook(db: &Database, id: &str) -> Result<bool> {
    let deleted = db.transaction(|c| c.execute("DELETE FROM webhooks WHERE id = ?", [id]))?;
    Ok(deleted > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
