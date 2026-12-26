//! 7.4c: the first-run wizard from the shell's side (docs/ILK-ACILIS.md 3.0, 3.1, 3.7, 11.7).
//!
//! * [`plan`] decides from file names only (`kapi_desktop::paths::vault_state`) whether the window
//!   opens the wizard or the app.
//! * [`Host`] starts the setup core (`kapi serve --setup-app ...`) as a direct child process with
//!   an open stdin pipe (dropping it, or the shell dying, stops the core) and watches its exit.
//! * [`obtain_setup`] waits until the core answers, then asks for the single-use setup code.
//! * [`classify`] and [`finish_install`] turn the core's exit into "the wizard finished": the user
//!   service and the login entry are installed, or, when the layout is not the standard one, the
//!   normal core is hosted by the shell. Everything is driven through small traits, so the tests
//!   use fake children and temporary directories only.
//!
//! The child's stdout/stderr go to `/dev/null` (the wizard core logs no secrets anyway). Codes and
//! passwords never pass through this module except the one-time code inside [`Outcome::Setup`].

use crate::args::{DEFAULT_HOST, DEFAULT_PORT};
use crate::login::Outcome;
use kapi_desktop::autostart::{config_home, run_systemctl, xdg, Autostart, LoginService};
use kapi_desktop::client::{SetupLoginError, SetupStage};
use kapi_desktop::paths::{vault_state, VaultState};
use kapi_desktop::startup::kapi_executable;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ---- decision -----------------------------------------------------------------------------------

/// What the window shows first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// No vault, or an unfinished wizard: run the setup core and open the wizard.
    Setup,
    /// A finished (or CLI-made) vault: connect to or start the normal core.
    Normal,
}

/// `None` (no data directory could be determined) keeps today's behavior: never start a wizard
/// without knowing which directory it would create.
pub fn plan(state: Option<VaultState>) -> Plan {
    match state {
        Some(VaultState::Missing | VaultState::Pending) => Plan::Setup,
        Some(VaultState::Present) | None => Plan::Normal,
    }
}

/// The layout the packaged user unit and the login entry are written for: the default data
/// directory and the default port. Anything else (a throwaway `--data-dir`, another `--port`) is
/// a *custom* layout: the shell never writes or enables a user unit or a login entry for it (it
/// would replace the real installation's `kapi.service`) and hosts the normal core itself.
pub fn is_standard_layout(data_dir: &Path, default_dir: Option<&Path>, port: u16) -> bool {
    port == DEFAULT_PORT && default_dir == Some(data_dir)
}

/// Arguments of the setup core. `host` is passed only when it is not the default.
pub fn setup_args(data_dir: &Path, port: u16, host: &str) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec!["serve".into(), "--setup-app".into()];
    out.extend(common_args(data_dir, port, host));
    out
}

/// Arguments of the normal core the shell hosts itself (custom layout): like the user unit.
pub fn normal_args(data_dir: &Path, port: u16, host: &str) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec!["serve".into(), "--unlock-with-device".into()];
    out.extend(common_args(data_dir, port, host));
    out
}

fn common_args(data_dir: &Path, port: u16, host: &str) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec![
        "--data-dir".into(),
        data_dir.as_os_str().to_owned(),
        "--port".into(),
        port.to_string().into(),
    ];
    if host != DEFAULT_HOST {
        out.push("--host".into());
        out.push(host.into());
    }
    out.push("--no-tray".into());
    out.push("--exit-on-stdin-eof".into());
    out
}

// ---- exit classification ------------------------------------------------------------------------------

/// How the setup core ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The wizard finished: clean exit, key file present, marker gone.
    Finished,
    /// Clean exit without finishing (stdin closed, shutdown signal): nothing to install.
    Stopped,
    /// Crash or start failure (port busy, unusable directory, ...).
    Failed,
}

pub fn classify(success: bool, vault: VaultState) -> End {
    match (success, vault) {
        (true, VaultState::Present) => End::Finished,
        (true, _) => End::Stopped,
        (false, _) => End::Failed,
    }
}

