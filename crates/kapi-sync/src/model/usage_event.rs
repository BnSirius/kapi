//! `event.put` (§4.1) and `usage.replace` (§4.2).
use super::field::{uint_in, Obj};
use super::{MAX_META_BYTES, USAGE_MAX_ROWS, USAGE_MAX_ROWS_BYTES, USAGE_MAX_SECONDS};
use crate::canonical::{cj, is_uuid, parse_timestamp};
use crate::error::{Error, Result};
use kapi_model::{normalize, Event, UsageHour, UsageKind};
use serde_json::{json, Map, Value};

/// Sources that may emit `event.put`, with their allowed `meta` keys (§4.1 table).
/// activitywatch/superproductivity never produce events; `demo` is not synced.
pub const EVENT_SOURCES: [(&str, &[&str]); 12] = [
    ("scrobble", &["artist", "album"]),
    (
        "game_scrobble",
        &[
            "game",
            "platform",
            "external_id",
            "client",
            "estimated",
            "timing",
        ],
    ),
    ("lastfm", &["artist", "album"]),
    ("listenbrainz", &["artist", "album"]),
    ("maloja", &["artist", "album"]),
    ("koito", &["artist", "album"]),
    (
        "trakt",
        &[
            "type",
            "trakt_id",
            "tmdb_id",
            "show",
            "show_trakt_id",
            "show_tmdb_id",
            "season",
            "episode",
            "watched_at",
            "rating",
            "duration_basis",
            "runtime_s",
        ],
    ),
    (
        "steam",
        &[
            "appid",
            "achievement_id",
            "game",
            "timing",
            "estimated",
            "observed_from",
            "observed_until",
            "playtime_before_minutes",
            "playtime_after_minutes",
            "offline_or_deck_possible",
            "icon_hash",
            "playtime_2weeks_minutes",
        ],
    ),
    (
        "heroic",
        &[
            "app_name",
            "platform",
            "timing",
            "estimated",
            "observed_from",
            "observed_until",
            "playtime_before_minutes",
            "playtime_after_minutes",
        ],
    ),
    (
        "lutris",
        &[
            "lutris_id",
            "slug",
            "runner",
            "timing",
            "estimated",
            "observed_from",
            "observed_until",
            "playtime_before_seconds",
            "playtime_after_seconds",
        ],
    ),
    (
        "retroachievements",
        &[
            "ra_game_id",
            "console",
            "num_achieved",
            "num_possible",
            "game",
            "achievement_id",
            "points",
            "hardcore",
        ],
    ),
    (
        "hardcover",
        &[
            // §4.4 book_read fields without `title`, then the extra event-only keys.
            "hardcover_user_id",
            "hardcover_user_book_id",
            "hardcover_book_id",
            "hardcover_read_id",
            "source_finished_at",
            "source_finished_at_precision",
            "time_precision",
            "timestamp_basis",
            "source_timezone",
            "source_title",
            "source_completion_current",
            "timeline_time_stale",
        ],
    ),
];

const EVENT_KEYS: [&str; 11] = [
    "id",
    "kind",
    "type",
    "source",
    "device_id",
    "dedup_key",
    "title",
    "subtitle",
    "started_at",
    "duration_s",
    "meta",
];

#[derive(Debug, Clone, PartialEq)]
pub struct EventPut {
    pub event: Event,
}

