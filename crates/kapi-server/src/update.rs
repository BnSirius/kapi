//! 7.5a: the automatic update check (K28, docs/PAKETLEME.md).
//!
//! The release workflow publishes `latest.json` and `latest.json.sig` (a detached Ed25519
//! signature over the exact bytes of `latest.json`, hex text) next to every release. This module
//! fetches both from the public repository's "latest" download URL, **verifies the signature
//! before it parses a single byte**, compares versions and caches the result in
//! `<data-dir>/update.json` (non-secret, mode 0600). Nothing here installs anything except the
//! tarball case of [`Updater::apply`]; for AUR, .deb and .rpm the answer is only a command to
//! show, the package manager is never run.
//!
//! Every network access goes through [`Fetcher`] so tests (and nothing else) can inject bytes.
//! What the request reveals: the client's IP address and the fixed `kapi/<version>` user agent
//! (to GitHub); no vault data, no identifier. See docs/PAKETLEME.md.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The release signing public key (Ed25519, hex). **Placeholder** (all zeros) until the owner
/// runs `scripts/update-key.py generate` once and pastes the printed key here (docs/PAKETLEME.md).
/// While it is the placeholder no update is ever reported and a warning is logged.
pub const PUBLIC_KEY_HEX: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Where the signed files live (the repository is public; "latest" redirects to the newest release).
pub const LATEST_BASE: &str = "https://github.com/BnSirius/kapi/releases/latest/download";
/// Release assets by tag (used by `apply`, which pins the version it verified).
pub const TAG_BASE: &str = "https://github.com/BnSirius/kapi/releases/download";
pub const MANIFEST_FILE: &str = "latest.json";
pub const SIGNATURE_FILE: &str = "latest.json.sig";

pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_SIGNATURE_BYTES: usize = 256;
/// Upper bound of a release tarball (the real one is a few MiB).
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
/// A manifest is accepted this long past its `expires` (clock skew between signer and client).
pub const EXPIRY_SKEW_SECONDS: i64 = 3600;
/// The longest validity a manifest may claim (a mis-signed "valid for 100 years" is refused).
pub const MAX_VALIDITY_SECONDS: i64 = 400 * 24 * 3600;
/// Manifest format. 2 added `issued`, `expires` and `min_version` (B2); nothing shipped with 1.
pub const MANIFEST_SCHEMA: u64 = 2;
const MAX_ARTIFACTS: usize = 16;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(300);

/// Default interval between automatic checks, plus up to [`JITTER_SECONDS`] of random delay.
pub const INTERVAL_SECONDS: i64 = 24 * 3600;
pub const JITTER_SECONDS: u64 = 2 * 3600;
/// After a failed check (offline, GitHub down) the next try comes sooner.
pub const RETRY_SECONDS: i64 = 3600;

pub const STATE_FILE: &str = "update.json";
/// Name of the packaging marker (a file holding `aur|deb|rpm|appimage|tarball|docker`).
pub const MARKER_FILE: &str = "package-type";
/// Where packages install the helper programs (`kapi-app`, the marker).
pub const DEFAULT_LIBEXEC: &str = "/usr/lib/kapi";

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
    kapi_crypto::verify(key, manifest, &raw).map_err(|_| UpdateError::BadSignature)?;
    parse_manifest(manifest).ok_or(UpdateError::BadManifest)
}

fn parse_manifest(bytes: &[u8]) -> Option<Manifest> {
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
    fn expires_text(&self) -> String {
        let days = self.expires.div_euclid(86_400);
        let rest = self.expires.rem_euclid(86_400);
        // civil from days (inverse of the parser)
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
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
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = &text[from..to];
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if year < 1970 || day < 1 || day > month_days || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // days from civil (proleptic Gregorian), epoch 1970-01-01
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

// ---------------------------------------------------------------------------------------------
// package type

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    Aur,
    Deb,
    Rpm,
    AppImage,
    Tarball,
    Docker,
    Unknown,
}

impl PackageKind {
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "aur" => Self::Aur,
            "deb" => Self::Deb,
            "rpm" => Self::Rpm,
            "appimage" => Self::AppImage,
            "tarball" => Self::Tarball,
            "docker" => Self::Docker,
            _ => Self::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Aur => "aur",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::AppImage => "appimage",
            Self::Tarball => "tarball",
            Self::Docker => "docker",
            Self::Unknown => "unknown",
        }
    }
}

