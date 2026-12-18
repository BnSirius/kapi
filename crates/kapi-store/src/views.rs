//! Encrypted output policies — storage layer only.
//! Unknown or disabled views never resolve to owner. Filtering logic is R3.
use crate::{Conn, Database, Error, Result};
use kapi_model::{json_text, normalize, EventType};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const NOW_SLOTS: [&str; 4] = ["listening", "watching", "app", "game"];
pub const USAGE_KINDS: [&str; 2] = ["app", "domain"];
pub const RULE_FIELDS: [&str; 6] = ["artist", "title", "show", "app", "domain", "game"];

pub fn event_type_names() -> Vec<&'static str> {
    EventType::ALL.iter().map(|t| t.as_str()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub id: String,
    pub name: String,
    pub event_types: BTreeSet<String>,
    pub now_slots: BTreeSet<String>,
    pub usage_kinds: BTreeSet<String>,
    pub enabled: bool,
    pub builtin: bool,
    pub revision: i64,
    /// `(field, normalized value)` sorted by field then value.
    pub rules: Vec<(String, String)>,
    pub show_device_names: bool,
}
impl View {
    /// Event types this view may read: `public` never exposes `achievement` events.
    pub(crate) fn visible_event_types(&self) -> BTreeSet<String> {
        let mut allowed = self.event_types.clone();
        if self.id == "public" {
            allowed.remove("achievement");
        }
        allowed
    }

    /// The reference `View.payload()` (sets are emitted sorted).
    pub fn payload(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "event_types": self.event_types,
            "now_slots": self.now_slots, "usage_kinds": self.usage_kinds,
            "show_device_names": self.show_device_names, "enabled": self.enabled,
            "builtin": self.builtin,
            "rules": self.rules.iter().map(|(f, v)| json!({"field": f, "value": v})).collect::<Vec<_>>(),
        })
    }
}

fn invalid() -> Error {
    Error::Value("Geçersiz görünüm".into())
}

fn set_of(text: &str) -> Result<BTreeSet<String>> {
    let value: Value = serde_json::from_str(text)?;
    value
        .as_array()
        .ok_or(Error::Invalid)?
        .iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or(Error::Invalid))
        .collect()
}

pub(crate) fn get_in(c: &Conn<'_>, identity: &str) -> Result<View> {
    let row = c
        .one(
            "SELECT id, name, event_types_json, now_slots_json, usage_kinds_json, \
             enabled, builtin, revision, show_device_names FROM views WHERE id = ?",
            [identity],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    [r.get::<_, String>(2)?, r.get(3)?, r.get(4)?],
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                ))
            },
        )?
        .ok_or(Error::ViewMissing)?;
    let rules = c.all(
        "SELECT field, value_key FROM view_rules WHERE view_id = ? ORDER BY field, value_key",
        [identity],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(View {
        id: row.0,
        name: row.1,
        event_types: set_of(&row.2[0])?,
        now_slots: set_of(&row.2[1])?,
        usage_kinds: set_of(&row.2[2])?,
        enabled: row.3 != 0,
        builtin: row.4 != 0,
        revision: row.5,
        rules,
        show_device_names: row.6 != 0,
    })
}

/// A disabled view is as good as missing (never falls back to owner).
pub(crate) fn resolve_in(c: &Conn<'_>, identity: &str) -> Result<View> {
    let view = get_in(c, identity)?;
    if view.enabled {
        Ok(view)
    } else {
        Err(Error::ViewMissing)
    }
}

/// Whether view `identity` exists and is enabled.
pub fn is_enabled(db: &Database, identity: &str) -> Result<bool> {
    db.read(|c| {
        Ok(
            c.one("SELECT enabled FROM views WHERE id = ?", [identity], |r| {
                r.get::<_, i64>(0)
            })? == Some(1),
        )
    })
}

fn encoded_values(
    name: &str,
    event_types: &[&str],
    now_slots: &[&str],
    usage_kinds: &[&str],
) -> Result<(String, [String; 3])> {
    let all_events = event_type_names();
    if name.trim().is_empty() || name.chars().count() > 200 {
        return Err(invalid());
    }
    let mut encoded = Vec::new();
    for (values, allowed) in [
        (event_types, all_events.as_slice()),
        (now_slots, NOW_SLOTS.as_slice()),
        (usage_kinds, USAGE_KINDS.as_slice()),
    ] {
        if values.iter().any(|v| !allowed.contains(v)) {
            return Err(invalid());
        }
        let sorted: BTreeSet<&str> = values.iter().copied().collect();
        encoded.push(json_text(&json!(sorted))?);
    }
    let [a, b, c]: [String; 3] = encoded.try_into().map_err(|_| Error::Invalid)?;
    Ok((kapi_model::py_strip(name).to_owned(), [a, b, c]))
}

