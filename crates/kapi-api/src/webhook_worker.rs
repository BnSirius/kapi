//! Opt-in background HTTP webhook delivery runner (`WebhookDeliveryRunner`).
//!
//! Watches `change_log` while the vault is unlocked, signs matching events with HMAC-SHA256
//! (`X-Kapi-Signature-256` + `X-Kapi-Timestamp`), and delivers them through an injected
//! [`WebhookDeliveryBackend`] (production wires `kapi_server::webhook_transport::ReqwestWebhookTransport`).
//!
//! Lock discipline: follows the same three-phase non-blocking barrier as `media_auto.rs`:
//! 1. Plan under `AppState::with_state` (on the blocking pool), never holding any mutex or SQLite
//!    lock across `.await`.
//! 2. Re-validate the target URL (`validate_webhook_url`) and perform network delivery unlocked
//!    (racing against per-webhook cancellation so delete/disable/lock aborts in-flight delivery).
//! 3. Re-verify the unlocked vault generation (`UnlockGen`) and cancellation state under
//!    `AppState::with_state` and commit the updated per-webhook cursor/backoff state into
//!    `webhook_delivery_state`.
//!
//! Failure / backoff policy:
//! - `Delivered`: advances `last_seq` to `entry.seq` and resets `failures = 0`, `next_retry_at = 0`.
//! - `PermanentFailure` (e.g. blocked SSRF target, invalid URL, non-retryable 4xx): advances
//!   `last_seq` past the entry immediately and resets failure counters.
//! - `RetryableFailure` (e.g. timeout, network error, 408/429/5xx): increments `failures` and
//!   schedules exponential backoff `min(base_backoff * 2^(failures - 1), max_backoff)`. Once
//!   `failures >= max_attempts` (default `5`), advances `last_seq` past the poison entry and
//!   resets `failures = 0`, `next_retry_at = 0` so one broken endpoint cannot stall forever.
use crate::bridge::{kview, Policy};
use crate::runner::BoxFuture;
use crate::sessions::lock;
use crate::state::AppState;
use crate::vault_session::{blocking, UnlockGen};
use kapi_store::changes::{self, RawChangeEntry};
use kapi_store::queries::ViewPolicy;
use kapi_store::views::ViewStore;
use kapi_store::webhooks::{self, WebhookDeliveryState, WebhookDeliveryTarget};
use serde_json::json;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

/// Outbound signed HTTP POST request passed to [`WebhookDeliveryBackend::deliver`].
///
/// Redacts `url`, `signature`, and raw `body` in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookDeliveryRequest {
    pub url: String,
    pub allow_local: bool,
    pub timestamp: i64,
    pub signature: String,
    pub event_type: String,
    pub delivery_id: String,
    pub body: Vec<u8>,
}

impl fmt::Debug for WebhookDeliveryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDeliveryRequest")
            .field("url", &"<redacted>")
            .field("allow_local", &self.allow_local)
            .field("timestamp", &self.timestamp)
            .field("signature", &"<redacted>")
            .field("event_type", &self.event_type)
            .field("delivery_id", &self.delivery_id)
            .field("body_len", &self.body.len())
            .finish()
    }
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

/// Runtime state of the outbound webhook HTTP transport (`KAPI-312`).
///
/// Combines transport availability and backend ownership into a single enum so invalid states
/// (such as `InitFailed` paired with a live backend) are unrepresentable.
#[derive(Default)]
pub enum WebhookTransport {
    /// Disabled by runtime profile or configuration (e.g. demo mode or tests).
    #[default]
    Disabled,
    /// Transport initialized and ready for background webhook delivery.
    Ready(Arc<dyn WebhookDeliveryBackend>),
    /// Transport initialization failed at startup; background delivery is unavailable.
    InitFailed,
}

impl WebhookTransport {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Ready(_) => "ready",
            Self::InitFailed => "init_failed",
        }
    }

    pub fn backend(&self) -> Option<Arc<dyn WebhookDeliveryBackend>> {
        match self {
            Self::Ready(backend) => Some(Arc::clone(backend)),
            Self::Disabled | Self::InitFailed => None,
        }
    }
}

/// Per-webhook cancellation channels so deleting/disabling a webhook or locking the vault
/// immediately aborts planned or in-flight deliveries without holding any lock across I/O.
#[derive(Default)]
pub struct WebhookCancellations {
    channels: Mutex<HashMap<String, watch::Sender<u64>>>,
}

