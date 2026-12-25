//! 6.8: what the tokenless `/public/*` surface may show of an already visible record.
//!
//! The view (`filter.rs`) decides *which* events and slots are visible; this module decides
//! *which fields* of a visible event leave the process for an anonymous reader. It is an
//! allow-list: anything not named here is dropped, including keys a future source adds.
//!
//! * Top level: `id` (the image endpoint needs it; it is a time-ordered random id, never derived
//!   from content, so it neither guesses nor confirms anything), `kind`, `type`, `source`,
//!   `title`, `subtitle`, `started_at`, `duration_s`, `meta` (filtered) and, only when the
//!   view opted in, `device_name`. `device_id` and `dedup_key` are never public: the latter
//!   carries an account digest for several sources (Last.fm: user name; Steam: account).
//! * `meta` is filtered per event type, and each value must have the plain shape named below.
//!   Account or user names, profile/account URLs, provider and source-internal ids
//!   (`trakt_id`, `tmdb_id`, `hardcover_*`), timestamps of the sync machinery
//!   and raw provider payloads are not on any list.
//!
//! `/v1/*` (owner and every other view) is untouched.
use serde_json::{Map, Value};

/// Longest accepted text value and list length of a public `meta` field.
const MAX_TEXT: usize = 300;
const MAX_LIST: usize = 10;

#[derive(Clone, Copy)]
enum Shape {
    Text,
    Int,
    Number,
    Bool,
    TextList,
}

/// Allowed `meta` keys per event type. `listen` covers every music source (Last.fm,
/// ListenBrainz, Maloja, Koito, scrobble intake); `watch`/`rating` are Trakt; `read` is
/// Hardcover; `game` is Steam. Any other type shows no `meta`.
fn allowed(kind: &str) -> &'static [(&'static str, Shape)] {
    use Shape::*;
    match kind {
        "listen" => &[("artist", Text), ("album", Text)],
        "watch" => &[
            ("type", Text),
            ("show", Text),
            ("season", Int),
            ("episode", Int),
            ("episode_title", Text),
            ("year", Int),
            ("genres", TextList),
        ],
        "rating" => &[
            ("type", Text),
            ("show", Text),
            ("season", Int),
            ("episode", Int),
            ("episode_title", Text),
            ("year", Int),
            ("genres", TextList),
            ("rating", Int),
        ],
        "read" => &[("status", Text), ("rating", Number), ("rating_scale", Int)],
        "game" => &[
            ("game", Text),
            ("appid", Int),
            ("estimated", Bool),
            ("console", Text),
        ],
        _ => &[],
    }
}

fn plain(value: &Value, shape: Shape) -> Option<Value> {
    match (shape, value) {
        (Shape::Text, Value::String(text)) if text.chars().count() <= MAX_TEXT => {
            Some(value.clone())
        }
        (Shape::Int, Value::Number(n)) if n.is_i64() => Some(value.clone()),
        (Shape::Number, Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) => {
            Some(value.clone())
        }
        (Shape::Bool, Value::Bool(_)) => Some(value.clone()),
        (Shape::TextList, Value::Array(items))
            if items.len() <= MAX_LIST
                && items
                    .iter()
                    .all(|i| i.as_str().is_some_and(|t| t.chars().count() <= 60)) =>
        {
            Some(value.clone())
        }
        _ => None,
    }
}

/// The public form of an event payload (as built by `View::event_payload`).
pub fn project_event(payload: &Value) -> Value {
    let Some(source) = payload.as_object() else {
        return Value::Null;
    };
    let kind = source.get("type").and_then(Value::as_str).unwrap_or("");
    let mut out = Map::new();
    for key in [
        "id",
        "kind",
        "type",
        "source",
        "title",
        "subtitle",
        "started_at",
        "duration_s",
        "device_name",
    ] {
        if let Some(value) = source.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    }
    let mut meta = Map::new();
    if let Some(raw) = source.get("meta").and_then(Value::as_object) {
        for (key, shape) in allowed(kind) {
            if let Some(value) = raw.get(*key).and_then(|v| plain(v, *shape)) {
                meta.insert((*key).to_owned(), value);
            }
        }
    }
    if source.contains_key("meta") {
        out.insert("meta".into(), Value::Object(meta));
    }
    Value::Object(out)
}

