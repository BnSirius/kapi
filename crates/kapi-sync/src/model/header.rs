//! Packet header (SENKRON-PROTOKOL §3.1). All thirteen fields are mandatory.
use super::field::{uint_in, Obj};
use super::{MAX_PLAINTEXT_BYTES, MAX_RECORDS};
use crate::canonical::{cj, parse_timestamp, MAX_SAFE_INT};
use crate::error::{Error, Result};
use serde_json::{json, Value};

pub const PROTOCOL_MAJOR: u64 = 1;
pub const PROTOCOL_MINOR: u64 = 0;
/// The only v1.0 compression value.
pub const COMPRESSION_NONE: &str = "none";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub group_id: String,
    pub device_id: String,
    pub control_revision: u64,
    pub key_epoch: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub record_count: u64,
    /// Canonical `YYYY-MM-DDTHH:MM:SS.ffffffZ`.
    pub created_at: String,
    pub prev_packet_sha256: String,
    pub plaintext_bytes: u64,
}

impl Header {
    /// Cross-field and range rules; `from_value` runs it, `seal` runs it again.
    pub fn validate(&self) -> Result<()> {
        use crate::canonical::{is_sha256_hex, is_uuid};
        if !is_uuid(&self.group_id, None)
            || !is_uuid(&self.device_id, None)
            || !is_sha256_hex(&self.prev_packet_sha256)
        {
            return Err(Error::Schema);
        }
        parse_timestamp(&self.created_at)?;
        for counter in [
            self.control_revision,
            self.key_epoch,
            self.first_seq,
            self.last_seq,
        ] {
            if !(1..=MAX_SAFE_INT).contains(&counter) {
                return Err(Error::Schema);
            }
        }
        if self.last_seq < self.first_seq || self.record_count != self.last_seq - self.first_seq + 1
        {
            return Err(Error::Schema);
        }
        if !(1..=MAX_RECORDS as u64).contains(&self.record_count)
            || !(1..=MAX_PLAINTEXT_BYTES as u64).contains(&self.plaintext_bytes)
        {
            return Err(Error::Limit);
        }
        Ok(())
    }

    pub fn to_value(&self) -> Value {
        json!({
            "protocol_major": PROTOCOL_MAJOR,
            "protocol_minor": PROTOCOL_MINOR,
            "group_id": self.group_id,
            "device_id": self.device_id,
            "control_revision": self.control_revision,
            "key_epoch": self.key_epoch,
            "first_seq": self.first_seq,
            "last_seq": self.last_seq,
            "record_count": self.record_count,
            "created_at": self.created_at,
            "prev_packet_sha256": self.prev_packet_sha256,
            "compression": COMPRESSION_NONE,
            "plaintext_bytes": self.plaintext_bytes,
        })
    }

    /// `H = CJ(header)`.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        cj(&self.to_value())
    }

    /// Strict parse. Order matters for §10.1: the protocol version is judged first
    /// (a future major may have a different shape), then every known field, and
    /// only then leftover keys, which mean `UpgradeRequired`.
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let major = uint_in(o.get("protocol_major")?, 0, MAX_SAFE_INT)?;
        let minor = uint_in(o.get("protocol_minor")?, 0, MAX_SAFE_INT)?;
        if (major, minor) != (PROTOCOL_MAJOR, PROTOCOL_MINOR) {
            return Err(Error::UpgradeRequired);
        }
        let header = Self {
            group_id: o.uuid("group_id", None)?,
            device_id: o.uuid("device_id", None)?,
            control_revision: o.counter("control_revision")?,
            key_epoch: o.counter("key_epoch")?,
            first_seq: o.counter("first_seq")?,
            last_seq: o.counter("last_seq")?,
            record_count: o.counter("record_count")?,
            created_at: {
                let text = o.str("created_at", 1, 64)?;
                parse_timestamp(text)?;
                text.to_owned()
            },
            prev_packet_sha256: o.sha256("prev_packet_sha256")?,
            plaintext_bytes: o.counter("plaintext_bytes")?,
        };
        if o.str("compression", 1, 32)? != COMPRESSION_NONE {
            return Err(Error::Schema);
        }
        o.finish(Error::UpgradeRequired)?;
        header.validate()?;
        Ok(header)
    }
}
