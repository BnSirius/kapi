//! "Now" slot payloads and the assembled `NowState`.
use crate::event::{optional_text, strict_int, title};
use crate::{ModelError, Result, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NowSlot {
    Listening,
    Watching,
    App,
    Game,
}
impl NowSlot {
    pub const ALL: [NowSlot; 4] = [Self::Listening, Self::Watching, Self::App, Self::Game];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Listening => "listening",
            Self::Watching => "watching",
            Self::App => "app",
            Self::Game => "game",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawListening")]
pub struct Listening {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub since: Utc,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawListening {
    title: String,
    artist: String,
    #[serde(default)]
    album: Option<String>,
    since: Utc,
}
impl TryFrom<RawListening> for Listening {
    type Error = ModelError;
    fn try_from(raw: RawListening) -> Result<Self> {
        Ok(Self {
            title: title(&raw.title, 500)?,
            artist: title(&raw.artist, 500)?,
            album: optional_text(raw.album)?,
            since: raw.since,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WatchingType {
    Movie,
    Episode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawWatching")]
pub struct Watching {
    pub title: String,
    pub episode: Option<String>,
    pub since: Utc,
    #[serde(rename = "type")]
    pub kind: Option<WatchingType>,
    pub show: Option<String>,
    pub season: Option<i64>,
    pub episode_number: Option<i64>,
    pub started_at: Option<Utc>,
    pub expires_at: Option<Utc>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWatching {
    title: String,
    #[serde(default)]
    episode: Option<String>,
    since: Utc,
    #[serde(default, rename = "type")]
    kind: Option<WatchingType>,
    #[serde(default)]
    show: Option<String>,
    #[serde(default)]
    season: Option<Value>,
    #[serde(default)]
    episode_number: Option<Value>,
    #[serde(default)]
    started_at: Option<Utc>,
    #[serde(default)]
    expires_at: Option<Utc>,
}
fn non_negative(value: Option<&Value>) -> Result<Option<i64>> {
    let number = strict_int(value)?;
    if number.is_some_and(|n| n < 0) {
        return Err(ModelError::new("Geçersiz sayı"));
    }
    Ok(number)
}
impl TryFrom<RawWatching> for Watching {
    type Error = ModelError;
    fn try_from(raw: RawWatching) -> Result<Self> {
        Ok(Self {
            title: title(&raw.title, 500)?,
            episode: optional_text(raw.episode)?,
            since: raw.since,
            kind: raw.kind,
            show: optional_text(raw.show)?,
            season: non_negative(raw.season.as_ref())?,
            episode_number: non_negative(raw.episode_number.as_ref())?,
            started_at: raw.started_at,
            expires_at: raw.expires_at,
        })
    }
}

macro_rules! named_now {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "RawNamed")]
        pub struct $name {
            pub name: String,
            pub since: Utc,
        }
        impl TryFrom<RawNamed> for $name {
            type Error = ModelError;
            fn try_from(raw: RawNamed) -> Result<Self> {
                Ok(Self {
                    name: title(&raw.name, 500)?,
                    since: raw.since,
                })
            }
        }
    };
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNamed {
    name: String,
    since: Utc,
}
named_now!(App);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawGame")]
pub struct Game {
    pub name: String,
    pub since: Utc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGame {
    name: String,
    since: Utc,
    #[serde(default)]
    platform: Option<String>,
}
impl TryFrom<RawGame> for Game {
    type Error = ModelError;
    fn try_from(raw: RawGame) -> Result<Self> {
        let platform = match raw.platform {
            None => None,
            Some(text) => {
                let stripped = crate::text::py_strip(&text);
                if stripped.is_empty() {
                    None
                } else if crate::text::py_len(stripped) > 64 {
                    return Err(ModelError::new("Geçersiz metin"));
                } else {
                    Some(stripped.to_owned())
                }
            }
        };
        Ok(Self {
            name: title(&raw.name, 500)?,
            since: raw.since,
            platform,
        })
    }
}

/// A validated slot payload.
#[derive(Debug, Clone, PartialEq)]
pub enum NowPayload {
    Listening(Listening),
    Watching(Watching),
    App(App),
    Game(Game),
}
impl NowPayload {
    pub fn from_value(slot: NowSlot, value: &Value) -> Result<Self> {
        let fail = |e: serde_json::Error| ModelError::new(e.to_string());
        Ok(match slot {
            NowSlot::Listening => Self::Listening(Listening::deserialize(value).map_err(fail)?),
            NowSlot::Watching => Self::Watching(Watching::deserialize(value).map_err(fail)?),
            NowSlot::App => Self::App(App::deserialize(value).map_err(fail)?),
            NowSlot::Game => Self::Game(Game::deserialize(value).map_err(fail)?),
        })
    }
    /// `model_dump(mode="json")`.
    pub fn to_value(&self) -> Value {
        let value = match self {
            Self::Listening(m) => serde_json::to_value(m),
            Self::Watching(m) => serde_json::to_value(m),
            Self::App(m) => serde_json::to_value(m),
            Self::Game(m) => serde_json::to_value(m),
        };
        value.unwrap_or(Value::Null)
    }
    /// Privacy-rule probe fields (`ingest._now_fields`): `(field, candidate strings)`.
    pub fn rule_fields(&self) -> Vec<(&'static str, Vec<String>)> {
        match self {
            Self::Listening(m) => vec![
                ("artist", vec![m.artist.clone()]),
                ("title", vec![m.title.clone()]),
            ],
            Self::Watching(m) => vec![
                (
                    "show",
                    vec![m
                        .show
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| m.title.clone())],
                ),
                (
                    "title",
                    [Some(m.title.clone()), m.episode.clone(), m.show.clone()]
                        .into_iter()
                        .flatten()
                        .collect(),
                ),
            ],
            Self::App(m) => vec![("app", vec![m.name.clone()])],
            Self::Game(m) => vec![("game", vec![m.name.clone()])],
        }
    }
}

/// Read-side aggregate (`models.NowState`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NowState {
    pub listening: Option<Listening>,
    pub watching: Option<Watching>,
    pub app: Option<App>,
    pub game: Option<Game>,
    pub updated_at: Utc,
}

impl NowState {
    pub fn from_value(value: &Value) -> Result<Self> {
        Self::deserialize(value).map_err(|e| ModelError::new(e.to_string()))
    }
}
