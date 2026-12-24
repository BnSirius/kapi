//! Shared owner-only Unix domain socket lifecycle (`0600` permissions and `SO_PEERCRED` uid
//! enforcement).
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;

/// Returns the current process effective user id.
pub(crate) fn own_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Returns `true` iff `stream`'s `SO_PEERCRED` effective uid matches `expected_uid`.
pub(crate) fn is_owner_peer(stream: &UnixStream, expected_uid: u32) -> bool {
    stream.peer_cred().map(|c| c.uid()).ok() == Some(expected_uid)
}

/// A bound owner-only Unix domain socket listener.
pub(crate) struct OwnerListener {
    listener: UnixListener,
    own_uid: u32,
}

impl OwnerListener {
    /// Requires a private parent directory owned by this uid.
    /// Removes a stale socket at `path` (refusing non-socket files), binds a new
    /// [`UnixListener`], and restricts its permissions to `0o600`.
    pub(crate) fn bind(path: &Path) -> Option<Self> {
        let own_uid = own_uid();
        let parent = std::fs::symlink_metadata(path.parent()?).ok()?;
        if !parent.is_dir() || parent.uid() != own_uid || parent.mode() & 0o077 != 0 {
            return None;
        }
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return None;
            }
            let _ = std::fs::remove_file(path);
        }
        let listener = UnixListener::bind(path).ok()?;
        if std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).is_err() {
            let _ = std::fs::remove_file(path);
            return None;
        }
        Some(Self { listener, own_uid })
    }

    /// Accepts one connection from the server's own uid, sleeping briefly on transient accept
    /// errors and dropping foreign-uid connections without replying. Cancel-safe.
    pub(crate) async fn accept_owner(&self) -> UnixStream {
        loop {
            let Ok((stream, _)) = self.listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            if is_owner_peer(&stream, self.own_uid) {
                return stream;
            }
        }
    }
}

/// Task and path guard for a bound owner-only socket; aborts the task and removes the socket file
/// on drop.
pub(crate) struct OwnerSocket {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl OwnerSocket {
    pub(crate) fn new(path: PathBuf, task: JoinHandle<()>) -> Self {
        Self { path, task }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for OwnerSocket {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn bind_refuses_regular_file_and_sets_owner_only_mode() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let non_socket = dir.path().join("plain");
        std::fs::write(&non_socket, b"keep").unwrap();
        assert!(OwnerListener::bind(&non_socket).is_none());
        assert_eq!(std::fs::read(&non_socket).unwrap(), b"keep");

        let sock_path = dir.path().join("owner.sock");
        let listener = OwnerListener::bind(&sock_path).expect("socket binds");
        let mode = std::fs::symlink_metadata(&sock_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let task = tokio::spawn(async move {
            let mut stream = listener.accept_owner().await;
            let _ = stream.write_all(b"ok\n").await;
        });
        let mut client = UnixStream::connect(&sock_path).await.unwrap();
        let mut buf = String::new();
        client.read_to_string(&mut buf).await.unwrap();
        assert_eq!(buf, "ok\n");
        task.await.unwrap();

        // Rebinding replaces a stale socket file cleanly.
        let rebound = OwnerListener::bind(&sock_path).expect("stale socket replaced");
        let guard = OwnerSocket::new(
            sock_path.clone(),
            tokio::spawn(async move { drop(rebound) }),
        );
        assert_eq!(guard.path(), sock_path.as_path());
        drop(guard);
        assert!(!sock_path.exists());
    }
}
