//! The HTTPS sender's transport (roadmap 6.4): `POST` of one sync packet / control document to
//! the configured kapi server. Same hardening as every source request ([`kapi_sources::http`]):
//! rustls with system roots, no proxy, no redirects, no decompression, blocked metadata addresses,
//! connect/total timeouts and a bounded answer. Plain `http` is accepted for loopback hosts
//! only (tests, an SSH tunnel); anything else must be `https`. No URL, header or body ever
//! appears in an error: [`PushFail`] is a fixed code.
use kapi_sources::http::{literal_host_blocked, NoBlockedTargets, IO_TIMEOUT};
use kapi_sync_io::https::MAX_REPLY_BYTES;
use kapi_sync_io::{PushFail, PushMethod, PushReply, PushRequest, PushTransport};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// A 4 MiB packet over a slow uplink: generous, but bounded.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_URL_BYTES: usize = 2048;
/// A pull or read-through `GET` (small answers, an app is waiting on it): much shorter than a
/// packet upload.
const GET_TIMEOUT: Duration = Duration::from_secs(20);
/// K59 automatic pairing answers: an offer is a few KiB, a `complete` carries the control chain
/// (one armored pairing message is at most 256 KiB); never more than this.
const MAX_PAIR_BYTES: usize = 512 * 1024;
/// Largest `GET` answer: one sync packet (4 MiB) plus slack; control and heads are far smaller.
const MAX_GET_BYTES: usize = 4 * 1024 * 1024 + 4096;

