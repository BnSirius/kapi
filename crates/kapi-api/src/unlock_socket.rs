//! V3: an owner-only unlock channel that is independent of the network limiter. A Unix domain
//! socket in the data directory (`kapi-unlock.sock`, mode 0600) accepts one password per
//! connection from a process of the server's own uid (`SO_PEERCRED`) and unlocks the vault.
//! It has its own slow limiter (one attempt per [`MIN_INTERVAL`]), so network failures from the
//! internet can never lock the owner out of it. The CLI is `kapi unlock --data-dir D`
//! (`docker compose exec kapi kapi unlock --data-dir /data`).
//!
//! Protocol: the client sends the password as one line; the server answers one line:
//! `ok`, `wrong`, `wait <seconds>` (not even tried) or `error`.
use crate::state::AppState;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::Instant;

/// File name inside the data directory.
pub const SOCKET_NAME: &str = "kapi-unlock.sock";
/// Minimum spacing between two password attempts on the socket.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);
const LINE_LIMIT: u64 = 4096;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_NAME)
}

/// A bound socket; the file is removed on [`UnlockSocket::close`] and on drop.
pub struct UnlockSocket {
    path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl UnlockSocket {
    /// Binds `<data_dir>/kapi-unlock.sock` (0600) and serves it. `None` when the socket cannot
    /// be created (path too long, read-only directory): the HTTP unlock paths keep working.
    pub fn start(state: Arc<AppState>) -> Option<Self> {
        let path = socket_path(&state.cfg.data_dir);
        // a stale socket file of a crashed run; never remove anything that is not a socket
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            use std::os::unix::fs::FileTypeExt;
            if !meta.file_type().is_socket() {
                return None;
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path).ok()?;
        use std::os::unix::fs::PermissionsExt;
        if std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        let task = tokio::spawn(accept_loop(state, listener));
        Some(Self { path, task })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn close(self) {
        // Drop does the work
    }
}

impl Drop for UnlockSocket {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn accept_loop(state: Arc<AppState>, listener: UnixListener) {
    // SAFETY: geteuid has no preconditions.
    let own_uid = unsafe { libc::geteuid() };
    let mut last_attempt: Option<Instant> = None;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if stream.peer_cred().map(|c| c.uid()).ok() != Some(own_uid) {
            continue; // dropped: no reply to a foreign uid
        }
        // one connection at a time: the single-slot loop is itself part of the rate limit
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            handle(&state, stream, &mut last_attempt),
        )
        .await;
    }
}

async fn handle(state: &Arc<AppState>, mut stream: UnixStream, last: &mut Option<Instant>) {
    let mut password = String::new();
    {
        let mut reader = BufReader::new((&mut stream).take(LINE_LIMIT));
        match tokio::time::timeout(READ_TIMEOUT, reader.read_line(&mut password)).await {
            Ok(Ok(n)) if n > 0 => {}
            _ => return,
        }
    }
    let password = password.trim_end_matches(['\n', '\r']);
    let reply = attempt(state, password, last).await;
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn attempt(state: &Arc<AppState>, password: &str, last: &mut Option<Instant>) -> String {
    if let Some(at) = *last {
        let elapsed = at.elapsed();
        if elapsed < MIN_INTERVAL {
            let wait = (MIN_INTERVAL - elapsed).as_secs_f64().ceil() as u64;
            return format!("wait {}\n", wait.max(1));
        }
    }
    *last = Some(Instant::now());
    let _lifecycle = state.lifecycle.lock().await;
    if !state.locked() {
        return "ok\n".to_owned();
    }
    match state.unlock(password).await {
        Ok(()) => "ok\n".to_owned(),
        Err(crate::OpenFail::Password) => "wrong\n".to_owned(),
        Err(crate::OpenFail::KeyfileFormat) => "old\n".to_owned(),
        Err(crate::OpenFail::Storage) => "failed\n".to_owned(),
    }
}
