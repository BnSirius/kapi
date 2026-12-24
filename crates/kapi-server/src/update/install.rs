//! Tarball member extraction and atomic staging/swap with rollback.
use super::fetch::MAX_ARCHIVE_BYTES;
use super::manifest::UpdateError;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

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
pub(super) fn install_staged(
    staged: &[(PathBuf, PathBuf)],
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), ApplyError> {
    let backup_of = |target: &Path| -> Result<PathBuf, ApplyError> {
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("kapi");
        let suffix =
            hex::encode(kapi_crypto::random_bytes::<8>().map_err(|_| ApplyError::Install)?);
        Ok(target.with_file_name(format!(".{name}.old-{suffix}")))
    };
    let mut backups: Vec<PathBuf> = Vec::new();
    for (_, target) in staged {
        let backup = match backup_of(target) {
            Ok(path) => path,
            Err(err) => {
                for made in &backups {
                    let _ = std::fs::remove_file(made);
                }
                cleanup(staged);
                return Err(err);
            }
        };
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

pub(super) fn cleanup(staged: &[(PathBuf, PathBuf)]) {
    for (path, _) in staged {
        let _ = std::fs::remove_file(path);
    }
}

/// Reads one member of a `.tar.gz` through the system `tar` (to stdout: nothing is extracted to
/// disk, so a hostile member name cannot write anywhere). `None` when `tar` is missing, the
/// member does not exist, or the output exceeds [`MAX_ARCHIVE_BYTES`].
pub(super) fn extract_member(archive: &[u8], member: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let tar_path = ["/usr/bin/tar", "/bin/tar"]
        .into_iter()
        .find(|p| Path::new(p).is_file())?;
    let mut child = Command::new(tar_path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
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
pub(super) fn stage_file(target: &Path, bytes: &[u8]) -> Result<PathBuf, ()> {
    let dir = target.parent().ok_or(())?;
    let name = target.file_name().and_then(|n| n.to_str()).ok_or(())?;
    let suffix = hex::encode(kapi_crypto::random_bytes::<8>().map_err(|_| ())?);
    let path = dir.join(format!(".{name}.new-{suffix}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|_| ())?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(0o755)));
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
        return Err(());
    }
    Ok(path)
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
        let backup = names(dir.path())
            .into_iter()
            .find(|n| n.starts_with(".kapi.old-"))
            .expect("backup kept");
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
}