impl EventPut {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let raw = o.get("event")?;
        o.finish(Error::Schema)?;
        // Every key is present (nullable ones may be null); the model would
        // otherwise default an absent id/subtitle/duration/meta.
        let mut e = Obj::new(raw)?;
        for key in EVENT_KEYS {
            e.get(key)?;
        }
        e.finish(Error::Schema)?;
        let id = raw["id"].as_str().ok_or(Error::Schema)?;
        let device_id = raw["device_id"].as_str().ok_or(Error::Schema)?;
        if !is_uuid(id, Some(7)) || !is_uuid(device_id, None) {
            return Err(Error::Schema);
        }
        let started = raw["started_at"].as_str().ok_or(Error::Schema)?;
        parse_timestamp(started)?;
        let event = Event::from_value(raw).map_err(|_| Error::Schema)?;
        // Normalized form only: the received text is what gets signed and hashed.
        if raw["title"].as_str() != Some(event.title.as_str())
            || raw["subtitle"].as_str() != event.subtitle.as_deref()
        {
            return Err(Error::Schema);
        }
        let allowed = EVENT_SOURCES
            .iter()
            .find(|(name, _)| *name == event.source.as_str())
            .map(|(_, keys)| *keys)
            .ok_or(Error::Schema)?;
        if event.meta.len() > allowed.len()
            || event
                .meta
                .iter()
                .any(|(k, v)| !allowed.contains(&k.as_str()) || v.is_array() || v.is_object())
        {
            return Err(Error::Schema);
        }
        if cj(&Value::Object(event.meta.clone()))?.len() > MAX_META_BYTES {
            return Err(Error::Limit);
        }
        Ok(Self { event })
    }

    pub fn to_value(&self) -> Value {
        let mut event = self.event.to_value();
        // Wire dates always carry microseconds (§3.1); the model's own spelling drops
        // a zero fraction.
        event["started_at"] = Value::String(self.event.started_at.timestamp());
        json!({ "event": event })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub name: String,
    pub seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReplace {
    /// Canonical whole UTC hour.
    pub hour: String,
    pub kind: UsageKind,
    pub device_id: String,
    /// Display-normalized names, strictly ascending by `normalize(name)`.
    pub rows: Vec<UsageRow>,
}

impl UsageReplace {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut o = Obj::new(value)?;
        let hour = o.str("hour", 1, 64)?.to_owned();
        if !parse_timestamp(&hour)?.is_whole_hour() {
            return Err(Error::Schema);
        }
        let kind = UsageKind::parse(o.str("kind", 1, 16)?).ok_or(Error::Schema)?;
        let device_id = o.uuid("device_id", None)?;
        let raw_rows = o.get("rows")?.as_array().ok_or(Error::Schema)?;
        o.finish(Error::Schema)?;
        if raw_rows.len() > USAGE_MAX_ROWS {
            return Err(Error::Limit);
        }
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in raw_rows {
            let mut r = Obj::new(raw)?;
            let name = r.str("name", 1, 255)?;
            let seconds = uint_in(r.get("seconds")?, 0, USAGE_MAX_SECONDS)?;
            r.finish(Error::Schema)?;
            // The name must already be in the model's display-normalized form.
            let probe = json!({"hour": hour, "kind": kind.as_str(), "name": name,
                "seconds": seconds, "device_id": device_id});
            let normalized = UsageHour::from_value(&probe).map_err(|_| Error::Schema)?;
            if normalized.name != name {
                return Err(Error::Schema);
            }
            rows.push(UsageRow {
                name: name.to_owned(),
                seconds,
            });
        }
        let keys: Vec<String> = rows.iter().map(|r| normalize(&r.name)).collect();
        if keys.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Error::Schema);
        }
        if rows.iter().map(|r| r.seconds).sum::<u64>() > USAGE_MAX_SECONDS {
            return Err(Error::Schema);
        }
        let usage = Self {
            hour,
            kind,
            device_id,
            rows,
        };
        if cj(&usage.rows_value())?.len() > USAGE_MAX_ROWS_BYTES {
            return Err(Error::Limit);
        }
        Ok(usage)
    }

    fn rows_value(&self) -> Value {
        Value::Array(
            self.rows
                .iter()
                .map(|r| json!({"name": r.name, "seconds": r.seconds}))
                .collect(),
        )
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("hour".into(), self.hour.clone().into());
        map.insert("kind".into(), self.kind.as_str().into());
        map.insert("device_id".into(), self.device_id.clone().into());
        map.insert("rows".into(), self.rows_value());
        Value::Object(map)
    }
}
