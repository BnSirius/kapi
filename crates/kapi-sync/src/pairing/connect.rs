//! K59: the one-line "connection code" the VDS panel shows and the desktop app accepts.
//!
//! `kapi-connect-v1:<base64url JSON>` with exactly `{"u": <origin>, "i": <armored invite>,
//! "f": <owner fingerprint>}`. It is the invite plus the VDS address, nothing else: it holds
//! the same secret code the invite does, so it is shown once and never logged. The origin is
//! `https://host[:port]` (a loopback `http://` origin is accepted for tests and tunnels) with
//! no path, query, fragment or credentials. Every error is the fixed [`PairError::Format`] /
//! [`PairError::Limit`]; nothing echoes input.
use super::{unarmor, ArmorKind, PairError, Result};
use crate::canonical::{decode_b64url, encode_b64url};
use serde_json::{json, Value};

pub const CONNECT_PREFIX: &str = "kapi-connect-v1:";
/// Longest accepted connection code (an invite is well below 4 KiB).
pub const MAX_CONNECT_CHARS: usize = 16 * 1024;
const MAX_ORIGIN_CHARS: usize = 255;

/// What a connection code carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    pub url: String,
    pub invite: String,
    pub owner_fingerprint: String,
}

fn loopback_host(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "[::1]"
}

/// `https://host[:port]`, or `http://` on a loopback host; no path, query, fragment or userinfo.
pub fn valid_origin(url: &str) -> bool {
    if url.is_empty() || url.len() > MAX_ORIGIN_CHARS {
        return false;
    }
    let (https, rest) = match url.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => match url.strip_prefix("http://") {
            Some(rest) => (false, rest),
            None => return false,
        },
    };
    let (host, port): (String, Option<&str>) = if let Some(inner) = rest.strip_prefix('[') {
        let Some((v6, tail)) = inner.split_once(']') else {
            return false;
        };
        if v6.is_empty() || !v6.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return false;
        }
        let port = match tail {
            "" => None,
            _ => match tail.strip_prefix(':') {
                Some(port) => Some(port),
                None => return false,
            },
        };
        (format!("[{v6}]"), port)
    } else {
        let (host, port) = match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        };
        let labels_ok = !host.is_empty()
            && host.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !labels_ok {
            return false;
        }
        (host.to_owned(), port)
    };
    if host.is_empty() {
        return false;
    }
    if let Some(port) = port {
        let digits_ok = !port.is_empty()
            && port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p));
        if !digits_ok {
            return false;
        }
    }
    https || loopback_host(&host)
}

