//! The reference v1 byte formats. Secret buffers own their zeroization; Debug is redacted.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{aead::Aead, aead::Payload, KeyInit, XChaCha20Poly1305, XNonce};
use ed25519_dalek::Signer;
use std::fmt;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub type Result<T> = std::result::Result<T, Error>;

/// Owned plaintext/recovery material: wipe on drop and redact Debug.
/// Access to the inner value must be explicit; Display and Clone are omitted.
pub struct Secret<T: zeroize::Zeroize>(Zeroizing<T>);
impl<T: zeroize::Zeroize> Secret<T> {
    pub fn new(value: T) -> Self {
        Self(Zeroizing::new(value))
    }
}
impl<T: zeroize::Zeroize> std::ops::Deref for Secret<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: zeroize::Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}
impl<T: zeroize::Zeroize> zeroize::ZeroizeOnDrop for Secret<T> {}

/// Fixed-size secret bytes (pairing codes, challenges, wrapped group keys): wiped on drop,
/// redacted `Debug`, constant-time equality, and deliberately no `Clone`.
pub struct SecretBytes<const N: usize>(Zeroizing<[u8; N]>);
impl<const N: usize> SecretBytes<N> {
    pub fn new(bytes: [u8; N]) -> Self {
        Self(Zeroizing::new(bytes))
    }
    pub fn bytes(&self) -> &[u8; N] {
        &self.0
    }
}
impl<const N: usize> fmt::Debug for SecretBytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes([REDACTED])")
    }
}
impl<const N: usize> PartialEq for SecretBytes<N> {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.as_slice().ct_eq(other.0.as_slice()))
    }
}
impl<const N: usize> Eq for SecretBytes<N> {}
impl<const N: usize> zeroize::ZeroizeOnDrop for SecretBytes<N> {}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Authentication,
    Random,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "Geçersiz kripto biçimi",
            Self::Authentication => "Doğrulama başarısız",
            Self::Random => "Rastgele üretim başarısız",
        })
    }
}
impl std::error::Error for Error {}

pub struct Key(Zeroizing<[u8; 32]>);
impl zeroize::ZeroizeOnDrop for Key {}
impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key([REDACTED])")
    }
}
impl Key {
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let mut key = Self(Zeroizing::new([0; 32]));
        if bytes.len() != 32 {
            return Err(Error::Invalid);
        }
        key.0.copy_from_slice(bytes);
        Ok(key)
    }
    pub fn random() -> Result<Self> {
        let mut key = Self(Zeroizing::new([0; 32]));
        getrandom::getrandom(key.0.as_mut()).map_err(|_| Error::Random)?;
        Ok(key)
    }
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
    /// Zero the bytes where they are stored (the reference: `dek[:] = zeros`). Moving a key out
    /// of an `Option` zeroizes only the moved copy, so owners call this before dropping.
    pub fn wipe(&mut self) {
        zeroize::Zeroize::zeroize(&mut *self.0);
    }
    pub fn same_as(&self, other: &Self) -> bool {
        bool::from(self.bytes().ct_eq(other.bytes()))
    }
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(|_| Error::Random)?;
    Ok(bytes)
}

pub fn derive_subkey(dek: &Key, context: &str) -> Result<Key> {
    if context.is_empty() || context.len() > 16 || !context.is_ascii() {
        return Err(Error::Invalid);
    }
    blake_keyed(dek, context.as_bytes())
}

