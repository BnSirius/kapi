use crate::{sorted_json, Error, Result};
use base64::{
    alphabet,
    engine::{
        general_purpose::GeneralPurpose, general_purpose::GeneralPurposeConfig, DecodePaddingMode,
    },
    Engine,
};
use kapi_crypto::{
    blake2b_keyed, derive_subkey, format_recovery_key, parse_recovery_key, password_kek,
    random_bytes, seal, unseal, KdfParams, Key, Secret,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use zeroize::Zeroizing;

pub const KEYFILE_NAME: &str = "kapi.keys.json";
/// 7.4: an empty file next to the key file while the desktop first-run wizard is unfinished
/// (written by the core when the vault is created, removed by `POST /v1/setup/finish`).
pub const SETUP_MARKER_NAME: &str = "kurulum-bitmedi";
/// Key file layout: v2 binds the whole document (see [`document_mac`]); v1 is refused.
const FORMAT_VERSION: u64 = 2;
/// Settings row holding the highest key-file generation this database has seen (anti-rollback,
/// K38). Only ever raised; see [`RAISE_GENERATION_SQL`].
pub(crate) const GENERATION_SETTING: &str = "keyfile_generation";
pub(crate) const RAISE_GENERATION_SQL: &str =
    "INSERT INTO settings (key, value_json) VALUES (?, ?) \
     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json \
     WHERE CAST(settings.value_json AS INTEGER) < CAST(excluded.value_json AS INTEGER)";
const MAX_BYTES: u64 = 65536;
type DatabaseHandle = Mutex<Option<Connection>>;
pub(crate) struct State {
    pub(crate) dek: Option<Key>,
    pub(crate) databases: Vec<Weak<DatabaseHandle>>,
}
pub struct Vault {
    directory: PathBuf,
    service: String,
    state: Mutex<State>,
    /// Highest key-file generation this handle has read or written. An unlock whose file is
    /// older is a rollback and is refused; the database mark is checked against it on open.
    seen: AtomicU64,
}
impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Vault([REDACTED])")
    }
}

/// A prepared recovery-key rotation (see [`Vault::begin_recovery_rotation`]). Holds the new
/// key; wiped on drop, redacted in `Debug`.
pub struct RecoveryRotation {
    key: Key,
    /// The DEK (proved by the password in step 1): the key file MAC needs it when the file is
    /// rewritten inside the database transaction, where the vault lock is already held.
    dek: Key,
    slot: Value,
    /// The recovery slot of the key file before the rotation, to put back when the database
    /// side fails after the file was already replaced.
    previous: Value,
}
impl RecoveryRotation {
    /// The new recovery key, for re-wrapping dependents.
    pub fn key(&self) -> &Key {
        &self.key
    }
    /// The new recovery key in its user-facing format (show once).
    pub fn formatted(&self) -> Secret<String> {
        format_recovery_key(&self.key)
    }
}
impl std::fmt::Debug for RecoveryRotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryRotation([REDACTED])")
    }
}

/// No discovery/default backend exists. Implementations must be explicitly injected.
/// Returned credentials own their zeroization; tests inject only in-memory fakes.
pub trait KeyringBackend {
    fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>>;
    fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()>;
    fn delete_password(&self, _service: &str, _username: &str) -> Result<()> {
        Ok(())
    }
}

/// The reference `base64.b64decode(validate=True)`: canonical padding is required, but
/// non-zero trailing bits are accepted (the AEAD tag still authenticates the bytes).
const STANDARD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);
fn encode(value: &[u8]) -> String {
    STANDARD.encode(value)
}
fn decode(value: &Value) -> Result<Vec<u8>> {
    STANDARD
        .decode(value.as_str().ok_or(Error::Invalid)?)
        .map_err(|_| Error::Invalid)
}
fn validate_password(password: &str) -> Result<()> {
    if password.chars().count() < crate::MIN_PASSWORD {
        return Err(Error::PasswordTooShort);
    }
    Ok(())
}
fn params(slot: &Value) -> Result<KdfParams> {
    let kdf = &slot["kdf"];
    let read = |name: &str| {
        kdf[name]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or(Error::Invalid)
    };
    KdfParams {
        opslimit: read("opslimit")?,
        memlimit: read("memlimit")?,
    }
    .validate()
    .map_err(Into::into)
}
fn kek(password: &str, slot: &Value) -> Result<Key> {
    if slot["kdf"]["name"] != "argon2id" {
        return Err(Error::Invalid);
    }
    Ok(password_kek(
        password,
        &decode(&slot["kdf"]["salt"])?,
        params(slot)?,
    )?)
}

