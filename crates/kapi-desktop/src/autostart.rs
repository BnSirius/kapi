//! Login startup.
//!
//! Two independent mechanisms: the systemd *user* unit that runs `kapi serve`
//! ([`Autostart`], injectable `systemctl` runner) and the XDG autostart entry of the tray
//! ([`xdg`]). Both only write files under the given config/data home; nothing here installs
//! or starts anything unless the caller asks (`kapi autostart enable`).
use crate::DesktopError;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const UNIT_NAME: &str = "kapi.service";
/// `systemctl --user <args>`; returns the exit code, `Err` when it could not run at all.
pub type SystemctlRunner = Box<dyn Fn(&[&str]) -> Result<i32, ()>>;

pub fn run_systemctl(arguments: &[&str]) -> Result<i32, ()> {
    std::process::Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| ())
        .and_then(|status| status.code().ok_or(()))
}

/// What the tray menu needs from the systemd unit.
pub trait LoginService {
    fn is_enabled(&self) -> Option<bool>;
    fn enable(
        &self,
        data_dir: &Path,
        port: u16,
        executable: &Path,
        start_now: bool,
    ) -> Result<(), DesktopError>;
    fn disable(&self, stop_now: bool) -> Result<(), DesktopError>;
}

fn bad_character(value: &str) -> bool {
    value.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
}

/// systemd quoting for `ExecStart=`: specifiers (`%`) and environment expansion (`$`) escaped.
fn quote_exec(value: &str) -> Result<String, DesktopError> {
    if bad_character(value) {
        return Err(DesktopError("Servis yolları denetim karakteri içeremez."));
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!(
        "\"{}\"",
        escaped.replace('%', "%%").replace('$', "$$")
    ))
}

/// Quoting for path-list settings (`ReadWritePaths=`): quotes and specifiers, no `$` expansion.
fn quote_path(value: &str) -> Result<String, DesktopError> {
    if bad_character(value) {
        return Err(DesktopError("Servis yolları denetim karakteri içeremez."));
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{}\"", escaped.replace('%', "%%")))
}

