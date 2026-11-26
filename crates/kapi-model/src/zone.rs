//! P.4: the vault's reporting time zone (an IANA name) as a calendar for period boundaries.
//!
//! Events and usage rows stay UTC instants; a [`Zone`] only converts *calendar days* (local
//! 00:00 of a civil date) to UTC instants and UTC instants back to local civil fields. Local
//! midnights that do not exist or exist twice (DST) resolve with jiff's `compatible` strategy,
//! so a day is 23, 24 or 25 hours long.
use crate::Utc;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use std::fmt;

const DAY_MICROS: i64 = 86_400_000_000;

/// An IANA zone: the validated name and the rules (system tz database, `/usr/share/zoneinfo`).
#[derive(Clone)]
pub struct Zone {
    name: String,
    tz: TimeZone,
}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Zone({})", self.name)
    }
}

impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for Zone {}

impl Zone {
    /// The default: UTC (needs no tz database).
    pub fn utc() -> Self {
        Self {
            name: "UTC".to_owned(),
            tz: TimeZone::UTC,
        }
    }

    /// An IANA name such as `Europe/Istanbul`. `None` when the shape is wrong or the name is not
    /// in the tz database; there is never a silent fallback to UTC.
    pub fn parse(name: &str) -> Option<Self> {
        if name == "UTC" {
            return Some(Self::utc());
        }
        let shape = !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('/')
            && !name.contains("..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'));
        if !shape {
            return None;
        }
        let tz = TimeZone::get(name).ok()?;
        Some(Self {
            name: name.to_owned(),
            tz,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_utc(&self) -> bool {
        self.name == "UTC"
    }

    /// UTC offset (seconds) in force at `at`.
    fn offset_seconds(&self, at: Utc) -> i64 {
        Timestamp::from_microsecond(at.micros())
            .map(|ts| i64::from(self.tz.to_offset(ts).seconds()))
            .unwrap_or(0)
    }

    /// `(year, month, day, hour, minute, second, microsecond)` of `at` on the local wall clock.
    pub fn local(&self, at: Utc) -> (i64, i64, i64, i64, i64, i64, i64) {
        let shifted = at.micros() + self.offset_seconds(at) * 1_000_000;
        Utc::from_micros(shifted).unwrap_or(at).civil()
    }

    /// Days since 1970-01-01 of the local calendar date of `at`.
    pub fn local_days(&self, at: Utc) -> i64 {
        (at.micros() + self.offset_seconds(at) * 1_000_000).div_euclid(DAY_MICROS)
    }

    /// `YYYY-MM-DD` of the local calendar date of `at`.
    pub fn date_text(&self, at: Utc) -> String {
        let (y, m, d, ..) = self.local(at);
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// The instant the local civil day `year-month-day` begins (`compatible` at DST gaps).
    pub fn day_start(&self, year: i64, month: i64, day: i64) -> Option<Utc> {
        if self.is_utc() {
            return Utc::from_civil(year, month, day, 0, 0, 0, 0);
        }
        let date = jiff::civil::Date::new(
            i16::try_from(year).ok()?,
            i8::try_from(month).ok()?,
            i8::try_from(day).ok()?,
        )
        .ok()?;
        let zoned = date.to_zoned(self.tz.clone()).ok()?;
        Utc::from_micros(zoned.timestamp().as_microsecond())
    }

    /// The same for a day number (days since 1970-01-01 of the local calendar).
    pub fn day_start_days(&self, days: i64) -> Option<Utc> {
        let (y, m, d, ..) = Utc::from_micros(days.checked_mul(DAY_MICROS)?)?.civil();
        self.day_start(y, m, d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Utc {
        Utc::parse(text).unwrap()
    }

    #[test]
    fn names_are_validated_and_utc_is_builtin() {
        assert!(Zone::parse("UTC").unwrap().is_utc());
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "Europe/../UTC",
            "Mars/Base",
            "utc zone",
            "Europe\\Berlin",
        ] {
            assert!(Zone::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn days_follow_the_local_calendar_across_dst() {
        let Some(berlin) = Zone::parse("Europe/Berlin") else {
            eprintln!("tz database unavailable; skipped");
            return;
        };
        // spring forward 2026-03-29: 23 hours
        let (a, b) = (
            berlin.day_start(2026, 3, 29).unwrap(),
            berlin.day_start(2026, 3, 30).unwrap(),
        );
        assert_eq!(a, at("2026-03-28T23:00:00Z"));
        assert_eq!(b.micros_since(a), 23 * 3_600_000_000);
        // fall back 2026-10-25: 25 hours
        let (a, b) = (
            berlin.day_start(2026, 10, 25).unwrap(),
            berlin.day_start(2026, 10, 26).unwrap(),
        );
        assert_eq!(b.micros_since(a), 25 * 3_600_000_000);
        assert_eq!(berlin.date_text(at("2026-12-31T23:30:00Z")), "2027-01-01");
        assert_eq!(
            berlin.local_days(at("2026-12-31T22:59:59Z")),
            berlin.local_days(at("2026-12-31T00:00:00Z"))
        );
    }
}
