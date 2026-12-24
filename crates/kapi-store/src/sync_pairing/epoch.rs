//! Device revocation and epoch-key distribution (§2.4).
use super::{ok, rej, run, secs};
use crate::sync_control::{
    self as control, group_keys, load_state, owner_commit, owner_seed, put_group_key,
};
use crate::{device, Conn, Database, Error, Result};
use kapi_crypto::Key;
use kapi_model::Utc;
use kapi_sync::control::{new_change_id, Change, ChangeBody};
use kapi_sync::pairing::{armor, unarmor, ArmorKind, Capsule, CapsulePurpose};

/// What [`revoke_device`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revocation {
    pub revision: u64,
    pub control_sha256: String,
    pub revoked_device_id: String,
    pub new_epoch: u64,
}

/// Owner: revoke `device_id`, bump `key_epoch` and create the fresh random `G[e+1]`, in one
/// control revision (`revoke` + `rotate`). The new key is stored here only; it reaches the
/// remaining active devices through [`owner_epoch_capsule`] (never through the folder) and
/// the revoked device is not a target. The exporter switches to the new epoch because the
/// projection raises `sync_group.key_epoch` (see [`export_key`]).
pub fn revoke_device(c: &Conn<'_>, device_id: &str, at: Utc) -> Result<Revocation> {
    revoke_device_with(c, device_id, Vec::new(), at)
}

/// [`revoke_device`] with `extra` changes in the same revision (K6b: the `forced` grants of
/// the sources the leaving device did not hand to anybody; the chain applies the revoke before
/// the grants, so a forced grant away from the revoked device is valid in the same revision).
pub(crate) fn revoke_device_with(
    c: &Conn<'_>,
    device_id: &str,
    extra: Vec<Change>,
    at: Utc,
) -> Result<Revocation> {
    control::require_transaction(c)?;
    let state = load_state(c)?.ok_or_else(|| Error::Value("Senkron güven çıpası yok".into()))?;
    if device::device_id_in(c)? == device_id {
        return Err(Error::Value("Owner cihazı kendini iptal edemez".into()));
    }
    let epoch = state.key_epoch();
    let mut changes = vec![
        Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::Revoke {
                device_id: device_id.to_owned(),
            },
        },
        Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::Rotate {
                old_epoch: epoch,
                new_epoch: epoch + 1,
            },
        },
    ];
    changes.extend(extra);
    let built = owner_commit(c, changes, at)?;
    put_group_key(c, epoch + 1, &Key::random()?, at)?;
    Ok(Revocation {
        revision: built.document.revision,
        control_sha256: built.sha256,
        revoked_device_id: device_id.to_owned(),
        new_epoch: epoch + 1,
    })
}

/// Owner: the armored capsule carrying `G[epoch]` for one **active** device (10 minute
/// life, one device, owner-signed, hybrid X25519 + ML-KEM-768 wrapped; nothing for revoked or unknown devices).
/// Issue it again whenever the device asks; it is idempotent for the receiver.
pub fn owner_epoch_capsule(c: &Conn<'_>, device_id: &str, epoch: u64, now: Utc) -> Result<String> {
    let state = load_state(c)?.ok_or(Error::Invalid)?;
    let seed = owner_seed(c)?
        .ok_or_else(|| Error::Value("Bu cihaz senkron grubunun owner'ı değil".into()))?;
    let Some(target) = state
        .device(device_id)
        .filter(|d| state.is_active(&d.device_id))
    else {
        return Err(Error::Value("CONTROL_DEVICE_NOT_ACTIVE".into()));
    };
    let key = group_keys(c)?
        .remove(&epoch)
        .ok_or_else(|| Error::Value("Epoch anahtarı yok".into()))?;
    let capsule = Capsule::seal(
        &seed,
        &Key::random()?,
        state.group_id(),
        device_id,
        &target.kx_pk,
        &target.kx_pq_pk,
        state.head_revision(),
        state.head_sha256(),
        epoch,
        CapsulePurpose::EpochKey,
        key.bytes(),
        secs(now),
    )
    .map_err(|e| Error::Value(e.code().to_owned()))?;
    Ok(armor(
        ArmorKind::Capsule,
        &capsule.to_bytes().map_err(|_| Error::Invalid)?,
    ))
}

