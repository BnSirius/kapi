//! The 4.1 summary jobs behind [`SummaryBackend`] (R6): principal-owned continuations over
//! `kapi-store`'s encrypted job tables. All policy decisions (event/usage/work visibility) come
//! from `kapi-views` through [`Policy`]; a view that cannot be converted fails closed.
use crate::bridge::{kview, Policy};
use crate::runner::{SummaryBackend, SummaryFail, SummaryParams};
use kapi_store::stats::StatsQuery;
use kapi_store::summaries::SummaryQuery;
use kapi_store::summary_jobs::{JobClock, JobError, Limits, SummaryJobs};
use kapi_store::views::View;
use kapi_store::{Database, Error};
use std::sync::Arc;

pub struct StoreSummaries {
    jobs: SummaryJobs,
}

impl StoreSummaries {
    pub fn new(db: Arc<Database>, limits: Limits, clock: JobClock) -> Result<Self, Error> {
        Ok(Self {
            jobs: SummaryJobs::with(db, clock, limits)?,
        })
    }

    /// Live jobs (running or cached): tests assert "two requests, one job".
    pub fn job_count(&self) -> usize {
        self.jobs.job_count()
    }
}

fn fail(error: JobError) -> SummaryFail {
    match error {
        JobError::Missing => SummaryFail::Missing,
        JobError::Stale => SummaryFail::Stale,
        JobError::Busy => SummaryFail::Busy,
        JobError::Store(Error::Value(_)) => SummaryFail::Invalid,
        JobError::Store(Error::QueryBudget) => SummaryFail::Budget,
        JobError::Store(Error::Locked) => SummaryFail::Locked,
        JobError::Store(_) => SummaryFail::Internal,
    }
}

impl SummaryBackend for StoreSummaries {
    fn start(
        &self,
        principal: &str,
        view: &View,
        params: &SummaryParams,
    ) -> Result<String, SummaryFail> {
        let policy = Arc::new(Policy(kview(view).map_err(|_| SummaryFail::Internal)?));
        let query = SummaryQuery {
            year: params.year,
            month: params.month,
            limit: params.limit,
            device_id: params.device_id.clone(),
            zone: params.zone.clone(),
        };
        self.jobs
            .start(principal, view, policy, &query)
            .map_err(fail)
    }

    fn start_stats(
        &self,
        principal: &str,
        view: &View,
        query: &StatsQuery,
    ) -> Result<String, SummaryFail> {
        let policy = Arc::new(Policy(kview(view).map_err(|_| SummaryFail::Internal)?));
        self.jobs
            .start_stats(principal, view, policy, query)
            .map_err(fail)
    }

    fn get(&self, id: &str, principal: &str, view: &View) -> Result<(), SummaryFail> {
        self.jobs.get(id, principal, view).map_err(fail)
    }

    fn advance(&self, id: &str) -> Result<Option<String>, SummaryFail> {
        self.jobs.advance(id).map_err(fail)
    }

    fn discard(&self, id: &str) {
        self.jobs.discard(id);
    }

    fn close(&self) {
        self.jobs.close();
    }
}
