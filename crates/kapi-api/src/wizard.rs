//! 7.4a the desktop first-run wizard (`kapi serve --setup-app`, docs/ILK-ACILIS.md).
//!
//! Unlike the server role's coded setup ([`crate::setup`], `kapi serve --setup`), the desktop
//! wizard has **no code**: the shell obtains a single-use *setup session* with the local control
//! credential (`POST /v1/app/setup-login`, see `webapp.rs`), and every wizard route answers
//! `401` without that session. The vault stays **open** while the wizard runs, so the device key
//! can be enrolled and the sources bound with the existing source/media/settings routes (the
//! setup session reaches only the routes marked `setup_session: true` in `app::TABLE`).
//!
//! Phases ([`Phase`], derived from "does the key file exist" and "is the vault locked"):
//!
//! * `Fresh`: no vault yet. `POST /v1/setup {password, …}` creates it and opens it.
//! * `Resume`: the key file exists and the wizard marker (`kurulum-bitmedi`) too, but the vault
//!   is locked (window closed, then the core restarted; or the user locked it). The password is
//!   asked again (`POST /v1/setup/resume`); a recovery key that was never acknowledged is
//!   replaced by a new one (the core keeps no key, S3 b).
//! * `Wizard`: the vault is open; device key, sources and checks are done.
//!
//! `POST /v1/setup/finish` removes the marker, ends the wizard for good (every `/v1/setup*`
//! route is `404` again) and notifies [`crate::state::AppState::setup_done`]; the server then
//! exits and the shell starts the normal service.
//!
//! Secrets: the password lives only in the request that carries it; the recovery key is in
//! exactly one response (`create`, or `resume`/`account/recovery-key` when it had to be
//! replaced) and is neither logged nor kept; log lines are fixed text.
use crate::codes;
use crate::device_key::{enroll, no_body, EnrollCodes};
use crate::first_run::Stage;
use crate::handlers::{ok, S};
use crate::http::{object, optional_object, req_str, Ctx, Fail, R};
use crate::sessions::lock;
use crate::setup::{
    optional_text, provision_validated, rollback, Provision, ProvisionInput, SetupLog,
};
use crate::state::{dbf, AppState};
use crate::vault_access::precheck_and_unlock;
use crate::vault_session::blocking as run_blocking;
use crate::webapp::setup_auth;
use kapi_store::{device, KdfParams};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;

/// Vault setting that remembers how far the wizard got (only to continue after a restart).
pub const WIZARD_KEY: &str = "setup.wizard";
/// Wizard steps in screen order (`PUT /v1/setup/wizard` accepts exactly these names).
pub const STEPS: [&str; 8] = [
    "welcome",
    "environment",
    "password",
    "recovery",
    "device_key",
    "sources",
    "checks",
    "finish",
];
/// Steps the user may skip (and the wizard remembers as skipped).
pub const SKIPPABLE: [&str; 3] = ["device_key", "sources", "checks"];
/// Body bound of `POST /v1/setup/resume` and `POST /v1/setup` (password).
pub const BODY_LIMIT: usize = 4096;

/// What the server hands the API to run the wizard (`SetupMode::App`).
pub struct AppSetupConfig {
    pub kdf: KdfParams,
    /// Fixed-text process log lines (never a password, a key or a code).
    pub log: SetupLog,
    /// The key file exists already (an interrupted wizard: [`Phase::Resume`]).
    pub keys_exist: bool,
}

/// The in-memory state of one wizard (a process holds at most one).
pub struct AppSetup {
    pub(crate) kdf: KdfParams,
    pub(crate) log: SetupLog,
    pub(crate) keys: bool,
}

impl AppSetup {
    pub fn new(config: AppSetupConfig) -> Self {
        Self {
            kdf: config.kdf,
            log: config.log,
            keys: config.keys_exist,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Fresh,
    Resume,
    Wizard,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Resume => "resume",
            Self::Wizard => "wizard",
        }
    }
}

fn stage_error() -> Fail {
    Fail::coded_text(
        409,
        codes::SETUP_STAGE,
        "Bu adım kurulumun şu aşamasında yapılamaz.",
    )
}

/// `GET /v1/setup` while the wizard is active: no secrets, no session needed.
pub fn status(state: S<'_>, _ctx: &Ctx) -> R {
    let Some(stage) = state.first_run().app_stage_name() else {
        return Err(Fail::new(404));
    };
    ok(&json!({
        "setup_required": true,
        "code_active": false,
        "mode": "app",
        "stage": stage,
    }))
}

fn wizard_marker(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join(kapi_store::SETUP_MARKER_NAME)
}

fn write_marker(data_dir: &std::path::Path) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(wizard_marker(data_dir))?;
    file.flush()
}

fn log_line(state: &AppState, line: &str) {
    if let Some(app) = lock(&state.setup.app).as_ref() {
        (app.log)(line);
    }
}

