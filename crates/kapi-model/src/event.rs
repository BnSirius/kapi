//! `Event` and `UsageHour`.
use crate::text::{collapse_spaces, py_len, py_strip};
use crate::{validate_json_object, ModelError, Result, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(Source {
    Lastfm => "lastfm",
    Listenbrainz => "listenbrainz",
    Scrobble => "scrobble",
    GameScrobble => "game_scrobble",
    Maloja => "maloja",
    Koito => "koito",
    Trakt => "trakt",
    Jellyfin => "jellyfin",
    Hardcover => "hardcover",
    Steam => "steam",
    Heroic => "heroic",
    Lutris => "lutris",
    Retroachievements => "retroachievements",
    Activitywatch => "activitywatch",
    Superproductivity => "superproductivity",
    ImportSpotify => "import_spotify",
    ImportGoodreads => "import_goodreads",
    ImportStorygraph => "import_storygraph",
    ImportLetterboxd => "import_letterboxd",
    ImportBackloggd => "import_backloggd",
    ImportHltb => "import_hltb",
    Ingest => "ingest",
    Demo => "demo",
});
string_enum!(EventType {
    Listen => "listen",
    Watch => "watch",
    Read => "read",
    Game => "game",
    Achievement => "achievement",
    Rating => "rating",
    Work => "work",
    Custom => "custom",
});
string_enum!(EventKind { Span => "span", Instant => "instant" });
string_enum!(UsageKind { App => "app", Domain => "domain" });

pub(crate) fn title(value: &str, max: usize) -> Result<String> {
    let stripped = py_strip(value);
    if stripped.is_empty() || py_len(stripped) > max {
        return Err(ModelError::new("Geçersiz metin"));
    }
    Ok(stripped.to_owned())
}

pub(crate) fn optional_text(value: Option<String>) -> Result<Option<String>> {
    match value {
        Some(text) if py_len(&text) > 500 => Err(ModelError::new("Geçersiz metin")),
        other => Ok(other),
    }
}

pub(crate) fn strict_int(value: Option<&Value>) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| ModelError::new("Geçersiz tamsayı")),
        Some(_) => Err(ModelError::new("Geçersiz tamsayı")),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawEvent")]
pub struct Event {
    pub id: String,
    pub kind: EventKind,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub source: Source,
    pub device_id: String,
    pub dedup_key: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub started_at: Utc,
    pub duration_s: Option<i64>,
    pub meta: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEvent {
    id: Option<String>,
    kind: EventKind,
    #[serde(rename = "type")]
    event_type: EventType,
    source: Source,
    device_id: String,
    dedup_key: String,
    title: String,
    #[serde(default)]
    subtitle: Option<String>,
    started_at: Utc,
    #[serde(default)]
    duration_s: Option<Value>,
    #[serde(default)]
    meta: Option<Value>,
}

impl TryFrom<RawEvent> for Event {
    type Error = ModelError;
    fn try_from(raw: RawEvent) -> Result<Event> {
        let id = match raw.id {
            Some(id) => id,
            None => {
                kapi_crypto::ids::new_id().map_err(|_| ModelError::new("Kimlik üretilemedi"))?
            }
        };
        let device_id = title(&raw.device_id, usize::MAX)?;
        if py_len(&raw.dedup_key) > 512 {
            return Err(ModelError::new("Geçersiz metin"));
        }
        let title_text = title(&raw.title, 500)?;
        let subtitle = optional_text(raw.subtitle)?;
        let duration_s = strict_int(raw.duration_s.as_ref())?;
        if duration_s.is_some_and(|d| d < 0) {
            return Err(ModelError::new("Geçersiz süre"));
        }
        let meta = match raw.meta {
            None => Map::new(),
            Some(value @ Value::Object(_)) => {
                validate_json_object(&value)?;
                match value {
                    Value::Object(map) => map,
                    _ => unreachable!(),
                }
            }
            Some(_) => return Err(ModelError::new("meta yalnız JSON değerleri içermeli")),
        };
        let event = Event {
            id,
            kind: raw.kind,
            event_type: raw.event_type,
            source: raw.source,
            device_id,
            dedup_key: raw.dedup_key,
            title: title_text,
            subtitle,
            started_at: raw.started_at,
            duration_s,
            meta,
        };
        event.validate()?;
        Ok(event)
    }
}

impl Event {
    fn validate(&self) -> Result<()> {
        if self.event_type == EventType::Work {
            return Err(ModelError::new(
                "Çalışma verisi günlük snapshot olarak saklanmalı",
            ));
        }
        let prefix = format!("{}:", self.source);
        let rest = self.dedup_key.strip_prefix(&prefix);
        if rest.is_none_or(|rest| py_strip(rest).is_empty()) {
            return Err(ModelError::new(
                "dedup_key kaynak önekiyle başlamalı ve bir kayıt anahtarı içermeli",
            ));
        }
        match (self.kind, self.duration_s) {
            (EventKind::Span, None) => {
                return Err(ModelError::new("aralık olayında duration_s zorunlu"))
            }
            (EventKind::Instant, Some(_)) => {
                return Err(ModelError::new("an olayında duration_s boş olmalı"))
            }
            _ => {}
        }
        match self.event_type {
            EventType::Achievement | EventType::Rating if self.kind != EventKind::Instant => {
                Err(ModelError::new("olay türü an gerektiriyor"))
            }
            _ => Ok(()),
        }
    }

