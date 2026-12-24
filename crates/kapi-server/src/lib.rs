//! Explicit data-directory CLI. Passwords are read only from a hidden
//! prompt; messages are fixed Turkish text; every failure is exit code 2.
//!
//! Not yet (reported, never silently ignored): `--demo` (needs the demo generator). R7 added
//! `--unlock-with-device`, `device …` (Secret Service via `kapi-desktop`), `autostart …`
//! (systemd user unit) and the tray launch (`--no-tray`; the tray UI backend is absent, see
//! `kapi_desktop::cli::SNI_BACKEND`). Source schedulers are wired in R5 through
//! [`kapi_api::runner::RunnerFactory`] (see [`ServeOptions::runner_factory`]); `adapters` binds the real runner and media service.
mod account_cli;
pub mod adapters;
mod config;
mod doctor_cli;
mod export_cli;
pub mod host;
mod setup_code_cli;
mod sync_cli;
pub mod sync_push;
mod unlock_cli;
pub mod update;
mod update_cli;

use kapi_api::state::DeviceUnlock;
use kapi_desktop::autostart::{self, Autostart, LoginService};
use kapi_desktop::keyring::{device_unlock, SecretToolBackend, Shared};
use kapi_desktop::DesktopError;

use kapi_api::http::Cidr;
use kapi_api::runner::{MediaBackend, RunnerFactory};
use kapi_api::serve::serve;
use kapi_api::{App, Config};
use kapi_model::Utc;
use kapi_store::tokens::{TokenStore, SCOPES};
use kapi_store::{Database, KdfParams, Vault, KEYFILE_NAME, SETUP_MARKER_NAME};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use kapi_api::MIN_PASSWORD;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const GENERIC: &str = "İşlem tamamlanamadı. Komutu ve kasa bilgilerini kontrol et.";
const HELP: &str = "\
kapi — yerel, şifreli kişisel veri kasası

Kullanım:
  kapi <komut> [seçenekler]
  kapi --version
  kapi --help | -h

Komutlar:
  init --data-dir D                  Yeni şifreli kasa oluştur
  serve [seçenekler]                 Sunucuyu başlat (--data-dir, --host, --port, --role,
                                     --panel-dir, --config, --allowed-host, --trusted-proxy,
                                     --public-cors-origin, --max-connections, --setup,
                                     --setup-app, --unlock-with-device, --no-tray,
                                     --exit-on-stdin-eof, --demo, --seed)
  token create|list|revoke           Erişim belirteçlerini yönet (--data-dir, --name, --scope)
  device enroll|revoke|status        Cihaz anahtarı kilidini yönet (--data-dir)
  autostart enable|disable|status    systemd kullanıcı servisini yönet (--data-dir, --port)
  sync <alt-komut>                   Cihazlar arası eşitlemeyi yönet (--data-dir,
                                     status|enable|disable|invite|join|join-confirm|
                                     join-finish|approve|reject|finalize|revoke|capsule|
                                     capsule-install|push-target|push-clear|
                                     migrate-to-server|leave|leave-approve|history-grant)
  password --data-dir D              Kasa parolasını değiştir
  recovery-key rotate --data-dir D   Kurtarma anahtarını yenile
  unlock --data-dir D                Kurtarma anahtarıyla kasayı aç ve parolayı sıfırla
  setup-code --data-dir D            İlk kurulum kodunu üret
  doctor [--data-dir D] [--json]     Kurulumu çevrimdışı denetle
  export --data-dir D                Kasa verisini dışa aktar (--format, --kind, --start,
                                     --end, --out)
  update check|apply                 Güncellemeleri denetle veya uygula (--data-dir, --config)
";

fn vault_missing(data_dir: &Path) -> CliError {
    let dir = data_dir.display();
    CliError(format!(
        "Veri dizininde kasa bulunamadı: {dir}. Yeni kasa için önce `kapi init --data-dir {dir}` çalıştır."
    ))
}

/// A fixed, content-free message that is safe to show the user.
struct CliError(String);

impl CliError {
    fn new(message: &str) -> Self {
        Self(message.to_owned())
    }
}

type Outcome = Result<(), CliError>;

pub struct Env {
    /// Hidden input: passwords, the recovery key and pairing messages.
    pub prompt: Box<dyn FnMut(&str) -> String>,
    /// Visible input: fingerprints typed for comparison (`kapi sync`).
    pub line: Box<dyn FnMut(&str) -> String>,
    pub kdf: KdfParams,
    pub out: Box<dyn Write>,
    pub err: Box<dyn Write>,
}

impl Env {
    pub fn terminal() -> Self {
        Self {
            prompt: Box::new(hidden_prompt),
            line: Box::new(visible_line),
            kdf: KdfParams::default(),
            out: Box::new(std::io::stdout()),
            err: Box::new(std::io::stderr()),
        }
    }
}

/// Reads a password without echo from a terminal (a plain line when stdin is not one).
fn hidden_prompt(prompt: &str) -> String {
    let mut stderr = std::io::stderr();
    let _ = write!(stderr, "{prompt}");
    let _ = stderr.flush();
    // SAFETY: termios calls on stdin with a zeroed, then kernel-filled struct.
    let saved = unsafe {
        let mut term: libc::termios = std::mem::zeroed();
        (libc::isatty(0) == 1 && libc::tcgetattr(0, &mut term) == 0).then_some(term)
    };
    if let Some(mut quiet) = saved {
        quiet.c_lflag &= !libc::ECHO;
        // SAFETY: valid fd and struct.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &quiet) };
    }
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    if let Some(term) = saved {
        // SAFETY: restores the saved settings.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &term) };
        let _ = writeln!(stderr);
    }
    line.trim_end_matches(['\n', '\r']).to_owned()
}

/// A visible line from stdin (a fingerprint the human reads off another screen).
fn visible_line(prompt: &str) -> String {
    let mut stderr = std::io::stderr();
    let _ = write!(stderr, "{prompt}");
    let _ = stderr.flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim_end_matches(['\n', '\r']).to_owned()
}

