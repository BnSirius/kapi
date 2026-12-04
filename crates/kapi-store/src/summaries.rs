//! Bounded, privacy-filtered UTC period summaries.
//!
//! The reference's `summary_steps` is a generator that `yield`s after every bounded page. Here it is
//! the explicit state machine [`Steps`]: one [`Steps::step`] call performs exactly the work
//! between two `yield`s, so the number of pages (and therefore the 202/200 cadence of the
//! 4.1 jobs) is identical. Aggregation is shared by the two group stores:
//!
//! * [`Groups::memory`] — the synchronous compatibility path ([`summary`]): groups in RAM,
//!   `GROUP_BUDGET` distinct groups at most;
//! * [`Groups::sql`] — the 4.1 job path: groups are folded into the encrypted
//!   `summary_groups` table page by page (see `summary_jobs.rs`).
//!
//! Filtering is delegated to a [`ViewPolicy`] (R3, `kapi-views`) for every event, usage row
//! and workday exactly like the reference's `event_allowed`/`usage_allowed`/`productivity_allowed`;
//! the hidden rows are never aggregated, so no total, series bucket or ranking can leak them.
use crate::device::validate_filter;
use crate::ingest::{event_from_row, EVENT_COLUMNS};
use crate::media_target;
use crate::queries::ViewPolicy;
use crate::stats::{
    Grain, Section, StatsQuery, WrappedPart, WRAPPED_BOOKS, WRAPPED_DAYS, WRAPPED_GENRES,
    WRAPPED_LIMIT,
};
use crate::track_length;
use crate::views::View;
use crate::{Conn, Database, Error, Result};
use kapi_model::{
    json_text, normalize, py_strip, valid_day, Event, EventType, ProductivityDay, Source, Utc, Zone,
};
use rusqlite::params;
use rusqlite::params_from_iter;
use rusqlite::types::Value as Sql;
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

pub const ROW_BUDGET: usize = 100_000;
pub const GROUP_BUDGET: usize = 20_000;
pub const SQL_STEPS: i64 = 10_000_000;
pub const CHUNK: usize = 256;
pub const TYPES: [&str; 6] = ["listen", "watch", "read", "game", "achievement", "rating"];
/// The rankings of `/v1/summary` (unchanged contract).
pub const RANKS: [&str; 11] = [
    "tracks", "artists", "albums", "movies", "shows", "books", "games", "apps", "domains", "tasks",
    "projects",
];
/// Every ranking the 7.0.1 stats endpoints know: [`RANKS`] then `episodes`, `devices`,
/// `achievements`. `/v1/summary` never reads or reports the three extra kinds.
pub const ALL_RANKS: [&str; 14] = [
    "tracks",
    "artists",
    "albums",
    "movies",
    "shows",
    "books",
    "games",
    "apps",
    "domains",
    "tasks",
    "projects",
    "episodes",
    "devices",
    "achievements",
];
pub(crate) const TRACKS: usize = 0;
pub(crate) const ARTISTS: usize = 1;
pub(crate) const ALBUMS: usize = 2;
pub(crate) const MOVIES: usize = 3;
pub(crate) const SHOWS: usize = 4;
pub(crate) const BOOKS: usize = 5;
pub(crate) const GAMES: usize = 6;
pub(crate) const APPS: usize = 7;
pub(crate) const DOMAINS: usize = 8;
pub(crate) const TASKS: usize = 9;
pub(crate) const PROJECTS: usize = 10;
pub(crate) const EPISODES: usize = 11;
pub(crate) const DEVICES: usize = 12;
pub(crate) const ACHIEVEMENTS: usize = 13;
/// Rankings of these kinds order by seconds; the others by count.
pub(crate) fn by_seconds(kind: usize) -> bool {
    matches!(kind, GAMES | APPS | DOMAINS | TASKS | PROJECTS | DEVICES)
}
/// Index into the per-type arrays: [`TYPES`] then `work`.
fn type_index(kind: EventType) -> usize {
    match kind {
        EventType::Listen => 0,
        EventType::Watch => 1,
        EventType::Read => 2,
        EventType::Game => 3,
        EventType::Achievement => 4,
        EventType::Rating => 5,
        EventType::Work => 6,
    }
}
const TYPE_KEYS: [&str; 7] = [
    "listen",
    "watch",
    "read",
    "game",
    "achievement",
    "rating",
    "work",
];

fn period_error() -> Error {
    Error::Value("Geçersiz dönem".into())
}

/// One summary request after parsing (the reference keyword arguments of `summary_steps`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryQuery {
    pub year: i64,
    pub month: Option<i64>,
    pub limit: i64,
    pub device_id: Option<String>,
    /// Calendar of the period boundaries (P.4); [`Zone::utc`] by default.
    pub zone: Zone,
}

impl SummaryQuery {
    /// `validate_filter` then the period rules (`ValueError` → HTTP 400).
    pub fn validate(&self) -> Result<()> {
        validate_filter(self.device_id.as_deref())?;
        if !(1970..=9998).contains(&self.year)
            || self.month.is_some_and(|m| !(1..=12).contains(&m))
            || !(1..=20).contains(&self.limit)
        {
            return Err(period_error());
        }
        Ok(())
    }
}

fn midnight(zone: &Zone, year: i64, month: i64) -> Utc {
    zone.day_start(year, month, 1)
        .expect("year within 1969..=9999")
}

/// `(start, end)` of the year, or of the month when `month` is given (local calendar).
fn period(zone: &Zone, year: i64, month: Option<i64>) -> (Utc, Utc) {
    let start = midnight(zone, year, month.unwrap_or(1));
    let end = match month {
        Some(m) if m != 12 => midnight(zone, year, m + 1),
        _ => midnight(zone, year + 1, 1),
    };
    (start, end)
}

fn describe(zone: &Zone, start: Utc, end: Utc, monthly: bool) -> Value {
    let (year, month, ..) = zone.local(start);
    json!({
        "year": year,
        "month": monthly.then_some(month),
        "timezone": zone.name(),
        "start": start.json(),
        "end": end.json(),
    })
}

/// `period` object of the stats endpoints.
fn stats_period(period: &crate::stats::Period, grain: Grain) -> Value {
    json!({
        "kind": period.kind.name(),
        "key": period.key,
        "timezone": period.zone.name(),
        "start": period.start.json(),
        "end": period.end.json(),
        "bucket": grain.name(),
    })
}

/// Display name of a device (`Cihaz` when it never got one), cached for the job.
fn device_label(cache: &mut HashMap<String, String>, c: &Conn<'_>, id: &str) -> Result<String> {
    if let Some(name) = cache.get(id) {
        return Ok(name.clone());
    }
    let name = c
        .one("SELECT name FROM devices WHERE id = ?", [id], |r| {
            r.get::<_, String>(0)
        })?
        .unwrap_or_else(|| "Cihaz".to_owned());
    cache.insert(id.to_owned(), name.clone());
    Ok(name)
}

// ---- aggregation state -------------------------------------------------------------------------

#[derive(Default, Clone)]
struct Total {
    count: i64,
    duration: Option<i64>,
    known: i64,
    estimated: i64,
}

