//! `tombstone` and `purge` (§4.5), `device.rename` and `redacted` (§4.7), `device.leave` (§4.8),
//! `follow.set` (§4.10), `review.set` (§4.11).
use super::field::{text_in, uint_in, Obj};
use super::source_snapshot::SNAPSHOT_KINDS;
use crate::canonical::{is_uuid, parse_timestamp};
use crate::error::{Error, Result};
use kapi_model::{nfkc, normalize, py_len, py_strip, valid_day, UsageKind};
use serde_json::{json, Value};

/// Reference to a root-signed control change (`{control_revision, change_id}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    pub control_revision: u64,
    pub change_id: String,
}
impl Authorization {
    fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let auth = Self {
            control_revision: o.counter("control_revision")?,
            change_id: o.uuid("change_id", Some(4))?,
        };
        o.finish(Error::Schema)?;
        Ok(auth)
    }
    fn to_value(&self) -> Value {
        json!({"control_revision": self.control_revision, "change_id": self.change_id})
    }
}

/// Exact-key deletion targets; no SQL, regex or free-form query exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// By `dedup_key`, never by an event alias id.
    Event {
        dedup_key: String,
    },
    Usage {
        device_id: String,
        hour: String,
        kind: UsageKind,
        name_key: String,
    },
    Snapshot {
        kind: String,
        key: String,
    },
    SpTask {
        task_id: String,
    },
    SpDay {
        task_id: String,
        day: String,
    },
}

