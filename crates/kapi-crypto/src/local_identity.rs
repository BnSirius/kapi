//! Local per-port server identity protocol and private runtime directory pinning.
//!
//! The private runtime directory (`$XDG_RUNTIME_DIR/kapi` or an explicit absolute path) is the
//! trust anchor: every directory component checked here must be owned by the caller with mode
//! `0700`, opened with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`. The 32-byte server secret lives in
//! `server-<port>.key` (regular file, mode `0600`, single hard link) and is kept open by the
//! server handle so its inode cannot be recycled for a successor's file before shutdown unlinks
//! it.
use crate::{Secret, SecretBytes};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::path::Path;

const DOMAIN: &[u8] = b"kapi-identity-v1";
const CONTROL_DOMAIN: &[u8] = b"kapi-local-control-v1";
pub const CONTROL_PREFIX: &str = "kapi_local_";
pub const SECRET_LEN: usize = 32;
pub const NONCE_LEN: usize = 32;
pub const NONCE_ENCODED_LEN: usize = 43;

pub fn identity_filename(port: u16) -> String {
    format!("server-{port}.key")
}

pub fn encode_b64url(value: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(value)
}

/// Strict 43-character unpadded canonical base64url encoding of exactly 32 bytes.
pub fn decode_nonce(value: &str) -> Option<[u8; NONCE_LEN]> {
    if value.len() != NONCE_ENCODED_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let raw: [u8; NONCE_LEN] = URL_SAFE_NO_PAD.decode(value).ok()?.try_into().ok()?;
    (encode_b64url(&raw) == value).then_some(raw)
}

/// RFC 2104 HMAC-SHA256 with zeroized key schedule buffers.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = Zeroizing::new([0u8; 64]);
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Zeroizing::new([0u8; 64]);
    let mut opad = Zeroizing::new([0u8; 64]);
    for i in 0..64 {
        ipad[i] = block[i] ^ 0x36;
        opad[i] = block[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad.as_slice());
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad.as_slice());
    outer.update(inner);
    outer.finalize().into()
}

/// Domain-separated proof for `POST /v1/identity`: `HMAC-SHA256(secret, DOMAIN || nonce || port_be)`.
pub fn proof(secret: &[u8], nonce: &[u8], port: u16) -> [u8; 32] {
    let mut message = Vec::with_capacity(DOMAIN.len() + nonce.len() + 2);
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(nonce);
    message.extend_from_slice(&port.to_be_bytes());
    hmac_sha256(secret, &message)
}

/// Domain-separated bearer token for local control requests on `port`.
pub fn local_control_credential(secret: &[u8], port: u16) -> Secret<String> {
    let mut message = Vec::with_capacity(CONTROL_DOMAIN.len() + 2);
    message.extend_from_slice(CONTROL_DOMAIN);
    message.extend_from_slice(&port.to_be_bytes());
    let mac = Zeroizing::new(hmac_sha256(secret, &message));
    let encoded = Zeroizing::new(encode_b64url(&*mac));
    Secret::new(format!("{CONTROL_PREFIX}{}", *encoded))
}

/// Constant-time equality on byte slices (length equality is checked explicitly).
pub fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

#[cfg(unix)]
const DIR_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

#[cfg(unix)]
fn cstr(value: &[u8]) -> io::Result<CString> {
    CString::new(value).map_err(|_| io::ErrorKind::InvalidInput.into())
}

#[cfg(unix)]
fn owned_fd(fd: libc::c_int) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor returned by open(2)/openat(2).
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn fd_metadata(fd: &OwnedFd) -> io::Result<std::fs::Metadata> {
    File::from(fd.try_clone()?).metadata()
}

#[cfg(unix)]
fn check_private_dir(fd: &OwnedFd) -> io::Result<()> {
    let info = fd_metadata(fd)?;
    // SAFETY: getuid cannot fail.
    if !info.is_dir() || info.uid() != unsafe { libc::getuid() } || info.mode() & 0o7777 != 0o700 {
        return Err(io::Error::other("Güvensiz çalışma zamanı dizini"));
    }
    Ok(())
}

