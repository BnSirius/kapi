//! Last-writer-wins remote `review.set` synchronization.
use super::store::{get_raw, write_row};
use super::Visibility;
use super::{validate_body, validate_item_key, validate_rating, validate_title, Kind, Review};
use crate::{Conn, Result};
use kapi_sync::model::ReviewSet;

/// Apply a remote `review.set` record using LWW `(changed_at, author)`. Never queues anything.
pub fn merge(c: &Conn<'_>, set: &ReviewSet, author: &str) -> Result<bool> {
    let Some(kind) = Kind::parse(&set.kind) else {
        return Ok(false);
    };
    let Some(visibility) = Visibility::parse(&set.visibility) else {
        return Ok(false);
    };
    let item_key = match validate_item_key(&set.item_key) {
        Ok(k) => k,
        Err(_) => return Ok(false),
    };
    if let Some(existing) = get_raw(c, kind, &item_key)? {
        if existing.version() >= (set.changed_at.as_str(), author) {
            return Ok(false);
        }
    }
    let review = if set.tombstone {
        Review::tombstone(
            kind,
            item_key,
            set.created_at.clone(),
            set.updated_at.clone(),
            set.changed_at.clone(),
            author.to_owned(),
        )
    } else {
        let Ok(title) = validate_title(&set.title) else {
            return Ok(false);
        };
        let Ok(rating) = validate_rating(set.rating) else {
            return Ok(false);
        };
        let Ok(body) = validate_body(&set.body) else {
            return Ok(false);
        };
        if rating.is_none() && body.is_empty() {
            return Ok(false);
        }
        Review {
            kind,
            item_key,
            title,
            rating,
            body,
            spoiler: set.spoiler,
            visibility,
            tombstone: false,
            created_at: set.created_at.clone(),
            updated_at: set.updated_at.clone(),
            changed_at: set.changed_at.clone(),
            by: author.to_owned(),
        }
    };
    write_row(c, &review)?;
    Ok(true)
}