impl WebhookCancellations {
    /// Subscribe to cancellation notifications for `webhook_id`.
    pub fn subscribe(&self, webhook_id: &str) -> watch::Receiver<u64> {
        let mut map = lock(&self.channels);
        let tx = map
            .entry(webhook_id.to_owned())
            .or_insert_with(|| watch::channel(0).0);
        tx.subscribe()
    }

    /// Signal cancellation for a single webhook (e.g. on delete or disable).
    pub fn cancel(&self, webhook_id: &str) {
        let mut map = lock(&self.channels);
        if let Some(tx) = map.get(webhook_id) {
            let next = tx.borrow().wrapping_add(1);
            let _ = tx.send(next);
            if tx.receiver_count() == 0 {
                map.remove(webhook_id);
            }
        }
    }

    /// Signal cancellation for all webhooks (e.g. on vault lock / close).
    pub fn cancel_all(&self) {
        let mut map = lock(&self.channels);
        for tx in map.values() {
            let next = tx.borrow().wrapping_add(1);
            let _ = tx.send(next);
        }
        map.clear();
    }

    /// Remove the channel entry once no active delivery loop is subscribed.
    pub fn prune_if_unused(&self, webhook_id: &str) {
        let mut map = lock(&self.channels);
        if map
            .get(webhook_id)
            .is_some_and(|tx| tx.receiver_count() == 0)
        {
            map.remove(webhook_id);
        }
    }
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
    /// Maximum number of webhook targets processed concurrently within a single tick (`KAPI-303`).
    /// Events for any individual webhook remain strictly sequential.
    pub max_concurrency: usize,
}

impl Default for WebhookDeliveryOptions {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(300),
            max_attempts: 5,
            batch_size: 50,
            max_concurrency: 4,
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

impl TickReport {
    fn merge(&mut self, other: Self) {
        self.delivered += other.delivered;
        self.retryable_failures += other.retryable_failures;
        self.permanent_failures += other.permanent_failures;
        self.skipped += other.skipped;
        self.dropped_poison += other.dropped_poison;
    }
}

/// Background webhook delivery worker namespace.
pub struct WebhookDeliveryRunner;

impl WebhookDeliveryRunner {
    /// Run a single deterministic delivery tick against `backend`.
    pub async fn run_once(
        state: &Arc<AppState>,
        backend: Arc<dyn WebhookDeliveryBackend>,
        opts: &WebhookDeliveryOptions,
    ) -> TickReport {
        run_once(state, backend, opts).await
    }

