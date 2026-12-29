//! Incremental cursor-based change feed (`GET /v1/changes`).
//!
//! Cursors encode `<view_fingerprint>:<last_seq>`, where `view_fingerprint` is a SHA-256 prefix
//! of the caller's view policy (allowed event types and hide rules). Changing view rules or
//! allowed event types invalidates existing cursors (`ChangesError::CursorExpired`).
use crate::ingest::event_from_row;
use crate::queries::ViewPolicy;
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

#[derive(Debug)]
pub enum ChangesError {
    InvalidCursor,
    CursorExpired,
    Store(Error),
}

impl From<Error> for ChangesError {
    fn from(err: Error) -> Self {
        Self::Store(err)
    }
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

/// Return the latest `change_log.seq` inside an active transaction (`0` when empty).
pub(crate) fn latest_change_seq_in(c: &Conn<'_>) -> Result<i64> {
    let seq = c.one("SELECT COALESCE(MAX(seq), 0) FROM change_log", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(seq.unwrap_or(0))
}

/// Return the latest `change_log.seq` (`0` when empty).
pub fn latest_change_seq(db: &Database) -> Result<i64> {
    db.read(latest_change_seq_in)
}

/// Read raw `change_log` entries strictly after `after_seq`, ordered `seq ASC`.
///
/// Intended for internal owner-level workers (such as the opt-in webhook delivery runner).
pub fn list_raw_changes_after(
    db: &Database,
    after_seq: i64,
    limit: usize,
) -> Result<Vec<ChangeEntry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let cap = limit.min(MAX_SCAN_ROWS) as i64;
    db.read(|c| {
        c.all(
            "SELECT seq, kind, entity_id, created_at \
             FROM change_log WHERE seq > ? ORDER BY seq ASC LIMIT ?",
            params![after_seq, cap],
            |r| {
                Ok(ChangeEntry {
                    seq: r.get(0)?,
                    kind: r.get(1)?,
                    id: r.get(2)?,
                    created_at: r.get(3)?,
                })
            },
        )
    })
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
    policy: Option<&dyn ViewPolicy>,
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
    let Some(policy) = policy else {
        return Ok(false);
    };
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
    Ok(policy.event_allowed(view, &event))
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
    policy: Option<&dyn ViewPolicy>,
    allowed_types: &std::collections::BTreeSet<String>,
    row: &RawChange,
) -> Result<bool> {
    match row.kind.as_str() {
        "event.created" => event_visible_to_view(
            c,
            view,
            policy,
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
    policy: Option<&dyn ViewPolicy>,
    cursor: Option<&str>,
    limit: usize,
) -> std::result::Result<ChangePage, ChangesError> {
    let fp = view_fingerprint(view);
    let mut last_seq = parse_cursor(cursor, &fp)?;
    let limit = limit.clamp(1, MAX_LIMIT);
    let allowed_types = view.visible_event_types();

    db.read(|c| {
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
                if change_visible(c, view, policy, &allowed_types, &row)? {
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
    })
    .map_err(ChangesError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::Ingest;
    use crate::views::ViewStore;
    use crate::{KdfParams, Vault};
    use kapi_model::Event;
    use std::sync::Arc;

    #[test]
    fn restricted_view_without_policy_fails_closed_for_events() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(
            dir.path(),
            "synthetic-changes-pass",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Arc::new(
            Database::open_with(vault, dir.path().join("kapi.db"), &|| {
                Ok("00000000-0000-4000-8000-000000000001".into())
            })
            .unwrap(),
        );
        let ingest = Ingest::new(Arc::clone(&db));
        let event = Event::from_value(&json!({
            "id": "chg-fail-closed-1",
            "kind": "span",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "lastfm:chg-fail-closed-1",
            "title": "Track",
            "subtitle": "Artist",
            "started_at": "2026-11-01T20:00:00Z",
            "duration_s": 180,
            "meta": {"album": "Secret Album"}
        }))
        .unwrap();
        ingest.submit_events(&[event]).unwrap();

        let views = ViewStore::new(&db);
        let restricted = views
            .create("listen-only", &["listen"], &[], &[], false)
            .unwrap();
        let owner = views.resolve("owner").unwrap();

        // Missing policy on a restricted view must fail closed (never fall back to allow).
        let restricted_page = list_changes(&db, &restricted, None, None, 50).unwrap();
        assert!(restricted_page.changes.is_empty());

        // Owner view does not need a ViewPolicy and still sees the event.
        let owner_page = list_changes(&db, &owner, None, None, 50).unwrap();
        assert_eq!(owner_page.changes.len(), 1);
        assert_eq!(owner_page.changes[0].id, "chg-fail-closed-1");
    }
}
