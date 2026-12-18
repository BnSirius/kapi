//! Desktop machine host boundary ([`DesktopHost`]) and device-key enrollment/repair routes
//! (`/v1/device/key`, plus the shared enrollment core used by `POST /v1/setup/device-key`).
use crate::codes;
use crate::handlers::{ok, S};
use crate::http::{optional_object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::vault_session::blocking_ctx as blocking;
use kapi_store::{device, Vault};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// S10: upper bound of one keyring call.
pub const ENROLL_TIMEOUT: Duration = Duration::from_secs(20);

/// Why the machine could not enroll the device key. Content-free on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFail {
    /// No usable keyring (`secret-tool` missing, Secret Service off or locked).
    Unavailable,
    /// The keyring answered but the slot could not be written.
    Failed,
}

/// Fixed-vocabulary hints that a program *seems* installed (executable names on `PATH` and
/// `.desktop` file names only; data and settings directories are never looked at).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstalledHints {
    pub activitywatch: bool,
    pub superproductivity: bool,
}

/// What only the desktop machine knows. The server wires the real one (Secret Service via
/// `secret-tool`, `systemctl --user`, `PATH`); tests inject fakes.
pub trait DesktopHost: Send + Sync {
    /// A usable keyring tool seems present (cheap; no prompt).
    fn keyring_available(&self) -> bool;
    /// Adds this device's slot and stores its key in the keyring (the `kapi device enroll` of the
    /// core). Blocking; a slot that already exists counts as success. The API additionally
    /// bounds the wait ([`crate::state::DeviceConfig::enroll_timeout`]).
    fn enroll_device(&self, vault: &Vault, identity: &str) -> Result<(), HostFail>;
    /// A `systemctl --user` manager can be reached (no unit is touched).
    fn systemd_user_available(&self) -> bool;
    fn installed_hints(&self) -> InstalledHints;
    /// K36: the OS keyring item that holds this computer's VDS panel grant (`service` is the
    /// vault's `kapi:<identity>`, `account` `vds-panel:<server_device_id>`). Blocking and
    /// bounded; the item never falls back to a file. The defaults (a host without a keyring,
    /// most tests) are "unavailable".
    fn panel_secret_get(
        &self,
        _service: &str,
        _account: &str,
    ) -> Result<Option<kapi_crypto::Secret<String>>, HostFail> {
        Err(HostFail::Unavailable)
    }
    fn panel_secret_set(
        &self,
        _service: &str,
        _account: &str,
        _secret: &str,
    ) -> Result<(), HostFail> {
        Err(HostFail::Unavailable)
    }
    fn panel_secret_delete(&self, _service: &str, _account: &str) -> Result<(), HostFail> {
        Err(HostFail::Unavailable)
    }
}

/// Which keyring failure codes an enrollment route answers with.
pub(crate) struct EnrollCodes {
    pub unavailable: &'static str,
    pub timeout: &'static str,
}

/// A body that is absent, empty or `{}` (shared by body-less device-key and wizard POSTs).
pub(crate) fn no_body(ctx: &Ctx) -> Result<(), Fail> {
    match optional_object(ctx)? {
        Some(map) if !map.is_empty() => Err(Fail::field_unknown()),
        _ => Ok(()),
    }
}

/// The core-side `kapi device enroll`: this device's key into the keyring, bounded by the
/// enrollment timeout. Idempotent (an enrolled device answers `200` again). Content-free errors:
/// `409 *_KEYRING_UNAVAILABLE` (no keyring, or it refused) and `504 *_KEYRING_TIMEOUT`.
pub(crate) async fn enroll(state: S<'_>, codes: EnrollCodes) -> R {
    let Some(host) = state.cfg.device.desktop_host.clone() else {
        // no keyring backend on this machine (or the server role): same answer as a missing one
        return Err(Fail::coded(409, codes.unavailable));
    };
    let _lifecycle = state.lifecycle().await;
    let live = state.require_unlocked()?;
    let vault = Arc::clone(&state.vault);
    let task = tokio::task::spawn_blocking(move || -> Result<(), HostFail> {
        let identity = device::device_id(&live.db).map_err(|_| HostFail::Failed)?;
        let enrolled = vault
            .enrolled_devices()
            .map_err(|_| HostFail::Failed)?
            .contains(&identity);
        if enrolled {
            return Ok(());
        }
        host.enroll_device(&vault, &identity)
    });
    match tokio::time::timeout(state.cfg.device.enroll_timeout, task).await {
        Err(_) => Err(Fail::coded(504, codes.timeout)),
        Ok(Err(_)) => Err(Fail::new(500)),
        Ok(Ok(Ok(()))) => ok(&json!({"enrolled": true})),
        Ok(Ok(Err(_))) => Err(Fail::coded(409, codes.unavailable)),
    }
}

/// 7.4d repair: `POST /v1/device/key` (owner management session or admin token, vault open).
/// A vault that exists but whose device key was never stored can be opened with the password
/// (`POST /v1/panel/login`); this registers the key, so the next start opens by itself.
pub async fn repair_device_key(state: S<'_>, ctx: Arc<Ctx>) -> R {
    no_body(&ctx)?;
    blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            // a core without a desktop host (the server role, K4: no device keys) has no such route
            match state.cfg.device.desktop_host {
                Some(_) => Ok(()),
                None => Err(Fail::new(404)),
            }
        })
    })
    .await?;
    enroll(
        state,
        EnrollCodes {
            unavailable: codes::DEVICE_KEYRING_UNAVAILABLE,
            timeout: codes::DEVICE_KEYRING_TIMEOUT,
        },
    )
    .await
}

/// `GET /v1/device/key` → `{"enrolled", "keyring_available"}` (owner, vault open).
pub fn device_key_status(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let Some(host) = state.cfg.device.desktop_host.as_ref() else {
            return Err(Fail::new(404));
        };
        let identity = device::device_id(&live.db).map_err(crate::state::dbf)?;
        let enrolled = state
            .vault
            .enrolled_devices()
            .map_err(crate::state::dbf)?
            .contains(&identity);
        ok(&json!({"enrolled": enrolled, "keyring_available": host.keyring_available()}))
    })
}
