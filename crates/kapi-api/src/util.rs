//! Small shared helpers: response builders, ASCII number parsing (G7), query and
//! cookie parsing, HMAC-SHA256 and unpadded base64url.
use axum::body::Body;
use axum::http::{header, HeaderName, HeaderValue, Response, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub type Resp = Response<Body>;

/// `_DETAILS`: the fixed Turkish text per status (never raw error text).
pub fn detail(status: u16) -> &'static str {
    match status {
        400 | 422 => "geçersiz istek",
        401 => "yetkisiz erişim",
        403 => "erişim reddedildi",
        404 => "bulunamadı",
        405 => "yöntem desteklenmiyor",
        409 => "işlem çakışması",
        413 => "istek çok büyük",
        429 => "çok fazla deneme",
        503 => "kapi kilitli",
        _ => "işlem tamamlanamadı",
    }
}

pub fn set_header(response: &mut Resp, name: &str, value: &str) {
    if let (Ok(name), Ok(value)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        response.headers_mut().insert(name, value);
    }
}

fn status_of(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// A response with an `application/json` body (compact, UTF-8, no escaping of non-ASCII).
pub fn json_response(status: u16, value: &Value) -> Resp {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"null".to_vec());
    raw_json(status, bytes)
}

pub fn raw_json(status: u16, bytes: Vec<u8>) -> Resp {
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status_of(status);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Body-less response (`204`): no `Content-Type`.
pub fn empty(status: u16) -> Resp {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status_of(status);
    response
}

/// `{"detail": <fixed text for the status>, "code": <generic code>}` plus optional extra headers.
pub fn error_response(status: u16, extra: &[(&str, &str)]) -> Resp {
    let mut response = json_response(
        status,
        &json!({ "detail": detail(status), "code": crate::codes::for_status(status) }),
    );
    for (name, value) in extra {
        set_header(&mut response, name, value);
    }
    response
}

/// The reference `int(text)` restricted to ASCII `[+]?[0-9]+` (decision G7). Saturates instead of
/// overflowing: every caller range-checks, so an enormous value is simply out of range.
pub fn ascii_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('+').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: i64 = 0;
    for b in digits.bytes() {
        value = value.saturating_mul(10).saturating_add(i64::from(b - b'0'));
    }
    Some(value)
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `urllib.parse.unquote` semantics: bad escapes stay literal, invalid UTF-8 → U+FFFD.
pub fn percent_decode(text: &str, plus_is_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len()
                && hex_value(bytes[i + 1]).is_some()
                && hex_value(bytes[i + 2]).is_some() =>
            {
                let high = hex_value(bytes[i + 1]).unwrap_or(0);
                let low = hex_value(bytes[i + 2]).unwrap_or(0);
                out.push(high * 16 + low);
                i += 3;
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.quote(text, safe="")`.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Query parameters: blank values kept, a repeated name reads as its **last** value.
#[derive(Debug, Default, Clone)]
pub struct Query(pub Vec<(String, String)>);

impl Query {
    pub fn parse(raw: &str) -> Self {
        let mut items = Vec::new();
        for pair in raw.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            items.push((percent_decode(name, true), percent_decode(value, true)));
        }
        Self(items)
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
    /// Query names a route understands; anything else is a 400 (typos must not pass silently).
    pub fn only(&self, allowed: &[&str]) -> Result<(), crate::http::Fail> {
        if self
            .0
            .iter()
            .all(|(name, _)| allowed.contains(&name.as_str()))
        {
            Ok(())
        } else {
            Err(crate::http::Fail::query_invalid())
        }
    }
}

/// First `Cookie` header, standard cookie-parser rules (last duplicate name wins).
pub fn parse_cookies(header_value: Option<&str>) -> Vec<(String, String)> {
    let mut jar: Vec<(String, String)> = Vec::new();
    for chunk in header_value.unwrap_or("").split(';') {
        let (key, value) = match chunk.split_once('=') {
            Some((key, value)) => (key.trim(), value.trim()),
            None => ("", chunk.trim()),
        };
        if key.is_empty() && value.is_empty() {
            continue;
        }
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        jar.retain(|(existing, _)| existing != key);
        jar.push((key.to_owned(), value.to_owned()));
    }
    jar
}

pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 32 random bytes as 43 unpadded base64url characters (`secrets.token_urlsafe(32)`).
pub fn token_urlsafe() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).ok()?;
    Some(b64url(&bytes))
}

/// Constant-time equality on arbitrary byte strings (length may leak, as in the reference).
pub fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Latin-1 decoding, as HTTP servers present header values.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_integers_are_strict() {
        assert_eq!(ascii_int("50"), Some(50));
        assert_eq!(ascii_int("+7"), Some(7));
        assert_eq!(ascii_int("007"), Some(7));
        for bad in ["", " 5", "5 ", "5_0", "-5", "٥", "+", "1.5", "0x10"] {
            assert_eq!(ascii_int(bad), None, "{bad:?}");
        }
        assert_eq!(ascii_int("99999999999999999999999"), Some(i64::MAX));
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        let tag = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            hex::encode(tag),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        let long = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex::encode(long),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn query_and_percent_rules() {
        let query = Query::parse("a=1&b=%C3%A7&a=2&c=&d=x+y&bad=%zz");
        assert_eq!(query.get("a"), Some("2"));
        assert_eq!(query.get("b"), Some("ç"));
        assert_eq!(query.get("c"), Some(""));
        assert_eq!(query.get("d"), Some("x y"));
        assert_eq!(query.get("bad"), Some("%zz"));
        assert_eq!(query.get("missing"), None);
        assert_eq!(percent_encode("a/b ç"), "a%2Fb%20%C3%A7");
    }

    #[test]
    fn cookie_parsing_follows_standard_parsing() {
        let jar = parse_cookies(Some("a=1; kapi_session=abc ;b=\"q\"; a=2"));
        let get = |k: &str| jar.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("kapi_session"), Some("abc"));
        assert_eq!(get("b"), Some("q"));
        assert_eq!(get("a"), Some("2"));
    }
}
