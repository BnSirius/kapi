//! Read models and stable visible keyset pagination.
//!
//! View *filtering* is R3: restricted reads call back into a [`ViewPolicy`] so the
//! bounded scan, visible cursors and budgets live here while the allow/hide logic stays
//! in `kapi-views`.
use crate::device::validate_filter;
use crate::ingest::{event_from_row, EVENT_COLUMNS};
use crate::views::View;
use crate::{Conn, Database, Error, Result};
use base64::alphabet;
use base64::engine::{general_purpose::GeneralPurposeConfig, DecodePaddingMode, GeneralPurpose};
use base64::Engine;
use kapi_model::timeline::parse_event_types_csv;
use kapi_model::{json_text, Event, EventType, NowState, Utc};
use rusqlite::ToSql;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ops::ControlFlow;

pub const TIMELINE_ROW_BUDGET: usize = 4096;
pub const TIMELINE_SQL_STEPS: i64 = 2_000_000;

/// Allow/hide decisions for a non-owner view; implemented by `kapi-views` (R3).
pub trait ViewPolicy {
    fn event_allowed(&self, view: &View, event: &Event) -> bool;
    fn usage_allowed(&self, view: &View, kind: &str, name: &str) -> bool;
    /// `payload` is the `model_dump()` of a productivity task or day.
    fn productivity_allowed(&self, view: &View, payload: &Value) -> bool;
}

/// The reference `base64.b64decode(altchars=b"-_", validate=True)` on unpadded input.
fn decode_cursor_text(cursor: &str) -> Option<Vec<u8>> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
    );
    let mut text: String = cursor.replace('-', "+").replace('_', "/");
    text.push_str(&"=".repeat(text.len().wrapping_neg() % 4));
    LENIENT.decode(text).ok()
}

fn encode_cursor(event: &Event) -> Result<String> {
    let payload = json!({"started_at": event.started_at.timestamp(), "id": event.id, "v": 1});
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json_text(&payload)?))
}

fn decode_cursor(cursor: &str) -> Result<(String, String)> {
    let bad = || Error::Value("Geçersiz cursor".into());
    if cursor.is_empty() || cursor.chars().count() > 8192 {
        return Err(bad());
    }
    let raw = decode_cursor_text(cursor).ok_or_else(bad)?;
    let data: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let map = data.as_object().ok_or_else(bad)?;
    if map.len() != 3
        || !["started_at", "id", "v"]
            .iter()
            .all(|k| map.contains_key(*k))
    {
        return Err(bad());
    }
    if map["v"].as_i64() != Some(1) {
        return Err(bad());
    }
    let id = map["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(bad)?;
    let date = map["started_at"].as_str().ok_or_else(bad)?;
    if Utc::parse(date).map(Utc::timestamp).ok().as_deref() != Some(date) {
        return Err(bad());
    }
    Ok((date.to_owned(), id.to_owned()))
}

#[derive(Default)]
pub struct Timeline<'a> {
    pub start: Option<Utc>,
    pub end: Option<Utc>,
    pub types: Option<Vec<&'a str>>,
    pub limit: Option<i64>,
    pub cursor: Option<&'a str>,
    pub view: Option<&'a View>,
}

