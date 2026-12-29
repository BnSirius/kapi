//! Show, movie, game and book reviews & ratings with opt-in public visibility and E2EE sync.
//!
//! * Default visibility is ALWAYS [`Visibility::Private`].
//! * Synchronization is last-writer-wins per `(kind, item_key)` via the sourceless
//!   `review.set` record (`kapi_sync::model::ReviewSet`): every row remembers `changed_at`
//!   and `by`; a remote change is applied only when `(changed_at, author)` is strictly greater
//!   than the stored pair, making import idempotent and order-independent.
//! * A local write always stamps `changed_at` strictly after any existing value (so a peer
//!   with a fast clock cannot override the owner's local action) and queues `review.set` inside
//!   the same SQLite transaction.
//! * Deletion writes a tombstone (`tombstone = 1, visibility = 'private', title = '',
//!   body = '', rating = NULL, spoiler = 0`) so older remote edits cannot resurrect a deleted
//!   review and nothing private lingers in the tombstone.
//! * Privacy rule: a review whose title (or canonical key) matches a `title`, `show`, or `game`
//!   hide rule on a non-owner view (including `public`) is NEVER returned to that view even if
//!   `visibility == 'public'`.
mod list;
mod store;
mod sync;
#[cfg(test)]
mod tests;

pub use kapi_model::review::{ReviewKind as Kind, ReviewVisibility as Visibility};
pub use list::{list, list_public, ListFilter, ListPage, Sort, MAX_SCAN_ROWS};
pub use store::{delete, get, get_for_view, has_pending, upsert, UpsertInput};
pub use sync::merge;

use crate::views::View;
use crate::{Error, Result};
use kapi_model::normalize;
use kapi_model::review::{
    is_valid_body, is_valid_item_key, is_valid_rating, is_valid_title, REVIEW_BODY_CHARS,
    REVIEW_ITEM_KEY_CHARS, REVIEW_TITLE_CHARS,
};
use kapi_sync::model::ReviewSet;
use serde_json::{json, Value};

pub const MAX_ITEM_KEY_CHARS: usize = REVIEW_ITEM_KEY_CHARS;
pub const MAX_TITLE_CHARS: usize = REVIEW_TITLE_CHARS;
pub const MAX_BODY_CHARS: usize = REVIEW_BODY_CHARS;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const MAX_PUBLIC_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub kind: Kind,
    pub item_key: String,
    pub title: String,
    pub rating: Option<u8>,
    pub body: String,
    pub spoiler: bool,
    pub visibility: Visibility,
    pub tombstone: bool,
    pub created_at: String,
    pub updated_at: String,
    pub changed_at: String,
    pub by: String,
}

impl Review {
    /// Canonical tombstone constructor shared by local deletion and remote LWW sync.
    pub fn tombstone(
        kind: Kind,
        item_key: String,
        created_at: String,
        updated_at: String,
        changed_at: String,
        by: String,
    ) -> Self {
        Self {
            kind,
            item_key,
            title: String::new(),
            rating: None,
            body: String::new(),
            spoiler: false,
            visibility: Visibility::Private,
            tombstone: true,
            created_at,
            updated_at,
            changed_at,
            by,
        }
    }

    /// Wire body for the sourceless `review.set` sync record.
    pub fn record(&self) -> ReviewSet {
        ReviewSet {
            kind: self.kind.name().to_owned(),
            item_key: self.item_key.clone(),
            title: self.title.clone(),
            rating: self.rating,
            body: self.body.clone(),
            spoiler: self.spoiler,
            visibility: self.visibility.name().to_owned(),
            tombstone: self.tombstone,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            changed_at: self.changed_at.clone(),
        }
    }

    /// JSON representation for authenticated `/v1/reviews*` routes (never exposes `by` or
    /// internal sync fields).
    pub fn to_api_value(&self) -> Value {
        json!({
            "kind": self.kind.name(),
            "item_key": self.item_key,
            "title": self.title,
            "rating": self.rating,
            "body": self.body,
            "spoiler": self.spoiler,
            "visibility": self.visibility.name(),
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }

    /// JSON representation for anonymous `/public/reviews` (public display fields only;
    /// `by`, `device_id`, `visibility`, `tombstone`, `changed_at` are never returned).
    pub fn to_public_value(&self) -> Value {
        json!({
            "kind": self.kind.name(),
            "item_key": self.item_key,
            "title": self.title,
            "rating": self.rating,
            "body": self.body,
            "spoiler": self.spoiler,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }

    pub(super) fn version(&self) -> (&str, &str) {
        (&self.changed_at, &self.by)
    }
}

// ---- validation & normalization ------------------------------------------------------------

pub fn validate_item_key(key: &str) -> Result<String> {
    if !is_valid_item_key(key) {
        return Err(Error::Value("Geçersiz inceleme anahtarı".into()));
    }
    Ok(key.to_owned())
}

pub fn validate_title(title: &str) -> Result<String> {
    if title.chars().any(char::is_control) {
        return Err(Error::Value("Geçersiz inceleme başlığı".into()));
    }
    let normalized = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if !is_valid_title(&normalized) {
        return Err(Error::Value("Geçersiz inceleme başlığı".into()));
    }
    Ok(normalized)
}

pub fn validate_rating(rating: Option<u8>) -> Result<Option<u8>> {
    if !is_valid_rating(rating) {
        return Err(Error::Value("Puan 1 ile 10 arasında olmalı".into()));
    }
    Ok(rating)
}

pub fn validate_body(body: &str) -> Result<String> {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if !is_valid_body(trimmed) {
        return Err(Error::Value("Geçersiz inceleme metni".into()));
    }
    Ok(trimmed.to_owned())
}

/// Checks whether `review` is blocked by any `title`/`show`/`game` hide rule of a view.
pub fn is_hidden_by_rules(review: &Review, rules: &[(String, String)]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let norm_title = normalize(&review.title);
    let norm_key = normalize(&review.item_key);
    let applicable_fields: &[&str] = match review.kind {
        Kind::Show | Kind::Movie => &["title", "show"],
        Kind::Game => &["title", "game"],
        Kind::Book => &["title"],
    };
    rules.iter().any(|(field, value_key)| {
        applicable_fields.contains(&field.as_str())
            && (!norm_title.is_empty() && value_key == &norm_title
                || !norm_key.is_empty() && value_key == &norm_key)
    })
}

/// Event type required on a non-owner view to read reviews of `kind`.
pub(crate) fn event_type_for_kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Show | Kind::Movie => "watch",
        Kind::Game => "game",
        Kind::Book => "read",
    }
}

fn visible_to_view_with_types(
    review: &Review,
    view: &View,
    allowed_types: Option<&std::collections::BTreeSet<String>>,
) -> bool {
    if review.tombstone {
        return false;
    }
    if view.id == "owner" {
        return true;
    }
    allowed_types.is_some_and(|allowed| allowed.contains(event_type_for_kind(review.kind)))
        && review.visibility == Visibility::Public
        && !is_hidden_by_rules(review, &view.rules)
}

/// Whether `view` is allowed to read `review`.
pub fn visible_to_view(review: &Review, view: &View) -> bool {
    let allowed = (view.id != "owner").then(|| view.visible_event_types());
    visible_to_view_with_types(review, view, allowed.as_ref())
}
