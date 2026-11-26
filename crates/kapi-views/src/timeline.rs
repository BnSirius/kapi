//! Timeline scope and bounded visible-page scan (F05), without SQL.
//!
//! `types_scope` is `queries.timeline`'s type intersection that runs *before*
//! any event query; `visible_page` is `_visible_timeline`: scan keyset batches
//! until a full **visible** page plus one lookahead exists, never emit a
//! partial page or a cursor derived from a hidden row.

use crate::view::{EventType, View, OWNER_ID};
use serde_json::Value;
use std::collections::BTreeSet;

pub const MAX_PAGE_LIMIT: usize = 500;
/// Candidate rows one restricted read may inspect (16 batches of 256).
pub const TIMELINE_ROW_BUDGET: usize = 4096;
pub const TIMELINE_BATCH: usize = 256;
/// SQLite VM instruction budget shared by all batches of one read.
pub const TIMELINE_SQL_STEPS: u64 = 2_000_000;
pub const TIMELINE_SQL_PROGRESS_INTERVAL: u64 = 1_000;
/// `GET /public/timeline` admission (process-wide): one in flight, a burst of
/// four and one new admission per second. Enforced by R4.
pub const PUBLIC_TIMELINE_CONCURRENCY: usize = 1;
pub const PUBLIC_TIMELINE_BURST: usize = 4;
pub const PUBLIC_TIMELINE_REFILL_PER_SECOND: usize = 1;

/// `limit` must be an integer in `1..=500`.
pub fn validate_limit(limit: i64) -> Result<usize, crate::ViewError> {
    usize::try_from(limit)
        .ok()
        .filter(|limit| (1..=MAX_PAGE_LIMIT).contains(limit))
        .ok_or(crate::ViewError::Invalid)
}

/// Which event types the query may select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeScope {
    /// No `type` clause (owner, nothing requested).
    Any,
    Only(BTreeSet<EventType>),
    /// Nothing can be visible: answer `{"items": [], "next_cursor": null}`
    /// **without** touching the event table (after all other validation).
    Empty,
}

/// Owner: the request as given. Everyone else: the request intersected with
/// the view's readable types (`achievement` is never public).
pub fn types_scope(view: &View, requested: Option<&BTreeSet<EventType>>) -> TypeScope {
    let selected = if view.id == OWNER_ID {
        requested.cloned()
    } else {
        let allowed = view.readable_event_types();
        Some(match requested {
            None => allowed,
            Some(requested) => requested.intersection(&allowed).copied().collect(),
        })
    };
    match selected {
        None => TypeScope::Any,
        Some(set) if set.is_empty() => TypeScope::Empty,
        Some(set) => TypeScope::Only(set),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanError<E> {
    /// Neither the end of the range nor a visible lookahead was proven within
    /// the row budget → HTTP 422, no partial page, no cursor.
    BudgetExceeded,
    /// `limit` was outside `1..=500`.
    BadLimit,
    /// The row source failed.
    Source(E),
}

#[derive(Debug, PartialEq, Eq)]
pub struct VisiblePage<T> {
    /// At most `limit` visible rows, in source order.
    pub items: Vec<T>,
    /// Another visible row exists after `items`. When true the cursor must be
    /// derived from `items.last()` — a *returned* row, never a hidden one.
    pub has_more: bool,
}

/// Scan for a visible page.
///
/// * `fetch(after, size)` returns up to `size` rows strictly after the keyset
///   anchor `after` (`None` = from the start), in timeline order.
/// * `event_of` exposes a row's event projection; `anchor_of` its keyset anchor
///   (e.g. `(started_at, id)`). The anchor of a batch is its **last fetched
///   row, visible or not**, so hidden rows are skipped without being returned.
pub fn visible_page<T, A, E>(
    view: &View,
    limit: usize,
    mut fetch: impl FnMut(Option<&A>, usize) -> Result<Vec<T>, E>,
    event_of: impl Fn(&T) -> &Value,
    anchor_of: impl Fn(&T) -> A,
) -> Result<VisiblePage<T>, ScanError<E>> {
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(ScanError::BadLimit);
    }
    let mut items: Vec<T> = Vec::new();
    let mut after: Option<A> = None;
    let mut remaining = TIMELINE_ROW_BUDGET;
    while remaining > 0 {
        let size = remaining.min(TIMELINE_BATCH);
        let mut batch = fetch(after.as_ref(), size).map_err(ScanError::Source)?;
        batch.truncate(size); // a misbehaving source cannot enlarge the budget
        remaining -= batch.len();
        let exhausted = batch.len() < size;
        let anchor = batch.last().map(&anchor_of);
        for row in batch {
            if view.event_allowed(event_of(&row)) {
                items.push(row);
                if items.len() > limit {
                    items.truncate(limit);
                    return Ok(VisiblePage {
                        items,
                        has_more: true,
                    });
                }
            }
        }
        if exhausted {
            return Ok(VisiblePage {
                items,
                has_more: false,
            });
        }
        after = anchor;
    }
    // Neither EOF nor a visible lookahead is known: never emit a partial page
    // or a cursor derived from a hidden row — even if the range holds exactly
    // `TIMELINE_ROW_BUDGET` rows.
    Err(ScanError::BudgetExceeded)
}