#[derive(Debug, Default)]
struct Parsed {
    command: String,
    action: String,
    data_dir: Option<PathBuf>,
    host: Option<String>,
    port: Option<String>,
    panel_dir: Option<PathBuf>,
    name: Option<String>,
    positional: Option<String>,
    scopes: Vec<String>,
    demo: bool,
    unlock_with_device: bool,
    no_tray: bool,
    /// 6.9: `--setup` / `KAPI_SETUP=1`; first-run setup from the panel (server role only).
    setup: bool,
    /// 7.4a: `--setup-app`; the desktop first-run wizard (no code; command line only).
    setup_app: bool,
    /// 7.4a: `--exit-on-stdin-eof`; the process ends cleanly when its stdin is closed.
    exit_on_stdin_eof: bool,
    role: Option<String>,
    allowed_hosts: Vec<String>,
    trusted_proxies: Vec<Cidr>,
    /// Raw `--public-cors-origin` values; validated in [`merge_settings`] (explicit error).
    public_cors_origins: Vec<String>,
    max_connections: Option<usize>,
    config: Option<PathBuf>,
    seed: Option<String>,
    server_device: Option<String>,
    apply: bool,
    /// `kapi sync leave`: `--handoff KAYNAK=CİHAZ` (repeatable), `--release KAYNAK` (repeatable),
    /// `--force`; `leave-approve` takes the device id as its positional.
    handoffs: Vec<(String, String)>,
    releases: Vec<String>,
    force: bool,
    folder: Option<PathBuf>,
    input: Option<PathBuf>,
    /// `kapi export`: `--format`, `--kind`, `--start`, `--end`, `--out`.
    format: Option<String>,
    kind: Option<String>,
    start: Option<String>,
    end: Option<String>,
    out: Option<PathBuf>,
}

/// argparse-compatible subset; anything unknown is a usage error (generic message, exit 2).
fn parse(args: &[String]) -> Result<Parsed, ()> {
    let mut parsed = Parsed::default();
    let mut iter = args.iter();
    parsed.command = iter.next().ok_or(())?.clone();
    let needs_action = [
        "token",
        "device",
        "autostart",
        "sync",
        "recovery-key",
        "update",
    ]
    .contains(&parsed.command.as_str());
    if ![
        "init",
        "serve",
        "token",
        "device",
        "autostart",
        "sync",
        "password",
        "recovery-key",
        "unlock",
        "setup-code",
        "export",
        "update",
    ]
    .contains(&parsed.command.as_str())
    {
        return Err(());
    }
    if needs_action {
        parsed.action = iter.next().ok_or(())?.clone();
    }
    while let Some(argument) = iter.next() {
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (argument.clone(), None),
        };
        let value = |iter: &mut std::slice::Iter<'_, String>| {
            inline.clone().or_else(|| iter.next().cloned()).ok_or(())
        };
        match flag.as_str() {
            "--data-dir" => parsed.data_dir = Some(PathBuf::from(value(&mut iter)?)),
            "--host" if parsed.command == "serve" => parsed.host = Some(value(&mut iter)?),
            "--port" => parsed.port = Some(value(&mut iter)?),
            "--panel-dir" if parsed.command == "serve" => {
                parsed.panel_dir = Some(PathBuf::from(value(&mut iter)?))
            }
            "--seed" if parsed.command == "serve" => parsed.seed = Some(value(&mut iter)?),
            "--demo" if parsed.command == "serve" => parsed.demo = true,
            "--unlock-with-device" if parsed.command == "serve" => parsed.unlock_with_device = true,
            "--no-tray" if parsed.command == "serve" => parsed.no_tray = true,
            "--setup" if parsed.command == "serve" => parsed.setup = true,
            "--setup-app" if parsed.command == "serve" => parsed.setup_app = true,
            "--exit-on-stdin-eof" if parsed.command == "serve" => parsed.exit_on_stdin_eof = true,
            "--role" if parsed.command == "serve" => {
                let role = value(&mut iter)?;
                Role::parse(&role).ok_or(())?;
                parsed.role = Some(role);
            }
            "--allowed-host" if parsed.command == "serve" => {
                // a bare name (no port, scheme or path), as the Host check compares names
                let host = config::valid_allowed_host(&value(&mut iter)?).ok_or(())?;
                parsed.allowed_hosts.push(host);
            }
            "--trusted-proxy" if parsed.command == "serve" => {
                parsed
                    .trusted_proxies
                    .push(Cidr::parse(&value(&mut iter)?).ok_or(())?);
            }
            "--public-cors-origin" if parsed.command == "serve" => {
                parsed.public_cors_origins.push(value(&mut iter)?);
            }
            "--config" if ["serve", "update"].contains(&parsed.command.as_str()) => {
                parsed.config = Some(PathBuf::from(value(&mut iter)?))
            }
            "--max-connections" if parsed.command == "serve" => {
                let n: usize = value(&mut iter)?.parse().map_err(|_| ())?;
                if n == 0 {
                    return Err(());
                }
                parsed.max_connections = Some(n);
            }
            "--name"
                if (parsed.command == "token" && parsed.action == "create")
                    || (parsed.command == "sync" && parsed.action == "join") =>
            {
                parsed.name = Some(value(&mut iter)?)
            }
            "--folder"
                if parsed.command == "sync"
                    && ["enable", "join"].contains(&parsed.action.as_str()) =>
            {
                parsed.folder = Some(PathBuf::from(value(&mut iter)?))
            }
            "--server-device"
                if parsed.command == "sync"
                    && ["push-target", "migrate-to-server"].contains(&parsed.action.as_str()) =>
            {
                parsed.server_device = Some(value(&mut iter)?)
            }
            "--apply" if parsed.command == "sync" && parsed.action == "migrate-to-server" => {
                parsed.apply = true
            }
            "--handoff" if parsed.command == "sync" && parsed.action == "leave" => {
                let pair = value(&mut iter)?;
                let (source, device) = pair.split_once('=').ok_or(())?;
                if source.is_empty() || device.is_empty() {
                    return Err(());
                }
                parsed.handoffs.push((source.to_owned(), device.to_owned()));
            }
            "--release" if parsed.command == "sync" && parsed.action == "leave" => {
                parsed.releases.push(value(&mut iter)?);
            }
            "--force" if parsed.command == "sync" && parsed.action == "leave" => {
                parsed.force = true
            }
            "--input"
                if parsed.command == "sync"
                    && [
                        "join",
                        "approve",
                        "join-confirm",
                        "finalize",
                        "join-finish",
                        "capsule-install",
                    ]
                    .contains(&parsed.action.as_str()) =>
            {
                parsed.input = Some(PathBuf::from(value(&mut iter)?))
            }
            "--format" if parsed.command == "export" => parsed.format = Some(value(&mut iter)?),
            "--kind" if parsed.command == "export" => parsed.kind = Some(value(&mut iter)?),
            "--start" if parsed.command == "export" => parsed.start = Some(value(&mut iter)?),
            "--end" if parsed.command == "export" => parsed.end = Some(value(&mut iter)?),
            "--out" if parsed.command == "export" => {
                parsed.out = Some(PathBuf::from(value(&mut iter)?))
            }
            "--scope" if parsed.command == "token" && parsed.action == "create" => {
                let scope = value(&mut iter)?;
                if !SCOPES.contains(&scope.as_str()) {
                    return Err(());
                }
                parsed.scopes.push(scope);
            }
            other
                if !other.starts_with('-')
                    && ((parsed.command == "token" && parsed.action == "revoke")
                        || (parsed.command == "sync"
                            && [
                                "revoke",
                                "capsule",
                                "push-target",
                                "migrate-to-server",
                                "leave-approve",
                            ]
                            .contains(&parsed.action.as_str())))
                    && parsed.positional.is_none() =>
            {
                parsed.positional = Some(other.to_owned());
            }
            _ => return Err(()),
        }
    }
    let actions_ok = match parsed.command.as_str() {
        "token" => ["create", "list", "revoke"].contains(&parsed.action.as_str()),
        "device" => ["enroll", "revoke", "status"].contains(&parsed.action.as_str()),
        "autostart" => ["enable", "disable", "status"].contains(&parsed.action.as_str()),
        "update" => ["check", "apply"].contains(&parsed.action.as_str()),
        "recovery-key" => parsed.action == "rotate",
        "sync" => [
            "status",
            "enable",
            "invite",
            "join",
            "join-confirm",
            "join-finish",
            "approve",
            "reject",
            "finalize",
            "revoke",
            "capsule",
            "capsule-install",
            "push-target",
            "push-clear",
            "migrate-to-server",
            "leave",
            "leave-approve",
            "history-grant",
            "disable",
        ]
        .contains(&parsed.action.as_str()),
        _ => true,
    };
    // `serve` may take the data dir from `KAPI_DATA_DIR` / the config file (checked after merging)
    // `update` works without a vault: `--data-dir` only picks where the result is cached
    let complete = (parsed.data_dir.is_some()
        || ["serve", "update"].contains(&parsed.command.as_str()))
        && actions_ok
        && !(parsed.command == "token"
            && parsed.action == "create"
            && (parsed.name.is_none() || parsed.scopes.is_empty()))
        && !(parsed.command == "token" && parsed.action == "revoke" && parsed.positional.is_none())
        && !(parsed.command == "sync"
            && ["enable", "join"].contains(&parsed.action.as_str())
            && parsed.folder.is_none())
        && !(parsed.command == "sync"
            && ["revoke", "capsule", "push-target", "leave-approve"]
                .contains(&parsed.action.as_str())
            && parsed.positional.is_none());
    complete.then_some(parsed).ok_or(())
}

