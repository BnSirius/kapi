//! Private runtime directory helpers (Python `api/identity._directory`): pin and validate each
//! directory by descriptor, never follow a final symlink, never repair an untrusted directory.
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn cstr(value: &[u8]) -> io::Result<CString> {
    CString::new(value).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor returned by open(2).
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn metadata(fd: &OwnedFd) -> io::Result<std::fs::Metadata> {
    let file = std::fs::File::from(fd.try_clone()?);
    file.metadata()
}

fn private_directory(fd: &OwnedFd) -> io::Result<()> {
    let info = metadata(fd)?;
    // SAFETY: getuid cannot fail.
    if !info.is_dir() || info.uid() != unsafe { libc::getuid() } || info.mode() & 0o7777 != 0o700 {
        return Err(io::Error::other("Güvensiz çalışma zamanı dizini"));
    }
    Ok(())
}

const DIR_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

/// Opens `<runtime>/kapi` (created 0700 when `create`), after checking both directories.
/// `runtime` defaults to `$XDG_RUNTIME_DIR` and must be absolute.
pub fn open_kapi_dir(runtime: Option<&Path>, create: bool) -> io::Result<OwnedFd> {
    let env = std::env::var_os("XDG_RUNTIME_DIR");
    let base = runtime
        .map(Path::as_os_str)
        .or(env.as_deref())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("Çalışma zamanı dizini yok"))?;
    if !Path::new(base).is_absolute() {
        return Err(io::Error::other("Çalışma zamanı dizini yok"));
    }
    let path = cstr(base.as_bytes())?;
    // SAFETY: valid NUL-terminated path.
    let root = owned(unsafe { libc::open(path.as_ptr(), DIR_FLAGS) })?;
    private_directory(&root)?;
    let name = cstr(b"kapi")?;
    if create {
        // SAFETY: valid fd and path.
        let made = unsafe { libc::mkdirat(root.as_raw_fd(), name.as_ptr(), 0o700) };
        if made != 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: valid fd and path.
    let directory = owned(unsafe { libc::openat(root.as_raw_fd(), name.as_ptr(), DIR_FLAGS) })?;
    private_directory(&directory)?;
    Ok(directory)
}

/// `openat(2)` relative to a pinned directory, `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC` added.
pub fn open_in(dir: &OwnedFd, name: &str, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
    let name = cstr(name.as_bytes())?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: valid fd and path; the mode is only read when O_CREAT is set.
    owned(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, mode as libc::c_uint) })
}

/// A regular file owned by us, mode 0600, one link (the identity and tray-lock files).
pub fn private_file(fd: &OwnedFd) -> io::Result<std::fs::Metadata> {
    let info = metadata(fd)?;
    // SAFETY: getuid cannot fail.
    let mine = info.uid() == unsafe { libc::getuid() };
    if !info.file_type().is_file()
        || info.file_type().is_symlink()
        || !mine
        || info.mode() & 0o7777 != 0o600
        || info.nlink() != 1
    {
        return Err(io::Error::other("Güvensiz dosya"));
    }
    Ok(info)
}
