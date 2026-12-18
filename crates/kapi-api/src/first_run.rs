//! First-run (initial setup) lifecycle and path gates across both process roles.
//!
//! Single owner of the setup stage ([`Stage`]) and the route access decision ([`Stage::access`])
//! for both the server role's coded setup (`kapi serve --setup`, [`crate::setup`]) and the
//! desktop role's first-run wizard (`kapi serve --setup-app`, [`crate::wizard`]).
//!
//! Server coded setup and the desktop wizard are mutually exclusive (enforced by
//! [`crate::state::AppState::new`] via [`crate::role::Role`]). The internal state of each flow
//! (attempt counter, backoff, printed code in [`crate::setup::SetupGate`]; wizard markers and
//! handlers in [`crate::wizard::AppSetup`]) stays in its own module; this module owns the
//! combined lifecycle stage and answers which routes exist or stay open in each stage.
//!
//! Not to be confused with [`crate::onboarding`], which stores the VDS panel's post-setup
//! first-use wizard progress (`GET|PUT /v1/panel/onboarding`).
use crate::codes;
use crate::http::Fail;
use crate::wizard::Phase;

/// The active first-run setup stage of the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Normal operation: no first-run setup is active.
    Inactive,
    /// Server role coded setup (`kapi serve --setup`, no vault key file yet).
    ServerCode,
    /// Desktop wizard (`kapi serve --setup-app`): no key file yet.
    AppFresh,
    /// Desktop wizard (`kapi serve --setup-app`): key file + wizard marker exist, vault is locked.
    AppResume,
    /// Desktop wizard (`kapi serve --setup-app`): vault is open and wizard steps are running.
    AppWizard,
}

/// First-run stage policy for a route in [`crate::app::TABLE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageGate {
    /// Normal route: blocked (`503 SETUP_REQUIRED`) during `ServerCode`, `AppFresh`, `AppResume`.
    Normal,
    /// Reachable in every first-run stage (e.g. `/health`).
    AllStages,
    /// Open during server coded setup (`ServerCode`) as well as normal/wizard operation (`/panel*`).
    ServerSetupOpen,
    /// Open while the desktop wizard has no vault (`AppFresh`, `AppResume`) as well as normal/wizard
    /// operation (`/app*`, `/v1/identity`, `/v1/app/session`, `/v1/app/logout`).
    WizardOpen,
    /// First-run setup entry (`/v1/setup`): `404` when `Inactive`, open while locked during setup.
    SetupOrWizard,
    /// Desktop wizard route (`/v1/setup/*`, `/v1/app/setup-login`): `404` when `Inactive` or
    /// `ServerCode`, open while locked during all desktop wizard stages.
    WizardOnly,
}

/// Decision of the first-run boundary gate for a `(Stage, Option<StageGate>)` pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Path is reachable in this stage (passes to Host check, lock gate, body limits, routing).
    Allow,
    /// Route does not exist in this stage (`404 NOT_FOUND`).
    NotFound,
    /// Setup is pending; non-setup routes answer `503 SETUP_REQUIRED`.
    SetupRequired,
}

impl Access {
    pub fn is_allowed(self) -> bool {
        self == Self::Allow
    }
}

/// The `503` every non-setup route answers while first-run setup has no usable vault.
pub fn required() -> Fail {
    Fail::coded_text(
        503,
        codes::SETUP_REQUIRED,
        "Kurulum gerekli; panelden ilk kurulumu tamamla.",
    )
}

impl Stage {
    /// Derives the combined stage from the two setup slots and the vault's lock state.
    /// `locked` is queried only when the desktop wizard already created a key file.
    pub fn resolve(
        code_active: bool,
        app_keys: Option<bool>,
        locked: impl FnOnce() -> bool,
    ) -> Self {
        if code_active {
            return Self::ServerCode;
        }
        match app_keys {
            None => Self::Inactive,
            Some(false) => Self::AppFresh,
            Some(true) if locked() => Self::AppResume,
            Some(true) => Self::AppWizard,
        }
    }

    pub fn is_active(self) -> bool {
        self != Self::Inactive
    }

    pub fn is_server_code(self) -> bool {
        self == Self::ServerCode
    }

    pub fn is_app(self) -> bool {
        matches!(self, Self::AppFresh | Self::AppResume | Self::AppWizard)
    }

