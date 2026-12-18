//! 7.0.1 statistics: the request model of the `/v1/stats/*` endpoints (period parsing, ISO
//! weeks, sections, validation). The aggregation itself is the [`crate::summaries::Steps`]
//! state machine of the 4.1 summaries (same privacy filter, same bounded pages, same jobs);
//! a [`StatsQuery`] only describes *which* part of it runs and over which instants.
//!
//! Calendar rules are the summaries' rules, evaluated in the request's [`Zone`] (P.4: the
//! vault's IANA time zone, default UTC): local days (23/24/25 hours across DST), ranges
//! start-inclusive and end-exclusive, ISO-8601 weeks (Monday start). Super Productivity
//! workdays keep their own source day label. Nothing here reads the database.
use crate::device::validate_filter;
use crate::summaries::{
    ACHIEVEMENTS, ALBUMS, APPS, ARTISTS, BOOKS, DEVICES, DOMAINS, EPISODES, GAMES, MOVIES,
    PROJECTS, SHOWS, TASKS, TRACKS,
};
use crate::{Error, Result};
use kapi_model::{valid_day, Utc, Zone};

pub(crate) const DAY_MICROS: i64 = 86_400_000_000;
/// Series never have more buckets than this (the answer must fit the job result limit).
pub(crate) const MAX_BUCKETS: usize = 400;
/// Highest `limit` of one ranking; the combined `summary` keeps the 20 of `/v1/summary`.
pub(crate) const MAX_LIMIT: i64 = 100;
pub(crate) const MAX_SUMMARY_LIMIT: i64 = 20;

fn bad(message: &str) -> Error {
    Error::Value(message.to_owned())
}

/// Bucket width of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grain {
    /// No buckets at all (rankings over arbitrarily long ranges).
    None,
    Hour,
    Day,
    Week,
    Month,
}

impl Grain {
    /// `hour`, `day`, `week`, `month` as the `bucket` query parameter of `/v1/stats/series`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "hour" => Some(Self::Hour),
            "day" => Some(Self::Day),
            "week" => Some(Self::Week),
            "month" => Some(Self::Month),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Hour => Some("hour"),
            Self::Day => Some("day"),
            Self::Week => Some("week"),
            Self::Month => Some("month"),
        }
    }

    /// Start of the bucket after the one starting at `at`.
    pub(crate) fn next(self, at: Utc, zone: &Zone) -> Utc {
        let step = |micros: i64| at.checked_add_micros(micros).expect("bounded range");
        // Calendar steps move the *local* date: a bucket may be 23 or 25 hours long.
        let days_later = |days: i64| {
            zone.day_start_days(zone.local_days(at) + days)
                .expect("bounded range")
        };
        match self {
            Self::None => unreachable!("no buckets"),
            Self::Hour => step(3_600_000_000),
            Self::Day => days_later(1),
            Self::Week => days_later(7),
            Self::Month => {
                let (year, month, ..) = zone.local(at);
                if month == 12 {
                    midnight(zone, year + 1, 1, 1)
                } else {
                    midnight(zone, year, month + 1, 1)
                }
            }
        }
    }

    /// Does `at` sit on a bucket boundary of this grain?
    fn aligned(self, at: Utc, zone: &Zone) -> bool {
        let days = zone.local_days(at);
        let midnight = zone.day_start_days(days) == Some(at);
        match self {
            Self::None | Self::Hour => true,
            Self::Day => midnight,
            Self::Week => midnight && weekday(days) == 0,
            Self::Month => midnight && zone.local(at).2 == 1,
        }
    }

    /// Stable bucket label: `2026-11-19T13`, `2026-11-19`, `2026-W47`, `2026-11`.
    pub(crate) fn key(self, at: Utc, zone: &Zone) -> String {
        let (year, month, day, hour, ..) = zone.local(at);
        match self {
            Self::None => String::new(),
            Self::Hour => format!("{year:04}-{month:02}-{day:02}T{hour:02}"),
            Self::Day => format!("{year:04}-{month:02}-{day:02}"),
            Self::Week => {
                let (iso_year, week) = iso_week(at, zone);
                format!("{iso_year:04}-W{week:02}")
            }
            Self::Month => format!("{year:04}-{month:02}"),
        }
    }
}