/// The unit text. `packaging/systemd/kapi.service` is this text with placeholders
/// (`@KAPI@`, `@DATA_DIR@`, `@PORT@`) and is checked against it by a test.
pub fn unit_text(executable: &Path, data_dir: &Path, port: u16) -> Result<String, DesktopError> {
    if port == 0 {
        return Err(DesktopError("Port 1 ile 65535 arasında olmalı."));
    }
    let executable = executable
        .to_str()
        .ok_or(DesktopError("Servis yolları UTF-8 olmalı."))?;
    let data_dir = data_dir
        .to_str()
        .ok_or(DesktopError("Servis yolları UTF-8 olmalı."))?;
    let port = port.to_string();
    let arguments = [
        executable,
        "serve",
        "--data-dir",
        data_dir,
        "--port",
        &port,
        "--unlock-with-device",
        "--no-tray",
    ];
    let exec = arguments
        .iter()
        .map(|a| quote_exec(a))
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");
    Ok(format!(
        "[Unit]\n\
Description=kapi kişisel veri API\n\
After=graphical-session.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec}\n\
Restart=on-failure\n\
RestartSec=5\n\
UMask=0077\n\
# Çalışma zamanı dizini: sunucu kimlik dosyası %t/kapi/server-<port>.key (0700, tray okur).\n\
RuntimeDirectory=kapi\n\
RuntimeDirectoryMode=0700\n\
# yes: birim durunca (ya da yeniden başlayınca) kabuğun tray-<port>.lock ve app-<port>.sock dosyaları da silinmesin.\n\
RuntimeDirectoryPreserve=yes\n\
# Sertleştirme: dosya sistemi salt okunur; yalnız kasa dizini yazılabilir.\n\
NoNewPrivileges=yes\n\
PrivateTmp=yes\n\
PrivateDevices=yes\n\
ProtectSystem=strict\n\
ProtectHome=read-only\n\
ReadWritePaths={data}\n\
ProtectKernelTunables=yes\n\
ProtectKernelModules=yes\n\
ProtectKernelLogs=yes\n\
ProtectControlGroups=yes\n\
ProtectClock=yes\n\
ProtectHostname=yes\n\
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6\n\
RestrictNamespaces=yes\n\
RestrictRealtime=yes\n\
RestrictSUIDSGID=yes\n\
LockPersonality=yes\n\
SystemCallArchitectures=native\n\
MemoryDenyWriteExecute=yes\n\
SystemCallFilter=@system-service\n\
SystemCallErrorNumber=EPERM\n\
CapabilityBoundingSet=\n\
\n\
[Install]\n\
WantedBy=default.target\n",
        data = quote_path(data_dir)?
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartStatus {
    pub installed: bool,
    pub active: bool,
}

const FAILED: DesktopError = DesktopError(
    "Arka plan servisi (systemd kullanıcı servisi) ayarlanamadı. Masaüstü oturumunun açık olduğunu kontrol et; ayrıntı için `journalctl --user -u kapi`.",
);

fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".kapi-{}-{}", std::process::id(), unique()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&temporary)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

pub struct Autostart {
    path: PathBuf,
    runner: SystemctlRunner,
    /// 7.5a: where a package may have installed `kapi.service`, and the data directory that
    /// unit is written for. Empty (the default of [`Autostart::new`]) means "no packaging".
    packaged: Option<Packaged>,
}

/// A packaged `kapi.service` (`/usr/lib/systemd/user`, docs/PAKETLEME.md) serves exactly one
/// layout: the default data directory and port 8765. For that layout `enable` must not write a
/// user unit (it would shadow the package's and go stale when the package is updated).
struct Packaged {
    unit_dirs: Vec<PathBuf>,
    data_dir: PathBuf,
}

/// Where packages install user units.
pub fn system_unit_dirs() -> Vec<PathBuf> {
    [
        "/usr/lib/systemd/user",
        "/lib/systemd/user",
        "/etc/systemd/user",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// The data directory the packaged unit is written for (`$XDG_DATA_HOME/kapi`).
pub fn default_data_dir() -> Result<PathBuf, DesktopError> {
    xdg::data_home().map(|home| home.join("kapi"))
}

pub fn config_home() -> Result<PathBuf, DesktopError> {
    let home = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or(DesktopError("HOME yok"))?).join(".config")
        }
    };
    home.is_absolute()
        .then_some(home)
        .ok_or(DesktopError("XDG_CONFIG_HOME mutlak yol olmalı"))
}

impl Autostart {
    pub fn new(config_home: &Path, runner: SystemctlRunner) -> Self {
        Self {
            path: config_home.join("systemd/user").join(UNIT_NAME),
            runner,
            packaged: None,
        }
    }

    /// [`Autostart::new`] for the real session: a package-installed unit is honoured.
    pub fn for_session(config_home: &Path, runner: SystemctlRunner) -> Self {
        let service = Self::new(config_home, runner);
        match default_data_dir() {
            Ok(data_dir) => service.with_packaged_units(system_unit_dirs(), data_dir),
            Err(_) => service,
        }
    }

    /// Takes a package-installed `kapi.service` into account (see [`Packaged`]).
    pub fn with_packaged_units(mut self, unit_dirs: Vec<PathBuf>, data_dir: PathBuf) -> Self {
        self.packaged = Some(Packaged {
            unit_dirs,
            data_dir,
        });
        self
    }

    fn packaged_unit_exists(&self) -> bool {
        self.packaged
            .as_ref()
            .is_some_and(|p| p.unit_dirs.iter().any(|dir| dir.join(UNIT_NAME).is_file()))
    }

    /// The packaged unit covers this request (its fixed data directory and port).
    fn packaged_unit_serves(&self, data_dir: &Path, port: u16) -> bool {
        port == 8765
            && self.packaged_unit_exists()
            && self.packaged.as_ref().is_some_and(|p| {
                data_dir == p.data_dir
                    || data_dir.canonicalize().is_ok_and(|actual| {
                        p.data_dir
                            .canonicalize()
                            .is_ok_and(|expected| actual == expected)
                    })
            })
    }

    pub fn unit_path(&self) -> &Path {
        &self.path
    }

    fn run(&self, arguments: &[&str], status: bool) -> Result<i32, DesktopError> {
        let code = (self.runner)(arguments).map_err(|()| FAILED)?;
        let allowed: &[i32] = if status { &[0, 3, 4] } else { &[0] };
        allowed.contains(&code).then_some(code).ok_or(FAILED)
    }

    /// Starts the installed user unit now (`systemctl --user start kapi.service`). Fails without
    /// touching systemd when the unit file was never written by `kapi autostart enable`.
    pub fn start(&self) -> Result<(), DesktopError> {
        if !self.path.is_file() && !self.packaged_unit_exists() {
            return Err(FAILED);
        }
        self.run(&["start", UNIT_NAME], false).map(drop)
    }

    pub fn status(&self) -> Result<AutostartStatus, DesktopError> {
        let code = self.run(&["is-active", UNIT_NAME], true)?;
        Ok(AutostartStatus {
            installed: self.path.is_file() || self.packaged_unit_exists(),
            active: code == 0,
        })
    }
}

impl LoginService for Autostart {
    fn is_enabled(&self) -> Option<bool> {
        (self.runner)(&["is-enabled", UNIT_NAME])
            .ok()
            .map(|code| code == 0)
    }

    fn enable(
        &self,
        data_dir: &Path,
        port: u16,
        executable: &Path,
        start_now: bool,
    ) -> Result<(), DesktopError> {
        let packaged = self.packaged_unit_serves(data_dir, port);
        if !packaged {
            let executable = executable.canonicalize().map_err(|_| FAILED)?;
            let data_dir = data_dir
                .canonicalize()
                .unwrap_or_else(|_| data_dir.to_owned());
            write_atomic(&self.path, &unit_text(&executable, &data_dir, port)?)
                .map_err(|_| FAILED)?;
            self.run(&["daemon-reload"], false)?;
        }
        let mut arguments = vec!["enable"];
        if start_now {
            arguments.push("--now");
        }
        arguments.push(UNIT_NAME);
        self.run(&arguments, false).map(drop)
    }

    fn disable(&self, stop_now: bool) -> Result<(), DesktopError> {
        let mut arguments = vec!["disable"];
        if stop_now {
            arguments.push("--now");
        }
        arguments.push(UNIT_NAME);
        self.run(&arguments, false)?;
        if stop_now {
            let _ = fs::remove_file(&self.path);
            self.run(&["daemon-reload"], false)?;
        }
        Ok(())
    }
}

/// XDG session autostart of the tray; independent of systemd.
pub mod xdg {
    use super::{bad_character, write_atomic};
    use crate::model::server_url;
    use std::path::{Path, PathBuf};

    pub const ENTRY: &str = "kapi-tray.desktop";
    pub const ICON_NAME: &str = "kapi-tray";

    pub fn entry_path(config_home: &Path) -> PathBuf {
        config_home.join("autostart").join(ENTRY)
    }

    /// Theme icon installed on `enable` (the binary embeds it; no repo path is referenced).
    pub fn icon_path(data_home: &Path) -> PathBuf {
        data_home.join("icons/hicolor/scalable/apps/kapi-tray.svg")
    }

    pub fn data_home() -> Result<PathBuf, crate::DesktopError> {
        let value = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(v) => PathBuf::from(v),
            None => PathBuf::from(std::env::var_os("HOME").ok_or(crate::DesktopError("HOME yok"))?)
                .join(".local/share"),
        };
        value
            .is_absolute()
            .then_some(value)
            .ok_or(crate::DesktopError("XDG_DATA_HOME mutlak yol olmalı"))
    }

    fn desktop_value(value: &str) -> Result<String, String> {
        if bad_character(value) {
            return Err("Masaüstü girdisi kontrol karakteri içeremez".into());
        }
        Ok(value.replace('\\', "\\\\"))
    }

    /// Desktop Entry `Exec` quoting is not shell quoting: field codes first, then reserved
    /// characters; the entry's string parser then adds a second layer (`desktop_value`).
    fn exec_argument(value: &str) -> String {
        let mut out = value.replace('%', "%%");
        for c in ['\\', '"', '`', '$'] {
            out = out.replace(c, &format!("\\{c}"));
        }
        format!("\"{out}\"")
    }

    pub fn desktop_entry(host: &str, port: u16, executable: &Path) -> Result<String, String> {
        entry_text(host, port, executable, false)
    }

    /// `background`: the entry starts the program with `--background` (tray only, no window).
    fn entry_text(
        host: &str,
        port: u16,
        executable: &Path,
        background: bool,
    ) -> Result<String, String> {
        server_url(host, port).map_err(str::to_owned)?;
        if !executable.is_absolute() {
            return Err("Tray komutu mutlak yol olmalı".into());
        }
        let exe = executable.to_str().ok_or("Tray komutu UTF-8 olmalı")?;
        let port_text = port.to_string();
        let mut arguments = vec![exe, "--host", host, "--port", &port_text];
        if background {
            arguments.push("--background");
        }
        let command = arguments
            .iter()
            .map(|a| exec_argument(a))
            .collect::<Vec<_>>()
            .join(" ");
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=kapi\n\
Comment=kapi durumunu ve toplamayı yönet\nExec={}\nIcon={ICON_NAME}\n\
Terminal=false\nX-GNOME-Autostart-enabled=true\n",
            desktop_value(&command)?
        ))
    }

    /// Writes the entry (atomic, idempotent) and the theme icon; returns the entry path.
    pub fn enable(
        config_home: &Path,
        data_home: &Path,
        host: &str,
        port: u16,
        executable: &Path,
    ) -> Result<PathBuf, String> {
        write_entry(config_home, data_home, host, port, executable, false)
    }

    fn write_entry(
        config_home: &Path,
        data_home: &Path,
        host: &str,
        port: u16,
        executable: &Path,
        background: bool,
    ) -> Result<PathBuf, String> {
        let content = entry_text(host, port, executable, background)?;
        let path = entry_path(config_home);
        write_atomic(&path, &content).map_err(|e| e.to_string())?;
        let svg = crate::icons::svg("normal").ok_or("icon")?;
        write_atomic(&icon_path(data_home), svg).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// `XDG_CONFIG_DIRS` (default `/etc/xdg`) as absolute directories.
    pub fn config_dirs_from(value: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
        let value = value
            .filter(|v| !v.is_empty())
            .map(std::ffi::OsStr::to_owned)
            .unwrap_or_else(|| "/etc/xdg".into());
        std::env::split_paths(&value)
            .filter(|dir| dir.is_absolute())
            .collect()
    }

    /// The system-wide entry of the packages (7.5a, `/etc/xdg/autostart/kapi.desktop`: starts
    /// the app in the background, see `packaging/xdg/`); `ENTRY` is the older tray-only name.
    pub const PACKAGED_ENTRIES: [&str; 2] = ["kapi.desktop", ENTRY];

    /// A package installed an autostart entry system-wide (7.5). A user entry would start a
    /// second copy at login, so the first-run wizard writes none then (S6 a).
    pub fn packaged_entry_exists(config_dirs: &[PathBuf]) -> bool {
        config_dirs.iter().any(|dir| {
            PACKAGED_ENTRIES.iter().any(|name| {
                dir.join("autostart")
                    .join(name)
                    .symlink_metadata()
                    .is_ok_and(|m| !m.file_type().is_dir())
            })
        })
    }

    /// [`enable`] unless a packaged entry exists; `Ok(None)` then (nothing written).
    pub fn enable_unless_packaged(
        config_home: &Path,
        data_home: &Path,
        config_dirs: &[PathBuf],
        host: &str,
        port: u16,
        executable: &Path,
    ) -> Result<Option<PathBuf>, String> {
        if packaged_entry_exists(config_dirs) {
            return Ok(None);
        }
        enable(config_home, data_home, host, port, executable).map(Some)
    }

    /// [`enable_unless_packaged`] for the desktop program itself (7.4c): the entry starts
    /// `<executable> --host H --port P --background`, so a login opens the tray, not a window.
    pub fn enable_app_unless_packaged(
        config_home: &Path,
        data_home: &Path,
        config_dirs: &[PathBuf],
        host: &str,
        port: u16,
        executable: &Path,
    ) -> Result<Option<PathBuf>, String> {
        if packaged_entry_exists(config_dirs) {
            return Ok(None);
        }
        write_entry(config_home, data_home, host, port, executable, true).map(Some)
    }

    pub fn disable(config_home: &Path, data_home: &Path) -> std::io::Result<()> {
        for path in [entry_path(config_home), icon_path(data_home)] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    fn entry_is_disabled(content: &str) -> bool {
        content.lines().any(|line| {
            let trimmed = line.trim();
            trimmed == "Hidden=true" || trimmed == "X-GNOME-Autostart-enabled=false"
        })
    }

    /// Whether any packaged autostart entry is effectively enabled under XDG precedence.
    ///
    /// Search order is `[config_home (if set), ...config_dirs]`. For each entry name in
    /// [`PACKAGED_ENTRIES`], the first readable file found determines whether that entry is
    /// enabled or disabled; lower-priority directories are not consulted for that name.
    pub fn effective_enabled(config_home: Option<&Path>, config_dirs: &[PathBuf]) -> bool {
        PACKAGED_ENTRIES.iter().any(|name| {
            config_home
                .into_iter()
                .chain(config_dirs.iter().map(PathBuf::as_path))
                .find_map(|dir| std::fs::read_to_string(dir.join("autostart").join(name)).ok())
                .is_some_and(|content| !entry_is_disabled(&content))
        })
    }

    pub fn is_enabled(config_home: &Path) -> bool {
        std::fs::read_to_string(entry_path(config_home)).is_ok_and(|content| {
            !content.contains("Hidden=true") && !content.contains("X-GNOME-Autostart-enabled=false")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Calls = Rc<RefCell<Vec<Vec<String>>>>;

    fn fake(code: i32) -> (SystemctlRunner, Calls) {
        let calls = Calls::default();
        let seen = Rc::clone(&calls);
        let runner: SystemctlRunner = Box::new(move |args| {
            seen.borrow_mut()
                .push(args.iter().map(|a| (*a).to_owned()).collect());
            Ok(code)
        });
        (runner, calls)
    }

    #[test]
    fn the_app_entry_starts_in_the_background_and_respects_a_packaged_entry() {
        let (config, data, system) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let dirs = vec![system.path().to_path_buf()];
        let exe = Path::new("/usr/lib/kapi/kapi-app");
        let path = xdg::enable_app_unless_packaged(
            config.path(),
            data.path(),
            &dirs,
            "127.0.0.1",
            8765,
            exe,
        )
        .unwrap()
        .unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            text.contains(
                "Exec=\"/usr/lib/kapi/kapi-app\" \"--host\" \"127.0.0.1\" \"--port\" \"8765\" \"--background\""
            ),
            "{text}"
        );
        // the older tray entry (`enable`) never carries `--background`
        assert!(!xdg::desktop_entry("127.0.0.1", 8765, exe)
            .unwrap()
            .contains("--background"));
        xdg::disable(config.path(), data.path()).unwrap();
        std::fs::create_dir_all(system.path().join("autostart")).unwrap();
        std::fs::write(
            system.path().join("autostart/kapi.desktop"),
            b"[Desktop Entry]\n",
        )
        .unwrap();
        let skipped = xdg::enable_app_unless_packaged(
            config.path(),
            data.path(),
            &dirs,
            "127.0.0.1",
            8765,
            exe,
        )
        .unwrap();
        assert_eq!(skipped, None);
        assert!(!xdg::entry_path(config.path()).exists());
    }

    #[test]
    fn the_wizard_writes_a_user_entry_only_when_no_package_installed_one() {
        use std::ffi::OsStr;
        assert_eq!(xdg::config_dirs_from(None), [PathBuf::from("/etc/xdg")]);
        assert_eq!(
            xdg::config_dirs_from(Some(OsStr::new("/a:rel:/b"))),
            [PathBuf::from("/a"), PathBuf::from("/b")]
        );
        let (config, data, system) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let dirs = vec![system.path().to_path_buf()];
        let exe = Path::new("/opt/kapi/kapi-tray");
        let written =
            xdg::enable_unless_packaged(config.path(), data.path(), &dirs, "127.0.0.1", 8765, exe)
                .unwrap();
        assert_eq!(written, Some(xdg::entry_path(config.path())));
        assert!(xdg::is_enabled(config.path()));
        xdg::disable(config.path(), data.path()).unwrap();
        std::fs::create_dir_all(system.path().join("autostart")).unwrap();
        std::fs::write(
            system.path().join("autostart").join(xdg::ENTRY),
            b"[Desktop Entry]\n",
        )
        .unwrap();
        assert!(xdg::packaged_entry_exists(&dirs));
        let skipped =
            xdg::enable_unless_packaged(config.path(), data.path(), &dirs, "127.0.0.1", 8765, exe)
                .unwrap();
        assert_eq!(skipped, None);
        assert!(
            !xdg::entry_path(config.path()).exists(),
            "nothing was written"
        );
        // the package's own name (`kapi.desktop`) counts as well
        std::fs::remove_file(system.path().join("autostart").join(xdg::ENTRY)).unwrap();
        assert!(!xdg::packaged_entry_exists(&dirs));
        std::fs::write(
            system.path().join("autostart/kapi.desktop"),
            b"[Desktop Entry]\n",
        )
        .unwrap();
        assert!(xdg::packaged_entry_exists(&dirs));
    }

    #[test]
    fn a_packaged_unit_is_enabled_not_rewritten() {
        let (config, system, data) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let exe = tempfile::NamedTempFile::new().unwrap();
        let (runner, calls) = fake(0);
        let service = Autostart::new(config.path(), runner)
            .with_packaged_units(vec![system.path().to_path_buf()], data.path().to_path_buf());
        // no package unit: the user unit is written as before
        service.enable(data.path(), 8765, exe.path(), true).unwrap();
        assert!(service.unit_path().is_file());
        std::fs::remove_file(service.unit_path()).unwrap();
        calls.borrow_mut().clear();
        // package unit present, default layout: nothing is written, the packaged unit is enabled
        std::fs::write(system.path().join(UNIT_NAME), "[Unit]\n").unwrap();
        service.enable(data.path(), 8765, exe.path(), true).unwrap();
        assert!(!service.unit_path().exists());
        assert_eq!(*calls.borrow(), [["enable", "--now", UNIT_NAME]]);
        assert!(service.start().is_ok());
        assert!(service.status().unwrap().installed);
        // a custom port or data directory is not what the package serves: a user unit is written
        let other = tempfile::tempdir().unwrap();
        service
            .enable(data.path(), 9000, exe.path(), false)
            .unwrap();
        assert!(service.unit_path().is_file());
        std::fs::remove_file(service.unit_path()).unwrap();
        service
            .enable(other.path(), 8765, exe.path(), false)
            .unwrap();
        assert!(service.unit_path().is_file());
    }

    #[test]
    fn packaged_unit_matches_only_its_own_missing_data_directory() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("default");
        let other = root.path().join("custom");
        fs::write(root.path().join(UNIT_NAME), "[Unit]\n").unwrap();
        let (runner, _) = fake(0);
        let service = Autostart::new(root.path(), runner)
            .with_packaged_units(vec![root.path().to_path_buf()], data.clone());

        assert!(!service.packaged_unit_serves(&other, 8765));
        assert!(service.packaged_unit_serves(&data, 8765));
    }

    #[test]
    fn unit_quotes_paths_and_hardens() {
        let text = unit_text(
            Path::new("/opt/ç %kapi $\"\\f"),
            Path::new("/v/veri %n ${HOME} \"\\kasa"),
            8888,
        )
        .unwrap();
        assert!(text.contains(r#"ExecStart="/opt/ç %%kapi $$\"\\f" "serve" "--data-dir" "/v/veri %%n $${HOME} \"\\kasa" "--port" "8888" "--unlock-with-device" "--no-tray""#));
        assert!(text.contains("ReadWritePaths=\"/v/veri %%n ${HOME} \\\"\\\\kasa\"\n"));
        for setting in [
            "After=graphical-session.target",
            "Restart=on-failure",
            "WantedBy=default.target",
            "NoNewPrivileges=yes",
            "PrivateTmp=yes",
            "ProtectSystem=strict",
            "RuntimeDirectory=kapi",
            "RuntimeDirectoryMode=0700",
            "RuntimeDirectoryPreserve=yes",
            "UMask=0077",
        ] {
            assert!(
                text.contains(&format!("\n{setting}\n")) || text.contains(setting),
                "{setting}"
            );
        }
        assert!(unit_text(Path::new("/b"), Path::new("/d\n"), 1).is_err());
        assert!(unit_text(Path::new("/b\x7f"), Path::new("/d"), 1).is_err());
        assert!(unit_text(Path::new("/b"), Path::new("/d"), 0).is_err());
    }

    #[test]
    fn the_packaged_template_equals_the_generated_unit() {
        let template = include_str!("../systemd/kapi.service");
        let generated = unit_text(Path::new("@KAPI@"), Path::new("@DATA_DIR@"), 8765).unwrap();
        for line in [
            "MemoryDenyWriteExecute=yes",
            "SystemCallFilter=@system-service",
            "SystemCallErrorNumber=EPERM",
        ] {
            assert!(generated.lines().any(|l| l == line), "{line}");
        }
        assert_eq!(generated.replace("\"8765\"", "\"@PORT@\""), template);
    }

    #[test]
    fn enable_writes_the_unit_atomically_then_reloads_and_enables() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("kapi");
        fs::write(&bin, "").unwrap();
        let (runner, calls) = fake(0);
        let autostart = Autostart::new(home.path(), runner);
        autostart
            .enable(&home.path().join("kasa"), 8765, &bin, true)
            .unwrap();
        autostart
            .enable(&home.path().join("kasa"), 8765, &bin, false)
            .unwrap();
        let unit = fs::read_to_string(autostart.unit_path()).unwrap();
        assert!(unit.contains("--unlock-with-device"));
        assert_eq!(
            autostart.unit_path(),
            home.path().join("systemd/user/kapi.service")
        );
        let names: Vec<String> = fs::read_dir(home.path().join("systemd/user"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["kapi.service"], "no temporary file is left behind");
        let calls = calls.borrow();
        assert_eq!(calls[0], ["daemon-reload"]);
        assert_eq!(calls[1], ["enable", "--now", "kapi.service"]);
        assert_eq!(calls[3], ["enable", "kapi.service"]);
    }

    #[test]
    fn disable_removes_the_unit_only_when_stopping() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("kapi");
        fs::write(&bin, "").unwrap();
        let (runner, calls) = fake(0);
        let autostart = Autostart::new(home.path(), runner);
        autostart.enable(home.path(), 1, &bin, false).unwrap();
        autostart.disable(false).unwrap();
        assert!(autostart.unit_path().is_file());
        autostart.disable(true).unwrap();
        autostart.disable(true).unwrap();
        assert!(!autostart.unit_path().exists());
        assert!(calls
            .borrow()
            .iter()
            .any(|c| c == &["disable", "--now", "kapi.service"]));
    }

    #[test]
    fn failures_are_the_fixed_message_and_status_accepts_inactive() {
        let home = tempfile::tempdir().unwrap();
        let (runner, _) = fake(1);
        let autostart = Autostart::new(home.path(), runner);
        assert_eq!(autostart.disable(false).unwrap_err(), FAILED);
        assert_eq!(autostart.is_enabled(), Some(false));
        let (runner, _) = fake(3);
        let status = Autostart::new(home.path(), runner).status().unwrap();
        assert_eq!(
            status,
            AutostartStatus {
                installed: false,
                active: false
            }
        );
        let broken = Autostart::new(home.path(), Box::new(|_| Err(())));
        assert_eq!(broken.is_enabled(), None);
        assert!(broken.status().is_err());
        let (runner, _) = fake(0);
        assert!(Autostart::new(home.path(), runner).status().unwrap().active);
    }

    #[test]
    fn desktop_entry_quoting_and_validation() {
        let entry =
            xdg::desktop_entry("localhost", 8765, Path::new("/s d/$b`n%/kapi-tray")).unwrap();
        assert!(entry.contains(
            "Exec=\"/s d/\\\\$b\\\\`n%%/kapi-tray\" \"--host\" \"localhost\" \"--port\" \"8765\"\n"
        ));
        assert!(entry.contains("Icon=kapi-tray\n"));
        assert!(entry.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(xdg::desktop_entry("localhost", 8765, Path::new("relative")).is_err());
        assert!(xdg::desktop_entry("localhost", 8765, Path::new("/x/inject\nExec=bad")).is_err());
        assert!(xdg::desktop_entry("example.org", 8765, Path::new("/x")).is_err());
        assert!(xdg::desktop_entry("localhost", 0, Path::new("/x")).is_err());
    }

    #[test]
    fn xdg_enable_disable_is_idempotent_and_confined_to_the_given_homes() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        assert!(!xdg::is_enabled(config.path()));
        let path = xdg::enable(
            config.path(),
            data.path(),
            "::1",
            8878,
            Path::new("/opt/kapi-tray"),
        )
        .unwrap();
        xdg::enable(
            config.path(),
            data.path(),
            "::1",
            8878,
            Path::new("/opt/kapi-tray"),
        )
        .unwrap();
        assert_eq!(path, config.path().join("autostart/kapi-tray.desktop"));
        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.contains("\"::1\"")
                && content.contains("\"8878\"")
                && !content.contains("Token")
        );
        assert!(xdg::icon_path(data.path()).is_file());
        assert!(xdg::is_enabled(config.path()));
        let leftovers = fs::read_dir(config.path().join("autostart"))
            .unwrap()
            .count();
        assert_eq!(leftovers, 1);
        fs::write(
            &path,
            content.replace(
                "X-GNOME-Autostart-enabled=true",
                "X-GNOME-Autostart-enabled=false",
            ),
        )
        .unwrap();
        assert!(!xdg::is_enabled(config.path()));
        xdg::disable(config.path(), data.path()).unwrap();
        xdg::disable(config.path(), data.path()).unwrap();
        assert!(!path.exists() && !xdg::icon_path(data.path()).exists());
    }

    #[test]
    fn effective_enabled_follows_xdg_precedence_per_entry_name() {
        let user = tempfile::tempdir().unwrap();
        let sys1 = tempfile::tempdir().unwrap();
        let sys2 = tempfile::tempdir().unwrap();
        let sys_dirs = vec![sys1.path().to_path_buf(), sys2.path().to_path_buf()];

        assert!(!xdg::effective_enabled(None, &[]));
        assert!(!xdg::effective_enabled(Some(user.path()), &sys_dirs));

        for dir in [user.path(), sys1.path(), sys2.path()] {
            fs::create_dir_all(dir.join("autostart")).unwrap();
        }

        // sys2 enables kapi.desktop, sys1 disables it -> disabled (no fallthrough to sys2).
        fs::write(
            sys1.path().join("autostart/kapi.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        )
        .unwrap();
        fs::write(
            sys2.path().join("autostart/kapi.desktop"),
            "[Desktop Entry]\nExec=kapi\n",
        )
        .unwrap();
        assert!(!xdg::effective_enabled(None, &sys_dirs));
        assert!(!xdg::effective_enabled(Some(user.path()), &sys_dirs));

        // Another packaged entry name in sys2 still counts if not shadowed.
        fs::write(
            sys2.path().join("autostart").join(xdg::ENTRY),
            "[Desktop Entry]\n# Hidden=true\nExec=kapi-tray\n",
        )
        .unwrap();
        assert!(xdg::effective_enabled(Some(user.path()), &sys_dirs));

        // User disables that entry with X-GNOME-Autostart-enabled=false.
        fs::write(
            user.path().join("autostart").join(xdg::ENTRY),
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n",
        )
        .unwrap();
        assert!(!xdg::effective_enabled(Some(user.path()), &sys_dirs));

        // User re-enables kapi.desktop, overriding sys1's Hidden=true.
        fs::write(
            user.path().join("autostart/kapi.desktop"),
            "[Desktop Entry]\nExec=kapi\n",
        )
        .unwrap();
        assert!(xdg::effective_enabled(Some(user.path()), &sys_dirs));
    }

    #[test]
    fn xdg_disable_reports_removal_errors_for_entries_and_icons() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        for path in [xdg::entry_path(config.path()), xdg::icon_path(data.path())] {
            fs::create_dir_all(&path).unwrap();
            assert!(xdg::disable(config.path(), data.path()).is_err());
            fs::remove_dir(&path).unwrap();
        }
        xdg::disable(config.path(), data.path()).unwrap();
    }

    #[test]
    fn invalid_options_write_nothing() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        assert!(xdg::enable(
            config.path(),
            data.path(),
            "example.org",
            8765,
            Path::new("/x")
        )
        .is_err());
        assert!(xdg::enable(config.path(), data.path(), "127.0.0.1", 0, Path::new("/x")).is_err());
        assert_eq!(fs::read_dir(config.path()).unwrap().count(), 0);
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[test]
    fn start_needs_the_installed_unit_and_runs_systemctl_start() {
        let home = tempfile::tempdir().unwrap();
        let (runner, calls) = fake(0);
        let autostart = Autostart::new(home.path(), runner);
        assert!(autostart.start().is_err());
        assert!(
            calls.borrow().is_empty(),
            "systemd untouched without a unit"
        );
        fs::create_dir_all(autostart.unit_path().parent().unwrap()).unwrap();
        fs::write(autostart.unit_path(), "x").unwrap();
        assert!(autostart.start().is_ok());
        assert_eq!(*calls.borrow(), [vec!["start", UNIT_NAME]]);
        let (runner, _) = fake(1);
        let failing = Autostart::new(home.path(), runner);
        assert!(failing.start().is_err());
    }
}