    /// Spawn the background poll loop for this unlock; returns `None` when no backend is
    /// configured on `state.cfg.webhook_transport`.
    pub fn spawn(state: &Arc<AppState>) -> Option<JoinHandle<()>> {
        spawn(state)
    }
}

enum NextStep {
    Done {
        skipped: usize,
    },
    Deliver {
        entry: RawChangeEntry,
        cursor: WebhookDeliveryState,
        timestamp: i64,
        skipped: usize,
        cancel_rx: watch::Receiver<u64>,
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
        // Subscribe BEFORE checking `is_webhook_active` inside the same `with_state` critical
        // section as `delete_webhook` and `close`, closing the TOCTOU window (`KAPI-304`).
        let cancel_rx = state.webhook_cancellations.subscribe(&target.id);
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
        let (scoped_view, scoped_policy) = match target.view_id.as_deref() {
            Some(vid) => {
                // Fail closed if the bound view was deleted or disabled (`KAPI-301`).
                let Ok(view) = ViewStore::new(&live.db).resolve(vid) else {
                    return Some(NextStep::Done { skipped: 0 });
                };
                let Ok(kv) = kview(&view) else {
                    return Some(NextStep::Done { skipped: 0 });
                };
                (Some(view), Some(Policy(kv)))
            }
            None => (None, None),
        };
        let entries =
            changes::list_raw_changes_after(&live.db, cursor.last_seq, batch_size.max(1)).ok()?;
        if entries.is_empty() {
            return Some(NextStep::Done { skipped: 0 });
        }
        let visibility = changes::ChangeVisibility::for_webhook(
            scoped_view.as_ref(),
            scoped_policy.as_ref().map(|p| p as &dyn ViewPolicy),
        );
        let mut skipped = 0_usize;
        let mut last_skipped_seq: Option<i64> = None;
        for entry in entries {
            let allowed = if target.events.iter().any(|ev| ev == &entry.kind) {
                match live.db.read(|c| visibility.is_visible(c, &entry)) {
                    Ok(visible) => visible,
                    // Preserve cursor on transient DB errors so the entry is retried next round.
                    Err(_) => return Some(NextStep::Done { skipped: 0 }),
                }
            } else {
                false
            };
            if allowed {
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
                    cancel_rx,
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

async fn run_target(
    state: Arc<AppState>,
    backend: Arc<dyn WebhookDeliveryBackend>,
    opts: WebhookDeliveryOptions,
    gen: UnlockGen,
    target: WebhookDeliveryTarget,
) -> TickReport {
    let mut report = TickReport::default();
    let batch_size = opts.batch_size.max(1);

    for _ in 0..batch_size {
        let planner = Arc::clone(&state);
        let target_clone = target.clone();
        let Ok(Some(step)) =
            blocking(move || plan_next_for_target(&planner, gen, &target_clone, batch_size)).await
        else {
            // Vault locked or closing: stop cleanly without writing.
            break;
        };

        let (entry, cursor, timestamp, mut cancel_rx) = match step {
            NextStep::Done { skipped } => {
                report.skipped += skipped;
                break;
            }
            NextStep::Deliver {
                entry,
                cursor,
                timestamp,
                skipped,
                cancel_rx,
            } => {
                report.skipped += skipped;
                (entry, cursor, timestamp, cancel_rx)
            }
        };

        // Phase 2: unlocked delivery. Re-check cancellation and vault liveness before outbound work.
        if cancel_rx.has_changed().unwrap_or(true) || !state.live().is_some_and(|l| l.gen == gen) {
            break;
        }

        let outcome = if webhooks::validate_webhook_url(&target.url, target.allow_local).is_err() {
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
                            tokio::select! {
                                biased;
                                _ = cancel_rx.changed() => {
                                    // Webhook deleted/disabled or vault locked mid-delivery:
                                    // abort without committing stale cursor state.
                                    break;
                                }
                                outcome = backend.deliver(req) => outcome,
                            }
                        }
                        Err(_) => WebhookDeliveryOutcome::PermanentFailure,
                    }
                }
                Err(_) => WebhookDeliveryOutcome::PermanentFailure,
            }
        };

        if cancel_rx.has_changed().unwrap_or(true) {
            break;
        }
        drop(cancel_rx);

        // Phase 3: re-verify vault generation and commit state under mutex.
        let committer = Arc::clone(&state);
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
            break;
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
            // Entered backoff or webhook deactivated; stop processing further events this tick.
            break;
        }
    }

    state.webhook_cancellations.prune_if_unused(&target.id);
    report
}

/// Run one deterministic delivery pass across all enabled webhooks with bounded concurrency
/// across targets (`opts.max_concurrency`, default 4) while preserving strict per-target ordering.
///
/// Safe to call directly in tests without spawning the background task. Exits cleanly without
/// writing if the vault is locked or closing.
pub async fn run_once(
    state: &Arc<AppState>,
    backend: Arc<dyn WebhookDeliveryBackend>,
    opts: &WebhookDeliveryOptions,
) -> TickReport {
    let mut report = TickReport::default();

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

    if targets.is_empty() {
        return report;
    }

    let max_concurrency = opts.max_concurrency.max(1);
    let mut pending = targets.into_iter();
    let mut join_set = JoinSet::new();

    for target in pending.by_ref().take(max_concurrency) {
        join_set.spawn(run_target(
            Arc::clone(state),
            Arc::clone(&backend),
            opts.clone(),
            gen,
            target,
        ));
    }

    while let Some(res) = join_set.join_next().await {
        if let Ok(sub) = res {
            report.merge(sub);
        }
        if let Some(target) = pending.next() {
            join_set.spawn(run_target(
                Arc::clone(state),
                Arc::clone(&backend),
                opts.clone(),
                gen,
                target,
            ));
        }
    }

    report
}

/// Start the background webhook delivery loop for this unlock; returns `None` when no backend is
/// configured on [`crate::state::Config::webhook_transport`].
pub fn spawn(state: &Arc<AppState>) -> Option<JoinHandle<()>> {
    let backend = state.cfg.webhook_transport.backend()?;
    let opts = state.cfg.webhook_options.clone();
    let state = Arc::clone(state);
    Some(tokio::spawn(async move {
        let interval = opts.poll_interval.max(Duration::from_millis(50));
        loop {
            tokio::time::sleep(interval).await;
            if state.live().is_none() {
                break;
            }
            let _ = run_once(&state, Arc::clone(&backend), &opts).await;
        }
    }))
}