type KeyringFactory = Arc<dyn Fn() -> Result<Shared, DesktopError> + Send + Sync>;
type Systemctl = Arc<dyn Fn(&[&str]) -> Result<i32, ()> + Send + Sync>;

/// Everything `device`, `autostart` and `serve --unlock-with-device` take from the desktop.
/// Tests inject fakes; [`Desktop::system`] is the only place that names the real backends.
pub struct Desktop {
    pub keyring: KeyringFactory,
    /// 7.4a: the keyring of the wizard's and the repair's device-key enrollment. Its calls are
    /// bounded (S10); the CLI's [`Desktop::keyring`] is not.
    pub enroll_keyring: KeyringFactory,
    pub systemctl: Systemctl,
    pub config_home: Option<PathBuf>,
    pub executable: Option<PathBuf>,
}

impl Desktop {
    pub fn system() -> Self {
        Self {
            keyring: Arc::new(|| {
                SecretToolBackend::system().map(|backend| Shared(Arc::new(backend)))
            }),
            enroll_keyring: Arc::new(|| {
                SecretToolBackend::system_with_timeout(kapi_api::device_key::ENROLL_TIMEOUT)
                    .map(|backend| Shared(Arc::new(backend)))
            }),
            systemctl: Arc::new(autostart::run_systemctl),
            config_home: None,
            executable: std::env::current_exe()
                .ok()
                .and_then(|p| p.canonicalize().ok()),
        }
    }
}

pub fn run(args: &[String], env: &mut Env) -> i32 {
    run_with(args, env, &Desktop::system())
}

pub fn run_with(args: &[String], env: &mut Env, desktop: &Desktop) -> i32 {
    run_with_extras(args, env, desktop, &Extras::system())
}

/// Starts the desktop app: program path and its arguments.
pub type LaunchFn = Box<dyn Fn(&Path, &[&str]) -> i32>;

/// Builds the updater of one command line (`--data-dir` if given).
pub type UpdaterFactory = Box<dyn Fn(Option<&Path>) -> update::Updater>;

/// 7.5a: what `kapi update ...` and the argument-less launch take from the machine. Tests inject
/// fakes; [`Extras::system`] is the only place that names the real ones.
pub struct Extras {
    /// Builds the updater for a command (`--data-dir` if given: where the result is cached).
    pub updater: UpdaterFactory,
    /// The running `kapi` binary (`kapi update apply` replaces it).
    pub exe: Option<PathBuf>,
    /// The packaged helper directory (`kapi-app` lives there; see [`update::libexec_dir`]).
    pub libexec: PathBuf,
    /// Starts the desktop app with the given arguments (the real one replaces this process);
    /// returns an exit code.
    pub launch: LaunchFn,
}

impl Extras {
    pub fn system() -> Self {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok());
        let libexec = update::libexec_dir(
            exe.as_deref(),
            std::env::var_os("KAPI_LIBEXEC_DIR").as_deref(),
        );
        Self {
            updater: Box::new(update::Updater::system),
            exe,
            libexec,
            launch: Box::new(exec_app),
        }
    }
}

/// Name of the Tauri window program inside the libexec directory.
pub const APP_BINARY: &str = "kapi-app";

