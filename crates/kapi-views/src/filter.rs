//! Output filtering: the Rust counterpart of `views/filtering.py`.
//!
//! Records are **projections** (`serde_json::Value`), shaped like the Python
//! `model_dump(mode="json")` of `Event` / `NowState` / usage rows, because the
//! typed models (`kapi-model`) are wired in at R4. A hidden record is removed
//! whole — no redaction markers, no counts, no "hidden" flags.
//!
//! Defaults are closed: a record type that is not in the view's allow-list, a
//! slot that is not an object, a nesting depth that cannot be searched, a
//! missing/odd `type`, all end up *hidden*; unknown top-level event keys are
//! dropped from the payload.

use crate::fields::{fields_for, hidden, Fields, Shape};
use crate::view::{EventType, NowSlot, UsageKind, View, OWNER_ID, PUBLIC_ID};
use serde_json::{Map, Value};

/// Top-level keys of an `Event` payload (`core/models.py:Event`). Anything
/// else is dropped from filtered payloads; a new field must be added here on
/// purpose (and given a hide-rule binding in `fields.rs` if it carries names).
pub const EVENT_PAYLOAD_KEYS: [&str; 11] = [
    "id",
    "kind",
    "type",
    "source",
    "device_id",
    "dedup_key",
    "title",
    "subtitle",
    "started_at",
    "duration_s",
    "meta",
];

fn overlay<'a>(fields: &mut Fields<'a>, shape: Shape, data: &'a Value) {
    // Python `dict.update`: a shape *replaces* the base binding of the same
    // field (it does not union). See report §"Python farkları ve riskler".
    for (name, values) in fields_for(shape, data) {
        fields.insert(name, values);
    }
}

impl View {
    /// Types a restricted read may see: the allow-list minus `achievement`
    /// on `public` (achievements are never public, even if allow-listed).
    pub fn readable_event_types(&self) -> std::collections::BTreeSet<EventType> {
        let mut types = self.event_types.clone();
        if self.id == PUBLIC_ID {
            types.remove(&EventType::Achievement);
        }
        types
    }

    /// `event_allowed`.
    pub fn event_allowed(&self, event: &Value) -> bool {
        let Some(kind) = event
            .get("type")
            .and_then(Value::as_str)
            .and_then(EventType::parse)
        else {
            return false;
        };
        // `work` is a snapshot permission, never an Event (Python rejects it).
        if kind == EventType::Work
            || !self.event_types.contains(&kind)
            || (self.id == PUBLIC_ID && kind == EventType::Achievement)
        {
            return false;
        }
        if self.rules.is_empty() {
            return true;
        }
        let source = event.get("source").and_then(Value::as_str);
        let mut fields = fields_for(Shape::Event, event);
        if source == Some("lastfm") || kind == EventType::Listen {
            overlay(&mut fields, Shape::Listen, event);
        }
        // Source, not just type: movie ratings have neither show nor subtitle.
        if source == Some("trakt") || matches!(kind, EventType::Watch | EventType::Rating) {
            overlay(&mut fields, Shape::Screen, event);
        }
        if kind == EventType::Game {
            overlay(&mut fields, Shape::GameEvent, event);
        }
        // F06: only Hardcover `read` events carry a corrected-title alias.
        if source == Some("hardcover") && kind == EventType::Read {
            if let Some(alias) = event
                .get("meta")
                .and_then(|meta| meta.get("source_title"))
                .filter(|value| value.is_string())
            {
                fields.entry("title").or_default().push(alias);
            }
        }
        !hidden(&self.rules, &fields)
    }

    /// `filtered_now`: hidden or unallowed slots become `null`; unknown
    /// top-level keys are dropped; a slot that is not an object is `null`.
    pub fn filter_now(&self, now: &Value) -> Value {
        let mut out = Map::new();
        for slot in NowSlot::ALL {
            let shape = match slot {
                NowSlot::Listening => Shape::Listening,
                NowSlot::Watching => Shape::Watching,
                NowSlot::App => Shape::App,
                NowSlot::Game => Shape::Game,
            };
            let visible = match now.get(slot.as_str()) {
                Some(item) if item.is_object() => {
                    self.now_slots.contains(slot) && !hidden(&self.rules, &fields_for(shape, item))
                }
                _ => false,
            };
            out.insert(
                slot.as_str().to_owned(),
                if visible {
                    now[slot.as_str()].clone()
                } else {
                    Value::Null
                },
            );
        }
        let updated = match now.get("updated_at") {
            Some(value @ Value::String(_)) => value.clone(),
            _ => Value::Null,
        };
        out.insert("updated_at".into(), updated);
        Value::Object(out)
    }

    /// `usage_allowed`.
    pub fn usage_allowed(&self, kind: &str, name: &str) -> bool {
        let Some(kind) = UsageKind::parse(kind) else {
            return false;
        };
        if !self.usage_kinds.contains(&kind) {
            return false;
        }
        let shape = match kind {
            UsageKind::App => Shape::App,
            UsageKind::Domain => Shape::Domain,
        };
        let data = Value::Object(Map::from_iter([(
            "name".to_owned(),
            Value::String(name.to_owned()),
        )]));
        !hidden(&self.rules, &fields_for(shape, &data))
    }

    /// `productivity_allowed` for a Super Productivity day payload.
    pub fn productivity_allowed(&self, payload: &Value) -> bool {
        if !self.event_types.contains(&EventType::Work) {
            return false;
        }
        let mut fields = Fields::new();
        fields.insert(
            "title",
            ["title", "project_title", "parent_title"]
                .iter()
                .filter_map(|key| payload.get(*key))
                .collect(),
        );
        !hidden(&self.rules, &fields)
    }

    /// `filtered_status`: only the owner sees source progress; everyone else
    /// gets the process state and an empty source map (no side channel).
    pub fn filter_status(&self, status: &Value) -> Value {
        if self.id == OWNER_ID {
            return status.clone();
        }
        let mut out = Map::new();
        out.insert(
            "kapi".into(),
            status.get("kapi").cloned().unwrap_or(Value::Null),
        );
        out.insert("sources".into(), Value::Object(Map::new()));
        Value::Object(out)
    }

    /// `device_fields`: the device name is shown only when the view opts in.
    /// An empty name is treated as no name (Python would crash on it).
    pub fn device_name<'a>(&self, device_name: Option<&'a str>) -> Option<&'a str> {
        device_name.filter(|name| self.show_device_names && !name.is_empty())
    }

    /// `event_payload`: `None` when the event is hidden; otherwise the known
    /// `Event` keys plus `device_name` when the view shows device names.
    /// `device_name` is the *trusted* name looked up for `event.device_id`;
    /// any `device_name` already inside `event` is discarded.
    pub fn event_payload(&self, event: &Value, device_name: Option<&str>) -> Option<Value> {
        if !self.event_allowed(event) {
            return None;
        }
        let source = event.as_object()?;
        let mut out = Map::new();
        for key in EVENT_PAYLOAD_KEYS {
            if let Some(value) = source.get(key) {
                out.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(name) = self.device_name(device_name) {
            out.insert("device_name".into(), Value::String(name.to_owned()));
        }
        Some(Value::Object(out))
    }
}
