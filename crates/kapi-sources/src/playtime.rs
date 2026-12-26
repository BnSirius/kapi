//! Shared guarded-write primitive and cumulative-playtime reconciliation engine.
//!
//! Used by local cumulative-playtime collectors ([`crate::heroic`], [`crate::lutris`]) for
//! full write-ahead delta reconciliation, and by [`crate::retroachievements`] for the
//! canonical generation/cancel/privacy-rule guarded state and ingest writes.
use crate::common::load_state;
use crate::error::{PollError, PollResult, RunnerResult};
use crate::settings::err;
use crate::source::SourceContext;
use kapi_model::{py_len, py_strip, Event};
use kapi_store::ingest::{matches_rules, Ingest};
use kapi_store::Database;
use serde_json::{json, Map, Value};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const MAX_PATH_CHARS: usize = 4096;

/// Returns the JSON object map inside `value`, or an empty map otherwise.
pub(crate) fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Validates an optional absolute local filesystem path without parent-dir traversal.
pub(crate) fn validate_local_path(
    value: Option<String>,
    error_msg: &str,
) -> RunnerResult<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if py_strip(&raw).is_empty() {
        return Ok(None);
    }
    if py_len(&raw) > MAX_PATH_CHARS || raw.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
        return Err(err(error_msg));
    }
    let path = Path::new(&raw);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(err(error_msg));
    }
    Ok(Some(raw))
}

/// Canonical generation, pause/cancel, privacy-rule, and checkpoint guard shared by
/// Heroic, Lutris, and RetroAchievements.
pub(crate) struct GuardedWriter {
    generation: AtomicU64,
    rebaseline: AtomicBool,
}

impl Default for GuardedWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl GuardedWriter {
    pub(crate) fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            rebaseline: AtomicBool::new(false),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst)
    }

    pub(crate) fn mark_rebaseline(&self) {
        self.rebaseline.store(true, Ordering::SeqCst);
    }

    pub(crate) fn take_rebaseline(&self) -> bool {
        self.rebaseline.swap(false, Ordering::SeqCst)
    }

    /// Checks that the database is reachable, the round generation is still current,
    /// and (when `live` is `Some`) the source is active, enabled, and unpaused.
    pub(crate) fn check_live(
        &self,
        db: &Database,
        live: Option<&SourceContext>,
        generation: u64,
    ) -> PollResult {
        db.read(|_| Ok(()))?;
        if generation != self.generation() {
            return Err(PollError::Suspended);
        }
        if let Some(ctx) = live {
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.rebaseline.store(true, Ordering::SeqCst);
                return Err(PollError::Suspended);
            }
        }
        Ok(())
    }

    pub(crate) fn check(&self, ctx: &SourceContext, generation: u64) -> PollResult {
        self.check_live(&ctx.db, Some(ctx), generation)
    }

    /// Checks `never-store` rules against `names` inside a transaction. If matched,
    /// deletes `state_key` and returns `Ok(false)`. Otherwise writes `writes` and returns `Ok(true)`.
    fn guarded_in_tx(
        ctx: &SourceContext,
        state_key: &str,
        names: &[String],
        writes: &[(String, Value)],
    ) -> kapi_store::Result<bool> {
        ctx.db.transaction(|c| {
            let rules = Ingest::store_rules(c)?;
            let probe = [("game", names.to_vec()), ("title", names.to_vec())];
            if matches_rules(&rules, &probe) {
                c.delete_setting(state_key)?;
                return Ok(false);
            }
            for (k, v) in writes {
                c.put_setting_json(k, v)?;
            }
            Ok(true)
        })
    }

    /// Atomically checks round liveness + privacy rules and optionally writes state entries.
    pub(crate) fn guarded_state(
        &self,
        ctx: &SourceContext,
        generation: u64,
        state_key: &str,
        names: &[String],
        writes: &[(String, Value)],
    ) -> PollResult<bool> {
        ctx.db.exclusive(|| -> PollResult<bool> {
            self.check(ctx, generation)?;
            Ok(Self::guarded_in_tx(ctx, state_key, names, writes)?)
        })
    }

    /// Atomically checks round liveness + privacy rules and submits `events`.
    pub(crate) fn submit_events(
        &self,
        ctx: &SourceContext,
        generation: u64,
        state_key: &str,
        names: &[String],
        events: &[Event],
    ) -> PollResult<bool> {
        ctx.db.exclusive(|| -> PollResult<bool> {
            self.check(ctx, generation)?;
            if !Self::guarded_in_tx(ctx, state_key, names, &[])? {
                return Ok(false);
            }
            ctx.ingest.submit_events(events)?;
            Ok(true)
        })
    }

    /// Atomically checks round liveness and saves a top-level checkpoint JSON value.
    pub(crate) fn save_checkpoint(
        &self,
        ctx: &SourceContext,
        generation: u64,
        state_key: &str,
        state: &Value,
    ) -> PollResult {
        ctx.db.exclusive(|| -> PollResult {
            self.check(ctx, generation)?;
            ctx.db
                .transaction(|c| c.put_setting_json(state_key, state))?;
            Ok(())
        })
    }
}

/// Normalized local game observation for cumulative-playtime reconciliation.
#[derive(Debug, Clone)]
pub(crate) struct GameObservation {
    pub key: String,
    pub title: String,
    pub total: u64,
    pub unit_seconds: u64,
    pub dedup_id: String,
    pub probe_names: Vec<String>,
    pub state_fields: Map<String, Value>,
    pub event_meta: Map<String, Value>,
}

