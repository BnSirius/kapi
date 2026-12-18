//! 6.9 first-run setup from the panel (server role, `kapi serve --setup`).
//!
//! The process starts without a vault key file in *setup mode*: a one-time code (160 bits) is
//! printed to the process log once; `GET /v1/setup` reports the mode and `POST /v1/setup`
//! creates the vault when the code matches. Every other `/v1/*` and `/public/*` request answers
//! `503 SETUP_REQUIRED` (see `app.rs`). Outside setup mode both routes are `404`, always: the
//! gate lives in [`AppState::setup`] and is removed for good on success, so a second request
//! (even a concurrent one) sees no setup route at all.
//!
//! Decisions (docs/SUNUCU-ROLU.md "Panelden ilk kurulum"):
//! * the code is never written to disk and only its SHA-256 is kept in memory; compared in
//!   constant time;
//! * the first [`FREE_ATTEMPTS`] wrong codes are free, every further one blocks all attempts for
//!   a growing time (5 s doubling, at most [`MAX_WAIT_SECONDS`]); after [`MAX_FAILURES`] wrong
//!   codes in total the code is void until the process restarts;
//! * the code and the password travel only over https (effective scheme) or from a direct
//!   loopback peer without forwarding headers;
//! * the vault is created atomically (`Vault::create_keys`) and left **locked**: the server
//!   role only ever opens with a freshly typed web password (K4);
//! * the recovery key is returned once in the response and is neither logged nor kept.
use crate::codes;
use crate::handlers::{ok, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::sessions::lock;
use crate::state::{clock_seconds, AppState};
use crate::vault_session::{blocking, LifecycleGuard};
use kapi_store::{device, Database, KdfParams, Vault};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// Wrong codes that carry no waiting time.
pub const FREE_ATTEMPTS: u32 = 5;
/// Total wrong codes after which the code is void until the process restarts.
pub const MAX_FAILURES: u32 = 20;
/// Upper bound of the waiting time after a wrong code (seconds).
pub const MAX_WAIT_SECONDS: f64 = 300.0;
/// First waiting time (after the [`FREE_ATTEMPTS`]th wrong code); it doubles per further one.
pub const FIRST_WAIT_SECONDS: f64 = 5.0;
/// Request body bound of `POST /v1/setup`.
pub const BODY_LIMIT: usize = 4096;

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub type SetupLog = Arc<dyn Fn(&str) + Send + Sync>;

/// What the server hands the API to run setup mode (`Config::setup`).
pub struct SetupConfig {
    /// The code as printed (any grouping/case; normalized for comparison).
    pub code: String,
    pub kdf: KdfParams,
    /// Fixed-text process log lines (never the code, the password or the recovery key).
    pub log: SetupLog,
}

/// A fresh one-time code: 160 random bits as 32 base32 letters in 8 groups of 4
/// (`ABCD-EFGH-…`), no look-alike digits (`0 1 8 9` are not in the alphabet).
pub fn generate_code() -> Option<String> {
    let mut bytes = [0u8; 20];
    getrandom::getrandom(&mut bytes).ok()?;
    let mut out = String::with_capacity(39);
    let (mut buffer, mut bits) = (0u32, 0u32);
    let mut count = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            if count > 0 && count % 4 == 0 {
                out.push('-');
            }
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
            count += 1;
        }
        buffer &= (1 << bits) - 1;
    }
    Some(out)
}

/// Upper-cases and drops the separators a human may add or omit (`-`, spaces).
fn normalize(code: &str) -> Vec<u8> {
    code.bytes()
        .filter(|b| !matches!(b, b'-' | b' ' | b'\t'))
        .map(|b| b.to_ascii_uppercase())
        .collect()
}

fn digest(code: &[u8]) -> [u8; 32] {
    Sha256::digest(code).into()
}

enum Check {
    Open,
    Voided,
    Wait(u64),
    Wrong,
}

/// The in-memory state of one setup mode (a process holds at most one).
pub struct SetupGate {
    /// The code as printed, kept in memory only so the owner-only setup socket can show it again
    /// (`kapi setup-code`); never written to disk, never logged a second time.
    code: String,
    digest: [u8; 32],
    failures: u32,
    blocked_until: f64,
    voided: bool,
    kdf: KdfParams,
    log: SetupLog,
}

