//! View definition, validation and the pure state transitions of
//! `src/kapi/store/views.py` (everything except SQL).
//!
//! Unknown things are never "visible by default": an unknown rule field makes
//! the whole view unusable (`ViewError::Invalid`, i.e. deny-all) because
//! silently dropping a rule would reveal what it hides; unknown allow-list
//! entries grant nothing and are ignored.

use crate::fields::{HideField, Rule};
use crate::text::{normalize, py_strip};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub const OWNER_ID: &str = "owner";
pub const PUBLIC_ID: &str = "public";

/// Maximum characters of a view name / hide-rule value (`views.py`).
pub const MAX_NAME_CHARS: usize = 200;
pub const MAX_RULE_VALUE_CHARS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ViewError {
    /// `ValueError` → HTTP 400 (and, when loading, "unusable view": deny all).
    Invalid,
    /// `ViewMissing` → 404 (403 for token reads).
    Missing,
    /// `ViewConflict` → 409.
    Conflict,
}

impl std::fmt::Display for ViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ViewError::Invalid => "Geçersiz görünüm",
            ViewError::Missing => "Görünüm bulunamadı",
            ViewError::Conflict => "Görünüm çakışması",
        })
    }
}
impl std::error::Error for ViewError {}

macro_rules! token_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

token_enum! {
    /// `EventType` (`core/models.py`). `Work` exists only as a view permission
    /// (daily snapshots); work is never an `Event`.
    EventType {
        Listen => "listen", Watch => "watch", Read => "read", Game => "game",
        Achievement => "achievement", Rating => "rating", Work => "work",
    }
}
token_enum! {
    NowSlot { Listening => "listening", Watching => "watching", App => "app", Game => "game" }
}
token_enum! {
    UsageKind { App => "app", Domain => "domain" }
}

fn sorted_strings<T: Copy>(set: &BTreeSet<T>, name: impl Fn(T) -> &'static str) -> Value {
    let mut names: Vec<&str> = set.iter().map(|item| name(*item)).collect();
    names.sort_unstable();
    json!(names)
}

/// A named output policy. Field-for-field `kapi.store.views.View`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub id: String,
    pub name: String,
    pub event_types: BTreeSet<EventType>,
    pub now_slots: BTreeSet<NowSlot>,
    pub usage_kinds: BTreeSet<UsageKind>,
    pub enabled: bool,
    pub builtin: bool,
    pub revision: u64,
    pub rules: BTreeSet<Rule>,
    pub show_device_names: bool,
}

/// Validated name + allow-lists (`ViewStore._values`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewSpec {
    pub name: String,
    pub event_types: BTreeSet<EventType>,
    pub now_slots: BTreeSet<NowSlot>,
    pub usage_kinds: BTreeSet<UsageKind>,
}

impl ViewSpec {
    /// Strict: every list item must be a known token, the name 1–200 chars.
    pub fn new<S: AsRef<str>>(
        name: &str,
        event_types: &[S],
        now_slots: &[S],
        usage_kinds: &[S],
    ) -> Result<ViewSpec, ViewError> {
        // Python checks the *unstripped* length, then stores the stripped name.
        if py_strip(name).is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(ViewError::Invalid);
        }
        fn parse_all<T: Ord, S: AsRef<str>>(
            items: &[S],
            parse: impl Fn(&str) -> Option<T>,
        ) -> Result<BTreeSet<T>, ViewError> {
            items
                .iter()
                .map(|item| parse(item.as_ref()).ok_or(ViewError::Invalid))
                .collect()
        }
        Ok(ViewSpec {
            name: py_strip(name).to_owned(),
            event_types: parse_all(event_types, EventType::parse)?,
            now_slots: parse_all(now_slots, NowSlot::parse)?,
            usage_kinds: parse_all(usage_kinds, UsageKind::parse)?,
        })
    }

    /// The defaults of a new personal view: no events, no usage, and the four
    /// now slots (product decision: app/game slots are on).
    pub fn personal_defaults(name: &str) -> Result<ViewSpec, ViewError> {
        let none: [&str; 0] = [];
        let mut spec = ViewSpec::new(name, &none, &none, &none)?;
        spec.now_slots = NowSlot::ALL.iter().copied().collect();
        Ok(spec)
    }
}

