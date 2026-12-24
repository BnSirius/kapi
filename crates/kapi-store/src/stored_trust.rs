//! The trusted control state: the persisted control chain ([`sync_control`], replayed
//! into a [`ControlState`]) plus the stored group key of every epoch.
//!
//! A [`StoredTrust`] is a **snapshot**: load it, hand it to the importer, and load a new one
//! after a control revision was accepted (the importer never mutates it). It holds no
//! secret other than `G[e]`, wiped on drop by [`Key`]. While a `CONTROL_FORK` is recorded
//! every lookup answers "unknown", so nothing new is applied until the owner resolves it.
use crate::{sync_control, Database, Result};
use kapi_crypto::Key;
use kapi_sync::control::{ControlState, Role, Status};
use kapi_sync::model::{Authorization, Purge, SourceHandoff, Target};
use kapi_sync::packet::packet_key;
use std::collections::BTreeMap;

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

/// Read-only view of persisted sync trust.
pub struct StoredTrust {
    state: ControlState,
    keys: BTreeMap<u64, Key>,
    halted: bool,
}

impl StoredTrust {
    /// `None` when the vault has no pinned anchor (not part of a group).
    pub fn load(db: &Database) -> Result<Option<Self>> {
        db.read(|c| {
            let Some(state) = sync_control::load_state(c)? else {
                return Ok(None);
            };
            Ok(Some(Self {
                state,
                keys: sync_control::group_keys(c)?,
                halted: sync_control::fork(c)?.is_some(),
            }))
        })
    }
    pub fn from_parts(state: ControlState, keys: BTreeMap<u64, Key>, halted: bool) -> Self {
        Self {
            state,
            keys,
            halted,
        }
    }
    #[doc(hidden)]
    pub fn without_history_grants(&self) -> Self {
        let keys = self
            .keys
            .iter()
            .filter_map(|(&epoch, key)| Some((epoch, Key::from_slice(key.bytes()).ok()?)))
            .collect();
        Self {
            state: self.state.without_history_grants(),
            keys,
            halted: self.halted,
        }
    }
    pub fn state(&self) -> &ControlState {
        &self.state
    }
    pub fn halted(&self) -> bool {
        self.halted
    }
    fn unknown_or_no(&self, authorization: &Authorization) -> Check {
        if authorization.control_revision > self.state.head_revision() {
            Check::Unknown
        } else {
            Check::No
        }
    }

    pub fn group_id(&self) -> String {
        self.state.group_id().to_owned()
    }
    pub fn control_revision(&self) -> u64 {
        self.state.head_revision()
    }
    pub fn known_device_ids(&self) -> Vec<String> {
        if self.halted {
            return Vec::new();
        }
        self.state.devices().map(|d| d.device_id.clone()).collect()
    }
    pub fn device(&self, device_id: &str) -> Option<DeviceTrust> {
        if self.halted {
            return None;
        }
        let d = self.state.device(device_id)?;
        let status = match d.status {
            Status::Active => DeviceStatus::Active,
            Status::Revoked => DeviceStatus::Revoked,
            // `pending` never reaches a control document; treat it as not known.
            Status::Pending => return None,
        };
        let role = match d.role {
            Role::Desktop => DeviceRole::Member,
            Role::Server => DeviceRole::Server,
        };
        Some(DeviceTrust {
            sign_pk: d.sign_pk,
            status,
            role,
        })
    }
    pub fn packet_key(&self, key_epoch: u64) -> Option<Key> {
        if self.halted {
            return None;
        }
        packet_key(self.keys.get(&key_epoch)?).ok()
    }
    pub fn source(&self, source_id: &str) -> Option<SourceTrust> {
        if self.halted {
            return None;
        }
        self.state.source(source_id).map(|s| SourceTrust {
            provider: s.source.clone(),
            generation: s.owner_generation,
            data_epoch: s.data_epoch,
        })
    }
    pub fn generation_owner(&self, source_id: &str, generation: u64) -> Option<GenerationOwner> {
        if self.halted {
            return None;
        }
        self.state
            .owner_of_generation(source_id, generation)
            .map(|(device_id, last_seq)| GenerationOwner {
                device_id: device_id.to_owned(),
                last_seq,
            })
    }
    pub fn history_cutoff(&self, device_id: &str) -> Option<kapi_model::Utc> {
        if self.halted {
            return None;
        }
        let grant = self.state.history_grant(device_id)?;
        kapi_sync::canonical::parse_timestamp(&grant.cutoff).ok()
    }
    pub fn tombstone_authorized(
        &self,
        authorization: &Authorization,
        source_id: &str,
        target: &Target,
    ) -> Check {
        if self.halted {
            return Check::Unknown;
        }
        match self
            .state
            .tombstone_authorization(authorization.control_revision, &authorization.change_id)
        {
            None => self.unknown_or_no(authorization),
            Some(a) if a.source_id == source_id && a.target == *target => Check::Yes,
            Some(_) => Check::No,
        }
    }
    pub fn purge_authorized(
        &self,
        authorization: &Authorization,
        source_id: &str,
        purge: &Purge,
    ) -> Check {
        if self.halted {
            return Check::Unknown;
        }
        match self
            .state
            .purge_authorization(authorization.control_revision, &authorization.change_id)
        {
            None => self.unknown_or_no(authorization),
            Some(a)
                if a.purge_id == purge.purge_id
                    && a.scope.source_id == source_id
                    && a.scope == purge.scope
                    && a.new_data_epoch == purge.new_data_epoch
                    && a.cutoff == purge.cutoff =>
            {
                Check::Yes
            }
            Some(_) => Check::No,
        }
    }
    pub fn handoff_granted(
        &self,
        source_id: &str,
        handoff: &SourceHandoff,
        author: &str,
        seq: u64,
    ) -> Check {
        if self.halted {
            return Check::Unknown;
        }
        let Some(entry) = self.state.source(source_id) else {
            return Check::Unknown;
        };
        if handoff.source_id != source_id
            || handoff.from_device_id != author
            || handoff.final_seq != seq
            || handoff.to_generation != handoff.from_generation + 1
        {
            return Check::No;
        }
        if handoff.to_generation > entry.owner_generation {
            return Check::Unknown;
        }
        let closed = entry.previous_owners.iter().any(|p| {
            p.generation == handoff.from_generation
                && p.device_id == handoff.from_device_id
                && p.last_seq == handoff.final_seq
        });
        let target = self
            .state
            .owner_of_generation(source_id, handoff.to_generation)
            .is_some_and(|(device, _)| device == handoff.to_device_id);
        if closed && target && self.state.handoff_known(&handoff.handoff_id) {
            Check::Yes
        } else {
            Check::No
        }
    }
    pub fn handoff_grant_from(&self, handoff_id: &str) -> Option<String> {
        if self.halted {
            return None;
        }
        self.state
            .handoff_grant(handoff_id)
            .map(|(_, from)| from.to_owned())
    }
    pub(crate) fn is_handoff_from_revoked(&self, handoff_id: &str) -> bool {
        self.handoff_grant_from(handoff_id)
            .and_then(|from| self.device(&from))
            .is_some_and(|d| d.status == DeviceStatus::Revoked)
    }
    pub fn handoff_chunk_granted(&self, source_id: &str, handoff_id: &str, author: &str) -> Check {
        if self.halted {
            return Check::Unknown;
        }
        match self.state.handoff_grant(handoff_id) {
            None => Check::Unknown,
            Some((source, from)) if source == source_id && from == author => Check::Yes,
            Some(_) => Check::No,
        }
    }
}
