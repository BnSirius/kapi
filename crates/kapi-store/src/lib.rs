//! R1 vault and SQLCipher profile, R2 schema (migrations 1–11, plus the Rust-native
//! sync outbox migration 12) and store operations.
//!
//! The data model, the byte formats and the schema are the specification; the
//! schema is shared byte-for-byte so either implementation can open the other's file.
/// Minimum number of Unicode scalar values for a new vault password.
pub const MIN_PASSWORD: usize = 8;

pub mod backups;
pub mod catalog;
pub mod changes;
mod database;
pub mod device;
pub mod export;
pub mod follows;
pub mod ingest;
pub mod media;
pub mod media_target;
pub mod ownership;
pub mod panel_grants;
pub mod productivity;
pub mod queries;
pub mod reviews;
pub mod schema;
pub mod sorted_json;
pub mod stats;
pub mod stored_trust;
pub mod summaries;
pub mod summary_jobs;
pub mod sync_apply;
pub mod sync_control;
pub mod sync_history;
pub mod sync_hooks;
pub mod sync_leave;
pub mod sync_ledger;
pub mod sync_migration;
pub mod sync_outbox;
pub mod sync_pairing;
pub mod sync_state;
pub mod tokens;
pub mod track_length;
mod vault;
pub mod vds_cache;
pub mod vds_copy;
pub mod vds_read_mode;
pub mod views;
pub mod webhooks;
pub use database::{schema_version, Conn, Database, DeviceIdSource, Origin};
pub use kapi_crypto::KdfParams;
pub use stored_trust::StoredTrust;

/// Fresh time-ordered identifier, for snapshot generations.
pub fn new_id() -> Result<String> {
    Ok(kapi_crypto::ids::new_id()?)
}
pub use kapi_model::ModelError;
use std::fmt;
pub use vault::{
    slot_aad, KeyringBackend, RecoveryRotation, Vault, KEYFILE_NAME, SETUP_MARKER_NAME,
};

pub type Result<T> = std::result::Result<T, Error>;
pub enum Error {
    Locked,
    Unlock,
    Invalid,
    PasswordTooShort,
    KeyfileExists,
    /// The key file is older than one this installation has already used (K38 anti-rollback).
    KeyfileRollback,
    /// The key file is valid JSON but its `format_version` is not this build's `FORMAT_VERSION`
    /// (for example an older v1 file).
    KeyfileFormat,
    DeviceExists,
    Backend,
    /// The reference `ValueError`: a stable contract message, never user secrets.
    Value(String),
    /// The reference `OwnershipConflict` (a `ValueError` subclass).
    Conflict(String),
    /// The reference `SchemaVersionError`.
    SchemaVersion(&'static str),
    /// The reference `ViewMissing` / `ViewConflict`.
    ViewMissing,
    ViewConflict,
    /// The reference `QueryBudgetExceeded`.
    QueryBudget,
    /// Sync outbox contract failure (queue full, privacy block, …); see [`sync_outbox`].
    Outbox(sync_outbox::OutboxError),
    Io(std::io::Error),
    Database(rusqlite::Error),
    Crypto(kapi_crypto::Error),
}
/// Variant names only: wrapped errors may quote SQL (including `PRAGMA key`) or paths.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked => f.write_str("Locked"),
            Self::Unlock => f.write_str("Unlock"),
            Self::Invalid => f.write_str("Invalid"),
            Self::PasswordTooShort => f.write_str("PasswordTooShort"),
            Self::KeyfileExists => f.write_str("KeyfileExists"),
            Self::KeyfileRollback => f.write_str("KeyfileRollback"),
            Self::KeyfileFormat => f.write_str("KeyfileFormat"),
            Self::DeviceExists => f.write_str("DeviceExists"),
            Self::Backend => f.write_str("Backend"),
            Self::Value(_) => f.write_str("Value(..)"),
            Self::Conflict(_) => f.write_str("Conflict(..)"),
            Self::SchemaVersion(m) => write!(f, "SchemaVersion({m})"),
            Self::ViewMissing => f.write_str("ViewMissing"),
            Self::ViewConflict => f.write_str("ViewConflict"),
            Self::QueryBudget => f.write_str("QueryBudget"),
            Self::Outbox(e) => write!(f, "Outbox({e:?})"),
            Self::Io(e) => write!(f, "Io({:?})", e.kind()),
            Self::Database(_) => f.write_str("Database(..)"),
            Self::Crypto(e) => write!(f, "Crypto({e:?})"),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Value(message) | Self::Conflict(message) => message,
            Self::SchemaVersion(message) => message,
            Self::Locked => "kapi kilitli",
            Self::Unlock => "Kasa açılamadı",
            Self::Invalid => "Geçersiz değer veya biçim",
            Self::PasswordTooShort => {
                return write!(f, "Parola en az {MIN_PASSWORD} karakter olmalı")
            }
            Self::KeyfileExists => "Anahtar dosyası zaten var",
            Self::KeyfileRollback => "Anahtar dosyası eski bir sürüme döndürülmüş",
            Self::KeyfileFormat => "Anahtar dosyası farklı bir kapi sürümünün biçiminde",
            Self::DeviceExists => "Cihaz zaten kayıtlı",
            Self::Backend => "Anahtar zinciri kullanılamıyor",
            Self::ViewMissing => "Görünüm bulunamadı",
            Self::ViewConflict => "Görünüm değiştirilemez",
            Self::QueryBudget => "Sorgu bütçesi aşıldı; tarih aralığını daralt.",
            Self::Outbox(e) => e.message(),
            Self::Io(_) => "Dosya işlemi başarısız",
            Self::Database(_) => "Veritabanı işlemi başarısız",
            Self::Crypto(_) => "Kripto işlemi başarısız",
        })
    }
}
impl std::error::Error for Error {}
impl Error {
    /// reference-visible class name, for parity tests (`type(exc).__name__`).
    pub fn class_name(&self) -> &'static str {
        match self {
            Self::Conflict(_) => "OwnershipConflict",
            Self::Value(_) | Self::Invalid => "ValueError",
            Self::Locked => "LockedError",
            Self::Unlock => "UnlockError",
            Self::SchemaVersion(_) => "SchemaVersionError",
            Self::ViewMissing => "ViewMissing",
            Self::ViewConflict => "ViewConflict",
            Self::QueryBudget => "QueryBudgetExceeded",
            Self::Outbox(_) => "SyncOutboxError",
            _ => "Error",
        }
    }
}
impl From<sync_outbox::OutboxError> for Error {
    fn from(e: sync_outbox::OutboxError) -> Self {
        Self::Outbox(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}
impl From<kapi_crypto::Error> for Error {
    fn from(e: kapi_crypto::Error) -> Self {
        Self::Crypto(e)
    }
}
impl From<kapi_model::TimeError> for Error {
    fn from(e: kapi_model::TimeError) -> Self {
        Self::Value(e.to_string())
    }
}
impl From<kapi_model::ModelError> for Error {
    fn from(e: kapi_model::ModelError) -> Self {
        Self::Value(e.0)
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}
