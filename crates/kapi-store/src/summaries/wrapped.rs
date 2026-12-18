//! Yearly wrapped highlights (8.3) and K19 sub-documents (`monthly-top`, `day-parts`,
//! `busiest-days`, `genres`).
use super::state::Bucket;
use super::steps::{Plan, Steps};
use super::{stats_period, ALBUMS, ALL_RANKS, APPS, ARTISTS, BOOKS, GAMES, MOVIES, SHOWS, TRACKS};
use crate::media_target;
use crate::stats::{WrappedPart, WRAPPED_BOOKS, WRAPPED_DAYS, WRAPPED_GENRES, WRAPPED_LIMIT};
use crate::{Conn, Error, Result};
use kapi_model::{normalize, py_strip, Event, Utc, Zone};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::HashMap;

/// Parts of the local day: `[start_hour, end_hour)`, in clock order.
const DAY_PARTS: [(&str, i64, i64); 4] = [
    ("night", 0, 6),
    ("morning", 6, 12),
    ("afternoon", 12, 18),
    ("evening", 18, 24),
];

fn part_of_day(hour: i64) -> usize {
    (hour.clamp(0, 23) / 6) as usize
}

/// Most distinct genres kept per section before the job stops (422, never a partial answer).
const GENRE_BUDGET: usize = 1_000;
/// K52: a section reports genres only from this many events with a known genre ...
const GENRE_MIN_EVENTS: i64 = 5;
/// ... and when at least this fraction of its events has one.
const GENRE_MIN_COVERAGE: f64 = 0.1;

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[derive(Default)]
struct GenreTally {
    /// Counted events of the section / of those, the ones that carry a usable `meta.genres`.
    events: i64,
    with_genres: i64,
    /// Normalized genre -> (display name, count).
    rows: HashMap<String, (String, i64)>,
}

/// What the K19 `day-parts` and `genres` documents collect while the pages run.
pub(super) struct Extras {
    pub(super) part: WrappedPart,
    zone: Zone,
    /// Counts by part of the day for listen, watch and game sessions (start instant).
    parts: [[i64; 4]; 3],
    /// App seconds by part of the day (the local hour an hourly usage row starts in).
    app_parts: [i64; 4],
    /// Listen and watch genres.
    genres: [GenreTally; 2],
    /// Genres of the current page's media targets, read from the media cache (see
    /// [`cached_genres`]); replaced for every page.
    pub(super) cached: HashMap<String, Vec<String>>,
}

impl Extras {
    pub(super) fn new(part: WrappedPart, zone: Zone) -> Self {
        Self {
            part,
            zone,
            parts: [[0; 4]; 3],
            app_parts: [0; 4],
            genres: Default::default(),
            cached: HashMap::new(),
        }
    }

    pub(super) fn app_usage(&mut self, at: Utc, seconds: i64) {
        if self.part == WrappedPart::DayParts {
            self.app_parts[part_of_day(self.zone.local(at).3)] += seconds;
        }
    }

    /// One counted event of type index `kind` (see `type_index`).
    pub(super) fn event(&mut self, kind: usize, event: &Event, at: Utc) -> Result<()> {
        match self.part {
            WrappedPart::DayParts => {
                let slot = match kind {
                    0 => 0,
                    1 => 1,
                    3 => 2,
                    _ => return Ok(()),
                };
                self.parts[slot][part_of_day(self.zone.local(at).3)] += 1;
            }
            WrappedPart::Genres => {
                let Some(tally) = self.genres.get_mut(kind) else {
                    return Ok(());
                };
                tally.events += 1;
                let mut seen: Vec<String> = Vec::new();
                // Genres the source stored on the event itself, else the ones the background
                // media job cached for the event's target (TMDB genres, MusicBrainz genres).
                let own: Vec<&str> = event
                    .meta
                    .get("genres")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let from_cache = if own.is_empty() {
                    media_target::target_for(event)
                        .and_then(|target| self.cached.get(&target.key()))
                } else {
                    None
                };
                let listed = own
                    .iter()
                    .copied()
                    .chain(from_cache.into_iter().flatten().map(String::as_str));
                // the same bounds as the public projection: ten names of 300 characters
                for name in listed.take(10) {
                    let name = py_strip(name);
                    let key = normalize(name);
                    if name.is_empty() || name.chars().count() > 300 || seen.contains(&key) {
                        continue;
                    }
                    seen.push(key.clone());
                    let row = tally
                        .rows
                        .entry(key)
                        .or_insert_with(|| (name.to_owned(), 0));
                    if name < row.0.as_str() {
                        name.clone_into(&mut row.0);
                    }
                    row.1 += 1;
                }
                if tally.rows.len() > GENRE_BUDGET {
                    return Err(Error::QueryBudget);
                }
                tally.with_genres += i64::from(!seen.is_empty());
            }
            _ => {}
        }
        Ok(())
    }
}

