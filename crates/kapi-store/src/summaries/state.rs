//! Single-period aggregation state: totals, series buckets and event folding.
use super::groups::{GroupEntry, Groups};
use super::names::{group_key, names, pair_key};
use super::wrapped::Extras;
use super::{type_index, MOVIES, SHOWS, TYPE_KEYS};
use crate::stats::Grain;
use crate::Result;
use kapi_model::{valid_day, Event, EventType, Source, Utc, Zone};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

#[derive(Default, Clone)]
pub(super) struct Total {
    pub(super) count: i64,
    pub(super) duration: Option<i64>,
    pub(super) known: i64,
    pub(super) estimated: i64,
}

impl Total {
    fn record(&mut self, counted: bool, estimated: bool, duration: Option<i64>) {
        self.count += i64::from(counted);
        self.estimated += i64::from(counted && estimated);
        if let Some(seconds) = duration {
            self.duration = Some(self.duration.unwrap_or(0) + seconds);
            self.known += 1;
        }
    }
}

pub(super) struct Bucket {
    pub(super) first: Utc,
    pub(super) last: Utc,
    pub(super) date: String,
    pub(super) key: String,
    pub(super) counts: [i64; 7],
    /// `listen`, `watch`, `read`, `game`: `None` until a duration lands in the bucket.
    pub(super) seconds: [Option<i64>; 4],
    pub(super) app: i64,
    pub(super) domain: i64,
    pub(super) work_ms: i64,
}

pub(super) struct State {
    pub(super) start: Utc,
    pub(super) end: Utc,
    pub(super) totals: [Total; 7],
    /// `watch` split: movies, episodes, other (shows without an episode, untyped, unknown).
    watch_split: [Total; 3],
    /// Group keys of the distinct shows / movies seen (the keys of the `shows` and `movies`
    /// rankings, blank names excluded), whether or not those rankings are collected.
    watch_keys: [HashSet<String>; 2],
    pub(super) work_ms: i64,
    pub(super) usage: [i64; 2],
    pub(super) buckets: Vec<Bucket>,
    /// K19 `monthly-top`: groups are kept per local month (see `GroupEntry::month`).
    pub(super) monthly: bool,
    /// K19 `day-parts` / `genres`: tallies the plain totals do not hold.
    pub(super) extras: Option<Box<Extras>>,
}

impl State {
    pub(super) fn new(start: Utc, end: Utc, grain: Grain, zone: &Zone) -> Self {
        let mut buckets = Vec::new();
        let mut cursor = start;
        while grain != Grain::None && cursor < end {
            let next = grain.next(cursor, zone).min(end);
            buckets.push(Bucket {
                first: cursor,
                last: next,
                date: zone.date_text(cursor),
                key: grain.key(cursor, zone),
                counts: [0; 7],
                seconds: [None; 4],
                app: 0,
                domain: 0,
                work_ms: 0,
            });
            cursor = next;
        }
        Self {
            start,
            end,
            totals: Default::default(),
            watch_split: Default::default(),
            watch_keys: Default::default(),
            work_ms: 0,
            usage: [0; 2],
            buckets,
            monthly: false,
            extras: None,
        }
    }

    pub(super) fn contains(&self, at: Utc) -> bool {
        self.start <= at && at < self.end
    }

    /// Indexes of the buckets overlapping `[from, to)`; buckets are sorted and contiguous.
    fn overlapping(&self, from: Utc, to: Utc) -> std::ops::Range<usize> {
        let first = self.buckets.partition_point(|b| b.last <= from);
        let last = self.buckets.partition_point(|b| b.first < to);
        first..last.max(first)
    }

    /// The bucket containing `at`.
    pub(super) fn bucket_at(&mut self, at: Utc) -> Option<&mut Bucket> {
        let index = self.buckets.partition_point(|b| b.last <= at);
        self.buckets.get_mut(index).filter(|b| b.first <= at)
    }

