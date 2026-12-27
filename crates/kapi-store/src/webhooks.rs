//! Opt-in signed webhook registration and HMAC-SHA256 payload signing.
//!
//! Secrets are generated randomly (32 bytes, hex-encoded) and returned only once at creation.
//! `list_webhooks` never exposes `secret_hex`.
use crate::{Database, Error, Result};
use kapi_crypto::local_identity::hmac_sha256;
use kapi_model::Utc;
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeSet;
use std::net::IpAddr;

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
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CreatedWebhook {
    #[serde(flatten)]
    pub webhook: WebhookPublic,
    pub secret: String,
}

fn bare_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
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
            v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() || v4.is_link_local()
        }
        IpAddr::V6(v6) => v6.is_unspecified() || v6.is_multicast() || v6.is_unicast_link_local(),
    }
}

fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

fn is_local_hostname(host: &str) -> bool {
    let lower = bare_host(host).trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local")
}

fn is_local_or_lan_host(host: &str) -> bool {
    if is_local_hostname(host) {
        return true;
    }
    bare_host(host)
        .parse::<IpAddr>()
        .is_ok_and(is_private_or_loopback_ip)
}

fn validate_port(port_str: &str) -> Result<()> {
    let port = port_str
        .parse::<u16>()
        .map_err(|_| Error::Value("Geçersiz webhook URL".into()))?;
    if port == 0 {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    Ok(())
}

/// Validate a webhook destination URL with strict SSRF checks.
///
/// Unspecified, multicast, broadcast, and link-local / cloud metadata addresses (including
/// IPv4-mapped IPv6 forms) and port `0` are always rejected. When `allow_local` is `false`,
/// loopback, private (RFC1918/ULA), `localhost`, and `.local` destinations are rejected for
/// both `http://` and `https://`. `http://` is permitted only when `allow_local` is `true`
/// and the destination is loopback/LAN.
pub fn validate_webhook_url(raw: &str, allow_local: bool) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > MAX_WEBHOOK_URL_CHARS {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else {
        return Err(Error::Value("Webhook URL yalnız https:// olabilir".into()));
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    let host = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return Err(Error::Value("Geçersiz webhook URL".into()));
        };
        let after = &authority[end + 1..];
        if !after.is_empty() {
            let Some(port) = after.strip_prefix(':') else {
                return Err(Error::Value("Geçersiz webhook URL".into()));
            };
            validate_port(port)?;
        }
        &authority[..=end]
    } else if let Some((h, port)) = authority.split_once(':') {
        if h.is_empty() {
            return Err(Error::Value("Geçersiz webhook URL".into()));
        }
        validate_port(port)?;
        h
    } else {
        authority
    };
    if host.is_empty() || host.contains('\\') {
        return Err(Error::Value("Geçersiz webhook URL".into()));
    }
    if let Ok(ip) = bare_host(host).parse::<IpAddr>() {
        if is_always_forbidden_ip(ip) {
            return Err(Error::Value("Bu webhook adresi kullanılamaz".into()));
        }
        if !allow_local && is_private_or_loopback_ip(ip) {
            return Err(Error::Value(
                "Yerel ağ webhook adresi allow_local gerektirir".into(),
            ));
        }
    } else if !allow_local && is_local_hostname(host) {
        return Err(Error::Value(
            "Yerel webhook adresi allow_local gerektirir".into(),
        ));
    }
    if scheme == "http" && !(allow_local && is_local_or_lan_host(host)) {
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
            "INSERT INTO webhooks (id, name, url, events_json, secret_hex, enabled, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                name,
                url,
                events_json,
                secret,
                i64::from(enabled),
                now,
                now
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
            "SELECT id, name, url, events_json, enabled, created_at, updated_at \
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
