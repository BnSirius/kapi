//! `kapi export --data-dir D [--format ndjson|csv] [--kind K] [--start T] [--end T] [--out FILE]`
//! (P.5, docs/DISA-AKTARMA.md): the same allow-listed export the API streams, written to a file
//! (mode 0600, never following a symlink) or to standard output. The vault password comes from
//! the hidden prompt; secrets never reach the output (see `kapi_store::export`).
use crate::{open, CliError, Env, Outcome, Parsed, GENERIC};
use kapi_model::Utc;
use kapi_store::export::{Export, Format, Kind, Options};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

fn instant(text: Option<&str>, flag: &str) -> Result<Option<Utc>, CliError> {
    text.map(|t| {
        Utc::parse(t).map_err(|_| {
            CliError(format!(
                "{flag} saat dilimli bir ISO-8601 zamanı olmalı (örn. 2026-01-31T00:00:00Z)."
            ))
        })
    })
    .transpose()
}

pub(crate) fn run(parsed: &Parsed, data_dir: &Path, env: &mut Env) -> Outcome {
    let format = match parsed.format.as_deref() {
        None => Format::Ndjson,
        Some(text) => {
            Format::parse(text).ok_or_else(|| CliError::new("--format ndjson ya da csv olmalı."))?
        }
    };
    let kind = match parsed.kind.as_deref() {
        None => None,
        Some(text) => Some(Kind::parse(text).ok_or_else(|| {
            let names: Vec<&str> = Kind::ALL.iter().map(|k| k.name()).collect();
            CliError(format!(
                "--kind şunlardan biri olmalı: {}.",
                names.join(", ")
            ))
        })?),
    };
    if format == Format::Csv && kind.is_none() {
        return Err(CliError::new("--format csv için --kind gerekir (tek tür)."));
    }
    let start = instant(parsed.start.as_deref(), "--start")?;
    let end = instant(parsed.end.as_deref(), "--end")?;
    if let (Some(first), Some(last)) = (start, end) {
        if first >= last {
            return Err(CliError::new("--start, --end değerinden önce olmalı."));
        }
    }
    let opened = open(data_dir, env)?;
    let options = Options {
        format,
        kind,
        start,
        end,
        now: Utc::now(),
    };
    let mut export = Export::new(&opened.db, options).map_err(|_| CliError::new(GENERIC))?;
    let total: i64 = export.counts().iter().map(|(_, n)| n).sum();

    let mut file = match &parsed.out {
        None => None,
        Some(path) => {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|_| {
                    CliError::new("Çıktı dosyası açılamadı (sembolik bağ ya da yazma izni?).")
                })?;
            // an existing file keeps its old mode on open: tighten it before any data is written
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|_| CliError::new("Çıktı dosyasının izinleri ayarlanamadı."))?;
            Some(file)
        }
    };
    let outcome = (|| -> Result<(), CliError> {
        let failed = |_| CliError::new("Dışa aktarma yazılamadı.");
        while let Some(chunk) = export
            .next_chunk(&opened.db)
            .map_err(|_| CliError::new(GENERIC))?
        {
            match file.as_mut() {
                Some(file) => file.write_all(&chunk).map_err(failed)?,
                None => env.out.write_all(&chunk).map_err(failed)?,
            }
        }
        match file.as_mut() {
            Some(file) => file.flush(),
            None => env.out.flush(),
        }
        .map_err(failed)
    })();
    if outcome.is_err() {
        if let Some(path) = &parsed.out {
            // never leave a silently truncated export behind
            drop(file);
            let _ = std::fs::remove_file(path);
        }
        return outcome;
    }
    let summary = format!("{total} kayıt dışa aktarıldı (sırlar hariç).");
    match &parsed.out {
        Some(path) => {
            let _ = writeln!(env.out, "{summary} → {}", path.display());
        }
        // data went to standard output: keep it clean, report on stderr
        None => {
            let _ = writeln!(env.err, "{summary}");
        }
    }
    Ok(())
}
