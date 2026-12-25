use super::igdb::{igdb, test_credentials as test_igdb_credentials, CachedIgdbToken};
use super::music::{lookup_track_length, music};
use super::network::{Clocks, Pace};
use super::tmdb::{tmdb, ImageSanitizer, NoCodec, Sanitized};
use super::{
    MediaError, Res, Target, IGDB_CLIENT_ID_SECRET, IGDB_CLIENT_SECRET_SECRET, LASTFM_SECRET_NAME,
    SECRET_NAME,
};
use crate::http::Transport;
use kapi_model::Utc;
use kapi_store::{media as cache, track_length, Database};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// A `not_found` answer is asked again after this long (a new provider or key may know it).
const NOT_FOUND_RETRY_SECONDS: f64 = 7.0 * 86_400.0;
/// Event time for [`MediaService::enrich`] (test-only shortcut with no event): older than every
/// real event and default-migrated row, so it never displaces them in a full cache.
const ANY_TIME: Utc = Utc::MIN;

/// Why an owner job failed at the HTTP layer (`429` vs `409`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobError {
    RateLimited,
    Other(&'static str),
}

pub struct MediaService {
    pub(super) transport: Arc<dyn Transport>,
    pub(super) sanitizer: Arc<dyn ImageSanitizer>,
    pub(super) clocks: Clocks,
    pub(super) pace: Mutex<Pace>,
    /// K52: artist MBID -> genres already asked of MusicBrainz (bounded, in memory only).
    pub(super) artist_genres: Mutex<std::collections::HashMap<String, Vec<Value>>>,
    /// In-memory Twitch OAuth `client_credentials` token cache for IGDB (TTL-bounded).
    pub(super) igdb_token: Mutex<Option<CachedIgdbToken>>,
    /// Where the one-line rate-limit notice goes (stderr by default; a seam for tests).
    pub(super) log: Arc<dyn Fn(&str) + Send + Sync>,
}

struct Config {
    tmdb: bool,
    music: bool,
    igdb: bool,
    agent: String,
}

