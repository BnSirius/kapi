//! `kapi password` and `kapi recovery-key rotate`: the same store operations the panel's
//! Hesap page uses. Secrets come only from the hidden prompt and are never echoed except the
//! new recovery key, which is printed once.
use crate::{open_with, prompt_secret, CliError, Env, Outcome, GENERIC, MIN_PASSWORD};
use kapi_store::sync_control;
use kapi_store::Error as StoreError;
use std::io::Write;
use std::path::Path;

pub(crate) fn password(data_dir: &Path, env: &mut Env) -> Outcome {
    let current = prompt_secret(env, "Mevcut parola: ");
    let opened = open_with(data_dir, &current)?;
    let new = prompt_secret(env, "Yeni parola: ");
    if new.chars().count() < MIN_PASSWORD {
        return Err(CliError(format!(
            "Parola en az {MIN_PASSWORD} karakter olmalı."
        )));
    }
    let confirm = prompt_secret(env, "Yeni parola (tekrar): ");
    if *new != *confirm {
        return Err(CliError::new("Parolalar eşleşmiyor."));
    }
    opened
        .vault
        .change_password(&current, &new)
        .map_err(|error| match error {
            StoreError::Unlock => CliError::new("Parola yanlış."),
            StoreError::KeyfileFormat => CliError::new("Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir."),
            _ => CliError::new(GENERIC),
        })?;
    let _ = writeln!(
        env.out,
        "Parola değiştirildi. Kurtarma anahtarı ve veri aynı kaldı."
    );
    Ok(())
}

pub(crate) fn rotate_recovery_key(data_dir: &Path, env: &mut Env) -> Outcome {
    let current = prompt_secret(env, "Parola: ");
    let opened = open_with(data_dir, &current)?;
    let key = sync_control::rotate_recovery_key(&opened.db, &opened.vault, &current)
        .map_err(|_| CliError::new(GENERIC))?;
    let _ = writeln!(
        env.out,
        "Yeni kurtarma anahtarı (yalnız bir kez gösterilir):"
    );
    let _ = writeln!(env.out, "{}", *key);
    let _ = writeln!(
        env.out,
        "Eski kurtarma anahtarı artık çalışmaz. Senkron owner anahtarı yenisiyle yeniden sarıldı."
    );
    let _ = writeln!(
        env.out,
        "UYARI: Bu anahtarı güvenli bir yerde sakla. Parola ve anahtar kaybolursa veri kurtarılamaz."
    );
    Ok(())
}
