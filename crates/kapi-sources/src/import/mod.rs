//! One-time, fully local, idempotent history import pipelines.
//!
//! Supported formats:
//! - `spotify`: Spotify Extended Streaming History JSON (`Streaming_History_Audio_*.json`)
//! - `goodreads`: Goodreads library export CSV
//! - `storygraph`: StoryGraph export CSV
//! - `letterboxd`: Letterboxd CSV (`diary.csv`, `watched.csv`, `ratings.csv`)
//! - `backloggd`: Backloggd export CSV
//! - `hltb`: HowLongToBeat CSV or JSON
//!
//! Every parsed event is submitted through [`Ingest::submit_events`], so existing
//! `store_rules` (`never-store`), deduplication (`dedup_key`), and sync outbox
//! hooks apply automatically.
pub mod books;
pub mod csv;
pub mod games;
pub mod letterboxd;
pub mod spotify;

use kapi_model::{py_strip, Event, Source, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::queries::has_event_dedup_key;
use kapi_store::Database;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// Maximum input file size accepted for a single import (64 MiB).
pub const MAX_IMPORT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum input rows/records processed in a single import.
pub const MAX_IMPORT_RECORDS: usize = 500_000;
/// Number of events submitted per [`Ingest::submit_events`] transaction batch.
pub const IMPORT_BATCH_SIZE: usize = 500;
/// Maximum length in Unicode scalar values for `Event.title` / `Event.subtitle`.
pub(crate) const MAX_TEXT_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportFormat {
    Spotify,
    Goodreads,
    Storygraph,
    Letterboxd,
    Backloggd,
    Hltb,
}

impl ImportFormat {
    pub const ALL: &'static [ImportFormat] = &[
        ImportFormat::Spotify,
        ImportFormat::Goodreads,
        ImportFormat::Storygraph,
        ImportFormat::Letterboxd,
        ImportFormat::Backloggd,
        ImportFormat::Hltb,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::Goodreads => "goodreads",
            Self::Storygraph => "storygraph",
            Self::Letterboxd => "letterboxd",
            Self::Backloggd => "backloggd",
            Self::Hltb => "hltb",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "spotify" => Some(Self::Spotify),
            "goodreads" => Some(Self::Goodreads),
            "storygraph" => Some(Self::Storygraph),
            "letterboxd" => Some(Self::Letterboxd),
            "backloggd" => Some(Self::Backloggd),
            "hltb" => Some(Self::Hltb),
            _ => None,
        }
    }

    pub fn source(self) -> Source {
        match self {
            Self::Spotify => Source::ImportSpotify,
            Self::Goodreads => Source::ImportGoodreads,
            Self::Storygraph => Source::ImportStorygraph,
            Self::Letterboxd => Source::ImportLetterboxd,
            Self::Backloggd => Source::ImportBackloggd,
            Self::Hltb => Source::ImportHltb,
        }
    }
}

