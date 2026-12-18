//! 7.6: the paired VDS's origin, as the tray and the shell agree on it. Pure and dependency-free.
//!
//! The VDS panel window (shell) and the tray entry that opens it both rest on one rule: only a
//! plain `https://<dns-name>[:port]` origin is ever accepted. Decisions:
//!
//! - `https` only (no http, no other scheme), no userinfo, no backslash, `%`, whitespace or
//!   control characters anywhere.
//! - The host is a DNS name with at least two labels, ASCII only: letters, digits and `-`, no
//!   empty label, no trailing dot, labels of at most 63 characters, whole name at most 253.
//!   Internationalized names are accepted only in their punycode form (`xn--...`); a name with
//!   non-ASCII characters is rejected instead of being converted here. Upper case is lowered.
//! - **IP literals (IPv4, IPv6) and `localhost` are rejected**: a public certificate for the VDS
//!   is the point of the https-only rule, and a bare address would turn the window into a way to
//!   reach other machines on the local network. An all-numeric last label is rejected as well
//!   (it would be read as an IPv4 address by URL parsers).
//! - Port: 1-65535 in plain decimal (no sign, no leading zero); `:443` is dropped so equal
//!   origins have one spelling.
//! - [`VdsOrigin::from_origin`] (strict) takes nothing but the origin, optionally a single `/`.
//!   [`VdsOrigin::from_url`] (lenient) takes any `https://` URL of the VDS (such as a sync
//!   endpoint) and keeps only its origin; query and fragment are ignored there.

use std::fmt;

/// The path of the VDS management panel on the origin.
pub const PANEL_PATH: &str = "/panel/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VdsOrigin {
    host: String,
    port: Option<u16>,
}

fn clean(text: &str) -> bool {
    text.is_ascii()
        && !text
            .chars()
            .any(|c| c.is_ascii_control() || c == ' ' || c == '\\' || c == '%')
}

fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let well_formed = labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    // "1.2.3.4", "1.2.3.04", "1.2.3.0x4": the last label decides how URL parsers read a name.
    let last = labels[labels.len() - 1];
    let numeric_tail = last.bytes().all(|b| b.is_ascii_digit())
        || (last.starts_with("0x") || last.starts_with("0X"));
    well_formed && !numeric_tail && host != "localhost"
}

impl VdsOrigin {
    fn parse(text: &str, strict: bool) -> Result<Self, &'static str> {
        if !clean(text) {
            return Err("adres geçersiz karakter içeriyor");
        }
        let rest = match text.get(..8) {
            Some(scheme) if scheme.eq_ignore_ascii_case("https://") => &text[8..],
            _ => return Err("yalnız https:// adresi kabul edilir"),
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if strict && !(tail.is_empty() || tail == "/") {
            return Err("adres yol, sorgu veya parça içeremez");
        }
        if authority.contains('@') {
            return Err("adres kullanıcı bilgisi içeremez");
        }
        if authority.starts_with('[') {
            return Err("IP adresi kabul edilmez");
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => {
                let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
                let plain = !port.starts_with('0') && port.len() <= 5;
                let value = port.parse::<u16>().ok().filter(|p| *p != 0);
                match (digits && plain, value) {
                    (true, Some(p)) => (host, Some(p)),
                    _ => return Err("port 1-65535 arasında olmalı"),
                }
            }
            None => (authority, None),
        };
        let host = host.to_ascii_lowercase();
        if !valid_host(&host) {
            return Err("host geçerli bir alan adı olmalı (IP adresi ve localhost kabul edilmez)");
        }
        Ok(Self {
            host,
            port: port.filter(|p| *p != 443),
        })
    }

    /// Strict: the text is exactly an origin.
    pub fn from_origin(text: &str) -> Result<Self, &'static str> {
        Self::parse(text, true)
    }

    /// Lenient: any `https://` URL of the VDS; only its origin is kept.
    pub fn from_url(text: &str) -> Result<Self, &'static str> {
        Self::parse(text, false)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `None` for the default port 443.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// `https://host[:port]`, no trailing slash.
    pub fn as_origin(&self) -> String {
        match self.port {
            Some(port) => format!("https://{}:{port}", self.host),
            None => format!("https://{}", self.host),
        }
    }

    /// The page the VDS window opens: `https://host[:port]/panel/`.
    pub fn panel_url(&self) -> String {
        format!("{}{PANEL_PATH}", self.as_origin())
    }

    /// `host` or `host:port`, as shown in the window title.
    pub fn display(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }
}