impl SetupGate {
    pub fn new(config: SetupConfig) -> Self {
        Self {
            digest: digest(&normalize(&config.code)),
            code: config.code,
            failures: 0,
            blocked_until: 0.0,
            voided: false,
            kdf: config.kdf,
            log: config.log,
        }
    }

    pub fn voided(&self) -> bool {
        self.voided
    }

    /// The printed code while it is still usable, `None` once it is void.
    pub fn active_code(&self) -> Option<&str> {
        (!self.voided).then_some(self.code.as_str())
    }

    /// Compares `code` and records a failure. A correct code during a waiting period is refused
    /// like a wrong one (the wait is the brute-force limiter, it cannot depend on the guess).
    fn check(&mut self, code: &str, now: f64) -> Check {
        if self.voided {
            return Check::Voided;
        }
        if self.blocked_until > now {
            return Check::Wait(((self.blocked_until - now).ceil() as u64).max(1));
        }
        let given = digest(&normalize(code));
        if bool::from(given.ct_eq(&self.digest)) {
            return Check::Open;
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.voided = true;
            (self.log)(
                "kapi kurulum: deneme tavanı aşıldı, kurulum kodu geçersiz. Yeni kod için sunucuyu yeniden başlat.",
            );
            return Check::Voided;
        }
        if self.failures >= FREE_ATTEMPTS {
            let steps = (self.failures - FREE_ATTEMPTS).min(16);
            self.blocked_until =
                now + (FIRST_WAIT_SECONDS * f64::from(1u32 << steps)).min(MAX_WAIT_SECONDS);
        }
        Check::Wrong
    }
}

/// The `503` every non-setup route answers while setup is pending.
pub fn required() -> Fail {
    crate::first_run::required()
}

/// Code and password may cross only https or a direct loopback hop (no forwarding headers: a
/// local proxy that forwards a remote client over plain http is not "this machine").
fn secure_transport(ctx: &Ctx) -> bool {
    if ctx.scheme == "https" {
        return true;
    }
    let loopback = ctx
        .peer
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback());
    loopback
        && ![
            "x-forwarded-for",
            "x-forwarded-proto",
            "x-forwarded-host",
            "forwarded",
        ]
        .iter()
        .any(|name| ctx.headers.contains_key(*name))
}

/// `GET /v1/setup`: `{"setup_required": true, "code_active": bool}` in setup mode, else `404`.
pub fn status(state: S<'_>, _ctx: &Ctx) -> R {
    let gate = lock(&state.setup.code);
    let Some(gate) = gate.as_ref() else {
        return Err(Fail::new(404));
    };
    ok(&json!({"setup_required": true, "code_active": !gate.voided()}))
}

pub(crate) fn optional_text(body: &Map<String, Value>, key: &str) -> Result<Option<String>, Fail> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(Fail::field_type()),
    }
}

pub(crate) enum Provision {
    Exists,
    Failed,
}

/// Sync group founded during first-run setup (server role only).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GroupSeed {
    pub founder: kapi_store::sync_control::Role,
    pub folder: String,
    pub at: kapi_model::Utc,
}

/// First settings applied while the vault is created.
#[derive(Default)]
pub(crate) struct Seed<'a> {
    pub name: Option<&'a str>,
    pub zone: Option<&'a kapi_model::Zone>,
    pub group: Option<GroupSeed>,
}

/// The step of the best-effort group founding that failed (never carries key or path text).
#[derive(Clone, Copy, Debug)]
pub(crate) enum GroupStep {
    KeyCheck,
    Folder,
    Database,
}

impl GroupStep {
    fn label(self) -> &'static str {
        match self {
            Self::KeyCheck => "anahtar doğrulama",
            Self::Folder => "klasör",
            Self::Database => "veritabanı",
        }
    }
}

pub(crate) struct Provisioned {
    pub recovery: kapi_crypto::Secret<String>,
    /// `None`: no group was requested; `Some(Err(step))`: founding failed at `step`.
    pub group: Option<Result<(), GroupStep>>,
}

