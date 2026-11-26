//! Atomic folder publisher (§3.2). Only DB-stored packets are published, always with the
//! exact stored bytes. No scanning, no import (5.6/5.7): stray `.tmp` files are never read.
//!
//! Write path under a pinned directory fd (`O_NOFOLLOW` at every step):
//! `.<uuid>.tmp` (`O_EXCL`, 0600) -> write all -> `fsync` -> close -> `renameat2(NOREPLACE)`
//! -> `fsync` of the month directory. The device directory is `flock`ed for the lifetime of
//! the [`Publisher`] (single-publisher lock).
use crate::error::{Error, Result};
use crate::probe::{Fault, NoProbe, Point, Probe};
use kapi_store::sync_outbox::MAX_PACKET_BYTES;
use kapi_store::Database;
use kapi_sync::canonical::is_uuid;
use kapi_sync::packet::{packet_sha256, Frame};
use kapi_sync::path::PacketPath;
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    /// This call wrote the final file.
    Written,
    /// The final file already held the same bytes (retry after a crash).
    AlreadyPresent,
}

pub struct Publisher {
    device_id: String,
    root: OwnedFd,
    device_dir: OwnedFd,
    probe: Arc<dyn Probe>,
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
fn io(op: &'static str) -> Error {
    Error::Io { op, errno: errno() }
}
fn cstr(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::UnsafePath("NUL in name"))
}

fn open_dir(parent: RawFd, name: &CStr) -> Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: valid fd and NUL-terminated name; the new descriptor is owned on success.
    let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
    if fd >= 0 {
        // SAFETY: fresh descriptor.
        return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
    }
    match errno() {
        libc::ELOOP | libc::ENOTDIR => Err(Error::UnsafePath("symlink or not a directory")),
        _ => Err(io("open directory")),
    }
}

/// `true` when the directory was created.
fn ensure_dir(parent: RawFd, name: &CStr) -> Result<(OwnedFd, bool)> {
    // SAFETY: valid fd and name.
    let made = unsafe { libc::mkdirat(parent, name.as_ptr(), 0o700) } == 0;
    if !made && errno() != libc::EEXIST {
        return Err(io("mkdir"));
    }
    Ok((open_dir(parent, name)?, made))
}

fn fsync(fd: RawFd, op: &'static str) -> Result<()> {
    // SAFETY: valid descriptor.
    if unsafe { libc::fsync(fd) } == 0 {
        return Ok(());
    }
    match errno() {
        libc::EINVAL | libc::ENOTSUP | libc::ENOSYS => Err(Error::UnsupportedDurability),
        _ => Err(io(op)),
    }
}

impl Publisher {
    /// Pins `root` (final component must not be a symlink), creates and locks
    /// `<root>/<device_id>`.
    pub fn open(root: &Path, device_id: &str) -> Result<Self> {
        Self::open_with(root, device_id, Arc::new(NoProbe))
    }

