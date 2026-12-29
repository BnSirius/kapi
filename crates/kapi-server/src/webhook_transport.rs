//! Production HTTP transport for [`kapi_api::webhook_worker::WebhookDeliveryBackend`].
//!
//! Hardening:
//! - rustls via [`kapi_sources::tls::client_builder`]
//! - no proxy, no redirects, no connection pooling (`pool_max_idle_per_host(0)`)
//! - 5 s connect timeout, 10 s total timeout
//! - connection-time DNS SSRF enforcement AND IP-literal checks on every request
//! - never buffers response bodies; never logs secrets or target URLs
use kapi_api::runner::BoxFuture;
use kapi_api::webhook_worker::{
    WebhookDeliveryBackend, WebhookDeliveryOutcome, WebhookDeliveryRequest,
};
use kapi_sources::http::{is_allowed_cleartext_ip, is_blocked_target, IO_TIMEOUT};
use kapi_store::webhooks::{validate_webhook_url, SIGNATURE_HEADER, TIMESTAMP_HEADER};
use std::error::Error as StdError;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_DNS_ADDRS: usize = 16;

type DnsError = Box<dyn StdError + Send + Sync>;

#[derive(Debug)]
struct BlockedWebhookTarget;

impl fmt::Display for BlockedWebhookTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("blocked_webhook_target")
    }
}

impl StdError for BlockedWebhookTarget {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetPolicy {
    /// `allow_local == false`, `https://` only: strictly global, non-blocked, non-transition IPs.
    GlobalHttps,
    /// `allow_local == true`, `https://`: non-blocked, non-transition IPs (loopback/LAN/global).
    LocalHttps,
    /// `allow_local == true`, `http://`: strictly loopback/LAN (`is_allowed_cleartext_ip`).
    LocalHttp,
}

fn ip_allowed_for_policy(ip: IpAddr, policy: TargetPolicy) -> bool {
    if let IpAddr::V6(v6) = ip {
        if kapi_model::net::is_transition_address(v6) {
            return false;
        }
    }
    match policy {
        TargetPolicy::GlobalHttps => kapi_model::is_global_ip(ip) && !is_blocked_target(ip),
        TargetPolicy::LocalHttps => !is_blocked_target(ip),
        TargetPolicy::LocalHttp => is_allowed_cleartext_ip(ip),
    }
}

fn validate_resolved_addrs(
    found: Vec<SocketAddr>,
    policy: TargetPolicy,
) -> Result<Vec<SocketAddr>, DnsError> {
    if found.is_empty() || found.len() > MAX_DNS_ADDRS {
        return Err(Box::new(BlockedWebhookTarget));
    }
    if found
        .iter()
        .any(|addr| !ip_allowed_for_policy(addr.ip(), policy))
    {
        return Err(Box::new(BlockedWebhookTarget));
    }
    Ok(found)
}

struct SystemResolver;

impl reqwest::dns::Resolve for SystemResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let lookup = tokio::net::lookup_host((host.as_str(), 443));
            let found: Vec<SocketAddr> = tokio::time::timeout(IO_TIMEOUT, lookup)
                .await
                .map_err(|_| -> DnsError { "dns_timeout".into() })?
                .map_err(|_| -> DnsError { "dns".into() })?
                .collect();
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

struct PolicyResolver {
    inner: Arc<dyn reqwest::dns::Resolve>,
    policy: TargetPolicy,
}

impl reqwest::dns::Resolve for PolicyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let inner = Arc::clone(&self.inner);
        let policy = self.policy;
        Box::pin(async move {
            let found: Vec<SocketAddr> = inner.resolve(name).await?.collect();
            let validated = validate_resolved_addrs(found, policy)?;
            Ok(Box::new(validated.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Error returned when the hardened webhook HTTP client cannot be constructed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportInitError;

impl fmt::Display for TransportInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("webhook_transport_init_failed")
    }
}

impl StdError for TransportInitError {}

fn build_client(
    resolver: Arc<dyn reqwest::dns::Resolve>,
    policy: TargetPolicy,
) -> Result<reqwest::Client, TransportInitError> {
    kapi_sources::tls::client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TOTAL_TIMEOUT)
        .pool_max_idle_per_host(0)
        .dns_resolver(Arc::new(PolicyResolver {
            inner: resolver,
            policy,
        }))
        .build()
        .map_err(|_| TransportInitError)
}

fn is_blocked_target_error(err: &reqwest::Error) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = err.source();
    while let Some(source) = cur {
        if source.is::<BlockedWebhookTarget>() {
            return true;
        }
        cur = source.source();
    }
    false
}

/// Hardened reqwest-based webhook delivery transport with connection-time DNS SSRF enforcement.
pub struct ReqwestWebhookTransport {
    global_https: reqwest::Client,
    local_https: reqwest::Client,
    local_http: reqwest::Client,
}

impl ReqwestWebhookTransport {
    pub fn new() -> Result<Self, TransportInitError> {
        Self::new_with_resolver(Arc::new(SystemResolver))
    }