/// Founds the sync group while the recovery key is still in hand.
fn found_server_group(
    vault: &Vault,
    db: &Database,
    recovery: &str,
    group: &GroupSeed,
) -> Result<(), GroupStep> {
    let key = vault
        .verified_recovery_key(recovery.trim())
        .map_err(|_| GroupStep::KeyCheck)?;
    let folder =
        crate::sync_helpers::prepare_folder(&group.folder).map_err(|_| GroupStep::Folder)?;
    db.transaction(|c| crate::sync_helpers::found_group(c, &key, group.founder, &folder, group.at))
        .map_err(|_| GroupStep::Database)
}

/// Creates the key file and the database, applies the optional name and time zone, locks again.
/// Any failure after the key file exists removes what this call created (the code stays valid).
///
/// `seed.group` founds the sync group while the recovery key is still in hand, so the panel
/// never has to ask for it again. It is best effort: a failure leaves the vault created (and the
/// group absent; `POST /v1/sync/enable` with the key remains the fallback) and is reported in
/// `Provisioned::group`. The key is only used in memory and never logged.
pub(crate) fn provision(
    vault: &Arc<Vault>,
    data_dir: &Path,
    password: &str,
    kdf: KdfParams,
    ids: Option<crate::state::DeviceIdSource>,
    seed: Seed<'_>,
) -> Result<Provisioned, Provision> {
    let recovery = match vault.create_keys(password, kdf) {
        Ok(recovery) => recovery,
        Err(kapi_store::Error::KeyfileExists) => return Err(Provision::Exists),
        Err(_) => return Err(Provision::Failed),
    };
    let mut group = None;
    let prepared = (|| -> kapi_store::Result<()> {
        let path = data_dir.join("kapi.db");
        let db = match &ids {
            Some(source) => Database::open_with(Arc::clone(vault), path, &**source)?,
            None => Database::open(Arc::clone(vault), path)?,
        };
        if let Some(name) = seed.name {
            device::rename_device(&db, name)?;
        }
        if let Some(zone) = seed.zone {
            db.transaction(|c| c.put_setting_json("timezone", &json!(zone.name())))?;
        }
        if let Some(group_seed) = &seed.group {
            group = Some(found_server_group(vault, &db, &recovery, group_seed));
        }
        Ok(())
    })();
    vault.lock();
    if prepared.is_err() {
        rollback(data_dir);
        return Err(Provision::Failed);
    }
    Ok(Provisioned { recovery, group })
}

/// The only names a setup can have created; nothing else in the directory is ever touched.
const SETUP_FILES: [&str; 6] = [
    kapi_store::SETUP_MARKER_NAME,
    kapi_store::KEYFILE_NAME,
    "kapi.db",
    "kapi.db-wal",
    "kapi.db-shm",
    "kapi.db-journal",
];

/// Removes the files a failed setup created, so the next attempt starts clean. Only called after
/// `create_keys` succeeded (a pre-existing key file ends setup earlier), and only fixed names are
/// removed, so a user's `kapi.db.yedek` next to them survives.
pub(crate) fn rollback(data_dir: &Path) {
    for name in SETUP_FILES {
        let _ = std::fs::remove_file(data_dir.join(name));
    }
}

/// Input parameters for [`provision_validated`].
pub(crate) struct ProvisionInput<'a> {
    pub password: &'a str,
    pub device_name: Option<String>,
    pub timezone: Option<String>,
    pub kdf: KdfParams,
    pub group: Option<GroupSeed>,
}

/// Validates `password`, optional `device_name`, and optional `timezone`, then provisions the
/// vault under the lifecycle lock and runs `after_provision` (rolling back on `false`).
pub(crate) async fn provision_validated(
    state: &AppState,
    _lc: &LifecycleGuard<'_>,
    input: ProvisionInput<'_>,
    after_provision: impl FnOnce(&Path) -> bool + Send + 'static,
) -> Result<Result<Provisioned, Provision>, Fail> {
    if input.password.chars().count() < crate::MIN_PASSWORD {
        return Err(Fail::coded(400, codes::ACCOUNT_PASSWORD_SHORT));
    }
    let device_name = input
        .device_name
        .map(|name| device::validate_name(&name).map_err(|_| Fail::field_invalid()))
        .transpose()?;
    let zone = input
        .timezone
        .map(|name| {
            kapi_model::Zone::parse(&name).ok_or_else(|| Fail::coded(400, codes::TIMEZONE_INVALID))
        })
        .transpose()?;
    let vault = Arc::clone(&state.vault);
    let data_dir = state.cfg.data_dir.clone();
    let ids = state.cfg.device.id_source.clone();
    let password = input.password.to_owned();
    let kdf = input.kdf;
    let group = input.group;
    blocking(move || {
        let seed = Seed {
            name: device_name.as_deref(),
            zone: zone.as_ref(),
            group,
        };
        match provision(&vault, &data_dir, &password, kdf, ids, seed) {
            Ok(done) => {
                if after_provision(&data_dir) {
                    Ok(done)
                } else {
                    rollback(&data_dir);
                    Err(Provision::Failed)
                }
            }
            Err(other) => Err(other),
        }
    })
    .await
}