/// `POST /v1/setup {password, device_name?, timezone?}` → `{"recovery_key"}`: creates the vault
/// and leaves it open (wizard phase). Needs the setup session; there is no code field.
pub async fn create(state: S<'_>, ctx: Arc<Ctx>) -> R {
    setup_auth(state, &ctx)?;
    let body = object(&ctx, &["password", "device_name", "timezone"])?;
    let password = req_str(&body, "password")?;
    let device_name = optional_text(&body, "device_name")?;
    let timezone = optional_text(&body, "timezone")?;
    // One setup at a time; the loser of a race finds the phase changed and answers 404.
    let lc = state.lifecycle().await;
    let kdf = {
        let guard = lock(&state.setup.app);
        match guard.as_ref() {
            Some(app) if !app.keys => app.kdf,
            _ => return Err(Fail::new(404)),
        }
    };
    let made = provision_validated(
        state,
        &lc,
        ProvisionInput {
            password: &password,
            device_name,
            timezone,
            kdf,
            group: None,
        },
        |data_dir| write_marker(data_dir).is_ok(),
    )
    .await?;
    let recovery = match made {
        Ok(done) => done.recovery,
        Err(Provision::Exists) => {
            // Someone (`kapi init`) created the vault meanwhile: the wizard is over.
            *lock(&state.setup.app) = None;
            return Err(Fail::coded_text(
                409,
                codes::SETUP_FAILED,
                "Kasa zaten oluşturulmuş; kurulum yapılamaz.",
            ));
        }
        Err(Provision::Failed) => {
            return Err(Fail::coded_text(
                500,
                codes::SETUP_FAILED,
                "Kurulum tamamlanamadı; veri dizini izinlerini kontrol et.",
            ))
        }
    };
    // The vault stays open for the rest of the wizard (the password lives only until here).
    if lc.unlock(&password).await.is_err() {
        rollback(&state.cfg.data_dir);
        return Err(Fail::coded_text(
            500,
            codes::SETUP_FAILED,
            "Kurulum tamamlanamadı; veri dizini izinlerini kontrol et.",
        ));
    }
    if let Some(app) = lock(&state.setup.app).as_mut() {
        app.keys = true;
    }
    log_line(state, "kapi kurulum: kasa oluşturuldu; sihirbaz sürüyor.");
    ok(&json!({"recovery_key": recovery.as_str()}))
}