/// Replaces this process with the desktop app (no arguments, nothing passed on but the
/// environment the app needs to open a window). Only returns when `exec` failed.
fn exec_app(app: &Path, arguments: &[&str]) -> i32 {
    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(app).args(arguments).exec();
    eprintln!("kapi: masaüstü uygulaması başlatılamadı: {}", error.kind());
    2
}

/// `kapi` without arguments (or with the single argument `--background`, which the autostart
/// entry uses to start the tray only): the desktop app when this install has one, otherwise the
/// usual usage error (server and Docker builds). Looked up in `<libexec>/kapi-app` (AUR, tarball
/// installs) and beside the `kapi` binary (the Tauri bundler puts it in `/usr/bin`).
fn launchable_app(extras: &Extras) -> Option<PathBuf> {
    let beside = extras
        .exe
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join(APP_BINARY));
    [Some(extras.libexec.join(APP_BINARY)), beside]
        .into_iter()
        .flatten()
        .find(|app| kapi_desktop::startup::is_executable(app))
}

pub fn run_with_extras(args: &[String], env: &mut Env, desktop: &Desktop, extras: &Extras) -> i32 {
    if args.first().map(String::as_str) == Some("doctor") {
        return doctor_cli::run(&args[1..], env, extras);
    }
    if args.first().map(String::as_str) == Some("--version") && args.len() == 1 {
        let _ = writeln!(env.out, "kapi {VERSION}");
        return 0;
    }
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) && args.len() == 1 {
        let _ = write!(env.out, "{HELP}");
        return 0;
    }
    if args.is_empty() || args == ["--background"] {
        if let Some(app) = launchable_app(extras) {
            let passed: Vec<&str> = args.iter().map(String::as_str).collect();
            return (extras.launch)(&app, &passed);
        }
    }
    let outcome = parse(args)
        .map_err(|()| CliError::new(GENERIC))
        .and_then(|parsed| merge_settings(parsed, &std::env::vars().collect::<Vec<_>>()))
        .and_then(|parsed| dispatch(&parsed, env, desktop, extras));
    match outcome {
        Ok(()) => 0,
        Err(CliError(message)) => {
            let _ = writeln!(env.err, "{message}");
            2
        }
    }
}

/// 6.2: for `serve`, fills what the command line left unset from `KAPI_*` variables, then from
/// the config file (`--config` / `KAPI_CONFIG`). Other commands pass through untouched.
fn merge_settings(mut parsed: Parsed, vars: &[(String, String)]) -> Result<Parsed, CliError> {
    if parsed.command == "update" {
        // the same data dir `serve` would use, so the CLI and the service share `update.json`
        // (the anti-rollback mark); none found is fine here: `apply` refuses, `check` is read-only
        if parsed.data_dir.is_none() {
            let cli = config::Settings::default();
            parsed.data_dir = config::resolve(cli, parsed.config.as_deref(), vars)
                .map_err(CliError)?
                .data_dir;
        }
        return Ok(parsed);
    }
    if parsed.command != "serve" {
        return Ok(parsed);
    }
    let public_cors_origins = config::parse_origins(&parsed.public_cors_origins)
        .map_err(|why| CliError(format!("`--public-cors-origin` geçersiz: {why}.")))?;
    let cli = config::Settings {
        role: parsed.role.take(),
        host: parsed.host.take(),
        port: parsed.port.take(),
        data_dir: parsed.data_dir.take(),
        allowed_hosts: std::mem::take(&mut parsed.allowed_hosts),
        trusted_proxies: std::mem::take(&mut parsed.trusted_proxies),
        public_cors_origins,
        max_connections: parsed.max_connections.take(),
        setup: parsed.setup.then_some(true),
    };
    let merged = config::resolve(cli, parsed.config.as_deref(), vars).map_err(CliError)?;
    parsed.role = merged.role;
    parsed.host = merged.host;
    parsed.port = merged.port;
    parsed.data_dir = merged.data_dir;
    parsed.allowed_hosts = merged.allowed_hosts;
    parsed.trusted_proxies = merged.trusted_proxies;
    parsed.public_cors_origins = merged.public_cors_origins;
    parsed.max_connections = merged.max_connections;
    parsed.setup = merged.setup.unwrap_or(false);
    if parsed.data_dir.is_none() {
        return Err(CliError::new(GENERIC));
    }
    let role = parsed
        .role
        .as_deref()
        .and_then(Role::parse)
        .unwrap_or_default();
    // K4: the server role unlocks with the web password only; no device key, no auto-unlock.
    if parsed.unlock_with_device && !role.unlocks_with_device() {
        return Err(CliError::new(
            "Sunucu rolünde --unlock-with-device kullanılamaz: sunucu yalnız web parolasıyla açılır (kilitli başlar, panelden açılır).",
        ));
    }
    // 7.4a: the desktop wizard is a different, code-less mode: desktop role, loopback only, no
    // device auto-unlock (the wizard enrolls the device itself), never together with `--setup`.
    if parsed.setup_app {
        if parsed.setup {
            return Err(CliError::new(
                "`--setup-app` ile `--setup` birlikte kullanılamaz: biri masaüstü, öteki sunucu kurulumudur.",
            ));
        }
        if !role.allows_setup_app() {
            return Err(CliError::new(
                "`--setup-app` yalnız masaüstü rolünde kullanılır; sunucu için `--setup` var.",
            ));
        }
        if !parsed.host.as_deref().is_none_or(is_loopback) {
            return Err(CliError::new(
                "`--setup-app` yalnız loopback adresinde çalışır (127.0.0.1, ::1 ya da localhost).",
            ));
        }
        if parsed.unlock_with_device {
            return Err(CliError::new(
                "`--setup-app` ile `--unlock-with-device` birlikte kullanılamaz.",
            ));
        }
    }
    // 6.9: a vault-less start is for the server role only; a desktop must never open without one
    // by accident.
    if parsed.setup && !role.allows_setup_code() {
        return Err(CliError::new(
            "`--setup` yalnız sunucu rolünde kullanılır (`--role server`); masaüstünde kasa `kapi init` ile ya da uygulama kurulumuyla oluşturulur.",
        ));
    }
    Ok(parsed)
}

