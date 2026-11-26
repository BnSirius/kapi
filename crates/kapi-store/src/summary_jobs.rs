//! Demand-driven summary jobs: bounded pages, encrypted groups, no background queue
//! (Python `store/summary_jobs.py`).
//!
//! A job is the [`Steps`] state machine of one (principal, view, parameters). Each
//! [`SummaryJobs::advance`] runs at most [`Limits::pages_per_turn`] pages, every page in its
//! own write transaction with its own SQLite VM budget; nothing runs between requests and no
//! lock is held between them. Data, policy, rule, view or device changes bump the encrypted
//! `summary_revision` counter (SQL triggers), which makes every unfinished or cached job stale.
//!
//! Callers serialize all methods under the vault mutex like Python; the internal mutex only
//! keeps the structure consistent (it is always taken before the connection, never after).
use crate::queries::ViewPolicy;
use crate::stats::StatsQuery;
use crate::summaries::{GroupLimits, Groups, Step, Steps, SummaryQuery};
use crate::views::View;
use crate::{Database, Error, Result};
use kapi_model::json_text;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

pub const PAGES_PER_TURN: usize = 8;
pub const SQL_STEPS_PER_PAGE: i64 = 2_000_000;
pub const JOB_ROWS: usize = 2_000_000;
pub const MAX_GROUPS: i64 = 250_000;
pub const MAX_GROUP_BYTES: i64 = 32 * 1024 * 1024;
pub const MAX_JOBS: usize = 4;
pub const JOB_SECONDS: f64 = 120.0;
pub const CACHE_SECONDS: f64 = 30.0;
pub const MAX_RESULT_BYTES: usize = 256 * 1024;

/// The Python module constants as a value, so tests can shrink them like `monkeypatch`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub pages_per_turn: usize,
    pub sql_steps_per_page: i64,
    pub job_rows: usize,
    pub max_groups: i64,
    pub max_group_bytes: i64,
    pub max_jobs: usize,
    pub job_seconds: f64,
    pub cache_seconds: f64,
    pub max_result_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            pages_per_turn: PAGES_PER_TURN,
            sql_steps_per_page: SQL_STEPS_PER_PAGE,
            job_rows: JOB_ROWS,
            max_groups: MAX_GROUPS,
            max_group_bytes: MAX_GROUP_BYTES,
            max_jobs: MAX_JOBS,
            job_seconds: JOB_SECONDS,
            cache_seconds: CACHE_SECONDS,
            max_result_bytes: MAX_RESULT_BYTES,
        }
    }
}

/// Monotonic seconds (Python `time.monotonic`); tests inject a manual clock.
pub type JobClock = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn monotonic_clock() -> JobClock {
    let origin = Instant::now();
    Arc::new(move || origin.elapsed().as_secs_f64())
}

pub type SharedPolicy = Arc<dyn ViewPolicy + Send + Sync>;

#[derive(Debug)]
pub enum JobError {
    /// Python `SummaryMissing` → 404.
    Missing,
    /// Python `SummaryStale` → 409.
    Stale,
    /// Python `SummaryBusy` → 429.
    Busy,
    /// Storage failure, including `QueryBudget` and `Value` (invalid request).
    Store(Error),
}

