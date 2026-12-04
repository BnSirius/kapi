//! StatusNotifierItem adapter on `ksni`.
//!
//! This file only translates: [`MenuItem`]s become ksni menu items, tooltip/icon become
//! tray properties and every click is forwarded as an [`Event`] into the channel the
//! [`Controller`] reads. All decisions (what is enabled, which icon, what a click means) live
//! in `model` and `controller`; nothing here talks to the kapi server.
//!
//! Icons: ksni can only carry ARGB32 pixmaps or an `icon_name`, and rasterizing the SVGs
//! would need a new dependency. The tray therefore names themed icons (`kapi-tray-<name>`)
//! and points `icon_theme_path` at a private directory under `$XDG_RUNTIME_DIR/kapi/` into
//! which the embedded SVGs are written at start (0700/0600, rewritten only when different).
use crate::autostart::{config_home, Autostart};
use crate::client::{TcpTransport, TrayClient};
use crate::controller::{Controller, Event, Ui};
use crate::icons;
use crate::model::MenuItem;
use crate::runtime::open_kapi_dir;
use crate::startup::{kapi_executable, LoginStartup};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

type SniItem = ksni::MenuItem<KapiTray>;

/// Themed icon name for a model icon (`normal` -> `kapi-tray-normal`).
pub fn icon_name(icon: &str) -> String {
    format!("kapi-tray-{icon}")
}

/// The event a menu entry produces; `None` for labels, separators and submenu parents.
pub fn event_for(item: &MenuItem) -> Option<Event> {
    match item.action {
        "" | "separator" => None,
        action => Some(Event::Menu {
            action: action.to_owned(),
            minutes: item.minutes,
        }),
    }
}

/// ksni treats `_` in labels as an access-key marker; `__` is a literal underscore.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

fn convert(items: &[MenuItem]) -> Vec<SniItem> {
    items
        .iter()
        .map(|item| {
            if item.action == "separator" {
                return SniItem::Separator;
            }
            if !item.children.is_empty() {
                return SubMenu {
                    label: label(&item.text),
                    enabled: item.enabled,
                    submenu: convert(&item.children),
                    ..Default::default()
                }
                .into();
            }
            let event = event_for(item);
            let activate = move |tray: &mut KapiTray| {
                if let Some(event) = &event {
                    let _ = tray.events.send(event.clone());
                }
            };
            match item.checked {
                Some(checked) => CheckmarkItem {
                    label: label(&item.text),
                    enabled: item.enabled,
                    checked,
                    activate: Box::new(activate),
                    ..Default::default()
                }
                .into(),
                None => StandardItem {
                    label: label(&item.text),
                    enabled: item.enabled,
                    activate: Box::new(activate),
                    ..Default::default()
                }
                .into(),
            }
        })
        .collect()
}

pub struct KapiTray {
    events: Sender<Event>,
    theme_path: String,
    tooltip: String,
    icon: String,
    menu: Vec<MenuItem>,
}

impl KapiTray {
    pub fn new(events: Sender<Event>, theme_path: &Path) -> Self {
        Self {
            events,
            theme_path: theme_path.to_string_lossy().into_owned(),
            tooltip: String::new(),
            icon: icon_name("grey"),
            menu: Vec::new(),
        }
    }

    fn set(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]) {
        self.tooltip = tooltip.to_owned();
        self.icon = icon_name(icon);
        self.menu = menu.to_vec();
    }
}

impl ksni::Tray for KapiTray {
    fn id(&self) -> String {
        "kapi".into()
    }

    fn title(&self) -> String {
        "kapi".into()
    }

    fn icon_name(&self) -> String {
        self.icon.clone()
    }

    fn icon_theme_path(&self) -> String {
        self.theme_path.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let (title, description) = self.tooltip.split_once('\n').unwrap_or((&self.tooltip, ""));
        ksni::ToolTip {
            icon_name: self.icon.clone(),
            icon_pixmap: Vec::new(),
            title: title.to_owned(),
            description: description.to_owned(),
        }
    }

