//! Where the desktop's data lives and what state it is in (7.4a, docs/ILK-ACILIS.md 3.0).
//!
//! Both functions only look at *names*: whether `kapi.keys.json` and the wizard marker exist.
//! They never open, read or list the vault, so the shell can decide between "start the first-run
//! wizard", "resume it" and "start normally" without touching anything secret.
use kapi_store::{KEYFILE_NAME, SETUP_MARKER_NAME};
use std::path::{Path, PathBuf};

/// The fixed data directory of the desktop app (S1 a): `$XDG_DATA_HOME/kapi`, else
/// `$HOME/.local/share/kapi`. Both variables must be absolute. Nothing is read or created here.
pub fn default_data_dir() -> Option<PathBuf> {
    default_data_dir_from(
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// [`default_data_dir`] over explicit values (tests pass synthetic ones).
pub fn default_data_dir_from(
    xdg_data_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let base = match xdg_data_home.filter(|v| !v.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => PathBuf::from(home.filter(|v| !v.is_empty())?).join(".local/share"),
    };
    base.is_absolute().then(|| base.join("kapi"))
}

/// What the data directory says about the first-run wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultState {
    /// No key file: a fresh install (`kapi serve --setup-app` creates the vault).
    Missing,
    /// Key file and wizard marker: an interrupted wizard (`--setup-app` resumes it).
    Pending,
    /// Key file without the marker: a finished (or CLI-made) vault; start the normal core.
    Present,
}

/// Decides from file names only; a symlinked or non-regular entry counts as absent.
pub fn vault_state(data_dir: &Path) -> VaultState {
    let regular = |name: &str| {
        data_dir
            .join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
    };
    match (regular(KEYFILE_NAME), regular(SETUP_MARKER_NAME)) {
        (false, _) => VaultState::Missing,
        (true, true) => VaultState::Pending,
        (true, false) => VaultState::Present,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn default_dir_follows_xdg_then_home_and_must_be_absolute() {
        let at = |xdg: Option<&str>, home: Option<&str>| {
            default_data_dir_from(xdg.map(OsStr::new), home.map(OsStr::new))
        };
        assert_eq!(
            at(Some("/x/data"), Some("/h")),
            Some(PathBuf::from("/x/data/kapi"))
        );
        assert_eq!(
            at(None, Some("/h")),
            Some(PathBuf::from("/h/.local/share/kapi"))
        );
        assert_eq!(
            at(Some(""), Some("/h")),
            Some(PathBuf::from("/h/.local/share/kapi"))
        );
        assert_eq!(at(Some("rel"), Some("/h")), None);
        assert_eq!(at(None, Some("rel")), None);
        assert_eq!(at(None, None), None);
        assert_eq!(at(None, Some("")), None);
    }

    #[test]
    fn vault_state_reads_names_only() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(vault_state(dir.path()), VaultState::Missing);
        assert_eq!(
            vault_state(&dir.path().join("yok")),
            VaultState::Missing,
            "a directory that does not exist"
        );
        // the marker alone is not a vault
        std::fs::write(dir.path().join(SETUP_MARKER_NAME), b"").unwrap();
        assert_eq!(vault_state(dir.path()), VaultState::Missing);
        // contents never matter: an empty file is enough (nothing is opened)
        std::fs::write(dir.path().join(KEYFILE_NAME), b"").unwrap();
        assert_eq!(vault_state(dir.path()), VaultState::Pending);
        std::fs::remove_file(dir.path().join(SETUP_MARKER_NAME)).unwrap();
        assert_eq!(vault_state(dir.path()), VaultState::Present);
        // a symlink named like the key file is not trusted
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(
            dir.path().join(KEYFILE_NAME),
            other.path().join(KEYFILE_NAME),
        )
        .unwrap();
        assert_eq!(vault_state(other.path()), VaultState::Missing);
    }
}