/// K52: the genres the media job cached for the targets of `batch` (`media_cache.metadata_json`
/// of a `ready` answer; the genres of an unfinished or missing answer are simply absent).
pub(super) fn cached_genres(
    c: &Conn<'_>,
    batch: &[(Event, String)],
) -> Result<HashMap<String, Vec<String>>> {
    let mut keys: Vec<String> = batch
        .iter()
        .filter_map(|(event, _)| media_target::target_for(event))
        .map(|target| target.key())
        .collect();
    keys.sort();
    keys.dedup();
    let mut found = HashMap::new();
    for chunk in keys.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let rows = c.all(
            &format!(
                "SELECT content_id, metadata_json FROM media_cache WHERE content_id IN ({marks})"
            ),
            rusqlite::params_from_iter(chunk.iter()),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        for (key, text) in rows {
            let Ok(Value::Object(meta)) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if meta.get("status").and_then(Value::as_str) != Some("ready") {
                continue;
            }
            let names: Vec<String> = meta
                .get("genres")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if !names.is_empty() {
                found.insert(key, names);
            }
        }
    }
    Ok(found)
}

fn wrapped_header(year: i64, period: Value, through: Option<Utc>) -> Map<String, Value> {
    let mut doc = Map::new();
    doc.insert("year".into(), json!(year));
    doc.insert("period".into(), period);
    doc.insert("partial".into(), json!(through.is_some()));
    doc.insert("through".into(), json!(through.map(Utc::json)));
    doc
}

impl Steps {
    /// The wrapped document (`docs/WRAPPED.md`). A section of an event type the view does not
    /// allow is `null`; every number comes from the state the pages above already built.
    pub(super) fn finish_wrapped(&mut self, c: &Conn<'_>, through: Option<Utc>) -> Result<Value> {
        let Plan::Stats(query) = &self.plan else {
            return Err(Error::Invalid);
        };
        let period = stats_period(&query.period, query.grain);
        let year = self.zone.local(self.cur_span.0).0;
        let types = &self.types;
        let allowed = |kind: &str| types.iter().any(|t| t == kind);
        let (listen, watch, read, game, achievement) = (
            allowed("listen"),
            allowed("watch"),
            allowed("read"),
            allowed("game"),
            allowed("achievement"),
        );
        let usage = self.view.usage_kinds.contains("app");
        let totals =
            self.current
                .totals_json(&[listen, watch, read, game, achievement, false, false]);
        let total = |key: &str| totals.get(key).cloned().unwrap_or(Value::Null);
        let tops = self
            .groups
            .rankings(c, WRAPPED_LIMIT as usize, &self.ranks)?;
        let top = |kind: usize| top_rows(&tops, kind);
        let buckets = &self.current.buckets;
        let music = if listen {
            let distinct = self.groups.distinct(c, ARTISTS)?;
            Some(json!({
                "total": total("listen"),
                "distinct_artists": distinct,
                "new_artists": distinct - self.heard_before.len() as i64,
                "top_tracks": top(TRACKS),
                "top_artists": top(ARTISTS),
                "top_albums": top(ALBUMS),
                "busiest_month": busiest_month(buckets),
                "busiest_day": busiest_day(buckets),
                "longest_streak": longest_streak(buckets),
            }))
        } else {
            None
        };
        let watching = watch.then(|| {
            json!({
                "total": total("watch"),
                "top_shows": top(SHOWS),
                "top_movies": top(MOVIES),
            })
        });
        let books = if read {
            let listed = self.groups.rankings(c, WRAPPED_BOOKS + 1, &[BOOKS])?;
            let mut rows = top_rows(&listed, BOOKS);
            let truncated = rows.len() > WRAPPED_BOOKS;
            rows.truncate(WRAPPED_BOOKS);
            Some(json!({"total": total("read"), "truncated": truncated, "books": rows}))
        } else {
            None
        };
        let games = game.then(|| {
            json!({
                "total": total("game"),
                "achievements": achievement.then(|| total("achievement")),
                "top_games": top(GAMES),
            })
        });
        let usage =
            usage.then(|| json!({"app_seconds": self.current.usage[0], "top_apps": top(APPS)}));
        let mut doc = wrapped_header(year, period, through);
        doc.insert("music".into(), json!(music));
        doc.insert("watch".into(), json!(watching));
        doc.insert("books".into(), json!(books));
        doc.insert("games".into(), json!(games));
        doc.insert("usage".into(), json!(usage));
        Ok(Value::Object(doc))
    }