/// Start of the local civil day (years 1969..=9999 are always representable).
fn midnight(zone: &Zone, year: i64, month: i64, day: i64) -> Utc {
    zone.day_start(year, month, day)
        .expect("year within 1969..=9999")
}

/// Monday is 0 (1970-01-01 was a Thursday).
fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// Day number (days since 1970-01-01) of January 1st of `year` (calendar arithmetic only).
fn year_days(year: i64) -> i64 {
    Utc::from_civil(year, 1, 1, 0, 0, 0, 0)
        .expect("year within 1969..=9999")
        .micros()
        .div_euclid(DAY_MICROS)
}

/// Day number of the Monday that starts ISO week 1 of `year` (the week with January 4th).
fn week_one(year: i64) -> i64 {
    let jan4 = year_days(year) + 3;
    jan4 - weekday(jan4)
}

fn weeks_in(year: i64) -> i64 {
    (week_one(year + 1) - week_one(year)) / 7
}

/// `(ISO week-based year, week 1..=53)` of the local day containing `at`.
pub(crate) fn iso_week(at: Utc, zone: &Zone) -> (i64, i64) {
    let days = zone.local_days(at);
    let thursday = days - weekday(days) + 3;
    let year = Utc::from_micros(thursday * DAY_MICROS)
        .expect("in range")
        .civil()
        .0;
    (year, (thursday - year_days(year)) / 7 + 1)
}

/// The kinds of period a `period` parameter can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodKind {
    Day,
    Week,
    Month,
    Year,
    /// An arbitrary `[start, end)` range (not parsed from `period`).
    Range,
}

impl PeriodKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
            Self::Range => "range",
        }
    }

    /// The natural series bucket of a period (`/v1/stats/summary`, `/detail/*`).
    pub fn grain(self) -> Grain {
        match self {
            Self::Day => Grain::Hour,
            Self::Week | Self::Month => Grain::Day,
            Self::Year => Grain::Month,
            Self::Range => Grain::Day,
        }
    }
}

/// One concrete period: ISO key, kind and its `[start, end)` instants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub kind: PeriodKind,
    /// `2026`, `2026-11`, `2026-W47`, `2026-11-19`; `None` for ranges.
    pub key: Option<String>,
    pub start: Utc,
    pub end: Utc,
    /// The calendar the boundaries were computed in (`period.timezone` of the answer).
    pub zone: Zone,
}

fn digits(text: &str) -> Option<i64> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.bytes().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
}

const FIRST_YEAR: i64 = 1970;
const LAST_YEAR: i64 = 9998;

fn period_error() -> Error {
    bad("Geçersiz dönem")
}

impl Period {
    /// `2026`, `2026-11`, `2026-W47` or `2026-11-19` (strict, zero-padded). Earliest `1970-01-01`,
    /// latest year 9998; week 1 of 1970 starts before the epoch and is therefore refused.
    pub fn parse(text: &str, zone: &Zone) -> Result<Self> {
        let bytes = text.as_bytes();
        let numeric = |range: std::ops::Range<usize>| -> Result<i64> {
            text.get(range).and_then(digits).ok_or_else(period_error)
        };
        let (kind, start, end) = match bytes.len() {
            4 => {
                let year = numeric(0..4)?;
                if !(FIRST_YEAR..=LAST_YEAR).contains(&year) {
                    return Err(period_error());
                }
                (
                    PeriodKind::Year,
                    year_start(zone, year)?,
                    year_start(zone, year + 1).map_err(|_| period_error())?,
                )
            }
            7 if bytes[4] == b'-' => {
                let (year, month) = (numeric(0..4)?, numeric(5..7)?);
                if !(1..=12).contains(&month) {
                    return Err(period_error());
                }
                let start = month_start(zone, year, month)?;
                (PeriodKind::Month, start, Grain::Month.next(start, zone))
            }
            8 if bytes[4] == b'-' && bytes[5] == b'W' => {
                let (year, week) = (numeric(0..4)?, numeric(6..8)?);
                if !(FIRST_YEAR..=LAST_YEAR).contains(&year)
                    || !(1..=weeks_in(year)).contains(&week)
                {
                    return Err(period_error());
                }
                let days = week_one(year) + (week - 1) * 7;
                if days < year_days(FIRST_YEAR) {
                    return Err(period_error());
                }
                let start = zone.day_start_days(days).ok_or_else(period_error)?;
                (
                    PeriodKind::Week,
                    start,
                    zone.day_start_days(days + 7).ok_or_else(period_error)?,
                )
            }
            10 if bytes[4] == b'-' && bytes[7] == b'-' => {
                let days = valid_day(text).map_err(|_| period_error())?;
                let start = zone.day_start_days(days).ok_or_else(period_error)?;
                if start < year_start(zone, FIRST_YEAR)? || zone.local(start).0 > LAST_YEAR {
                    return Err(period_error());
                }
                (
                    PeriodKind::Day,
                    start,
                    zone.day_start_days(days + 1).ok_or_else(period_error)?,
                )
            }
            _ => return Err(period_error()),
        };
        Ok(Self {
            kind,
            key: Some(text.to_owned()),
            start,
            end,
            zone: zone.clone(),
        })
    }