/// A child process the monitor can poll (faked in tests).
pub trait ChildProc {
    /// `Some(success)` once the process has ended.
    fn try_wait(&mut self) -> Option<bool>;
}

struct RealChild(Child);

impl ChildProc for RealChild {
    fn try_wait(&mut self) -> Option<bool> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(status.success()),
            Ok(None) => None,
            // The process cannot be queried any more: treat it as failed.
            Err(_) => Some(false),
        }
    }
}

/// Blocks until the child ended and says how. `vault` is read once, after the exit.
pub fn watch(child: &mut impl ChildProc, vault: impl Fn() -> VaultState, pause: impl Fn()) -> End {
    loop {
        if let Some(success) = child.try_wait() {
            return classify(success, vault());
        }
        pause();
    }
}

// ---- finishing -----------------------------------------------------------------------------------------

/// The side effects of finishing (faked in tests).
pub trait Installer {
    /// The default data directory and port (see [`is_standard_layout`]).
    fn standard(&self) -> bool;
    /// `Autostart::enable(data_dir, port, kapi, start_now = true)`; `false` on failure.
    fn enable_service(&self) -> bool;
    /// `xdg::enable_app_unless_packaged`; `false` on failure.
    fn enable_login_entry(&self) -> bool;
    /// Starts the normal core as a child of the shell (or finds it running); `false` on failure.
    fn host_normal_core(&self) -> bool;
}

/// What [`finish_install`] ended up with (logged as plain words, no data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Installed {
    pub service: bool,
    pub login_entry: bool,
    pub hosted: bool,
}

/// Order: user service first (`Autostart::enable`), then the login entry. A custom layout writes
/// neither. Without a running service the shell hosts the normal core itself, so the wizard's
/// last step always ends in a working window (closing the program then stops the core).
pub fn finish_install(installer: &impl Installer) -> Installed {
    let mut done = Installed {
        service: false,
        login_entry: false,
        hosted: false,
    };
    if installer.standard() {
        done.service = installer.enable_service();
        done.login_entry = installer.enable_login_entry();
    }
    if !done.service {
        done.hosted = installer.host_normal_core();
    }
    done
}

// ---- setup login ---------------------------------------------------------------------------------------

pub const SETUP_POLLS: u32 = 60;
pub const SETUP_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The outside world of [`obtain_setup`] (faked in tests).
pub trait SetupBackend {
    /// Starts the setup core unless it already runs; `false` when it cannot be started.
    fn start(&self) -> bool;
    /// The setup core process is alive.
    fn running(&self) -> bool;
    fn stage(&self) -> Result<Option<SetupStage>, SetupLoginError>;
    fn code(&self) -> Result<String, SetupLoginError>;
    fn pause(&self, duration: Duration);
}

/// Starts (or finds) the setup core, waits until it answers as the wizard, and asks for the
/// one-time setup code. Every failure is the same fixed page: no detail from the core is shown.
pub fn obtain_setup(backend: &impl SetupBackend) -> Outcome {
    if !backend.start() {
        return Outcome::SetupFailed;
    }
    for _ in 0..SETUP_POLLS {
        // A dead child must not be mistaken for whatever else may answer on the port.
        if !backend.running() {
            return Outcome::SetupFailed;
        }
        match backend.stage() {
            Ok(Some(_)) => {
                return match backend.code() {
                    Ok(code) => Outcome::Setup(code),
                    Err(_) => Outcome::SetupFailed,
                }
            }
            // Not the wizard: a normal core (or something else verified) holds the port.
            Ok(None) => return Outcome::SetupFailed,
            Err(SetupLoginError::Unreachable | SetupLoginError::Unverified) => {
                backend.pause(SETUP_POLL_INTERVAL)
            }
            Err(_) => return Outcome::SetupFailed,
        }
    }
    Outcome::SetupFailed
}

/// Where the process is in the wizard's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// No setup core.
    Idle,
    /// The setup core runs.
    Running,
    /// The core ended after finishing; the service is being installed.
    Installing,
}

