//! `kapi import --data-dir D --format F --input FILE [--dry-run] [--json]`
//!
//! One-time offline history importer. Opens the encrypted vault via the hidden password prompt
//! (locking automatically on drop), parses the input file with bounded limits, and writes events
//! in batches of 500 through [`Ingest::submit_events`] so existing `never-store` rules,
//! deduplication (`dedup_key`), and sync outbox hooks apply automatically.
use crate::cli_parse::ImportArgs;
use crate::{open, CliError, Env, Outcome, GENERIC};
use kapi_sources::import::{
    import_events, parse_bytes, read_bounded, ImportError, ImportFormat, MAX_IMPORT_BYTES,
};
use kapi_store::ingest::Ingest;
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

fn format_error() -> CliError {
    let names: Vec<&str> = ImportFormat::ALL.iter().map(|f| f.as_str()).collect();
    CliError(format!(
        "--format şunlardan biri olmalı: {}.",
        names.join(", ")
    ))
}

fn map_import_error(error: ImportError) -> CliError {
    match error {
        ImportError::Io(_) => CliError::new("Girdi dosyası okunamadı."),
        ImportError::TooLarge { .. } => {
            CliError::new("Girdi dosyası boyut sınırını (64 MiB) aşıyor.")
        }
        ImportError::TooManyRecords { max_records } => CliError(format!(
            "Girdi dosyası kayıt sınırını ({max_records}) aşıyor."
        )),
        ImportError::InvalidFormat(msg) => CliError(format!("Geçersiz girdi biçimi: {msg}.")),
        ImportError::Store(_) => CliError::new(GENERIC),
    }
}

pub(crate) fn run(args: &ImportArgs, data_dir: &Path, env: &mut Env) -> Outcome {
    let format = args
        .format
        .as_deref()
        .and_then(ImportFormat::parse)
        .ok_or_else(format_error)?;
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| CliError::new("--input <dosya> gerekli."))?;

    // Validate and read the bounded input file before prompting for the vault password.
    let bytes = read_bounded(input, MAX_IMPORT_BYTES).map_err(map_import_error)?;

    let opened = open(data_dir, env)?;
    let device_id =
        kapi_store::device::device_id(&opened.db).map_err(|_| CliError::new(GENERIC))?;
    let parsed = parse_bytes(format, &bytes, &device_id).map_err(map_import_error)?;
    let ingest = Ingest::new(Arc::clone(&opened.db));
    let report =
        import_events(&opened.db, &ingest, parsed, args.dry_run).map_err(map_import_error)?;

    if args.json {
        let payload = json!({
            "format": format.as_str(),
            "parsed": report.parsed,
            "inserted": report.inserted,
            "duplicates": report.duplicates,
            "skipped": report.skipped,
            "filtered_by_rules": report.filtered_by_rules,
            "dry_run": report.dry_run,
        });
        let _ = writeln!(env.out, "{payload}");
    } else if report.dry_run {
        let _ = writeln!(
            env.out,
            "Önizleme (dry-run, {format}): {} ayrıştırıldı, 0 eklendi, {} yinelenen, {} kurala takılan, {} atlanan.",
            report.parsed, report.duplicates, report.filtered_by_rules, report.skipped
        );
    } else {
        let _ = writeln!(
            env.out,
            "İçe aktarma tamamlandı ({format}): {} ayrıştırıldı, {} eklendi, {} yinelenen, {} kurala takılan, {} atlanan.",
            report.parsed,
            report.inserted,
            report.duplicates,
            report.filtered_by_rules,
            report.skipped
        );
    }
    Ok(())
}
