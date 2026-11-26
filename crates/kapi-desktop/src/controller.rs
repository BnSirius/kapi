//! The tray state machine (Python `tray/qt.py` `TrayController`, minus Qt).
//!
//! A [`Controller`] owns the client, the login-startup service and a [`Ui`]; it is driven by
//! [`Event`]s on one thread, so operations are serial exactly like the Python worker. A
//! StatusNotifierItem backend implements [`Ui`] and feeds events from a channel into
//! [`Controller::run`]; the controller itself knows no D-Bus.
use crate::autostart::LoginService;
use crate::client::Control;
use crate::lifecycle::parent_alive;
use crate::model::{menu_model, Kind, MenuItem, TrayState, POLL_SECONDS};
use crate::startup::{LoginStartup, LoginStartupState};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// A second identical menu action arriving within this window of the first one finishing is a
/// double click (it was queued while the first command was in flight) and is ignored.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

pub trait Ui {
    fn render(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]);
    fn open_url(&mut self, url: &str);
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
        let menu = menu_model(&self.state, &self.startup_state);
        self.ui
            .render(&self.state.tooltip(), self.state.icon(), &menu);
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
            }
        }
        Flow::Continue
    }

    pub fn handle(&mut self, event: Event) -> Flow {
        match event {
            Event::Tick => self.request(None, None),
            Event::Activated => {
                let url = self.client.panel_url();
                self.ui.open_url(&url);
                Flow::Continue
            }
            Event::Menu { action, minutes } => match action.as_str() {
                "panel" => self.handle(Event::Activated),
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
    }

    #[derive(Default)]
    struct FakeUi {
        renders: Vec<(String, String, Vec<MenuItem>)>,
        opened: Vec<String>,
    }

    impl Ui for FakeUi {
        fn render(&mut self, tooltip: &str, icon: &str, menu: &[MenuItem]) {
            self.renders
                .push((tooltip.to_owned(), icon.to_owned(), menu.to_vec()));
        }
        fn open_url(&mut self, url: &str) {
            self.opened.push(url.to_owned());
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
        assert!(c
            .ui
            .renders
            .last()
            .unwrap()
            .0
            .contains("İşlem tamamlanamadı"));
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