/// Owner (CLI and panel): [`revoke_device`] and, in the same transaction, one fresh
/// capsule of the new epoch for every remaining active device.
pub fn owner_revoke_with_capsules(
    db: &Database,
    device_id: &str,
    now: Utc,
) -> Result<(Revocation, Vec<(String, String)>)> {
    db.transaction(|c| {
        if !control::is_owner(c)? {
            return Err(Error::Value("PAIR_NOT_OWNER".into()));
        }
        let revocation = revoke_device(c, device_id, now)?;
        let mut capsules = Vec::new();
        for id in crate::sync_state::active_other_devices(c)? {
            let text = owner_epoch_capsule(c, &id, revocation.new_epoch, now)?;
            capsules.push((id, text));
        }
        Ok((revocation, capsules))
    })
}

/// Owner (CLI and panel): a fresh capsule of the CURRENT epoch for one active device.
pub fn owner_current_capsule(db: &Database, device_id: &str, now: Utc) -> Result<String> {
    db.read(|c| {
        let epoch = load_state(c)?.ok_or(Error::Invalid)?.key_epoch();
        owner_epoch_capsule(c, device_id, epoch, now)
    })
}

/// What [`install_epoch_capsule`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpochInstall {
    pub epoch: u64,
    /// `false`: the very same key was already installed (idempotent).
    pub installed: bool,
}

/// Device: open an `epoch_key` capsule. It must be addressed to this device, signed by the
/// pinned owner, within its lifetime, and consistent with the stored chain (the control
/// revision/hash it names, an epoch the chain reached, this device still active). A chain
/// that has not arrived yet is `WAIT_CONTROL`; a different key for a held epoch is a
/// conflict. Nothing is installed on any failure.
pub fn install_epoch_capsule(db: &Database, text: &str, now: Utc) -> Result<EpochInstall> {
    run(db, |c| {
        let Ok(bytes) = unarmor(text, ArmorKind::Capsule) else {
            return rej("PAIR_FORMAT");
        };
        let capsule = match Capsule::parse(&bytes) {
            Ok(capsule) => capsule,
            Err(e) => return rej(e.code()),
        };
        let Some(state) = load_state(c)? else {
            return rej("PAIR_NO_GROUP");
        };
        if control::fork(c)?.is_some() {
            return rej("PAIR_CONTROL_FORK");
        }
        let keys = control::device_keys(c)?.ok_or(Error::Invalid)?;
        let device_id = device::device_id_in(c)?;
        if !state.is_active(&device_id) {
            return rej("PAIR_NOT_ACTIVE");
        }
        let content = match capsule.open(
            state.owner_pk(),
            state.group_id(),
            &device_id,
            &keys.kx_seed,
            &keys.kx_pq,
            secs(now),
        ) {
            Ok(content) => content,
            Err(e) => return rej(e.code()),
        };
        if capsule.header.purpose != CapsulePurpose::EpochKey {
            return rej("PAIR_MISMATCH");
        }
        let revision = capsule.header.control_revision;
        if revision > state.head_revision() {
            return rej("WAIT_CONTROL");
        }
        let stored: Option<String> = c.one(
            "SELECT hash FROM sync_controls WHERE revision = ?",
            [revision as i64],
            |r| r.get(0),
        )?;
        if stored.as_deref() != Some(&content.control_sha256) {
            return rej("PAIR_MISMATCH");
        }
        let epoch = capsule.header.key_epoch;
        if epoch > state.key_epoch() {
            return rej("PAIR_MISMATCH");
        }
        let key = Key::from_slice(content.value.bytes())?;
        match group_keys(c)?.get(&epoch) {
            Some(held) if held.same_as(&key) => ok(EpochInstall {
                epoch,
                installed: false,
            }),
            Some(_) => rej("PAIR_KEY_CONFLICT"),
            None => {
                put_group_key(c, epoch, &key, now)?;
                ok(EpochInstall {
                    epoch,
                    installed: true,
                })
            }
        }
    })
}

/// The key the exporter must seal with (§2.4): `Ready` when this device holds
/// `G[sync_group.key_epoch]`, otherwise `WaitKey` (no new packets until the capsule is
/// installed). `None` when sync is off.
pub enum ExportKey {
    Ready { epoch: u64, group_key: Key },
    WaitKey { epoch: u64 },
}
pub fn export_key(c: &Conn<'_>) -> Result<Option<ExportKey>> {
    let epoch: Option<i64> = c.one("SELECT key_epoch FROM sync_group WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    let Some(epoch) = epoch else {
        return Ok(None);
    };
    let epoch = u64::try_from(epoch).map_err(|_| Error::Invalid)?;
    Ok(Some(match group_keys(c)?.remove(&epoch) {
        Some(group_key) => ExportKey::Ready { epoch, group_key },
        None => ExportKey::WaitKey { epoch },
    }))
}
