//! Bounded SQLCipher metadata/blob cache table (Python `media/service.py`: `cached`, `_put`).
//! Network enrichment and provider logic are outside R2.
use crate::{Database, Error, Result};
use kapi_model::json_text;
use serde_json::Value;

pub const MAX_ENTRIES: i64 = 2048;
pub const MAX_CACHE_BYTES: i64 = 128 * 1024 * 1024;
pub const MAX_METADATA_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq)]
pub struct CacheEntry {
    pub metadata: Value,
    pub image: Option<Vec<u8>>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub retry_at: f64,
}

impl CacheEntry {
    /// Whether the entry still counts as an answer at `now` (unix seconds). A permanent
    /// `not_found` (stored before it got a retry time) is asked again once, and a music entry
    /// that could not ask Last.fm (no key then) is asked again when a key exists now.
    pub fn is_live(&self, now: f64, lastfm_key: bool) -> bool {
        let status = self.metadata.get("status").and_then(Value::as_str);
        if status == Some("not_found") && self.retry_at == 0.0 {
            return false;
        }
        if lastfm_key && self.metadata.get("lastfm") == Some(&Value::Bool(false)) {
            return false;
        }
        self.retry_at == 0.0 || self.retry_at > now
    }
}

pub fn cached(db: &Database, content_id: &str) -> Result<Option<CacheEntry>> {
    db.read(|c| {
        c.one(
            "SELECT metadata_json, image, width, height, retry_at \
             FROM media_cache WHERE content_id = ?",
            [content_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, f64>(4)?,
                ))
            },
        )?
        .map(|(metadata, image, width, height, retry_at)| {
            Ok(CacheEntry {
                metadata: serde_json::from_str(&metadata)?,
                image,
                width,
                height,
                retry_at,
            })
        })
        .transpose()
    })
}

/// Store or replace one entry. Python raises `MediaError("response_limit" | "cache_full")`;
/// here those are `Error::Value` with the same reason text.
pub fn put(
    db: &Database,
    content_id: &str,
    metadata: &Value,
    image: Option<(&[u8], i64, i64)>,
    retry_at: f64,
) -> Result<()> {
    let encoded = json_text(metadata)?;
    if encoded.len() > MAX_METADATA_BYTES {
        return Err(Error::Value("response_limit".into()));
    }
    let (blob, width, height) = match image {
        Some((blob, width, height)) => (Some(blob), Some(width), Some(height)),
        None => (None, None, None),
    };
    db.transaction(|c| {
        let (count, size) = c
            .one(
                "SELECT COUNT(*), COALESCE(SUM(length(image)), 0) FROM media_cache",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?
            .ok_or(Error::Invalid)?;
        let old = c.one(
            "SELECT length(image) FROM media_cache WHERE content_id = ?",
            [content_id],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        let replaced = old.flatten().unwrap_or(0);
        let added = blob.map_or(0, |b| b.len() as i64);
        if (old.is_none() && count >= MAX_ENTRIES) || size - replaced + added > MAX_CACHE_BYTES {
            return Err(Error::Value("cache_full".into()));
        }
        c.execute(
            "INSERT INTO media_cache VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(content_id) \
             DO UPDATE SET metadata_json = excluded.metadata_json, image = excluded.image, \
             width = excluded.width, height = excluded.height, retry_at = excluded.retry_at",
            rusqlite::params![content_id, encoded, blob, width, height, retry_at],
        )?;
        Ok(())
    })
}