/// `(events, next cursor)`, newest first.
pub fn timeline(
    db: &Database,
    query: &Timeline<'_>,
    policy: Option<&dyn ViewPolicy>,
) -> Result<(Vec<Event>, Option<String>)> {
    let limit = query.limit.unwrap_or(50);
    if !(1..=500).contains(&limit) {
        return Err(Error::Value("Limit 1–500 olmalı".into()));
    }
    let limit = limit as usize;
    let mut clauses: Vec<String> = Vec::new();
    let mut parameters: Vec<String> = Vec::new();
    if let Some(start) = query.start {
        clauses.push("started_at >= ?".into());
        parameters.push(start.timestamp());
    }
    if let Some(end) = query.end {
        clauses.push("started_at < ?".into());
        parameters.push(end.timestamp());
    }
    let mut selected: Option<BTreeSet<String>> = match &query.types {
        None => None,
        Some(types) if types.is_empty() => Some(BTreeSet::new()),
        Some(types) => Some(
            parse_event_types_csv(&types.join(","))
                .map_err(|e| Error::Value(e.0))?
                .into_iter()
                .map(|t| t.as_str().to_owned())
                .collect(),
        ),
    };
    let restricted = query.view.filter(|v| v.id != "owner");
    if let Some(view) = restricted {
        let allowed = view.visible_event_types();
        selected = Some(match selected {
            None => allowed,
            Some(chosen) => chosen.intersection(&allowed).cloned().collect(),
        });
    }
    if let Some(chosen) = selected.as_ref().filter(|s| !s.is_empty()) {
        // With several types SQLite otherwise walks `events_type_time` once per type and sorts
        // every match (all-time: 300k rows, over the step budget). The unary `+` only keeps the
        // planner off that index, so the page comes straight off `events_time` in order.
        let plus = if chosen.len() > 1 { "+" } else { "" };
        clauses.push(format!(
            "{plus}type IN ({})",
            vec!["?"; chosen.len()].join(", ")
        ));
        parameters.extend(chosen.iter().cloned());
    }
    if let Some(cursor) = query.cursor {
        let (date, identity) = decode_cursor(cursor)?;
        clauses.push("(started_at < ? OR (started_at = ? AND id < ?))".into());
        parameters.extend([date.clone(), date, identity]);
    }
    // Every query field (especially the cursor) is validated before this no-I/O result.
    if selected.as_ref().is_some_and(BTreeSet::is_empty) {
        return Ok((Vec::new(), None));
    }
    db.read(|c| match restricted {
        Some(view) => {
            let policy = policy.ok_or(Error::Invalid)?;
            c.read_budget(TIMELINE_SQL_STEPS, || {
                visible_timeline(c, &clauses, &parameters, view, policy, limit)
            })
        }
        None => {
            let where_clause = where_of(&clauses);
            let rows = fetch_events(c, &where_clause, &parameters, limit + 1)?;
            let mut events = rows;
            let next = if events.len() > limit {
                events.truncate(limit);
                Some(encode_cursor(&events[limit - 1])?)
            } else {
                None
            };
            Ok((events, next))
        }
    })
}

fn where_of(clauses: &[String]) -> String {
    if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    }
}

fn fetch_events(
    c: &Conn<'_>,
    where_clause: &str,
    parameters: &[String],
    limit: usize,
) -> Result<Vec<Event>> {
    let mut bound: Vec<&dyn ToSql> = parameters.iter().map(|p| p as &dyn ToSql).collect();
    let limit = limit as i64;
    bound.push(&limit);
    c.all(
        &format!(
            "SELECT {EVENT_COLUMNS} FROM events{where_clause} ORDER BY started_at DESC, id DESC LIMIT ?"
        ),
        rusqlite::params_from_iter(bound),
        event_from_row,
    )?
    .into_iter()
    .collect()
}

/// Scan bounded batches until a full *visible* page plus lookahead exists. Only a
/// returned event contributes cursor data, never a hidden record.
fn visible_timeline(
    c: &Conn<'_>,
    clauses: &[String],
    parameters: &[String],
    view: &View,
    policy: &dyn ViewPolicy,
    limit: usize,
) -> Result<(Vec<Event>, Option<String>)> {
    let mut events: Vec<Event> = Vec::new();
    let mut after: Option<(String, String)> = None;
    let mut remaining = TIMELINE_ROW_BUDGET;
    while remaining > 0 {
        let mut batch_clauses = clauses.to_vec();
        let mut batch_parameters = parameters.to_vec();
        if let Some((date, identity)) = &after {
            batch_clauses.push("(started_at < ? OR (started_at = ? AND id < ?))".into());
            batch_parameters.extend([date.clone(), date.clone(), identity.clone()]);
        }
        let size = remaining.min(256);
        let batch = fetch_events(c, &where_of(&batch_clauses), &batch_parameters, size)?;
        remaining -= batch.len();
        for event in &batch {
            if policy.event_allowed(view, event) {
                events.push(event.clone());
                if events.len() > limit {
                    events.truncate(limit);
                    let cursor = encode_cursor(&events[limit - 1])?;
                    return Ok((events, Some(cursor)));
                }
            }
        }
        if batch.len() < size {
            return Ok((events, None));
        }
        let last = &batch[batch.len() - 1];
        after = Some((last.started_at.timestamp(), last.id.clone()));
    }
    // Neither EOF nor a visible lookahead is known: never emit a partial page or a
    // cursor derived from a hidden row, even when the range has exactly 4096 rows.
    Err(Error::QueryBudget)
}