pub const IDLE_POLLS: u32 = 75;
pub const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Waits (at most `polls` pauses) until the wizard is not running or installing any more; used
/// by the normal path, so a window opened while the wizard is finishing waits for the service
/// instead of showing "core down". `true` when idle.
pub fn wait_until_idle(phase: impl Fn() -> Phase, pause: impl Fn(Duration), polls: u32) -> bool {
    for _ in 0..polls {
        if phase() == Phase::Idle {
            return true;
        }
        pause(IDLE_POLL_INTERVAL);
    }
    phase() == Phase::Idle
}

// ---- the real process host ----------------------------------------------------------------------

/// Owns the setup core child (watched on its own thread) and, in a custom layout, the normal
/// core child. Stdin pipes stay open inside the `Child` values: dropping them (or exiting the
/// shell) is what stops the cores.
pub struct Host {
    data_dir: PathBuf,
    port: u16,
    host: String,
    phase: Mutex<Phase>,
    hosted: Mutex<Option<Child>>,
}

impl Host {
    pub fn new(data_dir: PathBuf, port: u16, host: String) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            port,
            host,
            phase: Mutex::new(Phase::Idle),
            hosted: Mutex::new(None),
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase.lock().map(|p| *p).unwrap_or(Phase::Idle)
    }

    fn set_phase(&self, phase: Phase) {
        if let Ok(mut current) = self.phase.lock() {
            *current = phase;
        }
    }

    /// The installation is over (service or hosted core is up): the normal path may proceed.
    pub fn install_done(&self) {
        self.set_phase(Phase::Idle);
    }

    fn spawn(&self, arguments: &[OsString]) -> Option<Child> {
        let executable = kapi_executable()?;
        Command::new(executable)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    }

    /// Starts the setup core unless it runs already. `on_end` runs on the watcher thread when it
    /// ended, after the phase was updated (`Installing` after a finished wizard: the callback
    /// must end with [`Host::install_done`]).
    pub fn start_setup(self: &Arc<Self>, on_end: impl FnOnce(End) + Send + 'static) -> bool {
        let Ok(mut phase) = self.phase.lock() else {
            return false;
        };
        match *phase {
            Phase::Running => return true,
            Phase::Installing => return false,
            Phase::Idle => {}
        }
        let arguments = setup_args(&self.data_dir, self.port, &self.host);
        let Some(child) = self.spawn(&arguments) else {
            return false;
        };
        *phase = Phase::Running;
        drop(phase);
        let host = Arc::clone(self);
        std::thread::spawn(move || {
            let mut child = RealChild(child);
            let end = watch(
                &mut child,
                || vault_state(&host.data_dir),
                || std::thread::sleep(Duration::from_millis(200)),
            );
            host.set_phase(if end == End::Finished {
                Phase::Installing
            } else {
                Phase::Idle
            });
            // The pipe closes with `child` here; the process is gone already.
            drop(child);
            on_end(end);
        });
        true
    }

    pub fn setup_running(&self) -> bool {
        self.phase() == Phase::Running
    }

    /// Starts the normal core as a child of the shell, or confirms the one started earlier still
    /// runs. Same arguments as the user unit.
    pub fn host_normal(&self) -> bool {
        let Ok(mut hosted) = self.hosted.lock() else {
            return false;
        };
        if let Some(child) = hosted.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                return true;
            }
        }
        *hosted = self.spawn(&normal_args(&self.data_dir, self.port, &self.host));
        hosted.is_some()
    }
}

/// The real [`Installer`].
pub struct SystemInstaller {
    pub host: Arc<Host>,
    pub standard: bool,
    pub data_dir: PathBuf,
    pub port: u16,
    pub address: String,
}

impl Installer for SystemInstaller {
    fn standard(&self) -> bool {
        self.standard
    }

    fn enable_service(&self) -> bool {
        let (Ok(home), Some(executable)) = (config_home(), kapi_executable()) else {
            return false;
        };
        // `for_session` honours a package-installed unit: it is enabled, never rewritten.
        Autostart::for_session(&home, Box::new(run_systemctl))
            .enable(&self.data_dir, self.port, &executable, true)
            .is_ok()
    }

