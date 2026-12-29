//! Read queries for the persistent media catalog: detail, hierarchy children, and shared
//! view/privacy helpers.
use super::history::{HISTORY_ROW_BUDGET, HISTORY_SCAN_BATCH};
use super::{
    load_identifiers, load_item, media_item_from_row, validate_id, MediaIdentifier, MediaItem,
    MediaKind,
};
use crate::ingest::{event_from_row, matches_rules, EVENT_COLUMNS};
use crate::media_target::{tmdb_target, Target};
use crate::queries::ViewPolicy;
use crate::reviews;
use crate::views::View;
use crate::{Conn, Error, Result};
use kapi_model::Event;
use rusqlite::params;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IdentifierView {
    pub scheme: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistorySummary {
    pub count: i64,
    pub total_seconds: i64,
    pub first_at: Option<String>,
    pub last_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ChildrenSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MediaDetail {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub release_year: Option<i64>,
    pub identifiers: Vec<IdentifierView>,
    pub metadata: Value,
    pub children_summary: ChildrenSummary,
    pub history_summary: HistorySummary,
    pub review: Option<Value>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChildItem {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub release_year: Option<i64>,
    pub position: Option<i64>,
    pub play_count: i64,
    pub total_seconds: i64,
    pub last_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChildrenPage {
    pub parent_id: String,
    pub season: Option<i64>,
    pub items: Vec<ChildItem>,
}

pub(super) fn item_hidden_by_view(item: &MediaItem, view: &View) -> bool {
    if view.id == "owner" {
        return false;
    }
    let allowed = view.visible_event_types();
    if !item.kind.event_types().iter().any(|t| allowed.contains(*t)) {
        return true;
    }
    if view.rules.is_empty() {
        return false;
    }
    let mut titles = vec![item.title.clone()];
    if let Some(sub) = &item.subtitle {
        titles.push(sub.clone());
    }
    for key in ["album", "show"] {
        if let Some(val) = item.meta.get(key).and_then(Value::as_str) {
            if !val.trim().is_empty() {
                titles.push(val.to_owned());
            }
        }
    }
    let artist = match item.kind {
        MediaKind::Artist => vec![item.title.clone()],
        MediaKind::Album | MediaKind::Track => item.subtitle.clone().into_iter().collect(),
        _ => Vec::new(),
    };
    let show = matches!(
        item.kind,
        MediaKind::Show | MediaKind::Season | MediaKind::Episode | MediaKind::Movie
    )
    .then(|| titles.clone())
    .unwrap_or_default();
    let game = if item.kind == MediaKind::Game {
        vec![item.title.clone()]
    } else {
        Vec::new()
    };
    let probe = [
        ("artist", artist),
        ("title", titles),
        ("show", show),
        ("game", game),
    ];
    matches_rules(&view.rules, &probe)
}

fn cache_target_for_item(item: &MediaItem, identifiers: &[MediaIdentifier]) -> Option<Target> {
    if matches!(item.kind, MediaKind::Show | MediaKind::Movie) {
        let prefix = if item.kind == MediaKind::Show {
            "show:"
        } else {
            "movie:"
        };
        for ident in identifiers {
            if ident.scheme == "tmdb" {
                let raw = ident.value.strip_prefix(prefix).unwrap_or(&ident.value);
                if let Ok(tmdb_id) = raw.parse::<i64>() {
                    if tmdb_id > 0 {
                        return Some(tmdb_target(item.kind.as_str(), vec![tmdb_id]));
                    }
                }
            }
        }
    }
    if item.kind == MediaKind::Game {
        return Some(Target {
            provider: "igdb",
            kind: "game".into(),
            ids: Vec::new(),
            artist: String::new(),
            title: item.norm_title.clone(),
            album: String::new(),
        });
    }
    None
}

fn cached_metadata(c: &Conn<'_>, item: &MediaItem, identifiers: &[MediaIdentifier]) -> Value {
    let Some(target) = cache_target_for_item(item, identifiers) else {
        return Value::Object(Map::new());
    };
    let key = target.key();
    let row = c.one(
        "SELECT metadata_json FROM media_cache WHERE content_id = ?",
        [key.as_str()],
        |r| r.get::<_, String>(0),
    );
    match row {
        Ok(Some(text)) => serde_json::from_str::<Value>(&text)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(Map::new())),
        _ => Value::Object(Map::new()),
    }
}

fn find_matching_review(
    c: &Conn<'_>,
    item: &MediaItem,
    identifiers: &[MediaIdentifier],
    view: &View,
) -> Result<Option<Value>> {
    let Some(review_kind) = item.kind.review_kind() else {
        return Ok(None);
    };
    let mut keys: BTreeSet<String> = BTreeSet::new();
    for ident in identifiers {
        if ident.scheme == "tmdb" {
            if let Some(num) = ident
                .value
                .split(':')
                .find_map(|part| part.parse::<i64>().ok())
                .filter(|n| *n > 0)
            {
                keys.insert(format!("tmdb:{num}"));
            }
        } else {
            keys.insert(format!("{}:{}", ident.scheme, ident.value));
        }
    }
    keys.insert(item.norm_title.clone());
    for key in keys {
        if reviews::validate_item_key(&key).is_err() {
            continue;
        }
        if let Some(review) = reviews::get_for_view(c, view, review_kind, &key)? {
            return Ok(Some(review.to_api_value()));
        }
    }
    Ok(None)
}

fn event_ids_summary(
    c: &Conn<'_>,
    item_id: &str,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
) -> Result<HistorySummary> {
    if view.id == "owner" {
        let row = c.one(
            "SELECT COUNT(*), COALESCE(SUM(COALESCE(duration_s, 0)), 0), MIN(started_at), MAX(started_at) \
             FROM events WHERE media_item_id = ?",
            [item_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        let (count, total_seconds, first_at, last_at) = row.unwrap_or((0, 0, None, None));
        return Ok(HistorySummary {
            count,
            total_seconds,
            first_at,
            last_at,
        });
    }
    let Some(policy) = policy else {
        return Ok(HistorySummary {
            count: 0,
            total_seconds: 0,
            first_at: None,
            last_at: None,
        });
    };
    let mut count: i64 = 0;
    let mut total_seconds: i64 = 0;
    let mut first_at: Option<String> = None;
    let mut last_at: Option<String> = None;
    let mut after: Option<(String, String)> = None;
    let mut scanned = 0usize;
    loop {
        let rows: Vec<Event> = match &after {
            None => c
                .all(
                    &format!(
                        "SELECT {EVENT_COLUMNS} FROM events WHERE media_item_id = ? \
                         ORDER BY started_at DESC, id DESC LIMIT {HISTORY_SCAN_BATCH}"
                    ),
                    [item_id],
                    event_from_row,
                )?
                .into_iter()
                .collect::<Result<_>>()?,
            Some((ts, eid)) => c
                .all(
                    &format!(
                        "SELECT {EVENT_COLUMNS} FROM events WHERE media_item_id = ? \
                         AND (started_at < ? OR (started_at = ? AND id < ?)) \
                         ORDER BY started_at DESC, id DESC LIMIT {HISTORY_SCAN_BATCH}"
                    ),
                    params![item_id, ts, ts, eid],
                    event_from_row,
                )?
                .into_iter()
                .collect::<Result<_>>()?,
        };
        let fetched = rows.len();
        if fetched == 0 {
            break;
        }
        scanned += fetched;
        for event in &rows {
            if policy.event_allowed(view, event) {
                count += 1;
                total_seconds += event.duration_s.unwrap_or(0);
                let ts = event.started_at.timestamp();
                if last_at.is_none() {
                    last_at = Some(ts.clone());
                }
                first_at = Some(ts);
            }
        }
        if fetched < HISTORY_SCAN_BATCH || scanned >= HISTORY_ROW_BUDGET {
            break;
        }
        let last = &rows[fetched - 1];
        after = Some((last.started_at.timestamp(), last.id.clone()));
    }
    Ok(HistorySummary {
        count,
        total_seconds,
        first_at,
        last_at,
    })
}

fn count_children(c: &Conn<'_>, parent_id: &str, rel: &str, view: &View) -> Result<i64> {
    if view.id == "owner" {
        return Ok(c
            .one(
                "SELECT COUNT(*) FROM media_relations WHERE parent_id = ? AND rel = ?",
                params![parent_id, rel],
                |r| r.get(0),
            )?
            .unwrap_or(0));
    }
    let ids: Vec<String> = c.all(
        "SELECT child_id FROM media_relations WHERE parent_id = ? AND rel = ?",
        params![parent_id, rel],
        |r| r.get(0),
    )?;
    let mut count = 0i64;
    for child_id in ids {
        if let Some(child) = load_item(c, &child_id)? {
            if !item_hidden_by_view(&child, view) {
                count += 1;
            }
        }
    }
    Ok(count)
}

fn children_summary(c: &Conn<'_>, item: &MediaItem, view: &View) -> Result<ChildrenSummary> {
    match item.kind {
        MediaKind::Show => {
            if view.id != "owner" {
                let season_ids: Vec<String> = c.all(
                    "SELECT child_id FROM media_relations WHERE parent_id = ? AND rel = 'season_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?;
                let mut seasons = 0i64;
                let mut episodes = 0i64;
                for season_id in season_ids {
                    let Some(season) = load_item(c, &season_id)? else {
                        continue;
                    };
                    if item_hidden_by_view(&season, view) {
                        continue;
                    }
                    seasons += 1;
                    episodes += count_children(c, &season_id, "episode_of", view)?;
                }
                return Ok(ChildrenSummary {
                    season_count: Some(seasons),
                    episode_count: Some(episodes),
                    ..Default::default()
                });
            }
            let seasons = count_children(c, &item.id, "season_of", view)?;
            let episodes: i64 = c
                .one(
                    "SELECT COUNT(*) FROM media_relations r \
                     JOIN media_relations s ON s.child_id = r.parent_id AND s.rel = 'season_of' \
                     WHERE s.parent_id = ? AND r.rel = 'episode_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0);
            Ok(ChildrenSummary {
                season_count: Some(seasons),
                episode_count: Some(episodes),
                ..Default::default()
            })
        }
        MediaKind::Season => Ok(ChildrenSummary {
            episode_count: Some(count_children(c, &item.id, "episode_of", view)?),
            ..Default::default()
        }),
        MediaKind::Album => Ok(ChildrenSummary {
            track_count: Some(count_children(c, &item.id, "track_of", view)?),
            ..Default::default()
        }),
        MediaKind::Artist => Ok(ChildrenSummary {
            album_count: Some(count_children(c, &item.id, "album_of", view)?),
            ..Default::default()
        }),
        _ => Ok(ChildrenSummary::default()),
    }
}

/// Unified detail response for `GET /v1/media/{id}`.
pub fn get_detail(
    c: &Conn<'_>,
    id: &str,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Option<MediaDetail>> {
    validate_id(id)?;
    let Some(item) = load_item(c, id)? else {
        return Ok(None);
    };
    if item_hidden_by_view(&item, view) {
        return Ok(None);
    }
    let identifiers = load_identifiers(c, id)?;
    let cache_meta = cached_metadata(c, &item, &identifiers);
    let mut merged_meta = cache_meta.as_object().cloned().unwrap_or_default();
    if let Some(own) = item.meta.as_object() {
        for (k, v) in own {
            if !v.is_null() {
                merged_meta.insert(k.clone(), v.clone());
            }
        }
    }
    let history_summary = event_ids_summary(c, id, view, policy)?;
    let children_summary = children_summary(c, &item, view)?;
    let review = find_matching_review(c, &item, &identifiers, view)?;
    let idents = identifiers
        .into_iter()
        .map(|i| IdentifierView {
            scheme: i.scheme,
            value: i.value,
        })
        .collect();
    Ok(Some(MediaDetail {
        id: item.id,
        kind: item.kind.as_str(),
        title: item.title,
        subtitle: item.subtitle,
        release_year: item.release_year,
        identifiers: idents,
        metadata: Value::Object(merged_meta),
        children_summary,
        history_summary,
        review,
        created_at: item.created_at,
        updated_at: item.updated_at,
    }))
}

/// Hierarchy children for `GET /v1/media/{id}/children` (optional `?season=N`).
pub fn list_children(
    c: &Conn<'_>,
    id: &str,
    season_opt: Option<i64>,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Option<ChildrenPage>> {
    validate_id(id)?;
    let Some(item) = load_item(c, id)? else {
        return Ok(None);
    };
    if item_hidden_by_view(&item, view) {
        return Ok(None);
    }
    let (target_parent_id, rel) = if let (MediaKind::Show, Some(season_num)) =
        (item.kind, season_opt)
    {
        let Some(season_id) = c.one(
            "SELECT child_id FROM media_relations WHERE parent_id = ? AND rel = 'season_of' AND position = ? LIMIT 1",
            params![id, season_num],
            |r| r.get::<_, String>(0),
        )? else {
            return Ok(Some(ChildrenPage {
                parent_id: id.to_owned(),
                season: Some(season_num),
                items: Vec::new(),
            }));
        };
        if view.id != "owner" {
            let hidden = match load_item(c, &season_id)? {
                Some(season) => item_hidden_by_view(&season, view),
                None => true,
            };
            if hidden {
                return Ok(Some(ChildrenPage {
                    parent_id: id.to_owned(),
                    season: Some(season_num),
                    items: Vec::new(),
                }));
            }
        }
        (season_id, "episode_of")
    } else {
        let rel = match item.kind {
            MediaKind::Show => "season_of",
            MediaKind::Season => "episode_of",
            MediaKind::Artist => "album_of",
            MediaKind::Album => "track_of",
            _ => {
                return Ok(Some(ChildrenPage {
                    parent_id: id.to_owned(),
                    season: season_opt,
                    items: Vec::new(),
                }));
            }
        };
        (id.to_owned(), rel)
    };

    if view.id == "owner" {
        let rows = c.all(
            "SELECT m.id, m.kind, m.title, m.norm_title, m.subtitle, m.release_year, \
                    m.meta_json, m.created_at, m.updated_at, r.position, \
                    COUNT(e.id), COALESCE(SUM(COALESCE(e.duration_s, 0)), 0), MAX(e.started_at) \
             FROM media_relations r \
             JOIN media_items m ON m.id = r.child_id \
             LEFT JOIN events e ON e.media_item_id = m.id \
             WHERE r.parent_id = ? AND r.rel = ? \
             GROUP BY m.id, r.position \
             ORDER BY r.position IS NULL ASC, r.position ASC, m.norm_title ASC",
            params![target_parent_id, rel],
            |r| {
                let child = media_item_from_row(r)?;
                Ok((
                    child,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, i64>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, Option<String>>(12)?,
                ))
            },
        )?;
        let mut items = Vec::with_capacity(rows.len());
        for (child, position, play_count, total_seconds, last_at) in rows {
            let child = match child {
                Ok(c) => c,
                Err(Error::Invalid) => continue,
                Err(e) => return Err(e),
            };
            items.push(ChildItem {
                id: child.id,
                kind: child.kind.as_str(),
                title: child.title,
                subtitle: child.subtitle,
                release_year: child.release_year,
                position,
                play_count,
                total_seconds,
                last_at,
            });
        }
        return Ok(Some(ChildrenPage {
            parent_id: id.to_owned(),
            season: season_opt,
            items,
        }));
    }

    let rows: Vec<(String, Option<i64>)> = c.all(
        "SELECT r.child_id, r.position FROM media_relations r \
         JOIN media_items m ON m.id = r.child_id \
         WHERE r.parent_id = ? AND r.rel = ? \
         ORDER BY r.position IS NULL ASC, r.position ASC, m.norm_title ASC",
        params![target_parent_id, rel],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut items = Vec::with_capacity(rows.len());
    for (child_id, position) in rows {
        let Some(child) = load_item(c, &child_id)? else {
            continue;
        };
        if item_hidden_by_view(&child, view) {
            continue;
        }
        let summary = event_ids_summary(c, &child.id, view, policy)?;
        items.push(ChildItem {
            id: child.id,
            kind: child.kind.as_str(),
            title: child.title,
            subtitle: child.subtitle,
            release_year: child.release_year,
            position,
            play_count: summary.count,
            total_seconds: summary.total_seconds,
            last_at: summary.last_at,
        });
    }
    Ok(Some(ChildrenPage {
        parent_id: id.to_owned(),
        season: season_opt,
        items,
    }))
}
