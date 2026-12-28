//! Request context, failures and strict JSON body helpers shared by every handler.
use crate::util::{detail, json_response, latin1, set_header, Query, Resp};
use axum::http::HeaderMap;
use bytes::Bytes;
use serde_json::{Map, Value};

/// A fixed-text HTTP failure (`HTTPException` with the contract `detail`).
#[derive(Debug, Clone)]
pub struct Fail {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    /// Overrides the status's default `detail` (only the 422 budget message does).
    pub text: Option<&'static str>,
    /// Stable machine code (`SYNC_*`, `PAIR_*`, `ACCOUNT_*`); sent as `{"code": ..}` next to
    /// the fixed `detail`. Never carries content.
    pub code: Option<&'static str>,
    /// Optional snake_case machine reason (`^[a-z0-9_]{1,64}$`) next to `code`; fixed, never content.
    pub reason: Option<&'static str>,
    /// ListenBrainz-style failure (`{"code": status, "error": text}`), used only by the
    /// `/apis/listenbrainz/*` intake; `text` is fixed or built from structure, never content.
    pub lb: Option<String>,
}

impl Fail {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            text: None,
            code: None,
            reason: None,
            lb: None,
        }
    }
    /// A ListenBrainz-protocol failure (see [`Fail::lb`]).
    pub fn lb(status: u16, text: impl Into<String>) -> Self {
        let mut fail = Self::new(status);
        fail.lb = Some(text.into());
        fail
    }
    /// A failure with a fixed machine code (sync/account routes).
    pub fn coded(status: u16, code: &'static str) -> Self {
        let mut fail = Self::new(status);
        fail.code = Some(code);
        fail
    }
    /// A failure with a fixed machine code and a custom fixed `detail` text.
    pub fn coded_text(status: u16, code: &'static str, text: &'static str) -> Self {
        let mut fail = Self::coded(status, code);
        fail.text = Some(text);
        fail
    }
    /// `400 BAD_JSON`: the body is not (UTF-8) JSON.
    pub fn bad_json() -> Self {
        Self::coded(400, crate::codes::BAD_JSON)
    }
    /// `400 FIELD_TYPE`: the body is not an object, or a field has the wrong JSON type.
    pub fn field_type() -> Self {
        Self::coded(400, crate::codes::FIELD_TYPE)
    }
    /// `400 FIELD_MISSING`: a required body field is absent.
    pub fn field_missing() -> Self {
        Self::coded(400, crate::codes::FIELD_MISSING)
    }
    /// `400 FIELD_UNKNOWN`: the body names a field the endpoint does not have.
    pub fn field_unknown() -> Self {
        Self::coded(400, crate::codes::FIELD_UNKNOWN)
    }
    /// `400 FIELD_INVALID`: a body field has the right type but a value the endpoint refuses.
    pub fn field_invalid() -> Self {
        Self::coded(400, crate::codes::FIELD_INVALID)
    }
    /// `400 QUERY_INVALID`: a query parameter (or the combination of them) is refused.
    pub fn query_invalid() -> Self {
        Self::coded(400, crate::codes::QUERY_INVALID)
    }
    pub fn with(status: u16, name: &'static str, value: impl Into<String>) -> Self {
        let mut fail = Self::new(status);
        fail.headers.push((name, value.into()));
        fail
    }
    pub fn unauthorized() -> Self {
        Self::with(401, "www-authenticate", "Bearer")
    }
    pub fn budget() -> Self {
        let mut fail = Self::new(422);
        fail.text = Some("Sorgu bütçesi aşıldı; tarih aralığını daralt.");
        fail
    }
    pub fn into_response(self, unlock_path: bool) -> Resp {
        let text = match (self.status, unlock_path, self.text) {
            (401, true, _) => Some("kilit açılamadı"),
            (_, _, text) => text,
        };
        if let Some(message) = &self.lb {
            let mut response = crate::scrobble::lb_error(self.status, message);
            for (name, value) in &self.headers {
                set_header(&mut response, name, value);
            }
            return response;
        }
        let code = self
            .code
            .unwrap_or_else(|| crate::codes::for_status(self.status));
        let mut response = match text {
            Some(text) => {
                let mut body = serde_json::json!({ "detail": text, "code": code });
                if let Some(reason) = self.reason {
                    body["reason"] = reason.into();
                }
                json_response(self.status, &body)
            }
            None => json_response(
                self.status,
                &serde_json::json!({ "detail": detail(self.status), "code": code }),
            ),
        };
        for (name, value) in &self.headers {
            set_header(&mut response, name, value);
        }
        response
    }
}