/// The reference json.dumps(sort_keys=True, separators=(',', ':'), ensure_ascii=True), with
/// `format_version` 2 (a v1 slot never authenticates under v2).
pub fn slot_aad(id: &str, slot: &Value) -> Result<Vec<u8>> {
    let mut metadata = slot.as_object().ok_or(Error::Invalid)?.clone();
    metadata.remove("nonce");
    metadata.remove("ciphertext");
    let document = json!({"format_version":FORMAT_VERSION,"slot_id":id,"metadata":metadata});
    Ok(sorted_json::dumps(&document, ",", ":")?.into_bytes())
}
fn wrap(id: &str, mut metadata: Value, kek: &Key, dek: &Key) -> Result<Value> {
    let (nonce, ciphertext) = seal(kek, dek.bytes(), &slot_aad(id, &metadata)?)?;
    metadata["nonce"] = json!(encode(&nonce));
    metadata["ciphertext"] = json!(encode(&ciphertext));
    Ok(metadata)
}
fn unwrap(id: &str, slot: &Value, kek: &Key) -> Result<Key> {
    let plaintext = unseal(
        kek,
        &decode(&slot["nonce"])?,
        &decode(&slot["ciphertext"])?,
        &slot_aad(id, slot)?,
    )?;
    Ok(Key::from_slice(&plaintext)?)
}
/// MAC over the whole key file (everything but `mac`, canonical JSON): keyed BLAKE2b-256 under
/// a subkey of the DEK. It binds the slot set, `generation` and `format_version`, so removing,
/// adding or putting back a slot is detected by anyone who has unwrapped the DEK.
fn document_mac(dek: &Key, document: &Value) -> Result<Key> {
    let mut body = document.as_object().ok_or(Error::Invalid)?.clone();
    body.remove("mac");
    let canonical = sorted_json::dumps(&Value::Object(body), ",", ":")?;
    Ok(blake2b_keyed(
        &derive_subkey(dek, "kapi-keyfile-v2")?,
        canonical.as_bytes(),
        b"kapi-keyfile-mac",
    )?)
}
/// Unlock paths report rollback as such and everything else as the generic failure.
fn unlock_error(error: Error) -> Error {
    match error {
        Error::KeyfileRollback | Error::KeyfileFormat => error,
        _ => Error::Unlock,
    }
}
fn password_slot(password: &str, dek: &Key, p: KdfParams) -> Result<Value> {
    p.validate()?;
    let metadata = json!({"type":"password","kdf":{"name":"argon2id","opslimit":p.opslimit,"memlimit":p.memlimit,"salt":encode(&random_bytes::<16>()?)}});
    wrap(
        "password",
        metadata.clone(),
        &kek(password, &metadata)?,
        dek,
    )
}

