//! UTC instants with the reference `datetime` semantics (microseconds, years 1–9999).
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

const MIN_MICROS: i64 = -62_135_596_800_000_000; // 0001-01-01T00:00:00Z
const MAX_MICROS: i64 = 253_402_300_799_999_999; // 9999-12-31T23:59:59.999999Z

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeError {
    /// `datetime.fromisoformat` failure; carries the offending text like the reference does.
    Format(String),
    /// Valid text without a UTC offset (`timestamp()` contract).
    Naive,
    /// Outside datetime range.
    Range,
}
impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(text) => write!(f, "Invalid isoformat string: {}", py_repr(text)),
            Self::Naive => f.write_str("Zaman saat dilimi içermeli"),
            Self::Range => f.write_str("Geçersiz zaman"),
        }
    }
}
impl std::error::Error for TimeError {}

/// The reference `repr(str)` for the common cases (quote selection and escapes).
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Utc(i64);

impl fmt::Debug for Utc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.timestamp())
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub(crate) fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// Valid calendar date → days since the epoch.
pub(crate) fn date_to_days(year: i64, month: i64, day: i64) -> Option<i64> {
    ((1..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day))
    .then(|| days_from_civil(year, month, day))
}

pub(crate) fn days_to_date(days: i64) -> (i64, i64, i64) {
    civil_from_days(days)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Cursor<'_> {
    fn digits(&mut self, count: usize) -> Option<i64> {
        let slice = self.bytes.get(self.at..self.at + count)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.at += count;
        Some(slice.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    }
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.bytes.get(self.at) == Some(&byte);
        self.at += usize::from(found);
        found
    }
    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}

impl Utc {
    pub const MIN: Utc = Utc(MIN_MICROS);
    pub const MAX: Utc = Utc(MAX_MICROS);

