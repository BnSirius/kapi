//! Bounded page-by-page state machine shared by `/v1/summary`, `/v1/stats/*` and `/v1/wrapped/*`.
use super::groups::{GroupEntry, Groups};
use super::names::{group_key, names};
use super::scan::{device_label, length_estimates};
use super::state::{add_event, effective, State};
use super::wrapped::{cached_genres, Extras};
use super::{
    describe, period, stats_period, SummaryQuery, ACHIEVEMENTS, ALBUMS, ALL_RANKS, APPS, ARTISTS,
    BOOKS, CHUNK, DEVICES, DOMAINS, EPISODES, GAMES, MOVIES, PROJECTS, RANKS, SHOWS, TASKS, TRACKS,
};
use crate::queries::ViewPolicy;
use crate::stats::{Grain, Section, StatsQuery, WrappedPart};
use crate::track_length;
use crate::views::View;
use crate::{Conn, Error, Result};
use kapi_model::{json_text, valid_day, ProductivityDay, Utc, Zone};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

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
pub(super) enum Plan {
    /// `/v1/summary`: month or year (local calendar of the zone) with its previous period (the original contract).
    Legacy { monthly: bool },
    /// The 7.0.1 stats endpoints.
    Stats(Box<StatsQuery>),
}

pub struct Steps {
    pub(super) view: View,
    limit: usize,
    pub(super) device: Option<String>,
    pub(super) types: Vec<String>,
    pub(super) current: State,
    /// The comparison period, when asked for.
    previous: Option<State>,
    /// `[lo, hi)`: the span the event and usage/work scans cover.
    pub(super) lo: Utc,
    pub(super) hi: Utc,
    pub(super) cur_span: (Utc, Utc),
    prev_span: Option<(Utc, Utc)>,
    pub(super) plan: Plan,
    /// Rankings collected (and reported, in this order).
    pub(super) ranks: Vec<usize>,
    wanted: [bool; 14],
    read_usage: bool,
    read_work: bool,
    /// Read the main range one type at a time through `events_type_time`: a narrow section
    /// (music, games, …) must not wade through the rows of every other type.
    pub(super) per_type: bool,
    pub(super) groups: Groups,
    stage: Stage,
    rows: usize,
    row_limit: usize,
    /// Display names of devices met by the `devices` ranking.
    devices: HashMap<String, String>,
    /// Calendar of the period boundaries and of day-labelled source data.
    pub(super) zone: Zone,
    /// Wrapped: group keys of the year's artists that were already heard before the year.
    pub(super) heard_before: HashSet<String>,
}

impl Steps {
    /// Validates the request (the reference raises on the first `next`; the outcome is the same).
    pub(crate) fn new(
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
        let types: Vec<String> = view.visible_event_types().into_iter().collect();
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
        let mut types: Vec<String> = view.visible_event_types().into_iter().collect();
        types.retain(|t| t != "work");
        if let Some(only) = section.event_types() {
            types.retain(|t| only.contains(&t.as_str()));
        }
        let mut ranks = section.ranks();
        ranks.retain(|&kind| kind != DEVICES || view.show_device_names);
        let mut wanted = [false; 14];
        for &kind in &ranks {
            wanted[kind] = true;
        }
        let start = query.period.start;
        let end = match section {
            Section::Wrapped(Some(through)) | Section::WrappedPart(_, Some(through)) => {
                through.clamp(start, query.period.end)
            }
            _ => query.period.end,
        };
        let cur_span = (start, end);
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
    pub(crate) fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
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
                    if self.lo >= self.hi
                        || self.types.is_empty()
                        || (*range == 3 && !self.types.iter().any(|t| t == "listen"))
                    {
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
                    } else if range < 3 {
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
                            let elapsed = state.end.micros_since(at).div_euclid(1_000_000).max(0);
                            let seconds = (*seconds).min(elapsed);
                            if seconds <= 0 {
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
                                extras.app_usage(at, seconds);
                            }
                            let ranking = if slot == 0 { APPS } else { DOMAINS };
                            if index == 0 && self.wanted[ranking] {
                                self.groups.record(GroupEntry {
                                    kind: ranking,
                                    month: month.as_deref(),
                                    name: Some(name),
                                    identity: None,
                                    count: 1,
                                    seconds: Some(seconds),
                                    estimated: 0,
                                    id: None,
                                    image: None,
                                })?;
                            }
                            // per-device app time (never summed with domains): rows of the
                            // `devices` ranking exist only when the view shows device names
                            if index == 0 && slot == 0 && self.wanted[DEVICES] {
                                let label = device_label(&mut self.devices, c, device)?;
                                self.groups.record(GroupEntry {
                                    kind: DEVICES,
                                    month: None,
                                    name: Some(&label),
                                    identity: Some(json_text(&Value::String(device.clone()))?),
                                    count: 1,
                                    seconds: Some(seconds),
                                    estimated: 0,
                                    id: Some(device),
                                    image: None,
                                })?;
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
                                    self.groups.record(GroupEntry {
                                        kind,
                                        month: None,
                                        name: Some(name),
                                        identity: Some(json_text(&Value::String(
                                            identity.to_owned(),
                                        ))?),
                                        count: 1,
                                        seconds: Some(item.spent_ms),
                                        estimated: 0,
                                        id: Some(identity),
                                        image: None,
                                    })?;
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
        if self.cur_span.0 < self.cur_span.1
            && self.wrapped().is_some()
            && self.types.iter().any(|t| t == "listen")
        {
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
                map.insert("partial".into(), json!(period.is_partial_of(&query.period)));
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
}
