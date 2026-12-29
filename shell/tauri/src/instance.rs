//! Single instance: the program that holds the per-port tray lock (`tray-<port>.lock`, see
//! `kapi_desktop::lifecycle::TrayLock`) is the instance. It also listens on a Unix socket
//! `<runtime>/kapi/app-<port>.sock` (0600, inside the 0700 owner-checked kapi runtime directory).
//! A second launch cannot take the lock, connects there, sends `show\n` and exits; the running
//! program answers `ok\n` and opens its window. Peers are checked with `SO_PEERCRED`.

use kapi_desktop::runtime::open_kapi_dir;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SHOW: &str = "show";
const REPLY: &str = "ok";
const MAX_LINE_BYTES: u64 = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// `<runtime>/kapi/app-<port>.sock` after validating the runtime directories (owner, 0700,
/// no symlinks). `runtime` defaults to `$XDG_RUNTIME_DIR`.
pub fn socket_path(runtime: Option<&Path>, port: u16) -> io::Result<PathBuf> {
    drop(open_kapi_dir(runtime, true)?);
    let base = runtime
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
        .ok_or_else(|| io::Error::other("Çalışma zamanı dizini yok"))?;
    Ok(base.join("kapi").join(format!("app-{port}.sock")))
}

fn mine(uid: u32) -> bool {
    // SAFETY: getuid cannot fail.
    uid == unsafe { libc::getuid() }
}

fn peer_is_me(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: valid socket descriptor and a correctly sized out buffer.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    rc == 0 && mine(cred.uid)
}

/// The running instance's listener. Dropping it removes the socket file.
pub struct Listener {
    path: PathBuf,
}

impl Listener {
    /// Call only while holding the tray lock: a leftover socket file is then certainly stale.
    /// `on_show` runs on the listener thread for every authenticated `show` request.
    pub fn start(
        runtime: Option<&Path>,
        port: u16,
        on_show: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let path = socket_path(runtime, port)?;
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() && mine(meta.uid()) => {
                std::fs::remove_file(&path)?
            }
            Ok(_) => return Err(io::Error::other("Güvensiz soket yolu")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        std::thread::Builder::new()
            .name("kapi-instance".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    serve(stream, &on_show);
                }
            })?;
        Ok(Self { path })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(stream: UnixStream, on_show: &impl Fn()) {
    if !peer_is_me(&stream)
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }
    let mut line = String::new();
    // At most 16 bytes are ever read: a request is one short word.
    let mut reader = BufReader::new(io::Read::take(&stream, MAX_LINE_BYTES));
    if reader.read_line(&mut line).is_err() || line.trim_end() != SHOW {
        return;
    }
    on_show();
    let mut stream = &stream;
    let _ = writeln!(stream, "{REPLY}");
}

