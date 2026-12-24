//! Server startup, settings merge and runtime lifecycle for `kapi serve`.
use crate::cli_parse::Flags;
use crate::{
    adapters, config, host, update, vault_missing, CliError, Desktop, Env, Outcome, Role, GENERIC,
};
use kapi_api::http::Cidr;
use kapi_api::runner::{MediaBackend, RunnerFactory};
use kapi_api::serve::serve;
use kapi_api::state::DeviceUnlock;
use kapi_api::{App, Config};
use kapi_desktop::keyring::device_unlock;
use kapi_store::{KdfParams, Vault, KEYFILE_NAME, SETUP_MARKER_NAME};
use std::io::Write;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Default)]
pub(crate) struct ServeArgs {
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) host: Option<String>,
    pub(crate) port: Option<String>,
    pub(crate) panel_dir: Option<PathBuf>,
    pub(crate) role: Option<String>,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) trusted_proxies: Vec<Cidr>,
    /// Raw `--public-cors-origin` values; validated in [`merge_settings`] (explicit error).
    pub(crate) public_cors_origins: Vec<String>,
    pub(crate) max_connections: Option<usize>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) seed: Option<String>,
    pub(crate) demo: bool,
    pub(crate) unlock_with_device: bool,
    pub(crate) no_tray: bool,
    pub(crate) setup: bool,
    pub(crate) setup_app: bool,
    pub(crate) exit_on_stdin_eof: bool,
}

