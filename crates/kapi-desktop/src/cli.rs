//! `kapi-tray` commands.
//!
//! `kapi-tray [--host H] [--port P] [--parent-pid N] [--data-dir D]` runs the tray;
//! `kapi-tray autostart enable|disable|status` manages the XDG autostart entry;
//! `kapi-tray status` (new) prints the verified server state once and exits, which works
//! without any tray backend.
use crate::autostart::{config_home, xdg};
use crate::client::{Control, TrayClient};
use crate::lifecycle::{parent_alive, TrayLock};
use crate::model::{server_url, Kind};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Whether a StatusNotifierItem [`crate::controller::Ui`] is compiled in (`crate::tray`, ksni).
pub const SNI_BACKEND: bool = true;

const DATA_DIR_ERROR: &str = "Veri dizini mutlak yol olmalı ve denetim karakteri içermemeli.";
const HELP: &str = "\
kapi-tray — kapi sistem tepsisi

Kullanım:
  kapi-tray [--host H] [--port P] [--parent-pid N] [--data-dir D]
  kapi-tray status [--host H] [--port P] [--data-dir D]
  kapi-tray autostart enable|disable|status [--host H] [--port P]
  kapi-tray --version
  kapi-tray --help | -h

Seçenekler:
  --host H          Sunucu adresi (varsayılan: 127.0.0.1)
  --port P          Sunucu portu (varsayılan: 8765)
  --parent-pid N    Bağlı üst süreç kimliği
  --data-dir D      Kasa veri dizini (mutlak yol)
  --version         Sürüm bilgisini göster
  --help, -h        Bu yardım metnini göster
";

/// Everything the commands read from the environment, injectable for tests.
pub struct Context {
    pub config_home: Option<PathBuf>,
    pub data_home: Option<PathBuf>,
    pub executable: PathBuf,
    pub runtime_dir: Option<PathBuf>,
}

impl Context {
    pub fn from_env() -> Self {
        Self {
            config_home: config_home().ok(),
            data_home: xdg::data_home().ok(),
            executable: std::env::current_exe()
                .map(|p| p.with_file_name("kapi-tray"))
                .unwrap_or_default(),
            runtime_dir: None,
        }
    }
}

#[derive(Debug, Default)]
struct Args {
    host: Option<String>,
    port: Option<String>,
    parent_pid: Option<String>,
    data_dir: Option<String>,
    command: Option<String>,
    action: Option<String>,
}

fn parse(arguments: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = arguments.iter();
    while let Some(argument) = iter.next() {
        let (flag, inline) = match argument.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (argument.as_str(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| iter.next().cloned())
                .ok_or_else(|| format!("{flag} bir değer ister"))
        };
        match flag {
            "--host" => args.host = Some(value()?),
            "--port" => args.port = Some(value()?),
            "--parent-pid" => args.parent_pid = Some(value()?),
            "--data-dir" => args.data_dir = Some(value()?),
            "autostart" if args.command.is_none() => {
                args.command = Some("autostart".into());
                let action = iter
                    .next()
                    .ok_or("autostart: enable, disable veya status gerekli")?;
                if !["enable", "disable", "status"].contains(&action.as_str()) {
                    return Err("invalid choice".into());
                }
                args.action = Some(action.clone());
            }
            "status" if args.command.is_none() => args.command = Some("status".into()),
            _ => return Err("invalid choice".into()),
        }
    }
    Ok(args)
}

fn data_dir(value: &str) -> Result<PathBuf, &'static str> {
    (Path::new(value).is_absolute() && !value.chars().any(|c| (c as u32) < 32 || c as u32 == 127))
        .then(|| PathBuf::from(value))
        .ok_or(DATA_DIR_ERROR)
}