/// Opens `<runtime>/kapi` (creating it with mode `0700` when `create` is true), pinning and
/// validating both directories by descriptor without following final symlinks or repairing an
/// untrusted directory. `runtime` defaults to `$XDG_RUNTIME_DIR` and must be absolute.
#[cfg(unix)]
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
    let root = owned_fd(unsafe { libc::openat(libc::AT_FDCWD, path.as_ptr(), DIR_FLAGS) })?;
    check_private_dir(&root)?;
    let name = cstr(b"kapi")?;
    if create {
        // SAFETY: valid fd and NUL-terminated directory name.
        let made = unsafe { libc::mkdirat(root.as_raw_fd(), name.as_ptr(), 0o700) };
        if made != 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: valid fd and NUL-terminated directory name.
    let directory = owned_fd(unsafe { libc::openat(root.as_raw_fd(), name.as_ptr(), DIR_FLAGS) })?;
    check_private_dir(&directory)?;
    Ok(directory)
}

/// `openat(2)` relative to a pinned directory with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC` enforced.
#[cfg(unix)]
pub fn open_in(dir: &OwnedFd, name: &str, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
    let name = cstr(name.as_bytes())?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: valid fd and path; `mode` is only read when O_CREAT is set.
    owned_fd(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, mode as libc::c_uint) })
}

