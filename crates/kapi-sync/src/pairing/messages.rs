//! Invite, channel keys, envelopes and the four phase bodies of §2.3.
use super::{b64_array, Capsule, PairError, Result};
use crate::canonical::{cj, decode_b64url, encode_b64url, parse_strict, MAX_SAFE_INT};
use crate::control::{sha256_hex, Device};
use crate::model::field::Obj;
use kapi_crypto::pq::MLKEM_PK_LEN;
use kapi_crypto::{
    blake2b_keyed, kx_client_session_keys, kx_server_session_keys, random_bytes, seal, sign,
    signing_public_key, unseal, verify, Key, SecretBytes,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const INVITE_TTL_S: u64 = 600;
/// One serialized message (envelope) is at most 256 KiB.
pub const MAX_MESSAGE_BYTES: usize = 256 << 10;
pub const PROOF_REQUEST: &[u8] = b"kapi-pair-proof-v2\0";
pub const PROOF_CONFIRM: &[u8] = b"kapi-pair-confirm-v1\0";
const INVITE_DOMAIN: &[u8] = b"kapi-invite-v2\0";
/// Invite wire version (K48: the request that follows carries an ML-KEM key). A `v:1`
/// invite comes from a build without the hybrid capsule and is refused as an upgrade.
const INVITE_VERSION: u64 = 2;
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Control documents are at most 256 KiB each; a chain in one message is bounded by
/// [`MAX_MESSAGE_BYTES`] anyway.
const MAX_PREVIOUS: usize = 4096;
const MAX_EPOCHS: usize = 1024;

// ---- the 128-bit code (Crockford base32, 26 symbols) -----------------------------------

pub fn new_code() -> Result<SecretBytes<16>> {
    random_bytes::<16>()
        .map(SecretBytes::new)
        .map_err(|_| PairError::Key)
}
/// 128 bits MSB-first, two zero padding bits in the last symbol.
pub fn encode_code(code: &[u8; 16]) -> String {
    let mut out = String::with_capacity(26);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for byte in code {
        acc = (acc << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}
/// Strict inverse: canonical upper-case alphabet, 26 symbols, zero padding bits.
pub fn decode_code(text: &str) -> Result<SecretBytes<16>> {
    if text.len() != 26 {
        return Err(PairError::Format);
    }
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut out = [0u8; 16];
    let mut len = 0;
    for ch in text.bytes() {
        let value = ALPHABET
            .iter()
            .position(|c| *c == ch)
            .ok_or(PairError::Format)? as u32;
        acc = (acc << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if len == 16 {
                return Err(PairError::Format);
            }
            out[len] = ((acc >> bits) & 255) as u8;
            len += 1;
        }
    }
    if acc & ((1 << bits) - 1) != 0 || len != 16 {
        return Err(PairError::Format);
    }
    Ok(SecretBytes::new(out))
}

// ---- invite ----------------------------------------------------------------------------

fn invite_version(o: &mut Obj<'_>) -> Result<()> {
    match o.uint("v", 1, MAX_SAFE_INT)? {
        INVITE_VERSION => Ok(()),
        1 => Err(PairError::Upgrade),
        _ => Err(PairError::Format),
    }
}

/// The signed part: `{v:2,pair_id,group_id,owner_pk,owner_ephemeral_pk,ttl_s:600}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteFields {
    pub pair_id: String,
    pub group_id: String,
    pub owner_pk: [u8; 32],
    pub owner_ephemeral_pk: [u8; 32],
    pub ttl_s: u64,
}
impl InviteFields {
    pub fn to_value(&self) -> Value {
        json!({"v": INVITE_VERSION, "pair_id": self.pair_id, "group_id": self.group_id,
            "owner_pk": encode_b64url(&self.owner_pk),
            "owner_ephemeral_pk": encode_b64url(&self.owner_ephemeral_pk),
            "ttl_s": self.ttl_s})
    }
    pub fn cj(&self) -> Result<Vec<u8>> {
        Ok(cj(&self.to_value())?)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&parse_strict(bytes, 4096)?)
    }
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        invite_version(&mut o)?;
        let fields = Self {
            pair_id: o.uuid("pair_id", Some(4))?,
            group_id: o.uuid("group_id", Some(4))?,
            owner_pk: b64_array(&mut o, "owner_pk")?,
            owner_ephemeral_pk: b64_array(&mut o, "owner_ephemeral_pk")?,
            ttl_s: o.uint("ttl_s", INVITE_TTL_S, INVITE_TTL_S)?,
        };
        o.finish(crate::Error::Schema)?;
        Ok(fields)
    }
}