fn dispatch(parsed: &Parsed, env: &mut Env, desktop: &Desktop, extras: &Extras) -> Outcome {
    let data_dir = parsed.data_dir.clone().unwrap_or_default();
    match parsed.command.as_str() {
        "init" => init(&data_dir, env),
        "serve" => serve_command(parsed, &data_dir, env, desktop),
        "token" => token(parsed, &data_dir, env),
        "sync" => sync_cli::run(parsed, &data_dir, env),
        "password" => account_cli::password(&data_dir, env),
        "unlock" => unlock_cli::unlock(&data_dir, env),
        "setup-code" => setup_code_cli::run(&data_dir, env),
        "export" => export_cli::run(parsed, &data_dir, env),
        "recovery-key" => account_cli::rotate_recovery_key(&data_dir, env),
        "device" => device(parsed, &data_dir, env, desktop),
        "autostart" => autostart_command(parsed, &data_dir, env, desktop),
        "update" => update_cli::run(parsed, env, extras),
        _ => Err(CliError::new("Bu komut Rust sürümünde henüz yok.")),
    }
}

fn init(data_dir: &Path, env: &mut Env) -> Outcome {
    // Refuse before prompting and before generating any fresh key material.
    if data_dir.exists()
        && std::fs::read_dir(data_dir).is_ok_and(|mut entries| entries.next().is_some())
    {
        return Err(CliError::new(
            "Bu dizin boş değil; burada zaten bir kasa olabilir.",
        ));
    }
    let password = (env.prompt)("Parola: ");
    if password.chars().count() < MIN_PASSWORD {
        return Err(CliError(format!(
            "Parola en az {MIN_PASSWORD} karakter olmalı."
        )));
    }
    if password != (env.prompt)("Parola (tekrar): ") {
        return Err(CliError::new("Parolalar eşleşmiyor."));
    }
    let generic = |_| CliError::new(GENERIC);
    let (vault, recovery) = Vault::create(data_dir, &password, env.kdf).map_err(generic)?;
    let opened = Database::open(Arc::clone(&vault), data_dir.join("kapi.db"));
    vault.lock();
    opened.map_err(generic)?;
    let _ = writeln!(env.out, "Kurtarma anahtarı (yalnız bir kez gösterilir):");
    let _ = writeln!(env.out, "{}", *recovery);
    let _ = writeln!(
        env.out,
        "UYARI: Bu anahtarı güvenli bir yerde sakla. Parola ve anahtar kaybolursa veri kurtarılamaz."
    );
    Ok(())
}

/// Opens the vault and database like every token/device command does; the vault is locked on drop.
struct Opened {
    vault: Arc<Vault>,
    db: Database,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.vault.lock();
    }
}

fn open(data_dir: &Path, env: &mut Env) -> Result<Opened, CliError> {
    let password = (env.prompt)("Parola: ");
    open_with(data_dir, &password)
}

fn open_with(data_dir: &Path, password: &str) -> Result<Opened, CliError> {
    let vault = Vault::open(data_dir).map_err(|error| match error {
        kapi_store::Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
            vault_missing(data_dir)
        }
        _ => CliError::new(GENERIC),
    })?;
    vault.unlock(password).map_err(|error| match error {
        kapi_store::Error::Unlock => CliError::new("Parola yanlış."),
        kapi_store::Error::KeyfileFormat => CliError::new(
            "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
        ),
        _ => CliError::new(GENERIC),
    })?;
    let db = Database::open(Arc::clone(&vault), data_dir.join("kapi.db")).map_err(|_| {
        vault.lock();
        CliError::new(GENERIC)
    })?;
    Ok(Opened { vault, db })
}

/// The reference `str(datetime)` of an aware UTC value: a space instead of `T`.
fn reference_str(time: Utc) -> String {
    time.isoformat().replacen('T', " ", 1)
}

fn token(parsed: &Parsed, data_dir: &Path, env: &mut Env) -> Outcome {
    let opened = open(data_dir, env)?;
    let store = TokenStore::new(&opened.db);
    match parsed.action.as_str() {
        "create" => {
            let scopes: Vec<&str> = parsed.scopes.iter().map(String::as_str).collect();
            let plaintext = store
                .create_token(parsed.name.as_deref().unwrap_or(""), &scopes, "owner")
                .map_err(|_| CliError::new("Token oluşturulamadı: bu ad kullanımda olabilir."))?;
            let _ = writeln!(env.out, "Token (yalnız bir kez gösterilir):");
            let _ = writeln!(env.out, "{plaintext}");
        }
        "list" => {
            let rows = store.list_tokens().map_err(|_| CliError::new(GENERIC))?;
            let text = |value: &str| Value::String(value.to_owned()).to_string();
            let optional = |time: Option<Utc>| {
                time.map_or_else(|| "null".to_owned(), |t| text(&reference_str(t)))
            };
            // `json.dumps(rows, ensure_ascii=False, default=str)`: the reference key order and separators.
            let items: Vec<String> = rows
                .iter()
                .map(|t| {
                    let scopes: Vec<String> = t.scopes.iter().map(|s| text(s)).collect();
                    format!(
                        "{{\"id\": {}, \"name\": {}, \"scopes\": [{}], \"view\": {}, \"created_at\": {}, \"last_used_at\": {}, \"revoked_at\": {}}}",
                        text(&t.id),
                        text(&t.name),
                        scopes.join(", "),
                        text(&t.view),
                        text(&reference_str(t.created_at)),
                        optional(t.last_used_at),
                        optional(t.revoked_at)
                    )
                })
                .collect();
            let _ = writeln!(env.out, "[{}]", items.join(", "));
        }
        _ => {
            let name = parsed.positional.as_deref().unwrap_or("");
            if !store
                .revoke_token(name)
                .map_err(|_| CliError::new(GENERIC))?
            {
                return Err(CliError::new("Token bulunamadı veya zaten iptal edilmiş."));
            }
            let _ = writeln!(env.out, "Token iptal edildi.");
        }
    }
    Ok(())
}

const KEYRING_UNAVAILABLE: &str = "Secret Service anahtar zinciri kullanılamıyor. gnome-keyring veya KWallet Secret Service desteğini ve masaüstü oturumunu kontrol et.";