/// Verifies a descriptor refers to a regular file owned by us with mode `0600` and one hard link.
#[cfg(unix)]
pub fn private_file(fd: &OwnedFd) -> io::Result<std::fs::Metadata> {
    let info = fd_metadata(fd)?;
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

/// Reads `<runtime>/kapi/server-<port>.key` with full directory, symlink, owner, mode, link, and
/// exact-length verification.
#[cfg(unix)]
pub fn read_secret(port: u16, runtime: Option<&Path>) -> io::Result<SecretBytes<SECRET_LEN>> {
    if port == 0 {
        return Err(io::Error::other("Geçersiz port"));
    }
    let directory = open_kapi_dir(runtime, false)?;
    let fd = open_in(&directory, &identity_filename(port), libc::O_RDONLY, 0)?;
    if private_file(&fd)?.len() != SECRET_LEN as u64 {
        return Err(io::Error::other("Güvensiz kimlik dosyası"));
    }
    let mut file = File::from(fd);
    let mut secret = Zeroizing::new([0u8; SECRET_LEN + 1]);
    let mut filled = 0;
    while filled < secret.len() {
        match file.read(&mut secret[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    if filled != SECRET_LEN {
        return Err(io::Error::other("Geçersiz kimlik dosyası"));
    }
    let mut out = Zeroizing::new([0u8; SECRET_LEN]);
    out.copy_from_slice(&secret[..SECRET_LEN]);
    Ok(SecretBytes::new(std::mem::take(&mut *out)))
}

/// Server-write handle for a published `server-<port>.key` identity file.
///
/// Keeps the key file descriptor open (`O_CLOEXEC`) for its entire lifetime so the inode cannot
/// be recycled for a successor's file; dropping removes the name only if `fstatat` still matches
/// this descriptor's `(st_dev, st_ino)`.
#[cfg(unix)]
pub struct PublishedIdentity {
    port: u16,
    secret: SecretBytes<SECRET_LEN>,
    directory: OwnedFd,
    file: File,
    filename: CString,
}

#[cfg(unix)]
impl PublishedIdentity {
    pub fn publish(port: u16, runtime_dir: Option<&Path>) -> io::Result<Self> {
        if port == 0 {
            return Err(io::Error::other("Geçersiz port"));
        }
        let directory = open_kapi_dir(runtime_dir, true)?;
        let mut raw_secret = Zeroizing::new([0u8; SECRET_LEN]);
        getrandom::getrandom(raw_secret.as_mut())
            .map_err(|_| io::Error::other("Rastgele üretim başarısız"))?;
        let secret = SecretBytes::new(std::mem::take(&mut *raw_secret));
        let mut suffix = [0u8; 16];
        getrandom::getrandom(&mut suffix)
            .map_err(|_| io::Error::other("Rastgele üretim başarısız"))?;
        let temporary = format!(".identity-{:032x}", u128::from_be_bytes(suffix));
        let fd = open_in(
            &directory,
            &temporary,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        let mut file = File::from(fd);
        let filename = identity_filename(port);
        let outcome = (|| -> io::Result<CString> {
            // SAFETY: fchmod on our own live descriptor.
            if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
                return Err(io::Error::last_os_error());
            }
            file.write_all(secret.bytes())?;
            file.sync_all()?;
            let tmp_c = cstr(temporary.as_bytes())?;
            let dst_c = cstr(filename.as_bytes())?;
            // SAFETY: both names are valid NUL-terminated strings in the same pinned directory.
            if unsafe {
                libc::renameat(
                    directory.as_raw_fd(),
                    tmp_c.as_ptr(),
                    directory.as_raw_fd(),
                    dst_c.as_ptr(),
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(dst_c)
        })();
        if outcome.is_err() {
            if let Ok(tmp_c) = cstr(temporary.as_bytes()) {
                // SAFETY: removes the temporary name because the rename did not consume it.
                unsafe { libc::unlinkat(directory.as_raw_fd(), tmp_c.as_ptr(), 0) };
            }
        }
        let filename = outcome?;
        Ok(Self {
            port,
            secret,
            directory,
            file,
            filename,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn answer_raw(&self, nonce: &[u8; NONCE_LEN]) -> String {
        encode_b64url(&proof(self.secret.bytes(), nonce, self.port))
    }

    pub fn answer(&self, nonce: &str) -> Option<String> {
        let raw = decode_nonce(nonce)?;
        Some(self.answer_raw(&raw))
    }

    pub fn control_credential(&self) -> Secret<String> {
        local_control_credential(self.secret.bytes(), self.port)
    }

    pub fn matches_control(&self, presented: &str) -> bool {
        let expected = self.control_credential();
        same_bytes(presented.as_bytes(), expected.as_bytes())
    }
}

#[cfg(unix)]
impl Drop for PublishedIdentity {
    fn drop(&mut self) {
        let Ok(own) = self.file.metadata() else {
            return;
        };
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: valid dir fd/name and a writable stat buffer.
        let seen = unsafe {
            libc::fstatat(
                self.directory.as_raw_fd(),
                self.filename.as_ptr(),
                &mut info,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        // The casts only widen on platforms where `st_dev`/`st_ino` are narrower than u64.
        #[allow(clippy::useless_conversion)]
        let same = u64::from(info.st_dev) == own.dev() && u64::from(info.st_ino) == own.ino();
        if seen == 0 && same {
            // SAFETY: valid dir fd and NUL-terminated filename.
            unsafe { libc::unlinkat(self.directory.as_raw_fd(), self.filename.as_ptr(), 0) };
        }
    }
}

/// Client-prove handle bound to a single port and secret read from `server-<port>.key`.
#[cfg(unix)]
pub struct ClientIdentity {
    port: u16,
    secret: SecretBytes<SECRET_LEN>,
}

#[cfg(unix)]
impl ClientIdentity {
    pub fn open(port: u16, runtime_dir: Option<&Path>) -> io::Result<Self> {
        Ok(Self {
            port,
            secret: read_secret(port, runtime_dir)?,
        })
    }

    pub fn from_secret(port: u16, secret: SecretBytes<SECRET_LEN>) -> Self {
        Self { port, secret }
    }

    pub fn verify_proof(&self, nonce: &[u8; NONCE_LEN], presented_b64: &str) -> bool {
        let Some(presented) = decode_nonce(presented_b64) else {
            return false;
        };
        same_bytes(&presented, &proof(self.secret.bytes(), nonce, self.port))
    }

    pub fn control_credential(&self) -> Secret<String> {
        local_control_credential(self.secret.bytes(), self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn private_runtime(mode: u32) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let kapi = root.path().join("kapi");
        std::fs::create_dir(&kapi).unwrap();
        std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(mode)).unwrap();
        root
    }

    #[test]
    fn hmac_matches_rfc4231_vectors() {
        assert_eq!(
            hex::encode(hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex::encode(hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First",
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn nonce_decoding_is_strict_and_credential_is_domain_separated() {
        let nonce = encode_b64url(&[7u8; 32]);
        assert_eq!(decode_nonce(&nonce), Some([7u8; 32]));
        let trailing = format!("{}B", "A".repeat(42));
        for bad in [
            "",
            "short",
            &format!("{nonce}="),
            &nonce.replace('B', "+"),
            trailing.as_str(),
        ] {
            assert_eq!(decode_nonce(bad), None, "{bad}");
        }
        assert!(decode_nonce(&"A".repeat(43)).is_some());

        let secret = [3u8; 32];
        let cred = local_control_credential(&secret, 8765);
        assert!(cred.starts_with(CONTROL_PREFIX));
        assert_eq!(cred.len(), 54);
        assert_ne!(
            cred.as_str(),
            local_control_credential(&secret, 8766).as_str()
        );
        assert_ne!(
            proof(&secret, &[1; 32], 8765),
            proof(&secret, &[2; 32], 8765)
        );
    }

    #[cfg(unix)]
    #[test]
    fn server_write_to_client_prove_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

        let published = PublishedIdentity::publish(8765, Some(dir.path())).unwrap();
        let file = dir.path().join("kapi").join("server-8765.key");
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(
            (meta.len(), meta.mode() & 0o7777, meta.nlink()),
            (32, 0o600, 1)
        );
        let kapi_meta = std::fs::metadata(dir.path().join("kapi")).unwrap();
        assert_eq!(kapi_meta.mode() & 0o7777, 0o700);

        let client = ClientIdentity::open(8765, Some(dir.path())).unwrap();
        let nonce = [9u8; 32];
        let nonce_b64 = encode_b64url(&nonce);
        let presented_proof = published.answer(&nonce_b64).unwrap();
        assert!(client.verify_proof(&nonce, &presented_proof));
        assert!(!client.verify_proof(&[8u8; 32], &presented_proof));
        assert!(!client.verify_proof(&nonce, "invalid"));
        assert!(published.answer("invalid").is_none());

        let wrong_port =
            ClientIdentity::from_secret(8766, read_secret(8765, Some(dir.path())).unwrap());
        assert!(!wrong_port.verify_proof(&nonce, &presented_proof));

        let client_cred = client.control_credential();
        assert!(published.matches_control(&client_cred));
        assert!(!published.matches_control(&wrong_port.control_credential()));
        assert!(!published.matches_control("kapi_local_forged"));

        drop(published);
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn successor_file_is_not_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let published = PublishedIdentity::publish(8766, Some(dir.path())).unwrap();
        let file = dir.path().join("kapi").join("server-8766.key");
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, b"successor").unwrap();
        drop(published);
        assert!(file.exists());
        assert_eq!(std::fs::read(&file).unwrap(), b"successor");
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_must_be_private_and_exactly_32_bytes() {
        let root = private_runtime(0o700);
        let file = root.path().join("kapi/server-8765.key");
        std::fs::write(&file, [9u8; 32]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_secret(8765, Some(root.path())).unwrap().bytes(),
            &[9u8; 32]
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        std::fs::write(&file, [9u8; 31]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        assert!(read_secret(0, Some(root.path())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_directories_and_symlinks_are_refused() {
        let loose_root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(loose_root.path(), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(PublishedIdentity::publish(8765, Some(loose_root.path())).is_err());
        assert!(!loose_root.path().join("kapi").exists());

        let loose = private_runtime(0o755);
        assert!(read_secret(8765, Some(loose.path())).is_err());

        let root = private_runtime(0o700);
        let target = root.path().join("real.key");
        std::fs::write(&target, [1u8; 32]).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("kapi/server-8765.key")).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        assert!(read_secret(8765, Some(Path::new("relative"))).is_err());
    }
}
