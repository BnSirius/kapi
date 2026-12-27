//! Persistent media catalog: canonical `media_items`, cross-source `media_identifiers`,
//! parent/child `media_relations`, event linking, and indexed detail/history/search queries.
mod queries;
mod resolve;

pub use queries::{
    get_detail, list_children, list_history, search, DEFAULT_HISTORY_LIMIT, DEFAULT_SEARCH_LIMIT,
    MAX_HISTORY_LIMIT, MAX_SEARCH_LIMIT,
};
pub use resolve::{link_event, resolve_event_item};

use crate::{Conn, Error, Result};
use kapi_model::{json_text, normalize};
use rusqlite::params;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

pub const MAX_ITEM_ID_CHARS: usize = 200;
pub const MAX_TITLE_CHARS: usize = 500;
pub const MAX_IDENT_CHARS: usize = 200;

/// Canonical media item kinds matching the `media_items.kind` CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Show,
    Season,
    Episode,
    Movie,
    Game,
    Book,
    Artist,
    Album,
    Track,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Season => "season",
            Self::Episode => "episode",
            Self::Movie => "movie",
            Self::Game => "game",
            Self::Book => "book",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Track => "track",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "show" => Some(Self::Show),
            "season" => Some(Self::Season),
            "episode" => Some(Self::Episode),
            "movie" => Some(Self::Movie),
            "game" => Some(Self::Game),
            "book" => Some(Self::Book),
            "artist" => Some(Self::Artist),
            "album" => Some(Self::Album),
            "track" => Some(Self::Track),
            _ => None,
        }
    }

    pub fn review_kind(self) -> Option<crate::reviews::Kind> {
        match self {
            Self::Show | Self::Season | Self::Episode => Some(crate::reviews::Kind::Show),
            Self::Movie => Some(crate::reviews::Kind::Movie),
            Self::Game => Some(crate::reviews::Kind::Game),
            Self::Book => Some(crate::reviews::Kind::Book),
            Self::Artist | Self::Album | Self::Track => None,
        }
    }

    pub(crate) fn event_types(self) -> &'static [&'static str] {
        match self {
            Self::Show | Self::Season | Self::Episode | Self::Movie => &["watch", "rating"],
            Self::Game => &["game", "achievement", "rating"],
            Self::Book => &["read", "rating"],
            Self::Artist | Self::Album | Self::Track => &["listen"],
        }
    }
}

/// Parent → child relation types matching the `media_relations.rel` CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationKind {
    SeasonOf,
    EpisodeOf,
    AlbumOf,
    TrackOf,
}

impl RelationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SeasonOf => "season_of",
            Self::EpisodeOf => "episode_of",
            Self::AlbumOf => "album_of",
            Self::TrackOf => "track_of",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "season_of" => Some(Self::SeasonOf),
            "episode_of" => Some(Self::EpisodeOf),
            "album_of" => Some(Self::AlbumOf),
            "track_of" => Some(Self::TrackOf),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MediaIdentifier {
    pub scheme: String,
    pub value: String,
}