fn loopback(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// A usable push target: `https://host[:port][/prefix]`, or `http://` on a loopback host.
/// No credentials, query or fragment.
pub fn parse_target(text: &str) -> Option<Url> {
    if text.len() > MAX_URL_BYTES {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let host = url.host()?;
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback(&host));
    (scheme_ok
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

/// The one validation of a push target for every way of setting it (`kapi sync push-target`,
/// `kapi sync migrate-to-server`, `PUT /v1/sync/push-target`): [`parse_target`] plus the
/// metadata/never-valid address rule of every source request ([`literal_host_blocked`]; a host
/// name is checked again on the address it resolves to when the sender connects). Returns the
/// text to store. `allow_loopback_http` is the CLI's SSH-tunnel allowance; the API passes
/// `false` (HTTPS only).
pub fn validate_target(text: &str, allow_loopback_http: bool) -> Option<String> {
    let url = parse_target(text)?;
    if literal_host_blocked(&url) || (url.scheme() != "https" && !allow_loopback_http) {
        return None;
    }
    Some(text.to_owned())
}

/// `base` + a fixed path, with an optional already percent-encoded `?query` (the read-through
/// request carries its target there).
fn endpoint_path(base: &str, tail: &str) -> Option<Url> {
    let url = parse_target(base)?;
    let (tail, query) = match tail.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (tail, None),
    };
    let path = format!("{}{}", url.path().trim_end_matches('/'), tail);
    let mut url = url;
    url.set_path(&path);
    url.set_query(query);
    Some(url)
}

fn content_encoding_is_identity(headers: &reqwest::header::HeaderMap) -> bool {
    for value in headers.get_all("content-encoding") {
        let Ok(text) = value.to_str() else {
            return false;
        };
        if !text.trim().eq_ignore_ascii_case("identity") {
            return false;
        }
    }
    true
}

pub struct HttpsPush {
    client: reqwest::Client,
    /// `None` only while dropping.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for HttpsPush {
    /// Dropping a runtime inside async code (server shutdown) would panic; this never blocks.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl HttpsPush {
    pub fn new() -> Result<Self, PushFail> {
        let client = kapi_sources::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(IO_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .dns_resolver(Arc::new(NoBlockedTargets))
            .build()
            .map_err(|_| PushFail::Network)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| PushFail::Network)?;
        Ok(Self {
            client,
            runtime: Some(runtime),
        })
    }

    pub fn shared() -> Result<Arc<dyn PushTransport>, PushFail> {
        Ok(Arc::new(Self::new()?))
    }

    async fn dispatch(
        &self,
        url: Url,
        request: &PushRequest<'_>,
        max_bytes: usize,
    ) -> Result<PushReply, PushFail> {
        let mut builder = match request.method {
            PushMethod::Get => self.client.get(url.as_str()),
            PushMethod::Post => self.client.post(url.as_str()),
        };
        if let Some(content_type) = request.content_type {
            builder = builder.header("content-type", content_type);
        }
        if request.method == PushMethod::Post || request.auth.is_none() {
            builder = builder.header("accept", "application/json");
        }
        builder = builder.header("accept-encoding", "identity");
        if let Some(auth) = request.auth {
            builder = builder.header(kapi_sync_io::pull::AUTH_HEADER, auth);
        }
        if let Some(body) = request.body {
            builder = builder.body(body.to_vec());
        }
        if !request.long_timeout {
            builder = builder.timeout(GET_TIMEOUT);
        }
        self.finish(builder, max_bytes).await
    }

    async fn finish(
        &self,
        request: reqwest::RequestBuilder,
        max_bytes: usize,
    ) -> Result<PushReply, PushFail> {
        let mut response = request.send().await.map_err(|e| {
            if e.is_timeout() {
                PushFail::Timeout
            } else {
                PushFail::Network
            }
        })?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        if !content_encoding_is_identity(response.headers()) {
            return Err(PushFail::Reply);
        }
        if header("content-length")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .is_some_and(|n| n > max_bytes)
        {
            return Err(PushFail::Reply);
        }
        let retry_after = header("retry-after").and_then(|v| v.trim().parse::<u64>().ok());
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| PushFail::Network)? {
            if data.len() + chunk.len() > max_bytes {
                return Err(PushFail::Reply);
            }
            data.extend_from_slice(&chunk);
        }
        Ok(PushReply {
            status,
            body: data,
            retry_after,
        })
    }
}

impl PushTransport for HttpsPush {
    fn send(&self, request: PushRequest<'_>) -> Result<PushReply, PushFail> {
        let url = endpoint_path(request.base_url, request.path).ok_or(PushFail::Url)?;
        if literal_host_blocked(&url) {
            return Err(PushFail::Url);
        }
        let runtime = self.runtime.as_ref().ok_or(PushFail::Network)?;
        let cap = if request.long_timeout {
            request.max_bytes.min(MAX_REPLY_BYTES)
        } else if request.auth.is_none() {
            request.max_bytes.min(MAX_PAIR_BYTES)
        } else {
            request.max_bytes.min(MAX_GET_BYTES)
        };
        runtime.block_on(self.dispatch(url, &request, cap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_sync_io::PushKind;

    fn endpoint(base: &str, kind: PushKind) -> Option<Url> {
        endpoint_path(base, kind.path())
    }

    #[test]
    fn only_https_or_loopback_http_without_decoration_is_a_target() {
        for good in [
            "https://kapi.example.org",
            "https://kapi.example.org:8443/prefix/",
            "http://127.0.0.1:8765",
            "http://localhost:8765",
            "http://[::1]:8765",
        ] {
            assert!(parse_target(good).is_some(), "{good}");
        }
        for bad in [
            "http://kapi.example.org",
            "http://192.168.1.5:8765",
            "ftp://kapi.example.org",
            "https://user:pw@kapi.example.org",
            "https://kapi.example.org/?a=b",
            "https://kapi.example.org/#x",
            "kapi.example.org",
            "",
        ] {
            assert!(parse_target(bad).is_none(), "{bad}");
        }
        assert!(parse_target(&format!("https://a.example/{}", "x".repeat(3000))).is_none());
    }

    #[test]
    fn validation_adds_the_blocked_address_rule_and_the_api_is_https_only() {
        assert!(validate_target("https://kapi.example.org/vds", false).is_some());
        assert!(validate_target("http://127.0.0.1:8765", true).is_some());
        assert!(validate_target("http://127.0.0.1:8765", false).is_none());
        assert!(validate_target("http://localhost:8765", false).is_none());
        for blocked in [
            "https://169.254.169.254",
            "https://[fe80::1]",
            "https://0.0.0.0:8443",
            "https://[::ffff:169.254.169.254]",
            "https://100.100.100.200",
        ] {
            assert!(validate_target(blocked, true).is_none(), "{blocked}");
            assert!(validate_target(blocked, false).is_none(), "{blocked}");
        }
        assert!(validate_target("https://user@kapi.example.org", false).is_none());
    }

    #[test]
    fn endpoints_append_the_fixed_paths() {
        assert_eq!(
            endpoint("https://kapi.example.org/vds/", PushKind::Packet)
                .unwrap()
                .as_str(),
            "https://kapi.example.org/vds/v1/sync/packets"
        );
        assert_eq!(
            endpoint("http://127.0.0.1:9", PushKind::Control)
                .unwrap()
                .as_str(),
            "http://127.0.0.1:9/v1/sync/control"
        );
        assert!(endpoint("http://example.org", PushKind::Packet).is_none());
        assert_eq!(
            endpoint_path("https://kapi.example.org/vds/", "/v1/sync/control/7")
                .unwrap()
                .as_str(),
            "https://kapi.example.org/vds/v1/sync/control/7"
        );
        assert!(endpoint_path("http://example.org", "/v1/sync/heads").is_none());
        assert_eq!(
            endpoint_path(
                "https://kapi.example.org/vds",
                "/v1/sync/read?p=%2Fv1%2Fx%3Fa%3D1"
            )
            .unwrap()
            .as_str(),
            "https://kapi.example.org/vds/v1/sync/read?p=%2Fv1%2Fx%3Fa%3D1"
        );
    }

    #[test]
    fn content_encoding_check_inspects_all_headers() {
        use reqwest::header::{HeaderMap, HeaderValue, CONTENT_ENCODING};

        assert!(content_encoding_is_identity(&HeaderMap::new()));

        let mut ok = HeaderMap::new();
        ok.append(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        ok.append(CONTENT_ENCODING, HeaderValue::from_static(" Identity "));
        assert!(content_encoding_is_identity(&ok));

        let mut smuggled = HeaderMap::new();
        smuggled.append(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        smuggled.append(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(!content_encoding_is_identity(&smuggled));

        let mut non_utf8 = HeaderMap::new();
        non_utf8.append(CONTENT_ENCODING, HeaderValue::from_bytes(&[0xfe]).unwrap());
        assert!(!content_encoding_is_identity(&non_utf8));
    }
}
