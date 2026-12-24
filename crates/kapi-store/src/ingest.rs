//! The single data write path: privacy, deduplication,
//! atomic commits and post-commit notifications.
//!
//! Dedup updates keep the original event identity and descriptive/time fields; only
//! metadata and the monotonically growing duration are refreshed.
use crate::sync_hooks::Emitter;
use crate::{Conn, Database, Error, Origin, Result};
use kapi_model::{
    json_text, normalize, validate_json_object, Event, EventKind, EventType, NowPayload, NowSlot,
    ProductivityDay, ProductivityTask, Source, UsageHour, Utc,
};
use rusqlite::{params, Row};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub const RULE_FIELDS: [&str; 6] = ["artist", "title", "show", "app", "domain", "game"];
const HOUR_MICROS: i64 = 3_600_000_000;
const UPSERT_USAGE: &str = "INSERT INTO usage_hours (hour, kind, name_key, device_id, name, \
    seconds, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT(hour, kind, name_key, device_id) DO UPDATE SET name = excluded.name, \
    seconds = excluded.seconds, updated_at = excluded.updated_at";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IngestResult {
    pub inserted: u64,
    pub updated: u64,
    pub skipped: u64,
}
impl IngestResult {
    pub fn to_value(self) -> Value {
        json!({"inserted": self.inserted, "updated": self.updated, "skipped": self.skipped})
    }
}

pub type Clock = Arc<dyn Fn() -> Utc + Send + Sync>;
/// `(kind, identifiers)`; identifiers are de-duplicated and ordered by first occurrence.
pub type OnChange = Arc<dyn Fn(&str, &[Value]) + Send + Sync>;

