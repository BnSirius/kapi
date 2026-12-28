//! Cursor-paginated indexed history queries for the persistent media catalog.
use super::queries::item_hidden_by_view;
use super::{load_item, validate_id};
use crate::ingest::{event_from_row, EVENT_COLUMNS};
use crate::queries::ViewPolicy;
use crate::views::View;
use crate::{Conn, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{Event, Utc};
use rusqlite::params;
use serde::Serialize;
use serde_json::{json, Value};

pub const DEFAULT_HISTORY_LIMIT: usize = 25;
pub const MAX_HISTORY_LIMIT: usize = 100;
const MAX_CURSOR_BYTES: usize = 512;
pub(super) const HISTORY_SCAN_BATCH: usize = 128;
pub(super) const HISTORY_ROW_BUDGET: usize = 4096;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryItem {
    pub id: String,
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub source: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub started_at: String,
    pub duration_s: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryPage {
    pub media_item_id: String,
    pub items: Vec<HistoryItem>,
    pub next_cursor: Option<String>,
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

fn event_to_history_item(event: &Event) -> HistoryItem {
    HistoryItem {
        id: event.id.clone(),
        event_type: event.event_type.as_str(),
        source: event.source.as_str(),
        title: event.title.clone(),
        subtitle: event.subtitle.clone(),
        started_at: event.started_at.timestamp(),
        duration_s: event.duration_s,
    }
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
) -> Result<Option<HistoryPage>> {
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
    let items: Vec<HistoryItem> = out.iter().map(event_to_history_item).collect();
    Ok(Some(HistoryPage {
        media_item_id: id.to_owned(),
        items,
        next_cursor,
    }))
}