pub(crate) fn parse_serve(args: &[String]) -> Result<ServeArgs, ()> {
    let (mut flags, mut out) = (Flags::new(args), ServeArgs::default());
    while let Some(flag) = flags.next() {
        match flag.name {
            "--data-dir" => out.data_dir = Some(flags.path(&flag)?),
            "--host" => out.host = Some(flags.value(&flag)?),
            "--port" => out.port = Some(flags.value(&flag)?),
            "--panel-dir" => out.panel_dir = Some(flags.path(&flag)?),
            "--seed" => out.seed = Some(flags.value(&flag)?),
            "--demo" => out.demo = true,
            "--unlock-with-device" => out.unlock_with_device = true,
            "--no-tray" => out.no_tray = true,
            "--setup" => out.setup = true,
            "--setup-app" => out.setup_app = true,
            "--exit-on-stdin-eof" => out.exit_on_stdin_eof = true,
            "--role" => {
                let role = flags.value(&flag)?;
                Role::parse(&role).ok_or(())?;
                out.role = Some(role);
            }
            "--allowed-host" => {
                out.allowed_hosts
                    .push(config::valid_allowed_host(&flags.value(&flag)?).ok_or(())?);
            }
            "--trusted-proxy" => {
                out.trusted_proxies
                    .push(Cidr::parse(&flags.value(&flag)?).ok_or(())?);
            }
            "--public-cors-origin" => out.public_cors_origins.push(flags.value(&flag)?),
            "--config" => out.config = Some(flags.path(&flag)?),
            "--max-connections" => {
                let n: usize = flags.value(&flag)?.parse().map_err(|_| ())?;
                if n == 0 {
                    return Err(());
                }
                out.max_connections = Some(n);
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}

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

/// 6.2: for `serve`, fills what the command line left unset from `KAPI_*` variables, then from
/// the config file (`--config` / `KAPI_CONFIG`).
pub(crate) fn merge_settings(
    mut args: ServeArgs,
    vars: &[(String, String)],
) -> Result<ServeArgs, CliError> {
    let public_cors_origins = config::parse_origins(&args.public_cors_origins)
        .map_err(|why| CliError(format!("`--public-cors-origin` geçersiz: {why}.")))?;
    let cli = config::Settings {
        role: args.role.take(),
        host: args.host.take(),
        port: args.port.take(),
        data_dir: args.data_dir.take(),
        allowed_hosts: std::mem::take(&mut args.allowed_hosts),
        trusted_proxies: std::mem::take(&mut args.trusted_proxies),
        public_cors_origins,
        max_connections: args.max_connections.take(),
        setup: args.setup.then_some(true),
    };
    let merged = config::resolve(cli, args.config.as_deref(), vars).map_err(CliError)?;
    args.role = merged.role;
    args.host = merged.host;
    args.port = merged.port;
    args.data_dir = merged.data_dir;
    args.allowed_hosts = merged.allowed_hosts;
    args.trusted_proxies = merged.trusted_proxies;
    args.public_cors_origins = merged.public_cors_origins;
    args.max_connections = merged.max_connections;
    args.setup = merged.setup.unwrap_or(false);
    if args.data_dir.is_none() {
        return Err(CliError::new(GENERIC));
    }
    let role = args
        .role
        .as_deref()
        .and_then(Role::parse)
        .unwrap_or_default();
    // K4: the server role unlocks with the web password only; no device key, no auto-unlock.
    if args.unlock_with_device && !role.unlocks_with_device() {
        return Err(CliError::new(
            "Sunucu rolünde --unlock-with-device kullanılamaz: sunucu yalnız web parolasıyla açılır (kilitli başlar, panelden açılır).",
        ));
    }
    // 7.4a: the desktop wizard is a different, code-less mode: desktop role, loopback only, no
    // device auto-unlock (the wizard enrolls the device itself), never together with `--setup`.
    if args.setup_app {
        if args.setup {
            return Err(CliError::new(
                "`--setup-app` ile `--setup` birlikte kullanılamaz: biri masaüstü, öteki sunucu kurulumudur.",
            ));
        }
        if !role.allows_setup_app() {
            return Err(CliError::new(
                "`--setup-app` yalnız masaüstü rolünde kullanılır; sunucu için `--setup` var.",
            ));
        }
        if !args.host.as_deref().is_none_or(is_loopback) {
            return Err(CliError::new(
                "`--setup-app` yalnız loopback adresinde çalışır (127.0.0.1, ::1 ya da localhost).",
            ));
        }
        if args.unlock_with_device {
            return Err(CliError::new(
                "`--setup-app` ile `--unlock-with-device` birlikte kullanılamaz.",
            ));
        }
    }
    // 6.9: a vault-less start is for the server role only; a desktop must never open without one
    // by accident.
    if args.setup && !role.allows_setup_code() {
        return Err(CliError::new(
            "`--setup` yalnız sunucu rolünde kullanılır (`--role server`); masaüstünde kasa `kapi init` ile ya da uygulama kurulumuyla oluşturulur.",
        ));
    }
    Ok(args)
}

pub(crate) fn serve_command(args: &ServeArgs, env: &mut Env, desktop: &Desktop) -> Outcome {
    let data_dir = args
        .data_dir
        .as_deref()
        .ok_or_else(|| CliError::new(GENERIC))?;
    let port = args
        .port
        .as_deref()
        .map_or(Some(8765), |p| p.parse::<u16>().ok().filter(|p| *p >= 1))
        .ok_or_else(|| CliError::new(GENERIC))?;
    if args
        .seed
        .as_deref()
        .is_some_and(|s| s.parse::<i64>().is_err())
    {
        return Err(CliError::new(GENERIC));
    }
    if args.demo {
        if args.unlock_with_device {
            return Err(CliError::new(
                "Demo modunda cihaz anahtarıyla kilit açılamaz.",
            ));
        }
        return Err(CliError::new("Demo modu Rust sürümünde henüz yok."));
    }
    let keyfile = data_dir.join(KEYFILE_NAME).is_file();
    if args.setup_app {
        // 7.4a: a fresh directory starts the wizard, a directory with the wizard marker resumes
        // it; any other vault belongs to the normal core (the shell never gets here then).
        if keyfile && !data_dir.join(SETUP_MARKER_NAME).is_file() {
            return Err(CliError::new(
                "Veri dizininde kasa zaten var; ilk kurulum gerekmiyor. Normal başlatma için `kapi serve` kullan.",
            ));
        }
    }
    if !keyfile {
        if !args.setup && !args.setup_app {
            return Err(vault_missing(data_dir));
        }
        // setup mode would create a fresh key for a database that cannot be opened with it
        if data_dir.join("kapi.db").exists() {
            return Err(CliError::new(
                "Veri dizininde kasa anahtarı yok ama kapi.db var; kurulum yapılamaz. Yedekten geri yükle ya da dizini boşalt.",
            ));
        }
    }
    let host = args.host.clone().unwrap_or_else(|| DEFAULT_HOST.to_owned());
    if !is_loopback(&host) {
        let _ = writeln!(
            env.err,
            "Uyarı: Uzaktan erişim için HTTPS reverse proxy gereklidir."
        );
    }
    let role = args
        .role
        .as_deref()
        .and_then(Role::parse)
        .unwrap_or_default();
    let options = ServeOptions {
        data_dir: data_dir.to_owned(),
        host,
        port,
        // None: the panel embedded in the binary; `--panel-dir` serves a directory instead.
        panel_dir: args.panel_dir.clone(),
        role,
        allowed_hosts: args.allowed_hosts.clone(),
        trusted_proxies: args.trusted_proxies.clone(),
        public_cors_origins: args.public_cors_origins.clone(),
        max_connections: args.max_connections,
        runner_factory: adapters::runner_factory_for(role),
        media: adapters::media_backend(),
        setup: args.setup.then(|| SetupOptions::stderr(env.kdf)),
        setup_app: args.setup_app.then(|| SetupAppOptions::stderr(env.kdf)),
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
        let unlock: Option<DeviceUnlock> = args.unlock_with_device.then(|| {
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
            !args.no_tray && options.role.has_tray() && !args.setup_app,
        )
        .ok();
        let stop = async {
            if args.exit_on_stdin_eof {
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
