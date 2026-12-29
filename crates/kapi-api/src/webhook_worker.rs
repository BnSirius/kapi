//! Opt-in background HTTP webhook delivery runner (`WebhookDeliveryRunner`).
//!
//! Watches `change_log` while the vault is unlocked, signs matching events with HMAC-SHA256
//! (`X-Kapi-Signature-256` + `X-Kapi-Timestamp`), and delivers them through an injected
//! [`WebhookDeliveryBackend`] (production wires `kapi_server::webhook_transport::ReqwestWebhookTransport`).
//!
//! Lock discipline: follows the same three-phase non-blocking barrier as `media_auto.rs`:
//! 1. Plan under `AppState::with_state` (on the blocking pool), never holding any mutex or SQLite
//!    lock across `.await`.
//! 2. Re-validate the target URL (`validate_webhook_url`) and perform network delivery unlocked.
//! 3. Re-verify the unlocked vault generation (`UnlockGen`) under `AppState::with_state` and
//!    commit the updated per-webhook cursor/backoff state into `settings["webhooks.delivery_state"]`.
//!
//! Failure / backoff policy:
//! - `Delivered`: advances `last_seq` to `entry.seq` and resets `failures = 0`, `next_retry_at = 0`.
//! - `PermanentFailure` (e.g. blocked SSRF target, invalid URL, non-retryable 4xx): advances
//!   `last_seq` past the entry immediately and resets failure counters.
//! - `RetryableFailure` (e.g. timeout, network error, 408/429/5xx): increments `failures` and
//!   schedules exponential backoff `min(base_backoff * 2^(failures - 1), max_backoff)`. Once
//!   `failures >= max_attempts` (default `5`), advances `last_seq` past the poison entry and
//!   resets `failures = 0`, `next_retry_at = 0` so one broken endpoint cannot stall forever.
use crate::runner::BoxFuture;
use crate::state::AppState;
use crate::vault_session::{blocking, UnlockGen};
use kapi_store::changes::{self, ChangeEntry};
use kapi_store::webhooks::{self, WebhookDeliveryState, WebhookDeliveryTarget};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Outbound signed HTTP POST request passed to [`WebhookDeliveryBackend::deliver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookDeliveryRequest {
    pub url: String,
    pub allow_local: bool,
    pub timestamp: i64,
    pub signature: String,
    pub event_type: String,
    pub delivery_id: String,
    pub body: Vec<u8>,
}

/// Outcome of a single webhook delivery attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookDeliveryOutcome {
    /// Target accepted the webhook (`2xx`).
    Delivered,
    /// Transient failure (`408`, `429`, `5xx`, timeout, or network error); subject to backoff.
    RetryableFailure,
    /// Permanent failure (blocked SSRF target, invalid URL, or non-retryable `4xx`).
    PermanentFailure,
}

/// Transport seam for webhook delivery. Tests inject a mock; production uses reqwest with
/// connection-time DNS SSRF enforcement.
pub trait WebhookDeliveryBackend: Send + Sync {
    fn deliver(&self, req: WebhookDeliveryRequest) -> BoxFuture<'_, WebhookDeliveryOutcome>;
}

/// Pacing and retry configuration for [`WebhookDeliveryRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookDeliveryOptions {
    /// Interval between background polls of `change_log`.
    pub poll_interval: Duration,
    /// Base delay for exponential backoff after the first retryable failure.
    pub base_backoff: Duration,
    /// Upper bound on exponential backoff delay.
    pub max_backoff: Duration,
    /// Consecutive retryable failures on a single change entry before advancing `last_seq` past
    /// it and resetting `failures` so a poison item does not stall the cursor indefinitely.
    pub max_attempts: u32,
    /// Maximum `change_log` rows scanned per webhook per tick.
    pub batch_size: usize,
}

impl Default for WebhookDeliveryOptions {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(300),
            max_attempts: 5,
            batch_size: 50,
        }
    }
}

/// Summary of one [`run_once`] tick (useful for deterministic tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickReport {
    pub delivered: usize,
    pub retryable_failures: usize,
    pub permanent_failures: usize,
    pub skipped: usize,
    pub dropped_poison: usize,
}

/// Background webhook delivery worker namespace.
pub struct WebhookDeliveryRunner;

impl WebhookDeliveryRunner {
    /// Run a single deterministic delivery tick against `backend`.
    pub async fn run_once(
        state: &Arc<AppState>,
        backend: &dyn WebhookDeliveryBackend,
        opts: &WebhookDeliveryOptions,
    ) -> TickReport {
        run_once(state, backend, opts).await
    }

    /// Spawn the background poll loop for this unlock; returns `None` when no backend is
    /// configured on `state.cfg.webhook_backend`.
    pub fn spawn(state: &Arc<AppState>) -> Option<JoinHandle<()>> {
        spawn(state)
    }
}

enum NextStep {
    Done {
        skipped: usize,
    },
    Deliver {
        entry: ChangeEntry,
        cursor: WebhookDeliveryState,
        timestamp: i64,
        skipped: usize,
    },
}

