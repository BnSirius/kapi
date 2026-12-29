//! Deterministic identifier extraction and event → `media_item_id` linking.
use super::{
    upsert_item_with_mode, upsert_relation_with_mode, MediaIdentifier, MediaItemInput, MediaKind,
    RelationKind,
};
use crate::{Conn, Result};
use kapi_model::{normalize, Event, EventType, Source};
use rusqlite::params;
use serde_json::{json, Value};

fn pos_i64(value: Option<&Value>, max: i64) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .filter(|n| *n >= 1 && *n <= max)
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 200)
        .map(str::to_owned)
}

fn year_from_meta(meta: &serde_json::Map<String, Value>) -> Option<i64> {
    pos_i64(meta.get("year"), 2200)
        .or_else(|| pos_i64(meta.get("release_year"), 2200))
        .filter(|y| *y >= 1800)
}

/// Find an existing `media_item_id` by `(kind, norm_title)` when no strong external id matched.
fn find_by_kind_and_title(c: &Conn<'_>, kind: MediaKind, title: &str) -> Result<Option<String>> {
    let norm = normalize(title);
    if norm.is_empty() {
        return Ok(None);
    }
    c.one(
        "SELECT id FROM media_items WHERE kind = ? AND norm_title = ? ORDER BY created_at ASC, id ASC LIMIT 1",
        params![kind.as_str(), norm],
        |r| r.get(0),
    )
}

fn resolve_or_upsert(
    c: &Conn<'_>,
    mut input: MediaItemInput,
    now_unix: i64,
    overwrite_existing: bool,
) -> Result<Option<(String, bool)>> {
    let trimmed = input.title.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    input.title = trimmed.to_owned();
    if input.identifiers.is_empty() {
        if let Some(existing_id) = find_by_kind_and_title(c, input.kind, &input.title)? {
            return Ok(Some((existing_id, true)));
        }
    }
    let (item, existed) = upsert_item_with_mode(c, &input, now_unix, overwrite_existing)?;
    Ok(Some((item.id, existed)))
}

fn item_input(
    kind: MediaKind,
    title: &str,
    subtitle: Option<String>,
    release_year: Option<i64>,
    meta: Value,
    identifiers: Vec<MediaIdentifier>,
) -> MediaItemInput {
    MediaItemInput {
        kind,
        title: title.to_owned(),
        subtitle,
        release_year,
        meta,
        identifiers,
        relations: Vec::new(),
    }
}

