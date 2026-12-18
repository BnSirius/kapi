//! Bounded SQLCipher metadata/blob cache table.
//! Network enrichment and provider logic are outside R2.
//!
//! The cache keeps the content of the most recent events: every entry carries `event_at`, the
//! time of the newest event it was stored for. A full cache makes room by dropping the entry
//! with the oldest `event_at`, and refuses (`cache_full`) an entry that is not newer than every
//! kept one, so walking the history backwards never pushes out what was just listened to.
use crate::{Database, Error, Result};
use kapi_model::{json_text, Utc};
use serde_json::Value;

pub const MAX_ENTRIES: i64 = 8192;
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

fn to_unix_seconds(at: Utc) -> f64 {
    at.micros() as f64 / 1e6
}

/// Only `floor` reads it back, as a planning hint: an unreadable value counts as the oldest.
fn from_unix_seconds(secs: f64) -> Utc {
    Utc::from_micros((secs * 1e6).round() as i64).unwrap_or(Utc::MIN)
}

/// The oldest `event_at` kept, once the cache is full (`None` while there is room): an entry
/// for an event at or before it would only be refused.
pub fn floor(db: &Database) -> Result<Option<Utc>> {
    db.read(|c| {
        c.one("SELECT COUNT(*), MIN(event_at) FROM media_cache", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
        })
        .map(|row| {
            row.and_then(|(count, min)| (count >= MAX_ENTRIES).then_some(min).flatten())
                .map(from_unix_seconds)
        })
    })
}

/// Store or replace one entry for an event at `event_at`. Errors are
/// `Error::Value("response_limit" | "cache_full")`; a replaced entry keeps the newer `event_at`.
pub fn put(
    db: &Database,
    content_id: &str,
    metadata: &Value,
    image: Option<(&[u8], i64, i64)>,
    retry_at: f64,
    event_at: Utc,
) -> Result<()> {
    let encoded = json_text(metadata)?;
    if encoded.len() > MAX_METADATA_BYTES {
        return Err(Error::Value("response_limit".into()));
    }
    let (blob, width, height) = match image {
        Some((blob, width, height)) => (Some(blob), Some(width), Some(height)),
        None => (None, None, None),
    };
    let event_at = to_unix_seconds(event_at);
    db.transaction(|c| {
        let old = c.one(
            "SELECT length(image) FROM media_cache WHERE content_id = ?",
            [content_id],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        let added = blob.map_or(0, |b| b.len() as i64);
        loop {
            let (count, size) = c
                .one(
                    "SELECT COUNT(*), COALESCE(SUM(length(image)), 0) FROM media_cache",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )?
                .ok_or(Error::Invalid)?;
            let replaced = old.flatten().unwrap_or(0);
            if !((old.is_none() && count >= MAX_ENTRIES)
                || size - replaced + added > MAX_CACHE_BYTES)
            {
                break;
            }
            let evicted = c.execute(
                "DELETE FROM media_cache WHERE content_id = (SELECT content_id FROM media_cache \
                 WHERE content_id <> ?1 AND event_at < ?2 ORDER BY event_at, content_id LIMIT 1)",
                rusqlite::params![content_id, event_at],
            )?;
            if evicted == 0 {
                return Err(Error::Value("cache_full".into()));
            }
        }
        c.execute(
            "INSERT INTO media_cache (content_id, metadata_json, image, width, height, retry_at, \
             event_at) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT(content_id) \
             DO UPDATE SET metadata_json = excluded.metadata_json, image = excluded.image, \
             width = excluded.width, height = excluded.height, retry_at = excluded.retry_at, \
             event_at = max(event_at, excluded.event_at)",
            rusqlite::params![content_id, encoded, blob, width, height, retry_at, event_at],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_times_round_trip_through_the_real_column() {
        let samples = [
            (Utc::from_unix_seconds(0).unwrap(), 0.0),
            (Utc::from_unix_seconds(100).unwrap(), 100.0),
            (Utc::from_unix_seconds(-86_400).unwrap(), -86_400.0),
            (Utc::from_unix_seconds(9_000_000_000).unwrap(), 9e9),
        ];
        for (at, secs) in samples {
            assert_eq!(to_unix_seconds(at), secs);
            assert_eq!(from_unix_seconds(secs), at);
        }
        let sub = Utc::parse("2026-11-15T12:30:00.123456Z").unwrap();
        assert_eq!(from_unix_seconds(to_unix_seconds(sub)), sub);
        assert_eq!(from_unix_seconds(f64::NAN), Utc::from_micros(0).unwrap());
        assert_eq!(from_unix_seconds(f64::INFINITY), Utc::MIN);
    }
}
