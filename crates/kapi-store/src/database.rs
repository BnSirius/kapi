use crate::schema::MIGRATIONS;
use crate::{Error, Result, Vault};
use kapi_crypto::{derive_subkey, seal, unseal, Key, Secret};
use rusqlite::{params, Connection, OptionalExtension, Params, Row};
use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// Set once a first keyed connection has succeeded in this process (see `open_unmigrated`).
static FIRST_KEYING: Mutex<bool> = Mutex::new(false);

pub struct Database {
    vault: Arc<Vault>,
    path: PathBuf,
    connection: Arc<Mutex<Option<Connection>>>,
    /// Remaining SQLite VM budget of the running [`Conn::read_budget`]; [`BUDGET_OFF`] when none.
    budget: Arc<AtomicI64>,
    gate: Gate,
}
/// Marker for "no read budget armed": the progress handler then never interrupts.
const BUDGET_OFF: i64 = i64::MIN;
/// VM operations between two calls of the progress handler.
const BUDGET_STEP: i64 = 1000;

/// Re-entrant mutual exclusion over a *sequence* of store calls (the reference holds the
/// re-entrant `vault._mutex` across "is the source still ready?" + "write"). It sits
/// **above** the vault/connection locks in the lock order (gate → vault → connection):
/// code inside [`Database::exclusive`] may call any other `Database`/`Ingest` method, but
/// must never be reached from inside a `read`/`transaction` closure.
#[derive(Default)]
struct Gate {
    owner: Mutex<(Option<ThreadId>, usize)>,
    free: Condvar,
}
struct GateGuard<'a>(&'a Gate);
impl Gate {
    fn enter(&self) -> GateGuard<'_> {
        let me = std::thread::current().id();
        let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match owner.0 {
                None => {
                    *owner = (Some(me), 1);
                    break;
                }
                Some(id) if id == me => {
                    owner.1 += 1;
                    break;
                }
                Some(_) => {
                    owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        GateGuard(self)
    }
}
/// Interrupt a statement once the armed [`Conn::read_budget`] is spent (same arithmetic as the
/// former per-call handler: the call that finds at most one step left interrupts).
fn install_budget_handler(connection: &mut Connection, budget: &Arc<AtomicI64>) -> Result<()> {
    let budget = Arc::clone(budget);
    connection.progress_handler(
        BUDGET_STEP as std::os::raw::c_int,
        Some(move || {
            budget.load(Ordering::SeqCst) != BUDGET_OFF
                && budget.fetch_sub(BUDGET_STEP, Ordering::SeqCst) <= BUDGET_STEP
        }),
    )?;
    Ok(())
}
impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        let mut owner = self.0.owner.lock().unwrap_or_else(|e| e.into_inner());
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.0.free.notify_one();
        }
    }
}
impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Database([REDACTED])")
    }
}
/// Statement runner shared by [`Database::read`] and [`Database::transaction`].
///
/// It exists only inside those closures, which hold the vault state and the
/// connection for their whole duration (the reference: `vault._mutex`). Never call back
/// into the `Database` from inside a closure: the locks are not reentrant.
pub struct Conn<'a> {
    connection: &'a Connection,
    budget: &'a AtomicI64,
    dek: &'a Key,
    origin: Origin,
}
/// Where the data written in a transaction comes from (SENKRON-PROTOKOL §5).
///
/// `Remote` is the internal `origin=remote` context of the future importer: what it writes
/// is **never** appended to the sync outbox again (no export loop). It is a Rust-only
/// switch; no wire field, HTTP parameter or API payload can select it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Origin {
    /// A local change (collector, panel, owner action): exported when sync is enabled.
    #[default]
    Local,
    /// Applied from a received packet: never re-exported.
    Remote,
}
impl Conn<'_> {
    /// Origin of the surrounding transaction ([`Origin::Local`] for reads and plain
    /// [`Database::transaction`]).
    pub fn origin(&self) -> Origin {
        self.origin
    }
    /// Whether this handle is inside an explicit transaction ([`Database::transaction`]),
    /// as opposed to a [`Database::read`] where every statement would autocommit.
    pub fn in_transaction(&self) -> bool {
        !self.connection.is_autocommit()
    }
    pub fn execute(&self, sql: &str, parameters: impl Params) -> Result<usize> {
        Ok(self.connection.execute(sql, parameters)?)
    }
    /// [`Conn::execute`] through the connection's prepared-statement cache (hot loops).
    pub fn execute_cached(&self, sql: &str, parameters: impl Params) -> Result<usize> {
        Ok(self.connection.prepare_cached(sql)?.execute(parameters)?)
    }
    /// All rows of a query.
    pub fn all<T>(
        &self,
        sql: &str,
        parameters: impl Params,
        read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map(parameters, read)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// First row of a query, if any (`cursor.fetchone()`).
    pub fn one<T>(
        &self,
        sql: &str,
        parameters: impl Params,
        read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        Ok(self
            .connection
            .query_row(sql, parameters, read)
            .optional()?)
    }
    /// `SELECT value_json FROM settings`, parsed.
    pub fn setting_json(&self, key: &str) -> Result<Option<serde_json::Value>> {
        self.one(
            "SELECT value_json FROM settings WHERE key = ?",
            [key],
            |r| r.get::<_, String>(0),
        )?
        .map(|text| serde_json::from_str(&text).map_err(|_| Error::Invalid))
        .transpose()
    }
    /// The reference `INSERT INTO settings ... ON CONFLICT(key) DO UPDATE` with `json_text`.
    pub fn put_setting_json(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        let encoded = kapi_model::json_text(value)?;
        self.execute(
            "INSERT INTO settings (key, value_json) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            [key, encoded.as_str()],
        )?;
        Ok(())
    }
    /// Delete a single row from `settings`.
    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.execute("DELETE FROM settings WHERE key = ?", [key])?;
        Ok(())
    }
    /// Delete rows in `settings` matching a SQLite `GLOB` pattern.
    pub fn delete_settings_glob(&self, pattern: &str) -> Result<()> {
        self.execute("DELETE FROM settings WHERE key GLOB ?", [pattern])?;
        Ok(())
    }
    /// Count rows in `settings` matching a SQLite `GLOB` pattern.
    pub fn count_settings_glob(&self, pattern: &str) -> Result<i64> {
        Ok(self
            .one(
                "SELECT COUNT(*) FROM settings WHERE key GLOB ?",
                [pattern],
                |r| r.get(0),
            )?
            .unwrap_or(0))
    }
    /// Whether any row in `settings` matches a SQLite `GLOB` pattern.
    pub fn has_setting_glob(&self, pattern: &str) -> Result<bool> {
        Ok(self
            .one(
                "SELECT 1 FROM settings WHERE key GLOB ? LIMIT 1",
                [pattern],
                |_| Ok(()),
            )?
            .is_some())
    }
    /// Keyset-paginated `(key, value_json)` rows from `settings` matching a `GLOB` pattern.
    pub fn settings_glob(
        &self,
        pattern: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<(String, String)>> {
        match after.filter(|s| !s.is_empty()) {
            Some(cursor) => self.all(
                "SELECT key, value_json FROM settings WHERE key GLOB ? AND key > ? \
                 ORDER BY key LIMIT ?",
                (pattern, cursor, limit),
                |r| Ok((r.get(0)?, r.get(1)?)),
            ),
            None => self.all(
                "SELECT key, value_json FROM settings WHERE key GLOB ? ORDER BY key LIMIT ?",
                (pattern, limit),
                |r| Ok((r.get(0)?, r.get(1)?)),
            ),
        }
    }
    /// Bound cumulative SQLite VM work, including scans and sorts
    /// before `LIMIT`. Exceeding it yields [`Error::QueryBudget`], never a partial result.
    pub fn read_budget<T>(&self, max_steps: i64, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if max_steps < BUDGET_STEP || max_steps % BUDGET_STEP != 0 {
            return Err(Error::Value("Geçersiz sorgu bütçesi".into()));
        }
        // rusqlite >= 0.39 only registers a progress handler through `&mut Connection`, which a
        // `Conn` (shared borrow for the whole closure) cannot hand out. The handler is therefore
        // installed once when the connection is opened (`install_budget_handler`) and armed here
        // by publishing the budget; the connection mutex makes this single-threaded per database.
        self.budget.store(max_steps, Ordering::SeqCst);
        let outcome = f();
        let remaining = self.budget.swap(BUDGET_OFF, Ordering::SeqCst);
        match outcome {
            Err(Error::Database(rusqlite::Error::SqliteFailure(failure, _)))
                if failure.code == rusqlite::ErrorCode::OperationInterrupted && remaining <= 0 =>
            {
                Err(Error::QueryBudget)
            }
            other => other,
        }
    }
    /// Seal `plaintext` under a subkey of the vault DEK (crate-internal key tables).
    pub(crate) fn seal_scoped(
        &self,
        context: &str,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<([u8; 24], Vec<u8>)> {
        Ok(seal(&derive_subkey(self.dek, context)?, plaintext, aad)?)
    }
    pub(crate) fn open_scoped(
        &self,
        context: &str,
        nonce: &[u8],
        ciphertext: &[u8],
        aad: &[u8],
    ) -> Result<Secret<Vec<u8>>> {
        Ok(unseal(
            &derive_subkey(self.dek, context)?,
            nonce,
            ciphertext,
            aad,
        )?)
    }
    pub fn secret(&self, name: &str) -> Result<Option<Secret<String>>> {
        let key = derive_subkey(self.dek, "kapi-sec-v1")?;
        let row: Option<(Vec<u8>, Vec<u8>)> = self.one(
            "SELECT nonce, ciphertext FROM secrets WHERE name = ?",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        row.map(|(nonce, ciphertext)| {
            let plaintext = unseal(&key, &nonce, &ciphertext, name.as_bytes())?;
            Ok(Secret::new(
                std::str::from_utf8(&plaintext)
                    .map_err(|_| Error::Invalid)?
                    .to_owned(),
            ))
        })
        .transpose()
    }
    /// Delete a secret inside the surrounding transaction.
    pub fn delete_secret(&self, name: &str) -> Result<()> {
        self.execute("DELETE FROM secrets WHERE name = ?", [name])?;
        Ok(())
    }
    pub fn has_secret(&self, name: &str) -> Result<bool> {
        Ok(self
            .one("SELECT 1 FROM secrets WHERE name = ?", [name], |_| Ok(()))?
            .is_some())
    }
    /// Write a secret inside the surrounding transaction (R5a: the reference `SecretStore.set`
    /// inside `Runner.set_settings`' transaction). Same sealing as [`Database::set_secret`].
    pub fn set_secret(&self, name: &str, value: &str) -> Result<()> {
        let key = derive_subkey(self.dek, "kapi-sec-v1")?;
        let (nonce, ciphertext) = seal(&key, value.as_bytes(), name.as_bytes())?;
        self.execute(
            "INSERT INTO secrets (name,nonce,ciphertext,updated_at) VALUES (?,?,?,?) \
             ON CONFLICT(name) DO UPDATE SET nonce=excluded.nonce,\
             ciphertext=excluded.ciphertext,updated_at=excluded.updated_at",
            params![
                name,
                nonce.as_slice(),
                ciphertext,
                utc_isoformat(now_micros()?)
            ],
        )?;
        Ok(())
    }
}

/// Rolls back unless explicitly committed (also on panic).
struct Rollback<'a>(&'a Connection, bool);
impl Drop for Rollback<'_> {
    fn drop(&mut self) {
        if !self.1 {
            let _ = self.0.execute_batch("ROLLBACK");
        }
    }
}

