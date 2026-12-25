//! 7.6 / K31 cache mode: the last answers the VDS gave this computer, kept in the encrypted
//! vault (`settings` rows under [`PREFIX`], so no extra table and nothing leaves the vault; like
//! the rest of the settings they are neither exported nor synchronized).
//!
//! One entry per request target (`/v1/path?canonical-query`), keyed by its SHA-256. The table is
//! bounded twice: an entry larger than [`MAX_ENTRY_BYTES`] is not kept, and at most
//! [`MAX_ENTRIES`] live at once; inserting past that drops the least recently used. A hit
//! refreshes the use time (not the fetch time, which is what the stale marker reports).
use crate::{Conn, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PREFIX: &str = "vds.cache:";
/// Largest body kept per entry.
pub const MAX_ENTRY_BYTES: usize = 1 << 20;
/// Most entries kept.
pub const MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    /// RFC 3339 UTC time the VDS answered.
    pub fetched_at: String,
    pub body: Vec<u8>,
}

fn key_of(target: &str) -> String {
    format!("{PREFIX}{}", hex::encode(Sha256::digest(target.as_bytes())))
}

/// Keeps `body` (a JSON document) as the answer for `target`. Returns `false` when it is too
/// large or not valid UTF-8 (nothing is stored then).
pub fn put(
    c: &Conn<'_>,
    target: &str,
    fetched_at: &str,
    body: &[u8],
    used_at: i64,
) -> Result<bool> {
    let Ok(text) = std::str::from_utf8(body) else {
        return Ok(false);
    };
    if body.len() > MAX_ENTRY_BYTES {
        return Ok(false);
    }
    let key = key_of(target);
    c.put_setting_json(
        &key,
        &json!({"v": 1, "at": fetched_at, "u": used_at, "b": text,
            "p": target.split('?').next().unwrap_or_default()}),
    )?;
    let like = format!("{PREFIX}%");
    let count: i64 = c
        .one(
            "SELECT COUNT(*) FROM settings WHERE key LIKE ?",
            [like.as_str()],
            |r| r.get(0),
        )?
        .unwrap_or(0);
    let excess = count - MAX_ENTRIES as i64;
    if excess > 0 {
        c.execute(
            "DELETE FROM settings WHERE key IN (SELECT key FROM settings WHERE key LIKE ?1 \
             AND key <> ?2 ORDER BY json_extract(value_json, '$.u') ASC, key ASC LIMIT ?3)",
            rusqlite::params![like, key, excess],
        )?;
    }
    Ok(true)
}

/// The kept answer for `target`, refreshing its use time.
pub fn get(c: &Conn<'_>, target: &str, used_at: i64) -> Result<Option<Cached>> {
    let key = key_of(target);
    let Some(Value::Object(mut map)) = c.setting_json(&key)? else {
        return Ok(None);
    };
    let (Some(at), Some(body)) = (
        map.get("at").and_then(Value::as_str).map(str::to_owned),
        map.get("b")
            .and_then(Value::as_str)
            .map(|b| b.as_bytes().to_vec()),
    ) else {
        return Ok(None);
    };
    map.insert("u".into(), json!(used_at));
    c.put_setting_json(&key, &Value::Object(map))?;
    Ok(Some(Cached {
        fetched_at: at,
        body,
    }))
}

/// Entries kept right now.
pub fn count(c: &Conn<'_>) -> Result<usize> {
    let like = format!("{PREFIX}%");
    Ok(c.one(
        "SELECT COUNT(*) FROM settings WHERE key LIKE ?",
        [like.as_str()],
        |r| r.get::<_, i64>(0),
    )?
    .unwrap_or(0) as usize)
}

/// Drops every kept answer.
pub fn clear(c: &Conn<'_>) -> Result<()> {
    let like = format!("{PREFIX}%");
    c.execute("DELETE FROM settings WHERE key LIKE ?", [like.as_str()])?;
    Ok(())
}

/// The watch-list read (K35): the one answer a local follow change makes stale at once.
pub const FOLLOWS_PATH: &str = "/v1/discover/follows";
/// The review reads: any local review write/delete makes cached `/v1/reviews*` answers stale.
pub const REVIEWS_PREFIX: &str = "/v1/reviews";

/// Drops the kept answers of [`FOLLOWS_PATH`] (any query).
pub(crate) fn drop_follows(c: &Conn<'_>) -> Result<()> {
    c.execute(
        "DELETE FROM settings WHERE key LIKE ?1 AND json_extract(value_json, '$.p') = ?2",
        rusqlite::params![format!("{PREFIX}%"), FOLLOWS_PATH],
    )?;
    Ok(())
}

/// Drops the kept answers of `/v1/reviews` and `/v1/reviews/*` (any query).
pub(crate) fn drop_reviews(c: &Conn<'_>) -> Result<()> {
    c.execute(
        "DELETE FROM settings WHERE key LIKE ?1 \
         AND (json_extract(value_json, '$.p') = ?2 OR json_extract(value_json, '$.p') LIKE ?3)",
        rusqlite::params![
            format!("{PREFIX}%"),
            REVIEWS_PREFIX,
            format!("{REVIEWS_PREFIX}/%")
        ],
    )?;
    Ok(())
}
