//! K57: an owner-only way to read the one-time setup code again. A Unix domain socket in the
//! data directory (`kapi-setup.sock`, mode 0600) answers one line to a process of the server's
//! own uid (`SO_PEERCRED`): `code <CODE>`, `void` (the attempt ceiling voided the code) or
//! `none` (setup is over). The socket exists only while setup mode is pending: its task removes
//! the file as soon as the vault is created, and the file is removed on shutdown and on drop.
//! The code lives in memory only (see `SetupGate`); nothing is written to disk.
//! The CLI is `kapi setup-code --data-dir D` (`docker compose exec kapi kapi setup-code --data-dir /data`).
use crate::owner_socket::{OwnerListener, OwnerSocket};
use crate::sessions::lock;
use crate::state::AppState;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// File name inside the data directory.
pub const SOCKET_NAME: &str = "kapi-setup.sock";
const POLL: Duration = Duration::from_millis(500);

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_NAME)
}

/// A bound socket; the file is removed when setup ends, on [`SetupSocket::close`] and on drop.
pub struct SetupSocket(OwnerSocket);

impl SetupSocket {
    /// Binds `<data_dir>/kapi-setup.sock` (0600) when setup mode is pending. `None` otherwise or
    /// when the socket cannot be created (the log still carries the code).
    pub fn start(state: Arc<AppState>) -> Option<Self> {
        if !state.setup_active() {
            return None;
        }
        let path = socket_path(&state.cfg.data_dir);
        let listener = OwnerListener::bind(&path)?;
        let task = tokio::spawn(serve(state, listener, path.clone()));
        Some(Self(OwnerSocket::new(path, task)))
    }

    pub fn close(self) {
        drop(self.0);
    }
}

fn reply(state: &AppState) -> String {
    match lock(&state.setup.code).as_ref() {
        None => "none\n".to_owned(),
        Some(gate) => match gate.active_code() {
            Some(code) => format!("code {code}\n"),
            None => "void\n".to_owned(),
        },
    }
}

async fn serve(state: Arc<AppState>, listener: OwnerListener, path: PathBuf) {
    loop {
        tokio::select! {
            mut stream = listener.accept_owner() => {
                let text = reply(&state);
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    let _ = stream.write_all(text.as_bytes()).await;
                    let _ = stream.shutdown().await;
                })
                .await;
            }
            () = tokio::time::sleep(POLL) => {
                if !state.setup_active() {
                    // the vault exists now: the socket has nothing left to say
                    let _ = std::fs::remove_file(&path);
                    return;
                }
            }
        }
    }
}
