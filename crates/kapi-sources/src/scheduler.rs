//! Adaptive poll scheduler and per-source operational health state machine.
//!
//! Pure and deterministic: callers pass [`Utc`] timestamps explicitly so unit and
//! integration tests can exercise adaptive idle backoff, exponential error backoff with
//! deterministic jitter, `Retry-After` respect, permanent auth halting, and UTC daily
//! request budgets without touching wall time or sleeping.
use crate::error::PollError;
use kapi_model::Utc;
use serde::ser::{Serialize, SerializeStruct, Serializer};

/// Upper bound for idle backoff when a source reports repeated empty rounds.
pub const DEFAULT_MAX_IDLE_SECONDS: u64 = 900;
/// Upper bound for exponential error backoff before `Retry-After` overrides.
pub const MAX_BACKOFF_SECONDS: u64 = 3600;
/// Consecutive idle rounds required before stepping up to `2x` the base interval.
pub const IDLE_BACKOFF_AFTER_ROUNDS: u32 = 3;
/// Consecutive idle rounds required before stepping up to `4x` the base interval.
pub const IDLE_BACKOFF_MAX_AFTER_ROUNDS: u32 = 6;

const SECONDS_PER_DAY: i64 = 86_400;

/// Tunable bounds for one source's scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub base_poll_seconds: u64,
    pub max_idle_seconds: u64,
    pub daily_budget: Option<u64>,
}

impl SchedulerConfig {
    pub fn new(base_poll_seconds: u64) -> Self {
        Self {
            base_poll_seconds: base_poll_seconds.max(1),
            max_idle_seconds: DEFAULT_MAX_IDLE_SECONDS,
            daily_budget: None,
        }
    }

    pub fn with_max_idle_seconds(mut self, max_idle_seconds: u64) -> Self {
        self.max_idle_seconds = max_idle_seconds.max(1);
        self
    }

    pub fn with_daily_budget(mut self, daily_budget: Option<u64>) -> Self {
        self.daily_budget = daily_budget;
        self
    }
}

/// Outcome of a single poll attempt fed back into [`SchedulerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundOutcome {
    Success {
        new_events: u64,
        active: bool,
    },
    Paused,
    Failure {
        reason: String,
        retry_after_s: Option<u64>,
        auth_error: bool,
    },
}

/// Serializable operational health snapshot for one source (safe to expose over HTTP).
///
/// `last_reason` carries only content-free machine reason codes; secrets, tokens, keys
/// and raw remote payloads are never stored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHealthSnapshot {
    pub source: String,
    pub state: String,
    pub last_success: Option<String>,
    pub next_poll_in_s: Option<u64>,
    pub consecutive_failures: u32,
    pub requests_today: u64,
    pub events_today: u64,
    pub auth_halted: bool,
    pub last_reason: Option<String>,
}

impl Serialize for SourceHealthSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("SourceHealthSnapshot", 9)?;
        s.serialize_field("source", &self.source)?;
        s.serialize_field("state", &self.state)?;
        s.serialize_field("last_success", &self.last_success)?;
        s.serialize_field("next_poll_in_s", &self.next_poll_in_s)?;
        s.serialize_field("consecutive_failures", &self.consecutive_failures)?;
        s.serialize_field("requests_today", &self.requests_today)?;
        s.serialize_field("events_today", &self.events_today)?;
        s.serialize_field("auth_halted", &self.auth_halted)?;
        s.serialize_field("last_reason", &self.last_reason)?;
        s.end()
    }
}

/// Per-source scheduler state machine.
#[derive(Debug, Clone)]
pub struct SchedulerState {
    source: String,
    config: SchedulerConfig,
    enabled: bool,
    paused: bool,
    auth_halted: bool,
    idle_rounds: u32,
    consecutive_failures: u32,
    requests_today: u64,
    events_today: u64,
    current_day: i64,
    last_success: Option<Utc>,
    last_reason: Option<String>,
    next_poll_at: Option<Utc>,
}

impl SchedulerState {
    pub fn new(source: &str, base_poll_seconds: u64, now: Utc) -> Self {
        Self::with_config(source, SchedulerConfig::new(base_poll_seconds), now)
    }