fn backoff_seconds(opts: &WebhookDeliveryOptions, failures: u32) -> i64 {
    let base = opts.base_backoff.as_secs();
    let max = opts.max_backoff.as_secs().max(base);
    if base == 0 {
        return 0;
    }
    let shift = failures.saturating_sub(1).min(20);
    let factor = 1_u64 << shift;
    base.saturating_mul(factor).min(max).min(i64::MAX as u64) as i64
}

fn plan_next_for_target(
    state: &Arc<AppState>,
    gen: UnlockGen,
    target: &WebhookDeliveryTarget,
    batch_size: usize,
) -> Option<NextStep> {
    state.with_state(|| {
        let live = state.live().filter(|l| l.gen == gen)?;
        if !webhooks::is_webhook_active(&live.db, &target.id, target.updated_at).unwrap_or(false) {
            return Some(NextStep::Done { skipped: 0 });
        }
        let now = state.clock().micros().div_euclid(1_000_000);
        let mut cursor = match webhooks::load_delivery_state(&live.db, &target.id).ok()? {
            Some(c) => c,
            None => {
                // Legacy webhook without delivery state: initialize cursor to latest seq so
                // historical events are never replayed.
                let latest = changes::latest_change_seq(&live.db).ok()?;
                let init = WebhookDeliveryState {
                    last_seq: latest,
                    failures: 0,
                    next_retry_at: 0,
                };
                let _ = webhooks::save_delivery_state_if_active(
                    &live.db,
                    &target.id,
                    target.updated_at,
                    &init,
                );
                return Some(NextStep::Done { skipped: 0 });
            }
        };
        if cursor.next_retry_at > now {
            return Some(NextStep::Done { skipped: 0 });
        }
        let entries =
            changes::list_raw_changes_after(&live.db, cursor.last_seq, batch_size.max(1)).ok()?;
        if entries.is_empty() {
            return Some(NextStep::Done { skipped: 0 });
        }
        let mut skipped = 0_usize;
        let mut last_skipped_seq: Option<i64> = None;
        for entry in entries {
            if target.events.iter().any(|ev| ev == &entry.kind) {
                if let Some(seq) = last_skipped_seq {
                    cursor.last_seq = seq;
                    cursor.failures = 0;
                    cursor.next_retry_at = 0;
                    match webhooks::save_delivery_state_if_active(
                        &live.db,
                        &target.id,
                        target.updated_at,
                        &cursor,
                    ) {
                        Ok(true) => {}
                        Ok(false) | Err(_) => return Some(NextStep::Done { skipped: 0 }),
                    }
                }
                return Some(NextStep::Deliver {
                    entry,
                    cursor,
                    timestamp: now,
                    skipped,
                });
            }
            skipped += 1;
            last_skipped_seq = Some(entry.seq);
        }
        if let Some(seq) = last_skipped_seq {
            let advanced = WebhookDeliveryState {
                last_seq: seq,
                failures: 0,
                next_retry_at: 0,
            };
            if !matches!(
                webhooks::save_delivery_state_if_active(
                    &live.db,
                    &target.id,
                    target.updated_at,
                    &advanced
                ),
                Ok(true)
            ) {
                return Some(NextStep::Done { skipped: 0 });
            }
        }
        Some(NextStep::Done { skipped })
    })
}

struct TargetRef<'a> {
    id: &'a str,
    updated_at: i64,
}

fn commit_outcome(
    state: &Arc<AppState>,
    gen: UnlockGen,
    target: TargetRef<'_>,
    entry_seq: i64,
    cursor: &WebhookDeliveryState,
    outcome: WebhookDeliveryOutcome,
    opts: &WebhookDeliveryOptions,
) -> Option<(bool, bool)> {
    state.with_state(|| {
        let live = state.live().filter(|l| l.gen == gen)?;
        let now = state.clock().micros().div_euclid(1_000_000);
        let max_attempts = opts.max_attempts.max(1);
        let (next_state, advanced, dropped_poison) = match outcome {
            WebhookDeliveryOutcome::Delivered | WebhookDeliveryOutcome::PermanentFailure => (
                WebhookDeliveryState {
                    last_seq: entry_seq,
                    failures: 0,
                    next_retry_at: 0,
                },
                true,
                false,
            ),
            WebhookDeliveryOutcome::RetryableFailure => {
                let failures = cursor.failures.saturating_add(1);
                if failures >= max_attempts {
                    (
                        WebhookDeliveryState {
                            last_seq: entry_seq,
                            failures: 0,
                            next_retry_at: 0,
                        },
                        true,
                        true,
                    )
                } else {
                    let delay = backoff_seconds(opts, failures);
                    (
                        WebhookDeliveryState {
                            last_seq: cursor.last_seq,
                            failures,
                            next_retry_at: now.saturating_add(delay),
                        },
                        false,
                        false,
                    )
                }
            }
        };
        // Propagate persistence failure or hook deactivation: stop delivering for this target
        // until the next tick instead of re-sending the same entry in a loop.
        match webhooks::save_delivery_state_if_active(
            &live.db,
            target.id,
            target.updated_at,
            &next_state,
        ) {
            Ok(true) => Some((advanced, dropped_poison)),
            Ok(false) | Err(_) => Some((false, false)),
        }
    })
}