    fn enable_login_entry(&self) -> bool {
        let (Ok(config), Ok(data), Ok(app)) =
            (config_home(), xdg::data_home(), std::env::current_exe())
        else {
            return false;
        };
        let dirs = xdg::config_dirs_from(std::env::var_os("XDG_CONFIG_DIRS").as_deref());
        xdg::enable_app_unless_packaged(&config, &data, &dirs, &self.address, self.port, &app)
            .is_ok()
    }

    fn host_normal_core(&self) -> bool {
        self.host.host_normal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    // ---- decision ----

    #[test]
    fn vault_states_pick_the_plan() {
        assert_eq!(plan(Some(VaultState::Missing)), Plan::Setup);
        assert_eq!(plan(Some(VaultState::Pending)), Plan::Setup);
        assert_eq!(plan(Some(VaultState::Present)), Plan::Normal);
        assert_eq!(
            plan(None),
            Plan::Normal,
            "unknown directory: never a wizard"
        );
    }

    #[test]
    fn the_plan_follows_the_files_of_a_temporary_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(plan(Some(vault_state(dir.path()))), Plan::Setup);
        std::fs::write(dir.path().join("kapi.keys.json"), b"").unwrap();
        std::fs::write(dir.path().join("kurulum-bitmedi"), b"").unwrap();
        assert_eq!(plan(Some(vault_state(dir.path()))), Plan::Setup);
        std::fs::remove_file(dir.path().join("kurulum-bitmedi")).unwrap();
        assert_eq!(plan(Some(vault_state(dir.path()))), Plan::Normal);
    }

    #[test]
    fn only_the_default_directory_and_port_are_the_standard_layout() {
        let default = Path::new("/home/u/.local/share/kapi");
        assert!(is_standard_layout(default, Some(default), 8765));
        assert!(!is_standard_layout(default, Some(default), 8799));
        assert!(!is_standard_layout(
            Path::new("/tmp/kapi-sihirbaz-deneme"),
            Some(default),
            8765
        ));
        assert!(!is_standard_layout(default, None, 8765));
    }

