//! Control document DTO (SENKRON-PROTOKOL §2.2): strict parse, canonical encoding,
//! Ed25519 signing. Shape rules only; cross-document rules live in `state`.
use crate::canonical::{
    cj, decode_b64url, encode_b64url, is_sha256_hex, is_uuid, parse_strict, parse_timestamp,
    MAX_SAFE_INT, ZERO_SHA256,
};
use crate::error::{Error, Result};
use crate::model::field::Obj;
use crate::model::{
    cutoff_to_value, parse_cutoff, PurgeScope, Target, VectorEntry, TRANSFERABLE_SOURCES,
};
use kapi_crypto::pq::MLKEM_PK_LEN;
use kapi_crypto::Key;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// Control document version. `2` (K48) adds the required per-device `kx_pq_pk`; `1`
/// documents are not read (`UpgradeRequired`).
pub const CONTROL_VERSION: u64 = 2;
/// One control document is at most 256 KiB.
pub const MAX_CONTROL_BYTES: usize = 256 << 10;
/// At most 16 device entries (revoked ones stay as history) and 32 source entries.
pub const MAX_DEVICES: usize = 16;
pub const MAX_SOURCES: usize = 32;
/// Unpadded base64url length of a 1184-byte ML-KEM-768 public key.
const PQ_B64_LEN: usize = 1579;
/// Domain separator in front of the signed bytes.
pub const SIGN_DOMAIN: &[u8] = b"kapi-control-v2\0";
/// Source names a control document may carry.
pub const CONTROL_SOURCES: [&str; 14] = [
    "activitywatch",
    "superproductivity",
    "lastfm",
    "listenbrainz",
    "trakt",
    "steam",
    "retroachievements",
    "hardcover",
    "maloja",
    "koito",
    "scrobble",
    "heroic",
    "lutris",
    "game_scrobble",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Desktop,
    Server,
}
impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Server => "server",
        }
    }
    fn parse(text: &str) -> Result<Self> {
        match text {
            "desktop" => Ok(Self::Desktop),
            "server" => Ok(Self::Server),
            _ => Err(Error::Schema),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Revoked,
    Pending,
}
impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
            Self::Pending => "pending",
        }
    }
    fn parse(text: &str) -> Result<Self> {
        match text {
            "active" => Ok(Self::Active),
            "revoked" => Ok(Self::Revoked),
            "pending" => Ok(Self::Pending),
            _ => Err(Error::Schema),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub device_id: String,
    pub sign_pk: [u8; 32],
    pub kx_pk: [u8; 32],
    /// ML-KEM-768 encapsulation key (1184 bytes) the epoch-key capsule is also wrapped to.
    pub kx_pq_pk: [u8; MLKEM_PK_LEN],
    pub role: Role,
    pub status: Status,
    pub admitted_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousOwner {
    pub device_id: String,
    pub generation: u64,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    pub source_id: String,
    pub source: String,
    pub owner_device_id: String,
    pub owner_generation: u64,
    pub data_epoch: u64,
    /// One entry per past generation, in generation order (`1..owner_generation`).
    pub previous_owners: Vec<PreviousOwner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantMode {
    Initial,
    Handoff,
    Forced,
}
impl GrantMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Handoff => "handoff",
            Self::Forced => "forced",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceGrant {
    pub source_id: String,
    pub source: String,
    pub from_device_id: Option<String>,
    pub to_device_id: String,
    pub from_generation: u64,
    pub to_generation: u64,
    pub final_seq: Option<u64>,
    pub handoff_id: Option<String>,
    pub mode: GrantMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationAuthor {
    pub device_id: String,
    pub last_seq: u64,
    pub last_hash: String,
}

/// `Admit` carries a 1184-byte ML-KEM key; changes are few and short-lived, boxing it would
/// only add indirection to every literal.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeBody {
    Admit {
        device_id: String,
        sign_pk: [u8; 32],
        kx_pk: [u8; 32],
        kx_pq_pk: [u8; MLKEM_PK_LEN],
        role: Role,
    },
    Revoke {
        device_id: String,
    },
    Rotate {
        old_epoch: u64,
        new_epoch: u64,
    },
    SourceGrant(SourceGrant),
    TombstoneAuthorize {
        source_id: String,
        target: Target,
    },
    PurgeAuthorize {
        purge_id: String,
        scope: PurgeScope,
        new_data_epoch: u64,
        cutoff: Vec<VectorEntry>,
    },
    MigrationGrant {
        migration_id: String,
        uploader_device_id: String,
        server_device_id: String,
        authors: Vec<MigrationAuthor>,
        expires_at: String,
    },
    /// K14: the group owner lets one admitted desktop publish the cloud-source history it
    /// collected **before** it joined. One per device; `cutoff` bounds the event time.
    HistoryGrant {
        device_id: String,
        cutoff: String,
    },
}

/// `{type, id, ...}`; `id` is a UUIDv4 unique over the whole chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    pub body: ChangeBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDoc {
    pub group_id: String,
    pub revision: u64,
    pub prev_control_sha256: String,
    pub key_epoch: u64,
    pub devices: Vec<Device>,
    pub sources: Vec<SourceEntry>,
    pub changes: Vec<Change>,
    pub signature: [u8; 64],
}

fn key32(o: &mut Obj, key: &str) -> Result<[u8; 32]> {
    let text = o.str(key, 43, 43)?;
    let bytes = decode_b64url(text).ok_or(Error::Schema)?;
    if encode_b64url(&bytes) != text {
        return Err(Error::Schema);
    }
    bytes.try_into().map_err(|_| Error::Schema)
}

fn key_pq(o: &mut Obj, key: &str) -> Result<[u8; MLKEM_PK_LEN]> {
    let text = o.str(key, PQ_B64_LEN, PQ_B64_LEN)?;
    let bytes = decode_b64url(text).ok_or(Error::Schema)?;
    if encode_b64url(&bytes) != text {
        return Err(Error::Schema);
    }
    bytes.try_into().map_err(|_| Error::Schema)
}

fn array(value: &Value) -> Result<&Vec<Value>> {
    value.as_array().ok_or(Error::Schema)
}

fn uuid_opt(o: &mut Obj, key: &str) -> Result<Option<String>> {
    match o.nullable(key)? {
        None => Ok(None),
        Some(v) => {
            let text = v.as_str().ok_or(Error::Schema)?;
            if is_uuid(text, None) {
                Ok(Some(text.to_owned()))
            } else {
                Err(Error::Schema)
            }
        }
    }
}

fn counter_opt(o: &mut Obj, key: &str, min: u64) -> Result<Option<u64>> {
    match o.nullable(key)? {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| (min..=MAX_SAFE_INT).contains(n))
            .map(Some)
            .ok_or(Error::Schema),
    }
}

impl Device {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let device = Self {
            device_id: o.uuid("device_id", None)?,
            sign_pk: key32(&mut o, "sign_pk")?,
            kx_pk: key32(&mut o, "kx_pk")?,
            kx_pq_pk: key_pq(&mut o, "kx_pq_pk")?,
            role: Role::parse(o.str("role", 1, 16)?)?,
            status: Status::parse(o.str("status", 1, 16)?)?,
            admitted_revision: o.counter("admitted_revision")?,
        };
        o.finish(Error::Schema)?;
        Ok(device)
    }
    pub fn to_value(&self) -> Value {
        json!({"device_id": self.device_id, "sign_pk": encode_b64url(&self.sign_pk),
            "kx_pk": encode_b64url(&self.kx_pk), "kx_pq_pk": encode_b64url(&self.kx_pq_pk),
            "role": self.role.as_str(),
            "status": self.status.as_str(), "admitted_revision": self.admitted_revision})
    }
}