/// The reference `_device_command`: this device's slot and its keyring item.
fn device(parsed: &Parsed, data_dir: &Path, env: &mut Env, desktop: &Desktop) -> Outcome {
    let opened = open(data_dir, env)?;
    let identity = kapi_store::device::device_id(&opened.db).map_err(|_| CliError::new(GENERIC))?;
    let enrolled = opened
        .vault
        .enrolled_devices()
        .map_err(|_| CliError::new(GENERIC))?
        .contains(&identity);
    let backend = || (desktop.keyring)().map_err(|_| CliError::new(KEYRING_UNAVAILABLE));
    match parsed.action.as_str() {
        "status" => {
            let _ = writeln!(
                env.out,
                "Bu cihaz: {}.",
                if enrolled {
                    "kayıtlı"
                } else {
                    "kayıtlı değil"
                }
            );
        }
        "enroll" => {
            if enrolled {
                return Err(CliError::new(
                    "Bu cihaz zaten kayıtlı; yenilemek için önce `kapi device revoke` çalıştır.",
                ));
            }
            let backend = backend()?;
            opened.vault.enroll_device(&identity, &backend).map_err(|_| {
                CliError::new("Cihaz kaydedilemedi. Secret Service anahtar zincirinin açık ve yazılabilir olduğunu kontrol et.")
            })?;
            let _ = writeln!(
                env.out,
                "Bu cihaz kaydedildi; cihaz anahtarı Secret Service anahtar zincirinde saklandı."
            );
        }
        _ => {
            // Commit the revocation first: a keyring failure cannot restore access.
            opened
                .vault
                .revoke_device(&identity, None)
                .map_err(|_| CliError::new(GENERIC))?;
            let failed = || {
                CliError::new("Cihaz yuvası iptal edildi; anahtar zinciri girdisi silinemedi. Anahtar zincirini açıp `kapi device revoke` komutunu tekrar çalıştır.")
            };
            let backend = backend().map_err(|_| failed())?;
            opened
                .vault
                .revoke_device(&identity, Some(&backend))
                .map_err(|_| failed())?;
            let _ = writeln!(env.out, "Bu cihazın yuvası iptal edildi.");
        }
    }
    Ok(())
}

/// The reference `kapi autostart enable|disable|status` (systemd user unit, no vault access).
fn autostart_command(
    parsed: &Parsed,
    data_dir: &Path,
    env: &mut Env,
    desktop: &Desktop,
) -> Outcome {
    let port = parsed
        .port
        .as_deref()
        .map_or(Some(8765), |p| p.parse::<u16>().ok().filter(|p| *p >= 1))
        .ok_or_else(|| CliError::new("Port 1 ile 65535 arasında olmalı."))?;
    let fixed = |e: DesktopError| CliError::new(e.0);
    let config = match &desktop.config_home {
        Some(home) => home.clone(),
        None => autostart::config_home().map_err(fixed)?,
    };
    let runner = Arc::clone(&desktop.systemctl);
    // a package-installed unit is enabled as it is, never shadowed by a user unit (7.5a)
    let service = if desktop.config_home.is_some() {
        Autostart::new(&config, Box::new(move |args| runner(args)))
    } else {
        Autostart::for_session(&config, Box::new(move |args| runner(args)))
    };
    match parsed.action.as_str() {
        "enable" => {
            let executable = desktop.executable.as_deref().ok_or_else(|| {
                CliError::new(
                    "kapi çalıştırılabilir dosyası bulunamadı; kurulu `kapi` komutunu kullan.",
                )
            })?;
            service
                .enable(data_dir, port, executable, true)
                .map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Otomatik başlatma etkinleştirildi; kapi kullanıcı servisi başlatıldı."
            );
        }
        "disable" => {
            service.disable(true).map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Otomatik başlatma kapatıldı; kapi kullanıcı servisi durduruldu."
            );
        }
        _ => {
            let status = service.status().map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Servis dosyası: {}.",
                if status.installed { "var" } else { "yok" }
            );
            let _ = writeln!(
                env.out,
                "Servis: {}.",
                if status.active {
                    "çalışıyor"
                } else {
                    "çalışmıyor"
                }
            );
        }
    }
    Ok(())
}

/// The process role lives in `kapi-api` (it also wires the config); re-exported here.
pub use kapi_api::role::Role;

/// Options of `kapi serve` after validation; `runner_factory` is the R5 attachment point.
pub struct ServeOptions {
    pub data_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub panel_dir: Option<PathBuf>,
    pub role: Role,
    /// Extra `Host` names accepted besides the loopback ones (the public name a reverse proxy
    /// forwards).
    pub allowed_hosts: Vec<String>,
    /// Reverse-proxy peers or networks (`IP` or CIDR) whose `X-Forwarded-For/Proto` are believed (6.5, 6.2). Default: none.
    pub trusted_proxies: Vec<Cidr>,
    /// 6.8: origins (`scheme://host[:port]`, already normalized by `kapi_api::cors::parse_origin`)
    /// that may read `/public/*` from a browser. Default: none (no CORS header at all).
    pub public_cors_origins: Vec<String>,
    /// Simultaneous connection cap (N2); `None` keeps the default (256).
    pub max_connections: Option<usize>,
    pub runner_factory: Option<RunnerFactory>,
    pub media: Option<Arc<dyn MediaBackend>>,
    /// 6.9: `Some` asks for first-run setup mode. It takes effect only when the data directory
    /// has no key file yet (server role); with a vault present it is ignored and a note is logged.
    pub setup: Option<SetupOptions>,
    /// 7.4a: `Some` asks for the desktop first-run wizard (`--setup-app`): a fresh data
    /// directory, or one with the wizard marker. Desktop role only.
    pub setup_app: Option<SetupAppOptions>,
    /// 7.4a: the machine's keyring/systemd/hints for the wizard and `/v1/device/key` (desktop
    /// role only; `None` leaves those routes at `404`).
    pub desktop_host: Option<Arc<dyn kapi_api::device_key::DesktopHost>>,
}

