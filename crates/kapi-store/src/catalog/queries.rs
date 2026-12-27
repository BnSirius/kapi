//! Read queries for the persistent media catalog: detail, hierarchy children, indexed cursor
//! history pagination, and view-scoped local search.
use super::{load_identifiers, load_item, validate_id, MediaIdentifier, MediaItem, MediaKind};
use crate::ingest::{event_from_row, EVENT_COLUMNS};
use crate::media_target::{tmdb_target, Target};
use crate::queries::ViewPolicy;
use crate::reviews;
use crate::views::View;
use crate::{Conn, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{normalize, Event, Utc};
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub const DEFAULT_HISTORY_LIMIT: usize = 25;
pub const MAX_HISTORY_LIMIT: usize = 100;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 50;
const MAX_CURSOR_BYTES: usize = 512;
const HISTORY_SCAN_BATCH: usize = 128;
const HISTORY_ROW_BUDGET: usize = 4096;

fn item_hidden_by_view(item: &MediaItem, view: &View) -> bool {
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
    let norm_sub = item.subtitle.as_deref().map(normalize).unwrap_or_default();
    let fields: &[&str] = match item.kind {
        MediaKind::Show | MediaKind::Season | MediaKind::Episode | MediaKind::Movie => {
            &["title", "show"]
        }
        MediaKind::Game => &["title", "game"],
        MediaKind::Book => &["title"],
        MediaKind::Artist => &["artist", "title"],
        MediaKind::Album | MediaKind::Track => &["title", "artist"],
    };
    view.rules.iter().any(|(field, value_key)| {
        if !fields.contains(&field.as_str()) {
            return false;
        }
        if field == "title" {
            return item.norm_title.contains(value_key.as_str())
                || (!norm_sub.is_empty() && norm_sub.contains(value_key.as_str()));
        }
        if field == "artist" && !norm_sub.is_empty() && value_key == &norm_sub {
            return true;
        }
        value_key == &item.norm_title || (!norm_sub.is_empty() && value_key == &norm_sub)
    })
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
) -> Result<Value> {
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
        return Ok(json!({
            "count": count,
            "total_seconds": total_seconds,
            "first_at": first_at,
            "last_at": last_at,
        }));
    }
    let Some(policy) = policy else {
        return Ok(json!({
            "count": 0,
            "total_seconds": 0,
            "first_at": null,
            "last_at": null,
        }));
    };
    let mut count: i64 = 0;
    let mut total_seconds: i64 = 0;
    let mut first_at: Option<String> = None;
    let mut last_at: Option<String> = None;
    let mut after: Option<(String, String)> = None;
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
        if fetched < HISTORY_SCAN_BATCH {
            break;
        }
        let last = &rows[fetched - 1];
        after = Some((last.started_at.timestamp(), last.id.clone()));
    }
    Ok(json!({
        "count": count,
        "total_seconds": total_seconds,
        "first_at": first_at,
        "last_at": last_at,
    }))
}