pub fn main(
    arguments: &[String],
    context: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if arguments.len() == 1 && arguments[0] == "--version" {
        let _ = writeln!(out, "kapi-tray {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if arguments.len() == 1 && matches!(arguments[0].as_str(), "--help" | "-h") {
        let _ = write!(out, "{HELP}");
        return 0;
    }
    let args = match parse(arguments) {
        Ok(args) => args,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            return 2;
        }
    };
    let host = args.host.clone().unwrap_or_else(|| "127.0.0.1".into());
    let port = match args
        .port
        .as_deref()
        .map_or(Some(8765), |p| p.parse::<u16>().ok())
    {
        Some(port) => port,
        None => {
            let _ = writeln!(err, "Port 1–65535 arasında olmalı");
            return 2;
        }
    };
    let base_url = match server_url(&host, port) {
        Ok(url) => url,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            return 2;
        }
    };
    let data_dir = match args.data_dir.as_deref().map(data_dir).transpose() {
        Ok(dir) => dir,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            return 2;
        }
    };
    match args.command.as_deref() {
        Some("autostart") => {
            return autostart(
                args.action.as_deref().unwrap_or(""),
                &host,
                port,
                context,
                out,
                err,
            )
        }
        Some("status") => {
            let client = crate::client::TcpTransport::new(&base_url)
                .and_then(|t| TrayClient::new(&base_url, t, context.runtime_dir.clone()));
            return match client {
                Ok(client) => {
                    let state = client.poll();
                    let _ = writeln!(out, "{}", state.status_text());
                    if state.kind == Kind::Active
                        || state.kind == Kind::Paused
                        || state.kind == Kind::Locked
                    {
                        0
                    } else {
                        1
                    }
                }
                Err(_) => 2,
            };
        }
        _ => {}
    }
    let parent = match args
        .parent_pid
        .as_deref()
        .map(str::parse::<u32>)
        .transpose()
    {
        Ok(Some(0)) | Err(_) => return 2,
        Ok(parent) => parent,
    };
    if !parent_alive(parent) {
        return 0;
    }
    let mut lock = match TrayLock::new(port, context.runtime_dir.as_deref()) {
        Ok(lock) => lock,
        Err(_) => return 1,
    };
    match lock.acquire() {
        Ok(true) => {}
        Ok(false) => return 0,
        Err(_) => {
            let _ = writeln!(
                err,
                "Tepsi simgesi başlatılamadı (D-Bus oturumu bulunamadı olabilir). Çalışma zamanı dizinini kontrol et."
            );
            return 1;
        }
    }
    let result = crate::tray::run(
        &base_url,
        port,
        parent,
        data_dir,
        context.runtime_dir.as_deref(),
        context.config_home.as_deref(),
    );
    lock.close();
    match result {
        Ok(()) => 0,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            1
        }
    }
}

