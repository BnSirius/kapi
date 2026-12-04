//! Key capsules (§2.4, hybrid v2 / K48): one 32-byte value wrapped for one target device.
//!
//! Header `{v:2,group_id,target_device_id,control_revision,key_epoch,owner_ephemeral_pk,
//! mlkem_ct,purpose}`. The owner combines a fresh ephemeral X25519 secret against the
//! target's registered `kx_pk` with an ML-KEM-768 encapsulation to the target's `kx_pq_pk`
//! (`kapi_crypto::pq::hybrid_capsule_key`, binding ct, eph pk, both recipient keys and the
//! header hash); the content is sealed under that key with AAD `CJ(header)`, and the owner
//! signs `b"kapi-keywrap-v2\0" || CJ(header) || nonce || ciphertext`. v1 capsules (classic
//! X25519 only) are not read: they fail with [`PairError::Upgrade`]. A capsule is never
//! written to the transport folder.
use super::{b64_array, PairError, Result};
use crate::canonical::{cj, decode_b64url, encode_b64url, parse_strict, MAX_SAFE_INT};
use crate::model::field::Obj;
use kapi_crypto::pq::{
    hybrid_capsule_key, mlkem_encapsulate, CombinerContext, MlKemKeypair, MLKEM_CT_LEN,
    MLKEM_PK_LEN,
};
use kapi_crypto::{kx_dh, kx_public_key, seal, sign, unseal, verify, Key, SecretBytes};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A capsule lives 10 minutes; the receiver tolerates 5 minutes of clock skew.
pub const CAPSULE_TTL_S: i64 = 600;
const SKEW_S: i64 = 300;
const SIGN_DOMAIN: &[u8] = b"kapi-keywrap-v2\0";
/// Capsule wire version; `1` was the classic X25519 construction and is refused.
pub const CAPSULE_VERSION: u64 = 2;
/// Upper bound of one serialized capsule (~2.4 KiB in practice).
pub const MAX_CAPSULE_BYTES: usize = 8 << 10;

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
    pub mlkem_ct: [u8; MLKEM_CT_LEN],
    pub purpose: CapsulePurpose,
}
impl CapsuleHeader {
    fn fields(&self) -> Value {
        json!({"v": CAPSULE_VERSION, "group_id": self.group_id,
            "target_device_id": self.target_device_id,
            "control_revision": self.control_revision, "key_epoch": self.key_epoch,
            "owner_ephemeral_pk": encode_b64url(&self.owner_ephemeral_pk),
            "purpose": self.purpose.as_str()})
    }
    fn to_value(&self) -> Value {
        let mut value = self.fields();
        value["mlkem_ct"] = json!(encode_b64url(&self.mlkem_ct));
        value
    }
    /// `SHA-256(CJ(header without mlkem_ct))`: the header binding of the combiner (the
    /// ciphertext itself is a separate combiner input).
    fn hash_without_ct(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(cj(&self.fields())?).into())
    }
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        match o.uint("v", 1, MAX_SAFE_INT)? {
            CAPSULE_VERSION => {}
            1 => return Err(PairError::Upgrade),
            _ => return Err(PairError::Format),
        }
        let header = Self {
            group_id: o.uuid("group_id", Some(4))?,
            target_device_id: o.uuid("target_device_id", None)?,
            control_revision: o.counter("control_revision")?,
            key_epoch: o.counter("key_epoch")?,
            owner_ephemeral_pk: b64_array(&mut o, "owner_ephemeral_pk")?,
            mlkem_ct: b64_array(&mut o, "mlkem_ct")?,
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

/// The AEAD key of the hybrid construction (receiver and sender derive the same one).
fn wrap_key(
    ss_m: &Key,
    ss_x: &Key,
    header: &CapsuleHeader,
    target_kx_pk: &[u8; 32],
    target_pq_pk: &[u8; MLKEM_PK_LEN],
) -> Result<Key> {
    Ok(hybrid_capsule_key(
        ss_m,
        ss_x,
        &CombinerContext {
            mlkem_ct: &header.mlkem_ct,
            eph_pk: &header.owner_ephemeral_pk,
            target_kx_pk,
            target_pq_pk,
            header_hash: &header.hash_without_ct()?,
        },
    )?)
}
pub(super) fn signed_bytes(
    header: &CapsuleHeader,
    nonce: &[u8; 24],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    let mut out = SIGN_DOMAIN.to_vec();
    out.extend_from_slice(&cj(&header.to_value())?);
    out.extend_from_slice(nonce);
    out.extend_from_slice(ciphertext);
    Ok(out)
}

impl Capsule {
    /// Wrap `value` for the target's `target_kx_pk` and `target_pq_pk`. `ephemeral_seed` is a
    /// fresh random key the caller drops afterwards; `now` is unix seconds.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        owner_seed: &Key,
        ephemeral_seed: &Key,
        group_id: &str,
        target_device_id: &str,
        target_kx_pk: &[u8; 32],
        target_pq_pk: &[u8; MLKEM_PK_LEN],
        control_revision: u64,
        control_sha256: &str,
        key_epoch: u64,
        purpose: CapsulePurpose,
        value: &[u8; 32],
        now: i64,
    ) -> Result<Self> {
        // An invalid or small-order recipient key fails here, before anything is built.
        let ss_x = kx_dh(ephemeral_seed, target_kx_pk)?;
        let (mlkem_ct, ss_m) = mlkem_encapsulate(target_pq_pk)?;
        let header = CapsuleHeader {
            group_id: group_id.to_owned(),
            target_device_id: target_device_id.to_owned(),
            control_revision,
            key_epoch,
            owner_ephemeral_pk: kx_public_key(ephemeral_seed),
            mlkem_ct,
            purpose,
        };
        let content = json!({"capsule_id": kapi_crypto::ids::new_device_id()
                .map_err(|_| PairError::Key)?,
            "value": encode_b64url(value), "control_sha256": control_sha256,
            "expires_at": now + CAPSULE_TTL_S});
        let key = wrap_key(&ss_m, &ss_x, &header, target_kx_pk, target_pq_pk)?;
        let (nonce, ciphertext) = seal(&key, &cj(&content)?, &cj(&header.to_value())?)?;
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

    /// Verify the owner signature, open with the target's key-agreement seed and ML-KEM key
    /// pair and check the binding (`group_id`, target device) and the lifetime. Idempotent: no state.
    pub fn open(
        &self,
        owner_pk: &[u8; 32],
        group_id: &str,
        my_device_id: &str,
        my_kx_seed: &Key,
        my_pq: &MlKemKeypair,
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
        let ss_x = kx_dh(my_kx_seed, &self.header.owner_ephemeral_pk)?;
        let ss_m = my_pq.decapsulate(&self.header.mlkem_ct)?;
        let key = wrap_key(
            &ss_m,
            &ss_x,
            &self.header,
            &kx_public_key(my_kx_seed),
            my_pq.public_key(),
        )?;
        let plain = unseal(
            &key,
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
        let text = o.str("ciphertext", 1, 2048)?;
        let ciphertext = decode_b64url(text).ok_or(PairError::Format)?;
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
        Self::from_value(&parse_strict(bytes, MAX_CAPSULE_BYTES)?)
    }
}
