//! What the importer needs from the owner-signed control state (SENKRON-PROTOKOL §2.2,
//! §6 step 2–3, §4.5, §4.6).
//!
//! The real control chain (a separate module of `kapi-sync`) plugs in later by
//! implementing [`Trust`]; the importer never reads control records itself. Everything
//! here is **already verified state**: a device key pinned by the owner chain, a source
//! owner per generation, the current data epoch, and the lookup of root-signed
//! `tombstone_authorize` / `purge_authorize` / `source_grant` changes. Tests use an
//! in-memory fake.
use kapi_crypto::Key;
use kapi_sync::model::{Authorization, Purge, SourceHandoff, Target};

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

pub trait Trust {
    /// The group this device belongs to.
    fn group_id(&self) -> String;
    /// Highest control revision applied locally.
    fn control_revision(&self) -> u64;
    /// `None`: unknown device (its key is never taken from a packet; wait for control).
    fn device(&self, device_id: &str) -> Option<DeviceTrust>;
    /// Every device id the control chain knows (revoked ones included). The folder scanner
    /// opens these directly when the root listing is cut short, so a large root cannot hide
    /// a known device (A.6). The default is empty (no direct opens).
    fn known_device_ids(&self) -> Vec<String> {
        Vec::new()
    }
    /// `K_packet[epoch]`; `None` is `WAIT_KEY`.
    fn packet_key(&self, key_epoch: u64) -> Option<Key>;
    /// `None`: source not (yet) known from the control chain.
    fn source(&self, source_id: &str) -> Option<SourceTrust>;
    /// `None`: that generation is not known yet.
    fn generation_owner(&self, source_id: &str, generation: u64) -> Option<GenerationOwner>;
    /// Root-signed `tombstone_authorize` for exactly this source and target.
    fn tombstone_authorized(
        &self,
        authorization: &Authorization,
        source_id: &str,
        target: &Target,
    ) -> Check;
    /// Root-signed `purge_authorize` matching `purge_id`, scope, cutoff and epoch.
    fn purge_authorized(
        &self,
        authorization: &Authorization,
        source_id: &str,
        purge: &Purge,
    ) -> Check;
    /// Root-signed `source_grant` bound to this handoff (id, the record's device/seq,
    /// `to_device_id`, new generation, closing `last_seq`).
    fn handoff_granted(
        &self,
        source_id: &str,
        handoff: &SourceHandoff,
        author: &str,
        seq: u64,
    ) -> Check;
    /// Root-signed `source_grant` (mode `handoff`) naming this `handoff_id` for this
    /// source with `from_device_id == author`: the only way a `handoff.chunk` may be
    /// staged. `Unknown` while the grant has not arrived. The default denies.
    fn handoff_chunk_granted(&self, _source_id: &str, _handoff_id: &str, _author: &str) -> Check {
        Check::No
    }
    /// K14: the cutoff of the root-signed `history_grant` of `device_id` (SENKRON-PROTOKOL
    /// §4.9): the latest event start time it may publish for a source it does not own. The
    /// default `None` denies (no grant, or a build without the grant type).
    fn history_cutoff(&self, _device_id: &str) -> Option<kapi_model::Utc> {
        None
    }
    /// `from_device_id` of the root-signed `handoff` grant that names `handoff_id`, if the
    /// control chain holds one. Staging slots are accounted per this device (A.6); the
    /// default `None` leaves a staged handoff to the global limit only.
    fn handoff_grant_from(&self, _handoff_id: &str) -> Option<String> {
        None
    }
}