/// Owner-signed invitation. The code is a separate QR field, **not** part of the signed
/// fields; it only feeds the channel keys.
#[derive(Debug, PartialEq, Eq)]
pub struct Invite {
    pub fields: InviteFields,
    pub signature: [u8; 64],
    pub code: SecretBytes<16>,
}
impl Invite {
    pub fn create(
        owner_seed: &Key,
        group_id: &str,
        pair_id: &str,
        owner_ephemeral_pk: [u8; 32],
        code: SecretBytes<16>,
    ) -> Result<Self> {
        let fields = InviteFields {
            pair_id: pair_id.to_owned(),
            group_id: group_id.to_owned(),
            owner_pk: signing_public_key(owner_seed),
            owner_ephemeral_pk,
            ttl_s: INVITE_TTL_S,
        };
        let mut message = INVITE_DOMAIN.to_vec();
        message.extend_from_slice(&fields.cj()?);
        let signature = sign(owner_seed, &message);
        Ok(Self {
            fields,
            signature,
            code,
        })
    }
    /// The signature is checked against `fields.owner_pk`; whether that key is the
    /// *pinned* one is the caller's (fingerprint) decision.
    pub fn verify(&self) -> Result<()> {
        let mut message = INVITE_DOMAIN.to_vec();
        message.extend_from_slice(&self.fields.cj()?);
        verify(&self.fields.owner_pk, &message, &self.signature).map_err(|_| PairError::Signature)
    }
    pub fn code_hash(&self) -> [u8; 32] {
        Sha256::digest(self.code.bytes()).into()
    }
    /// Display fingerprint of the owner key (the pinned value is the full key).
    pub fn owner_fingerprint(&self) -> String {
        sha256_hex(&self.fields.owner_pk)
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(cj(
            &json!({"v": INVITE_VERSION, "fields": self.fields.to_value(),
            "invite_signature": encode_b64url(&self.signature),
            "code": encode_code(self.code.bytes())}),
        )?)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = parse_strict(bytes, 4096)?;
        let mut o = Obj::new(&value)?;
        invite_version(&mut o)?;
        let fields = InviteFields::from_value(o.get("fields")?)?;
        let signature = b64_array::<64>(&mut o, "invite_signature")?;
        let code = decode_code(o.str("code", 26, 26)?)?;
        o.finish(crate::Error::Schema)?;
        let invite = Self {
            fields,
            signature,
            code,
        };
        invite.verify()?;
        Ok(invite)
    }
}

// ---- channel ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The owner is the libsodium *server* of the exchange.
    Owner,
    /// The new device is the *client*.
    Joiner,
}

/// Directional pairing keys. `tx` seals what this side sends, `rx` opens what it receives:
/// `Kdir = BLAKE2b-256(key=session_key, data=SHA256(code)||SHA256(CJ(fields)),
/// person="kapi-pair-v1")`.
pub struct Channel {
    pub tx: Key,
    pub rx: Key,
}
impl Channel {
    pub fn new(
        side: Side,
        my_ephemeral_seed: &Key,
        peer_ephemeral_pk: &[u8; 32],
        code_hash: &[u8; 32],
        fields_cj: &[u8],
    ) -> Result<Self> {
        let session = match side {
            Side::Owner => kx_server_session_keys(my_ephemeral_seed, peer_ephemeral_pk)?,
            Side::Joiner => kx_client_session_keys(my_ephemeral_seed, peer_ephemeral_pk)?,
        };
        let mut data = code_hash.to_vec();
        data.extend_from_slice(&Sha256::digest(fields_cj));
        Ok(Self {
            tx: blake2b_keyed(&session.tx, &data, b"kapi-pair-v1")?,
            rx: blake2b_keyed(&session.rx, &data, b"kapi-pair-v1")?,
        })
    }
}

// ---- envelope --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Request,
    Offer,
    Confirm,
    Complete,
}
impl Phase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Offer => "offer",
            Self::Confirm => "confirm",
            Self::Complete => "complete",
        }
    }
    fn parse(text: &str) -> Result<Self> {
        match text {
            "request" => Ok(Self::Request),
            "offer" => Ok(Self::Offer),
            "confirm" => Ok(Self::Confirm),
            "complete" => Ok(Self::Complete),
            _ => Err(PairError::Format),
        }
    }
}

