//! Source failure contract (Python `kapi.sources.base`): content-free, fixed reason codes.
use std::fmt;

/// A content-free source failure. Reasons are chosen by code, never from remote data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub reason: String,
    pub unreachable: bool,
    pub degraded: bool,
}
impl SourceError {
    pub fn new(reason: &str) -> Self {
        Self {
            reason: reason.to_owned(),
            unreachable: false,
            degraded: false,
        }
    }
    pub fn unreachable(reason: &str) -> Self {
        Self {
            unreachable: true,
            ..Self::new(reason)
        }
    }
    pub fn degraded(reason: &str) -> Self {
        Self {
            degraded: true,
            ..Self::new(reason)
        }
    }
    pub fn with(reason: &str, unreachable: bool, degraded: bool) -> Self {
        Self {
            reason: reason.to_owned(),
            unreachable,
            degraded,
        }
    }
    /// The state a failed round publishes (Python `Source._run`).
    pub fn state(&self) -> &'static str {
        if self.degraded {
            "degraded"
        } else if self.unreachable {
            "unreachable"
        } else {
            "error"
        }
    }
}
impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for SourceError {}

/// Why a poll round did not complete.
#[derive(Debug)]
pub enum PollError {
    /// Python `SourceError`.
    Source(SourceError),
    /// Python `SourceSuspended`: pause/disable/lock/purge stopped the round; no error.
    Suspended,
    /// Any other Python exception: published with the source's `failure_reason`.
    /// The text is for tests/diagnostics only and is never published or logged.
    Other(String),
}
impl From<SourceError> for PollError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}
impl From<kapi_store::Error> for PollError {
    fn from(error: kapi_store::Error) -> Self {
        match error {
            // Python checks `vault.is_locked` and raises SourceSuspended.
            kapi_store::Error::Locked => Self::Suspended,
            other => Self::Other(format!("{other:?}")),
        }
    }
}
impl From<kapi_model::ModelError> for PollError {
    fn from(error: kapi_model::ModelError) -> Self {
        Self::Other(error.0)
    }
}

pub type PollResult<T = ()> = Result<T, PollError>;

/// Settings/API misuse (Python `ValueError` / `OwnershipConflict`).
#[derive(Debug)]
pub enum RunnerError {
    Value(String),
    Conflict(String),
    /// Python `asyncio.TimeoutError` out of a connection test.
    Timeout,
    /// Python `SourceError(reason)` out of an interactive flow (Trakt device authorization):
    /// the HTTP layer answers `400 {"detail": <reason>}`.
    Reason(String),
    /// Python `SourceSuspended` out of an interactive flow (paused collector).
    Suspended,
    Store(kapi_store::Error),
}
impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(m) | Self::Conflict(m) | Self::Reason(m) => f.write_str(m),
            Self::Timeout => f.write_str("Zaman aşımı"),
            Self::Suspended => f.write_str("Toplama duraklatıldı"),
            Self::Store(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for RunnerError {}
impl From<kapi_store::Error> for RunnerError {
    fn from(error: kapi_store::Error) -> Self {
        match error {
            kapi_store::Error::Conflict(m) => Self::Conflict(m),
            kapi_store::Error::Value(m) => Self::Value(m),
            other => Self::Store(other),
        }
    }
}
impl RunnerError {
    pub fn value(message: &str) -> Self {
        Self::Value(message.to_owned())
    }
    /// Python-visible class name (`type(exc).__name__`).
    pub fn class_name(&self) -> &'static str {
        match self {
            Self::Value(_) => "ValueError",
            Self::Conflict(_) => "OwnershipConflict",
            Self::Timeout => "TimeoutError",
            Self::Reason(_) => "SourceError",
            Self::Suspended => "SourceSuspended",
            Self::Store(e) => e.class_name(),
        }
    }
}
impl From<PollError> for RunnerError {
    /// How an interactive flow's failure reaches the API: content-free reason codes only.
    fn from(error: PollError) -> Self {
        match error {
            PollError::Source(e) => Self::Reason(e.reason),
            PollError::Suspended => Self::Suspended,
            PollError::Other(message) => Self::Value(message),
        }
    }
}
pub type RunnerResult<T> = Result<T, RunnerError>;
