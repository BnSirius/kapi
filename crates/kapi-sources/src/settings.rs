//! Source settings: the validated, secret-free JSON shape stored under `source:<name>`
//! plus transient secret inputs (Python Pydantic `strict` + `extra="forbid"` models).
use crate::error::{RunnerError, RunnerResult};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;

/// Validated settings. `values` is exactly Python `model_dump(mode="json")` (secrets are
/// `exclude=True`); `secrets` carries `SecretStr` inputs until `configure` persists them.
#[derive(Clone, Default)]
pub struct Settings {
    pub values: Map<String, Value>,
    pub secrets: BTreeMap<String, String>,
}
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Settings({} values, secrets: {:?})",
            self.values.len(),
            self.secrets.keys().collect::<Vec<_>>()
        )
    }
}
impl PartialEq for Settings {
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values && self.secrets == other.secrets
    }
}
impl Settings {
    pub fn enabled(&self) -> bool {
        self.values.get("enabled").and_then(Value::as_bool) == Some(true)
    }
    pub fn str(&self, key: &str) -> &str {
        self.values.get(key).and_then(Value::as_str).unwrap_or("")
    }
    pub fn opt_str(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }
    pub fn int(&self, key: &str) -> i64 {
        self.values.get(key).and_then(Value::as_i64).unwrap_or(0)
    }
    pub fn bool(&self, key: &str) -> bool {
        self.values.get(key).and_then(Value::as_bool) == Some(true)
    }
    pub fn strings(&self, key: &str) -> Vec<String> {
        self.values
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn set_int(&mut self, key: &str, value: i64) {
        self.values.insert(key.to_owned(), Value::from(value));
    }
    /// Python `getattr(settings, "poll_seconds", 5)`.
    pub fn poll_seconds(&self) -> u64 {
        self.values
            .get("poll_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(5)
    }
}

pub(crate) fn err(message: &str) -> RunnerError {
    RunnerError::value(message)
}

/// Strict field extraction over the merged settings object.
pub(crate) struct Fields {
    map: Map<String, Value>,
}
impl Fields {
    /// Reject unknown keys (`extra="forbid"`).
    pub fn new(map: Map<String, Value>, known: &[&str]) -> RunnerResult<Self> {
        if map.keys().any(|k| !known.contains(&k.as_str())) {
            return Err(err("Geçersiz kaynak ayarı"));
        }
        Ok(Self { map })
    }
    /// The raw value of `key`, `None` when absent.
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }
    pub fn boolean(&self, key: &str, default: bool) -> RunnerResult<bool> {
        match self.map.get(key) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
    pub fn integer(&self, key: &str, default: i64, min: i64, max: i64) -> RunnerResult<i64> {
        match self.map.get(key) {
            None => Ok(default),
            Some(Value::Number(n)) => match n.as_i64() {
                Some(v) if (min..=max).contains(&v) => Ok(v),
                _ => Err(err("Geçersiz kaynak ayarı")),
            },
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
    pub fn string(&self, key: &str, default: &str, max_chars: usize) -> RunnerResult<String> {
        match self.map.get(key) {
            None => Ok(default.to_owned()),
            Some(Value::String(s)) if s.chars().count() <= max_chars => Ok(s.clone()),
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
    pub fn optional_string(&self, key: &str) -> RunnerResult<Option<String>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
    pub fn string_list(&self, key: &str) -> RunnerResult<Option<Vec<String>>> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .map(Some)
                .ok_or_else(|| err("Geçersiz kaynak ayarı")),
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
    /// A `SecretStr | None` field given as a string (or `null`).
    pub fn secret(&self, key: &str) -> RunnerResult<Option<String>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(err("Geçersiz kaynak ayarı")),
        }
    }
}

// ---- URL parsing (Python `urllib.parse.urlsplit` semantics, only what validators use) ---

/// `urlsplit` result for the pieces the loopback validators inspect.
pub(crate) struct Split {
    pub scheme: String,
    pub hostname: Option<String>,
    pub has_userinfo: bool,
    pub port: Option<u32>,
    pub path: String,
    pub query: bool,
    pub fragment: bool,
}

/// `None` when `urlsplit(...).port` would raise `ValueError` or the authority is malformed.
pub(crate) fn urlsplit(value: &str) -> Option<Split> {
    // Python 3.12 strips leading C0/space and removes tab/CR/LF anywhere.
    let cleaned: String = value
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let (scheme, rest) = match cleaned.split_once(':') {
        Some((s, r))
            if !s.is_empty()
                && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            (s.to_ascii_lowercase(), r.to_owned())
        }
        _ => (String::new(), cleaned.clone()),
    };
    let (netloc, remainder) = match rest.strip_prefix("//") {
        Some(after) => {
            let end = after.find(['/', '?', '#']).unwrap_or(after.len());
            (Some(after[..end].to_owned()), after[end..].to_owned())
        }
        None => (None, rest),
    };
    let (remainder, fragment) = match remainder.split_once('#') {
        Some((a, _)) => (a.to_owned(), true),
        None => (remainder, false),
    };
    let (path, query) = match remainder.split_once('?') {
        Some((a, _)) => (a.to_owned(), true),
        None => (remainder, false),
    };
    let mut split = Split {
        scheme,
        hostname: None,
        has_userinfo: false,
        port: None,
        path,
        query,
        fragment,
    };
    if let Some(netloc) = netloc {
        let (userinfo, hostinfo) = match netloc.rsplit_once('@') {
            Some((_, h)) => (true, h.to_owned()),
            None => (false, netloc.clone()),
        };
        split.has_userinfo = userinfo;
        let (host, port_text) = if let Some(open) = hostinfo.strip_prefix('[') {
            let (inside, after) = open.split_once(']')?;
            let port = match after {
                "" => None,
                a => Some(a.strip_prefix(':')?.to_owned()),
            };
            (inside.to_owned(), port)
        } else {
            match hostinfo.split_once(':') {
                Some((h, p)) => (h.to_owned(), Some(p.to_owned())),
                None => (hostinfo.clone(), None),
            }
        };
        if let Some(port) = port_text.filter(|p| !p.is_empty()) {
            if !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number: u32 = port.parse().ok()?;
            if number > 65535 {
                return None;
            }
            split.port = Some(number);
        }
        if !host.is_empty() {
            split.hostname = Some(host.to_lowercase());
        }
    }
    Some(split)
}

/// Python `ipaddress.ip_address(text).is_loopback`; `None` when not an IP literal.
pub(crate) fn loopback_ip(text: &str) -> Option<bool> {
    use std::net::IpAddr;
    let ip: IpAddr = text.parse().ok()?;
    Some(ip.is_loopback())
}

/// ActivityWatch `base_url` validator.
pub(crate) fn aw_base_url(value: &str) -> RunnerResult<String> {
    let bad = || err("AW adresi yalnız loopback olmalı");
    let url = urlsplit(value).ok_or_else(bad)?;
    let host = url.hostname.clone().ok_or_else(bad)?;
    if !["http", "https"].contains(&url.scheme.as_str())
        || url.has_userinfo
        || !["", "/"].contains(&url.path.as_str())
        || url.query
        || url.fragment
        || url.port == Some(0)
    {
        return Err(bad());
    }
    if host == "localhost" {
        return Ok(match url.port {
            Some(p) => format!("{}://127.0.0.1:{p}", url.scheme),
            None => format!("{}://127.0.0.1", url.scheme),
        });
    }
    match loopback_ip(&host) {
        Some(true) => Ok(value.trim_end_matches('/').to_owned()),
        _ => Err(bad()),
    }
}

/// Super Productivity `base_url` validator.
pub(crate) fn sp_base_url(value: &str) -> RunnerResult<String> {
    let bad = || err("Geçersiz yerel adres");
    let url = urlsplit(value).ok_or_else(bad)?;
    let host = url.hostname.clone().ok_or_else(bad)?;
    if url.scheme != "http"
        || !["localhost", "127.0.0.1", "::1"].contains(&host.as_str())
        || url.has_userinfo
        || !["", "/"].contains(&url.path.as_str())
        || url.query
        || url.fragment
        || value.contains('?')
        || value.contains('#')
        || url.port == Some(0)
    {
        return Err(bad());
    }
    let host = if host == "::1" { "[::1]" } else { "127.0.0.1" };
    Ok(match url.port {
        None => format!("http://{host}"),
        Some(p) => format!("http://{host}:{p}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aw_url_rules() {
        assert_eq!(
            aw_base_url("http://localhost:5600").unwrap(),
            "http://127.0.0.1:5600"
        );
        assert_eq!(
            aw_base_url("http://127.0.0.1:5600/").unwrap(),
            "http://127.0.0.1:5600"
        );
        assert_eq!(aw_base_url("https://[::1]:9").unwrap(), "https://[::1]:9");
        for bad in [
            "http://example.com",
            "http://10.0.0.1:5600",
            "ftp://127.0.0.1",
            "http://user@127.0.0.1",
            "http://127.0.0.1/api",
            "http://127.0.0.1?x=1",
            "http://127.0.0.1#f",
            "http://127.0.0.1:99999",
            "http://127.0.0.1:abc",
            "http://",
            "127.0.0.1:5600",
            "http://0.0.0.0:5600",
            "http://127.1:5600",
        ] {
            assert!(aw_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sp_url_rules() {
        assert_eq!(
            sp_base_url("http://localhost:3876").unwrap(),
            "http://127.0.0.1:3876"
        );
        assert_eq!(
            sp_base_url("http://[::1]:3876/").unwrap(),
            "http://[::1]:3876"
        );
        assert_eq!(sp_base_url("http://127.0.0.1").unwrap(), "http://127.0.0.1");
        for bad in [
            "https://127.0.0.1:3876",
            "http://192.168.1.2:3876",
            "http://127.0.0.2:3876",
            "http://localhost.evil.example:3876",
            "http://127.0.0.1:3876/tasks",
            "http://127.0.0.1:3876?x",
            "http://a@127.0.0.1",
        ] {
            assert!(sp_base_url(bad).is_err(), "{bad}");
        }
    }
}