    /// The K19 sub-documents of a wrapped year (`docs/WRAPPED.md`): the same header as the main
    /// document; a section of an event type (or usage kind) the view does not allow is `null`.
    pub(super) fn finish_wrapped_part(
        &mut self,
        c: &Conn<'_>,
        part: WrappedPart,
        through: Option<Utc>,
    ) -> Result<Value> {
        let Plan::Stats(query) = &self.plan else {
            return Err(Error::Invalid);
        };
        let period = stats_period(&query.period, query.grain);
        let year = self.zone.local(self.cur_span.0).0;
        let allowed = |kind: &str| self.types.iter().any(|t| t == kind);
        let (listen, watch, game) = (allowed("listen"), allowed("watch"), allowed("game"));
        let usage = self.view.usage_kinds.contains("app") && part != WrappedPart::Genres;
        let mut doc = wrapped_header(year, period, through);
        let section = |on: bool, value: Value| if on { value } else { Value::Null };
        match part {
            WrappedPart::Monthly => {
                let ranks = self.ranks.clone();
                let mut tops = Vec::with_capacity(12);
                for month in 1..=12 {
                    let key = format!("{year:04}-{month:02}");
                    let rankings =
                        self.groups
                            .rankings_in(c, WRAPPED_LIMIT as usize, &ranks, Some(&key))?;
                    tops.push((key, rankings));
                }
                let months = |lists: &[(&str, usize)]| {
                    Value::Array(
                        tops.iter()
                            .map(|(month, rankings)| {
                                let mut row = Map::new();
                                row.insert("month".into(), json!(month));
                                for (name, kind) in lists {
                                    row.insert((*name).into(), json!(top_rows(rankings, *kind)));
                                }
                                Value::Object(row)
                            })
                            .collect(),
                    )
                };
                let wrap = |value: Value| json!({"months": value});
                doc.insert(
                    "music".into(),
                    section(
                        listen,
                        wrap(months(&[("top_artists", ARTISTS), ("top_tracks", TRACKS)])),
                    ),
                );
                doc.insert(
                    "watch".into(),
                    section(
                        watch,
                        wrap(months(&[("top_shows", SHOWS), ("top_movies", MOVIES)])),
                    ),
                );
                doc.insert(
                    "games".into(),
                    section(game, wrap(months(&[("top_games", GAMES)]))),
                );
                doc.insert(
                    "usage".into(),
                    section(usage, wrap(months(&[("top_apps", APPS)]))),
                );
            }
            WrappedPart::DayParts => {
                let extras = self.current.extras.as_ref().ok_or(Error::Invalid)?;
                doc.insert(
                    "day_parts".into(),
                    json!(DAY_PARTS
                        .iter()
                        .map(|(part, from, to)| json!({
                            "part": part, "start_hour": from, "end_hour": to,
                        }))
                        .collect::<Vec<_>>()),
                );
                let counts = |slot: usize| {
                    let row = extras.parts[slot];
                    json!({
                        "total": row.iter().sum::<i64>(),
                        "parts": DAY_PARTS
                            .iter()
                            .zip(row)
                            .map(|((part, ..), count)| json!({"part": part, "count": count}))
                            .collect::<Vec<_>>(),
                    })
                };
                doc.insert("music".into(), section(listen, counts(0)));
                doc.insert("watch".into(), section(watch, counts(1)));
                doc.insert("games".into(), section(game, counts(2)));
                let seconds = json!({
                    "total": extras.app_parts.iter().sum::<i64>(),
                    "parts": DAY_PARTS
                        .iter()
                        .zip(extras.app_parts)
                        .map(|((part, ..), seconds)| json!({"part": part, "seconds": seconds}))
                        .collect::<Vec<_>>(),
                });
                doc.insert("usage".into(), section(usage, seconds));
            }
            WrappedPart::Days => {
                let buckets = &self.current.buckets;
                let days = |metric: &dyn Fn(&Bucket) -> i64, key: &str| {
                    let mut days: Vec<(&Bucket, i64)> = buckets
                        .iter()
                        .map(|b| (b, metric(b)))
                        .filter(|(_, n)| *n > 0)
                        .collect();
                    // most active first; the earlier day on a tie (the buckets are in date order)
                    days.sort_by_key(|(_, n)| Reverse(*n));
                    days.truncate(WRAPPED_DAYS);
                    json!({"days": days
                        .iter()
                        .map(|(b, n)| json!({"date": b.date, key: n}))
                        .collect::<Vec<_>>()})
                };
                doc.insert(
                    "music".into(),
                    section(listen, days(&|b| b.counts[0], "count")),
                );
                doc.insert(
                    "watch".into(),
                    section(watch, days(&|b| b.counts[1], "count")),
                );
                doc.insert(
                    "games".into(),
                    section(game, days(&|b| b.counts[3], "count")),
                );
                doc.insert("usage".into(), section(usage, days(&|b| b.app, "seconds")));
            }
            WrappedPart::Genres => {
                let extras = self.current.extras.as_ref().ok_or(Error::Invalid)?;
                // Enough known genres to say anything: at least `GENRE_MIN_EVENTS` events with
                // genres that are at least `GENRE_MIN_COVERAGE` of the section's events.
                let enough = |t: &GenreTally| {
                    t.with_genres >= GENRE_MIN_EVENTS
                        && t.with_genres as f64 >= GENRE_MIN_COVERAGE * t.events as f64
                };
                let tally = |slot: usize| {
                    let tally = &extras.genres[slot];
                    let mut rows: Vec<(&String, &(String, i64))> = tally.rows.iter().collect();
                    rows.sort_by(|a, b| {
                        Reverse(a.1 .1)
                            .cmp(&Reverse(b.1 .1))
                            .then_with(|| a.0.cmp(b.0))
                    });
                    let known = enough(tally);
                    // `coverage`: the fraction of counted plays / watches with a known genre
                    // (`null` when nothing was counted); a section below the threshold lists no
                    // genres, so a handful of lucky matches never reads as a taste profile.
                    json!({
                        "events": tally.events,
                        "events_with_genres": tally.with_genres,
                        "coverage": (tally.events > 0)
                            .then(|| round3(tally.with_genres as f64 / tally.events as f64)),
                        "available": known,
                        "top_genres": rows
                            .iter()
                            .filter(|_| known)
                            .take(WRAPPED_GENRES)
                            .map(|(_, (name, count))| json!({
                                "name": name,
                                "count": count,
                                "share": round3(*count as f64 / tally.with_genres.max(1) as f64),
                            }))
                            .collect::<Vec<_>>(),
                    })
                };
                let available = extras.genres.iter().any(enough);
                doc.insert("available".into(), json!(available));
                doc.insert("music".into(), section(listen, tally(0)));
                doc.insert("watch".into(), section(watch, tally(1)));
            }
        }
        Ok(Value::Object(doc))
    }
}

