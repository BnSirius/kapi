//! Never-store ("hiç saklama") rule evaluation — the matching half of
//! `Ingest._matches`; writing, pausing and persistence stay in R2.
//!
//! Deliberately **not** the view semantics: a `title` store rule matches by
//! *substring* of the normalised text, every other field by equality, and only
//! plain strings (or a flat list of them) are inspected — nested artist
//! objects are not opened here (view hide rules do open them). These are the
//! unchanged reference semantics; the golden R2 cases depend on them.

use crate::fields::{HideField, Rule};
use crate::text::normalize;
use crate::view::NowSlot;
use serde_json::Value;
use std::collections::BTreeMap;

/// Candidate values per rule field (`**fields` of `_matches`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreFields(BTreeMap<&'static str, Value>);

impl StoreFields {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder: `value` is a string, a list of strings, or anything else
    /// (anything else never matches).
    pub fn with(mut self, field: HideField, value: Value) -> Self {
        self.0.insert(field.as_str(), value);
        self
    }
}

/// The current never-store rules (`list_store_rules`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreRules(Vec<Rule>);

impl StoreRules {
    pub fn new(rules: impl IntoIterator<Item = Rule>) -> Self {
        Self(rules.into_iter().collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `_matches(rules, **fields)`.
    pub fn matches(&self, fields: &StoreFields) -> bool {
        self.0.iter().any(|rule| {
            let Some(value) = fields.0.get(rule.field.as_str()) else {
                return false;
            };
            let items: Vec<&Value> = match value {
                Value::Array(list) => list.iter().collect(),
                other => vec![other],
            };
            items.into_iter().any(|item| match item {
                Value::String(text) => {
                    let normalized = normalize(text);
                    if rule.field == HideField::Title {
                        normalized.contains(rule.key.as_str())
                    } else {
                        normalized == rule.key
                    }
                }
                _ => false,
            })
        })
    }

    /// The slots a rule set would clear (`add_store_rule` / `set_now`
    /// semantics): every slot whose payload matches any rule.
    pub fn matching_now_slots(&self, now: &Value) -> Vec<NowSlot> {
        NowSlot::ALL
            .iter()
            .copied()
            .filter(|slot| {
                now.get(slot.as_str())
                    .filter(|payload| payload.is_object())
                    .is_some_and(|payload| self.matches(&now_fields(*slot, payload)))
            })
            .collect()
    }
}

fn get(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

/// Fields `submit_events` checks for one event: `artist`, `title` (title,
/// subtitle and the Hardcover `source_title` alias), `show`, and `game` for
/// game/achievement events (F06, F07).
pub fn event_fields(event: &Value) -> StoreFields {
    let meta = event.get("meta").cloned().unwrap_or(Value::Null);
    let kind = event.get("type").and_then(Value::as_str);
    let mut titles = vec![get(event, "title"), get(event, "subtitle")];
    if event.get("source").and_then(Value::as_str) == Some("hardcover") && kind == Some("read") {
        if let Some(alias) = meta.get("source_title").filter(|v| v.is_string()) {
            titles.push(alias.clone());
        }
    }
    let game = if matches!(kind, Some("game" | "achievement")) {
        get(event, "title")
    } else {
        Value::Null
    };
    StoreFields::new()
        .with(HideField::Artist, get(&meta, "artist"))
        .with(HideField::Title, Value::Array(titles))
        .with(HideField::Show, get(&meta, "show"))
        .with(HideField::Game, game)
}

/// `_now_fields` for one now-slot payload.
pub fn now_fields(slot: NowSlot, payload: &Value) -> StoreFields {
    match slot {
        NowSlot::Listening => StoreFields::new()
            .with(HideField::Artist, get(payload, "artist"))
            .with(HideField::Title, get(payload, "title")),
        NowSlot::Watching => {
            let show = payload.get("show").filter(|v| crate::fields::truthy(v));
            StoreFields::new()
                .with(
                    HideField::Show,
                    show.cloned().unwrap_or_else(|| get(payload, "title")),
                )
                .with(
                    HideField::Title,
                    Value::Array(vec![
                        get(payload, "title"),
                        get(payload, "episode"),
                        get(payload, "show"),
                    ]),
                )
        }
        NowSlot::App => StoreFields::new().with(HideField::App, get(payload, "name")),
        NowSlot::Game => StoreFields::new().with(HideField::Game, get(payload, "name")),
    }
}

/// Usage rows: `_matches(rules, **{row.kind: row.name})`. Unknown kinds match nothing.
pub fn usage_fields(kind: &str, name: &str) -> StoreFields {
    match HideField::parse(kind) {
        Some(field @ (HideField::App | HideField::Domain)) => {
            StoreFields::new().with(field, Value::String(name.to_owned()))
        }
        _ => StoreFields::new(),
    }
}

/// Steam (F07): a game name is checked as both `game` and `title`.
pub fn game_name_fields(names: &[&str]) -> StoreFields {
    let list = Value::Array(
        names
            .iter()
            .map(|n| Value::String((*n).to_owned()))
            .collect(),
    );
    StoreFields::new()
        .with(HideField::Game, list.clone())
        .with(HideField::Title, list)
}
