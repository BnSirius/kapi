//! Event writes shared by submitted and replicated records.

use super::{event_from_row, matches_rules, value_error, Ingest, IngestResult, EVENT_COLUMNS};
use crate::sync_hooks::Emitter;
use crate::{Conn, Error, Origin, Result};
use kapi_model::{json_text, normalize, Event, Source, Utc};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn content_key(event: &Event) -> String {
    let text = [
        normalize(event.event_type.as_str()),
        normalize(&event.title),
        normalize(event.subtitle.as_deref().unwrap_or("")),
    ]
    .join("\0");
    hex::encode(Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EventWrite {
    /// New row; the event id is the canonical id.
    Inserted,
    /// Same dedup key, duration/meta changed. Carries the canonical (stored) id.
    Updated { canonical_id: String },
    /// Same dedup key, nothing to change. Carries the canonical id.
    Unchanged { canonical_id: String },
    /// The dedup key identifies incompatible content, or a remote id is already in use.
    Conflict,
}

/// Per-event outcome returned by [`Ingest::submit_events_detailed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventOutcome {
    Inserted { event_id: String },
    Updated { event_id: String },
    Deduplicated { event_id: String },
    Paused,
    Blocked,
}

impl Ingest {
    pub fn submit_events(&self, events: &[Event]) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let current = self.now();
            let sync = Emitter::open(c, current)?;
            if self.paused(c, current)? {
                result.skipped = events.len() as u64;
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            let rules = Self::store_rules(c)?;
            for event in events {
                if Self::event_blocked(c, &rules, event, current)? {
                    result.skipped += 1;
                    continue;
                }
                match Self::write_event(c, event, current, sync.as_ref())? {
                    EventWrite::Inserted => {
                        result.inserted += 1;
                        changed.push(Value::String(event.id.clone()));
                    }
                    EventWrite::Updated { canonical_id } => {
                        result.updated += 1;
                        changed.push(Value::String(canonical_id));
                    }
                    EventWrite::Conflict | EventWrite::Unchanged { .. } => result.skipped += 1,
                }
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("event", changed);
        Ok(result)
    }

    /// Same privacy, pause, and deduplication pipeline as [`Self::submit_events`], but reports
    /// a per-event outcome (including canonical `event_id` and active/historical pause status).
    pub fn submit_events_detailed(&self, events: &[Event]) -> Result<Vec<EventOutcome>> {
        let mut outcomes = Vec::with_capacity(events.len());
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let current = self.now();
            let sync = Emitter::open(c, current)?;
            if self.paused(c, current)? {
                outcomes.resize(events.len(), EventOutcome::Paused);
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            let rules = Self::store_rules(c)?;
            for event in events {
                if event.started_at.micros_since(current) > 24 * super::HOUR_MICROS {
                    outcomes.push(EventOutcome::Blocked);
                    continue;
                }
                if Self::event_paused(c, event)? {
                    outcomes.push(EventOutcome::Paused);
                    continue;
                }
                if matches_rules(&rules, &Self::event_probe_of(event)) {
                    outcomes.push(EventOutcome::Blocked);
                    continue;
                }
                match Self::write_event(c, event, current, sync.as_ref())? {
                    EventWrite::Inserted => {
                        changed.push(Value::String(event.id.clone()));
                        outcomes.push(EventOutcome::Inserted {
                            event_id: event.id.clone(),
                        });
                    }
                    EventWrite::Updated { canonical_id } => {
                        changed.push(Value::String(canonical_id.clone()));
                        outcomes.push(EventOutcome::Updated {
                            event_id: canonical_id,
                        });
                    }
                    EventWrite::Unchanged { canonical_id } => {
                        outcomes.push(EventOutcome::Deduplicated {
                            event_id: canonical_id,
                        });
                    }
                    EventWrite::Conflict => outcomes.push(EventOutcome::Blocked),
                }
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("event", changed);
        Ok(outcomes)
    }

    /// Writes a policy-checked event in the caller's transaction. The first row
    /// retains its identity and descriptive fields. Duration only grows and
    /// metadata is replaced as a whole.
    pub(crate) fn write_event(
        c: &Conn<'_>,
        event: &Event,
        now: Utc,
        sync: Option<&Emitter>,
    ) -> Result<EventWrite> {
        let remote = c.origin() == Origin::Remote;
        let key = content_key(event);
        let metadata = json_text(&Value::Object(event.meta.clone()))?;
        let at = now.timestamp();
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
            // The id must be free: an id owned by another dedup key is a conflict, never an
            // overwrite.
            if remote
                && c.one("SELECT 1 FROM events WHERE id = ?", [&event.id], |_| Ok(()))?
                    .is_some()
            {
                return Ok(EventWrite::Conflict);
            }
            let ended = event.ended_at()?.map(Utc::timestamp);
            let media_item_id = if matches!(
                event.event_type,
                kapi_model::EventType::Watch
                    | kapi_model::EventType::Game
                    | kapi_model::EventType::Read
                    | kapi_model::EventType::Listen
            ) {
                crate::catalog::resolve_event_item(c, event, now.micros().div_euclid(1_000_000))
                    .ok()
                    .flatten()
            } else {
                None
            };
            c.execute(
                "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
                 title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
                 updated_at, media_item_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
                    at,
                    media_item_id
                ],
            )?;
            if let Some(sync) = sync {
                sync.event_put(c, event)?;
            }
            crate::changes::append_change_in(
                c,
                "event.created",
                &event.id,
                Some(event.event_type.as_str()),
            )?;
            return Ok(EventWrite::Inserted);
        };
        if stored_source != event.source.as_str() || stored_key != key {
            return Ok(EventWrite::Conflict);
        }
        let mut stored = stored?;
        // Sync validates the original time and kind. Per-device sources also validate
        // the device, while cloud sources can report the same upstream record from
        // different devices (K6/6.7). Local producers keep the first row's fields.
        if remote
            && (stored.kind != event.kind
                || stored.started_at != event.started_at
                || (stored.device_id != event.device_id
                    && !crate::sync_migration::CLOUD.contains(&event.source.as_str())))
        {
            return Ok(EventWrite::Conflict);
        }
        let duration = match (stored.duration_s, event.duration_s) {
            (Some(old), Some(new)) => Some(old.max(new)),
            (old, _) => old,
        };
        let effective_meta = if !remote && event.source == Source::GameScrobble {
            let mut merged = event.meta.clone();
            for meta_key in ["platform", "external_id", "client"] {
                if matches!(merged.get(meta_key), None | Some(Value::Null)) {
                    if let Some(prev) = stored.meta.get(meta_key).filter(|v| !v.is_null()) {
                        merged.insert(meta_key.to_owned(), prev.clone());
                    }
                }
            }
            Some(merged)
        } else {
            None
        };
        let metadata = match &effective_meta {
            Some(merged) => json_text(&Value::Object(merged.clone()))?,
            None => metadata,
        };
        let stored_meta = json_text(&Value::Object(stored.meta.clone()))?;
        if duration == stored.duration_s && metadata == stored_meta {
            return Ok(EventWrite::Unchanged {
                canonical_id: stored.id,
            });
        }
        let ended = match duration {
            Some(seconds) => Some(
                stored
                    .started_at
                    .checked_add_seconds(seconds)
                    .ok_or_else(|| {
                        if remote {
                            Error::Invalid
                        } else {
                            value_error("Geçersiz olay zamanı")
                        }
                    })?
                    .timestamp(),
            ),
            None => None,
        };
        c.execute(
            "UPDATE events SET duration_s = ?, ended_at = ?, meta_json = ?, updated_at = ? \
             WHERE id = ?",
            params![duration, ended, metadata, at, stored.id],
        )?;
        if let Some(sync) = sync {
            stored.duration_s = duration;
            stored.meta = effective_meta.unwrap_or_else(|| event.meta.clone());
            sync.event_put(c, &stored)?;
        }
        Ok(EventWrite::Updated {
            canonical_id: stored.id,
        })
    }
}
