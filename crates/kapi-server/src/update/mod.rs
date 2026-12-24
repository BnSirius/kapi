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
mod fetch;
mod host;
mod install;
mod manifest;
mod package;

pub use fetch::{
    FetchError, Fetcher, HttpsFetcher, ARCHIVE_TIMEOUT, FETCH_TIMEOUT, LATEST_BASE, MANIFEST_FILE,
    MAX_ARCHIVE_BYTES, SIGNATURE_FILE, TAG_BASE,
};
pub use host::{background, ApiHost, MANUAL_CHECK_GAP_SECONDS};
pub use install::{ApplyError, ApplyOutcome};
pub use manifest::{
    is_newer, verify_and_parse, Artifact, Manifest, UpdateError, Version, EXPIRY_SKEW_SECONDS,
    MANIFEST_SCHEMA, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, MAX_VALIDITY_SECONDS,
    SIGNATURE_DOMAIN,
};
pub use package::{
    detect_package, install_hint, libexec_dir, marker_candidates, PackageKind, DEFAULT_LIBEXEC,
    MARKER_FILE,
};

use install::{cleanup, extract_member, install_staged, stage_file};
use manifest::parse_manifest;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

/// The release signing public key (Ed25519, hex). **Placeholder** (all zeros) until the owner
/// runs `scripts/update-key.py generate` once and pastes the printed key here (docs/PAKETLEME.md).
/// While it is the placeholder no update is ever reported and a warning is logged.
pub const PUBLIC_KEY_HEX: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Default interval between automatic checks, plus up to [`JITTER_SECONDS`] of random delay.
pub const INTERVAL_SECONDS: i64 = 24 * 3600;
pub const JITTER_SECONDS: u64 = 2 * 3600;
/// After a failed check (offline, GitHub down) the next try comes sooner.
pub const RETRY_SECONDS: i64 = 3600;

pub const STATE_FILE: &str = "update.json";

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

fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let suffix = hex::encode(kapi_crypto::random_bytes::<8>().map_err(std::io::Error::other)?);
    let tmp = path.with_extension(format!("tmp-{suffix}"));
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
