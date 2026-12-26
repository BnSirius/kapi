//! Getting a window ready: ask the core for a one-time login code, start the core service when
//! nothing answers. The code is a secret and never printed or logged.

use crate::setup_core::Host;
use crate::url_policy::{login_url, setup_login_url};
use kapi_desktop::autostart::Autostart;
use kapi_desktop::client::{LoginError, TcpTransport, TrayClient};
use std::sync::Arc;
use std::time::Duration;
use tauri::Url;

/// Where the window goes for an [`Outcome`].
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A page of the core (the login URL carries the one-time code: never log it).
    Remote(Url),
    /// A page embedded in the program (`dist/<name>`).
    Local(&'static str),
}

pub fn target_for(outcome: Outcome, base: &Url) -> Target {
    match outcome {
        Outcome::Ready(code) => Target::Remote(login_url(base, &code)),
        Outcome::Setup(code) => Target::Remote(setup_login_url(base, &code)),
        Outcome::SetupFailed => Target::Local("kurulum-hata.html"),
        Outcome::Locked => Target::Local("kilitli.html"),
        Outcome::CoreDown => Target::Local("cekirdek.html"),
        Outcome::Failed => Target::Local("hata.html"),
    }
}

/// What the window should show.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    /// The core issued a code: open the read-only app with it.
    Ready(String),
    /// 7.4c: the first-run wizard runs; open it with this single-use setup code.
    Setup(String),
    /// 7.4c: the setup core could not be started or did not answer (fixed local page).
    SetupFailed,
    /// Local page "kasa kilitli".
    Locked,
    /// Local page "çekirdek çalışmıyor".
    CoreDown,
    /// Local page for everything else (unverified server, refused credential, odd answer).
    Failed,
}

// A code must never reach a log through `{:?}`.
impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Outcome::Ready(_) => "Ready(..)",
            Outcome::Setup(_) => "Setup(..)",
            Outcome::SetupFailed => "SetupFailed",
            Outcome::Locked => "Locked",
            Outcome::CoreDown => "CoreDown",
            Outcome::Failed => "Failed",
        })
    }
}

/// The two things the open flow needs from the outside world (faked in tests).
pub trait Core {
    fn login_code(&self) -> Result<String, LoginError>;
    /// Starts the `kapi.service` user unit; `false` when that is not possible.
    fn start(&self) -> bool;
    fn pause(&self, duration: Duration);
}

pub const START_POLLS: u32 = 16;
pub const START_POLL_INTERVAL: Duration = Duration::from_millis(500);

fn map(error: LoginError) -> Outcome {
    match error {
        LoginError::Locked => Outcome::Locked,
        LoginError::Unreachable => Outcome::CoreDown,
        LoginError::Unverified | LoginError::Rejected | LoginError::Invalid => Outcome::Failed,
    }
}

pub fn obtain(core: &impl Core) -> Outcome {
    match core.login_code() {
        Ok(code) => return Outcome::Ready(code),
        Err(LoginError::Unreachable) => {}
        Err(other) => return map(other),
    }
    if !core.start() {
        return Outcome::CoreDown;
    }
    // The unit was started: give the core time to open its port and write its identity key.
    for _ in 0..START_POLLS {
        core.pause(START_POLL_INTERVAL);
        match core.login_code() {
            Ok(code) => return Outcome::Ready(code),
            Err(LoginError::Unreachable | LoginError::Unverified) => {}
            Err(other) => return map(other),
        }
    }
    Outcome::CoreDown
}

/// The real core: loopback client plus the systemd user unit.
pub struct RealCore {
    client: TrayClient<TcpTransport>,
    unit: Option<Autostart>,
    /// 7.4c, custom layout (no user unit): the shell hosts the normal core itself.
    hosted: Option<Arc<Host>>,
}

impl RealCore {
    pub fn new(
        base_url: &str,
        unit: Option<Autostart>,
        hosted: Option<Arc<Host>>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            client: TrayClient::connect(base_url)?,
            unit,
            hosted,
        })
    }
}

impl Core for RealCore {
    fn login_code(&self) -> Result<String, LoginError> {
        self.client.local_login_code()
    }

    fn start(&self) -> bool {
        match &self.hosted {
            Some(host) => host.host_normal(),
            None => self.unit.as_ref().is_some_and(|unit| unit.start().is_ok()),
        }
    }

    fn pause(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    struct Fake {
        answers: RefCell<VecDeque<Result<String, LoginError>>>,
        can_start: bool,
        started: Cell<u32>,
        pauses: Cell<u32>,
    }

    impl Fake {
        fn new(answers: Vec<Result<String, LoginError>>, can_start: bool) -> Self {
            Self {
                answers: RefCell::new(answers.into()),
                can_start,
                started: Cell::new(0),
                pauses: Cell::new(0),
            }
        }
    }

    impl Core for Fake {
        fn login_code(&self) -> Result<String, LoginError> {
            self.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(LoginError::Unreachable))
        }
        fn start(&self) -> bool {
            self.started.set(self.started.get() + 1);
            self.can_start
        }
        fn pause(&self, _: Duration) {
            self.pauses.set(self.pauses.get() + 1);
        }
    }