    pub fn open_with(root: &Path, device_id: &str, probe: Arc<dyn Probe>) -> Result<Self> {
        if !is_uuid(device_id, None) {
            return Err(Error::UnsafePath("device id"));
        }
        let path = cstr(root.to_str().ok_or(Error::UnsafePath("non UTF-8 root"))?)?;
        let root_fd = open_dir(libc::AT_FDCWD, &path)?;
        let (device_dir, created) = ensure_dir(root_fd.as_raw_fd(), &cstr(device_id)?)?;
        if created {
            fsync(root_fd.as_raw_fd(), "fsync root")?;
        }
        // SAFETY: flock on our own descriptor; held until it is closed.
        if unsafe { libc::flock(device_dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(match errno() {
                libc::EWOULDBLOCK => Error::Locked,
                _ => io("flock"),
            });
        }
        Ok(Self {
            device_id: device_id.to_owned(),
            root: root_fd,
            device_dir,
            probe,
        })
    }

    fn step(&self, point: Point) -> Result<()> {
        match self.probe.hit(point) {
            None => Ok(()),
            Some(Fault::Crash) => Err(Error::Injected(point)),
            Some(Fault::Unsupported) => Err(Error::UnsupportedDurability),
        }
    }

    /// Publish exact packet bytes at `<device>/<yyyy-mm>/<first>-<last>.packet`.
    pub fn publish(&self, bytes: &[u8]) -> Result<PublishOutcome> {
        let _ = &self.root;
        if bytes.is_empty() || bytes.len() > MAX_PACKET_BYTES {
            return Err(Error::BadPacket("size"));
        }
        let header = Frame::parse(bytes)?;
        let path = PacketPath::from_header(header.header())?;
        if path.device_id != self.device_id {
            return Err(Error::BadPacket("device id"));
        }
        let hash = packet_sha256(bytes);
        let month = cstr(&format!("{:04}-{:02}", path.year, path.month))?;
        let name = cstr(&format!(
            "{:016}-{:016}.packet",
            path.first_seq, path.last_seq
        ))?;
        let (dir, month_created) = ensure_dir(self.device_dir.as_raw_fd(), &month)?;
        let dirfd = dir.as_raw_fd();

        match self.existing_hash(dirfd, &name)? {
            Some(found) if found == hash => {
                // A crash may have hit between rename and directory fsync.
                self.sync_dirs(dirfd, month_created)?;
                return Ok(PublishOutcome::AlreadyPresent);
            }
            Some(_) => return Err(Error::LocalFork),
            None => {}
        }

        let tmp = cstr(&format!(".{}.tmp", kapi_store::sync_outbox::new_op_id()?))?;
        self.step(Point::TmpCreate)?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid fd/name; ownership of the descriptor moves into `File`.
        let fd = unsafe { libc::openat(dirfd, tmp.as_ptr(), flags, 0o600 as libc::c_uint) };
        if fd < 0 {
            return Err(io("create tmp"));
        }
        // SAFETY: fresh descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let written = self.write_tmp(&mut file, bytes);
        drop(file);
        if let Err(error) = written {
            if !matches!(error, Error::Injected(_)) {
                // SAFETY: removes only our own tmp name.
                unsafe { libc::unlinkat(dirfd, tmp.as_ptr(), 0) };
            }
            return Err(error);
        }
        self.step(Point::Rename)?;
        let outcome = self.rename_new(dirfd, &tmp, &name, &hash);
        if !matches!(outcome, Err(Error::Injected(_)))
            && !matches!(outcome, Ok(PublishOutcome::Written))
        {
            // SAFETY: the rename did not consume the tmp name.
            unsafe { libc::unlinkat(dirfd, tmp.as_ptr(), 0) };
        }
        let outcome = outcome?;
        self.step(Point::DirFsync)?;
        self.sync_dirs(dirfd, month_created)?;
        Ok(outcome)
    }

    /// Publish one control revision at `<device>/control/<revision:016>.control` with the
    /// same recipe as a packet (`.tmp` -> fsync -> `renameat2(NOREPLACE)` -> directory
    /// fsync). Only the owner calls this, with the exact stored bytes. An existing file with
    /// the same bytes is `AlreadyPresent`; different bytes are a `LocalFork` (never
    /// overwritten).
    pub fn publish_control(&self, revision: u64, bytes: &[u8]) -> Result<PublishOutcome> {
        if revision == 0 || bytes.is_empty() || bytes.len() > crate::folder::MAX_CONTROL_BYTES {
            return Err(Error::BadPacket("control size"));
        }
        let hash = hex::encode(Sha256::digest(bytes));
        let name = cstr(&format!("{revision:016}.control"))?;
        let (dir, created) = ensure_dir(self.device_dir.as_raw_fd(), c"control")?;
        let dirfd = dir.as_raw_fd();
        match self.existing_hash(dirfd, &name)? {
            Some(found) if found == hash => {
                self.sync_dirs(dirfd, created)?;
                return Ok(PublishOutcome::AlreadyPresent);
            }
            Some(_) => return Err(Error::LocalFork),
            None => {}
        }
        let tmp = cstr(&format!(".{}.tmp", kapi_store::sync_outbox::new_op_id()?))?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid fd/name; ownership of the descriptor moves into `File`.
        let fd = unsafe { libc::openat(dirfd, tmp.as_ptr(), flags, 0o600 as libc::c_uint) };
        if fd < 0 {
            return Err(io("create tmp"));
        }
        // SAFETY: fresh descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let written = self.write_tmp(&mut file, bytes);
        drop(file);
        if let Err(error) = written {
            // SAFETY: removes only our own tmp name.
            unsafe { libc::unlinkat(dirfd, tmp.as_ptr(), 0) };
            return Err(error);
        }
        let outcome = self.rename_new(dirfd, &tmp, &name, &hash);
        if !matches!(outcome, Ok(PublishOutcome::Written)) {
            // SAFETY: the rename did not consume the tmp name.
            unsafe { libc::unlinkat(dirfd, tmp.as_ptr(), 0) };
        }
        let outcome = outcome?;
        self.sync_dirs(dirfd, created)?;
        Ok(outcome)
    }

    fn write_tmp(&self, file: &mut File, bytes: &[u8]) -> Result<()> {
        // SAFETY: fchmod on our own descriptor (umask cannot widen it, this pins 0600).
        if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
            return Err(io("fchmod"));
        }
        self.step(Point::TmpWrite)?;
        let half = bytes.len() / 2;
        file.write_all(&bytes[..half]).map_err(|_| io("write"))?;
        self.step(Point::TmpWritePartial)?;
        file.write_all(&bytes[half..]).map_err(|_| io("write"))?;
        self.step(Point::FileFsync)?;
        fsync(file.as_raw_fd(), "fsync file")
    }

