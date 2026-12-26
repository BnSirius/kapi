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
use crate::views::View;
use crate::{Conn, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{normalize, Utc};
use kapi_sync::model::{ReviewSet, REVIEW_BODY_CHARS, REVIEW_ITEM_KEY_CHARS, REVIEW_TITLE_CHARS};
use rusqlite::{params, Row};
use serde_json::{json, Value};

pub const MAX_ITEM_KEY_CHARS: usize = REVIEW_ITEM_KEY_CHARS;
pub const MAX_TITLE_CHARS: usize = REVIEW_TITLE_CHARS;
pub const MAX_BODY_CHARS: usize = REVIEW_BODY_CHARS;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const MAX_PUBLIC_LIMIT: usize = 100;
const MAX_CURSOR_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Show,
    Movie,
    Game,
    Book,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Movie => "movie",
            Self::Game => "game",
            Self::Book => "book",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "show" => Some(Self::Show),
            "movie" => Some(Self::Movie),
            "game" => Some(Self::Game),
            "book" => Some(Self::Book),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Private,
    Public,
}

impl Visibility {
    pub fn name(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "private" => Some(Self::Private),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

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

    fn version(&self) -> (&str, &str) {
        (&self.changed_at, &self.by)
    }
}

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

#[derive(Debug, Clone)]
pub struct ListFilter {
    pub kind: Option<Kind>,
    pub visibility: Option<Visibility>,
    pub min_rating: Option<u8>,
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

// ---- validation & normalization ------------------------------------------------------------

pub fn validate_item_key(key: &str) -> Result<String> {
    if !(1..=MAX_ITEM_KEY_CHARS).contains(&key.len())
        || key == "."
        || key == ".."
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':'))
    {
        return Err(Error::Value("Geçersiz inceleme anahtarı".into()));
    }
    Ok(key.to_owned())
}

pub fn validate_title(title: &str) -> Result<String> {
    if title.chars().any(char::is_control) {
        return Err(Error::Value("Geçersiz inceleme başlığı".into()));
    }
    let normalized = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars = normalized.chars().count();
    if !(1..=MAX_TITLE_CHARS).contains(&chars) {
        return Err(Error::Value("Geçersiz inceleme başlığı".into()));
    }
    Ok(normalized)
}

pub fn validate_rating(rating: Option<u8>) -> Result<Option<u8>> {
    match rating {
        None => Ok(None),
        Some(r) if (1..=10).contains(&r) => Ok(Some(r)),
        Some(_) => Err(Error::Value("Puan 1 ile 10 arasında olmalı".into())),
    }
}

