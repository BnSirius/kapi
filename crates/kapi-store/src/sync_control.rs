//! Persistent trust of the sync group (SENKRON-PROTOKOL §2.1–§2.4, §10.3; step 5.8 part B).
//!
//! * The pinned anchor (`group_id` + full owner public key) and the **exact signed bytes**
//!   of every control revision live in `sync_trust_anchor` / `sync_controls`; the
//!   [`ControlState`] is never stored, it is rebuilt with `ControlState::replay`.
//! * [`accept_control`] verifies a document against the replayed state and, for an
//!   advance, stores the bytes plus the `sync_devices`, `sync_group` and
//!   `sync_source_versions` projections in the caller's transaction. A same-revision
//!   different-digest document is `CONTROL_FORK` (recorded durably, the chain halts), a gap
//!   is `WAIT_CONTROL` (nothing stored, the transport asks again).
//! * Key material (`sync_keys`) is sealed under the vault DEK exactly like other secrets
//!   (XChaCha20-Poly1305, subkey `kapi-syncsec-v1`, AAD bound to the entry name). The owner
//!   root seed additionally has a recovery-key wrap in `sync_owner`
//!   (`derive_subkey(R, "kapi-root-v1")`, AAD = `CJ({v,purpose,group_id,owner_pk})`).
//! * [`create_group`] is the explicit, owner-device-only genesis. Nothing calls it
//!   automatically: a vault without that call stays sync-off.
//! * [`authorize_purge`] / [`authorize_tombstone`] are the owner-side producers of the
//!   control changes referenced by `purge` / `tombstone` records.
//!
//! Every function takes the caller's [`Conn`] and must run inside a transaction.
use crate::ownership::{ownership_in, server_may_own, SOURCES};
use crate::sync_outbox::{self as outbox, OutboxError};
use crate::{device, Conn, Database, Error, Result, Vault};
use kapi_crypto::pq::MlKemKeypair;
use kapi_crypto::Secret;
use kapi_crypto::{derive_subkey, kx_public_key, seal, signing_public_key, unseal, Key};
use kapi_model::Utc;
use kapi_sync::canonical::{cj, encode_b64url};
pub use kapi_sync::control::Role;
use kapi_sync::control::{
    new_change_id, Accepted, Built, Change, ChangeBody, ControlDoc, ControlError, ControlState,
    GrantMode, SourceGrant, TrustAnchor,
};
use kapi_sync::model::{Authorization, PurgeScope, Target, VectorEntry};
use rusqlite::params;
use serde_json::json;
use std::collections::BTreeMap;

/// Subkey context of `sync_keys` (16 bytes at most).
const KEY_CONTEXT: &str = "kapi-syncsec-v1";
const DEVICE_SIGN: &str = "device_sign_seed";
const DEVICE_KX: &str = "device_kx_seed";
/// ML-KEM-768 private key (2400 bytes) and its public key (1184 bytes, stored because a key
/// restored from bytes cannot derive it), both sealed like the seeds (K48).
const DEVICE_KX_PQ_DK: &str = "device_kx_pq_dk";
const DEVICE_KX_PQ_PK: &str = "device_kx_pq_pk";
const OWNER_ROOT: &str = "owner_root_seed";
const GROUP_KEY_PREFIX: &str = "group_key:";

fn control(error: ControlError) -> Error {
    Error::Value(error.code().to_owned())
}
fn wire(_: kapi_sync::Error) -> Error {
    Error::Invalid
}
pub(crate) fn require_transaction(c: &Conn<'_>) -> Result<()> {
    if c.in_transaction() {
        Ok(())
    } else {
        Err(Error::Outbox(OutboxError::NotInTransaction))
    }
}
pub(crate) fn key32(bytes: Vec<u8>) -> Result<[u8; 32]> {
    bytes.try_into().map_err(|_| Error::Invalid)
}

// ---- sealed key material -------------------------------------------------------------

