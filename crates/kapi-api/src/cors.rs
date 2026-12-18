//! 6.8: origin-allowlist CORS for the tokenless `/public/*` surface only.
//!
//! Design (docs/PUBLIC-JSON.md, KARARLAR §10.5):
//!
//! * The allowlist (`Config::public_cors_origins`) is empty by default: no CORS header is ever
//!   produced and `OPTIONS` behaves as before (`405`).
//! * An origin is `scheme://host[:port]`, exact match, no path. `*` and `null` are not
//!   representable: any website could otherwise read the public view of a desktop kapi through
//!   the loopback address of the visitor's own machine.
//! * `Access-Control-Allow-Credentials` is never sent; the public surface has no credential.
//! * Only `GET` is allowed (the route table has no `HEAD`). No request header beyond the
//!   CORS-safelisted `Accept*` family is accepted, and `Access-Control-Request-Private-Network`
//!   is refused (no `Access-Control-Allow-Private-Network` is ever sent).
//! * The preflight answers from the request headers alone: it never reads the vault, takes no
//!   admission slot and does not reveal whether the vault is locked or the public view enabled.
//!
//! Nothing here is applied to `/v1/*`, `/app`, `/panel` or any other path.
use crate::util::{empty, error_response, set_header, Resp};
use axum::http::{header, HeaderMap, HeaderValue};
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr};

/// How long a browser may cache an allowed preflight (seconds).
pub const PREFLIGHT_MAX_AGE: &str = "600";

/// Request headers a preflight may name (all CORS-safelisted names; browsers normally omit
/// them from `Access-Control-Request-Headers`, so anything else means a custom header).
const SAFE_REQUEST_HEADERS: [&str; 3] = ["accept", "accept-language", "content-language"];

/// Validates and normalizes one configured origin (`scheme://host[:port]`, no path).
///
/// The returned form is exactly what a browser sends in `Origin` (lower-case scheme and host,
/// default port dropped). The error text is fixed and never echoes the value.
pub fn parse_origin(text: &str) -> Result<String, &'static str> {
    if text.is_empty() {
        return Err("boş origin");
    }
    if text.contains('*') {
        return Err("`*` kabul edilmez; izinli originleri tek tek yaz (örn. https://site.example)");
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) || !text.is_ascii() {
        return Err("origin yalnız ASCII olmalı ve boşluk içermemeli (IDN için punycode kullan)");
    }
    let lower_scheme_end = text.find("://");
    let Some(split) = lower_scheme_end else {
        return Err("origin `http://` ya da `https://` ile başlamalı");
    };
    let scheme = text[..split].to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return Err("şema yalnız `http` ya da `https` olabilir"),
    };
    let rest = &text[split + 3..];
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', '\\']) {
        return Err(
            "origin yol, sorgu, parça ya da kullanıcı bilgisi içermemeli (sondaki `/` dahil)",
        );
    }
    let (host_part, port_part) = if let Some(inner) = rest.strip_prefix('[') {
        let Some((addr, after)) = inner.split_once(']') else {
            return Err("IPv6 adresi `]` ile kapanmalı");
        };
        let addr: Ipv6Addr = addr.parse().map_err(|_| "IPv6 adresi geçersiz")?;
        let port = match after {
            "" => None,
            _ => Some(
                after
                    .strip_prefix(':')
                    .ok_or("IPv6 adresinden sonra yalnız `:port` gelebilir")?,
            ),
        };
        (format!("[{addr}]"), port)
    } else {
        let (host, port) = match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        };
        (valid_host(host)?, port)
    };
    let port = match port_part {
        None => None,
        Some(digits) => {
            let well_formed = !digits.is_empty()
                && digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit())
                && !digits.starts_with('0');
            let number = digits
                .parse::<u32>()
                .ok()
                .filter(|n| well_formed && *n <= 65_535);
            Some(number.ok_or("port 1-65535 arası bir sayı olmalı")?)
        }
    };
    Ok(match port {
        Some(port) if port != default_port => format!("{scheme}://{host_part}:{port}"),
        _ => format!("{scheme}://{host_part}"),
    })
}