    pub fn with_config(source: &str, config: SchedulerConfig, now: Utc) -> Self {
        Self {
            source: source.to_owned(),
            config: SchedulerConfig {
                base_poll_seconds: config.base_poll_seconds.max(1),
                max_idle_seconds: config.max_idle_seconds.max(1),
                daily_budget: config.daily_budget,
            },
            enabled: false,
            paused: false,
            auth_halted: false,
            idle_rounds: 0,
            consecutive_failures: 0,
            requests_today: 0,
            events_today: 0,
            current_day: utc_day(now),
            last_success: None,
            last_reason: None,
            next_poll_at: Some(now),
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn config(&self) -> SchedulerConfig {
        self.config
    }

    pub fn set_base_poll_seconds(&mut self, poll_seconds: u64) {
        self.config.base_poll_seconds = poll_seconds.max(1);
    }

    pub fn set_max_idle_seconds(&mut self, max_idle_seconds: u64) {
        self.config.max_idle_seconds = max_idle_seconds.max(1);
    }

    pub fn set_daily_budget(&mut self, daily_budget: Option<u64>) {
        self.config.daily_budget = daily_budget;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.paused = false;
            self.next_poll_at = None;
        }
    }

    pub fn is_auth_halted(&self) -> bool {
        self.auth_halted
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    pub fn idle_rounds(&self) -> u32 {
        self.idle_rounds
    }

    pub fn requests_today(&self) -> u64 {
        self.requests_today
    }

    pub fn events_today(&self) -> u64 {
        self.events_today
    }

    /// Roll daily counters over when the UTC calendar day advances.
    pub fn roll_day(&mut self, now: Utc) {
        let day = utc_day(now);
        if day != self.current_day {
            self.current_day = day;
            self.requests_today = 0;
            self.events_today = 0;
        }
    }

    fn is_budget_exhausted(&self) -> bool {
        self.config
            .daily_budget
            .is_some_and(|limit| self.requests_today >= limit)
    }

    /// Whether the source is currently allowed to issue an outbound poll request.
    pub fn can_poll(&mut self, now: Utc) -> bool {
        self.roll_day(now);
        self.enabled && !self.auth_halted && !self.is_budget_exhausted()
    }

    /// Seconds until the next scheduled poll, or `None` when disabled or auth-halted.
    pub fn next_delay(&mut self, now: Utc) -> Option<u64> {
        self.roll_day(now);
        if !self.enabled || self.auth_halted {
            return None;
        }
        if self.is_budget_exhausted() {
            return Some(seconds_until_next_utc_day(now));
        }
        Some(
            self.next_poll_at
                .map_or(0, |target| remaining_seconds(now, target)),
        )
    }

    /// Record the result of one poll round and return the next sleep interval in seconds.
    ///
    /// Returns `None` when the source should stop polling (disabled or auth-halted).
    pub fn record_outcome(&mut self, outcome: RoundOutcome, now: Utc) -> Option<u64> {
        self.roll_day(now);
        match outcome {
            RoundOutcome::Paused => {
                self.paused = true;
                if !self.enabled || self.auth_halted {
                    self.next_poll_at = None;
                    return None;
                }
                let delay = self.config.base_poll_seconds;
                self.next_poll_at = add_seconds(now, delay);
                Some(delay)
            }
            RoundOutcome::Success { new_events, active } => {
                self.paused = false;
                self.requests_today = self.requests_today.saturating_add(1);
                self.events_today = self.events_today.saturating_add(new_events);
                self.consecutive_failures = 0;
                self.auth_halted = false;
                self.last_success = Some(now);
                self.last_reason = None;
                if new_events > 0 || active {
                    self.idle_rounds = 0;
                } else {
                    self.idle_rounds = self.idle_rounds.saturating_add(1);
                }
                if !self.enabled {
                    self.next_poll_at = None;
                    return None;
                }
                let delay = if self.is_budget_exhausted() {
                    seconds_until_next_utc_day(now)
                } else {
                    self.adaptive_interval()
                };
                self.next_poll_at = add_seconds(now, delay);
                Some(delay)
            }
            RoundOutcome::Failure {
                reason,
                retry_after_s,
                auth_error,
            } => {
                self.paused = false;
                self.requests_today = self.requests_today.saturating_add(1);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.last_reason = Some(reason);
                if auth_error {
                    self.auth_halted = true;
                    self.next_poll_at = None;
                    return None;
                }
                if !self.enabled {
                    self.next_poll_at = None;
                    return None;
                }
                let retry_after = retry_after_s.map(|ra| ra.clamp(1, MAX_BACKOFF_SECONDS));
                let delay = if self.is_budget_exhausted() {
                    let until_midnight = seconds_until_next_utc_day(now);
                    retry_after.map_or(until_midnight, |ra| until_midnight.max(ra))
                } else {
                    let backoff = self.error_backoff_seconds();
                    retry_after.map_or(backoff, |ra| backoff.max(ra))
                };
                self.next_poll_at = add_seconds(now, delay);
                Some(delay)
            }
        }
    }

    /// Unlock `auth_halted`, clear failure/idle backoff and schedule an immediate poll.
    pub fn on_settings_changed(&mut self, now: Utc) {
        self.roll_day(now);
        self.auth_halted = false;
        self.consecutive_failures = 0;
        self.idle_rounds = 0;
        self.paused = false;
        self.last_reason = None;
        self.next_poll_at = self.enabled.then_some(now);
    }

    /// Manual trigger: unlock `auth_halted`, reset idle backoff and poll immediately.
    pub fn trigger(&mut self, now: Utc) {
        self.roll_day(now);
        self.auth_halted = false;
        self.idle_rounds = 0;
        self.paused = false;
        self.next_poll_at = self.enabled.then_some(now);
    }

    /// Build a serializable health snapshot at `now`.
    pub fn snapshot(&mut self, now: Utc) -> SourceHealthSnapshot {
        self.roll_day(now);
        let state = if !self.enabled {
            "disabled"
        } else if self.auth_halted {
            "auth_halted"
        } else if self.is_budget_exhausted() {
            "budget_exhausted"
        } else if self.paused {
            "paused"
        } else if self.consecutive_failures > 0 {
            "degraded"
        } else {
            "healthy"
        };
        let next_poll_in_s = self.next_delay(now);
        SourceHealthSnapshot {
            source: self.source.clone(),
            state: state.to_owned(),
            last_success: self.last_success.map(Utc::json),
            next_poll_in_s,
            consecutive_failures: self.consecutive_failures,
            requests_today: self.requests_today,
            events_today: self.events_today,
            auth_halted: self.auth_halted,
            last_reason: self.last_reason.clone(),
        }
    }

    fn adaptive_interval(&self) -> u64 {
        let base = self.config.base_poll_seconds;
        let multiplier = if self.idle_rounds >= IDLE_BACKOFF_MAX_AFTER_ROUNDS {
            4
        } else if self.idle_rounds >= IDLE_BACKOFF_AFTER_ROUNDS {
            2
        } else {
            1
        };
        if multiplier == 1 {
            base
        } else {
            base.saturating_mul(multiplier)
                .min(self.config.max_idle_seconds)
                .max(base)
        }
    }

    fn error_backoff_seconds(&self) -> u64 {
        let base = self.config.base_poll_seconds;
        let shift = self.consecutive_failures.min(31);
        let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        let raw = base.saturating_mul(factor).min(MAX_BACKOFF_SECONDS);
        deterministic_jitter(&self.source, self.consecutive_failures, raw)
    }
}

/// Returns `true` for permanent authentication/authorization failure reason codes.
pub fn is_permanent_auth_reason(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "401",
        "403",
        "auth_invalid",
        "api_key_invalid",
        "invalid_token",
        "invalid_api_key",
        "invalid_key",
        "auth_required",
        "access_denied",
        "unauthorized",
        "forbidden",
        "credentials_missing",
        "credentials_invalid",
        "key_missing",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Convert a [`PollError`] into a content-free [`RoundOutcome`].
pub fn classify_poll_error(source_failure_reason: &str, error: &PollError) -> RoundOutcome {
    match error {
        PollError::Suspended => RoundOutcome::Paused,
        PollError::Source(source_error) => RoundOutcome::Failure {
            reason: source_error.reason.clone(),
            retry_after_s: source_error.retry_after_s(),
            auth_error: is_permanent_auth_reason(&source_error.reason),
        },
        PollError::Other(_) => RoundOutcome::Failure {
            reason: source_failure_reason.to_owned(),
            retry_after_s: None,
            auth_error: false,
        },
    }
}

/// Parse an integer `Retry-After` header value in seconds, clamped to `1..=MAX_BACKOFF_SECONDS`.
pub fn parse_retry_after_seconds(header: Option<&str>) -> Option<u64> {
    let raw = header?.trim();
    if raw.is_empty() {
        return None;
    }
    let seconds = raw.parse::<i64>().ok()?;
    (seconds > 0).then(|| (seconds as u64).clamp(1, MAX_BACKOFF_SECONDS))
}

fn utc_day(now: Utc) -> i64 {
    now.micros()
        .div_euclid(1_000_000)
        .div_euclid(SECONDS_PER_DAY)
}

fn seconds_until_next_utc_day(now: Utc) -> u64 {
    let unix_s = now.micros().div_euclid(1_000_000);
    let elapsed = unix_s.rem_euclid(SECONDS_PER_DAY);
    (SECONDS_PER_DAY - elapsed).max(1) as u64
}

fn add_seconds(now: Utc, seconds: u64) -> Option<Utc> {
    now.checked_add_seconds(seconds.min(i64::MAX as u64) as i64)
}

fn remaining_seconds(now: Utc, target: Utc) -> u64 {
    let diff_us = target.micros().saturating_sub(now.micros());
    if diff_us <= 0 {
        0
    } else {
        ((diff_us + 999_999) / 1_000_000) as u64
    }
}

/// Apply deterministic ±10% jitter derived from source name and failure count.
fn deterministic_jitter(source: &str, failures: u32, raw_delay: u64) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in failures.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let pct = (hash % 21) as i64 - 10;
    let delta = (i128::from(raw_delay) * i128::from(pct)) / 100;
    (i128::from(raw_delay) + delta).clamp(1, i128::from(MAX_BACKOFF_SECONDS)) as u64
}
