//! The tray state machine.
//!
//! A [`Controller`] owns the client, the login-startup service and a [`Ui`]; it is driven by
//! [`Event`]s on one thread, so operations are serial exactly like the reference worker. A
//! StatusNotifierItem backend implements [`Ui`] and feeds events from a channel into
//! [`Controller::run`]; the controller itself knows no D-Bus.
use crate::autostart::LoginService;
use crate::client::Control;
use crate::lifecycle::parent_alive;
use crate::model::{
    menu_model, update_menu_item, vds_menu_item, Kind, MenuItem, TrayState, UpdateNotice,
    POLL_SECONDS, UPDATE_POLL_SECONDS, VDS_POLL_SECONDS,
};
use crate::startup::{LoginStartup, LoginStartupState};
use crate::vds::VdsOrigin;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// A second identical menu action arriving within this window of the first one finishing is a
/// double click (it was queued while the first command was in flight) and is ignored.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

pub trait Ui {
    fn render(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]);
    fn open_url(&mut self, url: &str);
    /// 7.6: `true` when this program can show the VDS panel window (the shell can; the old
    /// standalone tray cannot, so it never shows the entry).
    fn supports_vds(&self) -> bool {
        false
    }
    /// 7.6: open the VDS panel window for this validated origin (`https://host[:port]`), or (K36)
    /// for the one-click login URL of exactly that origin (`crate::vds::grant_login_url`).
    fn open_vds(&mut self, _origin: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Periodic poll (also sent once at start).
    Tick,
    /// A menu entry; `action` is a [`MenuItem::action`] (`pause`, `resume`, `lock`, `autostart`, `panel`, `quit`).
    Menu {
        action: String,
        minutes: Option<u32>,
    },
    /// Primary click or double click on the icon.
    Activated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

pub struct Controller<C: Control, S: LoginService, U: Ui> {
    client: C,
    startup: LoginStartup<S>,
    pub ui: U,
    parent_pid: Option<u32>,
    state: TrayState,
    startup_state: LoginStartupState,
    clock: Box<dyn Fn() -> Duration>,
    last_action: Option<(String, Option<u32>, Duration)>,
    update: Option<UpdateNotice>,
    update_due: Option<Duration>,
    vds: Option<VdsOrigin>,
    vds_due: Option<Duration>,
}

impl<C: Control, S: LoginService, U: Ui> Controller<C, S, U> {
    pub fn new(client: C, startup: LoginStartup<S>, ui: U, parent_pid: Option<u32>) -> Self {
        let mut controller = Self {
            client,
            startup,
            ui,
            parent_pid,
            state: TrayState::new(Kind::Unreachable),
            startup_state: LoginStartupState::default(),
            clock: {
                let start = Instant::now();
                Box::new(move || start.elapsed())
            },
            last_action: None,
            update: None,
            update_due: None,
            vds: None,
            vds_due: None,
        };
        controller.render();
        controller
    }

    /// Replaces the monotonic clock (time since an arbitrary origin); for tests.
    pub fn with_clock(mut self, clock: impl Fn() -> Duration + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    pub fn state(&self) -> &TrayState {
        &self.state
    }

    fn render(&mut self) {
        let mut menu = menu_model(&self.state, &self.startup_state);
        let mut tooltip = self.state.tooltip();
        if let Some(notice) = &self.update {
            let item = update_menu_item(notice);
            tooltip.push('\n');
            tooltip.push_str(&item.text);
            // After the status lines (one or two), before "Paneli aç".
            let at = menu.iter().position(|i| i.action == "panel").unwrap_or(2);
            menu.insert(at, item);
        }
        if let (Some(origin), true) = (&self.vds, self.ui.supports_vds()) {
            // Right after "Paneli aç".
            let at = menu
                .iter()
                .position(|i| i.action == "panel")
                .map_or(2, |i| i + 1);
            menu.insert(at, vds_menu_item(origin));
        }
        self.ui.render(&tooltip, self.state.icon(), &menu);
    }

    /// Asks the local core which VDS is paired, every [`VDS_POLL_SECONDS`] and only while it is
    /// unlocked. Failures are silent and keep the last known answer.
    fn refresh_vds(&mut self) {
        if !self.ui.supports_vds()
            || !matches!(
                self.state.kind,
                Kind::Active | Kind::Paused | Kind::Degraded
            )
        {
            return;
        }
        let now = (self.clock)();
        if self.vds_due.is_some_and(|due| now < due) {
            return;
        }
        self.vds_due = Some(now + Duration::from_secs(VDS_POLL_SECONDS));
        if let Ok(origin) = self.client.vds_origin() {
            if origin != self.vds {
                self.vds = origin;
                self.render();
            }
        }
    }

    /// Asks the local core for the cached update status, at most every [`UPDATE_POLL_SECONDS`]
    /// and only while it is unlocked. Failures are silent and keep the last known answer.
    fn refresh_update(&mut self) {
        if !matches!(
            self.state.kind,
            Kind::Active | Kind::Paused | Kind::Degraded
        ) {
            return;
        }
        let now = (self.clock)();
        if self.update_due.is_some_and(|due| now < due) {
            return;
        }
        self.update_due = Some(now + Duration::from_secs(UPDATE_POLL_SECONDS));
        if let Ok(notice) = self.client.update_notice() {
            if notice != self.update {
                self.update = notice;
                self.render();
            }
        }
    }

    fn apply(&mut self, state: Option<TrayState>, startup: LoginStartupState) {
        let mut state = state.unwrap_or_else(|| self.state.clone());
        state.action_failed |= startup.action_failed;
        self.startup_state = startup;
        self.state = state;
        self.render();
    }

    fn request(&mut self, action: Option<&str>, minutes: Option<u32>) -> Flow {
        if !parent_alive(self.parent_pid) {
            return Flow::Quit;
        }
        match action {
            Some("autostart") => {
                let startup = self.startup.toggle();
                self.apply(None, startup);
            }
            Some(action) => {
                // Unknown actions or invalid minutes never leave the tray as a command.
                let state = self
                    .client
                    .command(action, minutes)
                    .unwrap_or_else(|_| TrayState::failed(Kind::Degraded));
                let startup = self.startup.refresh(false, false);
                self.apply(Some(state), startup);
            }
            None => {
                let state = self.client.poll();
                let startup = self.startup.refresh(false, false);
                self.apply(Some(state), startup);
                self.refresh_update();
                self.refresh_vds();
            }
        }
        Flow::Continue
    }

    /// Fresh identity check right before the browser is pointed at the loopback panel. When the
    /// core is down or cannot prove who it is, nothing is opened and the tray shows why.
    fn verified_for_panel(&mut self) -> bool {
        let state = self.client.poll();
        let ok = state.kind.panel_openable();
        let startup = self.startup.refresh(false, false);
        self.apply(Some(state), startup);
        ok
    }

    pub fn handle(&mut self, event: Event) -> Flow {
        match event {
            Event::Tick => self.request(None, None),
            Event::Activated => {
                if self.verified_for_panel() {
                    let url = self.client.panel_url();
                    self.ui.open_url(&url);
                }
                Flow::Continue
            }
            Event::Menu { action, minutes } => match action.as_str() {
                "panel" => self.handle(Event::Activated),
                "update" => {
                    if self.verified_for_panel() {
                        let url = format!("{}#/guncelleme", self.client.panel_url());
                        self.ui.open_url(&url);
                    }
                    Flow::Continue
                }
                "vds" => {
                    if let Some(origin) = &self.vds {
                        // K36: one click when the core can mint a login URL of exactly this
                        // origin; anything else (no grant, expired, no keyring, VDS down, a URL
                        // of another origin) opens the plain panel as before
                        let target = self
                            .client
                            .vds_panel_login()
                            .ok()
                            .and_then(|url| crate::vds::grant_login_url(origin, &url))
                            .unwrap_or_else(|| origin.as_origin());
                        self.ui.open_vds(&target);
                    }
                    Flow::Continue
                }
                "quit" => Flow::Quit,
                "pause" | "resume" | "lock" | "autostart" => {
                    let now = (self.clock)();
                    if self.last_action.as_ref().is_some_and(|(a, m, at)| {
                        *a == action && *m == minutes && now.saturating_sub(*at) < DEBOUNCE
                    }) {
                        return Flow::Continue;
                    }
                    let flow = self.request(Some(&action), minutes);
                    self.last_action = Some((action, minutes, (self.clock)()));
                    flow
                }
                _ => Flow::Continue,
            },
        }
    }

    /// Polls on start and every [`POLL_SECONDS`] seconds, handles menu events in between and
    /// returns when the user quits, the parent exits or the event source is gone.
    pub fn run(&mut self, events: &Receiver<Event>) {
        if self.handle(Event::Tick) == Flow::Quit {
            return;
        }
        loop {
            let event = match events.recv_timeout(Duration::from_secs(POLL_SECONDS)) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => Event::Tick,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if self.handle(event) == Flow::Quit {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DesktopError;
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct FakeClient {
        polls: Rc<RefCell<Vec<TrayState>>>,
        commands: Rc<RefCell<Vec<(String, Option<u32>)>>>,
        result: Rc<RefCell<Option<TrayState>>>,
        /// `None`: the update call fails; `Some(x)`: the core answered `x`.
        update: Rc<RefCell<Option<Option<UpdateNotice>>>>,
        update_calls: Rc<std::cell::Cell<u32>>,
        /// `None`: the VDS call fails; `Some(x)`: the core answered `x`.
        vds: Rc<RefCell<Option<Option<VdsOrigin>>>>,
        vds_calls: Rc<std::cell::Cell<u32>>,
        /// K36: `None`: no one-click URL (the core refused); `Some(url)`: it answered `url`.
        panel_login: Rc<RefCell<Option<String>>>,
        panel_login_calls: Rc<std::cell::Cell<u32>>,
    }

    impl Control for FakeClient {
        fn poll(&self) -> TrayState {
            self.polls
                .borrow_mut()
                .pop()
                .unwrap_or_else(|| TrayState::new(Kind::Active))
        }
        fn command(&self, action: &str, minutes: Option<u32>) -> Result<TrayState, &'static str> {
            self.commands
                .borrow_mut()
                .push((action.to_owned(), minutes));
            if action == "bad" {
                return Err("x");
            }
            Ok(self
                .result
                .borrow()
                .clone()
                .unwrap_or_else(|| TrayState::new(Kind::Paused)))
        }
        fn panel_url(&self) -> String {
            "http://127.0.0.1:8765/panel".to_owned()
        }
        fn update_notice(&self) -> Result<Option<UpdateNotice>, &'static str> {
            self.update_calls.set(self.update_calls.get() + 1);
            self.update.borrow().clone().ok_or("x")
        }
        fn vds_origin(&self) -> Result<Option<VdsOrigin>, &'static str> {
            self.vds_calls.set(self.vds_calls.get() + 1);
            self.vds.borrow().clone().ok_or("x")
        }
        fn vds_panel_login(&self) -> Result<String, &'static str> {
            self.panel_login_calls.set(self.panel_login_calls.get() + 1);
            self.panel_login.borrow().clone().ok_or("x")
        }
    }

    #[derive(Default)]
    struct FakeUi {
        renders: Vec<(String, String, Vec<MenuItem>)>,
        opened: Vec<String>,
        vds_capable: bool,
        opened_vds: Vec<String>,
    }

    impl Ui for FakeUi {
        fn render(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]) {
            self.renders
                .push((tooltip.to_owned(), icon.to_owned(), menu.to_vec()));
        }
        fn open_url(&mut self, url: &str) {
            self.opened.push(url.to_owned());
        }
        fn supports_vds(&self) -> bool {
            self.vds_capable
        }
        fn open_vds(&mut self, origin: &str) {
            self.opened_vds.push(origin.to_owned());
        }
    }

    #[derive(Clone)]
    struct FakeLogin(Rc<RefCell<Option<bool>>>);

    impl LoginService for FakeLogin {
        fn is_enabled(&self) -> Option<bool> {
            *self.0.borrow()
        }
        fn enable(&self, _: &Path, _: u16, _: &Path, _: bool) -> Result<(), DesktopError> {
            *self.0.borrow_mut() = Some(true);
            Ok(())
        }
        fn disable(&self, _: bool) -> Result<(), DesktopError> {
            *self.0.borrow_mut() = Some(false);
            Ok(())
        }
    }

    fn controller(
        parent: Option<u32>,
    ) -> (
        Controller<FakeClient, FakeLogin, FakeUi>,
        FakeClient,
        FakeLogin,
    ) {
        let client = FakeClient::default();
        let login = FakeLogin(Rc::new(RefCell::new(Some(false))));
        let startup = LoginStartup::new(
            login.clone(),
            Some("/kasa".into()),
            8765,
            Some("/bin/kapi".into()),
        );
        (
            Controller::new(client.clone(), startup, FakeUi::default(), parent),
            client,
            login,
        )
    }

    fn menu(c: &Controller<FakeClient, FakeLogin, FakeUi>) -> Vec<MenuItem> {
        c.ui.renders.last().unwrap().2.clone()
    }

    #[test]
    fn starts_grey_and_unreachable_then_polls() {
        let (mut c, _, _) = controller(None);
        assert_eq!(c.ui.renders[0].1, "grey");
        assert_eq!(c.handle(Event::Tick), Flow::Continue);
        assert_eq!(c.state().kind, Kind::Active);
        assert_eq!(c.ui.renders.last().unwrap().1, "normal");
        assert!(menu(&c)
            .iter()
            .any(|i| i.action == "autostart" && i.enabled && i.checked == Some(false)));
    }

    #[test]
    fn menu_commands_go_to_the_client_and_update_the_icon() {
        let (mut c, client, _) = controller(None);
        c.handle(Event::Tick);
        c.handle(Event::Menu {
            action: "pause".into(),
            minutes: Some(15),
        });
        assert_eq!(
            client.commands.borrow().as_slice(),
            [("pause".to_owned(), Some(15))]
        );
        assert_eq!(c.state().kind, Kind::Paused);
        assert_eq!(c.ui.renders.last().unwrap().1, "paused");
        *client.result.borrow_mut() = Some(TrayState::new(Kind::Active));
        c.handle(Event::Menu {
            action: "resume".into(),
            minutes: None,
        });
        assert_eq!(c.state().kind, Kind::Active);
    }

    #[test]
    fn a_double_click_sends_one_command_but_a_later_click_sends_another() {
        let now = Rc::new(std::cell::Cell::new(Duration::ZERO));
        let (c, client, _) = controller(None);
        let clock = Rc::clone(&now);
        let mut c = c.with_clock(move || clock.get());
        let click = |action: &str, minutes| Event::Menu {
            action: action.into(),
            minutes,
        };
        c.handle(click("pause", Some(15)));
        now.set(Duration::from_millis(100));
        c.handle(click("pause", Some(15)));
        assert_eq!(client.commands.borrow().len(), 1);
        // a different action or different minutes is not a duplicate
        c.handle(click("pause", Some(30)));
        c.handle(click("resume", None));
        assert_eq!(client.commands.borrow().len(), 3);
        now.set(Duration::from_millis(700));
        c.handle(click("resume", None));
        assert_eq!(client.commands.borrow().len(), 4);
    }

    #[test]
    fn invalid_commands_surface_as_a_failed_action_not_a_panic() {
        let (mut c, _, _) = controller(None);
        c.handle(Event::Menu {
            action: "lock".into(),
            minutes: None,
        });
        c.client.result.borrow_mut().take();
        let flow = c.request(Some("bad"), None);
        assert_eq!(flow, Flow::Continue);
        assert!(c.state().action_failed);
        assert_eq!(c.ui.renders.last().unwrap().1, "error");
        assert!(c.ui.renders.last().unwrap().0.contains("İşlem yapılamadı"));
    }

    #[test]
    fn autostart_toggle_keeps_the_server_state_and_reports_the_new_checkmark() {
        let (c, client, login) = controller(None);
        let now = Rc::new(std::cell::Cell::new(Duration::ZERO));
        let clock = Rc::clone(&now);
        let mut c = c.with_clock(move || clock.get());
        c.handle(Event::Tick);
        c.handle(Event::Menu {
            action: "autostart".into(),
            minutes: None,
        });
        assert_eq!(*login.0.borrow(), Some(true));
        assert!(client.commands.borrow().is_empty());
        assert_eq!(c.state().kind, Kind::Active);
        assert!(menu(&c)
            .iter()
            .any(|i| i.action == "autostart" && i.checked == Some(true)));
        now.set(DEBOUNCE);
        c.handle(Event::Menu {
            action: "autostart".into(),
            minutes: None,
        });
        assert_eq!(*login.0.borrow(), Some(false));
    }

    #[test]
    fn the_panel_is_never_opened_for_an_unreachable_or_unverified_core() {
        for kind in [Kind::Unreachable, Kind::Unverified] {
            for event in [
                Event::Activated,
                Event::Menu {
                    action: "panel".into(),
                    minutes: None,
                },
                Event::Menu {
                    action: "update".into(),
                    minutes: None,
                },
            ] {
                let (mut c, client, _) = controller(None);
                client.polls.borrow_mut().push(TrayState::new(kind));
                assert_eq!(c.handle(event), Flow::Continue);
                assert!(c.ui.opened.is_empty(), "{kind:?}");
                assert_eq!(c.state().kind, kind, "the tray shows the fresh state");
                assert_eq!(c.ui.renders.last().unwrap().1, "grey");
            }
        }
    }

    #[test]
    fn a_verified_core_opens_the_same_urls_even_when_locked() {
        for kind in [Kind::Active, Kind::Locked, Kind::Paused, Kind::Degraded] {
            let (mut c, client, _) = controller(None);
            client.polls.borrow_mut().push(TrayState::new(kind));
            c.handle(Event::Activated);
            client.polls.borrow_mut().push(TrayState::new(kind));
            c.handle(Event::Menu {
                action: "update".into(),
                minutes: None,
            });
            assert_eq!(
                c.ui.opened,
                [
                    "http://127.0.0.1:8765/panel",
                    "http://127.0.0.1:8765/panel#/guncelleme"
                ]
            );
        }
    }

    #[test]
    fn panel_quit_and_unknown_menu_actions() {
        let (mut c, _, _) = controller(None);
        c.handle(Event::Activated);
        c.handle(Event::Menu {
            action: "panel".into(),
            minutes: None,
        });
        assert_eq!(c.ui.opened, ["http://127.0.0.1:8765/panel"; 2]);
        assert_eq!(
            c.handle(Event::Menu {
                action: "separator".into(),
                minutes: None
            }),
            Flow::Continue
        );
        assert_eq!(
            c.handle(Event::Menu {
                action: "quit".into(),
                minutes: None
            }),
            Flow::Quit
        );
    }

    fn notice(security: bool) -> Option<UpdateNotice> {
        Some(UpdateNotice {
            version: "0.2.0".into(),
            security,
        })
    }

    #[test]
    fn an_available_update_gets_a_menu_entry_that_opens_the_update_section() {
        let (mut c, client, _) = controller(None);
        *client.update.borrow_mut() = Some(notice(false));
        c.handle(Event::Tick);
        let items = menu(&c);
        assert_eq!(items[2].text, "Güncelleme var: v0.2.0");
        assert_eq!(items[2].action, "update");
        assert_eq!(items[3].action, "panel");
        assert!(c.ui.renders.last().unwrap().0.contains("Güncelleme var"));
        c.handle(Event::Menu {
            action: "update".into(),
            minutes: None,
        });
        assert_eq!(c.ui.opened, ["http://127.0.0.1:8765/panel#/guncelleme"]);
    }

    #[test]
    fn the_update_status_is_polled_rarely_and_failures_keep_the_last_answer() {
        let now = Rc::new(std::cell::Cell::new(Duration::ZERO));
        let (c, client, _) = controller(None);
        let clock = Rc::clone(&now);
        let mut c = c.with_clock(move || clock.get());
        *client.update.borrow_mut() = Some(notice(true));
        c.handle(Event::Tick);
        c.handle(Event::Tick);
        assert_eq!(client.update_calls.get(), 1, "not on every status poll");
        assert!(menu(&c)[2].text.starts_with("Güvenlik güncellemesi"));
        // a failing call later keeps the entry; a clean "no update" removes it
        *client.update.borrow_mut() = None;
        now.set(Duration::from_secs(UPDATE_POLL_SECONDS));
        c.handle(Event::Tick);
        assert_eq!(client.update_calls.get(), 2);
        assert_eq!(menu(&c)[2].action, "update");
        *client.update.borrow_mut() = Some(None);
        now.set(Duration::from_secs(2 * UPDATE_POLL_SECONDS));
        c.handle(Event::Tick);
        assert!(menu(&c).iter().all(|i| i.action != "update"));
    }

    #[test]
    fn no_update_call_while_locked_or_unreachable() {
        let (mut c, client, _) = controller(None);
        client.polls.borrow_mut().push(TrayState::new(Kind::Locked));
        *client.update.borrow_mut() = Some(notice(false));
        c.handle(Event::Tick);
        assert_eq!(client.update_calls.get(), 0);
        assert!(menu(&c).iter().all(|i| i.action != "update"));
    }

    fn paired() -> Option<VdsOrigin> {
        Some(VdsOrigin::from_origin("https://vds.example.com").unwrap())
    }

    #[test]
    fn a_paired_vds_gets_an_entry_after_the_local_panel_that_opens_the_vds_window() {
        let (mut c, client, _) = controller(None);
        c.ui.vds_capable = true;
        *client.vds.borrow_mut() = Some(paired());
        c.handle(Event::Tick);
        let items = menu(&c);
        let panel = items.iter().position(|i| i.action == "panel").unwrap();
        assert_eq!(items[panel + 1].action, "vds");
        assert_eq!(items[panel + 1].text, "VDS paneli (vds.example.com)");
        c.handle(Event::Menu {
            action: "vds".into(),
            minutes: None,
        });
        assert_eq!(c.ui.opened_vds, ["https://vds.example.com"]);
        assert!(c.ui.opened.is_empty(), "never through the system browser");
    }

    #[test]
    fn a_one_click_url_of_the_paired_origin_opens_the_window_other_answers_open_the_plain_panel() {
        let code = "A".repeat(43);
        let good = format!("https://vds.example.com/panel/grant-login?code={code}");
        let open = |answer: Option<String>| {
            let (mut c, client, _) = controller(None);
            c.ui.vds_capable = true;
            *client.vds.borrow_mut() = Some(paired());
            *client.panel_login.borrow_mut() = answer;
            c.handle(Event::Tick);
            c.handle(Event::Menu {
                action: "vds".into(),
                minutes: None,
            });
            assert_eq!(client.panel_login_calls.get(), 1);
            assert!(c.ui.opened.is_empty(), "never through the system browser");
            c.ui.opened_vds.clone()
        };
        assert_eq!(open(Some(good.clone())), [good]);
        // refused by the core, or a URL that is not exactly the paired origin's login page
        for answer in [
            None,
            Some(format!(
                "https://evil.example.com/panel/grant-login?code={code}"
            )),
            Some(format!(
                "https://vds.example.com.evil.example/panel/grant-login?code={code}"
            )),
            Some(format!(
                "http://vds.example.com/panel/grant-login?code={code}"
            )),
            Some(format!(
                "https://vds.example.com/panel/grant-login?code={code}&next=//x"
            )),
            Some("https://vds.example.com/other".to_owned()),
            Some("javascript:alert(1)".to_owned()),
        ] {
            assert_eq!(
                open(answer.clone()),
                ["https://vds.example.com"],
                "{answer:?}"
            );
        }
    }

    #[test]
    fn no_vds_entry_without_pairing_support_or_while_locked() {
        // not paired
        let (mut c, client, _) = controller(None);
        c.ui.vds_capable = true;
        *client.vds.borrow_mut() = Some(None);
        c.handle(Event::Tick);
        assert!(menu(&c).iter().all(|i| i.action != "vds"));
        // paired but this program cannot show the window (old kapi-tray): not even asked
        let (mut c, client, _) = controller(None);
        *client.vds.borrow_mut() = Some(paired());
        c.handle(Event::Tick);
        assert!(menu(&c).iter().all(|i| i.action != "vds"));
        assert_eq!(client.vds_calls.get(), 0);
        // locked
        let (mut c, client, _) = controller(None);
        c.ui.vds_capable = true;
        client.polls.borrow_mut().push(TrayState::new(Kind::Locked));
        *client.vds.borrow_mut() = Some(paired());
        c.handle(Event::Tick);
        assert_eq!(client.vds_calls.get(), 0);
        assert!(menu(&c).iter().all(|i| i.action != "vds"));
        // a stray "vds" event with no known VDS opens nothing
        c.handle(Event::Menu {
            action: "vds".into(),
            minutes: None,
        });
        assert!(c.ui.opened_vds.is_empty());
    }

    #[test]
    fn the_vds_is_polled_rarely_and_failures_keep_the_last_answer() {
        let now = Rc::new(std::cell::Cell::new(Duration::ZERO));
        let (c, client, _) = controller(None);
        let clock = Rc::clone(&now);
        let mut c = c.with_clock(move || clock.get());
        c.ui.vds_capable = true;
        *client.vds.borrow_mut() = Some(paired());
        c.handle(Event::Tick);
        c.handle(Event::Tick);
        assert_eq!(client.vds_calls.get(), 1);
        *client.vds.borrow_mut() = None;
        now.set(Duration::from_secs(VDS_POLL_SECONDS));
        c.handle(Event::Tick);
        assert_eq!(client.vds_calls.get(), 2);
        assert!(menu(&c).iter().any(|i| i.action == "vds"));
        *client.vds.borrow_mut() = Some(None);
        now.set(Duration::from_secs(2 * VDS_POLL_SECONDS));
        c.handle(Event::Tick);
        assert!(menu(&c).iter().all(|i| i.action != "vds"));
    }

    #[test]
    fn the_tray_quits_when_its_parent_is_gone() {
        let (mut c, client, _) = controller(Some(1));
        // SAFETY: getppid cannot fail; pid 1 is never our parent inside the test sandbox.
        assert_ne!(unsafe { libc::getppid() }, 1);
        assert_eq!(c.handle(Event::Tick), Flow::Quit);
        assert_eq!(
            c.handle(Event::Menu {
                action: "pause".into(),
                minutes: None
            }),
            Flow::Quit
        );
        assert!(client.commands.borrow().is_empty());
    }

    #[test]
    fn run_polls_first_then_quits_on_the_menu_event_or_a_closed_channel() {
        let (mut c, client, _) = controller(None);
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Event::Menu {
            action: "pause".into(),
            minutes: None,
        })
        .unwrap();
        tx.send(Event::Menu {
            action: "quit".into(),
            minutes: None,
        })
        .unwrap();
        c.run(&rx);
        assert_eq!(client.commands.borrow().len(), 1);
        let (mut c, _, _) = controller(None);
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        drop(tx);
        c.run(&rx);
        assert_eq!(c.state().kind, Kind::Active);
    }
}