impl MediaIdentifier {
    pub fn new(scheme: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            scheme: scheme.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRelation {
    pub parent_id: String,
    pub child_id: String,
    pub rel: RelationKind,
    pub position: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct MediaItemInput {
    pub kind: MediaKind,
    pub title: String,
    pub subtitle: Option<String>,
    pub release_year: Option<i64>,
    pub meta: Value,
    pub identifiers: Vec<MediaIdentifier>,
    pub relations: Vec<MediaRelation>,
}

impl MediaItemInput {
    pub fn new(kind: MediaKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            subtitle: None,
            release_year: None,
            meta: Value::Object(Map::new()),
            identifiers: Vec::new(),
            relations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaItem {
    pub id: String,
    pub kind: MediaKind,
    pub title: String,
    pub norm_title: String,
    pub subtitle: Option<String>,
    pub release_year: Option<i64>,
    pub meta: Value,
    pub created_at: i64,
    pub updated_at: i64,
}

impl MediaItem {
    pub fn to_summary_value(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "kind": self.kind.as_str(),
            "title": self.title,
            "subtitle": self.subtitle,
            "release_year": self.release_year,
        })
    }
}

pub(crate) fn validate_id(id: &str) -> Result<&str> {
    if id.is_empty()
        || id.chars().count() > MAX_ITEM_ID_CHARS
        || id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(Error::Value("Geçersiz medya kimliği".into()));
    }
    Ok(id)
}

pub(crate) fn clean_title(title: &str) -> Result<String> {
    if title.chars().any(char::is_control) {
        return Err(Error::Value("Geçersiz medya başlığı".into()));
    }
    let trimmed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() || trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(Error::Value("Geçersiz medya başlığı".into()));
    }
    Ok(trimmed)
}

pub(crate) fn clean_ident(scheme: &str, value: &str) -> Option<(String, String)> {
    let scheme = scheme.trim().to_ascii_lowercase();
    let value = value.trim().to_owned();
    if scheme.is_empty()
        || value.is_empty()
        || scheme.len() > 48
        || value.chars().count() > MAX_IDENT_CHARS
        || scheme
            .chars()
            .any(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-')
        || value.chars().any(char::is_control)
    {
        return None;
    }
    Some((scheme, value))
}

pub(crate) fn merge_meta_objects(existing: &Value, incoming: &Value) -> Value {
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    if let Some(inc) = incoming.as_object() {
        for (key, value) in inc {
            if !value.is_null() {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(merged)
}

pub(crate) fn load_item(c: &Conn<'_>, id: &str) -> Result<Option<MediaItem>> {
    let row = c.one(
        "SELECT id, kind, title, norm_title, subtitle, release_year, meta_json, created_at, updated_at \
         FROM media_items WHERE id = ?",
        [id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
            ))
        },
    )?;
    row.map(
        |(
            id,
            kind,
            title,
            norm_title,
            subtitle,
            release_year,
            meta_json,
            created_at,
            updated_at,
        )| {
            let kind = MediaKind::parse(&kind).ok_or(Error::Invalid)?;
            let meta: Value =
                serde_json::from_str(&meta_json).unwrap_or_else(|_| Value::Object(Map::new()));
            Ok(MediaItem {
                id,
                kind,
                title,
                norm_title,
                subtitle,
                release_year,
                meta,
                created_at,
                updated_at,
            })
        },
    )
    .transpose()
}

pub(crate) fn load_identifiers(c: &Conn<'_>, media_item_id: &str) -> Result<Vec<MediaIdentifier>> {
    c.all(
        "SELECT scheme, value FROM media_identifiers WHERE media_item_id = ? ORDER BY scheme, value",
        [media_item_id],
        |r| {
            Ok(MediaIdentifier {
                scheme: r.get(0)?,
                value: r.get(1)?,
            })
        },
    )
}

pub(crate) fn upsert_relation(
    c: &Conn<'_>,
    parent_id: &str,
    child_id: &str,
    rel: RelationKind,
    position: Option<i64>,
) -> Result<()> {
    if parent_id == child_id {
        return Ok(());
    }
    c.execute(
        "INSERT INTO media_relations (parent_id, child_id, rel, position) VALUES (?, ?, ?, ?) \
         ON CONFLICT(parent_id, child_id, rel) DO UPDATE SET \
         position = COALESCE(excluded.position, media_relations.position)",
        params![parent_id, child_id, rel.as_str(), position],
    )?;
    Ok(())
}

/// Stateless catalog operations over a store [`Conn`].
pub struct Catalog;

impl Catalog {
    /// Insert or merge a media item (even without any associated event).
    ///
    /// If any identifier `(scheme, value)` already points to a persistent `media_item_id`,
    /// that item is kept and updated (merging metadata, identifiers, and relations).
    pub fn upsert_item(c: &Conn<'_>, input: &MediaItemInput, now_unix: i64) -> Result<MediaItem> {
        let title = clean_title(&input.title)?;
        let norm_title = normalize(&title);
        if norm_title.is_empty() {
            return Err(Error::Value("Geçersiz medya başlığı".into()));
        }
        let subtitle = input
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= MAX_TITLE_CHARS)
            .map(str::to_owned);
        let release_year = input.release_year.filter(|y| (1800..=2200).contains(y));
        let mut idents: BTreeSet<(String, String)> = BTreeSet::new();
        for ident in &input.identifiers {
            if let Some(pair) = clean_ident(&ident.scheme, &ident.value) {
                idents.insert(pair);
            }
        }
        let mut matched_id: Option<String> = None;
        for (scheme, value) in &idents {
            if let Some(found) = c.one(
                "SELECT media_item_id FROM media_identifiers WHERE scheme = ? AND value = ?",
                [scheme.as_str(), value.as_str()],
                |r| r.get::<_, String>(0),
            )? {
                matched_id = Some(found);
                break;
            }
        }
        let item_id = if let Some(id) = matched_id {
            if let Some(existing) = load_item(c, &id)? {
                let merged_meta = merge_meta_objects(&existing.meta, &input.meta);
                let merged_sub = subtitle.or(existing.subtitle);
                let merged_year = release_year.or(existing.release_year);
                let encoded = json_text(&merged_meta)?;
                c.execute(
                    "UPDATE media_items SET title = ?, norm_title = ?, subtitle = ?, \
                     release_year = ?, meta_json = ?, updated_at = ? WHERE id = ?",
                    params![
                        title,
                        norm_title,
                        merged_sub,
                        merged_year,
                        encoded,
                        now_unix,
                        id
                    ],
                )?;
            }
            id
        } else {
            let new_id = kapi_crypto::ids::new_id()?;
            let meta_obj = if input.meta.is_object() {
                input.meta.clone()
            } else {
                Value::Object(Map::new())
            };
            let encoded = json_text(&meta_obj)?;
            c.execute(
                "INSERT INTO media_items (id, kind, title, norm_title, subtitle, release_year, \
                 meta_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    new_id,
                    input.kind.as_str(),
                    title,
                    norm_title,
                    subtitle,
                    release_year,
                    encoded,
                    now_unix,
                    now_unix
                ],
            )?;
            new_id
        };
        for (scheme, value) in &idents {
            c.execute(
                "INSERT INTO media_identifiers (scheme, value, media_item_id) VALUES (?, ?, ?) \
                 ON CONFLICT(scheme, value) DO NOTHING",
                params![scheme, value, item_id],
            )?;
        }
        for rel in &input.relations {
            let parent = if rel.parent_id.is_empty() {
                item_id.as_str()
            } else {
                rel.parent_id.as_str()
            };
            let child = if rel.child_id.is_empty() {
                item_id.as_str()
            } else {
                rel.child_id.as_str()
            };
            upsert_relation(c, parent, child, rel.rel, rel.position)?;
        }
        load_item(c, &item_id)?.ok_or(Error::Invalid)
    }

    pub fn link_event(
        c: &Conn<'_>,
        event: &kapi_model::Event,
        now_unix: i64,
    ) -> Result<Option<String>> {
        resolve::link_event(c, event, now_unix)
    }

    pub fn get_detail(
        c: &Conn<'_>,
        id: &str,
        view: &crate::views::View,
        policy: Option<&dyn crate::queries::ViewPolicy>,
    ) -> Result<Option<Value>> {
        queries::get_detail(c, id, view, policy)
    }

    pub fn list_children(
        c: &Conn<'_>,
        id: &str,
        season_opt: Option<i64>,
        view: &crate::views::View,
        policy: Option<&dyn crate::queries::ViewPolicy>,
    ) -> Result<Option<Value>> {
        queries::list_children(c, id, season_opt, view, policy)
    }

    pub fn list_history(
        c: &Conn<'_>,
        id: &str,
        view: &crate::views::View,
        policy: Option<&dyn crate::queries::ViewPolicy>,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<Option<Value>> {
        queries::list_history(c, id, view, policy, limit, cursor)
    }

    pub fn search(
        c: &Conn<'_>,
        query: &str,
        kind_opt: Option<MediaKind>,
        view: &crate::views::View,
        limit: usize,
    ) -> Result<Value> {
        queries::search(c, query, kind_opt, view, limit)
    }
}
