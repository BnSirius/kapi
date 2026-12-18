use crate::probe::Point;
use std::fmt;

#[derive(Debug)]
pub enum Error {
    Store(kapi_store::Error),
    Sync(kapi_sync::Error),
    /// `sync_group` row missing: sync is off.
    NotEnabled,
    /// DB and stored packets disagree (gap, wrong prev hash). Production stops.
    ChainBroken(&'static str),
    /// Evidence that the chain is ahead of this database (backup restore, §3.2 end).
    /// Production stops; a new device identity is required.
    DbBehindChain,
    /// A different packet already owns the final name.
    LocalFork,
    /// Directory `fsync` is not supported by the target.
    UnsupportedDurability,
    /// Another publisher holds the device directory.
    Locked,
    /// Symlink or non-directory where a real directory is required.
    UnsafePath(&'static str),
    Io {
        op: &'static str,
        errno: i32,
    },
    /// Stored or supplied packet bytes are not what the DB row claims.
    BadPacket(&'static str),
    /// Test crash point fired; the operation was abandoned without cleanup.
    Injected(Point),
    // ---- importer (5.6) ----
    /// Packet's group is not ours.
    WrongGroup,
    /// Author device is revoked.
    Revoked,
    /// Author announced its departure (`device.leave`, K6b); nothing past that record is
    /// accepted from it.
    DeviceLeft,
    /// Author is not entitled to this source/record (impersonation, wrong owner,
    /// past the closing seq, own packet reflected back).
    Unauthorized,
    /// Same range with another hash, or expected first with another `prev` hash. The
    /// author is halted until the owner resolves it.
    ChainFork,
    /// `first <= applied < last`: partial overlap, nothing applied.
    Overlap,
    /// `last <= applied`, hash unknown: repackaged old data.
    ReplayOrFork,
    /// The author was halted by an earlier `CHAIN_FORK`.
    AuthorHalted,
    OpConflict,
    EventConflict,
    SnapshotConflict,
    HandoffConflict,
    PurgeConflict,
    /// Pending/staging quota exhausted (HTTP 429 analogue): not applied, no ACK.
    Quota,
    /// Test fault point of the importer.
    ImportInjected(&'static str),
}
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Store(_) => "SYNC_STORE",
            Self::Sync(e) => e.code(),
            Self::NotEnabled => "SYNC_NOT_ENABLED",
            Self::ChainBroken(_) => "SYNC_CHAIN_BROKEN",
            Self::DbBehindChain => "SYNC_DB_BEHIND_CHAIN",
            Self::LocalFork => "LOCAL_FORK",
            Self::UnsupportedDurability => "UNSUPPORTED_DURABILITY",
            Self::Locked => "SYNC_PUBLISHER_LOCKED",
            Self::UnsafePath(_) => "SYNC_UNSAFE_PATH",
            Self::Io { .. } => "SYNC_IO",
            Self::BadPacket(_) => "SYNC_BAD_PACKET",
            Self::Injected(_) => "SYNC_INJECTED",
            Self::WrongGroup => "WRONG_GROUP",
            Self::Revoked => "DEVICE_REVOKED",
            Self::DeviceLeft => "DEVICE_LEFT",
            Self::Unauthorized => "NOT_AUTHORIZED",
            Self::ChainFork => "CHAIN_FORK",
            Self::Overlap => "OVERLAP",
            Self::ReplayOrFork => "REPLAY_OR_FORK",
            Self::AuthorHalted => "AUTHOR_HALTED",
            Self::OpConflict => "OP_CONFLICT",
            Self::EventConflict => "EVENT_CONFLICT",
            Self::SnapshotConflict => "SNAPSHOT_CONFLICT",
            Self::HandoffConflict => "HANDOFF_CONFLICT",
            Self::PurgeConflict => "PURGE_CONFLICT",
            Self::Quota => "QUOTA",
            Self::ImportInjected(_) => "SYNC_IMPORT_INJECTED",
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChainBroken(m) | Self::UnsafePath(m) | Self::BadPacket(m) => {
                write!(f, "{}: {m}", self.code())
            }
            Self::Io { op, errno } => write!(f, "{}: {op} (errno {errno})", self.code()),
            Self::Injected(p) => write!(f, "{}: {p:?}", self.code()),
            Self::ImportInjected(p) => write!(f, "{}: {p}", self.code()),
            _ => f.write_str(self.code()),
        }
    }
}
impl std::error::Error for Error {}
impl From<kapi_store::Error> for Error {
    fn from(e: kapi_store::Error) -> Self {
        Self::Store(e)
    }
}
impl From<kapi_sync::Error> for Error {
    fn from(e: kapi_sync::Error) -> Self {
        Self::Sync(e)
    }
}
impl From<kapi_store::sync_apply::ApplyError> for Error {
    fn from(e: kapi_store::sync_apply::ApplyError) -> Self {
        use kapi_store::sync_apply::ApplyError;
        match e {
            ApplyError::Store(err) => Self::Store(err),
            ApplyError::Sync(err) => Self::Sync(err),
            ApplyError::Unauthorized => Self::Unauthorized,
            ApplyError::OpConflict => Self::OpConflict,
            ApplyError::EventConflict => Self::EventConflict,
            ApplyError::SnapshotConflict => Self::SnapshotConflict,
            ApplyError::HandoffConflict => Self::HandoffConflict,
            ApplyError::PurgeConflict => Self::PurgeConflict,
            ApplyError::Quota => Self::Quota,
        }
    }
}
