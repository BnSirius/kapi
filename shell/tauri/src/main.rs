//! kapi desktop program (Tauri 2): one app with one tray icon. The webview exists only while
//! the window is open; closing it destroys the webview and the program stays in the tray.
//!
//! First run (7.4c, docs/ILK-ACILIS.md): with no vault (or an unfinished wizard) the shell starts
//! the core itself in setup mode (`setup_core`), opens the wizard in the window and, when the
//! wizard finishes, installs the user service and moves the window on to the app.
//!
//! The collector core (`kapi serve`, user unit `kapi.service`) is a separate background service.
//! The tray logic is `kapi-desktop`'s (ksni on its own thread); its actions are marshalled to the
//! Tauri main thread. The remote page gets no IPC: no commands, no capabilities.

mod args;
mod downloads;
mod instance;
mod login;
mod setup_core;
mod url_policy;
mod vds_panel;
mod window_state;

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kapi_desktop::autostart::{config_home, run_systemctl, Autostart};
use kapi_desktop::client::{Control, SetupLoginError, SetupStage, TcpTransport, TrayClient};
use kapi_desktop::controller::Event;
use kapi_desktop::lifecycle::TrayLock;
use kapi_desktop::model::server_url;
use kapi_desktop::paths::{default_data_dir, vault_state};
use kapi_desktop::tray::{run_with, xdg_open, Wiring};
use kapi_desktop::vds::{vds_title, VdsOrigin, LOCAL_TITLE};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, PermissionResponse};
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use login::{Outcome, Target};
use setup_core::{End, Host, Plan, SetupBackend, SystemInstaller};
use url_policy::{Action as NavAction, Nav};
use window_state::{Action, Input, WindowState};

const LABEL: &str = "main";

struct Shared {
    app: AppHandle,
    /// Origin the window is locked to (the core, or the `--url` of development mode).
    base: Url,
    base_text: String,
    state: Mutex<WindowState>,
    /// A page embedded in the program is shown (enables its two `kapi-action:` links).
    local_shown: AtomicBool,
    ready: AtomicBool,
    exit_after: Option<u64>,
    /// The vault directory (`--data-dir`, else the default one); `None` when it cannot be
    /// determined, which keeps the pre-wizard behavior.
    data_dir: Option<PathBuf>,
    port: u16,
    address: String,
    /// The default data directory and port (see `setup_core::is_standard_layout`).
    standard: bool,
    /// Process host of the setup core and, in a custom layout, of the normal core.
    setup: Option<Arc<Host>>,
    /// The local page's "Cihaz anahtarını onar" was clicked: the next fetch opens the repair page.
    repair_requested: AtomicBool,
    /// The window shows the login redirect: when `/app/` has loaded, go on to the repair page.
    repair_next: AtomicBool,
    /// 7.6: the origin the VDS panel window is locked to (set before the window is built).
    vds: Mutex<Option<VdsOrigin>>,
}

impl Shared {
    fn input(&self, input: Input) -> Action {
        self.state
            .lock()
            .map(|mut s| s.apply(input))
            .unwrap_or(Action::None)
    }

    /// Runs on any thread.
    fn dispatch(self: &Arc<Self>, input: Input) {
        match self.input(input) {
            Action::Fetch => {
                let shared = Arc::clone(self);
                std::thread::spawn(move || {
                    let outcome = shared.fetch();
                    if shared.input(Input::FetchDone) == Action::Present {
                        let main = Arc::clone(&shared);
                        let _ = shared.app.run_on_main_thread(move || main.present(outcome));
                    }
                });
            }
            Action::Focus => {
                let shared = Arc::clone(self);
                let _ = self.app.run_on_main_thread(move || shared.focus());
            }
            Action::Exit => self.app.exit(0),
            Action::Present | Action::AllowExit | Action::PreventExit | Action::None => {}
        }
    }

    fn fetch(self: &Arc<Self>) -> Outcome {
        let repair = self.repair_requested.swap(false, Ordering::SeqCst);
        let outcome = self.fetch_outcome();
        // Repair is only reachable through a local session: it follows a ready login.
        self.repair_next.store(
            repair && matches!(outcome, Outcome::Ready(_)),
            Ordering::SeqCst,
        );
        outcome
    }

