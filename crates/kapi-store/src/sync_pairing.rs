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
use crate::ownership::LOCAL_ONLY_SOURCES;
use crate::sync_control::{
    self as control, accept_control, anchor, documents, get_key, group_keys, load_state,
    owner_commit, owner_seed, pin_anchor, put_group_key, put_key, ControlOutcome,
};
use crate::sync_outbox as outbox;
use crate::{device, Conn, Database, Error, Result};
use kapi_crypto::pq::MLKEM_PK_LEN;
use kapi_crypto::{kx_public_key, random_bytes, Key, Secret, SecretBytes};
use kapi_model::Utc;
use kapi_sync::control::{
    new_change_id, sha256_hex, Change, ChangeBody, ControlError, ControlState, Role, TrustAnchor,
};
use kapi_sync::pairing::{
    armor, unarmor, ArmorKind, Capsule, CapsulePurpose, Channel, CompleteBody, ConfirmBody,
    Envelope, Invite, InviteFields, OfferBody, Phase, RequestBody, Side, INVITE_TTL_S,
};
pub use kapi_sync::pairing::{decode_connect, encode_connect, valid_origin, Connect};
use rusqlite::params;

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

// ============================ owner side ============================================

struct OwnerRow {
    pair_id: String,
    group_id: String,
    fields: Vec<u8>,
    code_hash: [u8; 32],
    state: String,
    expires_at: i64,
    client_eph_pk: Option<[u8; 32]>,
    request_sha256: Option<String>,
    client_nonce: Option<[u8; 32]>,
    device_id: Option<String>,
    sign_pk: Option<[u8; 32]>,
    kx_pk: Option<[u8; 32]>,
    kx_pq_pk: Option<[u8; MLKEM_PK_LEN]>,
    device_name: Option<String>,
    owner_nonce: Option<[u8; 32]>,
    offer: Option<Vec<u8>>,
    offer_sha256: Option<String>,
    history_epochs: Option<String>,
    admitted_revision: Option<u64>,
    confirm_sha256: Option<String>,
    complete: Option<Vec<u8>>,
}
const OWNER_COLUMNS: &str = "pair_id, group_id, fields, code_hash, state, expires_at, \
    client_eph_pk, request_sha256, client_nonce, device_id, sign_pk, kx_pk, device_name, \
    owner_nonce, offer, offer_sha256, history_epochs, admitted_revision, confirm_sha256, complete, \
    kx_pq_pk";

