//! Server startup and runtime lifecycle for `kapi serve`.
use crate::config::{is_loopback, ResolvedServeConfig};
use crate::{
    adapters, host, update, vault_missing, CliError, Desktop, Env, Outcome, Role, GENERIC,
};
use kapi_api::http::Cidr;
use kapi_api::runner::{MediaBackend, RunnerFactory};
use kapi_api::serve::serve;
use kapi_api::state::DeviceUnlock;
use kapi_api::{App, Config};
use kapi_desktop::keyring::device_unlock;
use kapi_store::{KdfParams, Vault, KEYFILE_NAME, SETUP_MARKER_NAME};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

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

/// Execution profile derived once at startup so demo isolation does not rely on scattered
/// `if demo` checks throughout server initialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeProfile {
    Normal,
    Demo,
}

impl RuntimeProfile {
    fn from_demo(demo: bool) -> Self {
        if demo {
            Self::Demo
        } else {
            Self::Normal
        }
    }

    fn is_demo(self) -> bool {
        matches!(self, Self::Demo)
    }

    fn allows_collectors(self) -> bool {
        !self.is_demo()
    }

    fn allows_media_network(self) -> bool {
        !self.is_demo()
    }

    fn allows_desktop_host(self) -> bool {
        !self.is_demo()
    }

    fn allows_tray(self) -> bool {
        !self.is_demo()
    }

    fn allows_push(self) -> bool {
        !self.is_demo()
    }

    fn allows_auto_leave(self) -> bool {
        !self.is_demo()
    }

    fn allows_updates(self) -> bool {
        !self.is_demo()
    }

    fn allows_webhooks(self) -> bool {
        !self.is_demo()
    }

    fn uses_isolated_runtime_dir(self) -> bool {
        self.is_demo()
    }

    fn device_unlock(self, unlock_with_device: bool, desktop: &Desktop) -> Option<DeviceUnlock> {
        match self {
            Self::Demo => Some(Arc::new(|vault: &Vault| {
                vault.unlock(crate::demo::DEMO_PASSPHRASE)
            })),
            Self::Normal => unlock_with_device.then(|| {
                let factory = Arc::clone(&desktop.keyring);
                Arc::new(move |vault: &Vault| {
                    let backend = factory().map_err(|_| kapi_store::Error::Backend)?;
                    device_unlock(backend)(vault)
                }) as DeviceUnlock
            }),
        }
    }
}

