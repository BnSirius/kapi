//! Helpers shared by the source implementations.
use crate::error::{PollError, PollResult, SourceError};
use kapi_model::{json_text, Event, Utc};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};

/// A response that fails validation. The reference raises a bare `ValueError`/`KeyError`/
/// `TypeError`; the only public effect is the source's `*_invalid_response` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// What a source's response parser can fail with: malformed data, or a content-free
/// provider-declared failure (Last.fm `error` envelope).
#[derive(Debug)]
pub enum Parse {
    Invalid,
    Source(SourceError),
}
impl From<Invalid> for Parse {
    fn from(_: Invalid) -> Self {
        Self::Invalid
    }
}

impl From<Invalid> for PollError {
    fn from(_: Invalid) -> Self {
        PollError::Other("invalid".into())
    }
}

pub type Check<T> = Result<T, Invalid>;

/// `Option` → [`Invalid`].
pub trait Need<T> {
    fn need(self) -> Check<T>;
}
impl<T> Need<T> for Option<T> {
    fn need(self) -> Check<T> {
        self.ok_or(Invalid)
    }
}

/// Floor seconds since the epoch (`int(dt.timestamp())` for the dates sources handle).
pub fn unix_seconds(at: Utc) -> i64 {
    at.micros().div_euclid(1_000_000)
}

/// `datetime.fromtimestamp(seconds, UTC)`; out-of-range values are [`Invalid`].
pub fn from_unix(seconds: i64) -> Check<Utc> {
    Utc::from_unix_seconds(seconds).need()
}

pub fn text_of(value: &Value) -> Option<&str> {
    value.as_str()
}

/// Settings-table JSON state under `key`.
pub fn load_state(db: &Database, key: &str) -> kapi_store::Result<Option<Value>> {
    db.read(|c| c.setting_json(key))
}
pub fn save_state(db: &Database, key: &str, state: &Value) -> kapi_store::Result<()> {
    db.transaction(|c| c.put_setting_json(key, state))
}
pub fn save_state_in(c: &Conn<'_>, key: &str, state: &Value) -> kapi_store::Result<()> {
    c.put_setting_json(key, state)
}

/// `{"collect_since": timestamp(start), "watermark": int(start)}` (music sources).
pub fn initial_state(start: Utc) -> Value {
    json!({"collect_since": start.timestamp(), "watermark": unix_seconds(start)})
}

pub fn state_int(map: &Map<String, Value>, key: &str) -> Result<i64, PollError> {
    map.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| PollError::Other(format!("state.{key}")))
}

pub fn state_time(map: &Map<String, Value>, key: &str) -> Result<Utc, PollError> {
    map.get(key)
        .and_then(Value::as_str)
        .and_then(|t| Utc::parse(t).ok())
        .ok_or_else(|| PollError::Other(format!("state.{key}")))
}

/// Build a listen [`Event`] through the same validation the model applies. `duration` is how
/// long the listen lasted *as the source reported it* (seconds, `> 0`): such a listen is a
/// `span`; without one it is an instant (no duration is ever invented here, K33).
#[allow(clippy::too_many_arguments)]
pub fn listen_event(
    source: &str,
    device_id: &str,
    dedup_key: &str,
    title: &str,
    artist: &str,
    album: Option<&str>,
    at: Utc,
    duration: Option<i64>,
) -> PollResult<Event> {
    let duration = duration.filter(|d| *d > 0);
    let mut value = json!({
        "kind": if duration.is_some() { "span" } else { "instant" },
        "type": "listen",
        "source": source,
        "device_id": device_id,
        "dedup_key": dedup_key,
        "title": title,
        "subtitle": artist,
        "started_at": at.json(),
        "meta": {"artist": artist, "album": album},
    });
    if let Some(seconds) = duration {
        value["duration_s"] = json!(seconds);
    }
    Ok(Event::from_value(&value)?)
}

/// `hashlib.sha256(json_text(parts).encode()).hexdigest()`.
pub fn stable_key(parts: &Value) -> PollResult<String> {
    use sha2::{Digest, Sha256};
    let text = json_text(parts)?;
    Ok(hex::encode(Sha256::digest(text.as_bytes())))
}

/// Run a closure that returns store errors as [`PollError`] (Locked → Suspended).
pub fn store<T>(result: kapi_store::Result<T>) -> PollResult<T> {
    result.map_err(PollError::from)
}

/// Highest pause-interval id: changes when a pause starts, even if it is resumed again
/// before an in-flight request returns.
pub fn pause_epoch(db: &Database) -> kapi_store::Result<i64> {
    db.read(|c| {
        Ok(c.one(
            "SELECT COALESCE(MAX(id), 0) FROM pause_intervals",
            [],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0))
    })
}