    /// The reference's final fix-up of the work totals; the JSON of totals/usage. `out` selects the
    /// types reported (`/v1/summary` reports all seven).
    pub(super) fn totals_json(&self, out: &[bool; 7]) -> Value {
        let mut map = Map::new();
        for (index, key) in TYPE_KEYS.iter().enumerate() {
            if !out[index] {
                continue;
            }
            let total = &self.totals[index];
            let duration = if index == 6 && total.count > 0 {
                json!(self.work_ms as f64 / 1000.0)
            } else {
                json!(total.duration)
            };
            let mut entry = json!({
                "count": total.count,
                "duration_s": duration,
                "duration_known_count": total.known,
                "estimated_count": total.estimated,
            });
            if index == 1 {
                let part = |t: &Total| {
                    json!({
                        "count": t.count,
                        "duration_s": t.duration,
                        "duration_known_count": t.known,
                        "estimated_count": t.estimated,
                    })
                };
                entry["shows_count"] = json!(self.watch_keys[0].len());
                entry["movies"] = part(&self.watch_split[0]);
                entry["movies"]["distinct_count"] = json!(self.watch_keys[1].len());
                entry["episodes"] = part(&self.watch_split[1]);
                entry["other"] = part(&self.watch_split[2]);
            }
            map.insert((*key).to_owned(), entry);
        }
        Value::Object(map)
    }

    pub(super) fn usage_json(&self) -> Value {
        json!({"app": self.usage[0], "domain": self.usage[1]})
    }

    pub(super) fn series_json(&self) -> Value {
        Value::Array(
            self.buckets
                .iter()
                .map(|b| {
                    let mut counts = Map::new();
                    for (index, key) in TYPE_KEYS.iter().enumerate() {
                        counts.insert((*key).to_owned(), json!(b.counts[index]));
                    }
                    json!({
                        "date": b.date,
                        "counts": counts,
                        "seconds": {
                            "listen": b.seconds[0], "watch": b.seconds[1],
                            "read": b.seconds[2], "game": b.seconds[3],
                            "app": b.app, "domain": b.domain,
                            "work": b.work_ms as f64 / 1000.0,
                        },
                    })
                })
                .collect(),
        )
    }

    /// Series of the stats endpoints: the summaries' row plus `key`/`start`/`end`, restricted
    /// to the types (and usage) the section reports.
    pub(super) fn series_stats(&self, out: &[bool; 7], usage: bool) -> Value {
        Value::Array(
            self.buckets
                .iter()
                .map(|b| {
                    let mut counts = Map::new();
                    let mut seconds = Map::new();
                    for (index, key) in TYPE_KEYS.iter().enumerate() {
                        if !out[index] {
                            continue;
                        }
                        counts.insert((*key).to_owned(), json!(b.counts[index]));
                        if index < 4 {
                            seconds.insert((*key).to_owned(), json!(b.seconds[index]));
                        } else if index == 6 {
                            seconds.insert("work".to_owned(), json!(b.work_ms as f64 / 1000.0));
                        }
                    }
                    if usage {
                        seconds.insert("app".to_owned(), json!(b.app));
                        seconds.insert("domain".to_owned(), json!(b.domain));
                    }
                    json!({
                        "key": b.key,
                        "date": b.date,
                        "start": b.first.json(),
                        "end": b.last.json(),
                        "counts": counts,
                        "seconds": seconds,
                    })
                })
                .collect(),
        )
    }
}

/// The reference `_effective`: the instant an event is counted at (`None` = not counted).
pub(super) fn effective(event: &Event, zone: &Zone) -> Option<Utc> {
    if event.source != Source::Hardcover || event.event_type != EventType::Read {
        return Some(event.started_at);
    }
    let meta = &event.meta;
    if meta.get("source_completion_current") != Some(&Value::Bool(true))
        || meta.get("time_precision").and_then(Value::as_str) != Some("day")
    {
        return None;
    }
    let value = meta.get("source_finished_at")?.as_str()?;
    let days = valid_day(value).ok()?;
    zone.day_start_days(days)
}

/// Whole elapsed seconds of `[started, ended)` inside `[lo, hi)`, allocated consistently across
/// adjacent buckets (flooring each overlap would lose seconds at fractional starts).
fn span_seconds(started: Utc, ended: Utc, lo: Utc, hi: Utc) -> i64 {
    let first = started.max(lo).micros_since(started);
    let last = ended.min(hi).micros_since(started);
    last.div_euclid(1_000_000) - first.div_euclid(1_000_000)
}

