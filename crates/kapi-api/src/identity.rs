//! Ephemeral per-port server identity for local control clients (Python `api/identity.py`).
//!
//! The private runtime directory is the trust anchor. The secret lives in
//! `server-<port>.key` (0600, one link, 32 bytes) and only this process's file is
//! unlinked at shutdown. The key file stays open (`O_CLOEXEC`) for the identity's whole
//! life, so its inode cannot be recycled for a successor's file; shutdown compares
//! `st_dev`/`st_ino` of the name against that held descriptor before unlinking. A missing or unsafe runtime directory means *no identity*: the
//! server and password panel still work, the tray cannot authenticate (fail closed).
//! Per decision G14 the file name derives from the **bind** port.
use crate::sessions::lock;
use crate::util::{b64url, hmac_sha256, same_bytes};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Mutex;

const DOMAIN: &[u8] = b"kapi-identity-v1";
const CONTROL_DOMAIN: &[u8] = b"kapi-local-control-v1";

/// Strict 43-character unpadded base64url encoding of exactly 32 bytes.
pub fn decode_nonce(value: &str) -> Option<[u8; 32]> {
    if value.len() != 43
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let raw: [u8; 32] = URL_SAFE_NO_PAD.decode(value).ok()?.try_into().ok()?;
    (b64url(&raw) == value).then_some(raw)
}

pub fn proof(secret: &[u8], nonce: &[u8], port: u16) -> [u8; 32] {
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(nonce);
    message.extend_from_slice(&port.to_be_bytes());
    hmac_sha256(secret, &message)
}

pub fn local_control_credential(secret: &[u8], port: u16) -> String {
    let mut message = CONTROL_DOMAIN.to_vec();
    message.extend_from_slice(&port.to_be_bytes());
    format!("kapi_local_{}", b64url(&hmac_sha256(secret, &message)))
}

struct Held {
    secret: [u8; 32],
    directory: OwnedFd,
    /// Keeps the key file's inode allocated so a successor can never reuse its number.
    file: File,
    filename: CString,
}

pub struct ServerIdentity {
    port: u16,
    runtime_dir: Option<PathBuf>,
    held: Mutex<Option<Held>>,
}

fn cstr(text: &str) -> Option<CString> {
    CString::new(text).ok()
}

fn open_dir(parent: Option<&OwnedFd>, name: &CString) -> Option<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let at = parent.map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd);
    // SAFETY: valid NUL-terminated name; the descriptor is owned on success.
    let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
    // SAFETY: `fd` is a fresh descriptor we own.
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

fn private_dir(fd: &OwnedFd) -> bool {
    // SAFETY: borrowing the raw descriptor only for fstat through `File`.
    let file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
    file.metadata().is_ok_and(|m| {
        m.is_dir() && m.uid() == unsafe { libc::getuid() } && m.mode() & 0o7777 == 0o700
    })
}

impl ServerIdentity {
    pub fn new(port: u16, runtime_dir: Option<PathBuf>) -> Self {
        Self {
            port,
            runtime_dir,
            held: Mutex::new(None),
        }
    }

    pub fn filename(&self) -> String {
        format!("server-{}.key", self.port)
    }

    pub fn start(&self) {
        self.close();
        let _ = self.try_start().map(|held| *lock(&self.held) = Some(held));
    }