/// The rows of a wrapped list that were really counted: a group that only collected the
/// duration of a span reaching in from the year before is no highlight (games keep their time).
fn top_rows(rankings: &Value, kind: usize) -> Vec<Value> {
    let number = |row: &Value, key: &str| row.get(key).and_then(Value::as_i64).unwrap_or(0);
    rankings
        .get(ALL_RANKS[kind])
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| {
                    number(row, "count") > 0 || (kind == GAMES && number(row, "seconds") > 0)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The local day with the most listens (the earliest one on a tie); `null` without listens.
fn busiest_day(buckets: &[Bucket]) -> Value {
    let mut best: Option<&Bucket> = None;
    for bucket in buckets {
        if bucket.counts[0] > best.map_or(0, |b| b.counts[0]) {
            best = Some(bucket);
        }
    }
    best.map_or(
        Value::Null,
        |b| json!({"date": b.date, "count": b.counts[0]}),
    )
}

/// The local month (`YYYY-MM`) with the most listens (the earliest on a tie).
fn busiest_month(buckets: &[Bucket]) -> Value {
    let mut months: Vec<(&str, i64)> = Vec::new();
    for bucket in buckets {
        let month = bucket.date.get(..7).unwrap_or(&bucket.date);
        match months.last_mut() {
            Some((last, count)) if *last == month => *count += bucket.counts[0],
            _ => months.push((month, bucket.counts[0])),
        }
    }
    let mut best: Option<(&str, i64)> = None;
    for (month, count) in months {
        if count > best.map_or(0, |(_, n)| n) {
            best = Some((month, count));
        }
    }
    best.map_or(
        Value::Null,
        |(month, count)| json!({"month": month, "count": count}),
    )
}

/// The longest run of consecutive local days with a listen (the earliest run on a tie).
fn longest_streak(buckets: &[Bucket]) -> Value {
    let mut best: Option<(usize, usize)> = None;
    let mut run: Option<usize> = None;
    for (index, bucket) in buckets.iter().enumerate() {
        if bucket.counts[0] == 0 {
            run = None;
            continue;
        }
        let first = *run.get_or_insert(index);
        if best.is_none_or(|(a, z)| z - a < index - first) {
            best = Some((first, index));
        }
    }
    best.map_or(Value::Null, |(first, last)| {
        json!({
            "days": last - first + 1,
            "start": buckets[first].date,
            "end": buckets[last].date,
        })
    })
}