    fn fetch_outcome(self: &Arc<Self>) -> Outcome {
        let state = self.data_dir.as_deref().map(vault_state);
        if let (Plan::Setup, Some(host)) = (setup_core::plan(state), &self.setup) {
            return match TrayClient::connect(&self.base_text) {
                Ok(client) => setup_core::obtain_setup(&SetupFlow {
                    shared: Arc::clone(self),
                    host: Arc::clone(host),
                    client,
                }),
                Err(_) => Outcome::SetupFailed,
            };
        }
        if let Some(host) = &self.setup {
            // A wizard that is just finishing installs the service first: wait for it.
            setup_core::wait_until_idle(
                || host.phase(),
                std::thread::sleep,
                setup_core::IDLE_POLLS,
            );
        }
        let unit = config_home()
            .ok()
            .map(|home| Autostart::for_session(&home, Box::new(run_systemctl)));
        // Custom layout (throwaway directory, other port): no user unit, the shell hosts the core.
        let hosted = self.setup.clone().filter(|_| !self.standard);
        match login::RealCore::new(&self.base_text, unit, hosted) {
            Ok(core) => login::obtain(&core),
            Err(_) => Outcome::Failed,
        }
    }

    /// The wizard's core ended with a finished vault: install the service (or host the normal
    /// core), then let an open window move on. Runs on the setup watcher thread.
    fn finish_setup(self: &Arc<Self>) {
        if let (Some(host), Some(data_dir)) = (&self.setup, &self.data_dir) {
            let installer = SystemInstaller {
                host: Arc::clone(host),
                standard: self.standard,
                data_dir: data_dir.clone(),
                port: self.port,
                address: self.address.clone(),
            };
            let done = setup_core::finish_install(&installer);
            eprintln!(
                "kapi: kurulum bitti (servis: {}, açılış girdisi: {}, kabuğun çekirdeği: {})",
                done.service, done.login_entry, done.hosted
            );
            host.install_done();
        }
        self.dispatch(Input::SetupFinished);
    }

    /// After a finished page load: the repair page follows the app root of a fresh local login.
    fn after_page_load(&self, window: &tauri::WebviewWindow, url: &Url) {
        if url_policy::is_app_root(&self.base, url)
            && self.repair_next.swap(false, Ordering::SeqCst)
        {
            let _ = window.navigate(url_policy::page_url(&self.base, url_policy::REPAIR_PATH));
        }
    }

