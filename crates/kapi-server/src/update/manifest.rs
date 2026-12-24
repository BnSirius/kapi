//! SemVer parsing/comparison, signed manifest verification, and strict UTC time parsing.
use kapi_model::Utc;
use serde_json::Value;
use std::cmp::Ordering;

pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_SIGNATURE_BYTES: usize = 256;
/// A manifest is accepted this long past its `expires` (clock skew between signer and client).
pub const EXPIRY_SKEW_SECONDS: i64 = 3600;
/// The longest validity a manifest may claim (a mis-signed "valid for 100 years" is refused).
pub const MAX_VALIDITY_SECONDS: i64 = 400 * 24 * 3600;
/// Domain separation prefix for update manifest signatures (prevents cross-protocol replay).
pub const SIGNATURE_DOMAIN: &[u8] = b"kapi-update-v2\0";
/// Manifest format. 2 added `issued`, `expires` and `min_version` (B2); nothing shipped with 1.
pub const MANIFEST_SCHEMA: u64 = 2;
const MAX_ARTIFACTS: usize = 16;

// ---------------------------------------------------------------------------------------------
// versions

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    /// `MAJOR.MINOR.PATCH[-pre.release]`; a leading `v` is not accepted, build metadata is ignored.
    pub fn parse(text: &str) -> Option<Self> {
        // Build metadata is ignored for ordering but still ends up in URLs, file names and the
        // command shown to the owner, so it must be plain: dot-separated [0-9A-Za-z-] parts.
        let text = match text.split_once('+') {
            Some((core, build)) => {
                let plain = !build.is_empty()
                    && build.len() <= 32
                    && build.split('.').all(|part| {
                        !part.is_empty()
                            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    });
                if !plain {
                    return None;
                }
                core
            }
            None => text,
        };
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut numbers = core.split('.');
        let mut out = [0u64; 3];
        for slot in &mut out {
            let part = numbers.next()?;
            if part.is_empty()
                || part.len() > 9
                || !part.bytes().all(|b| b.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        if numbers.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(text) => {
                let parts: Vec<String> = text.split('.').map(str::to_owned).collect();
                let valid = |p: &String| {
                    !p.is_empty()
                        && p.len() <= 32
                        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                };
                if !parts.iter().all(valid) {
                    return None;
                }
                parts
            }
        };
        Some(Self { core: out, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // a release is newer than its pre-releases
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => compare_pre(&self.pre, &other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_pre(a: &[String], b: &[String]) -> Ordering {
    let numeric = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    for (x, y) in a.iter().zip(b) {
        let order = match (numeric(x), numeric(y)) {
            (Some(m), Some(n)) => m.cmp(&n),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => x.cmp(y),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

/// `Some(true)` when `latest` is a newer version than `current`; `None` when either is invalid.
pub fn is_newer(latest: &str, current: &str) -> Option<bool> {
    Some(Version::parse(latest)? > Version::parse(current)?)
}

// ---------------------------------------------------------------------------------------------
// signed manifest

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub released: String,
    pub security: bool,
    /// Signing time, unix seconds. Anti-rollback: a client never accepts an older `issued`
    /// than the newest one it has seen.
    pub issued: i64,
    /// End of validity, unix seconds (from RFC 3339 `YYYY-MM-DDTHH:MM:SSZ`).
    pub expires: i64,
    /// Versions below this must update (shown as a security-grade notice); never above `version`.
    pub min_version: String,
    pub notes_url: String,
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateError {
    /// The embedded public key is still the placeholder.
    NoKey,
    /// Offline, timeout, or a non-success answer.
    Fetch,
    TooLarge,
    BadSignature,
    /// Signed, but not a manifest this client understands.
    BadManifest,
    Disabled,
    /// Signed and well-formed, but past `expires` (plus skew): a stale or replayed manifest.
    Expired,
    /// Signed, but older than a manifest this client already accepted (anti-rollback).
    Rollback,
}

impl UpdateError {
    /// The fixed word the status JSON carries.
    pub fn code(self) -> &'static str {
        match self {
            Self::NoKey => "no_key",
            Self::Fetch => "fetch",
            Self::TooLarge => "too_large",
            Self::BadSignature => "signature",
            Self::BadManifest => "manifest",
            Self::Disabled => "disabled",
            Self::Expired => "expired",
            Self::Rollback => "rollback",
        }
    }
}

/// Verifies `signature` (hex text) over exactly `manifest` with `key`, and only then parses it.
pub fn verify_and_parse(
    manifest: &[u8],
    signature: &[u8],
    key: &[u8; 32],
) -> Result<Manifest, UpdateError> {
    if manifest.len() > MAX_MANIFEST_BYTES || signature.len() > MAX_SIGNATURE_BYTES {
        return Err(UpdateError::TooLarge);
    }
    let text = std::str::from_utf8(signature).map_err(|_| UpdateError::BadSignature)?;
    let raw = hex::decode(text.trim()).map_err(|_| UpdateError::BadSignature)?;
    let raw: [u8; 64] = raw.try_into().map_err(|_| UpdateError::BadSignature)?;
    let mut message = Vec::with_capacity(SIGNATURE_DOMAIN.len() + manifest.len());
    message.extend_from_slice(SIGNATURE_DOMAIN);
    message.extend_from_slice(manifest);
    kapi_crypto::verify(key, &message, &raw).map_err(|_| UpdateError::BadSignature)?;
    parse_manifest(manifest).ok_or(UpdateError::BadManifest)
}

pub(super) fn parse_manifest(bytes: &[u8]) -> Option<Manifest> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let map = value.as_object()?;
    if map.get("schema")?.as_u64()? != MANIFEST_SCHEMA {
        return None;
    }
    let version = map.get("version")?.as_str()?;
    let parsed_version = Version::parse(version)?;
    let min_version = map.get("min_version")?.as_str()?;
    if Version::parse(min_version)? > parsed_version {
        return None;
    }
    let issued = map.get("issued")?.as_i64().filter(|t| *t > 0)?;
    let expires = parse_rfc3339_utc(map.get("expires")?.as_str()?)?;
    if expires <= issued || expires - issued > MAX_VALIDITY_SECONDS {
        return None;
    }
    let released = map.get("released")?.as_str()?;
    let date_shape = released.len() == 10
        && released.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !date_shape {
        return None;
    }
    let notes_url = map.get("notes_url")?.as_str()?;
    if !notes_url.starts_with("https://")
        || notes_url.len() > 300
        || notes_url.chars().any(char::is_control)
    {
        return None;
    }
    let mut artifacts = Vec::new();
    for item in map.get("artifacts")?.as_array()? {
        let item = item.as_object()?;
        let name = item.get("name")?.as_str()?;
        let sha256 = item.get("sha256")?.as_str()?;
        let size = item.get("size")?.as_u64()?;
        let name_ok = !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            && !name.starts_with('.');
        let hash_ok = sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !name_ok || !hash_ok {
            return None;
        }
        artifacts.push(Artifact {
            name: name.to_owned(),
            sha256: sha256.to_owned(),
            size,
        });
        if artifacts.len() > MAX_ARTIFACTS {
            return None;
        }
    }
    Some(Manifest {
        version: version.to_owned(),
        released: released.to_owned(),
        security: map.get("security")?.as_bool()?,
        issued,
        expires,
        min_version: min_version.to_owned(),
        notes_url: notes_url.to_owned(),
        artifacts,
    })
}

impl Manifest {
    /// `expires` back in the signed text form (for the cache file).
    pub(super) fn expires_text(&self) -> String {
        let fallback = if self.expires < 0 { Utc::MIN } else { Utc::MAX };
        let utc = Utc::from_micros(self.expires.saturating_mul(1_000_000)).unwrap_or(fallback);
        utc.json()
    }

    /// The installed version is below the signed minimum: this update is not optional.
    pub fn required_for(&self, current: &str) -> bool {
        is_newer(&self.min_version, current) == Some(true)
    }
}

/// Strict `YYYY-MM-DDTHH:MM:SSZ` (UTC only, no offsets, no fractions) to unix seconds.
fn parse_rfc3339_utc(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let secs = Utc::parse(text).ok()?.micros() / 1_000_000;
    (secs >= 0).then_some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parses_strictly_and_round_trips() {
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_utc("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_rfc3339_utc("2026-12-01T12:34:56Z"),
            Some(1_796_128_496)
        );
        for bad in [
            "1969-12-31T23:59:59Z",
            "2026-12-01",
            "2026-12-01T12:34:56",
            "2026-12-01T12:34:56+00:00",
            "2026-12-01T12:34:56.5Z",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-12-01 12:34:56Z",
            "2026-12-01T24:00:00Z",
            "2026-12-01t12:34:56z",
            "+026-12-01T12:34:56Z",
        ] {
            assert_eq!(parse_rfc3339_utc(bad), None, "{bad}");
        }
        assert!(parse_rfc3339_utc("2028-02-29T00:00:00Z").is_some());
        for text in [
            "2026-12-01T12:34:56Z",
            "2028-02-29T23:59:59Z",
            "1999-01-01T00:00:00Z",
        ] {
            let manifest = Manifest {
                version: "1.0.0".into(),
                released: "2026-12-01".into(),
                security: false,
                issued: 1,
                expires: parse_rfc3339_utc(text).unwrap(),
                min_version: "0.0.0".into(),
                notes_url: "https://x".into(),
                artifacts: Vec::new(),
            };
            assert_eq!(manifest.expires_text(), text);
        }
    }
}