struct Bucket {
    first: Utc,
    last: Utc,
    date: String,
    key: String,
    counts: [i64; 7],
    /// `listen`, `watch`, `read`, `game`: `None` until a duration lands in the bucket.
    seconds: [Option<i64>; 4],
    app: i64,
    domain: i64,
    work_ms: i64,
}

struct State {
    start: Utc,
    end: Utc,
    totals: [Total; 7],
    /// `watch` split: movies, episodes, other (shows without an episode, untyped, unknown).
    watch_split: [Total; 3],
    /// Group keys of the distinct shows / movies seen (the keys of the `shows` and `movies`
    /// rankings, blank names excluded), whether or not those rankings are collected.
    watch_keys: [HashSet<String>; 2],
    work_ms: i64,
    usage: [i64; 2],
    buckets: Vec<Bucket>,
    /// K19 `monthly-top`: groups are kept per local month (see [`group_month`]).
    monthly: bool,
    /// K19 `day-parts` / `genres`: tallies the plain totals do not hold.
    extras: Option<Box<Extras>>,
}

/// Parts of the local day: `[start_hour, end_hour)`, in clock order.
pub(crate) const DAY_PARTS: [(&str, i64, i64); 4] = [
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
struct Extras {
    part: WrappedPart,
    zone: Zone,
    /// Counts by part of the day for listen, watch and game sessions (start instant).
    parts: [[i64; 4]; 3],
    /// App seconds by part of the day (the local hour an hourly usage row starts in).
    app_parts: [i64; 4],
    /// Listen and watch genres.
    genres: [GenreTally; 2],
    /// Genres of the current page's media targets, read from the media cache (see
    /// [`cached_genres`]); replaced for every page.
    cached: HashMap<String, Vec<String>>,
}

impl Extras {
    fn new(part: WrappedPart, zone: Zone) -> Self {
        Self {
            part,
            zone,
            parts: [[0; 4]; 3],
            app_parts: [0; 4],
            genres: Default::default(),
            cached: HashMap::new(),
        }
    }

    /// One counted event of type index `kind` (see [`type_index`]).
    fn event(&mut self, kind: usize, event: &Event, at: Utc) -> Result<()> {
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

impl State {
    fn new(start: Utc, end: Utc, grain: Grain, zone: &Zone) -> Self {
        let mut buckets = Vec::new();
        let mut cursor = start;
        while grain != Grain::None && cursor < end {
            let next = grain.next(cursor, zone);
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

    fn contains(&self, at: Utc) -> bool {
        self.start <= at && at < self.end
    }

    /// Indexes of the buckets overlapping `[from, to)`; buckets are sorted and contiguous.
    fn overlapping(&self, from: Utc, to: Utc) -> std::ops::Range<usize> {
        let first = self.buckets.partition_point(|b| b.last <= from);
        let last = self.buckets.partition_point(|b| b.first < to);
        first..last.max(first)
    }

    /// The bucket containing `at`.
    fn bucket_at(&mut self, at: Utc) -> Option<&mut Bucket> {
        let index = self.buckets.partition_point(|b| b.last <= at);
        self.buckets.get_mut(index).filter(|b| b.first <= at)
    }

    /// The reference's final fix-up of the work totals; the JSON of totals/usage. `out` selects the
    /// types reported (`/v1/summary` reports all seven).
    fn totals_json(&self, out: &[bool; 7]) -> Value {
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

    fn usage_json(&self) -> Value {
        json!({"app": self.usage[0], "domain": self.usage[1]})
    }

    fn series_json(&self) -> Value {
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
    fn series_stats(&self, out: &[bool; 7], usage: bool) -> Value {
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

// ---- groups ------------------------------------------------------------------------------------

#[derive(Clone)]
struct GroupRow {
    name: String,
    count: i64,
    seconds: Option<i64>,
    estimated: i64,
    id: Option<String>,
    /// Newest contributing event `(effective instant, event id)` of an image kind; stats only.
    image: Option<(String, String)>,
}

/// Kinds whose rows may carry `image_event` (poster, cover, game art): `apps`, `domains`,
/// `tasks`, `projects` and `devices` have no picture.
fn has_image(kind: usize) -> bool {
    matches!(
        kind,
        TRACKS | ARTISTS | ALBUMS | MOVIES | SHOWS | BOOKS | GAMES | EPISODES | ACHIEVEMENTS
    )
}

/// The newer of two candidates: later instant, then the greater id (deterministic).
fn newer(old: &mut Option<(String, String)>, new: Option<(&str, &str)>) {
    if let Some((at, id)) = new {
        if old
            .as_ref()
            .is_none_or(|(a, i)| (at, id) > (a.as_str(), i.as_str()))
        {
            *old = Some((at.to_owned(), id.to_owned()));
        }
    }
}

#[derive(Default)]
struct MemoryKind {
    rows: Vec<GroupRow>,
    index: HashMap<String, usize>,
}

struct MemoryGroups {
    kinds: Vec<MemoryKind>,
    budget: usize,
}

/// Limits of the encrypted group table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupLimits {
    pub max_groups: i64,
    pub max_bytes: i64,
}

struct SqlGroups {
    job: String,
    limits: GroupLimits,
    pending: HashMap<(usize, String), GroupRow>,
}

/// Where the groups of the current period accumulate.
pub struct Groups(Store);

enum Store {
    Memory(MemoryGroups),
    Sql(SqlGroups),
}

impl SqlGroups {
    fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        for ((kind, key), row) in self.pending.drain() {
            c.execute_cached(
                "INSERT INTO summary_groups VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(job_id, kind, key) DO UPDATE SET \
                 name = MIN(name, excluded.name), \
                 name_key = CASE WHEN excluded.name < name THEN excluded.name_key ELSE name_key END, \
                 count = count + excluded.count, \
                 seconds = CASE WHEN seconds IS NULL AND excluded.seconds IS NULL THEN NULL \
                 ELSE COALESCE(seconds, 0) + COALESCE(excluded.seconds, 0) END, \
                 estimated = estimated + excluded.estimated, \
                 item_id = CASE WHEN kind IN ('movies', 'shows') AND excluded.item_id < item_id \
                 THEN excluded.item_id ELSE COALESCE(item_id, excluded.item_id) END, \
                 image_event = CASE WHEN excluded.image_event IS NOT NULL AND (image_event IS NULL \
                 OR (excluded.image_at, excluded.image_event) > (image_at, image_event)) \
                 THEN excluded.image_event ELSE image_event END, \
                 image_at = CASE WHEN excluded.image_event IS NOT NULL AND (image_event IS NULL \
                 OR (excluded.image_at, excluded.image_event) > (image_at, image_event)) \
                 THEN excluded.image_at ELSE image_at END",
                params![
                    self.job,
                    ALL_RANKS[kind],
                    key,
                    row.name,
                    normalize(&row.name),
                    row.count,
                    row.seconds,
                    row.estimated,
                    row.id,
                    row.image.as_ref().map(|i| &i.0),
                    row.image.as_ref().map(|i| &i.1),
                ],
            )?;
        }
        let (count, size) = c
            .one(
                "SELECT groups_count, bytes_count FROM summary_work WHERE id = ?",
                [&self.job],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?
            .ok_or(Error::Invalid)?;
        if count > self.limits.max_groups || size > self.limits.max_bytes {
            return Err(Error::QueryBudget);
        }
        Ok(())
    }
}

impl Groups {
    /// Synchronous path: groups in memory, [`GROUP_BUDGET`] distinct groups.
    pub fn memory() -> Self {
        Groups(Store::Memory(MemoryGroups {
            kinds: (0..ALL_RANKS.len())
                .map(|_| MemoryKind::default())
                .collect(),
            budget: 0,
        }))
    }

    /// Job path: groups of job `job` live in `summary_groups`.
    pub fn sql(job: &str, limits: GroupLimits) -> Self {
        Groups(Store::Sql(SqlGroups {
            job: job.to_owned(),
            limits,
            pending: HashMap::new(),
        }))
    }

    /// The reference `_group` after the blank-name filter.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        kind: usize,
        key: String,
        name: &str,
        count: i64,
        seconds: Option<i64>,
        estimated: i64,
        id: Option<&str>,
        image: Option<(&str, &str)>,
    ) -> Result<()> {
        let image = image.filter(|_| has_image(kind));
        match &mut self.0 {
            Store::Memory(memory) => {
                let slot = &mut memory.kinds[kind];
                let position = match slot.index.get(&key) {
                    Some(&position) => position,
                    None => {
                        memory.budget += 1;
                        if memory.budget > GROUP_BUDGET {
                            return Err(Error::QueryBudget);
                        }
                        slot.rows.push(GroupRow {
                            name: name.to_owned(),
                            count: 0,
                            seconds: None,
                            estimated: 0,
                            id: id.map(str::to_owned),
                            image: None,
                        });
                        slot.index.insert(key, slot.rows.len() - 1);
                        slot.rows.len() - 1
                    }
                };
                let row = &mut slot.rows[position];
                if name < row.name.as_str() {
                    row.name = name.to_owned();
                }
                row.count += count;
                if let Some(seconds) = seconds {
                    row.seconds = Some(row.seconds.unwrap_or(0) + seconds);
                }
                row.estimated += estimated;
                merge_item(kind, &mut row.id, id);
                newer(&mut row.image, image);
            }
            Store::Sql(sql) => {
                let row = sql.pending.entry((kind, key)).or_insert_with(|| GroupRow {
                    name: name.to_owned(),
                    count: 0,
                    seconds: None,
                    estimated: 0,
                    id: id.map(str::to_owned),
                    image: None,
                });
                if name < row.name.as_str() {
                    row.name = name.to_owned();
                }
                row.count += count;
                if let Some(seconds) = seconds {
                    row.seconds = Some(row.seconds.unwrap_or(0) + seconds);
                }
                row.estimated += estimated;
                merge_item(kind, &mut row.id, id);
                newer(&mut row.image, image);
            }
        }
        Ok(())
    }

    /// Fold the pending groups into `summary_groups`; budgets are checked after the page.
    pub fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
        match &mut self.0 {
            Store::Memory(_) => Ok(()),
            Store::Sql(sql) => sql.flush(c),
        }
    }

    /// Did `key` of `kind` get counted at least once (`count > 0`)? A span that only reaches into
    /// the period from before leaves a group with a duration but no count.
    fn counted(&mut self, c: &Conn<'_>, kind: usize, key: &str) -> Result<bool> {
        match &mut self.0 {
            Store::Memory(memory) => Ok(memory.kinds[kind]
                .index
                .get(key)
                .is_some_and(|&position| memory.kinds[kind].rows[position].count > 0)),
            Store::Sql(sql) => {
                sql.flush(c)?;
                Ok(c.one(
                    "SELECT 1 FROM summary_groups WHERE job_id = ? AND kind = ? AND key = ? \
                     AND count > 0",
                    params![sql.job, ALL_RANKS[kind], key],
                    |r| r.get::<_, i64>(0),
                )?
                .is_some())
            }
        }
    }

    /// Number of groups of `kind` counted at least once.
    fn distinct(&mut self, c: &Conn<'_>, kind: usize) -> Result<i64> {
        match &mut self.0 {
            Store::Memory(memory) => Ok(memory.kinds[kind]
                .rows
                .iter()
                .filter(|row| row.count > 0)
                .count() as i64),
            Store::Sql(sql) => {
                sql.flush(c)?;
                Ok(c.one(
                    "SELECT COUNT(*) FROM summary_groups WHERE job_id = ? AND kind = ? \
                     AND count > 0",
                    params![sql.job, ALL_RANKS[kind]],
                    |r| r.get::<_, i64>(0),
                )?
                .unwrap_or(0))
            }
        }
    }

    fn row_json(kind: usize, row: &GroupRow, seconds: Option<Value>) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!(row.name));
        out.insert("count".into(), json!(row.count));
        out.insert(
            "seconds".into(),
            seconds.unwrap_or_else(|| json!(row.seconds)),
        );
        out.insert("estimated_count".into(), json!(row.estimated));
        if let Some(id) = &row.id {
            if has_tmdb(kind) {
                // stats rows only: `/v1/summary` never passes an item id for these kinds
                if let Ok(tmdb) = id.parse::<i64>() {
                    out.insert("tmdb_id".into(), json!(tmdb));
                }
            } else {
                out.insert("id".into(), json!(id));
            }
        }
        if let Some((_, event)) = &row.image {
            out.insert("image_event".into(), json!(event));
        }
        Value::Object(out)
    }

    /// The ranked lists of `kinds` (`limit` rows each). Work seconds are milliseconds in storage.
    fn rankings(&mut self, c: &Conn<'_>, limit: usize, kinds: &[usize]) -> Result<Value> {
        self.rankings_in(c, limit, kinds, None)
    }

    /// [`Self::rankings`] over the groups of one local month (`YYYY-MM`, see [`group_month`]).
    fn rankings_in(
        &mut self,
        c: &Conn<'_>,
        limit: usize,
        kinds: &[usize],
        month: Option<&str>,
    ) -> Result<Value> {
        let mut result = Map::new();
        match &mut self.0 {
            Store::Memory(memory) => {
                for &kind in kinds {
                    let name = &ALL_RANKS[kind];
                    let slot = &memory.kinds[kind];
                    let mut rows: Vec<&GroupRow> = match month {
                        None => slot.rows.iter().collect(),
                        Some(month) => {
                            let lead = format!("{month}\u{1}");
                            slot.index
                                .iter()
                                .filter(|(key, _)| key.starts_with(&lead))
                                .map(|(_, &at)| &slot.rows[at])
                                .collect()
                        }
                    };
                    rows.sort_by_cached_key(|row| {
                        let metric = if by_seconds(kind) {
                            row.seconds.unwrap_or(0)
                        } else {
                            row.count
                        };
                        (
                            Reverse(metric),
                            normalize(&row.name),
                            row.name.clone(),
                            row.id.clone().unwrap_or_default(),
                        )
                    });
                    let list = rows
                        .into_iter()
                        .take(limit)
                        .map(|row| {
                            let seconds = (kind == TASKS || kind == PROJECTS)
                                .then(|| json!(row.seconds.unwrap_or(0) as f64 / 1000.0));
                            Self::row_json(kind, row, seconds)
                        })
                        .collect();
                    result.insert((*name).to_owned(), Value::Array(list));
                }
            }
            Store::Sql(sql) => {
                // the SQL path reads back what the pages folded in
                sql.flush(c)?;
                for &kind in kinds {
                    let name = &ALL_RANKS[kind];
                    let metric = if by_seconds(kind) {
                        "COALESCE(seconds, 0)"
                    } else {
                        "count"
                    };
                    let mut values =
                        vec![Sql::Text(sql.job.clone()), Sql::Text((*name).to_owned())];
                    let range = match month {
                        Some(month) => {
                            values.push(Sql::Text(format!("{month}\u{1}")));
                            values.push(Sql::Text(format!("{month}\u{2}")));
                            "AND key >= ? AND key < ? "
                        }
                        None => "",
                    };
                    values.push(Sql::Integer(limit as i64));
                    let rows = c.all(
                        &format!(
                            "SELECT name, count, seconds, estimated, item_id, image_at, image_event FROM summary_groups \
                             WHERE job_id = ? AND kind = ? {range}\
                             ORDER BY {metric} DESC, name_key, name, COALESCE(item_id, ''), key LIMIT ?"
                        ),
                        params_from_iter(values),
                        |r| {
                            Ok(GroupRow {
                                name: r.get(0)?,
                                count: r.get(1)?,
                                seconds: r.get(2)?,
                                estimated: r.get(3)?,
                                id: r.get(4)?,
                                image: match (r.get(5)?, r.get(6)?) {
                                    (Some(at), Some(event)) => Some((at, event)),
                                    _ => None,
                                },
                            })
                        },
                    )?;
                    let list = rows
                        .iter()
                        .map(|row| {
                            let seconds = (kind == TASKS || kind == PROJECTS)
                                .then_some(row.seconds)
                                .flatten()
                                .map(|ms| json!(ms as f64 / 1000.0));
                            // seconds None stays null for the rest.
                            Self::row_json(kind, row, seconds)
                        })
                        .collect();
                    result.insert((*name).to_owned(), Value::Array(list));
                }
            }
        }
        Ok(Value::Object(result))
    }
}

// ---- names of an event -------------------------------------------------------------------------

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

struct Name {
    kind: usize,
    text: Option<String>,
    identity: Option<(String, String)>,
    /// `movies`/`shows` only: the title's TMDB id in [`tmdb_item`] form, when the event knows it.
    item: Option<String>,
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
fn has_tmdb(kind: usize) -> bool {
    matches!(kind, MOVIES | SHOWS)
}

/// Folds `new` into the stored item id of a group: movies/shows keep the smallest TMDB id seen
/// (a title can have several ids only through bad data; the choice stays deterministic), the
/// other kinds keep the first.
fn merge_item(kind: usize, current: &mut Option<String>, new: Option<&str>) {
    let Some(new) = new else { return };
    match current {
        None => *current = Some(new.to_owned()),
        Some(old) if has_tmdb(kind) && new < old.as_str() => *current = Some(new.to_owned()),
        Some(_) => {}
    }
}

fn names(event: &Event) -> Vec<Name> {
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
fn group_key(name: Option<&str>, identity: Option<String>) -> Result<Option<(&str, String)>> {
    let Some(name) = name.filter(|n| !py_strip(n).is_empty()) else {
        return Ok(None);
    };
    let key = match identity {
        Some(identity) => identity,
        None => json_text(&Value::String(normalize(name)))?,
    };
    Ok(Some((name, key)))
}

/// The reference `_group`: blank or non-text names never form a group.
#[allow(clippy::too_many_arguments)]
fn group_name(
    groups: &mut Groups,
    kind: usize,
    name: Option<&str>,
    identity: Option<String>,
    count: i64,
    seconds: Option<i64>,
    estimated: i64,
    id: Option<&str>,
    image: Option<(&str, &str)>,
) -> Result<()> {
    let Some((name, key)) = group_key(name, identity)? else {
        return Ok(());
    };
    groups.add(kind, key, name, count, seconds, estimated, id, image)
}

/// K19: the same group as [`group_name`], kept apart per local month `YYYY-MM`. The month leads
/// the key (`\u{1}` never occurs in the JSON text of a key), so one month is one key range.
#[allow(clippy::too_many_arguments)]
fn group_month(
    groups: &mut Groups,
    month: &str,
    kind: usize,
    name: Option<&str>,
    identity: Option<String>,
    count: i64,
    seconds: Option<i64>,
    estimated: i64,
    id: Option<&str>,
    image: Option<(&str, &str)>,
) -> Result<()> {
    let Some((name, key)) = group_key(name, identity)? else {
        return Ok(());
    };
    groups.add(
        kind,
        format!("{month}\u{1}{key}"),
        name,
        count,
        seconds,
        estimated,
        id,
        image,
    )
}

fn pair_key(identity: &(String, String)) -> Result<String> {
    Ok(json_text(&json!([identity.0, identity.1]))?)
}

// ---- events ------------------------------------------------------------------------------------

/// The reference `_effective`: the instant an event is counted at (`None` = not counted).
fn effective(event: &Event, zone: &Zone) -> Option<Utc> {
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

/// K52: the genres the media job cached for the targets of `batch` (`media_cache.metadata_json`
/// of a `ready` answer; the genres of an unfinished or missing answer are simply absent).
fn cached_genres(c: &Conn<'_>, batch: &[(Event, String)]) -> Result<HashMap<String, Vec<String>>> {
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

/// K33: the cached track length of every listen in `batch` that carries no duration of its own
/// (never a duration the source reported; a track without a known length is simply absent).
fn length_estimates(c: &Conn<'_>, batch: &[(Event, String)]) -> Result<HashMap<String, i64>> {
    let keys: Vec<String> = batch
        .iter()
        .filter(|(event, _)| event.duration_s.is_none())
        .filter_map(|(event, _)| track_length::event_key(event))
        .collect();
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    track_length::lengths(c, &keys)
}

/// `estimate`: the track length (seconds) of a listen without a reported duration. It is
/// counted from the scrobbled start like a reported span and flagged `estimated`.
fn add_event(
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
        || (event.source == Source::Steam
            && event.meta.get("estimated") == Some(&Value::Bool(true)));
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
    let kind = type_index(event.event_type);
    let total = &mut state.totals[kind];
    total.count += i64::from(counted);
    total.estimated += i64::from(counted && estimated);
    if let Some(seconds) = duration {
        total.duration = Some(total.duration.unwrap_or(0) + seconds);
        total.known += 1;
    }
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
        let split = &mut state.watch_split[part];
        split.count += i64::from(counted);
        split.estimated += i64::from(counted && estimated);
        if let Some(seconds) = duration {
            split.duration = Some(split.duration.unwrap_or(0) + seconds);
            split.known += 1;
        }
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
                    group_month(
                        groups,
                        month,
                        name.kind,
                        name.text.as_deref(),
                        identity.clone(),
                        *count,
                        *seconds,
                        i64::from(*count > 0 && estimated),
                        item,
                        image.filter(|_| *count > 0),
                    )?;
                }
                continue;
            }
            group_name(
                groups,
                name.kind,
                name.text.as_deref(),
                identity,
                i64::from(counted),
                duration,
                i64::from(counted && estimated),
                item,
                image,
            )?;
        }
    }
    Ok(())
}

// ---- the steps ---------------------------------------------------------------------------------

enum Stage {
    Events {
        range: usize,
        /// Index into `types` while the stats path reads range 0 one type at a time.
        kind: usize,
        after: Option<(String, String)>,
    },
    /// Wrapped only: the listens before the year, to find the artists heard for the first time.
    History {
        after: Option<(String, String)>,
    },
    Usage {
        after: [String; 4],
    },
    Work {
        after: [String; 2],
    },
    Finish,
}

/// Result of one [`Steps::step`].
pub enum Step {
    /// One page was processed.
    Page,
    /// The summary.
    Done(Value),
}

/// What the finished state machine reports.
enum Plan {
    /// `/v1/summary`: month or year (local calendar of the zone) with its previous period (the original contract).
    Legacy { monthly: bool },
    /// The 7.0.1 stats endpoints.
    Stats(Box<StatsQuery>),
}

pub struct Steps {
    view: View,
    limit: usize,
    device: Option<String>,
    types: Vec<String>,
    current: State,
    /// The comparison period, when asked for.
    previous: Option<State>,
    /// `[lo, hi)`: the span the three event ranges and the usage/work scans cover.
    lo: Utc,
    hi: Utc,
    cur_span: (Utc, Utc),
    prev_span: Option<(Utc, Utc)>,
    plan: Plan,
    /// Rankings collected (and reported, in this order).
    ranks: Vec<usize>,
    wanted: [bool; 14],
    read_usage: bool,
    read_work: bool,
    /// Read the main range one type at a time through `events_type_time`: a narrow section
    /// (music, games, …) must not wade through the rows of every other type.
    per_type: bool,
    groups: Groups,
    stage: Stage,
    rows: usize,
    row_limit: usize,
    /// Display names of devices met by the `devices` ranking.
    devices: HashMap<String, String>,
    /// Calendar of the period boundaries and of day-labelled source data.
    zone: Zone,
    /// Wrapped: group keys of the year's artists that were already heard before the year.
    heard_before: HashSet<String>,
}

impl Steps {
    /// Validates the request (the reference raises on the first `next`; the outcome is the same).
    pub fn new(
        query: &SummaryQuery,
        view: &View,
        groups: Groups,
        row_limit: usize,
    ) -> Result<Self> {
        query.validate()?;
        let monthly = query.month.is_some();
        let zone = &query.zone;
        let cur_span = period(zone, query.year, query.month);
        let prev_span = match query.month {
            None => period(zone, query.year - 1, None),
            Some(month) => period(
                zone,
                query.year - i64::from(month == 1),
                Some((month - 2).rem_euclid(12) + 1),
            ),
        };
        let mut types: Vec<String> = view.event_types.iter().cloned().collect();
        if view.id == "public" {
            types.retain(|t| t != "achievement");
        }
        let grain = if monthly { Grain::Day } else { Grain::Month };
        let mut wanted = [false; 14];
        wanted[..RANKS.len()].fill(true);
        Ok(Self {
            view: view.clone(),
            limit: query.limit as usize,
            device: query.device_id.clone(),
            types,
            current: State::new(cur_span.0, cur_span.1, grain, zone),
            previous: Some(State::new(prev_span.0, prev_span.1, grain, zone)),
            lo: prev_span.0,
            hi: cur_span.1,
            prev_span: Some(prev_span),
            cur_span,
            plan: Plan::Legacy { monthly },
            ranks: (0..RANKS.len()).collect(),
            wanted,
            read_usage: true,
            read_work: view.event_types.contains("work"),
            per_type: false,
            groups,
            stage: Stage::Events {
                range: 0,
                kind: 0,
                after: None,
            },
            rows: 0,
            row_limit,
            devices: HashMap::new(),
            zone: query.zone.clone(),
            heard_before: HashSet::new(),
        })
    }

    /// A 7.0.1 stats request: the same machine, narrowed to the section's data. What the view
    /// does not allow is never read: event types are intersected with the view's *before* SQL,
    /// and the `devices` ranking exists only for views that show device names.
    pub fn stats(
        query: &StatsQuery,
        view: &View,
        groups: Groups,
        row_limit: usize,
    ) -> Result<Self> {
        query.validate()?;
        let section = query.section;
        let mut types: Vec<String> = view.event_types.iter().cloned().collect();
        types.retain(|t| t != "work");
        if view.id == "public" {
            types.retain(|t| t != "achievement");
        }
        if let Some(only) = section.event_types() {
            types.retain(|t| only.contains(&t.as_str()));
        }
        let mut ranks = section.ranks();
        ranks.retain(|&kind| kind != DEVICES || view.show_device_names);
        let mut wanted = [false; 14];
        for &kind in &ranks {
            wanted[kind] = true;
        }
        let cur_span = (query.period.start, query.period.end);
        let prev_span = query.previous.as_ref().map(|p| (p.start, p.end));
        let mut current = State::new(cur_span.0, cur_span.1, query.grain, &query.period.zone);
        if let Section::WrappedPart(part, _) = section {
            current.monthly = part == WrappedPart::Monthly;
            if matches!(part, WrappedPart::DayParts | WrappedPart::Genres) {
                current.extras = Some(Box::new(Extras::new(part, query.period.zone.clone())));
            }
        }
        Ok(Self {
            view: view.clone(),
            limit: query.limit as usize,
            device: query.device_id.clone(),
            types,
            current,
            previous: prev_span.map(|(a, b)| State::new(a, b, query.grain, &query.period.zone)),
            lo: prev_span.map_or(cur_span.0, |p| p.0),
            hi: cur_span.1,
            prev_span,
            cur_span,
            plan: Plan::Stats(Box::new(query.clone())),
            ranks,
            wanted,
            // a wrapped year shows app time only: a view without it never has its rows read
            read_usage: section.reads_usage()
                && (!section.is_wrapped() || view.usage_kinds.contains("app")),
            read_work: section.reads_work() && view.event_types.contains("work"),
            per_type: section.event_types().is_some(),
            groups,
            stage: Stage::Events {
                range: 0,
                kind: 0,
                after: None,
            },
            rows: 0,
            row_limit,
            devices: HashMap::new(),
            zone: query.period.zone.clone(),
            heard_before: HashSet::new(),
        })
    }

    /// Pages processed so far are folded into `summary_groups` at the end of each step.
    pub fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
        self.groups.flush(c)
    }

    fn charge(&mut self, batch: usize) -> Result<()> {
        self.rows += batch;
        if self.rows > self.row_limit {
            return Err(Error::QueryBudget);
        }
        Ok(())
    }

    /// Work between two `yield`s of the reference's `summary_steps`.
    pub fn step(&mut self, c: &Conn<'_>, policy: &dyn ViewPolicy) -> Result<Step> {
        loop {
            match &self.stage {
                Stage::Events { range, kind, after } => {
                    if self.types.is_empty() {
                        self.stage = self.after_events();
                        continue;
                    }
                    let (range, kind, after) = (*range, *kind, after.clone());
                    let batch = self.event_batch(c, range, kind, after.as_ref())?;
                    self.charge(batch.len())?;
                    let full = batch.len() >= CHUNK;
                    let last = batch
                        .last()
                        .map(|(event, key)| (key.clone(), event.id.clone()));
                    let images = matches!(self.plan, Plan::Stats(_));
                    let lengths = length_estimates(c, &batch)?;
                    if let Some(extras) = self
                        .current
                        .extras
                        .as_mut()
                        .filter(|e| e.part == WrappedPart::Genres)
                    {
                        extras.cached = cached_genres(c, &batch)?;
                    }
                    for (event, _) in &batch {
                        if !policy.event_allowed(&self.view, event) {
                            continue;
                        }
                        let Some(at) = effective(event, &self.zone) else {
                            continue;
                        };
                        let ended = event.ended_at()?;
                        let estimate = track_length::event_key(event)
                            .filter(|_| event.duration_s.is_none())
                            .and_then(|key| lengths.get(&key).copied());
                        let groups =
                            (!self.ranks.is_empty()).then_some((&mut self.groups, &self.wanted));
                        add_event(
                            &mut self.current,
                            event,
                            ended,
                            estimate,
                            at,
                            groups,
                            images,
                        )?;
                        if let Some(previous) = &mut self.previous {
                            add_event(previous, event, ended, estimate, at, None, false)?;
                        }
                    }
                    self.stage = if full {
                        Stage::Events {
                            range,
                            kind,
                            after: last,
                        }
                    } else if range == 0 && self.per_type && kind + 1 < self.types.len() {
                        Stage::Events {
                            range,
                            kind: kind + 1,
                            after: None,
                        }
                    } else if range < 2 {
                        Stage::Events {
                            range: range + 1,
                            kind: 0,
                            after: None,
                        }
                    } else {
                        self.after_events()
                    };
                    self.groups.flush(c)?;
                    return Ok(Step::Page);
                }
                Stage::History { after } => {
                    let after = after.clone();
                    let batch = self.history_batch(c, after.as_ref())?;
                    self.charge(batch.len())?;
                    for (event, _) in &batch {
                        if !policy.event_allowed(&self.view, event) {
                            continue;
                        }
                        for name in names(event) {
                            if name.kind != ARTISTS {
                                continue;
                            }
                            let Some((_, key)) = group_key(name.text.as_deref(), None)? else {
                                continue;
                            };
                            if !self.heard_before.contains(&key)
                                && self.groups.counted(c, ARTISTS, &key)?
                            {
                                self.heard_before.insert(key);
                            }
                        }
                    }
                    self.stage = if batch.len() >= CHUNK {
                        let (event, key) = batch.last().expect("non-empty");
                        Stage::History {
                            after: Some((key.clone(), event.id.clone())),
                        }
                    } else {
                        Stage::Usage {
                            after: Default::default(),
                        }
                    };
                    return Ok(Step::Page);
                }
                Stage::Usage { after } => {
                    if !self.read_usage {
                        self.stage = self.after_usage();
                        continue;
                    }
                    let after = after.clone();
                    let batch = self.usage_batch(c, &after)?;
                    self.charge(batch.len())?;
                    for (hour, kind, _key, device, name, seconds) in &batch {
                        if !policy.usage_allowed(&self.view, kind, name) {
                            continue;
                        }
                        let at = Utc::parse(hour)?;
                        let slot = match kind.as_str() {
                            "app" => 0,
                            "domain" => 1,
                            _ => continue,
                        };
                        let states = std::iter::once(&mut self.current)
                            .chain(self.previous.as_mut())
                            .enumerate();
                        for (index, state) in states {
                            if !state.contains(at) {
                                continue;
                            }
                            state.usage[slot] += seconds;
                            let monthly = state.monthly;
                            let mut month = None;
                            if let Some(bucket) = state.bucket_at(at) {
                                if slot == 0 {
                                    bucket.app += seconds;
                                } else {
                                    bucket.domain += seconds;
                                }
                                if monthly {
                                    month = bucket.date.get(..7).map(str::to_owned);
                                }
                            }
                            if let (0, Some(extras)) = (slot, state.extras.as_mut()) {
                                if extras.part == WrappedPart::DayParts {
                                    extras.app_parts[part_of_day(extras.zone.local(at).3)] +=
                                        seconds;
                                }
                            }
                            let ranking = if slot == 0 { APPS } else { DOMAINS };
                            if index == 0 && self.wanted[ranking] {
                                match &month {
                                    Some(month) => group_month(
                                        &mut self.groups,
                                        month,
                                        ranking,
                                        Some(name),
                                        None,
                                        1,
                                        Some(*seconds),
                                        0,
                                        None,
                                        None,
                                    )?,
                                    None => group_name(
                                        &mut self.groups,
                                        ranking,
                                        Some(name),
                                        None,
                                        1,
                                        Some(*seconds),
                                        0,
                                        None,
                                        None,
                                    )?,
                                }
                            }
                            // per-device app time (never summed with domains): rows of the
                            // `devices` ranking exist only when the view shows device names
                            if index == 0 && slot == 0 && self.wanted[DEVICES] {
                                let label = device_label(&mut self.devices, c, device)?;
                                group_name(
                                    &mut self.groups,
                                    DEVICES,
                                    Some(&label),
                                    Some(json_text(&Value::String(device.clone()))?),
                                    1,
                                    Some(*seconds),
                                    0,
                                    Some(device),
                                    None,
                                )?;
                            }
                        }
                    }
                    self.stage = if batch.len() >= CHUNK {
                        let last = batch.last().expect("non-empty");
                        Stage::Usage {
                            after: [
                                last.0.clone(),
                                last.1.clone(),
                                last.2.clone(),
                                last.3.clone(),
                            ],
                        }
                    } else {
                        self.after_usage()
                    };
                    self.groups.flush(c)?;
                    return Ok(Step::Page);
                }
                Stage::Work { after } => {
                    if !self.read_work {
                        self.stage = Stage::Finish;
                        continue;
                    }
                    let after = after.clone();
                    let batch = self.work_batch(c, &after)?;
                    self.charge(batch.len())?;
                    for (day, _key, raw) in &batch {
                        let value: Value = serde_json::from_str(raw)?;
                        let item = ProductivityDay::from_value(&value)?;
                        if !policy.productivity_allowed(&self.view, &item.to_value()) {
                            continue;
                        }
                        let days = valid_day(day)?;
                        let at = self.zone.day_start_days(days).ok_or(Error::Invalid)?;
                        let states = std::iter::once(&mut self.current)
                            .chain(self.previous.as_mut())
                            .enumerate();
                        for (index, state) in states {
                            if !state.contains(at) {
                                continue;
                            }
                            let total = &mut state.totals[6];
                            total.count += 1;
                            total.known += 1;
                            state.work_ms += item.spent_ms;
                            if let Some(bucket) = state.bucket_at(at) {
                                bucket.counts[6] += 1;
                                bucket.work_ms += item.spent_ms;
                            }
                            if index == 0 && (self.wanted[TASKS] || self.wanted[PROJECTS]) {
                                for (kind, identity, title) in [
                                    (
                                        TASKS,
                                        Some(item.task_id.as_str()),
                                        Some(item.title.as_str()),
                                    ),
                                    (
                                        PROJECTS,
                                        item.project_id.as_deref(),
                                        item.project_title.as_deref(),
                                    ),
                                ] {
                                    let Some(identity) = identity else { continue };
                                    if !self.wanted[kind] {
                                        continue;
                                    }
                                    let name = title.filter(|t| !t.is_empty()).unwrap_or(identity);
                                    group_name(
                                        &mut self.groups,
                                        kind,
                                        Some(name),
                                        Some(json_text(&Value::String(identity.to_owned()))?),
                                        1,
                                        Some(item.spent_ms),
                                        0,
                                        Some(identity),
                                        None,
                                    )?;
                                }
                            }
                        }
                    }
                    self.stage = if batch.len() >= CHUNK {
                        let last = batch.last().expect("non-empty");
                        Stage::Work {
                            after: [last.0.clone(), last.1.clone()],
                        }
                    } else {
                        Stage::Finish
                    };
                    self.groups.flush(c)?;
                    return Ok(Step::Page);
                }
                Stage::Finish => {
                    if let Some(through) = self.wrapped() {
                        return Ok(Step::Done(self.finish_wrapped(c, through)?));
                    }
                    if let Some((part, through)) = self.wrapped_part() {
                        return Ok(Step::Done(self.finish_wrapped_part(c, part, through)?));
                    }
                    let rankings = self.groups.rankings(c, self.limit, &self.ranks)?;
                    return Ok(Step::Done(self.finish(rankings)));
                }
            }
        }
    }

    /// `Some(through)` when this job is a wrapped year.
    fn wrapped(&self) -> Option<Option<Utc>> {
        match &self.plan {
            Plan::Stats(query) => match query.section {
                Section::Wrapped(through) => Some(through),
                _ => None,
            },
            Plan::Legacy { .. } => None,
        }
    }

    /// `Some((part, through))` when this job is a K19 part of a wrapped year.
    fn wrapped_part(&self) -> Option<(WrappedPart, Option<Utc>)> {
        match &self.plan {
            Plan::Stats(query) => match query.section {
                Section::WrappedPart(part, through) => Some((part, through)),
                _ => None,
            },
            Plan::Legacy { .. } => None,
        }
    }

    /// The stage after the events of the period: wrapped looks back at the earlier listens.
    fn after_events(&self) -> Stage {
        if self.wrapped().is_some() && self.types.iter().any(|t| t == "listen") {
            Stage::History { after: None }
        } else {
            Stage::Usage {
                after: Default::default(),
            }
        }
    }

    /// The stage after the usage scan.
    fn after_usage(&self) -> Stage {
        if self.read_work {
            Stage::Work {
                after: Default::default(),
            }
        } else {
            Stage::Finish
        }
    }

    /// The result document of the request (the summaries' original shape for `/v1/summary`).
    fn finish(&self, rankings: Value) -> Value {
        const ALL: [bool; 7] = [true; 7];
        let query = match &self.plan {
            Plan::Legacy { monthly } => {
                let previous = self.previous.as_ref().expect("legacy compares");
                let span = self.prev_span.expect("legacy compares");
                return json!({
                    "period": describe(&self.zone, self.cur_span.0, self.cur_span.1, *monthly),
                    "totals": self.current.totals_json(&ALL),
                    "usage": self.current.usage_json(),
                    "rankings": rankings,
                    "series": self.current.series_json(),
                    "comparison": {
                        "period": describe(&self.zone, span.0, span.1, *monthly),
                        "totals": previous.totals_json(&ALL),
                        "usage": previous.usage_json(),
                    },
                });
            }
            Plan::Stats(query) => query,
        };
        let section = query.section;
        if section.is_wrapped() {
            return Value::Null;
        }
        let out = section.out_types();
        let usage = section.reads_usage() && !matches!(section, Section::Top(_));
        let period = stats_period(&query.period, query.grain);
        let comparison = query
            .previous
            .as_ref()
            .zip(self.previous.as_ref())
            .map(|(period, state)| {
                let mut map = Map::new();
                map.insert("period".into(), stats_period(period, query.grain));
                if out.iter().any(|&on| on) {
                    map.insert("totals".into(), state.totals_json(&out));
                }
                if usage {
                    map.insert("usage".into(), state.usage_json());
                }
                Value::Object(map)
            })
            .unwrap_or(Value::Null);
        match section {
            Section::Summary => json!({
                "period": period,
                "totals": self.current.totals_json(&ALL),
                "usage": self.current.usage_json(),
                "rankings": rankings,
                "series": self.current.series_stats(&ALL, true),
                "comparison": comparison,
            }),
            Section::Series => json!({
                "period": period,
                "series": self.current.series_stats(&ALL, true),
            }),
            Section::Top(kind) => {
                let (unit, value) = self.top_total(kind);
                json!({
                    "kind": ALL_RANKS[kind],
                    "period": period,
                    "limit": query.limit,
                    "total": {"unit": unit, "value": value},
                    "items": rankings.get(ALL_RANKS[kind]).cloned().unwrap_or(Value::Null),
                })
            }
            _ => {
                let mut map = Map::new();
                map.insert("section".into(), json!(section.name()));
                map.insert("period".into(), period);
                if out.iter().any(|&on| on) {
                    map.insert("totals".into(), self.current.totals_json(&out));
                }
                if usage {
                    map.insert("usage".into(), self.current.usage_json());
                }
                map.insert("rankings".into(), rankings);
                map.insert("series".into(), self.current.series_stats(&out, usage));
                map.insert("comparison".into(), comparison);
                Value::Object(map)
            }
        }
    }

    /// `(unit, value)` of everything a top ranking is a share of: the count of the underlying
    /// event type, or the seconds of the underlying usage/play/work time.
    fn top_total(&self, kind: usize) -> (&'static str, Value) {
        let state = &self.current;
        match kind {
            TRACKS | ARTISTS | ALBUMS => ("count", json!(state.totals[0].count)),
            MOVIES | SHOWS | EPISODES => ("count", json!(state.totals[1].count)),
            BOOKS => ("count", json!(state.totals[2].count)),
            ACHIEVEMENTS => ("count", json!(state.totals[4].count)),
            GAMES => ("seconds", json!(state.totals[3].duration)),
            APPS | DEVICES => ("seconds", json!(state.usage[0])),
            DOMAINS => ("seconds", json!(state.usage[1])),
            _ => ("seconds", json!(state.work_ms as f64 / 1000.0)),
        }
    }

    /// Three disjoint indexed ranges; never decode unrelated history. Each keyset follows
    /// its index. The Hardcover expression index finds corrected dates even when the
    /// retained timeline anchor is outside both periods.
    fn event_batch(
        &self,
        c: &Conn<'_>,
        range: usize,
        kind: usize,
        after: Option<&(String, String)>,
    ) -> Result<Vec<(Event, String)>> {
        let (lo, hi) = (self.lo, self.hi);
        let single = range == 0 && self.per_type;
        let ordinary = "NOT (source = 'hardcover' AND type = 'read')";
        let finished = "json_extract(meta_json, '$.source_finished_at')";
        let text = |s: String| Sql::Text(s);
        // A continuation resumes at the previous page's last key: it *replaces* the period
        // start as the one lower bound of the index range. With the period start kept and the
        // key only as a row-value filter SQLite seeks to the period start on every page and
        // skips everything before the key, which makes a long scan quadratic.
        let resume = after.map(|(value, _)| value.clone());
        let (column, index, clause, mut values): (&str, &str, String, Vec<Sql>) = match range {
            0 => (
                "started_at",
                if single {
                    "events_type_time"
                } else {
                    "events_time"
                },
                format!("started_at >= ? AND started_at < ? AND {ordinary}"),
                vec![
                    text(resume.clone().unwrap_or_else(|| lo.timestamp())),
                    text(hi.timestamp()),
                ],
            ),
            1 => (
                "ended_at",
                "events_span_end",
                format!(
                    "ended_at {} ? AND started_at < ? AND {ordinary}",
                    if resume.is_some() { ">=" } else { ">" }
                ),
                vec![
                    text(resume.clone().unwrap_or_else(|| lo.timestamp())),
                    text(lo.timestamp()),
                ],
            ),
            _ => (
                finished,
                "events_book_finished",
                format!(
                    "source = 'hardcover' AND type = 'read' AND {finished} >= ? AND {finished} < ?"
                ),
                vec![
                    text(resume.clone().unwrap_or_else(|| self.zone.date_text(lo))),
                    text(self.zone.date_text(hi)),
                ],
            ),
        };
        let type_clause = if single {
            values.push(text(self.types[kind].clone()));
            " AND type = ?".to_owned()
        } else {
            values.extend(self.types.iter().cloned().map(Sql::Text));
            format!(" AND type IN ({})", vec!["?"; self.types.len()].join(","))
        };
        let device_clause = if self.device.is_some() {
            " AND device_id = ?"
        } else {
            ""
        };
        if let Some(device) = &self.device {
            values.push(text(device.clone()));
        }
        // (`events_type_time` has no `id`; the lower bound above lets it seek to the last row.)
        let keyset = match after {
            None => String::new(),
            Some(_) => format!(" AND ({column}, id) > (?, ?)"),
        };
        if let Some((value, id)) = after {
            values.push(text(value.clone()));
            values.push(text(id.clone()));
        }
        values.push(Sql::Integer(CHUNK as i64));
        let sql = format!(
            "SELECT {EVENT_COLUMNS}, {column} FROM events INDEXED BY {index} \
             WHERE {clause}{type_clause}{device_clause}{keyset} ORDER BY {column}, id LIMIT ?"
        );
        let rows = c.all(&sql, params_from_iter(values), |r| {
            let key: String = r.get(11)?;
            Ok((event_from_row(r)?, key))
        })?;
        rows.into_iter()
            .map(|(event, key)| Ok((event?, key)))
            .collect()
    }

    /// Listens before the period, oldest first (`events_type_time`, keyset on `(started_at, id)`).
    fn history_batch(
        &self,
        c: &Conn<'_>,
        after: Option<&(String, String)>,
    ) -> Result<Vec<(Event, String)>> {
        let (from, id) = after.map_or((String::new(), String::new()), Clone::clone);
        let rows = c.all(
            &format!(
                "SELECT {EVENT_COLUMNS}, started_at FROM events INDEXED BY events_type_time \
                 WHERE type = 'listen' AND started_at >= ? AND started_at < ? \
                 AND (started_at, id) > (?, ?) ORDER BY started_at, id LIMIT ?"
            ),
            params![from, self.cur_span.0.timestamp(), from, id, CHUNK as i64],
            |r| {
                let key: String = r.get(11)?;
                Ok((event_from_row(r)?, key))
            },
        )?;
        rows.into_iter()
            .map(|(event, key)| Ok((event?, key)))
            .collect()
    }

    /// The wrapped document (`docs/WRAPPED.md`). A section of an event type the view does not
    /// allow is `null`; every number comes from the state the pages above already built.
    fn finish_wrapped(&mut self, c: &Conn<'_>, through: Option<Utc>) -> Result<Value> {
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
        Ok(json!({
            "year": year,
            "period": period,
            "partial": through.is_some(),
            "through": through.map(Utc::json),
            "music": music,
            "watch": watching,
            "books": books,
            "games": games,
            "usage": usage,
        }))
    }

    /// The K19 sub-documents of a wrapped year (`docs/WRAPPED.md`): the same header as the main
    /// document; a section of an event type (or usage kind) the view does not allow is `null`.
    fn finish_wrapped_part(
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
        let mut doc = Map::new();
        doc.insert("year".into(), json!(year));
        doc.insert("period".into(), period);
        doc.insert("partial".into(), json!(through.is_some()));
        doc.insert("through".into(), json!(through.map(Utc::json)));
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

    #[allow(clippy::type_complexity)]
    fn usage_batch(
        &self,
        c: &Conn<'_>,
        after: &[String; 4],
    ) -> Result<Vec<(String, String, String, String, String, i64)>> {
        c.all(
            "SELECT hour, kind, name_key, device_id, name, seconds FROM usage_hours \
             WHERE hour >= ? AND hour < ? AND (? IS NULL OR device_id = ?) \
             AND (hour, kind, name_key, device_id) > (?, ?, ?, ?) \
             ORDER BY hour, kind, name_key, device_id LIMIT ?",
            params![
                // the previous page's last hour is the lower bound (see `event_batch`)
                if after[0].is_empty() {
                    self.lo.timestamp()
                } else {
                    after[0].clone()
                },
                self.hi.timestamp(),
                self.device,
                self.device,
                after[0],
                after[1],
                after[2],
                after[3],
                CHUNK as i64,
            ],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
    }

    fn work_batch(
        &self,
        c: &Conn<'_>,
        after: &[String; 2],
    ) -> Result<Vec<(String, String, String)>> {
        c.all(
            "SELECT json_extract(payload_json, '$.day'), item_key, payload_json \
             FROM source_snapshots WHERE source = 'superproductivity' AND kind = 'workday' \
             AND json_extract(payload_json, '$.day') >= ? \
             AND json_extract(payload_json, '$.day') < ? \
             AND (? IS NULL OR device_id = ?) \
             AND (json_extract(payload_json, '$.day'), item_key) > (?, ?) \
             ORDER BY json_extract(payload_json, '$.day'), item_key LIMIT ?",
            params![
                // the previous page's last day is the lower bound (see `event_batch`)
                if after[0].is_empty() {
                    self.zone.date_text(self.lo)
                } else {
                    after[0].clone()
                },
                self.zone.date_text(self.hi),
                self.device,
                self.device,
                after[0],
                after[1],
                CHUNK as i64,
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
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

/// Synchronous compatibility path with its original whole-request budgets
/// ([`ROW_BUDGET`] rows, [`GROUP_BUDGET`] groups, [`SQL_STEPS`] VM steps).
pub fn summary(
    db: &Database,
    query: &SummaryQuery,
    view: &View,
    policy: &dyn ViewPolicy,
) -> Result<Value> {
    let mut steps = Steps::new(query, view, Groups::memory(), ROW_BUDGET)?;
    db.read(|c| {
        c.read_budget(SQL_STEPS, || loop {
            if let Step::Done(value) = steps.step(c, policy)? {
                return Ok(value);
            }
        })
    })
}
