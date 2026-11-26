//! Login startup operations used by the tray worker (Python `tray/startup.py`).
use crate::autostart::LoginService;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginStartupState {
    pub enabled: Option<bool>,
    pub can_enable: bool,
    pub reason: &'static str,
    pub action_failed: bool,
}

impl Default for LoginStartupState {
    fn default() -> Self {
        Self {
            enabled: None,
            can_enable: false,
            reason: "kapi serve ile açılan tray'de",
            action_failed: false,
        }
    }
}

/// The `kapi` executable next to the running one, else the first `kapi` on `PATH`.
pub fn kapi_executable() -> Option<PathBuf> {
    let sibling = std::env::current_exe().ok()?.with_file_name("kapi");
    if is_executable(&sibling) {
        return sibling.canonicalize().ok();
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join("kapi"))
        .find(|path| path.is_absolute() && is_executable(path))
        .and_then(|path| path.canonicalize().ok())
}

pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub struct LoginStartup<S: LoginService> {
    service: S,
    data_dir: Option<PathBuf>,
    port: u16,
    executable: Option<PathBuf>,
    cached: Option<LoginStartupState>,
}

impl<S: LoginService> LoginStartup<S> {
    pub fn new(
        service: S,
        data_dir: Option<PathBuf>,
        port: u16,
        executable: Option<PathBuf>,
    ) -> Self {
        Self {
            service,
            data_dir,
            port,
            executable,
            cached: None,
        }
    }

    /// Polls reuse the last known systemd state; only toggles query again.
    pub fn refresh(&mut self, action_failed: bool, force: bool) -> LoginStartupState {
        if let (Some(cached), false, false) = (&self.cached, force, action_failed) {
            return cached.clone();
        }
        let state = LoginStartupState {
            enabled: self.service.is_enabled(),
            can_enable: self.data_dir.is_some() && self.executable.is_some(),
            reason: if self.data_dir.is_none() {
                "kapi serve ile açılan tray'de"
            } else {
                "kapi komutu bulunamadı"
            },
            action_failed,
        };
        self.cached = state.enabled.map(|_| LoginStartupState {
            action_failed: false,
            ..state.clone()
        });
        state
    }

    pub fn toggle(&mut self) -> LoginStartupState {
        let ok = match self.service.is_enabled() {
            Some(true) => self.service.disable(false).is_ok(),
            Some(false) => match (&self.data_dir, &self.executable) {
                (Some(data), Some(exe)) => self.service.enable(data, self.port, exe, false).is_ok(),
                _ => false,
            },
            None => false,
        };
        self.refresh(!ok, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DesktopError;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Fake {
        enabled: Rc<RefCell<Option<bool>>>,
        queries: Rc<RefCell<u32>>,
        fail: bool,
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl LoginService for Fake {
        fn is_enabled(&self) -> Option<bool> {
            *self.queries.borrow_mut() += 1;
            *self.enabled.borrow()
        }
        fn enable(
            &self,
            _: &Path,
            port: u16,
            _: &Path,
            start_now: bool,
        ) -> Result<(), DesktopError> {
            self.calls
                .borrow_mut()
                .push(format!("enable {port} {start_now}"));
            if self.fail {
                return Err(DesktopError("x"));
            }
            *self.enabled.borrow_mut() = Some(true);
            Ok(())
        }
        fn disable(&self, stop_now: bool) -> Result<(), DesktopError> {
            self.calls.borrow_mut().push(format!("disable {stop_now}"));
            if self.fail {
                return Err(DesktopError("x"));
            }
            *self.enabled.borrow_mut() = Some(false);
            Ok(())
        }
    }

    fn startup(fake: Fake, with_paths: bool) -> LoginStartup<Fake> {
        let paths = with_paths.then(|| (PathBuf::from("/kasa"), PathBuf::from("/bin/kapi")));
        LoginStartup::new(fake, paths.clone().map(|p| p.0), 8765, paths.map(|p| p.1))
    }

    #[test]
    fn polls_reuse_the_cached_state_but_toggles_query_again() {
        let fake = Fake::default();
        *fake.enabled.borrow_mut() = Some(false);
        let (queries, calls) = (Rc::clone(&fake.queries), Rc::clone(&fake.calls));
        let mut login = startup(fake, true);
        assert_eq!(login.refresh(false, false).enabled, Some(false));
        login.refresh(false, false);
        assert_eq!(*queries.borrow(), 1);
        let state = login.toggle();
        assert_eq!(state.enabled, Some(true));
        assert!(!state.action_failed);
        assert_eq!(calls.borrow().as_slice(), ["enable 8765 false"]);
        assert_eq!(login.toggle().enabled, Some(false));
        assert_eq!(calls.borrow()[1], "disable false");
    }

    #[test]
    fn failures_and_unknown_state_are_reported_without_changes() {
        let fake = Fake {
            fail: true,
            ..Fake::default()
        };
        *fake.enabled.borrow_mut() = Some(false);
        let mut login = startup(fake, true);
        assert!(login.toggle().action_failed);
        let unknown = startup(Fake::default(), true).toggle();
        assert!(unknown.action_failed && unknown.enabled.is_none());
        let fake = Fake::default();
        *fake.enabled.borrow_mut() = Some(false);
        let mut cannot = startup(fake, false);
        let state = cannot.toggle();
        assert!(state.action_failed && !state.can_enable);
        assert_eq!(state.reason, "kapi serve ile açılan tray'de");
    }
}
