//! Owner-signed control chain (roadmap step 5.8 core, SENKRON-PROTOKOL §2.1, §2.2, §2.4).
//!
//! Pure library: no storage, clock or network.
//!
//! * [`dto`]: the document, strict parse, `CJ` encoding, Ed25519 signing
//! * [`state`]: validated chain state, [`ControlState::accept`] (one step of the chain),
//!   the owner-side builder [`ControlState::build_next`] and the query API
//!
//! There is no TOFU: a state starts from a [`TrustAnchor`] (pinned `group_id` + owner
//! public key) at virtual revision 0 and only documents signed by that key advance it.
mod dto;
mod state;

#[cfg(test)]
mod golden;

pub use dto::{
    is_transferable, new_change_id, sha256_hex, Change, ChangeBody, ControlDoc, Device, GrantMode,
    MigrationAuthor, PreviousOwner, Role, SourceEntry, SourceGrant, Status, CONTROL_SOURCES,
    CONTROL_VERSION, MAX_CONTROL_BYTES, MAX_DEVICES, MAX_SOURCES, SIGN_DOMAIN,
};
pub use state::{
    Accepted, Built, ControlState, HistoryAuth, MigrationAuth, PurgeAuth, TombstoneAuth,
    TrustAnchor,
};

use crate::error::Error;
use std::fmt;

/// Fixed, data-free error codes of the control chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlError {
    /// Parse / shape / limit failure of the document (code of the wrapped error).
    Wire(Error),
    BadSignature,
    WrongGroup,
    /// Same revision, different signed digest.
    Fork,
    /// Revision gap: earlier documents are missing.
    WaitControl,
    PrevHash,
    /// `key_epoch` is not the previous epoch, or the rotated one.
    Epoch,
    ChangeIdReused,
    /// `revoke` without a `rotate` in the same revision.
    RotateRequired,
    /// More than one rotate, wrong `old_epoch` (new = old + 1 is a shape rule).
    RotateInvalid,
    AdmitExists,
    /// A signing or key-agreement public key is already used by another device.
    DuplicateKey,
    /// An admitted signing key is weak (small order) or not a curve point.
    WeakKey,
    /// Revoke of an unknown or already revoked device.
    RevokeInvalid,
    DeviceUnknown,
    DeviceNotActive,
    DeviceRemoved,
    /// Role or admitted revision of an existing device changed.
    DeviceMutated,
    /// A device entry the changes do not explain.
    DeviceUnexplained,
    /// `sign_pk`, `kx_pk` or `kx_pq_pk` of an existing device changed.
    KeyChange,
    RevokedReactivated,
    /// `pending` is never produced by any change.
    StatusPending,
    SourceUnknown,
    SourceExists,
    SourceRemoved,
    SourceUnexplained,
    SourceNotTransferable,
    /// Second cloud source of a provider that already has one.
    ProviderDuplicate,
    /// Owner/generation/source name of a handoff or forced grant does not match the
    /// current entry, or two grants touch one source in one revision.
    GrantMismatch,
    ForcedNotRevoked,
    HandoffIdReused,
    PurgeInvalid,
    PurgeIdReused,
    TombstoneInvalid,
    MigrationInvalid,
    MigrationIdReused,
    /// `history_grant` for a device that is unknown, not an active desktop, or already has one.
    HistoryInvalid,
}

impl ControlError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Wire(e) => e.code(),
            Self::BadSignature => "CONTROL_BAD_SIGNATURE",
            Self::WrongGroup => "CONTROL_WRONG_GROUP",
            Self::Fork => "CONTROL_FORK",
            Self::WaitControl => "WAIT_CONTROL",
            Self::PrevHash => "CONTROL_PREV_HASH",
            Self::Epoch => "CONTROL_EPOCH",
            Self::ChangeIdReused => "CONTROL_CHANGE_ID_REUSED",
            Self::RotateRequired => "CONTROL_ROTATE_REQUIRED",
            Self::RotateInvalid => "CONTROL_ROTATE_INVALID",
            Self::AdmitExists => "CONTROL_ADMIT_EXISTS",
            Self::DuplicateKey => "CONTROL_DUPLICATE_KEY",
            Self::WeakKey => "CONTROL_WEAK_KEY",
            Self::RevokeInvalid => "CONTROL_REVOKE_INVALID",
            Self::DeviceUnknown => "CONTROL_DEVICE_UNKNOWN",
            Self::DeviceNotActive => "CONTROL_DEVICE_NOT_ACTIVE",
            Self::DeviceRemoved => "CONTROL_DEVICE_REMOVED",
            Self::DeviceMutated => "CONTROL_DEVICE_MUTATED",
            Self::DeviceUnexplained => "CONTROL_DEVICE_UNEXPLAINED",
            Self::KeyChange => "CONTROL_KEY_CHANGE",
            Self::RevokedReactivated => "CONTROL_REVOKED_REACTIVATED",
            Self::StatusPending => "CONTROL_STATUS_PENDING",
            Self::SourceUnknown => "CONTROL_SOURCE_UNKNOWN",
            Self::SourceExists => "CONTROL_SOURCE_EXISTS",
            Self::SourceRemoved => "CONTROL_SOURCE_REMOVED",
            Self::SourceUnexplained => "CONTROL_SOURCE_UNEXPLAINED",
            Self::SourceNotTransferable => "CONTROL_SOURCE_NOT_TRANSFERABLE",
            Self::ProviderDuplicate => "CONTROL_PROVIDER_DUPLICATE",
            Self::GrantMismatch => "CONTROL_GRANT_MISMATCH",
            Self::ForcedNotRevoked => "CONTROL_FORCED_NOT_REVOKED",
            Self::HandoffIdReused => "CONTROL_HANDOFF_REUSED",
            Self::PurgeInvalid => "CONTROL_PURGE_INVALID",
            Self::PurgeIdReused => "CONTROL_PURGE_REUSED",
            Self::TombstoneInvalid => "CONTROL_TOMBSTONE_INVALID",
            Self::MigrationInvalid => "CONTROL_MIGRATION_INVALID",
            Self::MigrationIdReused => "CONTROL_MIGRATION_REUSED",
            Self::HistoryInvalid => "CONTROL_HISTORY_INVALID",
        }
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ControlError {}
impl From<Error> for ControlError {
    fn from(error: Error) -> Self {
        Self::Wire(error)
    }
}

pub type Result<T> = std::result::Result<T, ControlError>;