fn autostart(
    action: &str,
    host: &str,
    port: u16,
    context: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (Some(config), Some(data)) = (&context.config_home, &context.data_home) else {
        let _ = writeln!(err, "İşlem tamamlanamadı. Dosya erişimini kontrol et.");
        return 1;
    };
    match action {
        "enable" => match xdg::enable(config, data, host, port, &context.executable) {
            Ok(_) => {
                let _ = writeln!(out, "Tray için XDG otomatik başlangıç açıldı.");
                0
            }
            Err(_) => {
                let _ = writeln!(err, "İşlem tamamlanamadı. Dosya erişimini kontrol et.");
                1
            }
        },
        "disable" => match xdg::disable(config, data) {
            Ok(()) => {
                let _ = writeln!(out, "Tray için XDG otomatik başlangıç kapatıldı.");
                0
            }
            Err(_) => {
                let _ = writeln!(err, "İşlem tamamlanamadı. Dosya erişimini kontrol et.");
                1
            }
        },
        _ => {
            let _ = writeln!(
                out,
                "{}",
                if xdg::is_enabled(config) {
                    "Etkin"
                } else {
                    "Kapalı"
                }
            );
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home {
        config: tempfile::TempDir,
        data: tempfile::TempDir,
        context: Context,
    }

    fn home() -> Home {
        let (config, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let context = Context {
            config_home: Some(config.path().join("isolated config")),
            data_home: Some(data.path().to_path_buf()),
            executable: PathBuf::from("/opt/kapi/kapi-tray"),
            runtime_dir: None,
        };
        Home {
            config,
            data,
            context,
        }
    }

    fn run(home: &Home, args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = main(&args, &home.context, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn autostart_lifecycle_in_a_temporary_home() {
        let h = home();
        let entry = h
            .config
            .path()
            .join("isolated config/autostart/kapi-tray.desktop");
        assert_eq!(
            run(&h, &["autostart", "status"]),
            (0, "Kapalı\n".into(), String::new())
        );
        assert!(
            !h.config.path().join("isolated config").exists(),
            "status writes nothing"
        );
        assert_eq!(run(&h, &["--port", "8877", "autostart", "enable"]).0, 0);
        let content = std::fs::read_to_string(&entry).unwrap();
        assert!(content.contains("\"--port\" \"8877\"") && content.contains("/opt/kapi/kapi-tray"));
        assert_eq!(run(&h, &["autostart", "status"]).1, "Etkin\n");
        assert_eq!(run(&h, &["autostart", "disable"]).0, 0);
        assert_eq!(run(&h, &["autostart", "disable"]).0, 0);
        assert!(!entry.exists());
        assert_eq!(
            run(
                &h,
                &["autostart", "enable", "--host", "::1", "--port", "8878"]
            )
            .0,
            0
        );
        let content = std::fs::read_to_string(&entry).unwrap();
        assert!(content.contains("\"::1\"") && content.contains("\"8878\""));
        assert_eq!(
            std::fs::read_dir(h.data.path()).unwrap().count(),
            1,
            "only the icon theme dir"
        );
    }

    #[test]
    fn autostart_disable_succeeds_for_missing_entry_and_reports_removal_failure() {
        let h = home();
        let entry = xdg::entry_path(h.context.config_home.as_deref().unwrap());
        let args = ["autostart", "disable"];
        assert_eq!(run(&h, &args).0, 0);

        std::fs::create_dir_all(&entry).unwrap();
        let (code, out, err) = run(&h, &args);
        assert_eq!(code, 1);
        assert!(out.is_empty());
        assert_eq!(err, "İşlem tamamlanamadı. Dosya erişimini kontrol et.\n");
    }

    #[test]
    fn invalid_options_write_nothing_and_exit_2() {
        let h = home();
        assert_eq!(
            run(&h, &["--host", "example.org", "autostart", "enable"]).0,
            2
        );
        assert_eq!(run(&h, &["--port", "0", "autostart", "enable"]).0, 2);
        assert_eq!(run(&h, &["--port", "70000", "autostart", "enable"]).0, 2);
        assert!(!h.config.path().join("isolated config").exists());
        for command in ["setup", "forget"] {
            let (code, _, err) = run(&h, &[command]);
            assert_eq!((code, err.contains("invalid choice")), (2, true));
        }
        assert_eq!(run(&h, &["autostart", "fly"]).0, 2);
    }

    #[test]
    fn data_dir_must_be_absolute_without_control_characters() {
        let h = home();
        for bad in ["relative", "../kasa", "/kasa\n", "/kasa\u{7f}"] {
            let (code, _, err) = run(&h, &["--data-dir", bad]);
            assert_eq!(code, 2, "{bad:?}");
            assert!(err.contains("Veri dizini mutlak yol olmalı"));
        }
        assert_eq!(run(&h, &["--parent-pid", "0"]).0, 2);
        assert_eq!(run(&h, &["--parent-pid", "abc"]).0, 2);
    }

    #[test]
    fn a_second_tray_and_a_foreign_parent_exit_quietly_without_touching_d_bus() {
        use std::os::unix::fs::PermissionsExt;
        let mut h = home();
        let runtime = tempfile::tempdir().unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        h.context.runtime_dir = Some(runtime.path().to_path_buf());
        let mut again = TrayLock::new(8765, Some(runtime.path())).unwrap();
        assert!(again.acquire().unwrap());
        // A running tray makes a second one exit quietly with 0.
        assert_eq!(run(&h, &[]).0, 0);
        // A parent that is not ours: exit 0 before touching the lock.
        assert_eq!(run(&h, &["--parent-pid", "999999999"]).0, 0);
    }

    #[test]
    fn help_and_version_print_expected_output_and_exit_0() {
        let h = home();
        let (code, out, err) = run(&h, &["--version"]);
        assert_eq!(code, 0);
        assert_eq!(out, format!("kapi-tray {}\n", env!("CARGO_PKG_VERSION")));
        assert!(err.is_empty());

        for flag in ["--help", "-h"] {
            let (code, out, err) = run(&h, &[flag]);
            assert_eq!(code, 0, "{flag}");
            assert!(err.is_empty(), "{flag}: {err}");
            assert!(
                out.contains("--host")
                    && out.contains("--port")
                    && out.contains("--parent-pid")
                    && out.contains("--data-dir")
                    && out.contains("status")
                    && out.contains("autostart"),
                "{flag}: {out}"
            );
        }
    }
}
