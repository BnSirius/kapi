//! Incremental cursor-based change feed (`GET /v1/changes`).
//!
//! Cursors encode `<view_fingerprint>:<last_seq>`, where `view_fingerprint` is a SHA-256 prefix
//! of the caller's view policy (allowed event types and hide rules). Changing view rules or
//! allowed event types invalidates existing cursors (`ChangesError::CursorExpired`).
use crate::ingest::event_from_row;
use crate::reviews;
use crate::views::View;
use crate::{Conn, Database, Error, Result};
use kapi_model::Utc;
use rusqlite::params;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
const FINGERPRINT_HEX_LEN: usize = 16;
const MAX_SCAN_ROWS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesError {
    InvalidCursor,
    CursorExpired,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChangeEntry {
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChangePage {
    pub changes: Vec<ChangeEntry>,
    pub next_cursor: String,
    pub has_more: bool,
}

/// Deterministic SHA-256 prefix summarizing a view's access policy.
pub fn view_fingerprint(view: &View) -> String {
    let allowed: Vec<String> = view.visible_event_types().into_iter().collect();
    let mut rules: Vec<(&str, &str)> = view
        .rules
        .iter()
        .map(|(f, v)| (f.as_str(), v.as_str()))
        .collect();
    rules.sort_unstable();
    let material = json!({
        "id": view.id,
        "event_types": allowed,
        "rules": rules,
    });
    let bytes = serde_json::to_vec(&material).unwrap_or_default();
    let digest = hex::encode(Sha256::digest(&bytes));
    digest[..FINGERPRINT_HEX_LEN].to_owned()
}

/// Parse `<view_fingerprint>:<last_seq>` and verify it matches `expected_fp`.
pub fn parse_cursor(
    cursor: Option<&str>,
    expected_fp: &str,
) -> std::result::Result<i64, ChangesError> {
    let Some(raw) = cursor.filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    let (fp, seq_str) = raw.split_once(':').ok_or(ChangesError::InvalidCursor)?;
    if fp.len() != FINGERPRINT_HEX_LEN || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ChangesError::InvalidCursor);
    }
    let seq = seq_str
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 0)
        .ok_or(ChangesError::InvalidCursor)?;
    if !fp.eq_ignore_ascii_case(expected_fp) {
        return Err(ChangesError::CursorExpired);
    }
    Ok(seq)
}

/// Append a change-log row inside the caller's active transaction.
pub fn append_change_in(
    c: &Conn<'_>,
    kind: &str,
    entity_id: &str,
    event_type: Option<&str>,
) -> Result<i64> {
    let created_at = Utc::now().micros().div_euclid(1_000_000);
    c.execute(
        "INSERT INTO change_log (kind, entity_id, event_type, created_at) VALUES (?, ?, ?, ?)",
        params![kind, entity_id, event_type, created_at],
    )?;
    let seq = c.one("SELECT last_insert_rowid()", [], |r| r.get::<_, i64>(0))?;
    Ok(seq.unwrap_or(0))
}

struct RawChange {
    seq: i64,
    kind: String,
    entity_id: String,
    event_type: Option<String>,
    created_at: i64,
}

fn event_visible_to_view(
    c: &Conn<'_>,
    view: &View,
    allowed_types: &std::collections::BTreeSet<String>,
    entity_id: &str,
    event_type: Option<&str>,
) -> Result<bool> {
    let Some(ev_type) = event_type else {
        return Ok(false);
    };
    if !allowed_types.contains(ev_type) {
        return Ok(false);
    }
    if view.id == "owner" {
        return Ok(true);
    }
    let Some(row) = c.one(
        &format!(
            "SELECT {} FROM events WHERE id = ?",
            crate::ingest::EVENT_COLUMNS
        ),
        [entity_id],
        event_from_row,
    )?
    else {
        return Ok(false);
    };
    let event = row?;
    Ok(!crate::ingest::Ingest::matches_event_rules(
        &view.rules,
        &event,
    ))
}