impl fmt::Display for ImportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Summary produced by [`import_events`] / [`import_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ImportReport {
    pub parsed: usize,
    pub inserted: usize,
    pub duplicates: usize,
    pub skipped: usize,
    pub filtered_by_rules: usize,
    pub dry_run: bool,
}

/// Output of a pure offline parse step before any store writes.
#[derive(Debug, Clone, Default)]
pub struct ParseOutput {
    pub events: Vec<Event>,
    pub skipped: usize,
}

/// Content-free import errors (never include user data).
#[derive(Debug)]
pub enum ImportError {
    Io(std::io::Error),
    TooLarge { max_bytes: usize },
    TooManyRecords { max_records: usize },
    InvalidFormat(&'static str),
    Store(kapi_store::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "dosya okunamadı: {}", err.kind()),
            Self::TooLarge { max_bytes } => {
                write!(f, "dosya boyut sınırını aşıyor (en fazla {max_bytes} bayt)")
            }
            Self::TooManyRecords { max_records } => {
                write!(f, "kayıt sayısı sınırını aşıyor (en fazla {max_records})")
            }
            Self::InvalidFormat(msg) => f.write_str(msg),
            Self::Store(_) => f.write_str("kasa yazma hatası"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<std::io::Error> for ImportError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<kapi_store::Error> for ImportError {
    fn from(err: kapi_store::Error) -> Self {
        Self::Store(err)
    }
}

/// Reads a regular file into memory with a strict upper bound (`max_bytes`).
/// Never follows symlinks and never blocks on FIFOs (`O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`).
pub fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, ImportError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = match opts.open(path) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ELOOP | libc::ENXIO | libc::EISDIR)
            ) =>
        {
            return Err(ImportError::InvalidFormat(
                "girdi yolu normal bir dosya olmalı (sembolik bağ reddedilir)",
            ));
        }
        Err(error) => return Err(ImportError::Io(error)),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(ImportError::InvalidFormat(
            "girdi yolu normal bir dosya olmalı",
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(ImportError::TooLarge { max_bytes });
    }
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes as u64) as usize);
    file.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(ImportError::TooLarge { max_bytes });
    }
    Ok(buf)
}

/// Parses raw bytes in the given [`ImportFormat`] using the default record limit.
pub fn parse_bytes(
    format: ImportFormat,
    bytes: &[u8],
    device_id: &str,
) -> Result<ParseOutput, ImportError> {
    parse_bytes_with_limit(format, bytes, device_id, MAX_IMPORT_RECORDS)
}

/// Parses raw bytes with an explicit record limit (primarily for boundary tests).
pub fn parse_bytes_with_limit(
    format: ImportFormat,
    bytes: &[u8],
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::TooLarge {
            max_bytes: MAX_IMPORT_BYTES,
        });
    }
    match format {
        ImportFormat::Spotify => spotify::parse_with_limit(bytes, device_id, max_records),
        ImportFormat::Goodreads => books::parse_goodreads_with_limit(bytes, device_id, max_records),
        ImportFormat::Storygraph => {
            books::parse_storygraph_with_limit(bytes, device_id, max_records)
        }
        ImportFormat::Letterboxd => letterboxd::parse_with_limit(bytes, device_id, max_records),
        ImportFormat::Backloggd => games::parse_backloggd_with_limit(bytes, device_id, max_records),
        ImportFormat::Hltb => games::parse_hltb_with_limit(bytes, device_id, max_records),
    }
}

/// Reads and parses a file on disk without touching the database.
pub fn parse_file(
    format: ImportFormat,
    path: &Path,
    device_id: &str,
) -> Result<ParseOutput, ImportError> {
    let bytes = read_bounded(path, MAX_IMPORT_BYTES)?;
    parse_bytes(format, &bytes, device_id)
}

/// Imports parsed events into the encrypted store in [`IMPORT_BATCH_SIZE`] batches via
/// [`Ingest::submit_events`]. When `dry_run` is true, nothing is written to the database.
pub fn import_events(
    db: &Arc<Database>,
    ingest: &Ingest,
    parsed: ParseOutput,
    dry_run: bool,
) -> Result<ImportReport, ImportError> {
    let mut report = ImportReport {
        parsed: parsed.events.len(),
        skipped: parsed.skipped,
        dry_run,
        ..ImportReport::default()
    };
    let rules = ingest.list_store_rules()?;
    let mut seen_keys = HashSet::with_capacity(parsed.events.len());

    for chunk in parsed.events.chunks(IMPORT_BATCH_SIZE) {
        let mut batch_filtered = 0usize;
        let mut batch_duplicates = 0usize;

        for event in chunk {
            if Ingest::matches_event_rules(&rules, event) {
                batch_filtered += 1;
                continue;
            }
            let already_seen = !seen_keys.insert(event.dedup_key.clone());
            if already_seen || has_event_dedup_key(db, &event.dedup_key)? {
                batch_duplicates += 1;
            }
        }

        if dry_run {
            report.filtered_by_rules += batch_filtered;
            report.duplicates += batch_duplicates;
        } else {
            let res = ingest.submit_events(chunk)?;
            let inserted = res.inserted as usize;
            let updated = res.updated as usize;
            let duplicates = batch_duplicates.saturating_sub(updated);
            let accounted = batch_filtered.saturating_add(duplicates);
            let extra_skipped = (res.skipped as usize).saturating_sub(accounted);

            report.inserted += inserted;
            report.filtered_by_rules += batch_filtered;
            report.duplicates += duplicates;
            report.skipped += extra_skipped;
        }
    }

    Ok(report)
}

/// End-to-end helper: reads `path`, parses according to `format`, and submits through `ingest`.
pub fn import_file(
    db: &Arc<Database>,
    ingest: &Ingest,
    format: ImportFormat,
    path: &Path,
    dry_run: bool,
) -> Result<ImportReport, ImportError> {
    let device_id = kapi_store::device::device_id(db)?;
    let parsed = parse_file(format, path, &device_id)?;
    import_events(db, ingest, parsed, dry_run)
}

// ---- shared parser helpers -------------------------------------------------------------

pub(crate) fn utf8_text(bytes: &[u8]) -> Result<&str, ImportError> {
    std::str::from_utf8(bytes)
        .map_err(|_| ImportError::InvalidFormat("girdi geçerli UTF-8 metni olmalı"))
}

pub(crate) fn clamp_text(raw: &str, max_chars: usize) -> Option<String> {
    let stripped = py_strip(raw);
    if stripped.is_empty() {
        return None;
    }
    let truncated: String = stripped.chars().take(max_chars).collect();
    let final_str = py_strip(&truncated);
    (!final_str.is_empty()).then(|| final_str.to_owned())
}

pub(crate) fn sha256_prefix(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hasher.update([0u8]);
        }
        hasher.update(part.as_bytes());
    }
    let hex_full = hex::encode(hasher.finalize());
    hex_full[..16].to_owned()
}

pub(crate) fn date_ymd(at: Utc) -> String {
    let (y, mo, d, _, _, _, _) = at.civil();
    format!("{y:04}-{mo:02}-{d:02}")
}

/// Parses ISO-8601 timestamps (with or without timezone), `YYYY-MM-DD`, `YYYY/MM/DD`,
/// `MM/DD/YYYY`, and `YYYY-MM` into a UTC instant. Rejects invalid calendar dates.
pub(crate) fn parse_date_utc(raw: &str) -> Option<Utc> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ts) = Utc::parse(s) {
        return Some(ts);
    }
    // Naive ISO datetime like `2024-03-15T18:22:10` or `2024-03-15 18:22:10`.
    if s.len() >= 13
        && (s.as_bytes()[10] == b'T' || s.as_bytes()[10] == b't' || s.as_bytes()[10] == b' ')
    {
        let with_z = format!("{s}Z");
        if let Ok(ts) = Utc::parse(&with_z) {
            return Some(ts);
        }
    }
    // Calendar date with `-` or `/` separators.
    let sep = if s.contains('-') {
        '-'
    } else if s.contains('/') {
        '/'
    } else {
        return None;
    };
    let parts: Vec<&str> = s.split(sep).collect();
    match parts.as_slice() {
        [y, m, d] if y.len() == 4 => {
            let year: i64 = y.parse().ok()?;
            let month: i64 = m.parse().ok()?;
            let day: i64 = d.parse().ok()?;
            if !(1900..=2100).contains(&year) {
                return None;
            }
            if day == 0 && (1..=12).contains(&month) {
                return Utc::from_civil(year, month, 1, 0, 0, 0, 0);
            }
            Utc::from_civil(year, month, day, 0, 0, 0, 0)
        }
        [m, d, y] if y.len() == 4 => {
            let year: i64 = y.parse().ok()?;
            let month: i64 = m.parse().ok()?;
            let day: i64 = d.parse().ok()?;
            if !(1900..=2100).contains(&year) {
                return None;
            }
            Utc::from_civil(year, month, day, 0, 0, 0, 0)
        }
        [y, m] if y.len() == 4 => {
            let year: i64 = y.parse().ok()?;
            let month: i64 = m.parse().ok()?;
            if !(1900..=2100).contains(&year) {
                return None;
            }
            Utc::from_civil(year, month, 1, 0, 0, 0, 0)
        }
        _ => None,
    }
}

/// Like [`parse_date_utc`], also accepting a bare 4-digit year (`YYYY` -> `YYYY-01-01T00:00:00Z`).
pub(crate) fn parse_date_or_year_utc(raw: &str) -> Option<Utc> {
    if let Some(ts) = parse_date_utc(raw) {
        return Some(ts);
    }
    let s = raw.trim();
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        let year: i64 = s.parse().ok()?;
        if (1900..=2100).contains(&year) {
            return Utc::from_civil(year, 1, 1, 0, 0, 0, 0);
        }
    }
    None
}

/// Parses a finite rating in `(0.0, max_scale]`.
pub(crate) fn parse_rating(raw: &str, max_scale: f64) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let value: f64 = s.parse().ok()?;
    if !value.is_finite() || value <= 0.0 || value > max_scale {
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn date_parser_accepts_common_export_formats_and_rejects_bad_dates() {
        assert_eq!(
            parse_date_utc("2024-06-15T14:32:10Z").unwrap().json(),
            "2024-06-15T14:32:10Z"
        );
        assert_eq!(
            parse_date_utc("2024-06-15 14:32:10").unwrap().json(),
            "2024-06-15T14:32:10Z"
        );
        assert_eq!(
            parse_date_utc("2024/03/09").unwrap().json(),
            "2024-03-09T00:00:00Z"
        );
        assert_eq!(
            parse_date_utc("2024-03-09").unwrap().json(),
            "2024-03-09T00:00:00Z"
        );
        assert_eq!(
            parse_date_utc("03/09/2024").unwrap().json(),
            "2024-03-09T00:00:00Z"
        );
        assert_eq!(
            parse_date_utc("2024-05").unwrap().json(),
            "2024-05-01T00:00:00Z"
        );
        assert_eq!(
            parse_date_or_year_utc("2023").unwrap().json(),
            "2023-01-01T00:00:00Z"
        );
        assert!(parse_date_utc("0000-00-00").is_none());
        assert!(parse_date_utc("2024-02-30").is_none());
        assert!(parse_date_utc("not-a-date").is_none());
        assert!(parse_date_utc("").is_none());
    }

    #[test]
    fn format_round_trip() {
        for fmt in ImportFormat::ALL {
            assert_eq!(ImportFormat::parse(fmt.as_str()), Some(*fmt));
        }
        assert!(ImportFormat::parse("unknown").is_none());
    }

    #[test]
    fn read_bounded_enforces_size_limit_and_rejects_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bounded.csv");
        fs::write(&file, b"0123456789").unwrap();

        assert_eq!(read_bounded(&file, 10).unwrap().len(), 10);
        assert!(matches!(
            read_bounded(&file, 9),
            Err(ImportError::TooLarge { max_bytes: 9 })
        ));
        assert!(matches!(
            read_bounded(dir.path(), 1024),
            Err(ImportError::InvalidFormat(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn read_bounded_rejects_symlinks_and_fifos_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.csv");
        fs::write(&target, b"Title\nA\n").unwrap();
        let link = dir.path().join("link.csv");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(
            read_bounded(&link, 1024),
            Err(ImportError::InvalidFormat(_))
        ));

        let fifo = dir.path().join("pipe.csv");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated path in a private tempdir.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert!(matches!(
            read_bounded(&fifo, 1024),
            Err(ImportError::InvalidFormat(_))
        ));
    }

    #[test]
    fn import_events_handles_multiple_batches_and_in_file_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = kapi_store::Vault::create(
            dir.path(),
            "synthetic-pass-1",
            kapi_store::KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Arc::new(
            kapi_store::Database::open(Arc::clone(&vault), dir.path().join("kapi.db")).unwrap(),
        );
        let ingest = Ingest::new(Arc::clone(&db));
        let device_id = kapi_store::device::device_id(&db).unwrap();

        // Build 505 distinct events + 2 in-file duplicates to span two 500-item batches.
        let mut csv = String::from("Date,Name,Year,Letterboxd URI\n");
        for i in 0..505usize {
            let month = (i / 28) % 12 + 1;
            let day = (i % 28) + 1;
            let year = 2000 + (i / 336);
            csv.push_str(&format!(
                "{year:04}-{month:02}-{day:02},Synthetic Movie {i},2020,https://boxd.it/m{i}\n"
            ));
        }
        csv.push_str("2000-01-01,Synthetic Movie 0,2020,https://boxd.it/m0\n");
        csv.push_str("2000-01-02,Synthetic Movie 1,2020,https://boxd.it/m1\n");

        let parsed = parse_bytes(ImportFormat::Letterboxd, csv.as_bytes(), &device_id).unwrap();
        assert_eq!(parsed.events.len(), 507);

        let report = import_events(&db, &ingest, parsed, false).unwrap();
        assert_eq!(report.parsed, 507);
        assert_eq!(report.inserted, 505);
        assert_eq!(report.duplicates, 2);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.filtered_by_rules, 0);
        assert!(!report.dry_run);
        vault.lock();
    }
}