    fn try_start(&self) -> Option<Held> {
        let base = match &self.runtime_dir {
            Some(path) => path.clone(),
            None => PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?),
        };
        if !base.is_absolute() || !(1..=65_535).contains(&self.port) {
            return None;
        }
        let root = open_dir(None, &cstr(base.to_str()?)?)?;
        if !private_dir(&root) {
            return None;
        }
        let kapi = cstr("kapi")?;
        // SAFETY: valid fd and name; EEXIST is the expected second-start case.
        unsafe { libc::mkdirat(root.as_raw_fd(), kapi.as_ptr(), 0o700) };
        let directory = open_dir(Some(&root), &kapi)?;
        if !private_dir(&directory) {
            return None;
        }
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).ok()?;
        let mut suffix = [0u8; 16];
        getrandom::getrandom(&mut suffix).ok()?;
        let temporary = cstr(&format!(".identity-{}", hex::encode(suffix)))?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid fd/name; ownership of the new descriptor moves into `File`.
        let fd = unsafe { libc::openat(directory.as_raw_fd(), temporary.as_ptr(), flags, 0o600) };
        if fd < 0 {
            return None;
        }
        // SAFETY: `fd` is fresh and owned.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let outcome = (|| {
            // SAFETY: fchmod on our own descriptor.
            if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
                return None;
            }
            file.write_all(&secret).ok()?;
            file.sync_all().ok()?;
            let filename = cstr(&self.filename())?;
            // SAFETY: both names are valid and live in the same pinned directory.
            let moved = unsafe {
                libc::renameat(
                    directory.as_raw_fd(),
                    temporary.as_ptr(),
                    directory.as_raw_fd(),
                    filename.as_ptr(),
                )
            };
            (moved == 0).then_some(filename)
        })();
        // SAFETY: removes the temporary name if the rename did not consume it.
        unsafe { libc::unlinkat(directory.as_raw_fd(), temporary.as_ptr(), 0) };
        let filename = outcome?;
        Some(Held {
            secret,
            directory,
            file,
            filename,
        })
    }

    /// Removes only this process's file (never a successor's): the name must still refer
    /// to the same device and inode as the descriptor held since creation.
    pub fn close(&self) {
        let Some(held) = lock(&self.held).take() else {
            return;
        };
        let Ok(own) = held.file.metadata() else {
            return;
        };
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: valid dir fd/name and a writable stat buffer.
        let seen = unsafe {
            libc::fstatat(
                held.directory.as_raw_fd(),
                held.filename.as_ptr(),
                &mut info,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        // The casts only widen on platforms where `st_dev`/`st_ino` are narrower than u64.
        #[allow(clippy::useless_conversion)]
        let same = u64::from(info.st_dev) == own.dev() && u64::from(info.st_ino) == own.ino();
        if seen == 0 && same {
            // SAFETY: as above.
            unsafe { libc::unlinkat(held.directory.as_raw_fd(), held.filename.as_ptr(), 0) };
        }
    }

    /// `Some(proof)` for a valid nonce; `Err(false)` = bad nonce, `Err(true)` = no secret.
    pub fn answer(&self, nonce: &str) -> Result<String, bool> {
        let raw = decode_nonce(nonce).ok_or(false)?;
        let held = lock(&self.held);
        let held = held.as_ref().ok_or(true)?;
        Ok(b64url(&proof(&held.secret, &raw, self.port)))
    }

    pub fn control_credential(&self) -> Option<String> {
        lock(&self.held)
            .as_ref()
            .map(|h| local_control_credential(&h.secret, self.port))
    }

    pub fn matches_control(&self, presented: &str) -> bool {
        self.control_credential()
            .is_some_and(|c| same_bytes(presented.as_bytes(), c.as_bytes()))
    }
}

impl Drop for ServerIdentity {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn runtime() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[test]
    fn nonce_is_strict() {
        let nonce = b64url(&[7u8; 32]);
        assert_eq!(decode_nonce(&nonce), Some([7u8; 32]));
        let trailing = format!("{}B", "A".repeat(42)); // non-zero trailing bits: not canonical
        for bad in [
            "",
            "short",
            &format!("{nonce}="),
            &nonce.replace('B', "+"),
            trailing.as_str(),
        ] {
            assert_eq!(decode_nonce(bad), None, "{bad}");
        }
        assert!(
            decode_nonce(&"A".repeat(43)).is_some(),
            "all-zero bytes are canonical"
        );
    }

    #[test]
    fn identity_file_proof_and_cleanup() {
        let dir = runtime();
        let identity = ServerIdentity::new(8765, Some(dir.path().to_owned()));
        assert!(identity.control_credential().is_none());
        assert_eq!(identity.answer(&b64url(&[1u8; 32])), Err(true));
        identity.start();
        let file = dir.path().join("kapi").join("server-8765.key");
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(
            (meta.len(), meta.mode() & 0o777, meta.nlink()),
            (32, 0o600, 1)
        );
        let secret = std::fs::read(&file).unwrap();
        let nonce = [9u8; 32];
        assert_eq!(
            identity.answer(&b64url(&nonce)).unwrap(),
            b64url(&proof(&secret, &nonce, 8765))
        );
        let credential = identity.control_credential().unwrap();
        assert_eq!(credential.len(), 54);
        assert!(identity.matches_control(&credential));
        assert!(!identity.matches_control("kapi_local_x"));
        // a successor's file is never removed by the predecessor
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, b"successor").unwrap();
        identity.close();
        assert!(file.exists());
        assert_eq!(std::fs::read(&file).unwrap(), b"successor");
    }

    #[test]
    fn close_removes_its_own_file() {
        let dir = runtime();
        let identity = ServerIdentity::new(8766, Some(dir.path().to_owned()));
        identity.start();
        let file = dir.path().join("kapi").join("server-8766.key");
        assert!(file.exists());
        identity.close();
        assert!(!file.exists());
        assert!(identity.control_credential().is_none());
    }

    #[test]
    fn an_unsafe_runtime_directory_yields_no_identity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let identity = ServerIdentity::new(8765, Some(dir.path().to_owned()));
        identity.start();
        assert!(identity.control_credential().is_none());
        assert!(!dir.path().join("kapi").exists());
    }
}