fn key_aad(name: &str) -> Vec<u8> {
    [b"kapi-sync-key\0".as_slice(), name.as_bytes()].concat()
}
pub(crate) fn put_key(c: &Conn<'_>, name: &str, plaintext: &[u8], at: Utc) -> Result<()> {
    let (nonce, ciphertext) = c.seal_scoped(KEY_CONTEXT, plaintext, &key_aad(name))?;
    c.execute(
        "INSERT INTO sync_keys (name, nonce, ciphertext, updated_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT(name) DO UPDATE SET nonce = excluded.nonce, \
         ciphertext = excluded.ciphertext, updated_at = excluded.updated_at",
        params![name, nonce.as_slice(), ciphertext, at.timestamp()],
    )?;
    Ok(())
}
pub(crate) fn get_key(c: &Conn<'_>, name: &str) -> Result<Option<Key>> {
    let row: Option<(Vec<u8>, Vec<u8>)> = c.one(
        "SELECT nonce, ciphertext FROM sync_keys WHERE name = ?",
        [name],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    row.map(|(nonce, ciphertext)| {
        let plain = c.open_scoped(KEY_CONTEXT, &nonce, &ciphertext, &key_aad(name))?;
        Ok(Key::from_slice(&plain)?)
    })
    .transpose()
}

/// Variable-length sealed secret (same envelope and subkey as [`put_key`]).
pub(crate) fn get_secret_blob(c: &Conn<'_>, name: &str) -> Result<Option<Secret<Vec<u8>>>> {
    let row: Option<(Vec<u8>, Vec<u8>)> = c.one(
        "SELECT nonce, ciphertext FROM sync_keys WHERE name = ?",
        [name],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    row.map(|(nonce, ciphertext)| {
        Ok(Secret::new(
            c.open_scoped(KEY_CONTEXT, &nonce, &ciphertext, &key_aad(name))?
                .to_vec(),
        ))
    })
    .transpose()
}
fn get_pq_key(c: &Conn<'_>) -> Result<Option<MlKemKeypair>> {
    match (
        get_secret_blob(c, DEVICE_KX_PQ_DK)?,
        get_secret_blob(c, DEVICE_KX_PQ_PK)?,
    ) {
        (Some(dk), Some(pk)) => Ok(Some(MlKemKeypair::restore(&dk, &pk)?)),
        (None, None) => Ok(None),
        _ => Err(Error::Invalid),
    }
}
/// Message of the error a vault gets when its sync keys predate the hybrid capsule (K48).
pub const PQ_KEY_MISSING: &str = "SYNC_PQ_KEY_MISSING";

/// This device's own sync keys: Ed25519 signing seed, the independent key-agreement
/// seed (§2.1) and the ML-KEM-768 key pair (K48). All are random and unrelated.
pub struct DeviceKeys {
    pub sign_seed: Key,
    pub kx_seed: Key,
    pub kx_pq: MlKemKeypair,
}
impl DeviceKeys {
    pub fn sign_pk(&self) -> [u8; 32] {
        signing_public_key(&self.sign_seed)
    }
    pub fn kx_pk(&self) -> [u8; 32] {
        kx_public_key(&self.kx_seed)
    }
    pub fn kx_pq_pk(&self) -> [u8; kapi_crypto::pq::MLKEM_PK_LEN] {
        *self.kx_pq.public_key()
    }
}
/// The stored keys. A vault whose seeds exist but whose ML-KEM key does not (keys made by a
/// build before the hybrid capsule) fails with [`PQ_KEY_MISSING`]; [`ensure_device_keys`]
/// adds the missing key.
pub fn device_keys(c: &Conn<'_>) -> Result<Option<DeviceKeys>> {
    match (get_key(c, DEVICE_SIGN)?, get_key(c, DEVICE_KX)?) {
        (Some(sign_seed), Some(kx_seed)) => {
            let kx_pq = get_pq_key(c)?.ok_or_else(|| Error::Value(PQ_KEY_MISSING.into()))?;
            Ok(Some(DeviceKeys {
                sign_seed,
                kx_seed,
                kx_pq,
            }))
        }
        (None, None) => Ok(None),
        _ => Err(Error::Invalid),
    }
}
fn put_pq_key(c: &Conn<'_>, pair: &MlKemKeypair, at: Utc) -> Result<()> {
    put_key(c, DEVICE_KX_PQ_DK, pair.private_bytes(), at)?;
    put_key(c, DEVICE_KX_PQ_PK, pair.public_key(), at)
}
/// Existing keys, or a fresh pair stored sealed. A copied vault must be given a new device
/// id and new keys by its own flow; this never rotates an existing pair.
pub fn ensure_device_keys(c: &Conn<'_>, at: Utc) -> Result<DeviceKeys> {
    require_transaction(c)?;
    match device_keys(c) {
        Ok(Some(keys)) => return Ok(keys),
        Ok(None) => {}
        Err(Error::Value(code)) if code == PQ_KEY_MISSING => {
            // Seeds from before the hybrid capsule: keep them, add the ML-KEM pair.
            let kx_pq = MlKemKeypair::generate()?;
            put_pq_key(c, &kx_pq, at)?;
            return device_keys(c)?.ok_or(Error::Invalid);
        }
        Err(other) => return Err(other),
    }
    let keys = DeviceKeys {
        sign_seed: Key::random()?,
        kx_seed: Key::random()?,
        kx_pq: MlKemKeypair::generate()?,
    };
    put_key(c, DEVICE_SIGN, keys.sign_seed.bytes(), at)?;
    put_key(c, DEVICE_KX, keys.kx_seed.bytes(), at)?;
    put_pq_key(c, &keys.kx_pq, at)?;
    Ok(keys)
}

/// Store `G[epoch]` (the shared sync key for one `key_epoch`, §2.1).
pub fn put_group_key(c: &Conn<'_>, epoch: u64, key: &Key, at: Utc) -> Result<()> {
    require_transaction(c)?;
    if epoch < 1 {
        return Err(Error::Invalid);
    }
    put_key(c, &format!("{GROUP_KEY_PREFIX}{epoch}"), key.bytes(), at)
}
/// Every stored `G[e]`, by epoch.
pub fn group_keys(c: &Conn<'_>) -> Result<BTreeMap<u64, Key>> {
    let names: Vec<String> = c.all(
        "SELECT name FROM sync_keys WHERE name LIKE 'group_key:%'",
        [],
        |r| r.get(0),
    )?;
    let mut keys = BTreeMap::new();
    for name in names {
        let epoch: u64 = name[GROUP_KEY_PREFIX.len()..]
            .parse()
            .map_err(|_| Error::Invalid)?;
        if let Some(key) = get_key(c, &name)? {
            keys.insert(epoch, key);
        }
    }
    Ok(keys)
}

// ---- owner root ----------------------------------------------------------------------

fn owner_aad(group_id: &str, owner_pk: &[u8; 32]) -> Result<Vec<u8>> {
    cj(&json!({
        "v": 1,
        "purpose": "owner-root",
        "group_id": group_id,
        "owner_pk": encode_b64url(owner_pk),
    }))
    .map_err(wire)
}
fn wrap_owner(
    recovery: &Key,
    seed: &Key,
    group_id: &str,
    owner_pk: &[u8; 32],
) -> Result<(Vec<u8>, Vec<u8>)> {
    let (nonce, ciphertext) = seal(
        &derive_subkey(recovery, "kapi-root-v1")?,
        seed.bytes(),
        &owner_aad(group_id, owner_pk)?,
    )?;
    Ok((nonce.to_vec(), ciphertext))
}

/// `(group_id, owner_pk, nonce, ciphertext)` of `sync_owner`.
type OwnerRow = (String, Vec<u8>, Vec<u8>, Vec<u8>);

/// Whether this device holds the owner root (and may therefore sign control revisions).
pub fn is_owner(c: &Conn<'_>) -> Result<bool> {
    Ok(
        c.one("SELECT 1 FROM sync_owner WHERE id = 1", [], |_| Ok(()))?
            .is_some(),
    )
}
/// The owner root seed from the vault-sealed working copy (vault unlocked).
pub(crate) fn owner_seed(c: &Conn<'_>) -> Result<Option<Key>> {
    if !is_owner(c)? {
        return Ok(None);
    }
    get_key(c, OWNER_ROOT)
}
/// Recovery path: open the recovery-wrapped root seed with the vault recovery key and check
/// that it matches the pinned `owner_pk`. A wrong key is an authentication failure.
pub fn owner_root_from_recovery_key(c: &Conn<'_>, recovery: &Key) -> Result<Key> {
    let row: Option<OwnerRow> = c.one(
        "SELECT group_id, owner_pk, nonce, ciphertext FROM sync_owner WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let (group_id, owner_pk, nonce, ciphertext) = row.ok_or(Error::Invalid)?;
    let owner_pk = key32(owner_pk)?;
    let plain = unseal(
        &derive_subkey(recovery, "kapi-root-v1")?,
        &nonce,
        &ciphertext,
        &owner_aad(&group_id, &owner_pk)?,
    )?;
    let seed = Key::from_slice(&plain)?;
    if signing_public_key(&seed) != owner_pk {
        return Err(Error::Invalid);
    }
    Ok(seed)
}
/// Same as [`owner_root_from_recovery_key`] with the typed recovery key, proven against the
/// vault's own recovery slot first.
pub fn owner_root_from_recovery(db: &Database, vault: &Vault, recovery: &str) -> Result<Key> {
    let key = vault.verified_recovery_key(recovery)?;
    db.read(|c| owner_root_from_recovery_key(c, &key))
}
/// After a recovery-key rotation: wrap the seed again with the new key. Seed and
/// `owner_pk` do not change.
pub fn rewrap_owner_root(c: &Conn<'_>, new_recovery: &Key) -> Result<()> {
    require_transaction(c)?;
    let seed = owner_seed(c)?.ok_or(Error::Invalid)?;
    let (group_id, owner_pk): (String, Vec<u8>) = c
        .one(
            "SELECT group_id, owner_pk FROM sync_owner WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .ok_or(Error::Invalid)?;
    let (nonce, ciphertext) = wrap_owner(new_recovery, &seed, &group_id, &key32(owner_pk)?)?;
    c.execute(
        "UPDATE sync_owner SET nonce = ?, ciphertext = ? WHERE id = 1",
        params![nonce, ciphertext],
    )?;
    Ok(())
}

/// Rotate the vault recovery key (panel and CLI): prove `password`, draw a fresh key, and in
/// ONE database transaction re-wrap the sync owner root (when this device holds it) and
/// replace the recovery slot in the key file. A failure before the file write rolls the
/// database back; a failure after it puts the old slot back (see
/// [`rotate_recovery_key_with`]), so the old key keeps working. Returns the new
/// key in its user-facing format (to be shown once).
pub fn rotate_recovery_key(
    db: &Database,
    vault: &Vault,
    password: &str,
) -> Result<kapi_crypto::Secret<String>> {
    rotate_recovery_key_with(db, vault, password, || Ok(()))
}

/// [`rotate_recovery_key`] with `after_write` run inside the transaction right after the key
/// file was replaced (a failure there stands for a failed commit; tests inject one).
///
/// Consistency: the file write cannot be part of the SQL transaction. When anything fails
/// after it, the old recovery slot is written back, so the key file and the database
/// (rolled back, owner root still wrapped with the old key) agree again. The one exception is
/// a failure after a successful COMMIT (the post-commit permission check): the database
/// already holds the new wrap, so the new slot stays and the rotation counts as done.
#[doc(hidden)]
pub fn rotate_recovery_key_with(
    db: &Database,
    vault: &Vault,
    password: &str,
    after_write: impl FnOnce() -> Result<()>,
) -> Result<kapi_crypto::Secret<String>> {
    let rotation = vault.begin_recovery_rotation(password)?;
    let mut file_touched = false;
    let mut owner = false;
    let outcome = db.transaction(|c| {
        owner = is_owner(c)?;
        if owner {
            rewrap_owner_root(c, rotation.key())?;
        }
        file_touched = true;
        vault.finish_recovery_rotation(&rotation)?;
        // Same transaction: the anti-rollback mark follows the key file (a rolled back
        // transaction leaves the lower mark, which is still <= the file).
        c.execute(
            crate::vault::RAISE_GENERATION_SQL,
            [
                crate::vault::GENERATION_SETTING,
                &vault.generation().to_string(),
            ],
        )?;
        after_write()
    });
    if let Err(error) = outcome {
        if file_touched {
            let committed = owner
                && db
                    .read(|c| owner_root_from_recovery_key(c, rotation.key()))
                    .is_ok();
            if !committed {
                // Best effort: if this fails too, the error below still reports the failure.
                let _ = vault.restore_recovery_slot(&rotation);
                return Err(error);
            }
        } else {
            return Err(error);
        }
    }
    Ok(rotation.formatted())
}

// ---- anchor and chain ----------------------------------------------------------------

/// Pin `group_id` + the full owner public key (never taken from the folder, no TOFU).
/// Idempotent for the same pair; a different pair is refused.
pub fn pin_anchor(c: &Conn<'_>, anchor: &TrustAnchor, at: Utc) -> Result<()> {
    require_transaction(c)?;
    match self::anchor(c)? {
        Some(existing) if existing == *anchor => Ok(()),
        Some(_) => Err(Error::Conflict(
            "Senkron güven çıpası zaten sabitlenmiş".into(),
        )),
        None => {
            c.execute(
                "INSERT INTO sync_trust_anchor (id, group_id, owner_pk, pinned_at) \
                 VALUES (1, ?, ?, ?)",
                params![anchor.group_id, anchor.owner_pk.as_slice(), at.timestamp()],
            )?;
            Ok(())
        }
    }
}
pub fn anchor(c: &Conn<'_>) -> Result<Option<TrustAnchor>> {
    let row: Option<(String, Vec<u8>)> = c.one(
        "SELECT group_id, owner_pk FROM sync_trust_anchor WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    row.map(|(group_id, owner_pk)| TrustAnchor::new(&group_id, key32(owner_pk)?).map_err(control))
        .transpose()
}
/// Stored control documents in revision order (exact bytes).
pub fn documents(c: &Conn<'_>) -> Result<Vec<Vec<u8>>> {
    c.all("SELECT doc FROM sync_controls ORDER BY revision", [], |r| {
        r.get(0)
    })
}
/// Exact bytes of one stored control revision, if present.
pub fn document(c: &Conn<'_>, revision: u64) -> Result<Option<Vec<u8>>> {
    let Ok(rev) = i64::try_from(revision) else {
        return Ok(None);
    };
    c.one(
        "SELECT doc FROM sync_controls WHERE revision = ?",
        [rev],
        |r| r.get(0),
    )
}
/// Projected status (`"active"` / `"revoked"`) of `device_id` in `sync_devices`, if known.
pub fn device_status(c: &Conn<'_>, device_id: &str) -> Result<Option<String>> {
    c.one(
        "SELECT status FROM sync_devices WHERE device_id = ?",
        [device_id],
        |r| r.get(0),
    )
}

/// Rebuild the trusted state: anchor + replay of the stored chain. `None` without anchor.
pub fn load_state(c: &Conn<'_>) -> Result<Option<ControlState>> {
    let Some(anchor) = anchor(c)? else {
        return Ok(None);
    };
    ControlState::replay(anchor, &documents(c)?)
        .map(Some)
        .map_err(control)
}
/// The recorded `CONTROL_FORK` (lowest revision first), if any. While one exists the chain
/// accepts nothing and trust lookups answer "unknown".
pub fn fork(c: &Conn<'_>) -> Result<Option<(u64, String)>> {
    c.one(
        "SELECT revision, hash FROM sync_control_forks ORDER BY revision, hash LIMIT 1",
        [],
        |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlOutcome {
    /// The document was the next revision and is stored.
    Advanced { revision: u64 },
    /// Exactly the stored head again.
    Duplicate,
    /// An older revision identical to the stored one: no effect.
    Stale,
    /// Same revision, different signed digest. Recorded; the chain is halted.
    Fork,
    /// Earlier revisions are missing; nothing stored.
    WaitControl,
}

fn record_fork(c: &Conn<'_>, revision: u64, hash: &str, at: Utc) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO sync_control_forks (revision, hash, seen_at) VALUES (?, ?, ?)",
        params![revision as i64, hash, at.timestamp()],
    )?;
    Ok(())
}

/// Verify `bytes` against the replayed chain and store an advance (bytes, device and
/// source projections, `sync_group` head) in the caller's transaction. Invalid documents
/// are an `Err` (the caller's transaction rolls back); `Fork` and `WaitControl` are
/// outcomes so a recorded fork commits.
pub fn accept_control(c: &Conn<'_>, bytes: &[u8], at: Utc) -> Result<ControlOutcome> {
    require_transaction(c)?;
    let state = load_state(c)?.ok_or_else(|| Error::Value("Senkron güven çıpası yok".into()))?;
    if fork(c)?.is_some() {
        return Ok(ControlOutcome::Fork);
    }
    match state.accept(bytes) {
        Ok(Accepted::Advanced(next)) => {
            let doc = ControlDoc::parse(bytes).map_err(wire)?;
            c.execute(
                "INSERT INTO sync_controls (revision, hash, prev_hash, doc, created_at) \
                 VALUES (?, ?, ?, ?, ?)",
                params![
                    doc.revision as i64,
                    next.head_sha256(),
                    doc.prev_control_sha256,
                    bytes,
                    at.timestamp()
                ],
            )?;
            project(c, &next)?;
            Ok(ControlOutcome::Advanced {
                revision: next.head_revision(),
            })
        }
        Ok(Accepted::Duplicate) => Ok(ControlOutcome::Duplicate),
        Ok(Accepted::Stale) => {
            // A validly signed older revision that differs from the stored one is a fork too.
            let doc = ControlDoc::parse(bytes).map_err(wire)?;
            let stored: Option<String> = c.one(
                "SELECT hash FROM sync_controls WHERE revision = ?",
                [doc.revision as i64],
                |r| r.get(0),
            )?;
            let digest = kapi_sync::control::sha256_hex(bytes);
            if stored.is_some_and(|hash| hash != digest) {
                record_fork(c, doc.revision, &digest, at)?;
                return Ok(ControlOutcome::Fork);
            }
            Ok(ControlOutcome::Stale)
        }
        Err(ControlError::Fork) => {
            record_fork(
                c,
                state.head_revision(),
                &kapi_sync::control::sha256_hex(bytes),
                at,
            )?;
            Ok(ControlOutcome::Fork)
        }
        Err(ControlError::WaitControl) => Ok(ControlOutcome::WaitControl),
        Err(other) => Err(control(other)),
    }
}

/// Derived projections of the validated state (the chain stays the source of truth).
fn project(c: &Conn<'_>, state: &ControlState) -> Result<()> {
    c.execute("DELETE FROM sync_devices", [])?;
    for d in state.devices() {
        c.execute(
            "INSERT INTO sync_devices (device_id, sign_pk, kx_pk, kx_pq_pk, role, status, admitted_revision) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                d.device_id,
                d.sign_pk.as_slice(),
                d.kx_pk.as_slice(),
                d.kx_pq_pk.as_slice(),
                d.role.as_str(),
                d.status.as_str(),
                d.admitted_revision as i64
            ],
        )?;
        // 5.1 device table: a display row exists for every group member.
        c.execute(
            "INSERT OR IGNORE INTO devices (id, name) VALUES (?, 'Cihaz')",
            [&d.device_id],
        )?;
    }
    if !outbox::is_enabled(c)? {
        return Ok(());
    }
    c.execute(
        "UPDATE sync_group SET control_revision = ?, control_hash = ?, \
         key_epoch = MAX(key_epoch, ?) WHERE id = 1 AND group_id = ?",
        params![
            state.head_revision() as i64,
            state.head_sha256(),
            state.key_epoch() as i64,
            state.group_id()
        ],
    )?;
    for s in state.sources() {
        // Versions never go backwards (§5): a stale projection is skipped, not an error.
        let behind = outbox::source_version(c, &s.source_id)?.is_some_and(|v| {
            v.source != s.source
                || v.owner_generation > s.owner_generation
                || v.data_epoch > s.data_epoch
        });
        if !behind {
            outbox::register_source(
                c,
                &s.source_id,
                &s.source,
                Some(&s.owner_device_id),
                s.owner_generation,
                s.data_epoch,
            )?;
        }
    }
    Ok(())
}

// ---- owner side ----------------------------------------------------------------------

/// Build the next revision from `changes`, sign it with the owner root and store it
/// through [`accept_control`] (same transaction as the caller's work).
pub fn owner_commit(c: &Conn<'_>, changes: Vec<Change>, at: Utc) -> Result<Built> {
    require_transaction(c)?;
    let seed = owner_seed(c)?
        .ok_or_else(|| Error::Value("Bu cihaz senkron grubunun owner'ı değil".into()))?;
    let state = load_state(c)?.ok_or_else(|| Error::Value("Senkron güven çıpası yok".into()))?;
    let built = state.build_next(changes, &seed).map_err(control)?;
    match accept_control(c, &built.bytes, at)? {
        ControlOutcome::Advanced { .. } => Ok(built),
        _ => Err(Error::Value("CONTROL_NOT_ADVANCED".into())),
    }
}

fn authorization_of(built: &Built, id: String) -> Authorization {
    Authorization {
        control_revision: built.document.revision,
        change_id: id,
    }
}
/// `purge_authorize` for exactly this purge (§4.5): the returned reference goes into the
/// `purge` record. `new_data_epoch` must be the control epoch of the source plus one.
pub fn authorize_purge(
    c: &Conn<'_>,
    purge_id: &str,
    scope: &PurgeScope,
    new_data_epoch: u64,
    cutoff: &[VectorEntry],
    at: Utc,
) -> Result<Authorization> {
    let id = new_change_id().map_err(wire)?;
    let change = Change {
        id: id.clone(),
        body: ChangeBody::PurgeAuthorize {
            purge_id: purge_id.to_owned(),
            scope: scope.clone(),
            new_data_epoch,
            cutoff: cutoff.to_vec(),
        },
    };
    let built = owner_commit(c, vec![change], at)?;
    Ok(authorization_of(&built, id))
}
/// `tombstone_authorize` for one exact `(source, target)` pair (§4.5).
pub fn authorize_tombstone(
    c: &Conn<'_>,
    source_id: &str,
    target: &Target,
    at: Utc,
) -> Result<Authorization> {
    let id = new_change_id().map_err(wire)?;
    let change = Change {
        id: id.clone(),
        body: ChangeBody::TombstoneAuthorize {
            source_id: source_id.to_owned(),
            target: target.clone(),
        },
    };
    let built = owner_commit(c, vec![change], at)?;
    Ok(authorization_of(&built, id))
}

// ---- per-device ActivityWatch -----------------------------------------------------------

/// `initial` grant (`0 → 1`) of a fresh `source_id` to `device_id`.
pub(crate) fn initial_source_grant(device_id: &str, source: &str) -> Result<Change> {
    Ok(Change {
        id: new_change_id().map_err(wire)?,
        body: ChangeBody::SourceGrant(SourceGrant {
            source_id: kapi_crypto::ids::new_device_id()?,
            source: source.to_owned(),
            from_device_id: None,
            to_device_id: device_id.to_owned(),
            from_generation: 0,
            to_generation: 1,
            final_seq: None,
            handoff_id: None,
            mode: GrantMode::Initial,
        }),
    })
}

/// `initial` grant of a fresh ActivityWatch `source_id` to `device_id` (§2.2: one per
/// device; AW is collected where the watcher runs and cannot be handed off).
pub fn activitywatch_grant(device_id: &str) -> Result<Change> {
    initial_source_grant(device_id, "activitywatch")
}

/// Active non-server devices that own no ActivityWatch source yet (groups paired before AW
/// became per-device; server devices never collect ActivityWatch). Read-only.
pub fn devices_without_activitywatch(c: &Conn<'_>) -> Result<Vec<String>> {
    c.all(
        "SELECT d.device_id FROM sync_devices d WHERE d.status = 'active' AND d.role != 'server' \
         AND NOT EXISTS \
         (SELECT 1 FROM sync_source_versions v WHERE v.source = 'activitywatch' \
          AND v.owner_device_id = d.device_id) ORDER BY d.admitted_revision, d.device_id",
        [],
        |r| r.get(0),
    )
}

/// Owner: one revision granting a missing ActivityWatch source to every active device
/// that has none. Returns how many devices were granted (0: nothing was written).
pub fn owner_grant_missing_activitywatch(c: &Conn<'_>, at: Utc) -> Result<usize> {
    require_transaction(c)?;
    if !is_owner(c)? {
        return Ok(0);
    }
    let missing = devices_without_activitywatch(c)?;
    if missing.is_empty() {
        return Ok(0);
    }
    let changes = missing
        .iter()
        .map(|d| activitywatch_grant(d))
        .collect::<Result<Vec<_>>>()?;
    owner_commit(c, changes, at)?;
    Ok(missing.len())
}

// ---- K14: history grants ------------------------------------------------------------------

/// How far past the grant's own moment the cutoff reaches: a joiner collects (and its
/// Last.fm/Trakt clock may lag) for a few more minutes between the owner's finalize and its own
/// `join-finish`. Events after the cutoff are not history.
const HISTORY_GRACE_SECS: i64 = 3600;

/// Active desktops that hold no `history_grant` yet, except this (owner) device and the ones that
/// announced their departure. Read-only.
pub fn devices_without_history(c: &Conn<'_>) -> Result<Vec<String>> {
    let Some(state) = load_state(c)? else {
        return Ok(Vec::new());
    };
    let me = device::device_id_in(c)?;
    let left = crate::sync_leave::left_devices(c)?;
    Ok(state
        .devices()
        .filter(|d| {
            d.status == kapi_sync::control::Status::Active
                && d.role == Role::Desktop
                && d.device_id != me
                && !left.contains(&d.device_id)
                && state.history_grant(&d.device_id).is_none()
        })
        .map(|d| d.device_id.clone())
        .collect())
}

/// A `history_grant` change for `device_id` with the cutoff `at` + [`HISTORY_GRACE_SECS`].
pub fn history_grant(device_id: &str, at: Utc) -> Result<Change> {
    let cutoff = Utc::from_micros(at.micros() + HISTORY_GRACE_SECS * 1_000_000)
        .ok_or(Error::Invalid)?
        .timestamp();
    Ok(Change {
        id: new_change_id().map_err(wire)?,
        body: ChangeBody::HistoryGrant {
            device_id: device_id.to_owned(),
            cutoff,
        },
    })
}

/// Owner: one revision with a `history_grant` for every active desktop that has none (K14: a
/// joiner's pre-join cloud history may be published once): the explicit, owner-run step for
/// devices that joined before K14 (`kapi sync history-grant`); new joins get theirs in the
/// admit revision. Returns how many devices were granted (0: nothing was written).
pub fn owner_grant_missing_history(c: &Conn<'_>, at: Utc) -> Result<usize> {
    require_transaction(c)?;
    if !is_owner(c)? {
        return Ok(0);
    }
    let missing = devices_without_history(c)?;
    if missing.is_empty() {
        return Ok(0);
    }
    let changes = missing
        .iter()
        .map(|device_id| history_grant(device_id, at))
        .collect::<Result<Vec<_>>>()?;
    owner_commit(c, changes, at)?;
    Ok(missing.len())
}

// ---- sources added after the group was created -------------------------------------------

/// The group owner is always the founder (`admitted_revision = 1`): `sync_owner` is written only
/// at genesis and the control chain has no ownership-transfer or role-change operation.
fn owner_is_server(c: &Conn<'_>) -> Result<bool> {
    Ok(c.one(
        "SELECT 1 FROM sync_devices WHERE admitted_revision = 1 AND role = 'server' LIMIT 1",
        [],
        |_| Ok(()),
    )?
    .is_some())
}

/// Registered sources (except per-device ActivityWatch, and desktop-only sources when the
/// group owner has the server role) the control chain has never granted: a group created before
/// a source existed (Maloja and Koito arrived with S.1/S.2) has no `source_id` for it, and an
/// eligible but unregistered source fails closed on export. Read-only.
pub fn sources_without_grant(c: &Conn<'_>) -> Result<Vec<&'static str>> {
    let skip_local = owner_is_server(c)?;
    let mut missing = Vec::new();
    for source in SOURCES {
        if source == "activitywatch" || (skip_local && !server_may_own(source)) {
            continue;
        }
        let known = c.one(
            "SELECT 1 FROM sync_source_versions WHERE source = ? LIMIT 1",
            [source],
            |_| Ok(()),
        )?;
        if known.is_none() {
            missing.push(source);
        }
    }
    Ok(missing)
}

/// Owner: one revision with an `initial` grant (to this device, `0 → 1`) for every source the
/// group lacks, like [`create_group`] does for a new group; the baseline of the new sources is
/// started right away. Returns how many sources were granted (0: nothing was written).
pub fn owner_grant_missing_sources(c: &Conn<'_>, at: Utc) -> Result<usize> {
    require_transaction(c)?;
    if !is_owner(c)? {
        return Ok(0);
    }
    let missing = sources_without_grant(c)?;
    if missing.is_empty() {
        return Ok(0);
    }
    let me = device::device_id_in(c)?;
    let changes = missing
        .iter()
        .map(|source| initial_source_grant(&me, source))
        .collect::<Result<Vec<_>>>()?;
    owner_commit(c, changes, at)?;
    crate::sync_state::start_baselines(c, at)?;
    Ok(missing.len())
}

// ---- genesis -------------------------------------------------------------------------

/// What [`create_group`] made. Contains no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Genesis {
    pub group_id: String,
    pub owner_pk: [u8; 32],
    /// Display only (`SHA256(owner_pk)`); pairing pins the full key.
    pub fingerprint: String,
    pub device_id: String,
    pub control_sha256: String,
    /// `(source_id, source)` granted to this device at generation 1, epoch 1.
    pub sources: Vec<(String, String)>,
}

/// Explicit genesis on the owner device: group id, owner root (wrapped by the recovery key
/// and sealed under the DEK), device keys, revision 1, epoch-1 group key, the `sync_group`
/// row (this turns sync ON) and the matching `sync_source_versions` rows.
///
/// `role` is the founder device role in the control chain (`Role::Server` when founded by a
/// server-role process, `Role::Desktop` otherwise). `recovery` is the vault recovery key as the
/// user holds it; it is proven against the vault first. Refused when sync already exists or when a
/// source is not owned here at generation 0 (genesis grants `initial` 0 → 1 only).
pub fn create_group(
    db: &Database,
    vault: &Vault,
    recovery: &str,
    role: Role,
    at: Utc,
) -> Result<Genesis> {
    let recovery = vault.verified_recovery_key(recovery)?;
    db.transaction(|c| create_group_in(c, &recovery, role, at))
}

/// [`create_group`] inside an existing write transaction. A server-role founder is granted
/// only the cloud sources (desktop-only sources stay ungranted until a desktop joins).
pub fn create_group_in(c: &Conn<'_>, recovery: &Key, role: Role, at: Utc) -> Result<Genesis> {
    let granted: Vec<&str> = SOURCES
        .into_iter()
        .filter(|source| role != Role::Server || server_may_own(source))
        .collect();
    create_group_for_sources(c, recovery, role, at, &granted)
}

/// [`create_group_in`] granting only `granted`: the shape of a group created before a source
/// existed (tests of [`owner_grant_missing_sources`]). Revision 1 admits the founder with `role`
/// (`Role::Desktop` or `Role::Server`) and issues `initial` source grants only (no
/// `history_grant`, which belongs exclusively to joining desktop members).
pub fn create_group_for_sources(
    c: &Conn<'_>,
    recovery: &Key,
    role: Role,
    at: Utc,
    granted: &[&str],
) -> Result<Genesis> {
    require_transaction(c)?;
    if outbox::is_enabled(c)? || anchor(c)?.is_some() || is_owner(c)? {
        return Err(Error::Outbox(OutboxError::GroupExists));
    }
    let device_id = device::device_id_in(c)?;
    for source in granted.iter().copied() {
        let (owner, generation) = ownership_in(c, source)?;
        if owner.as_deref() != Some(device_id.as_str()) || generation != 0 {
            return Err(Error::Value(
                "Kaynak sahipliği senkron kurulumuna uygun değil".into(),
            ));
        }
    }
    let group_id = kapi_crypto::ids::new_device_id()?;
    let root = Key::random()?;
    let owner_pk = signing_public_key(&root);
    let anchor = TrustAnchor::new(&group_id, owner_pk).map_err(control)?;
    pin_anchor(c, &anchor, at)?;
    let keys = ensure_device_keys(c, at)?;
    outbox::init_group(c, &group_id, &anchor.fingerprint(), at)?;

    let mut changes = vec![Change {
        id: new_change_id().map_err(wire)?,
        body: ChangeBody::Admit {
            device_id: device_id.clone(),
            sign_pk: keys.sign_pk(),
            kx_pk: keys.kx_pk(),
            kx_pq_pk: keys.kx_pq_pk(),
            role,
        },
    }];
    let mut sources = Vec::new();
    for source in granted.iter().copied().map(str::to_owned) {
        let source_id = kapi_crypto::ids::new_device_id()?;
        changes.push(Change {
            id: new_change_id().map_err(wire)?,
            body: ChangeBody::SourceGrant(SourceGrant {
                source_id: source_id.clone(),
                source: source.clone(),
                from_device_id: None,
                to_device_id: device_id.clone(),
                from_generation: 0,
                to_generation: 1,
                final_seq: None,
                handoff_id: None,
                mode: GrantMode::Initial,
            }),
        });
        sources.push((source_id, source));
    }
    let built = ControlState::new(anchor)
        .build_next(changes, &root)
        .map_err(control)?;
    // Wraps first: `accept_control` projects into `sync_group`/`sync_source_versions`.
    let (nonce, ciphertext) = wrap_owner(recovery, &root, &group_id, &owner_pk)?;
    c.execute(
        "INSERT INTO sync_owner (id, group_id, owner_pk, nonce, ciphertext, created_at) \
         VALUES (1, ?, ?, ?, ?, ?)",
        params![
            group_id,
            owner_pk.as_slice(),
            nonce,
            ciphertext,
            at.timestamp()
        ],
    )?;
    put_key(c, OWNER_ROOT, root.bytes(), at)?;
    put_group_key(c, 1, &Key::random()?, at)?;
    match accept_control(c, &built.bytes, at)? {
        ControlOutcome::Advanced { revision: 1 } => {}
        _ => return Err(Error::Value("CONTROL_NOT_ADVANCED".into())),
    }
    Ok(Genesis {
        fingerprint: kapi_sync::control::sha256_hex(&owner_pk),
        group_id,
        owner_pk,
        device_id,
        control_sha256: built.sha256,
        sources,
    })
}

// ---- source handoff grant (C -> B, 6.7) -------------------------------------------------

/// Owner: one revision with a `handoff` source grant (`from` -> `to`, one generation up) naming
/// the `handoff_id` and `final_seq` of the old owner's `source.handoff` record. Without it a
/// receiver keeps the handoff packets waiting (`dependency = 'handoff'`). `from_generation` is
/// the wire generation the control chain holds for the source.
#[allow(clippy::too_many_arguments)]
pub fn owner_grant_handoff(
    c: &Conn<'_>,
    source_id: &str,
    source: &str,
    from: &str,
    to: &str,
    from_generation: u64,
    handoff_id: &str,
    final_seq: u64,
    at: Utc,
) -> Result<()> {
    owner_commit(
        c,
        vec![Change {
            id: new_change_id().map_err(wire)?,
            body: ChangeBody::SourceGrant(SourceGrant {
                source_id: source_id.to_owned(),
                source: source.to_owned(),
                from_device_id: Some(from.to_owned()),
                to_device_id: to.to_owned(),
                from_generation,
                to_generation: from_generation + 1,
                final_seq: Some(final_seq),
                handoff_id: Some(handoff_id.to_owned()),
                mode: GrantMode::Handoff,
            }),
        }],
        at,
    )?;
    Ok(())
}
