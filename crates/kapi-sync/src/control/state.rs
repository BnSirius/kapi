//! Validated control-chain state: step validation, owner-side builder, queries.
use super::dto::{
    is_transferable, sha256_hex, Change, ChangeBody, ControlDoc, Device, GrantMode,
    MigrationAuthor, PreviousOwner, Role, SourceEntry, SourceGrant, Status, MAX_CONTROL_BYTES,
    MAX_DEVICES, MAX_SOURCES,
};
use super::{ControlError as E, Result};
use crate::canonical::ZERO_SHA256;
use crate::error::Error;
use crate::model::{PurgeScope, Target, VectorEntry};
use kapi_crypto::Key;
use std::collections::{BTreeMap, BTreeSet};

/// Pinned out of band during pairing; the folder never supplies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustAnchor {
    pub group_id: String,
    pub owner_pk: [u8; 32],
}
impl TrustAnchor {
    pub fn new(group_id: &str, owner_pk: [u8; 32]) -> Result<Self> {
        if !crate::canonical::is_uuid(group_id, Some(4)) {
            return Err(Error::Schema.into());
        }
        Ok(Self {
            group_id: group_id.to_owned(),
            owner_pk,
        })
    }
    /// Display fingerprint: `SHA256(owner_pk)`, lowercase hex.
    pub fn fingerprint(&self) -> String {
        sha256_hex(&self.owner_pk)
    }
}

/// `tombstone_authorize` as stored: referenced by `{control_revision, change_id}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TombstoneAuth {
    pub control_revision: u64,
    pub change_id: String,
    pub source_id: String,
    pub target: Target,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeAuth {
    pub control_revision: u64,
    pub change_id: String,
    pub purge_id: String,
    pub scope: PurgeScope,
    pub new_data_epoch: u64,
    pub cutoff: Vec<VectorEntry>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationAuth {
    pub control_revision: u64,
    pub change_id: String,
    pub migration_id: String,
    pub uploader_device_id: String,
    pub server_device_id: String,
    pub authors: Vec<MigrationAuthor>,
    pub expires_at: String,
}

/// `history_grant` as stored (K14): at most one per device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryAuth {
    pub control_revision: u64,
    pub change_id: String,
    pub device_id: String,
    /// Latest event start time (UTC, canonical text) the device may publish as history.
    pub cutoff: String,
}

/// Trusted state after the last accepted document (revision 0 = nothing yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlState {
    anchor: TrustAnchor,
    revision: u64,
    head_sha256: String,
    key_epoch: u64,
    devices: BTreeMap<String, Device>,
    sources: BTreeMap<String, SourceEntry>,
    change_ids: BTreeSet<String>,
    /// `handoff_id` -> `(source_id, from_device_id)` of the accepted `handoff` grant.
    handoff_ids: BTreeMap<String, (String, String)>,
    tombstones: BTreeMap<String, TombstoneAuth>,
    purges: BTreeMap<String, PurgeAuth>,
    migrations: BTreeMap<String, MigrationAuth>,
    /// K14: `device_id` -> its (only) `history_grant`.
    histories: BTreeMap<String, HistoryAuth>,
}

/// Outcome of [`ControlState::accept`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accepted {
    /// Valid next revision; the caller persists the document and swaps the state.
    Advanced(Box<ControlState>),
    /// Exactly the current head again: no side effect.
    Duplicate,
    /// Older revision: no side effect.
    Stale,
}

/// An owner-built document, already self-verified through [`ControlState::accept`].
#[derive(Debug, Clone)]
pub struct Built {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub document: ControlDoc,
    pub state: ControlState,
}

fn is_cloud(source: &str) -> bool {
    source != "activitywatch"
}

impl ControlState {
    /// Virtual revision 0: no devices or sources, initial key epoch 1.
    pub fn new(anchor: TrustAnchor) -> Self {
        Self {
            anchor,
            revision: 0,
            head_sha256: ZERO_SHA256.to_owned(),
            key_epoch: 1,
            devices: BTreeMap::new(),
            sources: BTreeMap::new(),
            change_ids: BTreeSet::new(),
            handoff_ids: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            purges: BTreeMap::new(),
            migrations: BTreeMap::new(),
            histories: BTreeMap::new(),
        }
    }