pub(crate) fn serve_command(cfg: ResolvedServeConfig, env: &mut Env, desktop: &Desktop) -> Outcome {
    let profile = RuntimeProfile::from_demo(cfg.demo);
    let prepared_vault = if profile.is_demo() {
        Some(crate::demo::prepare_demo_vault(&cfg.data_dir, env.kdf).map_err(CliError)?)
    } else {
        None
    };
    let keyfile = cfg.data_dir.join(KEYFILE_NAME).is_file();
    if cfg.setup_app {
        // 7.4a: a fresh directory starts the wizard, a directory with the wizard marker resumes
        // it; any other vault belongs to the normal core (the shell never gets here then).
        if keyfile && !cfg.data_dir.join(SETUP_MARKER_NAME).is_file() {
            return Err(CliError::new(
                "Veri dizininde kasa zaten var; ilk kurulum gerekmiyor. Normal başlatma için `kapi serve` kullan.",
            ));
        }
    }
    if !keyfile {
        if !cfg.setup && !cfg.setup_app {
            return Err(vault_missing(&cfg.data_dir));
        }
        // setup mode would create a fresh key for a database that cannot be opened with it
        if cfg.data_dir.join("kapi.db").exists() {
            return Err(CliError::new(
                "Veri dizininde kasa anahtarı yok ama kapi.db var; kurulum yapılamaz. Yedekten geri yükle ya da dizini boşalt.",
            ));
        }
    }
    if !is_loopback(&cfg.host) {
        let _ = writeln!(
            env.err,
            "Uyarı: Uzaktan erişim için HTTPS reverse proxy gereklidir."
        );
    }
    let ResolvedServeConfig {
        data_dir,
        host,
        port,
        panel_dir,
        role,
        allowed_hosts,
        trusted_proxies,
        public_cors_origins,
        max_connections,
        unlock_with_device,
        no_tray,
        setup,
        setup_app,
        exit_on_stdin_eof,
        demo: _,
    } = cfg;
    if profile.is_demo() {
        let _ = writeln!(
            env.err,
            "kapi: DEMO modu — tamamen yapay veriyle çalışıyor (ağ ve yerel toplayıcılar kapalı).\n  http://{host}:{port}/app\n  http://{host}:{port}/panel  (parola: {pass})\n  http://{host}:{port}/reviews",
            pass = crate::demo::DEMO_PASSPHRASE,
        );
    }
    let options = ServeOptions {
        data_dir,
        host,
        port,
        // None: the panel embedded in the binary; `--panel-dir` serves a directory instead.
        panel_dir,
        role,
        allowed_hosts,
        trusted_proxies,
        public_cors_origins,
        max_connections,
        runner_factory: profile
            .allows_collectors()
            .then(|| adapters::runner_factory_for(role))
            .flatten(),
        media: profile
            .allows_media_network()
            .then(adapters::media_backend)
            .flatten(),
        setup: setup.then(|| SetupOptions::stderr(env.kdf)),
        setup_app: setup_app.then(|| SetupAppOptions::stderr(env.kdf)),
        desktop_host: (profile.allows_desktop_host() && role.has_desktop_host()).then(|| {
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
        // In demo mode unlock with the fixed synthetic passphrase (never touches the keyring).
        // Otherwise the keyring is only touched inside the unlock attempt lazily.
        let unlock = profile.device_unlock(unlock_with_device, desktop);
        let mut tray = kapi_desktop::lifecycle::launch_tray(
            &options.host,
            options.port,
            &options.data_dir,
            !no_tray && options.role.has_tray() && !setup_app && profile.allows_tray(),
        )
        .ok();
        let stop = async {
            if exit_on_stdin_eof {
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
        let result =
            run_server_inner(options, listener, stop, unlock, profile, prepared_vault).await;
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
    run_server_inner(
        options,
        listener,
        shutdown,
        device_unlock,
        RuntimeProfile::Normal,
        None,
    )
    .await
}

/// Runs an isolated synthetic demo server on `listener` (no collectors, media network, push,
/// or update background task; unlocked with [`crate::demo::DEMO_PASSPHRASE`]).
pub async fn run_demo_server(
    options: ServeOptions,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    let unlock: DeviceUnlock = Arc::new(|vault: &Vault| vault.unlock(crate::demo::DEMO_PASSPHRASE));
    run_server_inner(
        options,
        listener,
        shutdown,
        Some(unlock),
        RuntimeProfile::Demo,
        None,
    )
    .await
}

async fn run_server_inner(
    options: ServeOptions,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
    device_unlock: Option<DeviceUnlock>,
    profile: RuntimeProfile,
    prepared_vault: Option<Arc<Vault>>,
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
    if profile.is_demo() {
        crate::demo::verify_demo_dir(&options.data_dir).map_err(std::io::Error::other)?;
    }
    let vault = match prepared_vault {
        Some(vault) => vault,
        None => match &setup {
            Some(_) => Vault::pending(&options.data_dir),
            None if setup_app.is_some() && !keyfile => Vault::pending(&options.data_dir),
            None => Vault::open(&options.data_dir),
        }
        .map_err(|_| std::io::Error::other("vault"))?,
    };
    let mut config = Config::new(&options.data_dir);
    if profile.uses_isolated_runtime_dir() {
        config.runtime_dir = Some(
            crate::demo::ensure_demo_runtime_dir(&options.data_dir)
                .map_err(std::io::Error::other)?,
        );
    }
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
    let updater = profile
        .allows_updates()
        .then(|| Arc::new(update::Updater::system(Some(&options.data_dir))));
    config.update = updater
        .as_ref()
        .map(|u| Arc::new(update::ApiHost::new(Arc::clone(u))) as _);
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
    config.runner_factory = profile
        .allows_collectors()
        .then_some(options.runner_factory)
        .flatten();
    // Background enrichment rides on the same backend (and the same pinned transport).
    config.media.auto = (profile.allows_media_network() && options.media.is_some())
        .then(kapi_api::media_auto::AutoOptions::default);
    config.media.backend = profile
        .allows_media_network()
        .then_some(options.media)
        .flatten();
    config.media.images = profile
        .allows_media_network()
        .then(adapters::image_backend)
        .flatten();
    config.media.discovery = profile
        .allows_media_network()
        .then(adapters::discovery_backend)
        .flatten();
    config.device.unlock = device_unlock.clone();
    // 6.4: every role can push to a configured target; only the server receives pushes.
    config.sync.worker.push = profile
        .allows_push()
        .then(|| {
            crate::sync_push::HttpsPush::shared()
                .ok()
                .map(kapi_sync_io::worker::PushHandle)
        })
        .flatten();
    // The owner finishes a member's departure on its own (K6b; docs/KARARLAR.md, 25 Kasım).
    config.sync.worker.auto_leave = profile.allows_auto_leave();
    config.sync.push_target_validator = Some(Arc::new(|text| {
        crate::sync_push::validate_target(text, false)
    }));
    if profile.allows_webhooks() {
        config.webhook_transport = match crate::webhook_transport::ReqwestWebhookTransport::shared()
        {
            Ok(transport) => kapi_api::webhook_worker::WebhookTransport::Ready(transport),
            Err(_) => {
                eprintln!(
                        "kapi: uyarı: webhook HTTP taşıyıcısı başlatılamadı; webhook teslimatı devre dışı"
                    );
                kapi_api::webhook_worker::WebhookTransport::InitFailed
            }
        };
    }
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
    let update_task = updater.map(|u| tokio::spawn(update::background(u)));
    let result = serve(app.clone(), listener, stop).await;
    if let Some(task) = update_task {
        task.abort();
    }
    drop(unlock_socket);
    drop(setup_socket);
    app.state.shutdown().await;
    result
}
