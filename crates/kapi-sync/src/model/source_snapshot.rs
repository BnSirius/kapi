//! Persistent source snapshots (§4.4): `source_snapshot.put/delete/finish`.
//!
//! Payloads are checked against a closed per-kind allowlist (`trakt/watchlist`,
//! `trakt/progress`, `hardcover/book`, `hardcover/book_read`). Required keys and
//! value types mirror what `kapi-sources` writes today; nothing else (owner, secret,
//! state, settings) can be embedded. Kind names are unique across sources, so the
//! kind alone selects the allowlist.
use super::field::{text_in, uint_in, Obj};
use super::{MAX_META_BYTES, SOURCE_SNAPSHOT_GENERATION_CHARS, SOURCE_SNAPSHOT_KEY_CHARS};
use crate::canonical::{cj, parse_timestamp, MAX_SAFE_INT};
use crate::error::{Error, Result};
use serde_json::{json, Value};

pub const SNAPSHOT_KINDS: [&str; 4] = ["watchlist", "progress", "book", "book_read"];

#[derive(Clone, Copy)]
enum Ty {
    Str,
    Int,
    /// Integer or finite float.
    Num,
    Bool,
    /// Canonical wire timestamp.
    Date,
}
/// `(key, type, required, nullable)`
type Spec = &'static [(&'static str, Ty, bool, bool)];

const WATCHLIST: Spec = &[
    ("title", Ty::Str, true, false),
    ("type", Ty::Str, true, false),
    ("trakt_id", Ty::Int, true, false),
    ("tmdb_id", Ty::Int, false, true),
    ("show", Ty::Str, false, true),
    ("show_trakt_id", Ty::Int, false, true),
    ("show_tmdb_id", Ty::Int, false, true),
    ("season", Ty::Int, false, true),
    ("episode", Ty::Int, false, true),
];
const PROGRESS: Spec = &[
    ("title", Ty::Str, true, false),
    ("show", Ty::Str, true, false),
    ("trakt_id", Ty::Int, true, false),
    ("aired", Ty::Int, true, false),
    ("completed", Ty::Int, true, false),
    ("last_watched_at", Ty::Date, false, false),
];
const BOOK: Spec = &[
    ("title", Ty::Str, true, false),
    ("hardcover_user_id", Ty::Int, true, false),
    ("hardcover_user_book_id", Ty::Int, true, false),
    ("hardcover_book_id", Ty::Int, true, false),
    ("status_id", Ty::Int, true, false),
    ("status", Ty::Str, true, false),
    ("rating", Ty::Num, true, true),
    ("rating_scale", Ty::Int, true, false),
    ("rating_time_known", Ty::Bool, true, false),
    ("source_updated_at", Ty::Date, false, false),
];
const BOOK_READ: Spec = &[
    ("title", Ty::Str, true, false),
    ("hardcover_user_id", Ty::Int, true, false),
    ("hardcover_user_book_id", Ty::Int, true, false),
    ("hardcover_book_id", Ty::Int, true, false),
    ("hardcover_read_id", Ty::Int, true, false),
    ("source_finished_at", Ty::Str, true, true),
    ("source_finished_at_precision", Ty::Int, true, true),
    ("time_precision", Ty::Str, true, false),
];

fn spec(kind: &str) -> Result<Spec> {
    Ok(match kind {
        "watchlist" => WATCHLIST,
        "progress" => PROGRESS,
        "book" => BOOK,
        "book_read" => BOOK_READ,
        _ => return Err(Error::Schema),
    })
}

fn check_payload(kind: &str, payload: &Value) -> Result<()> {
    let spec = spec(kind)?;
    let map = payload.as_object().ok_or(Error::Schema)?;
    if map.keys().any(|k| !spec.iter().any(|(name, ..)| name == k)) {
        return Err(Error::Schema);
    }
    for (name, ty, required, nullable) in spec {
        let Some(value) = map.get(*name) else {
            if *required {
                return Err(Error::Schema);
            }
            continue;
        };
        if value.is_null() {
            if *nullable {
                continue;
            }
            return Err(Error::Schema);
        }
        match ty {
            Ty::Str => {
                text_in(value, 1, 1024)?;
            }
            Ty::Int => {
                uint_in(value, 0, MAX_SAFE_INT)?;
            }
            Ty::Num => {
                if !value.is_number() {
                    return Err(Error::Schema);
                }
            }
            Ty::Bool => {
                value.as_bool().ok_or(Error::Schema)?;
            }
            Ty::Date => {
                parse_timestamp(value.as_str().ok_or(Error::Schema)?)?;
            }
        }
    }
    if cj(payload)?.len() > MAX_META_BYTES {
        return Err(Error::Limit);
    }
    Ok(())
}

fn kind_of<'a>(o: &mut Obj<'a>) -> Result<&'a str> {
    let kind = o.str("kind", 1, 32)?;
    if SNAPSHOT_KINDS.contains(&kind) {
        Ok(kind)
    } else {
        Err(Error::Schema)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceSnapshotPut {
    pub kind: String,
    pub key: String,
    /// Opaque scan identifier chosen by the sender (at most 128 characters).
    pub generation: String,
    pub payload: Value,
}
impl SourceSnapshotPut {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = kind_of(&mut o)?.to_owned();
        let key = o.str("key", 1, SOURCE_SNAPSHOT_KEY_CHARS)?.to_owned();
        let generation = o
            .str("generation", 1, SOURCE_SNAPSHOT_GENERATION_CHARS)?
            .to_owned();
        let payload = o.get("payload")?.clone();
        o.finish(Error::Schema)?;
        check_payload(&kind, &payload)?;
        Ok(Self {
            kind,
            key,
            generation,
            payload,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({"kind": self.kind, "key": self.key, "generation": self.generation,
            "payload": self.payload})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSnapshotDelete {
    pub kind: String,
    pub key: String,
}
impl SourceSnapshotDelete {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = kind_of(&mut o)?.to_owned();
        let key = o.str("key", 1, SOURCE_SNAPSHOT_KEY_CHARS)?.to_owned();
        o.finish(Error::Schema)?;
        Ok(Self { kind, key })
    }
    pub fn to_value(&self) -> Value {
        json!({"kind": self.kind, "key": self.key})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSnapshotFinish {
    pub kind: String,
    pub generation: String,
}
impl SourceSnapshotFinish {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = kind_of(&mut o)?.to_owned();
        let generation = o
            .str("generation", 1, SOURCE_SNAPSHOT_GENERATION_CHARS)?
            .to_owned();
        o.finish(Error::Schema)?;
        Ok(Self { kind, generation })
    }
    pub fn to_value(&self) -> Value {
        json!({"kind": self.kind, "generation": self.generation})
    }
}