    /// The directly preceding period of the same kind (the comparison). Always parsable: the
    /// earliest periods precede 1970 by at most a week.
    pub(crate) fn previous(&self) -> Self {
        let zone = &self.zone;
        let local_day = zone.local_days(self.start);
        let (start, key) = match self.kind {
            PeriodKind::Day => {
                let start = zone.day_start_days(local_day - 1).expect("bounded");
                (start, Grain::Day.key(start, zone))
            }
            PeriodKind::Week => {
                let start = zone.day_start_days(local_day - 7).expect("bounded");
                (start, Grain::Week.key(start, zone))
            }
            PeriodKind::Month => {
                let (year, month, ..) = zone.local(self.start);
                let (year, month) = if month == 1 {
                    (year - 1, 12)
                } else {
                    (year, month - 1)
                };
                (
                    midnight(zone, year, month, 1),
                    format!("{year:04}-{month:02}"),
                )
            }
            PeriodKind::Year => {
                let year = zone.local(self.start).0 - 1;
                (midnight(zone, year, 1, 1), format!("{year:04}"))
            }
            PeriodKind::Range => unreachable!("ranges have no comparison"),
        };
        Self {
            kind: self.kind,
            key: Some(key),
            start,
            end: self.start,
            zone: zone.clone(),
        }
    }

    /// The comparison period while this one is still running (`start <= now < end`): the same
    /// span of the previous period counted from its start (whole local days started so far, whole
    /// hours for a day), never past the previous period's end. Finished (or future) periods
    /// compare with the whole previous period, like [`Period::previous`]. The answer changes only
    /// once per hour (day) or per local day, so equal requests keep one job key. The result never
    /// ends after the previous period's end and always starts at its start ([`Self::is_partial_of`]
    /// relies on this).
    pub(crate) fn previous_at(&self, now: Utc) -> Self {
        let previous = self.previous();
        if self.kind == PeriodKind::Range || now < self.start || now >= self.end {
            return previous;
        }
        let zone = &self.zone;
        let end = if self.kind == PeriodKind::Day {
            const HOUR: i64 = 3_600_000_000;
            let hours = (now.micros() - self.start.micros() + HOUR - 1) / HOUR;
            Utc::from_micros(previous.start.micros() + hours.max(1) * HOUR)
        } else {
            let days = zone.local_days(now) - zone.local_days(self.start) + 1;
            zone.day_start_days(zone.local_days(previous.start) + days)
        };
        match end {
            Some(end) if end < previous.end && end > previous.start => Self { end, ..previous },
            _ => previous,
        }
    }

    /// Is this (comparison) period shorter than the whole period that precedes `current`?
    pub(crate) fn is_partial_of(&self, current: &Period) -> bool {
        self.end < current.start
    }