fn config(db: &Database) -> Res<Config> {
    let stored = db
        .read(|c| c.setting_json("media.config"))
        .map_err(|_| MediaError("internal"))?;
    let flag = |key: &str| {
        stored
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_bool)
            == Some(true)
    };
    Ok(Config {
        tmdb: flag("tmdb_enabled"),
        music: flag("music_enabled"),
        igdb: flag("igdb_enabled"),
        agent: stored
            .as_ref()
            .and_then(|v| v.get("user_agent"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

impl MediaService {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self::with(transport, Arc::new(NoCodec), Clocks::real())
    }

    pub fn with(
        transport: Arc<dyn Transport>,
        sanitizer: Arc<dyn ImageSanitizer>,
        clocks: Clocks,
    ) -> Self {
        Self {
            transport,
            sanitizer,
            clocks,
            pace: Mutex::new(Pace::default()),
            artist_genres: Mutex::default(),
            igdb_token: Mutex::new(None),
            log: Arc::new(|line| eprintln!("{line}")),
        }
    }

    /// Replace the rate-limit notice sink (default: stderr).
    pub fn with_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.log = log;
        self
    }

    /// Drop any cached Twitch OAuth access token for IGDB from memory.
    pub fn clear_igdb_token(&self) {
        *super::lock(&self.igdb_token) = None;
    }

    /// The agent and token as stored (read under the caller's lock).
    fn credentials(db: &Database) -> Res<(String, Option<String>)> {
        let agent = config(db)?.agent;
        let token = db
            .read(|c| c.secret(SECRET_NAME))
            .map_err(|_| MediaError("internal"))?
            .map(|secret| (*secret).clone());
        Ok((agent, token))
    }

    fn igdb_credentials(db: &Database) -> Res<(Option<String>, Option<String>)> {
        let client_id = db
            .read(|c| c.secret(IGDB_CLIENT_ID_SECRET))
            .map_err(|_| MediaError("internal"))?
            .map(|secret| (*secret).clone());
        let client_secret = db
            .read(|c| c.secret(IGDB_CLIENT_SECRET_SECRET))
            .map_err(|_| MediaError("internal"))?
            .map(|secret| (*secret).clone());
        Ok((client_id, client_secret))
    }

    fn rate_error(e: MediaError) -> JobError {
        match e.0 {
            "rate_limited" => JobError::RateLimited,
            other => JobError::Other(other),
        }
    }

    /// Phase 1 of `POST /v1/media/tmdb/test` (under the caller's lock): read the inputs.
    /// `Err(RateLimited)` only when the shared backoff window is open.
    pub fn plan_test(&self, db: &Database) -> Result<TestTask, JobError> {
        let (agent, token) = Self::credentials(db).map_err(Self::rate_error)?;
        if self.open_window("tmdb").is_some() {
            return Err(JobError::RateLimited);
        }
        Ok(TestTask { agent, token })
    }

    /// Phase 2 (no database, no caller lock): the single network round trip.
    pub async fn fetch_test(&self, task: TestTask) -> Result<Value, JobError> {
        if self.open_window("tmdb").is_some() {
            return Err(JobError::RateLimited);
        }
        let mut network = self
            .network_with(task.agent, task.token, None)
            .map_err(Self::rate_error)?;
        let url = "https://api.themoviedb.org/3/authentication";
        Ok(match network.json(url, &[]).await {
            Ok(result) => {
                json!({"ok": result.is_some_and(|r| r.get("success") == Some(&Value::Bool(true)))})
            }
            Err(MediaError(reason)) => json!({"ok": false, "reason": reason}),
        })
    }

    /// `POST /v1/media/tmdb/test`: `{"ok": bool, "reason"?: code}`. `Err` only when the
    /// shared backoff window is open (the caller answers `429`).
    pub async fn test_tmdb(&self, db: &Database) -> Result<Value, JobError> {
        let task = self.plan_test(db)?;
        self.fetch_test(task).await
    }

    /// Phase 1 of `POST /v1/media/igdb/test` (under the caller's lock): read credentials.
    pub fn plan_igdb_test(&self, db: &Database) -> Result<IgdbTestTask, JobError> {
        let agent = config(db).map_err(Self::rate_error)?.agent;
        let (client_id, client_secret) = Self::igdb_credentials(db).map_err(Self::rate_error)?;
        let (Some(client_id), Some(client_secret)) = (client_id, client_secret) else {
            return Err(JobError::Other("missing_credentials"));
        };
        if self.open_window("igdb").is_some() {
            return Err(JobError::RateLimited);
        }
        Ok(IgdbTestTask {
            agent,
            client_id,
            client_secret,
        })
    }

    /// Phase 2 of `POST /v1/media/igdb/test` (no database, no caller lock).
    pub async fn fetch_igdb_test(&self, task: IgdbTestTask) -> Result<Value, JobError> {
        if self.open_window("igdb").is_some() {
            return Err(JobError::RateLimited);
        }
        let mut network = self
            .network_with(task.agent, None, None)
            .map_err(Self::rate_error)?;
        Ok(
            match test_igdb_credentials(&mut network, &task.client_id, &task.client_secret).await {
                Ok(ok) => json!({"ok": ok}),
                Err(MediaError(reason)) => json!({"ok": false, "reason": reason}),
            },
        )
    }

    /// `POST /v1/media/igdb/test` convenience wrapper for tests.
    pub async fn test_igdb(&self, db: &Database) -> Result<Value, JobError> {
        let task = self.plan_igdb_test(db)?;
        self.fetch_igdb_test(task).await
    }

    /// Phase 1 of `POST /v1/media/events/{id}/enrich` (under the caller's lock): a live cache
    /// hit answers at once, otherwise the provider must be enabled and the inputs are read.
    pub fn plan_enrich(
        &self,
        db: &Database,
        key: &str,
        target: &Value,
    ) -> Result<EnrichPlan, JobError> {
        let target = Target::parse(target).ok_or(JobError::Other("unsupported_content"))?;
        let internal = |_| JobError::Other("internal");
        // The cover fallback only: the Last.fm key is read for music targets and goes nowhere
        // but `ws.audioscrobbler.com`.
        let lastfm_key = if target.provider == "musicbrainz" {
            db.read(|c| c.secret(LASTFM_SECRET_NAME))
                .map_err(internal)?
                .map(|secret| (*secret).clone())
        } else {
            None
        };
        if target.kind == "track_length" {
            // K33: answered from the track length cache, never from the media cache.
            if let Some(entry) = track_length::get(db, key).map_err(internal)? {
                let now = (self.clocks.unix)();
                if entry.is_live(now) {
                    return Ok(EnrichPlan::Ready(match entry.length_s {
                        Some(s) => {
                            json!({"status": "ready", "kind": "track_length", "length_s": s})
                        }
                        None => json!({"status": "not_found", "kind": "track_length"}),
                    }));
                }
            }
        } else if let Some(entry) = cache::cached(db, key).map_err(internal)? {
            let now = (self.clocks.unix)();
            if entry.is_live(now, lastfm_key.is_some()) {
                let mut metadata = entry.metadata;
                // A held failure is shown again without any request: say so and when it may
                // be retried (the stored `retry_in` was the value at storing time).
                if metadata.get("status").and_then(Value::as_str) == Some("unavailable") {
                    metadata["cached"] = json!(true);
                    if entry.retry_at > now {
                        metadata["retry_in"] = json!((entry.retry_at - now).ceil() as u64);
                    }
                }
                return Ok(EnrichPlan::Ready(metadata));
            }
        }
        let settings = config(db).map_err(|e| JobError::Other(e.0))?;
        let enabled = match target.provider.as_str() {
            "tmdb" => settings.tmdb,
            "igdb" => settings.igdb,
            _ => settings.music,
        };
        if !enabled {
            return Err(JobError::Other("disabled"));
        }
        let (agent, token) = Self::credentials(db).map_err(|e| JobError::Other(e.0))?;
        let igdb_credentials = if target.provider == "igdb" {
            let (id, secret) = Self::igdb_credentials(db).map_err(|e| JobError::Other(e.0))?;
            match (id, secret) {
                (Some(id), Some(secret)) => Some((id, secret)),
                _ => return Err(JobError::Other("disabled")),
            }
        } else {
            None
        };
        Ok(EnrichPlan::Fetch(Box::new(EnrichTask {
            key: key.to_owned(),
            target,
            agent,
            token,
            lastfm_key,
            igdb_credentials,
        })))
    }

    /// Phase 2 (no database, no caller lock). A failed fetch becomes an `unavailable`
    /// record retried after 15 minutes.
    pub async fn fetch_enrich(&self, task: EnrichTask) -> Fetched {
        let target = task.target;
        let mut rejected = None;
        let mut limited = None;
        let fetched = match self.network_with(task.agent, task.token, task.lastfm_key) {
            Ok(mut network) => {
                let done = if target.provider == "tmdb" {
                    tmdb(&mut network, &target).await
                } else if target.provider == "igdb" {
                    match task.igdb_credentials {
                        Some((ref client_id, ref client_secret)) => {
                            igdb(&mut network, &target, client_id, client_secret).await
                        }
                        None => Err(MediaError("disabled")),
                    }
                } else if target.kind == "track_length" {
                    lookup_track_length(&mut network, &target).await
                } else {
                    music(&mut network, &target).await
                };
                rejected = network.rejected_host.take();
                limited = network.limited.take();
                done
            }
            Err(e) => Err(e),
        };
        let (metadata, image, retry_at) = match fetched {
            Ok((metadata, image)) => {
                let missing = metadata.get("status").and_then(Value::as_str) == Some("not_found");
                let retry = if missing {
                    (self.clocks.unix)() + NOT_FOUND_RETRY_SECONDS
                } else {
                    0.0
                };
                (metadata, image, retry)
            }
            Err(MediaError(reason)) => {
                let mut metadata =
                    json!({"status": "unavailable", "provider": target.provider, "reason": reason});
                if let (Some(host), "unsafe_url") = (rejected, reason) {
                    metadata["rejected_host"] = json!(host);
                }
                let mut hold = 900.0;
                if let (Some(seen), "rate_limited") = (limited, reason) {
                    let wait = seen.remaining.ceil().max(0.0);
                    metadata["limited_host"] = json!(seen.host);
                    metadata["limited_status"] = json!(seen.status);
                    metadata["retry_in"] = json!(wait as u64);
                    // Do not ask again while the provider's own window is still open.
                    hold = f64::max(hold, wait);
                }
                (metadata, None, (self.clocks.unix)() + hold)
            }
        };
        Fetched {
            key: task.key,
            length: target.kind == "track_length",
            metadata,
            image,
            retry_at,
        }
    }

    /// Phase 3 (under the caller's lock, after it re-verified the exact event): store it for
    /// an event at `event_at` (the cache keeps the newest events' titles).
    pub fn commit_enrich(
        &self,
        db: &Database,
        fetched: Fetched,
        event_at: Utc,
    ) -> Result<Value, JobError> {
        if fetched.length {
            let length = fetched
                .metadata
                .get("length_s")
                .and_then(Value::as_i64)
                .filter(|_| {
                    fetched.metadata.get("status").and_then(Value::as_str) == Some("ready")
                });
            let source = match fetched
                .metadata
                .get("length_source")
                .and_then(Value::as_str)
            {
                Some("lastfm") => "lastfm",
                Some("musicbrainz") => "musicbrainz",
                _ => "none",
            };
            track_length::put(
                db,
                &fetched.key,
                length,
                source,
                fetched.retry_at,
                (self.clocks.unix)(),
            )
            .map_err(|_| JobError::Other("internal"))?;
            return Ok(fetched.metadata);
        }
        let stored = fetched
            .image
            .as_ref()
            .map(|(b, w, h)| (b.as_slice(), *w, *h));
        cache::put(
            db,
            &fetched.key,
            &fetched.metadata,
            stored,
            fetched.retry_at,
            event_at,
        )
        .map_err(|e| match e {
            kapi_store::Error::Value(_) => JobError::Other("cache"),
            _ => JobError::Other("internal"),
        })?;
        Ok(fetched.metadata)
    }

    /// `POST /v1/media/events/{id}/enrich` in one go (no lock hand-off): the cached or
    /// freshly fetched metadata.
    pub async fn enrich(
        &self,
        db: &Database,
        key: &str,
        target: &Value,
    ) -> Result<Value, JobError> {
        match self.plan_enrich(db, key, target)? {
            EnrichPlan::Ready(value) => Ok(value),
            EnrichPlan::Fetch(task) => {
                let fetched = self.fetch_enrich(*task).await;
                self.commit_enrich(db, fetched, ANY_TIME)
            }
        }
    }
}

/// Inputs of the tmdb connection test, read under the caller's lock.
pub struct TestTask {
    agent: String,
    token: Option<String>,
}

/// Inputs of the IGDB connection test, read under the caller's lock.
pub struct IgdbTestTask {
    agent: String,
    client_id: String,
    client_secret: String,
}

/// Inputs of one enrichment fetch, read under the caller's lock.
pub struct EnrichTask {
    key: String,
    target: Target,
    agent: String,
    token: Option<String>,
    lastfm_key: Option<String>,
    igdb_credentials: Option<(String, String)>,
}

pub enum EnrichPlan {
    Ready(Value),
    Fetch(Box<EnrichTask>),
}

/// A finished fetch waiting for the caller to re-verify and commit it.
pub struct Fetched {
    key: String,
    /// A track length answer (K33): stored in `track_lengths`, not in the media cache.
    length: bool,
    metadata: Value,
    image: Option<Sanitized>,
    retry_at: f64,
}