fn link_watch_event(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    let overwrite = event.source != Source::Ingest;
    let meta = &event.meta;
    let raw_kind = meta.get("type").and_then(Value::as_str).unwrap_or("movie");
    let year = year_from_meta(meta);
    let show_tmdb = pos_i64(meta.get("show_tmdb_id"), i64::MAX);
    let item_tmdb = pos_i64(meta.get("tmdb_id"), i64::MAX);
    match raw_kind {
        "episode" => {
            let show_title = non_empty_str(meta.get("show"))
                .or_else(|| event.subtitle.clone())
                .unwrap_or_else(|| event.title.clone());
            let mut show_idents = Vec::new();
            if let Some(id) = show_tmdb {
                show_idents.push(MediaIdentifier::new("tmdb", format!("show:{id}")));
            }
            let show_id = resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Show,
                    &show_title,
                    None,
                    year,
                    json!({}),
                    show_idents,
                ),
                now_unix,
                overwrite,
            )?
            .map(|(id, _)| id);
            let season_num = pos_i64(meta.get("season"), 10_000);
            let episode_num = pos_i64(meta.get("episode"), 100_000);
            let season_id = if let (Some(sid), Some(sn)) = (show_id.as_deref(), season_num) {
                let mut season_idents = Vec::new();
                if let Some(id) = show_tmdb {
                    season_idents.push(MediaIdentifier::new("tmdb", format!("season:{id}:{sn}")));
                }
                let season_title = format!("{show_title} — Sezon {sn}");
                let resolved = resolve_or_upsert(
                    c,
                    item_input(
                        MediaKind::Season,
                        &season_title,
                        Some(show_title.clone()),
                        year,
                        json!({ "season": sn }),
                        season_idents,
                    ),
                    now_unix,
                    overwrite,
                )?;
                if let Some((child_season, existed)) = resolved.as_ref() {
                    if overwrite || !*existed {
                        upsert_relation_with_mode(
                            c,
                            sid,
                            child_season,
                            RelationKind::SeasonOf,
                            Some(sn),
                            overwrite,
                        )?;
                    }
                }
                resolved.map(|(id, _)| id)
            } else {
                None
            };
            let mut ep_idents = Vec::new();
            if let Some(id) = item_tmdb {
                ep_idents.push(MediaIdentifier::new("tmdb", format!("episode:{id}")));
            }
            if let (Some(id), Some(sn), Some(en)) = (show_tmdb, season_num, episode_num) {
                ep_idents.push(MediaIdentifier::new(
                    "tmdb",
                    format!("episode:{id}:{sn}:{en}"),
                ));
            }
            let ep_meta = json!({
                "season": season_num,
                "episode": episode_num,
                "show": show_title,
            });
            let ep_resolved = resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Episode,
                    &event.title,
                    Some(show_title),
                    year,
                    ep_meta,
                    ep_idents,
                ),
                now_unix,
                overwrite,
            )?;
            if let Some((eid, existed)) = ep_resolved.as_ref() {
                if overwrite || !*existed {
                    if let Some(ref parent_season) = season_id {
                        upsert_relation_with_mode(
                            c,
                            parent_season,
                            eid,
                            RelationKind::EpisodeOf,
                            episode_num,
                            overwrite,
                        )?;
                    } else if let Some(ref parent_show) = show_id {
                        upsert_relation_with_mode(
                            c,
                            parent_show,
                            eid,
                            RelationKind::EpisodeOf,
                            episode_num,
                            overwrite,
                        )?;
                    }
                }
            }
            Ok(ep_resolved.map(|(id, _)| id))
        }
        "season" => {
            let show_title = non_empty_str(meta.get("show"))
                .or_else(|| event.subtitle.clone())
                .unwrap_or_else(|| event.title.clone());
            let season_num = pos_i64(meta.get("season"), 10_000);
            let mut show_idents = Vec::new();
            if let Some(id) = show_tmdb {
                show_idents.push(MediaIdentifier::new("tmdb", format!("show:{id}")));
            }
            let show_id = resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Show,
                    &show_title,
                    None,
                    year,
                    json!({}),
                    show_idents,
                ),
                now_unix,
                overwrite,
            )?
            .map(|(id, _)| id);
            let mut season_idents = Vec::new();
            if let (Some(id), Some(sn)) = (show_tmdb, season_num) {
                season_idents.push(MediaIdentifier::new("tmdb", format!("season:{id}:{sn}")));
            }
            let season_resolved = resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Season,
                    &event.title,
                    Some(show_title),
                    year,
                    json!({ "season": season_num }),
                    season_idents,
                ),
                now_unix,
                overwrite,
            )?;
            if let (Some(parent), Some((child, existed))) =
                (show_id.as_deref(), season_resolved.as_ref())
            {
                if overwrite || !*existed {
                    upsert_relation_with_mode(
                        c,
                        parent,
                        child,
                        RelationKind::SeasonOf,
                        season_num,
                        overwrite,
                    )?;
                }
            }
            Ok(season_resolved.map(|(id, _)| id))
        }
        "show" => {
            let mut idents = Vec::new();
            if let Some(id) = item_tmdb.or(show_tmdb) {
                idents.push(MediaIdentifier::new("tmdb", format!("show:{id}")));
            }
            Ok(resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Show,
                    &event.title,
                    event.subtitle.clone(),
                    year,
                    json!({}),
                    idents,
                ),
                now_unix,
                overwrite,
            )?
            .map(|(id, _)| id))
        }
        _ => {
            let mut idents = Vec::new();
            if let Some(id) = item_tmdb {
                idents.push(MediaIdentifier::new("tmdb", format!("movie:{id}")));
            }
            Ok(resolve_or_upsert(
                c,
                item_input(
                    MediaKind::Movie,
                    &event.title,
                    event.subtitle.clone(),
                    year,
                    json!({}),
                    idents,
                ),
                now_unix,
                overwrite,
            )?
            .map(|(id, _)| id))
        }
    }
}

fn link_game_event(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    let overwrite = event.source != Source::Ingest;
    let meta = &event.meta;
    let mut idents = Vec::new();
    if let Some(id) = pos_i64(meta.get("igdb_id"), i64::MAX) {
        idents.push(MediaIdentifier::new("igdb", id.to_string()));
    }
    if let Some(id) =
        pos_i64(meta.get("steam_appid"), i64::MAX).or_else(|| pos_i64(meta.get("appid"), i64::MAX))
    {
        idents.push(MediaIdentifier::new("steam", id.to_string()));
    }
    if let Some(id) = pos_i64(meta.get("ra_game_id"), i64::MAX).or_else(|| {
        (event.source == Source::Retroachievements)
            .then(|| pos_i64(meta.get("game_id"), i64::MAX))
            .flatten()
    }) {
        idents.push(MediaIdentifier::new("ra", id.to_string()));
    }
    Ok(resolve_or_upsert(
        c,
        item_input(
            MediaKind::Game,
            &event.title,
            event.subtitle.clone(),
            year_from_meta(meta),
            json!({}),
            idents,
        ),
        now_unix,
        overwrite,
    )?
    .map(|(id, _)| id))
}

