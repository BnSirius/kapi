//! Bounded, fixed error codes. No variant carries data: an error can never echo
//! plaintext, a secret, an unknown field name or a value from a rejected packet.
use std::fmt;

/// Reason a strict JSON parse failed ([`Error::Json`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonError {
    Syntax,
    Utf8,
    Bom,
    LoneSurrogate,
    DuplicateKey,
    Depth,
    /// NaN, Infinity or a number that overflows to infinity.
    NonFinite,
    /// Integer outside `i64`/`u64` (the protocol never needs more).
    NumberRange,
    TooLarge,
}

impl JsonError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Syntax => "JSON_SYNTAX",
            Self::Utf8 => "JSON_UTF8",
            Self::Bom => "JSON_BOM",
            Self::LoneSurrogate => "JSON_LONE_SURROGATE",
            Self::DuplicateKey => "JSON_DUPLICATE_KEY",
            Self::Depth => "JSON_DEPTH",
            Self::NonFinite => "JSON_NON_FINITE",
            Self::NumberRange => "JSON_NUMBER_RANGE",
            Self::TooLarge => "JSON_TOO_LARGE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Unknown header field, record type, record version or protocol version
    /// (SENKRON-PROTOKOL §10.1). The packet waits; sequence never advances.
    UpgradeRequired,
    /// Missing/wrong-typed/out-of-range field or a value outside a closed allowlist.
    Schema,
    /// A documented size or count limit is exceeded.
    Limit,
    Json(JsonError),
    /// Packet shorter than the minimal frame, or longer than 4 MiB.
    FrameSize,
    BadMagic,
    HeaderLength,
    /// Header bytes are valid but not the canonical `CJ(header)` bytes.
    HeaderNotCanonical,
    /// Total length, trailing bytes or plaintext length disagree with the header.
    Length,
    BadSignature,
    /// Authenticated decryption failed (key, nonce, tag, ciphertext or AAD).
    Tampered,
    /// Wrong key/seed size or an invalid public key.
    KeyInvalid,
    /// JSONL framing: blank line, CR, missing final LF, over-long line, count.
    Jsonl,
    /// `seq` not contiguous or not equal to the header range.
    Sequence,
    /// Packet path is not exactly `<device>/<yyyy-mm>/<first>-<last>.packet`.
    Path,
    /// Handoff content failed its hash/size checks.
    Handoff,
    /// Snapshot set failed its hash/size/order checks.
    Snapshot,
    /// Internal failure while sealing (RNG).
    Seal,
}

impl Error {
    /// Stable machine-readable code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UpgradeRequired => "UPGRADE_REQUIRED",
            Self::Schema => "SCHEMA",
            Self::Limit => "LIMIT",
            Self::Json(j) => j.code(),
            Self::FrameSize => "FRAME_SIZE",
            Self::BadMagic => "BAD_MAGIC",
            Self::HeaderLength => "HEADER_LENGTH",
            Self::HeaderNotCanonical => "HEADER_NOT_CANONICAL",
            Self::Length => "LENGTH",
            Self::BadSignature => "BAD_SIGNATURE",
            Self::Tampered => "TAMPERED",
            Self::KeyInvalid => "KEY_INVALID",
            Self::Jsonl => "JSONL",
            Self::Sequence => "SEQUENCE",
            Self::Path => "PATH",
            Self::Handoff => "HANDOFF",
            Self::Snapshot => "SNAPSHOT",
            Self::Seal => "SEAL",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for Error {}
impl From<JsonError> for Error {
    fn from(error: JsonError) -> Self {
        Self::Json(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