    fn focus(&self) {
        if let Some(window) = self.app.get_webview_window(LABEL) {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }

    /// Main thread only: create the window or reuse the open one.
    fn present(self: &Arc<Self>, outcome: Outcome) {
        match login::target_for(outcome, &self.base) {
            Target::Remote(url) => self.show_target(WebviewUrl::External(url.clone()), url, false),
            Target::Local(page) => {
                let url = Url::parse(&format!("tauri://localhost/{page}"))
                    .unwrap_or_else(|_| self.base.clone());
                self.show_target(WebviewUrl::App(page.into()), url, true);
            }
        }
    }

    fn show_target(self: &Arc<Self>, create: WebviewUrl, url: Url, local: bool) {
        self.local_shown.store(local, Ordering::SeqCst);
        if let Some(window) = self.app.get_webview_window(LABEL) {
            let _ = window.navigate(url);
            self.focus();
            return;
        }
        if let Err(error) = self.build_window(create) {
            eprintln!("kapi: pencere açılamadı: {error}");
            downloads::notify_text(
                "kapi penceresi açılamadı. Tepsideki kapi simgesinden yeniden dene.",
            );
            self.dispatch(Input::WindowDestroyed);
        }
    }

    fn build_window(self: &Arc<Self>, target: WebviewUrl) -> tauri::Result<()> {
        let nav = Arc::clone(self);
        let load = Arc::clone(self);
        let download = Arc::clone(self);
        WebviewWindowBuilder::new(&self.app, LABEL, target)
            .title(LOCAL_TITLE)
            .inner_size(1280.0, 800.0)
            .resizable(true)
            .decorations(true)
            .on_navigation(move |target| nav.navigation(target))
            // Only the two Trakt activation pages leave the window (system browser); a new window
            // is never created.
            .on_new_window(|url, _| {
                if url_policy::external_allowed(&url) {
                    xdg_open(url.as_str());
                }
                NewWindowResponse::Deny
            })
            .on_download(move |_, event| match event {
                // Keep WebKit's default destination; refuse anything not made by the app itself.
                DownloadEvent::Requested { url, .. } => {
                    downloads::allow_download(&download.base, &url)
                }
                DownloadEvent::Finished { path, success, .. } => {
                    downloads::notify_finished(path, success);
                    true
                }
                _ => true,
            })
            .on_permission_request(|_, _| PermissionResponse::Deny)
            .on_page_load(move |window, payload| {
                if payload.event() == PageLoadEvent::Finished {
                    load.page_finished();
                    load.after_page_load(&window, payload.url());
                }
            })
            .build()
            .map(drop)
    }

    /// Main thread only (7.6): show the VDS panel window for `origin_text` (re-validated here: a
    /// plain origin, or K36's one-click login URL of that origin), or bring the open one to the
    /// front. A changed origin (re-paired VDS) or a login URL navigates it.
    fn present_vds(self: &Arc<Self>, origin_text: &str) {
        let Some((origin, url)) = vds_panel::start_url(origin_text) else {
            eprintln!("kapi: VDS paneli açılmadı: adres geçersiz");
            downloads::notify_text(
                "VDS paneli açılamadı: kayıtlı VDS adresi geçersiz. Eşleştirmeyi kontrol et.",
            );
            return;
        };
        let title = vds_title(&origin);
        let changed = match self.vds.lock() {
            Ok(mut current) => {
                let changed = current.as_ref() != Some(&origin);
                *current = Some(origin);
                changed
            }
            Err(_) => return,
        };
        if let Some(window) = self.app.get_webview_window(vds_panel::LABEL) {
            // K36: a fresh one-click login page replaces what the window shows (new session)
            if changed || vds_panel::is_login(&url) {
                let _ = window.set_title(&title);
                let _ = window.navigate(url);
            }
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
            return;
        }
        let nav = Arc::clone(self);
        let built =
            WebviewWindowBuilder::new(&self.app, vds_panel::LABEL, WebviewUrl::External(url))
                .title(&title)
                .inner_size(1200.0, 800.0)
                .resizable(true)
                .decorations(true)
                .on_navigation(move |target| nav.vds_navigation(target))
                .on_new_window(|url, _| {
                    let allowed = url_policy::external_allowed(&url);
                    if allowed {
                        xdg_open(url.as_str());
                    }
                    NewWindowResponse::Deny
                })
                // No downloads and no camera/location/etc. for a remote page.
                .on_download(|_, _| false)
                .on_permission_request(|_, _| PermissionResponse::Deny)
                .build();
        if let Err(error) = built {
            eprintln!("kapi: VDS paneli açılamadı: {error}");
            downloads::notify_text(
                "VDS paneli açılamadı. Tepsideki VDS paneli düğmesiyle yeniden dene.",
            );
        }
    }

    fn vds_navigation(&self, target: &Url) -> bool {
        let Ok(current) = self.vds.lock() else {
            return false;
        };
        let Some(origin) = current.as_ref() else {
            return false;
        };
        match vds_panel::decide(origin, target) {
            vds_panel::VdsNav::Allow => true,
            vds_panel::VdsNav::Deny => false,
            vds_panel::VdsNav::OpenExternal => {
                xdg_open(target.as_str());
                false
            }
        }
    }

    fn navigation(self: &Arc<Self>, target: &Url) -> bool {
        match url_policy::decide(&self.base, target, self.local_shown.load(Ordering::SeqCst)) {
            Nav::Allow => true,
            Nav::Deny => false,
            Nav::Action(NavAction::Retry) => {
                self.dispatch(Input::Retry);
                false
            }
            Nav::Action(NavAction::OpenPanel) => {
                self.open_panel_verified();
                false
            }
            Nav::Action(NavAction::Repair) => {
                self.repair_requested.store(true, Ordering::SeqCst);
                self.dispatch(Input::Retry);
                false
            }
            Nav::OpenExternal => {
                xdg_open(target.as_str());
                false
            }
        }
    }

    /// The browser only gets the panel URL after a fresh identity check of the core (same
    /// verification as the login code); otherwise nothing opens and the window retries, which
    /// ends on the matching local page. Runs the blocking check off the navigation callback.
    fn open_panel_verified(self: &Arc<Self>) {
        let shared = Arc::clone(self);
        std::thread::spawn(move || {
            let verified = TrayClient::connect(&shared.base_text)
                .map(|client| client.poll().kind.panel_openable())
                .unwrap_or(false);
            if verified {
                xdg_open(url_policy::panel_url(&shared.base).as_str());
            } else {
                shared.dispatch(Input::Retry);
            }
        });
    }

    /// Readiness contract: exactly one `kapi-shell: ready` line
    /// on stdout after the first finished page load; nothing else is ever printed there.
    fn page_finished(self: &Arc<Self>) {
        if self.ready.swap(true, Ordering::SeqCst) {
            return;
        }
        println!("kapi-shell: ready");
        let _ = std::io::stdout().flush();
        self.exit_later();
    }

    fn exit_later(self: &Arc<Self>) {
        if let Some(ms) = self.exit_after {
            let shared = Arc::clone(self);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                shared.dispatch(Input::Quit);
            });
        }
    }
}

