//! Background media enrichment: while the vault is unlocked, a tokio task walks the stored
//! Trakt watches/ratings and listens newest-first, matches the ones the media cache does not
//! know yet (TMDB posters, MusicBrainz / Cover Art Archive / Last.fm covers) and writes the
//! result into the same media cache the owner-triggered `POST /v1/media/events/{id}/enrich`
//! uses. That route stays as the manual fallback.
//!
//! Why a task owned by [`AppState`] (not the sync worker): the job needs exactly what an owner
//! media job needs (the unlocked vault, the API mutex, the collector pause state, the
//! [`MediaBackend`] seam) and the same lifecycle (it must stop *before* the vault locks). It
//! is started with the runner on unlock and aborted first thing in `close`, like the status
//! poller. The sync worker is `kapi-sync-io`, deliberately blind to media and to the API state.
//!
//! The three-phase lock pattern of `media_routes::media_job` is kept per item: plan under the API
//! mutex (inputs read, event and settings re-verified), network without any lock, commit under
//! the mutex after the exact event and the media settings were verified again. The mutex is
//! never held over the network or across items.
//!
//! Pacing and bounds: per round at most [`AutoOptions::music_per_round`] MusicBrainz and
//! [`AutoOptions::tmdb_per_round`] TMDB lookups, one lookup at a time (MusicBrainz is paced to
//! one request per second inside `MediaService::pace`, shared by every item), a pause of
//! [`AutoOptions::tmdb_gap`] after each TMDB item, and at most
//! [`AutoOptions::scan_pages`] pages of [`AutoOptions::page`] events scanned. Items that share a
//! cache key (many listens of one album) are matched once. A provider that answers
//! `unavailable` three times in a row or reports a rate limit stops for the round, and a round
//! that ended on an error waits the long delay.
//!
//! State lives in the vault setting `media.auto` (never exported or synchronized):
//! `{"enabled", "last_round_at", "last_round_processed", "total_processed", "last_error",
//! "cursor", "last_results", "total_results", "last_rejected_host", "last_limited"}`. `enabled` defaults to true.
//! The results are [`Tally`] objects (`ready`, `ready_no_cover`, `not_found`, `unavailable` per
//! reason); `last_rejected_host` is the host name (nothing more) the last `unsafe_url` redirect
//! pointed at, for the diagnosis; `last_limited` is `{host, status, wait_seconds, at}` of the latest
//! provider rate limit (host name, `429`/`503`/`lastfm_29`, wait in seconds). Nothing runs (and nothing is written) unless a
//! provider is on in `media.config` (TMDB also needs the saved token).
use crate::media_routes::{
    length_target_for, media_config, target_for, verify_media_enrich, MediaPolicySnapshot,
    MediaVerifyScope, Target, IGDB_CLIENT_ID_SECRET, IGDB_CLIENT_SECRET_SECRET, MEDIA_SECRET,
};
use crate::runner::{MediaFail, MediaPlan};
use crate::sessions::Admission;
use crate::state::{clock_seconds, AppState, Live};
use crate::vault_session::{blocking, PlanStep};
use kapi_model::Utc;
use kapi_store::queries::{self, Timeline};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

pub const SETTING: &str = "media.auto";
/// The Last.fm source's API key (`kapi-sources::media::LASTFM_SECRET_NAME`): only its presence
/// matters here (an entry that could not ask Last.fm is reopened once a key exists).
const LASTFM_SECRET: &str = "source:lastfm:api_key";

/// Process-wide media enrichment/image read admissions and settings revision counter.
pub struct MediaState {
    pub jobs: Admission,
    pub reads: Admission,
    pub reads_public: Admission,
    pub revision: std::sync::atomic::AtomicU64,
}