/// Stream events of a single `EventType` in newest-first order `(started_at DESC, id DESC)` in
/// fixed-size keyset batches without materializing the full history in memory.
///
/// For restricted views, each row is filtered through `policy.event_allowed` before invoking
/// `visit`. There is no hard page cap, so older items are never silently dropped behind unrelated
/// events of the same type.
pub fn scan_events_of_type<F>(
    db: &Database,
    event_type: EventType,
    view: Option<&View>,
    policy: Option<&dyn ViewPolicy>,
    mut visit: F,
) -> Result<()>
where
    F: FnMut(Event) -> ControlFlow<()>,
{
    const BATCH_SIZE: usize = 512;
    let restricted = view.filter(|v| v.id != "owner");
    if let Some(v) = restricted {
        if !v.visible_event_types().contains(event_type.as_str()) {
            return Ok(());
        }
        if policy.is_none() {
            return Err(Error::Invalid);
        }
    }
    let mut after: Option<(String, String)> = None;
    loop {
        let mut clauses = vec!["type = ?".to_owned()];
        let mut parameters = vec![event_type.as_str().to_owned()];
        if let Some((date, id)) = &after {
            clauses.push("(started_at < ? OR (started_at = ? AND id < ?))".to_owned());
            parameters.extend([date.clone(), date.clone(), id.clone()]);
        }
        let batch = db.read(|c| fetch_events(c, &where_of(&clauses), &parameters, BATCH_SIZE))?;
        let batch_len = batch.len();
        let last = batch
            .last()
            .map(|e| (e.started_at.timestamp(), e.id.clone()));
        for event in batch {
            if let (Some(v), Some(p)) = (restricted, policy) {
                if !p.event_allowed(v, &event) {
                    continue;
                }
            }
            if visit(event).is_break() {
                return Ok(());
            }
        }
        if batch_len < BATCH_SIZE {
            return Ok(());
        }
        after = last;
    }
}

/// One event by identifier (R4: SSE `event` frames and media targets).
pub fn event_by_id(db: &Database, id: &str) -> Result<Option<Event>> {
    db.read(|c| {
        c.one(
            &format!("SELECT {EVENT_COLUMNS} FROM events WHERE id = ?"),
            [id],
            event_from_row,
        )?
        .transpose()
    })
}

/// Newest event of each type.
pub fn latest(db: &Database) -> Result<Vec<(EventType, Option<Event>)>> {
    db.read(|c| {
        EventType::ALL
            .iter()
            .map(|kind| {
                let row = c
                    .one(
                        &format!(
                            "SELECT {EVENT_COLUMNS} FROM events WHERE type = ? \
                             ORDER BY started_at DESC, id DESC LIMIT 1"
                        ),
                        [kind.as_str()],
                        event_from_row,
                    )?
                    .transpose()?;
                Ok((*kind, row))
            })
            .collect()
    })
}

/// Start time of the newest `listen` event of `source` (one seek of `events_source_type_time`, no
/// scan; `None` when the source has no listen).
pub fn latest_listen_at(c: &Conn<'_>, source: &str) -> Result<Option<Utc>> {
    let text = c.one(
        "SELECT started_at FROM events WHERE source = ? AND type = 'listen' \
         ORDER BY started_at DESC LIMIT 1",
        [source],
        |row| row.get::<_, String>(0),
    )?;
    text.map(|t| Utc::parse(&t).map_err(|e| Error::Value(e.to_string())))
        .transpose()
}

