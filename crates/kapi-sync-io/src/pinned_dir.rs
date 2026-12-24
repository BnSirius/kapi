//! Linux directory-relative I/O. Each pin owns its descriptor; child operations use
//! single path components, and only opening the root accepts a path with ancestors.
use crate::error::{Error, Result};
use kapi_store::sync_outbox::new_op_id;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(crate) struct PinnedDir(OwnedFd);

pub(crate) fn cstr(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::UnsafePath("NUL in name"))
}

fn io_error(op: &'static str, error: io::Error) -> Error {
    Error::Io {
        op,
        errno: error.raw_os_error().unwrap_or(0),
    }
}

fn last_error(op: &'static str) -> Error {
    io_error(op, io::Error::last_os_error())
}

fn sync(fd: &impl AsRawFd, op: &'static str) -> Result<()> {
    // SAFETY: the descriptor is live for the call.
    if unsafe { libc::fsync(fd.as_raw_fd()) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS) => Err(Error::UnsupportedDurability),
        _ => Err(io_error(op, error)),
    }
}

fn strict_dir_error(error: io::Error) -> Error {
    match error.raw_os_error() {
        Some(libc::ELOOP | libc::ENOTDIR) => Error::UnsafePath("symlink or not a directory"),
        _ => io_error("open directory", error),
    }
}

pub(crate) fn temp_name() -> Result<CString> {
    cstr(&format!(".{}.tmp", new_op_id()?))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
    Other,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Sig {
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}
fn sig_of(m: &std::fs::Metadata) -> Sig {
    Sig {
        ino: m.ino(),
        size: m.len(),
        mtime_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
        ctime_ns: i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()),
    }
}

pub(crate) enum Read {
    Data(Vec<u8>, Sig),
    /// Missing, symlink, FIFO, directory, ... : skipped.
    Skip {
        unsafe_kind: bool,
    },
    TooBig,
    /// Changed while being read: rejected now, retried next scan.
    Changed,
}

impl PinnedDir {
    fn open_at(parent: RawFd, name: &CStr) -> io::Result<Self> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid parent (or AT_FDCWD) and NUL-terminated name.
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fresh descriptor.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub(crate) fn open_root(path: &Path) -> Result<Self> {
        let path = cstr(path.to_str().ok_or(Error::UnsafePath("non UTF-8 root"))?)?;
        Self::open_at(libc::AT_FDCWD, &path).map_err(strict_dir_error)
    }

    /// Missing children are absent; unsafe or inaccessible children are reported as skipped.
    pub(crate) fn open_child(&self, name: &CStr) -> Result<(Option<Self>, bool)> {
        match Self::open_at(self.0.as_raw_fd(), name) {
            Ok(dir) => Ok((Some(dir), false)),
            Err(error) => match error.raw_os_error() {
                Some(libc::ENOENT) => Ok((None, false)),
                Some(libc::ELOOP | libc::ENOTDIR | libc::EACCES | libc::EPERM) => Ok((None, true)),
                _ => Err(io_error("open directory", error)),
            },
        }
    }

