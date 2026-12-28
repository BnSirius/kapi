//! Per-source polling loop, round execution, and adaptive scheduler integration.
use super::{lock, State_};
use crate::error::PollError;
use crate::scheduler::{classify_poll_error, RoundOutcome, SchedulerState};
use crate::source::{Source, SourceContext, SourceStatus, State};
use kapi_store::{ownership, Database};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// One round: foreign → `off/collected_elsewhere`; paused → `paused`;
/// else `poll`.
pub async fn run_round(source: &dyn Source, ctx: &SourceContext) -> Result<(), PollError> {
    let name = source.name();
    if !ownership::is_local(&ctx.db, name)? {
        ctx.publish(
            SourceStatus::new(name, ctx.settings.enabled(), State::Off)
                .reason("collected_elsewhere"),
        );
        Ok(())
    } else if !ctx.ingest.is_paused()? {
        source.poll(ctx).await
    } else {
        source.paused(ctx).await;
        Ok(())
    }
}

/// Publish a failed round and let the source clean up.
pub async fn handle_outcome(
    source: &dyn Source,
    ctx: &SourceContext,
    outcome: Result<(), PollError>,
) {
    let name = source.name();
    match outcome {
        Ok(()) => {}
        Err(PollError::Suspended) => source.paused(ctx).await,
        Err(PollError::Source(error)) => {
            ctx.publish(
                SourceStatus::new(name, true, State::parse(error.state())).reason(&error.reason),
            );
            source.failed(ctx).await;
        }
        Err(PollError::Other(_)) => {
            ctx.publish(
                SourceStatus::new(name, true, State::Error).reason(source.failure_reason()),
            );
            source.failed(ctx).await;
        }
    }
}

async fn cancelled(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

fn source_event_count(db: &Database, source: &str) -> Option<u64> {
    db.read(|c| {
        c.one(
            "SELECT COUNT(*) FROM events WHERE source = ?1",
            rusqlite::params![source],
            |r| r.get::<_, i64>(0),
        )
    })
    .ok()
    .flatten()
    .map(|count| count.max(0) as u64)
}

fn source_has_active_now(db: &Database, source: &str) -> bool {
    db.read(|c| {
        c.one(
            "SELECT 1 FROM now_state WHERE source = ?1 LIMIT 1",
            rusqlite::params![source],
            |_| Ok(()),
        )
    })
    .ok()
    .flatten()
    .is_some()
}

async fn wait_for_next(
    cancel: &mut watch::Receiver<bool>,
    wake: &tokio::sync::Notify,
    ctx: &SourceContext,
    delay: Option<u64>,
) -> bool {
    match delay {
        Some(seconds) => {
            tokio::select! {
                () = cancelled(cancel) => false,
                () = wake.notified() => true,
                () = ctx.sleep(seconds) => true,
            }
        }
        None => {
            tokio::select! {
                () = cancelled(cancel) => false,
                () = wake.notified() => true,
            }
        }
    }
}

pub(super) async fn run_source(
    source: Arc<dyn Source>,
    ctx: Arc<SourceContext>,
    mut cancel: watch::Receiver<bool>,
    state: Arc<Mutex<State_>>,
    wake: Arc<tokio::sync::Notify>,
) {
    let name = source.name();
    while ctx.is_active() && !*cancel.borrow() {
        let now = ctx.now();
        let (can_poll, pre_delay) = {
            let mut guard = lock(&state);
            let scheduler = guard
                .schedulers
                .entry(name.to_owned())
                .or_insert_with(|| SchedulerState::new(name, ctx.settings.poll_seconds(), now));
            (scheduler.can_poll(now), scheduler.next_delay(now))
        };
        if !can_poll {
            if !wait_for_next(&mut cancel, &wake, &ctx, pre_delay).await {
                break;
            }
            continue;
        }
        let is_local = ownership::is_local(&ctx.db, name).unwrap_or(false);
        let is_paused = ctx.ingest.is_paused().unwrap_or(false);
        let before_events = if is_local && !is_paused {
            source_event_count(&ctx.db, name)
        } else {
            None
        };
        let round = async {
            tokio::time::timeout(source.round_timeout(), run_round(source.as_ref(), &ctx))
                .await
                .unwrap_or_else(|_| Err(PollError::Other("timeout".into())))
        };
        let next_delay = tokio::select! {
            () = cancelled(&mut cancel) => break,
            outcome = round => {
                let scheduler_outcome = if !is_local {
                    None
                } else if is_paused {
                    Some(RoundOutcome::Paused)
                } else {
                    match &outcome {
                        Ok(()) => {
                            let after_events = source_event_count(&ctx.db, name);
                            let new_events = match (before_events, after_events) {
                                (Some(before), Some(after)) => after.saturating_sub(before),
                                _ => 0,
                            };
                            let active = source_has_active_now(&ctx.db, name);
                            Some(RoundOutcome::Success { new_events, active })
                        }
                        Err(err) => Some(classify_poll_error(source.failure_reason(), err)),
                    }
                };
                handle_outcome(source.as_ref(), &ctx, outcome).await;
                let finish = ctx.now();
                let mut guard = lock(&state);
                let scheduler = guard
                    .schedulers
                    .entry(name.to_owned())
                    .or_insert_with(|| {
                        SchedulerState::new(name, ctx.settings.poll_seconds(), finish)
                    });
                match scheduler_outcome {
                    Some(item) => scheduler.record_outcome(item, finish),
                    None => Some(ctx.settings.poll_seconds()),
                }
            }
        };
        if !wait_for_next(&mut cancel, &wake, &ctx, next_delay).await {
            break;
        }
    }
    source.close(&ctx).await;
}