/// A DNS name or dotted IPv4 address, lower-cased.
fn valid_host(host: &str) -> Result<String, &'static str> {
    let host = host.to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err("host adı boş ya da çok uzun");
    }
    let labels: Vec<&str> = host.split('.').collect();
    for label in &labels {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            return Err("host adı geçersiz (harf, rakam, `-` ve `.`; sonda nokta yok)");
        }
    }
    // an all-numeric last label is an IPv4 address, which must then be a well-formed one
    if labels
        .last()
        .is_some_and(|label| label.bytes().all(|b| b.is_ascii_digit()))
        && host.parse::<Ipv4Addr>().is_err()
    {
        return Err("IPv4 adresi geçersiz");
    }
    Ok(host)
}

/// The request's `Origin` when it is exactly one value that the allowlist contains.
pub fn allowed_origin(headers: &HeaderMap, allowed: &BTreeSet<String>) -> Option<String> {
    if allowed.is_empty() {
        return None;
    }
    let mut values = headers.get_all(header::ORIGIN).iter();
    let (Some(origin), None) = (values.next(), values.next()) else {
        return None;
    };
    let origin = origin.to_str().ok()?;
    allowed.contains(origin).then(|| origin.to_owned())
}

/// Appends `token` to `Vary` unless it is already listed.
fn add_vary(response: &mut Resp, token: &str) {
    let listed = response
        .headers()
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token));
    if !listed {
        if let Ok(value) = HeaderValue::from_str(token) {
            response.headers_mut().append(header::VARY, value);
        }
    }
}

/// CORS headers of an ordinary `/public/*` response (data or error alike): `Vary: Origin` for
/// every response while an allowlist is configured, and the allow/expose pair only for an
/// allowed origin. `Retry-After` is exposed so a page can back off after a `429`. Nothing else
/// is exposed; credentials are never allowed.
pub fn decorate(response: &mut Resp, origin: Option<&str>) {
    add_vary(response, "Origin");
    if let Some(origin) = origin {
        set_header(response, "access-control-allow-origin", origin);
        set_header(response, "access-control-expose-headers", "Retry-After");
    }
}

/// Answer to `OPTIONS /public/*` carrying `Origin` and `Access-Control-Request-Method` while an
/// allowlist exists (`None`: not a preflight, route it normally). Built from the headers alone.
pub fn preflight(headers: &HeaderMap, allowed: &BTreeSet<String>) -> Option<Resp> {
    if allowed.is_empty()
        || !headers.contains_key(header::ORIGIN)
        || !headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        return None;
    }
    let granted = allowed_origin(headers, allowed).filter(|_| permitted(headers));
    let mut response = match &granted {
        Some(origin) => {
            let mut response = empty(204);
            set_header(&mut response, "access-control-allow-origin", origin);
            set_header(&mut response, "access-control-allow-methods", "GET");
            set_header(&mut response, "access-control-max-age", PREFLIGHT_MAX_AGE);
            if let Some(requested) = requested_headers(headers).filter(|r| !r.is_empty()) {
                set_header(
                    &mut response,
                    "access-control-allow-headers",
                    &requested.join(", "),
                );
            }
            response
        }
        // the same fixed 405 an `OPTIONS` already received, without any CORS grant
        None => error_response(405, &[("allow", "GET")]),
    };
    add_vary(&mut response, "Origin");
    add_vary(&mut response, "Access-Control-Request-Method");
    add_vary(&mut response, "Access-Control-Request-Headers");
    Some(response)
}