/// Run one deterministic delivery pass across all enabled webhooks.
///
/// Safe to call directly in tests without spawning the background task. Exits cleanly without
/// writing if the vault is locked or closing.
pub async fn run_once(
    state: &Arc<AppState>,
    backend: &dyn WebhookDeliveryBackend,
    opts: &WebhookDeliveryOptions,
) -> TickReport {
    let mut report = TickReport::default();
    let batch_size = opts.batch_size.max(1);

    let planner = Arc::clone(state);
    let Ok(Some((gen, targets))) = blocking(move || {
        planner.with_state(|| {
            let live = planner.live()?;
            let targets = webhooks::list_enabled_webhooks(&live.db).ok()?;
            Some((live.gen, targets))
        })
    })
    .await
    else {
        return report;
    };

    for target in targets {
        for _ in 0..batch_size {
            let planner = Arc::clone(state);
            let target_clone = target.clone();
            let Ok(Some(step)) =
                blocking(move || plan_next_for_target(&planner, gen, &target_clone, batch_size))
                    .await
            else {
                // Vault locked or closing: stop cleanly without writing.
                return report;
            };

            let (entry, cursor, timestamp) = match step {
                NextStep::Done { skipped } => {
                    report.skipped += skipped;
                    break;
                }
                NextStep::Deliver {
                    entry,
                    cursor,
                    timestamp,
                    skipped,
                } => {
                    report.skipped += skipped;
                    (entry, cursor, timestamp)
                }
            };

            // Phase 2: unlocked delivery. Re-check vault liveness before outbound work.
            if !state.live().is_some_and(|l| l.gen == gen) {
                return report;
            }

            let outcome = if webhooks::validate_webhook_url(&target.url, target.allow_local)
                .is_err()
            {
                WebhookDeliveryOutcome::PermanentFailure
            } else {
                let payload = json!({
                    "event": entry.kind,
                    "id": entry.id,
                    "seq": entry.seq,
                    "created_at": entry.created_at,
                    "delivered_at": timestamp,
                });
                match serde_json::to_vec(&payload) {
                    Ok(body) => {
                        match webhooks::sign_payload(target.secret_hex.as_str(), timestamp, &body) {
                            Ok(signature) => {
                                let req = WebhookDeliveryRequest {
                                    url: target.url.clone(),
                                    allow_local: target.allow_local,
                                    timestamp,
                                    signature,
                                    event_type: entry.kind.clone(),
                                    delivery_id: format!("{}:{}", target.id, entry.seq),
                                    body,
                                };
                                backend.deliver(req).await
                            }
                            Err(_) => WebhookDeliveryOutcome::PermanentFailure,
                        }
                    }
                    Err(_) => WebhookDeliveryOutcome::PermanentFailure,
                }
            };

            // Phase 3: re-verify vault generation and commit state under mutex.
            let committer = Arc::clone(state);
            let webhook_id = target.id.clone();
            let expected_updated_at = target.updated_at;
            let opts_clone = opts.clone();
            let entry_seq = entry.seq;
            let Ok(Some((advanced, dropped_poison))) = blocking(move || {
                commit_outcome(
                    &committer,
                    gen,
                    TargetRef {
                        id: &webhook_id,
                        updated_at: expected_updated_at,
                    },
                    entry_seq,
                    &cursor,
                    outcome,
                    &opts_clone,
                )
            })
            .await
            else {
                // Vault locked or closing during delivery: stop without writing.
                return report;
            };

            match outcome {
                WebhookDeliveryOutcome::Delivered => report.delivered += 1,
                WebhookDeliveryOutcome::PermanentFailure => report.permanent_failures += 1,
                WebhookDeliveryOutcome::RetryableFailure => {
                    report.retryable_failures += 1;
                    if dropped_poison {
                        report.dropped_poison += 1;
                    }
                }
            }

            if !advanced {
                // Entered backoff for this webhook; stop processing further events for it this tick.
                break;
            }
        }
    }

    report
}

/// Start the background webhook delivery loop for this unlock; returns `None` when no backend is
/// configured on [`crate::state::Config::webhook_backend`].
pub fn spawn(state: &Arc<AppState>) -> Option<JoinHandle<()>> {
    let backend = state.cfg.webhook_backend.clone()?;
    let opts = state.cfg.webhook_options.clone();
    let state = Arc::clone(state);
    Some(tokio::spawn(async move {
        let interval = opts.poll_interval.max(Duration::from_millis(50));
        loop {
            tokio::time::sleep(interval).await;
            if state.live().is_none() {
                break;
            }
            let _ = run_once(&state, backend.as_ref(), &opts).await;
        }
    }))
}