/// `estimate`: the track length (seconds) of a listen without a reported duration. It is
/// counted from the scrobbled start like a reported span and flagged `estimated`.
pub(super) fn add_event(
    state: &mut State,
    event: &Event,
    ended: Option<Utc>,
    estimate: Option<i64>,
    at: Utc,
    groups: Option<(&mut Groups, &[bool; 14])>,
    images: bool,
) -> Result<()> {
    let (start, end) = (state.start, state.end);
    let counted = state.contains(at);
    let guessed = event.duration_s.is_none() && estimate.is_some();
    let estimated = guessed
        || (matches!(
            event.source,
            Source::Steam | Source::Heroic | Source::Lutris
        ) && event.meta.get("estimated") == Some(&Value::Bool(true)));
    let (reported, ended) = match estimate.filter(|_| guessed) {
        Some(seconds) => (Some(seconds), event.started_at.checked_add_seconds(seconds)),
        None => (event.duration_s, ended),
    };
    let mut duration = None;
    if let (Some(seconds), Some(finish)) = (reported, ended) {
        if event.started_at < end && finish > start {
            duration = Some(span_seconds(event.started_at, finish, start, end));
        } else if counted && seconds == 0 {
            duration = Some(0);
        }
    }
    if !counted && duration.is_none() {
        return Ok(());
    }
    let Some(kind) = type_index(event.event_type) else {
        return Ok(());
    };
    state.totals[kind].record(counted, estimated, duration);
    if counted {
        if let Some(extras) = state.extras.as_mut() {
            extras.event(kind, event, at)?;
        }
    }
    if kind == 1 {
        let part = match event.meta.get("type").and_then(Value::as_str) {
            Some("movie") => 0,
            Some("episode") => 1,
            _ => 2,
        };
        if counted {
            for name in names(event) {
                let slot = match name.kind {
                    SHOWS => 0,
                    MOVIES => 1,
                    _ => continue,
                };
                let identity = name.identity.as_ref().map(pair_key).transpose()?;
                if let Some((_, key)) = group_key(name.text.as_deref(), identity)? {
                    state.watch_keys[slot].insert(key);
                }
            }
        }
        state.watch_split[part].record(counted, estimated, duration);
    }
    // only the buckets the event can touch (a year of days must not cost 365 steps per row)
    let monthly = state.monthly;
    let mut per_month: Vec<(String, i64)> = Vec::new();
    let from = at.min(event.started_at);
    let to = ended
        .unwrap_or(at)
        .max(at.checked_add_micros(1).unwrap_or(Utc::MAX));
    for index in state.overlapping(from, to) {
        let bucket = &mut state.buckets[index];
        let inside = bucket.first <= at && at < bucket.last;
        if counted && inside {
            bucket.counts[kind] += 1;
        }
        if let (Some(_), Some(finish)) = (duration, ended) {
            if kind < 4 {
                let seconds = if event.duration_s == Some(0) && inside {
                    0
                } else if event.started_at < bucket.last && finish > bucket.first {
                    span_seconds(event.started_at, finish, bucket.first, bucket.last)
                } else {
                    continue;
                };
                bucket.seconds[kind] = Some(bucket.seconds[kind].unwrap_or(0) + seconds);
                if let (true, Some(month)) = (monthly, bucket.date.get(..7)) {
                    match per_month.iter_mut().find(|(m, _)| m == month) {
                        Some((_, total)) => *total += seconds,
                        None => per_month.push((month.to_owned(), seconds)),
                    }
                }
            }
        }
    }
    // K19 monthly: the local months this event counts in (`count`) or lends seconds to
    let mut splits: Vec<(String, i64, Option<i64>)> = Vec::new();
    if monthly {
        let month_at = counted
            .then(|| state.bucket_at(at))
            .flatten()
            .and_then(|b| b.date.get(..7).map(str::to_owned));
        if let Some(month) = month_at {
            splits.push((month, 1, None));
        }
        for (month, seconds) in per_month {
            match splits.iter_mut().find(|(m, ..)| *m == month) {
                Some(split) => split.2 = Some(seconds),
                None => splits.push((month, 0, Some(seconds))),
            }
        }
    }
    if let Some((groups, wanted)) = groups {
        // `/v1/summary` never reports `image_event`; stats rows do. The event reached here only
        // after `policy.event_allowed`, so the view already permits it.
        let at_text = images.then(|| at.timestamp());
        let image = at_text.as_deref().map(|at| (at, event.id.as_str()));
        for name in names(event) {
            if !wanted[name.kind] {
                continue;
            }
            let identity = name.identity.as_ref().map(pair_key).transpose()?;
            // stats only (like `image_event`): `/v1/summary` rows never carry a TMDB id
            let item = name.item.as_deref().filter(|_| images);
            if monthly {
                for (month, count, seconds) in &splits {
                    groups.record(GroupEntry {
                        kind: name.kind,
                        month: Some(month),
                        name: name.text.as_deref(),
                        identity: identity.clone(),
                        count: *count,
                        seconds: *seconds,
                        estimated: i64::from(*count > 0 && estimated),
                        id: item,
                        image: image.filter(|_| *count > 0),
                    })?;
                }
                continue;
            }
            groups.record(GroupEntry {
                kind: name.kind,
                month: None,
                name: name.text.as_deref(),
                identity,
                count: i64::from(counted),
                seconds: duration,
                estimated: i64::from(counted && estimated),
                id: item,
                image,
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::EventKind;

    fn watch_event(id: &str, started: i64, duration_s: i64, meta: Value) -> Event {
        Event {
            id: id.to_owned(),
            kind: EventKind::Span,
            event_type: EventType::Watch,
            source: Source::Trakt,
            device_id: "dev-1".to_owned(),
            dedup_key: format!("dedup:{id}"),
            title: format!("Title {id}"),
            subtitle: None,
            started_at: Utc::from_unix_seconds(started).unwrap(),
            duration_s: Some(duration_s),
            meta: meta.as_object().cloned().unwrap(),
        }
    }

    #[test]
    fn uncounted_watch_overlap_skips_watch_keys() {
        let start = Utc::from_unix_seconds(1_000).unwrap();
        let end = Utc::from_unix_seconds(2_000).unwrap();
        let mut state = State::new(start, end, Grain::None, &Zone::utc());

        let overlap_movie = watch_event("m-pre", 500, 800, json!({"type": "movie"}));
        let overlap_ep = watch_event(
            "e-pre",
            600,
            700,
            json!({"type": "episode", "show": "Overlap Show"}),
        );
        add_event(
            &mut state,
            &overlap_movie,
            overlap_movie.started_at.checked_add_seconds(800),
            None,
            overlap_movie.started_at,
            None,
            false,
        )
        .unwrap();
        add_event(
            &mut state,
            &overlap_ep,
            overlap_ep.started_at.checked_add_seconds(700),
            None,
            overlap_ep.started_at,
            None,
            false,
        )
        .unwrap();

        let totals = state.totals_json(&[true; 7]);
        assert_eq!(totals["watch"]["count"], 0);
        assert_eq!(totals["watch"]["duration_s"], 600);
        assert_eq!(totals["watch"]["shows_count"], 0);
        assert_eq!(totals["watch"]["movies"]["count"], 0);
        assert_eq!(totals["watch"]["movies"]["duration_s"], 300);
        assert_eq!(totals["watch"]["movies"]["distinct_count"], 0);
        assert_eq!(totals["watch"]["episodes"]["count"], 0);
        assert_eq!(totals["watch"]["episodes"]["duration_s"], 300);
        assert!(state.watch_keys[0].is_empty());
        assert!(state.watch_keys[1].is_empty());

        let counted_movie = watch_event("m-in", 1_100, 200, json!({"type": "movie"}));
        let counted_ep = watch_event(
            "e-in",
            1_200,
            200,
            json!({"type": "episode", "show": "Counted Show"}),
        );
        add_event(
            &mut state,
            &counted_movie,
            counted_movie.started_at.checked_add_seconds(200),
            None,
            counted_movie.started_at,
            None,
            false,
        )
        .unwrap();
        add_event(
            &mut state,
            &counted_ep,
            counted_ep.started_at.checked_add_seconds(200),
            None,
            counted_ep.started_at,
            None,
            false,
        )
        .unwrap();

        let totals = state.totals_json(&[true; 7]);
        assert_eq!(totals["watch"]["count"], 2);
        assert_eq!(totals["watch"]["duration_s"], 1_000);
        assert_eq!(totals["watch"]["shows_count"], 1);
        assert_eq!(totals["watch"]["movies"]["distinct_count"], 1);
        assert_eq!(state.watch_keys[0].len(), 1);
        assert_eq!(state.watch_keys[1].len(), 1);
    }
}
