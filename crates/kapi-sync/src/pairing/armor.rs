//! Copy-paste text form: `kapi-pair1.<kind>.<base64url payload>.<check>`.
//!
//! `check` is the first 4 bytes of `SHA256("kapi-pair-armor-v1\0" || kind || "\0" || payload)`
//! as base64url (6 characters). It detects typos and truncation only; authenticity always
//! comes from signatures and AEAD inside the payload. The text carries no whitespace.
use super::{PairError, Result};
use crate::canonical::{decode_b64url, encode_b64url};
use sha2::{Digest, Sha256};

/// Longest accepted text (a 256 KiB payload in base64url plus framing).
pub const MAX_ARMOR_CHARS: usize = (256 << 10) / 3 * 4 + 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmorKind {
    Invite,
    Request,
    Offer,
    Confirm,
    Complete,
    Capsule,
}
impl ArmorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invite => "invite",
            Self::Request => "request",
            Self::Offer => "offer",
            Self::Confirm => "confirm",
            Self::Complete => "complete",
            Self::Capsule => "capsule",
        }
    }
}

fn check(kind: ArmorKind, payload: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"kapi-pair-armor-v1\0");
    hash.update(kind.as_str().as_bytes());
    hash.update([0]);
    hash.update(payload);
    encode_b64url(&hash.finalize()[..4])
}

pub fn armor(kind: ArmorKind, payload: &[u8]) -> String {
    format!(
        "kapi-pair1.{}.{}.{}",
        kind.as_str(),
        encode_b64url(payload),
        check(kind, payload)
    )
}

/// Strict inverse of [`armor`]; only leading/trailing whitespace is tolerated.
pub fn unarmor(text: &str, kind: ArmorKind) -> Result<Vec<u8>> {
    let text = text.trim();
    if text.len() > MAX_ARMOR_CHARS {
        return Err(PairError::Limit);
    }
    let rest = text
        .strip_prefix("kapi-pair1.")
        .and_then(|r| r.strip_prefix(kind.as_str()))
        .and_then(|r| r.strip_prefix('.'))
        .ok_or(PairError::Format)?;
    let (payload_text, sum) = rest.rsplit_once('.').ok_or(PairError::Format)?;
    let payload = decode_b64url(payload_text).ok_or(PairError::Format)?;
    if encode_b64url(&payload) != payload_text {
        return Err(PairError::Format);
    }
    if sum != check(kind, &payload) {
        return Err(PairError::Checksum);
    }
    Ok(payload)
}