impl SourceEntry {
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let source_id = o.uuid("source_id", Some(4))?;
        let source = source_name(o.str("source", 1, 32)?)?;
        let owner_device_id = o.uuid("owner_device_id", None)?;
        let owner_generation = o.counter("owner_generation")?;
        let data_epoch = o.counter("data_epoch")?;
        let mut previous_owners = Vec::new();
        for raw in array(o.get("previous_owners")?)? {
            let mut p = Obj::new(raw)?;
            previous_owners.push(PreviousOwner {
                device_id: p.uuid("device_id", None)?,
                generation: p.counter("generation")?,
                last_seq: p.counter0("last_seq", MAX_SAFE_INT)?,
            });
            p.finish(Error::Schema)?;
        }
        o.finish(Error::Schema)?;
        // One closed generation per handoff: generations 1..owner_generation, in order.
        let chain_ok = previous_owners
            .iter()
            .enumerate()
            .all(|(i, p)| p.generation == i as u64 + 1)
            && owner_generation == previous_owners.len() as u64 + 1;
        if !chain_ok {
            return Err(Error::Schema);
        }
        Ok(Self {
            source_id,
            source,
            owner_device_id,
            owner_generation,
            data_epoch,
            previous_owners,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({"source_id": self.source_id, "source": self.source,
            "owner_device_id": self.owner_device_id, "owner_generation": self.owner_generation,
            "data_epoch": self.data_epoch,
            "previous_owners": self.previous_owners.iter().map(|p| json!({
                "device_id": p.device_id, "generation": p.generation, "last_seq": p.last_seq,
            })).collect::<Vec<_>>()})
    }
}

fn source_name(text: &str) -> Result<String> {
    if CONTROL_SOURCES.contains(&text) {
        Ok(text.to_owned())
    } else {
        Err(Error::Schema)
    }
}

impl SourceGrant {
    fn from_obj(o: &mut Obj) -> Result<Self> {
        let source_id = o.uuid("source_id", Some(4))?;
        let source = source_name(o.str("source", 1, 32)?)?;
        let from_device_id = uuid_opt(o, "from_device_id")?;
        let to_device_id = o.uuid("to_device_id", None)?;
        let from_generation = o.counter0("from_generation", MAX_SAFE_INT)?;
        let to_generation = o.counter("to_generation")?;
        let final_seq = counter_opt(o, "final_seq", 0)?;
        let handoff_id = match o.nullable("handoff_id")? {
            None => None,
            Some(v) => {
                let text = v.as_str().ok_or(Error::Schema)?;
                if !is_uuid(text, Some(4)) {
                    return Err(Error::Schema);
                }
                Some(text.to_owned())
            }
        };
        let mode = match o.str("mode", 1, 16)? {
            "initial" => GrantMode::Initial,
            "handoff" => GrantMode::Handoff,
            "forced" => GrantMode::Forced,
            _ => return Err(Error::Schema),
        };
        let grant = Self {
            source_id,
            source,
            from_device_id,
            to_device_id,
            from_generation,
            to_generation,
            final_seq,
            handoff_id,
            mode,
        };
        grant.check_shape()?;
        Ok(grant)
    }

