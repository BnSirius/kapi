#![allow(dead_code)]
//! Deterministic random records, plus an **independent oracle**.
//!
//! The oracle (`Profile::sinks`, `now_sinks`) is written from the field table
//! in `docs/GORUNUMLER.md` — which JSON location of which record is bound to
//! which hide rule — and shares no code with `src/fields.rs`. A mapping that
//! is missing from the implementation therefore shows up as a visible record
//! that the oracle says must be hidden.

use super::Rng;
use kapi_views::{normalize, HideField, View, ViewSpec};
use serde_json::{json, Map, Value};

pub const DEVICES: [&str; 2] = [
    "00000000-0000-4000-8000-000000000001",
    "00000000-0000-4000-8000-000000000002",
];
pub const AT: &str = "2026-11-15T12:30:00Z";

const TOKENS: [&str; 8] = [
    "zqxkiris",
    "gizliisik",
    "qwiziit",
    "kirmizibalik",
    "xyzinci",
    "isikli7",
    "ozelsarki",
    "ikincibolum",
];
const NOISE: [&str; 10] = [
    "gunes", "dalga", "ruzgar", "ornek", "kitap", "film7", "sample", "visible", "oyunlar", "ses",
];
const SPACES: [&str; 7] = [" ", "\t", "\u{a0}", "\u{2003}", "\u{3000}", "\n", "\u{1c}"];

/// A variant that must normalise to the same key as `token`.
pub fn variant(rng: &mut Rng, token: &str, outer_whitespace: bool) -> String {
    let mut text = match rng.below(4) {
        0 => token.to_uppercase(),
        1 => token.to_lowercase(),
        2 => token
            .chars()
            .map(|c| {
                if rng.chance(1, 2) {
                    c.to_uppercase().collect::<String>()
                } else {
                    c.to_string()
                }
            })
            .collect(),
        _ => token.to_owned(),
    };
    if rng.chance(1, 3) {
        // Turkish dotted/dotless forms.
        text = text
            .chars()
            .map(|c| match c {
                'i' | 'I' if rng.chance(1, 2) => {
                    if rng.chance(1, 2) {
                        'İ'
                    } else {
                        'ı'
                    }
                }
                other => other,
            })
            .collect();
    }
    if rng.chance(1, 3) {
        // Full-width forms of ASCII letters/digits.
        text = text
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() && rng.chance(2, 3) {
                    char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap()
                } else {
                    c
                }
            })
            .collect();
    }
    if outer_whitespace && rng.chance(1, 2) {
        text = format!("{}{}{}", rng.pick(&SPACES), text, rng.pick(&SPACES));
    }
    text
}

fn noise(rng: &mut Rng) -> String {
    let mut text = rng.pick(&NOISE).to_string();
    if rng.chance(1, 3) {
        text = format!("{} {}", text, rng.pick(&NOISE));
    }
    text
}

fn wrap(rng: &mut Rng, text: String) -> Value {
    match rng.below(6) {
        0 => json!({ "name": text }),
        1 => json!({ "#text": text }),
        2 => json!([text]),
        3 => json!([{ "name": text }, noise(rng)]),
        _ => Value::String(text),
    }
}

pub type Rules = Vec<(HideField, String)>; // (field, plain token)

pub fn gen_rules(rng: &mut Rng) -> Rules {
    (0..1 + rng.below(3))
        .map(|_| (*rng.pick(&HideField::ALL), rng.pick(&TOKENS).to_string()))
        .collect()
}

/// The reference-valid view carrying one rule per `(field, variant of token)`.
pub fn gen_view(rng: &mut Rng, id: &str, rules: &Rules) -> View {
    let all_events = [
        "listen",
        "watch",
        "read",
        "game",
        "achievement",
        "rating",
        "work",
    ];
    let pick = |rng: &mut Rng, items: &[&str]| -> Vec<String> {
        items
            .iter()
            .filter(|_| rng.chance(7, 8))
            .map(|s| s.to_string())
            .collect()
    };
    let spec = ViewSpec::new(
        "Generated",
        &pick(rng, &all_events),
        &pick(rng, &["listening", "watching", "app", "game"]),
        &pick(rng, &["app", "domain"]),
    )
    .unwrap();
    let mut view = View::create(id, spec, rng.chance(1, 2));
    for (field, token) in rules {
        let value = variant(rng, token, true);
        view = view.with_rule(field.as_str(), &value).unwrap();
    }
    if id == "public" {
        view.builtin = true;
    }
    view
}

