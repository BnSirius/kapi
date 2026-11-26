//! Bounded, view-filtered snapshot reads with visible keyset cursors
//! (Python `store/productivity.py`). Snapshot *writes* (generations, replace) live in
//! [`crate::ingest`].
use crate::pyjson;
use crate::queries::ViewPolicy;
use crate::views::View;
use crate::{Database, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{valid_day, ProductivityDay, ProductivityTask};
use serde_json::Value;

pub const ROW_BUDGET: usize = 20_000;
pub const SQL_STEPS: i64 = 10_000_000;
const CHUNK: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SnapshotKind {
    Task,
    Workday,
}
impl SnapshotKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Workday => "workday",
        }
    }
}

fn encode(key: &[String]) -> Result<String> {
    let value = Value::Array(key.iter().cloned().map(Value::String).collect());
    Ok(URL_SAFE_NO_PAD.encode(pyjson::dumps(&value, ",", ":")?))
}

fn decode(cursor: &str, kind: SnapshotKind) -> Result<Vec<String>> {
    let bad = || Error::Value("Geçersiz cursor".into());
    if cursor.is_empty() || cursor.len() > 1024 {
        return Err(bad());
    }
    // Python decodes `validate=True` with `-_`; canonical base64url without padding.
    let raw = URL_SAFE_NO_PAD
        .decode(cursor.trim_end_matches('='))
        .map_err(|_| bad())?;
    let value: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let items = value.as_array().ok_or_else(bad)?;
    if items.len() != if kind == SnapshotKind::Workday { 2 } else { 1 } {
        return Err(bad());
    }
    let key: Vec<String> = items
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.chars().count() <= 256)
                .map(str::to_owned)
                .ok_or_else(bad)
        })
        .collect::<Result<_>>()?;
    if kind == SnapshotKind::Workday {
        valid_day(&key[0]).map_err(|_| bad())?;
    }
    Ok(key)
}

pub struct SnapshotQuery<'a> {
    pub kind: SnapshotKind,
    pub view: &'a View,
    pub limit: i64,
    pub cursor: Option<&'a str>,
    /// Workday only: `[start, end)` as `YYYY-MM-DD`, 1–366 days.
    pub start: Option<&'a str>,
    pub end: Option<&'a str>,
    /// While paused the "current task" flag is reported as false.
    pub paused: bool,
}

/// `(payloads, next cursor)`.
pub fn snapshots(
    db: &Database,
    query: &SnapshotQuery<'_>,
    policy: &dyn ViewPolicy,
) -> Result<(Vec<Value>, Option<String>)> {
    let invalid_page = || Error::Value("Geçersiz sayfa".into());
    if !(1..=100).contains(&query.limit) {
        return Err(invalid_page());
    }
    let limit = query.limit as usize;
    let mut after = query.cursor.map(|c| decode(c, query.kind)).transpose()?;
    let (start, end) = (query.start.unwrap_or(""), query.end.unwrap_or(""));
    if query.kind == SnapshotKind::Workday {
        let period = || Error::Value("Geçersiz dönem".into());
        let (first, last) = (
            valid_day(start).map_err(|_| period())?,
            valid_day(end).map_err(|_| period())?,
        );
        if !(1..=366).contains(&(last - first)) {
            return Err(period());
        }
    }
    if !query.view.event_types.contains("work") {
        return Ok((Vec::new(), None));
    }
    let kind = query.kind.as_str();
    db.read(|c| {
        c.read_budget(SQL_STEPS, || {
            let mut results: Vec<(Vec<String>, Value)> = Vec::new();
            let mut scanned = 0;
            loop {
                let rows: Vec<(Vec<String>, String)> = match query.kind {
                    SnapshotKind::Task => c.all(
                        "SELECT item_key, payload_json FROM source_snapshots \
                         WHERE source = ? AND kind = ? AND item_key > ? ORDER BY item_key LIMIT ?",
                        rusqlite::params![
                            "superproductivity",
                            kind,
                            after.as_ref().map_or("", |a| a[0].as_str()),
                            CHUNK as i64
                        ],
                        |r| Ok((vec![r.get(0)?], r.get(1)?)),
                    )?,
                    SnapshotKind::Workday => {
                        let (day, key) = after
                            .as_ref()
                            .map_or(("", ""), |a| (a[0].as_str(), a[1].as_str()));
                        c.all(
                            "SELECT json_extract(payload_json, '$.day'), item_key, payload_json \
                             FROM source_snapshots WHERE source = 'superproductivity' \
                             AND kind = 'workday' \
                             AND json_extract(payload_json, '$.day') >= ? \
                             AND json_extract(payload_json, '$.day') < ? \
                             AND (json_extract(payload_json, '$.day'), item_key) > (?, ?) \
                             ORDER BY json_extract(payload_json, '$.day'), item_key LIMIT ?",
                            rusqlite::params![start, end, day, key, CHUNK as i64],
                            |r| Ok((vec![r.get(0)?, r.get(1)?], r.get(2)?)),
                        )?
                    }
                };
                scanned += rows.len();
                if scanned > ROW_BUDGET {
                    return Err(Error::QueryBudget);
                }
                for (key, text) in &rows {
                    let raw: Value = serde_json::from_str(text)?;
                    let mut payload = match query.kind {
                        SnapshotKind::Task => ProductivityTask::from_value(&raw)?.to_value(),
                        SnapshotKind::Workday => ProductivityDay::from_value(&raw)?.to_value(),
                    };
                    if !policy.productivity_allowed(query.view, &payload) {
                        continue;
                    }
                    if query.paused && query.kind == SnapshotKind::Task {
                        payload["is_current"] = Value::Bool(false);
                    }
                    results.push((key.clone(), payload));
                    if results.len() > limit {
                        let cursor = encode(&results[limit - 1].0)?;
                        results.truncate(limit);
                        return Ok((results.into_iter().map(|(_, v)| v).collect(), Some(cursor)));
                    }
                }
                if rows.len() < CHUNK {
                    return Ok((results.into_iter().map(|(_, v)| v).collect(), None));
                }
                after = rows.last().map(|(k, _)| k.clone());
            }
        })
    })
}