impl Rule {
    /// `ViewStore.rule` input validation: known field, non-empty after
    /// normalisation, at most 500 characters. The key is the normalised value.
    pub fn parse_hide(field: &str, value: &str) -> Result<Rule, ViewError> {
        let field = HideField::parse(field).ok_or(ViewError::Invalid)?;
        let key = normalize(value);
        if key.is_empty() || value.chars().count() > MAX_RULE_VALUE_CHARS {
            return Err(ViewError::Invalid);
        }
        Ok(Rule { field, key })
    }

    /// `Ingest._rule` (never-store): like hide rules but **no length limit**.
    pub fn parse_store(field: &str, value: &str) -> Result<Rule, ViewError> {
        let field = HideField::parse(field).ok_or(ViewError::Invalid)?;
        let key = normalize(value);
        if key.is_empty() {
            return Err(ViewError::Invalid);
        }
        Ok(Rule { field, key })
    }
}

impl View {
    /// Built-in owner (schema v1 + the `work` and device-name migrations).
    pub fn owner() -> View {
        View {
            id: OWNER_ID.into(),
            name: "Owner".into(),
            event_types: EventType::ALL.iter().copied().collect(),
            now_slots: NowSlot::ALL.iter().copied().collect(),
            usage_kinds: UsageKind::ALL.iter().copied().collect(),
            enabled: true,
            builtin: true,
            revision: 1,
            rules: BTreeSet::new(),
            show_device_names: true,
        }
    }

    /// Built-in public view as migrated: **disabled**, no usage, no device
    /// names, only listen/watch/read/rating and listening/watching.
    pub fn public_default() -> View {
        View {
            id: PUBLIC_ID.into(),
            name: "Public".into(),
            event_types: [
                EventType::Listen,
                EventType::Watch,
                EventType::Read,
                EventType::Rating,
            ]
            .into_iter()
            .collect(),
            now_slots: [NowSlot::Listening, NowSlot::Watching]
                .into_iter()
                .collect(),
            usage_kinds: BTreeSet::new(),
            enabled: false,
            builtin: true,
            revision: 1,
            rules: BTreeSet::new(),
            show_device_names: false,
        }
    }

    /// `ViewStore.create`: enabled, not built-in, revision 1, no rules. The id
    /// (a random UUID) is chosen by the caller.
    pub fn create(id: &str, spec: ViewSpec, show_device_names: bool) -> View {
        View {
            id: id.to_owned(),
            name: spec.name,
            event_types: spec.event_types,
            now_slots: spec.now_slots,
            usage_kinds: spec.usage_kinds,
            enabled: true,
            builtin: false,
            revision: 1,
            rules: BTreeSet::new(),
            show_device_names,
        }
    }

    /// `ViewStore.update`: owner is immutable (409); `enabled: None` keeps the
    /// previous value; the revision grows; rules are kept.
    pub fn updated(
        &self,
        spec: ViewSpec,
        enabled: Option<bool>,
        show_device_names: bool,
    ) -> Result<View, ViewError> {
        if self.id == OWNER_ID {
            return Err(ViewError::Conflict);
        }
        Ok(View {
            name: spec.name,
            event_types: spec.event_types,
            now_slots: spec.now_slots,
            usage_kinds: spec.usage_kinds,
            enabled: enabled.unwrap_or(self.enabled),
            show_device_names,
            revision: self.revision + 1,
            ..self.clone()
        })
    }

    /// `ViewStore.rule` (add). Validation precedes the owner conflict, as in
    /// Python; adding an existing rule is idempotent but still bumps the revision.
    pub fn with_rule(&self, field: &str, value: &str) -> Result<View, ViewError> {
        let rule = Rule::parse_hide(field, value)?;
        if self.id == OWNER_ID {
            return Err(ViewError::Conflict);
        }
        let mut next = self.clone();
        next.rules.insert(rule);
        next.revision += 1;
        Ok(next)
    }