/// `GET` only, no custom request header, no Private Network Access request.
fn permitted(headers: &HeaderMap) -> bool {
    let methods: Vec<&[u8]> = headers
        .get_all(header::ACCESS_CONTROL_REQUEST_METHOD)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    methods == [b"GET".as_slice()]
        && !headers.contains_key("access-control-request-private-network")
        && requested_headers(headers).is_some()
}

/// The lower-cased, sorted request header names of the preflight, or `None` when one of them
/// is not on the safe list (or the header value is not text).
fn requested_headers(headers: &HeaderMap) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    for value in headers.get_all(header::ACCESS_CONTROL_REQUEST_HEADERS) {
        for name in value.to_str().ok()?.split(',') {
            let name = name.trim().to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            if !SAFE_REQUEST_HEADERS.contains(&name.as_str()) {
                return None;
            }
            names.insert(name);
        }
    }
    Some(names.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_normalized_and_strict() {
        for (input, want) in [
            ("https://site.example", "https://site.example"),
            ("HTTPS://Site.Example", "https://site.example"),
            ("https://site.example:443", "https://site.example"),
            ("http://site.example:80", "http://site.example"),
            ("http://localhost:8000", "http://localhost:8000"),
            ("https://a.b.example:8443", "https://a.b.example:8443"),
            ("http://127.0.0.1:5173", "http://127.0.0.1:5173"),
            ("http://[::1]:3000", "http://[::1]:3000"),
            (
                "https://xn--bcher-kva.example",
                "https://xn--bcher-kva.example",
            ),
        ] {
            assert_eq!(parse_origin(input).as_deref(), Ok(want), "{input}");
        }
        for bad in [
            "",
            "*",
            "https://*.example",
            "*.example",
            "null",
            "site.example",
            "ftp://site.example",
            "file://",
            "https://",
            "https://site.example/",
            "https://site.example/x",
            "https://site.example?x",
            "https://site.example#x",
            "https://user@site.example",
            "https://site.example:",
            "https://site.example:0",
            "https://site.example:65536",
            "https://site.example:080",
            "https://site.example:8o",
            "https://site.example.",
            "https://-site.example",
            "https://site..example",
            "https://sit e.example",
            "https://bücher.example",
            "http://999.1.1.1",
            "http://1.2.3",
            "http://[::1",
            "http://[::1]x",
            "http://[nope]",
            "https://site.example, https://other.example",
        ] {
            assert!(parse_origin(bad).is_err(), "{bad:?}");
        }
        // the refusal never repeats the value
        let message = parse_origin("https://secret-host.example/path").unwrap_err();
        assert!(!message.contains("secret"));
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn list(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn origin_matching_is_exact_and_single() {
        let allowed = list(&["https://site.example"]);
        let ok = headers(&[("origin", "https://site.example")]);
        assert_eq!(
            allowed_origin(&ok, &allowed).as_deref(),
            Some("https://site.example")
        );
        for pairs in [
            vec![("origin", "https://site.example/")],
            vec![("origin", "https://SITE.example")],
            vec![("origin", "http://site.example")],
            vec![("origin", "https://site.example:444")],
            vec![("origin", "null")],
            vec![
                ("origin", "https://site.example"),
                ("origin", "https://site.example"),
            ],
            vec![],
        ] {
            assert_eq!(
                allowed_origin(&headers(&pairs), &allowed),
                None,
                "{pairs:?}"
            );
        }
        assert_eq!(allowed_origin(&ok, &BTreeSet::new()), None);
    }

    #[test]
    fn preflight_needs_origin_method_and_an_allowlist() {
        let allowed = list(&["https://site.example"]);
        let plain = headers(&[("origin", "https://site.example")]);
        assert!(preflight(&plain, &allowed).is_none(), "no request method");
        let full = headers(&[
            ("origin", "https://site.example"),
            ("access-control-request-method", "GET"),
        ]);
        assert!(preflight(&full, &BTreeSet::new()).is_none(), "empty list");
        assert_eq!(preflight(&full, &allowed).unwrap().status(), 204);
    }
}
