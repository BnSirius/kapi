//! kapi desktop program (Tauri 2): one app with one tray icon. The webview exists only while
//! the window is open; closing it destroys the webview and the program stays in the tray.
//!
//! The collector core (`kapi serve`, user unit `kapi.service`) is a separate background service.
//! The tray logic is `kapi-desktop`'s (ksni on its own thread); its actions are marshalled to the
//! Tauri main thread. The remote page gets no IPC: no commands, no capabilities.

mod args;
mod downloads;
mod instance;
mod login;
mod url_policy;
mod window_state;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kapi_desktop::autostart::{config_home, run_systemctl, Autostart};
use kapi_desktop::controller::Event;
use kapi_desktop::lifecycle::TrayLock;
use kapi_desktop::model::server_url;
use kapi_desktop::tray::{run_with, xdg_open, Wiring};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, PermissionResponse};
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use login::{Outcome, Target};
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

    fn fetch(&self) -> Outcome {
        let unit = config_home()
            .ok()
            .map(|home| Autostart::new(&home, Box::new(run_systemctl)));
        match login::RealCore::new(&self.base_text, unit) {
            Ok(core) => login::obtain(&core),
            Err(_) => Outcome::Failed,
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
            self.dispatch(Input::WindowDestroyed);
        }
    }

    fn build_window(self: &Arc<Self>, target: WebviewUrl) -> tauri::Result<()> {
        let nav = Arc::clone(self);
        let load = Arc::clone(self);
        let download = Arc::clone(self);
        WebviewWindowBuilder::new(&self.app, LABEL, target)
            .title("kapi")
            .inner_size(1280.0, 800.0)
            .resizable(true)
            .decorations(true)
            .on_navigation(move |target| nav.navigation(target))
            .on_new_window(|_, _| NewWindowResponse::Deny)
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
            .on_page_load(move |_, payload| {
                if payload.event() == PageLoadEvent::Finished {
                    load.page_finished();
                }
            })
            .build()
            .map(drop)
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
                xdg_open(url_policy::panel_url(&self.base).as_str());
                false
            }
        }
    }

    /// Measurement contract of `scripts/shell-measure.py`: exactly one `kapi-shell: ready` line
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

fn die(message: &str, code: i32) -> ! {
    eprintln!("kapi: {message}");
    std::process::exit(code);
}

fn main() {
    let args = match args::parse_args(
        std::env::args().skip(1),
        std::env::var("KAPI_SHELL_URL").ok(),
    ) {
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
    if args.disable_dmabuf {
        // Hyprland white-screen workaround; must be set before the webview is created.
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    let exit_after = std::env::var("KAPI_SHELL_EXIT_AFTER_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());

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
        state: Mutex::new(WindowState::new(dev)),
        local_shown: AtomicBool::new(false),
        ready: AtomicBool::new(false),
        exit_after,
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
        start_tray(&shared, &args);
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
    let wiring = Wiring {
        events,
        inbox,
        opener: Box::new(move |_| open.dispatch(Input::Show)),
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
