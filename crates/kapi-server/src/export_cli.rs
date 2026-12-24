//! `kapi export --data-dir D [--format ndjson|csv] [--kind K] [--start T] [--end T] [--out FILE]`
//! (P.5, docs/DISA-AKTARMA.md): the same allow-listed export the API streams, written to a file
//! (mode 0600, never following a symlink) or to standard output. The vault password comes from
//! the hidden prompt; secrets never reach the output (see `kapi_store::export`).
use crate::cli_parse::ExportArgs;
use crate::{open, CliError, Env, Outcome, GENERIC};
use kapi_model::Utc;
use kapi_store::export::{Export, Format, Kind, Options};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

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

fn write_atomic(path: &Path, write: impl FnOnce(&mut dyn Write) -> Outcome) -> Outcome {
    let open_failed = || CliError::new("Çıktı dosyası açılamadı (sembolik bağ ya da yazma izni?).");
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(open_failed()),
    }

    let parent = path.parent().ok_or_else(open_failed)?;
    let (temporary, mut file) = loop {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".kapi-export-{}-{id}.tmp", std::process::id()));
        if temporary == path {
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(open_failed()),
        }
    };

    let outcome = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| CliError::new("Çıktı dosyasının izinleri ayarlanamadı."))?;
        write(&mut file)?;
        file.flush()
            .and_then(|()| file.sync_all())
            .map_err(|_| CliError::new("Dışa aktarma yazılamadı."))?;
        fs::rename(&temporary, path).map_err(|_| open_failed())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

pub(crate) fn run(args: &ExportArgs, data_dir: &Path, env: &mut Env) -> Outcome {
    let format = match args.format.as_deref() {
        None => Format::Ndjson,
        Some(text) => {
            Format::parse(text).ok_or_else(|| CliError::new("--format ndjson ya da csv olmalı."))?
        }
    };
    let kind = match args.kind.as_deref() {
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
    let start = instant(args.start.as_deref(), "--start")?;
    let end = instant(args.end.as_deref(), "--end")?;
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

    let mut write_export = |out: &mut dyn Write| -> Outcome {
        let failed = |_| CliError::new("Dışa aktarma yazılamadı.");
        while let Some(chunk) = export
            .next_chunk(&opened.db)
            .map_err(|_| CliError::new(GENERIC))?
        {
            out.write_all(&chunk).map_err(failed)?;
        }
        Ok(())
    };
    match &args.out {
        Some(path) => write_atomic(path, write_export)?,
        None => {
            write_export(env.out.as_mut())?;
            env.out
                .flush()
                .map_err(|_| CliError::new("Dışa aktarma yazılamadı."))?;
        }
    }
    let summary = format!("{total} kayıt dışa aktarıldı (sırlar hariç).");
    match &args.out {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_failure_leaves_existing_export_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.ndjson");
        fs::write(&path, b"old export").unwrap();

        let result = write_atomic(&path, |out| {
            out.write_all(b"partial export").unwrap();
            Err(CliError::new("simulated write error"))
        });

        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old export");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn successful_export_replaces_existing_file_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.ndjson");
        fs::write(&path, b"old export").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        assert!(write_atomic(&path, |out| {
            out.write_all(b"new export")
                .map_err(|_| CliError::new("write failed"))
        })
        .is_ok());

        assert_eq!(fs::read(&path).unwrap(), b"new export");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