fn fingerprint_ok(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The connection code of an invite. Refuses a bad origin, a text that is not an armored
/// invite, a malformed fingerprint or an oversize result.
pub fn encode_connect(url: &str, invite: &str, owner_fingerprint: &str) -> Result<String> {
    let invite = invite.trim();
    if !valid_origin(url)
        || unarmor(invite, ArmorKind::Invite).is_err()
        || !fingerprint_ok(owner_fingerprint)
    {
        return Err(PairError::Format);
    }
    let document = json!({"u": url, "i": invite, "f": owner_fingerprint});
    let bytes = serde_json::to_vec(&document).map_err(|_| PairError::Format)?;
    let text = format!("{CONNECT_PREFIX}{}", encode_b64url(&bytes));
    if text.len() > MAX_CONNECT_CHARS {
        return Err(PairError::Limit);
    }
    Ok(text)
}

/// Strict inverse of [`encode_connect`]; whitespace anywhere (a copied line that wrapped) is
/// ignored, everything else must match exactly.
pub fn decode_connect(text: &str) -> Result<Connect> {
    if text.len() > MAX_CONNECT_CHARS * 2 {
        return Err(PairError::Limit);
    }
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() > MAX_CONNECT_CHARS {
        return Err(PairError::Limit);
    }
    let payload = compact
        .strip_prefix(CONNECT_PREFIX)
        .ok_or(PairError::Format)?;
    let bytes = decode_b64url(payload).ok_or(PairError::Format)?;
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
        return Err(PairError::Format);
    };
    if map.len() != 3 {
        return Err(PairError::Format);
    }
    let field = |key: &str| -> Result<String> {
        match map.get(key) {
            Some(Value::String(value)) => Ok(value.clone()),
            _ => Err(PairError::Format),
        }
    };
    let (url, invite, owner_fingerprint) = (field("u")?, field("i")?, field("f")?);
    if !valid_origin(&url)
        || unarmor(&invite, ArmorKind::Invite).is_err()
        || !fingerprint_ok(&owner_fingerprint)
    {
        return Err(PairError::Format);
    }
    Ok(Connect {
        url,
        invite,
        owner_fingerprint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::armor;

    fn invite() -> String {
        armor(ArmorKind::Invite, b"synthetic invite bytes")
    }
    const FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn round_trips_and_ignores_wrapping_whitespace() {
        let code = encode_connect("https://vds.example.org:8443", &invite(), FP).unwrap();
        assert!(code.starts_with(CONNECT_PREFIX));
        let wrapped = format!("  {}\n{}  ", &code[..40], &code[40..]);
        for text in [code.as_str(), wrapped.as_str()] {
            let got = decode_connect(text).unwrap();
            assert_eq!(got.url, "https://vds.example.org:8443");
            assert_eq!(got.invite, invite());
            assert_eq!(got.owner_fingerprint, FP);
        }
    }

    #[test]
    fn bad_prefix_payload_and_extra_fields_are_refused() {
        let code = encode_connect("https://vds.example.org", &invite(), FP).unwrap();
        let payload = code.strip_prefix(CONNECT_PREFIX).unwrap();
        assert!(decode_connect(&format!("kapi-connect-v2:{payload}")).is_err());
        assert!(decode_connect(payload).is_err());
        assert!(decode_connect("").is_err());
        assert!(decode_connect(&format!("{CONNECT_PREFIX}!!!")).is_err());
        let extra = json!({"u": "https://a.example", "i": invite(), "f": FP, "x": 1});
        let text = format!(
            "{CONNECT_PREFIX}{}",
            encode_b64url(&serde_json::to_vec(&extra).unwrap())
        );
        assert!(decode_connect(&text).is_err());
    }

    #[test]
    fn origins_are_https_hosts_without_decoration() {
        for good in [
            "https://vds.example.org",
            "https://vds.example.org:8443",
            "https://203.0.113.7:8443",
            "https://[2001:db8::1]:8443",
            "http://127.0.0.1:8765",
            "http://localhost",
            "http://[::1]:1",
        ] {
            assert!(valid_origin(good), "{good}");
        }
        for bad in [
            "",
            "vds.example.org",
            "http://vds.example.org",
            "ftp://vds.example.org",
            "https://",
            "https://vds.example.org/",
            "https://vds.example.org/p",
            "https://vds.example.org?x=1",
            "https://vds.example.org#f",
            "https://user@vds.example.org",
            "https://vds.example.org:",
            "https://vds.example.org:0",
            "https://vds.example.org:99999",
            "https://vds.example.org:80x",
            "https://-a.example",
            "https://a..example",
            "https://a b.example",
            "https://[::1",
            "https://[]:1",
            "http://127.0.0.1.example.org",
        ] {
            assert!(!valid_origin(bad), "{bad}");
        }
        assert!(encode_connect("https://vds.example.org/x", &invite(), FP).is_err());
    }

    #[test]
    fn a_non_invite_or_bad_fingerprint_cannot_be_wrapped() {
        let offer = armor(ArmorKind::Offer, b"x");
        assert!(encode_connect("https://vds.example.org", &offer, FP).is_err());
        assert!(encode_connect("https://vds.example.org", &invite(), "abc").is_err());
        assert!(encode_connect("https://vds.example.org", "kapi-pair1.invite.x", FP).is_err());
    }

    #[test]
    fn oversize_input_is_refused_before_decoding() {
        let big = format!("{CONNECT_PREFIX}{}", "A".repeat(MAX_CONNECT_CHARS + 1));
        assert_eq!(decode_connect(&big), Err(PairError::Limit));
        let huge = "A".repeat(MAX_CONNECT_CHARS * 2 + 1);
        assert_eq!(decode_connect(&huge), Err(PairError::Limit));
    }
}
