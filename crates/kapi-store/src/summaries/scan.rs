//! Indexed, keyset-paginated SQL batch readers for [`Steps`].
use super::steps::Steps;
use super::CHUNK;
use crate::ingest::{event_from_row, EVENT_COLUMNS};
use crate::track_length;
use crate::{Conn, Result};
use kapi_model::{Event, Utc};
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter};
use std::collections::HashMap;

/// Display name of a device (`Cihaz` when it never got one), cached for the job.
pub(super) fn device_label(
    cache: &mut HashMap<String, String>,
    c: &Conn<'_>,
    id: &str,
) -> Result<String> {
    if let Some(name) = cache.get(id) {
        return Ok(name.clone());
    }
    let name = c
        .one("SELECT name FROM devices WHERE id = ?", [id], |r| {
            r.get::<_, String>(0)
        })?
        .unwrap_or_else(|| "Cihaz".to_owned());
    cache.insert(id.to_owned(), name.clone());
    Ok(name)
}

/// K33: the cached track length of every listen in `batch` that carries no duration of its own
/// (never a duration the source reported; a track without a known length is simply absent).
pub(super) fn length_estimates(
    c: &Conn<'_>,
    batch: &[(Event, String)],
) -> Result<HashMap<String, i64>> {
    let keys: Vec<String> = batch
        .iter()
        .filter(|(event, _)| event.duration_s.is_none())
        .filter_map(|(event, _)| track_length::event_key(event))
        .collect();
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    track_length::lengths(c, &keys)
}

impl Steps {
    /// Four disjoint indexed ranges; never decode unrelated history. Each keyset follows
    /// its index. The Hardcover expression index finds corrected dates even when the
    /// retained timeline anchor is outside both periods.
    pub(super) fn event_batch(
        &self,
        c: &Conn<'_>,
        range: usize,
        kind: usize,
        after: Option<&(String, String)>,
    ) -> Result<Vec<(Event, String)>> {
        let (lo, hi) = (self.lo, self.hi);
        let single = range == 0 && self.per_type;
        let ordinary = "NOT (source = 'hardcover' AND type = 'read')";
        let finished = "json_extract(meta_json, '$.source_finished_at')";
        let text = |s: String| Sql::Text(s);
        // A continuation resumes at the previous page's last key: it *replaces* the period
        // start as the one lower bound of the index range. With the period start kept and the
        // key only as a row-value filter SQLite seeks to the period start on every page and
        // skips everything before the key, which makes a long scan quadratic.
        let resume = after.map(|(value, _)| value.clone());
        let (column, index, clause, mut values): (&str, &str, String, Vec<Sql>) = match range {
            0 => (
                "started_at",
                if single {
                    "events_type_time"
                } else {
                    "events_time"
                },
                format!("started_at >= ? AND started_at < ? AND {ordinary}"),
                vec![
                    text(resume.clone().unwrap_or_else(|| lo.timestamp())),
                    text(hi.timestamp()),
                ],
            ),
            1 => (
                "ended_at",
                "events_span_end",
                format!(
                    "ended_at {} ? AND started_at < ? AND {ordinary}",
                    if resume.is_some() { ">=" } else { ">" }
                ),
                vec![
                    text(resume.clone().unwrap_or_else(|| lo.timestamp())),
                    text(lo.timestamp()),
                ],
            ),
            2 => (
                finished,
                "events_book_finished",
                format!(
                    "source = 'hardcover' AND type = 'read' AND {finished} >= ? AND {finished} <= ?"
                ),
                vec![
                    text(resume.clone().unwrap_or_else(|| self.zone.date_text(lo))),
                    // Include the final local day when the cutoff is partway through it.
                    text(
                        self.zone
                            .date_text(hi.checked_add_micros(-1).unwrap_or(Utc::MIN)),
                    ),
                ],
            ),
            // A cached estimate can only reach the period from this bounded listen range.
            // Use the type/time index separately from spans with a stored end.
            _ => (
                "started_at",
                "events_type_time",
                "type = 'listen' AND started_at >= ? AND started_at < ? AND ended_at IS NULL"
                    .into(),
                vec![
                    text(resume.unwrap_or_else(|| {
                        lo.checked_add_seconds(-track_length::MAX_LENGTH_S)
                            .unwrap_or(Utc::MIN)
                            .timestamp()
                    })),
                    text(lo.timestamp()),
                ],
            ),
        };
        let type_clause = if range == 3 {
            String::new()
        } else if single {
            values.push(text(self.types[kind].clone()));
            " AND type = ?".to_owned()
        } else {
            values.extend(self.types.iter().cloned().map(Sql::Text));
            format!(" AND type IN ({})", vec!["?"; self.types.len()].join(","))
        };
        let device_clause = if self.device.is_some() {
            " AND device_id = ?"
        } else {
            ""
        };
        if let Some(device) = &self.device {
            values.push(text(device.clone()));
        }
        // (`events_type_time` has no `id`; the lower bound above lets it seek to the last row.)
        let keyset = match after {
            None => String::new(),
            Some(_) => format!(" AND ({column}, id) > (?, ?)"),
        };
        if let Some((value, id)) = after {
            values.push(text(value.clone()));
            values.push(text(id.clone()));
        }
        values.push(Sql::Integer(CHUNK as i64));
        let sql = format!(
            "SELECT {EVENT_COLUMNS}, {column} FROM events INDEXED BY {index} \
             WHERE {clause}{type_clause}{device_clause}{keyset} ORDER BY {column}, id LIMIT ?"
        );
        let rows = c.all(&sql, params_from_iter(values), |r| {
            let key: String = r.get(11)?;
            Ok((event_from_row(r)?, key))
        })?;
        rows.into_iter()
            .map(|(event, key)| Ok((event?, key)))
            .collect()
    }

