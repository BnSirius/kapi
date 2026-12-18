//! What the importer needs from the owner-signed control state (SENKRON-PROTOKOL §2.2,
//! §6 step 2–3, §4.5, §4.6).
//!
//! [`crate::StoredTrust`] serves this already-verified state directly: device keys pinned by
//! the owner chain, source owners per generation, the current data epoch, and the lookup of
//! root-signed `tombstone_authorize` / `purge_authorize` / `source_grant` changes.

/// Control documents are at most 256 KiB (§8 table).
pub const MAX_CONTROL_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    Active,
    /// Revoked devices never get a new apply (hard reject).
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRole {
    Member,
    /// Receive-only peer (the VDS). Informational for the importer.
    Server,
}

/// A device as the control chain pinned it.
#[derive(Debug, Clone)]
pub struct DeviceTrust {
    pub sign_pk: [u8; 32],
    pub status: DeviceStatus,
    pub role: DeviceRole,
}

/// Current head of a source instance.
#[derive(Debug, Clone)]
pub struct SourceTrust {
    /// Provider name (`activitywatch`, `lastfm`, ...). Fixed for a `source_id`.
    pub provider: String,
    /// Current wire owner generation.
    pub generation: u64,
    pub data_epoch: u64,
}

/// Owner of one source generation. Past owners are valid only up to the signed closing
/// `last_seq` (§4).
#[derive(Debug, Clone)]
pub struct GenerationOwner {
    pub device_id: String,
    /// `None` while the generation is still open.
    pub last_seq: Option<u64>,
}

/// Answer to an authorization lookup. `Unknown` means the control revision that would
/// carry the answer has not been received yet (the packet waits, `WAIT_CONTROL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Yes,
    No,
    Unknown,
}
