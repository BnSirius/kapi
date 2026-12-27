//! Bounded, privacy-filtered UTC period summaries.
//!
//! The reference's `summary_steps` is a generator that `yield`s after every bounded page. Here it is
//! the explicit state machine [`Steps`]: one [`Steps::step`] call performs exactly the work
//! between two `yield`s, so the number of pages (and therefore the 202/200 cadence of the
//! 4.1 jobs) is identical. Aggregation is shared by the two group stores:
//!
//! * [`Groups::memory`] — the synchronous compatibility path ([`summary`]): groups in RAM,
//!   `GROUP_BUDGET` distinct groups at most;
//! * `Groups::sql` — the 4.1 job path: groups are folded into the encrypted
//!   `summary_groups` table page by page (see `summary_jobs.rs`).
//!
//! Filtering is delegated to a [`ViewPolicy`] (R3, `kapi-views`) for every event, usage row
//! and workday exactly like the reference's `event_allowed`/`usage_allowed`/`productivity_allowed`;
//! the hidden rows are never aggregated, so no total, series bucket or ranking can leak them.
mod groups;
mod names;
mod scan;
mod state;
mod steps;
mod wrapped;

pub(crate) use groups::GroupLimits;
pub use groups::Groups;
pub use steps::{Step, Steps};

use crate::device::validate_filter;
use crate::queries::ViewPolicy;
use crate::stats::Grain;
use crate::views::View;
use crate::{Database, Error, Result};
use kapi_model::{EventType, Utc, Zone};
use serde_json::{json, Value};

pub const ROW_BUDGET: usize = 100_000;
pub const GROUP_BUDGET: usize = 20_000;
pub const SQL_STEPS: i64 = 10_000_000;
pub const CHUNK: usize = 256;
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

/// Index into the per-type arrays (`TYPE_KEYS`).
pub(super) fn type_index(kind: EventType) -> Option<usize> {
    match kind {
        EventType::Listen => Some(0),
        EventType::Watch => Some(1),
        EventType::Read => Some(2),
        EventType::Game => Some(3),
        EventType::Achievement => Some(4),
        EventType::Rating => Some(5),
        EventType::Work => Some(6),
        EventType::Custom => None,
    }
}

pub(super) const TYPE_KEYS: [&str; 7] = [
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
pub(super) fn period(zone: &Zone, year: i64, month: Option<i64>) -> (Utc, Utc) {
    let start = midnight(zone, year, month.unwrap_or(1));
    let end = match month {
        Some(m) if m != 12 => midnight(zone, year, m + 1),
        _ => midnight(zone, year + 1, 1),
    };
    (start, end)
}

pub(super) fn describe(zone: &Zone, start: Utc, end: Utc, monthly: bool) -> Value {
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
pub(super) fn stats_period(period: &crate::stats::Period, grain: Grain) -> Value {
    json!({
        "kind": period.kind.name(),
        "key": period.key,
        "timezone": period.zone.name(),
        "start": period.start.json(),
        "end": period.end.json(),
        "bucket": grain.name(),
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
