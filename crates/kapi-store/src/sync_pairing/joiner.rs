//! Joiner side of device pairing (§2.3).
use super::{
    control_failure, delete_key, nonce32, ok, opt32, parse_envelope, rej, run, same_fingerprint,
    secs, Reject, Step, MAX_ATTEMPTS,
};
use crate::sync_control::{
    self as control, accept_control, anchor, get_key, group_keys, load_state, pin_anchor,
    put_group_key, put_key, ControlOutcome,
};
use crate::sync_outbox as outbox;
use crate::{device, Conn, Database, Error, Result};
use kapi_crypto::{kx_public_key, Key};
use kapi_model::Utc;
use kapi_sync::control::{sha256_hex, ControlState, Role, TrustAnchor};
use kapi_sync::pairing::{
    armor, unarmor, ArmorKind, CapsulePurpose, Channel, CompleteBody, ConfirmBody, Envelope,
    Invite, InviteFields, OfferBody, Phase, RequestBody, Side, INVITE_TTL_S,
};
use rusqlite::params;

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
    pub pair_id: String,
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
            pair_id: invite.fields.pair_id,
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
        let Ok((_, envelope)) = parse_envelope(offer_text, ArmorKind::Offer) else {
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
        let Ok((_, envelope)) = parse_envelope(complete_text, ArmorKind::Complete) else {
            return rej("PAIR_FORMAT");
        };
        let envelope_sha = envelope.sha256().map_err(|_| Error::Invalid)?;
        if row.state == "installed" {
            return if row.complete_sha256.as_deref() == Some(&envelope_sha) {
                ok(joined_info(c)?)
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
        ok(joined_info(c)?)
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
        pair_id: row.pair_id,
        request: armor(ArmorKind::Request, &bytes),
        request_sha256: row.request_sha256,
        owner_fingerprint: sha256_hex(&row.owner_pk),
        sign_fingerprint: sha256_hex(&keys.sign_pk()),
        kx_fingerprint: sha256_hex(&keys.kx_pk()),
    }))
}

/// `(pair_id, state, attempts)` of the pending join row, if any.
pub fn join_pending_info(c: &Conn<'_>) -> Result<Option<(String, String, i64)>> {
    Ok(load_join(c)?.map(|row| (row.pair_id, row.state, row.attempts)))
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

/// Explicitly cancel a pending join (`requested` or `confirmed`) bound to `pair_id`.
/// Never touches a newer attempt with a different `pair_id` or an already installed join.
pub fn join_cancel(db: &Database, pair_id: &str) -> Result<()> {
    run(db, |c| {
        let Some(row) = load_join(c)? else {
            return rej("PAIR_NO_JOIN");
        };
        if row.pair_id != pair_id {
            return rej("PAIR_UNKNOWN");
        }
        if !matches!(row.state.as_str(), "requested" | "confirmed") {
            return rej("PAIR_STATE");
        }
        let changed = c.execute(
            "UPDATE sync_pair_join SET state = 'failed' WHERE id = 1 AND pair_id = ? \
             AND state IN ('requested', 'confirmed')",
            [pair_id],
        )?;
        if changed != 0 {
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
