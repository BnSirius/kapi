//! Rate-limited vault password verification and unlock operations built on [`LifecycleGuard`].
use crate::http::Fail;
use crate::state::{AppState, OpenFail};
use crate::vault_session::{blocking, LifecycleGuard};
use kapi_store::Vault;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

/// Checks the panel rate limiter, runs one password/unlock attempt, maps non-password failures to
/// their fixed HTTP status (`409`/`503`), and records password failures before returning `401`.
async fn rate_limited_open<Fut>(
    state: &Arc<AppState>,
    peer: &str,
    attempt: impl FnOnce() -> Fut,
) -> Result<(), Fail>
where
    Fut: Future<Output = Result<(), OpenFail>>,
{
    state.panel.check_limit(peer)?;
    if let Err(reason) = attempt().await {
        if let Some(fail) = reason.fail() {
            return Err(fail);
        }
        state.panel.record_failure(peer);
        return Err(Fail::new(401));
    }
    Ok(())
}

async fn verify_against_open_vault(state: &Arc<AppState>, password: &str) -> Result<(), OpenFail> {
    let vault = Arc::clone(&state.vault);
    let typed = password.to_owned();
    let good = blocking(move || vault.verify_password(&typed))
        .await
        .unwrap_or(false);
    if good {
        Ok(())
    } else {
        Err(OpenFail::Password)
    }
}

/// Verifies `password` against the key file with a short-lived handle, so a typo never touches
/// the running vault or ends the setup session.
fn password_matches(data_dir: &Path, password: &str) -> Result<(), OpenFail> {
    let Ok(vault) = Vault::open(data_dir) else {
        return Err(OpenFail::Storage);
    };
    let result = match vault.unlock(password) {
        Ok(()) => Ok(()),
        Err(kapi_store::Error::Unlock) => Err(OpenFail::Password),
        Err(kapi_store::Error::KeyfileFormat) => Err(OpenFail::KeyfileFormat),
        Err(_) => Err(OpenFail::Storage),
    };
    vault.lock();
    result
}

/// Verifies `password` against the currently open vault under the rate limiter (never unlocks).
pub(crate) async fn verify_password(
    state: &Arc<AppState>,
    _lc: &LifecycleGuard<'_>,
    peer: &str,
    password: &str,
) -> Result<(), Fail> {
    rate_limited_open(state, peer, || verify_against_open_vault(state, password)).await
}

/// Unlocks the vault when locked, or verifies `password` against the open vault when already
/// unlocked (same answers either way, so `204` is never an unauthenticated lock-state oracle).
pub(crate) async fn verify_or_unlock(
    state: &Arc<AppState>,
    lc: &LifecycleGuard<'_>,
    peer: &str,
    password: &str,
) -> Result<(), Fail> {
    rate_limited_open(state, peer, || async {
        if state.locked() {
            lc.unlock(password).await
        } else {
            verify_against_open_vault(state, password).await
        }
    })
    .await
}

/// Prechecks `password` using a short-lived [`Vault::open`] handle before unlocking the running
/// vault (used by wizard resume so a wrong password never alters the active vault state).
pub(crate) async fn precheck_and_unlock(
    state: &Arc<AppState>,
    lc: &LifecycleGuard<'_>,
    peer: &str,
    password: &str,
) -> Result<(), Fail> {
    rate_limited_open(state, peer, || async {
        let data_dir = state.cfg.data_dir.clone();
        let typed = password.to_owned();
        let checked = blocking(move || password_matches(&data_dir, &typed))
            .await
            .unwrap_or(Err(OpenFail::Storage));
        checked?;
        lc.unlock(password).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Config;
    use kapi_store::KdfParams;

    const TEST_KDF: KdfParams = KdfParams {
        opslimit: 1,
        memlimit: 8192,
    };
    const PASS: &str = "sentetik-parola-1234";

    #[tokio::test(flavor = "multi_thread")]
    async fn verify_or_unlock_and_verify_password_enforce_rate_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(dir.path(), PASS, TEST_KDF).unwrap();
        vault.lock();
        let state = AppState::new(vault, Config::new(dir.path()));

        {
            let lc = state.lifecycle().await;
            let err = verify_or_unlock(&state, &lc, "127.0.0.1", "wrong-password")
                .await
                .unwrap_err();
            assert_eq!(err.status, 401);
            assert!(state.locked());

            verify_or_unlock(&state, &lc, "127.0.0.1", PASS)
                .await
                .unwrap();
            assert!(!state.locked());

            verify_password(&state, &lc, "127.0.0.1", PASS)
                .await
                .unwrap();
            let bad = verify_password(&state, &lc, "127.0.0.1", "wrong-password")
                .await
                .unwrap_err();
            assert_eq!(bad.status, 401);
        }

        state.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn precheck_and_unlock_checks_short_lived_handle_before_unlocking() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(dir.path(), PASS, TEST_KDF).unwrap();
        vault.lock();
        let state = AppState::new(vault, Config::new(dir.path()));

        {
            let lc = state.lifecycle().await;
            let err = precheck_and_unlock(&state, &lc, "127.0.0.1", "wrong-password")
                .await
                .unwrap_err();
            assert_eq!(err.status, 401);
            assert!(state.locked());

            precheck_and_unlock(&state, &lc, "127.0.0.1", PASS)
                .await
                .unwrap();
            assert!(!state.locked());
        }

        state.shutdown().await;
    }
}