    #[test]
    fn running_core_gives_a_code_without_starting_anything() {
        let core = Fake::new(vec![Ok("code".into())], true);
        assert_eq!(obtain(&core), Outcome::Ready("code".into()));
        assert_eq!(core.started.get(), 0);
    }

    #[test]
    fn locked_and_other_errors_never_start_the_core() {
        for (error, outcome) in [
            (LoginError::Locked, Outcome::Locked),
            (LoginError::Unverified, Outcome::Failed),
            (LoginError::Rejected, Outcome::Failed),
            (LoginError::Invalid, Outcome::Failed),
        ] {
            let core = Fake::new(vec![Err(error)], true);
            assert_eq!(obtain(&core), outcome);
            assert_eq!(core.started.get(), 0);
        }
    }

    #[test]
    fn unreachable_core_is_started_and_awaited() {
        let core = Fake::new(
            vec![
                Err(LoginError::Unreachable),
                Err(LoginError::Unreachable),
                Err(LoginError::Unverified),
                Ok("code".into()),
            ],
            true,
        );
        assert_eq!(obtain(&core), Outcome::Ready("code".into()));
        assert_eq!(core.started.get(), 1);
        assert_eq!(core.pauses.get(), 3);
    }

    #[test]
    fn a_core_that_starts_locked_shows_the_locked_page() {
        let core = Fake::new(
            vec![Err(LoginError::Unreachable), Err(LoginError::Locked)],
            true,
        );
        assert_eq!(obtain(&core), Outcome::Locked);
    }

    #[test]
    fn no_unit_or_a_core_that_never_answers_is_core_down() {
        let core = Fake::new(vec![], false);
        assert_eq!(obtain(&core), Outcome::CoreDown);
        assert_eq!(core.pauses.get(), 0);
        let core = Fake::new(vec![], true);
        assert_eq!(obtain(&core), Outcome::CoreDown);
        assert_eq!(core.pauses.get(), START_POLLS);
    }

    #[test]
    fn outcomes_pick_their_page() {
        let base = Url::parse("http://127.0.0.1:8765").unwrap();
        assert_eq!(
            target_for(Outcome::Ready("c0de".into()), &base),
            Target::Remote(Url::parse("http://127.0.0.1:8765/app/local-login?code=c0de").unwrap())
        );
        assert_eq!(
            target_for(Outcome::Locked, &base),
            Target::Local("kilitli.html")
        );
        assert_eq!(
            target_for(Outcome::CoreDown, &base),
            Target::Local("cekirdek.html")
        );
        assert_eq!(
            target_for(Outcome::Failed, &base),
            Target::Local("hata.html")
        );
    }

    #[test]
    fn the_wizard_opens_with_its_one_step_setup_login() {
        let base = Url::parse("http://127.0.0.1:8799").unwrap();
        assert_eq!(
            target_for(Outcome::Setup("c0de".into()), &base),
            Target::Remote(
                Url::parse("http://127.0.0.1:8799/app/local-login?code=c0de&step=2").unwrap()
            )
        );
        assert_eq!(
            target_for(Outcome::SetupFailed, &base),
            Target::Local("kurulum-hata.html")
        );
    }

    #[test]
    fn pages_for_unverified_or_down_servers_offer_no_panel_link() {
        for page in [
            include_str!("../dist/hata.html"),
            include_str!("../dist/cekirdek.html"),
            include_str!("../dist/kurulum-hata.html"),
        ] {
            assert!(!page.contains("kapi-action:panel"));
        }
        assert!(include_str!("../dist/hata.html").contains("kapi-action:retry"));
    }

    #[test]
    fn all_local_state_pages_are_present_and_non_empty() {
        for page in [
            include_str!("../dist/kilitli.html"),
            include_str!("../dist/cekirdek.html"),
            include_str!("../dist/hata.html"),
            include_str!("../dist/kurulum-hata.html"),
        ] {
            assert!(!page.trim().is_empty());
        }
    }

    #[test]
    fn the_panel_opens_only_for_a_verified_core() {
        use kapi_desktop::model::Kind;
        assert!(!Kind::Unreachable.panel_openable());
        assert!(!Kind::Unverified.panel_openable());
        for kind in [
            Kind::Locked,
            Kind::Paused,
            Kind::Active,
            Kind::Degraded,
            Kind::AuthError,
        ] {
            assert!(kind.panel_openable());
        }
    }

    #[test]
    fn outcome_debug_hides_the_code() {
        assert_eq!(
            format!("{:?}", Outcome::Ready("secret".into())),
            "Ready(..)"
        );
        assert_eq!(
            format!("{:?}", Outcome::Setup("secret".into())),
            "Setup(..)"
        );
    }
}