/// The desktop wizard (7.4a): how the vault is derived and where its fixed-text log lines go.
#[derive(Clone)]
pub struct SetupAppOptions {
    pub kdf: KdfParams,
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl SetupAppOptions {
    pub fn stderr(kdf: KdfParams) -> Self {
        Self {
            kdf,
            log: SetupOptions::stderr(kdf).log,
        }
    }
}

/// First-run setup (6.9): how the one-time code is announced and how the vault is derived.
#[derive(Clone)]
pub struct SetupOptions {
    pub kdf: KdfParams,
    /// Fixed-text process log lines; the one-time code is in exactly one of them. The default
    /// ([`SetupOptions::stderr`]) writes to stderr (`docker compose logs kapi`).
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl SetupOptions {
    pub fn stderr(kdf: KdfParams) -> Self {
        Self {
            kdf,
            log: Arc::new(|line| {
                let mut err = std::io::stderr().lock();
                let _ = writeln!(err, "{line}");
                let _ = err.flush();
            }),
        }
    }
}

/// Default listen address: loopback only, for every role (a reverse proxy connects to it).
pub const DEFAULT_HOST: &str = "127.0.0.1";

pub fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn serve_command(parsed: &Parsed, data_dir: &Path, env: &mut Env, desktop: &Desktop) -> Outcome {
    let port = parsed
        .port
        .as_deref()
        .map_or(Some(8765), |p| p.parse::<u16>().ok().filter(|p| *p >= 1))
        .ok_or_else(|| CliError::new(GENERIC))?;
    if parsed
        .seed
        .as_deref()
        .is_some_and(|s| s.parse::<i64>().is_err())
    {
        return Err(CliError::new(GENERIC));
    }
    if parsed.demo {
        if parsed.unlock_with_device {
            return Err(CliError::new(
                "Demo modunda cihaz anahtarıyla kilit açılamaz.",
            ));
        }
        return Err(CliError::new("Demo modu Rust sürümünde henüz yok."));
    }
    let keyfile = data_dir.join(KEYFILE_NAME).is_file();
    if parsed.setup_app {
        // 7.4a: a fresh directory starts the wizard, a directory with the wizard marker resumes
        // it; any other vault belongs to the normal core (the shell never gets here then).
        if keyfile && !data_dir.join(SETUP_MARKER_NAME).is_file() {
            return Err(CliError::new(
                "Veri dizininde kasa zaten var; ilk kurulum gerekmiyor. Normal başlatma için `kapi serve` kullan.",
            ));
        }
    }
    if !keyfile {
        if !parsed.setup && !parsed.setup_app {
            return Err(vault_missing(data_dir));
        }
        // setup mode would create a fresh key for a database that cannot be opened with it
        if data_dir.join("kapi.db").exists() {
            return Err(CliError::new(
                "Veri dizininde kasa anahtarı yok ama kapi.db var; kurulum yapılamaz. Yedekten geri yükle ya da dizini boşalt.",
            ));
        }
    }
    let host = parsed
        .host
        .clone()
        .unwrap_or_else(|| DEFAULT_HOST.to_owned());
    if !is_loopback(&host) {
        let _ = writeln!(
            env.err,
            "Uyarı: Uzaktan erişim için HTTPS reverse proxy gereklidir."
        );
    }
    let role = parsed
        .role
        .as_deref()
        .and_then(Role::parse)
        .unwrap_or_default();
    let options = ServeOptions {
        data_dir: data_dir.to_owned(),
        host,
        port,
        // None: the panel embedded in the binary; `--panel-dir` serves a directory instead.
        panel_dir: parsed.panel_dir.clone(),
        role,
        allowed_hosts: parsed.allowed_hosts.clone(),
        trusted_proxies: parsed.trusted_proxies.clone(),
        public_cors_origins: parsed.public_cors_origins.clone(),
        max_connections: parsed.max_connections,
        runner_factory: adapters::runner_factory_for(role),
        media: adapters::media_backend(),
        setup: parsed.setup.then(|| SetupOptions::stderr(env.kdf)),
        setup_app: parsed.setup_app.then(|| SetupAppOptions::stderr(env.kdf)),
        desktop_host: role.has_desktop_host().then(|| {
            Arc::new(host::SystemHost::new(
                Arc::clone(&desktop.enroll_keyring),
                Arc::clone(&desktop.systemctl),
                None,
            )) as Arc<dyn kapi_api::device_key::DesktopHost>
        }),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // database work runs on the blocking pool: bound it (the reference's threadpool is 40)
        .max_blocking_threads(64)
        .build()
        .map_err(|_| CliError::new(GENERIC))?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind((options.host.as_str(), options.port))
            .await
            .map_err(|_| {
                CliError::new("Adres dinlenemedi; host ve port değerlerini kontrol et.")
            })?;
        // The keyring is only touched inside the unlock attempt (the reference: lazily too); an
        // unavailable Secret Service leaves the server locked, it never stops it.
        let unlock: Option<DeviceUnlock> = parsed.unlock_with_device.then(|| {
            let factory = Arc::clone(&desktop.keyring);
            Arc::new(move |vault: &Vault| {
                let backend = factory().map_err(|_| kapi_store::Error::Backend)?;
                device_unlock(backend)(vault)
            }) as DeviceUnlock
        });
        let mut tray = kapi_desktop::lifecycle::launch_tray(
            &options.host,
            options.port,
            &options.data_dir,
            !parsed.no_tray && options.role.has_tray() && !parsed.setup_app,
        )
        .ok();
        let stop = async {
            if parsed.exit_on_stdin_eof {
                tokio::select! {
                    () = shutdown_signal() => {}
                    () = stdin_closed(std::io::stdin()) => {
                        eprintln!("kapi: stdin kapandı, sunucu duruyor");
                    }
                }
            } else {
                shutdown_signal().await;
            }
        };
        let result = run_server_with(options, listener, stop, unlock).await;
        if let Some(child) = tray.as_mut() {
            kapi_desktop::lifecycle::stop_tray(child);
        }
        result.map_err(|_| CliError::new(GENERIC))
    })
}

/// Resolves when `reader` reaches end of file (or fails): the shell that started the core with a
/// pipe as stdin is gone (`--exit-on-stdin-eof`). A plain thread, so a read that never returns
/// cannot keep the process alive. Anything that is sent over the pipe is ignored.
pub async fn stdin_closed(reader: impl std::io::Read + Send + 'static) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buffer = [0u8; 256];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = tx.send(());
    });
    let _ = rx.await;
}

/// How long the process keeps serving after `POST /v1/setup/finish` was answered, so the answer
/// reaches the window before the listener goes away.
const FINISH_GRACE: std::time::Duration = std::time::Duration::from_millis(400);

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    // Fixed text, no data: tells the journal why a clean exit (status 0) happened.
    tokio::select! {
        _ = term.recv() => eprintln!("kapi: SIGTERM alındı, sunucu duruyor"),
        _ = int.recv() => eprintln!("kapi: SIGINT alındı, sunucu duruyor"),
    }
}