/// Public form of a cached media metadata object (`/public/media/events/{id}`): the display
/// fields only. Provider-side catalog paths and ids (`poster_path`, `release_mbid`, …) and any
/// unknown key are dropped.
pub fn project_media(meta: &Value) -> Value {
    let Some(source) = meta.as_object() else {
        return Value::Null;
    };
    let mut out = Map::new();
    for key in [
        "status",
        "provider",
        "kind",
        "genres",
        "overview",
        "show_overview",
        "tagline",
        "episode_name",
        "seasons_count",
        "episodes_count",
        "release_year",
        "developer",
        "duration_s",
        "duration_scope",
        "image_kind",
        "image_scope",
        "image_provider",
        "attribution",
        "reason",
        "image",
    ] {
        if let Some(value) = source.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_keys_and_odd_shapes_are_dropped() {
        let event = json!({
            "id": "e1", "kind": "instant", "type": "listen", "source": "lastfm",
            "device_id": "d", "dedup_key": "lastfm:abc", "title": "T", "subtitle": "A",
            "started_at": "2026-11-15T12:30:00Z", "extra": 1,
            "meta": {"artist": "A", "album": null, "username": "u", "url": "https://x",
                     "mbid": "m", "artist_x": "a"}
        });
        let shown = project_event(&event);
        assert_eq!(
            shown,
            json!({"id": "e1", "kind": "instant", "type": "listen", "source": "lastfm",
                   "title": "T", "subtitle": "A", "started_at": "2026-11-15T12:30:00Z",
                   "meta": {"artist": "A"}})
        );
        let long = "x".repeat(MAX_TEXT + 1);
        let shown = project_event(&json!({"type": "listen", "meta": {"artist": long}}));
        assert_eq!(shown["meta"], json!({}));
        // an unknown type keeps no meta at all
        let shown = project_event(&json!({"type": "work", "meta": {"artist": "A"}}));
        assert_eq!(shown["meta"], json!({}));
    }

    #[test]
    fn media_keeps_display_fields_only() {
        let meta = json!({"status": "ready", "provider": "tmdb", "kind": "show",
            "genres": ["Drama"], "overview": "Summary", "show_overview": "Show summary",
            "tagline": "Tag", "episode_name": "Pilot", "seasons_count": 3, "episodes_count": 24,
            "release_year": 2024, "poster_path": "/p.jpg", "release_mbid": "m",
            "tmdb_id": 1399, "x": 1,
            "image": {"url": "/public/media/events/e/image"}});
        assert_eq!(
            project_media(&meta),
            json!({"status": "ready", "provider": "tmdb", "kind": "show",
                   "genres": ["Drama"], "overview": "Summary", "show_overview": "Show summary",
                   "tagline": "Tag", "episode_name": "Pilot", "seasons_count": 3,
                   "episodes_count": 24, "release_year": 2024,
                   "image": {"url": "/public/media/events/e/image"}})
        );
    }

    #[test]
    fn read_preserves_fractional_rating() {
        let shown = project_event(&json!({
            "type": "read",
            "meta": {"status": "read", "rating": 4.5, "rating_scale": 5}
        }));
        assert_eq!(
            shown["meta"],
            json!({"status": "read", "rating": 4.5, "rating_scale": 5})
        );
        let int_rating = project_event(&json!({
            "type": "read",
            "meta": {"status": "read", "rating": 4, "rating_scale": 5}
        }));
        assert_eq!(
            int_rating["meta"],
            json!({"status": "read", "rating": 4, "rating_scale": 5})
        );
        let bad = project_event(&json!({
            "type": "read",
            "meta": {"status": "read", "rating": "4.5", "rating_scale": 5.5}
        }));
        assert_eq!(bad["meta"], json!({"status": "read"}));
        let trakt_rating = project_event(&json!({
            "type": "rating",
            "meta": {"rating": 7.5}
        }));
        assert_eq!(trakt_rating["meta"], json!({}));
    }
}