    /// Field rules per mode (§2.2): initial `0→1` with null from/final_seq/handoff_id;
    /// handoff fully populated; forced has no handoff_id.
    fn check_shape(&self) -> Result<()> {
        let ok = match self.mode {
            GrantMode::Initial => {
                self.from_device_id.is_none()
                    && self.final_seq.is_none()
                    && self.handoff_id.is_none()
                    && self.from_generation == 0
                    && self.to_generation == 1
            }
            GrantMode::Handoff => {
                self.from_device_id
                    .as_deref()
                    .is_some_and(|f| f != self.to_device_id)
                    && self.final_seq.is_some_and(|s| s >= 1)
                    && self.handoff_id.is_some()
                    && self.from_generation >= 1
                    && self.to_generation == self.from_generation + 1
            }
            GrantMode::Forced => {
                self.from_device_id
                    .as_deref()
                    .is_some_and(|f| f != self.to_device_id)
                    && self.final_seq.is_some()
                    && self.handoff_id.is_none()
                    && self.from_generation >= 1
                    && self.to_generation == self.from_generation + 1
            }
        };
        if ok {
            Ok(())
        } else {
            Err(Error::Schema)
        }
    }
}

impl Change {
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = o.str("type", 1, 32)?;
        let id = o.uuid("id", Some(4))?;
        let body = match kind {
            "admit" => ChangeBody::Admit {
                device_id: o.uuid("device_id", None)?,
                sign_pk: key32(&mut o, "sign_pk")?,
                kx_pk: key32(&mut o, "kx_pk")?,
                kx_pq_pk: key_pq(&mut o, "kx_pq_pk")?,
                role: Role::parse(o.str("role", 1, 16)?)?,
            },
            "revoke" => ChangeBody::Revoke {
                device_id: o.uuid("device_id", None)?,
            },
            "rotate" => {
                let old_epoch = o.counter("old_epoch")?;
                let new_epoch = o.counter("new_epoch")?;
                if new_epoch != old_epoch.saturating_add(1) {
                    return Err(Error::Schema);
                }
                ChangeBody::Rotate {
                    old_epoch,
                    new_epoch,
                }
            }
            "source_grant" => ChangeBody::SourceGrant(SourceGrant::from_obj(&mut o)?),
            "tombstone_authorize" => ChangeBody::TombstoneAuthorize {
                source_id: o.uuid("source_id", Some(4))?,
                target: Target::from_value(o.get("target")?)?,
            },
            "purge_authorize" => {
                let purge_id = o.uuid("purge_id", Some(4))?;
                let scope = PurgeScope::from_value(o.get("scope")?)?;
                let new_data_epoch = o.uint("new_data_epoch", 2, MAX_SAFE_INT)?;
                let cutoff = parse_cutoff(o.get("cutoff")?)?;
                ChangeBody::PurgeAuthorize {
                    purge_id,
                    scope,
                    new_data_epoch,
                    cutoff,
                }
            }
            "migration_grant" => {
                let migration_id = o.uuid("migration_id", Some(4))?;
                let uploader_device_id = o.uuid("uploader_device_id", None)?;
                let server_device_id = o.uuid("server_device_id", None)?;
                let raw = array(o.get("authors")?)?;
                if raw.len() > MAX_DEVICES {
                    return Err(Error::Limit);
                }
                let mut authors = Vec::with_capacity(raw.len());
                for item in raw {
                    let mut a = Obj::new(item)?;
                    authors.push(MigrationAuthor {
                        device_id: a.uuid("device_id", None)?,
                        last_seq: a.counter0("last_seq", MAX_SAFE_INT)?,
                        last_hash: a.sha256("last_hash")?,
                    });
                    a.finish(Error::Schema)?;
                }
                if authors.windows(2).any(|w| w[0].device_id >= w[1].device_id) {
                    return Err(Error::Schema);
                }
                let expires_at = o.str("expires_at", 1, 64)?.to_owned();
                parse_timestamp(&expires_at)?;
                ChangeBody::MigrationGrant {
                    migration_id,
                    uploader_device_id,
                    server_device_id,
                    authors,
                    expires_at,
                }
            }
            "history_grant" => {
                let device_id = o.uuid("device_id", None)?;
                let cutoff = o.str("cutoff", 1, 64)?.to_owned();
                parse_timestamp(&cutoff)?;
                ChangeBody::HistoryGrant { device_id, cutoff }
            }
            _ => return Err(Error::UpgradeRequired),
        };
        o.finish(Error::Schema)?;
        Ok(Self { id, body })
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_owned(), v);
        };
        put("id", json!(self.id));
        match &self.body {
            ChangeBody::Admit {
                device_id,
                sign_pk,
                kx_pk,
                kx_pq_pk,
                role,
            } => {
                put("type", json!("admit"));
                put("device_id", json!(device_id));
                put("sign_pk", json!(encode_b64url(sign_pk)));
                put("kx_pk", json!(encode_b64url(kx_pk)));
                put("kx_pq_pk", json!(encode_b64url(kx_pq_pk)));
                put("role", json!(role.as_str()));
            }
            ChangeBody::Revoke { device_id } => {
                put("type", json!("revoke"));
                put("device_id", json!(device_id));
            }
            ChangeBody::Rotate {
                old_epoch,
                new_epoch,
            } => {
                put("type", json!("rotate"));
                put("old_epoch", json!(old_epoch));
                put("new_epoch", json!(new_epoch));
            }
            ChangeBody::SourceGrant(g) => {
                put("type", json!("source_grant"));
                put("source_id", json!(g.source_id));
                put("source", json!(g.source));
                put("from_device_id", json!(g.from_device_id));
                put("to_device_id", json!(g.to_device_id));
                put("from_generation", json!(g.from_generation));
                put("to_generation", json!(g.to_generation));
                put("final_seq", json!(g.final_seq));
                put("handoff_id", json!(g.handoff_id));
                put("mode", json!(g.mode.as_str()));
            }
            ChangeBody::TombstoneAuthorize { source_id, target } => {
                put("type", json!("tombstone_authorize"));
                put("source_id", json!(source_id));
                put("target", target.to_value());
            }
            ChangeBody::PurgeAuthorize {
                purge_id,
                scope,
                new_data_epoch,
                cutoff,
            } => {
                put("type", json!("purge_authorize"));
                put("purge_id", json!(purge_id));
                put("scope", scope.to_value());
                put("new_data_epoch", json!(new_data_epoch));
                put("cutoff", cutoff_to_value(cutoff));
            }
            ChangeBody::MigrationGrant {
                migration_id,
                uploader_device_id,
                server_device_id,
                authors,
                expires_at,
            } => {
                put("type", json!("migration_grant"));
                put("migration_id", json!(migration_id));
                put("uploader_device_id", json!(uploader_device_id));
                put("server_device_id", json!(server_device_id));
                put(
                    "authors",
                    Value::Array(
                        authors
                            .iter()
                            .map(|a| {
                                json!({"device_id": a.device_id, "last_seq": a.last_seq,
                                    "last_hash": a.last_hash})
                            })
                            .collect(),
                    ),
                );
                put("expires_at", json!(expires_at));
            }
            ChangeBody::HistoryGrant { device_id, cutoff } => {
                put("type", json!("history_grant"));
                put("device_id", json!(device_id));
                put("cutoff", json!(cutoff));
            }
        }
        Value::Object(m)
    }
}