pub type R = Result<Resp, Fail>;

pub fn default_detail(status: u16) -> &'static str {
    detail(status)
}

/// Everything a handler needs from the request, with the body already bounded.
#[derive(Debug)]
pub struct Ctx {
    pub method: String,
    pub path: String,
    pub query: Query,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub peer: String,
    pub scheme: &'static str,
    pub params: Vec<String>,
    /// 7.6 (K31): set only by the VDS's read-through route after the device signature was
    /// verified; the inner `GET` then runs as the owner view's `read` scope. Never derived from
    /// a request header.
    pub owner_read: bool,
    /// Matched router policy row (`None` for synthetic contexts built outside the router, which
    /// fail closed in session authorization).
    pub(crate) policy: Option<&'static crate::app::RoutePolicy>,
}

/// The client as the server sees it: address (limiter key) and effective scheme.
#[derive(Debug, Clone)]
pub struct Client {
    pub ip: String,
    pub scheme: &'static str,
}

fn canon(ip: std::net::IpAddr) -> std::net::IpAddr {
    ip.to_canonical()
}

/// A trusted-proxy network (`172.16.0.0/12`, `fd00::/8`); a bare address is a /32 or /128.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: std::net::IpAddr,
    prefix: u8,
}

impl Cidr {
    /// `IP` or `IP/PREFIX`. Host bits must be zero (`10.0.0.1/8` is rejected: a typo guard).
    pub fn parse(text: &str) -> Option<Self> {
        let (ip, prefix) = match text.split_once('/') {
            Some((ip, prefix)) => (ip, Some(prefix)),
            None => (text, None),
        };
        let addr = canon(ip.parse().ok()?);
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u8>().ok().filter(|p| *p <= max)?
            }
            Some(_) => return None,
            None => max,
        };
        // V6: a typo must not open forwarding trust to (almost) the whole internet.
        let floor = if addr.is_ipv4() { 8 } else { 32 };
        if prefix < floor {
            return None;
        }
        let cidr = Self { addr, prefix };
        (cidr.masked(addr) == addr).then_some(cidr)
    }

    fn masked(&self, ip: std::net::IpAddr) -> std::net::IpAddr {
        use std::net::IpAddr;
        let keep = u32::from(self.prefix);
        match ip {
            IpAddr::V4(v4) => {
                let mask = u32::MAX.checked_shl(32 - keep).unwrap_or(0);
                IpAddr::V4((u32::from(v4) & mask).into())
            }
            IpAddr::V6(v6) => {
                let mask = u128::MAX.checked_shl(128 - keep).unwrap_or(0);
                IpAddr::V6((u128::from(v6) & mask).into())
            }
        }
    }

    pub fn contains(&self, ip: std::net::IpAddr) -> bool {
        let ip = canon(ip);
        ip.is_ipv4() == self.addr.is_ipv4() && self.masked(ip) == self.addr
    }
}

/// 6.5: forwarding headers count only when the TCP peer itself is a trusted proxy. Then the
/// client is the right-most `X-Forwarded-For` entry that is not a trusted proxy (entries to its
/// left are client-controlled), and `X-Forwarded-Proto: https` (right-most value) sets the
/// scheme. An unparsable entry stops the walk at the proxy peer. Everything else: plain peer, http.
pub fn resolve_client(
    peer: Option<std::net::IpAddr>,
    headers: &HeaderMap,
    trusted: &std::collections::BTreeSet<std::net::IpAddr>,
    nets: &[Cidr],
) -> Client {
    let is_trusted = |ip: std::net::IpAddr| {
        trusted.iter().any(|t| canon(*t) == ip) || nets.iter().any(|n| n.contains(ip))
    };
    let unknown = || "unknown".to_owned();
    let Some(peer) = peer.map(canon) else {
        return Client {
            ip: unknown(),
            scheme: "http",
        };
    };
    let mut client = Client {
        ip: peer.to_string(),
        scheme: "http",
    };
    if !is_trusted(peer) {
        return client;
    }
    let joined: Vec<String> = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| latin1(v.as_bytes()))
        .collect();
    let entries: Vec<&str> = joined
        .iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    for (n, entry) in entries.iter().rev().enumerate() {
        let Ok(ip) = entry.parse::<std::net::IpAddr>() else {
            break;
        };
        let ip = canon(ip);
        if is_trusted(ip) {
            // all hops trusted: the left-most one is the best answer
            if n + 1 == entries.len() {
                client.ip = ip.to_string();
            }
            continue;
        }
        client.ip = ip.to_string();
        break;
    }
    let proto = headers
        .get_all("x-forwarded-proto")
        .iter()
        .next_back()
        .map(|v| latin1(v.as_bytes()))
        .and_then(|v| v.rsplit(',').next().map(|s| s.trim().to_ascii_lowercase()));
    if proto.as_deref() == Some("https") {
        client.scheme = "https";
    }
    client
}