fn wizard_value(live: &crate::state::Live) -> Result<Value, Fail> {
    let stored = live.db.read(|c| c.setting_json(WIZARD_KEY)).map_err(dbf)?;
    let mut value = match stored {
        Some(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    };
    let object = value.as_object_mut().ok_or_else(|| Fail::new(500))?;
    object.entry("step").or_insert_with(|| json!("recovery"));
    object.entry("recovery_ack").or_insert_with(|| json!(false));
    object.entry("skipped").or_insert_with(|| json!([]));
    Ok(value)
}

/// `POST /v1/setup/resume {password}` → `{"recovery_key": string|null}`: opens the vault of an
/// interrupted wizard. The recovery key is non-null exactly when the old one was never
/// acknowledged (it is replaced; the earlier, never-seen key stops working).
pub async fn resume(state: S<'_>, ctx: Arc<Ctx>) -> R {
    setup_auth(state, &ctx)?;
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    let lc = state.lifecycle().await;
    if state.first_run() != Stage::AppResume {
        return Err(stage_error());
    }
    precheck_and_unlock(state, &lc, &ctx.peer, &password).await?;
    let worker = Arc::clone(state);
    let key = run_blocking(move || -> Result<Option<String>, Fail> {
        let live = worker.require_unlocked()?;
        let wizard = wizard_value(&live)?;
        if wizard["recovery_ack"] == json!(true) {
            return Ok(None);
        }
        let key = kapi_store::sync_control::rotate_recovery_key(&live.db, &worker.vault, &password)
            .map_err(dbf)?;
        Ok(Some(key.as_str().to_owned()))
    })
    .await??;
    log_line(state, "kapi kurulum: kasa açıldı; sihirbaz sürüyor.");
    ok(&json!({"recovery_key": key}))
}

/// `GET /v1/setup/environment` → what the machine offers (fixed booleans only: no host name,
/// version, path or bucket name).
pub fn environment(state: S<'_>, ctx: &Ctx) -> R {
    setup_auth(state, ctx)?;
    let host = state.cfg.device.desktop_host.as_ref();
    let hints = host.map(|h| h.installed_hints()).unwrap_or_default();
    ok(&json!({
        "keyring": {"available": host.is_some_and(|h| h.keyring_available())},
        "systemd_user": {"available": host.is_some_and(|h| h.systemd_user_available())},
        "activitywatch": {"installed_hint": hints.activitywatch},
        "superproductivity": {"installed_hint": hints.superproductivity},
    }))
}

/// `POST /v1/setup/device-key` (setup session, vault open).
pub async fn device_key(state: S<'_>, ctx: Arc<Ctx>) -> R {
    setup_auth(state, &ctx)?;
    no_body(&ctx)?;
    require_wizard(state)?;
    enroll(
        state,
        EnrollCodes {
            unavailable: codes::SETUP_KEYRING_UNAVAILABLE,
            timeout: codes::SETUP_KEYRING_TIMEOUT,
        },
    )
    .await
}

/// `GET /v1/setup/wizard` → `{"step", "recovery_ack", "skipped"}`.
pub fn wizard_get(state: S<'_>, ctx: &Ctx) -> R {
    setup_auth(state, ctx)?;
    state.with_state(|| {
        require_wizard(state)?;
        let live = state.require_unlocked()?;
        ok(&wizard_value(&live)?)
    })
}

fn require_wizard(state: &AppState) -> Result<(), Fail> {
    if state.first_run() == Stage::AppWizard {
        Ok(())
    } else {
        Err(stage_error())
    }
}

/// `PUT /v1/setup/wizard {step?, recovery_ack?, skipped?}`: remembers the progress. `step` and
/// `skipped` come from a fixed vocabulary; `recovery_ack` can only be switched on.
pub fn wizard_put(state: S<'_>, ctx: &Ctx) -> R {
    setup_auth(state, ctx)?;
    let body = object(ctx, &["step", "recovery_ack", "skipped"])?;
    state.with_state(|| {
        require_wizard(state)?;
        let live = state.require_unlocked()?;
        let mut value = wizard_value(&live)?;
        let current = value.as_object_mut().ok_or_else(|| Fail::new(500))?;
        if let Some(step) = body.get("step") {
            let step = step.as_str().ok_or_else(Fail::field_type)?;
            if !STEPS.contains(&step) {
                return Err(Fail::field_invalid());
            }
            current.insert("step".into(), json!(step));
        }
        if let Some(ack) = body.get("recovery_ack") {
            match ack {
                Value::Bool(true) => {
                    current.insert("recovery_ack".into(), json!(true));
                }
                Value::Bool(false) => return Err(Fail::field_invalid()),
                _ => return Err(Fail::field_type()),
            }
        }
        if let Some(skipped) = body.get("skipped") {
            let list = skipped.as_array().ok_or_else(Fail::field_type)?;
            let mut names: Vec<&str> = Vec::new();
            for item in list {
                let name = item.as_str().ok_or_else(Fail::field_type)?;
                if !SKIPPABLE.contains(&name) {
                    return Err(Fail::field_invalid());
                }
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            current.insert("skipped".into(), json!(names));
        }
        let stored = Value::Object(current.clone());
        live.db
            .transaction(|c| c.put_setting_json(WIZARD_KEY, &stored))
            .map_err(dbf)?;
        ok(&stored)
    })
}

/// `POST /v1/setup/finish {ack_no_device_key?}`: ends the wizard. Without an enrolled device
/// key the caller must acknowledge the choice (`409 SETUP_NEEDS_DEVICE_KEY_ACK`, S5 b).
pub async fn finish(state: S<'_>, ctx: Arc<Ctx>) -> R {
    setup_auth(state, &ctx)?;
    let body = optional_object(&ctx)?.unwrap_or_default();
    if body.keys().any(|k| k != "ack_no_device_key") {
        return Err(Fail::field_unknown());
    }
    let ack = match body.get("ack_no_device_key") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(Fail::field_type()),
    };
    let _lifecycle = state.lifecycle().await;
    require_wizard(state)?;
    let live = state.require_unlocked()?;
    let vault = Arc::clone(&state.vault);
    let data_dir = state.cfg.data_dir.clone();
    let done = run_blocking(move || -> Result<bool, Fail> {
        let identity = device::device_id(&live.db).map_err(dbf)?;
        let enrolled = vault.enrolled_devices().map_err(dbf)?.contains(&identity);
        if !enrolled && !ack {
            return Err(Fail::coded_text(
                409,
                codes::SETUP_NEEDS_DEVICE_KEY_ACK,
                "Cihaz anahtarı kayıtlı değil; parolayla devam etmeyi onayla.",
            ));
        }
        live.db
            .transaction(|c| c.delete_setting(WIZARD_KEY))
            .map_err(dbf)?;
        match std::fs::remove_file(wizard_marker(&data_dir)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(Fail::coded_text(
                    500,
                    codes::SETUP_FAILED,
                    "Kurulum tamamlanamadı; veri dizini izinlerini kontrol et.",
                ))
            }
        }
        Ok(enrolled)
    })
    .await??;
    log_line(state, "kapi kurulum: tamamlandı; çekirdek kapanıyor.");
    // From here on no wizard route exists and no setup session is valid.
    *lock(&state.setup.app) = None;
    state.webapp.clear();
    state.setup.done.notify_one();
    ok(&json!({"finished": true, "device_key": done}))
}