    #[test]
    fn core_arguments_match_the_documented_command_lines() {
        let words = |list: Vec<OsString>| {
            list.into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(
            words(setup_args(Path::new("/d"), 8799, "127.0.0.1")),
            "serve --setup-app --data-dir /d --port 8799 --no-tray --exit-on-stdin-eof"
        );
        assert_eq!(
            words(normal_args(Path::new("/d"), 8799, "127.0.0.1")),
            "serve --unlock-with-device --data-dir /d --port 8799 --no-tray --exit-on-stdin-eof"
        );
        assert!(words(setup_args(Path::new("/d"), 1, "::1")).contains("--host ::1 --no-tray"));
    }

    // ---- finish detection ----

    struct FakeChild {
        waits: Cell<u32>,
        ends_after: u32,
        success: bool,
    }

    impl ChildProc for FakeChild {
        fn try_wait(&mut self) -> Option<bool> {
            let seen = self.waits.get();
            self.waits.set(seen + 1);
            (seen >= self.ends_after).then_some(self.success)
        }
    }

    fn run(ends_after: u32, success: bool, vault: VaultState) -> (End, u32) {
        let pauses = Cell::new(0);
        let mut child = FakeChild {
            waits: Cell::new(0),
            ends_after,
            success,
        };
        let end = watch(&mut child, || vault, || pauses.set(pauses.get() + 1));
        (end, pauses.get())
    }

    #[test]
    fn a_clean_exit_with_a_finished_vault_is_the_end_of_the_wizard() {
        assert_eq!(run(0, true, VaultState::Present), (End::Finished, 0));
        assert_eq!(run(3, true, VaultState::Present), (End::Finished, 3));
    }

    #[test]
    fn a_clean_exit_that_left_the_marker_is_only_a_stop() {
        // stdin closed or SIGTERM: the vault is still unfinished (or was never created)
        assert_eq!(run(1, true, VaultState::Pending).0, End::Stopped);
        assert_eq!(run(1, true, VaultState::Missing).0, End::Stopped);
    }

    #[test]
    fn a_failed_exit_is_a_failure_whatever_the_vault_says() {
        for vault in [
            VaultState::Missing,
            VaultState::Pending,
            VaultState::Present,
        ] {
            assert_eq!(run(2, false, vault).0, End::Failed);
        }
    }

    #[test]
    fn the_vault_is_read_only_after_the_exit() {
        let reads = Cell::new(0);
        let mut child = FakeChild {
            waits: Cell::new(0),
            ends_after: 4,
            success: true,
        };
        watch(
            &mut child,
            || {
                reads.set(reads.get() + 1);
                VaultState::Present
            },
            || {},
        );
        assert_eq!(reads.get(), 1);
    }

    // ---- install ----

    #[derive(Default)]
    struct FakeInstaller {
        standard: bool,
        service_ok: bool,
        calls: RefCell<Vec<&'static str>>,
    }

    impl Installer for FakeInstaller {
        fn standard(&self) -> bool {
            self.standard
        }
        fn enable_service(&self) -> bool {
            self.calls.borrow_mut().push("service");
            self.service_ok
        }
        fn enable_login_entry(&self) -> bool {
            self.calls.borrow_mut().push("login-entry");
            true
        }
        fn host_normal_core(&self) -> bool {
            self.calls.borrow_mut().push("host");
            true
        }
    }

    #[test]
    fn the_standard_layout_installs_the_service_then_the_login_entry() {
        let installer = FakeInstaller {
            standard: true,
            service_ok: true,
            ..Default::default()
        };
        let done = finish_install(&installer);
        assert_eq!(*installer.calls.borrow(), ["service", "login-entry"]);
        assert_eq!(
            done,
            Installed {
                service: true,
                login_entry: true,
                hosted: false
            }
        );
    }

    #[test]
    fn without_systemd_the_shell_hosts_the_normal_core() {
        let installer = FakeInstaller {
            standard: true,
            service_ok: false,
            ..Default::default()
        };
        let done = finish_install(&installer);
        assert_eq!(
            *installer.calls.borrow(),
            ["service", "login-entry", "host"]
        );
        assert!(!done.service && done.hosted);
    }

    #[test]
    fn a_custom_layout_never_touches_the_unit_or_the_login_entry() {
        let installer = FakeInstaller {
            standard: false,
            service_ok: true,
            ..Default::default()
        };
        let done = finish_install(&installer);
        assert_eq!(*installer.calls.borrow(), ["host"]);
        assert_eq!(
            done,
            Installed {
                service: false,
                login_entry: false,
                hosted: true
            }
        );
    }

    // ---- setup login ----

    struct FakeBackend {
        can_start: bool,
        alive: RefCell<VecDeque<bool>>,
        stages: RefCell<VecDeque<Result<Option<SetupStage>, SetupLoginError>>>,
        code: Result<String, SetupLoginError>,
        started: Cell<u32>,
        pauses: Cell<u32>,
        codes: Cell<u32>,
    }

    impl FakeBackend {
        fn new(stages: Vec<Result<Option<SetupStage>, SetupLoginError>>) -> Self {
            Self {
                can_start: true,
                alive: RefCell::new(VecDeque::new()),
                stages: RefCell::new(stages.into()),
                code: Ok("code-0123456789abcdef".into()),
                started: Cell::new(0),
                pauses: Cell::new(0),
                codes: Cell::new(0),
            }
        }
    }

    impl SetupBackend for FakeBackend {
        fn start(&self) -> bool {
            self.started.set(self.started.get() + 1);
            self.can_start
        }
        fn running(&self) -> bool {
            self.alive.borrow_mut().pop_front().unwrap_or(true)
        }
        fn stage(&self) -> Result<Option<SetupStage>, SetupLoginError> {
            self.stages
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(SetupLoginError::Unreachable))
        }
        fn code(&self) -> Result<String, SetupLoginError> {
            self.codes.set(self.codes.get() + 1);
            self.code.clone()
        }
        fn pause(&self, _: Duration) {
            self.pauses.set(self.pauses.get() + 1);
        }
    }

