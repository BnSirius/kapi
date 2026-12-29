//! Bounded, identity-only HTTP for sources (and the per-source
//! clients). Everything a source sends goes through a [`Transport`]; tests inject
//! scripted ones, production uses [`ReqwestTransport`] (rustls, no proxy, no redirects,
//! **no response decompression**).
//!
//! F09 response budget: the body is capped on *raw* wire bytes before it is copied; any
//! `Content-Encoding` other than `identity` is rejected without reading the body (so a
//! gzip bomb is never decoded); a wrong or missing `Content-Length` cannot raise the cap;
//! the body is closed on every path.
use serde_json::Value;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Connect/read timeout of every request.
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}
impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Header list with lower-case names; repeated names join with `", "` like common HTTP clients.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, String)>);
impl Headers {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.as_ref().to_ascii_lowercase(), v.as_ref().to_owned()))
                .collect(),
        )
    }
    pub fn insert(&mut self, name: &str, value: &str) {
        self.0.push((name.to_ascii_lowercase(), value.to_owned()));
    }
    pub fn get(&self, name: &str) -> Option<String> {
        let name = name.to_ascii_lowercase();
        let found: Vec<&str> = self
            .0
            .iter()
            .filter(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
            .collect();
        (!found.is_empty()).then(|| found.join(", "))
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    pub headers: Headers,
    pub json: Option<Value>,
    pub body: Option<Vec<u8>>,
}
impl Request {
    /// A request carrying the headers every source sends: `Accept: */*` and the mandatory
    /// `Accept-Encoding: identity` (F09), plus the source's own headers.
    pub fn new(method: Method, url: Url, extra: &[(&str, &str)]) -> Self {
        let mut headers = Headers::new();
        headers.insert("accept", "*/*");
        headers.insert("accept-encoding", "identity");
        for (name, value) in extra {
            headers.insert(name, value);
        }
        Self {
            method,
            url,
            headers,
            json: None,
            body: None,
        }
    }
    pub fn json(mut self, body: Value) -> Self {
        self.headers.insert("content-type", "application/json");
        self.json = Some(body);
        self
    }
    pub fn body(mut self, content_type: &str, bytes: Vec<u8>) -> Self {
        self.headers.insert("content-type", content_type);
        self.body = Some(bytes);
        self
    }
}

/// A network-level failure: connect, timeout, reset, TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError(pub &'static str);

/// Raw (undecoded) response body stream.
pub trait Body: Send {
    /// Next raw chunk; `Ok(None)` at the end.
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>>;
    /// Release the connection. Called exactly once on every path, even if never read.
    fn close(&mut self) -> BoxFuture<'_, ()>;
}

pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Box<dyn Body>,
}

pub trait Transport: Send + Sync {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>>;
}

/// Why a body was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Rejected,
    Transport,
}

/// The reference `int(text)` for header values: surrounding whitespace, optional sign, ASCII
/// digits with single underscores between digits.
pub(crate) fn py_int(text: &str) -> Option<i128> {
    let text = text.trim();
    let (negative, digits) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    let mut value: i128 = 0;
    for b in digits.bytes().filter(|b| *b != b'_') {
        value = value.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
    }
    Some(if negative { -value } else { value })
}

/// True when `Content-Encoding` is absent or `identity` (trimmed, ASCII case-insensitive).
pub fn is_identity_encoding(headers: &Headers) -> bool {
    !headers
        .get("content-encoding")
        .is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"))
}

