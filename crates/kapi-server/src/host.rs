//! 7.4a: what only this desktop machine knows, for the core's wizard and device-key routes
//! ([`kapi_api::device_key::DesktopHost`]). The real backends are injected through [`crate::Desktop`]
//! (Secret Service via `secret-tool`, `systemctl --user`); tests pass fakes.
use kapi_api::device_key::{DesktopHost, HostFail, InstalledHints};
use kapi_desktop::hints;
use kapi_desktop::keyring::Shared;
use kapi_desktop::DesktopError;
use kapi_store::{Error as StoreError, KeyringBackend, Vault};
use std::path::PathBuf;
use std::sync::Arc;

type Keyring = Arc<dyn Fn() -> Result<Shared, DesktopError> + Send + Sync>;
type Systemctl = Arc<dyn Fn(&[&str]) -> Result<i32, ()> + Send + Sync>;

/// Directories the "looks installed" hints look into (names only, see `kapi_desktop::hints`).
#[derive(Clone, Debug)]
pub struct HintDirs {
    pub path: Vec<PathBuf>,
    pub applications: Vec<PathBuf>,
}

impl HintDirs {
    /// The running user's `PATH` and XDG application directories.
    pub fn from_environment() -> Self {
        Self {
            path: hints::path_dirs_from(std::env::var_os("PATH").as_deref()),
            applications: hints::application_dirs_from(
                std::env::var_os("XDG_DATA_HOME").as_deref(),
                std::env::var_os("HOME").as_deref(),
                std::env::var_os("XDG_DATA_DIRS").as_deref(),
            ),
        }
    }
}

pub struct SystemHost {
    /// The keyring of the wizard/repair: bounded (every call is killed after the enrollment timeout).
    keyring: Keyring,
    systemctl: Systemctl,
    /// `None`: read the environment at the moment of the question.
    hint_dirs: Option<HintDirs>,
}

impl SystemHost {
    pub fn new(keyring: Keyring, systemctl: Systemctl, hint_dirs: Option<HintDirs>) -> Self {
        Self {
            keyring,
            systemctl,
            hint_dirs,
        }
    }
}

impl DesktopHost for SystemHost {
    fn keyring_available(&self) -> bool {
        (self.keyring)().is_ok()
    }

    fn enroll_device(&self, vault: &Vault, identity: &str) -> Result<(), HostFail> {
        let backend = (self.keyring)().map_err(|_| HostFail::Unavailable)?;
        match vault.enroll_device(identity, &backend) {
            // enrolled before (by a call that timed out, or the CLI): same end state
            Ok(()) | Err(StoreError::DeviceExists) => Ok(()),
            Err(StoreError::Backend) => Err(HostFail::Unavailable),
            Err(_) => Err(HostFail::Failed),
        }
    }

    fn panel_secret_get(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<kapi_crypto::Secret<String>>, HostFail> {
        let backend = (self.keyring)().map_err(|_| HostFail::Unavailable)?;
        backend
            .get_password(service, account)
            .map_err(|_| HostFail::Unavailable)
    }

    fn panel_secret_set(&self, service: &str, account: &str, secret: &str) -> Result<(), HostFail> {
        let backend = (self.keyring)().map_err(|_| HostFail::Unavailable)?;
        backend
            .set_password(service, account, secret)
            .map_err(|_| HostFail::Unavailable)
    }

    fn panel_secret_delete(&self, service: &str, account: &str) -> Result<(), HostFail> {
        let backend = (self.keyring)().map_err(|_| HostFail::Unavailable)?;
        backend
            .delete_password(service, account)
            .map_err(|_| HostFail::Unavailable)
    }

    fn systemd_user_available(&self) -> bool {
        // exit code 0: a user manager answered; no unit is read, started or written
        (self.systemctl)(&["show-environment"]) == Ok(0)
    }

    fn installed_hints(&self) -> InstalledHints {
        let dirs = self
            .hint_dirs
            .clone()
            .unwrap_or_else(HintDirs::from_environment);
        InstalledHints {
            activitywatch: hints::seems_installed(
                &hints::ACTIVITYWATCH_BINARIES,
                &dirs.path,
                &dirs.applications,
            ),
            superproductivity: hints::seems_installed(
                &hints::SUPERPRODUCTIVITY_BINARIES,
                &dirs.path,
                &dirs.applications,
            ),
        }
    }
}