// ---------------------------------------------------------------- oracle

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    LastfmListen,
    ListenBrainzListen,
    TraktWatch,
    TraktRating,
    SteamGame,
    SteamAchievement,
    HardcoverRead,
    DemoRead,
}

pub const PROFILES: [Profile; 8] = [
    Profile::LastfmListen,
    Profile::ListenBrainzListen,
    Profile::TraktWatch,
    Profile::TraktRating,
    Profile::SteamGame,
    Profile::SteamAchievement,
    Profile::HardcoverRead,
    Profile::DemoRead,
];

impl Profile {
    fn parts(self) -> (&'static str, &'static str, bool) {
        // (source, type, is_span)
        match self {
            Profile::LastfmListen => ("lastfm", "listen", true),
            Profile::ListenBrainzListen => ("listenbrainz", "listen", false),
            Profile::TraktWatch => ("trakt", "watch", true),
            Profile::TraktRating => ("trakt", "rating", false),
            Profile::SteamGame => ("steam", "game", true),
            Profile::SteamAchievement => ("steam", "achievement", false),
            Profile::HardcoverRead => ("hardcover", "read", false),
            Profile::DemoRead => ("demo", "read", false),
        }
    }

    /// JSON pointers that hold names for hide field `field` (docs table).
    pub fn sinks(self, field: HideField) -> Vec<&'static str> {
        use HideField::*;
        use Profile::*;
        match (self, field) {
            (LastfmListen | ListenBrainzListen, Title) => {
                vec!["/title", "/meta/album", "/meta/show", "/meta/episode_title"]
            }
            (LastfmListen | ListenBrainzListen, Artist) => vec!["/meta/artist", "/subtitle"],
            (TraktWatch | TraktRating, Title) => {
                vec!["/title", "/meta/show", "/meta/episode_title", "/subtitle"]
            }
            (TraktWatch | TraktRating, Show) => vec!["/meta/show", "/subtitle"],
            (SteamGame, Game) => vec!["/meta/game", "/title"],
            (HardcoverRead, Title) => vec![
                "/title",
                "/meta/show",
                "/meta/episode_title",
                "/meta/source_title",
            ],
            (_, Title) => vec!["/title", "/meta/show", "/meta/episode_title"],
            (_, Artist) => vec!["/meta/artist"],
            (_, Show) => vec!["/meta/show"],
            (_, App) => vec!["/meta/app"],
            (_, Domain) => vec!["/meta/domain"],
            (_, Game) => vec!["/meta/game"],
        }
    }

    /// Trakt `show` rule: the title is the show only when neither
    /// `meta.show` nor `subtitle` is there (a movie).
    fn title_is_show_sink(self, event: &Value) -> bool {
        matches!(self, Profile::TraktWatch | Profile::TraktRating)
            && !has_text(event.pointer("/meta/show"))
            && !has_text(event.pointer("/subtitle"))
    }
}

fn has_text(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Independent re-implementation of "which strings does this value expose".
pub fn texts(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|item| texts(item, out)),
        Value::Object(map) => {
            for key in ["name", "#text", "title"] {
                if let Some(inner) = map.get(key) {
                    texts(inner, out);
                }
            }
        }
        _ => {}
    }
}

fn exposes(value: Option<&Value>, key: &str) -> bool {
    let mut found = Vec::new();
    if let Some(value) = value {
        texts(value, &mut found);
    }
    found.iter().any(|text| normalize(text) == key)
}

pub fn oracle_event_hidden(profile: Profile, event: &Value, rules: &Rules) -> bool {
    rules.iter().any(|(field, token)| {
        let key = normalize(token);
        let mut pointers = profile.sinks(*field);
        if *field == HideField::Show && profile.title_is_show_sink(event) {
            pointers.push("/title");
        }
        pointers.iter().any(|ptr| {
            // `source_title` is an alias only when it is a plain string.
            if *ptr == "/meta/source_title" && !event.pointer(ptr).is_some_and(Value::is_string) {
                return false;
            }
            exposes(event.pointer(ptr), &key)
        })
    })
}

