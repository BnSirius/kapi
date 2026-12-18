//! "Looks installed" hints for ActivityWatch and Super Productivity (7.4a, S12 b).
//!
//! Only *names* are looked at: executable names in the `PATH` directories and `.desktop` file
//! names in the XDG `applications` directories. No file is read, and the programs' own data and
//! settings directories are never touched (they hold the user's personal data). The result is a
//! hint ("seems installed"); the real answer is the source's own connection test.
use crate::startup::is_executable;
use std::path::{Path, PathBuf};

/// Executable names that suggest ActivityWatch (`aw-qt` is the bundled launcher).
pub const ACTIVITYWATCH_BINARIES: [&str; 4] = ["aw-qt", "aw-server", "aw-server-rust", "awatcher"];
/// Executable names that suggest Super Productivity.
pub const SUPERPRODUCTIVITY_BINARIES: [&str; 2] = ["superproductivity", "super-productivity"];

/// `true` when one of `binaries` is an executable file in one of `path_dirs`, or a file named
/// like one of `binaries` (plus `.desktop`) exists in one of `application_dirs`.
pub fn seems_installed(
    binaries: &[&str],
    path_dirs: &[PathBuf],
    application_dirs: &[PathBuf],
) -> bool {
    binaries.iter().any(|name| {
        path_dirs
            .iter()
            .any(|dir| dir.is_absolute() && is_executable(&dir.join(name)))
            || application_dirs
                .iter()
                .any(|dir| dir.is_absolute() && file_named(dir, &format!("{name}.desktop")))
    })
}

fn file_named(dir: &Path, name: &str) -> bool {
    dir.join(name)
        .symlink_metadata()
        .is_ok_and(|m| !m.file_type().is_dir())
}

/// `PATH` as directories.
pub fn path_dirs_from(path: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    path.map(|value| std::env::split_paths(value).collect())
        .unwrap_or_default()
}

/// `$XDG_DATA_HOME/applications` (default `$HOME/.local/share/applications`) followed by the
/// `applications` directory of every entry of `XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`).
pub fn application_dirs_from(
    xdg_data_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    xdg_data_dirs: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match xdg_data_home.filter(|v| !v.is_empty()) {
        Some(value) => out.push(PathBuf::from(value).join("applications")),
        None => {
            if let Some(home) = home.filter(|v| !v.is_empty()) {
                out.push(PathBuf::from(home).join(".local/share/applications"));
            }
        }
    }
    let dirs = xdg_data_dirs
        .filter(|v| !v.is_empty())
        .map(std::ffi::OsStr::to_owned)
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    out.extend(std::env::split_paths(&dirs).map(|dir| dir.join("applications")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn executable(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn path_executables_and_desktop_names_are_hints_nothing_else() {
        let bin = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let (bins, applications) = (
            vec![bin.path().to_path_buf()],
            vec![apps.path().to_path_buf()],
        );
        assert!(!seems_installed(
            &ACTIVITYWATCH_BINARIES,
            &bins,
            &applications
        ));
        // a non-executable file with the right name is no hint
        std::fs::write(bin.path().join("aw-qt"), b"").unwrap();
        assert!(!seems_installed(
            &ACTIVITYWATCH_BINARIES,
            &bins,
            &applications
        ));
        executable(bin.path(), "awatcher");
        assert!(seems_installed(
            &ACTIVITYWATCH_BINARIES,
            &bins,
            &applications
        ));
        assert!(!seems_installed(
            &SUPERPRODUCTIVITY_BINARIES,
            &bins,
            &applications
        ));
        // a .desktop file name alone is enough; its content is never read
        std::fs::write(apps.path().join("superproductivity.desktop"), b"").unwrap();
        assert!(seems_installed(
            &SUPERPRODUCTIVITY_BINARIES,
            &bins,
            &applications
        ));
        // a directory with that name is not
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(other.path().join("aw-server.desktop")).unwrap();
        assert!(!seems_installed(
            &ACTIVITYWATCH_BINARIES,
            &[],
            &[other.path().to_path_buf()]
        ));
        // relative PATH entries are ignored
        assert!(!seems_installed(
            &ACTIVITYWATCH_BINARIES,
            &[PathBuf::from("bin")],
            &[PathBuf::from("applications")]
        ));
    }

    #[test]
    fn directories_come_from_the_given_variables_only() {
        use std::ffi::OsStr;
        let apps = application_dirs_from(
            Some(OsStr::new("/d")),
            Some(OsStr::new("/h")),
            Some(OsStr::new("/a:/b")),
        );
        assert_eq!(
            apps,
            [
                PathBuf::from("/d/applications"),
                PathBuf::from("/a/applications"),
                PathBuf::from("/b/applications")
            ]
        );
        let defaults = application_dirs_from(None, Some(OsStr::new("/h")), None);
        assert_eq!(defaults[0], PathBuf::from("/h/.local/share/applications"));
        assert!(defaults.contains(&PathBuf::from("/usr/share/applications")));
        assert_eq!(
            path_dirs_from(Some(OsStr::new("/x:/y"))),
            [PathBuf::from("/x"), PathBuf::from("/y")]
        );
        assert!(path_dirs_from(None).is_empty());
    }
}
