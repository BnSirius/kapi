//! Strict Super Productivity snapshot contracts (Python `core/productivity.py`).
use crate::text::{py_len, py_strip};
use crate::time::{date_to_days, days_to_date};
use crate::{ModelError, Result, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const MAX_MS: i64 = (1 << 53) - 1;

/// Required-but-nullable: a missing key is an error, like a Pydantic field without default.
fn required<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

fn text(value: String, label: &str) -> Result<String> {
    if value.is_empty() || py_len(&value) > 500 {
        return Err(ModelError::new(format!("Geçersiz {label}")));
    }
    let stripped = py_strip(&value);
    if stripped.is_empty() {
        return Err(ModelError::new("Geçersiz başlık"));
    }
    Ok(stripped.to_owned())
}
fn optional_title(value: Option<String>) -> Result<Option<String>> {
    value.map(|v| text(v, "başlık")).transpose()
}
fn identity(value: &str) -> Result<()> {
    if value.is_empty() || py_len(value) > 128 {
        return Err(ModelError::new("Geçersiz kimlik"));
    }
    Ok(())
}
fn optional_identity(value: &Option<String>) -> Result<()> {
    value.as_deref().map_or(Ok(()), identity)
}

/// `valid_day`: exactly `YYYY-MM-DD` of a real calendar date.
pub fn valid_day(value: &str) -> Result<i64> {
    let bad = || ModelError::new("Geçersiz gün");
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(bad());
    }
    let number = |slice: &[u8]| -> Result<i64> {
        if !slice.iter().all(u8::is_ascii_digit) {
            return Err(bad());
        }
        Ok(slice.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    date_to_days(
        number(&bytes[..4])?,
        number(&bytes[5..7])?,
        number(&bytes[8..])?,
    )
    .ok_or_else(bad)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawTask")]
pub struct ProductivityTask {
    pub title: String,
    pub task_id: String,
    pub project_id: Option<String>,
    pub project_title: Option<String>,
    pub parent_title: Option<String>,
    pub parent_id: Option<String>,
    pub is_parent: bool,
    pub is_done: bool,
    pub is_current: bool,
    pub due_day: Option<String>,
    pub time_estimate_ms: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTask {
    title: String,
    task_id: String,
    #[serde(deserialize_with = "required")]
    project_id: Option<String>,
    #[serde(deserialize_with = "required")]
    project_title: Option<String>,
    #[serde(deserialize_with = "required")]
    parent_title: Option<String>,
    #[serde(deserialize_with = "required")]
    parent_id: Option<String>,
    is_parent: bool,
    is_done: bool,
    is_current: bool,
    #[serde(deserialize_with = "required")]
    due_day: Option<String>,
    #[serde(deserialize_with = "required")]
    time_estimate_ms: Option<i64>,
}
impl TryFrom<RawTask> for ProductivityTask {
    type Error = ModelError;
    fn try_from(raw: RawTask) -> Result<Self> {
        identity(&raw.task_id)?;
        optional_identity(&raw.project_id)?;
        optional_identity(&raw.parent_id)?;
        if let Some(day) = &raw.due_day {
            valid_day(day)?;
        }
        if raw
            .time_estimate_ms
            .is_some_and(|ms| !(0..=MAX_MS).contains(&ms))
        {
            return Err(ModelError::new("Geçersiz süre"));
        }
        Ok(Self {
            title: text(raw.title, "başlık")?,
            task_id: raw.task_id,
            project_id: raw.project_id,
            project_title: optional_title(raw.project_title)?,
            parent_title: optional_title(raw.parent_title)?,
            parent_id: raw.parent_id,
            is_parent: raw.is_parent,
            is_done: raw.is_done,
            is_current: raw.is_current,
            due_day: raw.due_day,
            time_estimate_ms: raw.time_estimate_ms,
        })
    }
}
impl ProductivityTask {
    pub fn from_value(value: &Value) -> Result<Self> {
        Self::deserialize(value).map_err(|e| ModelError::new(e.to_string()))
    }
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawDay")]
pub struct ProductivityDay {
    pub title: String,
    pub task_id: String,
    pub project_id: Option<String>,
    pub project_title: Option<String>,
    pub parent_title: Option<String>,
    pub day: String,
    pub spent_ms: i64,
    pub timezone: String,
    pub day_start_hour: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDay {
    title: String,
    task_id: String,
    #[serde(deserialize_with = "required")]
    project_id: Option<String>,
    #[serde(deserialize_with = "required")]
    project_title: Option<String>,
    #[serde(deserialize_with = "required")]
    parent_title: Option<String>,
    day: String,
    spent_ms: i64,
    timezone: String,
    day_start_hour: i64,
}
impl TryFrom<RawDay> for ProductivityDay {
    type Error = ModelError;
    fn try_from(raw: RawDay) -> Result<Self> {
        identity(&raw.task_id)?;
        optional_identity(&raw.project_id)?;
        valid_day(&raw.day)?;
        if !(1..=86_400_000).contains(&raw.spent_ms) || !(0..=23).contains(&raw.day_start_hour) {
            return Err(ModelError::new("Geçersiz süre"));
        }
        if raw.timezone.is_empty()
            || py_len(&raw.timezone) > 128
            || jiff::tz::TimeZone::get(&raw.timezone).is_err()
        {
            return Err(ModelError::new("Geçersiz saat dilimi"));
        }
        Ok(Self {
            title: text(raw.title, "başlık")?,
            task_id: raw.task_id,
            project_id: raw.project_id,
            project_title: optional_title(raw.project_title)?,
            parent_title: optional_title(raw.parent_title)?,
            day: raw.day,
            spent_ms: raw.spent_ms,
            timezone: raw.timezone,
            day_start_hour: raw.day_start_hour,
        })
    }
}
impl ProductivityDay {
    pub fn from_value(value: &Value) -> Result<Self> {
        Self::deserialize(value).map_err(|e| ModelError::new(e.to_string()))
    }
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// `[day@start_hour, day+1@start_hour)` in the task's zone, as UTC instants.
    /// Gaps/folds resolve like Python `datetime.combine(..., tzinfo)` with `fold=0`.
    pub fn bounds(&self) -> Result<(Utc, Utc)> {
        let bad = || ModelError::new("Geçersiz saat dilimi");
        let zone = jiff::tz::TimeZone::get(&self.timezone).map_err(|_| bad())?;
        let days = valid_day(&self.day)?;
        let at = |day_offset: i64| -> Result<Utc> {
            let (y, m, d) = days_to_date(days + day_offset);
            let civil = jiff::civil::DateTime::new(
                i16::try_from(y).map_err(|_| bad())?,
                m as i8,
                d as i8,
                self.day_start_hour as i8,
                0,
                0,
                0,
            )
            .map_err(|_| bad())?;
            let zoned = zone
                .to_ambiguous_zoned(civil)
                .compatible()
                .map_err(|_| bad())?;
            Utc::from_micros(zoned.timestamp().as_microsecond()).ok_or_else(bad)
        };
        Ok((at(0)?, at(1)?))
    }
}

impl ProductivityDay {
    /// Calendar date (days since the epoch) of "today" in the task's zone, shifted back
    /// by `day_start_hour`: Python `(now.astimezone(zone) - timedelta(hours=h)).date()`.
    pub fn logical_today(&self, now: Utc) -> Result<i64> {
        local_today(&self.timezone, self.day_start_hour, now)
    }
    /// The task day as days since the epoch.
    pub fn day_number(&self) -> Result<i64> {
        valid_day(&self.day)
    }
}

/// Whether `zone` names an IANA zone known to the system tz database (Python
/// `ZoneInfo(name)` succeeding). Empty names and over-long names are not zones.
pub fn valid_timezone(zone: &str) -> bool {
    !zone.is_empty() && py_len(zone) <= 128 && jiff::tz::TimeZone::get(zone).is_ok()
}

/// Calendar date (days since the epoch) of `now` in `zone`, shifted back by
/// `day_start_hour`: Python `(now.astimezone(ZoneInfo(zone)) - timedelta(hours=h)).date()`.
pub fn local_today(zone: &str, day_start_hour: i64, now: Utc) -> Result<i64> {
    let bad = || ModelError::new("Geçersiz saat dilimi");
    let zone = jiff::tz::TimeZone::get(zone).map_err(|_| bad())?;
    let stamp = jiff::Timestamp::from_microsecond(now.micros()).map_err(|_| bad())?;
    let local = zone
        .to_datetime(stamp)
        .checked_sub(jiff::Span::new().hours(day_start_hour))
        .map_err(|_| bad())?;
    date_to_days(
        i64::from(local.year()),
        i64::from(local.month()),
        i64::from(local.day()),
    )
    .ok_or_else(bad)
}