/// Pointers + conditional extras of one *now* slot (docs table).
pub fn now_sinks(slot: &str, field: HideField, payload: &Value) -> Vec<&'static str> {
    use HideField::*;
    match (slot, field) {
        ("listening", Title) => vec!["/title", "/album"],
        ("listening", Artist) => vec!["/artist"],
        ("watching", Title) => vec!["/title", "/episode", "/show"],
        ("watching", Show) => {
            if has_text(payload.pointer("/show")) {
                vec!["/show"]
            } else {
                vec!["/title"]
            }
        }
        ("app", App) | ("game", Game) => vec!["/name"],
        _ => vec![],
    }
}

pub fn oracle_now_hidden(slot: &str, payload: &Value, rules: &Rules) -> bool {
    rules.iter().any(|(field, token)| {
        let key = normalize(token);
        now_sinks(slot, *field, payload)
            .iter()
            .any(|ptr| exposes(payload.pointer(ptr), &key))
    })
}

pub fn oracle_usage_hidden(kind: &str, name: &str, rules: &Rules) -> bool {
    rules.iter().any(|(field, token)| {
        let wanted = if kind == "app" {
            HideField::App
        } else {
            HideField::Domain
        };
        *field == wanted && normalize(name) == normalize(token)
    })
}

// ------------------------------------------------------------- generators

const META_KEYS: [&str; 7] = [
    "artist",
    "album",
    "show",
    "episode_title",
    "app",
    "domain",
    "game",
];

/// How far a generator may stray: `decoys` also plants look-alikes that must
/// *not* hide (token + suffix, token in non-name places). Leak-scan tests run
/// with `decoys = false`.
pub fn gen_event(rng: &mut Rng, rules: &Rules, decoys: bool, n: usize) -> (Profile, Value) {
    let profile = *rng.pick(&PROFILES);
    let (source, kind, span) = profile.parts();
    // location pointer -> planted value
    let mut values: Map<String, Value> = Map::new();
    let mut locations: Vec<String> = vec!["/title".into(), "/subtitle".into()];
    locations.extend(META_KEYS.iter().map(|k| format!("/meta/{k}")));
    locations.push("/meta/source_title".into());
    for pointer in &locations {
        let candidates: Vec<&(HideField, String)> = rules
            .iter()
            .filter(|(field, _)| profile.sinks(*field).contains(&pointer.as_str()))
            .collect();
        let nestable = pointer.starts_with("/meta/") && pointer != "/meta/source_title";
        let title = pointer == "/title";
        let plain = |rng: &mut Rng, text: String| {
            if nestable {
                wrap(rng, text)
            } else {
                Value::String(text)
            }
        };
        let value = if !candidates.is_empty() && rng.chance(1, 3) {
            let (_, token) = *rng.pick(&candidates);
            let text = variant(rng, token, !title && pointer != "/subtitle");
            Some(plain(rng, text))
        } else if decoys && rng.chance(1, 10) {
            let token = *rng.pick(&TOKENS);
            let text = if rng.chance(1, 2) {
                format!("{} suffix", variant(rng, token, false))
            } else {
                variant(rng, token, false)
            };
            // A bare token variant at a non-sink is a decoy only if it is
            // really not a sink for that token's rules; the oracle decides.
            Some(plain(rng, text))
        } else if title || rng.chance(1, 3) {
            let text = noise(rng);
            Some(plain(rng, text))
        } else {
            None
        };
        if let Some(value) = value {
            values.insert(pointer.clone(), value);
        }
    }
    // Trakt `show` rule may use the title as its sink; plant it there only
    // when it really is one (no meta.show / subtitle).
    if matches!(profile, Profile::TraktWatch | Profile::TraktRating) {
        let show_rules: Vec<&(HideField, String)> = rules
            .iter()
            .filter(|(f, _)| *f == HideField::Show)
            .collect();
        if !show_rules.is_empty() && rng.chance(1, 2) {
            values.remove("/meta/show");
            values.remove("/subtitle");
            let (_, token) = *rng.pick(&show_rules);
            values.insert("/title".into(), Value::String(variant(rng, token, false)));
        }
    }
    // A hardcover alias must be a plain string, other profiles never carry one
    // except as a decoy.
    if !decoys && profile != Profile::HardcoverRead {
        values.remove("/meta/source_title");
    }
    let mut meta = Map::new();
    for key in META_KEYS.iter().chain(["source_title"].iter()) {
        if let Some(value) = values.get(&format!("/meta/{key}")) {
            meta.insert((*key).to_owned(), value.clone());
        }
    }
    if decoys && rng.chance(1, 3) {
        // Arbitrary metadata is passed through, never inspected.
        let token = *rng.pick(&TOKENS);
        meta.insert("note".into(), Value::String(variant(rng, token, false)));
        meta.insert("count".into(), json!(rng.below(100)));
        meta.insert("tags".into(), json!([noise(rng), {"label": noise(rng)}]));
    }
    let strip = |value: Option<&Value>| value.cloned().unwrap_or(Value::Null);
    let event = json!({
        "id": format!("event-{n:06}"),
        "kind": if span { "span" } else { "instant" },
        "type": kind,
        "source": source,
        "device_id": rng.pick(&DEVICES),
        "dedup_key": format!("{source}:{n}"),
        "title": values.get("/title").cloned().unwrap_or(Value::String("untitled".into())),
        "subtitle": strip(values.get("/subtitle")),
        "started_at": AT,
        "duration_s": if span { json!(30) } else { Value::Null },
        "meta": meta,
    });
    (profile, event)
}