/// `{header:{v,pair_id,client_ephemeral_pk,phase}, nonce, ciphertext}`; AAD is `CJ(header)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub pair_id: String,
    pub client_ephemeral_pk: [u8; 32],
    pub phase: Phase,
    pub nonce: [u8; 24],
    pub ciphertext: Vec<u8>,
}
impl Envelope {
    fn header(&self) -> Value {
        json!({"v": 1, "pair_id": self.pair_id,
            "client_ephemeral_pk": encode_b64url(&self.client_ephemeral_pk),
            "phase": self.phase.as_str()})
    }
    pub fn seal(
        phase: Phase,
        pair_id: &str,
        client_ephemeral_pk: [u8; 32],
        key: &Key,
        body: &Value,
    ) -> Result<Self> {
        let mut envelope = Self {
            pair_id: pair_id.to_owned(),
            client_ephemeral_pk,
            phase,
            nonce: [0; 24],
            ciphertext: Vec::new(),
        };
        let (nonce, ciphertext) = seal(key, &cj(body)?, &cj(&envelope.header())?)?;
        envelope.nonce = nonce;
        envelope.ciphertext = ciphertext;
        if envelope.to_bytes()?.len() > MAX_MESSAGE_BYTES {
            return Err(PairError::Limit);
        }
        Ok(envelope)
    }
    /// Authenticated decryption + strict parse of the body.
    pub fn open(&self, key: &Key) -> Result<Value> {
        let plain = unseal(key, &self.nonce, &self.ciphertext, &cj(&self.header())?)?;
        Ok(parse_strict(&plain, MAX_MESSAGE_BYTES)?)
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(cj(
            &json!({"header": self.header(), "nonce": encode_b64url(&self.nonce),
            "ciphertext": encode_b64url(&self.ciphertext)}),
        )?)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = parse_strict(bytes, MAX_MESSAGE_BYTES)?;
        let mut o = Obj::new(&value)?;
        let mut h = Obj::new(o.get("header")?)?;
        h.uint("v", 1, 1)?;
        let pair_id = h.uuid("pair_id", Some(4))?;
        let client_ephemeral_pk = b64_array(&mut h, "client_ephemeral_pk")?;
        let phase = Phase::parse(h.str("phase", 1, 16)?)?;
        h.finish(crate::Error::Schema)?;
        let nonce = b64_array::<24>(&mut o, "nonce")?;
        let text = o.str("ciphertext", 1, MAX_MESSAGE_BYTES * 2)?;
        let ciphertext = decode_b64url(text).ok_or(PairError::Format)?;
        if encode_b64url(&ciphertext) != text {
            return Err(PairError::Format);
        }
        o.finish(crate::Error::Schema)?;
        Ok(Self {
            pair_id,
            client_ephemeral_pk,
            phase,
            nonce,
            ciphertext,
        })
    }
    /// SHA-256 over the full outer envelope's `CJ` bytes (what later phases bind).
    pub fn sha256(&self) -> Result<String> {
        Ok(sha256_hex(&self.to_bytes()?))
    }
}

// ---- bodies ----------------------------------------------------------------------------

fn signed(prefix: &[u8], value: &Value) -> Result<Vec<u8>> {
    let mut out = prefix.to_vec();
    out.extend_from_slice(&cj(value)?);
    Ok(out)
}
fn device_name(o: &mut Obj<'_>) -> Result<String> {
    let name = o.str("device_name", 1, 64)?;
    if name.trim() != name || name.chars().any(char::is_control) {
        return Err(PairError::Format);
    }
    Ok(name.to_owned())
}