fn link_book_event(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    let overwrite = event.source != Source::Ingest;
    let meta = &event.meta;
    let mut idents = Vec::new();
    if let Some(id) = pos_i64(meta.get("hardcover_book_id"), i64::MAX)
        .or_else(|| pos_i64(meta.get("hardcover_id"), i64::MAX))
    {
        idents.push(MediaIdentifier::new("hc", id.to_string()));
    } else if let Some(slug) = non_empty_str(meta.get("hardcover_slug")) {
        idents.push(MediaIdentifier::new("hc", slug));
    }
    if let Some(isbn) = non_empty_str(meta.get("isbn13"))
        .or_else(|| non_empty_str(meta.get("isbn")))
        .or_else(|| non_empty_str(meta.get("isbn10")))
    {
        let digits: String = isbn
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .collect();
        if !digits.is_empty() {
            idents.push(MediaIdentifier::new("isbn", digits.to_ascii_uppercase()));
        }
    }
    Ok(resolve_or_upsert(
        c,
        item_input(
            MediaKind::Book,
            &event.title,
            event.subtitle.clone(),
            year_from_meta(meta),
            json!({}),
            idents,
        ),
        now_unix,
        overwrite,
    )?
    .map(|(id, _)| id))
}

fn link_listen_event(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    let overwrite = event.source != Source::Ingest;
    let meta = &event.meta;
    let artist_name = non_empty_str(meta.get("artist")).or_else(|| event.subtitle.clone());
    let album_name = non_empty_str(meta.get("album"));
    let artist_id = if let Some(ref artist) = artist_name {
        let mut idents = Vec::new();
        if let Some(mbid) = non_empty_str(meta.get("artist_mbid")) {
            idents.push(MediaIdentifier::new("mbid", format!("artist:{mbid}")));
        }
        resolve_or_upsert(
            c,
            item_input(MediaKind::Artist, artist, None, None, json!({}), idents),
            now_unix,
            overwrite,
        )?
        .map(|(id, _)| id)
    } else {
        None
    };
    let album_id = if let Some(ref album) = album_name {
        let mut idents = Vec::new();
        if let Some(mbid) = non_empty_str(meta.get("release_mbid"))
            .or_else(|| non_empty_str(meta.get("album_mbid")))
        {
            idents.push(MediaIdentifier::new("mbid", format!("album:{mbid}")));
        }
        let resolved = resolve_or_upsert(
            c,
            item_input(
                MediaKind::Album,
                album,
                artist_name.clone(),
                year_from_meta(meta),
                json!({}),
                idents,
            ),
            now_unix,
            overwrite,
        )?;
        if let (Some(parent), Some((child, existed))) = (artist_id.as_deref(), resolved.as_ref()) {
            if overwrite || !*existed {
                upsert_relation_with_mode(
                    c,
                    parent,
                    child,
                    RelationKind::AlbumOf,
                    None,
                    overwrite,
                )?;
            }
        }
        resolved.map(|(id, _)| id)
    } else {
        None
    };
    let mut track_idents = Vec::new();
    if let Some(mbid) = non_empty_str(meta.get("recording_mbid"))
        .or_else(|| non_empty_str(meta.get("track_mbid")))
        .or_else(|| non_empty_str(meta.get("mbid")))
    {
        track_idents.push(MediaIdentifier::new("mbid", format!("track:{mbid}")));
    }
    let track_resolved = resolve_or_upsert(
        c,
        item_input(
            MediaKind::Track,
            &event.title,
            artist_name,
            year_from_meta(meta),
            json!({ "album": album_name }),
            track_idents,
        ),
        now_unix,
        overwrite,
    )?;
    if let Some((child, existed)) = track_resolved.as_ref() {
        if overwrite || !*existed {
            if let Some(ref parent_album) = album_id {
                let pos = pos_i64(meta.get("track_number"), 10_000);
                upsert_relation_with_mode(
                    c,
                    parent_album,
                    child,
                    RelationKind::TrackOf,
                    pos,
                    overwrite,
                )?;
            } else if let Some(ref parent_artist) = artist_id {
                upsert_relation_with_mode(
                    c,
                    parent_artist,
                    child,
                    RelationKind::TrackOf,
                    None,
                    overwrite,
                )?;
            }
        }
    }
    Ok(track_resolved.map(|(id, _)| id))
}

/// Resolve or create the canonical `media_item` for `event` without touching `events`.
pub fn resolve_event_item(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    match event.event_type {
        EventType::Watch => link_watch_event(c, event, now_unix),
        EventType::Game => link_game_event(c, event, now_unix),
        EventType::Read => link_book_event(c, event, now_unix),
        EventType::Listen => link_listen_event(c, event, now_unix),
        _ => Ok(None),
    }
}

/// Resolve or create the canonical `media_item` for `event` and update `events.media_item_id`.
pub fn link_event(c: &Conn<'_>, event: &Event, now_unix: i64) -> Result<Option<String>> {
    let media_item_id = resolve_event_item(c, event, now_unix)?;
    if let Some(ref id) = media_item_id {
        c.execute(
            "UPDATE events SET media_item_id = ? WHERE id = ?",
            params![id, event.id],
        )?;
    }
    Ok(media_item_id)
}
