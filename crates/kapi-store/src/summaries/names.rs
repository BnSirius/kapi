//! Event-to-ranking naming and group-key rules shared by totals and rankings.
use super::{ACHIEVEMENTS, ALBUMS, ARTISTS, BOOKS, EPISODES, GAMES, MOVIES, SHOWS, TRACKS};
use crate::Result;
use kapi_model::{json_text, normalize, py_strip, Event, EventType, Source};
use serde_json::{json, Value};

/// The reference truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `a or b` of the reference where only string results can become a group name.
fn first_truthy_text(first: Option<&Value>, rest: &[Option<&str>]) -> Option<String> {
    if let Some(value) = first.filter(|v| truthy(v)) {
        return value.as_str().map(str::to_owned);
    }
    for candidate in rest.iter().copied().flatten() {
        if !candidate.is_empty() {
            return Some(candidate.to_owned());
        }
    }
    // the last operand is returned even when falsy; an empty text is dropped by `_group`
    rest.last().copied().flatten().map(str::to_owned)
}

pub(super) struct Name {
    pub(super) kind: usize,
    pub(super) text: Option<String>,
    pub(super) identity: Option<(String, String)>,
    /// `movies`/`shows` only: the title's TMDB id in [`tmdb_item`] form, when the event knows it.
    pub(super) item: Option<String>,
}

fn plain(kind: usize, text: Option<String>) -> Name {
    Name {
        kind,
        text,
        identity: None,
        item: None,
    }
}

/// A TMDB id as stored in `item_id` of a movie/show group: zero-padded so that the text order of
/// SQL `MIN` equals the numeric order (the smallest id of a group wins, in memory and in SQL).
fn tmdb_item(value: Option<&Value>) -> Option<String> {
    let id = value?
        .as_i64()
        .filter(|n| (1..=2_147_483_647).contains(n))?;
    Some(format!("{id:010}"))
}

/// Does this ranking kind keep a TMDB id (as `tmdb_id`) in the group's `item_id`?
pub(super) fn has_tmdb(kind: usize) -> bool {
    matches!(kind, MOVIES | SHOWS)
}

pub(super) fn names(event: &Event) -> Vec<Name> {
    let meta = &event.meta;
    match event.event_type {
        EventType::Listen => {
            let from_meta = meta.get("artist").filter(|v| truthy(v));
            let artist_text: Option<String> = match from_meta {
                Some(value) => value.as_str().map(str::to_owned),
                None => event.subtitle.clone(),
            };
            let artist_is_text = from_meta.is_none_or(Value::is_string);
            let suffix = match &artist_text {
                Some(a) if artist_is_text && !py_strip(a).is_empty() => format!(" · {a}"),
                _ => String::new(),
            };
            let album = meta.get("album").and_then(Value::as_str);
            let album_name = album
                .filter(|a| !py_strip(a).is_empty())
                .map(|a| format!("{a}{suffix}"));
            let artist_key = match (&artist_text, artist_is_text) {
                (Some(a), true) => normalize(a),
                _ => String::new(),
            };
            let identity = |title: &str| Some((normalize(title), artist_key.clone()));
            vec![
                Name {
                    kind: TRACKS,
                    text: Some(format!("{}{suffix}", event.title)),
                    identity: identity(&event.title),
                    item: None,
                },
                plain(ARTISTS, artist_text.filter(|_| artist_is_text)),
                Name {
                    kind: ALBUMS,
                    text: album_name,
                    identity: album.and_then(identity),
                    item: None,
                },
            ]
        }
        EventType::Watch => match meta.get("type").and_then(Value::as_str) {
            Some("movie") => vec![Name {
                item: tmdb_item(meta.get("tmdb_id")),
                ..plain(MOVIES, Some(event.title.clone()))
            }],
            Some(kind @ ("show" | "episode")) => {
                // an episode names its show by `show_tmdb_id`; a show event carries it as `tmdb_id`
                let show_id = if kind == "episode" {
                    meta.get("show_tmdb_id")
                } else {
                    meta.get("tmdb_id")
                };
                let mut names = vec![Name {
                    item: tmdb_item(show_id),
                    ..plain(
                        SHOWS,
                        first_truthy_text(
                            meta.get("show"),
                            &[event.subtitle.as_deref(), Some(event.title.as_str())],
                        ),
                    )
                }];
                if kind == "episode" {
                    names.push(plain(EPISODES, episode_name(event)));
                }
                names
            }
            _ => Vec::new(),
        },
        EventType::Read => {
            let source_title = (event.source == Source::Hardcover)
                .then(|| meta.get("source_title"))
                .flatten();
            vec![plain(
                BOOKS,
                first_truthy_text(source_title, &[Some(event.title.as_str())]),
            )]
        }
        EventType::Game => vec![plain(GAMES, Some(event.title.clone()))],
        EventType::Achievement => {
            // the unlocked achievement counts for its game; a name-less game forms no group
            let game = meta
                .get("game")
                .and_then(Value::as_str)
                .filter(|g| !py_strip(g).is_empty())
                .or(event.subtitle.as_deref());
            vec![plain(ACHIEVEMENTS, game.map(str::to_owned))]
        }
        _ => Vec::new(),
    }
}

/// `Show · S02E05 · Episode title` (season/episode only when both are known).
fn episode_name(event: &Event) -> Option<String> {
    let meta = &event.meta;
    let show = first_truthy_text(meta.get("show"), &[event.subtitle.as_deref()])
        .filter(|s| !py_strip(s).is_empty());
    let number = |key: &str| meta.get(key).and_then(Value::as_i64);
    let code = match (number("season"), number("episode")) {
        (Some(season), Some(episode)) => Some(format!("S{season:02}E{episode:02}")),
        _ => None,
    };
    let title = (!py_strip(&event.title).is_empty()).then(|| event.title.clone());
    let parts: Vec<String> = [show, code, title].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The group key of a name (`None`: blank names never form a group); shared by the rankings and
/// the distinct counts of `totals.watch`, so the two can never disagree.
pub(super) fn group_key(
    name: Option<&str>,
    identity: Option<String>,
) -> Result<Option<(&str, String)>> {
    let Some(name) = name.filter(|n| !py_strip(n).is_empty()) else {
        return Ok(None);
    };
    let key = match identity {
        Some(identity) => identity,
        None => json_text(&Value::String(normalize(name)))?,
    };
    Ok(Some((name, key)))
}

pub(super) fn pair_key(identity: &(String, String)) -> Result<String> {
    Ok(json_text(&json!([identity.0, identity.1]))?)
}
