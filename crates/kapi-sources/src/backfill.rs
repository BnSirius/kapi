//! One-shot history request of a source (K17, 23 Kasım 2026): `backfill_on_first_enable`
//! (`none` | `days` | `all` | `previous_source`) and `backfill_days`.
//!
//! The request is consumed by the source's `configure` (first enable, a changed identity, or an
//! explicit new request while enabled) and is then reset to `none` / `0`, so it is never a sticky
//! policy. `previous_source` is resolved from the store inside the same transaction that saves
//! the settings: the start is one second after the newest listen of any *other* music source.
use crate::error::{RunnerError, RunnerResult};
use crate::runner::MUSIC_SOURCES;
use crate::settings::{err, Fields, Settings};
use kapi_model::Utc;
use kapi_store::{queries, Conn};
use serde_json::Value;

/// Setting names a source must list as known keys.
pub const MODE_KEY: &str = "backfill_on_first_enable";
pub const DAYS_KEY: &str = "backfill_days";
pub const FIELDS: [&str; 2] = [MODE_KEY, DAYS_KEY];
/// Upper bound of `backfill_days` (100 years) for sources that can serve any depth.
pub const MAX_DAYS: i64 = 36_500;
/// ActivityWatch `days` limit: local, hour-by-hour rollup (24 hours per poll).
pub const LOCAL_MAX_DAYS: i64 = 90;

/// What a source accepts.
#[derive(Clone, Copy)]
pub struct Rules {
    pub all: bool,
    pub previous_source: bool,
    pub max_days: i64,
}
impl Rules {
    /// Last.fm, ListenBrainz, Maloja, Koito.
    pub const MUSIC: Self = Self {
        all: true,
        previous_source: true,
        max_days: MAX_DAYS,
    };
    /// Trakt.
    pub const HISTORY: Self = Self {
        all: true,
        previous_source: false,
        max_days: MAX_DAYS,
    };
    /// ActivityWatch: `all` starts at the oldest bucket `created` (365-day fallback).
    pub const LOCAL: Self = Self {
        all: true,
        previous_source: false,
        max_days: LOCAL_MAX_DAYS,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    None,
    Days(i64),
    All,
    PreviousSource,
}

/// Validate both fields of the merged settings: `(mode, days)` as stored. `days` is only
/// meaningful (and only read) for mode `days`; any other mode normalizes it to `0`.
pub(crate) fn validate(f: &Fields, rules: Rules) -> RunnerResult<(&'static str, i64)> {
    let mode = match f.raw(MODE_KEY) {
        None => "none",
        Some(Value::String(mode)) => match mode.as_str() {
            "none" => "none",
            "days" => "days",
            "all" if rules.all => "all",
            "previous_source" if rules.previous_source => "previous_source",
            _ => return Err(err("Geçersiz geçmiş çekme seçeneği")),
        },
        Some(_) => return Err(err("Geçersiz kaynak ayarı")),
    };
    if mode != "days" {
        return Ok((mode, 0));
    }
    let days = f.integer(DAYS_KEY, 0, 0, rules.max_days)?;
    if days < 1 {
        return Err(err("Geçmiş çekme gün sayısı gerekli"));
    }
    Ok((mode, days))
}

pub fn insert(settings: &mut Settings, mode: &str, days: i64) {
    settings.values.insert(MODE_KEY.into(), mode.into());
    settings.values.insert(DAYS_KEY.into(), days.into());
}

pub fn requested(settings: &Settings) -> Request {
    match settings.str(MODE_KEY) {
        "days" => Request::Days(settings.int(DAYS_KEY)),
        "all" => Request::All,
        "previous_source" => Request::PreviousSource,
        _ => Request::None,
    }
}

/// The request was applied: back to `none` / `0`.
pub fn reset(settings: &mut Settings) {
    insert(settings, "none", 0);
}

/// Where the history starts for `request` of `source` (`None` = no history requested). Reads the
/// store through the settings transaction `c`.
pub fn start(c: &Conn<'_>, source: &str, request: Request, now: Utc) -> RunnerResult<Option<Utc>> {
    Ok(match request {
        Request::None => None,
        Request::Days(days) => Some(
            now.checked_add_seconds(-days.saturating_mul(86_400))
                .ok_or_else(|| err("Geçersiz tarih"))?,
        ),
        Request::All => Some(Utc::from_unix_seconds(0).ok_or_else(|| err("Geçersiz tarih"))?),
        Request::PreviousSource => {
            let others = MUSIC_SOURCES.into_iter().filter(|other| *other != source);
            let (_, last) = queries::latest_listen_among(c, others)?
                .ok_or_else(|| RunnerError::value("Önceki müzik kaynağına ait dinleme yok"))?;
            // "After": the previous source already holds the listen at `last`.
            let seconds = last.micros().div_euclid(1_000_000) + 1;
            Some(Utc::from_unix_seconds(seconds).ok_or_else(|| err("Geçersiz tarih"))?)
        }
    })
}