    pub fn from_micros(micros: i64) -> Option<Self> {
        (MIN_MICROS..=MAX_MICROS)
            .contains(&micros)
            .then_some(Self(micros))
    }
    pub fn micros(self) -> i64 {
        self.0
    }
    pub fn now() -> Self {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_micros()).unwrap_or(0))
            .unwrap_or(0);
        Self::from_micros(elapsed).unwrap_or(Self(0))
    }
    pub fn from_unix_seconds(seconds: i64) -> Option<Self> {
        Self::from_micros(seconds.checked_mul(1_000_000)?)
    }
    pub fn from_civil(
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
        micro: i64,
    ) -> Option<Self> {
        if !(0..24).contains(&hour)
            || !(0..60).contains(&minute)
            || !(0..60).contains(&second)
            || !(0..1_000_000).contains(&micro)
        {
            return None;
        }
        let days = date_to_days(year, month, day)?;
        Self::from_micros(
            days.checked_mul(86_400_000_000)?
                .checked_add(((hour * 60 + minute) * 60 + second) * 1_000_000 + micro)?,
        )
    }
    /// `(year, month, day, hour, minute, second, microsecond)`.
    pub fn civil(self) -> (i64, i64, i64, i64, i64, i64, i64) {
        let (days, rest) = (
            self.0.div_euclid(86_400_000_000),
            self.0.rem_euclid(86_400_000_000),
        );
        let (year, month, day) = civil_from_days(days);
        let seconds = rest / 1_000_000;
        (
            year,
            month,
            day,
            seconds / 3600,
            seconds % 3600 / 60,
            seconds % 60,
            rest % 1_000_000,
        )
    }
    pub fn checked_add_micros(self, micros: i64) -> Option<Self> {
        Self::from_micros(self.0.checked_add(micros)?)
    }
    pub fn checked_add_seconds(self, seconds: i64) -> Option<Self> {
        self.checked_add_micros(seconds.checked_mul(1_000_000)?)
    }
    /// `self - other` in microseconds.
    pub fn micros_since(self, other: Self) -> i64 {
        self.0 - other.0
    }
    /// Start of the containing UTC hour is `self`.
    pub fn is_whole_hour(self) -> bool {
        self.0.rem_euclid(3_600_000_000) == 0
    }

    /// `_codec.timestamp`: `isoformat(timespec="microseconds")` with `Z`.
    pub fn timestamp(self) -> String {
        let (y, mo, d, h, mi, s, us) = self.civil();
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{us:06}Z")
    }
    /// `models._datetime_json`: `isoformat()` (microseconds only when non-zero) with `Z`.
    pub fn json(self) -> String {
        let (y, mo, d, h, mi, s, us) = self.civil();
        let fraction = if us == 0 {
            String::new()
        } else {
            format!(".{us:06}")
        };
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{fraction}Z")
    }
    /// `datetime.isoformat()` of an aware UTC value (`+00:00`).
    pub fn isoformat(self) -> String {
        let json = self.json();
        format!("{}+00:00", json.trim_end_matches('Z'))
    }

    /// `datetime.fromisoformat` for aware values (`Z`, `±HH`, `±HH:MM`, `±HHMM`, `±HH:MM:SS`).
    /// Text without an offset is [`TimeError::Naive`], as `timestamp()` demands.
    pub fn parse(text: &str) -> Result<Self, TimeError> {
        let bad = || TimeError::Format(text.to_owned());
        let mut c = Cursor {
            bytes: text.as_bytes(),
            at: 0,
        };
        let year = c.digits(4).ok_or_else(bad)?;
        if !c.eat(b'-') {
            return Err(bad());
        }
        let month = c.digits(2).ok_or_else(bad)?;
        if !c.eat(b'-') {
            return Err(bad());
        }
        let day = c.digits(2).ok_or_else(bad)?;
        let days = date_to_days(year, month, day).ok_or_else(bad)?;
        if c.done() {
            return Err(TimeError::Naive);
        }
        if !(c.eat(b'T') || c.eat(b't') || c.eat(b' ')) {
            return Err(bad());
        }
        let hour = c.digits(2).ok_or_else(bad)?;
        let (mut minute, mut second, mut micro) = (0, 0, 0);
        if c.eat(b':') {
            minute = c.digits(2).ok_or_else(bad)?;
            if c.eat(b':') {
                second = c.digits(2).ok_or_else(bad)?;
                if c.eat(b'.') || c.eat(b',') {
                    let start = c.at;
                    while c.bytes.get(c.at).is_some_and(u8::is_ascii_digit) {
                        c.at += 1;
                    }
                    let digits = &c.bytes[start..c.at];
                    if digits.is_empty() {
                        return Err(bad());
                    }
                    for index in 0..6 {
                        micro = micro * 10 + digits.get(index).map_or(0, |d| i64::from(d - b'0'));
                    }
                }
            }
        }
        if !(0..24).contains(&hour) || minute > 59 || second > 59 {
            return Err(bad());
        }
        if c.done() {
            return Err(TimeError::Naive);
        }
        let offset = if c.eat(b'Z') || c.eat(b'z') {
            0
        } else {
            let sign = if c.eat(b'+') {
                1
            } else if c.eat(b'-') {
                -1
            } else {
                return Err(bad());
            };
            let oh = c.digits(2).ok_or_else(bad)?;
            let mut om = 0;
            let mut os = 0;
            if c.eat(b':') {
                om = c.digits(2).ok_or_else(bad)?;
                if c.eat(b':') {
                    os = c.digits(2).ok_or_else(bad)?;
                    if c.eat(b'.') {
                        while c.bytes.get(c.at).is_some_and(u8::is_ascii_digit) {
                            c.at += 1;
                        }
                    }
                }
            } else if let Some(m) = c.digits(2) {
                om = m;
            }
            if oh > 23 || om > 59 || os > 59 {
                return Err(bad());
            }
            sign * (oh * 3600 + om * 60 + os)
        };
        if !c.done() {
            return Err(bad());
        }
        let local = days
            .checked_mul(86_400)
            .and_then(|d| d.checked_add(hour * 3600 + minute * 60 + second))
            .and_then(|s| s.checked_sub(offset))
            .and_then(|s| s.checked_mul(1_000_000))
            .and_then(|s| s.checked_add(micro))
            .ok_or(TimeError::Range)?;
        Self::from_micros(local).ok_or(TimeError::Range)
    }
}

impl Serialize for Utc {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.json())
    }
}
impl<'de> Deserialize<'de> for Utc {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Utc::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_match_reference() {
        let at = Utc::parse("2026-11-15T12:30:00Z").unwrap();
        assert_eq!(at.timestamp(), "2026-11-15T12:30:00.000000Z");
        assert_eq!(at.json(), "2026-11-15T12:30:00Z");
        assert_eq!(at.isoformat(), "2026-11-15T12:30:00+00:00");
        let with = Utc::parse("2026-11-15T14:30:00.5+02:00").unwrap();
        assert_eq!(with.json(), "2026-11-15T12:30:00.500000Z");
    }

    #[test]
    fn rejects_naive_and_garbage_like_reference() {
        assert_eq!(Utc::parse("2026-11-15T12:30:00"), Err(TimeError::Naive));
        assert_eq!(Utc::parse("2026-11-15"), Err(TimeError::Naive));
        assert_eq!(
            Utc::parse("not-a-date").unwrap_err().to_string(),
            "Invalid isoformat string: 'not-a-date'"
        );
        assert!(Utc::parse("2026-02-30T00:00:00Z").is_err());
        assert!(Utc::parse("2026-11-15T24:00:00Z").is_err());
    }

    #[test]
    fn range_matches_reference_datetime() {
        assert!(Utc::parse("0001-01-01T00:00:00Z").is_ok());
        assert!(Utc::parse("9999-12-31T23:59:59.999999Z").is_ok());
        assert!(Utc::MAX.checked_add_micros(1).is_none());
    }
}