    /// Maps the desktop wizard stages to [`crate::wizard::Phase`]; `None` outside the wizard.
    pub fn app_phase(self) -> Option<Phase> {
        match self {
            Self::AppFresh => Some(Phase::Fresh),
            Self::AppResume => Some(Phase::Resume),
            Self::AppWizard => Some(Phase::Wizard),
            Self::Inactive | Self::ServerCode => None,
        }
    }

    /// The `"stage"` field reported by `GET /v1/setup` during the desktop wizard.
    pub fn app_stage_name(self) -> Option<&'static str> {
        self.app_phase().map(Phase::name)
    }

    /// Table-driven stage access decision (first gate in `app::App::boundary`, before Host
    /// check, lock gate, body limits and routing; `None` = unmatched path).
    pub fn access(self, gate: Option<StageGate>) -> Access {
        match self {
            Self::Inactive => match gate {
                Some(StageGate::SetupOrWizard | StageGate::WizardOnly) => Access::NotFound,
                _ => Access::Allow,
            },
            Self::ServerCode => match gate {
                Some(StageGate::WizardOnly) => Access::NotFound,
                Some(
                    StageGate::AllStages | StageGate::ServerSetupOpen | StageGate::SetupOrWizard,
                ) => Access::Allow,
                Some(StageGate::Normal | StageGate::WizardOpen) | None => Access::SetupRequired,
            },
            Self::AppFresh | Self::AppResume => match gate {
                Some(
                    StageGate::AllStages
                    | StageGate::WizardOpen
                    | StageGate::SetupOrWizard
                    | StageGate::WizardOnly,
                ) => Access::Allow,
                Some(StageGate::Normal | StageGate::ServerSetupOpen) | None => {
                    Access::SetupRequired
                }
            },
            Self::AppWizard => Access::Allow,
        }
    }

    /// Table-driven locked-vault bypass (`None` = unmatched path, never bypasses).
    pub fn open_while_locked(self, gate: Option<StageGate>) -> bool {
        match self {
            Self::ServerCode => gate == Some(StageGate::SetupOrWizard),
            Self::AppFresh | Self::AppResume | Self::AppWizard => {
                matches!(gate, Some(StageGate::SetupOrWizard | StageGate::WizardOnly))
            }
            Self::Inactive => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Access::{Allow, NotFound, SetupRequired};
    use Stage::{AppFresh, AppResume, AppWizard, Inactive, ServerCode};

    #[test]
    fn stage_resolution_matches_both_modes_and_calls_locked_lazily() {
        let panic_if_called = || -> bool { panic!("locked() must not be called") };
        assert_eq!(Stage::resolve(true, None, panic_if_called), ServerCode);
        assert_eq!(
            Stage::resolve(true, Some(true), panic_if_called),
            ServerCode
        );
        assert_eq!(Stage::resolve(false, None, panic_if_called), Inactive);
        assert_eq!(
            Stage::resolve(false, Some(false), panic_if_called),
            AppFresh
        );
        assert_eq!(Stage::resolve(false, Some(true), || true), AppResume);
        assert_eq!(Stage::resolve(false, Some(true), || false), AppWizard);
    }

    #[test]
    fn stage_helpers_and_phase_names_agree() {
        assert!(!Inactive.is_active() && !Inactive.is_server_code() && !Inactive.is_app());
        assert_eq!(Inactive.app_phase(), None);
        assert_eq!(Inactive.app_stage_name(), None);

        assert!(ServerCode.is_active() && ServerCode.is_server_code() && !ServerCode.is_app());
        assert_eq!(ServerCode.app_phase(), None);
        assert_eq!(ServerCode.app_stage_name(), None);

        for (stage, phase, name) in [
            (AppFresh, Phase::Fresh, "fresh"),
            (AppResume, Phase::Resume, "resume"),
            (AppWizard, Phase::Wizard, "wizard"),
        ] {
            assert!(stage.is_active() && !stage.is_server_code() && stage.is_app());
            assert_eq!(stage.app_phase(), Some(phase));
            assert_eq!(stage.app_stage_name(), Some(name));
        }
    }

    #[test]
    fn access_matrix_covers_every_stage_and_representative_path() {
        // Columns: (path, Inactive, ServerCode, AppFresh, AppResume, AppWizard)
        let matrix: &[(&str, Access, Access, Access, Access, Access)] = &[
            // Setup root
            ("/v1/setup", NotFound, Allow, Allow, Allow, Allow),
            // Wizard-only routes (404 in Inactive and ServerCode, never 503)
            ("/v1/setup/resume", NotFound, NotFound, Allow, Allow, Allow),
            (
                "/v1/setup/environment",
                NotFound,
                NotFound,
                Allow,
                Allow,
                Allow,
            ),
            (
                "/v1/setup/device-key",
                NotFound,
                NotFound,
                Allow,
                Allow,
                Allow,
            ),
            ("/v1/setup/wizard", NotFound, NotFound, Allow, Allow, Allow),
            ("/v1/setup/finish", NotFound, NotFound, Allow, Allow, Allow),
            // Unmatched paths fail closed (`SetupRequired`) while setup is pending, and `Allow`
            // (which falls through to router 404) once setup is inactive or in `AppWizard`.
            (
                "/v1/setup/unknown",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/app/setup-login",
                NotFound,
                NotFound,
                Allow,
                Allow,
                Allow,
            ),
            // Health (open in every stage)
            ("/health", Allow, Allow, Allow, Allow, Allow),
            // Identity proof (open in wizard, blocked in server coded setup)
            ("/v1/identity", Allow, SetupRequired, Allow, Allow, Allow),
            // Panel shell (open in server coded setup, blocked while wizard has no vault)
            ("/panel", Allow, Allow, SetupRequired, SetupRequired, Allow),
            ("/panel/", Allow, Allow, SetupRequired, SetupRequired, Allow),
            (
                "/panel/assets/app.js",
                Allow,
                Allow,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            // Web app shell & wizard session endpoints (blocked in server coded setup, open in wizard)
            ("/app", Allow, SetupRequired, Allow, Allow, Allow),
            ("/app/", Allow, SetupRequired, Allow, Allow, Allow),
            ("/app/kurulum", Allow, SetupRequired, Allow, Allow, Allow),
            (
                "/app/local-login",
                Allow,
                SetupRequired,
                Allow,
                Allow,
                Allow,
            ),
            ("/app/giris", Allow, SetupRequired, Allow, Allow, Allow),
            ("/v1/app/session", Allow, SetupRequired, Allow, Allow, Allow),
            ("/v1/app/logout", Allow, SetupRequired, Allow, Allow, Allow),
            // Non-wizard app auth routes (blocked until vault is open)
            (
                "/v1/app/login",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/app/local-login",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            // Regular API, panel API, device repair, public and scrobble routes
            (
                "/v1/status",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/now",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/unlock",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/panel/login",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/panel/session",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/sources",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/device/key",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/sync/status",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/vds",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/tokens",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/public/now",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/apis/listenbrainz/1/submit-listens",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
            (
                "/v1/no-such-route",
                Allow,
                SetupRequired,
                SetupRequired,
                SetupRequired,
                Allow,
            ),
        ];

        for &(path, inactive, server_code, fresh, resume, wizard) in matrix {
            let gate = crate::app::route_stage_gate(path);
            for (stage, expected) in [
                (Inactive, inactive),
                (ServerCode, server_code),
                (AppFresh, fresh),
                (AppResume, resume),
                (AppWizard, wizard),
            ] {
                assert_eq!(stage.access(gate), expected, "stage={stage:?} path={path}");
            }
        }
    }

    #[test]
    fn locked_vault_bypass_matches_each_stage() {
        for path in [
            "/v1/setup",
            "/v1/setup/resume",
            "/v1/setup/wizard",
            "/v1/app/setup-login",
        ] {
            let gate = crate::app::route_stage_gate(path);
            assert!(!Inactive.open_while_locked(gate), "inactive {path}");
            assert_eq!(
                ServerCode.open_while_locked(gate),
                path == "/v1/setup",
                "server_code {path}"
            );
            for stage in [AppFresh, AppResume, AppWizard] {
                assert!(stage.open_while_locked(gate), "{stage:?} {path}");
            }
        }
        for stage in [Inactive, ServerCode, AppFresh, AppResume, AppWizard] {
            for path in [
                "/v1/status",
                "/v1/sources",
                "/v1/device/key",
                "/public/now",
                "/v1/no-such-route",
            ] {
                let gate = crate::app::route_stage_gate(path);
                assert!(!stage.open_while_locked(gate), "{stage:?} {path}");
            }
        }
    }

    #[test]
    fn required_error_carries_setup_required_code_and_text() {
        let fail = required();
        assert_eq!(fail.status, 503);
        assert_eq!(fail.code, Some(codes::SETUP_REQUIRED));
        assert_eq!(
            fail.text,
            Some("Kurulum gerekli; panelden ilk kurulumu tamamla.")
        );
    }
}