    /// Primary click (the reference: `Trigger`; the host maps double click to the same call).
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.events.send(Event::Activated);
    }

    fn menu(&self) -> Vec<SniItem> {
        convert(&self.menu)
    }
}

/// Hands a (loopback) panel URL to something that shows it.
pub type Opener = Box<dyn FnMut(&str) + Send>;

/// The [`Ui`] over a running ksni service.
pub struct SniUi {
    handle: Handle<KapiTray>,
    opener: Opener,
    vds_opener: Option<Opener>,
}

impl Ui for SniUi {
    fn render(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]) {
        let _ = self.handle.update(|tray| tray.set(tooltip, icon, menu));
    }

    fn open_url(&mut self, url: &str) {
        (self.opener)(url);
    }

    fn supports_vds(&self) -> bool {
        self.vds_opener.is_some()
    }

    fn open_vds(&mut self, origin: &str) {
        if let Some(open) = &mut self.vds_opener {
            open(origin);
        }
    }
}

/// The reference `QDesktopServices.openUrl`: hand the (loopback) URL to the desktop opener.
pub fn xdg_open(url: &str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reap in the background so the opener never becomes a zombie.
            std::thread::spawn(move || child.wait())
        });
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.write_all(content.as_bytes())
}

/// Writes the embedded SVGs under `<runtime>/kapi/tray-icons` (flat and in a `hicolor` tree,
/// because hosts differ in how they resolve `IconThemePath`) and returns that directory.
pub fn install_icons(runtime_dir: Option<&Path>) -> io::Result<PathBuf> {
    // Validates `<runtime>` and `<runtime>/kapi` (owner, 0700, no symlinks) and creates the latter.
    drop(open_kapi_dir(runtime_dir, true)?);
    let base = runtime_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
        .ok_or_else(|| io::Error::other("Çalışma zamanı dizini yok"))?;
    let root = base.join("kapi/tray-icons");
    let apps = root.join("hicolor/scalable/apps");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&apps)?;
    for name in icons::NAMES {
        let svg = icons::svg(name).ok_or_else(|| io::Error::other("simge yok"))?;
        let file = format!("{}.svg", icon_name(name));
        write_if_changed(&root.join(&file), svg)?;
        write_if_changed(&apps.join(&file), svg)?;
    }
    Ok(root)
}

/// Runs the tray until the user quits or the parent exits.
///
/// Without a StatusNotifierWatcher the service is still started (`assume_sni_available`):
/// like Qt's `QSystemTrayIcon`, it then shows nothing until a tray host appears, instead of
/// failing. Only a missing D-Bus session is an error.
pub fn run(
    base_url: &str,
    port: u16,
    parent_pid: Option<u32>,
    data_dir: Option<PathBuf>,
    runtime_dir: Option<&Path>,
    config_home_override: Option<&Path>,
) -> Result<(), &'static str> {
    let (events, inbox) = channel();
    run_with(
        base_url,
        port,
        parent_pid,
        data_dir,
        runtime_dir,
        config_home_override,
        Wiring {
            events,
            inbox,
            opener: Box::new(xdg_open),
            vds_opener: None,
            started: Box::new(|| {}),
        },
    )
}

/// What an embedding program supplies to [`run_with`]: the event channel (so it can inject
/// events such as a quit from outside), what "open the panel" means, and a callback fired once
/// the tray icon service is up.
pub struct Wiring {
    pub events: Sender<Event>,
    pub inbox: Receiver<Event>,
    pub opener: Opener,
    /// 7.6: shows the VDS panel window for a validated origin (`https://host[:port]`). `None`
    /// (the old standalone tray): the "VDS paneli" entry is never shown.
    pub vds_opener: Option<Opener>,
    pub started: Box<dyn FnOnce() + Send>,
}