fn blake_keyed(dek: &Key, person: &[u8]) -> Result<Key> {
    let hash = blake2b_simd::Params::new()
        .hash_length(32)
        .key(dek.bytes())
        .personal(person)
        .hash(b"");
    Key::from_slice(hash.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub opslimit: u32,
    pub memlimit: u32,
}
impl Default for KdfParams {
    fn default() -> Self {
        Self {
            opslimit: 2,
            memlimit: 67_108_864,
        }
    }
}
impl KdfParams {
    #[cfg(not(any(test, feature = "test-kdf")))]
    pub fn validate(self) -> Result<Self> {
        if !(2..=10).contains(&self.opslimit)
            || !(19 * 1024 * 1024..=268_435_456).contains(&self.memlimit)
        {
            return Err(Error::Invalid);
        }
        Ok(self)
    }

    #[cfg(any(test, feature = "test-kdf"))]
    pub fn validate(self) -> Result<Self> {
        if !(1..=10).contains(&self.opslimit) || !(8192..=268_435_456).contains(&self.memlimit) {
            return Err(Error::Invalid);
        }
        Ok(self)
    }
}

pub fn password_kek(password: &str, salt: &[u8], params: KdfParams) -> Result<Key> {
    params.validate()?;
    if salt.len() != 16 {
        return Err(Error::Invalid);
    }
    let params = Params::new(params.memlimit / 1024, params.opslimit, 1, Some(32))
        .map_err(|_| Error::Invalid)?;
    let mut key = Key(Zeroizing::new([0; 32]));
    let mut memory = Zeroizing::new(vec![argon2::Block::default(); params.block_count()]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(
            password.as_bytes(),
            salt,
            key.0.as_mut(),
            memory.as_mut_slice(),
        )
        .map_err(|_| Error::Invalid)?;
    Ok(key)
}

pub fn seal(key: &Key, plaintext: &[u8], aad: &[u8]) -> Result<([u8; 24], Vec<u8>)> {
    let nonce = random_bytes()?;
    Ok((nonce, seal_with_nonce(key, &nonce, plaintext, aad)?))
}

/// Explicit nonce is for external format vectors; callers must never reuse one.
pub fn seal_with_nonce(
    key: &Key,
    nonce: &[u8; 24],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    XChaCha20Poly1305::new(key.bytes().into())
        .encrypt(
            nonce.into(),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Authentication)
}

pub fn unseal(key: &Key, nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> Result<Secret<Vec<u8>>> {
    // The reference: a wrong-size nonce or a ciphertext shorter than the 16-byte tag is a
    // malformed input (TypeError/ValueError), not an authentication failure.
    if nonce.len() != 24 || ciphertext.len() < 16 {
        return Err(Error::Invalid);
    }
    XChaCha20Poly1305::new(key.bytes().into())
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Secret::new)
        .map_err(|_| Error::Authentication)
}

const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
fn checksum(key: &Key) -> [u8; 4] {
    let hash = blake2b_simd::Params::new()
        .hash_length(4)
        .personal(b"kapi-recovery-v1")
        .hash(key.bytes());
    let mut result = [0; 4];
    result.copy_from_slice(hash.as_bytes());
    result
}
pub fn format_recovery_key(key: &Key) -> Secret<String> {
    let mut payload = Zeroizing::new([0u8; 36]);
    payload[..32].copy_from_slice(key.bytes());
    payload[32..].copy_from_slice(&checksum(key));
    let mut output = Zeroizing::new(String::new());
    for i in 0..58 {
        if i > 0 && i % 4 == 0 {
            output.push('-');
        }
        let mut value = 0;
        for bit in i * 5..i * 5 + 5 {
            value = (value << 1)
                | if bit < 288 {
                    (payload[bit / 8] >> (7 - bit % 8)) & 1
                } else {
                    0
                };
        }
        output.push(ALPHABET[value as usize] as char);
    }
    Secret::new(std::mem::take(&mut *output))
}
/// The reference `str.isspace` also treats U+001C..U+001F as whitespace; Rust does not.
/// Common Unicode dash variants and zero-width format characters from copy-paste are also stripped.
pub fn parse_recovery_key(value: &str) -> Result<Key> {
    let cleaned = Zeroizing::new(
        value
            .chars()
            .flat_map(char::to_uppercase)
            .filter(|&c| {
                !c.is_whitespace()
                    && !matches!(
                        c,
                        '-' | '\x1c'..='\x1f'
                            | '\u{2010}'..='\u{2015}'
                            | '\u{2212}'
                            | '\u{200B}'
                            | '\u{200C}'
                            | '\u{200D}'
                            | '\u{FEFF}'
                    )
            })
            .map(|c| match c {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            })
            .collect::<String>(),
    );
    if cleaned.chars().count() != 58 {
        return Err(Error::Invalid);
    }
    let mut payload = Zeroizing::new([0u8; 36]);
    for (i, c) in cleaned.chars().enumerate() {
        let value = ALPHABET
            .iter()
            .position(|v| char::from(*v) == c)
            .ok_or(Error::Invalid)? as u8;
        if i == 57 && value & 3 != 0 {
            return Err(Error::Invalid);
        }
        for b in 0..5 {
            let bit = i * 5 + b;
            if bit < 288 {
                payload[bit / 8] |= ((value >> (4 - b)) & 1) << (7 - bit % 8);
            }
        }
    }
    let key = Key::from_slice(&payload[..32])?;
    if !bool::from(payload[32..].ct_eq(&checksum(&key))) {
        return Err(Error::Invalid);
    }
    Ok(key)
}

const HEADER: &[u8] = b"KAPISEG\x01";
pub fn seal_segment(key: &Key, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let bound = [HEADER, aad].concat();
    let (nonce, ciphertext) = seal(key, plaintext, &bound)?;
    Ok([HEADER, &nonce, &ciphertext].concat())
}
pub fn open_segment(key: &Key, envelope: &[u8], aad: &[u8]) -> Result<Secret<Vec<u8>>> {
    if !envelope.starts_with(HEADER) || envelope.len() < 48 {
        return Err(Error::Invalid);
    }
    unseal(
        key,
        &envelope[8..32],
        &envelope[32..],
        &[HEADER, aad].concat(),
    )
}

/// Ed25519 seed is a Key; dalek's signing key zeroizes on drop. Never Debug it.
pub fn signing_public_key(seed: &Key) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(seed.bytes())
        .verifying_key()
        .to_bytes()
}
/// X25519 public key of the key-agreement pair whose private scalar is the clamped
/// `SHA-512(seed)[..32]` (the Ed25519 expansion, so the scalar multiplication is the one
/// dalek already ships). `seed` is an independent random value, **never** the device's
/// signing seed (SENKRON-PROTOKOL §2.1); only the public derivation is exposed here, the
/// Diffie-Hellman itself belongs to the pairing step.
pub fn kx_public_key(seed: &Key) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(seed.bytes())
        .verifying_key()
        .to_montgomery()
        .to_bytes()
}