impl Vault {
    fn new(directory: &Path) -> Result<Self> {
        // The reference resolves the data directory for the keyring namespace.
        let resolved = fs::canonicalize(directory)?;
        let service = format!(
            "kapi:{}",
            hex::encode(Sha256::digest(resolved.to_string_lossy().as_bytes()))
        );
        Ok(Self {
            directory: directory.into(),
            service,
            state: Mutex::new(State {
                dek: None,
                databases: Vec::new(),
            }),
            seen: AtomicU64::new(0),
        })
    }
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn create(
        directory: impl AsRef<Path>,
        password: &str,
        p: KdfParams,
    ) -> Result<(Arc<Self>, Secret<String>)> {
        validate_password(password)?;
        p.validate()?;
        let vault = Self::pending(directory)?;
        let recovery = vault.create_keys(password, p)?;
        Ok((vault, recovery))
    }
    /// A locked handle for a directory that has no key file yet (server setup mode, 6.9): the
    /// directory is created (`0700`) like [`Vault::create`] does; nothing else is written until
    /// [`Vault::create_keys`] runs. [`Vault::unlock`] fails until then.
    pub fn pending(directory: impl AsRef<Path>) -> Result<Arc<Self>> {
        let directory = directory.as_ref();
        if directory
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(Error::Invalid);
        }
        fs::create_dir_all(directory)?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
        Ok(Arc::new(Self::new(directory)?))
    }
    /// Writes the key file for this handle's directory (atomic; [`Error::KeyfileExists`] when one
    /// is there already, also under a concurrent creator) and leaves the vault unlocked. Returns
    /// the recovery key, which is not kept anywhere.
    pub fn create_keys(&self, password: &str, p: KdfParams) -> Result<Secret<String>> {
        validate_password(password)?;
        p.validate()?;
        // Cheap early refusal like the reference; write() repeats it under the directory lock.
        if self.directory.join(KEYFILE_NAME).exists() {
            return Err(Error::KeyfileExists);
        }
        let dek = Key::random()?;
        let recovery = Key::random()?;
        let mut document = json!({"format_version":FORMAT_VERSION,"slots":{
            "password":password_slot(password, &dek, p)?,
            "recovery":wrap("recovery", json!({"type":"recovery","kdf":{"name":"blake2b-256"}}), &derive_subkey(&recovery,"kapi-rec-v1")?, &dek)?
        }});
        self.write(&mut document, true, &dek)?;
        self.state().dek = Some(dek);
        Ok(format_recovery_key(&recovery))
    }
    pub fn open(directory: impl AsRef<Path>) -> Result<Arc<Self>> {
        let vault = Self::new(directory.as_ref())?;
        if !vault.directory.join(KEYFILE_NAME).is_file() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
        }
        Ok(Arc::new(vault))
    }
    pub fn data_dir(&self) -> &Path {
        &self.directory
    }
    pub fn keyring_service(&self) -> &str {
        &self.service
    }
    pub fn is_locked(&self) -> bool {
        self.state().dek.is_none()
    }
    fn read(&self) -> Result<Value> {
        let file = File::open(self.directory.join(KEYFILE_NAME))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Invalid);
        }
        let value: Value = serde_json::from_slice(&bytes)?;
        if let Some(version) = value["format_version"].as_u64() {
            if version != FORMAT_VERSION {
                return Err(Error::KeyfileFormat);
            }
        }
        if value["format_version"].as_u64() != Some(FORMAT_VERSION)
            || !value["slots"].is_object()
            || value["generation"].as_u64().is_none_or(|g| g == 0)
            || !value["mac"].is_string()
        {
            return Err(Error::Invalid);
        }
        Ok(value)
    }
    /// Check `document` (as returned by [`Self::read`]) against the DEK that was just unwrapped
    /// from one of its slots: the MAC must match and the generation must not be older than any
    /// this handle has seen. Returns the document's generation. Every path that trusts or
    /// rewrites a read document calls this first, so a tampered file is never re-signed.
    fn verify(&self, dek: &Key, document: &Value) -> Result<u64> {
        let given = Key::from_slice(&decode(&document["mac"])?)?;
        if !document_mac(dek, document)?.same_as(&given) {
            return Err(Error::Invalid);
        }
        let generation = document["generation"].as_u64().ok_or(Error::Invalid)?;
        if generation < self.seen.load(Ordering::SeqCst) {
            return Err(Error::KeyfileRollback);
        }
        Ok(generation)
    }
    /// Highest key-file generation this handle has seen (0 before any unlock or write).
    pub fn generation(&self) -> u64 {
        self.seen.load(Ordering::SeqCst)
    }
    /// Raise the database's stored generation mark on every open database (best effort: the
    /// settings table may not exist in a format-test database). Called with the vault lock held
    /// right after a key file write; lock order is vault -> database like everywhere else.
    fn sync_floor(&self, state: &State) {
        let generation = self.generation().to_string();
        for db in state.databases.iter().filter_map(Weak::upgrade) {
            let guard = db.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(connection) = guard.as_ref() {
                let _ = connection.execute(RAISE_GENERATION_SQL, [GENERATION_SETTING, &generation]);
            }
        }
    }
    /// Sign `document` with the next generation and replace the key file atomically.
    fn write(&self, document: &mut Value, create: bool, dek: &Key) -> Result<()> {
        let previous = document["generation"].as_u64().unwrap_or(0);
        let generation = previous.max(self.seen.load(Ordering::SeqCst)) + 1;
        document["format_version"] = FORMAT_VERSION.into();
        document["generation"] = generation.into();
        document["mac"] = encode(document_mac(dek, document)?.bytes()).into();
        // The reference json.dumps(document, sort_keys=True): default separators, ASCII only.
        let payload = sorted_json::dumps(document, ", ", ": ")?.into_bytes();
        if payload.len() as u64 > MAX_BYTES {
            return Err(Error::Invalid);
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".kapi-keys-")
            .tempfile_in(&self.directory)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temp.write_all(&payload)?;
        temp.as_file().sync_all()?;
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(&self.directory)?;
        // flock is tied to this owned directory FD and released on every return.
        if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let path = self.directory.join(KEYFILE_NAME);
        if create && path.symlink_metadata().is_ok() {
            return Err(Error::KeyfileExists);
        }
        temp.persist(path).map_err(|e| Error::Io(e.error))?;
        directory.sync_all()?;
        self.seen.fetch_max(generation, Ordering::SeqCst);
        Ok(())
    }
    pub fn with_subkey<T>(&self, context: &str, f: impl FnOnce(&Key) -> Result<T>) -> Result<T> {
        let state = self.state();
        f(&derive_subkey(
            state.dek.as_ref().ok_or(Error::Locked)?,
            context,
        )?)
    }
    fn deactivate(state: &mut State) {
        for db in state.databases.drain(..).filter_map(|w| w.upgrade()) {
            db.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        if let Some(key) = state.dek.as_mut() {
            key.wipe(); // in place: `take()` alone would wipe only the moved copy
        }
        state.dek.take();
    }
    pub fn lock(&self) {
        Self::deactivate(&mut self.state());
    }
    pub fn unlock(&self, password: &str) -> Result<()> {
        let mut state = self.state();
        let (dek, generation) = (|| {
            let doc = self.read()?;
            let slot = &doc["slots"]["password"];
            let dek = unwrap("password", slot, &kek(password, slot)?)?;
            let generation = self.verify(&dek, &doc)?;
            Ok((dek, generation))
        })()
        .map_err(unlock_error)?;
        Self::deactivate(&mut state);
        state.dek = Some(dek);
        self.seen.fetch_max(generation, Ordering::SeqCst);
        Ok(())
    }
    pub fn verify_password(&self, password: &str) -> bool {
        let state = self.state();
        let Some(dek) = state.dek.as_ref() else {
            return false;
        };
        (|| -> Result<bool> {
            let doc = self.read()?;
            let slot = &doc["slots"]["password"];
            let proved = unwrap("password", slot, &kek(password, slot)?)?;
            self.verify(&proved, &doc)?;
            Ok(dek.same_as(&proved))
        })()
        .unwrap_or(false)
    }
    pub fn change_password(&self, old: &str, new: &str) -> Result<()> {
        validate_password(new)?;
        let state = self.state();
        let (mut doc, dek, p) = (|| -> Result<_> {
            let doc = self.read()?;
            let slot = &doc["slots"]["password"];
            let dek = unwrap("password", slot, &kek(old, slot)?)?;
            self.verify(&dek, &doc)?;
            let p = params(slot)?;
            Ok((doc, dek, p))
        })()
        .map_err(unlock_error)?;
        doc["slots"]["password"] = password_slot(new, &dek, p)?;
        self.write(&mut doc, false, &dek)?;
        self.sync_floor(&state);
        Ok(())
    }
    /// Step 1 of a recovery-key rotation: prove `password`, draw a fresh recovery key and
    /// build its slot. Nothing is written. The caller re-wraps everything else that hangs on
    /// the recovery key (the sync owner root) and then calls [`Self::finish_recovery_rotation`]
    /// inside the same database transaction, so a failure before the file write rolls back.
    pub fn begin_recovery_rotation(&self, password: &str) -> Result<RecoveryRotation> {
        let _state = self.state();
        let (dek, previous) = (|| -> Result<(Key, Value)> {
            let doc = self.read()?;
            let slot = &doc["slots"]["password"];
            let dek = unwrap("password", slot, &kek(password, slot)?)?;
            self.verify(&dek, &doc)?;
            Ok((dek, doc["slots"]["recovery"].clone()))
        })()
        .map_err(unlock_error)?;
        let key = Key::random()?;
        let slot = wrap(
            "recovery",
            json!({"type":"recovery","kdf":{"name":"blake2b-256"}}),
            &derive_subkey(&key, "kapi-rec-v1")?,
            &dek,
        )?;
        Ok(RecoveryRotation {
            key,
            dek,
            slot,
            previous,
        })
    }
    /// Step 2: replace the recovery slot in the key file (atomic rename). The old recovery
    /// key stops opening the vault from here on.
    ///
    /// Takes no vault lock on purpose: it runs inside `Database::transaction`, which already
    /// holds it (a second lock would deadlock) and so also serializes against
    /// `change_password`.
    pub fn finish_recovery_rotation(&self, rotation: &RecoveryRotation) -> Result<()> {
        let mut doc = self.read()?;
        self.verify(&rotation.dek, &doc)?;
        doc["slots"]["recovery"] = rotation.slot.clone();
        self.write(&mut doc, false, &rotation.dek)
    }
    /// Undo [`Self::finish_recovery_rotation`]: put the pre-rotation recovery slot back into
    /// the key file. For a rotation whose database side did not commit; call it after the
    /// transaction ended (this takes the vault lock).
    pub fn restore_recovery_slot(&self, rotation: &RecoveryRotation) -> Result<()> {
        let state = self.state();
        let mut doc = self.read()?;
        self.verify(&rotation.dek, &doc)?;
        doc["slots"]["recovery"] = rotation.previous.clone();
        self.write(&mut doc, false, &rotation.dek)?;
        self.sync_floor(&state);
        Ok(())
    }
    /// Parse `recovery` and prove it opens this vault's recovery slot; the key is returned
    /// for deriving further wraps (sync owner root). Locks nothing and changes nothing.
    pub fn verified_recovery_key(&self, recovery: &str) -> Result<Key> {
        (|| -> Result<Key> {
            let key = parse_recovery_key(recovery)?;
            let doc = self.read()?;
            let dek = unwrap(
                "recovery",
                &doc["slots"]["recovery"],
                &derive_subkey(&key, "kapi-rec-v1")?,
            )?;
            self.verify(&dek, &doc)?;
            Ok(key)
        })()
        .map_err(unlock_error)
    }
    pub fn unlock_with_recovery(&self, recovery: &str, new: &str) -> Result<()> {
        validate_password(new)?;
        let mut state = self.state();
        let (mut doc, dek, p) = (|| -> Result<_> {
            let recovery = parse_recovery_key(recovery)?;
            let doc = self.read()?;
            let dek = unwrap(
                "recovery",
                &doc["slots"]["recovery"],
                &derive_subkey(&recovery, "kapi-rec-v1")?,
            )?;
            self.verify(&dek, &doc)?;
            let p = params(&doc["slots"]["password"])?;
            Ok((doc, dek, p))
        })()
        .map_err(unlock_error)?;
        doc["slots"]["password"] = password_slot(new, &dek, p)?;
        self.write(&mut doc, false, &dek)?;
        self.sync_floor(&state);
        Self::deactivate(&mut state);
        state.dek = Some(dek);
        Ok(())
    }
    fn device_slot_id(id: &str) -> Result<String> {
        if id.is_empty() || id.chars().count() > 200 {
            return Err(Error::Invalid);
        }
        Ok(format!("device:{id}"))
    }
    pub fn enroll_device(&self, id: &str, backend: &impl KeyringBackend) -> Result<()> {
        let state = self.state();
        let dek = state.dek.as_ref().ok_or(Error::Locked)?;
        let slot_id = Self::device_slot_id(id)?;
        let mut doc = self.read()?;
        self.verify(dek, &doc)?;
        if doc["slots"].get(&slot_id).is_some() {
            return Err(Error::DeviceExists);
        }
        let kek = Key::random()?;
        let slot = wrap(
            &slot_id,
            json!({"type":"device","kdf":{"name":"raw"}}),
            &kek,
            dek,
        )?;
        let stored = Zeroizing::new(encode(kek.bytes()));
        backend.set_password(&self.service, id, &stored)?;
        doc["slots"][slot_id] = slot;
        self.write(&mut doc, false, dek)?;
        self.sync_floor(&state);
        Ok(())
    }
    pub fn enrolled_devices(&self) -> Result<Vec<String>> {
        let state = self.state();
        let doc = self.read()?;
        // Unlocked: the list is authenticated. Locked there is no key to check it with, so it
        // is informational only (a stripped slot at worst hides a device; unlock still checks).
        if let Some(dek) = state.dek.as_ref() {
            self.verify(dek, &doc)?;
        }
        Ok(doc["slots"]
            .as_object()
            .ok_or(Error::Invalid)?
            .iter()
            .filter_map(|(id, slot)| {
                if slot["type"] == "device" {
                    id.strip_prefix("device:").map(str::to_string)
                } else {
                    None
                }
            })
            .collect())
    }
    pub fn unlock_with_device(&self, id: &str, backend: &impl KeyringBackend) -> Result<()> {
        let mut state = self.state();
        let (dek, generation) = (|| -> Result<_> {
            let slot_id = Self::device_slot_id(id)?;
            let doc = self.read()?;
            let stored = backend
                .get_password(&self.service, id)?
                .ok_or(Error::Backend)?;
            let bytes = Zeroizing::new(
                STANDARD
                    .decode(stored.as_bytes())
                    .map_err(|_| Error::Invalid)?,
            );
            let dek = unwrap(
                &slot_id,
                &doc["slots"][slot_id.clone()],
                &Key::from_slice(&bytes)?,
            )?;
            let generation = self.verify(&dek, &doc)?;
            Ok((dek, generation))
        })()
        .map_err(unlock_error)?;
        Self::deactivate(&mut state);
        state.dek = Some(dek);
        self.seen.fetch_max(generation, Ordering::SeqCst);
        Ok(())
    }
    pub fn revoke_device(&self, id: &str, backend: Option<&dyn KeyringBackend>) -> Result<()> {
        let state = self.state();
        let dek = state.dek.as_ref().ok_or(Error::Locked)?;
        let slot_id = Self::device_slot_id(id)?;
        let mut doc = self.read()?;
        self.verify(dek, &doc)?;
        if doc["slots"]
            .as_object_mut()
            .ok_or(Error::Invalid)?
            .remove(&slot_id)
            .is_some()
        {
            self.write(&mut doc, false, dek)?;
            self.sync_floor(&state);
        }
        if let Some(backend) = backend {
            backend.delete_password(&self.service, id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference wipes the `bytearray` in place (`self._dek[:] = zeros`). After `lock()` the
    /// key must not survive in the vault's own storage: `Option::take` alone zeroizes
    /// only the moved copy. The slot may later hold other bytes (the `None` payload is
    /// unspecified), so the contract checked is "the key is gone", not "all zero".
    #[test]
    fn lock_leaves_no_key_bytes_in_the_vault_storage() {
        let directory = tempfile::tempdir().unwrap();
        let kdf = KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        let (vault, _) =
            Vault::create(directory.path().join("data"), "synthetic-password-1", kdf).unwrap();
        let address = vault.state().dek.as_ref().unwrap().bytes().as_ptr();
        let stored = || -> Vec<u8> {
            // The vault (and so this storage) outlives the reads; volatile keeps the
            // compiler from assuming the bytes cannot have changed.
            (0..32)
                .map(|i| unsafe { std::ptr::read_volatile(address.add(i)) })
                .collect()
        };
        let live = stored();
        assert_eq!(live, vault.state().dek.as_ref().unwrap().bytes().to_vec());
        vault.lock();
        assert!(vault.is_locked());
        let after = stored();
        // A random 32-byte key matches a random slot at ~0.1 positions on average.
        let same = live.iter().zip(&after).filter(|(a, b)| a == b).count();
        assert!(same < 8, "key bytes linger after lock: {same} of 32 equal");
    }

    #[test]
    fn wipe_zeroizes_in_place() {
        let mut key = Key::from_slice(&[7u8; 32]).unwrap();
        key.wipe();
        assert_eq!(key.bytes(), &[0u8; 32]);
    }
}