/// Source of fresh device identities (UUIDv4); tests inject fixed ones.
pub type DeviceIdSource<'a> = &'a dyn Fn() -> Result<String>;

impl Database {
    /// Open, authenticate and migrate to the latest schema (the reference `Database(...)`).
    pub fn open(vault: Arc<Vault>, path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(vault, path, &|| Ok(kapi_crypto::ids::new_device_id()?))
    }
    /// As [`Database::open`] with an explicit device-id source for migration 11.
    pub fn open_with(
        vault: Arc<Vault>,
        path: impl AsRef<Path>,
        new_device_id: DeviceIdSource<'_>,
    ) -> Result<Self> {
        let db = Self::open_unmigrated(vault, path)?;
        db.migrate(new_device_id)?;
        db.check_keyfile_generation()?;
        Ok(db)
    }
    /// Anti-rollback (K38): the database remembers the highest key-file generation it has seen.
    /// A key file older than that was restored from an earlier copy (e.g. with an old password
    /// slot): refuse, and lock the vault again. Otherwise raise the mark to the file in use.
    fn check_keyfile_generation(&self) -> Result<()> {
        let generation = self.vault.generation();
        let stored = self
            .setting(crate::vault::GENERATION_SETTING)?
            .and_then(|text| text.parse::<u64>().ok())
            .unwrap_or(0);
        if generation < stored {
            self.close();
            self.vault.lock();
            return Err(Error::KeyfileRollback);
        }
        self.execute(
            crate::vault::RAISE_GENERATION_SQL,
            [crate::vault::GENERATION_SETTING, &generation.to_string()],
        )?;
        Ok(())
    }
    /// Run all pending migrations (`Database.migrate`).
    pub fn migrate(&self, new_device_id: DeviceIdSource<'_>) -> Result<()> {
        self.transaction(|c| {
            let tables: Vec<String> = c.all(
                "SELECT name FROM sqlite_master WHERE type = ? AND name NOT LIKE ?",
                ["table", "sqlite_%"],
                |r| r.get(0),
            )?;
            let mut version = 0;
            if tables.iter().any(|t| t == "schema_version") {
                let rows: Vec<rusqlite::types::Value> =
                    c.all("SELECT version FROM schema_version", [], |r| r.get(0))?;
                match rows.as_slice() {
                    [rusqlite::types::Value::Integer(v)] => version = *v,
                    _ => return Err(Error::SchemaVersion("Geçersiz şema sürümü")),
                }
                if !(1..=MIGRATIONS.len() as i64).contains(&version) {
                    return Err(Error::SchemaVersion("Desteklenmeyen şema sürümü"));
                }
            } else if !tables.is_empty() {
                return Err(Error::SchemaVersion("Sürümsüz veritabanı açılamaz"));
            }
            for target in (version + 1)..=(MIGRATIONS.len() as i64) {
                if target == 11 {
                    let identity = serde_json::Value::String(new_device_id()?);
                    c.execute(
                        "INSERT OR IGNORE INTO settings (key, value_json) VALUES (?, ?)",
                        ["device_id", kapi_model::json_text(&identity)?.as_str()],
                    )?;
                }
                for statement in MIGRATIONS[(target - 1) as usize] {
                    c.execute(statement, [])?;
                }
                c.execute("DELETE FROM schema_version", [])?;
                c.execute("INSERT INTO schema_version (version) VALUES (?)", [target])?;
            }
            Ok(())
        })
    }
    /// Current `schema_version` (None for a brand-new file).
    pub fn schema_version(&self) -> Result<Option<i64>> {
        self.read(|c| Ok(schema_version_raw(c.connection)?))
    }
    /// Run `f` while holding the database's exclusion gate (re-entrant, per thread).
    ///
    /// This is the Rust counterpart of the reference's `with vault._mutex:` around a source's
    /// "still ready?" check and the write that depends on it: a purge, settings change,
    /// credential change or stop takes the same gate, so an in-flight response can never
    /// be written after one of them (the check and the write are one critical section;
    /// the invalidating change happens entirely before or entirely after it). `f` is
    /// synchronous on purpose — never hold the gate across an `await`.
    pub fn exclusive<T>(&self, f: impl FnOnce() -> T) -> T {
        let _gate = self.gate.enter();
        f()
    }
    /// Read-only access under the vault lock (several statements, one consistent view
    /// of the lock state).
    pub fn read<T>(&self, f: impl FnOnce(&Conn<'_>) -> Result<T>) -> Result<T> {
        let state = self.vault.state();
        let dek = state.dek.as_ref().ok_or(Error::Locked)?;
        let guard = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        let connection = guard.as_ref().ok_or(Error::Locked)?;
        f(&Conn {
            connection,
            budget: &self.budget,
            dek,
            origin: Origin::Local,
        })
    }
    /// Atomic `BEGIN IMMEDIATE … COMMIT` write transaction (the reference `transaction()`).
    pub fn transaction<T>(&self, f: impl FnOnce(&Conn<'_>) -> Result<T>) -> Result<T> {
        self.transaction_as(Origin::Local, f)
    }
    /// [`Database::transaction`] with an explicit data [`Origin`] (importer: `Remote`).
    pub fn transaction_as<T>(
        &self,
        origin: Origin,
        f: impl FnOnce(&Conn<'_>) -> Result<T>,
    ) -> Result<T> {
        let state = self.vault.state();
        let dek = state.dek.as_ref().ok_or(Error::Locked)?;
        let guard = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        let connection = guard.as_ref().ok_or(Error::Locked)?;
        connection.execute_batch("BEGIN IMMEDIATE")?;
        let mut rollback = Rollback(connection, false);
        let value = f(&Conn {
            connection,
            budget: &self.budget,
            dek,
            origin,
        })?;
        connection.execute_batch("COMMIT")?;
        rollback.1 = true;
        drop(rollback);
        self.permissions()?;
        Ok(value)
    }
    /// Authenticate and configure only: no schema checks or migrations.
    /// Production code uses [`Database::open`]; this exists for format tests.
    pub fn open_unmigrated(vault: Arc<Vault>, path: impl AsRef<Path>) -> Result<Self> {
        let mut state = vault.state();
        let key = derive_subkey(state.dek.as_ref().ok_or(Error::Locked)?, "kapi-db-v1")?;
        // SQLCipher initialises itself lazily on the first connection; several threads racing
        // through that first keying can see "sqlcipher not initialized". The first keying of the
        // process runs alone; later opens never wait here.
        let first = FIRST_KEYING.lock().unwrap_or_else(|e| e.into_inner());
        let mut first = if *first {
            drop(first);
            None
        } else {
            Some(first)
        };
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        let mut connection = Connection::open(path)?;
        let version: String = connection.query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        if version.is_empty() {
            return Err(Error::Invalid);
        }
        // Fixed-size hex only; sqlite3_key(raw bytes) has different semantics.
        let hex_key = Zeroizing::new(hex::encode(key.bytes()));
        let pragma = Zeroizing::new(format!("PRAGMA key = \"x'{}'\"", hex_key.as_str()));
        // The error would quote this statement; never let the key reach Debug/logs.
        connection
            .execute_batch(&pragma)
            .map_err(|_| Error::Invalid)?;
        apply_sqlcipher_pragmas(&connection, true)?;
        connection.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        if let Some(done) = first.as_mut() {
            **done = true;
        }
        drop(first);
        connection.execute_batch("PRAGMA journal_mode = WAL")?;
        let budget = Arc::new(AtomicI64::new(BUDGET_OFF));
        install_budget_handler(&mut connection, &budget)?;
        let handle = Arc::new(Mutex::new(Some(connection)));
        state.databases.retain(|d| d.strong_count() > 0);
        state.databases.push(Arc::downgrade(&handle));
        drop(state);
        let db = Self {
            vault,
            path: path.into(),
            connection: handle,
            budget,
            gate: Gate::default(),
        };
        db.permissions()?;
        Ok(db)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Run non-blocking WAL checkpoint and SQLite planner statistics optimization.
    pub fn run_maintenance(&self) -> Result<()> {
        self.with_connection(|c| {
            c.execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;")?;
            self.permissions()
        })
    }
    fn permissions(&self) -> Result<()> {
        for suffix in ["", "-wal", "-shm"] {
            let path = PathBuf::from(format!("{}{suffix}", self.path.display()));
            match fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn with_connection<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let state = self.vault.state();
        state.dek.as_ref().ok_or(Error::Locked)?;
        let connection = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        f(connection.as_ref().ok_or(Error::Locked)?)
    }
    pub fn execute(&self, sql: &str, parameters: impl Params) -> Result<usize> {
        self.with_connection(|c| {
            let count = c.execute(sql, parameters)?;
            self.permissions()?;
            Ok(count)
        })
    }
    pub fn query_row<T>(
        &self,
        sql: &str,
        parameters: impl Params,
        read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        self.with_connection(|c| Ok(c.query_row(sql, parameters, read)?))
    }
    pub fn close(&self) {
        let _state = self.vault.state();
        self.connection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        self.with_connection(|c| {
            Ok(c.query_row(
                "SELECT value_json FROM settings WHERE key = ?",
                [name],
                |r| r.get(0),
            )
            .optional()?)
        })
    }
    pub fn set_setting(&self, name: &str, value_json: &str) -> Result<()> {
        self.execute("INSERT INTO settings (key,value_json) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json", [name,value_json])?;
        Ok(())
    }
    /// Delete a single row from `settings`.
    pub fn delete_setting(&self, name: &str) -> Result<()> {
        self.execute("DELETE FROM settings WHERE key = ?", [name])?;
        Ok(())
    }
    /// Count rows in `settings` matching a SQLite `GLOB` pattern.
    pub fn count_settings_glob(&self, pattern: &str) -> Result<i64> {
        self.read(|c| c.count_settings_glob(pattern))
    }
    /// Whether any row in `settings` matches a SQLite `GLOB` pattern.
    pub fn has_setting_glob(&self, pattern: &str) -> Result<bool> {
        self.read(|c| c.has_setting_glob(pattern))
    }
    /// Keyset-paginated `(key, value_json)` rows from `settings` matching a `GLOB` pattern.
    pub fn settings_glob(
        &self,
        pattern: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<(String, String)>> {
        self.read(|c| c.settings_glob(pattern, after, limit))
    }
    pub fn set_secret(&self, name: &str, value: &str) -> Result<()> {
        // Lock order is always vault -> database, including lock/close/reopen.
        let state = self.vault.state();
        let key = derive_subkey(state.dek.as_ref().ok_or(Error::Locked)?, "kapi-sec-v1")?;
        let (nonce, ciphertext) = seal(&key, value.as_bytes(), name.as_bytes())?;
        let connection = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        let c = connection.as_ref().ok_or(Error::Locked)?;
        c.execute("INSERT INTO secrets (name,nonce,ciphertext,updated_at) VALUES (?,?,?,?) ON CONFLICT(name) DO UPDATE SET nonce=excluded.nonce,ciphertext=excluded.ciphertext,updated_at=excluded.updated_at",params![name,nonce.as_slice(),ciphertext,utc_isoformat(now_micros()?)])?;
        self.permissions()
    }
    pub fn secret(&self, name: &str) -> Result<Option<Secret<String>>> {
        let state = self.vault.state();
        let key = derive_subkey(state.dek.as_ref().ok_or(Error::Locked)?, "kapi-sec-v1")?;
        let connection = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        let row: Option<(Vec<u8>, Vec<u8>)> = connection
            .as_ref()
            .ok_or(Error::Locked)?
            .query_row(
                "SELECT nonce,ciphertext FROM secrets WHERE name = ?",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(nonce, ciphertext)| {
            let plaintext = unseal(&key, &nonce, &ciphertext, name.as_bytes())?;
            // UTF-8 validation must not transfer an unwiped buffer into an error.
            Ok(Secret::new(
                std::str::from_utf8(&plaintext)
                    .map_err(|_| Error::Invalid)?
                    .to_owned(),
            ))
        })
        .transpose()
    }
    pub fn delete_secret(&self, name: &str) -> Result<()> {
        self.execute("DELETE FROM secrets WHERE name = ?", [name])?;
        Ok(())
    }
    pub fn has_secret(&self, name: &str) -> Result<bool> {
        self.with_connection(|c| {
            Ok(
                c.query_row("SELECT 1 FROM secrets WHERE name = ?", [name], |_| Ok(()))
                    .optional()?
                    .is_some(),
            )
        })
    }
    pub fn secret_names(&self) -> Result<Vec<String>> {
        self.with_connection(|c| {
            Ok(c.prepare("SELECT name FROM secrets ORDER BY name")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }
}

/// Apply the mandatory SQLCipher profile pragmas shared between live DB opens and backup
/// verification. When `full_rw` is true, also apply write-path durability and FK pragmas.
pub(crate) fn apply_sqlcipher_pragmas(
    connection: &Connection,
    full_rw: bool,
) -> rusqlite::Result<()> {
    connection.execute_batch(
        "PRAGMA cipher_page_size = 4096;
         PRAGMA kdf_iter = 256000;
         PRAGMA cipher_use_hmac = ON;
         PRAGMA cipher_hmac_algorithm = HMAC_SHA512;
         PRAGMA cipher_kdf_algorithm = PBKDF2_HMAC_SHA512;
         PRAGMA cipher_plaintext_header_size = 0;
         PRAGMA cipher_memory_security = ON;
         PRAGMA temp_store = MEMORY;",
    )?;
    if full_rw {
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = FULL;
             PRAGMA secure_delete = ON;",
        )?;
    }
    Ok(())
}

/// Read `schema_version` from a raw SQLite connection (`None` if the table is absent or empty).
pub(crate) fn schema_version_raw(connection: &Connection) -> rusqlite::Result<Option<i64>> {
    let present = connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_version'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !present {
        return Ok(None);
    }
    connection
        .query_row("SELECT version FROM schema_version", [], |r| r.get(0))
        .optional()
}

/// Current `schema_version` on `c` (`0` when the table is absent or empty).
pub fn schema_version(c: &Conn<'_>) -> Result<i64> {
    Ok(schema_version_raw(c.connection)?.unwrap_or(0))
}

fn now_micros() -> Result<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?;
    i64::try_from(elapsed.as_micros()).map_err(|_| Error::Invalid)
}

/// The reference `datetime.now(UTC).isoformat()`: microseconds are omitted when zero.
fn utc_isoformat(micros: i64) -> String {
    let (seconds, micro) = (micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000));
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let fraction = if micro == 0 {
        String::new()
    } else {
        format!(".{micro:06}")
    };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::utc_isoformat;

    #[test]
    fn isoformat_matches_reference() {
        // Values generated with the reference datetime.isoformat().
        for (micros, expected) in [
            (0, "1970-01-01T00:00:00+00:00"),
            (1, "1970-01-01T00:00:00.000001+00:00"),
            (951_782_400_999_999, "2000-02-29T00:00:00.999999+00:00"),
            (1_800_000_000_123_456, "2027-01-15T08:00:00.123456+00:00"),
            (4_102_444_799_000_000, "2099-12-31T23:59:59+00:00"),
            (1_709_164_800_500_000, "2024-02-29T00:00:00.500000+00:00"),
        ] {
            assert_eq!(utc_isoformat(micros), expected);
        }
    }
}