impl fmt::Display for VdsOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_origin())
    }
}

/// Path of the one-click login page of the VDS panel (K36).
pub const GRANT_LOGIN_PATH: &str = "/panel/grant-login";

/// K36: the URL the core returned for a one-click login, accepted only when it is exactly
/// `<origin>/panel/grant-login?code=<code>` of the paired origin (`origin`), with a plain
/// base64url code and nothing else (no userinfo, fragment, extra parameter or other path).
/// Anything else is `None` and the tray opens the plain panel instead. Pure; the code is never
/// echoed in a message.
pub fn grant_login_url(origin: &VdsOrigin, url: &str) -> Option<String> {
    if !clean(url) {
        return None;
    }
    let code = url
        .strip_prefix(&origin.as_origin())?
        .strip_prefix(GRANT_LOGIN_PATH)?
        .strip_prefix("?code=")?;
    let plain = (16..=256).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    plain.then(|| url.to_owned())
}

/// The origin a window target belongs to: the text is either a plain origin (the panel opens) or
/// a one-click login URL ([`grant_login_url`] shape). `None` for anything else.
pub fn target_origin(text: &str) -> Option<VdsOrigin> {
    if let Ok(origin) = VdsOrigin::from_origin(text) {
        return Some(origin);
    }
    let origin = VdsOrigin::from_url(text).ok()?;
    grant_login_url(&origin, text).map(|_| origin)
}

/// Window title of the local panel/app window.
pub const LOCAL_TITLE: &str = "kapi — Yerel panel";

/// Window title of the VDS panel window; the host is always visible so the two are never mixed up.
pub fn vds_title(origin: &VdsOrigin) -> String {
    format!("kapi — VDS paneli ({})", origin.display())
}