    /// Validate a `model_validate` style JSON object.
    pub fn from_value(value: &Value) -> Result<Event> {
        Event::deserialize(value).map_err(|e| ModelError::new(e.to_string()))
    }

    /// `model_dump(mode="json")`.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// `started_at + duration_s`; `Err` when the end leaves the datetime range.
    pub fn ended_at(&self) -> Result<Option<Utc>> {
        match self.duration_s {
            None => Ok(None),
            Some(seconds) => self
                .started_at
                .checked_add_seconds(seconds)
                .map(Some)
                .ok_or_else(|| ModelError::new("Geçersiz olay zamanı")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawUsage")]
pub struct UsageHour {
    pub hour: Utc,
    pub kind: UsageKind,
    pub name: String,
    pub seconds: i64,
    pub device_id: String,
    pub source: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUsage {
    hour: Utc,
    kind: UsageKind,
    name: String,
    seconds: i64,
    device_id: String,
    #[serde(default)]
    source: Option<Source>,
}

impl TryFrom<RawUsage> for UsageHour {
    type Error = ModelError;
    fn try_from(raw: RawUsage) -> Result<UsageHour> {
        if !raw.hour.is_whole_hour() {
            return Err(ModelError::new("hour tam saat olmalı"));
        }
        // NFKC then whitespace collapse, *before* the length constraints.
        let nfkc = crate::text::nfkc(&raw.name);
        let name = collapse_spaces(&nfkc);
        if name.is_empty() || py_len(&name) > 255 {
            return Err(ModelError::new("Geçersiz uygulama adı"));
        }
        if !(0..=3600).contains(&raw.seconds) {
            return Err(ModelError::new("Geçersiz süre"));
        }
        if raw.source.is_some_and(|s| s != Source::Activitywatch) {
            return Err(ModelError::new("Geçersiz kaynak"));
        }
        Ok(UsageHour {
            hour: raw.hour,
            kind: raw.kind,
            name,
            seconds: raw.seconds,
            device_id: title(&raw.device_id, usize::MAX)?,
            source: Source::Activitywatch,
        })
    }
}

impl UsageHour {
    pub fn from_value(value: &Value) -> Result<UsageHour> {
        UsageHour::deserialize(value).map_err(|e| ModelError::new(e.to_string()))
    }
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// Canonical `(hour, kind, normalized name, device)` identity.
    pub fn key(&self) -> (String, &'static str, String, String) {
        (
            self.hour.timestamp(),
            self.kind.as_str(),
            crate::normalize(&self.name),
            self.device_id.clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({"id": "e1", "kind": "span", "type": "listen", "source": "lastfm",
            "device_id": "d", "dedup_key": "lastfm:1", "title": " T ", "subtitle": null,
            "started_at": "2026-11-15T12:30:00Z", "duration_s": 30, "meta": {"a": 1}})
    }

    #[test]
    fn round_trips_like_model_dump() {
        let event = Event::from_value(&base()).unwrap();
        assert_eq!(event.title, "T");
        let dumped = event.to_value();
        assert_eq!(dumped["started_at"], "2026-11-15T12:30:00Z");
        assert_eq!(dumped["subtitle"], Value::Null);
        assert_eq!(Event::from_value(&dumped).unwrap(), event);
    }

    #[test]
    fn contract_violations_are_rejected() {
        let cases = [
            ("type", json!("work")),
            ("dedup_key", json!("steam:1")),
            ("dedup_key", json!("lastfm:   ")),
            ("duration_s", json!(null)),
            ("duration_s", json!(1.5)),
            ("duration_s", json!(true)),
            ("duration_s", json!(-1)),
            ("started_at", json!("2026-11-15T12:30:00")),
            ("kind", json!("moment")),
        ];
        for (key, value) in cases {
            let mut input = base();
            input[key] = value;
            assert!(Event::from_value(&input).is_err(), "{key}");
        }
        let mut input = base();
        input["extra"] = json!(1);
        assert!(Event::from_value(&input).is_err());
    }

    #[test]
    fn usage_name_is_display_normalized() {
        let usage = UsageHour::from_value(&json!({"hour": "2026-11-15T12:00:00Z", "kind": "app",
            "name": "  Ｄeneme   İstasyonu ", "seconds": 5, "device_id": "d"}))
        .unwrap();
        assert_eq!(usage.name, "Deneme İstasyonu");
        assert!(
            UsageHour::from_value(&json!({"hour": "2026-11-15T12:30:00Z", "kind": "app",
            "name": "x", "seconds": 5, "device_id": "d"}))
            .is_err()
        );
    }
}
