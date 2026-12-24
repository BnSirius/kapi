//! Bounded, view-filtered snapshot reads with visible keyset cursors
//! Snapshot writes extend [`Ingest`] to share its transactions and notifications.
use crate::ingest::{matches_rules, value_error, Ingest};
use crate::queries::ViewPolicy;
use crate::sorted_json;
use crate::sync_hooks::Emitter;
use crate::views::View;
use crate::{Conn, Database, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{json_text, valid_day, ProductivityDay, ProductivityTask};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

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
    Ok(URL_SAFE_NO_PAD.encode(sorted_json::dumps(&value, ",", ":")?))
}

fn decode(cursor: &str, kind: SnapshotKind) -> Result<Vec<String>> {
    let bad = || Error::Value("Geçersiz cursor".into());
    if cursor.is_empty() || cursor.len() > 1024 {
        return Err(bad());
    }
    // The reference decodes `validate=True` with `-_`; canonical base64url without padding.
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

/// Cached daily aggregates must vanish immediately, even if the source never scans
/// again. A malformed cached day cannot prevent a privacy action.
pub(crate) fn prune_productivity_days(
    c: &Conn<'_>,
    start: &str,
    end: Option<&str>,
    sync: Option<&Emitter>,
) -> Result<usize> {
    let mut removed = 0;
    let mut cursor = String::new();
    loop {
        let rows: Vec<(String, String)> = c.all(
            "SELECT item_key, payload_json FROM source_snapshots \
             WHERE source = ? AND kind = ? AND item_key > ? ORDER BY item_key LIMIT 256",
            params!["superproductivity", "workday", cursor],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let Some(last) = rows.last() else { break };
        cursor = last.0.clone();
        for (key, payload) in &rows {
            let overlaps = serde_json::from_str::<Value>(payload)
                .ok()
                .and_then(|v| ProductivityDay::from_value(&v).ok())
                .and_then(|day| day.bounds().ok())
                .map(|(day_start, day_end)| {
                    day_end.timestamp().as_str() > start
                        && end.is_none_or(|e| day_start.timestamp().as_str() < e)
                })
                .unwrap_or(true);
            if overlaps {
                let deleted = c.execute(
                    "DELETE FROM source_snapshots WHERE source = ? AND kind = ? AND item_key = ?",
                    params!["superproductivity", "workday", key],
                )?;
                removed += deleted;
                if let (Some(sync), true) = (sync, deleted > 0) {
                    // Workday keys are `task_id:day` (the day has no colon).
                    if let Some((task_id, day)) = key.rsplit_once(':') {
                        sync.sp_day_tombstone(c, task_id, day)?;
                    }
                }
            }
        }
    }
    Ok(removed)
}

/// `is_current` → false on every cached current task; returns affected rows.
pub(crate) fn clear_current_task(c: &Conn<'_>) -> Result<usize> {
    c.execute(
        "UPDATE source_snapshots SET payload_json = \
         json_set(payload_json, '$.is_current', json('false')) \
         WHERE source = ? AND kind = ? AND json_extract(payload_json, '$.is_current') = 1",
        ["superproductivity", "task"],
    )
}

impl Ingest {
    /// Atomically replace a fully validated source scan, preserving pauses.
    pub fn replace_productivity(&self, tasks: &[Value], days: &[Value]) -> Result<bool> {
        let bad = || value_error("Geçersiz çalışma snapshot'ı");
        if tasks.len() > 5000 || days.len() > 20000 {
            return Err(bad());
        }
        let mut parsed = Vec::new();
        for item in tasks {
            let mut task = ProductivityTask::from_value(item).map_err(|_| bad())?;
            if task.is_parent {
                task.time_estimate_ms = None;
            }
            parsed.push(task);
        }
        let mut parsed_days = Vec::new();
        for item in days {
            parsed_days.push(ProductivityDay::from_value(item).map_err(|_| bad())?);
        }
        let by_id: HashMap<&str, &ProductivityTask> =
            parsed.iter().map(|t| (t.task_id.as_str(), t)).collect();
        if by_id.len() != parsed.len() || parsed.iter().filter(|t| t.is_current).count() > 1 {
            return Err(bad());
        }
        for task in &parsed {
            match &task.parent_id {
                None if task.parent_title.is_some() => return Err(bad()),
                None => {}
                Some(parent_id) => {
                    let parent = by_id.get(parent_id.as_str()).ok_or_else(bad)?;
                    if parent.parent_id.is_some()
                        || !parent.is_parent
                        || task.is_parent
                        || task.parent_title.as_deref() != Some(parent.title.as_str())
                    {
                        return Err(bad());
                    }
                }
            }
        }
        let mut keys = HashSet::new();
        let now = self.now();
        for day in &parsed_days {
            let task = by_id.get(day.task_id.as_str()).ok_or_else(bad)?;
            if !keys.insert((day.task_id.as_str(), day.day.as_str())) || task.is_parent {
                return Err(bad());
            }
            if day.title != task.title
                || day.project_id != task.project_id
                || day.project_title != task.project_title
                || day.parent_title != task.parent_title
            {
                return Err(bad());
            }
            if day.day_number().map_err(|_| bad())? > day.logical_today(now).map_err(|_| bad())? {
                return Err(bad());
            }
        }
        let stored = self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            if self.paused(c, self.now())? {
                return Ok(false);
            }
            let rules = Self::store_rules(c)?;
            let blocked = Self::blocked_tasks(&rules, &parsed, &by_id)?;
            c.execute(
                "DELETE FROM source_snapshots WHERE source = ? AND kind IN (?, ?)",
                params!["superproductivity", "task", "workday"],
            )?;
            let mut kept_days: Vec<&ProductivityDay> = Vec::new();
            for task in parsed.iter().filter(|t| !blocked.contains(t.task_id.as_str())) {
                c.execute(
                    "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation) \
                     VALUES (?, ?, ?, ?, ?)",
                    params!["superproductivity", "task", task.task_id, json_text(&task.to_value())?, "current"],
                )?;
            }
            for day in parsed_days.iter().filter(|d| !blocked.contains(d.task_id.as_str())) {
                let (start, end) = day.bounds()?;
                let overlaps = c
                    .one(
                        "SELECT 1 FROM pause_intervals WHERE started_at < ? \
                         AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
                        [end.timestamp(), start.timestamp()],
                        |_| Ok(()),
                    )?
                    .is_some();
                if overlaps {
                    continue;
                }
                c.execute(
                    "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation) \
                     VALUES (?, ?, ?, ?, ?)",
                    params![
                        "superproductivity",
                        "workday",
                        format!("{}:{}", day.task_id, day.day),
                        json_text(&day.to_value())?,
                        "current"
                    ],
                )?;
                kept_days.push(day);
            }
            if let Some(sync) = &sync {
                let kept_tasks: Vec<ProductivityTask> = parsed
                    .iter()
                    .filter(|t| !blocked.contains(t.task_id.as_str()))
                    .cloned()
                    .collect();
                let kept_days: Vec<ProductivityDay> = kept_days.into_iter().cloned().collect();
                sync.sp_generation(c, &kept_tasks, &kept_days)?;
            }
            Ok(true)
        })?;
        if stored {
            self.notify("source_data", vec![json!("superproductivity")]);
        }
        Ok(stored)
    }

    /// Tasks excluded by the never-store rules, including every descendant of a blocked parent.
    pub(crate) fn blocked_tasks<'a>(
        rules: &[(String, String)],
        parsed: &'a [ProductivityTask],
        by_id: &HashMap<&str, &ProductivityTask>,
    ) -> Result<HashSet<&'a str>> {
        let mut blocked: HashSet<&str> = parsed
            .iter()
            .filter(|t| {
                let titles: Vec<String> = [
                    Some(&t.title),
                    t.project_title.as_ref(),
                    t.parent_title.as_ref(),
                ]
                .into_iter()
                .flatten()
                .cloned()
                .collect();
                matches_rules(rules, &[("title", titles)])
            })
            .map(|t| t.task_id.as_str())
            .collect();
        for task in parsed {
            let mut ancestor = *by_id.get(task.task_id.as_str()).ok_or(Error::Invalid)?;
            while let Some(parent_id) = &ancestor.parent_id {
                if blocked.contains(parent_id.as_str()) {
                    blocked.insert(task.task_id.as_str());
                    break;
                }
                ancestor = by_id.get(parent_id.as_str()).ok_or(Error::Invalid)?;
            }
        }
        Ok(blocked)
    }

    pub fn clear_productivity_current(&self) -> Result<()> {
        self.database()
            .transaction(|c| clear_current_task(c).map(|_| ()))
    }
}