    /// Replay stored documents (revision order) onto a fresh state. Anything that is
    /// not an advance fails: stored chains must be exact.
    pub fn replay(anchor: TrustAnchor, documents: &[Vec<u8>]) -> Result<Self> {
        let mut state = Self::new(anchor);
        for bytes in documents {
            match state.accept(bytes)? {
                Accepted::Advanced(next) => state = *next,
                _ => return Err(E::WaitControl),
            }
        }
        Ok(state)
    }

    // ---- queries ------------------------------------------------------------

    pub fn group_id(&self) -> &str {
        &self.anchor.group_id
    }
    pub fn owner_pk(&self) -> &[u8; 32] {
        &self.anchor.owner_pk
    }
    pub fn anchor(&self) -> &TrustAnchor {
        &self.anchor
    }
    pub fn head_revision(&self) -> u64 {
        self.revision
    }
    /// `SHA256(CJ(head))`; 64 zeros before the first document.
    pub fn head_sha256(&self) -> &str {
        &self.head_sha256
    }
    pub fn key_epoch(&self) -> u64 {
        self.key_epoch
    }
    pub fn device(&self, device_id: &str) -> Option<&Device> {
        self.devices.get(device_id)
    }
    pub fn devices(&self) -> impl Iterator<Item = &Device> {
        self.devices.values()
    }
    pub fn device_sign_pk(&self, device_id: &str) -> Option<&[u8; 32]> {
        self.device(device_id).map(|d| &d.sign_pk)
    }
    pub fn device_status(&self, device_id: &str) -> Option<Status> {
        self.device(device_id).map(|d| d.status)
    }
    pub fn device_role(&self, device_id: &str) -> Option<Role> {
        self.device(device_id).map(|d| d.role)
    }
    pub fn is_active(&self, device_id: &str) -> bool {
        self.device_status(device_id) == Some(Status::Active)
    }
    pub fn source(&self, source_id: &str) -> Option<&SourceEntry> {
        self.sources.get(source_id)
    }
    pub fn sources(&self) -> impl Iterator<Item = &SourceEntry> {
        self.sources.values()
    }
    /// Current `(owner_device_id, owner_generation, data_epoch)`.
    pub fn source_owner(&self, source_id: &str) -> Option<(&str, u64, u64)> {
        self.source(source_id)
            .map(|s| (s.owner_device_id.as_str(), s.owner_generation, s.data_epoch))
    }
    /// Owner of `generation` (current or past) with its closing `last_seq` (`None` for
    /// the current generation).
    pub fn owner_of_generation(
        &self,
        source_id: &str,
        generation: u64,
    ) -> Option<(&str, Option<u64>)> {
        let s = self.source(source_id)?;
        if generation == s.owner_generation {
            return Some((&s.owner_device_id, None));
        }
        s.previous_owners
            .iter()
            .find(|p| p.generation == generation)
            .map(|p| (p.device_id.as_str(), Some(p.last_seq)))
    }
    pub fn tombstone_authorization(
        &self,
        control_revision: u64,
        change_id: &str,
    ) -> Option<&TombstoneAuth> {
        self.tombstones
            .get(change_id)
            .filter(|a| a.control_revision == control_revision)
    }
    pub fn purge_authorization(
        &self,
        control_revision: u64,
        change_id: &str,
    ) -> Option<&PurgeAuth> {
        self.purges
            .get(change_id)
            .filter(|a| a.control_revision == control_revision)
    }
    /// Whether a `handoff`-mode `source_grant` with this id was accepted.
    pub fn handoff_known(&self, handoff_id: &str) -> bool {
        self.handoff_ids.contains_key(handoff_id)
    }
    /// `(source_id, from_device_id)` of the accepted `handoff` grant with this id.
    pub fn handoff_grant(&self, handoff_id: &str) -> Option<(&str, &str)> {
        self.handoff_ids
            .get(handoff_id)
            .map(|(source, from)| (source.as_str(), from.as_str()))
    }
    /// Every purge the owner authorized, in change-id order.
    pub fn purges(&self) -> impl Iterator<Item = &PurgeAuth> {
        self.purges.values()
    }
    pub fn purge_by_id(&self, purge_id: &str) -> Option<&PurgeAuth> {
        self.purges.values().find(|a| a.purge_id == purge_id)
    }
    /// K14: the owner-signed permission of `device_id` to publish its pre-join cloud history.
    pub fn history_grant(&self, device_id: &str) -> Option<&HistoryAuth> {
        self.histories.get(device_id)
    }
    #[doc(hidden)]
    pub fn without_history_grants(&self) -> Self {
        let mut copy = self.clone();
        copy.histories.clear();
        copy
    }
    pub fn migration_grant(&self, migration_id: &str) -> Option<&MigrationAuth> {
        self.migrations
            .values()
            .find(|a| a.migration_id == migration_id)
    }