/// The first readable marker among `candidates` decides; none (or an unknown word): `Unknown`.
pub fn detect_package(candidates: &[PathBuf]) -> PackageKind {
    use std::io::Read;
    for path in candidates {
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut text = String::new();
        if file.take(64).read_to_string(&mut text).is_ok() {
            return PackageKind::parse(&text);
        }
    }
    PackageKind::Unknown
}

/// The directory of the helper programs: `KAPI_LIBEXEC_DIR` (tests, unusual layouts), else
/// `<exe dir>/../lib/kapi` when it exists (also inside a mounted AppImage), else the packaged
/// default. `exe` is the running `kapi`.
pub fn libexec_dir(exe: Option<&Path>, env: Option<&std::ffi::OsStr>) -> PathBuf {
    if let Some(value) = env.filter(|v| !v.is_empty()) {
        return PathBuf::from(value);
    }
    if let Some(dir) = exe
        .and_then(Path::parent)
        .map(|bin| bin.join("../lib/kapi"))
        .filter(|dir| dir.is_dir())
    {
        return dir;
    }
    PathBuf::from(
        option_env!("KAPI_LIBEXEC_DIR")
            .filter(|v| !v.is_empty())
            .unwrap_or(DEFAULT_LIBEXEC),
    )
}

/// Marker candidates: the packaged one, then (tarball installs) one beside the binary.
pub fn marker_candidates(libexec: &Path, exe: Option<&Path>) -> Vec<PathBuf> {
    let mut found = vec![libexec.join(MARKER_FILE)];
    if let Some(dir) = exe.and_then(Path::parent) {
        found.push(dir.join(format!("kapi.{MARKER_FILE}")));
    }
    found
}

/// What the owner should do, by package type: a command to show (never run) or `kapi update apply`.
pub fn install_hint(kind: PackageKind, version: &str) -> Value {
    let (command, apply): (Option<String>, bool) = match kind {
        PackageKind::Aur => (Some("yay -Syu kapi-bin".to_owned()), false),
        PackageKind::Deb => (
            Some(format!("sudo apt install ./kapi-{version}-amd64.deb")),
            false,
        ),
        PackageKind::Rpm => (
            Some(format!("sudo dnf install ./kapi-{version}-x86_64.rpm")),
            false,
        ),
        PackageKind::Docker => (
            Some("docker compose pull && docker compose up -d".to_owned()),
            false,
        ),
        PackageKind::Tarball => (Some("kapi update apply".to_owned()), true),
        PackageKind::AppImage | PackageKind::Unknown => (None, false),
    };
    json!({"command": command, "apply_supported": apply})
}

// ---------------------------------------------------------------------------------------------
// network

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    Network,
    TooLarge,
}

pub trait Fetcher: Send + Sync {
    /// GET `url`; the body must not exceed `max_bytes` (otherwise `TooLarge`).
    fn get(&self, url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, FetchError>;
}

/// The real transport: reqwest with rustls, HTTPS only, at most 5 redirects, bounded body.
/// Runs on a short-lived thread with its own runtime, so it is safe to call from anywhere.
pub struct HttpsFetcher {
    https_only: bool,
}

impl HttpsFetcher {
    pub fn new() -> Self {
        Self { https_only: true }
    }

