//! Post-quantum half of the key capsule (docs/PQ-GECIS.md): ML-KEM-768 (FIPS 203) through
//! `aws-lc-rs` and the hybrid combiner that mixes it with the X25519 secret.
//!
//! The device ML-KEM key is generated randomly (the safe `aws-lc-rs` API has no seed
//! derivation). The 2400-byte private key and the 1184-byte public key are stored apart
//! because a key restored from bytes cannot derive its public half. Private material lives
//! in `Zeroizing` buffers and every freshly generated or restored key passes a
//! encapsulate/decapsulate self-test before it is handed out.
use crate::{Error, Key, Result, Secret};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use zeroize::Zeroizing;

pub const MLKEM_PK_LEN: usize = 1184;
pub const MLKEM_DK_LEN: usize = 2400;
pub const MLKEM_CT_LEN: usize = 1088;
/// BLAKE2b `person` of the capsule combiner; the version lives here (domain separation).
pub const CAPSULE_COMBINER_PERSON: &[u8] = b"kapi-capsule-v2";

/// A device ML-KEM-768 key pair. No `Clone`; `Debug` is redacted.
pub struct MlKemKeypair {
    dk: Secret<Vec<u8>>,
    pk: [u8; MLKEM_PK_LEN],
}
impl std::fmt::Debug for MlKemKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MlKemKeypair([REDACTED])")
    }
}
impl MlKemKeypair {
    /// Fresh random pair, self-tested.
    pub fn generate() -> Result<Self> {
        let dk = DecapsulationKey::generate(&ML_KEM_768).map_err(|_| Error::Random)?;
        let bytes = Zeroizing::new(
            dk.key_bytes()
                .map_err(|_| Error::Invalid)?
                .as_ref()
                .to_vec(),
        );
        let pk_bytes = dk
            .encapsulation_key()
            .and_then(|k| k.key_bytes())
            .map_err(|_| Error::Invalid)?;
        let pk: [u8; MLKEM_PK_LEN] = pk_bytes.as_ref().try_into().map_err(|_| Error::Invalid)?;
        Self::restore(&bytes, &pk)
    }
    /// Rebuild from stored bytes and prove the two halves belong together.
    pub fn restore(dk: &[u8], pk: &[u8]) -> Result<Self> {
        let pk: [u8; MLKEM_PK_LEN] = pk.try_into().map_err(|_| Error::Invalid)?;
        if dk.len() != MLKEM_DK_LEN {
            return Err(Error::Invalid);
        }
        let pair = Self {
            dk: Secret::new(dk.to_vec()),
            pk,
        };
        let (ct, sent) = mlkem_encapsulate(&pair.pk)?;
        let got = mlkem_decapsulate(&pair.dk, &ct)?;
        if !sent.same_as(&got) {
            return Err(Error::Invalid);
        }
        Ok(pair)
    }
    pub fn public_key(&self) -> &[u8; MLKEM_PK_LEN] {
        &self.pk
    }
    /// The 2400-byte private key, for sealed storage only.
    pub fn private_bytes(&self) -> &[u8] {
        &self.dk
    }
    pub fn decapsulate(&self, ct: &[u8; MLKEM_CT_LEN]) -> Result<Key> {
        mlkem_decapsulate(&self.dk, ct)
    }
}

/// ML-KEM modulus `q` and byte length of the 768 encoded 12-bit coefficients in an ML-KEM-768 key.
const MLKEM_Q: u16 = 3329;
const MLKEM_ENCODED_T_LEN: usize = 1152;

/// A public key must be a well-formed ML-KEM-768 encapsulation key of the right length
/// (FIPS 203 §7.2 encapsulation key modulus check: every 12-bit coefficient < 3329).
pub fn validate_mlkem_pk(pk: &[u8]) -> Result<()> {
    if pk.len() != MLKEM_PK_LEN {
        return Err(Error::Invalid);
    }
    for chunk in pk[..MLKEM_ENCODED_T_LEN].as_chunks::<3>().0 {
        let a = u16::from(chunk[0]) | (u16::from(chunk[1] & 0x0f) << 8);
        let b = u16::from(chunk[1] >> 4) | (u16::from(chunk[2]) << 4);
        if a >= MLKEM_Q || b >= MLKEM_Q {
            return Err(Error::Invalid);
        }
    }
    EncapsulationKey::new(&ML_KEM_768, pk)
        .map(|_| ())
        .map_err(|_| Error::Invalid)
}

pub fn mlkem_encapsulate(pk: &[u8]) -> Result<([u8; MLKEM_CT_LEN], Key)> {
    let key = EncapsulationKey::new(&ML_KEM_768, pk).map_err(|_| Error::Invalid)?;
    let (ct, ss) = key.encapsulate().map_err(|_| Error::Invalid)?;
    let ct: [u8; MLKEM_CT_LEN] = ct.as_ref().try_into().map_err(|_| Error::Invalid)?;
    Ok((ct, Key::from_slice(ss.as_ref())?))
}

/// ML-KEM decapsulation uses implicit rejection: a damaged ciphertext yields an unrelated
/// secret, so the caller's AEAD check is what fails.
pub fn mlkem_decapsulate(dk: &[u8], ct: &[u8; MLKEM_CT_LEN]) -> Result<Key> {
    let key = DecapsulationKey::new(&ML_KEM_768, dk).map_err(|_| Error::Invalid)?;
    let ss = key
        .decapsulate(Ciphertext::from(ct.as_slice()))
        .map_err(|_| Error::Invalid)?;
    Key::from_slice(ss.as_ref())
}

/// Public values bound by the combiner next to the two shared secrets.
pub struct CombinerContext<'a> {
    pub mlkem_ct: &'a [u8; MLKEM_CT_LEN],
    pub eph_pk: &'a [u8; 32],
    pub target_kx_pk: &'a [u8; 32],
    pub target_pq_pk: &'a [u8; MLKEM_PK_LEN],
    /// `SHA-256(CJ(header without mlkem_ct))`.
    pub header_hash: &'a [u8; 32],
}

/// X-Wing-shaped combiner over BLAKE2b-256 (docs/PQ-GECIS.md §2.2). Every input has a fixed
/// length, so plain concatenation is unambiguous:
/// `ss_m || ss_x || ct_m || eph_pk || target_kx_pk || SHA-256(target_pq_pk) || header_hash`
/// hashed with `person = "kapi-capsule-v2"`. The ML-KEM secret comes first, as in X-Wing.
pub fn hybrid_capsule_key(ss_m: &Key, ss_x: &Key, ctx: &CombinerContext<'_>) -> Result<Key> {
    use sha2::{Digest, Sha256};
    let mut state = blake2b_simd::Params::new()
        .hash_length(32)
        .personal(CAPSULE_COMBINER_PERSON)
        .to_state();
    state.update(ss_m.bytes());
    state.update(ss_x.bytes());
    state.update(ctx.mlkem_ct);
    state.update(ctx.eph_pk);
    state.update(ctx.target_kx_pk);
    state.update(&Sha256::digest(ctx.target_pq_pk));
    state.update(ctx.header_hash);
    Key::from_slice(state.finalize().as_bytes())
}
