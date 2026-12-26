//! The media target of a stored event and its content-only cache key (`media_cache.content_id`).
//! Shared by the media jobs (kapi-api) and the Wrapped genres document (reads the cached
//! `genres` of the same key).
use kapi_model::Event;
use serde_json::{json, Value};

/// Content-only identity of a media target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub provider: &'static str,
    pub kind: String,
    pub ids: Vec<i64>,
    pub artist: String,
    pub title: String,
    pub album: String,
}

impl Target {
    pub fn to_value(&self) -> Value {
        json!({
            "provider": self.provider, "kind": self.kind, "ids": self.ids,
            "artist": self.artist, "title": self.title, "album": self.album,
        })
    }
    /// Never trust an event's arbitrary content key: derive it from the content.
    pub fn key(&self) -> String {
        use sha2::{Digest, Sha256};
        if self.kind == "track_length" {
            // K33: the track length cache is keyed by the normalized artist and title alone.
            return crate::track_length::key(&self.artist, &self.title);
        }
        hex::encode(Sha256::digest(
            kapi_model::json_text(&self.to_value())
                .unwrap_or_default()
                .as_bytes(),
        ))
    }
}

pub(crate) fn integer(value: Option<&Value>, minimum: i64, maximum: i64) -> Option<i64> {
    let number = value?.as_i64()?;
    (minimum..=maximum).contains(&number).then_some(number)
}

fn text(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (!kapi_model::py_strip(text).is_empty() && text.chars().count() <= 500)
        .then(|| kapi_model::normalize(text))
}

/// Construct a content-only TMDB target (`movie`, `show`, `season`, or `episode`).
pub fn tmdb_target(kind: &str, ids: Vec<i64>) -> Target {
    Target {
        provider: "tmdb",
        kind: kind.to_owned(),
        ids,
        artist: String::new(),
        title: String::new(),
        album: String::new(),
    }
}

pub fn target_for(event: &Event) -> Option<Target> {
    use kapi_model::{EventType, Source};
    let meta = &event.meta;
    if event.source == Source::Trakt
        && matches!(event.event_type, EventType::Watch | EventType::Rating)
    {
        let kind = meta.get("type").and_then(Value::as_str);
        match kind {
            Some(kind @ ("movie" | "show")) => {
                return integer(meta.get("tmdb_id"), 1, 2_147_483_647)
                    .map(|id| tmdb_target(kind, vec![id]));
            }
            Some(kind @ ("episode" | "season")) => {
                let mut ids = vec![
                    integer(meta.get("show_tmdb_id"), 1, 2_147_483_647)?,
                    integer(meta.get("season"), 0, 10_000)?,
                ];
                if kind == "episode" {
                    ids.push(integer(meta.get("episode"), 0, 100_000)?);
                }
                return Some(tmdb_target(kind, ids));
            }
            _ => {}
        }
    }
    if matches!(
        event.source,
        Source::Lastfm | Source::Listenbrainz | Source::Scrobble | Source::Maloja | Source::Koito
    ) && event.event_type == EventType::Listen
    {
        let album = match meta.get("album") {
            Some(v)
                if v.as_str().is_some_and(|s| !s.is_empty())
                    || !v.is_null() && v.as_str().is_none() && is_truthy(v) =>
            {
                text(Some(v))?
            }
            _ => String::new(),
        };
        let artist_source = match meta.get("artist") {
            Some(v) if is_truthy(v) => Some(v.clone()),
            _ => event.subtitle.clone().map(Value::String),
        };
        return Some(Target {
            provider: "musicbrainz",
            kind: "album_cover".into(),
            ids: Vec::new(),
            artist: text(artist_source.as_ref())?,
            title: if album.is_empty() {
                text(Some(&Value::String(event.title.clone())))?
            } else {
                String::new()
            },
            album,
        });
    }
    if event.event_type == EventType::Game {
        return Some(Target {
            provider: "igdb",
            kind: "game".into(),
            ids: Vec::new(),
            artist: String::new(),
            title: text(Some(&Value::String(event.title.clone())))?,
            album: String::new(),
        });
    }
    None
}

/// The reference truthiness of a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
