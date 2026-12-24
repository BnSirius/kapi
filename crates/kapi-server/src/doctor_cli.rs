//! Offline installation checks. Only fixed paths and filesystem metadata are inspected.
use crate::{launchable_app, Env, Extras, APP_BINARY, GENERIC, VERSION};
use serde_json::json;
use std::env;
use std::ffi::CString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Options {
    data_dir: Option<PathBuf>,
    json: bool,
}

fn parse(args: &[String]) -> Option<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        match argument.split_once('=') {
            None if argument == "--json" => options.json = true,
            None if argument == "--data-dir" => {
                let path = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))?;
                options.data_dir = Some(PathBuf::from(path));
            }
            Some(("--data-dir", path)) if !path.is_empty() => {
                options.data_dir = Some(PathBuf::from(path));
            }
            _ => return None,
        }
    }
    Some(options)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Ok,
    Warn,
    Error,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Warn => "UYARI",
            Self::Error => "HATA",
        }
    }

    fn json_name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

struct Check {
    id: &'static str,
    label: &'static str,
    status: Status,
    detail: &'static str,
}

fn data_dir_status(path: Option<&Path>) -> (Status, &'static str) {
    let Some(path) = path else {
        return (Status::Warn, "Veri dizini belirlenemedi.");
    };
    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_dir() => (Status::Error, "Veri yolu bir dizin değil."),
        Ok(metadata) if metadata.permissions().mode() & 0o077 != 0 => (
            Status::Warn,
            "Grup veya diğer kullanıcılar için izinler açık.",
        ),
        Ok(_) => (Status::Ok, "Veri dizini mevcut ve izinleri kısıtlı."),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            (Status::Warn, "Veri dizini henüz kurulmamış.")
        }
        Err(_) => (Status::Error, "Veri dizinine erişilemedi."),
    }
}

// Ok(false) means absent. Other file types and unreadable files are errors.
fn readable_file(path: &Path) -> Result<bool, ()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        _ => return Err(()),
    }
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| ())?;
    // SAFETY: path is NUL-terminated and lives for the call. The permission check does not open it.
    let result = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            path.as_ptr(),
            libc::R_OK,
            libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    (result == 0).then_some(true).ok_or(())
}

fn vault_status(path: Option<&Path>, data_dir_status: Status) -> (Status, &'static str) {
    if data_dir_status == Status::Error {
        return (Status::Error, "Kasa dosyaları denetlenemedi.");
    }
    let Some(path) = path else {
        return (Status::Warn, "Kasa kurulumu bekleniyor.");
    };
    match (
        readable_file(&path.join(kapi_store::KEYFILE_NAME)),
        readable_file(&path.join("kapi.db")),
    ) {
        (Ok(true), Ok(true)) => (Status::Ok, "İki kasa dosyası da mevcut ve okunabilir."),
        (Ok(false), Ok(false)) => (Status::Warn, "Kasa kurulumu bekleniyor."),
        (Ok(_), Ok(_)) => (Status::Error, "Eksik kasa dosyası."),
        _ => (
            Status::Error,
            "Kasa dosyası okunamıyor veya normal dosya değil.",
        ),
    }
}

fn desktop_app_found(extras: &Extras) -> bool {
    launchable_app(extras).is_some()
        || env::var_os("PATH").is_some_and(|path| {
            env::split_paths(&path)
                .any(|dir| kapi_desktop::startup::is_executable(&dir.join(APP_BINARY)))
        })
}

fn entry_is_disabled(content: &str) -> bool {
    content.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "Hidden=true" || trimmed == "X-GNOME-Autostart-enabled=false"
    })
}

fn autostart_enabled() -> bool {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        });
    let mut user_disabled = std::collections::HashSet::new();
    if let Some(dir) = &config_home {
        for name in kapi_desktop::autostart::xdg::PACKAGED_ENTRIES {
            let path = dir.join("autostart").join(name);
            if let Ok(content) = fs::read_to_string(&path) {
                if entry_is_disabled(&content) {
                    user_disabled.insert(name);
                } else {
                    return true;
                }
            }
        }
    }
    let config_dirs: Vec<PathBuf> = match env::var_os("XDG_CONFIG_DIRS") {
        Some(raw) if !raw.is_empty() => env::split_paths(&raw)
            .filter(|p| !p.as_os_str().is_empty())
            .collect(),
        _ => vec![PathBuf::from("/etc/xdg")],
    };
    for dir in config_dirs {
        for name in kapi_desktop::autostart::xdg::PACKAGED_ENTRIES {
            if user_disabled.contains(name) {
                continue;
            }
            let path = dir.join("autostart").join(name);
            if let Ok(content) = fs::read_to_string(&path) {
                if !entry_is_disabled(&content) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn run(args: &[String], env: &mut Env, extras: &Extras) -> i32 {
    let Some(options) = parse(args) else {
        let _ = writeln!(env.err, "{GENERIC}");
        return 2;
    };
    let data_dir = options
        .data_dir
        .or_else(|| {
            env::var_os("KAPI_DATA_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(kapi_desktop::paths::default_data_dir);
    let (data_status, data_detail) = data_dir_status(data_dir.as_deref());
    let (vault_status, vault_detail) = vault_status(data_dir.as_deref(), data_status);
    let (app_status, app_detail) = if desktop_app_found(extras) {
        (Status::Ok, "Masaüstü uygulaması bulundu.")
    } else {
        (
            Status::Warn,
            "Masaüstü uygulaması bulunamadı. Bu, yalnız sunucu modu için normaldir.",
        )
    };
    let checks = [
        Check {
            id: "version",
            label: "Sürüm",
            status: Status::Ok,
            detail: VERSION,
        },
        Check {
            id: "data_dir",
            label: "Veri dizini",
            status: data_status,
            detail: data_detail,
        },
        Check {
            id: "vault",
            label: "Kasa",
            status: vault_status,
            detail: vault_detail,
        },
        Check {
            id: "desktop_app",
            label: "Masaüstü uygulaması",
            status: app_status,
            detail: app_detail,
        },
        Check {
            id: "autostart",
            label: "Otomatik başlatma",
            status: Status::Ok,
            detail: if autostart_enabled() {
                "Etkin."
            } else {
                "Kapalı."
            },
        },
    ];
    let errors = checks.iter().filter(|c| c.status == Status::Error).count();
    if options.json {
        let checks =
            checks.map(|c| json!({"id": c.id, "status": c.status.json_name(), "detail": c.detail}));
        let _ = writeln!(
            env.out,
            "{}",
            json!({"ok": errors == 0, "version": VERSION, "checks": checks})
        );
    } else {
        let warnings = checks.iter().filter(|c| c.status == Status::Warn).count();
        for check in &checks {
            let _ = writeln!(
                env.out,
                "[{}] {} — {}",
                check.status.label(),
                check.label,
                check.detail
            );
        }
        let _ = writeln!(env.out, "Özet — {warnings} uyarı, {errors} hata.");
    }
    i32::from(errors != 0)
}