    pub fn shared() -> Result<Arc<dyn WebhookDeliveryBackend>, TransportInitError> {
        Ok(Arc::new(Self::new()?))
    }

    /// Build a transport backed by a custom DNS resolver (for unit tests verifying
    /// connection-time DNS enforcement without external network lookups).
    pub fn new_with_resolver(
        resolver: Arc<dyn reqwest::dns::Resolve>,
    ) -> Result<Self, TransportInitError> {
        let global_https = build_client(Arc::clone(&resolver), TargetPolicy::GlobalHttps)?;
        let local_https = build_client(Arc::clone(&resolver), TargetPolicy::LocalHttps)?;
        let local_http = build_client(resolver, TargetPolicy::LocalHttp)?;
        Ok(Self {
            global_https,
            local_https,
            local_http,
        })
    }

    fn select_policy_and_client(
        &self,
        url: &Url,
        allow_local: bool,
    ) -> Option<(TargetPolicy, &reqwest::Client)> {
        match (allow_local, url.scheme()) {
            (false, "https") => Some((TargetPolicy::GlobalHttps, &self.global_https)),
            (true, "https") => Some((TargetPolicy::LocalHttps, &self.local_https)),
            (true, "http") => Some((TargetPolicy::LocalHttp, &self.local_http)),
            _ => None,
        }
    }
}

impl WebhookDeliveryBackend for ReqwestWebhookTransport {
    fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome> {
        Box::pin(async move {
            if validate_webhook_url(&req.url, req.allow_local).is_err() {
                return WebhookDeliveryOutcome::PermanentFailure;
            }
            let Ok(parsed) = Url::parse(&req.url) else {
                return WebhookDeliveryOutcome::PermanentFailure;
            };
            let Some((policy, client)) = self.select_policy_and_client(&parsed, req.allow_local)
            else {
                return WebhookDeliveryOutcome::PermanentFailure;
            };

            // IP-literal hosts bypass reqwest's custom DNS resolver, so enforce the exact same
            // IP policy here before issuing the request.
            match parsed.host() {
                Some(Host::Ipv4(v4)) => {
                    if !ip_allowed_for_policy(IpAddr::V4(v4), policy) {
                        return WebhookDeliveryOutcome::PermanentFailure;
                    }
                }
                Some(Host::Ipv6(v6)) => {
                    if !ip_allowed_for_policy(IpAddr::V6(v6), policy) {
                        return WebhookDeliveryOutcome::PermanentFailure;
                    }
                }
                Some(Host::Domain(_)) => {}
                None => return WebhookDeliveryOutcome::PermanentFailure,
            }

            let response = client
                .post(parsed.as_str())
                .header("content-type", "application/json")
                .header("accept-encoding", "identity")
                .header("user-agent", "kapi-webhook")
                .header(SIGNATURE_HEADER, &req.signature)
                .header(TIMESTAMP_HEADER, req.timestamp.to_string())
                .header("x-kapi-event", &req.event_type)
                .header("x-kapi-delivery", &req.delivery_id)
                .body(req.body)
                .send()
                .await;

            match response {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    drop(resp);
                    match status {
                        200..=299 => WebhookDeliveryOutcome::Delivered,
                        408 | 429 | 500..=599 => WebhookDeliveryOutcome::RetryableFailure,
                        _ => WebhookDeliveryOutcome::PermanentFailure,
                    }
                }
                Err(err) => {
                    if is_blocked_target_error(&err) {
                        WebhookDeliveryOutcome::PermanentFailure
                    } else {
                        WebhookDeliveryOutcome::RetryableFailure
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct FakeResolver {
        map: HashMap<String, Vec<SocketAddr>>,
    }

    impl FakeResolver {
        fn with(entries: &[(&str, &[&str])]) -> Arc<Self> {
            let mut map = HashMap::new();
            for (host, ips) in entries {
                let addrs = ips
                    .iter()
                    .map(|ip| SocketAddr::new(ip.parse().unwrap(), 0))
                    .collect();
                map.insert((*host).to_owned(), addrs);
            }
            Arc::new(Self { map })
        }
    }

    impl reqwest::dns::Resolve for FakeResolver {
        fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let found = self.map.get(name.as_str()).cloned();
            Box::pin(async move {
                match found {
                    Some(addrs) => Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs),
                    None => Err("nxdomain".into()),
                }
            })
        }
    }

    fn sample_req(url: &str, allow_local: bool) -> WebhookDeliveryRequest {
        WebhookDeliveryRequest {
            url: url.to_owned(),
            allow_local,
            timestamp: 1_766_000_000,
            signature: "sha256=deadbeef".to_owned(),
            event_type: "event.created".to_owned(),
            delivery_id: "wh-1:42".to_owned(),
            body: br#"{"event":"event.created","id":"e1","seq":42,"created_at":1,"delivered_at":1766000000}"#.to_vec(),
        }
    }

    #[test]
    fn policy_enforces_global_local_transition_and_metadata_rules() {
        // GlobalHttps: accepts global IP, rejects loopback/LAN/metadata/transition.
        assert!(ip_allowed_for_policy(
            "93.184.216.34".parse().unwrap(),
            TargetPolicy::GlobalHttps
        ));
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.10",
            "169.254.169.254",
            "::1",
            "fe80::1",
            "64:ff9b::5db8:d822",
            "2002:5db8:d822::1",
            "::ffff:169.254.169.254",
        ] {
            assert!(
                !ip_allowed_for_policy(blocked.parse().unwrap(), TargetPolicy::GlobalHttps),
                "GlobalHttps must reject {blocked}"
            );
        }

        // LocalHttps: accepts loopback/LAN/global, rejects metadata/transition.
        assert!(ip_allowed_for_policy(
            "127.0.0.1".parse().unwrap(),
            TargetPolicy::LocalHttps
        ));
        assert!(ip_allowed_for_policy(
            "192.168.1.10".parse().unwrap(),
            TargetPolicy::LocalHttps
        ));
        assert!(ip_allowed_for_policy(
            "93.184.216.34".parse().unwrap(),
            TargetPolicy::LocalHttps
        ));
        for blocked in [
            "169.254.169.254",
            "fe80::1",
            "64:ff9b::7f00:1",
            "64:ff9b::5db8:d822",
            "2002:7f00:1::1",
            "::ffff:169.254.169.254",
            "fd00:ec2::254",
        ] {
            assert!(
                !ip_allowed_for_policy(blocked.parse().unwrap(), TargetPolicy::LocalHttps),
                "LocalHttps must reject {blocked}"
            );
        }

        // LocalHttp: accepts loopback/LAN only, rejects global/metadata/transition.
        assert!(ip_allowed_for_policy(
            "127.0.0.1".parse().unwrap(),
            TargetPolicy::LocalHttp
        ));
        assert!(ip_allowed_for_policy(
            "192.168.1.10".parse().unwrap(),
            TargetPolicy::LocalHttp
        ));
        assert!(ip_allowed_for_policy(
            "::1".parse().unwrap(),
            TargetPolicy::LocalHttp
        ));
        for blocked in [
            "93.184.216.34",
            "169.254.169.254",
            "fe80::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "fd00:ec2::254",
        ] {
            assert!(
                !ip_allowed_for_policy(blocked.parse().unwrap(), TargetPolicy::LocalHttp),
                "LocalHttp must reject {blocked}"
            );
        }
    }

    #[tokio::test]
    async fn dns_ssrf_blocks_rebinding_transition_metadata_and_global_cleartext() {
        let resolver = FakeResolver::with(&[
            ("rebind-local.example", &["127.0.0.1"]),
            ("rebind-meta.example", &["93.184.216.34", "169.254.169.254"]),
            ("rebind-nat64.example", &["64:ff9b::5db8:d822"]),
            ("global-cleartext.local", &["93.184.216.34"]),
        ]);
        let transport = ReqwestWebhookTransport::new_with_resolver(resolver).unwrap();

        // allow_local=false + domain resolving to loopback -> PermanentFailure
        assert_eq!(
            transport
                .deliver(sample_req("https://rebind-local.example/hook", false))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );

        // Mixed DNS answer containing a metadata IP -> PermanentFailure (even with allow_local=true)
        assert_eq!(
            transport
                .deliver(sample_req("https://rebind-meta.example/hook", false))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );
        assert_eq!(
            transport
                .deliver(sample_req("https://rebind-meta.example/hook", true))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );

        // NAT64 IPv6 transition prefix -> PermanentFailure (both allow_local modes)
        assert_eq!(
            transport
                .deliver(sample_req("https://rebind-nat64.example/hook", false))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );
        assert_eq!(
            transport
                .deliver(sample_req("https://rebind-nat64.example/hook", true))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );

        // Cleartext http:// on .local resolving to a global IP -> PermanentFailure
        assert_eq!(
            transport
                .deliver(sample_req("http://global-cleartext.local/hook", true))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );

        // Cleartext http:// with allow_local=false -> PermanentFailure
        assert_eq!(
            transport
                .deliver(sample_req("http://127.0.0.1:8080/hook", false))
                .await,
            WebhookDeliveryOutcome::PermanentFailure
        );
    }

    #[tokio::test]
    async fn loopback_http_with_allow_local_delivers_signed_headers_and_maps_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let mut captured = Vec::new();
            for status_line in [
                "HTTP/1.1 200 OK",
                "HTTP/1.1 503 Service Unavailable",
                "HTTP/1.1 400 Bad Request",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                captured.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let reply =
                    format!("{status_line}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            captured
        });

        let resolver = FakeResolver::with(&[("hook.local", &["127.0.0.1"])]);
        let transport = ReqwestWebhookTransport::new_with_resolver(resolver).unwrap();
        let url = format!("http://hook.local:{}/kapi", addr.port());

        assert_eq!(
            transport.deliver(sample_req(&url, true)).await,
            WebhookDeliveryOutcome::Delivered
        );
        assert_eq!(
            transport.deliver(sample_req(&url, true)).await,
            WebhookDeliveryOutcome::RetryableFailure
        );
        assert_eq!(
            transport.deliver(sample_req(&url, true)).await,
            WebhookDeliveryOutcome::PermanentFailure
        );

        let raw_requests = server.await.unwrap();
        assert_eq!(raw_requests.len(), 3);
        let first = raw_requests[0].to_ascii_lowercase();
        assert!(first.starts_with("post /kapi http/1.1"));
        assert!(first.contains("content-type: application/json"));
        assert!(first.contains("accept-encoding: identity"));
        assert!(first.contains("user-agent: kapi-webhook"));
        assert!(first.contains("x-kapi-signature-256: sha256=deadbeef"));
        assert!(first.contains("x-kapi-timestamp: 1766000000"));
        assert!(first.contains("x-kapi-event: event.created"));
        assert!(first.contains("x-kapi-delivery: wh-1:42"));
    }
}