    // ---- chain step ---------------------------------------------------------

    /// Validate the published bytes of one control document against this state.
    pub fn accept(&self, bytes: &[u8]) -> Result<Accepted> {
        let doc = ControlDoc::parse(bytes)?;
        if doc.group_id != self.anchor.group_id {
            return Err(E::WrongGroup);
        }
        doc.verify(&self.anchor.owner_pk)
            .map_err(|_| E::BadSignature)?;
        let digest = sha256_hex(bytes);
        if doc.revision == self.revision {
            return if digest == self.head_sha256 {
                Ok(Accepted::Duplicate)
            } else {
                Err(E::Fork)
            };
        }
        if doc.revision < self.revision {
            return Ok(Accepted::Stale);
        }
        if doc.revision > self.revision + 1 {
            return Err(E::WaitControl);
        }
        if doc.prev_control_sha256 != self.head_sha256 {
            return Err(E::PrevHash);
        }
        let mut next = self.derive(doc.revision, &doc.changes)?;
        next.check_document(self, &doc)?;
        next.head_sha256 = digest;
        Ok(Accepted::Advanced(Box::new(next)))
    }

    /// Document contents must equal what the changes produce: nothing more, nothing less.
    fn check_document(&self, base: &Self, doc: &ControlDoc) -> Result<()> {
        if doc.devices.iter().any(|d| d.status == Status::Pending) {
            return Err(E::StatusPending);
        }
        if doc.key_epoch != self.key_epoch {
            return Err(E::Epoch);
        }
        let doc_devices: BTreeMap<&str, &Device> = doc
            .devices
            .iter()
            .map(|d| (d.device_id.as_str(), d))
            .collect();
        for old in base.devices.values() {
            let Some(new) = doc_devices.get(old.device_id.as_str()) else {
                return Err(E::DeviceRemoved);
            };
            if new.sign_pk != old.sign_pk || new.kx_pk != old.kx_pk || new.kx_pq_pk != old.kx_pq_pk
            {
                return Err(E::KeyChange);
            }
            if old.status == Status::Revoked && new.status == Status::Active {
                return Err(E::RevokedReactivated);
            }
            if new.role != old.role || new.admitted_revision != old.admitted_revision {
                return Err(E::DeviceMutated);
            }
        }
        if doc.devices.len() != self.devices.len()
            || !doc
                .devices
                .iter()
                .all(|d| self.devices.get(&d.device_id) == Some(d))
        {
            return Err(E::DeviceUnexplained);
        }
        let doc_sources: BTreeSet<&str> =
            doc.sources.iter().map(|s| s.source_id.as_str()).collect();
        if base
            .sources
            .keys()
            .any(|id| !doc_sources.contains(id.as_str()))
        {
            return Err(E::SourceRemoved);
        }
        if doc.sources.len() != self.sources.len()
            || !doc
                .sources
                .iter()
                .all(|s| self.sources.get(&s.source_id) == Some(s))
        {
            return Err(E::SourceUnexplained);
        }
        Ok(())
    }

