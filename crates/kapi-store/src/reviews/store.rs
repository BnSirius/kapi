//! SQL persistence and transactional local CRUD for reviews.
use super::{
    validate_body, validate_item_key, validate_rating, validate_title, visible_to_view, Kind,
    Review, Visibility,
};
use crate::views::View;
use crate::{Conn, Error, Result};
use kapi_model::Utc;
use rusqlite::{params, Row};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct UpsertInput {
    pub kind: Kind,
    pub item_key: String,
    pub title: String,
    pub rating: Option<u8>,
    pub body: String,
    pub spoiler: bool,
    pub visibility: Visibility,
}

pub(super) const SELECT_COLS: &str = "kind, item_key, title, rating, body, spoiler, visibility, \
                                      tombstone, created_at, updated_at, changed_at, by";

pub(super) fn row_to_review(r: &Row<'_>) -> rusqlite::Result<Review> {
    let kind_str: String = r.get(0)?;
    let kind = Kind::parse(&kind_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            "invalid review kind".into(),
        )
    })?;
    let vis_str: String = r.get(6)?;
    let visibility = Visibility::parse(&vis_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            rusqlite::types::Type::Text,
            "invalid review visibility".into(),
        )
    })?;
    let rating: Option<i64> = r.get(3)?;
    let rating = rating.and_then(|n| u8::try_from(n).ok());
    Ok(Review {
        kind,
        item_key: r.get(1)?,
        title: r.get(2)?,
        rating,
        body: r.get(4)?,
        spoiler: r.get::<_, i64>(5)? != 0,
        visibility,
        tombstone: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        changed_at: r.get(10)?,
        by: r.get(11)?,
    })
}

pub(super) fn get_raw(c: &Conn<'_>, kind: Kind, item_key: &str) -> Result<Option<Review>> {
    c.one(
        &format!("SELECT {SELECT_COLS} FROM reviews WHERE kind = ?1 AND item_key = ?2"),
        params![kind.name(), item_key],
        row_to_review,
    )
}

pub(super) fn write_row(c: &Conn<'_>, review: &Review) -> Result<()> {
    c.execute(
        "INSERT INTO reviews (kind, item_key, title, rating, body, spoiler, visibility, \
         tombstone, created_at, updated_at, changed_at, by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
         ON CONFLICT(kind, item_key) DO UPDATE SET \
           title = excluded.title, \
           rating = excluded.rating, \
           body = excluded.body, \
           spoiler = excluded.spoiler, \
           visibility = excluded.visibility, \
           tombstone = excluded.tombstone, \
           created_at = excluded.created_at, \
           updated_at = excluded.updated_at, \
           changed_at = excluded.changed_at, \
           by = excluded.by",
        params![
            review.kind.name(),
            review.item_key,
            review.title,
            review.rating.map(i64::from),
            review.body,
            i64::from(review.spoiler),
            review.visibility.name(),
            i64::from(review.tombstone),
            review.created_at,
            review.updated_at,
            review.changed_at,
            review.by,
        ],
    )?;
    Ok(())
}

fn local_device(c: &Conn<'_>) -> Result<String> {
    Ok(match c.setting_json("device_id")? {
        Some(Value::String(id)) => id,
        _ => String::new(),
    })
}

/// Time of a local change: `now`, but always strictly after any stored `changed_at`
/// (a remote peer with a fast clock must never make the owner's local action lose).
fn stamp(previous: Option<&str>, now: &str) -> String {
    match previous {
        Some(prev) if prev >= now => Utc::parse(prev)
            .ok()
            .and_then(|t| t.checked_add_micros(1))
            .map(Utc::timestamp)
            .unwrap_or_else(|| now.to_owned()),
        _ => now.to_owned(),
    }
}

fn after_local(c: &Conn<'_>, review: &Review, now: &str) -> Result<()> {
    let at = Utc::parse(now).unwrap_or_else(|_| Utc::now());
    if let Some(sync) = crate::sync_hooks::Emitter::open(c, at)? {
        sync.review_set(c, review.record())?;
    }
    crate::vds_cache::drop_reviews(c)
}