/// Tries to reach the running instance. Retries briefly because the lock holder may not have
/// bound its socket yet.
pub fn signal_show(
    runtime: Option<&Path>,
    port: u16,
    attempts: u32,
    delay: Duration,
) -> io::Result<()> {
    let path = socket_path(runtime, port)?;
    let mut last = io::Error::other("çalışan kapi örneğine ulaşılamadı");
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(delay);
        }
        match try_once(&path) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn try_once(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || !mine(meta.uid()) {
        return Err(io::Error::other("Güvensiz soket"));
    }
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    if !peer_is_me(&stream) {
        return Err(io::Error::other("Soketin sahibi bu kullanıcı değil"));
    }
    (&stream).write_all(format!("{SHOW}\n").as_bytes())?;
    let mut reply = String::new();
    // At most 16 bytes are ever read: the reply is one short word (`ok\n`).
    BufReader::new(io::Read::take(&stream, MAX_LINE_BYTES)).read_line(&mut reply)?;
    if reply.ends_with('\n') && reply.trim_end_matches(['\r', '\n']) == REPLY {
        Ok(())
    } else {
        Err(io::Error::other("Beklenmeyen yanıt"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn runtime() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    const NOW: Duration = Duration::from_millis(10);

    #[test]
    fn second_launch_reaches_the_running_instance() {
        let root = runtime();
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let listener = Listener::start(Some(root.path()), 8765, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        let path = socket_path(Some(root.path()), 8765).unwrap();
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o7777,
            0o600
        );
        signal_show(Some(root.path()), 8765, 3, NOW).unwrap();
        signal_show(Some(root.path()), 8765, 3, NOW).unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        drop(listener);
        assert!(!path.exists(), "socket removed on drop");
        assert!(signal_show(Some(root.path()), 8765, 2, NOW).is_err());
    }

    #[test]
    fn other_ports_and_other_words_do_nothing() {
        let root = runtime();
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let _listener = Listener::start(Some(root.path()), 8765, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        assert!(signal_show(Some(root.path()), 8766, 1, NOW).is_err());
        let path = socket_path(Some(root.path()), 8765).unwrap();
        let stream = UnixStream::connect(&path).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        (&stream).write_all(b"quit\n").unwrap();
        let mut reply = String::new();
        let _ = BufReader::new(&stream).read_line(&mut reply);
        assert!(reply.is_empty());
        assert_eq!(shown.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_stale_socket_is_replaced_but_a_foreign_file_is_refused() {
        let root = runtime();
        let path = socket_path(Some(root.path()), 8765).unwrap();
        // A leftover socket file (previous crash): bound and dropped without unlinking.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let listener = Listener::start(Some(root.path()), 8765, || {}).unwrap();
        signal_show(Some(root.path()), 8765, 3, NOW).unwrap();
        drop(listener);
        std::fs::write(&path, "x").unwrap();
        assert!(Listener::start(Some(root.path()), 8765, || {}).is_err());
        assert!(path.exists(), "foreign file untouched");
        assert!(signal_show(Some(root.path()), 8765, 1, NOW).is_err());
    }

    #[test]
    fn unsafe_runtime_directories_are_refused() {
        let root = runtime();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(socket_path(Some(root.path()), 8765).is_err());
        assert!(socket_path(Some(Path::new("relative")), 8765).is_err());
    }

    #[test]
    fn the_lock_is_per_port_so_a_demo_port_never_meets_the_real_instance() {
        use kapi_desktop::lifecycle::TrayLock;
        let root = runtime();
        let mut real = TrayLock::new(8765, Some(root.path())).unwrap();
        let mut again = TrayLock::new(8765, Some(root.path())).unwrap();
        let mut demo = TrayLock::new(8799, Some(root.path())).unwrap();
        assert!(real.acquire().unwrap());
        assert!(
            !again.acquire().unwrap(),
            "second launch, same port: not the instance"
        );
        assert!(demo.acquire().unwrap(), "another port is its own instance");
        // each instance is reachable on its own socket only
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let _listener = Listener::start(Some(root.path()), 8799, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        assert!(signal_show(Some(root.path()), 8765, 1, NOW).is_err());
        signal_show(Some(root.path()), 8799, 3, NOW).unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 1);
        real.close();
        assert!(
            again.acquire().unwrap(),
            "the lock is free once the instance ends"
        );
    }

    #[test]
    fn signal_show_retries_until_the_listener_binds() {
        let root = runtime();
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let dir = root.path().to_path_buf();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            Listener::start(Some(&dir), 8771, move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap()
        });
        signal_show(Some(root.path()), 8771, 50, Duration::from_millis(20)).unwrap();
        let _listener = handle.join().unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn oversized_request_is_ignored() {
        let root = runtime();
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let _listener = Listener::start(Some(root.path()), 8772, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        let path = socket_path(Some(root.path()), 8772).unwrap();
        let stream = UnixStream::connect(&path).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        let payload = format!("{}\n", "x".repeat(64));
        (&stream).write_all(payload.as_bytes()).unwrap();
        let mut reply = String::new();
        let _ = BufReader::new(&stream).read_line(&mut reply);
        assert!(reply.is_empty());
        assert_eq!(shown.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn quit_releases_lock_and_socket_for_a_later_launch() {
        use kapi_desktop::lifecycle::TrayLock;
        let root = runtime();
        let mut first = TrayLock::new(8773, Some(root.path())).unwrap();
        assert!(first.acquire().unwrap());
        let shown = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&shown);
        let listener = Listener::start(Some(root.path()), 8773, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        let path = socket_path(Some(root.path()), 8773).unwrap();
        assert!(path.exists());

        // Second launch fails to take the lock and asks the running instance to show its window.
        let mut second = TrayLock::new(8773, Some(root.path())).unwrap();
        assert!(!second.acquire().unwrap());
        signal_show(Some(root.path()), 8773, 3, NOW).unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 1);

        // Quit sequence from main.rs: drop listener, close lock.
        drop(listener);
        first.close();
        assert!(!path.exists(), "socket removed on quit");

        // A later launch acquires the lock and owns a fresh socket.
        assert!(second.acquire().unwrap());
        let _restarted = Listener::start(Some(root.path()), 8773, || {}).unwrap();
        signal_show(Some(root.path()), 8773, 3, NOW).unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn oversized_reply_is_bounded_and_rejected() {
        let root = runtime();
        let path = socket_path(Some(root.path()), 8774).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut req = String::new();
            let _ = BufReader::new(io::Read::take(&stream, MAX_LINE_BYTES)).read_line(&mut req);
            // Send an oversized reply starting with "ok" and spaces (no newline within 16 bytes).
            let mut payload = b"ok".to_vec();
            payload.extend(std::iter::repeat_n(b' ', 64 * 1024));
            let _ = (&stream).write_all(&payload);
        });
        let err = try_once(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        let _ = server.join();
        let _ = std::fs::remove_file(&path);
    }
}