    /// `ViewStore.rule(remove=True)`: removing an absent rule is `Missing`.
    pub fn without_rule(&self, field: &str, value: &str) -> Result<View, ViewError> {
        let rule = Rule::parse_hide(field, value)?;
        if self.id == OWNER_ID {
            return Err(ViewError::Conflict);
        }
        let mut next = self.clone();
        if !next.rules.remove(&rule) {
            return Err(ViewError::Missing);
        }
        next.revision += 1;
        Ok(next)
    }

    /// `ViewStore.delete`: built-in views and views bound to an active
    /// (non-revoked) token cannot be deleted.
    pub fn check_deletable(&self, active_token_bound: bool) -> Result<(), ViewError> {
        if self.builtin || active_token_bound {
            Err(ViewError::Conflict)
        } else {
            Ok(())
        }
    }

    /// `View.payload()`: the management API / golden representation. The rule
    /// `value` is the normalised key; `revision` is internal and omitted.
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "event_types": sorted_strings(&self.event_types, EventType::as_str),
            "now_slots": sorted_strings(&self.now_slots, NowSlot::as_str),
            "usage_kinds": sorted_strings(&self.usage_kinds, UsageKind::as_str),
            "show_device_names": self.show_device_names,
            "enabled": self.enabled,
            "builtin": self.builtin,
            "rules": self.rules.iter()
                .map(|rule| json!({"field": rule.field.as_str(), "value": rule.key}))
                .collect::<Vec<_>>(),
        })
    }

    /// Inverse of [`View::to_value`]. **Fails closed**: a missing or mistyped
    /// `id`/`name`/lists/`enabled`/`rules`, or a rule with an unknown field,
    /// is an error (the caller must then treat the view as unusable). Optional
    /// `builtin`, `show_device_names` and `revision` default to the
    /// restrictive values (false / false / 0). Rule values are taken as
    /// stored keys; they are not re-normalised (that would break rules that
    /// are not fixed points of `normalize`).
    pub fn from_value(value: &Value) -> Result<View, ViewError> {
        let object = value.as_object().ok_or(ViewError::Invalid)?;
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(ViewError::Invalid)
        };
        let flag = |key: &str, default: Option<bool>| match object.get(key) {
            Some(Value::Bool(b)) => Ok(*b),
            None => default.ok_or(ViewError::Invalid),
            Some(_) => Err(ViewError::Invalid),
        };
        let list = |key: &str| -> Result<&Vec<Value>, ViewError> {
            object
                .get(key)
                .and_then(Value::as_array)
                .ok_or(ViewError::Invalid)
        };
        // Unknown allow-list entries grant nothing: they are ignored.
        fn known<T: Ord>(items: &[Value], parse: impl Fn(&str) -> Option<T>) -> BTreeSet<T> {
            items
                .iter()
                .filter_map(|item| item.as_str().and_then(&parse))
                .collect()
        }
        let mut rules = BTreeSet::new();
        for item in list("rules")? {
            let entry: &Map<String, Value> = item.as_object().ok_or(ViewError::Invalid)?;
            let field = entry
                .get("field")
                .and_then(Value::as_str)
                .and_then(HideField::parse)
                .ok_or(ViewError::Invalid)?;
            let key = entry
                .get("value")
                .and_then(Value::as_str)
                .ok_or(ViewError::Invalid)?;
            rules.insert(Rule {
                field,
                key: key.to_owned(),
            });
        }
        Ok(View {
            id: text("id")?,
            name: text("name")?,
            event_types: known(list("event_types")?, EventType::parse),
            now_slots: known(list("now_slots")?, NowSlot::parse),
            usage_kinds: known(list("usage_kinds")?, UsageKind::parse),
            enabled: flag("enabled", None)?,
            builtin: flag("builtin", Some(false))?,
            revision: object.get("revision").and_then(Value::as_u64).unwrap_or(0),
            rules,
            show_device_names: flag("show_device_names", Some(false))?,
        })
    }
}