    /// Plain HTTP too: only for tests against a local server.
    pub fn insecure_for_tests() -> Self {
        Self { https_only: false }
    }
}

impl Default for HttpsFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher for HttpsFetcher {
    fn get(&self, url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, FetchError> {
        let url = url.to_owned();
        let https_only = self.https_only;
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| FetchError::Network)?;
            runtime.block_on(async move {
                let client = kapi_sources::tls::client_builder()
                    .https_only(https_only)
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(timeout)
                    .user_agent(concat!("kapi/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .map_err(|_| FetchError::Network)?;
                let mut response = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|_| FetchError::Network)?;
                if !response.status().is_success() {
                    return Err(FetchError::Network);
                }
                if response
                    .content_length()
                    .is_some_and(|len| len > max_bytes as u64)
                {
                    return Err(FetchError::TooLarge);
                }
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
                    if body.len() + chunk.len() > max_bytes {
                        return Err(FetchError::TooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(body)
            })
        })
        .join()
        .map_err(|_| FetchError::Network)?
    }
}

// ---------------------------------------------------------------------------------------------
// state file

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    enabled: bool,
    checked_at: Option<i64>,
    next_at: i64,
    latest: Option<Manifest>,
    error: Option<String>,
    /// Anti-rollback high-water mark: newest `issued` and highest `version` ever accepted.
    seen_issued: i64,
    seen_version: Option<String>,
}

impl State {
    fn fresh() -> Self {
        Self {
            enabled: true,
            checked_at: None,
            next_at: 0,
            latest: None,
            error: None,
            seen_issued: 0,
            seen_version: None,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "checked_at": self.checked_at,
            "next_at": self.next_at,
            "error": self.error,
            "seen_issued": self.seen_issued,
            "seen_version": self.seen_version,
            "latest": self.latest.as_ref().map(|m| json!({
                "version": m.version,
                "released": m.released,
                "security": m.security,
                "issued": m.issued,
                "expires": m.expires_text(),
                "min_version": m.min_version,
                "notes_url": m.notes_url,
            })),
        })
    }

    /// Lenient: anything unreadable becomes the default (on, never checked).
    fn from_json(text: &str) -> Self {
        let mut state = Self::fresh();
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
            return state;
        };
        state.enabled = map.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        state.checked_at = map.get("checked_at").and_then(Value::as_i64);
        state.next_at = map.get("next_at").and_then(Value::as_i64).unwrap_or(0);
        state.error = map
            .get("error")
            .and_then(Value::as_str)
            .filter(|c| c.len() <= 16)
            .map(str::to_owned);
        state.seen_issued = map
            .get("seen_issued")
            .and_then(Value::as_i64)
            .filter(|t| *t > 0)
            .unwrap_or(0);
        state.seen_version = map
            .get("seen_version")
            .and_then(Value::as_str)
            .filter(|v| Version::parse(v).is_some())
            .map(str::to_owned);
        // only the display fields are cached; they are re-validated like a manifest would be
        if let Some(Value::Object(latest)) = map.get("latest") {
            let probe = json!({
                "schema": MANIFEST_SCHEMA,
                "version": latest.get("version"),
                "released": latest.get("released"),
                "security": latest.get("security"),
                "issued": latest.get("issued"),
                "expires": latest.get("expires"),
                "min_version": latest.get("min_version"),
                "notes_url": latest.get("notes_url"),
                "artifacts": [],
            });
            state.latest = serde_json::to_vec(&probe)
                .ok()
                .and_then(|bytes| parse_manifest(&bytes));
        }
        state
    }
}

// ---------------------------------------------------------------------------------------------
// the service

pub struct Updater {
    /// `None`: nothing is cached (`kapi update check` without `--data-dir`).
    data_dir: Option<PathBuf>,
    fetcher: Arc<dyn Fetcher>,
    key: [u8; 32],
    current: String,
    package: PackageKind,
    lock: Mutex<()>,
    warned: AtomicBool,
    /// Fixed-text log lines (the process log of `kapi serve`).
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Updater {
    pub fn new(
        data_dir: Option<&Path>,
        fetcher: Arc<dyn Fetcher>,
        key: [u8; 32],
        current: &str,
        package: PackageKind,
    ) -> Self {
        Self {
            data_dir: data_dir.map(Path::to_owned),
            fetcher,
            key,
            current: current.to_owned(),
            package,
            lock: Mutex::new(()),
            warned: AtomicBool::new(false),
            log: Arc::new(|line| {
                let mut err = std::io::stderr().lock();
                let _ = writeln!(err, "{line}");
            }),
        }
    }

    /// The real thing: HTTPS transport, the embedded key, this binary's version and package marker.
    pub fn system(data_dir: Option<&Path>) -> Self {
        let exe = std::env::current_exe().ok();
        let libexec = libexec_dir(
            exe.as_deref(),
            std::env::var_os("KAPI_LIBEXEC_DIR").as_deref(),
        );
        let package = detect_package(&marker_candidates(&libexec, exe.as_deref()));
        Self::new(
            data_dir,
            Arc::new(HttpsFetcher::new()),
            embedded_key(),
            crate::VERSION,
            package,
        )
    }

    pub fn with_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.log = log;
        self
    }