/// The wizard core as `setup_core::obtain_setup` sees it: process host plus the verified client.
struct SetupFlow {
    shared: Arc<Shared>,
    host: Arc<Host>,
    client: TrayClient<TcpTransport>,
}

impl SetupBackend for SetupFlow {
    fn start(&self) -> bool {
        let shared = Arc::clone(&self.shared);
        self.host.start_setup(move |end| {
            if end == End::Finished {
                shared.finish_setup();
            }
        })
    }

    fn running(&self) -> bool {
        self.host.setup_running()
    }

    fn stage(&self) -> Result<Option<SetupStage>, SetupLoginError> {
        self.client.setup_stage()
    }

    fn code(&self) -> Result<String, SetupLoginError> {
        self.client.setup_login_code()
    }

    fn pause(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn die(message: &str, code: i32) -> ! {
    eprintln!("kapi: {message}");
    std::process::exit(code);
}

fn main() {
    #[cfg(debug_assertions)]
    let env_url = std::env::var("KAPI_SHELL_URL").ok();
    #[cfg(not(debug_assertions))]
    let env_url = None;
    let args = match args::parse_args(std::env::args().skip(1), env_url) {
        Ok(args) => args,
        Err(message) => die(&message, 2),
    };
    let dev = args.dev_url.is_some();
    let base_text = match &args.dev_url {
        Some(text) => match url_policy::validate(text) {
            Ok(url) => url.as_str().to_owned(),
            Err(message) => die(&format!("URL reddedildi: {message}"), 2),
        },
        None => server_url(&args.host, args.port).unwrap_or_else(|m| die(m, 2)),
    };
    let base = Url::parse(&base_text).unwrap_or_else(|_| die("geçersiz adres", 2));
    let data_dir = args.data_dir.clone().or_else(default_data_dir);
    let standard = data_dir.as_deref().is_some_and(|dir| {
        setup_core::is_standard_layout(dir, default_data_dir().as_deref(), args.port)
    });
    let setup = data_dir
        .clone()
        .map(|dir| Host::new(dir, args.port, args.host.clone()));
    if args.disable_dmabuf {
        // Hyprland white-screen workaround; must be set before the webview is created.
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    #[cfg(debug_assertions)]
    let exit_after = std::env::var("KAPI_SHELL_EXIT_AFTER_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());
    #[cfg(not(debug_assertions))]
    let exit_after = None;

    // Single instance: whoever holds the per-port lock is the instance; a second launch asks it
    // to show its window and leaves. (Shares the lock with `kapi-tray`: only one tray icon ever.)
    let mut lock = TrayLock::new(args.port, None).unwrap_or_else(|_| die("geçersiz port", 2));
    if !dev {
        match lock.acquire() {
            Ok(true) => {}
            Ok(false) => {
                match instance::signal_show(None, args.port, 15, Duration::from_millis(200)) {
                    Ok(()) => std::process::exit(0),
                    Err(_) => die(
                        "kapi zaten çalışıyor ama pencere isteği iletilemedi (eski bir kapi-tray açık olabilir)",
                        1,
                    ),
                }
            }
            Err(_) => die("Çalışma zamanı dizini kullanılamıyor ($XDG_RUNTIME_DIR)", 1),
        }
    }

    let app = tauri::Builder::default()
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| die(&format!("hata: {e}"), 1));
    let shared = Arc::new(Shared {
        app: app.handle().clone(),
        base,
        base_text: base_text.clone(),
        // Without a tray (development, `--no-tray`) closing the last window ends the program.
        state: Mutex::new(WindowState::new(dev || args.no_tray)),
        local_shown: AtomicBool::new(false),
        ready: AtomicBool::new(false),
        exit_after,
        data_dir,
        port: args.port,
        address: args.host.clone(),
        standard,
        setup,
        repair_requested: AtomicBool::new(false),
        repair_next: AtomicBool::new(false),
        vds: Mutex::new(None),
    });

    let listener = if dev {
        // Development: open the URL directly; the program ends with its window.
        let main = Arc::clone(&shared);
        let _ = shared.app.run_on_main_thread(move || {
            main.show_target(
                WebviewUrl::External(main.base.clone()),
                main.base.clone(),
                false,
            );
        });
        None
    } else {
        let show = Arc::clone(&shared);
        let listener =
            instance::Listener::start(None, args.port, move || show.dispatch(Input::Show))
                .map_err(|_| {
                    eprintln!(
                        "kapi: tek örnek soketi açılamadı; ikinci başlatma pencereyi öne getiremez"
                    )
                })
                .ok();
        if !args.no_tray {
            start_tray(&shared, &args);
        }
        if !args.background {
            shared.dispatch(Input::Show);
        }
        listener
    };
    let exit_code = app.run_return({
        let shared = Arc::clone(&shared);
        move |_, event| match event {
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } if label == LABEL => shared.dispatch(Input::WindowDestroyed),
            RunEvent::ExitRequested { code, api, .. } => {
                let input = Input::ExitRequested {
                    programmatic: code.is_some(),
                };
                if shared.input(input) == Action::PreventExit {
                    api.prevent_exit();
                }
            }
            _ => {}
        }
    });
    drop(listener);
    lock.close();
    std::process::exit(exit_code);
}

/// Starts the tray icon (ksni, own thread). "Aç" and icon clicks show the window, "Tray'den çık"
/// quits the program only; the core service keeps collecting.
fn start_tray(shared: &Arc<Shared>, args: &args::Args) {
    let (events, inbox) = std::sync::mpsc::channel::<Event>();
    let open = Arc::clone(shared);
    let vds_shared = Arc::clone(shared);
    let wiring = Wiring {
        events,
        inbox,
        opener: Box::new(move |_| open.dispatch(Input::Show)),
        // 7.6: "VDS paneli" opens its own window on the main thread; the origin is re-validated
        // there.
        vds_opener: Some(Box::new(move |origin: &str| {
            let origin = origin.to_owned();
            let main = Arc::clone(&vds_shared);
            let _ = vds_shared
                .app
                .run_on_main_thread(move || main.present_vds(&origin));
        })),
        started: Box::new(|| {}),
    };
    let shared = Arc::clone(shared);
    let (base_text, port, data_dir) = (shared.base_text.clone(), args.port, args.data_dir.clone());
    let background = args.background;
    std::thread::spawn(move || {
        match run_with(&base_text, port, None, data_dir, None, None, wiring) {
            Ok(()) => shared.dispatch(Input::Quit),
            Err(message) => {
                eprintln!("kapi: {message}");
                // Without a tray the window is the only way in: closing it ends the program.
                if let Ok(mut state) = shared.state.lock() {
                    state.set_exit_with_last_window(true);
                }
                if background {
                    shared.dispatch(Input::Show);
                }
            }
        }
    });
}
