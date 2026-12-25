//! `handoff.chunk` and `source.handoff` (§4.6, the 5.2 interface).
//!
//! Closed, secret-free contract. Wire bodies have an exact field set; the cursor
//! travels as base64url pieces of `CJ(cursor)` and is validated, after hash and size
//! checks, against a per-source allowlist ([`validate_cursor`]). Nothing here ever
//! copies a rejected value into an error: errors are fixed codes.
use super::field::Obj;
use super::{HANDOFF_MAX_BYTES, HANDOFF_MAX_PARTS, HANDOFF_PART_BYTES};
use crate::canonical::{
    cj, decode_b64url, encode_b64url, is_sha256_hex, parse_strict, parse_timestamp,
};
use crate::error::{Error, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;

/// Sources whose ownership can be handed off (`kapi-store` `TRANSFERABLE`).
pub const TRANSFERABLE_SOURCES: [&str; 11] = [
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
    "game_scrobble",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorRef {
    pub part_count: u64,
    pub total_bytes: u64,
    /// SHA-256 of the reassembled raw cursor bytes.
    pub sha256: String,
}

impl CursorRef {
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let cursor = Self {
            part_count: o.uint("part_count", 1, HANDOFF_MAX_PARTS)?,
            total_bytes: o.uint("total_bytes", 1, HANDOFF_MAX_BYTES)?,
            sha256: o.sha256("sha256")?,
        };
        o.finish(Error::Schema)?;
        let capacity = cursor.part_count * HANDOFF_PART_BYTES as u64;
        if cursor.total_bytes > capacity || cursor.total_bytes < cursor.part_count {
            return Err(Error::Schema);
        }
        Ok(cursor)
    }
    fn to_value(&self) -> Value {
        json!({"part_count": self.part_count, "total_bytes": self.total_bytes,
            "sha256": self.sha256})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHandoff {
    pub handoff_id: String,
    pub source_id: String,
    pub from_device_id: String,
    pub to_device_id: String,
    pub from_generation: u64,
    /// Always `from_generation + 1`.
    pub to_generation: u64,
    /// The `seq` of this very record (the old owner's last in that generation).
    pub final_seq: u64,
    pub cursor_ref: CursorRef,
}

/// Wire value of `cursor_version`; only `1` exists.
pub const CURSOR_VERSION: u64 = 1;

impl SourceHandoff {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let handoff = Self {
            handoff_id: o.uuid("handoff_id", Some(4))?,
            source_id: o.uuid("source_id", Some(4))?,
            from_device_id: o.uuid("from_device_id", None)?,
            to_device_id: o.uuid("to_device_id", None)?,
            from_generation: o.counter("from_generation")?,
            to_generation: o.counter("to_generation")?,
            final_seq: o.counter("final_seq")?,
            cursor_ref: {
                if o.uint("cursor_version", 0, crate::canonical::MAX_SAFE_INT)? != CURSOR_VERSION {
                    return Err(Error::Schema);
                }
                CursorRef::from_value(o.get("cursor_ref")?)?
            },
        };
        // Closed allowlist: any other key (a token, URL, settings dump...) is rejected
        // without being named or echoed.
        o.finish(Error::Schema)?;
        if handoff.to_generation != handoff.from_generation + 1
            || handoff.from_device_id == handoff.to_device_id
        {
            return Err(Error::Schema);
        }
        Ok(handoff)
    }
    pub fn to_value(&self) -> Value {
        json!({
            "handoff_id": self.handoff_id,
            "source_id": self.source_id,
            "from_device_id": self.from_device_id,
            "to_device_id": self.to_device_id,
            "from_generation": self.from_generation,
            "to_generation": self.to_generation,
            "final_seq": self.final_seq,
            "cursor_version": CURSOR_VERSION,
            "cursor_ref": self.cursor_ref.to_value(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HandoffChunk {
    pub handoff_id: String,
    pub part_index: u64,
    pub part_count: u64,
    /// Decoded raw bytes of this part (at most 32 KiB).
    pub data: Vec<u8>,
    pub part_sha256: String,
}

impl fmt::Debug for HandoffChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffChunk")
            .field("part_index", &self.part_index)
            .field("part_count", &self.part_count)
            .field("data_len", &self.data.len())
            .finish_non_exhaustive()
    }
}

impl HandoffChunk {
    /// Build a chunk from raw cursor bytes, computing the part hash.
    pub fn new(handoff_id: &str, part_index: u64, part_count: u64, data: &[u8]) -> Self {
        Self {
            handoff_id: handoff_id.to_owned(),
            part_index,
            part_count,
            data: data.to_vec(),
            part_sha256: hex::encode(Sha256::digest(data)),
        }
    }

    /// Split `CJ(cursor)` bytes into chunks plus the matching final-record reference.
    pub fn split(handoff_id: &str, cursor_bytes: &[u8]) -> Result<(Vec<Self>, CursorRef)> {
        let parts: Vec<&[u8]> = cursor_bytes.chunks(HANDOFF_PART_BYTES).collect();
        if parts.is_empty() || parts.len() as u64 > HANDOFF_MAX_PARTS {
            return Err(Error::Limit);
        }
        if cursor_bytes.len() as u64 > HANDOFF_MAX_BYTES {
            return Err(Error::Limit);
        }
        let count = parts.len() as u64;
        let chunks = parts
            .iter()
            .enumerate()
            .map(|(i, part)| Self::new(handoff_id, i as u64, count, part))
            .collect();
        let reference = CursorRef {
            part_count: count,
            total_bytes: cursor_bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(cursor_bytes)),
        };
        Ok((chunks, reference))
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let handoff_id = o.uuid("handoff_id", Some(4))?;
        let part_count = o.uint("part_count", 1, HANDOFF_MAX_PARTS)?;
        let part_index = o.uint("part_index", 0, HANDOFF_MAX_PARTS - 1)?;
        let encoded = o.str("data", 1, HANDOFF_PART_BYTES.div_ceil(3) * 4)?;
        let part_sha256 = o.sha256("part_sha256")?;
        o.finish(Error::Schema)?;
        let data = decode_b64url(encoded).ok_or(Error::Schema)?;
        if part_index >= part_count
            || data.is_empty()
            || data.len() > HANDOFF_PART_BYTES
            || hex::encode(Sha256::digest(&data)) != part_sha256
        {
            return Err(Error::Schema);
        }
        Ok(Self {
            handoff_id,
            part_index,
            part_count,
            data,
            part_sha256,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({
            "handoff_id": self.handoff_id,
            "part_index": self.part_index,
            "part_count": self.part_count,
            "data": encode_b64url(&self.data),
            "part_sha256": self.part_sha256,
        })
    }
}

/// Reassemble and validate a cursor: part order, per-part and total hash, size, strict
/// canonical JSON, then the per-source allowlist. `chunks` must be ordered by index.
pub fn assemble_cursor(
    source: &str,
    handoff: &SourceHandoff,
    chunks: &[HandoffChunk],
) -> Result<Value> {
    let reference = &handoff.cursor_ref;
    if chunks.len() as u64 != reference.part_count {
        return Err(Error::Handoff);
    }
    let mut raw = Vec::with_capacity(reference.total_bytes as usize);
    for (index, chunk) in chunks.iter().enumerate() {
        if chunk.part_index != index as u64
            || chunk.part_count != reference.part_count
            || chunk.handoff_id != handoff.handoff_id
        {
            return Err(Error::Handoff);
        }
        raw.extend_from_slice(&chunk.data);
        if raw.len() as u64 > HANDOFF_MAX_BYTES {
            return Err(Error::Handoff);
        }
    }
    if raw.len() as u64 != reference.total_bytes
        || hex::encode(Sha256::digest(&raw)) != reference.sha256
        || !is_sha256_hex(&reference.sha256)
    {
        return Err(Error::Handoff);
    }
    let cursor = parse_strict(&raw, HANDOFF_MAX_BYTES as usize).map_err(|_| Error::Handoff)?;
    if cj(&cursor).map_err(|_| Error::Handoff)? != raw {
        return Err(Error::Handoff);
    }
    validate_cursor(source, &cursor)?;
    Ok(cursor)
}

fn ts(value: &Value) -> Result<()> {
    parse_timestamp(value.as_str().ok_or(Error::Handoff)?).map_err(|_| Error::Handoff)?;
    Ok(())
}
/// `uint` of `validate_checkpoint`: `0..=2^53` (it allows the bound itself).
fn uint(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|n| *n <= 1 << 53)
        .ok_or(Error::Handoff)
}
fn account(value: &Value) -> Result<()> {
    if value.as_str().is_some_and(is_sha256_hex) {
        Ok(())
    } else {
        Err(Error::Handoff)
    }
}

/// Closed per-source cursor allowlist of §4.6. Every field is optional ("carried when
/// the provider has it"); any other key, a wrong type or a bool-as-int is rejected.
pub fn validate_cursor(source: &str, cursor: &Value) -> Result<()> {
    if !TRANSFERABLE_SOURCES.contains(&source) {
        return Err(Error::Handoff);
    }
    let map = cursor.as_object().ok_or(Error::Handoff)?;
    let allowed: &[&str] = match source {
        "lastfm" | "listenbrainz" => &["collect_since", "watermark", "account"],
        "maloja" | "koito" => &["collect_since", "watermark"],
        "trakt" => &["since", "collect_since"],
        "hardcover" => &["user_id"],
        "steam" | "retroachievements" => &["account", "games"],
        _ => &[],
    };
    if map.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Error::Handoff);
    }
    for (key, value) in map {
        match key.as_str() {
            "collect_since" | "since" => ts(value)?,
            "watermark" | "user_id" => {
                uint(value)?;
            }
            "account" => account(value)?,
            "games" => {
                let games = value.as_array().ok_or(Error::Handoff)?;
                if games.len() > 20_000 {
                    return Err(Error::Handoff);
                }
                let mut seen = HashSet::new();
                for game in games {
                    let game = game.as_object().ok_or(Error::Handoff)?;
                    if game.len() != 3 {
                        return Err(Error::Handoff);
                    }
                    if source == "retroachievements" {
                        let game_id = uint(game.get("game_id").ok_or(Error::Handoff)?)?;
                        ts(game.get("last_played").ok_or(Error::Handoff)?)?;
                        uint(game.get("num_achieved").ok_or(Error::Handoff)?)?;
                        if game_id == 0 || !seen.insert(game_id) {
                            return Err(Error::Handoff);
                        }
                    } else {
                        let appid = uint(game.get("appid").ok_or(Error::Handoff)?)?;
                        uint(game.get("total").ok_or(Error::Handoff)?)?;
                        ts(game.get("observed_at").ok_or(Error::Handoff)?)?;
                        if !seen.insert(appid) {
                            return Err(Error::Handoff);
                        }
                    }
                }
            }
            _ => return Err(Error::Handoff),
        }
    }
    Ok(())
}
