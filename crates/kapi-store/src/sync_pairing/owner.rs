//! Owner side of device pairing (§2.3).
use super::{
    delete_key, id, nonce32, ok, opt32, parse_envelope, rej, run, same_fingerprint, secs,
    Finalized, InviteOut, OwnerPairView, PairRequestInfo, Reject, RelayView, Step, MAX_ATTEMPTS,
};
use crate::ownership::LOCAL_ONLY_SOURCES;
use crate::sync_control::{
    self as control, anchor, documents, get_key, group_keys, load_state, owner_commit, owner_seed,
    put_key,
};
use crate::{device, Conn, Database, Error, Result};
use kapi_crypto::pq::MLKEM_PK_LEN;
use kapi_crypto::{kx_public_key, Key, Secret, SecretBytes};
use kapi_model::Utc;
use kapi_sync::control::{new_change_id, sha256_hex, Change, ChangeBody, ControlState, Role};
use kapi_sync::pairing::{
    armor, ArmorKind, Capsule, CapsulePurpose, Channel, CompleteBody, ConfirmBody, Envelope,
    Invite, InviteFields, OfferBody, Phase, RequestBody, Side, INVITE_TTL_S,
};
use rusqlite::params;

struct OwnerRow {
    pair_id: String,
    group_id: String,
    fields: Vec<u8>,
    code_hash: [u8; 32],
    state: String,
    attempts: i64,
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
const OWNER_COLUMNS: &str = "pair_id, group_id, fields, code_hash, state, attempts, expires_at, \
    client_eph_pk, request_sha256, client_nonce, device_id, sign_pk, kx_pk, device_name, \
    owner_nonce, offer, offer_sha256, history_epochs, admitted_revision, confirm_sha256, complete, \
    kx_pq_pk";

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
                attempts: r.get(5)?,
                expires_at: r.get(6)?,
                client_eph_pk: opt32(r, 7)?,
                request_sha256: r.get(8)?,
                client_nonce: opt32(r, 9)?,
                device_id: r.get(10)?,
                sign_pk: opt32(r, 11)?,
                kx_pk: opt32(r, 12)?,
                device_name: r.get(13)?,
                owner_nonce: opt32(r, 14)?,
                offer: r.get(15)?,
                offer_sha256: r.get(16)?,
                history_epochs: r.get(17)?,
                admitted_revision: r.get::<_, Option<i64>>(18)?.map(|v| v as u64),
                confirm_sha256: r.get(19)?,
                complete: r.get(20)?,
                kx_pq_pk: r
                    .get::<_, Option<Vec<u8>>>(21)?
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
    let attempts = c
        .one(
            "SELECT attempts FROM sync_pair_owner WHERE pair_id = ?",
            [pair_id],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0);
    let live = c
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
        if c.one(
            &format!("SELECT 1 FROM sync_pair_owner WHERE {LIVE} LIMIT 1"),
            [],
            |_| Ok(()),
        )?
        .is_some()
        {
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
        let Ok((bytes, envelope)) = parse_envelope(request_text, ArmorKind::Request) else {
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
        let request = match envelope
            .open(&channel.rx)
            .and_then(|body| RequestBody::from_value(&body))
        {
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

/// Verify the joiner's `confirm` (both nonces, the offer hash, the challenge opened with its
/// persistent key-agreement key, the proof with its signing key) and, in **one** transaction,
/// consume the invite, build the `admit` revision and seal+store the `complete` message
/// (control chain, `G[e]` of the offered epochs). The same confirm again returns the stored
/// bytes within the TTL.
pub fn owner_finalize(db: &Database, confirm_text: &str, now: Utc) -> Result<Finalized> {
    run(db, |c| {
        let Ok((_, envelope)) = parse_envelope(confirm_text, ArmorKind::Confirm) else {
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
        // K14: and the one-time permission to publish what it collected before it joined.
        let mut changes = vec![
            admit,
            control::activitywatch_grant(&device_id)?,
            control::history_grant(&device_id, now)?,
        ];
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
    let request = if row.device_id.is_some() && row.sign_pk.is_some() && row.kx_pk.is_some() {
        Some(request_info(&row)?)
    } else {
        None
    };
    Ok(Some(OwnerPairView {
        pair_id,
        state: row.state,
        attempts: row.attempts,
        owner_fingerprint: sha256_hex(&fields.owner_pk),
        request,
    }))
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
