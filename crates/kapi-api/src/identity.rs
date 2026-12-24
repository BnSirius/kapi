//! Ephemeral per-port server identity for local control clients.
//!
//! Delegates the wire format, private runtime directory pinning, atomic `0600` file creation,
//! and inode-verified shutdown cleanup to [`kapi_crypto::local_identity`]. A missing or unsafe
//! runtime directory means *no identity*: the server and password panel still work, the tray
//! cannot authenticate (fail closed). Per decision G14 the file name derives from the **bind**
//! port.
use crate::sessions::lock;
use kapi_crypto::local_identity::{self, PublishedIdentity};
use std::path::PathBuf;
use std::sync::Mutex;

pub use kapi_crypto::local_identity::{decode_nonce, proof};

pub fn local_control_credential(secret: &[u8], port: u16) -> String {
    local_identity::local_control_credential(secret, port).to_owned()
}

pub struct ServerIdentity {
    port: u16,
    runtime_dir: Option<PathBuf>,
    held: Mutex<Option<PublishedIdentity>>,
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
        local_identity::identity_filename(self.port)
    }

    pub fn start(&self) {
        self.close();
        if let Ok(held) = PublishedIdentity::publish(self.port, self.runtime_dir.as_deref()) {
            *lock(&self.held) = Some(held);
        }
    }

    /// Removes only this process's file (never a successor's): enforced by `PublishedIdentity`'s
    /// `Drop` implementation comparing `st_dev`/`st_ino` against the held descriptor.
    pub fn close(&self) {
        drop(lock(&self.held).take());
    }

    /// `Ok(proof)` for a valid nonce; `Err(false)` = bad nonce, `Err(true)` = no secret.
    pub fn answer(&self, nonce: &str) -> Result<String, bool> {
        let raw = decode_nonce(nonce).ok_or(false)?;
        let held = lock(&self.held);
        let held = held.as_ref().ok_or(true)?;
        Ok(held.answer_raw(&raw))
    }

    pub fn control_credential(&self) -> Option<String> {
        lock(&self.held)
            .as_ref()
            .map(|h| h.control_credential().to_owned())
    }

    pub fn matches_control(&self, presented: &str) -> bool {
        lock(&self.held)
            .as_ref()
            .is_some_and(|h| h.matches_control(presented))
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
    use crate::util::b64url;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn runtime() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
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