fn review_visible_to_view(c: &Conn<'_>, view: &View, entity_id: &str) -> Result<bool> {
    let Some((kind_str, item_key)) = entity_id.split_once(':') else {
        return Ok(false);
    };
    let Some(kind) = reviews::Kind::parse(kind_str) else {
        return Ok(false);
    };
    Ok(reviews::get_for_view(c, view, kind, item_key)?.is_some())
}

fn change_visible(
    c: &Conn<'_>,
    view: &View,
    allowed_types: &std::collections::BTreeSet<String>,
    row: &RawChange,
) -> Result<bool> {
    match row.kind.as_str() {
        "event.created" => event_visible_to_view(
            c,
            view,
            allowed_types,
            &row.entity_id,
            row.event_type.as_deref(),
        ),
        "review.updated" => {
            if view.id == "owner" {
                Ok(true)
            } else {
                review_visible_to_view(c, view, &row.entity_id)
            }
        }
        // Never leak deletions of private/hidden reviews or internal source/sync events to
        // restricted views.
        "review.deleted" | "source.failed" | "sync.completed" => Ok(view.id == "owner"),
        _ => Ok(view.id == "owner"),
    }
}

/// Read a page of changes visible to `view` strictly after `cursor`.
pub fn list_changes(
    db: &Database,
    view: &View,
    cursor: Option<&str>,
    limit: usize,
) -> std::result::Result<ChangePage, Result<ChangesError>> {
    let fp = view_fingerprint(view);
    let mut last_seq = match parse_cursor(cursor, &fp) {
        Ok(seq) => seq,
        Err(err) => return Err(Ok(err)),
    };
    let limit = limit.clamp(1, MAX_LIMIT);
    let allowed_types = view.visible_event_types();

    let result: Result<ChangePage> = db.read(|c| {
        let mut out = Vec::with_capacity(limit);
        let batch_size = limit.clamp(50, 500) as i64;
        let mut scanned: usize = 0;
        let mut has_more = false;

        loop {
            let rows = c.all(
                "SELECT seq, kind, entity_id, event_type, created_at \
                 FROM change_log WHERE seq > ? ORDER BY seq ASC LIMIT ?",
                params![last_seq, batch_size],
                |r| {
                    Ok(RawChange {
                        seq: r.get(0)?,
                        kind: r.get(1)?,
                        entity_id: r.get(2)?,
                        event_type: r.get(3)?,
                        created_at: r.get(4)?,
                    })
                },
            )?;
            if rows.is_empty() {
                break;
            }
            let exhausted = (rows.len() as i64) < batch_size;
            for row in rows {
                if out.len() >= limit || scanned >= MAX_SCAN_ROWS {
                    has_more = true;
                    break;
                }
                scanned += 1;
                last_seq = row.seq;
                if change_visible(c, view, &allowed_types, &row)? {
                    out.push(ChangeEntry {
                        seq: row.seq,
                        kind: row.kind,
                        id: row.entity_id,
                        created_at: row.created_at,
                    });
                }
            }
            if has_more || exhausted || scanned >= MAX_SCAN_ROWS {
                break;
            }
        }

        if !has_more {
            has_more = c
                .one(
                    "SELECT 1 FROM change_log WHERE seq > ? LIMIT 1",
                    [last_seq],
                    |_| Ok(()),
                )?
                .is_some();
        }

        Ok(ChangePage {
            changes: out,
            next_cursor: format!("{fp}:{last_seq}"),
            has_more,
        })
    });

    match result {
        Ok(page) => Ok(page),
        Err(err) => Err(Err(err)),
    }
}

/// Convenience helper for converting `list_changes` errors into store `Error`.
pub fn list_changes_err_to_store(err: Result<ChangesError>) -> Error {
    match err {
        Ok(ChangesError::InvalidCursor) => Error::Value("Geçersiz cursor".into()),
        Ok(ChangesError::CursorExpired) => Error::Conflict("CURSOR_EXPIRED".into()),
        Err(store_err) => store_err,
    }
}
