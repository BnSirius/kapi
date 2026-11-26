//! Parent monitoring, the per-port single-instance lock and the tray child process
//! (Python `tray/lifecycle.py`, `desktop/tray.py`).
use crate::runtime::{open_in, open_kapi_dir, private_file};
use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// `true` while the process that started the tray is still its parent (or none was given).
pub fn parent_alive(parent_pid: Option<u32>) -> bool {
    // SAFETY: getppid cannot fail.
    parent_pid.is_none_or(|pid| unsafe { libc::getppid() } as u32 == pid)
}

pub struct TrayLock {
    port: u16,
    runtime_dir: Option<PathBuf>,
    fd: Option<OwnedFd>,
}

impl TrayLock {
    pub fn new(port: u16, runtime_dir: Option<&Path>) -> io::Result<Self> {
        if port == 0 {
            return Err(io::Error::other("Geçersiz port"));
        }
        Ok(Self {
            port,
            runtime_dir: runtime_dir.map(Path::to_path_buf),
            fd: None,
        })
    }

    /// `Ok(false)` when another tray of this user already holds the port's lock.
    pub fn acquire(&mut self) -> io::Result<bool> {
        if self.fd.is_some() {
            return Ok(true);
        }
        let directory = open_kapi_dir(self.runtime_dir.as_deref(), true)?;
        let fd = open_in(
            &directory,
            &format!("tray-{}.lock", self.port),
            libc::O_RDWR | libc::O_CREAT,
            0o600,
        )?;
        private_file(&fd).map_err(|_| io::Error::other("Güvensiz tray kilit dosyası"))?;
        // SAFETY: valid descriptor.
        if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::WouldBlock {
                Ok(false)
            } else {
                Err(error)
            };
        }
        self.fd = Some(fd);
        Ok(true)
    }

    pub fn close(&mut self) {
        self.fd = None;
    }
}

/// Why a tray child was not started, or the child. Pure decision, no I/O besides the environment
/// values the caller passes in (so it is testable without a display).
#[derive(Debug, PartialEq, Eq)]
pub enum LaunchPlan {
    Skip(&'static str),
    Run,
}

pub fn plan_launch(
    host: &str,
    enabled: bool,
    has_display: bool,
    binary_found: bool,
    backend_built: bool,
) -> LaunchPlan {
    let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    LaunchPlan::Skip(if !enabled {
        "--no-tray"
    } else if !loopback {
        "adres loopback değil"
    } else if !has_display {
        "grafik oturumu yok"
    } else if !binary_found {
        "kapi-tray bulunamadı"
    } else if !backend_built {
        "tepsi (StatusNotifierItem) desteği derlenmedi"
    } else {
        return LaunchPlan::Run;
    })
}

/// Starts `kapi-tray` next to the running executable, or returns the reason it did not.
pub fn launch_tray(
    host: &str,
    port: u16,
    data_dir: &Path,
    enabled: bool,
) -> Result<Child, &'static str> {
    let binary = std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("kapi-tray"))
        .filter(|p| crate::startup::is_executable(p));
    let display =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    match plan_launch(
        host,
        enabled,
        display,
        binary.is_some(),
        crate::cli::SNI_BACKEND,
    ) {
        LaunchPlan::Skip(reason) => Err(reason),
        LaunchPlan::Run => Command::new(binary.ok_or("kapi-tray bulunamadı")?)
            .args([
                "--host",
                host,
                "--port",
                &port.to_string(),
                "--parent-pid",
                &std::process::id().to_string(),
                "--data-dir",
            ])
            .arg(
                data_dir
                    .canonicalize()
                    .unwrap_or_else(|_| data_dir.to_owned()),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "tray başlatılamadı"),
    }
}

/// SIGTERM, wait up to 3 s, then kill.
pub fn stop_tray(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    // SAFETY: signalling a child we own.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    for _ in 0..30 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn runtime() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    #[test]
    fn lock_is_exclusive_per_port_and_private() {
        let root = runtime();
        let mut first = TrayLock::new(8765, Some(root.path())).unwrap();
        let mut second = TrayLock::new(8765, Some(root.path())).unwrap();
        let mut other = TrayLock::new(8877, Some(root.path())).unwrap();
        assert!(first.acquire().unwrap());
        assert!(first.acquire().unwrap());
        assert!(!second.acquire().unwrap());
        assert!(other.acquire().unwrap());
        let file = root.path().join("kapi/tray-8765.lock");
        assert_eq!(
            file.metadata().unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert_eq!(
            root.path()
                .join("kapi")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o700
        );
        first.close();
        assert!(second.acquire().unwrap(), "released on close");
        assert!(TrayLock::new(0, Some(root.path())).is_err());
    }

    #[test]
    fn unsafe_lock_files_and_runtime_directories_are_refused() {
        let root = runtime();
        let kapi = root.path().join("kapi");
        std::fs::create_dir(&kapi).unwrap();
        std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = kapi.join("tray-8765.lock");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(TrayLock::new(8765, Some(root.path()))
            .unwrap()
            .acquire()
            .is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(TrayLock::new(8765, Some(root.path()))
            .unwrap()
            .acquire()
            .is_err());
        assert!(TrayLock::new(8765, Some(Path::new("relative")))
            .unwrap()
            .acquire()
            .is_err());
    }

    #[test]
    fn parent_supervision() {
        assert!(parent_alive(None));
        // SAFETY: getppid cannot fail.
        let parent = unsafe { libc::getppid() } as u32;
        assert!(parent_alive(Some(parent)));
        assert!(!parent_alive(Some(parent.wrapping_add(1))));
    }

    #[test]
    fn launch_plan_reasons_in_python_order() {
        let plan =
            |host, on, display, found, backend| plan_launch(host, on, display, found, backend);
        assert_eq!(
            plan("127.0.0.1", false, true, true, true),
            LaunchPlan::Skip("--no-tray")
        );
        assert_eq!(
            plan("0.0.0.0", true, true, true, true),
            LaunchPlan::Skip("adres loopback değil")
        );
        assert_eq!(
            plan("::1", true, false, true, true),
            LaunchPlan::Skip("grafik oturumu yok")
        );
        assert_eq!(
            plan("localhost", true, true, false, true),
            LaunchPlan::Skip("kapi-tray bulunamadı")
        );
        assert!(matches!(
            plan("::1", true, true, true, false),
            LaunchPlan::Skip(_)
        ));
        assert_eq!(plan("127.0.0.1", true, true, true, true), LaunchPlan::Run);
    }
}