impl From<Error> for JobError {
    fn from(error: Error) -> Self {
        JobError::Store(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ViewKey {
    id: String,
    revision: i64,
    event_types: BTreeSet<String>,
    usage_kinds: BTreeSet<String>,
    rules: Vec<(String, String)>,
}

impl ViewKey {
    fn of(view: &View) -> Self {
        Self {
            id: view.id.clone(),
            revision: view.revision,
            event_types: view.event_types.clone(),
            usage_kinds: view.usage_kinds.clone(),
            rules: view.rules.clone(),
        }
    }
}

/// What a job computes: the `/v1/summary` period summary or a 7.0.1 stats request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum JobQuery {
    Summary(SummaryQuery),
    Stats(StatsQuery),
}

/// Python `SummaryJobs.key`; the request carries its time zone (P.4), so a result of another
/// zone is never reused.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JobKey {
    view: ViewKey,
    query: JobQuery,
    show_device_names: bool,
}

struct Job {
    id: String,
    principal: String,
    key: JobKey,
    revision: i64,
    expires: f64,
    steps: Steps,
    result: Option<String>,
    policy: SharedPolicy,
}

#[derive(Default)]
struct Inner {
    jobs: Vec<Job>,
}

pub struct SummaryJobs {
    db: Arc<Database>,
    clock: JobClock,
    limits: Limits,
    inner: Mutex<Inner>,
}

impl SummaryJobs {
    pub fn new(db: Arc<Database>) -> Result<Self> {
        Self::with(db, monotonic_clock(), Limits::default())
    }