/// The source of `sources` whose newest `listen` is the most recent, with that time (ties keep
/// the earlier name in `sources`); `None` when none of them has a listen.
pub fn latest_listen_among<'a>(
    c: &Conn<'_>,
    sources: impl IntoIterator<Item = &'a str>,
) -> Result<Option<(&'a str, Utc)>> {
    let mut best: Option<(&'a str, Utc)> = None;
    for source in sources {
        if let Some(at) = latest_listen_at(c, source)? {
            if best.is_none_or(|(_, current)| at > current) {
                best = Some((source, at));
            }
        }
    }
    Ok(best)
}

/// A bounded page of the newest events of one type (`events_type_time`), newest first; ties on the
/// instant fall back to the greater id. `/v1/now` uses it to find the event behind a now slot.
pub fn newest_of_type(
    db: &Database,
    kind: EventType,
    limit: i64,
    offset: i64,
) -> Result<Vec<Event>> {
    db.read(|c| {
        c.all(
            &format!(
                "SELECT {EVENT_COLUMNS} FROM events WHERE type = ? \
                 ORDER BY started_at DESC, id DESC LIMIT ? OFFSET ?"
            ),
            rusqlite::params![kind.as_str(), limit, offset],
            event_from_row,
        )?
        .into_iter()
        .collect()
    })
}

/// Current "now" slots; an expired `watching.expires_at` hides the slot.
pub fn now(db: &Database, clock: impl Fn() -> Utc) -> Result<NowState> {
    let rows: Vec<(String, String, String)> = db.read(|c| {
        c.all(
            "SELECT slot, payload_json, updated_at FROM now_state",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    })?;
    let current = clock();
    let mut values = serde_json::Map::new();
    for (slot, payload, _) in &rows {
        values.insert(slot.clone(), serde_json::from_str(payload)?);
    }
    if let Some(expires) = values
        .get("watching")
        .and_then(|w| w.get("expires_at"))
        .and_then(Value::as_str)
    {
        if Utc::parse(expires)? <= current {
            values.insert("watching".into(), Value::Null);
        }
    }
    let updated = rows.iter().map(|r| r.2.clone()).max();
    values.insert(
        "updated_at".into(),
        updated.unwrap_or_else(|| current.timestamp()).into(),
    );
    Ok(NowState::from_value(&Value::Object(values))?)
}

pub struct UsageRange<'a> {
    pub start: Utc,
    pub end: Utc,
    pub kind: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub view: Option<&'a View>,
}

fn usage_clause(range: &UsageRange<'_>) -> Result<(String, Vec<String>)> {
    if range.kind.is_some_and(|k| !["app", "domain"].contains(&k)) {
        return Err(Error::Value("Geçersiz kullanım türü".into()));
    }
    validate_filter(range.device_id)?;
    let mut parameters = vec![range.start.timestamp(), range.end.timestamp()];
    let mut clause = String::new();
    if let Some(kind) = range.kind {
        clause.push_str(" AND kind = ?");
        parameters.push(kind.into());
    }
    if let Some(device) = range.device_id {
        clause.push_str(" AND device_id = ?");
        parameters.push(device.into());
    }
    Ok((clause, parameters))
}

/// Hourly rows `(hour, kind, name, seconds)`, devices summed per normalized name.
pub fn usage(
    db: &Database,
    range: &UsageRange<'_>,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Vec<(Utc, String, String, i64)>> {
    usage_bounded(db, range, policy, None)
}

/// Read bound of an anonymous usage query: cumulative SQLite VM steps and the most result rows.
#[derive(Debug, Clone, Copy)]
pub struct UsageBound {
    pub steps: i64,
    pub max_rows: usize,
}

/// Public `/public/usage` bound: same VM step budget as the public timeline and at most
/// 10 000 hourly rows. Going over either is [`Error::QueryBudget`] (never a partial answer).
pub const PUBLIC_USAGE_BOUND: UsageBound = UsageBound {
    steps: TIMELINE_SQL_STEPS,
    max_rows: 10_000,
};

/// [`usage`] under an optional read bound (`None`: unbounded, the owner's behaviour).
pub fn usage_bounded(
    db: &Database,
    range: &UsageRange<'_>,
    policy: Option<&dyn ViewPolicy>,
    bound: Option<UsageBound>,
) -> Result<Vec<(Utc, String, String, i64)>> {
    let (clause, parameters) = usage_clause(range)?;
    if shows_no_usage(range.view) {
        return Ok(Vec::new());
    }
    let limit_clause = bound.map_or(String::new(), |b| format!(" LIMIT {}", b.max_rows + 1));
    let fetch = |c: &Conn<'_>| {
        c.all(
            &format!(
                "SELECT hour, kind, MIN(name), SUM(seconds) FROM usage_hours \
                 WHERE hour >= ? AND hour < ?{clause} GROUP BY hour, kind, name_key \
                 ORDER BY hour, kind, name_key{limit_clause}"
            ),
            rusqlite::params_from_iter(&parameters),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    };
    let rows: Vec<(String, String, String, i64)> = db.read(|c| match bound {
        Some(b) => {
            let rows = c.read_budget(b.steps, || fetch(c))?;
            if rows.len() > b.max_rows {
                return Err(Error::QueryBudget);
            }
            Ok(rows)
        }
        None => fetch(c),
    })?;
    let mut result = Vec::with_capacity(rows.len());
    for (hour, kind, name, seconds) in rows {
        if allowed(range.view, policy, &kind, &name)? {
            result.push((Utc::parse(&hour)?, kind, name, seconds));
        }
    }
    result.shrink_to_fit();
    Ok(result)
}

/// A view without any usage kind (the default `public` view) shows no row whatever the vault
/// holds: callers return before scanning `usage_hours` (after the parameters were validated).
fn shows_no_usage(view: Option<&View>) -> bool {
    view.is_some_and(|v| v.usage_kinds.is_empty())
}

fn allowed(
    view: Option<&View>,
    policy: Option<&dyn ViewPolicy>,
    kind: &str,
    name: &str,
) -> Result<bool> {
    match (view, policy) {
        (None, _) => Ok(true),
        (Some(view), Some(policy)) => Ok(policy.usage_allowed(view, kind, name)),
        (Some(_), None) => Err(Error::Invalid),
    }
}

/// Sum normalized names across hours and devices, then rank the range.
pub fn usage_totals(
    db: &Database,
    range: &UsageRange<'_>,
    limit: i64,
    policy: Option<&dyn ViewPolicy>,
) -> Result<Vec<Value>> {
    if !(1..=500).contains(&limit) {
        return Err(Error::Value("Geçersiz limit".into()));
    }
    let (clause, parameters) = usage_clause(range)?;
    if shows_no_usage(range.view) {
        return Ok(Vec::new());
    }
    let fetch = |c: &Conn<'_>| {
        c.all(
            &format!(
                "SELECT kind, MIN(name), SUM(seconds) FROM usage_hours \
                 WHERE hour >= ? AND hour < ?{clause} GROUP BY kind, name_key \
                 ORDER BY SUM(seconds) DESC, kind, name_key"
            ),
            rusqlite::params_from_iter(&parameters),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    };
    // The anonymous view reads under the same VM step budget as the public timeline.
    let public = range.view.is_some_and(|v| v.id == "public");
    let rows: Vec<(String, String, i64)> = db.read(|c| {
        if public {
            c.read_budget(TIMELINE_SQL_STEPS, || fetch(c))
        } else {
            fetch(c)
        }
    })?;
    let mut result = Vec::new();
    for (kind, name, seconds) in rows {
        if allowed(range.view, policy, &kind, &name)? {
            result.push(json!({"kind": kind, "name": name, "seconds": seconds}));
        }
    }
    result.truncate(limit as usize);
    Ok(result)
}

/// Highest pause-interval id: changes when a pause starts, even if it is resumed again
/// before an in-flight request returns.
pub fn pause_epoch(db: &Database) -> Result<i64> {
    db.read(|c| {
        Ok(c.one(
            "SELECT COALESCE(MAX(id), 0) FROM pause_intervals",
            [],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0))
    })
}

/// Whether any pause interval overlaps the closed UTC timestamp range `[start, end]`.
pub fn pause_overlaps_range(db: &Database, start: &str, end: &str) -> Result<bool> {
    db.read(|c| {
        Ok(c.one(
            "SELECT 1 FROM pause_intervals WHERE started_at <= ? \
             AND (ended_at IS NULL OR ended_at >= ?) LIMIT 1",
            [end, start],
            |_| Ok(()),
        )?
        .is_some())
    })
}

/// Stored `(title, started_at)` of an existing event identified by `(source, dedup_key)`.
pub fn event_title_and_started_at(
    db: &Database,
    source: &str,
    dedup_key: &str,
) -> Result<Option<(String, String)>> {
    db.read(|c| {
        c.one(
            "SELECT title, started_at FROM events WHERE dedup_key = ? AND source = ?",
            [dedup_key, source],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    })
}

/// Raw `payload_json` of a single source snapshot entry.
pub fn source_snapshot_payload(
    db: &Database,
    source: &str,
    kind: &str,
    item_key: &str,
) -> Result<Option<String>> {
    db.read(|c| {
        c.one(
            "SELECT payload_json FROM source_snapshots WHERE source = ? \
             AND kind = ? AND item_key = ?",
            [source, kind, item_key],
            |r| r.get(0),
        )
    })
}

/// Distinct Trakt show identifiers present in stored Trakt event metadata.
pub fn trakt_known_show_ids(db: &Database, limit: i64) -> Result<Vec<i64>> {
    db.read(|c| {
        c.all(
            "SELECT DISTINCT json_extract(meta_json, '$.show_trakt_id') \
             FROM events WHERE source = 'trakt' \
             AND json_type(meta_json, '$.show_trakt_id') = 'integer' LIMIT ?",
            [limit],
            |row| row.get::<_, i64>(0),
        )
    })
}

/// Whether `now_state` currently holds any slot.
pub fn has_now_state(db: &Database) -> Result<bool> {
    db.read(|c| {
        Ok(c.one("SELECT 1 FROM now_state LIMIT 1", [], |_| Ok(()))?
            .is_some())
    })
}

/// Single hourly usage row `(hour, kind, MIN(name), SUM(seconds))` summed across devices for
/// `(hour, kind, name_key)`, serialized as `{"hour", "kind", "name", "seconds"}`.
pub fn usage_hour_row(
    db: &Database,
    hour: &str,
    kind: &str,
    name_key: &str,
) -> Result<Option<Value>> {
    db.read(|c| {
        c.one(
            "SELECT hour, kind, MIN(name), SUM(seconds) FROM usage_hours \
             WHERE hour = ? AND kind = ? AND name_key = ? GROUP BY hour, kind",
            [hour, kind, name_key],
            |r| {
                Ok(json!({
                    "hour": r.get::<_, String>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "seconds": r.get::<_, i64>(3)?,
                }))
            },
        )
    })
}

/// Whether an event with `dedup_key` exists in `events`.
pub fn has_event_dedup_key(db: &Database, dedup_key: &str) -> Result<bool> {
    db.read(|c| {
        Ok(c.one(
            "SELECT 1 FROM events WHERE dedup_key = ?",
            [dedup_key],
            |_| Ok(()),
        )?
        .is_some())
    })
}

/// Metadata JSON of any stored Trakt event matching `show_trakt_id`.
pub fn trakt_show_event_meta(db: &Database, show_trakt_id: i64) -> Result<Option<String>> {
    db.read(|c| {
        c.one(
            "SELECT meta_json FROM events WHERE source = 'trakt' \
             AND json_extract(meta_json, '$.show_trakt_id') = ? LIMIT 1",
            [show_trakt_id],
            |r| r.get(0),
        )
    })
}
