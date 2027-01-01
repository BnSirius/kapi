//! Shared webhook target IP, URL, name, and event validation policies.
use super::{MAX_WEBHOOK_NAME_CHARS, MAX_WEBHOOK_URL_CHARS, WEBHOOK_EVENTS};
use crate::{Error, Result};
use kapi_model::net::{is_global_ip, is_never_allowed_ip, is_private_or_loopback_ip};
use std::collections::BTreeSet;
use std::net::IpAddr;
use url::{Host, Url};

/// Shared IP policy applied identically at webhook registration (`validate_webhook_url`) and
/// connection-time DNS/IP-literal enforcement (`kapi_server::webhook_transport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookTargetPolicy {
    /// `allow_local == false`, `https://` only: strictly global, non-forbidden IPs.
    GlobalHttps,
    /// `allow_local == true`, `https://`: any non-forbidden IP (loopback, LAN, global).
    LocalHttps,
    /// `allow_local == true`, `http://`: strictly loopback (`127.0.0.0/8`, `::1`), RFC 1918,
    /// or non-forbidden IPv6 ULA. Never CGNAT (`100.64.0.0/10`), global, metadata, or transition.
    LocalHttp,
}

/// Returns `true` for addresses that are unconditionally forbidden for all webhook policies:
/// `0.0.0.0/8`, unspecified, multicast, broadcast, link-local (`169.254.0.0/16`, `fe80::/10`),
/// IETF protocol assignments (`192.0.0.0/24`), cloud metadata (`100.100.100.200`, `fd00:ec2::254`),
/// Teredo (`2001::/32`), and all IPv6 transition prefixes (`::/96` except `::1`, NAT64
/// `64:ff9b::/96`, local-use NAT64 `64:ff9b:1::/48`, 6to4 `2002::/16`, and IPv4-mapped forms of
/// any forbidden IPv4 address).
pub fn is_always_forbidden_ip(ip: IpAddr) -> bool {
    is_never_allowed_ip(ip)
}

/// Evaluate whether `ip` is permitted under `policy`.
///
/// Shared single source of truth between registration-time validation and connection-time
/// transport enforcement.
pub fn is_webhook_ip_allowed(ip: IpAddr, policy: WebhookTargetPolicy) -> bool {
    if is_always_forbidden_ip(ip) {
        return false;
    }
    match policy {
        WebhookTargetPolicy::GlobalHttps => is_global_ip(ip),
        WebhookTargetPolicy::LocalHttps => true,
        WebhookTargetPolicy::LocalHttp => is_private_or_loopback_ip(ip),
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

fn check_webhook_ip(ip: IpAddr, policy: WebhookTargetPolicy) -> Result<()> {
    if is_always_forbidden_ip(ip) {
        return Err(Error::Value("Bu webhook adresi kullanılamaz".into()));
    }
    if !is_webhook_ip_allowed(ip, policy) {
        return Err(Error::Value(match policy {
            WebhookTargetPolicy::GlobalHttps => {
                "Yerel ağ webhook adresi allow_local gerektirir".into()
            }
            WebhookTargetPolicy::LocalHttp => {
                "http:// webhook yalnız yerel ağda allow_local ile kullanılabilir".into()
            }
            WebhookTargetPolicy::LocalHttps => "Bu webhook adresi kullanılamaz".into(),
        }));
    }
    Ok(())
}

/// Validate a webhook destination URL with strict SSRF checks.
///
/// Uses the shared [`WebhookTargetPolicy`] / [`is_webhook_ip_allowed`] policy so registration-time
/// and connection-time rules never diverge. Unspecified (`0.0.0.0/8`), multicast, broadcast,
/// link-local (`169.254.0.0/16`, `fe80::/10`), cloud metadata (`100.100.100.200`,
/// `fd00:ec2::254`, metadata hostnames), Teredo (`2001::/32`), IPv6 transition prefixes,
/// userinfo, fragments, non-ASCII or control characters, and port `0` are always rejected.
/// When `allow_local` is `false`, any non-global IP as well as `localhost` and `.local`
/// destinations are rejected for both `http://` and `https://`. `http://` is permitted only
/// when `allow_local` is `true` and the destination is loopback or RFC 1918 / IPv6 ULA (never
/// CGNAT `100.64.0.0/10`).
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
    let policy = match (allow_local, scheme) {
        (false, "https") => WebhookTargetPolicy::GlobalHttps,
        (true, "https") => WebhookTargetPolicy::LocalHttps,
        (true, "http") => WebhookTargetPolicy::LocalHttp,
        (false, "http") => {
            return Err(Error::Value(
                "http:// webhook yalnız yerel ağda allow_local ile kullanılabilir".into(),
            ));
        }
        _ => return Err(Error::Value("Geçersiz webhook URL".into())),
    };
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
    match host {
        Host::Ipv4(v4) => check_webhook_ip(IpAddr::V4(v4), policy)?,
        Host::Ipv6(v6) => check_webhook_ip(IpAddr::V6(v6), policy)?,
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
            if scheme == "http" && !local {
                return Err(Error::Value(
                    "http:// webhook yalnız yerel ağda allow_local ile kullanılabilir".into(),
                ));
            }
        }
    };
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
