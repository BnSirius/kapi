//! View-scoped local search across `media_items` and `reviews`.
use super::queries::item_hidden_by_view;
use super::{media_item_from_row, MediaKind, MEDIA_ITEM_COLUMNS};
use crate::reviews;
use crate::views::View;
use crate::{Conn, Error, Result};
use kapi_model::normalize;
use rusqlite::types::Value as SqlValue;
use serde::Serialize;
use serde_json::Value;

pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 50;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SearchResult {
    pub query: String,
    pub items: Vec<Value>,
    pub reviews: Vec<Value>,
}

pub(crate) fn escape_like(input: &str) -> String {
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
) -> Result<SearchResult> {
    let norm = normalize(query);
    if norm.is_empty() || norm.chars().count() > 200 {
        return Err(Error::Value("Geçersiz arama sorgusu".into()));
    }
    let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let pattern = format!("%{}%", escape_like(&norm));
    let mut item_sql = format!(
        "SELECT {MEDIA_ITEM_COLUMNS} FROM media_items WHERE norm_title LIKE ?1 ESCAPE '\\'"
    );
    let mut item_args: Vec<SqlValue> = vec![SqlValue::Text(pattern)];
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
    let items: Vec<Value> = c
        .all(
            &item_sql,
            rusqlite::params_from_iter(item_args),
            media_item_from_row,
        )?
        .into_iter()
        .filter_map(Result::ok)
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
            query: Some(norm),
            limit: (limit * 4).min(reviews::MAX_LIMIT),
            ..Default::default()
        };
        let page = reviews::list(c, view, &review_filter)?;
        page.items
            .into_iter()
            .filter(|r| {
                allowed_types.as_ref().is_none_or(|allowed| {
                    let needed = match r.kind {
                        reviews::Kind::Show | reviews::Kind::Movie => "watch",
                        reviews::Kind::Game => "game",
                        reviews::Kind::Book => "read",
                    };
                    allowed.contains(needed)
                })
            })
            .take(limit)
            .map(|r| r.to_api_value())
            .collect()
    };
    Ok(SearchResult {
        query: query.trim().to_owned(),
        items,
        reviews: matching_reviews,
    })
}