fn opt32(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<[u8; 32]>> {
    Ok(row
        .get::<_, Option<Vec<u8>>>(index)?
        .and_then(|v| v.try_into().ok()))
}
fn load_owner(c: &Conn<'_>, pair_id: &str) -> Result<Option<OwnerRow>> {
    c.one(
        &format!("SELECT {OWNER_COLUMNS} FROM sync_pair_owner WHERE pair_id = ?"),
        [pair_id],
        |r| {
            Ok(OwnerRow {
                pair_id: r.get(0)?,
                group_id: r.get(1)?,
                fields: r.get(2)?,
                code_hash: opt32(r, 3)?.unwrap_or([0; 32]),
                state: r.get(4)?,
                expires_at: r.get(5)?,
                client_eph_pk: opt32(r, 6)?,
                request_sha256: r.get(7)?,
                client_nonce: opt32(r, 8)?,
                device_id: r.get(9)?,
                sign_pk: opt32(r, 10)?,
                kx_pk: opt32(r, 11)?,
                device_name: r.get(12)?,
                owner_nonce: opt32(r, 13)?,
                offer: r.get(14)?,
                offer_sha256: r.get(15)?,
                history_epochs: r.get(16)?,
                admitted_revision: r.get::<_, Option<i64>>(17)?.map(|v| v as u64),
                confirm_sha256: r.get(18)?,
                complete: r.get(19)?,
                kx_pq_pk: r
                    .get::<_, Option<Vec<u8>>>(20)?
                    .and_then(|v| v.try_into().ok()),
            })
        },
    )
}
fn eph_name(pair_id: &str) -> String {
    format!("pair_eph:{pair_id}")
}
fn challenge_name(pair_id: &str) -> String {
    format!("pair_challenge:{pair_id}")
}
fn wipe_owner_secrets(c: &Conn<'_>, pair_id: &str) -> Result<()> {
    delete_key(c, &eph_name(pair_id))?;
    delete_key(c, &challenge_name(pair_id))
}
fn set_state(c: &Conn<'_>, pair_id: &str, state: &str) -> Result<()> {
    c.execute(
        "UPDATE sync_pair_owner SET state = ? WHERE pair_id = ?",
        params![state, pair_id],
    )?;
    if matches!(state, "completed" | "rejected" | "expired" | "cancelled") {
        wipe_owner_secrets(c, pair_id)?;
    }
    Ok(())
}
const LIVE: &str = "state IN ('open', 'requested', 'approved')";
fn expire_stale(c: &Conn<'_>, now: i64) -> Result<()> {
    let stale: Vec<String> = c.all(
        &format!("SELECT pair_id FROM sync_pair_owner WHERE {LIVE} AND expires_at <= ?"),
        [now],
        |r| r.get(0),
    )?;
    for pair_id in stale {
        set_state(c, &pair_id, "expired")?;
    }
    Ok(())
}
/// A failed attempt is recorded (and the invite cancelled at [`MAX_ATTEMPTS`]) and rejected.
fn fail<T>(c: &Conn<'_>, pair_id: &str, code: Reject) -> Step<T> {
    c.execute(
        "UPDATE sync_pair_owner SET attempts = attempts + 1 WHERE pair_id = ?",
        [pair_id],
    )?;
    let attempts: i64 = c
        .one(
            "SELECT attempts FROM sync_pair_owner WHERE pair_id = ?",
            [pair_id],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    let live: bool = c
        .one(
            &format!("SELECT 1 FROM sync_pair_owner WHERE pair_id = ? AND {LIVE}"),
            [pair_id],
            |_| Ok(()),
        )?
        .is_some();
    if attempts >= MAX_ATTEMPTS && live {
        set_state(c, pair_id, "cancelled")?;
    }
    rej(code)
}
/// Row for `pair_id` in a live state within its TTL (expiry is recorded and rejected).
fn live_row(c: &Conn<'_>, pair_id: &str, now: i64) -> Step<OwnerRow> {
    let Some(row) = load_owner(c, pair_id)? else {
        return rej("PAIR_UNKNOWN");
    };
    if matches!(row.state.as_str(), "open" | "requested" | "approved") && now >= row.expires_at {
        set_state(c, pair_id, "expired")?;
        return rej("PAIR_EXPIRED");
    }
    ok(row)
}
fn owner_channel(c: &Conn<'_>, row: &OwnerRow, client_pk: &[u8; 32]) -> Result<Option<Channel>> {
    let Some(seed) = get_key(c, &eph_name(&row.pair_id))? else {
        return Ok(None);
    };
    Ok(Channel::new(Side::Owner, &seed, client_pk, &row.code_hash, &row.fields).ok())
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

pub fn owner_create_invite(db: &Database, now: Utc) -> Result<InviteOut> {
    run(db, |c| {
        if !control::is_owner(c)? {
            return rej("PAIR_NOT_OWNER");
        }
        if control::fork(c)?.is_some() {
            return rej("PAIR_CONTROL_FORK");
        }
        let anchor = anchor(c)?.ok_or(Error::Invalid)?;
        let now_s = secs(now);
        expire_stale(c, now_s)?;
        let live: Option<i64> = c.one(
            &format!("SELECT 1 FROM sync_pair_owner WHERE {LIVE} LIMIT 1"),
            [],
            |r| r.get(0),
        )?;
        if live.is_some() {
            return rej("PAIR_LIVE_EXISTS");
        }
        let seed = owner_seed(c)?.ok_or(Error::Invalid)?;
        let eph = Key::random()?;
        let pair_id = id()?;
        let invite = Invite::create(
            &seed,
            &anchor.group_id,
            &pair_id,
            kx_public_key(&eph),
            kapi_sync::pairing::new_code().map_err(|_| Error::Invalid)?,
        )
        .map_err(|_| Error::Invalid)?;
        let expires_at = now_s + INVITE_TTL_S as i64;
        c.execute(
            "INSERT INTO sync_pair_owner (pair_id, group_id, fields, code_hash, state, created_at, \
             expires_at) VALUES (?, ?, ?, ?, 'open', ?, ?)",
            params![
                pair_id,
                anchor.group_id,
                invite.fields.cj().map_err(|_| Error::Invalid)?,
                invite.code_hash().as_slice(),
                now_s,
                expires_at
            ],
        )?;
        put_key(c, &eph_name(&pair_id), eph.bytes(), now)?;
        ok(InviteOut {
            text: Secret::new(armor(
                ArmorKind::Invite,
                &invite.to_bytes().map_err(|_| Error::Invalid)?,
            )),
            owner_fingerprint: invite.owner_fingerprint(),
            pair_id,
            expires_at,
        })
    })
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
fn request_info(row: &OwnerRow) -> Result<PairRequestInfo> {
    Ok(PairRequestInfo {
        pair_id: row.pair_id.clone(),
        device_id: row.device_id.clone().ok_or(Error::Invalid)?,
        device_name: row.device_name.clone().ok_or(Error::Invalid)?,
        sign_fingerprint: sha256_hex(&row.sign_pk.ok_or(Error::Invalid)?),
        kx_fingerprint: sha256_hex(&row.kx_pk.ok_or(Error::Invalid)?),
    })
}

/// Open the joiner's `request`. Nothing is granted: this only records who is asking.
/// Wrong code/key (AEAD failure), a bad proof or an invalid key count as failed attempts.
pub fn owner_open_request(db: &Database, request_text: &str, now: Utc) -> Result<PairRequestInfo> {
    run(db, |c| {
        let Ok(bytes) = unarmor(request_text, ArmorKind::Request) else {
            return rej("PAIR_FORMAT");
        };
        let Ok(envelope) = Envelope::parse(&bytes) else {
            return rej("PAIR_FORMAT");
        };
        let row = match live_row(c, &envelope.pair_id, secs(now))? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        let envelope_sha = envelope.sha256().map_err(|_| Error::Invalid)?;
        // The very same request again (copy-paste retried): same answer, nothing changes.
        if row.state == "requested" && row.request_sha256.as_deref() == Some(&envelope_sha) {
            return ok(request_info(&row)?);
        }
        if row.state != "open" {
            return rej("PAIR_STATE");
        }
        if envelope.phase != Phase::Request {
            return fail(c, &row.pair_id, "PAIR_PHASE");
        }
        let Some(channel) = owner_channel(c, &row, &envelope.client_ephemeral_pk)? else {
            return fail(c, &row.pair_id, "PAIR_KEY");
        };
        let body = match envelope.open(&channel.rx) {
            Ok(value) => value,
            Err(e) => return fail(c, &row.pair_id, e.code()),
        };
        let request = match RequestBody::from_value(&body) {
            Ok(request) => request,
            Err(e) => return fail(c, &row.pair_id, e.code()),
        };
        let Ok(name) = device::validate_name(&request.device_name) else {
            return fail(c, &row.pair_id, "PAIR_FORMAT");
        };
        // v1: a device id is never reused and keys are never shared between devices.
        let taken = c
            .one(
                "SELECT 1 FROM sync_devices WHERE device_id = ? OR sign_pk = ? OR kx_pk = ? \
                 OR kx_pq_pk = ?",
                params![
                    request.device_id,
                    request.sign_pk.as_slice(),
                    request.kx_pk.as_slice(),
                    request.kx_pq_pk.as_slice()
                ],
                |_| Ok(()),
            )?
            .is_some();
        if taken {
            return fail(c, &row.pair_id, "PAIR_DEVICE_EXISTS");
        }
        c.execute(
            "UPDATE sync_pair_owner SET state = 'requested', client_eph_pk = ?, request = ?, \
             request_sha256 = ?, client_nonce = ?, device_id = ?, sign_pk = ?, kx_pk = ?, \
             kx_pq_pk = ?, device_name = ? WHERE pair_id = ?",
            params![
                envelope.client_ephemeral_pk.as_slice(),
                bytes,
                envelope_sha,
                request.client_nonce.as_slice(),
                request.device_id,
                request.sign_pk.as_slice(),
                request.kx_pk.as_slice(),
                request.kx_pq_pk.as_slice(),
                name,
                row.pair_id
            ],
        )?;
        let row = load_owner(c, &row.pair_id)?.ok_or(Error::Invalid)?;
        ok(request_info(&row)?)
    })
}

/// The owner's explicit decision. `confirmed_sign_fingerprint` is what the human read from
/// the new device's screen; a mismatch (a different device answered the invite) is a failed
/// attempt and creates nothing. `grant_history` must be `true`: v1 has no "from today only"
/// membership, a new device is a full replica (§12), so it receives every held `G[e]`.
/// Returns the armored `offer`; calling it again returns the same offer.
pub fn owner_approve(
    db: &Database,
    pair_id: &str,
    confirmed_sign_fingerprint: &str,
    grant_history: bool,
    now: Utc,
) -> Result<String> {
    run(db, |c| {
        let row = match live_row(c, pair_id, secs(now))? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        if !matches!(row.state.as_str(), "requested" | "approved") {
            return rej("PAIR_STATE");
        }
        let info = request_info(&row)?;
        if !same_fingerprint(confirmed_sign_fingerprint, &info.sign_fingerprint) {
            return fail(c, pair_id, "PAIR_FINGERPRINT");
        }
        if !grant_history {
            return rej("PAIR_HISTORY_REQUIRED");
        }
        if let (Some(offer), "approved") = (&row.offer, row.state.as_str()) {
            return ok(armor(ArmorKind::Offer, offer));
        }
        let (Some(client_pk), Some(kx_pk), Some(kx_pq_pk), Some(sign_pk), Some(request_sha)) = (
            row.client_eph_pk,
            row.kx_pk,
            row.kx_pq_pk,
            row.sign_pk,
            row.request_sha256.clone(),
        ) else {
            return Err(Error::Invalid);
        };
        let state = load_state(c)?.ok_or(Error::Invalid)?;
        if row.group_id != state.group_id() {
            return rej("PAIR_STALE");
        }
        let seed = owner_seed(c)?.ok_or(Error::Invalid)?;
        let keys = group_keys(c)?;
        if !keys.contains_key(&state.key_epoch()) {
            return rej("PAIR_NO_KEY");
        }
        let epochs: Vec<u64> = keys.keys().copied().collect();
        let challenge = zeroize::Zeroizing::new(nonce32()?);
        let owner_nonce = nonce32()?;
        let admitted_revision = state.head_revision() + 1;
        let capsule = Capsule::seal(
            &seed,
            &Key::random()?,
            state.group_id(),
            &info.device_id,
            &kx_pk,
            &kx_pq_pk,
            state.head_revision(),
            state.head_sha256(),
            state.key_epoch(),
            CapsulePurpose::PairChallenge,
            &challenge,
            secs(now),
        )
        .map_err(|_| Error::Invalid)?;
        let body = OfferBody {
            request_sha256: request_sha,
            owner_nonce,
            device_certificate: kapi_sync::control::Device {
                device_id: info.device_id.clone(),
                sign_pk,
                kx_pk,
                kx_pq_pk,
                role: Role::Desktop,
                status: kapi_sync::control::Status::Active,
                admitted_revision,
            },
            history_epochs: epochs.clone(),
            challenge_capsule: capsule,
        };
        let Some(channel) = owner_channel(c, &row, &client_pk)? else {
            return rej("PAIR_KEY");
        };
        let envelope = Envelope::seal(
            Phase::Offer,
            pair_id,
            client_pk,
            &channel.tx,
            &body.to_value(),
        )
        .map_err(|e| Error::Value(e.code().to_owned()))?;
        let bytes = envelope.to_bytes().map_err(|_| Error::Invalid)?;
        put_key(c, &challenge_name(pair_id), &challenge[..], now)?;
        c.execute(
            "UPDATE sync_pair_owner SET state = 'approved', owner_nonce = ?, offer = ?, \
             offer_sha256 = ?, history_epochs = ?, admitted_revision = ? WHERE pair_id = ?",
            params![
                owner_nonce.as_slice(),
                bytes,
                envelope.sha256().map_err(|_| Error::Invalid)?,
                serde_json::to_string(&epochs).map_err(|_| Error::Invalid)?,
                admitted_revision as i64,
                pair_id
            ],
        )?;
        ok(armor(ArmorKind::Offer, &bytes))
    })
}

/// The owner says no. Final: no offer, key or revision is ever produced for this invite.
pub fn owner_reject(db: &Database, pair_id: &str, now: Utc) -> Result<()> {
    run(db, |c| {
        let row = match live_row(c, pair_id, secs(now))? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        if !matches!(row.state.as_str(), "open" | "requested" | "approved") {
            return rej("PAIR_STATE");
        }
        set_state(c, pair_id, "rejected")?;
        ok(())
    })
}

/// Non-per-device local sources left ungranted by a server-founded group until the first desktop
/// joins (ActivityWatch is granted per device).
fn missing_local_grants(state: &ControlState) -> impl Iterator<Item = &'static str> + '_ {
    LOCAL_ONLY_SOURCES
        .into_iter()
        .filter(|&source| source != "activitywatch" && !state.sources().any(|s| s.source == source))
}

/// Result of a successful [`owner_finalize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finalized {
    pub device_id: String,
    pub revision: u64,
    /// The armored `complete` message (the same bytes every time).
    pub complete: String,
}

/// Verify the joiner's `confirm` (both nonces, the offer hash, the challenge opened with its
/// persistent key-agreement key, the proof with its signing key) and, in **one** transaction,
/// consume the invite, build the `admit` revision and seal+store the `complete` message
/// (control chain, `G[e]` of the offered epochs). The same confirm again returns the stored
/// bytes within the TTL.
pub fn owner_finalize(db: &Database, confirm_text: &str, now: Utc) -> Result<Finalized> {
    run(db, |c| {
        let Ok(bytes) = unarmor(confirm_text, ArmorKind::Confirm) else {
            return rej("PAIR_FORMAT");
        };
        let Ok(envelope) = Envelope::parse(&bytes) else {
            return rej("PAIR_FORMAT");
        };
        let row = match live_row(c, &envelope.pair_id, secs(now))? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        let envelope_sha = envelope.sha256().map_err(|_| Error::Invalid)?;
        if row.state == "completed" {
            // Lost answer: only the very same confirm gets the stored complete, within the TTL.
            let (Some(complete), true) = (
                &row.complete,
                row.confirm_sha256.as_deref() == Some(&envelope_sha),
            ) else {
                return rej("PAIR_REPLAY");
            };
            if secs(now) >= row.expires_at {
                return rej("PAIR_EXPIRED");
            }
            let revision = row.admitted_revision.ok_or(Error::Invalid)?;
            return ok(Finalized {
                device_id: row.device_id.clone().ok_or(Error::Invalid)?,
                revision,
                complete: armor(ArmorKind::Complete, complete),
            });
        }
        if row.state != "approved" {
            return rej("PAIR_STATE");
        }
        let pair_id = row.pair_id.clone();
        if envelope.phase != Phase::Confirm
            || Some(envelope.client_ephemeral_pk) != row.client_eph_pk
        {
            return fail(c, &pair_id, "PAIR_PHASE");
        }
        let Some(channel) = owner_channel(c, &row, &envelope.client_ephemeral_pk)? else {
            return fail(c, &pair_id, "PAIR_KEY");
        };
        let confirm = match envelope
            .open(&channel.rx)
            .and_then(|value| ConfirmBody::from_value(&value))
        {
            Ok(confirm) => confirm,
            Err(e) => return fail(c, &pair_id, e.code()),
        };
        let (
            Some(sign_pk),
            Some(kx_pk),
            Some(kx_pq_pk),
            Some(device_id),
            Some(client_nonce),
            Some(owner_nonce),
            Some(request_sha),
            Some(offer_sha),
            Some(admitted),
        ) = (
            row.sign_pk,
            row.kx_pk,
            row.kx_pq_pk,
            row.device_id.clone(),
            row.client_nonce,
            row.owner_nonce,
            row.request_sha256.clone(),
            row.offer_sha256.clone(),
            row.admitted_revision,
        )
        else {
            return Err(Error::Invalid);
        };
        let challenge = get_key(c, &challenge_name(&pair_id))?.ok_or(Error::Invalid)?;
        let matches = confirm.request_sha256 == request_sha
            && confirm.offer_sha256 == offer_sha
            && confirm.client_nonce == client_nonce
            && confirm.owner_nonce == owner_nonce
            && Key::from_slice(confirm.challenge.bytes())?.same_as(&challenge);
        if !matches {
            return fail(c, &pair_id, "PAIR_MISMATCH");
        }
        if confirm.verify(&sign_pk).is_err() {
            return fail(c, &pair_id, "PAIR_SIGNATURE");
        }
        // ---- the single owner transaction: from here on nothing is rejected softly ----
        let state = load_state(c)?.ok_or(Error::Invalid)?;
        if state.head_revision() + 1 != admitted {
            return rej("PAIR_STALE");
        }
        let admit = Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::Admit {
                device_id: device_id.clone(),
                sign_pk,
                kx_pk,
                kx_pq_pk,
                role: Role::Desktop,
            },
        };
        // The new device owns its own ActivityWatch source (§2.2), granted in the same revision.
        let aw = control::activitywatch_grant(&device_id)?;
        // K14: and the one-time permission to publish what it collected before it joined.
        let history = control::history_grant(&device_id, now)?;
        let mut changes = vec![admit, aw, history];
        for source in missing_local_grants(&state) {
            changes.push(control::initial_source_grant(&device_id, source)?);
        }
        let built = owner_commit(c, changes, now)?;
        if built.document.revision != admitted {
            return Err(Error::Value("CONTROL_NOT_ADVANCED".into()));
        }
        if let Some(name) = &row.device_name {
            c.execute(
                "UPDATE devices SET name = ? WHERE id = ?",
                params![name, device_id],
            )?;
        }
        let mut chain = documents(c)?;
        chain.pop(); // the head is `control`, the rest is `previous`
        let epochs: Vec<u64> = serde_json::from_str(row.history_epochs.as_deref().unwrap_or("[]"))
            .map_err(|_| Error::Invalid)?;
        let held = group_keys(c)?;
        let mut keys = Vec::new();
        for epoch in &epochs {
            keys.push((
                *epoch,
                SecretBytes::new(*held.get(epoch).ok_or(Error::Invalid)?.bytes()),
            ));
        }
        if !epochs.contains(&built.state.key_epoch()) {
            // Unreachable while the revision check holds; an `Err` rolls the admit back.
            return Err(Error::Value("PAIR_STALE".into()));
        }
        let body = CompleteBody {
            request_sha256: request_sha,
            confirm_sha256: envelope_sha.clone(),
            control_sha256: built.sha256.clone(),
            control: built.bytes.clone(),
            previous: chain,
            keys,
        };
        let sealed = Envelope::seal(
            Phase::Complete,
            &pair_id,
            envelope.client_ephemeral_pk,
            &channel.tx,
            &body.to_value(),
        )
        .map_err(|e| Error::Value(e.code().to_owned()))?;
        let complete = sealed.to_bytes().map_err(|_| Error::Invalid)?;
        c.execute(
            "UPDATE sync_pair_owner SET complete = ?, confirm_sha256 = ?, completed_at = ? \
             WHERE pair_id = ?",
            params![complete, envelope_sha, secs(now), pair_id],
        )?;
        set_state(c, &pair_id, "completed")?;
        ok(Finalized {
            device_id,
            revision: admitted,
            complete: armor(ArmorKind::Complete, &complete),
        })
    })
}

/// Re-send the stored `complete` of a finished pairing (TTL still applies).
pub fn owner_resend_complete(db: &Database, pair_id: &str, now: Utc) -> Result<String> {
    run(db, |c| {
        let Some(row) = load_owner(c, pair_id)? else {
            return rej("PAIR_UNKNOWN");
        };
        match (&row.complete, row.state.as_str()) {
            (Some(complete), "completed") if secs(now) < row.expires_at => {
                ok(armor(ArmorKind::Complete, complete))
            }
            (_, "completed") => rej("PAIR_EXPIRED"),
            _ => rej("PAIR_STATE"),
        }
    })
}

/// The single live invite (`open`, `requested` or `approved`, not expired), for the owner CLI.
pub fn owner_live_pair(c: &Conn<'_>, now: Utc) -> Result<Option<(String, String)>> {
    c.one(
        &format!(
            "SELECT pair_id, state FROM sync_pair_owner WHERE {LIVE} AND expires_at > ? LIMIT 1"
        ),
        [secs(now)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// `(state, failed attempts)` of an invite, for the owner UI.
pub fn owner_pair_status(c: &Conn<'_>, pair_id: &str) -> Result<Option<(String, i64)>> {
    c.one(
        "SELECT state, attempts FROM sync_pair_owner WHERE pair_id = ?",
        [pair_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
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

/// The single live invite with the joiner's request, when it arrived (`state` is `open`,
/// `requested` or `approved`).
pub fn owner_live_view(c: &Conn<'_>, now: Utc) -> Result<Option<OwnerPairView>> {
    let Some((pair_id, _)) = owner_live_pair(c, now)? else {
        return Ok(None);
    };
    let Some(row) = load_owner(c, &pair_id)? else {
        return Ok(None);
    };
    let fields = InviteFields::parse(&row.fields).map_err(|_| Error::Invalid)?;
    let attempts: i64 = c
        .one(
            "SELECT attempts FROM sync_pair_owner WHERE pair_id = ?",
            [&pair_id],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    let request = if row.device_id.is_some() && row.sign_pk.is_some() && row.kx_pk.is_some() {
        Some(request_info(&row)?)
    } else {
        None
    };
    Ok(Some(OwnerPairView {
        pair_id,
        state: row.state,
        attempts,
        owner_fingerprint: sha256_hex(&fields.owner_pk),
        request,
    }))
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

/// `None` for an unknown id and for one past its TTL (no difference visible to the caller).
pub fn owner_relay_view(c: &Conn<'_>, pair_id: &str, now: Utc) -> Result<Option<RelayView>> {
    let Some(row) = load_owner(c, pair_id)? else {
        return Ok(None);
    };
    if secs(now) >= row.expires_at {
        return Ok(None);
    }
    let state = match row.state.as_str() {
        "open" | "requested" => "requested",
        "approved" => "approved",
        "completed" => "done",
        "rejected" | "cancelled" => "rejected",
        _ => return Ok(None),
    };
    Ok(Some(RelayView {
        state,
        offer: row.offer.as_deref().map(|o| armor(ArmorKind::Offer, o)),
        complete: row
            .complete
            .as_deref()
            .map(|o| armor(ArmorKind::Complete, o)),
    }))
}

// ============================ joiner side ===========================================

struct JoinRow {
    pair_id: String,
    group_id: String,
    owner_pk: [u8; 32],
    fields: Vec<u8>,
    code_hash: [u8; 32],
    state: String,
    attempts: i64,
    expires_at: i64,
    client_eph_pk: [u8; 32],
    request_sha256: String,
    client_nonce: [u8; 32],
    offer_sha256: Option<String>,
    admitted_revision: Option<u64>,
    confirm: Option<Vec<u8>>,
    complete_sha256: Option<String>,
}
fn load_join(c: &Conn<'_>) -> Result<Option<JoinRow>> {
    c.one(
        "SELECT pair_id, group_id, owner_pk, fields, code_hash, state, attempts, expires_at, \
         client_eph_pk, request_sha256, client_nonce, offer_sha256, admitted_revision, confirm, \
         complete_sha256 FROM sync_pair_join WHERE id = 1",
        [],
        |r| {
            Ok(JoinRow {
                pair_id: r.get(0)?,
                group_id: r.get(1)?,
                owner_pk: opt32(r, 2)?.unwrap_or([0; 32]),
                fields: r.get(3)?,
                code_hash: opt32(r, 4)?.unwrap_or([0; 32]),
                state: r.get(5)?,
                attempts: r.get(6)?,
                expires_at: r.get(7)?,
                client_eph_pk: opt32(r, 8)?.unwrap_or([0; 32]),
                request_sha256: r.get(9)?,
                client_nonce: opt32(r, 10)?.unwrap_or([0; 32]),
                offer_sha256: r.get(11)?,
                admitted_revision: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                confirm: r.get(13)?,
                complete_sha256: r.get(14)?,
            })
        },
    )
}
const JOIN_EPH: &str = "pair_join_eph";

/// A failed attempt of the joiner; at [`MAX_ATTEMPTS`] the pending join is dead.
fn join_fail<T>(c: &Conn<'_>, code: Reject) -> Step<T> {
    c.execute(
        "UPDATE sync_pair_join SET attempts = attempts + 1 WHERE id = 1 AND state != 'installed'",
        [],
    )?;
    c.execute(
        "UPDATE sync_pair_join SET state = 'failed' WHERE id = 1 AND attempts >= ? \
         AND state != 'installed'",
        [MAX_ATTEMPTS],
    )?;
    if load_join(c)?.is_some_and(|row| row.state == "failed") {
        delete_key(c, JOIN_EPH)?;
    }
    rej(code)
}
fn join_channel(c: &Conn<'_>, row: &JoinRow) -> Result<Option<Channel>> {
    let Some(seed) = get_key(c, JOIN_EPH)? else {
        return Ok(None);
    };
    let fields = InviteFields::parse(&row.fields).map_err(|_| Error::Invalid)?;
    Ok(Channel::new(
        Side::Joiner,
        &seed,
        &fields.owner_ephemeral_pk,
        &row.code_hash,
        &row.fields,
    )
    .ok())
}
fn join_row_live(c: &Conn<'_>, now: Utc) -> Step<JoinRow> {
    let Some(row) = load_join(c)? else {
        return rej("PAIR_NO_JOIN");
    };
    if matches!(row.state.as_str(), "requested" | "confirmed") && secs(now) >= row.expires_at {
        c.execute(
            "UPDATE sync_pair_join SET state = 'failed' WHERE id = 1",
            [],
        )?;
        delete_key(c, JOIN_EPH)?;
        return rej("PAIR_EXPIRED");
    }
    ok(row)
}

/// What the new device shows its human. The owner's screen must display the same
/// `sign_fingerprint` before the owner approves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinStarted {
    pub request: String,
    pub request_sha256: String,
    pub owner_fingerprint: String,
    pub sign_fingerprint: String,
    pub kx_fingerprint: String,
}

/// Step 1 on the new device. `confirmed_owner_fingerprint` is the owner key fingerprint the
/// human compared with the owner device; it must equal the invite's owner key, whose full
/// 32 bytes are then pinned later. Nothing is stored when it does not match.
pub fn join_begin(
    db: &Database,
    invite_text: &str,
    confirmed_owner_fingerprint: &str,
    device_name: &str,
    now: Utc,
) -> Result<JoinStarted> {
    let name = device::validate_name(device_name)?;
    run(db, |c| {
        let Ok(bytes) = unarmor(invite_text, ArmorKind::Invite) else {
            return rej("PAIR_FORMAT");
        };
        let invite = match Invite::parse(&bytes) {
            Ok(invite) => invite,
            Err(e) => return rej(e.code()),
        };
        let fingerprint = invite.owner_fingerprint();
        if !same_fingerprint(confirmed_owner_fingerprint, &fingerprint) {
            return rej("PAIR_FINGERPRINT");
        }
        if outbox::is_enabled(c)? || anchor(c)?.is_some() || control::is_owner(c)? {
            return rej("PAIR_ALREADY_GROUPED");
        }
        if load_join(c)?.is_some_and(|row| row.state == "installed") {
            return rej("PAIR_ALREADY_GROUPED");
        }
        // K6b: a vault that left a group joins under a new device id (the chain refuses the
        // revoked one).
        crate::sync_leave::take_new_identity(c)?;
        let keys = control::ensure_device_keys(c, now)?;
        let device_id = device::device_id_in(c)?;
        let eph = Key::random()?;
        let client_pk = kx_public_key(&eph);
        let fields_cj = invite.fields.cj().map_err(|_| Error::Invalid)?;
        let code_hash = invite.code_hash();
        let channel = match Channel::new(
            Side::Joiner,
            &eph,
            &invite.fields.owner_ephemeral_pk,
            &code_hash,
            &fields_cj,
        ) {
            Ok(channel) => channel,
            Err(e) => return rej(e.code()),
        };
        let request = RequestBody::create(
            &device_id,
            &keys.sign_seed,
            keys.kx_pk(),
            keys.kx_pq_pk(),
            &name,
            nonce32()?,
        )
        .map_err(|_| Error::Invalid)?;
        let envelope = Envelope::seal(
            Phase::Request,
            &invite.fields.pair_id,
            client_pk,
            &channel.tx,
            &request.to_value(),
        )
        .map_err(|e| Error::Value(e.code().to_owned()))?;
        let request_bytes = envelope.to_bytes().map_err(|_| Error::Invalid)?;
        let request_sha256 = envelope.sha256().map_err(|_| Error::Invalid)?;
        c.execute("DELETE FROM sync_pair_join", [])?;
        c.execute(
            "INSERT INTO sync_pair_join (id, pair_id, group_id, owner_pk, fields, code_hash, state, \
             created_at, expires_at, client_eph_pk, request, request_sha256, client_nonce) \
             VALUES (1, ?, ?, ?, ?, ?, 'requested', ?, ?, ?, ?, ?, ?)",
            params![
                invite.fields.pair_id,
                invite.fields.group_id,
                invite.fields.owner_pk.as_slice(),
                fields_cj,
                code_hash.as_slice(),
                secs(now),
                secs(now) + INVITE_TTL_S as i64,
                client_pk.as_slice(),
                request_bytes,
                request_sha256,
                request.client_nonce.as_slice()
            ],
        )?;
        put_key(c, JOIN_EPH, eph.bytes(), now)?;
        ok(JoinStarted {
            request: armor(ArmorKind::Request, &request_bytes),
            request_sha256,
            owner_fingerprint: fingerprint,
            sign_fingerprint: sha256_hex(&keys.sign_pk()),
            kx_fingerprint: sha256_hex(&keys.kx_pk()),
        })
    })
}

/// Step 2: open the owner's `offer` (checks the certificate against this device's own keys
/// and the owner-signed challenge capsule) and answer with `confirm`. No key was received
/// yet. The same offer again returns the same confirm.
pub fn join_confirm(db: &Database, offer_text: &str, now: Utc) -> Result<String> {
    run(db, |c| {
        let row = match join_row_live(c, now)? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        let Ok(bytes) = unarmor(offer_text, ArmorKind::Offer) else {
            return rej("PAIR_FORMAT");
        };
        let Ok(envelope) = Envelope::parse(&bytes) else {
            return rej("PAIR_FORMAT");
        };
        let envelope_sha = envelope.sha256().map_err(|_| Error::Invalid)?;
        if row.state == "confirmed" && row.offer_sha256.as_deref() == Some(&envelope_sha) {
            return ok(armor(
                ArmorKind::Confirm,
                row.confirm.as_deref().ok_or(Error::Invalid)?,
            ));
        }
        if row.state != "requested" {
            return rej("PAIR_STATE");
        }
        if envelope.pair_id != row.pair_id
            || envelope.phase != Phase::Offer
            || envelope.client_ephemeral_pk != row.client_eph_pk
        {
            return join_fail(c, "PAIR_PHASE");
        }
        let Some(channel) = join_channel(c, &row)? else {
            return join_fail(c, "PAIR_KEY");
        };
        let offer = match envelope
            .open(&channel.rx)
            .and_then(|value| OfferBody::from_value(&value))
        {
            Ok(offer) => offer,
            Err(e) => return join_fail(c, e.code()),
        };
        let keys = control::device_keys(c)?.ok_or(Error::Invalid)?;
        let device_id = device::device_id_in(c)?;
        let cert = &offer.device_certificate;
        let cert_ok = offer.request_sha256 == row.request_sha256
            && cert.device_id == device_id
            && cert.sign_pk == keys.sign_pk()
            && cert.kx_pk == keys.kx_pk()
            && cert.kx_pq_pk == keys.kx_pq_pk()
            && cert.role == Role::Desktop
            && cert.status == kapi_sync::control::Status::Active
            && !offer.history_epochs.is_empty();
        if !cert_ok {
            return join_fail(c, "PAIR_MISMATCH");
        }
        let content = match offer.challenge_capsule.open(
            &row.owner_pk,
            &row.group_id,
            &device_id,
            &keys.kx_seed,
            &keys.kx_pq,
            secs(now),
        ) {
            Ok(content)
                if offer.challenge_capsule.header.purpose == CapsulePurpose::PairChallenge =>
            {
                content
            }
            Ok(_) => return join_fail(c, "PAIR_MISMATCH"),
            Err(e) => return join_fail(c, e.code()),
        };
        let confirm = ConfirmBody::create(
            &keys.sign_seed,
            &row.request_sha256,
            &envelope_sha,
            row.client_nonce,
            offer.owner_nonce,
            content.value,
        )
        .map_err(|_| Error::Invalid)?;
        let sealed = Envelope::seal(
            Phase::Confirm,
            &row.pair_id,
            row.client_eph_pk,
            &channel.tx,
            &confirm.to_value(),
        )
        .map_err(|e| Error::Value(e.code().to_owned()))?;
        let confirm_bytes = sealed.to_bytes().map_err(|_| Error::Invalid)?;
        c.execute(
            "UPDATE sync_pair_join SET state = 'confirmed', offer_sha256 = ?, \
             admitted_revision = ?, confirm = ?, confirm_sha256 = ? WHERE id = 1",
            params![
                envelope_sha,
                cert.admitted_revision as i64,
                confirm_bytes,
                sealed.sha256().map_err(|_| Error::Invalid)?
            ],
        )?;
        ok(armor(ArmorKind::Confirm, &confirm_bytes))
    })
}

/// What [`join_finish`] installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub group_id: String,
    pub head_revision: u64,
    pub key_epoch: u64,
    pub epochs: Vec<u64>,
}

/// Step 3: open the owner's `complete`, replay the whole chain from the pinned anchor
/// (group id + full owner key from the verified invite), require this device to be `active`
/// with exactly the offered revision and its own keys, and install anchor, documents, `G[e]`
/// and the sync group in one transaction. Nothing is installed when anything is wrong.
pub fn join_finish(db: &Database, complete_text: &str, now: Utc) -> Result<Joined> {
    run(db, |c| {
        let Some(row) = load_join(c)? else {
            return rej("PAIR_NO_JOIN");
        };
        let Ok(bytes) = unarmor(complete_text, ArmorKind::Complete) else {
            return rej("PAIR_FORMAT");
        };
        let Ok(envelope) = Envelope::parse(&bytes) else {
            return rej("PAIR_FORMAT");
        };
        let envelope_sha = envelope.sha256().map_err(|_| Error::Invalid)?;
        let installed = |c: &Conn<'_>| -> Result<Joined> {
            let state = load_state(c)?.ok_or(Error::Invalid)?;
            Ok(Joined {
                group_id: state.group_id().to_owned(),
                head_revision: state.head_revision(),
                key_epoch: state.key_epoch(),
                epochs: group_keys(c)?.keys().copied().collect(),
            })
        };
        if row.state == "installed" {
            return if row.complete_sha256.as_deref() == Some(&envelope_sha) {
                ok(installed(c)?)
            } else {
                rej("PAIR_STATE")
            };
        }
        let row = match join_row_live(c, now)? {
            Ok(row) => row,
            Err(code) => return rej(code),
        };
        if row.state != "confirmed" {
            return rej("PAIR_STATE");
        }
        if envelope.pair_id != row.pair_id
            || envelope.phase != Phase::Complete
            || envelope.client_ephemeral_pk != row.client_eph_pk
        {
            return join_fail(c, "PAIR_PHASE");
        }
        let Some(channel) = join_channel(c, &row)? else {
            return join_fail(c, "PAIR_KEY");
        };
        let body = match envelope
            .open(&channel.rx)
            .and_then(|value| CompleteBody::from_value(&value))
        {
            Ok(body) => body,
            Err(e) => return join_fail(c, e.code()),
        };
        let confirm_sha = c
            .one(
                "SELECT confirm_sha256 FROM sync_pair_join WHERE id = 1",
                [],
                |r| r.get::<_, Option<String>>(0),
            )?
            .flatten();
        if body.request_sha256 != row.request_sha256
            || confirm_sha.as_deref() != Some(&body.confirm_sha256)
        {
            return join_fail(c, "PAIR_MISMATCH");
        }
        // The chain, from the pinned anchor.
        let anchor = TrustAnchor::new(&row.group_id, row.owner_pk).map_err(control_failure)?;
        let mut docs = body.previous.clone();
        docs.push(body.control.clone());
        let Ok(state) = ControlState::replay(anchor.clone(), &docs) else {
            return join_fail(c, "PAIR_CONTROL");
        };
        let keys = control::device_keys(c)?.ok_or(Error::Invalid)?;
        let device_id = device::device_id_in(c)?;
        let me_ok = state.device(&device_id).is_some_and(|d| {
            d.status == kapi_sync::control::Status::Active
                && d.sign_pk == keys.sign_pk()
                && d.kx_pk == keys.kx_pk()
                && d.kx_pq_pk == keys.kx_pq_pk()
                && Some(d.admitted_revision) == row.admitted_revision
        });
        let have_current = body.keys.iter().any(|(e, _)| *e == state.key_epoch());
        if state.head_sha256() != body.control_sha256 || !me_ok || !have_current {
            return join_fail(c, "PAIR_CONTROL");
        }
        // ---- install ----
        pin_anchor(c, &anchor, now)?;
        outbox::init_group(c, &row.group_id, &anchor.fingerprint(), now)?;
        for doc in &docs {
            if !matches!(
                accept_control(c, doc, now)?,
                ControlOutcome::Advanced { .. }
            ) {
                return Err(Error::Value("CONTROL_NOT_ADVANCED".into()));
            }
        }
        for (epoch, key) in &body.keys {
            put_group_key(c, *epoch, &Key::from_slice(key.bytes())?, now)?;
        }
        c.execute(
            "UPDATE sync_pair_join SET state = 'installed', complete_sha256 = ? WHERE id = 1",
            [&envelope_sha],
        )?;
        delete_key(c, JOIN_EPH)?;
        ok(installed(c)?)
    })
}

/// The pending join's request again (state `requested`, not expired), for a joiner that
/// lost the page: the same armored request and fingerprints `join_begin` returned. The
/// request holds only public keys and the device name, sealed to the owner; no secret.
pub fn join_request_again(c: &Conn<'_>, now: Utc) -> Result<Option<JoinStarted>> {
    let Some(row) = load_join(c)? else {
        return Ok(None);
    };
    if row.state != "requested" || secs(now) >= row.expires_at {
        return Ok(None);
    }
    let bytes: Option<Vec<u8>> = c
        .one("SELECT request FROM sync_pair_join WHERE id = 1", [], |r| {
            r.get::<_, Option<Vec<u8>>>(0)
        })?
        .flatten();
    let (Some(bytes), Some(keys)) = (bytes, control::device_keys(c)?) else {
        return Ok(None);
    };
    Ok(Some(JoinStarted {
        request: armor(ArmorKind::Request, &bytes),
        request_sha256: row.request_sha256,
        owner_fingerprint: sha256_hex(&row.owner_pk),
        sign_fingerprint: sha256_hex(&keys.sign_pk()),
        kx_fingerprint: sha256_hex(&keys.kx_pk()),
    }))
}

/// State of the pending join (`requested`, `confirmed`, `installed`, `failed`) and attempts.
pub fn join_status(c: &Conn<'_>) -> Result<Option<(String, i64)>> {
    Ok(load_join(c)?.map(|row| (row.state, row.attempts)))
}

/// `settings.key` of the VDS address an automatic (K59) join talks to: `{"pair_id", "url"}`.
const JOIN_URL_KEY: &str = "sync.join_url";

/// Remember the VDS origin of the pending join (`None` forgets it: a manual join).
pub fn join_set_url(c: &Conn<'_>, url: Option<&str>) -> Result<()> {
    let value = match (url, load_join(c)?) {
        (Some(url), Some(row)) => serde_json::json!({"pair_id": row.pair_id, "url": url}),
        _ => serde_json::Value::Null,
    };
    c.put_setting_json(JOIN_URL_KEY, &value)
}

/// `(pair_id, local state, VDS origin)` of the pending automatic join; the origin is only
/// returned while it belongs to the same pair id as the join row.
pub fn join_auto(c: &Conn<'_>) -> Result<Option<(String, String, String)>> {
    let Some(row) = load_join(c)? else {
        return Ok(None);
    };
    let url = c
        .setting_json(JOIN_URL_KEY)?
        .filter(|v| v.get("pair_id").and_then(|p| p.as_str()) == Some(row.pair_id.as_str()))
        .and_then(|v| v.get("url")?.as_str().map(str::to_owned));
    Ok(url.map(|url| (row.pair_id, row.state, url)))
}

/// Forget the failed automatic attempt if its request is still the pending join.
pub fn join_abort(db: &Database, request_sha256: &str) -> Result<()> {
    run(db, |c| {
        let deleted = c.execute(
            "DELETE FROM sync_pair_join WHERE id = 1 AND state = 'requested' AND request_sha256 = ?",
            [request_sha256],
        )?;
        if deleted != 0 {
            delete_key(c, JOIN_EPH)?;
            c.put_setting_json(JOIN_URL_KEY, &serde_json::Value::Null)?;
        }
        ok(())
    })
}

/// The owner said no (or does not know the pairing any more): the pending join is dead.
pub fn join_mark_failed(db: &Database) -> Result<()> {
    run(db, |c| {
        if load_join(c)?.is_some_and(|row| matches!(row.state.as_str(), "requested" | "confirmed"))
        {
            c.execute(
                "UPDATE sync_pair_join SET state = 'failed' WHERE id = 1",
                [],
            )?;
            delete_key(c, JOIN_EPH)?;
        }
        ok(())
    })
}

/// The server device of the group this computer just joined: the one active `role=server`
/// member, else the group's first device (revision 1, the owner that created it: the VDS the
/// automatic pairing talked to).
pub fn join_server_device(c: &Conn<'_>) -> Result<Option<String>> {
    if let Ok(id) = crate::sync_migration::server_device(c, None)? {
        return Ok(Some(id));
    }
    let me = device::device_id_in(c)?;
    c.one(
        "SELECT device_id FROM sync_devices WHERE status = 'active' AND device_id != ? \
         AND admitted_revision = 1",
        [me.as_str()],
        |r| r.get(0),
    )
}

/// What an installed join looks like (for a repeated automatic step).
pub fn joined_info(c: &Conn<'_>) -> Result<Joined> {
    let state = load_state(c)?.ok_or(Error::Invalid)?;
    Ok(Joined {
        group_id: state.group_id().to_owned(),
        head_revision: state.head_revision(),
        key_epoch: state.key_epoch(),
        epochs: group_keys(c)?.keys().copied().collect(),
    })
}

// ============================ revoke + rotate (§2.4) ================================

/// What [`revoke_device`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revocation {
    pub revision: u64,
    pub control_sha256: String,
    pub revoked_device_id: String,
    pub new_epoch: u64,
}

/// Owner: revoke `device_id`, bump `key_epoch` and create the fresh random `G[e+1]`, in one
/// control revision (`revoke` + `rotate`). The new key is stored here only; it reaches the
/// remaining active devices through [`owner_epoch_capsule`] (never through the folder) and
/// the revoked device is not a target. The exporter switches to the new epoch because the
/// projection raises `sync_group.key_epoch` (see [`export_key`]).
pub fn revoke_device(c: &Conn<'_>, device_id: &str, at: Utc) -> Result<Revocation> {
    revoke_device_with(c, device_id, Vec::new(), at)
}

/// [`revoke_device`] with `extra` changes in the same revision (K6b: the `forced` grants of
/// the sources the leaving device did not hand to anybody; the chain applies the revoke before
/// the grants, so a forced grant away from the revoked device is valid in the same revision).
pub(crate) fn revoke_device_with(
    c: &Conn<'_>,
    device_id: &str,
    extra: Vec<Change>,
    at: Utc,
) -> Result<Revocation> {
    control::require_transaction(c)?;
    let state = load_state(c)?.ok_or_else(|| Error::Value("Senkron güven çıpası yok".into()))?;
    if device::device_id_in(c)? == device_id {
        return Err(Error::Value("Owner cihazı kendini iptal edemez".into()));
    }
    let epoch = state.key_epoch();
    let mut changes = vec![
        Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::Revoke {
                device_id: device_id.to_owned(),
            },
        },
        Change {
            id: new_change_id().map_err(|_| Error::Invalid)?,
            body: ChangeBody::Rotate {
                old_epoch: epoch,
                new_epoch: epoch + 1,
            },
        },
    ];
    changes.extend(extra);
    let built = owner_commit(c, changes, at)?;
    put_group_key(c, epoch + 1, &Key::random()?, at)?;
    Ok(Revocation {
        revision: built.document.revision,
        control_sha256: built.sha256,
        revoked_device_id: device_id.to_owned(),
        new_epoch: epoch + 1,
    })
}

/// Owner: the armored capsule carrying `G[epoch]` for one **active** device (10 minute
/// life, one device, owner-signed, hybrid X25519 + ML-KEM-768 wrapped; nothing for revoked or unknown devices).
/// Issue it again whenever the device asks; it is idempotent for the receiver.
pub fn owner_epoch_capsule(c: &Conn<'_>, device_id: &str, epoch: u64, now: Utc) -> Result<String> {
    let state = load_state(c)?.ok_or(Error::Invalid)?;
    let seed = owner_seed(c)?
        .ok_or_else(|| Error::Value("Bu cihaz senkron grubunun owner'ı değil".into()))?;
    let Some(target) = state
        .device(device_id)
        .filter(|d| state.is_active(&d.device_id))
    else {
        return Err(Error::Value("CONTROL_DEVICE_NOT_ACTIVE".into()));
    };
    let key = group_keys(c)?
        .remove(&epoch)
        .ok_or_else(|| Error::Value("Epoch anahtarı yok".into()))?;
    let capsule = Capsule::seal(
        &seed,
        &Key::random()?,
        state.group_id(),
        device_id,
        &target.kx_pk,
        &target.kx_pq_pk,
        state.head_revision(),
        state.head_sha256(),
        epoch,
        CapsulePurpose::EpochKey,
        key.bytes(),
        secs(now),
    )
    .map_err(|e| Error::Value(e.code().to_owned()))?;
    Ok(armor(
        ArmorKind::Capsule,
        &capsule.to_bytes().map_err(|_| Error::Invalid)?,
    ))
}

/// Owner (CLI and panel): [`revoke_device`] and, in the same transaction, one fresh
/// capsule of the new epoch for every remaining active device.
pub fn owner_revoke_with_capsules(
    db: &Database,
    device_id: &str,
    now: Utc,
) -> Result<(Revocation, Vec<(String, String)>)> {
    db.transaction(|c| {
        if !control::is_owner(c)? {
            return Err(Error::Value("PAIR_NOT_OWNER".into()));
        }
        let revocation = revoke_device(c, device_id, now)?;
        let mut capsules = Vec::new();
        for id in crate::sync_state::active_other_devices(c)? {
            let text = owner_epoch_capsule(c, &id, revocation.new_epoch, now)?;
            capsules.push((id, text));
        }
        Ok((revocation, capsules))
    })
}

/// Owner (CLI and panel): a fresh capsule of the CURRENT epoch for one active device.
pub fn owner_current_capsule(db: &Database, device_id: &str, now: Utc) -> Result<String> {
    db.read(|c| {
        let epoch = load_state(c)?.ok_or(Error::Invalid)?.key_epoch();
        owner_epoch_capsule(c, device_id, epoch, now)
    })
}

/// What [`install_epoch_capsule`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpochInstall {
    pub epoch: u64,
    /// `false`: the very same key was already installed (idempotent).
    pub installed: bool,
}

/// Device: open an `epoch_key` capsule. It must be addressed to this device, signed by the
/// pinned owner, within its lifetime, and consistent with the stored chain (the control
/// revision/hash it names, an epoch the chain reached, this device still active). A chain
/// that has not arrived yet is `WAIT_CONTROL`; a different key for a held epoch is a
/// conflict. Nothing is installed on any failure.
pub fn install_epoch_capsule(db: &Database, text: &str, now: Utc) -> Result<EpochInstall> {
    run(db, |c| {
        let Ok(bytes) = unarmor(text, ArmorKind::Capsule) else {
            return rej("PAIR_FORMAT");
        };
        let capsule = match Capsule::parse(&bytes) {
            Ok(capsule) => capsule,
            Err(e) => return rej(e.code()),
        };
        let Some(state) = load_state(c)? else {
            return rej("PAIR_NO_GROUP");
        };
        if control::fork(c)?.is_some() {
            return rej("PAIR_CONTROL_FORK");
        }
        let keys = control::device_keys(c)?.ok_or(Error::Invalid)?;
        let device_id = device::device_id_in(c)?;
        if !state.is_active(&device_id) {
            return rej("PAIR_NOT_ACTIVE");
        }
        let content = match capsule.open(
            state.owner_pk(),
            state.group_id(),
            &device_id,
            &keys.kx_seed,
            &keys.kx_pq,
            secs(now),
        ) {
            Ok(content) => content,
            Err(e) => return rej(e.code()),
        };
        if capsule.header.purpose != CapsulePurpose::EpochKey {
            return rej("PAIR_MISMATCH");
        }
        let revision = capsule.header.control_revision;
        if revision > state.head_revision() {
            return rej("WAIT_CONTROL");
        }
        let stored: Option<String> = c.one(
            "SELECT hash FROM sync_controls WHERE revision = ?",
            [revision as i64],
            |r| r.get(0),
        )?;
        if stored.as_deref() != Some(&content.control_sha256) {
            return rej("PAIR_MISMATCH");
        }
        let epoch = capsule.header.key_epoch;
        if epoch > state.key_epoch() {
            return rej("PAIR_MISMATCH");
        }
        let key = Key::from_slice(content.value.bytes())?;
        match group_keys(c)?.get(&epoch) {
            Some(held) if held.same_as(&key) => ok(EpochInstall {
                epoch,
                installed: false,
            }),
            Some(_) => rej("PAIR_KEY_CONFLICT"),
            None => {
                put_group_key(c, epoch, &key, now)?;
                ok(EpochInstall {
                    epoch,
                    installed: true,
                })
            }
        }
    })
}

/// The key the exporter must seal with (§2.4): `Ready` when this device holds
/// `G[sync_group.key_epoch]`, otherwise `WaitKey` (no new packets until the capsule is
/// installed). `None` when sync is off.
pub enum ExportKey {
    Ready { epoch: u64, group_key: Key },
    WaitKey { epoch: u64 },
}
pub fn export_key(c: &Conn<'_>) -> Result<Option<ExportKey>> {
    let epoch: Option<i64> = c.one("SELECT key_epoch FROM sync_group WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    let Some(epoch) = epoch else {
        return Ok(None);
    };
    let epoch = u64::try_from(epoch).map_err(|_| Error::Invalid)?;
    Ok(Some(match group_keys(c)?.remove(&epoch) {
        Some(group_key) => ExportKey::Ready { epoch, group_key },
        None => ExportKey::WaitKey { epoch },
    }))
}
