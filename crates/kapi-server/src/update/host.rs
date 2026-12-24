//! HTTP API host adapter and background update-check loop.
use super::{unix_now, Updater};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Minimum gap between two manual checks ("Şimdi denetle"), server-wide.
pub const MANUAL_CHECK_GAP_SECONDS: i64 = 60;

/// The API's view ([`kapi_api::update_routes::UpdateHost`]).
pub struct ApiHost {
    updater: Arc<Updater>,
    /// Unix time of the last manual check that ran (server-wide rate limit).
    last_manual: Mutex<Option<i64>>,
}

impl ApiHost {
    pub fn new(updater: Arc<Updater>) -> Self {
        Self {
            updater,
            last_manual: Mutex::new(None),
        }
    }

    /// One manual check at `now` (unix seconds): the same [`Updater::check`] the background task
    /// uses (fetch, signature, expiry, anti-rollback, stored result). Refused while the setting
    /// is off, and at most one per [`MANUAL_CHECK_GAP_SECONDS`]. A build with the placeholder key
    /// makes no request and does not use up the budget; its status carries `error: "no_key"`.
    pub fn check_now_at(&self, now: i64) -> kapi_api::update_routes::CheckNow {
        use kapi_api::update_routes::CheckNow;
        if !self.updater.enabled() {
            return CheckNow::Disabled;
        }
        if !self.updater.placeholder() {
            let mut last = self.last_manual.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = *last {
                let wait = at + MANUAL_CHECK_GAP_SECONDS - now;
                if (1..=MANUAL_CHECK_GAP_SECONDS).contains(&wait) {
                    return CheckNow::TooSoon {
                        retry_after_s: wait as u64,
                    };
                }
            }
            *last = Some(now);
        }
        // the outcome (incl. a failure code) is stored in the status the answer carries
        let _ = self.updater.check(now);
        CheckNow::Done(self.updater.status_json())
    }
}

impl kapi_api::update_routes::UpdateHost for ApiHost {
    fn status(&self) -> Value {
        self.updater.status_json()
    }

    fn set_enabled(&self, enabled: bool) -> Option<Value> {
        self.updater.set_enabled(enabled).ok()?;
        Some(self.updater.status_json())
    }

    fn check_now(&self) -> kapi_api::update_routes::CheckNow {
        self.check_now_at(unix_now())
    }
}

/// The background task of `kapi serve`: wakes up when the next check is due (first check shortly
/// after start) and does nothing while the setting is off. The fetch runs on the blocking pool,
/// so it never stalls the server.
pub async fn background(updater: Arc<Updater>) {
    // let the server settle first
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        let worker = Arc::clone(&updater);
        let wait = tokio::task::spawn_blocking(move || {
            let _ = worker.check_if_due(unix_now());
            worker.seconds_until_due(unix_now())
        })
        .await
        .unwrap_or(3600);
        tokio::time::sleep(Duration::from_secs(wait.max(60) as u64)).await;
    }
}
