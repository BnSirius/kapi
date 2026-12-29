//! Encrypted SQLCipher backups, retention pruning, restore verification, and storage metrics.

use crate::{Database, Error, Vault};
use kapi_crypto::{derive_subkey, random_bytes};
use kapi_model::Utc;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{collections::HashSet, fmt, fs, io, path::Path, path::PathBuf, sync::Arc};
use zeroize::Zeroizing;

/// Subdirectory under `data_dir` that stores encrypted database backups.
pub const BACKUPS_DIR_NAME: &str = "backups";
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const MIN_FREE_DEFAULT: u64 = 64 * 1024 * 1024;
type BResult<T> = std::result::Result<T, BackupError>;

/// Retention and free-space policy for encrypted backups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPolicy {
    pub keep_daily: usize,
    pub keep_weekly: usize,
    pub keep_monthly: usize,
    pub min_free_bytes: u64,
}
impl Default for BackupPolicy {
    fn default() -> Self {
        Self {
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 6,
            min_free_bytes: MIN_FREE_DEFAULT,
        }
    }
}

/// Metadata for a single encrypted backup file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    pub id: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub verified: bool,
}

/// Outcome of verifying an encrypted backup file with the active vault key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyResult {
    pub id: String,
    pub ok: bool,
    pub encrypted: bool,
    pub integrity: String,
    pub schema_version: Option<i64>,
    pub events_count: u64,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Summary of a retention prune run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneReport {
    pub kept: Vec<String>,
    pub deleted: Vec<String>,
    pub freed_bytes: u64,
}

/// Aggregate storage and row-count metrics containing no personal content or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSnapshot {
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub backups_count: usize,
    pub backups_total_bytes: u64,
    pub events_count: u64,
    pub reviews_count: u64,
    pub media_items_count: u64,
    pub schema_version: Option<i64>,
}

/// Errors returned by backup, verification, pruning, and storage-metric operations.
pub enum BackupError {
    Locked,
    InvalidId,
    Symlink,
    NotFound,
    Unencrypted,
    Corrupt(String),
    InsufficientSpace { available: u64, required: u64 },
    Io(io::Error),
    Store(Error),
    Database(rusqlite::Error),
}
impl fmt::Debug for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked => f.write_str("Locked"),
            Self::InvalidId => f.write_str("InvalidId"),
            Self::Symlink => f.write_str("Symlink"),
            Self::NotFound => f.write_str("NotFound"),
            Self::Unencrypted => f.write_str("Unencrypted"),
            Self::Corrupt(r) => write!(f, "Corrupt({r})"),
            Self::InsufficientSpace {
                available,
                required,
            } => write!(f, "Space({available}/{required})"),
            Self::Io(e) => write!(f, "Io({:?})", e.kind()),
            Self::Store(e) => write!(f, "Store({e:?})"),
            Self::Database(_) => f.write_str("Database(..)"),
        }
    }
}
impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked => f.write_str("Kasa kilitli"),
            Self::InvalidId => f.write_str("Geçersiz yedek kimliği"),
            Self::Symlink => f.write_str("Sembolik bağ kabul edilmiyor"),
            Self::NotFound => f.write_str("Yedek bulunamadı"),
            Self::Unencrypted => f.write_str("Yedek dosyası şifreli değil"),
            Self::Corrupt(r) => write!(f, "Yedek doğrulanamadı: {r}"),
            Self::InsufficientSpace {
                available: a,
                required: r,
            } => {
                write!(f, "Yetersiz disk alanı ({a}/{r})")
            }
            Self::Io(_) => f.write_str("Yedek dosya işlemi başarısız"),
            Self::Store(e) => fmt::Display::fmt(e, f),
            Self::Database(_) => f.write_str("Yedek veritabanı işlemi başarısız"),
        }
    }
}
impl std::error::Error for BackupError {}
impl From<io::Error> for BackupError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<Error> for BackupError {
    fn from(e: Error) -> Self {
        if matches!(e, Error::Locked) {
            Self::Locked
        } else {
            Self::Store(e)
        }
    }
}
impl From<rusqlite::Error> for BackupError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}