pub struct ViewStore<'a> {
    db: &'a Database,
    on_change: Option<Box<dyn Fn() + Send + Sync + 'a>>,
}

impl<'a> ViewStore<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self {
            db,
            on_change: None,
        }
    }
    pub fn on_change(mut self, callback: impl Fn() + Send + Sync + 'a) -> Self {
        self.on_change = Some(Box::new(callback));
        self
    }
    fn changed(&self) {
        if let Some(callback) = &self.on_change {
            callback();
        }
    }
    pub fn get(&self, identity: &str) -> Result<View> {
        self.db.read(|c| get_in(c, identity))
    }
    pub fn resolve(&self, identity: &str) -> Result<View> {
        self.db.read(|c| resolve_in(c, identity))
    }
    pub fn list(&self) -> Result<Vec<View>> {
        self.db.read(|c| {
            let ids: Vec<String> = c.all("SELECT id FROM views ORDER BY id", [], |r| r.get(0))?;
            ids.iter().map(|id| get_in(c, id)).collect()
        })
    }
    pub fn create(
        &self,
        name: &str,
        event_types: &[&str],
        now_slots: &[&str],
        usage_kinds: &[&str],
        show_device_names: bool,
    ) -> Result<View> {
        let (name, [events, slots, kinds]) =
            encoded_values(name, event_types, now_slots, usage_kinds)?;
        let identity = kapi_crypto::ids::new_device_id()?; // random UUIDv4, as the reference uuid4()
        let view =
            self.db.transaction(|c| {
                c.execute(
                "INSERT INTO views (id, name, event_types_json, now_slots_json, usage_kinds_json, \
                 enabled, builtin, show_device_names) VALUES (?, ?, ?, ?, ?, 1, 0, ?)",
                params![identity, name, events, slots, kinds, i64::from(show_device_names)],
            )?;
                Ok(())
            });
        view?;
        self.changed();
        self.get(&identity)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        identity: &str,
        name: &str,
        event_types: &[&str],
        now_slots: &[&str],
        usage_kinds: &[&str],
        enabled: Option<bool>,
        show_device_names: bool,
    ) -> Result<View> {
        let (name, [events, slots, kinds]) =
            encoded_values(name, event_types, now_slots, usage_kinds)?;
        self.db.transaction(|c| {
            let old = get_in(c, identity)?;
            if identity == "owner" {
                return Err(Error::ViewConflict);
            }
            c.execute(
                "UPDATE views SET name = ?, event_types_json = ?, now_slots_json = ?, \
                 usage_kinds_json = ?, enabled = ?, show_device_names = ?, \
                 revision = revision + 1 WHERE id = ?",
                params![
                    name,
                    events,
                    slots,
                    kinds,
                    i64::from(enabled.unwrap_or(old.enabled)),
                    i64::from(show_device_names),
                    identity
                ],
            )?;
            Ok(())
        })?;
        self.changed();
        self.get(identity)
    }
    pub fn delete(&self, identity: &str) -> Result<()> {
        self.db.transaction(|c| {
            let view = get_in(c, identity)?;
            let in_use = c
                .one(
                    "SELECT 1 FROM tokens WHERE view = ? AND revoked_at IS NULL LIMIT 1",
                    [identity],
                    |_| Ok(()),
                )?
                .is_some();
            if view.builtin || in_use {
                return Err(Error::ViewConflict);
            }
            c.execute("DELETE FROM views WHERE id = ?", [identity])?;
            Ok(())
        })?;
        self.changed();
        Ok(())
    }
    /// Add (or with `remove` delete) a hide rule; the value is stored normalized.
    pub fn rule(&self, identity: &str, field: &str, value: &str, remove: bool) -> Result<()> {
        let key = normalize(value);
        if !RULE_FIELDS.contains(&field) || key.is_empty() || value.chars().count() > 500 {
            return Err(Error::Value("Geçersiz gizleme kuralı".into()));
        }
        self.db.transaction(|c| {
            get_in(c, identity)?;
            if identity == "owner" {
                return Err(Error::ViewConflict);
            }
            if remove {
                let changed = c.execute(
                    "DELETE FROM view_rules WHERE view_id = ? AND field = ? AND value_key = ?",
                    [identity, field, key.as_str()],
                )?;
                if changed == 0 {
                    return Err(Error::ViewMissing);
                }
            } else {
                c.execute(
                    "INSERT INTO view_rules VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
                    [identity, field, key.as_str()],
                )?;
            }
            c.execute(
                "UPDATE views SET revision = revision + 1 WHERE id = ?",
                [identity],
            )?;
            Ok(())
        })?;
        self.changed();
        Ok(())
    }
}