/// Create or update a review locally, queuing `review.set` in the same transaction.
pub fn upsert(c: &Conn<'_>, input: &UpsertInput, now: &str) -> Result<Review> {
    let item_key = validate_item_key(&input.item_key)?;
    let title = validate_title(&input.title)?;
    let rating = validate_rating(input.rating)?;
    let body = validate_body(&input.body)?;
    if rating.is_none() && body.is_empty() {
        return Err(Error::Value(
            "En az bir puan veya inceleme metni girilmeli".into(),
        ));
    }
    let now_ts = Utc::parse(now)?.timestamp();
    let existing = get_raw(c, input.kind, &item_key)?;
    let changed_at = stamp(existing.as_ref().map(|r| r.changed_at.as_str()), &now_ts);
    let created_at = match &existing {
        Some(prev) if !prev.tombstone => prev.created_at.clone(),
        _ => changed_at.clone(),
    };
    let by = local_device(c)?;
    let review = Review {
        kind: input.kind,
        item_key,
        title,
        rating,
        body,
        spoiler: input.spoiler,
        visibility: input.visibility,
        tombstone: false,
        created_at,
        updated_at: changed_at.clone(),
        changed_at,
        by,
    };
    write_row(c, &review)?;
    crate::changes::append_change_with_visibility_in(
        c,
        "review.updated",
        &format!("{}:{}", review.kind.name(), review.item_key),
        None,
        Some(review.visibility.name()),
    )?;
    after_local(c, &review, &now_ts)?;
    Ok(review)
}

/// Tombstone-delete a review locally, queuing `review.set` in the same transaction.
/// Returns `true` when an active review was tombstoned, `false` when already absent/tombstoned.
pub fn delete(c: &Conn<'_>, kind: Kind, item_key: &str, now: &str) -> Result<bool> {
    let item_key = validate_item_key(item_key)?;
    let now_ts = Utc::parse(now)?.timestamp();
    let Some(existing) = get_raw(c, kind, &item_key)? else {
        return Ok(false);
    };
    if existing.tombstone {
        return Ok(false);
    }
    let changed_at = stamp(Some(existing.changed_at.as_str()), &now_ts);
    let by = local_device(c)?;
    let tomb = Review::tombstone(
        kind,
        item_key,
        existing.created_at,
        changed_at.clone(),
        changed_at,
        by,
    );
    write_row(c, &tomb)?;
    crate::changes::append_change_with_visibility_in(
        c,
        "review.deleted",
        &format!("{}:{}", kind.name(), tomb.item_key),
        None,
        Some(existing.visibility.name()),
    )?;
    after_local(c, &tomb, &now_ts)?;
    Ok(true)
}

/// Fetch one live (non-tombstoned) review.
pub fn get(c: &Conn<'_>, kind: Kind, item_key: &str) -> Result<Option<Review>> {
    let item_key = validate_item_key(item_key)?;
    Ok(get_raw(c, kind, &item_key)?.filter(|r| !r.tombstone))
}

/// Fetch one review as seen by `view` (restricted views only see non-hidden `public` reviews).
pub fn get_for_view(
    c: &Conn<'_>,
    view: &View,
    kind: Kind,
    item_key: &str,
) -> Result<Option<Review>> {
    Ok(get(c, kind, item_key)?.filter(|r| visible_to_view(r, view)))
}

/// Whether a local review change is still unacknowledged in the outbox (cache mode reads
/// `/v1/reviews*` locally meanwhile so edits appear immediately).
pub fn has_pending(c: &Conn<'_>) -> Result<bool> {
    Ok(c.one(
        "SELECT 1 FROM sync_outbox WHERE type = 'review.set' LIMIT 1",
        [],
        |_| Ok(()),
    )?
    .is_some())
}
