//! Administrative CLI executors: `init`, `token`, `device` and `autostart`.
use crate::cli_parse::{AutostartAction, DeviceAction, TokenAction};
use crate::{open, prompt_secret, CliError, Desktop, Env, Outcome, GENERIC, MIN_PASSWORD};
use kapi_desktop::autostart::{self, Autostart, LoginService};
use kapi_desktop::DesktopError;
use kapi_model::Utc;
use kapi_store::tokens::TokenStore;
use kapi_store::{Database, Vault};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) const HELP: &str = "\
kapi — yerel, şifreli kişisel veri kasası

Kullanım:
  kapi <komut> [seçenekler]
  kapi --version
  kapi --help | -h

Komutlar:
  init --data-dir D                  Yeni şifreli kasa oluştur
  serve [seçenekler]                 Sunucuyu başlat (--data-dir, --host, --port, --role,
                                     --panel-dir, --config, --allowed-host, --trusted-proxy,
                                     --public-cors-origin, --max-connections, --setup,
                                     --setup-app, --unlock-with-device, --no-tray,
                                     --exit-on-stdin-eof, --demo, --seed)
  token create|list|revoke           Erişim belirteçlerini yönet (--data-dir, --name, --scope)
  device enroll|revoke|status        Cihaz anahtarı kilidini yönet (--data-dir)
  autostart enable|disable|status    systemd kullanıcı servisini yönet (--data-dir, --port)
  sync <alt-komut>                   Cihazlar arası eşitlemeyi yönet (--data-dir,
                                     status|enable|disable|invite|join|join-confirm|
                                     join-finish|approve|reject|finalize|revoke|capsule|
                                     capsule-install|push-target|push-clear|
                                     migrate-to-server|leave|leave-approve|history-grant)
  password --data-dir D              Kasa parolasını değiştir
  recovery-key rotate --data-dir D   Kurtarma anahtarını yenile
  unlock --data-dir D                Kurtarma anahtarıyla kasayı aç ve parolayı sıfırla
  setup-code --data-dir D            İlk kurulum kodunu üret
  doctor [--data-dir D] [--json]     Kurulumu çevrimdışı denetle
  export --data-dir D                Kasa verisini dışa aktar (--format, --kind, --start,
                                     --end, --out)
  query --data-dir D --kind K        Görünüme bağlı salt-okunur JSONL sorgusu (--view, --type,
                                     --start, --end, --limit)
  mcp [seçenekler]                   Görünüme bağlı salt-okunur stdio MCP sunucusu (--url,
                                     --token-env, --token-file)
  import --data-dir D                Geçmiş dışa aktarım dosyasını içe aktar (--format,
                                     --input, --dry-run, --json)
  update check|apply                 Güncellemeleri denetle veya uygula (--data-dir, --config)
  game-wrap --game AD [seçenekler] -- <komut> [arg...]
                                     Harici oyun komutunu sarıp oturum ve anlık durum gönder
                                     (--platform, --url, --token-env, --token-file,
                                     --min-seconds, --dry-run)
";

pub(crate) fn init(data_dir: &Path, env: &mut Env) -> Outcome {
    // Refuse before prompting and before generating any fresh key material.
    if data_dir.exists()
        && std::fs::read_dir(data_dir).is_ok_and(|mut entries| entries.next().is_some())
    {
        return Err(CliError::new(
            "Bu dizin boş değil; burada zaten bir kasa olabilir.",
        ));
    }
    let password = prompt_secret(env, "Parola: ");
    if password.chars().count() < MIN_PASSWORD {
        return Err(CliError(format!(
            "Parola en az {MIN_PASSWORD} karakter olmalı."
        )));
    }
    let confirm = prompt_secret(env, "Parola (tekrar): ");
    if *password != *confirm {
        return Err(CliError::new("Parolalar eşleşmiyor."));
    }
    let generic = |_| CliError::new(GENERIC);
    let (vault, recovery) = Vault::create(data_dir, &password, env.kdf).map_err(generic)?;
    let opened = Database::open(Arc::clone(&vault), data_dir.join("kapi.db"));
    vault.lock();
    opened.map_err(generic)?;
    let _ = writeln!(env.out, "Kurtarma anahtarı (yalnız bir kez gösterilir):");
    let _ = writeln!(env.out, "{}", *recovery);
    let _ = writeln!(
        env.out,
        "UYARI: Bu anahtarı güvenli bir yerde sakla. Parola ve anahtar kaybolursa veri kurtarılamaz."
    );
    Ok(())
}

/// The reference `str(datetime)` of an aware UTC value: a space instead of `T`.
fn reference_str(time: Utc) -> String {
    time.isoformat().replacen('T', " ", 1)
}