/// Maps the local core's answer about the paired VDS (`{"origin": "https://..." | null}`).
/// `None`: no VDS paired, or an origin the rules above reject (then there is no menu entry).
/// Returns `Err` for a body that is not that shape (callers keep what they knew).
pub fn map_vds_origin(payload: &serde_json::Value) -> Result<Option<VdsOrigin>, &'static str> {
    // `GET /v1/vds`: only a finished pairing (`mode == "vds"`) offers the window.
    if payload.get("mode").is_some_and(|mode| mode != "vds") {
        return Ok(None);
    }
    match payload.get("origin") {
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(VdsOrigin::from_url(text).ok()),
        _ => Err("anlaşılmadı"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(text: &str) -> VdsOrigin {
        VdsOrigin::from_origin(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn only_the_exact_one_click_url_of_the_paired_origin_is_accepted() {
        let origin = ok("https://vds.example.com:8443");
        let code = "A".repeat(43);
        let good = format!("https://vds.example.com:8443/panel/grant-login?code={code}");
        assert_eq!(grant_login_url(&origin, &good), Some(good.clone()));
        assert_eq!(target_origin(&good), Some(origin.clone()));
        assert_eq!(
            target_origin("https://vds.example.com:8443"),
            Some(origin.clone())
        );
        for bad in [
            format!("https://vds.example.com/panel/grant-login?code={code}"),
            format!("https://other.example.com:8443/panel/grant-login?code={code}"),
            format!("http://vds.example.com:8443/panel/grant-login?code={code}"),
            format!("https://u@vds.example.com:8443/panel/grant-login?code={code}"),
            format!("https://vds.example.com:8443/panel/grant-login?code={code}&x=1"),
            format!("https://vds.example.com:8443/panel/grant-login?code={code}#f"),
            format!("https://vds.example.com:8443/panel/other?code={code}"),
            format!("https://vds.example.com:8443/panel/grant-login?code={code}/"),
            format!("https://vds.example.com:8443/panel/grant-login?code=%41{code}"),
            "https://vds.example.com:8443/panel/grant-login?code=short".to_owned(),
            "https://vds.example.com:8443/panel/grant-login".to_owned(),
            "https://vds.example.com:8443/panel/".to_owned(),
        ] {
            assert_eq!(grant_login_url(&origin, &bad), None, "{bad}");
            if bad.contains("vds.example.com:8443") {
                assert!(target_origin(&bad).is_none(), "{bad}");
            }
        }
    }

    #[test]
    fn plain_https_names_are_normalized() {
        assert_eq!(
            ok("https://vds.example.com").as_origin(),
            "https://vds.example.com"
        );
        assert_eq!(
            ok("https://VDS.Example.COM/").as_origin(),
            "https://vds.example.com"
        );
        assert_eq!(
            ok("HTTPS://vds.example.com:443").as_origin(),
            "https://vds.example.com"
        );
        assert_eq!(ok("https://vds.example.com:8443").port(), Some(8443));
        assert_eq!(
            ok("https://a-b.example.org").panel_url(),
            "https://a-b.example.org/panel/"
        );
        // punycode is accepted as written
        assert_eq!(
            ok("https://xn--bcher-kva.example").host(),
            "xn--bcher-kva.example"
        );
    }

    #[test]
    fn strict_origin_rejects_everything_else() {
        for bad in [
            "http://vds.example.com",
            "ftp://vds.example.com",
            "vds.example.com",
            "//vds.example.com",
            "https://",
            "https://user@vds.example.com",
            "https://user:pw@vds.example.com",
            "https://vds.example.com/panel",
            "https://vds.example.com/?x=1",
            "https://vds.example.com#x",
            "https://vds.example.com?x",
            "https://vds.example.com:0",
            "https://vds.example.com:65536",
            "https://vds.example.com:080",
            "https://vds.example.com:+80",
            "https://vds.example.com:",
            "https://vds.example.com.",
            "https://-a.example.com",
            "https://a..example.com",
            "https://exa mple.com",
            "https://vds.example.com\\@evil.example",
            "https://vds.example.com%2e",
            "https://vds.example.com\n",
            "https://bücher.example",
            "https://localhost",
            "https://intranet",
        ] {
            assert!(VdsOrigin::from_origin(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn ip_literals_are_rejected_in_every_spelling() {
        for bad in [
            "https://127.0.0.1",
            "https://10.0.0.5:8443",
            "https://192.168.1.1",
            "https://1.2.3.04",
            "https://0x7f.0.0.1",
            "https://2130706433",
            "https://[::1]",
            "https://[2001:db8::1]:8443",
            "https://localhost:8443",
            "https://LOCALHOST",
        ] {
            assert!(VdsOrigin::from_origin(bad).is_err(), "{bad:?} accepted");
            assert!(VdsOrigin::from_url(bad).is_err(), "{bad:?} accepted (url)");
        }
    }

    #[test]
    fn lenient_url_keeps_only_the_origin() {
        let o = VdsOrigin::from_url("https://Vds.Example.com:9000/sync/v1?x=1#y").unwrap();
        assert_eq!(o.as_origin(), "https://vds.example.com:9000");
        // userinfo and http stay rejected even there
        assert!(VdsOrigin::from_url("https://u@vds.example.com/sync").is_err());
        assert!(VdsOrigin::from_url("http://vds.example.com/sync").is_err());
        assert!(VdsOrigin::from_url("https://vds.example.com/a\\b").is_err());
    }

    #[test]
    fn titles_separate_local_and_vds_windows() {
        assert_eq!(LOCAL_TITLE, "kapi — Yerel panel");
        assert_eq!(
            vds_title(&ok("https://vds.example.com")),
            "kapi — VDS paneli (vds.example.com)"
        );
        assert_eq!(
            vds_title(&ok("https://vds.example.com:8443")),
            "kapi — VDS paneli (vds.example.com:8443)"
        );
    }

    #[test]
    fn core_answer_maps_to_an_origin_or_nothing() {
        let got = map_vds_origin(&json!({"origin": "https://vds.example.com/sync"})).unwrap();
        assert_eq!(got.unwrap().as_origin(), "https://vds.example.com");
        assert_eq!(map_vds_origin(&json!({"origin": null})), Ok(None));
        // an origin the rules reject: no entry, not an error
        assert_eq!(
            map_vds_origin(&json!({"origin": "http://vds.example.com"})),
            Ok(None)
        );
        assert_eq!(
            map_vds_origin(&json!({"origin": "https://10.0.0.1"})),
            Ok(None)
        );
        assert!(map_vds_origin(&json!({})).is_err());
        assert!(map_vds_origin(&json!({"origin": 5})).is_err());
        // The real `GET /v1/vds` reply: only a finished pairing offers the window.
        let vds = map_vds_origin(&json!({"mode": "vds", "origin": "https://vds.example.com"}));
        assert_eq!(vds.unwrap().unwrap().as_origin(), "https://vds.example.com");
        for mode in ["local", "pairing"] {
            let reply = json!({"mode": mode, "origin": "https://vds.example.com"});
            assert_eq!(map_vds_origin(&reply), Ok(None), "{mode}");
        }
    }
}