    /// Listens before the period, oldest first (`events_type_time`, keyset on `(started_at, id)`).
    pub(super) fn history_batch(
        &self,
        c: &Conn<'_>,
        after: Option<&(String, String)>,
    ) -> Result<Vec<(Event, String)>> {
        let (from, id) = after.map_or((String::new(), String::new()), Clone::clone);
        let rows = c.all(
            &format!(
                "SELECT {EVENT_COLUMNS}, started_at FROM events INDEXED BY events_type_time \
                 WHERE type = 'listen' AND started_at >= ? AND started_at < ? \
                 AND (started_at, id) > (?, ?) ORDER BY started_at, id LIMIT ?"
            ),
            params![from, self.cur_span.0.timestamp(), from, id, CHUNK as i64],
            |r| {
                let key: String = r.get(11)?;
                Ok((event_from_row(r)?, key))
            },
        )?;
        rows.into_iter()
            .map(|(event, key)| Ok((event?, key)))
            .collect()
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn usage_batch(
        &self,
        c: &Conn<'_>,
        after: &[String; 4],
    ) -> Result<Vec<(String, String, String, String, String, i64)>> {
        c.all(
            "SELECT hour, kind, name_key, device_id, name, seconds FROM usage_hours \
             WHERE hour >= ? AND hour < ? AND (? IS NULL OR device_id = ?) \
             AND (hour, kind, name_key, device_id) > (?, ?, ?, ?) \
             ORDER BY hour, kind, name_key, device_id LIMIT ?",
            params![
                // the previous page's last hour is the lower bound (see `event_batch`)
                if after[0].is_empty() {
                    self.lo.timestamp()
                } else {
                    after[0].clone()
                },
                self.hi.timestamp(),
                self.device,
                self.device,
                after[0],
                after[1],
                after[2],
                after[3],
                CHUNK as i64,
            ],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
    }

    pub(super) fn work_batch(
        &self,
        c: &Conn<'_>,
        after: &[String; 2],
    ) -> Result<Vec<(String, String, String)>> {
        c.all(
            "SELECT json_extract(payload_json, '$.day'), item_key, payload_json \
             FROM source_snapshots WHERE source = 'superproductivity' AND kind = 'workday' \
             AND json_extract(payload_json, '$.day') >= ? \
             AND json_extract(payload_json, '$.day') < ? \
             AND (? IS NULL OR device_id = ?) \
             AND (json_extract(payload_json, '$.day'), item_key) > (?, ?) \
             ORDER BY json_extract(payload_json, '$.day'), item_key LIMIT ?",
            params![
                // the previous page's last day is the lower bound (see `event_batch`)
                if after[0].is_empty() {
                    self.zone.date_text(self.lo)
                } else {
                    after[0].clone()
                },
                self.zone.date_text(self.hi),
                self.device,
                self.device,
                after[0],
                after[1],
                CHUNK as i64,
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }
}