pub(crate) fn token(action: &TokenAction, data_dir: &Path, env: &mut Env) -> Outcome {
    let opened = open(data_dir, env)?;
    let store = TokenStore::new(&opened.db);
    match action {
        TokenAction::Create { name, scopes } => {
            let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
            let plaintext =
                Zeroizing::new(store.create_token(name, &scopes, "owner").map_err(|_| {
                    CliError::new("Token oluşturulamadı: bu ad kullanımda olabilir.")
                })?);
            let _ = writeln!(env.out, "Token (yalnız bir kez gösterilir):");
            let _ = writeln!(env.out, "{}", plaintext.as_str());
        }
        TokenAction::List => {
            let rows = store.list_tokens().map_err(|_| CliError::new(GENERIC))?;
            let text = |value: &str| Value::String(value.to_owned()).to_string();
            let optional = |time: Option<Utc>| {
                time.map_or_else(|| "null".to_owned(), |t| text(&reference_str(t)))
            };
            // `json.dumps(rows, ensure_ascii=False, default=str)`: the reference key order and separators.
            let items: Vec<String> = rows
                .iter()
                .map(|t| {
                    let scopes: Vec<String> = t.scopes.iter().map(|s| text(s)).collect();
                    format!(
                        "{{\"id\": {}, \"name\": {}, \"scopes\": [{}], \"view\": {}, \"created_at\": {}, \"last_used_at\": {}, \"revoked_at\": {}}}",
                        text(&t.id),
                        text(&t.name),
                        scopes.join(", "),
                        text(&t.view),
                        text(&reference_str(t.created_at)),
                        optional(t.last_used_at),
                        optional(t.revoked_at)
                    )
                })
                .collect();
            let _ = writeln!(env.out, "[{}]", items.join(", "));
        }
        TokenAction::Revoke(name) => {
            if !store
                .revoke_token(name)
                .map_err(|_| CliError::new(GENERIC))?
            {
                return Err(CliError::new("Token bulunamadı veya zaten iptal edilmiş."));
            }
            let _ = writeln!(env.out, "Token iptal edildi.");
        }
    }
    Ok(())
}

const KEYRING_UNAVAILABLE: &str = "Secret Service anahtar zinciri kullanılamıyor. gnome-keyring veya KWallet Secret Service desteğini ve masaüstü oturumunu kontrol et.";

/// The reference `_device_command`: this device's slot and its keyring item.
pub(crate) fn device(
    action: &DeviceAction,
    data_dir: &Path,
    env: &mut Env,
    desktop: &Desktop,
) -> Outcome {
    let opened = open(data_dir, env)?;
    let identity = kapi_store::device::device_id(&opened.db).map_err(|_| CliError::new(GENERIC))?;
    let enrolled = opened
        .vault
        .enrolled_devices()
        .map_err(|_| CliError::new(GENERIC))?
        .contains(&identity);
    let backend = || (desktop.keyring)().map_err(|_| CliError::new(KEYRING_UNAVAILABLE));
    match action {
        DeviceAction::Status => {
            let _ = writeln!(
                env.out,
                "Bu cihaz: {}.",
                if enrolled {
                    "kayıtlı"
                } else {
                    "kayıtlı değil"
                }
            );
        }
        DeviceAction::Enroll => {
            if enrolled {
                return Err(CliError::new(
                    "Bu cihaz zaten kayıtlı; yenilemek için önce `kapi device revoke` çalıştır.",
                ));
            }
            let backend = backend()?;
            opened.vault.enroll_device(&identity, &backend).map_err(|_| {
                CliError::new("Cihaz kaydedilemedi. Secret Service anahtar zincirinin açık ve yazılabilir olduğunu kontrol et.")
            })?;
            let _ = writeln!(
                env.out,
                "Bu cihaz kaydedildi; cihaz anahtarı Secret Service anahtar zincirinde saklandı."
            );
        }
        DeviceAction::Revoke => {
            // Commit the revocation first: a keyring failure cannot restore access.
            opened
                .vault
                .revoke_device(&identity, None)
                .map_err(|_| CliError::new(GENERIC))?;
            let failed = || {
                CliError::new("Cihaz yuvası iptal edildi; anahtar zinciri girdisi silinemedi. Anahtar zincirini açıp `kapi device revoke` komutunu tekrar çalıştır.")
            };
            let backend = backend().map_err(|_| failed())?;
            opened
                .vault
                .revoke_device(&identity, Some(&backend))
                .map_err(|_| failed())?;
            let _ = writeln!(env.out, "Bu cihazın yuvası iptal edildi.");
        }
    }
    Ok(())
}

/// The reference `kapi autostart enable|disable|status` (systemd user unit, no vault access).
pub(crate) fn autostart_command(
    action: &AutostartAction,
    port: Option<&str>,
    data_dir: &Path,
    env: &mut Env,
    desktop: &Desktop,
) -> Outcome {
    let port = port
        .map_or(Some(8765), |p| p.parse::<u16>().ok().filter(|p| *p >= 1))
        .ok_or_else(|| CliError::new("Port 1 ile 65535 arasında olmalı."))?;
    let fixed = |e: DesktopError| CliError::new(e.0);
    let config = match &desktop.config_home {
        Some(home) => home.clone(),
        None => autostart::config_home().map_err(fixed)?,
    };
    let runner = Arc::clone(&desktop.systemctl);
    // a package-installed unit is enabled as it is, never shadowed by a user unit (7.5a)
    let service = if desktop.config_home.is_some() {
        Autostart::new(&config, Box::new(move |args| runner(args)))
    } else {
        Autostart::for_session(&config, Box::new(move |args| runner(args)))
    };
    match action {
        AutostartAction::Enable => {
            let executable = desktop.executable.as_deref().ok_or_else(|| {
                CliError::new(
                    "kapi çalıştırılabilir dosyası bulunamadı; kurulu `kapi` komutunu kullan.",
                )
            })?;
            service
                .enable(data_dir, port, executable, true)
                .map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Otomatik başlatma etkinleştirildi; kapi kullanıcı servisi başlatıldı."
            );
        }
        AutostartAction::Disable => {
            service.disable(true).map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Otomatik başlatma kapatıldı; kapi kullanıcı servisi durduruldu."
            );
        }
        AutostartAction::Status => {
            let status = service.status().map_err(fixed)?;
            let _ = writeln!(
                env.out,
                "Servis dosyası: {}.",
                if status.installed { "var" } else { "yok" }
            );
            let _ = writeln!(
                env.out,
                "Servis: {}.",
                if status.active {
                    "çalışıyor"
                } else {
                    "çalışmıyor"
                }
            );
        }
    }
    Ok(())
}
