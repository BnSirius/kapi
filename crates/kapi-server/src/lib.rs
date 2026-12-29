//! Explicit data-directory CLI. Passwords are read only from a hidden
//! prompt; messages are fixed Turkish text; every failure is exit code 2.
//!
//! Not yet (reported, never silently ignored): see `kapi_desktop::cli::SNI_BACKEND` for the tray UI backend.
//! R7 added `--unlock-with-device`, `device …` (Secret Service via `kapi-desktop`), `autostart …`
//! (systemd user unit), the tray launch (`--no-tray`), and isolated synthetic `--demo`.
//! Source schedulers are wired in R5 through [`kapi_api::runner::RunnerFactory`] (see [`ServeOptions::runner_factory`]);
//! `adapters` binds the real runner and media service.
mod account_cli;
pub mod adapters;
mod admin_cli;
mod cli_parse;
mod config;
pub mod demo;
mod doctor_cli;
mod export_cli;
pub mod game_wrap_cli;
pub mod host;
mod import_cli;
pub mod mcp;
mod query_cli;
mod serve;
mod setup_code_cli;
mod sync_cli;
pub mod sync_push;
mod unlock_cli;
pub mod update;
mod update_cli;
pub mod webhook_transport;

use cli_parse::{AccountAction, Command};
use kapi_desktop::autostart;
use kapi_desktop::keyring::{SecretToolBackend, Shared};
use kapi_desktop::DesktopError;
use kapi_store::{Database, KdfParams, Vault};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

pub use config::{is_loopback, DEFAULT_HOST};
pub use kapi_api::role::Role;
pub use kapi_api::MIN_PASSWORD;
pub use serve::{
    run_demo_server, run_server, run_server_with, stdin_closed, ServeOptions, SetupAppOptions,
    SetupOptions,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const GENERIC: &str = "İşlem tamamlanamadı. Komutu ve kasa bilgilerini kontrol et.";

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
    let mut line = Zeroizing::new(String::new());
    let _ = std::io::stdin().lock().read_line(&mut line);
    if let Some(term) = saved {
        // SAFETY: restores the saved settings.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &term) };
        let _ = writeln!(stderr);
    }
    while line.ends_with(['\n', '\r']) {
        line.pop();
    }
    std::mem::take(&mut *line)
}

/// Reads a hidden secret from `env.prompt` directly into a zeroizing buffer.
pub(crate) fn prompt_secret(env: &mut Env, prompt: &str) -> Zeroizing<String> {
    Zeroizing::new((env.prompt)(prompt))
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

/// Opens the vault and database like every token/device command does; the vault is locked on drop.
struct Opened {
    vault: Arc<Vault>,
    db: Arc<Database>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.vault.lock();
    }
}

fn open(data_dir: &Path, env: &mut Env) -> Result<Opened, CliError> {
    let password = prompt_secret(env, "Parola: ");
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
    let db = Arc::new(
        Database::open(Arc::clone(&vault), data_dir.join("kapi.db")).map_err(|_| {
            vault.lock();
            CliError::new(GENERIC)
        })?,
    );
    Ok(Opened { vault, db })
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

pub fn run(args: &[String], env: &mut Env) -> i32 {
    run_with(args, env, &Desktop::system())
}

pub fn run_with(args: &[String], env: &mut Env, desktop: &Desktop) -> i32 {
    run_with_extras(args, env, desktop, &Extras::system())
}

fn exit_code(outcome: Outcome, env: &mut Env) -> i32 {
    match outcome {
        Ok(()) => 0,
        Err(CliError(message)) => {
            let _ = writeln!(env.err, "{message}");
            2
        }
    }
}

pub fn run_with_extras(args: &[String], env: &mut Env, desktop: &Desktop, extras: &Extras) -> i32 {
    let command = match cli_parse::parse(args) {
        Ok(command) => command,
        Err(()) => {
            let _ = writeln!(env.err, "{GENERIC}");
            return 2;
        }
    };
    let outcome = match command {
        Command::Version => {
            let _ = writeln!(env.out, "kapi {VERSION}");
            return 0;
        }
        Command::Help => {
            let _ = write!(env.out, "{}", admin_cli::HELP);
            return 0;
        }
        Command::Doctor(options) => return doctor_cli::run(options, env, extras),
        Command::LaunchApp { background } => match launchable_app(extras) {
            Some(app) if background => return (extras.launch)(&app, &["--background"]),
            Some(app) => return (extras.launch)(&app, &[]),
            None => Err(CliError::new(GENERIC)),
        },
        Command::Init(data_dir) => admin_cli::init(&data_dir, env),
        Command::Serve(args) => {
            let vars: Vec<(String, String)> = std::env::vars().collect();
            config::resolve_serve(args, &vars)
                .map_err(CliError)
                .and_then(|cfg| serve::serve_command(cfg, env, desktop))
        }
        Command::Token(data_dir, action) => admin_cli::token(&action, &data_dir, env),
        Command::Device(data_dir, action) => admin_cli::device(&action, &data_dir, env, desktop),
        Command::Autostart(data_dir, port, action) => {
            admin_cli::autostart_command(&action, port.as_deref(), &data_dir, env, desktop)
        }
        Command::Sync(data_dir, action) => sync_cli::run(action, &data_dir, env),
        Command::Export(data_dir, args) => export_cli::run(&args, &data_dir, env),
        Command::Mcp(args) => mcp::run(&args, env),
        Command::Query(data_dir, args) => query_cli::run(&args, &data_dir, env),
        Command::Import(data_dir, args) => import_cli::run(&args, &data_dir, env),
        Command::Account(data_dir, action) => match action {
            AccountAction::Password => account_cli::password(&data_dir, env),
            AccountAction::RotateRecoveryKey => account_cli::rotate_recovery_key(&data_dir, env),
        },
        Command::Update {
            mut data_dir,
            config,
            action,
        } => {
            // the same data dir `serve` would use, so the CLI and the service share `update.json`
            // (the anti-rollback mark); none found is fine here: `apply` refuses, `check` is read-only
            let resolved = if data_dir.is_none() {
                let vars: Vec<(String, String)> = std::env::vars().collect();
                config::resolve_data_dir(config.as_deref(), &vars).map_err(CliError)
            } else {
                Ok(data_dir.take())
            };
            resolved.and_then(|dir| update_cli::run(action, dir.as_deref(), env, extras))
        }
        Command::Unlock(data_dir) => unlock_cli::unlock(&data_dir, env),
        Command::SetupCode(data_dir) => setup_code_cli::run(&data_dir, env),
        Command::GameWrap(args) => return game_wrap_cli::run(&args, env),
    };
    exit_code(outcome, env)
}