    fn mkdir(&self, name: &CStr) -> Result<bool> {
        // SAFETY: valid descriptor and NUL-terminated name.
        if unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o700) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EEXIST) => Ok(false),
            _ => Err(io_error("mkdir", error)),
        }
    }

    /// Returns whether the child was created, so the publisher can sync the parent.
    pub(crate) fn ensure_child(&self, name: &CStr) -> Result<(Self, bool)> {
        let created = self.mkdir(name)?;
        let dir = Self::open_at(self.0.as_raw_fd(), name).map_err(strict_dir_error)?;
        Ok((dir, created))
    }

    pub(crate) fn ensure_scan_child(&self, name: &CStr) -> Result<Self> {
        self.mkdir(name)?;
        self.open_child(name)?
            .0
            .ok_or(Error::UnsafePath("symlink or not a directory"))
    }

    /// The lock lasts until this pin is dropped.
    pub(crate) fn lock_exclusive(&self) -> Result<()> {
        // SAFETY: flock on our own directory descriptor.
        if unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EWOULDBLOCK) => Err(Error::Locked),
            _ => Err(io_error("flock", error)),
        }
    }

    pub(crate) fn sync(&self, op: &'static str) -> Result<()> {
        sync(&self.0, op)
    }

    fn open_read(&self, name: &CStr) -> io::Result<File> {
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: valid descriptor and NUL-terminated name.
        let fd = unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fresh descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// Read a final publication to check an idempotent retry.
    pub(crate) fn read_final(&self, name: &CStr, limit: usize) -> Result<Option<Vec<u8>>> {
        let file = match self.open_read(name) {
            Ok(file) => file,
            Err(error) => match error.raw_os_error() {
                Some(libc::ENOENT) => return Ok(None),
                Some(libc::ELOOP) => return Err(Error::UnsafePath("final name is a symlink")),
                _ => return Err(io_error("open final", error)),
            },
        };
        if !file
            .metadata()
            .map_err(|e| io_error("stat final", e))?
            .is_file()
        {
            return Err(Error::UnsafePath("final name is not a regular file"));
        }
        let mut data = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| io_error("read final", e))?;
        if data.len() > limit {
            return Err(Error::LocalFork);
        }
        Ok(Some(data))
    }

    /// Create, write and sync a new temp file. A simulated packet crash can leave the
    /// temp behind for the normal startup sweep. Other write failures clean it up.
    pub(crate) fn write_temp(
        &self,
        name: &CStr,
        keep_on_injected: bool,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<()> {
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid descriptor and NUL-terminated name; mode is supplied for O_CREAT.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(last_error("create tmp"));
        }
        // SAFETY: fresh descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let written = (|| {
            // SAFETY: fchmod on our own descriptor, pinning permissions even with a restrictive umask.
            if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
                return Err(last_error("fchmod"));
            }
            write(&mut file)?;
            sync(&file, "fsync file")
        })();
        drop(file);
        if let Err(error) = &written {
            if !keep_on_injected || !matches!(error, Error::Injected(_)) {
                self.unlink(name);
            }
        }
        written
    }

    /// Called while holding the device lock after checking the final name. Returns
    /// false if the final name already exists and needs another byte comparison.
    pub(crate) fn rename_new(&self, tmp: &CStr, name: &CStr) -> Result<bool> {
        let fd = self.0.as_raw_fd();
        // SAFETY: valid descriptor and names in one pinned directory.
        if unsafe { libc::renameat2(fd, tmp.as_ptr(), fd, name.as_ptr(), libc::RENAME_NOREPLACE) }
            == 0
        {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EEXIST) => Ok(false),
            // Preserve the documented plain-rename fallback for a locked publisher.
            Some(libc::EINVAL | libc::ENOSYS) => {
                self.rename_replace(tmp, name)?;
                Ok(true)
            }
            _ => Err(io_error("rename", error)),
        }
    }

    fn rename_replace(&self, tmp: &CStr, name: &CStr) -> Result<()> {
        let fd = self.0.as_raw_fd();
        // SAFETY: valid descriptor and names in one pinned directory.
        if unsafe { libc::renameat(fd, tmp.as_ptr(), fd, name.as_ptr()) } != 0 {
            return Err(last_error("rename"));
        }
        Ok(())
    }

    pub(crate) fn write_atomic(&self, name: &CStr, bytes: &[u8]) -> Result<()> {
        let tmp = temp_name()?;
        self.write_temp(&tmp, false, |file| write_bytes(file, bytes))?;
        let renamed = self
            .rename_replace(&tmp, name)
            .and_then(|()| self.sync("fsync directory"));
        if renamed.is_err() {
            self.unlink(&tmp);
        }
        renamed
    }

    pub(crate) fn unlink(&self, name: &CStr) -> bool {
        // SAFETY: valid descriptor and name; flags = 0 never removes a directory.
        unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) == 0 }
    }

    /// `lstat` of one entry; `None` if it vanished.
    pub(crate) fn kind(&self, name: &CStr) -> Option<Kind> {
        let st = self.stat(name)?;
        Some(match st.st_mode & libc::S_IFMT {
            libc::S_IFREG => Kind::File,
            libc::S_IFDIR => Kind::Dir,
            _ => Kind::Other,
        })
    }
    pub(crate) fn mtime_secs(&self, name: &CStr) -> Option<i64> {
        Some(self.stat(name)?.st_mtime)
    }

    fn stat(&self, name: &CStr) -> Option<libc::stat> {
        // SAFETY: zeroed stat is a valid out buffer; valid fd and name.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return None;
        }
        Some(st)
    }

    /// Names in `dir` (at most `*budget` of them; `.`/`..` free). `true` if cut short.
    pub(crate) fn list(&self, budget: &mut usize) -> Result<(Vec<String>, bool)> {
        self.list_page(0, usize::MAX, budget)
    }

    /// Like [`Self::list`] but skips the first `skip` entries (free) and takes at most `cap`.
    /// `true` when more entries follow the returned page.
    pub(crate) fn list_page(
        &self,
        skip: usize,
        cap: usize,
        budget: &mut usize,
    ) -> Result<(Vec<String>, bool)> {
        // SAFETY: a fresh descriptor, so the listing offset is not shared with `dir`.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(last_error("open listing"));
        }
        // SAFETY: fdopendir takes ownership of `fd` on success.
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            // SAFETY: still ours on failure.
            unsafe { libc::close(fd) };
            return Err(last_error("fdopendir"));
        }
        let mut names = Vec::new();
        let mut cut = false;
        let mut skipped = 0usize;
        loop {
            // SAFETY: `stream` is a live DIR; the entry is read before the next call.
            let entry = unsafe { libc::readdir(stream) };
            if entry.is_null() {
                break;
            }
            // SAFETY: d_name is NUL-terminated.
            let raw = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            if skipped < skip {
                skipped += 1;
                continue;
            }
            if *budget == 0 || names.len() >= cap {
                cut = true;
                break;
            }
            *budget -= 1;
            // Non UTF-8 names can never be canonical: keep a marker that cannot match.
            names.push(String::from_utf8(raw.to_vec()).unwrap_or_else(|_| "\u{fffd}".to_owned()));
        }
        // SAFETY: closes the stream and its descriptor.
        unsafe { libc::closedir(stream) };
        Ok((names, cut))
    }

    /// One open, `O_NOFOLLOW|O_NONBLOCK` (a FIFO never blocks), regular files only, bounded.
    pub(crate) fn read_regular(&self, name: &CStr, limit: usize) -> Result<Read> {
        let mut file = match self.open_read(name) {
            Ok(file) => file,
            Err(error) => match error.raw_os_error().unwrap_or(0) {
                libc::ENOENT => return Ok(Read::Skip { unsafe_kind: false }),
                libc::ELOOP | libc::ENXIO | libc::EISDIR | libc::EACCES | libc::EPERM => {
                    return Ok(Read::Skip { unsafe_kind: true });
                }
                _ => return Err(io_error("open candidate", error)),
            },
        };
        let before = file.metadata().map_err(|e| io_error("stat candidate", e))?;
        if !before.is_file() {
            return Ok(Read::Skip { unsafe_kind: true });
        }
        let mut data = Vec::new();
        (&mut file)
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| io_error("read candidate", e))?;
        if data.len() > limit {
            return Ok(Read::TooBig);
        }
        let after = file.metadata().map_err(|e| io_error("stat candidate", e))?;
        let (a, b) = (sig_of(&before), sig_of(&after));
        if a != b || b.size != data.len() as u64 {
            return Ok(Read::Changed);
        }
        Ok(Read::Data(data, b))
    }
}

pub(crate) fn write_bytes(file: &mut File, bytes: &[u8]) -> Result<()> {
    file.write_all(bytes).map_err(|e| io_error("write", e))
}
