//! Seams to the parts R4 does not own: the source runner (R5), the summary jobs (R6) and
//! media enrichment (R5). Each trait is the minimal surface the HTTP layer calls.
//!
//! With no implementation wired the endpoints keep their full authorization, validation
//! and limit chain and then answer exactly what the reference answers for a missing runner
//! (sources: `404`/`[]`). Summaries are always wired (`summary.rs`).
use crate::state::Clock;
use kapi_model::Utc;
use kapi_store::ingest::Ingest;
use kapi_store::Database;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How a runner operation failed, mapped by the handlers exactly like the reference's exceptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFail {
    /// `ValueError`/`TypeError`/`OverflowError` → 400.
    Invalid,
    /// `OwnershipConflict` on release/claim → 409.
    Conflict,
    /// `TimeoutError` of a connection test → 504.
    Timeout,
    /// `SourceSuspended` → 409 `{"detail":"Toplama duraklatıldı"}`.
    Suspended,
    /// A refused settings write with a fixed Turkish `detail` (never built from input) and a
    /// machine `reason` (`^[a-z0-9_]{1,64}$`): `400 FIELD_INVALID` plus both fields.
    Field {
        detail: &'static str,
        reason: &'static str,
    },
    /// `SourceError(reason)` of the Trakt flow → 400 `{"detail": <code>}`.
    Reason(String),
}

pub trait SourceHost: Send + Sync {
    fn available(&self) -> Vec<String>;
    /// `{name: SourceStatus}` as wire JSON.
    fn status(&self) -> Value;
    /// Operational health snapshots (secret-free) as a JSON array.
    fn health_snapshots(&self) -> Value {
        serde_json::json!([])
    }
    fn settings(&self, name: &str) -> Value;
    /// Present only when the runner supports ownership (`hasattr(runner, "ownership")`).
    fn ownership(&self, _name: &str) -> Option<Value> {
        None
    }
    fn set_settings(&self, name: &str, settings: &Value) -> Result<(), SourceFail>;
    /// `set_settings` with the request flag `replace_music_source: true`: another enabled music
    /// source is switched off in the same transaction. Returns the names of the sources that were
    /// closed (the caller reloads each). Hosts without music sources keep this default, which
    /// treats the flag as a plain write.
    fn set_settings_replacing(
        &self,
        name: &str,
        settings: &Value,
    ) -> Result<Vec<String>, SourceFail> {
        self.set_settings(name, settings).map(|()| Vec::new())
    }
    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()>;
    fn purge(&self, name: &str) -> usize;
    /// `None` = the runner has no `test_connection` (404).
    fn test_connection<'a>(
        &'a self,
        _name: &'a str,
        _candidate: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        None
    }
    /// `action` is `status`, `start` or `disconnect`; `None` = unsupported (404).
    fn source_auth<'a>(
        &'a self,
        _name: &'a str,
        _action: &'a str,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        None
    }
    /// `action` is `release` or `claim`; `None` = unsupported (404).
    fn transfer<'a>(
        &'a self,
        _name: &'a str,
        _action: &'a str,
        _value: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        None
    }
    fn start(&self) -> BoxFuture<'_, ()>;
    fn stop(&self) -> BoxFuture<'_, ()>;
}