    #[test]
    fn a_ready_wizard_hands_out_a_setup_code() {
        let backend = FakeBackend::new(vec![
            Err(SetupLoginError::Unreachable),
            Err(SetupLoginError::Unverified),
            Ok(Some(SetupStage::Fresh)),
        ]);
        assert_eq!(
            obtain_setup(&backend),
            Outcome::Setup("code-0123456789abcdef".into())
        );
        assert_eq!((backend.started.get(), backend.pauses.get()), (1, 2));
        for stage in [SetupStage::Resume, SetupStage::Wizard] {
            let backend = FakeBackend::new(vec![Ok(Some(stage))]);
            assert!(matches!(obtain_setup(&backend), Outcome::Setup(_)));
        }
    }

    #[test]
    fn every_failure_is_the_same_fixed_page() {
        // cannot start
        let mut backend = FakeBackend::new(vec![]);
        backend.can_start = false;
        assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        assert_eq!(backend.codes.get(), 0);
        // the child died before it answered
        let backend = FakeBackend::new(vec![Err(SetupLoginError::Unreachable)]);
        backend.alive.borrow_mut().extend([true, false]);
        assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        // a normal core holds the port
        let backend = FakeBackend::new(vec![Ok(None)]);
        assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        assert_eq!(
            backend.codes.get(),
            0,
            "no code is requested from a normal core"
        );
        // refused credential, odd answers, refused code
        for error in [SetupLoginError::Rejected, SetupLoginError::Invalid] {
            let backend = FakeBackend::new(vec![Err(error)]);
            assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        }
        let mut backend = FakeBackend::new(vec![Ok(Some(SetupStage::Fresh))]);
        backend.code = Err(SetupLoginError::NotInSetup);
        assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        // never answers
        let backend = FakeBackend::new(vec![]);
        assert_eq!(obtain_setup(&backend), Outcome::SetupFailed);
        assert_eq!(backend.pauses.get(), SETUP_POLLS);
    }

    #[test]
    fn a_window_opened_while_the_wizard_finishes_waits_for_the_install() {
        let phases = RefCell::new(VecDeque::from([
            Phase::Running,
            Phase::Installing,
            Phase::Installing,
            Phase::Idle,
        ]));
        let pauses = Cell::new(0);
        let idle = wait_until_idle(
            || {
                let mut queue = phases.borrow_mut();
                if queue.len() > 1 {
                    queue.pop_front().unwrap()
                } else {
                    *queue.front().unwrap()
                }
            },
            |_| pauses.set(pauses.get() + 1),
            10,
        );
        assert!(idle);
        assert_eq!(pauses.get(), 3);
        let stuck = wait_until_idle(|| Phase::Running, |_| {}, 4);
        assert!(!stuck, "gives up and lets the normal path report core down");
    }

    // ---- host lifecycle ----

    #[test]
    fn host_blocks_setup_while_installing_and_resets_on_install_done() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::new(dir.path().to_path_buf(), 8799, "127.0.0.1".into());
        assert_eq!(host.phase(), Phase::Idle);
        assert!(!host.setup_running());

        host.set_phase(Phase::Installing);
        assert_eq!(host.phase(), Phase::Installing);
        assert!(!host.setup_running());
        assert!(
            !host.start_setup(|_| {}),
            "never spawns a second setup core during install"
        );

        host.install_done();
        assert_eq!(host.phase(), Phase::Idle);
    }

    #[test]
    fn closing_child_stdin_stops_the_process() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "cat >/dev/null"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let mut wrapped = RealChild(child);
        assert_eq!(wrapped.try_wait(), None, "alive while stdin stays open");
        // Drop the pipe write end (same effect as Host/shell exiting).
        drop(stdin);
        let end = watch(
            &mut wrapped,
            || VaultState::Pending,
            || std::thread::sleep(Duration::from_millis(10)),
        );
        assert_eq!(end, End::Stopped);
    }
}