/// `{device_id,sign_pk,kx_pk,kx_pq_pk,device_name,client_nonce,proof}`; `kx_pq_pk` is the
/// joiner's ML-KEM-768 encapsulation key (K48) and is covered by the proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestBody {
    pub device_id: String,
    pub sign_pk: [u8; 32],
    pub kx_pk: [u8; 32],
    pub kx_pq_pk: [u8; MLKEM_PK_LEN],
    pub device_name: String,
    pub client_nonce: [u8; 32],
    pub proof: [u8; 64],
}
impl RequestBody {
    fn unsigned(&self) -> Value {
        json!({"device_id": self.device_id, "sign_pk": encode_b64url(&self.sign_pk),
            "kx_pk": encode_b64url(&self.kx_pk),
            "kx_pq_pk": encode_b64url(&self.kx_pq_pk), "device_name": self.device_name,
            "client_nonce": encode_b64url(&self.client_nonce)})
    }
    pub fn create(
        device_id: &str,
        sign_seed: &Key,
        kx_pk: [u8; 32],
        kx_pq_pk: [u8; MLKEM_PK_LEN],
        device_name: &str,
        client_nonce: [u8; 32],
    ) -> Result<Self> {
        let mut body = Self {
            device_id: device_id.to_owned(),
            sign_pk: signing_public_key(sign_seed),
            kx_pk,
            kx_pq_pk,
            device_name: device_name.to_owned(),
            client_nonce,
            proof: [0; 64],
        };
        body.proof = sign(sign_seed, &signed(PROOF_REQUEST, &body.unsigned())?);
        Ok(body)
    }
    pub fn to_value(&self) -> Value {
        let mut value = self.unsigned();
        value["proof"] = json!(encode_b64url(&self.proof));
        value
    }
    pub fn from_value(value: &Value) -> Result<Self> {
        // A request without the ML-KEM key comes from a build that predates the hybrid
        // capsule: say so instead of a generic format error.
        if value.get("kx_pq_pk").is_none() {
            return Err(PairError::Upgrade);
        }
        let mut o = Obj::new(value)?;
        let body = Self {
            device_id: o.uuid("device_id", Some(4))?,
            sign_pk: b64_array(&mut o, "sign_pk")?,
            kx_pk: b64_array(&mut o, "kx_pk")?,
            kx_pq_pk: b64_array(&mut o, "kx_pq_pk")?,
            device_name: device_name(&mut o)?,
            client_nonce: b64_array(&mut o, "client_nonce")?,
            proof: b64_array(&mut o, "proof")?,
        };
        o.finish(crate::Error::Schema)?;
        // A weak (small-order) signing key would "verify" its own proof for many messages.
        kapi_crypto::validate_sign_pk(&body.sign_pk).map_err(|_| PairError::Key)?;
        kapi_crypto::pq::validate_mlkem_pk(&body.kx_pq_pk).map_err(|_| PairError::Key)?;
        body.verify()?;
        Ok(body)
    }
    pub fn verify(&self) -> Result<()> {
        verify(
            &self.sign_pk,
            &signed(PROOF_REQUEST, &self.unsigned())?,
            &self.proof,
        )
        .map_err(|_| PairError::Signature)
    }
}

/// `{request_sha256,owner_nonce,device_certificate,history_epochs,challenge_capsule}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferBody {
    pub request_sha256: String,
    pub owner_nonce: [u8; 32],
    pub device_certificate: Device,
    pub history_epochs: Vec<u64>,
    pub challenge_capsule: Capsule,
}
impl OfferBody {
    pub fn to_value(&self) -> Value {
        json!({"request_sha256": self.request_sha256,
            "owner_nonce": encode_b64url(&self.owner_nonce),
            "device_certificate": self.device_certificate.to_value(),
            "history_epochs": self.history_epochs,
            "challenge_capsule": self.challenge_capsule.to_value()})
    }
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let request_sha256 = o.sha256("request_sha256")?;
        let owner_nonce = b64_array(&mut o, "owner_nonce")?;
        let device_certificate = Device::from_value(o.get("device_certificate")?)?;
        let history_epochs = epochs(o.get("history_epochs")?)?;
        let challenge_capsule = Capsule::from_value(o.get("challenge_capsule")?)?;
        o.finish(crate::Error::Schema)?;
        Ok(Self {
            request_sha256,
            owner_nonce,
            device_certificate,
            history_epochs,
            challenge_capsule,
        })
    }
}
fn epochs(value: &Value) -> Result<Vec<u64>> {
    let list = value.as_array().ok_or(PairError::Format)?;
    if list.len() > MAX_EPOCHS {
        return Err(PairError::Limit);
    }
    let mut out: Vec<u64> = Vec::with_capacity(list.len());
    for item in list {
        let epoch = item
            .as_u64()
            .filter(|e| (1..=MAX_SAFE_INT).contains(e))
            .ok_or(PairError::Format)?;
        if out.last().is_some_and(|last| *last >= epoch) {
            return Err(PairError::Format);
        }
        out.push(epoch);
    }
    Ok(out)
}