impl Target {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let target = match o.str("entity", 1, 16)? {
            "event" => Self::Event {
                dedup_key: o.str("dedup_key", 1, 512)?.to_owned(),
            },
            "usage" => {
                let device_id = o.uuid("device_id", None)?;
                let hour = o.str("hour", 1, 64)?.to_owned();
                if !parse_timestamp(&hour)?.is_whole_hour() {
                    return Err(Error::Schema);
                }
                let kind = UsageKind::parse(o.str("kind", 1, 16)?).ok_or(Error::Schema)?;
                let name_key = o.str("name_key", 1, 255)?.to_owned();
                if normalize(&name_key) != name_key {
                    return Err(Error::Schema);
                }
                Self::Usage {
                    device_id,
                    hour,
                    kind,
                    name_key,
                }
            }
            "snapshot" => {
                let kind = o.str("kind", 1, 32)?.to_owned();
                if !SNAPSHOT_KINDS.contains(&kind.as_str()) {
                    return Err(Error::Schema);
                }
                Self::Snapshot {
                    kind,
                    key: o.str("key", 1, 256)?.to_owned(),
                }
            }
            "sp_task" => Self::SpTask {
                task_id: o.str("task_id", 1, 128)?.to_owned(),
            },
            "sp_day" => {
                let task_id = o.str("task_id", 1, 128)?.to_owned();
                let day = o.str("day", 10, 10)?.to_owned();
                valid_day(&day).map_err(|_| Error::Schema)?;
                Self::SpDay { task_id, day }
            }
            _ => return Err(Error::Schema),
        };
        o.finish(Error::Schema)?;
        Ok(target)
    }
    pub fn to_value(&self) -> Value {
        match self {
            Self::Event { dedup_key } => json!({"entity": "event", "dedup_key": dedup_key}),
            Self::Usage {
                device_id,
                hour,
                kind,
                name_key,
            } => json!({"entity": "usage", "device_id": device_id, "hour": hour,
                "kind": kind.as_str(), "name_key": name_key}),
            Self::Snapshot { kind, key } => {
                json!({"entity": "snapshot", "kind": kind, "key": key})
            }
            Self::SpTask { task_id } => json!({"entity": "sp_task", "task_id": task_id}),
            Self::SpDay { task_id, day } => {
                json!({"entity": "sp_day", "task_id": task_id, "day": day})
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    pub target: Target,
    /// `None` for the source owner deleting its own data; otherwise the control change.
    pub authorization: Option<Authorization>,
}
impl Tombstone {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let target = Target::from_value(o.get("target")?)?;
        let authorization = o
            .nullable("authorization")?
            .map(Authorization::from_value)
            .transpose()?;
        o.finish(Error::Schema)?;
        Ok(Self {
            target,
            authorization,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({
            "target": self.target.to_value(),
            "authorization": self.authorization.as_ref().map(Authorization::to_value),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeScope {
    pub source_id: String,
    pub device_id: Option<String>,
    /// Half-open interval `[from, to)`; `None` is unbounded.
    pub from: Option<String>,
    pub to: Option<String>,
}

/// One writer's last acceptable sequence for the old epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorEntry {
    pub device_id: String,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Purge {
    pub purge_id: String,
    pub scope: PurgeScope,
    pub new_data_epoch: u64,
    /// Sorted by `device_id`, unique, at most 16 entries (the group device limit).
    pub cutoff: Vec<VectorEntry>,
    pub authorization: Authorization,
}

const MAX_VECTOR_ENTRIES: usize = 16;

impl PurgeScope {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut s = Obj::new(value)?;
        let source_id = s.uuid("source_id", Some(4))?;
        let device_id = match s.nullable("device_id")? {
            None => None,
            Some(v) => {
                let text = v.as_str().ok_or(Error::Schema)?;
                if !is_uuid(text, None) {
                    return Err(Error::Schema);
                }
                Some(text.to_owned())
            }
        };
        let bound = |v: Option<&Value>| -> Result<Option<String>> {
            match v {
                None => Ok(None),
                Some(v) => {
                    let text = v.as_str().ok_or(Error::Schema)?;
                    parse_timestamp(text)?;
                    Ok(Some(text.to_owned()))
                }
            }
        };
        let from = bound(s.nullable("from")?)?;
        let to = bound(s.nullable("to")?)?;
        s.finish(Error::Schema)?;
        // Fixed-width canonical text compares chronologically.
        if matches!((&from, &to), (Some(f), Some(t)) if f >= t) {
            return Err(Error::Schema);
        }
        Ok(Self {
            source_id,
            device_id,
            from,
            to,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({"source_id": self.source_id, "device_id": self.device_id,
            "from": self.from, "to": self.to})
    }
}

/// Strict `cutoff` vector: sorted by `device_id`, unique, at most 16 entries.
pub fn parse_cutoff(value: &Value) -> Result<Vec<VectorEntry>> {
    let raw_cutoff = value.as_array().ok_or(Error::Schema)?;
    if raw_cutoff.len() > MAX_VECTOR_ENTRIES {
        return Err(Error::Limit);
    }
    let mut cutoff: Vec<VectorEntry> = Vec::with_capacity(raw_cutoff.len());
    for raw in raw_cutoff {
        let mut e = Obj::new(raw)?;
        let entry = VectorEntry {
            device_id: e.uuid("device_id", None)?,
            last_seq: e.counter0("last_seq", crate::canonical::MAX_SAFE_INT)?,
        };
        e.finish(Error::Schema)?;
        cutoff.push(entry);
    }
    if cutoff.windows(2).any(|w| w[0].device_id >= w[1].device_id) {
        return Err(Error::Schema);
    }
    Ok(cutoff)
}
pub fn cutoff_to_value(cutoff: &[VectorEntry]) -> Value {
    Value::Array(
        cutoff
            .iter()
            .map(|e| json!({"device_id": e.device_id, "last_seq": e.last_seq}))
            .collect(),
    )
}

impl Purge {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let purge_id = o.uuid("purge_id", Some(4))?;
        let scope = PurgeScope::from_value(o.get("scope")?)?;
        // Initial data_epoch is 1 and a purge advances it by one.
        let new_data_epoch = o.uint("new_data_epoch", 2, crate::canonical::MAX_SAFE_INT)?;
        let cutoff = parse_cutoff(o.get("cutoff")?)?;
        let authorization = Authorization::from_value(o.get("authorization")?)?;
        o.finish(Error::Schema)?;
        Ok(Self {
            purge_id,
            scope,
            new_data_epoch,
            cutoff,
            authorization,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({
            "purge_id": self.purge_id,
            "scope": self.scope.to_value(),
            "new_data_epoch": self.new_data_epoch,
            "cutoff": cutoff_to_value(&self.cutoff),
            "authorization": self.authorization.to_value(),
        })
    }
}

/// Signer renames itself; the name is already NFKC + trimmed (`validate_name`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRename {
    pub name: String,
}
impl DeviceRename {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let name = text_in(o.get("name")?, 1, 48)?.to_owned();
        o.finish(Error::Schema)?;
        if py_strip(&nfkc(&name)) != name
            || py_len(&name) > 48
            || name
                .chars()
                .any(|c| !(c.is_alphanumeric() || " -_.()".contains(c)))
        {
            return Err(Error::Schema);
        }
        Ok(Self { name })
    }
    pub fn to_value(&self) -> Value {
        json!({"name": self.name})
    }
}

/// Longest display title of a follow (characters); the same bound as the HTTP route.
pub const FOLLOW_TITLE_CHARS: usize = 200;

/// One watch-list change (K35, §4.10): the new state of `(kind, tmdb_id)` on the signer's
/// device. Sourceless; the author is the packet signer. `removed` is a tombstone (a movie
/// that was dropped); `title` is a display fallback and is `null` for `removed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowSet {
    /// `movie` | `show`.
    pub kind: String,
    pub tmdb_id: u64,
    /// `follow` | `mute` | `removed` (a movie is never `mute`).
    pub state: String,
    pub title: Option<String>,
    /// First follow time (kept across repeated follows).
    pub added_at: String,
    /// Time of this change: the last-writer-wins key together with the author.
    pub changed_at: String,
}
impl FollowSet {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = o.str("kind", 1, 8)?.to_owned();
        let tmdb_id = o.uint("tmdb_id", 1, 2_147_483_647)?;
        let state = o.str("state", 1, 8)?.to_owned();
        let title = match o.nullable("title")? {
            None => None,
            Some(v) => Some(text_in(v, 1, FOLLOW_TITLE_CHARS)?.to_owned()),
        };
        let added_at = o.str("added_at", 1, 32)?.to_owned();
        let changed_at = o.str("changed_at", 1, 32)?.to_owned();
        o.finish(Error::Schema)?;
        parse_timestamp(&added_at)?;
        parse_timestamp(&changed_at)?;
        let normalized = title
            .as_deref()
            .is_none_or(|t| t.split_whitespace().collect::<Vec<_>>().join(" ") == t);
        let state_ok = matches!(
            (kind.as_str(), state.as_str()),
            ("show", "follow" | "mute" | "removed") | ("movie", "follow" | "removed")
        );
        if !normalized || !state_ok || (state == "removed" && title.is_some()) {
            return Err(Error::Schema);
        }
        Ok(Self {
            kind,
            tmdb_id,
            state,
            title,
            added_at,
            changed_at,
        })
    }
    pub fn to_value(&self) -> Value {
        json!({"kind": self.kind, "tmdb_id": self.tmdb_id, "state": self.state,
            "title": self.title, "added_at": self.added_at, "changed_at": self.changed_at})
    }
}

/// Review field length bounds (characters); the same bounds as the store and HTTP routes.
pub const REVIEW_ITEM_KEY_CHARS: usize = 128;
pub const REVIEW_TITLE_CHARS: usize = 200;
pub const REVIEW_BODY_CHARS: usize = 8000;

/// One show/movie/game/book review & rating change (§4.11): the full current state of
/// `(kind, item_key)` on the signer's device. Sourceless; the author is the packet signer.
/// `tombstone: true` deletes the review across devices (clearing `title`, `rating`, `body`,
/// `spoiler` and forcing `visibility: "private"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSet {
    /// `show` | `movie` | `game` | `book`.
    pub kind: String,
    /// Canonical item identifier (1..=128 chars, no control chars, no `/` or `\`).
    pub item_key: String,
    /// Display title (1..=200 chars when live, empty on tombstone).
    pub title: String,
    /// Optional 1..=10 rating (`None` on tombstone).
    pub rating: Option<u8>,
    /// Review prose (0..=8000 chars, empty on tombstone).
    pub body: String,
    /// Spoiler warning flag (`false` on tombstone).
    pub spoiler: bool,
    /// `private` | `public` (`private` on tombstone).
    pub visibility: String,
    /// LWW deletion marker.
    pub tombstone: bool,
    /// UTC timestamp the review was created.
    pub created_at: String,
    /// UTC timestamp the review was last edited.
    pub updated_at: String,
    /// UTC timestamp of this change: the last-writer-wins key together with the author.
    pub changed_at: String,
}

fn review_item_key_ok(key: &str) -> bool {
    (1..=REVIEW_ITEM_KEY_CHARS).contains(&key.len())
        && key != "."
        && key != ".."
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':'))
}

fn review_title_ok(title: &str) -> bool {
    let chars = title.chars().count();
    (1..=REVIEW_TITLE_CHARS).contains(&chars)
        && !title.chars().any(char::is_control)
        && title.split_whitespace().collect::<Vec<_>>().join(" ") == title
}

fn review_body_ok(body: &str) -> bool {
    let chars = body.chars().count();
    chars <= REVIEW_BODY_CHARS
        && body.trim() == body
        && !body
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

impl ReviewSet {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let kind = o.str("kind", 1, 8)?.to_owned();
        let item_key = o.str("item_key", 1, REVIEW_ITEM_KEY_CHARS)?.to_owned();
        let title = o.str("title", 0, REVIEW_TITLE_CHARS)?.to_owned();
        let rating = match o.nullable("rating")? {
            None => None,
            Some(v) => Some(uint_in(v, 1, 10)? as u8),
        };
        let body = o.str("body", 0, REVIEW_BODY_CHARS)?.to_owned();
        let spoiler = o.get("spoiler")?.as_bool().ok_or(Error::Schema)?;
        let visibility = o.str("visibility", 1, 8)?.to_owned();
        let tombstone = o.get("tombstone")?.as_bool().ok_or(Error::Schema)?;
        let created_at = o.str("created_at", 1, 32)?.to_owned();
        let updated_at = o.str("updated_at", 1, 32)?.to_owned();
        let changed_at = o.str("changed_at", 1, 32)?.to_owned();
        o.finish(Error::Schema)?;
        parse_timestamp(&created_at)?;
        parse_timestamp(&updated_at)?;
        parse_timestamp(&changed_at)?;
        let kind_ok = matches!(kind.as_str(), "show" | "movie" | "game" | "book");
        let visibility_ok = matches!(visibility.as_str(), "private" | "public");
        if !kind_ok || !visibility_ok || !review_item_key_ok(&item_key) {
            return Err(Error::Schema);
        }
        if tombstone {
            if !title.is_empty()
                || rating.is_some()
                || !body.is_empty()
                || spoiler
                || visibility != "private"
            {
                return Err(Error::Schema);
            }
        } else {
            if !review_title_ok(&title)
                || !review_body_ok(&body)
                || (rating.is_none() && body.is_empty())
            {
                return Err(Error::Schema);
            }
        }
        Ok(Self {
            kind,
            item_key,
            title,
            rating,
            body,
            spoiler,
            visibility,
            tombstone,
            created_at,
            updated_at,
            changed_at,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "kind": self.kind,
            "item_key": self.item_key,
            "title": self.title,
            "rating": self.rating,
            "body": self.body,
            "spoiler": self.spoiler,
            "visibility": self.visibility,
            "tombstone": self.tombstone,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "changed_at": self.changed_at,
        })
    }
}

/// The signer announces that it leaves the group (K6b, §4.8): the LAST record of its chain.
/// The body is empty on purpose: the leaving identity is the packet signer (outer header), so
/// no body field can name another device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLeave;
impl DeviceLeave {
    pub fn from_value(value: &Value) -> Result<Self> {
        Obj::new(value)?.finish(Error::Schema)?;
        Ok(Self)
    }
    pub fn to_value(&self) -> Value {
        json!({})
    }
}

/// An outbox item purged of content; the reserved `seq` is consumed with `{}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted;
impl Redacted {
    pub fn from_value(value: &Value) -> Result<Self> {
        Obj::new(value)?.finish(Error::Schema)?;
        Ok(Self)
    }
    pub fn to_value(&self) -> Value {
        json!({})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_set_accepts_book_kind_and_rejects_unknown_kind() {
        let base = json!({
            "kind": "book",
            "item_key": "hc:42",
            "title": "Dune",
            "rating": 9,
            "body": "Great worldbuilding.",
            "spoiler": false,
            "visibility": "public",
            "tombstone": false,
            "created_at": "2026-11-28T10:00:00.000000Z",
            "updated_at": "2026-11-28T10:00:00.000000Z",
            "changed_at": "2026-11-28T10:00:00.000000Z",
        });
        let parsed = ReviewSet::from_value(&base).expect("book review must parse");
        assert_eq!(parsed.kind, "book");
        assert_eq!(parsed.to_value(), base);

        let mut bad = base.clone();
        bad["kind"] = json!("podcast");
        assert!(ReviewSet::from_value(&bad).is_err());
    }
}