impl MediaState {
    pub fn new() -> Self {
        Self {
            jobs: Admission::new(4.0, 1.0, 1),
            reads: Admission::new(32.0, 8.0, 4),
            reads_public: Admission::new(32.0, 8.0, 4),
            revision: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl Default for MediaState {
    fn default() -> Self {
        Self::new()
    }
}

/// Result distribution of the stored answers, per round and in total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    ready: u64,
    ready_no_cover: u64,
    not_found: u64,
    unavailable: std::collections::BTreeMap<String, u64>,
}

impl Tally {
    /// Count one stored answer. A cover is whatever the cache can show: a stored or proxied
    /// image (`image_kind`, `cover_source`, `lastfm_image`, `poster_path`).
    fn add(&mut self, metadata: &Value) {
        let has = |key: &str| metadata.get(key).is_some_and(|v| !v.is_null());
        match metadata.get("status").and_then(Value::as_str) {
            Some("ready") => {
                if has("image_kind")
                    || has("cover_source")
                    || has("lastfm_image")
                    || has("poster_path")
                    || has("cover_image_id")
                {
                    self.ready += 1;
                } else {
                    self.ready_no_cover += 1;
                }
            }
            Some("not_found") => self.not_found += 1,
            _ => {
                let reason = match metadata.get("reason").and_then(Value::as_str) {
                    Some(reason) => known_reason(reason),
                    None => "unavailable",
                };
                *self.unavailable.entry(reason.to_owned()).or_insert(0) += 1;
            }
        }
    }

    fn merge(&mut self, other: &Tally) {
        self.ready += other.ready;
        self.ready_no_cover += other.ready_no_cover;
        self.not_found += other.not_found;
        for (reason, n) in &other.unavailable {
            *self.unavailable.entry(reason.clone()).or_insert(0) += n;
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "ready": self.ready, "ready_no_cover": self.ready_no_cover,
            "not_found": self.not_found, "unavailable": self.unavailable,
        })
    }

    fn from_value(value: Option<&Value>) -> Self {
        let number = |key: &str| {
            value
                .and_then(|v| v.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let unavailable = value
            .and_then(|v| v.get("unavailable"))
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_u64()?)))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            ready: number("ready"),
            ready_no_cover: number("ready_no_cover"),
            not_found: number("not_found"),
            unavailable,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AutoOptions {
    /// Wait after an unlock before the first round.
    pub start_delay: Duration,
    /// Wait after a round that matched something cleanly.
    pub busy_delay: Duration,
    /// Wait after a round with nothing to do, nothing configured, or one that ended on an error.
    pub idle_delay: Duration,
    /// Distinct MusicBrainz lookups per round (about 4 requests each at 1 request/second).
    pub music_per_round: usize,
    /// Distinct track length lookups per round (K33; MusicBrainz, then Last.fm: one or two
    /// requests each at 1 request/second).
    pub length_per_round: usize,
    /// Distinct TMDB lookups per round.
    pub tmdb_per_round: usize,
    /// Pause after every TMDB lookup (about 3 lookups/second at most).
    pub tmdb_gap: Duration,
    /// Distinct IGDB game lookups per round.
    pub igdb_per_round: usize,
    /// Pause after every IGDB lookup.
    pub igdb_gap: Duration,
    /// Events per scanned page.
    pub page: usize,
    /// Pages scanned per round (the backlog pass; one extra page covers the newest events).
    pub scan_pages: usize,
}

impl Default for AutoOptions {
    fn default() -> Self {
        Self {
            start_delay: Duration::from_secs(20),
            busy_delay: Duration::from_secs(20),
            idle_delay: Duration::from_secs(300),
            music_per_round: 10,
            length_per_round: 20,
            tmdb_per_round: 20,
            tmdb_gap: Duration::from_millis(300),
            igdb_per_round: 20,
            igdb_gap: Duration::from_millis(300),
            page: 100,
            scan_pages: 40,
        }
    }
}

/// What a round did, for the loop's next delay and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Locked, paused, switched off, or no provider usable: nothing read beyond settings,
    /// nothing written.
    Skipped,
    /// Scanned, nothing needed matching.
    Idle,
    /// Matched at least one item and ended cleanly.
    Worked,
    /// Ended early on a provider/store error (the code is also stored as `last_error`).
    Failed(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    /// Cache entries written this round.
    pub processed: usize,
}

const SKIPPED: Report = Report {
    outcome: Outcome::Skipped,
    processed: 0,
};

// ---- stored state ----------------------------------------------------------------------------

fn stored(db: &kapi_store::Database) -> Value {
    db.read(|c| c.setting_json(SETTING))
        .ok()
        .flatten()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

pub fn auto_enabled(db: &kapi_store::Database) -> bool {
    stored(db).get("enabled").and_then(Value::as_bool) != Some(false)
}

/// The panel's view of the state (no cursor).
pub fn status(db: &kapi_store::Database) -> Value {
    let value = stored(db);
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    json!({
        "last_round_at": value.get("last_round_at").and_then(Value::as_f64),
        "last_round_processed": number("last_round_processed"),
        "total_processed": number("total_processed"),
        "last_error": value.get("last_error").and_then(Value::as_str),
        "last_results": Tally::from_value(value.get("last_results")).to_value(),
        "total_results": Tally::from_value(value.get("total_results")).to_value(),
        "last_rejected_host": value.get("last_rejected_host").and_then(Value::as_str),
        "last_limited": value.get("last_limited").filter(|v| v.is_object()).cloned().unwrap_or(Value::Null),
    })
}

/// Switch the job on or off, keeping the progress fields. Caller holds the API mutex.
pub fn set_enabled(db: &kapi_store::Database, enabled: bool) -> kapi_store::Result<()> {
    let mut value = stored(db);
    value["enabled"] = json!(enabled);
    db.transaction(|c| c.put_setting_json(SETTING, &value))
}

// ---- planning --------------------------------------------------------------------------------

#[derive(Clone)]
struct Candidate {
    event_id: String,
    /// Time of the event (the media cache keeps the newest events' titles).
    event_at: Utc,
    target: Target,
    key: String,
}

struct Plan {
    policy: MediaPolicySnapshot,
    candidates: Vec<Candidate>,
    /// Where the next round's backlog pass resumes (`None`: from the newest events).
    cursor: Option<String>,
}

fn revision(state: &AppState) -> u64 {
    state
        .media
        .revision
        .load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether a cache row still counts as an answer (`MediaService::plan_enrich`'s own rule).
fn fresh(entry: &kapi_store::media::CacheEntry, now: f64, lastfm_key: bool) -> bool {
    entry.is_live(now, lastfm_key)
}

struct Scan<'a> {
    state: &'a AppState,
    live: &'a Arc<Live>,
    opts: &'a AutoOptions,
    now: f64,
    tmdb_on: bool,
    music_on: bool,
    igdb_on: bool,
    lastfm_key: bool,
    /// Oldest event time the full media cache keeps (`None`: room left). A cover for an
    /// older event would be refused after its lookup, so it is not looked up.
    floor: Option<Utc>,
    seen: HashSet<String>,
    found: Vec<Candidate>,
    music: usize,
    length: usize,
    tmdb: usize,
    igdb: usize,
}

impl Scan<'_> {
    fn cache_would_refuse(&self, target: &Target, at: Utc) -> bool {
        target.kind != "track_length" && self.floor.is_some_and(|floor| at <= floor)
    }

    fn full(&self) -> bool {
        (!self.music_on
            || (self.music >= self.opts.music_per_round
                && self.length >= self.opts.length_per_round))
            && (!self.tmdb_on || self.tmdb >= self.opts.tmdb_per_round)
            && (!self.igdb_on || self.igdb >= self.opts.igdb_per_round)
    }

    /// Scan from `cursor` for at most `pages` pages. Returns where a later pass should resume:
    /// the page start when a quota filled mid-page (its finished items are cached by then),
    /// else the next page, `None` at the end of the history.
    fn pass(&mut self, mut cursor: Option<String>, pages: usize) -> Option<String> {
        let mut types = vec!["listen", "watch", "rating"];
        if self.igdb_on {
            types.push("game");
        }
        for _ in 0..pages {
            let query = Timeline {
                types: Some(types.clone()),
                limit: Some(self.opts.page.clamp(1, 500) as i64),
                cursor: cursor.as_deref(),
                ..Timeline::default()
            };
            // One short read under the mutex per page, never across pages.
            let page = self.state.with_state(|| {
                queries::timeline(&self.live.db, &query, None).and_then(|(events, next)| {
                    let mut wanted = Vec::new();
                    for event in events {
                        let event_at = event.started_at;
                        // A listen can need two answers: its album cover and its track length.
                        for target in [target_for(&event), length_target_for(&event)]
                            .into_iter()
                            .flatten()
                        {
                            let on = match target.provider {
                                "tmdb" => self.tmdb_on,
                                "igdb" => self.igdb_on,
                                _ => self.music_on,
                            };
                            let key = target.key();
                            if !on || self.seen.contains(&key) {
                                continue;
                            }
                            if self.cache_would_refuse(&target, event_at) {
                                continue;
                            }
                            let answered = if target.kind == "track_length" {
                                kapi_store::track_length::get(&self.live.db, &key)?
                                    .is_some_and(|entry| entry.is_live(self.now))
                            } else {
                                kapi_store::media::cached(&self.live.db, &key)?
                                    .is_some_and(|entry| fresh(&entry, self.now, self.lastfm_key))
                            };
                            if answered {
                                // Answered already; remembered so that its twins skip the lookup too.
                                self.seen.insert(key);
                                continue;
                            }
                            wanted.push(Candidate {
                                event_id: event.id.clone(),
                                event_at,
                                target,
                                key,
                            });
                        }
                    }
                    Ok((wanted, next))
                })
            });
            let Ok((wanted, next)) = page else {
                return cursor;
            };
            let start = cursor.clone();
            for candidate in wanted {
                let quota = if candidate.target.provider == "tmdb" {
                    (&mut self.tmdb, self.opts.tmdb_per_round)
                } else if candidate.target.provider == "igdb" {
                    (&mut self.igdb, self.opts.igdb_per_round)
                } else if candidate.target.kind == "track_length" {
                    (&mut self.length, self.opts.length_per_round)
                } else {
                    (&mut self.music, self.opts.music_per_round)
                };
                if *quota.0 >= quota.1 || !self.seen.insert(candidate.key.clone()) {
                    continue;
                }
                *quota.0 += 1;
                self.found.push(candidate);
            }
            if self.full() {
                return start;
            }
            cursor = Some(next?);
        }
        cursor
    }
}

/// Blocking: decide whether to run and what to match. `None`: nothing to do or not allowed.
fn plan(state: &Arc<AppState>, opts: &AutoOptions) -> Option<Plan> {
    state.cfg.media.backend.as_ref()?;
    let live = state.live()?;
    let (config, token, igdb_creds, enabled, paused, revision, cursor, lastfm_key, floor) =
        state.with_state(|| {
            let value = stored(&live.db);
            Some((
                media_config(&live.db).ok()?,
                live.db.has_secret(MEDIA_SECRET).ok()?,
                live.db.has_secret(IGDB_CLIENT_ID_SECRET).ok()?
                    && live.db.has_secret(IGDB_CLIENT_SECRET_SECRET).ok()?,
                value.get("enabled").and_then(Value::as_bool) != Some(false),
                live.ingest.is_paused().ok()?,
                revision(state),
                value
                    .get("cursor")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                live.db.has_secret(LASTFM_SECRET).unwrap_or(false),
                kapi_store::media::floor(&live.db).ok()?,
            ))
        })?;
    let (tmdb_on, music_on, igdb_on) = (
        config.tmdb && token,
        config.music,
        config.igdb && igdb_creds,
    );
    if !enabled || paused || !(tmdb_on || music_on || igdb_on) {
        return None;
    }
    let mut scan = Scan {
        state,
        live: &live,
        opts,
        now: clock_seconds(&state.cfg.clock),
        tmdb_on,
        music_on,
        igdb_on,
        lastfm_key,
        floor,
        seen: HashSet::new(),
        found: Vec::new(),
        music: 0,
        length: 0,
        tmdb: 0,
        igdb: 0,
    };
    // New events first (they sit at the top), then the backlog from where the last round stopped.
    if cursor.is_some() {
        scan.pass(None, 1);
    }
    let next = if scan.full() {
        cursor
    } else {
        scan.pass(cursor, opts.scan_pages)
    };
    Some(Plan {
        policy: MediaPolicySnapshot {
            gen: live.gen,
            config,
            revision,
        },
        candidates: scan.found,
        cursor: next,
    })
}

// ---- one item --------------------------------------------------------------------------------

enum Item {
    /// Written; carries the stored status and reason.
    Stored(Value),
    /// Another writer answered meanwhile (a manual enrich), nothing fetched.
    Known,
    /// Settings, vault, pause or event changed underneath: end the round quietly.
    Stale,
    /// The provider is rate-limited.
    Limited,
    Failed(&'static str),
}

/// Under the mutex: same unlocked vault (`UnlockGen`), same media settings and revision,
/// job not switched off, collectors not paused, and the exact event still carries the same target.
fn verify(state: &Arc<AppState>, plan: &Plan, candidate: &Candidate) -> Result<Arc<Live>, Item> {
    verify_media_enrich(
        state,
        MediaVerifyScope::BackgroundAuto {
            event_id: &candidate.event_id,
        },
        &plan.policy,
        Some(&candidate.target),
    )
    .map_err(|_| Item::Stale)
}

async fn process(state: &Arc<AppState>, plan: &Arc<Plan>, candidate: &Arc<Candidate>) -> Item {
    let Some(backend) = state.cfg.media.backend.clone() else {
        return Item::Stale;
    };
    let task = {
        let (worker, shared, item, b) = (
            Arc::clone(state),
            Arc::clone(plan),
            Arc::clone(candidate),
            Arc::clone(&backend),
        );
        let planned = blocking(move || {
            worker.with_state(|| {
                let live = verify(&worker, &shared, &item)?;
                match b.plan_enrich(&live.db, &item.key, &item.target.to_value()) {
                    Ok(MediaPlan::Ready(_)) => Ok(PlanStep::Done(Item::Known)),
                    Ok(MediaPlan::Fetch(task)) => Ok(PlanStep::Io(task)),
                    Err(MediaFail::RateLimited) => Err(Item::Limited),
                    Err(MediaFail::Other) => Err(Item::Failed("plan_failed")),
                }
            })
        })
        .await;
        match planned {
            Ok(Ok(PlanStep::Done(item))) => return item,
            Ok(Ok(PlanStep::Io(task))) => task,
            Ok(Err(item)) => return item,
            Err(_) => return Item::Failed("internal"),
        }
    };
    let fetched = match backend.fetch_enrich(task).await {
        Ok(fetched) => fetched,
        Err(MediaFail::RateLimited) => return Item::Limited,
        Err(MediaFail::Other) => return Item::Failed("fetch_failed"),
    };
    let (worker, shared, item, b) = (
        Arc::clone(state),
        Arc::clone(plan),
        Arc::clone(candidate),
        Arc::clone(&backend),
    );
    let committed = blocking(move || {
        worker.with_state(|| {
            let live = verify(&worker, &shared, &item)?;
            match b.commit_enrich(&live.db, fetched, item.event_at) {
                Ok(metadata) => Ok(Item::Stored(metadata)),
                // The cache is bounded (`kapi_store::media::MAX_ENTRIES`): a full cache makes
                // room for newer events only, and planning skips older ones, so this is a store
                // failure.
                Err(_) => Err(Item::Failed("commit_failed")),
            }
        })
    })
    .await;
    match committed {
        Ok(Ok(item) | Err(item)) => item,
        Err(_) => Item::Failed("internal"),
    }
}

// ---- one round -------------------------------------------------------------------------------

#[derive(Default)]
struct Breaker {
    streak: u32,
    open: bool,
}

impl Breaker {
    fn record(&mut self, unavailable: bool) {
        self.streak = if unavailable { self.streak + 1 } else { 0 };
        self.open |= self.streak >= 3;
    }
}

fn save(
    state: &Arc<AppState>,
    plan: &Plan,
    processed: usize,
    error: Option<&'static str>,
    results: &Tally,
    rejected: Option<&str>,
    limited: Option<&Value>,
) {
    state.with_state(|| {
        // The vault must be the one the round started on; a toggle made meanwhile is preserved.
        let Some(live) = state.live().filter(|live| live.gen == plan.policy.gen) else {
            return;
        };
        let mut value = stored(&live.db);
        let total = value
            .get("total_processed")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        value["last_round_at"] = json!(clock_seconds(&state.cfg.clock));
        value["last_round_processed"] = json!(processed as u64);
        value["total_processed"] = json!(total + processed as u64);
        value["last_error"] = error.map_or(Value::Null, |code| json!(code));
        let mut total = Tally::from_value(value.get("total_results"));
        total.merge(results);
        value["last_results"] = results.to_value();
        value["total_results"] = total.to_value();
        // Kept until a round that stored something without an `unsafe_url` clears it.
        if rejected.is_some() {
            value["last_rejected_host"] = json!(rejected);
        } else if processed > 0 && !results.unavailable.contains_key("unsafe_url") {
            value["last_rejected_host"] = Value::Null;
        }
        // The latest provider rate limit (host name, status code, wait; never content), kept as the
        // history of what the last limited round ran into.
        if let Some(limit) = limited {
            value["last_limited"] = limit.clone();
        }
        value["cursor"] = plan.cursor.as_deref().map_or(Value::Null, |c| json!(c));
        let _ = live.db.transaction(|c| c.put_setting_json(SETTING, &value));
    });
}

/// One full round (callable directly: tests drive it with a fake backend and clock).
pub async fn round(state: &Arc<AppState>, opts: &AutoOptions) -> Report {
    let planner = Arc::clone(state);
    let options = opts.clone();
    let planned = blocking(move || plan(&planner, &options)).await;
    let Ok(Some(plan)) = planned else {
        return SKIPPED;
    };
    let plan = Arc::new(plan);
    let (mut tmdb, mut music, mut igdb) =
        (Breaker::default(), Breaker::default(), Breaker::default());
    let mut processed = 0;
    let mut error: Option<&'static str> = None;
    let mut results = Tally::default();
    let mut rejected: Option<String> = None;
    let mut limited: Option<Value> = None;
    let attempted = !plan.candidates.is_empty();
    for candidate in &plan.candidates {
        let is_tmdb = candidate.target.provider == "tmdb";
        let is_igdb = candidate.target.provider == "igdb";
        let breaker = if is_tmdb {
            &mut tmdb
        } else if is_igdb {
            &mut igdb
        } else {
            &mut music
        };
        if breaker.open {
            continue;
        }
        let item = Arc::new(candidate.clone());
        match process(state, &plan, &item).await {
            Item::Stale => {
                return finish(
                    state,
                    &plan,
                    processed,
                    error,
                    true,
                    &results,
                    (rejected, limited),
                )
                .await
            }
            Item::Known => continue,
            Item::Limited => {
                breaker.open = true;
                error = Some("rate_limited");
            }
            Item::Failed(code) => {
                error = Some(code);
                if code == "commit_failed" {
                    break;
                }
                breaker.open = true;
            }
            Item::Stored(metadata) => {
                processed += 1;
                // Track lengths are not covers: the cover tally stays about covers.
                if candidate.target.kind != "track_length" {
                    results.add(&metadata);
                }
                if let Some(host) = metadata.get("rejected_host").and_then(Value::as_str) {
                    rejected = Some(host.to_owned());
                }
                if let Some(host) = limit_host(&metadata) {
                    limited = Some(json!({
                        "host": host,
                        "status": metadata.get("limited_status").and_then(Value::as_str).filter(|s| limit_status(s)),
                        "wait_seconds": metadata.get("retry_in").and_then(Value::as_u64).map_or(0, |n| n.min(3600)),
                        "at": clock_seconds(&state.cfg.clock),
                    }));
                }
                let unavailable =
                    metadata.get("status").and_then(Value::as_str) == Some("unavailable");
                breaker.record(unavailable);
                if unavailable {
                    error = Some(match metadata.get("reason").and_then(Value::as_str) {
                        Some("rate_limited") => {
                            breaker.open = true;
                            "rate_limited"
                        }
                        Some(reason) => known_reason(reason),
                        None => "unavailable",
                    });
                }
            }
        }
        if is_tmdb && !opts.tmdb_gap.is_zero() {
            tokio::time::sleep(opts.tmdb_gap).await;
        }
        if is_igdb && !opts.igdb_gap.is_zero() {
            tokio::time::sleep(opts.igdb_gap).await;
        }
    }
    finish(
        state,
        &plan,
        processed,
        error,
        attempted,
        &results,
        (rejected, limited),
    )
    .await
}

/// The host name a rate-limited answer reports (only the plain host characters).
fn limit_host(metadata: &Value) -> Option<&str> {
    metadata
        .get("limited_host")
        .and_then(Value::as_str)
        .filter(|h| {
            !h.is_empty()
                && h.len() <= 253
                && h.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
                })
        })
}

fn limit_status(status: &str) -> bool {
    matches!(status, "429" | "503" | "lastfm_29")
}

/// Reasons are content-free codes from `kapi-sources::media`; the stored text is one of these.
fn known_reason(reason: &str) -> &'static str {
    [
        "rate_limited",
        "unsafe_url",
        "unsafe_dns",
        "dns_busy",
        "dns_timeout",
        "fetch_budget",
        "response_limit",
        "invalid_response",
        "invalid_image",
        "unauthorized",
        "upstream_error",
        "internal",
    ]
    .into_iter()
    .find(|known| *known == reason)
    .unwrap_or("unavailable")
}

async fn finish(
    state: &Arc<AppState>,
    plan: &Arc<Plan>,
    processed: usize,
    error: Option<&'static str>,
    attempted: bool,
    results: &Tally,
    (rejected, limited): (Option<String>, Option<Value>),
) -> Report {
    let (worker, shared, tally) = (Arc::clone(state), Arc::clone(plan), results.clone());
    let _ = blocking(move || {
        save(
            &worker,
            &shared,
            processed,
            error,
            &tally,
            rejected.as_deref(),
            limited.as_ref(),
        )
    })
    .await;
    let outcome = match error {
        Some(code) => Outcome::Failed(code),
        None if attempted => Outcome::Worked,
        None => Outcome::Idle,
    };
    Report { outcome, processed }
}

/// Start the loop of this unlock; `None` when the server did not configure the job.
pub fn spawn(state: &Arc<AppState>) -> Option<JoinHandle<()>> {
    let opts = state.cfg.media.auto.clone()?;
    state.cfg.media.backend.as_ref()?;
    let state = Arc::clone(state);
    Some(tokio::spawn(async move {
        tokio::time::sleep(opts.start_delay).await;
        loop {
            let report = round(&state, &opts).await;
            let delay = match report.outcome {
                Outcome::Worked => opts.busy_delay,
                _ => opts.idle_delay,
            };
            tokio::time::sleep(delay).await;
        }
    }))
}
