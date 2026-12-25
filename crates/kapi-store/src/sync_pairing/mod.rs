//! Device pairing, revocation and epoch-key distribution (SENKRON-PROTOKOL §2.3, §2.4;
//! step 5.8 part C). The wire objects are `kapi_sync::pairing`; this module is the
//! persistent owner and joiner state machines.
//!
//! Owner: [`owner_create_invite`] → [`owner_open_request`] → (human compares the joiner's
//! fingerprint) [`owner_approve`] or [`owner_reject`] → [`owner_finalize`]. Key material
//! (`G[e]`) and the control revision are produced only inside `owner_finalize`, after the
//! joiner proved possession of both private keys; its `complete` bytes are stored and a
//! lost answer is re-sent verbatim ([`owner_resend_complete`], or the same confirm again).
//!
//! Joiner: [`join_begin`] (the human typed/confirmed the owner fingerprint) →
//! [`join_confirm`] → [`join_finish`], which installs anchor, control chain and keys in one
//! transaction.
//!
//! Rejections that must leave a trace (a failed attempt, an expiry) commit: the public
//! functions return `Error::Value(<PAIR_… code>)` *after* the recording transaction ended.
//! The invite/capsule/channel private keys and the pair challenge are sealed in
//! `sync_keys` and deleted as soon as the invite reaches a final state.
//!
//! Time is the caller's `now` (unix seconds are derived from it), not a monotonic clock:
//! the state is persisted across restarts, see the 5.8c report.
use crate::{Conn, Database, Error, Result};
use kapi_crypto::{random_bytes, Secret};
use kapi_model::Utc;
use kapi_sync::control::ControlError;
pub use kapi_sync::pairing::{decode_connect, encode_connect, valid_origin, Connect};
use kapi_sync::pairing::{unarmor, ArmorKind, Envelope};

mod epoch;
mod joiner;
mod owner;

pub(crate) use epoch::revoke_device_with;
pub use epoch::{
    export_key, install_epoch_capsule, owner_current_capsule, owner_epoch_capsule,
    owner_revoke_with_capsules, revoke_device, EpochInstall, ExportKey, Revocation,
};
pub use joiner::{
    join_abort, join_auto, join_begin, join_cancel, join_confirm, join_finish, join_mark_failed,
    join_pending_info, join_request_again, join_server_device, join_set_url, join_status,
    joined_info, JoinStarted, Joined,
};
pub use owner::{
    owner_approve, owner_create_invite, owner_finalize, owner_live_pair, owner_live_view,
    owner_open_request, owner_pair_status, owner_reject, owner_relay_view, owner_resend_complete,
};

/// Failed attempts before an invite is cancelled (§2.3).
const MAX_ATTEMPTS: i64 = 5;

type Reject = &'static str;
type Step<T> = Result<std::result::Result<T, Reject>>;

fn rej<T>(code: Reject) -> Step<T> {
    Ok(Err(code))
}
fn ok<T>(value: T) -> Step<T> {
    Ok(Ok(value))
}
fn run<T>(db: &Database, f: impl FnOnce(&Conn<'_>) -> Step<T>) -> Result<T> {
    db.transaction(f)?
        .map_err(|code| Error::Value(code.to_owned()))
}
fn secs(now: Utc) -> i64 {
    now.micros().div_euclid(1_000_000)
}
fn id() -> Result<String> {
    Ok(kapi_crypto::ids::new_device_id()?)
}
fn nonce32() -> Result<[u8; 32]> {
    Ok(random_bytes::<32>()?)
}
/// Hex fingerprints compare without case, spaces, `-` and `:`.
fn same_fingerprint(typed: &str, expected: &str) -> bool {
    let typed: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | ':'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    typed.len() == expected.len() && typed == expected
}
fn delete_key(c: &Conn<'_>, name: &str) -> Result<()> {
    c.execute("DELETE FROM sync_keys WHERE name = ?", [name])?;
    Ok(())
}
fn control_failure(error: ControlError) -> Error {
    Error::Value(error.code().to_owned())
}
fn opt32(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<[u8; 32]>> {
    Ok(row
        .get::<_, Option<Vec<u8>>>(index)?
        .and_then(|v| v.try_into().ok()))
}
/// What [`owner_create_invite`] produced. `text` is what the QR / copy-paste carries; it
/// holds the secret code, so it is shown once and never logged.
#[derive(Debug)]
pub struct InviteOut {
    pub pair_id: String,
    pub text: Secret<String>,
    pub expires_at: i64,
    pub owner_fingerprint: String,
}

/// A pairing request the owner's human must compare with the new device's screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairRequestInfo {
    pub pair_id: String,
    pub device_id: String,
    pub device_name: String,
    pub sign_fingerprint: String,
    pub kx_fingerprint: String,
}

/// Result of a successful [`owner_finalize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finalized {
    pub device_id: String,
    pub revision: u64,
    /// The armored `complete` message (the same bytes every time).
    pub complete: String,
}

/// K59: what the owner's panel shows next to the live invite: both fingerprints, side by side.
/// Public keys and a device name only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerPairView {
    pub pair_id: String,
    pub state: String,
    pub attempts: i64,
    /// Fingerprint of the owner key inside the invite (what the joiner's screen shows).
    pub owner_fingerprint: String,
    /// Present once the joiner's request arrived.
    pub request: Option<PairRequestInfo>,
}

/// What the anonymous relay (`GET /v1/sync/pair/{pair_id}`) may tell the joiner that knows the
/// pair id. The messages are already sealed to the pairing channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayView {
    /// `requested` | `approved` | `done` | `rejected`.
    pub state: &'static str,
    pub offer: Option<String>,
    pub complete: Option<String>,
}

fn parse_envelope(text: &str, kind: ArmorKind) -> std::result::Result<(Vec<u8>, Envelope), Reject> {
    let bytes = unarmor(text, kind).map_err(|_| "PAIR_FORMAT")?;
    let envelope = Envelope::parse(&bytes).map_err(|_| "PAIR_FORMAT")?;
    Ok((bytes, envelope))
}
