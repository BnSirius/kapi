//! Device pairing and epoch-key capsules (SENKRON-PROTOKOL §2.3, §2.4; step 5.8 part C).
//!
//! Pure library: bytes in, bytes out. No storage, clock or network; time is an argument.
//!
//! * [`Invite`]: owner-signed, single-use invitation + the separate 128-bit code
//! * [`Envelope`]: `{header, nonce, ciphertext}` of the `request|offer|confirm|complete`
//!   phases, sealed with the directional pairing keys ([`Channel`])
//! * bodies: [`RequestBody`], [`OfferBody`], [`ConfirmBody`], [`CompleteBody`]
//! * [`Capsule`]: owner-signed key wrap for `epoch_key` / `pair_challenge`
//! * [`armor`] / [`unarmor`]: copy-paste text form `kapi-pair1.<kind>.<base64url>.<check>`
//!
//! Every error is a fixed [`PairError`] code; nothing echoes input.
mod armor;
mod capsule;
mod connect;
mod messages;

pub use armor::{armor, unarmor, ArmorKind, MAX_ARMOR_CHARS};
pub use capsule::{
    Capsule, CapsuleContent, CapsuleHeader, CapsulePurpose, CAPSULE_TTL_S, CAPSULE_VERSION,
    MAX_CAPSULE_BYTES,
};
pub use connect::{
    decode_connect, encode_connect, valid_origin, Connect, CONNECT_PREFIX, MAX_CONNECT_CHARS,
};
pub use messages::{
    decode_code, encode_code, new_code, Channel, CompleteBody, ConfirmBody, Envelope, Invite,
    InviteFields, OfferBody, Phase, RequestBody, Side, INVITE_TTL_S, MAX_MESSAGE_BYTES,
    PROOF_CONFIRM, PROOF_REQUEST,
};

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    /// Text/JSON shape, unknown field, bad length or value.
    Format,
    /// Copy-paste checksum mismatch.
    Checksum,
    /// A signature (invite, capsule, proof) does not verify.
    Signature,
    /// Authenticated decryption failed (wrong code/key/AAD, tampering).
    Auth,
    /// TTL exceeded.
    Expired,
    /// A hash, nonce, id or key does not match the earlier phase.
    Mismatch,
    /// Invalid or small-order public key / randomness failure.
    Key,
    /// Size limit.
    Limit,
    /// A peer speaks the pre-hybrid (v1) format: update the build.
    Upgrade,
}
impl PairError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Format => "PAIR_FORMAT",
            Self::Checksum => "PAIR_CHECKSUM",
            Self::Signature => "PAIR_SIGNATURE",
            Self::Auth => "PAIR_AUTH",
            Self::Expired => "PAIR_EXPIRED",
            Self::Mismatch => "PAIR_MISMATCH",
            Self::Key => "PAIR_KEY",
            Self::Limit => "PAIR_LIMIT",
            Self::Upgrade => "PAIR_UPGRADE_REQUIRED",
        }
    }
}
impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for PairError {}
impl From<crate::Error> for PairError {
    fn from(_: crate::Error) -> Self {
        Self::Format
    }
}
impl From<kapi_crypto::Error> for PairError {
    fn from(error: kapi_crypto::Error) -> Self {
        match error {
            kapi_crypto::Error::Authentication => Self::Auth,
            _ => Self::Key,
        }
    }
}
pub type Result<T> = std::result::Result<T, PairError>;

use crate::canonical::{decode_b64url, encode_b64url};
use crate::model::field::Obj;

/// Canonical unpadded base64url of exactly `N` bytes.
pub(crate) fn b64_array<const N: usize>(o: &mut Obj<'_>, key: &str) -> Result<[u8; N]> {
    let len = encode_b64url(&[0u8; N]).len();
    let text = o.str(key, len, len)?;
    let bytes = decode_b64url(text).ok_or(PairError::Format)?;
    if encode_b64url(&bytes) != text {
        return Err(PairError::Format);
    }
    bytes.try_into().map_err(|_| PairError::Format)
}

#[cfg(test)]
mod tests;