    pub fn package(&self) -> PackageKind {
        self.package
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    fn state_path(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|dir| dir.join(STATE_FILE))
    }

    fn load(&self) -> State {
        self.state_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map_or_else(State::fresh, |text| State::from_json(&text))
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        let Some(path) = self.state_path() else {
            return Ok(());
        };
        let text = serde_json::to_vec_pretty(&state.to_json()).map_err(std::io::Error::other)?;
        write_private_atomic(&path, &text)
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn enabled(&self) -> bool {
        let _guard = self.guard();
        self.load().enabled
    }

    pub fn set_enabled(&self, enabled: bool) -> std::io::Result<()> {
        let _guard = self.guard();
        let mut state = self.load();
        state.enabled = enabled;
        self.save(&state)
    }

    pub fn placeholder(&self) -> bool {
        self.key == [0u8; 32]
    }

    /// Fetches, verifies, then applies the time rules and the anti-rollback mark; on success the
    /// mark in `state` is raised (the caller saves it).
    fn fetch_manifest(&self, now: i64, state: &mut State) -> Result<Manifest, UpdateError> {
        if self.placeholder() {
            if !self.warned.swap(true, AtomicOrdering::Relaxed) {
                (self.log)(
                    "kapi: güncelleme denetimi yapılmıyor: bu derlemede imza anahtarı yer tutucu (docs/PAKETLEME.md).",
                );
            }
            return Err(UpdateError::NoKey);
        }
        let get = |name: &str, max: usize| {
            self.fetcher
                .get(&format!("{LATEST_BASE}/{name}"), max, FETCH_TIMEOUT)
                .map_err(|e| match e {
                    FetchError::TooLarge => UpdateError::TooLarge,
                    FetchError::Network => UpdateError::Fetch,
                })
        };
        let manifest = get(MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
        let signature = get(SIGNATURE_FILE, MAX_SIGNATURE_BYTES)?;
        let manifest = verify_and_parse(&manifest, &signature, &self.key)?;
        if now > manifest.expires + EXPIRY_SKEW_SECONDS {
            return Err(UpdateError::Expired);
        }
        let older_version = state
            .seen_version
            .as_deref()
            .is_some_and(|seen| is_newer(seen, &manifest.version) == Some(true));
        if manifest.issued < state.seen_issued || older_version {
            return Err(UpdateError::Rollback);
        }
        state.seen_issued = manifest.issued;
        state.seen_version = Some(manifest.version.clone());
        Ok(manifest)
    }

    /// Fetches and records the newest release now (an explicit request; the on/off setting
    /// governs only the automatic check). `now` is unix seconds.
    pub fn check(&self, now: i64) -> Result<Manifest, UpdateError> {
        let _guard = self.guard();
        let mut state = self.load();
        let result = self.fetch_manifest(now, &mut state);
        state.checked_at = Some(now);
        match &result {
            Ok(manifest) => {
                state.latest = Some(manifest.clone());
                state.error = None;
                state.next_at = now + INTERVAL_SECONDS + jitter(JITTER_SECONDS);
            }
            Err(error) => {
                state.error = Some(error.code().to_owned());
                state.next_at = now + RETRY_SECONDS + jitter(600);
            }
        }
        // a failed save must not turn a good answer into a failure
        let _ = self.save(&state);
        result
    }

    /// The automatic check: does nothing (and fetches nothing) when the setting is off or the
    /// next check is not due yet. `Disabled` is returned for "off", `Ok(None)` for "not due".
    pub fn check_if_due(&self, now: i64) -> Result<Option<Manifest>, UpdateError> {
        {
            let _guard = self.guard();
            let state = self.load();
            if !state.enabled {
                return Err(UpdateError::Disabled);
            }
            if now < state.next_at {
                return Ok(None);
            }
        }
        self.check(now).map(Some)
    }

    /// Seconds until the next automatic check (between 60 s and one interval), for the sleep of
    /// the background task.
    pub fn seconds_until_due(&self, now: i64) -> i64 {
        let _guard = self.guard();
        (self.load().next_at - now).clamp(60, INTERVAL_SECONDS)
    }

    /// The cached status; never touches the network.
    pub fn status_json(&self) -> Value {
        let _guard = self.guard();
        let state = self.load();
        let newer = state
            .latest
            .as_ref()
            .filter(|latest| is_newer(&latest.version, &self.current) == Some(true));
        // a version below the signed minimum is shown like a security update
        let urgent = newer.is_some_and(|m| m.security || m.required_for(&self.current));
        let target = newer.map_or(self.current.as_str(), |m| m.version.as_str());
        json!({
            "enabled": state.enabled,
            "current": self.current,
            "checked_at": state.checked_at,
            "latest": state.latest.as_ref().map(|m| m.version.clone()),
            "update_available": newer.is_some(),
            "security": urgent,
            "released": state.latest.as_ref().map(|m| m.released.clone()),
            "notes_url": state.latest.as_ref().map(|m| m.notes_url.clone()),
            "package": self.package.name(),
            "hint": install_hint(self.package, target),
            "error": state.error,
        })
    }

    /// `kapi update apply` for tarball installs: downloads the archive of the newest signed
    /// release, checks its SHA-256 against the signed manifest and replaces the binaries beside
    /// `exe` atomically. Any other package type is refused.
    pub fn apply(&self, exe: &Path) -> Result<ApplyOutcome, ApplyError> {
        if self.package != PackageKind::Tarball {
            return Err(ApplyError::NotTarball);
        }
        // Without `update.json` the rollback check always passes: never install without the mark.
        if self.state_path().is_none() {
            return Err(ApplyError::NoState);
        }
        let manifest = {
            let _guard = self.guard();
            let mut state = self.load();
            let manifest = self
                .fetch_manifest(unix_now(), &mut state)
                .map_err(ApplyError::Check)?;
            // The mark raised by the manifest only holds once it is on disk. If it cannot be
            // kept, a replayed older release would pass the next check: install nothing.
            self.save(&state).map_err(|_| ApplyError::StateWrite)?;
            manifest
        };
        match is_newer(&manifest.version, &self.current) {
            Some(true) => {}
            Some(false) => return Ok(ApplyOutcome::UpToDate),
            None => return Err(ApplyError::Check(UpdateError::BadManifest)),
        }
        let arch = std::env::consts::ARCH;
        let wanted = format!("kapi-{}-{arch}-linux.tar.gz", manifest.version);
        let artifact = manifest
            .artifacts
            .iter()
            .find(|a| a.name == wanted)
            .ok_or(ApplyError::NoArtifact)?;
        if artifact.size == 0 || artifact.size > MAX_ARCHIVE_BYTES as u64 {
            return Err(ApplyError::NoArtifact);
        }
        let url = format!("{TAG_BASE}/v{}/{}", manifest.version, artifact.name);
        let bytes = self
            .fetcher
            .get(&url, artifact.size as usize, ARCHIVE_TIMEOUT)
            .map_err(|_| ApplyError::Download)?;
        if bytes.len() as u64 != artifact.size
            || hex::encode(Sha256::digest(&bytes)) != artifact.sha256
        {
            return Err(ApplyError::Checksum);
        }
        let dir = exe.parent().ok_or(ApplyError::Install)?;
        let folder = wanted.trim_end_matches(".tar.gz");
        // `kapi-tray` is replaced only where one is installed beside the core
        let mut members = vec![("kapi", exe.to_owned())];
        let tray = dir.join("kapi-tray");
        if tray.is_file() {
            members.push(("kapi-tray", tray));
        }
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (member, target) in &members {
            let binary = extract_member(&bytes, &format!("{folder}/{member}"));
            let Some(binary) = binary.filter(|b| b.starts_with(b"\x7fELF")) else {
                cleanup(&staged);
                return Err(ApplyError::Extract);
            };
            match stage_file(target, &binary) {
                Ok(path) => staged.push((path, target.clone())),
                Err(()) => {
                    cleanup(&staged);
                    return Err(ApplyError::Install);
                }
            }
        }
        install_staged(&staged, &|from, to| std::fs::rename(from, to))?;
        // the cache now describes the installed version
        let _guard = self.guard();
        let mut state = self.load();
        state.latest = Some(manifest.clone());
        // The binaries are replaced and the anti-rollback mark was saved before the download;
        // only the "latest" cache is stale if this fails. Say so instead of hiding it.
        if self.save(&state).is_err() {
            return Ok(ApplyOutcome::UpdatedStateUnsaved(manifest.version));
        }
        Ok(ApplyOutcome::Updated(manifest.version))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    UpToDate,
    Updated(String),
    /// Installed, but `update.json` could not be rewritten afterwards (the rollback mark itself
    /// was saved before the download; only the cached "latest" is stale).
    UpdatedStateUnsaved(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyError {
    /// Only tarball installs update themselves.
    NotTarball,
    /// No data directory, so no place for the anti-rollback high-water mark: refused before
    /// anything is fetched (the mark would silently never be kept).
    NoState,
    /// `update.json` could not be written after the manifest raised the rollback mark: refused
    /// before anything is downloaded or installed.
    StateWrite,
    Check(UpdateError),
    NoArtifact,
    Download,
    Checksum,
    Extract,
    /// Nothing was changed (a failure midway was rolled back completely).
    Install,
    /// Replacing failed midway and the rollback failed too: some files may be new, the old ones
    /// are kept as `.<name>.old-*` beside them.
    Partial,
}

/// Replaces every target with its staged file, all or nothing as far as the file system allows.
///
/// 1. Each target gets a hard-linked backup (`.<name>.old-<pid>`, same directory), so the old
///    program never disappears from its path (no window without a `kapi`).
/// 2. Each staged file is renamed over its target (atomic per file).
/// 3. If a rename fails, the already replaced targets are restored from their backups. When that
///    works the result is [`ApplyError::Install`] (nothing changed); when a restore fails too it is
///    [`ApplyError::Partial`] and the backups stay for the owner.
/// 4. On success the backups are removed.
///
/// `rename` is injected so tests can make a chosen step fail.
fn install_staged(
    staged: &[(PathBuf, PathBuf)],
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), ApplyError> {
    let backup_of = |target: &Path| {
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("kapi");
        target.with_file_name(format!(".{name}.old-{}", std::process::id()))
    };
    let mut backups: Vec<PathBuf> = Vec::new();
    for (_, target) in staged {
        let backup = backup_of(target);
        let _ = std::fs::remove_file(&backup);
        if std::fs::hard_link(target, &backup).is_err() {
            for made in &backups {
                let _ = std::fs::remove_file(made);
            }
            cleanup(staged);
            return Err(ApplyError::Install);
        }
        backups.push(backup);
    }
    for (index, (from, to)) in staged.iter().enumerate() {
        if rename(from, to).is_ok() {
            continue;
        }
        let mut restored = true;
        for (done, backup) in staged[..index].iter().zip(&backups) {
            restored &= rename(backup, &done.1).is_ok();
        }
        cleanup(staged);
        if restored {
            // the backups that were not renamed back (this one and later) are just links
            for backup in &backups {
                let _ = std::fs::remove_file(backup);
            }
            return Err(ApplyError::Install);
        }
        return Err(ApplyError::Partial);
    }
    for backup in &backups {
        let _ = std::fs::remove_file(backup);
    }
    Ok(())
}

fn cleanup(staged: &[(PathBuf, PathBuf)]) {
    for (path, _) in staged {
        let _ = std::fs::remove_file(path);
    }
}

/// Reads one member of a `.tar.gz` through the system `tar` (to stdout: nothing is extracted to
/// disk, so a hostile member name cannot write anywhere). `None` when `tar` is missing, the
/// member does not exist, or the output exceeds [`MAX_ARCHIVE_BYTES`].
fn extract_member(archive: &[u8], member: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("tar")
        .args(["-xzOf", "-", "--", member])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let input = archive.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut out = Vec::new();
    let read = child
        .stdout
        .take()?
        .take(MAX_ARCHIVE_BYTES as u64 + 1)
        .read_to_end(&mut out);
    let _ = writer.join();
    let status = child.wait().ok()?;
    (read.is_ok() && status.success() && !out.is_empty() && out.len() <= MAX_ARCHIVE_BYTES)
        .then_some(out)
}

/// Writes `bytes` next to `target` (same file system, so the final rename is atomic), mode 0755.
fn stage_file(target: &Path, bytes: &[u8]) -> Result<PathBuf, ()> {
    let dir = target.parent().ok_or(())?;
    let name = target.file_name().and_then(|n| n.to_str()).ok_or(())?;
    let path = dir.join(format!(".{name}.new-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|_| ())?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)));
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
        return Err(());
    }
    Ok(path)
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 0..`max` random seconds (std's randomly seeded hasher: no extra dependency).
fn jitter(max: u64) -> i64 {
    use std::hash::{BuildHasher, Hasher};
    let value = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    (value % max.max(1)) as i64
}

pub fn embedded_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    if let Ok(bytes) = hex::decode(PUBLIC_KEY_HEX) {
        if bytes.len() == 32 {
            key.copy_from_slice(&bytes);
        }
    }
    key
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Minimum gap between two manual checks ("Şimdi denetle"), server-wide.
pub const MANUAL_CHECK_GAP_SECONDS: i64 = 60;

/// The API's view ([`kapi_api::update_routes::UpdateHost`]).
pub struct ApiHost {
    updater: Arc<Updater>,
    /// Unix time of the last manual check that ran (server-wide rate limit).
    last_manual: Mutex<Option<i64>>,
}

impl ApiHost {
    pub fn new(updater: Arc<Updater>) -> Self {
        Self {
            updater,
            last_manual: Mutex::new(None),
        }
    }

    /// One manual check at `now` (unix seconds): the same [`Updater::check`] the background task
    /// uses (fetch, signature, expiry, anti-rollback, stored result). Refused while the setting
    /// is off, and at most one per [`MANUAL_CHECK_GAP_SECONDS`]. A build with the placeholder key
    /// makes no request and does not use up the budget; its status carries `error: "no_key"`.
    pub fn check_now_at(&self, now: i64) -> kapi_api::update_routes::CheckNow {
        use kapi_api::update_routes::CheckNow;
        if !self.updater.enabled() {
            return CheckNow::Disabled;
        }
        if !self.updater.placeholder() {
            let mut last = self.last_manual.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = *last {
                let wait = at + MANUAL_CHECK_GAP_SECONDS - now;
                if (1..=MANUAL_CHECK_GAP_SECONDS).contains(&wait) {
                    return CheckNow::TooSoon {
                        retry_after_s: wait as u64,
                    };
                }
            }
            *last = Some(now);
        }
        // the outcome (incl. a failure code) is stored in the status the answer carries
        let _ = self.updater.check(now);
        CheckNow::Done(self.updater.status_json())
    }
}

impl kapi_api::update_routes::UpdateHost for ApiHost {
    fn status(&self) -> Value {
        self.updater.status_json()
    }

    fn set_enabled(&self, enabled: bool) -> Option<Value> {
        self.updater.set_enabled(enabled).ok()?;
        Some(self.updater.status_json())
    }

    fn check_now(&self) -> kapi_api::update_routes::CheckNow {
        self.check_now_at(unix_now())
    }
}

/// The background task of `kapi serve`: wakes up when the next check is due (first check shortly
/// after start) and does nothing while the setting is off. The fetch runs on the blocking pool,
/// so it never stalls the server.
pub async fn background(updater: Arc<Updater>) {
    // let the server settle first
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        let worker = Arc::clone(&updater);
        let wait = tokio::task::spawn_blocking(move || {
            let _ = worker.check_if_due(unix_now());
            worker.seconds_until_due(unix_now())
        })
        .await
        .unwrap_or(3600);
        tokio::time::sleep(Duration::from_secs(wait.max(60) as u64)).await;
    }
}

/// Fixed Turkish text for a failed check (CLI).
pub fn error_text(error: UpdateError) -> &'static str {
    match error {
        UpdateError::NoKey => {
            "Bu derlemede güncelleme imza anahtarı yer tutucu; güncelleme denetimi yapılamaz (docs/PAKETLEME.md)."
        }
        UpdateError::Fetch => "Güncelleme bilgisi alınamadı. Ağ bağlantısını kontrol et.",
        UpdateError::TooLarge => "Güncelleme bildirimi beklenenden büyük; yok sayıldı.",
        UpdateError::BadSignature => "Güncelleme bildiriminin imzası doğrulanamadı; yok sayıldı.",
        UpdateError::BadManifest => "Güncelleme bildirimi anlaşılamadı.",
        UpdateError::Disabled => "Otomatik güncelleme denetimi kapalı.",
        UpdateError::Expired => {
            "Güncelleme bildiriminin geçerlilik süresi dolmuş (ya da saatin çok ileride); yok sayıldı."
        }
        UpdateError::Rollback => {
            "Güncelleme bildirimi daha önce görülenden eski; geri alma saldırısı olabilir, yok sayıldı."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Two installed files and their staged replacements, in a temp dir (synthetic bytes).
    fn pair(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut out = Vec::new();
        for name in ["kapi", "kapi-tray"] {
            let target = dir.join(name);
            let staged = dir.join(format!(".{name}.new"));
            std::fs::write(&target, format!("old {name}")).unwrap();
            std::fs::write(&staged, format!("new {name}")).unwrap();
            out.push((staged, target));
        }
        out
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn both_files_are_replaced_and_no_backup_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let staged = pair(dir.path());
        install_staged(&staged, &|from, to| std::fs::rename(from, to)).unwrap();
        assert_eq!(read(dir.path(), "kapi"), "new kapi");
        assert_eq!(read(dir.path(), "kapi-tray"), "new kapi-tray");
        assert_eq!(names(dir.path()), ["kapi", "kapi-tray"]);
    }

    #[test]
    fn a_failing_second_rename_rolls_the_first_back() {
        let dir = tempfile::tempdir().unwrap();
        let staged = pair(dir.path());
        let calls = Cell::new(0);
        // call 1: kapi (ok); call 2: kapi-tray (fails); call 3: the restore of kapi (ok)
        let result = install_staged(&staged, &|from, to| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Err(std::io::Error::other("injected"))
            } else {
                std::fs::rename(from, to)
            }
        });
        assert_eq!(result, Err(ApplyError::Install));
        assert_eq!(read(dir.path(), "kapi"), "old kapi");
        assert_eq!(read(dir.path(), "kapi-tray"), "old kapi-tray");
        assert_eq!(
            names(dir.path()),
            ["kapi", "kapi-tray"],
            "no staging or backup leftovers"
        );
    }

    #[test]
    fn a_failed_rollback_is_reported_and_keeps_the_backups() {
        let dir = tempfile::tempdir().unwrap();
        let staged = pair(dir.path());
        let calls = Cell::new(0);
        // call 1 ok, call 2 fails, call 3 (the restore) fails as well
        let result = install_staged(&staged, &|from, to| {
            calls.set(calls.get() + 1);
            if calls.get() >= 2 {
                Err(std::io::Error::other("injected"))
            } else {
                std::fs::rename(from, to)
            }
        });
        assert_eq!(result, Err(ApplyError::Partial));
        assert_eq!(read(dir.path(), "kapi"), "new kapi");
        let backup = format!(".kapi.old-{}", std::process::id());
        assert_eq!(read(dir.path(), &backup), "old kapi");
    }

    #[test]
    fn a_failing_first_rename_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let staged = pair(dir.path());
        let result = install_staged(&staged, &|_, _| Err(std::io::Error::other("injected")));
        assert_eq!(result, Err(ApplyError::Install));
        assert_eq!(read(dir.path(), "kapi"), "old kapi");
        assert_eq!(names(dir.path()), ["kapi", "kapi-tray"]);
    }

    #[test]
    fn rfc3339_parses_strictly_and_round_trips() {
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_utc("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_rfc3339_utc("2026-12-01T12:34:56Z"),
            Some(1_796_128_496)
        );
        for bad in [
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