/// A complete `NowState` projection (all keys, canonical timestamps).
pub fn gen_now(rng: &mut Rng, rules: &Rules, decoys: bool) -> Value {
    let plant = |rng: &mut Rng, field: &str, optional: bool| -> Value {
        let hide_field = HideField::parse(field);
        let candidates: Vec<&(HideField, String)> = rules
            .iter()
            .filter(|(f, _)| Some(*f) == hide_field)
            .collect();
        if !candidates.is_empty() && rng.chance(2, 5) {
            let (_, token) = *rng.pick(&candidates);
            Value::String(variant(rng, token, false))
        } else if decoys && rng.chance(1, 8) {
            let token = *rng.pick(&TOKENS);
            Value::String(format!("{} suffix", variant(rng, token, false)))
        } else if optional && rng.chance(1, 2) {
            Value::Null
        } else {
            Value::String(noise(rng))
        }
    };
    let slot_on = |rng: &mut Rng| rng.chance(3, 4);
    let mut listening = Value::Null;
    if slot_on(rng) {
        // listening: title/artist share rule fields with their names.
        let title = plant(rng, "title", false);
        let artist = plant(rng, "artist", false);
        let album = plant(rng, "title", true);
        listening = json!({"title": title, "artist": artist, "album": album, "since": AT});
    }
    let mut watching = Value::Null;
    if slot_on(rng) {
        let title = plant(rng, "title", false);
        let episode = plant(rng, "title", true);
        let show = if rng.chance(1, 3) {
            Value::Null
        } else {
            plant(rng, "show", true)
        };
        watching = json!({
            "title": title, "episode": episode, "since": AT, "type": Value::Null,
            "show": show, "season": Value::Null, "episode_number": Value::Null,
            "started_at": Value::Null, "expires_at": Value::Null,
        });
    }
    let mut app = Value::Null;
    if slot_on(rng) {
        app = json!({"name": plant(rng, "app", false), "since": AT});
    }
    let mut game = Value::Null;
    if slot_on(rng) {
        game = json!({"name": plant(rng, "game", false), "since": AT});
    }
    json!({
        "listening": listening, "watching": watching, "app": app, "game": game,
        "updated_at": AT,
    })
}

pub fn gen_usage(rng: &mut Rng, rules: &Rules, decoys: bool) -> Vec<Value> {
    (0..1 + rng.below(6))
        .map(|_| {
            let kind = if rng.chance(1, 2) { "app" } else { "domain" };
            let wanted = if kind == "app" {
                HideField::App
            } else {
                HideField::Domain
            };
            let candidates: Vec<&(HideField, String)> =
                rules.iter().filter(|(f, _)| *f == wanted).collect();
            let name = if !candidates.is_empty() && rng.chance(2, 5) {
                let (_, token) = *rng.pick(&candidates);
                variant(rng, token, false)
            } else if decoys && rng.chance(1, 6) {
                let token = *rng.pick(&TOKENS);
                format!("{} suffix", variant(rng, token, false))
            } else {
                noise(rng)
            };
            json!({"kind": kind, "name": name})
        })
        .collect()
}

/// Every string leaf of `value` (object keys excluded), any depth.
pub fn leaves<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(s) => out.push(s),
        Value::Array(items) => items.iter().for_each(|item| leaves(item, out)),
        Value::Object(map) => map.values().for_each(|item| leaves(item, out)),
        _ => {}
    }
}