pub type RunnerFactory =
    Arc<dyn Fn(Arc<Database>, Arc<Ingest>, Clock) -> Arc<dyn SourceHost> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryParams {
    pub year: i64,
    pub month: Option<i64>,
    pub limit: i64,
    pub device_id: Option<String>,
    /// Calendar of the period boundaries (P.4): `?tz=` or else the vault setting.
    pub zone: kapi_model::Zone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryFail {
    Missing,
    Stale,
    Busy,
    Invalid,
    Budget,
    /// The vault was locked underneath the request → 503.
    Locked,
    /// Anything else (a storage fault or an unconvertible view) → 500, fail closed.
    Internal,
}

/// Principal-owned summary continuations; `summary.rs` implements it over
/// `kapi-store`'s encrypted job tables (R6). Tests may substitute a fake through `Config::summaries`.
pub trait SummaryBackend: Send + Sync {
    /// Start (or reuse) the job of this (principal, view, parameters); returns its identifier.
    fn start(
        &self,
        principal: &str,
        view: &kapi_store::views::View,
        params: &SummaryParams,
    ) -> Result<String, SummaryFail>;
    /// Start (or reuse) the job of a 7.0.1 stats request (`/v1/stats/*`); polled through
    /// [`SummaryBackend::get`]/[`SummaryBackend::advance`] like a summary. The default refuses,
    /// so test doubles of the summary jobs keep compiling.
    fn start_stats(
        &self,
        _principal: &str,
        _view: &kapi_store::views::View,
        _query: &kapi_store::stats::StatsQuery,
    ) -> Result<String, SummaryFail> {
        Err(SummaryFail::Internal)
    }
    /// Validate that `id` belongs to this principal and view and is not stale.
    fn get(
        &self,
        id: &str,
        principal: &str,
        view: &kapi_store::views::View,
    ) -> Result<(), SummaryFail>;
    /// Advance the job; `Some(json)` when complete, `None` while pending.
    fn advance(&self, id: &str) -> Result<Option<String>, SummaryFail>;
    fn discard(&self, id: &str);
    /// Drop every job and its partial groups (the vault is being locked).
    fn close(&self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFail {
    RateLimited,
    Other,
}

/// Backend-defined test job planned under the lock and driven asynchronously by [`MediaBackend::fetch_test`].
pub struct MediaTestTask(Box<dyn std::any::Any + Send>);

/// Backend-defined enrichment job planned under the lock and driven asynchronously by [`MediaBackend::fetch_enrich`].
pub struct MediaTask(Box<dyn std::any::Any + Send>);

/// Backend-defined enrichment payload returned by [`MediaBackend::fetch_enrich`] and committed under the lock.
pub struct MediaFetched(Box<dyn std::any::Any + Send>);

macro_rules! media_payload {
    ($name:ident) => {
        impl $name {
            pub fn new<T: Send + 'static>(value: T) -> Self {
                Self(Box::new(value))
            }

            pub fn downcast<T: 'static>(self) -> Result<T, MediaFail> {
                self.0
                    .downcast::<T>()
                    .map(|boxed| *boxed)
                    .map_err(|_| MediaFail::Other)
            }
        }
    };
}

media_payload!(MediaTestTask);
media_payload!(MediaTask);
media_payload!(MediaFetched);

pub enum MediaPlan {
    /// A live cache hit: nothing to fetch.
    Ready(Value),
    Fetch(MediaTask),
}

/// Network side of media (TMDB/MusicBrainz/IGDB): reads never use it. Each job has three
/// phases so the API mutex is never held over the network:
/// `plan_*` (inputs read under the lock) → `fetch_*` (async, no lock, no database) →
/// `commit_enrich` (under the lock, after the caller re-verified the exact event).
pub trait MediaBackend: Send + Sync {
    /// Drop any cached IGDB OAuth access token from memory (default: no-op).
    fn clear_igdb_token(&self) {}
    fn plan_test(&self, db: &Database) -> Result<MediaTestTask, MediaFail>;
    fn fetch_test(&self, task: MediaTestTask) -> BoxFuture<'_, Result<Value, MediaFail>>;
    fn plan_igdb_test(&self, _db: &Database) -> Result<MediaTestTask, MediaFail> {
        Err(MediaFail::Other)
    }
    fn fetch_igdb_test(&self, _task: MediaTestTask) -> BoxFuture<'_, Result<Value, MediaFail>> {
        Box::pin(async { Err(MediaFail::Other) })
    }
    fn plan_enrich(
        &self,
        db: &Database,
        target_key: &str,
        target: &Value,
    ) -> Result<MediaPlan, MediaFail>;
    fn fetch_enrich(&self, task: MediaTask) -> BoxFuture<'_, Result<MediaFetched, MediaFail>>;
    /// `event_at`: time of the event the answer is stored for.
    fn commit_enrich(
        &self,
        db: &Database,
        fetched: MediaFetched,
        event_at: Utc,
    ) -> Result<Value, MediaFail>;
}

/// What an image is (never where it lives): the API derives it from kapi's own records and
/// the backend builds, validates and fetches the one allowed URL (7.0.3 image proxy).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageRef {
    /// TMDB poster file name, `/<alphanumeric>.(jpg|png)`.
    Tmdb(String),
    /// MusicBrainz release id (canonical lowercase uuid), Cover Art Archive front cover.
    CoverArt(String),
    /// Steam app id.
    Steam(u32),
    /// Last.fm album cover file name (`<hash>.<ext>`), see `kapi-sources::image_proxy`.
    LastFm(String),
    /// IGDB cover image id (`^[a-z0-9_]{1,64}$`), see `kapi-sources::image_proxy`.
    Igdb(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFail {
    Invalid,
    NotFound,
    Busy,
    Upstream,
}

/// A verified image: `content_type` is one of `image/jpeg|png|webp|gif`.
#[derive(Debug, Clone)]
pub struct ImageData {
    pub content_type: &'static str,
    pub bytes: Arc<Vec<u8>>,
}

/// Network and RAM-cache side of the image proxy; wired in `kapi-server`.
pub trait ImageBackend: Send + Sync {
    fn fetch(&self, reference: ImageRef) -> BoxFuture<'_, Result<ImageData, ImageFail>>;
}