fn count_visible_children(c: &Conn<'_>, parent_id: &str, rel: &str, view: &View) -> Result<i64> {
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

fn children_summary(c: &Conn<'_>, item: &MediaItem, view: &View) -> Result<Value> {
    let restricted = view.id != "owner";
    match item.kind {
        MediaKind::Show => {
            if restricted {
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
                    episodes += count_visible_children(c, &season_id, "episode_of", view)?;
                }
                return Ok(json!({ "season_count": seasons, "episode_count": episodes }));
            }
            let seasons: i64 = c
                .one(
                    "SELECT COUNT(*) FROM media_relations WHERE parent_id = ? AND rel = 'season_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0);
            let episodes: i64 = c
                .one(
                    "SELECT COUNT(*) FROM media_relations r \
                     JOIN media_relations s ON s.child_id = r.parent_id AND s.rel = 'season_of' \
                     WHERE s.parent_id = ? AND r.rel = 'episode_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0);
            Ok(json!({ "season_count": seasons, "episode_count": episodes }))
        }
        MediaKind::Season => {
            let episodes: i64 = if restricted {
                count_visible_children(c, &item.id, "episode_of", view)?
            } else {
                c.one(
                    "SELECT COUNT(*) FROM media_relations WHERE parent_id = ? AND rel = 'episode_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0)
            };
            Ok(json!({ "episode_count": episodes }))
        }
        MediaKind::Album => {
            let tracks: i64 = if restricted {
                count_visible_children(c, &item.id, "track_of", view)?
            } else {
                c.one(
                    "SELECT COUNT(*) FROM media_relations WHERE parent_id = ? AND rel = 'track_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0)
            };
            Ok(json!({ "track_count": tracks }))
        }
        MediaKind::Artist => {
            let albums: i64 = if restricted {
                count_visible_children(c, &item.id, "album_of", view)?
            } else {
                c.one(
                    "SELECT COUNT(*) FROM media_relations WHERE parent_id = ? AND rel = 'album_of'",
                    [item.id.as_str()],
                    |r| r.get(0),
                )?
                .unwrap_or(0)
            };
            Ok(json!({ "album_count": albums }))
        }
        _ => Ok(json!({})),
    }
}

/// Unified detail response for `GET /v1/media/{id}`.
pub fn get_detail(
    c: &Conn<'_>,
    id: &str,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Option<Value>> {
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
    let history = event_ids_summary(c, id, view, policy)?;
    let children = children_summary(c, &item, view)?;
    let review = find_matching_review(c, &item, &identifiers, view)?;
    let idents_json: Vec<Value> = identifiers
        .iter()
        .map(|i| json!({ "scheme": i.scheme, "value": i.value }))
        .collect();
    Ok(Some(json!({
        "id": item.id,
        "kind": item.kind.as_str(),
        "title": item.title,
        "subtitle": item.subtitle,
        "release_year": item.release_year,
        "identifiers": idents_json,
        "metadata": Value::Object(merged_meta),
        "children_summary": children,
        "history_summary": history,
        "review": review,
        "created_at": item.created_at,
        "updated_at": item.updated_at,
    })))
}

/// Hierarchy children for `GET /v1/media/{id}/children` (optional `?season=N`).
pub fn list_children(
    c: &Conn<'_>,
    id: &str,
    season_opt: Option<i64>,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Option<Value>> {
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
            return Ok(Some(json!({
                "parent_id": id,
                "season": season_num,
                "items": [],
            })));
        };
        (season_id, "episode_of")
    } else {
        let rel = match item.kind {
            MediaKind::Show => "season_of",
            MediaKind::Season => "episode_of",
            MediaKind::Artist => "album_of",
            MediaKind::Album => "track_of",
            _ => {
                return Ok(Some(json!({
                    "parent_id": id,
                    "season": season_opt,
                    "items": [],
                })));
            }
        };
        (id.to_owned(), rel)
    };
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
        items.push(json!({
            "id": child.id,
            "kind": child.kind.as_str(),
            "title": child.title,
            "subtitle": child.subtitle,
            "release_year": child.release_year,
            "position": position,
            "play_count": summary["count"],
            "total_seconds": summary["total_seconds"],
            "last_at": summary["last_at"],
        }));
    }
    Ok(Some(json!({
        "parent_id": id,
        "season": season_opt,
        "items": items,
    })))
}

fn encode_history_cursor(event: &Event) -> String {
    let payload = json!({
        "started_at": event.started_at.timestamp(),
        "id": event.id,
        "v": 1,
    });
    URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes())
}

fn decode_history_cursor(cursor: &str) -> Result<(String, String)> {
    let bad = || Error::Value("Geçersiz imleç".into());
    if cursor.is_empty() || cursor.len() > MAX_CURSOR_BYTES {
        return Err(bad());
    }
    let raw = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| bad())?;
    let val: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let map = val.as_object().ok_or_else(bad)?;
    if map.get("v").and_then(Value::as_i64) != Some(1) {
        return Err(bad());
    }
    let started_at = map
        .get("started_at")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    Utc::parse(started_at).map_err(|_| bad())?;
    let id = map
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(bad)?;
    Ok((started_at.to_owned(), id.to_owned()))
}

fn event_to_history_item(event: &Event) -> Value {
    json!({
        "id": event.id,
        "type": event.event_type.as_str(),
        "source": event.source.as_str(),
        "title": event.title,
        "subtitle": event.subtitle,
        "started_at": event.started_at.timestamp(),
        "duration_s": event.duration_s,
    })
}

/// Cursor-paginated indexed history for `GET /v1/media/{id}/history`.
/// Always filters `WHERE media_item_id = ?` so SQLite uses `events_media_item_time`.
pub fn list_history(
    c: &Conn<'_>,
    id: &str,
    view: &View,
    policy: Option<&dyn ViewPolicy>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Option<Value>> {
    validate_id(id)?;
    let limit = limit.clamp(1, MAX_HISTORY_LIMIT);
    let mut after = match cursor {
        Some(text) => Some(decode_history_cursor(text)?),
        None => None,
    };
    let Some(item) = load_item(c, id)? else {
        return Ok(None);
    };
    if item_hidden_by_view(&item, view) {
        return Ok(None);
    }
    let restricted = view.id != "owner";
    let mut out: Vec<Event> = Vec::with_capacity(limit + 1);
    let mut scanned = 0usize;
    loop {
        let batch_size = if restricted {
            (limit + 1).clamp(32, HISTORY_SCAN_BATCH)
        } else {
            limit + 1
        };
        let rows: Vec<Event> = match &after {
            None => c
                .all(
                    &format!(
                        "SELECT {EVENT_COLUMNS} FROM events WHERE media_item_id = ? \
                         ORDER BY started_at DESC, id DESC LIMIT ?"
                    ),
                    params![id, batch_size as i64],
                    event_from_row,
                )?
                .into_iter()
                .collect::<Result<_>>()?,
            Some((ts, eid)) => c
                .all(
                    &format!(
                        "SELECT {EVENT_COLUMNS} FROM events WHERE media_item_id = ? \
                         AND (started_at < ? OR (started_at = ? AND id < ?)) \
                         ORDER BY started_at DESC, id DESC LIMIT ?"
                    ),
                    params![id, ts, ts, eid, batch_size as i64],
                    event_from_row,
                )?
                .into_iter()
                .collect::<Result<_>>()?,
        };
        let fetched = rows.len();
        scanned += fetched;
        for event in &rows {
            if !restricted || policy.is_some_and(|p| p.event_allowed(view, event)) {
                out.push(event.clone());
                if out.len() > limit {
                    break;
                }
            }
        }
        if out.len() > limit || fetched < batch_size || scanned >= HISTORY_ROW_BUDGET {
            break;
        }
        let last = &rows[fetched - 1];
        after = Some((last.started_at.timestamp(), last.id.clone()));
    }
    let has_more = out.len() > limit;
    if has_more {
        out.truncate(limit);
    }
    let next_cursor = if has_more {
        out.last().map(encode_history_cursor)
    } else {
        None
    };
    let items: Vec<Value> = out.iter().map(event_to_history_item).collect();
    Ok(Some(json!({
        "media_item_id": id,
        "items": items,
        "next_cursor": next_cursor,
    })))
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// View-scoped local search over `media_items` and `reviews` for `GET /v1/search`.
pub fn search(
    c: &Conn<'_>,
    query: &str,
    kind_opt: Option<MediaKind>,
    view: &View,
    limit: usize,
) -> Result<Value> {
    let norm = normalize(query);
    if norm.is_empty() || norm.chars().count() > 200 {
        return Err(Error::Value("Geçersiz arama sorgusu".into()));
    }
    let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let pattern = format!("%{}%", escape_like(&norm));
    let mut item_sql = String::from(
        "SELECT id, kind, title, norm_title, subtitle, release_year, meta_json, created_at, updated_at \
         FROM media_items WHERE norm_title LIKE ?1 ESCAPE '\\'",
    );
    let mut item_args: Vec<SqlValue> = vec![SqlValue::Text(pattern.clone())];
    if let Some(kind) = kind_opt {
        item_args.push(SqlValue::Text(kind.as_str().to_owned()));
        item_sql.push_str(&format!(" AND kind = ?{}", item_args.len()));
    }
    let fetch_limit = (limit * 4).min(200) as i64;
    item_args.push(SqlValue::Integer(fetch_limit));
    item_sql.push_str(&format!(
        " ORDER BY updated_at DESC, id ASC LIMIT ?{}",
        item_args.len()
    ));
    let raw_items: Vec<MediaItem> = c
        .all(&item_sql, rusqlite::params_from_iter(item_args), |r| {
            let kind_str: String = r.get(1)?;
            let meta_json: String = r.get(6)?;
            Ok((
                r.get::<_, String>(0)?,
                kind_str,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                meta_json,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })?
        .into_iter()
        .filter_map(
            |(
                id,
                kind_str,
                title,
                norm_title,
                subtitle,
                release_year,
                meta_json,
                created_at,
                updated_at,
            )| {
                let kind = MediaKind::parse(&kind_str)?;
                let meta =
                    serde_json::from_str(&meta_json).unwrap_or_else(|_| Value::Object(Map::new()));
                Some(MediaItem {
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
        .collect();
    let items: Vec<Value> = raw_items
        .into_iter()
        .filter(|item| !item_hidden_by_view(item, view))
        .take(limit)
        .map(|item| item.to_summary_value())
        .collect();
    let matching_reviews: Vec<Value> = if kind_opt.is_some_and(|k| k.review_kind().is_none()) {
        Vec::new()
    } else {
        let allowed_types = (view.id != "owner").then(|| view.visible_event_types());
        let review_filter = reviews::ListFilter {
            kind: kind_opt.and_then(MediaKind::review_kind),
            limit: (limit * 4).min(reviews::MAX_LIMIT),
            ..Default::default()
        };
        let page = reviews::list(c, view, &review_filter)?;
        page.items
            .into_iter()
            .filter(|r| {
                if let Some(allowed) = &allowed_types {
                    let needed = match r.kind {
                        reviews::Kind::Show | reviews::Kind::Movie => "watch",
                        reviews::Kind::Game => "game",
                        reviews::Kind::Book => "read",
                    };
                    if !allowed.contains(needed) {
                        return false;
                    }
                }
                normalize(&r.title).contains(&norm) || normalize(&r.body).contains(&norm)
            })
            .take(limit)
            .map(|r| r.to_api_value())
            .collect()
    };
    Ok(json!({
        "query": query.trim(),
        "items": items,
        "reviews": matching_reviews,
    }))
}
