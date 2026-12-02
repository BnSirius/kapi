//! Track length cache (K33): how long a track is, looked up by the background media job
//! (MusicBrainz recording length, then Last.fm `track.getInfo`) or sent by a scrobbling client,
//! and used only to put an
//! *estimated* duration on listens whose source did not say how long they lasted.
//!
//! One row per normalized `(artist, title)`. A found length is kept for good; a miss
//! (`length_s IS NULL`) is only a retry time, so a track is not asked again before it. The table is
//! bounded ([`MAX_ENTRIES`]; the oldest answer makes room) and lives in the encrypted vault; it
//! is derived data and neither exported nor synchronized.
use crate::{Conn, Database, Error, Result};
use kapi_model::{normalize, py_strip, Event, EventType};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub const MAX_ENTRIES: i64 = 20_000;
/// A track longer than a day is a bad answer, not a length.
pub const MAX_LENGTH_S: i64 = 86_400;
/// Longest artist or title that is looked up (the same bound the media targets use).
const MAX_TEXT: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub length_s: Option<i64>,
    pub retry_at: f64,
}

impl Entry {
    /// A found length is final; a miss counts until its retry time.
    pub fn is_live(&self, now: f64) -> bool {
        self.length_s.is_some() || self.retry_at > now
    }
}

fn clean(text: &str) -> Option<String> {
    (!py_strip(text).is_empty() && text.chars().count() <= MAX_TEXT).then(|| normalize(text))
}

/// The normalized `(artist, title)` a listen is looked up by (`None`: nothing usable to ask).
pub fn event_track(event: &Event) -> Option<(String, String)> {
    if event.event_type != EventType::Listen {
        return None;
    }
    let from_meta = match event.meta.get("artist") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    let artist = from_meta.or(event.subtitle.as_deref())?;
    Some((clean(artist)?, clean(&event.title)?))
}

/// Cache key of a normalized `(artist, title)`.
pub fn key(artist: &str, title: &str) -> String {
    let text = serde_json::json!([artist, title]).to_string();
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Cache key of a listen event.
pub fn event_key(event: &Event) -> Option<String> {
    event_track(event).map(|(artist, title)| key(&artist, &title))
}

pub fn get(db: &Database, key: &str) -> Result<Option<Entry>> {
    db.read(|c| {
        c.one(
            "SELECT length_s, retry_at FROM track_lengths WHERE track_key = ?",
            [key],
            |r| {
                Ok(Entry {
                    length_s: r.get(0)?,
                    retry_at: r.get(1)?,
                })
            },
        )
    })
}

/// Store an answer. `length_s` outside `1..=MAX_LENGTH_S` is refused; `None` records a miss
/// that may be asked again at `retry_at`. `source` is `musicbrainz`, `lastfm` (a looked-up
/// length), `client` (the track length a scrobbling client sent, see [`put_client`]) or `none`
/// (a miss).
pub fn put(
    db: &Database,
    key: &str,
    length_s: Option<i64>,
    source: &str,
    retry_at: f64,
    now: f64,
) -> Result<()> {
    write(db, key, length_s, source, retry_at, now, false).map(|_| ())
}

/// Record a track length a client sent (ListenBrainz `additional_info.duration_ms`: the length
/// of the track, not the time listened). A found length (any source) is never overwritten; a
/// cached miss is. Returns whether the row was written.
pub fn put_client(db: &Database, key: &str, length_s: i64, now: f64) -> Result<bool> {
    write(db, key, Some(length_s), "client", 0.0, now, true)
}

fn write(
    db: &Database,
    key: &str,
    length_s: Option<i64>,
    source: &str,
    retry_at: f64,
    now: f64,
    keep_found: bool,
) -> Result<bool> {
    if length_s.is_some_and(|s| !(1..=MAX_LENGTH_S).contains(&s)) {
        return Err(Error::Value("invalid_length".into()));
    }
    db.transaction(|c| {
        if keep_found
            && c.one(
                "SELECT 1 FROM track_lengths WHERE track_key = ? AND length_s IS NOT NULL",
                [key],
                |r| r.get::<_, i64>(0),
            )?
            .is_some()
        {
            return Ok(false);
        }
        let known = c
            .one(
                "SELECT 1 FROM track_lengths WHERE track_key = ?",
                [key],
                |r| r.get::<_, i64>(0),
            )?
            .is_some();
        if !known {
            let count = c
                .one("SELECT COUNT(*) FROM track_lengths", [], |r| {
                    r.get::<_, i64>(0)
                })?
                .unwrap_or(0);
            if count >= MAX_ENTRIES {
                c.execute(
                    "DELETE FROM track_lengths WHERE track_key IN \
                     (SELECT track_key FROM track_lengths ORDER BY checked_at, track_key LIMIT ?)",
                    [count - MAX_ENTRIES + 1],
                )?;
            }
        }
        c.execute(
            "INSERT INTO track_lengths (track_key, length_s, source, retry_at, checked_at) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(track_key) DO UPDATE SET \
             length_s = excluded.length_s, source = excluded.source, \
             retry_at = excluded.retry_at, checked_at = excluded.checked_at",
            rusqlite::params![key, length_s, source, retry_at, now],
        )?;
        Ok(true)
    })
}

/// The known lengths (seconds) among `keys`, in one query per 400 keys.
pub fn lengths(c: &Conn<'_>, keys: &[String]) -> Result<HashMap<String, i64>> {
    let mut found = HashMap::new();
    for chunk in keys.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let rows = c.all(
            &format!(
                "SELECT track_key, length_s FROM track_lengths \
                 WHERE length_s IS NOT NULL AND track_key IN ({marks})"
            ),
            rusqlite::params_from_iter(chunk.iter()),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )?;
        found.extend(rows);
    }
    Ok(found)
}