fn strictly_ascending<T>(items: &[T], key: impl Fn(&T) -> &str) -> bool {
    items.windows(2).all(|w| key(&w[0]) < key(&w[1]))
}

impl ControlDoc {
    /// Strict parse of exactly the canonical file bytes: at most 256 KiB, `CJ` rules,
    /// and the bytes must equal `CJ(parsed)` (no alternative encodings of one document).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = parse_strict(bytes, MAX_CONTROL_BYTES)?;
        let doc = Self::from_value(&value)?;
        if doc.to_bytes()? != bytes {
            return Err(Error::HeaderNotCanonical);
        }
        Ok(doc)
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        if o.uint("v", 0, MAX_SAFE_INT)? != CONTROL_VERSION {
            return Err(Error::UpgradeRequired);
        }
        let group_id = o.uuid("group_id", Some(4))?;
        let revision = o.counter("revision")?;
        let prev_control_sha256 = o.sha256("prev_control_sha256")?;
        let key_epoch = o.counter("key_epoch")?;
        let raw_devices = array(o.get("devices")?)?;
        let raw_sources = array(o.get("sources")?)?;
        let raw_changes = array(o.get("changes")?)?;
        let signature_text = o.str("signature", 86, 86)?;
        o.finish(Error::UpgradeRequired)?;
        if raw_devices.len() > MAX_DEVICES || raw_sources.len() > MAX_SOURCES {
            return Err(Error::Limit);
        }
        let devices = raw_devices
            .iter()
            .map(Device::from_value)
            .collect::<Result<Vec<_>>>()?;
        let sources = raw_sources
            .iter()
            .map(SourceEntry::from_value)
            .collect::<Result<Vec<_>>>()?;
        let changes = raw_changes
            .iter()
            .map(Change::from_value)
            .collect::<Result<Vec<_>>>()?;
        let signature: [u8; 64] = decode_b64url(signature_text)
            .filter(|b| encode_b64url(b) == signature_text)
            .and_then(|b| b.try_into().ok())
            .ok_or(Error::Schema)?;
        let doc = Self {
            group_id,
            revision,
            prev_control_sha256,
            key_epoch,
            devices,
            sources,
            changes,
            signature,
        };
        doc.check_shape()?;
        Ok(doc)
    }

    fn check_shape(&self) -> Result<()> {
        let sorted = strictly_ascending(&self.devices, |d| &d.device_id)
            && strictly_ascending(&self.sources, |s| &s.source_id)
            && strictly_ascending(&self.changes, |c| &c.id);
        let first = self.revision == 1;
        let prev_zero = self.prev_control_sha256 == ZERO_SHA256;
        let admitted = self
            .devices
            .iter()
            .all(|d| d.admitted_revision <= self.revision);
        if sorted && first == prev_zero && admitted && is_sha256_hex(&self.prev_control_sha256) {
            Ok(())
        } else {
            Err(Error::Schema)
        }
    }

    pub fn to_value_unsigned(&self) -> Value {
        json!({"v": CONTROL_VERSION, "group_id": self.group_id, "revision": self.revision,
            "prev_control_sha256": self.prev_control_sha256, "key_epoch": self.key_epoch,
            "devices": self.devices.iter().map(Device::to_value).collect::<Vec<_>>(),
            "sources": self.sources.iter().map(SourceEntry::to_value).collect::<Vec<_>>(),
            "changes": self.changes.iter().map(Change::to_value).collect::<Vec<_>>()})
    }

    pub fn to_value(&self) -> Value {
        let mut value = self.to_value_unsigned();
        if let Value::Object(map) = &mut value {
            map.insert("signature".into(), json!(encode_b64url(&self.signature)));
        }
        value
    }

    /// `CJ(document)`: the published file bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        cj(&self.to_value())
    }

    /// `b"kapi-control-v2\0" + CJ(document_without_signature)`.
    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        let mut out = SIGN_DOMAIN.to_vec();
        out.extend(cj(&self.to_value_unsigned())?);
        Ok(out)
    }

    /// Sign with the owner management seed; sets `signature`.
    pub fn sign(&mut self, owner_seed: &Key) -> Result<()> {
        self.signature = kapi_crypto::sign(owner_seed, &self.signing_bytes()?);
        Ok(())
    }

    pub fn verify(&self, owner_pk: &[u8; 32]) -> Result<()> {
        kapi_crypto::verify(owner_pk, &self.signing_bytes()?, &self.signature)
            .map_err(|_| Error::BadSignature)
    }

    /// `SHA256(CJ(document))`, lowercase hex.
    pub fn sha256(&self) -> Result<String> {
        Ok(sha256_hex(&self.to_bytes()?))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Fresh UUIDv4 for a [`Change::id`].
pub fn new_change_id() -> Result<String> {
    let mut b = kapi_crypto::random_bytes::<16>().map_err(|_| Error::Seal)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// Sources whose ownership may move to another device (everything except
/// `activitywatch`, which is per device).
pub fn is_transferable(source: &str) -> bool {
    TRANSFERABLE_SOURCES.contains(&source)
}