/// Privacy-rule probe: `(rule field, already normalized candidate strings)`.
type Probe = Vec<(&'static str, Vec<String>)>;

fn value_error(message: &str) -> Error {
    Error::Value(message.to_owned())
}

/// Strings of `value`: a string, or the string items of a list (one level).
fn flat(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// The reference `_matches`: candidates are normalized here; `title` rules are substring
/// matches, all others equality.
pub fn matches_rules(rules: &[(String, String)], probe: &[(&str, Vec<String>)]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let folded: Vec<(&str, Vec<String>)> = probe
        .iter()
        .map(|(name, values)| (*name, values.iter().map(|s| normalize(s)).collect()))
        .collect();
    rules.iter().any(|(field, key)| {
        folded
            .iter()
            .filter(|(name, _)| name == field)
            .any(|(_, values)| {
                values.iter().any(|item| {
                    if field == "title" {
                        item.contains(key.as_str())
                    } else {
                        item == key
                    }
                })
            })
    })
}

fn content_key(event: &Event) -> String {
    let text = [
        normalize(event.event_type.as_str()),
        normalize(&event.title),
        normalize(event.subtitle.as_deref().unwrap_or("")),
    ]
    .join("\0");
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// `producer_title_candidates`: documented title aliases for their producing source.
fn producer_title_candidates(event: &Event) -> Vec<String> {
    if event.source == Source::Hardcover && event.event_type == EventType::Read {
        if let Some(Value::String(title)) = event.meta.get("source_title") {
            return vec![title.clone()];
        }
    }
    Vec::new()
}

pub(crate) const EVENT_COLUMNS: &str =
    "id, kind, type, source, device_id, dedup_key, title, subtitle, started_at, duration_s, meta_json";

/// `event_from_row`: the stored columns re-validated through the model.
pub(crate) fn event_from_row(row: &Row<'_>) -> rusqlite::Result<Result<Event>> {
    let text = |i: usize| row.get::<_, String>(i);
    let meta = text(10)?;
    let value = json!({
        "id": text(0)?, "kind": text(1)?, "type": text(2)?, "source": text(3)?,
        "device_id": text(4)?, "dedup_key": text(5)?, "title": text(6)?,
        "subtitle": row.get::<_, Option<String>>(7)?, "started_at": text(8)?,
        "duration_s": row.get::<_, Option<i64>>(9)?,
    });
    Ok((|| {
        let mut value = value;
        value["meta"] = serde_json::from_str(&meta)?;
        Ok(Event::from_value(&value)?)
    })())
}

pub struct Ingest {
    db: Arc<Database>,
    clock: Clock,
    on_change: Option<OnChange>,
    privacy_revision: AtomicU64,
    origin: Origin,
}

impl Ingest {
    pub fn new(db: Arc<Database>) -> Self {
        Self::with_clock(db, Arc::new(Utc::now))
    }
    pub fn with_clock(db: Arc<Database>, clock: Clock) -> Self {
        Self {
            db,
            clock,
            on_change: None,
            privacy_revision: AtomicU64::new(0),
            origin: Origin::Local,
        }
    }
    /// Data origin of this writer. The importer (5.6) uses [`Origin::Remote`]: what it
    /// applies is never appended to the sync outbox again (§5 no export loop).
    pub fn with_origin(mut self, origin: Origin) -> Self {
        self.origin = origin;
        self
    }
    fn tx<T>(&self, f: impl FnOnce(&Conn<'_>) -> Result<T>) -> Result<T> {
        self.db.transaction_as(self.origin, f)
    }
    pub fn on_change(mut self, callback: OnChange) -> Self {
        self.on_change = Some(callback);
        self
    }
    /// Advances (under the database lock) before a privacy commit becomes observable;
    /// ordinary source updates never move it (F10).
    pub fn privacy_revision(&self) -> u64 {
        self.privacy_revision.load(Ordering::SeqCst)
    }
    /// Output-policy data changed outside ingest (device rename): invalidate every
    /// already-prepared stream frame (R4, the reference `ingest.privacy_revision += 1`).
    pub fn advance_privacy_revision(&self) {
        self.privacy_revision.fetch_add(1, Ordering::SeqCst);
    }
    pub fn database(&self) -> &Arc<Database> {
        &self.db
    }
    fn now(&self) -> Utc {
        (self.clock)()
    }

    fn notify(&self, kind: &str, identifiers: Vec<Value>) {
        if identifiers.is_empty() {
            return;
        }
        let Some(callback) = &self.on_change else {
            return;
        };
        let mut seen = HashSet::new();
        let unique: Vec<Value> = identifiers
            .into_iter()
            .filter(|v| seen.insert(v.to_string()))
            .collect();
        // A failing subscriber must never fail (or leak data from) the committed write.
        let _ = catch_unwind(AssertUnwindSafe(|| callback(kind, &unique)));
    }

    // ---- shared in-transaction helpers -------------------------------------------------

    fn paused(&self, c: &Conn<'_>, current: Utc) -> Result<bool> {
        Self::paused_in(c, current)
    }

    /// Whether a privacy pause is active at `current` (expired pauses are closed here).
    pub(crate) fn paused_in(c: &Conn<'_>, current: Utc) -> Result<bool> {
        let bad = || value_error("Geçersiz gizlilik ayarı");
        let Some(raw) = c.one(
            "SELECT value_json FROM settings WHERE key = ?",
            ["privacy_pause"],
            |r| r.get::<_, String>(0),
        )?
        else {
            return Ok(false);
        };
        let value: Value = serde_json::from_str(&raw).map_err(|_| bad())?;
        if matches!(value, Value::Null | Value::Bool(false)) {
            return Ok(false);
        }
        let until = value.as_object().and_then(|o| o.get("until"));
        if let Some(until) = until.filter(|u| !u.is_null()) {
            let expires = until
                .as_str()
                .ok_or_else(bad)
                .and_then(|text| Utc::parse(text).map_err(|_| bad()))?;
            if expires <= current {
                c.execute("DELETE FROM settings WHERE key = ?", ["privacy_pause"])?;
                c.execute(
                    "UPDATE pause_intervals SET ended_at = ? WHERE ended_at IS NULL",
                    [expires.timestamp()],
                )?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn clear_now(c: &Conn<'_>) -> Result<Vec<String>> {
        let slots = c.all("SELECT slot FROM now_state ORDER BY slot", [], |r| r.get(0))?;
        c.execute("DELETE FROM now_state", [])?;
        Ok(slots)
    }

    pub fn store_rules(c: &Conn<'_>) -> Result<Vec<(String, String)>> {
        c.all(
            "SELECT field, value_key FROM store_rules ORDER BY field, value_key",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub(crate) fn usage_hour_paused_in(c: &Conn<'_>, hour: Utc) -> Result<bool> {
        let end = hour.checked_add_micros(HOUR_MICROS).ok_or(Error::Invalid)?;
        Ok(c.one(
            "SELECT 1 FROM pause_intervals WHERE started_at < ? \
             AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
            [end.timestamp(), hour.timestamp()],
            |_| Ok(()),
        )?
        .is_some())
    }

    pub(crate) fn moment_paused_in(c: &Conn<'_>, at: Utc) -> Result<bool> {
        let stamp = at.timestamp();
        Ok(c.one(
            "SELECT 1 FROM pause_intervals WHERE started_at <= ? \
             AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
            [&stamp, &stamp],
            |_| Ok(()),
        )?
        .is_some())
    }

    // ---- events ------------------------------------------------------------------------

    pub fn submit_events(&self, events: &[Event]) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let current = self.now();
            let at = current.timestamp();
            let sync = Emitter::open(c, current)?;
            if self.paused(c, current)? {
                result.skipped = events.len() as u64;
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            let rules = Self::store_rules(c)?;
            for event in events {
                let future = event.started_at.micros_since(current) > 24 * HOUR_MICROS;
                let blocked = future
                    || (event.kind == EventKind::Instant
                        && Self::moment_paused_in(c, event.started_at)?)
                    || matches_rules(&rules, &self.event_probe(event));
                if blocked {
                    result.skipped += 1;
                    continue;
                }
                let key = content_key(event);
                let metadata = json_text(&Value::Object(event.meta.clone()))?;
                let existing = c.one(
                    &format!("SELECT {EVENT_COLUMNS}, content_key FROM events WHERE dedup_key = ?"),
                    [&event.dedup_key],
                    |r| {
                        Ok((
                            event_from_row(r)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(11)?,
                        ))
                    },
                )?;
                let Some((stored, stored_source, stored_key)) = existing else {
                    let ended = event.ended_at()?.map(Utc::timestamp);
                    c.execute(
                        "INSERT INTO events (id, kind, type, source, device_id, dedup_key, \
                         content_key, title, subtitle, started_at, duration_s, ended_at, \
                         meta_json, created_at, updated_at) VALUES \
                         (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        params![
                            event.id,
                            event.kind.as_str(),
                            event.event_type.as_str(),
                            event.source.as_str(),
                            event.device_id,
                            event.dedup_key,
                            key,
                            event.title,
                            event.subtitle,
                            event.started_at.timestamp(),
                            event.duration_s,
                            ended,
                            metadata,
                            at,
                            at
                        ],
                    )?;
                    if let Some(sync) = &sync {
                        sync.event_put(c, event)?;
                    }
                    result.inserted += 1;
                    changed.push(Value::String(event.id.clone()));
                    continue;
                };
                if stored_source != event.source.as_str() || stored_key != key {
                    result.skipped += 1;
                    continue;
                }
                let stored = stored?;
                let duration = match (stored.duration_s, event.duration_s) {
                    (Some(old), Some(new)) => Some(old.max(new)),
                    (old, _) => old,
                };
                let stored_meta = json_text(&Value::Object(stored.meta.clone()))?;
                if duration == stored.duration_s && metadata == stored_meta {
                    result.skipped += 1;
                    continue;
                }
                let ended = match duration {
                    Some(seconds) => Some(
                        stored
                            .started_at
                            .checked_add_seconds(seconds)
                            .ok_or_else(|| value_error("Geçersiz olay zamanı"))?
                            .timestamp(),
                    ),
                    None => None,
                };
                c.execute(
                    "UPDATE events SET duration_s = ?, ended_at = ?, meta_json = ?, \
                     updated_at = ? WHERE id = ?",
                    params![duration, ended, metadata, at, stored.id],
                )?;
                if let Some(sync) = &sync {
                    let mut current_event = stored.clone();
                    current_event.duration_s = duration;
                    current_event.meta = event.meta.clone();
                    sync.event_put(c, &current_event)?;
                }
                result.updated += 1;
                changed.push(Value::String(stored.id));
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("event", changed);
        Ok(result)
    }

    fn event_probe(&self, event: &Event) -> Probe {
        Self::event_probe_of(event)
    }

    pub(crate) fn event_probe_of(event: &Event) -> Probe {
        let mut titles = vec![event.title.clone()];
        titles.extend(event.subtitle.clone());
        titles.extend(producer_title_candidates(event));
        let game = matches!(event.event_type, EventType::Game | EventType::Achievement)
            .then(|| vec![event.title.clone()])
            .unwrap_or_default();
        vec![
            ("artist", flat(event.meta.get("artist"))),
            ("title", titles),
            ("show", flat(event.meta.get("show"))),
            ("game", game),
        ]
    }

    /// Rule probe of a general source snapshot payload (title + show).
    pub(crate) fn snapshot_probe_of(payload: &Value) -> Probe {
        let show = payload.get("show");
        let mut titles: Vec<String> = payload
            .get("title")
            .and_then(Value::as_str)
            .map(kapi_model::py_strip)
            .map(str::to_owned)
            .into_iter()
            .collect();
        titles.extend(show.and_then(Value::as_str).map(str::to_owned));
        vec![("title", titles), ("show", flat(show))]
    }

    // ---- usage -------------------------------------------------------------------------

    pub fn upsert_usage(&self, rows: &[UsageHour]) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let current = self.now();
            let at = current.timestamp();
            let sync = Emitter::open(c, current)?;
            let mut slices = BTreeSet::new();
            if self.paused(c, current)? {
                result.skipped = rows.len() as u64;
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            let rules = Self::store_rules(c)?;
            for row in rows {
                // Conservative: even a partial overlap excludes the entire UTC hour.
                if Self::usage_hour_paused_in(c, row.hour)? {
                    result.skipped += 1;
                    continue;
                }
                if matches_rules(&rules, &[(row.kind.as_str(), vec![row.name.clone()])]) {
                    result.skipped += 1;
                    continue;
                }
                let (hour, kind, name_key, device) = row.key();
                let stored = c.one(
                    "SELECT seconds FROM usage_hours WHERE hour = ? AND kind = ? \
                     AND name_key = ? AND device_id = ?",
                    params![hour, kind, name_key, device],
                    |r| r.get::<_, i64>(0),
                )?;
                if stored == Some(row.seconds) {
                    result.skipped += 1;
                    continue;
                }
                c.execute(
                    UPSERT_USAGE,
                    params![hour, kind, name_key, device, row.name, row.seconds, at],
                )?;
                if stored.is_none() {
                    result.inserted += 1;
                } else {
                    result.updated += 1;
                }
                slices.insert((hour.clone(), kind.to_owned(), device.clone()));
                changed.push(json!([hour, kind, name_key, device]));
            }
            if let Some(sync) = &sync {
                sync.usage_slices(c, &slices)?;
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("usage", changed);
        Ok(result)
    }

    /// Replace the complete hour for one device and the supplied usage kinds.
    /// An empty replacement deletes the existing rows for those kinds.
    pub fn replace_usage_hour(
        &self,
        hour: Utc,
        device_id: &str,
        kinds: &[&str],
        rows: &[UsageHour],
    ) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let current = self.now();
            if self.paused(c, current)? {
                result.skipped = rows.len() as u64;
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            if Self::usage_hour_paused_in(c, hour)? {
                result.skipped = rows.len() as u64;
                return Ok(());
            }
            let rules = Self::store_rules(c)?;
            let mut target = BTreeMap::new();
            for &kind in kinds {
                if !matches!(kind, "app" | "domain") {
                    return Err(Error::Invalid);
                }
                target.insert(kind, BTreeMap::new());
            }
            for row in rows {
                let kind = row.kind.as_str();
                let Some(slice) = target.get_mut(kind) else {
                    result.skipped += 1;
                    continue;
                };
                if row.hour != hour
                    || row.device_id != device_id
                    || matches_rules(&rules, &[(kind, vec![row.name.clone()])])
                {
                    result.skipped += 1;
                    continue;
                }
                slice.insert(normalize(&row.name), row);
            }

            let hour = hour.timestamp();
            let at = current.timestamp();
            let mut slices = BTreeSet::new();
            for (kind, wanted) in target {
                let before = changed.len();
                let mut stored: BTreeMap<String, (String, i64)> = c
                    .all(
                        "SELECT name_key, name, seconds FROM usage_hours \
                         WHERE hour = ? AND kind = ? AND device_id = ?",
                        params![hour, kind, device_id],
                        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))),
                    )?
                    .into_iter()
                    .collect();
                for (name_key, row) in wanted {
                    match stored.remove(&name_key) {
                        Some((name, seconds)) if name == row.name && seconds == row.seconds => {
                            result.skipped += 1;
                            continue;
                        }
                        Some(_) => result.updated += 1,
                        None => result.inserted += 1,
                    }
                    c.execute(
                        UPSERT_USAGE,
                        params![hour, kind, name_key, device_id, row.name, row.seconds, at],
                    )?;
                    changed.push(json!([hour, kind, name_key, device_id]));
                }
                for name_key in stored.into_keys() {
                    c.execute(
                        "DELETE FROM usage_hours WHERE hour = ? AND kind = ? \
                         AND name_key = ? AND device_id = ?",
                        params![hour, kind, name_key, device_id],
                    )?;
                    result.updated += 1;
                    changed.push(json!([hour, kind, name_key, device_id]));
                }
                if changed.len() != before {
                    slices.insert((hour.clone(), kind.to_owned(), device_id.to_owned()));
                }
            }
            if let Some(sync) = Emitter::open(c, current)? {
                sync.usage_slices(c, &slices)?;
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("usage", changed);
        Ok(result)
    }

    // ---- now ---------------------------------------------------------------------------

    pub fn set_now(&self, slot: &str, source: &str, payload: Option<&Value>) -> Result<bool> {
        let mut changed = Vec::new();
        let mut paused = false;
        self.db.transaction(|c| {
            let current = self.now();
            let at = current.timestamp();
            paused = self.paused(c, current)?;
            if paused {
                changed = Self::clear_now(c)?;
                return Ok(());
            }
            let slot_kind =
                NowSlot::parse(slot).ok_or_else(|| value_error("Geçersiz anlık durum alanı"))?;
            let source =
                Source::parse(source).ok_or_else(|| value_error("Geçersiz anlık durum kaynağı"))?;
            let mut encoded = None;
            if let Some(payload) = payload {
                let model = NowPayload::from_value(slot_kind, payload)
                    .map_err(|_| value_error("Geçersiz anlık durum"))?;
                if !matches_rules(&Self::store_rules(c)?, &model.rule_fields()) {
                    encoded = Some(json_text(&model.to_value())?);
                }
            }
            let stored = c.one(
                "SELECT source, payload_json FROM now_state WHERE slot = ?",
                [slot],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )?;
            match encoded {
                None => {
                    if c.execute("DELETE FROM now_state WHERE slot = ?", [slot])? > 0 {
                        changed.push(slot.to_owned());
                    }
                }
                Some(encoded) => {
                    if stored.as_ref().map(|(s, p)| (s.as_str(), p.as_str()))
                        != Some((source.as_str(), encoded.as_str()))
                    {
                        c.execute(
                            "INSERT INTO now_state (slot, source, payload_json, updated_at) \
                             VALUES (?, ?, ?, ?) ON CONFLICT(slot) DO UPDATE SET \
                             source = excluded.source, payload_json = excluded.payload_json, \
                             updated_at = excluded.updated_at",
                            params![slot, source.as_str(), encoded, at],
                        )?;
                        changed.push(slot.to_owned());
                    }
                }
            }
            Ok(())
        })?;
        let any = !changed.is_empty();
        self.notify("now", changed.into_iter().map(Value::String).collect());
        Ok(any && !paused)
    }

    /// Clear only this producer's slot, preserving an alternative source.
    pub fn clear_now_if_source(&self, slot: &str, source: &str) -> Result<bool> {
        NowSlot::parse(slot).ok_or_else(|| value_error("Geçersiz anlık durum alanı"))?;
        let source = Source::parse(source).ok_or_else(|| invalid_source(source))?;
        let changed = self.db.transaction(|c| {
            c.execute(
                "DELETE FROM now_state WHERE slot = ? AND source = ?",
                [slot, source.as_str()],
            )
        })? > 0;
        self.notify(
            "now",
            if changed {
                vec![Value::String(slot.into())]
            } else {
                vec![]
            },
        );
        Ok(changed)
    }

    // ---- pause -------------------------------------------------------------------------

    pub fn pause(&self, minutes: Option<i64>) -> Result<()> {
        if minutes.is_some_and(|m| !(1..=1440).contains(&m)) {
            return Err(value_error("Duraklama 1–1440 dakika olmalı"));
        }
        let (mut changed, mut productivity_changed) = (Vec::new(), 0);
        self.tx(|c| {
            let current = self.now();
            let at = current.timestamp();
            let sync = Emitter::open(c, current)?;
            let already_paused = self.paused(c, current)?;
            let until = minutes
                .map(|m| {
                    current
                        .checked_add_seconds(m * 60)
                        .map(Utc::timestamp)
                        .ok_or(Error::Invalid)
                })
                .transpose()?;
            if !already_paused {
                c.execute("INSERT INTO pause_intervals (started_at) VALUES (?)", [&at])?;
            }
            c.put_setting_json("privacy_pause", &json!({ "until": until }))?;
            changed = Self::clear_now(c)?;
            productivity_changed = clear_current_task(c)?;
            crate::sync_import::discard_sp_staging(c)?;
            let started = c
                .one(
                    "SELECT MIN(started_at) FROM pause_intervals WHERE ended_at IS NULL",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )?
                .flatten();
            productivity_changed += Self::prune_productivity_days(
                c,
                started.as_deref().unwrap_or(&at),
                until.as_deref(),
                sync.as_ref(),
            )?;
            self.privacy_revision.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })?;
        self.notify("privacy", vec![json!("pause")]);
        self.notify("now", changed.into_iter().map(Value::String).collect());
        if productivity_changed > 0 {
            self.notify("source_data", vec![json!("superproductivity")]);
        }
        Ok(())
    }

    /// Cached daily aggregates must vanish immediately, even if the source never scans
    /// again. A malformed cached day cannot prevent a privacy action.
    fn prune_productivity_days(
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

    pub fn resume(&self) -> Result<()> {
        self.db.transaction(|c| {
            let current = self.now();
            // Close timed intervals at expiry, not at this later call.
            self.paused(c, current)?;
            c.execute(
                "UPDATE pause_intervals SET ended_at = ? WHERE ended_at IS NULL",
                [current.timestamp()],
            )?;
            c.execute("DELETE FROM settings WHERE key = ?", ["privacy_pause"])?;
            Ok(())
        })
    }

    /// Whether this hour overlaps any historical or currently active pause.
    pub fn usage_hour_paused(&self, hour: Utc) -> Result<bool> {
        self.db.transaction(|c| {
            self.paused(c, self.now())?;
            Self::usage_hour_paused_in(c, hour)
        })
    }

    pub fn is_paused(&self) -> Result<bool> {
        let mut changed = Vec::new();
        let paused = self.db.transaction(|c| {
            let paused = self.paused(c, self.now())?;
            if paused {
                changed = Self::clear_now(c)?;
            }
            Ok(paused)
        })?;
        self.notify("now", changed.into_iter().map(Value::String).collect());
        Ok(paused)
    }

    pub fn moment_paused(&self, at: Utc) -> Result<bool> {
        self.db.transaction(|c| {
            self.paused(c, self.now())?;
            Self::moment_paused_in(c, at)
        })
    }

    // ---- productivity ------------------------------------------------------------------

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
        self.db.transaction(|c| clear_current_task(c).map(|_| ()))
    }

    // ---- snapshots ---------------------------------------------------------------------

    pub fn put_snapshot(
        &self,
        source: &str,
        kind: &str,
        key: &str,
        payload: &Value,
        generation: &str,
    ) -> Result<bool> {
        let source = Source::parse(source).ok_or_else(|| invalid_source(source))?;
        // Snapshots share the JSON size/type bounds, without inventing an event.
        validate_json_object(payload)?;
        payload
            .get("title")
            .and_then(Value::as_str)
            .map(kapi_model::py_strip)
            .filter(|t| !t.is_empty() && t.chars().count() <= 500)
            .ok_or_else(|| value_error("Geçersiz metin"))?;
        if format!("{source}:snapshot:{key}").chars().count() > 512 {
            return Err(value_error("Snapshot anahtarı çok uzun"));
        }
        let stored = self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            if self.paused(c, self.now())? {
                return Ok(false);
            }
            let probe = Self::snapshot_probe_of(payload);
            if matches_rules(&Self::store_rules(c)?, &probe) {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation) \
                 VALUES (?, ?, ?, ?, ?) ON CONFLICT(source, kind, item_key) DO UPDATE SET \
                 payload_json = excluded.payload_json, generation = excluded.generation",
                params![source.as_str(), kind, key, json_text(payload)?, generation],
            )?;
            if let Some(sync) = &sync {
                sync.source_snapshot_put(c, source.as_str(), kind, key, generation, payload)?;
            }
            Ok(true)
        })?;
        if stored {
            self.notify("snapshot", vec![json!(format!("{source}:{kind}:{key}"))]);
        }
        Ok(stored)
    }

    pub fn finish_snapshots(&self, source: &str, kind: &str, generation: &str) -> Result<()> {
        self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            if !self.paused(c, self.now())? {
                c.execute(
                    "DELETE FROM source_snapshots WHERE source = ? AND kind = ? AND generation != ?",
                    [source, kind, generation],
                )?;
                if let Some(sync) = &sync {
                    sync.source_snapshot_finish(c, source, kind, generation)?;
                }
            }
            Ok(())
        })
    }

    /// Delete collector cursor/state settings for `source` inside an active transaction.
    pub fn clear_source_state_in(c: &Conn<'_>, source: &str) -> Result<()> {
        let source = Source::parse(source).ok_or_else(|| invalid_source(source))?;
        c.delete_setting(&format!("source:{}:state", source.as_str()))?;
        if source == Source::Steam {
            c.delete_settings_glob("source:steam:game:*")?;
            c.delete_settings_glob("source:steam:queue:*")?;
        }
        Ok(())
    }

    pub fn delete_source_data(&self, source: &str) -> Result<usize> {
        self.delete_source_data_authorized(source, None)
    }

    /// [`Ingest::delete_source_data`] with the reference to the root-signed
    /// `purge_authorize` change (§4.5). With sync enabled and no authorization the local
    /// deletion still commits and a persistent `privacy_sync_blocked` purge intent is stored.
    pub fn delete_source_data_authorized(
        &self,
        source: &str,
        authorization: Option<&kapi_sync::model::Authorization>,
    ) -> Result<usize> {
        let source = Source::parse(source).ok_or_else(|| invalid_source(source))?;
        let count = self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            let mut count = c.execute("DELETE FROM events WHERE source = ?", [source.as_str()])?
                + c.execute(
                    "DELETE FROM source_snapshots WHERE source = ?",
                    [source.as_str()],
                )?;
            if source == Source::Activitywatch {
                count += c.execute("DELETE FROM usage_hours", [])?;
            }
            Self::clear_source_state_in(c, source.as_str())?;
            if source == Source::Superproductivity {
                crate::sync_import::discard_sp_staging(c)?;
            }
            if let Some(sync) = &sync {
                sync.purge_source(c, source.as_str(), authorization)?;
            }
            Ok(count)
        })?;
        self.notify("source_data", vec![json!(source.as_str())]);
        Ok(count)
    }

    // ---- never-store rules -------------------------------------------------------------

    fn rule(field: &str, value: &str) -> Result<(String, String)> {
        let key = normalize(value);
        if !RULE_FIELDS.contains(&field) || key.is_empty() {
            return Err(value_error("Geçersiz saklamama kuralı"));
        }
        Ok((field.to_owned(), key))
    }

    pub fn add_store_rule(&self, field: &str, value: &str) -> Result<bool> {
        let (field, key) = Self::rule(field, value)?;
        let mut cleared = Vec::new();
        let mut added = false;
        self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            added = c.execute(
                "INSERT INTO store_rules (field, value_key, created_at) VALUES (?, ?, ?) \
                 ON CONFLICT(field, value_key) DO NOTHING",
                [&field, &key, &self.now().timestamp()],
            )? > 0;
            let slots: Vec<(String, String)> = c.all(
                "SELECT slot, payload_json FROM now_state ORDER BY slot",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            for (slot, payload) in slots {
                let kind = NowSlot::parse(&slot).ok_or(Error::Invalid)?;
                let model = NowPayload::from_value(kind, &serde_json::from_str(&payload)?)?;
                let rule = [(field.clone(), key.clone())];
                if matches_rules(&rule, &model.rule_fields()) {
                    c.execute("DELETE FROM now_state WHERE slot = ?", [&slot])?;
                    cleared.push(slot);
                }
            }
            if added {
                crate::sync_import::discard_sp_staging(c)?;
            }
            if added || !cleared.is_empty() {
                self.privacy_revision.fetch_add(1, Ordering::SeqCst);
            }
            if let (Some(sync), true) = (&sync, added) {
                // §5: unsealed outbox items are re-filtered against the new rule.
                sync.refilter_unsealed(c, &Self::store_rules(c)?)?;
            }
            Ok(())
        })?;
        if added || !cleared.is_empty() {
            self.notify("privacy", vec![json!("store_rule")]);
        }
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        Ok(added)
    }

    pub fn remove_store_rule(&self, field: &str, value: &str) -> Result<bool> {
        let (field, key) = Self::rule(field, value)?;
        Ok(self.db.transaction(|c| {
            c.execute(
                "DELETE FROM store_rules WHERE field = ? AND value_key = ?",
                [&field, &key],
            )
        })? > 0)
    }

    pub fn list_store_rules(&self) -> Result<Vec<(String, String)>> {
        self.db.read(Self::store_rules)
    }

    /// Match current rules against raw candidate strings.
    pub fn matches_store_rule(&self, probe: &[(&str, Vec<String>)]) -> Result<bool> {
        self.db
            .read(|c| Ok(matches_rules(&Self::store_rules(c)?, probe)))
    }
}

fn invalid_source(source: &str) -> Error {
    Error::Value(format!("{} is not a valid Source", py_repr(source)))
}
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    format!("{quote}{}{quote}", text.replace('\\', "\\\\"))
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
