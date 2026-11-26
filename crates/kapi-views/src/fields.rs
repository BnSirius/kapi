//! The central field map: which JSON path of which record shape is bound to
//! which hide rule. Port of `src/kapi/views/filtering.py` (`FIELD_PATHS`,
//! `fields_for`, `_texts`, `hidden`).
//!
//! This table is the **only** place a record field becomes name-bearing. A path
//! missing here is a privacy leak, so every row carries the leak it fixed in
//! `docs/GORUNUMLER.md` and is exercised by `tests/kabul.rs`.

use crate::text::normalize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// The six hide-rule fields (`RULE_FIELDS` / `RuleField`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HideField {
    Artist,
    Title,
    Show,
    App,
    Domain,
    Game,
}

impl HideField {
    pub const ALL: [HideField; 6] = [
        HideField::Artist,
        HideField::Title,
        HideField::Show,
        HideField::App,
        HideField::Domain,
        HideField::Game,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            HideField::Artist => "artist",
            HideField::Title => "title",
            HideField::Show => "show",
            HideField::App => "app",
            HideField::Domain => "domain",
            HideField::Game => "game",
        }
    }

    /// Exact, case-sensitive: anything else is not a rule field.
    pub fn parse(text: &str) -> Option<HideField> {
        HideField::ALL.into_iter().find(|f| f.as_str() == text)
    }
}

/// A hide rule: field plus the **normalised** value (`view_rules.value_key`).
///
/// Ordered like the SQL `ORDER BY field, value_key` (byte order of the field
/// name, then of the key), so serialised rule lists match Python.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub field: HideField,
    pub key: String,
}

impl Ord for Rule {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.field.as_str(), &self.key).cmp(&(other.field.as_str(), &other.key))
    }
}
impl PartialOrd for Rule {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Output/record shapes with their own field bindings (`FIELD_PATHS` keys).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Device,
    Event,
    Listen,
    Screen,
    GameEvent,
    Listening,
    Watching,
    TraktSnapshot,
    App,
    Domain,
    Game,
}

type Paths = &'static [(&'static str, &'static [&'static str])];

/// `FIELD_PATHS`. A `|` selects the first non-empty alternative (a movie
/// title when there is no show); separate entries are all inspected.
pub fn field_paths(shape: Shape) -> Paths {
    match shape {
        Shape::Device => &[("device_name", &["device_name"])],
        Shape::Event => &[
            ("title", &["title", "meta.show", "meta.episode_title"]),
            ("artist", &["meta.artist"]),
            ("show", &["meta.show"]),
            ("app", &["meta.app"]),
            ("domain", &["meta.domain"]),
            ("game", &["meta.game"]),
        ],
        // Last.fm listens: the album name is part of the title rule. Gözcü
        // kararı (R3 §10-3): union with the base paths, stricter than Python.
        Shape::Listen => &[
            (
                "title",
                &["title", "meta.album", "meta.show", "meta.episode_title"],
            ),
            ("artist", &["meta.artist", "subtitle"]),
        ],
        // Trakt: source, not just type — a movie rating has neither `show` nor
        // `subtitle` yet is still a title (the historic movie-rating leak).
        Shape::Screen => &[
            (
                "title",
                &["title", "meta.show", "meta.episode_title", "subtitle"],
            ),
            (
                "show",
                &["meta.show", "subtitle", "meta.show|subtitle|title"],
            ),
        ],
        Shape::GameEvent => &[("game", &["meta.game", "title"])],
        Shape::Listening => &[("title", &["title", "album"]), ("artist", &["artist"])],
        Shape::Watching => &[
            ("title", &["title", "episode", "show"]),
            ("show", &["show|title"]),
        ],
        // Trakt watchlist/progress snapshots: flattened `_media` metadata.
        Shape::TraktSnapshot => &[("title", &["title", "show"]), ("show", &["show|title"])],
        Shape::App => &[("app", &["name"])],
        Shape::Domain => &[("domain", &["name"])],
        Shape::Game => &[("game", &["name"])],
    }
}

/// Field name → every inspected value (`fields_for` result).
pub type Fields<'a> = BTreeMap<&'static str, Vec<&'a Value>>;

/// Python truthiness of a JSON value (`if value:`).
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0) && n.as_i64() != Some(0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `_path`: dotted lookup; a non-object at any step ends the walk with `None`.
pub fn path_get<'a>(data: &'a Value, path: &str) -> Option<&'a Value> {
    let mut value = data;
    for key in path.split('.') {
        value = value.as_object()?.get(key)?;
    }
    Some(value)
}

pub fn fields_for<'a>(shape: Shape, data: &'a Value) -> Fields<'a> {
    let mut fields = Fields::new();
    for (field, paths) in field_paths(shape) {
        let mut values = Vec::new();
        for alternatives in *paths {
            for path in alternatives.split('|') {
                if let Some(value) = path_get(data, path) {
                    if truthy(value) {
                        values.push(value);
                        break;
                    }
                }
            }
        }
        fields.insert(*field, values);
    }
    fields
}

/// Containers nested deeper than this are not searched; the record is hidden.
/// (serde_json refuses to *parse* more than 128 levels anyway.)
const MAX_DEPTH: usize = 128;

/// `_texts`: strings, lists of strings, and `name` / `#text` / `title` of
/// objects (Last.fm style). Never `str(dict)`, never unrelated IDs.
/// Returns `false` when the nesting limit was hit (caller must fail closed).
fn collect_texts<'a>(value: &'a Value, out: &mut Vec<&'a str>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match value {
        Value::String(s) => out.push(s),
        Value::Array(items) => {
            for item in items {
                if !collect_texts(item, out, depth + 1) {
                    return false;
                }
            }
        }
        Value::Object(map) => {
            for key in ["name", "#text", "title"] {
                if let Some(inner) = map.get(key) {
                    if !collect_texts(inner, out, depth + 1) {
                        return false;
                    }
                }
            }
        }
        _ => {}
    }
    true
}

/// `hidden`: does any rule match any inspected text of its field **exactly**
/// after normalisation? Fails closed (hidden) on pathological nesting.
pub fn hidden<'r, I>(rules: I, fields: &Fields<'_>) -> bool
where
    I: IntoIterator<Item = &'r Rule>,
{
    let mut cache: BTreeMap<&'static str, Option<Vec<String>>> = BTreeMap::new();
    for rule in rules {
        let name = rule.field.as_str();
        let normalized = cache.entry(name).or_insert_with(|| {
            let mut texts = Vec::new();
            for value in fields.get(name).map(Vec::as_slice).unwrap_or(&[]) {
                if !collect_texts(value, &mut texts, 0) {
                    return None;
                }
            }
            Some(texts.into_iter().map(normalize).collect())
        });
        match normalized {
            None => return true,
            Some(list) => {
                if list.contains(&rule.key) {
                    return true;
                }
            }
        }
    }
    false
}
