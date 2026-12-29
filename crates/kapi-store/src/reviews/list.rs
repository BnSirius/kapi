//! SQL-backed bounded cursor pagination for review listings.
use super::store::{row_to_review, SELECT_COLS};
use super::{
    event_type_for_kind, validate_item_key, visible_to_view_with_types, Kind, Review, Visibility,
    DEFAULT_LIMIT, MAX_LIMIT, MAX_PUBLIC_LIMIT,
};
use crate::views::View;
use crate::{Conn, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{normalize, Utc};
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Value};

const MAX_CURSOR_BYTES: usize = 512;
const MIN_BATCH_SIZE: usize = 32;
const MAX_BATCH_SIZE: usize = 256;
pub const MAX_SCAN_ROWS: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Updated,
    Rating,
}

impl Sort {
    pub fn name(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Rating => "rating",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "updated" => Some(Self::Updated),
            "rating" => Some(Self::Rating),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ListFilter {
    pub kind: Option<Kind>,
    pub visibility: Option<Visibility>,
    pub min_rating: Option<u8>,
    pub query: Option<String>,
    pub sort: Sort,
    pub limit: usize,
    pub cursor: Option<String>,
}

impl Default for ListFilter {
    fn default() -> Self {
        Self {
            kind: None,
            visibility: None,
            min_rating: None,
            query: None,
            sort: Sort::Updated,
            limit: DEFAULT_LIMIT,
            cursor: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPage {
    pub items: Vec<Review>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone)]
enum Cursor {
    Updated {
        updated_at: String,
        kind: Kind,
        item_key: String,
    },
    Rating {
        rating: Option<u8>,
        updated_at: String,
        kind: Kind,
        item_key: String,
    },
}

fn cursor_from_review(sort: Sort, review: &Review) -> Cursor {
    match sort {
        Sort::Updated => Cursor::Updated {
            updated_at: review.updated_at.clone(),
            kind: review.kind,
            item_key: review.item_key.clone(),
        },
        Sort::Rating => Cursor::Rating {
            rating: review.rating,
            updated_at: review.updated_at.clone(),
            kind: review.kind,
            item_key: review.item_key.clone(),
        },
    }
}

fn encode_cursor(sort: Sort, review: &Review) -> String {
    let payload = match sort {
        Sort::Updated => json!(["u", review.updated_at, review.kind.name(), review.item_key]),
        Sort::Rating => json!([
            "r",
            review.rating,
            review.updated_at,
            review.kind.name(),
            review.item_key
        ]),
    };
    URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes())
}

#[cfg(test)]
pub(super) fn decode_cursor_item_key(text: &str, expected: Sort) -> Result<String> {
    Ok(match decode_cursor(text, expected)? {
        Cursor::Updated { item_key, .. } | Cursor::Rating { item_key, .. } => item_key,
    })
}

fn decode_cursor(text: &str, expected: Sort) -> Result<Cursor> {
    let bad = || Error::Value("Geçersiz imleç".into());
    if text.is_empty() || text.len() > MAX_CURSOR_BYTES {
        return Err(bad());
    }
    let raw = URL_SAFE_NO_PAD.decode(text).map_err(|_| bad())?;
    let val: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let arr = val.as_array().ok_or_else(bad)?;
    match expected {
        Sort::Updated => {
            if arr.len() != 4 || arr[0].as_str() != Some("u") {
                return Err(bad());
            }
            let updated_at = arr[1].as_str().ok_or_else(bad)?;
            Utc::parse(updated_at).map_err(|_| bad())?;
            let kind = arr[2].as_str().and_then(Kind::parse).ok_or_else(bad)?;
            let item_key = validate_item_key(arr[3].as_str().ok_or_else(bad)?)?;
            Ok(Cursor::Updated {
                updated_at: updated_at.to_owned(),
                kind,
                item_key,
            })
        }
        Sort::Rating => {
            if arr.len() != 5 || arr[0].as_str() != Some("r") {
                return Err(bad());
            }
            let rating = match &arr[1] {
                Value::Null => None,
                Value::Number(n) => {
                    let v = n.as_u64().ok_or_else(bad)?;
                    if !(1..=10).contains(&v) {
                        return Err(bad());
                    }
                    Some(v as u8)
                }
                _ => return Err(bad()),
            };
            let updated_at = arr[2].as_str().ok_or_else(bad)?;
            Utc::parse(updated_at).map_err(|_| bad())?;
            let kind = arr[3].as_str().and_then(Kind::parse).ok_or_else(bad)?;
            let item_key = validate_item_key(arr[4].as_str().ok_or_else(bad)?)?;
            Ok(Cursor::Rating {
                rating,
                updated_at: updated_at.to_owned(),
                kind,
                item_key,
            })
        }
    }
}

fn push_updated_after(
    sql: &mut String,
    args: &mut Vec<SqlValue>,
    updated_at: &str,
    kind: Kind,
    item_key: &str,
) {
    let u = args.len() + 1;
    args.push(SqlValue::Text(updated_at.to_owned()));
    let k = args.len() + 1;
    args.push(SqlValue::Text(kind.name().to_owned()));
    let i = args.len() + 1;
    args.push(SqlValue::Text(item_key.to_owned()));
    sql.push_str(&format!(
        "(updated_at < ?{u} OR (updated_at = ?{u} AND kind > ?{k}) \
         OR (updated_at = ?{u} AND kind = ?{k} AND item_key > ?{i}))"
    ));
}

fn push_cursor_predicate(sql: &mut String, args: &mut Vec<SqlValue>, cursor: &Cursor) {
    sql.push_str(" AND ");
    match cursor {
        Cursor::Updated {
            updated_at,
            kind,
            item_key,
        } => push_updated_after(sql, args, updated_at, *kind, item_key),
        Cursor::Rating {
            rating: Some(r),
            updated_at,
            kind,
            item_key,
        } => {
            let rp = args.len() + 1;
            args.push(SqlValue::Integer(i64::from(*r)));
            sql.push_str(&format!(
                "(rating IS NULL OR (rating IS NOT NULL AND rating < ?{rp}) OR (rating = ?{rp} AND "
            ));
            push_updated_after(sql, args, updated_at, *kind, item_key);
            sql.push_str("))");
        }
        Cursor::Rating {
            rating: None,
            updated_at,
            kind,
            item_key,
        } => {
            sql.push_str("(rating IS NULL AND ");
            push_updated_after(sql, args, updated_at, *kind, item_key);
            sql.push(')');
        }
    }
}

fn fetch_batch(
    c: &Conn<'_>,
    filter: &ListFilter,
    norm_query: Option<&str>,
    effective_visibility: Option<Visibility>,
    cursor: Option<&Cursor>,
    batch_size: usize,
) -> Result<Vec<Review>> {
    let order_by = match filter.sort {
        Sort::Updated => "updated_at DESC, kind ASC, item_key ASC",
        Sort::Rating => "rating IS NULL ASC, rating DESC, updated_at DESC, kind ASC, item_key ASC",
    };
    let mut sql = format!("SELECT {SELECT_COLS} FROM reviews WHERE tombstone = 0");
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(kind) = filter.kind {
        args.push(SqlValue::Text(kind.name().to_owned()));
        sql.push_str(&format!(" AND kind = ?{}", args.len()));
    }
    if let Some(vis) = effective_visibility {
        args.push(SqlValue::Text(vis.name().to_owned()));
        sql.push_str(&format!(" AND visibility = ?{}", args.len()));
    }
    if let Some(min) = filter.min_rating {
        args.push(SqlValue::Integer(i64::from(min)));
        sql.push_str(&format!(
            " AND rating IS NOT NULL AND rating >= ?{}",
            args.len()
        ));
    }
    // SQLite LOWER()/LIKE is ASCII-only; apply the SQL pre-filter for ASCII queries and
    // always confirm with full Unicode `normalize` below.
    if let Some(q) = norm_query.filter(|q| q.is_ascii()) {
        let pattern = format!("%{}%", crate::catalog::escape_like(q));
        let p = args.len() + 1;
        args.push(SqlValue::Text(pattern));
        sql.push_str(&format!(
            " AND (LOWER(title) LIKE ?{p} ESCAPE '\\' OR LOWER(body) LIKE ?{p} ESCAPE '\\')"
        ));
    }
    if let Some(cur) = cursor {
        push_cursor_predicate(&mut sql, &mut args, cur);
    }
    args.push(SqlValue::Integer(batch_size as i64));
    sql.push_str(&format!(" ORDER BY {order_by} LIMIT ?{}", args.len()));
    c.all(&sql, rusqlite::params_from_iter(args), row_to_review)
}

/// List live reviews visible to `view` according to `filter` using SQL-backed bounded batches.
pub fn list(c: &Conn<'_>, view: &View, filter: &ListFilter) -> Result<ListPage> {
    list_with_scan_cap(c, view, filter, MAX_SCAN_ROWS)
}

pub(super) fn list_with_scan_cap(
    c: &Conn<'_>,
    view: &View,
    filter: &ListFilter,
    max_scan_rows: usize,
) -> Result<ListPage> {
    let limit = filter.limit.clamp(1, MAX_LIMIT);
    if let Some(min) = filter.min_rating {
        if !(1..=10).contains(&min) {
            return Err(Error::Value("Puan 1 ile 10 arasında olmalı".into()));
        }
    }
    let norm_query = filter
        .query
        .as_deref()
        .map(normalize)
        .filter(|s| !s.is_empty());
    let cursor = match filter.cursor.as_deref() {
        Some(text) => Some(decode_cursor(text, filter.sort)?),
        None => None,
    };
    let allowed_types = (view.id != "owner").then(|| view.visible_event_types());
    if let Some(ref allowed) = allowed_types {
        let any_allowed = match filter.kind {
            Some(kind) => allowed.contains(event_type_for_kind(kind)),
            None => ["watch", "game", "read"]
                .iter()
                .any(|ev_type| allowed.contains(*ev_type)),
        };
        if !any_allowed {
            return Ok(ListPage {
                items: Vec::new(),
                next_cursor: None,
            });
        }
    }
    let effective_visibility = if view.id == "owner" {
        filter.visibility
    } else {
        Some(Visibility::Public)
    };
    let batch_size = (limit + 1).clamp(MIN_BATCH_SIZE, MAX_BATCH_SIZE);
    let mut items = Vec::with_capacity(limit + 1);
    let mut batch_cursor = cursor;
    let mut scanned: usize = 0;
    loop {
        let remaining = max_scan_rows.saturating_sub(scanned);
        if remaining == 0 {
            break;
        }
        let rows = fetch_batch(
            c,
            filter,
            norm_query.as_deref(),
            effective_visibility,
            batch_cursor.as_ref(),
            batch_size.min(remaining),
        )?;
        let fetched = rows.len();
        if fetched == 0 {
            break;
        }
        let last_raw = rows.last().map(|r| cursor_from_review(filter.sort, r));
        for review in rows {
            scanned += 1;
            if !visible_to_view_with_types(&review, view, allowed_types.as_ref()) {
                continue;
            }
            if let Some(ref q) = norm_query {
                if !normalize(&review.title).contains(q.as_str())
                    && !normalize(&review.body).contains(q.as_str())
                {
                    continue;
                }
            }
            items.push(review);
            if items.len() > limit {
                break;
            }
        }
        if items.len() > limit || fetched < batch_size || scanned >= max_scan_rows {
            break;
        }
        batch_cursor = last_raw;
    }
    let has_more = items.len() > limit;
    if has_more {
        items.pop();
    }
    let next_cursor = if has_more {
        items.last().map(|last| encode_cursor(filter.sort, last))
    } else {
        None
    };
    Ok(ListPage { items, next_cursor })
}

/// List public reviews gated by the built-in `public` view (returns `Err(Error::ViewMissing)`
/// when `public` is disabled) and filtered against `public`'s `view_rules` (`title`/`show`/`game`).
pub fn list_public(c: &Conn<'_>, filter: &ListFilter) -> Result<ListPage> {
    let public_view = crate::views::resolve_in(c, "public")?;
    let mut bounded = filter.clone();
    bounded.visibility = Some(Visibility::Public);
    bounded.limit = filter.limit.clamp(1, MAX_PUBLIC_LIMIT);
    list(c, &public_view, &bounded)
}