/// X25519 (RFC 7748 §5): `scalar` is clamped inside, `point` is a u-coordinate. An all-zero
/// result (small-order input) is refused like libsodium's `crypto_scalarmult`.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> Result<Key> {
    let shared = Zeroizing::new(
        curve25519_dalek::montgomery::MontgomeryPoint(*point)
            .mul_clamped(*scalar)
            .to_bytes(),
    );
    if bool::from(shared.ct_eq(&[0u8; 32])) {
        return Err(Error::Invalid);
    }
    Key::from_slice(&*shared)
}
/// The key-agreement private scalar bytes of a seed (`SHA-512(seed)[..32]`, clamped by
/// [`x25519`]); the same expansion [`kx_public_key`] uses.
fn kx_scalar(seed: &Key) -> Key {
    use sha2::{Digest, Sha512};
    let hash = Zeroizing::new(Sha512::digest(seed.bytes()).to_vec());
    Key::from_slice(&hash[..32]).expect("32 bytes")
}
/// Diffie-Hellman between this key-agreement seed and a peer's X25519 public key.
pub fn kx_dh(seed: &Key, peer_public: &[u8; 32]) -> Result<Key> {
    x25519(kx_scalar(seed).bytes(), peer_public)
}
/// Directional session keys, libsodium `crypto_kx_*_session_keys` compatible:
/// `h = BLAKE2b-512(q || client_pk || server_pk)`, client `rx = h[..32], tx = h[32..]`,
/// server `rx = h[32..], tx = h[..32]`.
pub struct SessionKeys {
    pub rx: Key,
    pub tx: Key,
}
fn kx_hash(q: &Key, client_pk: &[u8; 32], server_pk: &[u8; 32]) -> Result<(Key, Key)> {
    let mut state = blake2b_simd::Params::new().hash_length(64).to_state();
    state.update(q.bytes());
    state.update(client_pk);
    state.update(server_pk);
    let hash = Zeroizing::new(*state.finalize().as_array());
    Ok((Key::from_slice(&hash[..32])?, Key::from_slice(&hash[32..])?))
}
pub fn kx_client_session_keys(client_seed: &Key, server_pk: &[u8; 32]) -> Result<SessionKeys> {
    let q = kx_dh(client_seed, server_pk)?;
    let (first, second) = kx_hash(&q, &kx_public_key(client_seed), server_pk)?;
    Ok(SessionKeys {
        rx: first,
        tx: second,
    })
}
pub fn kx_server_session_keys(server_seed: &Key, client_pk: &[u8; 32]) -> Result<SessionKeys> {
    let q = kx_dh(server_seed, client_pk)?;
    let (first, second) = kx_hash(&q, client_pk, &kx_public_key(server_seed))?;
    Ok(SessionKeys {
        rx: second,
        tx: first,
    })
}
/// Keyed BLAKE2b-256 with a 16-byte-at-most `person` (used for pairing direction keys).
pub fn blake2b_keyed(key: &Key, data: &[u8], person: &[u8]) -> Result<Key> {
    if person.is_empty() || person.len() > 16 {
        return Err(Error::Invalid);
    }
    let hash = blake2b_simd::Params::new()
        .hash_length(32)
        .key(key.bytes())
        .personal(person)
        .hash(data);
    Key::from_slice(hash.as_bytes())
}
pub fn sign(seed: &Key, message: &[u8]) -> [u8; 64] {
    ed25519_dalek::SigningKey::from_bytes(seed.bytes())
        .sign(message)
        .to_bytes()
}
/// Strict Ed25519 verification (no small-order or non-canonical shortcuts).
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<()> {
    ed25519_dalek::VerifyingKey::from_bytes(public)
        .map_err(|_| Error::Invalid)?
        .verify_strict(message, &ed25519_dalek::Signature::from_bytes(signature))
        .map_err(|_| Error::Authentication)
}
/// A signing public key must decode to a point and not be of small order (a weak key
/// verifies signatures for many messages).
pub fn validate_sign_pk(public: &[u8; 32]) -> Result<()> {
    let key = ed25519_dalek::VerifyingKey::from_bytes(public).map_err(|_| Error::Invalid)?;
    if key.is_weak() {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub mod ids;
pub mod local_identity;
pub mod pq;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_recovery_key_strips_unicode_dashes_and_zero_width_chars() {
        let key = Key::from_slice(&[0x5Au8; 32]).unwrap();
        let formatted = format_recovery_key(&key);
        let dashes = [
            '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
        ];
        let mut dash_idx = 0;
        let mut mangled = String::from("\u{FEFF}");
        for (i, ch) in formatted.chars().enumerate() {
            match i {
                5 => mangled.push('\u{200B}'),
                15 => mangled.push('\u{200C}'),
                25 => mangled.push('\u{200D}'),
                _ => {}
            }
            if ch == '-' {
                mangled.push(dashes[dash_idx % dashes.len()]);
                dash_idx += 1;
            } else {
                mangled.push(ch);
            }
        }
        let parsed = parse_recovery_key(&mangled).unwrap();
        assert_eq!(parsed.bytes(), key.bytes());
    }

    #[test]
    fn parse_recovery_key_rejects_missing_char_bad_checksum_and_invalid_char() {
        let key = Key::from_slice(&[0x5Au8; 32]).unwrap();
        let formatted = format_recovery_key(&key);

        // Missing character (57 symbols instead of 58).
        let truncated = &formatted[..formatted.len() - 1];
        assert_eq!(parse_recovery_key(truncated).unwrap_err(), Error::Invalid);

        // Wrong checksum (alter symbol index 56, inside the checksum bits).
        let mut chars: Vec<char> = formatted.chars().filter(|&c| c != '-').collect();
        assert_eq!(chars.len(), 58);
        let original = chars[56];
        chars[56] = if original == '0' { '1' } else { '0' };
        let bad_checksum: String = chars.iter().collect();
        assert_eq!(
            parse_recovery_key(&bad_checksum).unwrap_err(),
            Error::Invalid
        );

        // Invalid characters (length 58, not in Crockford Base32 alphabet).
        for bad_char in ['!', 'U'] {
            let mut bad_chars: Vec<char> = formatted.chars().filter(|&c| c != '-').collect();
            bad_chars[0] = bad_char;
            let invalid: String = bad_chars.into_iter().collect();
            assert_eq!(
                parse_recovery_key(&invalid).unwrap_err(),
                Error::Invalid,
                "expected Invalid for {bad_char:?}"
            );
        }
    }
}