    fn rename_new(
        &self,
        dirfd: RawFd,
        tmp: &CStr,
        name: &CStr,
        hash: &str,
    ) -> Result<PublishOutcome> {
        // SAFETY: valid fds/names in one pinned directory; NOREPLACE never overwrites.
        let moved = unsafe {
            libc::renameat2(
                dirfd,
                tmp.as_ptr(),
                dirfd,
                name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if moved == 0 {
            return Ok(PublishOutcome::Written);
        }
        match errno() {
            libc::EEXIST => match self.existing_hash(dirfd, name)? {
                Some(found) if found == hash => Ok(PublishOutcome::AlreadyPresent),
                _ => Err(Error::LocalFork),
            },
            // Filesystem without RENAME_NOREPLACE: the device directory is flocked and
            // we checked the name above, so a plain rename is the documented fallback.
            libc::EINVAL | libc::ENOSYS => {
                // SAFETY: as above.
                let moved = unsafe { libc::renameat(dirfd, tmp.as_ptr(), dirfd, name.as_ptr()) };
                if moved == 0 {
                    Ok(PublishOutcome::Written)
                } else {
                    Err(io("rename"))
                }
            }
            _ => Err(io("rename")),
        }
    }

    fn sync_dirs(&self, month_fd: RawFd, month_created: bool) -> Result<()> {
        fsync(month_fd, "fsync directory")?;
        if month_created {
            fsync(self.device_dir.as_raw_fd(), "fsync device directory")?;
        }
        Ok(())
    }

    /// SHA-256 of the final file, `None` if it does not exist. Symlinks are rejected.
    fn existing_hash(&self, dirfd: RawFd, name: &CStr) -> Result<Option<String>> {
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: valid fd/name.
        let fd = unsafe { libc::openat(dirfd, name.as_ptr(), flags) };
        if fd < 0 {
            return match errno() {
                libc::ENOENT => Ok(None),
                libc::ELOOP => Err(Error::UnsafePath("final name is a symlink")),
                _ => Err(io("open final")),
            };
        }
        // SAFETY: fresh descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        if !file.metadata().map_err(|_| io("stat final"))?.is_file() {
            return Err(Error::UnsafePath("final name is not a regular file"));
        }
        let mut data = Vec::new();
        file.take(MAX_PACKET_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| io("read final"))?;
        if data.len() > MAX_PACKET_BYTES {
            return Err(Error::LocalFork);
        }
        Ok(Some(hex::encode(Sha256::digest(&data))))
    }

    /// Crash recovery and normal delivery: publish every `sealed` packet of this device
    /// in sequence order with the stored bytes, marking each `published`. Stops at the
    /// first error; later packets are not published past a failed one.
    pub fn publish_pending(&self, db: &Database) -> Result<Vec<(u64, u64)>> {
        let rows = db.read(|c| {
            c.all(
                "SELECT first_seq, last_seq, hash, packet FROM sync_packets \
                 WHERE author = ? AND publication_state = 'sealed' ORDER BY first_seq",
                [self.device_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                },
            )
        })?;
        let mut done = Vec::new();
        for (first, last, hash, bytes) in rows {
            if packet_sha256(&bytes) != hash {
                return Err(Error::BadPacket("stored bytes do not match stored hash"));
            }
            self.publish(&bytes)?;
            self.step(Point::PublishedMark)?;
            let device = self.device_id.as_str();
            db.transaction(|c| {
                c.execute(
                    "UPDATE sync_packets SET publication_state = 'published' \
                     WHERE author = ?1 AND first_seq = ?2 AND hash = ?3",
                    params![device, first, hash],
                )
            })?;
            done.push((first as u64, last as u64));
        }
        Ok(done)
    }
}
