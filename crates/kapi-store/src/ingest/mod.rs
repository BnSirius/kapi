//! The single data write path: privacy, deduplication,
//! atomic commits and post-commit notifications.
//!
//! Dedup updates keep the original event identity and descriptive/time fields; only
//! metadata and the monotonically growing duration are refreshed.
mod privacy;
mod usage;

pub use privacy::{matches_rules, RULE_FIELDS};

use crate::sync_hooks::Emitter;
use crate::{Conn, Database, Error, Origin, Result};
use kapi_model::{
    json_text, normalize, validate_json_object, Event, EventKind, EventType, NowPayload, NowSlot,
    Source, Utc,
};
use rusqlite::{params, Row};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const HOUR_MICROS: i64 = 3_600_000_000;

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

pub(crate) fn value_error(message: &str) -> Error {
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
    pub(crate) fn tx<T>(&self, f: impl FnOnce(&Conn<'_>) -> Result<T>) -> Result<T> {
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
    pub(crate) fn now(&self) -> Utc {
        (self.clock)()
    }

    pub(crate) fn notify(&self, kind: &str, identifiers: Vec<Value>) {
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
}

fn invalid_source(source: &str) -> Error {
    let quote = if source.contains('\'') && !source.contains('"') {
        '"'
    } else {
        '\''
    };
    Error::Value(format!(
        "{quote}{}{quote} is not a valid Source",
        source.replace('\\', "\\\\")
    ))
}