    pub fn with(db: Arc<Database>, clock: JobClock, limits: Limits) -> Result<Self> {
        // A previous process's partial work has no live authorization or generator.
        db.execute("DELETE FROM summary_work", [])?;
        Ok(Self {
            db,
            clock,
            limits,
            inner: Mutex::new(Inner::default()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn revision(&self) -> Result<i64> {
        self.db.read(|c| {
            c.one(
                "SELECT revision FROM summary_revision WHERE id = 1",
                [],
                |r| r.get(0),
            )?
            .ok_or(Error::Invalid)
        })
    }

    /// Number of live jobs (running or cached).
    pub fn job_count(&self) -> usize {
        self.lock().jobs.len()
    }

    fn discard_in(&self, inner: &mut Inner, id: &str) {
        if let Some(position) = inner.jobs.iter().position(|job| job.id == id) {
            inner.jobs.remove(position);
            // Partial groups go with the job (ON DELETE CASCADE); a locked store has none.
            let _ = self
                .db
                .execute("DELETE FROM summary_work WHERE id = ?", [id]);
        }
    }

    pub fn discard(&self, id: &str) {
        let mut inner = self.lock();
        self.discard_in(&mut inner, id);
    }

    pub fn close(&self) {
        let mut inner = self.lock();
        let ids: Vec<String> = inner.jobs.iter().map(|job| job.id.clone()).collect();
        for id in ids {
            self.discard_in(&mut inner, &id);
        }
    }

    /// Start — or reuse — the job of this principal, view and request; returns its identifier.
    pub fn start(
        &self,
        principal: &str,
        view: &View,
        policy: SharedPolicy,
        query: &SummaryQuery,
    ) -> std::result::Result<String, JobError> {
        query.validate()?;
        self.start_job(principal, view, policy, JobQuery::Summary(query.clone()))
    }

    /// The same for a 7.0.1 stats request; the result is polled like a summary
    /// ([`SummaryJobs::get`]/[`SummaryJobs::advance`]).
    pub fn start_stats(
        &self,
        principal: &str,
        view: &View,
        policy: SharedPolicy,
        query: &StatsQuery,
    ) -> std::result::Result<String, JobError> {
        query.validate()?;
        self.start_job(principal, view, policy, JobQuery::Stats(query.clone()))
    }

    fn start_job(
        &self,
        principal: &str,
        view: &View,
        policy: SharedPolicy,
        query: JobQuery,
    ) -> std::result::Result<String, JobError> {
        let key = JobKey {
            view: ViewKey::of(view),
            query,
            show_device_names: view.show_device_names,
        };
        let (revision, now) = (self.revision()?, (self.clock)());
        let mut inner = self.lock();
        let mut index = 0;
        while index < inner.jobs.len() {
            let job = &inner.jobs[index];
            if job.expires <= now || job.revision != revision {
                let id = job.id.clone();
                self.discard_in(&mut inner, &id);
            } else if job.principal == principal && job.key == key {
                return Ok(job.id.clone());
            } else {
                index += 1;
            }
        }
        if inner.jobs.len() >= self.limits.max_jobs {
            // Completed cache entries must never deny admission to new work.
            if let Some(done) = inner.jobs.iter().find(|job| job.result.is_some()) {
                let id = done.id.clone();
                self.discard_in(&mut inner, &id);
            }
        }
        if inner.jobs.len() >= self.limits.max_jobs {
            return Err(JobError::Busy);
        }
        let id = kapi_crypto::ids::new_device_id().map_err(|_| Error::Invalid)?;
        let groups = Groups::sql(
            &id,
            GroupLimits {
                max_groups: self.limits.max_groups,
                max_bytes: self.limits.max_group_bytes,
            },
        );
        let steps = match &key.query {
            JobQuery::Summary(query) => Steps::new(query, view, groups, self.limits.job_rows)?,
            JobQuery::Stats(query) => Steps::stats(query, view, groups, self.limits.job_rows)?,
        };
        self.db
            .execute("INSERT INTO summary_work (id) VALUES (?)", [&id])?;
        inner.jobs.push(Job {
            id: id.clone(),
            principal: principal.to_owned(),
            key,
            revision,
            expires: now + self.limits.job_seconds,
            steps,
            result: None,
            policy,
        });
        Ok(id)
    }

    /// Check that `id` belongs to this principal and view and is neither expired nor stale.
    pub fn get(&self, id: &str, principal: &str, view: &View) -> std::result::Result<(), JobError> {
        let mut inner = self.lock();
        let Some(job) = inner
            .jobs
            .iter()
            .find(|job| job.id == id && job.principal == principal)
        else {
            return Err(JobError::Missing);
        };
        if job.key.view != ViewKey::of(view) {
            return Err(JobError::Missing);
        }
        if job.expires <= (self.clock)() || job.revision != self.revision()? {
            self.discard_in(&mut inner, id);
            return Err(JobError::Stale);
        }
        Ok(())
    }

    /// Run up to `pages_per_turn` pages; `Some(json)` when the summary is complete (and cached
    /// for `cache_seconds`), `None` while pending. Any failure discards the job.
    pub fn advance(&self, id: &str) -> std::result::Result<Option<String>, JobError> {
        let mut inner = self.lock();
        let Some(position) = inner.jobs.iter().position(|job| job.id == id) else {
            return Err(JobError::Stale);
        };
        let revision = self.revision()?;
        {
            let job = &inner.jobs[position];
            if job.revision != revision || job.expires <= (self.clock)() {
                self.discard_in(&mut inner, id);
                return Err(JobError::Stale);
            }
            if let Some(text) = &job.result {
                return Ok(Some(text.clone()));
            }
        }
        for _ in 0..self.limits.pages_per_turn {
            let outcome = self.page(&mut inner.jobs[position]);
            match outcome {
                Err(error) => {
                    self.discard_in(&mut inner, id);
                    return Err(error.into());
                }
                Ok(Some(text)) => {
                    let _ = self
                        .db
                        .execute("DELETE FROM summary_work WHERE id = ?", [id]);
                    let job = &mut inner.jobs[position];
                    job.result = Some(text.clone());
                    job.expires = (self.clock)() + self.limits.cache_seconds;
                    return Ok(Some(text));
                }
                Ok(None) => {}
            }
        }
        Ok(None)
    }

    /// One page in its own transaction and VM budget.
    fn page(&self, job: &mut Job) -> Result<Option<String>> {
        let max = self.limits.max_result_bytes;
        let steps = &mut job.steps;
        let policy: &dyn ViewPolicy = &*job.policy;
        self.db.transaction(|c| {
            c.read_budget(self.limits.sql_steps_per_page, || {
                match steps.step(c, policy)? {
                    Step::Page => Ok(None),
                    Step::Done(value) => {
                        let text = json_text(&value)?;
                        if text.len() > max {
                            return Err(Error::QueryBudget);
                        }
                        steps.flush(c)?;
                        Ok(Some(text))
                    }
                }
            })
        })
    }
}
