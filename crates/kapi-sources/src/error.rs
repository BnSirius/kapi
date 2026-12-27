//! Source failure contract: content-free, fixed reason codes.
use std::fmt;

/// A content-free source failure. Reasons are chosen by code, never from remote data.
#[derive(Clone, PartialEq, Eq)]
pub struct SourceError {
    pub reason: String,
    pub unreachable: bool,
    pub degraded: bool,
    retry_after_s: Option<u64>,
}
impl fmt::Debug for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("SourceError");
        s.field("reason", &self.reason)
            .field("unreachable", &self.unreachable)
            .field("degraded", &self.degraded);
        if let Some(secs) = self.retry_after_s {
            s.field("retry_after_s", &secs);
        }
        s.finish()
    }
}
impl SourceError {
    pub fn new(reason: &str) -> Self {
        Self {
            reason: reason.to_owned(),
            unreachable: false,
            degraded: false,
            retry_after_s: None,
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
            retry_after_s: None,
        }
    }
    pub fn with_retry_after(mut self, secs: u64) -> Self {
        self.retry_after_s = Some(secs);
        self
    }
    pub fn retry_after_s(&self) -> Option<u64> {
        self.retry_after_s
    }
    /// The state a failed round publishes.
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
    /// The reference `SourceError`.
    Source(SourceError),
    /// The reference `SourceSuspended`: pause/disable/lock/purge stopped the round; no error.
    Suspended,
    /// Any other the reference exception: published with the source's `failure_reason`.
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
            // The reference checks `vault.is_locked` and raises SourceSuspended.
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

/// Settings/API misuse.
#[derive(Debug)]
pub enum RunnerError {
    Value(String),
    Conflict(String),
    /// The reference timeout error out of a connection test.
    Timeout,
    /// The reference `SourceError(reason)` out of an interactive flow (Trakt device authorization):
    /// the HTTP layer answers `400 {"detail": <reason>}`.
    Reason(String),
    /// The reference `SourceSuspended` out of an interactive flow (paused collector).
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
/// Settings refusals whose fixed text is safe to show: `(message, machine reason)`. The
/// messages are literals of the validators and never contain input, so a refused write may
/// answer with them; any other message is not exposed (it may carry diagnostics).
const REFUSALS: &[(&str, &str)] = &[
    (
        "ListenBrainz kullanıcı adı gerekli",
        "listenbrainz_username_required",
    ),
    (
        "Geçersiz ListenBrainz kullanıcı adı",
        "listenbrainz_username_invalid",
    ),
    ("Geçersiz User-Agent", "invalid_user_agent"),
    ("Last.fm kullanıcı adı gerekli", "lastfm_username_required"),
    ("Geçersiz Last.fm kullanıcı adı", "lastfm_username_invalid"),
    ("Geçersiz Last.fm API anahtarı", "lastfm_api_key_invalid"),
    ("Sunucu adresi gerekli", "selfhosted_url_required"),
    ("Geçersiz sunucu adresi", "selfhosted_url_invalid"),
    ("Geçersiz API anahtarı", "selfhosted_api_key_invalid"),
    ("Geçersiz Steam API anahtarı", "steam_api_key_invalid"),
    ("Geçersiz SteamID64", "steam_id_invalid"),
    (
        "Geçersiz Heroic yapılandırma dizini",
        "heroic_config_dir_invalid",
    ),
    ("Geçersiz Lutris veritabanı yolu", "lutris_db_path_invalid"),
    (
        "RetroAchievements kullanıcı adı gerekli",
        "retroachievements_username_required",
    ),
    (
        "Geçersiz RetroAchievements kullanıcı adı",
        "retroachievements_username_invalid",
    ),
    (
        "Geçersiz RetroAchievements API anahtarı",
        "retroachievements_api_key_invalid",
    ),
    ("Geçersiz Hardcover token", "hardcover_token_invalid"),
    ("Geçersiz yerel adres", "superproductivity_url_invalid"),
    ("Geçersiz token", "superproductivity_token_invalid"),
    ("Geçersiz saat dilimi", "superproductivity_timezone_invalid"),
    ("Geçersiz Trakt uygulama bilgisi", "trakt_app_invalid"),
    (
        "Aynı anda yalnız bir müzik kaynağı etkin olabilir",
        "another_music_source_enabled",
    ),
];

impl RunnerError {
    /// The fixed Turkish text and machine reason of a refused settings write, when it is one of
    /// the known validator refusals (see `REFUSALS`).
    pub fn refusal(&self) -> Option<(&'static str, &'static str)> {
        let Self::Value(message) = self else {
            return None;
        };
        REFUSALS
            .iter()
            .find(|(text, _)| text == message)
            .map(|(text, reason)| (*text, *reason))
    }
    pub fn value(message: &str) -> Self {
        Self::Value(message.to_owned())
    }
    /// reference-visible class name (`type(exc).__name__`).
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

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use crate::source::Source;
    use serde_json::{json, Map, Value};

    fn values(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn reasons_are_snake_case_and_unique() {
        for (message, reason) in REFUSALS {
            assert!((1..=64).contains(&reason.len()), "{reason}");
            assert!(
                reason
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{reason}"
            );
            assert_eq!(REFUSALS.iter().filter(|(m, _)| m == message).count(), 1);
            assert_eq!(REFUSALS.iter().filter(|(_, r)| r == reason).count(), 1);
        }
    }

    #[test]
    fn missing_usernames_carry_a_reason_and_their_own_text() {
        let lb = crate::listenbrainz::ListenBrainz::new()
            .validate(values(json!({"enabled": true})))
            .unwrap_err();
        assert_eq!(
            lb.refusal(),
            Some((
                "ListenBrainz kullanıcı adı gerekli",
                "listenbrainz_username_required"
            ))
        );
        let lastfm = crate::lastfm::LastFm::new()
            .validate(values(json!({"enabled": true})))
            .unwrap_err();
        assert_eq!(
            lastfm.refusal(),
            Some(("Last.fm kullanıcı adı gerekli", "lastfm_username_required"))
        );
    }

    #[test]
    fn unknown_messages_and_other_variants_are_not_exposed() {
        assert_eq!(RunnerError::value("Geçersiz kaynak ayarı").refusal(), None);
        assert_eq!(RunnerError::value("db: secret detail").refusal(), None);
        assert_eq!(RunnerError::Timeout.refusal(), None);
    }
}