    /// A free `[start, end)` range of whole local days (`YYYY-MM-DD` parameters).
    pub fn range(start: &str, end: &str, zone: &Zone) -> Result<Self> {
        let day = |text: &str| -> Result<Utc> {
            let days = valid_day(text).map_err(|_| period_error())?;
            zone.day_start_days(days).ok_or_else(period_error)
        };
        let (start, end) = (day(start)?, day(end)?);
        Self::checked_range(start, end, zone)
    }

    /// Every instant of the archive (`period=all` of `/v1/stats/top`).
    pub fn all(zone: &Zone) -> Self {
        Self {
            kind: PeriodKind::Range,
            key: None,
            start: year_start(zone, FIRST_YEAR).expect("valid"),
            end: year_start(zone, LAST_YEAR + 1).expect("valid"),
            zone: zone.clone(),
        }
    }

    fn checked_range(start: Utc, end: Utc, zone: &Zone) -> Result<Self> {
        if start < year_start(zone, FIRST_YEAR)?
            || end > year_start(zone, LAST_YEAR + 1)?
            || start >= end
        {
            return Err(period_error());
        }
        Ok(Self {
            kind: PeriodKind::Range,
            key: None,
            start,
            end,
            zone: zone.clone(),
        })
    }
}

fn year_start(zone: &Zone, year: i64) -> Result<Utc> {
    if !(FIRST_YEAR - 1..=LAST_YEAR + 1).contains(&year) {
        return Err(period_error());
    }
    zone.day_start(year, 1, 1).ok_or_else(period_error)
}

fn month_start(zone: &Zone, year: i64, month: i64) -> Result<Utc> {
    if !(FIRST_YEAR..=LAST_YEAR).contains(&year) {
        return Err(period_error());
    }
    zone.day_start(year, month, 1).ok_or_else(period_error)
}

/// What a stats request returns; each section reads only the data it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Everything of `/v1/summary` plus the new rankings, for any period kind.
    Summary,
    /// Series only (arbitrary range and bucket).
    Series,
    Music,
    Watch,
    Games,
    Books,
    Usage,
    Work,
    /// One ranking over an arbitrary range; the value is the ranking index.
    Top(usize),
    /// 8.3 yearly highlights (`/v1/wrapped/{year}`, `docs/WRAPPED.md`). `Some(t)`: the year is
    /// still running and the data runs through `t`.
    Wrapped(Option<Utc>),
    /// K19 extra documents of the wrapped year (`/v1/wrapped/{year}/...`): same year period,
    /// view filter, local calendar and `through` semantics, one separate document per part.
    WrappedPart(WrappedPart, Option<Utc>),
}

/// The separate wrapped sub-documents (K19, `docs/WRAPPED.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrappedPart {
    /// Top five of every month (`/monthly-top`).
    Monthly,
    /// Listens, watches, game sessions and app seconds by part of the local day (`/day-parts`).
    DayParts,
    /// The most active local days (`/busiest-days`).
    Days,
    /// Genre counts from stored `meta.genres` lists (`/genres`).
    Genres,
}

const ALL_TYPES: [bool; 7] = [true; 7];