    /// Apply `changes` to this state as revision `revision`. Changes are applied in
    /// phases (rotate, admit, revoke, then grants/authorizations) so the order of the
    /// random-ID sorted list never matters.
    fn derive(&self, revision: u64, changes: &[Change]) -> Result<Self> {
        let mut s = self.clone();
        s.revision = revision;
        for c in changes {
            if !s.change_ids.insert(c.id.clone()) || self.change_ids.contains(&c.id) {
                return Err(E::ChangeIdReused);
            }
        }
        // rotate
        let rotates: Vec<_> = changes
            .iter()
            .filter_map(|c| match &c.body {
                ChangeBody::Rotate {
                    old_epoch,
                    new_epoch,
                } => Some((*old_epoch, *new_epoch)),
                _ => None,
            })
            .collect();
        let has_revoke = changes
            .iter()
            .any(|c| matches!(c.body, ChangeBody::Revoke { .. }));
        match rotates.as_slice() {
            [] if has_revoke => return Err(E::RotateRequired),
            [] => {}
            [(old, new)] if *old == self.key_epoch => s.key_epoch = *new,
            _ => return Err(E::RotateInvalid),
        }
        // admit
        for c in changes {
            if let ChangeBody::Admit {
                device_id,
                sign_pk,
                kx_pk,
                kx_pq_pk,
                role,
            } = &c.body
            {
                if s.devices.contains_key(device_id) {
                    return Err(E::AdmitExists);
                }
                if kapi_crypto::validate_sign_pk(sign_pk).is_err()
                    || kapi_crypto::pq::validate_mlkem_pk(kx_pq_pk).is_err()
                {
                    return Err(E::WeakKey);
                }
                if s.devices
                    .values()
                    .any(|d| d.sign_pk == *sign_pk || d.kx_pk == *kx_pk || d.kx_pq_pk == *kx_pq_pk)
                {
                    return Err(E::DuplicateKey);
                }
                s.devices.insert(
                    device_id.clone(),
                    Device {
                        device_id: device_id.clone(),
                        sign_pk: *sign_pk,
                        kx_pk: *kx_pk,
                        kx_pq_pk: *kx_pq_pk,
                        role: *role,
                        status: Status::Active,
                        admitted_revision: revision,
                    },
                );
            }
        }
        if s.devices.len() > MAX_DEVICES {
            return Err(Error::Limit.into());
        }
        // revoke
        for c in changes {
            if let ChangeBody::Revoke { device_id } = &c.body {
                let existing = self.devices.contains_key(device_id);
                match s.devices.get_mut(device_id) {
                    Some(d) if existing && d.status == Status::Active => d.status = Status::Revoked,
                    _ => return Err(E::RevokeInvalid),
                }
            }
        }
        // grants, then authorizations (which look at the resulting sources)
        let mut granted = BTreeSet::new();
        for c in changes {
            if let ChangeBody::SourceGrant(g) = &c.body {
                if !granted.insert(g.source_id.clone()) {
                    return Err(E::GrantMismatch);
                }
                s.apply_grant(g)?;
            }
        }
        if s.sources.len() > MAX_SOURCES {
            return Err(Error::Limit.into());
        }
        let mut purged = BTreeSet::new();
        for c in changes {
            match &c.body {
                ChangeBody::TombstoneAuthorize { source_id, target } => {
                    if !s.sources.contains_key(source_id) {
                        return Err(E::TombstoneInvalid);
                    }
                    s.tombstones.insert(
                        c.id.clone(),
                        TombstoneAuth {
                            control_revision: revision,
                            change_id: c.id.clone(),
                            source_id: source_id.clone(),
                            target: target.clone(),
                        },
                    );
                }
                ChangeBody::PurgeAuthorize {
                    purge_id,
                    scope,
                    new_data_epoch,
                    cutoff,
                } => {
                    s.apply_purge(&c.id, purge_id, scope, *new_data_epoch, cutoff, &mut purged)?;
                }
                ChangeBody::MigrationGrant {
                    migration_id,
                    uploader_device_id,
                    server_device_id,
                    authors,
                    expires_at,
                } => {
                    let used = self.migration_grant(migration_id).is_some()
                        || s.migration_grant(migration_id).is_some();
                    if used {
                        return Err(E::MigrationIdReused);
                    }
                    let server_ok = s.device_role(server_device_id) == Some(Role::Server)
                        && s.is_active(server_device_id);
                    let valid = server_ok
                        && s.is_active(uploader_device_id)
                        && uploader_device_id != server_device_id
                        && authors.iter().all(|a| s.devices.contains_key(&a.device_id));
                    if !valid {
                        return Err(E::MigrationInvalid);
                    }
                    s.migrations.insert(
                        c.id.clone(),
                        MigrationAuth {
                            control_revision: revision,
                            change_id: c.id.clone(),
                            migration_id: migration_id.clone(),
                            uploader_device_id: uploader_device_id.clone(),
                            server_device_id: server_device_id.clone(),
                            authors: authors.clone(),
                            expires_at: expires_at.clone(),
                        },
                    );
                }
                ChangeBody::HistoryGrant { device_id, cutoff } => {
                    // Active desktop (it collects clouds; the VDS does not), one grant per
                    // device for the whole chain.
                    let valid = s.is_active(device_id)
                        && s.device_role(device_id) == Some(Role::Desktop)
                        && !s.histories.contains_key(device_id);
                    if !valid {
                        return Err(E::HistoryInvalid);
                    }
                    s.histories.insert(
                        device_id.clone(),
                        HistoryAuth {
                            control_revision: revision,
                            change_id: c.id.clone(),
                            device_id: device_id.clone(),
                            cutoff: cutoff.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
        Ok(s)
    }

    fn apply_grant(&mut self, g: &SourceGrant) -> Result<()> {
        if !self.is_active(&g.to_device_id) {
            return Err(E::DeviceNotActive);
        }
        match g.mode {
            GrantMode::Initial => {
                if self.sources.contains_key(&g.source_id) {
                    return Err(E::SourceExists);
                }
                if is_cloud(&g.source) && self.sources.values().any(|s| s.source == g.source) {
                    return Err(E::ProviderDuplicate);
                }
                self.sources.insert(
                    g.source_id.clone(),
                    SourceEntry {
                        source_id: g.source_id.clone(),
                        source: g.source.clone(),
                        owner_device_id: g.to_device_id.clone(),
                        owner_generation: 1,
                        data_epoch: 1,
                        previous_owners: Vec::new(),
                    },
                );
            }
            GrantMode::Handoff | GrantMode::Forced => {
                // Shape rules guarantee from_device_id and final_seq are present.
                let (Some(from), Some(final_seq)) = (&g.from_device_id, g.final_seq) else {
                    return Err(Error::Schema.into());
                };
                if !is_transferable(&g.source) {
                    return Err(E::SourceNotTransferable);
                }
                let Some(entry) = self.sources.get(&g.source_id) else {
                    return Err(E::SourceUnknown);
                };
                if entry.source != g.source
                    || entry.owner_device_id != *from
                    || entry.owner_generation != g.from_generation
                {
                    return Err(E::GrantMismatch);
                }
                let from_status = self.device_status(from);
                if g.mode == GrantMode::Handoff {
                    if from_status != Some(Status::Active) {
                        return Err(E::DeviceNotActive);
                    }
                    let id = g.handoff_id.clone().ok_or(Error::Schema)?;
                    if self.handoff_ids.contains_key(&id) {
                        return Err(E::HandoffIdReused);
                    }
                    self.handoff_ids
                        .insert(id, (g.source_id.clone(), from.clone()));
                } else if from_status != Some(Status::Revoked) {
                    return Err(E::ForcedNotRevoked);
                }
                let Some(entry) = self.sources.get_mut(&g.source_id) else {
                    return Err(E::SourceUnknown);
                };
                entry.previous_owners.push(PreviousOwner {
                    device_id: from.clone(),
                    generation: g.from_generation,
                    last_seq: final_seq,
                });
                entry.owner_device_id = g.to_device_id.clone();
                entry.owner_generation = g.to_generation;
            }
        }
        Ok(())
    }

    fn apply_purge(
        &mut self,
        change_id: &str,
        purge_id: &str,
        scope: &PurgeScope,
        new_data_epoch: u64,
        cutoff: &[VectorEntry],
        purged: &mut BTreeSet<String>,
    ) -> Result<()> {
        if self.purges.values().any(|p| p.purge_id == purge_id) {
            return Err(E::PurgeIdReused);
        }
        let known = |id: &str| self.devices.contains_key(id);
        if scope.device_id.as_deref().is_some_and(|d| !known(d))
            || cutoff.iter().any(|e| !known(&e.device_id))
            || !purged.insert(scope.source_id.clone())
        {
            return Err(E::PurgeInvalid);
        }
        let entry = self
            .sources
            .get_mut(&scope.source_id)
            .ok_or(E::SourceUnknown)?;
        if new_data_epoch != entry.data_epoch + 1 {
            return Err(E::PurgeInvalid);
        }
        entry.data_epoch = new_data_epoch;
        self.purges.insert(
            change_id.to_owned(),
            PurgeAuth {
                control_revision: self.revision,
                change_id: change_id.to_owned(),
                purge_id: purge_id.to_owned(),
                scope: scope.clone(),
                new_data_epoch,
                cutoff: cutoff.to_vec(),
            },
        );
        Ok(())
    }

    // ---- owner side ---------------------------------------------------------

    /// Build, sign and self-verify the next revision from this state plus `changes`
    /// (any order; they are sorted by id). Pass an explicit `rotate` with every `revoke`.
    pub fn build_next(&self, mut changes: Vec<Change>, owner_seed: &Key) -> Result<Built> {
        if kapi_crypto::signing_public_key(owner_seed) != self.anchor.owner_pk {
            return Err(E::BadSignature);
        }
        changes.sort_by(|a, b| a.id.cmp(&b.id));
        let revision = self.revision + 1;
        let derived = self.derive(revision, &changes)?;
        let mut document = ControlDoc {
            group_id: self.anchor.group_id.clone(),
            revision,
            prev_control_sha256: self.head_sha256.clone(),
            key_epoch: derived.key_epoch,
            devices: derived.devices.values().cloned().collect(),
            sources: derived.sources.values().cloned().collect(),
            changes,
            signature: [0; 64],
        };
        document.sign(owner_seed)?;
        let bytes = document.to_bytes()?;
        if bytes.len() > MAX_CONTROL_BYTES {
            return Err(Error::Limit.into());
        }
        match self.accept(&bytes)? {
            Accepted::Advanced(state) => Ok(Built {
                sha256: sha256_hex(&bytes),
                bytes,
                document,
                state: *state,
            }),
            _ => Err(E::WaitControl),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admit_rejects_invalid_mlkem_public_key() {
        let owner = Key::from_slice(&[0xA0; 32]).unwrap();
        let dev_seed = Key::from_slice(&[0xB1; 32]).unwrap();
        let anchor = TrustAnchor::new(
            "11111111-1111-4111-8111-111111111111",
            kapi_crypto::signing_public_key(&owner),
        )
        .unwrap();
        let state = ControlState::new(anchor);
        let invalid_pq = [0xffu8; 1184];
        let change = Change {
            id: "cccccccc-cccc-4ccc-8ccc-000000000001".to_owned(),
            body: ChangeBody::Admit {
                device_id: "dddddddd-dddd-4ddd-8ddd-000000000001".to_owned(),
                sign_pk: kapi_crypto::signing_public_key(&dev_seed),
                kx_pk: [0xC1; 32],
                kx_pq_pk: invalid_pq,
                role: Role::Desktop,
            },
        };
        assert_eq!(
            state.build_next(vec![change], &owner).unwrap_err(),
            E::WeakKey
        );
    }
}