/// Read a body honoring the F09 budget.
pub async fn read_bounded(response: &mut Response, limit: usize) -> Result<Vec<u8>, ReadError> {
    if !is_identity_encoding(&response.headers) {
        return Err(ReadError::Rejected);
    }
    if let Some(length) = response.headers.get("content-length") {
        match py_int(&length) {
            Some(n) if (0..=limit as i128).contains(&n) => {}
            _ => return Err(ReadError::Rejected),
        }
    }
    let mut raw = Vec::new();
    let mut remaining = limit;
    loop {
        match response.body.next_chunk().await {
            Ok(Some(chunk)) => {
                if chunk.len() > remaining {
                    raw.clear();
                    return Err(ReadError::Rejected);
                }
                remaining -= chunk.len();
                raw.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(raw),
            Err(_) => return Err(ReadError::Transport),
        }
    }
}

/// A finished exchange: the status line/headers and, when requested, the bounded body.
pub struct Exchange {
    pub status: u16,
    pub headers: Headers,
    /// `None` when the status did not warrant reading; `Some(Err(Rejected))` on a budget
    /// or encoding violation.
    pub body: Option<Result<Vec<u8>, ReadError>>,
}

/// Send `request`; read (at most `limit` raw bytes of) the body only when
/// `read_body(status)` says so; always close the response. A mid-body network failure is
/// reported as a [`TransportError`], like a read error.
pub async fn exchange(
    transport: &dyn Transport,
    request: Request,
    limit: usize,
    read_body: impl FnOnce(u16) -> bool,
) -> Result<Exchange, TransportError> {
    let mut response = transport.send(request).await?;
    let (status, headers) = (response.status, response.headers.clone());
    let body = if read_body(status) {
        Some(read_bounded(&mut response, limit).await)
    } else {
        None
    };
    response.body.close().await;
    if matches!(body, Some(Err(ReadError::Transport))) {
        return Err(TransportError("body"));
    }
    Ok(Exchange {
        status,
        headers,
        body,
    })
}

/// `urllib.parse.quote(value, safe="")`.
pub fn quote(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ---- request target policy -------------------------------------------------------------

/// Addresses no source may ever connect to: unspecified, multicast, broadcast and link-local
/// (including the cloud metadata address `169.254.169.254` and `fe80::/10`), also when they
/// are hidden inside an IPv4-mapped/compatible, NAT64 (`64:ff9b::/96`) or 6to4 (`2002::/16`)
/// IPv6 address. Other cloud metadata addresses (`100.100.100.200`, `fd00:ec2::254`,
/// `192.0.0.0/24`) and the local NAT64 / Teredo prefixes are refused as well.
/// IP-literal hosts never reach the DNS resolver, so [`ReqwestTransport`] checks them on
/// every request itself.
///
/// Loopback and private (RFC 1918, ULA, CGNAT/Tailscale) addresses stay allowed on purpose:
/// self-hosted scrobble servers (Maloja, Koito) normally live on the user's own network. The
/// only requests that reach such an address are the user's own fixed-path `GET`s, with no
/// redirects, and no response content ever leaves the process (only fixed reason codes).
pub fn is_blocked_target(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(a) => blocked_v4(a),
        IpAddr::V6(a) => blocked_v6(a),
    }
}
fn blocked_v4(a: Ipv4Addr) -> bool {
    a.is_unspecified()
        || a.is_multicast()
        || a.is_broadcast()
        || a.is_link_local()
        || a.octets()[0] == 0
        // IETF protocol assignments `192.0.0.0/24` (incl. the Oracle metadata `192.0.0.192`)
        || a.octets()[..3] == [192, 0, 0]
        // Alibaba Cloud metadata
        || a == Ipv4Addr::new(100, 100, 100, 200)
}
fn blocked_v6(a: Ipv6Addr) -> bool {
    if a.is_unspecified() || a.is_multicast() {
        return true;
    }
    let s = a.segments();
    if (s[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // AWS IPv6 metadata `fd00:ec2::254`
    if a == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254) {
        return true;
    }
    // Local-use NAT64 `64:ff9b:1::/48` and Teredo `2001::/32` (the client IPv4 is obfuscated).
    if (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001) || (s[0] == 0x2001 && s[1] == 0) {
        return true;
    }
    let embedded = |hi: u16, lo: u16| {
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        Ipv4Addr::new(a, b, c, d)
    };
    if let Some(v4) = a.to_ipv4_mapped() {
        return blocked_v4(v4);
    }
    // IPv4-compatible `::a.b.c.d` (deprecated; `::1` is the loopback and stays allowed).
    if s[..6].iter().all(|x| *x == 0) && !a.is_loopback() {
        return blocked_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2..6].iter().all(|x| *x == 0) {
        return blocked_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return blocked_v4(embedded(s[1], s[2]));
    }
    false
}

/// Whether an address is permitted for cleartext `http://` requests: strictly loopback or
/// private LAN (RFC 1918, CGNAT/Tailscale, IPv6 ULA) and never a blocked target, global IP,
/// or IPv6 transition prefix (`64:ff9b::/96`, `2002::/16`, `::/96`).
pub fn is_allowed_cleartext_ip(address: IpAddr) -> bool {
    if is_blocked_target(address) || kapi_model::is_global_ip(address) {
        return false;
    }
    match address {
        IpAddr::V4(a) => local_v4(a),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return local_v4(v4);
            }
            a.is_loopback() || (a.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn local_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    a.is_loopback() || a.is_private() || (o[0] == 100 && (64..128).contains(&o[1]))
}

type DnsError = Box<dyn std::error::Error + Send + Sync>;

fn validate_resolved_addrs(
    found: Vec<std::net::SocketAddr>,
    cleartext_local_only: bool,
) -> Result<Vec<std::net::SocketAddr>, DnsError> {
    if found.is_empty() || found.len() > 16 {
        return Err("blocked_target".into());
    }
    let allowed = |ip: IpAddr| {
        if cleartext_local_only {
            is_allowed_cleartext_ip(ip)
        } else {
            !is_blocked_target(ip)
        }
    };
    if found.iter().any(|a| !allowed(a.ip())) {
        return Err("blocked_target".into());
    }
    Ok(found)
}

struct SystemResolver;
impl reqwest::dns::Resolve for SystemResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let lookup = tokio::net::lookup_host((host.as_str(), 443));
            let found: Vec<std::net::SocketAddr> = tokio::time::timeout(IO_TIMEOUT, lookup)
                .await
                .map_err(|_| -> DnsError { "dns_timeout".into() })?
                .map_err(|_| -> DnsError { "dns".into() })?
                .collect();
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

struct CheckedResolver {
    inner: Arc<dyn reqwest::dns::Resolve>,
    cleartext_local_only: bool,
}
impl reqwest::dns::Resolve for CheckedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let inner = Arc::clone(&self.inner);
        let cleartext_local_only = self.cleartext_local_only;
        Box::pin(async move {
            let found: Vec<std::net::SocketAddr> = inner.resolve(name).await?.collect();
            let validated = validate_resolved_addrs(found, cleartext_local_only)?;
            Ok(Box::new(validated.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// DNS resolver that refuses a name when any of its addresses is [`is_blocked_target`]
/// (the check happens on the very addresses the connection then uses, so a DNS answer cannot
/// be swapped in between validation and connect).
pub struct NoBlockedTargets;
impl reqwest::dns::Resolve for NoBlockedTargets {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        CheckedResolver {
            inner: Arc::new(SystemResolver),
            cleartext_local_only: false,
        }
        .resolve(name)
    }
}

// ---- production transport -------------------------------------------------------------

/// reqwest/rustls transport. `Cargo.toml` enables **no** decompression features, so
/// `chunk()` yields wire bytes and `Content-Encoding` is left for [`read_bounded`] to
/// refuse; a static test pins that feature set.
///
/// Cleartext `http://` requests use a dedicated client whose DNS resolver additionally
/// enforces [`is_allowed_cleartext_ip`] at connection time (never global, transition, or
/// blocked targets) with no proxy, no redirects, and no pooled idle reuse.
pub struct ReqwestTransport {
    client: reqwest::Client,
    cleartext_client: Option<reqwest::Client>,
}
impl ReqwestTransport {
    pub fn new() -> Result<Self, TransportError> {
        Self::new_with_resolver(Arc::new(SystemResolver))
    }
    /// Build a production-hardened transport backed by a custom DNS resolver (for tests
    /// verifying connection-time DNS enforcement without external network lookups).
    pub fn new_with_resolver(
        resolver: Arc<dyn reqwest::dns::Resolve>,
    ) -> Result<Self, TransportError> {
        let client = crate::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(IO_TIMEOUT)
            .read_timeout(IO_TIMEOUT)
            .dns_resolver(Arc::new(CheckedResolver {
                inner: Arc::clone(&resolver),
                cleartext_local_only: false,
            }))
            .build()
            .map_err(|_| TransportError("client"))?;
        let cleartext_client = crate::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(IO_TIMEOUT)
            .read_timeout(IO_TIMEOUT)
            .pool_max_idle_per_host(0)
            .dns_resolver(Arc::new(CheckedResolver {
                inner: resolver,
                cleartext_local_only: true,
            }))
            .build()
            .map_err(|_| TransportError("client"))?;
        Ok(Self {
            client,
            cleartext_client: Some(cleartext_client),
        })
    }
    /// Wrap an HTTPS-only client with custom name resolution (media).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            client,
            cleartext_client: None,
        }
    }
    pub fn shared() -> Result<Arc<dyn Transport>, TransportError> {
        Ok(Arc::new(Self::new()?))
    }
}
/// An IP-literal host skips the DNS resolver, so it is checked here (every request; redirects
/// are never followed).
pub fn literal_host_blocked(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_blocked_target(ip.into()),
        Some(url::Host::Ipv6(ip)) => is_blocked_target(ip.into()),
        _ => false,
    }
}
/// True when an IP-literal host is not permitted for cleartext `http://` (e.g. global,
/// transition, or blocked IP). Domain hosts are checked at connection time by the DNS resolver.
pub fn literal_host_disallowed_for_cleartext(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => !is_allowed_cleartext_ip(ip.into()),
        Some(url::Host::Ipv6(ip)) => !is_allowed_cleartext_ip(ip.into()),
        _ => false,
    }
}
struct ReqwestBody(Option<reqwest::Response>);
impl Body for ReqwestBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move {
            match self.0.as_mut() {
                None => Ok(None),
                Some(response) => response
                    .chunk()
                    .await
                    .map(|chunk| chunk.map(|b| b.to_vec()))
                    .map_err(|_| TransportError("body")),
            }
        })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.0.take();
        })
    }
}
impl Transport for ReqwestTransport {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let method = match request.method {
                Method::Get => reqwest::Method::GET,
                Method::Post => reqwest::Method::POST,
            };
            if !matches!(request.url.scheme(), "http" | "https") {
                return Err(TransportError("blocked_target"));
            }
            if literal_host_blocked(&request.url) {
                return Err(TransportError("blocked_target"));
            }
            let client = if request.url.scheme() == "http" {
                if literal_host_disallowed_for_cleartext(&request.url) {
                    return Err(TransportError("blocked_target"));
                }
                self.cleartext_client
                    .as_ref()
                    .ok_or(TransportError("blocked_target"))?
            } else {
                &self.client
            };
            let mut builder = client.request(method, request.url.as_str());
            for (name, value) in request.headers.iter() {
                builder = builder.header(name, value);
            }
            if let Some(body) = &request.json {
                builder =
                    builder.body(serde_json::to_vec(body).map_err(|_| TransportError("body"))?);
            } else if let Some(body) = &request.body {
                builder = builder.body(body.clone());
            }
            let response = builder
                .send()
                .await
                .map_err(|e| TransportError(if e.is_timeout() { "timeout" } else { "network" }))?;
            let headers = Headers::from_pairs(response.headers().iter().filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (k.as_str().to_owned(), v.to_owned()))
            }));
            Ok(Response {
                status: response.status().as_u16(),
                headers,
                body: Box::new(ReqwestBody(Some(response))),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_int_forms() {
        for (text, want) in [
            ("12", Some(12)),
            (" 12 ", Some(12)),
            ("+5", Some(5)),
            ("-1", Some(-1)),
            ("1_0", Some(10)),
            ("invalid", None),
            ("", None),
            ("1__0", None),
            ("_1", None),
            ("1.5", None),
        ] {
            assert_eq!(py_int(text), want, "{text:?}");
        }
    }

    #[test]
    fn blocked_targets_are_only_the_never_valid_ranges() {
        for blocked in [
            "0.0.0.0",
            "0.1.2.3",
            "169.254.169.254",
            "169.254.0.1",
            "224.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "::",
            "fe80::1",
            "febf::1",
            "ff02::1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
            "::a9fe:a9fe",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::1",
            "100.100.100.200",
            "192.0.0.192",
            "192.0.0.1",
            "fd00:ec2::254",
            "64:ff9b:1::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "::ffff:100.100.100.200",
            "64:ff9b::c000:00c0",
        ] {
            assert!(is_blocked_target(blocked.parse().unwrap()), "{blocked}");
        }
        // self-hosted servers live here
        for allowed in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "10.1.2.3",
            "172.16.0.5",
            "192.168.1.20",
            "100.64.0.7",
            "fd00::1",
            "fc00::5",
            "93.184.216.34",
            "2606:4700::1",
            "64:ff9b::808:808",
            "100.100.100.201",
            "192.0.1.1",
            "2001:4860::1",
        ] {
            assert!(!is_blocked_target(allowed.parse().unwrap()), "{allowed}");
        }
    }

    #[test]
    fn ip_literal_hosts_are_checked_per_request() {
        for (url, blocked) in [
            ("http://169.254.169.254/latest", true),
            ("http://100.100.100.200/", true),
            ("http://[fd00:ec2::254]/", true),
            ("http://[2001::1]:80/", true),
            ("http://127.0.0.1:4110/", false),
            ("http://nas.lan/", false),
        ] {
            assert_eq!(
                literal_host_blocked(&Url::parse(url).unwrap()),
                blocked,
                "{url}"
            );
        }
    }

    #[test]
    fn cleartext_ip_policy_allows_only_local_private_and_rejects_global_and_transition() {
        for allowed in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "10.1.2.3",
            "172.16.0.5",
            "192.168.1.20",
            "100.64.0.7",
            "fd00::1",
            "fc00::5",
        ] {
            assert!(
                is_allowed_cleartext_ip(allowed.parse().unwrap()),
                "expected allowed cleartext IP: {allowed}"
            );
        }
        for rejected in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700::1",
            "2001:4860::1",
            "::ffff:93.184.216.34",
            "64:ff9b::808:808",
            "64:ff9b:1::1",
            "2002:5db8:d822::1",
            "::93.184.216.34",
            "169.254.169.254",
            "fe80::1",
            "0.0.0.0",
            "::",
            "100.100.100.200",
            "fd00:ec2::254",
            "192.0.2.1",
            "2001:db8::1",
        ] {
            assert!(
                !is_allowed_cleartext_ip(rejected.parse().unwrap()),
                "expected rejected cleartext IP: {rejected}"
            );
        }
    }

    #[test]
    fn quote_matches_reference_safe_empty() {
        assert_eq!(quote("Örnek kullanıcı"), "%C3%96rnek%20kullan%C4%B1c%C4%B1");
        assert_eq!(quote("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(quote("a/b?c#d\\"), "a%2Fb%3Fc%23d%5C");
    }

    struct Chunks(std::collections::VecDeque<Vec<u8>>, bool);
    impl Body for Chunks {
        fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
            Box::pin(async move { Ok(self.0.pop_front()) })
        }
        fn close(&mut self) -> BoxFuture<'_, ()> {
            Box::pin(async move { self.1 = true })
        }
    }
    fn response(headers: &[(&str, &str)], chunks: &[&[u8]]) -> Response {
        Response {
            status: 200,
            headers: Headers::from_pairs(headers.iter().copied()),
            body: Box::new(Chunks(chunks.iter().map(|c| c.to_vec()).collect(), false)),
        }
    }
    fn block<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn exact_limit_is_accepted_and_one_more_byte_is_not() {
        let four = [1u8; 4];
        assert_eq!(
            block(read_bounded(
                &mut response(&[], &[&four[..2], &four[..2]]),
                4
            )),
            Ok(vec![1; 4])
        );
        assert_eq!(
            block(read_bounded(
                &mut response(&[], &[&four[..2], &four[..3]]),
                4
            )),
            Err(ReadError::Rejected)
        );
    }

    #[test]
    fn length_header_cannot_raise_or_must_not_exceed_the_cap() {
        // a lying small header does not raise the cap; an honest oversize one is refused unread
        assert_eq!(
            block(read_bounded(
                &mut response(&[("content-length", "2")], &[&[0; 9]]),
                4
            )),
            Err(ReadError::Rejected)
        );
        let mut oversize = response(&[("content-length", "5")], &[&[0; 1]]);
        assert_eq!(
            block(read_bounded(&mut oversize, 4)),
            Err(ReadError::Rejected)
        );
        for bad in ["-1", "invalid", ""] {
            assert_eq!(
                block(read_bounded(
                    &mut response(&[("content-length", bad)], &[]),
                    4
                )),
                Err(ReadError::Rejected),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn every_content_encoding_but_identity_is_refused_before_the_body() {
        for encoding in [
            "gzip",
            "deflate",
            "br",
            "zstd",
            "gzip, identity",
            "unknown",
            "identity, gzip",
        ] {
            let mut r = response(&[("content-encoding", encoding)], &[b"x"]);
            assert_eq!(
                block(read_bounded(&mut r, 4)),
                Err(ReadError::Rejected),
                "{encoding}"
            );
            // nothing was consumed
            assert_eq!(block(r.body.next_chunk()).unwrap(), Some(b"x".to_vec()));
        }
        for ok in ["identity", " Identity ", "IDENTITY"] {
            assert_eq!(
                block(read_bounded(
                    &mut response(&[("content-encoding", ok)], &[b"x"]),
                    4
                )),
                Ok(b"x".to_vec())
            );
        }
    }

    #[test]
    fn exchange_closes_the_body_on_every_path() {
        struct One(std::sync::Arc<std::sync::atomic::AtomicBool>);
        struct Closing(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Body for Closing {
            fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
                Box::pin(async { Ok(None) })
            }
            fn close(&mut self) -> BoxFuture<'_, ()> {
                Box::pin(async move { self.0.store(true, std::sync::atomic::Ordering::SeqCst) })
            }
        }
        impl Transport for One {
            fn send(&self, _: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
                let flag = self.0.clone();
                Box::pin(async move {
                    Ok(Response {
                        status: 500,
                        headers: Headers::new(),
                        body: Box::new(Closing(flag)),
                    })
                })
            }
        }
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let url = Url::parse("http://127.0.0.1/").unwrap();
        let out = block(exchange(
            &One(flag.clone()),
            Request::new(Method::Get, url, &[]),
            4,
            |s| s == 200,
        ))
        .unwrap();
        assert!(out.body.is_none(), "status 500 body must not be read");
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    }
}
