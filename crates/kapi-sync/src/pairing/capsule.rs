//! Key capsules (§2.4): one 32-byte value wrapped for one target device.
//!
//! Header `{v,group_id,target_device_id,control_revision,key_epoch,owner_ephemeral_pk,
//! purpose}`; the owner uses a fresh ephemeral X25519 *server* pair against the target's
//! registered key-agreement public key, content is sealed under
//! `derive_subkey(server_tx, "kapi-keywrap-v1")` with AAD `CJ(header)`, and the owner signs
//! `b"kapi-keywrap-v1\0" || CJ(header) || nonce || ciphertext`. A capsule is never written
//! to the transport folder.
use super::{b64_array, PairError, Result};
use crate::canonical::{cj, encode_b64url, parse_strict};
use crate::model::field::Obj;
use kapi_crypto::{
    derive_subkey, kx_client_session_keys, kx_public_key, kx_server_session_keys, seal, sign,
    unseal, verify, Key, SecretBytes,
};
use serde_json::{json, Value};

/// A capsule lives 10 minutes; the receiver tolerates 5 minutes of clock skew.
pub const CAPSULE_TTL_S: i64 = 600;
const SKEW_S: i64 = 300;
const SIGN_DOMAIN: &[u8] = b"kapi-keywrap-v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsulePurpose {
    EpochKey,
    PairChallenge,
}
impl CapsulePurpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EpochKey => "epoch_key",
            Self::PairChallenge => "pair_challenge",
        }
    }
    fn parse(text: &str) -> Result<Self> {
        match text {
            "epoch_key" => Ok(Self::EpochKey),
            "pair_challenge" => Ok(Self::PairChallenge),
            _ => Err(PairError::Format),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsuleHeader {
    pub group_id: String,
    pub target_device_id: String,
    pub control_revision: u64,
    pub key_epoch: u64,
    pub owner_ephemeral_pk: [u8; 32],
    pub purpose: CapsulePurpose,
}
impl CapsuleHeader {
    fn to_value(&self) -> Value {
        json!({"v": 1, "group_id": self.group_id, "target_device_id": self.target_device_id,
            "control_revision": self.control_revision, "key_epoch": self.key_epoch,
            "owner_ephemeral_pk": encode_b64url(&self.owner_ephemeral_pk),
            "purpose": self.purpose.as_str()})
    }
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        if o.uint("v", 1, 1)? != 1 {
            return Err(PairError::Format);
        }
        let header = Self {
            group_id: o.uuid("group_id", Some(4))?,
            target_device_id: o.uuid("target_device_id", None)?,
            control_revision: o.counter("control_revision")?,
            key_epoch: o.counter("key_epoch")?,
            owner_ephemeral_pk: b64_array(&mut o, "owner_ephemeral_pk")?,
            purpose: CapsulePurpose::parse(o.str("purpose", 1, 16)?)?,
        };
        o.finish(crate::Error::Schema)?;
        Ok(header)
    }
}

/// What a capsule carries once opened.
#[derive(Debug, PartialEq, Eq)]
pub struct CapsuleContent {
    pub capsule_id: String,
    pub value: SecretBytes<32>,
    pub control_sha256: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capsule {
    pub header: CapsuleHeader,
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
    pub owner_signature: [u8; 64],
}

fn wrap_key(base: &Key) -> Result<Key> {
    Ok(derive_subkey(base, "kapi-keywrap-v1")?)
}
fn signed_bytes(header: &CapsuleHeader, nonce: &[u8; 24], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let mut out = SIGN_DOMAIN.to_vec();
    out.extend_from_slice(&cj(&header.to_value())?);
    out.extend_from_slice(nonce);
    out.extend_from_slice(ciphertext);
    Ok(out)
}

impl Capsule {
    /// Wrap `value` for `target_kx_pk`. `ephemeral_seed` is a fresh random key the caller
    /// drops afterwards; `now` is unix seconds.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        owner_seed: &Key,
        ephemeral_seed: &Key,
        group_id: &str,
        target_device_id: &str,
        target_kx_pk: &[u8; 32],
        control_revision: u64,
        control_sha256: &str,
        key_epoch: u64,
        purpose: CapsulePurpose,
        value: &[u8; 32],
        now: i64,
    ) -> Result<Self> {
        let header = CapsuleHeader {
            group_id: group_id.to_owned(),
            target_device_id: target_device_id.to_owned(),
            control_revision,
            key_epoch,
            owner_ephemeral_pk: kx_public_key(ephemeral_seed),
            purpose,
        };
        let content = json!({"capsule_id": kapi_crypto::ids::new_device_id()
                .map_err(|_| PairError::Key)?,
            "value": encode_b64url(value), "control_sha256": control_sha256,
            "expires_at": now + CAPSULE_TTL_S});
        let session = kx_server_session_keys(ephemeral_seed, target_kx_pk)?;
        let (nonce, ciphertext) = seal(
            &wrap_key(&session.tx)?,
            &cj(&content)?,
            &cj(&header.to_value())?,
        )?;
        let owner_signature = sign(owner_seed, &signed_bytes(&header, &nonce, &ciphertext)?);
        Ok(Self {
            header,
            nonce,
            ciphertext,
            owner_signature,
        })
    }

    /// Owner signature and group binding only (no key needed): what a relay that cannot open
    /// the capsule (the HTTPS server's mailbox) may check before it stores one.
    pub fn verify_owner(&self, owner_pk: &[u8; 32], group_id: &str) -> Result<()> {
        if self.header.group_id != group_id {
            return Err(PairError::Mismatch);
        }
        verify(
            owner_pk,
            &signed_bytes(&self.header, &self.nonce, &self.ciphertext)?,
            &self.owner_signature,
        )
        .map_err(|_| PairError::Signature)
    }

    /// Verify the owner signature, open with the target's key-agreement seed and check the
    /// binding (`group_id`, target device) and the lifetime. Idempotent: no state.
    pub fn open(
        &self,
        owner_pk: &[u8; 32],
        group_id: &str,
        my_device_id: &str,
        my_kx_seed: &Key,
        now: i64,
    ) -> Result<CapsuleContent> {
        if self.header.group_id != group_id || self.header.target_device_id != my_device_id {
            return Err(PairError::Mismatch);
        }
        verify(
            owner_pk,
            &signed_bytes(&self.header, &self.nonce, &self.ciphertext)?,
            &self.owner_signature,
        )
        .map_err(|_| PairError::Signature)?;
        let session = kx_client_session_keys(my_kx_seed, &self.header.owner_ephemeral_pk)?;
        let plain = unseal(
            &wrap_key(&session.rx)?,
            &self.nonce,
            &self.ciphertext,
            &cj(&self.header.to_value())?,
        )?;
        let value = parse_strict(&plain, 4096)?;
        let mut o = Obj::new(&value)?;
        let content = CapsuleContent {
            capsule_id: o.uuid("capsule_id", Some(4))?,
            value: SecretBytes::new(b64_array(&mut o, "value")?),
            control_sha256: o.sha256("control_sha256")?,
            expires_at: o.uint("expires_at", 0, crate::canonical::MAX_SAFE_INT)? as i64,
        };
        o.finish(crate::Error::Schema)?;
        if now > content.expires_at + SKEW_S || content.expires_at > now + CAPSULE_TTL_S + SKEW_S {
            return Err(PairError::Expired);
        }
        Ok(content)
    }

    pub fn to_value(&self) -> Value {
        json!({"header": self.header.to_value(), "nonce": encode_b64url(&self.nonce),
            "ciphertext": encode_b64url(&self.ciphertext),
            "owner_signature": encode_b64url(&self.owner_signature)})
    }
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let header = CapsuleHeader::from_value(o.get("header")?)?;
        let nonce = b64_array::<24>(&mut o, "nonce")?;
        let text = o.str("ciphertext", 1, 8192)?;
        let ciphertext = crate::canonical::decode_b64url(text).ok_or(PairError::Format)?;
        if encode_b64url(&ciphertext) != text {
            return Err(PairError::Format);
        }
        let owner_signature = b64_array::<64>(&mut o, "owner_signature")?;
        o.finish(crate::Error::Schema)?;
        Ok(Self {
            header,
            nonce,
            ciphertext,
            owner_signature,
        })
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(cj(&self.to_value())?)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&parse_strict(bytes, 16 << 10)?)
    }
}