impl Section {
    /// `{section}` of `/v1/stats/detail/{section}`.
    pub fn parse_detail(text: &str) -> Option<Self> {
        Some(match text {
            "music" => Self::Music,
            "watch" => Self::Watch,
            "games" => Self::Games,
            "books" => Self::Books,
            "usage" => Self::Usage,
            "work" => Self::Work,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Series => "series",
            Self::Music => "music",
            Self::Watch => "watch",
            Self::Games => "games",
            Self::Books => "books",
            Self::Usage => "usage",
            Self::Work => "work",
            Self::Top(_) => "top",
            Self::Wrapped(_) => "wrapped",
            Self::WrappedPart(..) => "wrapped_part",
        }
    }

    /// The yearly wrapped document or one of its K19 parts.
    pub(crate) fn is_wrapped(self) -> bool {
        matches!(self, Self::Wrapped(_) | Self::WrappedPart(..))
    }

    /// Event types a section needs (`None`: every type the view allows).
    pub(crate) fn event_types(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Self::Summary | Self::Series => return None,
            Self::Wrapped(_) => &["listen", "watch", "read", "game", "achievement"],
            // books and achievements carry no time of day and no per-day activity worth ranking
            Self::WrappedPart(WrappedPart::Genres, _) => &["listen", "watch"],
            Self::WrappedPart(..) => &["listen", "watch", "game"],
            Self::Music => &["listen"],
            Self::Watch => &["watch"],
            Self::Games => &["game", "achievement"],
            Self::Books => &["read"],
            Self::Usage | Self::Work => &[],
            Self::Top(kind) => match kind {
                TRACKS | ARTISTS | ALBUMS => &["listen"],
                MOVIES | SHOWS | EPISODES => &["watch"],
                BOOKS => &["read"],
                GAMES => &["game"],
                ACHIEVEMENTS => &["achievement"],
                _ => &[],
            },
        })
    }

    /// Rankings (indexes into `summaries::ALL_RANKS`) of the section, in output order.
    pub(crate) fn ranks(self) -> Vec<usize> {
        match self {
            Self::Summary => (0..crate::summaries::ALL_RANKS.len()).collect(),
            Self::Series => Vec::new(),
            Self::Music => vec![TRACKS, ARTISTS, ALBUMS],
            Self::Watch => vec![MOVIES, SHOWS, EPISODES],
            Self::Games => vec![GAMES, ACHIEVEMENTS],
            Self::Books => vec![BOOKS],
            Self::Usage => vec![APPS, DOMAINS, DEVICES],
            Self::Work => vec![TASKS, PROJECTS],
            Self::Wrapped(_) => vec![TRACKS, ARTISTS, ALBUMS, MOVIES, SHOWS, BOOKS, GAMES, APPS],
            Self::WrappedPart(WrappedPart::Monthly, _) => {
                vec![TRACKS, ARTISTS, MOVIES, SHOWS, GAMES, APPS]
            }
            Self::WrappedPart(..) => Vec::new(),
            Self::Top(kind) => vec![kind],
        }
    }

    /// Which of `listen, watch, read, game, achievement, rating, work` appear in totals/series.
    pub(crate) fn out_types(self) -> [bool; 7] {
        match self {
            Self::Summary | Self::Series => ALL_TYPES,
            Self::Music => [true, false, false, false, false, false, false],
            Self::Watch => [false, true, false, false, false, false, false],
            Self::Games => [false, false, false, true, true, false, false],
            Self::Books => [false, false, true, false, false, false, false],
            Self::Usage => [false; 7],
            Self::Work => [false, false, false, false, false, false, true],
            Self::Wrapped(_) => [true, true, true, true, true, false, false],
            Self::WrappedPart(..) => [true, true, false, true, false, false, false],
            Self::Top(_) => [false; 7],
        }
    }

    /// Does the section read the hourly app/domain usage rows?
    pub(crate) fn reads_usage(self) -> bool {
        match self {
            Self::Summary | Self::Series | Self::Usage | Self::Wrapped(_) => true,
            Self::WrappedPart(part, _) => part != WrappedPart::Genres,
            Self::Top(kind) => matches!(kind, APPS | DOMAINS | DEVICES),
            _ => false,
        }
    }

    /// Does the section read the Super Productivity workdays?
    pub(crate) fn reads_work(self) -> bool {
        match self {
            Self::Summary | Self::Series | Self::Work => true,
            Self::Top(kind) => matches!(kind, TASKS | PROJECTS),
            _ => false,
        }
    }

    pub(crate) fn max_limit(self) -> i64 {
        if matches!(self, Self::Summary) || self.is_wrapped() {
            MAX_SUMMARY_LIMIT
        } else {
            MAX_LIMIT
        }
    }
}

/// Rows of each highlight list of the wrapped document (`top_*`).
pub(crate) const WRAPPED_LIMIT: i64 = 5;
/// Most finished books listed by the wrapped document.
pub(crate) const WRAPPED_BOOKS: usize = 50;
/// Days listed per section by the busiest-days document.
pub(crate) const WRAPPED_DAYS: usize = 5;
/// Genres listed per section by the genres document.
pub(crate) const WRAPPED_GENRES: usize = 10;