impl Ctx {
    /// 6.5: a present `Origin` must be exactly this server's own `scheme://host` (the `Host`
    /// was already checked against the allowed names). No `Origin` (non-browser clients) passes.
    pub fn origin_ok(&self) -> bool {
        let origins = self.header_all("origin");
        origins.is_empty()
            || (origins.len() == 1
                && origins[0]
                    == format!(
                        "{}://{}",
                        self.scheme,
                        self.header("host").unwrap_or_default()
                    ))
    }
    pub fn header_all(&self, name: &str) -> Vec<String> {
        self.headers
            .get_all(name)
            .iter()
            .map(|v| latin1(v.as_bytes()))
            .collect()
    }
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).map(|v| latin1(v.as_bytes()))
    }
    pub fn cookie_header(&self) -> Option<String> {
        self.header("cookie")
    }
    pub fn cookie(&self, name: &str) -> Option<String> {
        crate::util::parse_cookies(self.cookie_header().as_deref())
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }
    pub fn is_public(&self) -> bool {
        self.path.starts_with("/public/")
    }
    pub fn param(&self, index: usize) -> &str {
        self.params.get(index).map_or("", String::as_str)
    }
}

/// A JSON object body with exactly the allowed keys (`extra="forbid"`). Order of checks (the
/// same on every route): not JSON → `BAD_JSON`; not an object → `FIELD_TYPE`; unknown key →
/// `FIELD_UNKNOWN`; the field helpers below then report `FIELD_MISSING`/`FIELD_TYPE`.
pub fn object(ctx: &Ctx, allowed: &[&str]) -> Result<Map<String, Value>, Fail> {
    let value: Value = serde_json::from_slice(&ctx.body).map_err(|_| Fail::bad_json())?;
    let Value::Object(map) = value else {
        return Err(Fail::field_type());
    };
    if map.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Fail::field_unknown());
    }
    Ok(map)
}

/// Any JSON object (`body: dict`): empty/invalid → `BAD_JSON`, non-object → `FIELD_TYPE`.
pub fn any_object(ctx: &Ctx) -> Result<Map<String, Value>, Fail> {
    match serde_json::from_slice(&ctx.body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(Fail::field_type()),
        Err(_) => Err(Fail::bad_json()),
    }
}

/// `dict | None`: an empty body is `None`; other non-objects are `FIELD_TYPE`.
pub fn optional_object(ctx: &Ctx) -> Result<Option<Map<String, Value>>, Fail> {
    if ctx.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    match serde_json::from_slice(&ctx.body) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(Value::Null) => Ok(None),
        Ok(_) => Err(Fail::field_type()),
        Err(_) => Err(Fail::bad_json()),
    }
}

pub fn req_str(map: &Map<String, Value>, key: &str) -> Result<String, Fail> {
    match map.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        None => Err(Fail::field_missing()),
        Some(_) => Err(Fail::field_type()),
    }
}

pub fn opt_bool(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool, Fail> {
    match map.get(key) {
        None => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        _ => Err(Fail::field_type()),
    }
}

pub fn str_list(map: &Map<String, Value>, key: &str) -> Result<Vec<String>, Fail> {
    match map.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(Fail::field_type)
            })
            .collect(),
        None => Err(Fail::field_missing()),
        Some(_) => Err(Fail::field_type()),
    }
}

pub fn default_str_list(
    map: &Map<String, Value>,
    key: &str,
    default: &[&str],
) -> Result<Vec<String>, Fail> {
    if map.contains_key(key) {
        str_list(map, key)
    } else {
        Ok(default.iter().map(|s| (*s).to_owned()).collect())
    }
}

/// Parses an optional `limit` query parameter in `1..=max`, defaulting to `default`.
pub fn parse_limit(ctx: &Ctx, default: usize, max: usize) -> Result<usize, Fail> {
    match ctx.query.get("limit") {
        None => Ok(default),
        Some(text) => crate::util::ascii_int(text)
            .filter(|n| *n >= 1 && *n <= max as i64)
            .map(|n| n as usize)
            .ok_or_else(Fail::query_invalid),
    }
}