pub fn validate_body(body: &str) -> Result<String> {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
        || trimmed.chars().count() > MAX_BODY_CHARS
    {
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

/// Whether `view` is allowed to read `review`.
pub fn visible_to_view(review: &Review, view: &View) -> bool {
    if review.tombstone {
        return false;
    }
    if view.id == "owner" {
        return true;
    }
    review.visibility == Visibility::Public && !is_hidden_by_rules(review, &view.rules)
}

// ---- cursors -------------------------------------------------------------------------------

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

fn passes_cursor(review: &Review, cursor: &Cursor) -> bool {
    match cursor {
        Cursor::Updated {
            updated_at,
            kind,
            item_key,
        } => {
            (
                std::cmp::Reverse(review.updated_at.as_str()),
                review.kind.name(),
                review.item_key.as_str(),
            ) > (
                std::cmp::Reverse(updated_at.as_str()),
                kind.name(),
                item_key.as_str(),
            )
        }
        Cursor::Rating {
            rating,
            updated_at,
            kind,
            item_key,
        } => {
            // Order: rating IS NULL ASC, rating DESC, updated_at DESC, kind ASC, item_key ASC
            let key = (
                review.rating.is_none(),
                std::cmp::Reverse(review.rating.unwrap_or(0)),
                std::cmp::Reverse(review.updated_at.as_str()),
                review.kind.name(),
                review.item_key.as_str(),
            );
            let cur = (
                rating.is_none(),
                std::cmp::Reverse(rating.unwrap_or(0)),
                std::cmp::Reverse(updated_at.as_str()),
                kind.name(),
                item_key.as_str(),
            );
            key > cur
        }
    }
}

// ---- SQL helpers ---------------------------------------------------------------------------

fn row_to_review(r: &Row<'_>) -> rusqlite::Result<Review> {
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

const SELECT_COLS: &str = "kind, item_key, title, rating, body, spoiler, visibility, tombstone, \
                           created_at, updated_at, changed_at, by";

fn get_raw(c: &Conn<'_>, kind: Kind, item_key: &str) -> Result<Option<Review>> {
    c.one(
        &format!("SELECT {SELECT_COLS} FROM reviews WHERE kind = ?1 AND item_key = ?2"),
        params![kind.name(), item_key],
        row_to_review,
    )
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

fn write_row(c: &Conn<'_>, review: &Review) -> Result<()> {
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

fn after_local(c: &Conn<'_>, review: &Review, now: &str) -> Result<()> {
    let at = Utc::parse(now).unwrap_or_else(|_| Utc::now());
    if let Some(sync) = crate::sync_hooks::Emitter::open(c, at)? {
        sync.review_set(c, review.record())?;
    }
    crate::vds_cache::drop_reviews(c)
}

// ---- CRUD & sync ---------------------------------------------------------------------------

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
    let tomb = Review {
        kind,
        item_key,
        title: String::new(),
        rating: None,
        body: String::new(),
        spoiler: false,
        visibility: Visibility::Private,
        tombstone: true,
        created_at: existing.created_at,
        updated_at: changed_at.clone(),
        changed_at,
        by,
    };
    write_row(c, &tomb)?;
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

/// List live reviews visible to `view` according to `filter`.
pub fn list(c: &Conn<'_>, view: &View, filter: &ListFilter) -> Result<ListPage> {
    let limit = filter.limit.clamp(1, MAX_LIMIT);
    if let Some(min) = filter.min_rating {
        if !(1..=10).contains(&min) {
            return Err(Error::Value("Puan 1 ile 10 arasında olmalı".into()));
        }
    }
    let cursor = match filter.cursor.as_deref() {
        Some(text) => Some(decode_cursor(text, filter.sort)?),
        None => None,
    };
    let effective_visibility = if view.id == "owner" {
        filter.visibility
    } else {
        Some(Visibility::Public)
    };
    let order_by = match filter.sort {
        Sort::Updated => "updated_at DESC, kind ASC, item_key ASC",
        Sort::Rating => "rating IS NULL ASC, rating DESC, updated_at DESC, kind ASC, item_key ASC",
    };
    let mut sql = format!("SELECT {SELECT_COLS} FROM reviews WHERE tombstone = 0");
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(kind) = filter.kind {
        args.push(rusqlite::types::Value::Text(kind.name().to_owned()));
        sql.push_str(&format!(" AND kind = ?{}", args.len()));
    }
    if let Some(vis) = effective_visibility {
        args.push(rusqlite::types::Value::Text(vis.name().to_owned()));
        sql.push_str(&format!(" AND visibility = ?{}", args.len()));
    }
    if let Some(min) = filter.min_rating {
        args.push(rusqlite::types::Value::Integer(i64::from(min)));
        sql.push_str(&format!(
            " AND rating IS NOT NULL AND rating >= ?{}",
            args.len()
        ));
    }
    sql.push_str(" ORDER BY ");
    sql.push_str(order_by);
    let rows = c.all(&sql, rusqlite::params_from_iter(args), row_to_review)?;
    let mut items = Vec::with_capacity(limit + 1);
    for review in rows {
        if !visible_to_view(&review, view) {
            continue;
        }
        if let Some(cur) = &cursor {
            if !passes_cursor(&review, cur) {
                continue;
            }
        }
        items.push(review);
        if items.len() > limit {
            break;
        }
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
        Review {
            kind,
            item_key,
            title: String::new(),
            rating: None,
            body: String::new(),
            spoiler: false,
            visibility: Visibility::Private,
            tombstone: true,
            created_at: set.created_at.clone(),
            updated_at: set.updated_at.clone(),
            changed_at: set.changed_at.clone(),
            by: author.to_owned(),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::ViewStore;
    use crate::{Database, KdfParams, Vault};

    const T1: &str = "2026-11-28T10:00:00.000000Z";
    const T2: &str = "2026-11-28T11:00:00.000000Z";
    const T3: &str = "2026-11-28T12:00:00.000000Z";

    fn open_db() -> (tempfile::TempDir, std::sync::Arc<Vault>, Database) {
        let dir = tempfile::tempdir().unwrap();
        let kdf = KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        let (vault, _) = Vault::create(dir.path(), "synthetic-pass-1", kdf).unwrap();
        let db = Database::open_with(vault.clone(), dir.path().join("kapi.db"), &|| {
            Ok("dev-local".into())
        })
        .unwrap();
        (dir, vault, db)
    }

    #[test]
    fn upsert_defaults_private_validates_bounds_and_tombstones() {
        let (_dir, _v, db) = open_db();
        // Default visibility is Private
        assert_eq!(Visibility::default(), Visibility::Private);
        let saved = db
            .transaction(|c| {
                upsert(
                    c,
                    &UpsertInput {
                        kind: Kind::Show,
                        item_key: "tmdb:1399".into(),
                        title: "  Örnek   Dizi ".into(),
                        rating: Some(9),
                        body: "  Harika sezon.\r\n\r\nİkinci satır.  ".into(),
                        spoiler: true,
                        visibility: Visibility::default(),
                    },
                    T1,
                )
            })
            .unwrap();
        assert_eq!(saved.visibility, Visibility::Private);
        assert_eq!(saved.title, "Örnek Dizi");
        assert_eq!(saved.body, "Harika sezon.\n\nİkinci satır.");
        assert!(saved.spoiler);

        // Neither rating nor body -> rejected
        let err = db.transaction(|c| {
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Movie,
                    item_key: "tmdb:550".into(),
                    title: "Boş Film".into(),
                    rating: None,
                    body: "   ".into(),
                    spoiler: false,
                    visibility: Visibility::Private,
                },
                T1,
            )
        });
        assert!(err.is_err());

        // Delete writes tombstone and clears body/rating/title/visibility
        assert!(db
            .transaction(|c| delete(c, Kind::Show, "tmdb:1399", T2))
            .unwrap());
        assert!(!db
            .transaction(|c| delete(c, Kind::Show, "tmdb:1399", T3))
            .unwrap());
        let live = db.read(|c| get(c, Kind::Show, "tmdb:1399")).unwrap();
        assert!(live.is_none());
        let raw = db
            .read(|c| get_raw(c, Kind::Show, "tmdb:1399"))
            .unwrap()
            .unwrap();
        assert!(raw.tombstone);
        assert_eq!(raw.visibility, Visibility::Private);
        assert_eq!(raw.body, "");
        assert_eq!(raw.title, "");
        assert_eq!(raw.rating, None);
    }

    #[test]
    fn list_public_respects_view_enabled_and_hide_rules() {
        let (_dir, _v, db) = open_db();
        let views = ViewStore::new(&db);
        // Public view disabled by default -> ViewMissing
        assert!(matches!(
            db.read(|c| list_public(c, &ListFilter::default())),
            Err(Error::ViewMissing)
        ));
        views
            .update("public", "Public", &["watch"], &[], &[], Some(true), false)
            .unwrap();
        views.rule("public", "show", "Gizli Dizi", false).unwrap();
        views.rule("public", "game", "Gizli Oyun", false).unwrap();
        views.rule("public", "title", "Gizli Film", false).unwrap();

        db.transaction(|c| {
            // Private review: never public
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Movie,
                    item_key: "tmdb:1".into(),
                    title: "Özel Film".into(),
                    rating: Some(8),
                    body: "Sadece bana".into(),
                    spoiler: false,
                    visibility: Visibility::Private,
                },
                T1,
            )?;
            // Public but hidden by show rule
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Show,
                    item_key: "tmdb:2".into(),
                    title: "GİZLİ DİZİ".into(),
                    rating: Some(7),
                    body: "Engelli dizi".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
            // Public but hidden by game rule
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Game,
                    item_key: "steam:3".into(),
                    title: "gizli oyun".into(),
                    rating: Some(10),
                    body: "Engelli oyun".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
            // Public but hidden by title rule
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Movie,
                    item_key: "tmdb:4".into(),
                    title: "Gizli Film".into(),
                    rating: Some(6),
                    body: "Engelli film".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
            // Public and allowed
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Game,
                    item_key: "steam:1245620".into(),
                    title: "Açık Oyun".into(),
                    rating: Some(9),
                    body: "Herkese açık".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T2,
            )?;
            Ok(())
        })
        .unwrap();

        let page = db.read(|c| list_public(c, &ListFilter::default())).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].item_key, "steam:1245620");
    }

    #[test]
    fn merge_lww_is_order_independent_and_local_stamp_wins_over_fast_clock() {
        let (_dir, _v, db) = open_db();
        let make = |title: &str, vis: &str, tomb: bool, changed: &str| ReviewSet {
            kind: "movie".into(),
            item_key: "tmdb:99".into(),
            title: if tomb { "".into() } else { title.into() },
            rating: if tomb { None } else { Some(8) },
            body: if tomb { "".into() } else { "Not".into() },
            spoiler: false,
            visibility: if tomb { "private".into() } else { vis.into() },
            tombstone: tomb,
            created_at: T1.into(),
            updated_at: changed.into(),
            changed_at: changed.into(),
        };
        let r1 = make("Bir", "private", false, T1);
        let r2 = make("İki", "public", false, T3);
        let r_old_tomb = make("", "private", true, T2);
        // Apply out of order: T3 then T1 then T2 -> T3 must win
        db.transaction(|c| {
            assert!(merge(c, &r2, "dev-b")?);
            assert!(!merge(c, &r1, "dev-a")?);
            assert!(!merge(c, &r_old_tomb, "dev-c")?);
            Ok(())
        })
        .unwrap();
        let got = db
            .read(|c| get(c, Kind::Movie, "tmdb:99"))
            .unwrap()
            .unwrap();
        assert_eq!(got.title, "İki");
        assert_eq!(got.visibility, Visibility::Public);

        // Local delete with an older clock T1 still stamps strictly after T3!
        assert!(db
            .transaction(|c| delete(c, Kind::Movie, "tmdb:99", T1))
            .unwrap());
        let raw = db
            .read(|c| get_raw(c, Kind::Movie, "tmdb:99"))
            .unwrap()
            .unwrap();
        assert!(raw.tombstone);
        assert!(raw.changed_at.as_str() > T3);
    }

    #[test]
    fn book_kind_round_trips_and_respects_title_hide_rule() {
        let (_dir, _v, db) = open_db();
        let views = ViewStore::new(&db);
        views
            .update("public", "Public", &["read"], &[], &[], Some(true), false)
            .unwrap();
        views.rule("public", "title", "Gizli Kitap", false).unwrap();

        assert_eq!(Kind::parse("book"), Some(Kind::Book));
        assert_eq!(Kind::Book.name(), "book");

        db.transaction(|c| {
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Book,
                    item_key: "hc:42".into(),
                    title: "Dune".into(),
                    rating: Some(10),
                    body: "Klasik bilim kurgu.".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Book,
                    item_key: "hc:43".into(),
                    title: "Gizli Kitap".into(),
                    rating: Some(5),
                    body: "Gizlenmeli.".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
            Ok(())
        })
        .unwrap();

        let page = db
            .read(|c| {
                list_public(
                    c,
                    &ListFilter {
                        kind: Some(Kind::Book),
                        ..ListFilter::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].kind, Kind::Book);
        assert_eq!(page.items[0].item_key, "hc:42");
    }
}