/// Manages encrypted SQLCipher backups under `<data_dir>/backups/`.
#[derive(Debug, Clone)]
pub struct BackupManager {
    dir: PathBuf,
}
impl BackupManager {
    /// Creates a manager targeting `<data_dir>/backups/` with strict `0o700` permissions.
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            dir: data_dir.join(BACKUPS_DIR_NAME),
        }
    }
    /// Returns the backup directory path (`<data_dir>/backups`).
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    fn ensure_dir(&self) -> BResult<&Path> {
        if let Some(parent) = self.dir.parent() {
            stat_no_symlink(parent)?;
        }
        stat_no_symlink(&self.dir)?;
        if !self.dir.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
        }
        if !fs::symlink_metadata(&self.dir)?.is_dir() {
            return Err(BackupError::Symlink);
        }
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        Ok(&self.dir)
    }
    /// Creates a consistent, encrypted SQLCipher backup in `<data_dir>/backups/<id>.db`.
    pub fn create_backup(&self, db: &Database) -> BResult<BackupEntry> {
        let dir = self.ensure_dir()?;
        // Logical page count also covers pages still in the WAL.
        let db_bytes: i64 = db.query_row(
            "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
            [],
            |row| row.get(0),
        )?;
        let required = BackupPolicy::default().min_free_bytes.max(db_bytes as u64);
        if let Some(available) = available_bytes(dir).filter(|&a| a < required) {
            return Err(BackupError::InsufficientSpace {
                available,
                required,
            });
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| BackupError::Corrupt("sistem saati".into()))?
            .as_secs() as i64;
        let (id, created_at) = (generate_backup_id(secs)?, format_iso_utc(secs));
        let (tmp_path, final_path) = (dir.join(format!(".tmp-{id}")), dir.join(format!("{id}.db")));
        let mut cleanup = TempCleanup(Some(tmp_path.clone()));
        let sql = format!(
            "VACUUM INTO '{}'",
            tmp_path.to_string_lossy().replace('\'', "''")
        );
        db.read(|c| c.execute(&sql, []).map(|_| ()))?;
        if !fs::symlink_metadata(&tmp_path)?.is_file() {
            return Err(BackupError::Symlink);
        }
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        let (size_bytes, sha256) = inspect_file(&tmp_path, true)?;
        let _ = File::open(&tmp_path).map(|f| f.sync_all());
        fs::rename(&tmp_path, &final_path)?;
        cleanup.0 = None;
        let _ = File::open(dir).map(|d| d.sync_all());
        Ok(BackupEntry {
            id,
            created_at,
            size_bytes,
            sha256,
            verified: false,
        })
    }
    /// Lists valid, non-symlink `<id>.db` backup files ordered newest to oldest.
    pub fn list_backups(&self) -> BResult<Vec<BackupEntry>> {
        let mut entries = Vec::new();
        for (id, path, meta) in scan_backup_files(self.ensure_dir()?)? {
            let secs = parse_backup_id_ts(&id).unwrap_or_else(|| {
                meta.modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64)
            });
            let (size_bytes, sha256) = inspect_file(&path, false)?;
            entries.push(BackupEntry {
                id,
                created_at: format_iso_utc(secs),
                size_bytes,
                sha256,
                verified: false,
            });
        }
        entries.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(entries)
    }
    /// Verifies that a backup is encrypted, opens under the vault key, passes
    /// `PRAGMA integrity_check`, and exposes readable `schema_version` and `events` count.
    pub fn verify_backup(&self, vault: &Arc<Vault>, id: &str) -> BResult<VerifyResult> {
        let clean_id = id.strip_suffix(".db").unwrap_or(id);
        if !safe_id(clean_id) {
            return Err(BackupError::InvalidId);
        }
        let path = self.ensure_dir()?.join(format!("{clean_id}.db"));
        let Some(meta) = stat_no_symlink(&path)? else {
            return Err(BackupError::NotFound);
        };
        if !meta.is_file() {
            return Err(BackupError::Symlink);
        }
        let (size_bytes, sha256) = inspect_file(&path, true)?;
        let db_key = {
            let state = vault.state();
            derive_subkey(state.dek.as_ref().ok_or(BackupError::Locked)?, "kapi-db-v1")
                .map_err(Error::from)?
        };
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| BackupError::Corrupt("dosya açılamadı".into()))?;
        let cv: String = conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))
            .map_err(|_| BackupError::Corrupt("sqlcipher doğrulanamadı".into()))?;
        if cv.is_empty() {
            return Err(BackupError::Unencrypted);
        }
        let pragma = Zeroizing::new(format!(
            "PRAGMA key = \"x'{}'\"",
            Zeroizing::new(hex::encode(db_key.bytes())).as_str()
        ));
        conn.execute_batch(&pragma)
            .map_err(|_| BackupError::Corrupt("anahtar hatası".into()))?;
        crate::database::apply_sqlcipher_pragmas(&conn, false)
            .map_err(|_| BackupError::Corrupt("pragma hatası".into()))?;
        let checks: Vec<String> = conn
            .prepare("PRAGMA integrity_check")
            .and_then(|mut s| {
                s.query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(|_| BackupError::Corrupt("şifre çözülemedi veya dosya bozuk".into()))?;
        if checks.len() != 1 || checks[0] != "ok" {
            return Err(BackupError::Corrupt("integrity_check başarısız".into()));
        }
        let schema_version = crate::database::schema_version_raw(&conn)?;
        let has_events = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='events'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        let events_count = if has_events {
            conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get::<_, i64>(0))?
                .max(0) as u64
        } else {
            0
        };
        Ok(VerifyResult {
            id: clean_id.to_owned(),
            ok: true,
            encrypted: true,
            integrity: "ok".to_owned(),
            schema_version,
            events_count,
            size_bytes,
            sha256,
        })
    }
    /// Applies daily, weekly, and monthly retention buckets. Never deletes the newest backup.
    pub fn prune(&self, policy: &BackupPolicy) -> BResult<PruneReport> {
        let dir = self.ensure_dir()?;
        let entries = self.list_backups()?;
        let (mut keep, mut daily, mut weekly, mut monthly) = (
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        );

        for (i, entry) in entries.iter().enumerate() {
            if i == 0 {
                keep.insert(entry.id.clone());
            }
            if let Ok(utc) = Utc::parse(&entry.created_at) {
                let (y, m, d, _, _, _, _) = utc.civil();
                let secs = utc.micros().div_euclid(1_000_000);
                if daily.len() < policy.keep_daily && daily.insert((y, m, d)) {
                    keep.insert(entry.id.clone());
                }
                if weekly.len() < policy.keep_weekly && weekly.insert(iso_week(secs)) {
                    keep.insert(entry.id.clone());
                }
                if monthly.len() < policy.keep_monthly && monthly.insert((y, m)) {
                    keep.insert(entry.id.clone());
                }
            }
        }

        let (mut kept, mut deleted, mut freed_bytes) = (Vec::new(), Vec::new(), 0u64);
        for e in entries {
            if keep.contains(&e.id) {
                kept.push(e.id);
                continue;
            }
            match fs::remove_file(dir.join(format!("{}.db", e.id))) {
                Ok(()) => {
                    freed_bytes = freed_bytes.saturating_add(e.size_bytes);
                    deleted.push(e.id);
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(PruneReport {
            kept,
            deleted,
            freed_bytes,
        })
    }
}

/// Collects aggregate storage sizes and table counts without reading personal content.
pub fn storage_snapshot(data_dir: &Path, db: &Database) -> BResult<StorageSnapshot> {
    let db_path = db.path();
    let db_bytes = stat_no_symlink(db_path)?.map_or(0, |m| m.len());
    let wal_bytes =
        stat_no_symlink(Path::new(&format!("{}-wal", db_path.display())))?.map_or(0, |m| m.len());
    let backups_dir = data_dir.join(BACKUPS_DIR_NAME);
    stat_no_symlink(data_dir)?;
    stat_no_symlink(&backups_dir)?;
    let (backups_count, backups_total_bytes) = if backups_dir.exists() {
        let files = scan_backup_files(&backups_dir)?;
        let total = files
            .iter()
            .fold(0u64, |acc, (_, _, meta)| acc.saturating_add(meta.len()));
        (files.len(), total)
    } else {
        (0, 0)
    };
    let (events_count, reviews_count, media_items_count, schema_version) = db.read(|c| {
        let exists = |t: &str| {
            c.one(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                [t],
                |_| Ok(()),
            )
            .map(|o| o.is_some())
        };
        let cnt = |t: &str| -> crate::Result<u64> {
            if !exists(t)? {
                return Ok(0);
            }
            Ok(c.one(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| {
                r.get::<_, i64>(0)
            })?
            .unwrap_or(0)
            .max(0) as u64)
        };
        let ver = if exists("schema_version")? {
            Some(crate::database::schema_version(c)?)
        } else {
            None
        };
        Ok((cnt("events")?, cnt("reviews")?, cnt("media_items")?, ver))
    })?;
    Ok(StorageSnapshot {
        db_bytes,
        wal_bytes,
        backups_count,
        backups_total_bytes,
        events_count,
        reviews_count,
        media_items_count,
        schema_version,
    })
}

struct TempCleanup(Option<PathBuf>);
impl Drop for TempCleanup {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

fn stat_no_symlink(path: &Path) -> BResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(BackupError::Symlink),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

// Managers are short-lived (one per HTTP request). Cache only listing digests,
// never verification results. Key by the opened inode, including change time.
#[derive(Hash, Eq, PartialEq)]
struct FileStamp(u64, u64, u64, i64, i64, i64, i64);

impl FileStamp {
    fn of(m: &fs::Metadata) -> Self {
        Self(
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }
}

static LIST_DIGESTS: LazyLock<Mutex<HashMap<FileStamp, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn inspect_file(path: &Path, require_encrypted: bool) -> BResult<(u64, String)> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(BackupError::Symlink);
    }
    let stamp = FileStamp::of(&meta);
    if !require_encrypted {
        let cache = LIST_DIGESTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(digest) = cache.get(&stamp) {
            return Ok((meta.len(), digest.clone()));
        }
    }
    let (mut hasher, mut total, mut buf) = (Sha256::new(), 0u64, [0u8; 65536]);
    if require_encrypted {
        let mut hdr = [0u8; 16];
        if file.read_exact(&mut hdr).is_err() || &hdr == SQLITE_HEADER {
            return Err(BackupError::Unencrypted);
        }
        hasher.update(hdr);
        total = 16;
    }
    while let Ok(n) = file.read(&mut buf) {
        if n == 0 {
            let digest = hex::encode(hasher.finalize());
            if !require_encrypted
                && total == meta.len()
                && stamp == FileStamp::of(&file.metadata()?)
            {
                let mut cache = LIST_DIGESTS.lock().unwrap_or_else(|e| e.into_inner());
                if cache.len() >= 1024 {
                    cache.clear();
                }
                cache.insert(stamp, digest.clone());
            }
            return Ok((total, digest));
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Err(BackupError::Io(io::Error::other("read failed")))
}

fn available_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `stat` is a properly aligned out-parameter.
    if unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `statvfs` succeeded and initialized `stat`.
    let stat = unsafe { stat.assume_init() };
    stat.f_bavail.checked_mul(stat.f_frsize)
}

fn scan_backup_files(dir: &Path) -> BResult<Vec<(String, PathBuf, fs::Metadata)>> {
    let mut files = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let fname = item.file_name();
        let Some(id) = fname
            .to_str()
            .and_then(|n| n.strip_suffix(".db"))
            .filter(|s| safe_id(s))
        else {
            continue;
        };
        let path = item.path();
        let Ok(Some(meta)) = stat_no_symlink(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        files.push((id.to_owned(), path, meta));
    }
    Ok(files)
}

fn generate_backup_id(secs: i64) -> BResult<String> {
    let utc =
        Utc::from_unix_seconds(secs).ok_or_else(|| BackupError::Corrupt("sistem saati".into()))?;
    let (y, m, d, hh, mm, ss, _) = utc.civil();
    Ok(format!(
        "{y:04}{m:02}{d:02}T{hh:02}{mm:02}{ss:02}Z-{}",
        hex::encode(random_bytes::<3>().map_err(Error::from)?)
    ))
}

fn format_iso_utc(secs: i64) -> String {
    Utc::from_unix_seconds(secs)
        .map(Utc::json)
        .unwrap_or_default()
}

fn parse_backup_id_ts(id: &str) -> Option<i64> {
    let b = id.as_bytes();
    if b.len() < 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let slice = id.get(range)?;
        if !slice.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        slice.parse::<i64>().ok()
    };
    let utc = Utc::from_civil(
        digits(0..4)?,
        digits(4..6)?,
        digits(6..8)?,
        digits(9..11)?,
        digits(11..13)?,
        digits(13..15)?,
        0,
    )?;
    Some(utc.micros().div_euclid(1_000_000))
}

fn iso_week(secs: i64) -> (i64, u32) {
    let days = secs.div_euclid(86_400);
    let thursday = days - (days + 3).rem_euclid(7) + 3;
    let iso_year = Utc::from_unix_seconds(thursday * 86_400)
        .map(|u| u.civil().0)
        .unwrap_or(1970);
    let jan4 = Utc::from_civil(iso_year, 1, 4, 0, 0, 0, 0)
        .map(|u| u.micros().div_euclid(86_400_000_000))
        .unwrap_or(0);
    (
        iso_year,
        (((thursday - (jan4 - (jan4 + 3).rem_euclid(7))) / 7) + 1) as u32,
    )
}