/// `{request_sha256,offer_sha256,client_nonce,owner_nonce,challenge,proof}`.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfirmBody {
    pub request_sha256: String,
    pub offer_sha256: String,
    pub client_nonce: [u8; 32],
    pub owner_nonce: [u8; 32],
    pub challenge: SecretBytes<32>,
    pub proof: [u8; 64],
}
impl ConfirmBody {
    fn unsigned(&self) -> Value {
        json!({"request_sha256": self.request_sha256, "offer_sha256": self.offer_sha256,
            "client_nonce": encode_b64url(&self.client_nonce),
            "owner_nonce": encode_b64url(&self.owner_nonce),
            "challenge": encode_b64url(self.challenge.bytes())})
    }
    pub fn create(
        sign_seed: &Key,
        request_sha256: &str,
        offer_sha256: &str,
        client_nonce: [u8; 32],
        owner_nonce: [u8; 32],
        challenge: SecretBytes<32>,
    ) -> Result<Self> {
        let mut body = Self {
            request_sha256: request_sha256.to_owned(),
            offer_sha256: offer_sha256.to_owned(),
            client_nonce,
            owner_nonce,
            challenge,
            proof: [0; 64],
        };
        body.proof = sign(sign_seed, &signed(PROOF_CONFIRM, &body.unsigned())?);
        Ok(body)
    }
    pub fn to_value(&self) -> Value {
        let mut value = self.unsigned();
        value["proof"] = json!(encode_b64url(&self.proof));
        value
    }
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let body = Self {
            request_sha256: o.sha256("request_sha256")?,
            offer_sha256: o.sha256("offer_sha256")?,
            client_nonce: b64_array(&mut o, "client_nonce")?,
            owner_nonce: b64_array(&mut o, "owner_nonce")?,
            challenge: SecretBytes::new(b64_array(&mut o, "challenge")?),
            proof: b64_array(&mut o, "proof")?,
        };
        o.finish(crate::Error::Schema)?;
        Ok(body)
    }
    pub fn verify(&self, sign_pk: &[u8; 32]) -> Result<()> {
        verify(
            sign_pk,
            &signed(PROOF_CONFIRM, &self.unsigned())?,
            &self.proof,
        )
        .map_err(|_| PairError::Signature)
    }
}

/// `{request_sha256,confirm_sha256,control,control_sha256,previous,keys}`.
///
/// `control` is the exact signed head document; `previous` carries the earlier revisions
/// (1..head-1, in order) so the joiner can replay the whole chain from the pinned anchor in
/// one local transaction. Keys are `G[e]` for the epochs the owner agreed to give.
#[derive(Debug, PartialEq, Eq)]
pub struct CompleteBody {
    pub request_sha256: String,
    pub confirm_sha256: String,
    pub control: Vec<u8>,
    pub control_sha256: String,
    pub previous: Vec<Vec<u8>>,
    pub keys: Vec<(u64, SecretBytes<32>)>,
}
impl CompleteBody {
    pub fn to_value(&self) -> Value {
        json!({"request_sha256": self.request_sha256, "confirm_sha256": self.confirm_sha256,
            "control": encode_b64url(&self.control), "control_sha256": self.control_sha256,
            "previous": self.previous.iter().map(|d| encode_b64url(d)).collect::<Vec<_>>(),
            "keys": self.keys.iter().map(|(epoch, key)| json!({"key_epoch": epoch,
                "key": encode_b64url(key.bytes())})).collect::<Vec<_>>()})
    }
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let request_sha256 = o.sha256("request_sha256")?;
        let confirm_sha256 = o.sha256("confirm_sha256")?;
        let control = doc(o.get("control")?)?;
        let control_sha256 = o.sha256("control_sha256")?;
        if sha256_hex(&control) != control_sha256 {
            return Err(PairError::Mismatch);
        }
        let list = o.get("previous")?.as_array().ok_or(PairError::Format)?;
        if list.len() > MAX_PREVIOUS {
            return Err(PairError::Limit);
        }
        let previous = list.iter().map(doc).collect::<Result<Vec<_>>>()?;
        let raw = o.get("keys")?.as_array().ok_or(PairError::Format)?;
        if raw.len() > MAX_EPOCHS {
            return Err(PairError::Limit);
        }
        let mut keys: Vec<(u64, SecretBytes<32>)> = Vec::with_capacity(raw.len());
        for item in raw {
            let mut k = Obj::new(item)?;
            let epoch = k.counter("key_epoch")?;
            let key = b64_array(&mut k, "key")?;
            k.finish(crate::Error::Schema)?;
            if keys.last().is_some_and(|(last, _)| *last >= epoch) {
                return Err(PairError::Format);
            }
            keys.push((epoch, SecretBytes::new(key)));
        }
        o.finish(crate::Error::Schema)?;
        Ok(Self {
            request_sha256,
            confirm_sha256,
            control,
            control_sha256,
            previous,
            keys,
        })
    }
}
fn doc(value: &Value) -> Result<Vec<u8>> {
    let text = value.as_str().ok_or(PairError::Format)?;
    let bytes = decode_b64url(text).ok_or(PairError::Format)?;
    if encode_b64url(&bytes) != text
        || bytes.is_empty()
        || bytes.len() > crate::control::MAX_CONTROL_BYTES
    {
        return Err(PairError::Format);
    }
    Ok(bytes)
}
