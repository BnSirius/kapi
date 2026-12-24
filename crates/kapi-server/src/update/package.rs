//! Package type detection and install hint formatting.
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Name of the packaging marker (a file holding `aur|deb|rpm|appimage|tarball|docker`).
pub const MARKER_FILE: &str = "package-type";
/// Where packages install the helper programs (`kapi-app`, the marker).
pub const DEFAULT_LIBEXEC: &str = "/usr/lib/kapi";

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