/// Runs the server on `listener` until `shutdown` resolves, then locks the vault and removes
/// the identity file (the reference lifespan). The identity port is the bound port (decision G14).
pub async fn run_server(
    options: ServeOptions,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    run_server_with(options, listener, shutdown, None).await
}

/// [`run_server`] with the optional device-unlock step of `--unlock-with-device`.
pub async fn run_server_with(
    options: ServeOptions,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
    device_unlock: Option<DeviceUnlock>,
) -> std::io::Result<()> {
    let port = listener.local_addr()?.port();
    let setup = match &options.setup {
        Some(setup) if options.data_dir.join(KEYFILE_NAME).is_file() => {
            (setup.log)("kapi: kasa zaten var, kurulum modu yok sayıldı.");
            None
        }
        Some(_) if !options.role.allows_setup_code() => {
            return Err(std::io::Error::other("setup needs the server role"))
        }
        other => other.clone(),
    };
    // 7.4a: the desktop wizard (no code). A fresh directory starts it, the wizard marker resumes
    // it; a vault without the marker is a normal one and the wizard refuses to touch it.
    let keyfile = options.data_dir.join(KEYFILE_NAME).is_file();
    let setup_app = match &options.setup_app {
        Some(app) => {
            if !options.role.allows_setup_app() || options.setup.is_some() {
                return Err(std::io::Error::other("setup-app needs the desktop role"));
            }
            if keyfile && !options.data_dir.join(SETUP_MARKER_NAME).is_file() {
                return Err(std::io::Error::other("vault exists"));
            }
            Some(app.clone())
        }
        None => None,
    };
    let vault = match &setup {
        Some(_) => Vault::pending(&options.data_dir),
        None if setup_app.is_some() && !keyfile => Vault::pending(&options.data_dir),
        None => Vault::open(&options.data_dir),
    }
    .map_err(|_| std::io::Error::other("vault"))?;
    let mut config = Config::new(&options.data_dir);
    if let Some(setup) = setup {
        let code =
            kapi_api::setup::generate_code().ok_or_else(|| std::io::Error::other("random"))?;
        (setup.log)(&format!(
            "kapi ilk kurulum modu: kasa yok. Panelde kurulum ekranına bu tek kullanımlık kodu gir.\nKod yalnız bu süreç için geçerlidir ve bir daha gösterilmez; sunucu yeniden başlarsa yenisi üretilir.\n\n    {code}\n"
        ));
        config.setup = Some(kapi_api::state::SetupMode::Code(
            kapi_api::setup::SetupConfig {
                code,
                kdf: setup.kdf,
                log: Arc::clone(&setup.log),
            },
        ));
    }
    if let Some(app) = &setup_app {
        (app.log)("kapi ilk açılış kurulumu: masaüstü sihirbazı bekleniyor.");
        config.setup = Some(kapi_api::state::SetupMode::App(
            kapi_api::wizard::AppSetupConfig {
                kdf: app.kdf,
                log: Arc::clone(&app.log),
                keys_exist: keyfile,
            },
        ));
    }
    config.set_role(options.role, options.desktop_host.clone());
    // 7.5a: the signed update check (cached status for the API, a daily background check)
    let updater = Arc::new(update::Updater::system(Some(&options.data_dir)));
    config.update = Some(Arc::new(update::ApiHost::new(Arc::clone(&updater))));
    config.network.identity_port = port;
    config.panel_dir = options.panel_dir;
    // The wizard answers to the loopback names only (DNS rebinding): no extra host name.
    if setup_app.is_none() {
        config
            .network
            .allowed_hosts
            .extend(options.allowed_hosts.iter().map(|h| h.to_lowercase()));
    }
    // single addresses are /32 or /128 networks; one membership check covers both forms
    config.network.trusted_proxy_nets = options.trusted_proxies.clone();
    // 6.8: re-validated here too, so a caller that builds `ServeOptions` by hand cannot smuggle in
    // `*` or a malformed origin (such an entry is dropped, never matched).
    config.network.public_cors_origins = options
        .public_cors_origins
        .iter()
        .filter_map(|origin| kapi_api::cors::parse_origin(origin).ok())
        .collect();
    if let Some(max) = options.max_connections {
        config.network.max_connections = max;
    }
    config.runner_factory = options.runner_factory;
    // Background enrichment rides on the same backend (and the same pinned transport).
    config.media.auto = options
        .media
        .is_some()
        .then(kapi_api::media_auto::AutoOptions::default);
    config.media.backend = options.media;
    config.media.images = adapters::image_backend();
    config.media.discovery = adapters::discovery_backend();
    config.device.unlock = device_unlock.clone();
    // 6.4: every role can push to a configured target; only the server receives pushes.
    config.sync.worker.push = crate::sync_push::HttpsPush::shared()
        .ok()
        .map(kapi_sync_io::worker::PushHandle);
    // The owner finishes a member's departure on its own (K6b; docs/KARARLAR.md, 25 Kasım).
    config.sync.worker.auto_leave = true;
    config.sync.push_target_validator = Some(Arc::new(|text| {
        crate::sync_push::validate_target(text, false)
    }));
    let app = App::new(vault, config);
    app.state
        .startup(app.state.cfg.device.unlock.is_some())
        .await;
    // V3: owner-only unlock socket, independent of the network limiter (removed on shutdown)
    let unlock_socket = kapi_api::unlock_socket::UnlockSocket::start(Arc::clone(&app.state));
    // K57: owner-only socket that shows the one-time setup code (only while setup is pending)
    let setup_socket = kapi_api::setup_socket::SetupSocket::start(Arc::clone(&app.state));
    // 7.4a: `POST /v1/setup/finish` ends the process too (after its answer went out).
    let finished = Arc::clone(&app.state);
    let stop = async move {
        tokio::select! {
            () = shutdown => {}
            () = async {
                finished.setup.done.notified().await;
                tokio::time::sleep(FINISH_GRACE).await;
            } => {}
        }
    };
    let update_task = tokio::spawn(update::background(updater));
    let result = serve(app.clone(), listener, stop).await;
    update_task.abort();
    drop(unlock_socket);
    drop(setup_socket);
    app.state.shutdown().await;
    result
}