/// [`run`] with a custom opener and event channel. Blocks until the controller quits.
pub fn run_with(
    base_url: &str,
    port: u16,
    parent_pid: Option<u32>,
    data_dir: Option<PathBuf>,
    runtime_dir: Option<&Path>,
    config_home_override: Option<&Path>,
    wiring: Wiring,
) -> Result<(), &'static str> {
    const FAILED: &str = "Tepsi simgesi başlatılamadı (D-Bus oturumu bulunamadı olabilir). Çalışma zamanı dizinini kontrol et.";
    let client = TcpTransport::new(base_url)
        .and_then(|t| TrayClient::new(base_url, t, runtime_dir.map(Path::to_path_buf)))
        .map_err(|_| FAILED)?;
    let config = match config_home_override {
        Some(path) => path.to_path_buf(),
        None => config_home().map_err(|_| FAILED)?,
    };
    let service = if config_home_override.is_some() {
        Autostart::new(&config, Box::new(crate::autostart::run_systemctl))
    } else {
        Autostart::for_session(&config, Box::new(crate::autostart::run_systemctl))
    };
    let startup = LoginStartup::new(service, data_dir, port, kapi_executable());
    let theme = install_icons(runtime_dir).map_err(|_| FAILED)?;
    let handle = KapiTray::new(wiring.events, &theme)
        .assume_sni_available(true)
        .spawn()
        .map_err(|_| FAILED)?;
    (wiring.started)();
    let mut controller = Controller::new(
        client,
        startup,
        SniUi {
            handle: handle.clone(),
            opener: wiring.opener,
            vds_opener: wiring.vds_opener,
        },
        parent_pid,
    );
    controller.run(&wiring.inbox);
    drop(controller);
    handle.shutdown().wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{menu_model, Kind, TrayState};
    use crate::startup::LoginStartupState;
    use ksni::Tray as _;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc::{channel, Receiver};

    fn tray() -> (KapiTray, Receiver<Event>) {
        let (tx, rx) = channel();
        (KapiTray::new(tx, Path::new("/icons")), rx)
    }

    fn startup() -> LoginStartupState {
        LoginStartupState {
            enabled: Some(false),
            can_enable: true,
            reason: "",
            action_failed: false,
        }
    }

    fn activate(item: &SniItem, tray: &mut KapiTray) {
        match item {
            ksni::MenuItem::Standard(i) => (i.activate)(tray),
            ksni::MenuItem::Checkmark(i) => (i.activate)(tray),
            _ => panic!("not clickable: {item:?}"),
        }
    }

    #[test]
    fn menu_maps_to_ksni_items_in_order() {
        let (mut tray, rx) = tray();
        let model = menu_model(&TrayState::new(Kind::Active), &startup());
        tray.set("t", "normal", &model);
        let items = tray.menu();
        assert_eq!(items.len(), model.len());
        // Status labels are disabled standard items.
        let ksni::MenuItem::Standard(status) = &items[0] else {
            panic!()
        };
        assert_eq!(
            (status.label.as_str(), status.enabled),
            ("kapi etkin", false)
        );
        // "Duraklat" is a submenu with three timed children.
        let ksni::MenuItem::SubMenu(pause) = &items[3] else {
            panic!()
        };
        assert!(pause.enabled);
        let labels: Vec<_> = pause
            .submenu
            .iter()
            .map(|i| match i {
                ksni::MenuItem::Standard(s) => s.label.clone(),
                _ => panic!(),
            })
            .collect();
        assert_eq!(labels, ["15 dk", "1 saat", "Ben açana kadar"]);
        // The autostart entry is a checkmark mirroring the model.
        let ksni::MenuItem::Checkmark(auto) = &items[6] else {
            panic!()
        };
        assert_eq!((auto.checked, auto.enabled), (false, true));
        assert!(matches!(items[7], ksni::MenuItem::Separator));
        // Nothing was sent just by building the menu.
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn clicks_become_controller_events() {
        let (mut tray, rx) = tray();
        let model = menu_model(&TrayState::new(Kind::Active), &startup());
        tray.set("t", "normal", &model);
        let items = tray.menu();
        let ksni::MenuItem::SubMenu(pause) = &items[3] else {
            panic!()
        };
        activate(&pause.submenu[0], &mut tray);
        activate(&pause.submenu[2], &mut tray);
        activate(&items[2], &mut tray); // Paneli aç
        activate(&items[5], &mut tray); // Kilitle
        activate(&items[6], &mut tray); // autostart toggle
        activate(&items[8], &mut tray); // quit
        activate(&items[0], &mut tray); // status label: no event
        let menu = |action: &str, minutes| Event::Menu {
            action: action.into(),
            minutes,
        };
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            got,
            [
                menu("pause", Some(15)),
                menu("pause", None),
                menu("panel", None),
                menu("lock", None),
                menu("autostart", None),
                menu("quit", None),
            ]
        );
        ksni::Tray::activate(&mut tray, 1, 2);
        assert_eq!(rx.try_recv().unwrap(), Event::Activated);
    }

    #[test]
    fn disabled_states_carry_over() {
        let (mut tray, _rx) = tray();
        tray.set(
            "t",
            "grey",
            &menu_model(&TrayState::new(Kind::Locked), &startup()),
        );
        let items = tray.menu();
        let ksni::MenuItem::SubMenu(pause) = &items[3] else {
            panic!()
        };
        assert!(!pause.enabled);
        let ksni::MenuItem::Standard(lock) = &items[5] else {
            panic!()
        };
        assert_eq!(
            (lock.label.as_str(), lock.enabled),
            ("Kilidi aç (parolayla)", true)
        );
    }

    #[test]
    fn underscores_are_escaped_in_labels() {
        assert_eq!(label("a_b"), "a__b");
        let item = MenuItem {
            text: "x_y".into(),
            action: "lock",
            enabled: true,
            ..MenuItem::default()
        };
        let ksni::MenuItem::Standard(s) = &convert(&[item])[0] else {
            panic!()
        };
        assert_eq!(s.label, "x__y");
    }

    #[test]
    fn icon_selection_and_tooltip() {
        let (mut tray, _rx) = tray();
        for (state, name) in [
            (TrayState::new(Kind::Active), "kapi-tray-normal"),
            (TrayState::new(Kind::Paused), "kapi-tray-paused"),
            (TrayState::new(Kind::Locked), "kapi-tray-grey"),
            (TrayState::failed(Kind::Active), "kapi-tray-error"),
        ] {
            tray.set(&state.tooltip(), state.icon(), &[]);
            assert_eq!(ksni::Tray::icon_name(&tray), name);
            assert!(tray.icon_pixmap_is_empty());
        }
        tray.set("kapi etkin\nActivityWatch: Çalışıyor", "normal", &[]);
        let tip = ksni::Tray::tool_tip(&tray);
        assert_eq!(
            (tip.title.as_str(), tip.description.as_str()),
            ("kapi etkin", "ActivityWatch: Çalışıyor")
        );
        assert_eq!(ksni::Tray::icon_theme_path(&tray), "/icons");
        assert_eq!(ksni::Tray::id(&tray), "kapi");
    }

    impl KapiTray {
        fn icon_pixmap_is_empty(&self) -> bool {
            ksni::Tray::icon_pixmap(self).is_empty()
        }
    }

    #[test]
    fn icons_are_installed_privately_and_idempotently() {
        let runtime = tempfile::tempdir().unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = install_icons(Some(runtime.path())).unwrap();
        assert_eq!(root, runtime.path().join("kapi/tray-icons"));
        for name in icons::NAMES {
            let file = format!("kapi-tray-{name}.svg");
            for path in [
                root.join(&file),
                root.join("hicolor/scalable/apps").join(&file),
            ] {
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    icons::svg(name).unwrap()
                );
                assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            }
        }
        assert_eq!(root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        // A tampered icon is repaired; a second run keeps everything.
        std::fs::write(root.join("kapi-tray-grey.svg"), "x").unwrap();
        assert_eq!(install_icons(Some(runtime.path())).unwrap(), root);
        assert_eq!(
            std::fs::read_to_string(root.join("kapi-tray-grey.svg")).unwrap(),
            icons::svg("grey").unwrap()
        );
    }

    #[test]
    fn unsafe_runtime_directory_is_refused() {
        let runtime = tempfile::tempdir().unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(install_icons(Some(runtime.path())).is_err());
        assert!(install_icons(Some(Path::new("relative"))).is_err());
    }
}