/// Source-specific configuration and checkpoint adapter for [`reconcile`].
pub(crate) struct ReconcileConfig {
    pub source: &'static str,
    pub state_key: &'static str,
    pub total_field: &'static str,
    pub prev_name_fields: &'static [&'static str],
    pub before_meta_key: &'static str,
    pub after_meta_key: &'static str,
}

fn game_checkpoint(
    config: &ReconcileConfig,
    item: &GameObservation,
    high: u64,
    observed_at: &str,
    pending_event: Option<Value>,
) -> Value {
    let mut map = item.state_fields.clone();
    map.insert(config.total_field.into(), json!(high));
    map.insert("observed_at".into(), json!(observed_at));
    if let Some(event) = pending_event {
        map.insert("pending_event".into(), event);
    }
    Value::Object(map)
}

/// Reconciles observed cumulative game playtimes against stored checkpoints using
/// write-ahead pending-event recovery, privacy-rule probing, rebaseline handling,
/// and pause-overlap detection.
pub(crate) fn reconcile(
    guard: &GuardedWriter,
    ctx: &SourceContext,
    config: &ReconcileConfig,
    games: &[GameObservation],
    generation: u64,
) -> PollResult {
    let now = ctx.now();
    let observed_at = now.timestamp();
    let mut state = object_of(load_state(&ctx.db, config.state_key)?);
    if guard.take_rebaseline() {
        state.insert("rebaseline".into(), true.into());
    }
    let rebaseline = state.get("rebaseline").and_then(Value::as_bool) == Some(true);
    let identity = kapi_store::device::device_id(&ctx.db)?;

    for item in games {
        guard.check(ctx, generation)?;
        let mut previous = load_state(&ctx.db, &item.key)?.map(|v| object_of(Some(v)));
        let mut names = item.probe_names.clone();
        if let Some(prev) = &previous {
            for field in config.prev_name_fields {
                names.extend(prev.get(*field).and_then(Value::as_str).map(str::to_owned));
            }
            let pending = prev.get("pending_event");
            for field in ["title", "subtitle"] {
                names.extend(
                    pending
                        .and_then(|p| p.get(field))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
        if !guard.guarded_state(ctx, generation, &item.key, &names, &[])? {
            continue;
        }

        // Write-ahead recovery: finish a previously staged event before computing any new delta.
        if previous
            .as_ref()
            .is_some_and(|p| p.contains_key("pending_event"))
        {
            if !rebaseline {
                if let Some(pending) = previous
                    .as_ref()
                    .and_then(|p| p.get("pending_event"))
                    .cloned()
                {
                    let event = Event::from_value(&pending)?;
                    if !guard.submit_events(ctx, generation, &item.key, &names, &[event])? {
                        continue;
                    }
                    guard.check(ctx, generation)?;
                }
            }
            if let Some(prev) = previous.as_mut() {
                prev.remove("pending_event");
            }
            let write = [(
                item.key.clone(),
                Value::Object(previous.clone().unwrap_or_default()),
            )];
            if !guard.guarded_state(ctx, generation, &item.key, &names, &write)? {
                continue;
            }
        }

        let before = previous
            .as_ref()
            .and_then(|p| p.get(config.total_field).and_then(Value::as_u64));
        let high = before.map_or(item.total, |b| b.max(item.total));
        let paused_gap = match &previous {
            Some(prev) => match prev.get("observed_at").and_then(Value::as_str) {
                Some(observed) => {
                    kapi_store::queries::pause_overlaps_range(&ctx.db, observed, &observed_at)?
                }
                None => true,
            },
            None => false,
        };

        if let Some(b) = before.filter(|b| item.total > *b && !rebaseline && !paused_gap) {
            let delta_s = (item.total - b).saturating_mul(item.unit_seconds);
            let observed_from = previous
                .as_ref()
                .and_then(|p| p.get("observed_at"))
                .cloned()
                .unwrap_or(Value::Null);
            let started = now
                .checked_add_seconds(-(delta_s as i64))
                .ok_or_else(|| PollError::Other("timestamp overflow".into()))?;
            let mut meta = item.event_meta.clone();
            meta.insert("timing".into(), "estimated".into());
            meta.insert("estimated".into(), true.into());
            meta.insert("observed_from".into(), observed_from);
            meta.insert("observed_until".into(), json!(observed_at));
            meta.insert(config.before_meta_key.into(), json!(b));
            meta.insert(config.after_meta_key.into(), json!(item.total));

            let event = Event::from_value(&json!({
                "kind": "span",
                "type": "game",
                "source": config.source,
                "device_id": identity,
                "dedup_key": format!("{}:play:{}:{b}:{}", config.source, item.dedup_id, item.total),
                "title": item.title,
                "started_at": started.json(),
                "duration_s": delta_s,
                "meta": Value::Object(meta),
            }))?;
            let staged = game_checkpoint(config, item, high, &observed_at, Some(event.to_value()));
            let write = [(item.key.clone(), staged)];
            if !guard.guarded_state(ctx, generation, &item.key, &names, &write)? {
                continue;
            }
            if !guard.submit_events(ctx, generation, &item.key, &names, &[event])? {
                continue;
            }
            guard.check(ctx, generation)?;
        }

        let finalized = game_checkpoint(config, item, high, &observed_at, None);
        let write = [(item.key.clone(), finalized)];
        guard.guarded_state(ctx, generation, &item.key, &names, &write)?;
    }

    state.insert("rebaseline".into(), false.into());
    guard.save_checkpoint(ctx, generation, config.state_key, &Value::Object(state))?;
    Ok(())
}