/// `POST /v1/setup` `{code, password, device_name?, timezone?}` → `{"recovery_key": …,
/// "sync_group": bool}` (`sync_group`: the server role founded the sync group right away).
pub async fn create(state: S<'_>, ctx: Arc<Ctx>) -> R {
    if !state.setup_active() {
        return Err(Fail::new(404));
    }
    let body = object(&ctx, &["code", "password", "device_name", "timezone"])?;
    let code = req_str(&body, "code")?;
    let password = req_str(&body, "password")?;
    let device_name = optional_text(&body, "device_name")?;
    let timezone = optional_text(&body, "timezone")?;
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    if !secure_transport(&ctx) {
        return Err(Fail::coded_text(
            403,
            codes::SETUP_INSECURE_TRANSPORT,
            "Kurulum yalnız HTTPS ile ya da bu makineden (loopback) yapılabilir.",
        ));
    }
    // One setup at a time; the loser of a race finds the gate gone and answers 404.
    let lc = state.lifecycle().await;
    let now = clock_seconds(&state.cfg.clock);
    let kdf = {
        let mut guard = lock(&state.setup.code);
        let Some(gate) = guard.as_mut() else {
            return Err(Fail::new(404));
        };
        match gate.check(&code, now) {
            Check::Open => gate.kdf,
            Check::Wrong => {
                return Err(Fail::coded_text(
                    403,
                    codes::SETUP_CODE_WRONG,
                    "Kurulum kodu yanlış.",
                ))
            }
            Check::Voided => {
                return Err(Fail::coded_text(
                    403,
                    codes::SETUP_CODE_VOID,
                    "Kurulum kodu geçersiz; sunucuyu yeniden başlatıp yeni kodu günlükten al.",
                ))
            }
            Check::Wait(seconds) => {
                return Err(Fail::with(429, "retry-after", seconds.to_string()))
            }
        }
    };
    // The code is right: input mistakes from here on cost no attempt.
    let group = state
        .cfg
        .role()
        .setup_group(state.cfg.sync.server_sync_folder.clone(), state.clock());
    let made = provision_validated(
        state,
        &lc,
        ProvisionInput {
            password: &password,
            device_name,
            timezone,
            kdf,
            group,
        },
        |_| true,
    )
    .await?;
    let log = lock(&state.setup.code)
        .as_ref()
        .map(|gate| Arc::clone(&gate.log));
    match made {
        Ok(done) => {
            // From here on the route does not exist any more.
            *lock(&state.setup.code) = None;
            if let Some(log) = log {
                log("kapi kurulum: kasa oluşturuldu; sunucu kilitli, panelden parolayla aç.");
                if let Some(Err(step)) = done.group {
                    log(&format!(
                        "kapi kurulum: senkron grubu kurulamadı ({} adımı); panelden etkinleştirilebilir.",
                        step.label()
                    ));
                }
            }
            let mut reply = json!({"recovery_key": done.recovery.as_str()});
            if let Some(result) = done.group {
                reply["sync_group"] = json!(result.is_ok());
            }
            ok(&reply)
        }
        Err(Provision::Exists) => {
            // Someone (the `init` command) created the vault meanwhile: setup is over.
            *lock(&state.setup.code) = None;
            Err(Fail::coded_text(
                409,
                codes::SETUP_FAILED,
                "Kasa zaten oluşturulmuş; kurulum yapılamaz.",
            ))
        }
        Err(Provision::Failed) => Err(Fail::coded_text(
            500,
            codes::SETUP_FAILED,
            "Kurulum tamamlanamadı; sunucu günlüğünü ve veri dizini izinlerini kontrol et.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(code: &str) -> SetupGate {
        SetupGate::new(SetupConfig {
            code: code.to_owned(),
            kdf: KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
            log: Arc::new(|_| {}),
        })
    }

    #[test]
    fn code_has_160_bits_in_eight_groups_and_is_fresh() {
        let a = generate_code().unwrap();
        let b = generate_code().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 39);
        let groups: Vec<&str> = a.split('-').collect();
        assert_eq!(groups.len(), 8);
        assert!(groups.iter().all(|g| g.len() == 4));
        assert!(a.bytes().all(|c| c == b'-' || ALPHABET.contains(&c)));
    }

    #[test]
    fn comparison_ignores_case_and_separators_only() {
        let mut g = gate("ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23-4567");
        assert!(matches!(
            g.check("abcdefghijklmnopqrstuvwxyz234567", 0.0),
            Check::Open
        ));
        assert!(matches!(g.check("ABCD EFGH", 0.0), Check::Wrong));
    }

    #[test]
    fn wait_grows_and_the_ceiling_voids_the_code() {
        let mut now = 0.0;
        let mut g = gate("ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23-4567");
        for _ in 0..FREE_ATTEMPTS {
            assert!(matches!(g.check("X", now), Check::Wrong));
        }
        // the 5th failure starts a 5 s wait; the correct code is refused during it too
        assert!(matches!(g.check("X", now + 1.0), Check::Wait(4)));
        assert!(matches!(
            g.check("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", now + 1.0),
            Check::Wait(_)
        ));
        now += 6.0;
        assert!(matches!(g.check("X", now), Check::Wrong));
        // the 6th failure waits 10 s
        assert!(matches!(g.check("X", now + 1.0), Check::Wait(9)));
        for _ in 0..40 {
            now += 400.0;
            if g.voided() {
                break;
            }
            let _ = g.check("X", now);
        }
        assert!(g.voided());
        assert!(matches!(
            g.check("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", now + 1000.0),
            Check::Voided
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn provision_validated_validates_inputs_and_rolls_back_on_hook_failure() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::pending(dir.path()).unwrap();
        let state = AppState::new(vault, crate::state::Config::new(dir.path()));
        let kdf = KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        {
            let lc = state.lifecycle().await;
            let short = provision_validated(
                &state,
                &lc,
                ProvisionInput {
                    password: "short",
                    device_name: None,
                    timezone: None,
                    kdf,
                    group: None,
                },
                |_| true,
            )
            .await
            .err()
            .expect("short password fails");
            assert_eq!(short.code, Some(codes::ACCOUNT_PASSWORD_SHORT));

            let bad_tz = provision_validated(
                &state,
                &lc,
                ProvisionInput {
                    password: "sentetik-parola-1234",
                    device_name: None,
                    timezone: Some("Invalid/Zone".into()),
                    kdf,
                    group: None,
                },
                |_| true,
            )
            .await
            .err()
            .expect("invalid timezone fails");
            assert_eq!(bad_tz.code, Some(codes::TIMEZONE_INVALID));

            let bad_name = provision_validated(
                &state,
                &lc,
                ProvisionInput {
                    password: "sentetik-parola-1234",
                    device_name: Some("   ".into()),
                    timezone: None,
                    kdf,
                    group: None,
                },
                |_| true,
            )
            .await
            .err()
            .expect("invalid device name fails");
            assert_eq!(bad_name.status, 400);

            let rolled_back = provision_validated(
                &state,
                &lc,
                ProvisionInput {
                    password: "sentetik-parola-1234",
                    device_name: Some("Masaustu".into()),
                    timezone: Some("UTC".into()),
                    kdf,
                    group: None,
                },
                |_| false,
            )
            .await
            .unwrap();
            assert!(matches!(rolled_back, Err(Provision::Failed)));
            assert!(!dir.path().join(kapi_store::KEYFILE_NAME).exists());
            assert!(!dir.path().join("kapi.db").exists());
        }
        state.shutdown().await;
    }
}
