//! `kapi update check|apply [--data-dir D]` (7.5a, docs/PAKETLEME.md). Without `--data-dir` the
//! data dir is resolved like `kapi serve` does (`KAPI_DATA_DIR` / config file), so the CLI and the
//! service share one `update.json` (the anti-rollback mark). `check` without one stays read-only
//! (nothing is cached); `apply` refuses (`ApplyError::NoState`).
use crate::cli_parse::UpdateAction;
use crate::update::{self, ApplyError, ApplyOutcome, PackageKind};
use crate::{CliError, Env, Extras, Outcome};
use std::io::Write;
use std::path::Path;

pub(crate) fn run(
    action: UpdateAction,
    data_dir: Option<&Path>,
    env: &mut Env,
    extras: &Extras,
) -> Outcome {
    let updater = (extras.updater)(data_dir);
    match action {
        UpdateAction::Check => check(&updater, env),
        UpdateAction::Apply => apply(&updater, env, extras),
    }
}

fn check(updater: &update::Updater, env: &mut Env) -> Outcome {
    // an explicit request: it asks even when the automatic check is switched off
    let manifest = updater
        .check(update::unix_now())
        .map_err(|e| CliError::new(update::error_text(e)))?;
    let _ = writeln!(env.out, "Kurulu sürüm: {}", updater.current());
    let _ = writeln!(
        env.out,
        "En yeni sürüm: {} ({})",
        manifest.version, manifest.released
    );
    if update::is_newer(&manifest.version, updater.current()) == Some(true) {
        let _ = writeln!(
            env.out,
            "Yeni sürüm var{}.",
            if manifest.security {
                " (GÜVENLİK düzeltmesi içeriyor)"
            } else if manifest.required_for(updater.current()) {
                " (kurulu sürüm en düşük desteklenen sürümün altında; güncelleme zorunlu)"
            } else {
                ""
            }
        );
        let _ = writeln!(env.out, "Notlar: {}", manifest.notes_url);
        let hint = update::install_hint(updater.package(), &manifest.version);
        match hint["command"].as_str() {
            Some(command) => {
                let _ = writeln!(env.out, "Kurulum ({}): {command}", updater.package().name());
            }
            None => {
                let _ = writeln!(
                    env.out,
                    "Kurulum: yeni sürümü notlar sayfasındaki dosyalardan indir."
                );
            }
        }
    } else {
        let _ = writeln!(env.out, "kapi güncel.");
    }
    Ok(())
}

fn apply(updater: &update::Updater, env: &mut Env, extras: &Extras) -> Outcome {
    let refuse = |text: &str| Err(CliError::new(text));
    if updater.package() != PackageKind::Tarball {
        return refuse(
            "Kendini güncelleme yalnız tar.gz kurulumunda var. Paket türüne göre komutu `kapi update check` gösterir.",
        );
    }
    let exe = extras
        .exe
        .as_deref()
        .ok_or_else(|| CliError::new("kapi çalıştırılabilir dosyası bulunamadı."))?;
    match updater.apply(exe) {
        Ok(ApplyOutcome::UpToDate) => {
            let _ = writeln!(env.out, "kapi güncel; yapılacak bir şey yok.");
            Ok(())
        }
        Ok(ApplyOutcome::Updated(version)) => {
            let _ = writeln!(env.out, "kapi {version} sürümüne güncellendi.");
            let _ = writeln!(
                env.out,
                "Çalışan servisi yeniden başlat: systemctl --user restart kapi"
            );
            Ok(())
        }
        Ok(ApplyOutcome::UpdatedStateUnsaved(version)) => {
            let _ = writeln!(env.out, "kapi {version} sürümüne güncellendi.");
            let _ = writeln!(
                env.out,
                "Uyarı: `update.json` güncellenemedi (geri alma koruması önceden kaydedilmişti; yalnız son sürüm önbelleği eski kaldı). Veri dizininin yazma iznini kontrol et."
            );
            let _ = writeln!(
                env.out,
                "Çalışan servisi yeniden başlat: systemctl --user restart kapi"
            );
            Ok(())
        }
        Err(ApplyError::NotTarball) => refuse("Kendini güncelleme yalnız tar.gz kurulumunda var."),
        Err(ApplyError::NoState) => refuse(
            "Geri alma koruması için veri dizini gerekli, ama bulunamadı. Servisin veri dizinini `--data-dir` ile ver ya da `KAPI_DATA_DIR` / yapılandırma dosyasında (`--config`) tanımla; hiçbir şey değiştirilmedi.",
        ),
        Err(ApplyError::StateWrite) => refuse(
            "Geri alma korumasının kaydı (`update.json`) veri dizinine yazılamadı; hiçbir şey indirilmedi veya değiştirilmedi. Veri dizininin yazma iznini ve boş yerini kontrol et.",
        ),
        Err(ApplyError::Check(error)) => Err(CliError::new(update::error_text(error))),
        Err(ApplyError::NoArtifact) => refuse("Bu sürümde bu makineye uygun arşiv yok."),
        Err(ApplyError::Download) => refuse("Arşiv indirilemedi."),
        Err(ApplyError::Checksum) => {
            refuse("Arşivin SHA-256 özeti imzalı bildirimle uyuşmuyor; hiçbir şey değiştirilmedi.")
        }
        Err(ApplyError::Extract) => {
            refuse("Arşiv beklenen içeriği taşımıyor; hiçbir şey değiştirilmedi.")
        }
        Err(ApplyError::Install) => refuse(
            "İkili dosyalar değiştirilemedi; yazma iznini kontrol et. Önceki sürüm olduğu gibi duruyor (varsa yarım kalan değişiklik geri alındı).",
        ),
        Err(ApplyError::Partial) => refuse(
            "Güncelleme yarıda kaldı ve geri alma da başarısız oldu: bazı dosyalar yeni sürümde olabilir. Eski dosyalar kapi'nin bulunduğu dizinde `.<ad>.old-*` adıyla duruyor; adını geri vererek önceki sürüme dönebilirsin.",
        ),
    }
}