/// The ranking names of `/v1/stats/top?kind=`.
pub fn top_kind(text: &str) -> Option<usize> {
    crate::summaries::ALL_RANKS
        .iter()
        .position(|name| *name == text)
}

/// One stats request after parsing; also the job key (principal, view and this decide reuse).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsQuery {
    pub section: Section,
    pub period: Period,
    /// Previous period for the comparison (`None`: no comparison).
    pub previous: Option<Period>,
    pub grain: Grain,
    pub limit: i64,
    pub device_id: Option<String>,
}

impl StatsQuery {
    /// Period-bound sections (`summary`, `detail/*`): the bucket follows the period kind. With
    /// `compare`, a running period (at `now`) compares with the same-length head of the previous
    /// one ([`Period::previous_at`]), a finished one with the whole previous period.
    pub fn for_period(
        section: Section,
        period: Period,
        compare: bool,
        limit: i64,
        device_id: Option<String>,
        now: Utc,
    ) -> Self {
        let grain = period.kind.grain();
        Self {
            section,
            previous: compare.then(|| period.previous_at(now)),
            period,
            grain,
            limit,
            device_id,
        }
    }

    /// The 8.3 yearly highlights of `period` (a year): daily buckets (a leap year has 366), no
    /// comparison, [`WRAPPED_LIMIT`] rows per list. `through` is `Some` while the year runs.
    pub fn wrapped(period: Period, through: Option<Utc>) -> Self {
        Self {
            section: Section::Wrapped(through),
            period,
            previous: None,
            grain: Grain::Day,
            limit: WRAPPED_LIMIT,
            device_id: None,
        }
    }

    /// May `view` ask for this request at all? Only the `devices` ranking is view-dependent:
    /// without `show_device_names` it is refused (summaries just leave it out).
    pub fn allowed_for(&self, view: &crate::views::View) -> bool {
        view.show_device_names || self.section != Section::Top(DEVICES)
    }

    /// A K19 part of the wrapped year of `period`: same year, daily buckets, no comparison.
    pub fn wrapped_part(part: WrappedPart, period: Period, through: Option<Utc>) -> Self {
        Self {
            section: Section::WrappedPart(part, through),
            ..Self::wrapped(period, through)
        }
    }

    /// Re-checks every bound; the endpoints call it before authorization-dependent work and
    /// [`crate::summary_jobs`] again before a job starts, whatever built the value.
    pub fn validate(&self) -> Result<()> {
        validate_filter(self.device_id.as_deref())?;
        if !(1..=self.section.max_limit()).contains(&self.limit) {
            return Err(bad("Geçersiz limit"));
        }
        let (start, end) = (self.period.start, self.period.end);
        let zone = &self.period.zone;
        if start >= end
            || start < year_start(zone, FIRST_YEAR)?
            || end > year_start(zone, LAST_YEAR + 1)?
        {
            return Err(period_error());
        }
        if let Some(previous) = &self.previous {
            if previous.end > start
                || previous.start >= previous.end
                || (self.period.kind != PeriodKind::Range
                    && previous.start != self.period.previous().start)
            {
                return Err(period_error());
            }
        }
        if self.grain != Grain::None {
            if !self.grain.aligned(start, zone) || !self.grain.aligned(end, zone) {
                return Err(bad("Aralık kova sınırlarına oturmuyor"));
            }
            let mut buckets = 0;
            let mut cursor = start;
            while cursor < end {
                buckets += 1;
                if buckets > MAX_BUCKETS {
                    return Err(bad("Çok fazla kova; aralığı daralt"));
                }
                cursor = self.grain.next(cursor, zone);
            }
        }
        if matches!(self.section, Section::Series) && self.grain == Grain::None {
            return Err(bad("Seri için kova gerekli"));
        }
        if self.section.is_wrapped()
            && (self.period.kind != PeriodKind::Year
                || self.previous.is_some()
                || self.grain != Grain::Day
                || self.device_id.is_some())
        {
            return Err(bad("Geçersiz yıl özeti"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
