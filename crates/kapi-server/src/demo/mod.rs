//! Isolated, synthetic demo mode for `kapi serve --demo`.
//!
//! Creates or reopens a dedicated demo vault marked by `.kapi-demo`, using a fixed synthetic
//! passphrase without touching the system keyring, real user directories, local collectors, or
//! the network. Refuses fail-closed if the target directory holds any files without `.kapi-demo`.
//!
//! Fresh initialization prepares the vault, SQLite database, synthetic dataset, and `.kapi-demo`
//! marker inside a private sibling staging directory (`0o700`), then atomically renames it into
//! `data_dir` only after every step succeeds.
mod seed;

use kapi_store::{Database, KdfParams, Vault, KEYFILE_NAME};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEMO_MARKER_NAME: &str = ".kapi-demo";
pub const DEMO_MARKER_CONTENT: &str = "kapi-demo-v1\n";
pub const DEMO_PASSPHRASE: &str = "kapi-demo-passphrase";
pub const EXISTING_VAULT_ERROR: &str =
    "Demo modu mevcut kasa dizinini değiştiremez; boş bir --data-dir ver.";

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

/// Removes a sibling staging directory if fresh initialization exits before atomic publish.
struct StagingGuard {
    path: PathBuf,
    committed: bool,
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Verifies that `data_dir` is a real (non-symlink) directory carrying a real (non-symlink)
/// `.kapi-demo` marker whose content matches [`DEMO_MARKER_CONTENT`].
pub fn verify_demo_dir(data_dir: &Path) -> Result<(), String> {
    let dir_meta = fs::symlink_metadata(data_dir).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let marker_path = data_dir.join(DEMO_MARKER_NAME);
    let marker_meta =
        fs::symlink_metadata(&marker_path).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let content = fs::read_to_string(&marker_path).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if content != DEMO_MARKER_CONTENT {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    Ok(())
}

/// Ensures an isolated `0o700` runtime directory inside `data_dir` so demo servers never write
/// to the user's real `$XDG_RUNTIME_DIR/kapi/server-<port>.key`.
pub fn ensure_demo_runtime_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let runtime_dir = data_dir.join(".runtime");
    match fs::symlink_metadata(&runtime_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("Demo çalışma dizini geçersiz.".to_owned());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&runtime_dir)
                .map_err(|_| "Demo çalışma dizini oluşturulamadı.".to_owned())?;
        }
        Err(_) => return Err("Demo çalışma dizini okunamadı.".to_owned()),
    }
    set_dir_mode(&runtime_dir);
    Ok(runtime_dir)
}

enum DirState {
    Missing,
    Empty,
    ValidDemo,
}

fn classify_demo_dir(data_dir: &Path) -> Result<DirState, String> {
    match fs::symlink_metadata(data_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(EXISTING_VAULT_ERROR.to_owned());
            }
            if verify_demo_dir(data_dir).is_ok() {
                return Ok(DirState::ValidDemo);
            }
            let mut entries = fs::read_dir(data_dir)
                .map_err(|_| "Demo dizini okunamadı; boş bir --data-dir ver.".to_owned())?;
            if entries.next().is_some() {
                return Err(EXISTING_VAULT_ERROR.to_owned());
            }
            Ok(DirState::Empty)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(DirState::Missing),
        Err(_) => Err(EXISTING_VAULT_ERROR.to_owned()),
    }
}

fn create_staging_dir(data_dir: &Path) -> Result<StagingGuard, String> {
    if data_dir.file_name().is_none() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let parent = match data_dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if !parent.exists() {
        fs::create_dir_all(parent)
            .map_err(|_| "Demo dizini oluşturulamadı; yolu ve izinleri kontrol et.".to_owned())?;
    }
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..16_u32 {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(".kapi-demo-staging-{pid}-{nanos:x}-{seq}-{attempt}");
        let candidate = parent.join(name);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&candidate) {
            Ok(()) => {
                return Ok(StagingGuard {
                    path: candidate,
                    committed: false,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err("Demo dizini oluşturulamadı; yolu ve izinleri kontrol et.".to_owned());
            }
        }
    }
    Err("Demo geçici dizini oluşturulamadı.".to_owned())
}

fn unlock_existing_demo(data_dir: &Path) -> Result<Arc<Vault>, String> {
    if !data_dir.join(KEYFILE_NAME).is_file() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let vault = Vault::open(data_dir)
        .map_err(|_| "Demo kasası açılamadı; dizini kontrol et.".to_owned())?;
    vault
        .unlock(DEMO_PASSPHRASE)
        .map_err(|_| "Demo kasasının kilidi açılamadı; boş bir --data-dir ver.".to_owned())?;
    let db = Database::open(Arc::clone(&vault), data_dir.join("kapi.db"))
        .map_err(|_| "Demo veritabanı açılamadı.".to_owned())?;
    drop(db);
    Ok(vault)
}

/// Guards `data_dir`, atomically creates (and seeds) a fresh synthetic demo vault if absent or
/// empty, or unlocks an existing `.kapi-demo` vault with [`DEMO_PASSPHRASE`].
pub fn prepare_demo_vault(data_dir: &Path, kdf: KdfParams) -> Result<Arc<Vault>, String> {
    match classify_demo_dir(data_dir)? {
        DirState::ValidDemo => unlock_existing_demo(data_dir),
        DirState::Missing | DirState::Empty => {
            let mut staging = create_staging_dir(data_dir)?;
            let (vault, _recovery) = Vault::create(&staging.path, DEMO_PASSPHRASE, kdf)
                .map_err(|_| "Demo kasası oluşturulamadı.".to_owned())?;
            let db = Arc::new(
                Database::open(Arc::clone(&vault), staging.path.join("kapi.db"))
                    .map_err(|_| "Demo veritabanı oluşturulamadı.".to_owned())?,
            );
            seed::seed_demo_data(&db)?;
            drop(db);
            vault.lock();
            drop(vault);
            write_marker(&staging.path.join(DEMO_MARKER_NAME))?;
            set_dir_mode(&staging.path);
            fs::rename(&staging.path, data_dir).map_err(|_| {
                "Demo dizini oluşturulamadı; yolu ve izinleri kontrol et.".to_owned()
            })?;
            staging.committed = true;

            let vault = Vault::open(data_dir)
                .map_err(|_| "Demo kasası açılamadı; dizini kontrol et.".to_owned())?;
            vault.unlock(DEMO_PASSPHRASE).map_err(|_| {
                "Demo kasasının kilidi açılamadı; boş bir --data-dir ver.".to_owned()
            })?;
            Ok(vault)
        }
    }
}

#[cfg(unix)]
fn set_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path) {}

fn write_marker(path: &Path) -> Result<(), String> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|_| "Demo işaret dosyası yazılamadı.".to_owned())?;
    file.write_all(DEMO_MARKER_CONTENT.as_bytes())
        .map_err(|_| "Demo işaret dosyası yazılamadı.".to_owned())?;
    Ok(())
}
