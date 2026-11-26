//! The source contract (Python `sources/base.py`: `Source`, `SourceContext`,
//! `SourceStatus`). Sources write collected data only through [`Ingest`].
use crate::error::{PollResult, RunnerError, RunnerResult};
use crate::http::{BoxFuture, Transport};
use crate::settings::Settings;
use kapi_model::Utc;
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    Ok,
    Degraded,
    Unreachable,
    Error,
}
impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::Unreachable => "unreachable",
            Self::Error => "error",
        }
    }
    pub fn parse(text: &str) -> Self {
        match text {
            "off" => Self::Off,
            "ok" => Self::Ok,
            "degraded" => Self::Degraded,
            "unreachable" => Self::Unreachable,
            _ => Self::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatcherStatus {
    pub ok: bool,
    pub last_seen: Option<Utc>,
}

/// Music sources only: the other music source whose newest listen is the most recent (what a
/// "previous source" backfill would continue after).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handover {
    pub source: String,
    pub last_event_at: Utc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStatus {
    pub name: String,
    pub enabled: bool,
    pub state: State,
    pub reason: Option<String>,
    pub watchers: BTreeMap<String, WatcherStatus>,
    pub last_sync: Option<Utc>,
    /// Filled by the runner's `status()`; sources never set it.
    pub handover: Option<Handover>,
}
impl SourceStatus {
    pub fn new(name: &str, enabled: bool, state: State) -> Self {
        Self {
            name: name.to_owned(),
            enabled,
            state,
            reason: None,
            watchers: BTreeMap::new(),
            last_sync: None,
            handover: None,
        }
    }
    pub fn reason(mut self, reason: &str) -> Self {
        self.reason = Some(reason.to_owned());
        self
    }
    pub fn last_sync(mut self, at: Utc) -> Self {
        self.last_sync = Some(at);
        self
    }
    pub fn handover(mut self, handover: Option<Handover>) -> Self {
        self.handover = handover;
        self
    }
    pub fn watchers(mut self, watchers: BTreeMap<String, WatcherStatus>) -> Self {
        self.watchers = watchers;
        self
    }
    /// Python `model_dump(mode="json")`.
    pub fn to_value(&self) -> Value {
        let watchers: Map<String, Value> = self
            .watchers
            .iter()
            .map(|(k, w)| {
                (
                    k.clone(),
                    json!({"ok": w.ok, "last_seen": w.last_seen.map(Utc::json)}),
                )
            })
            .collect();
        json!({
            "name": self.name, "enabled": self.enabled, "state": self.state.as_str(),
            "reason": self.reason, "watchers": watchers,
            "last_sync": self.last_sync.map(Utc::json),
            "handover": self.handover.as_ref().map(|h| {
                json!({"source": h.source, "last_event_at": h.last_event_at.json()})
            }),
        })
    }
}

/// Sleeps in whole seconds so a test can record exactly what a source asked for.
pub type Sleeper = Arc<dyn Fn(u64) -> BoxFuture<'static, ()> + Send + Sync>;
pub type Publisher = Arc<dyn Fn(SourceStatus) + Send + Sync>;

pub fn real_sleeper() -> Sleeper {
    Arc::new(|seconds| Box::pin(tokio::time::sleep(Duration::from_secs(seconds))))
}

/// Everything a round needs. `active` is flipped by the runner on disable/reload so an
/// in-flight round can never apply stale results.
pub struct SourceContext {
    pub db: Arc<Database>,
    pub ingest: Arc<Ingest>,
    pub settings: Settings,
    pub clock: Clock,
    pub transport: Arc<dyn Transport>,
    pub publish: Publisher,
    pub active: Arc<AtomicBool>,
    pub sleep: Sleeper,
}
impl SourceContext {
    pub fn now(&self) -> Utc {
        (self.clock)()
    }
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    pub fn publish(&self, status: SourceStatus) {
        (self.publish)(status);
    }
    pub fn sleep(&self, seconds: u64) -> BoxFuture<'static, ()> {
        (self.sleep)(seconds)
    }
}

/// Context of an explicit "test connection" (Python `ConnectionContext`).
pub struct ConnectionContext {
    pub db: Arc<Database>,
    pub settings: Settings,
    pub clock: Clock,
    pub transport: Arc<dyn Transport>,
    pub sleep: Sleeper,
}
impl ConnectionContext {
    pub fn now(&self) -> Utc {
        (self.clock)()
    }
}

/// Work to do after the settings transaction committed (it must not re-enter the store).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigureEffects {
    pub clear_productivity: bool,
}

pub trait Source: Send + Sync {
    fn name(&self) -> &'static str;
    fn watcher_names(&self) -> &'static [&'static str] {
        &[]
    }
    fn round_timeout(&self) -> Duration {
        Duration::from_secs(30)
    }
    fn failure_reason(&self) -> &'static str {
        "source_error"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &[]
    }
    /// Python `settings_model.model_validate(values)` over the full merged object.
    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings>;

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult>;

    fn paused<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn failed<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn close<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    /// Inside the settings transaction. May rewrite `new` (backfill is a one-shot) and
    /// persist its own state/secrets through `c`.
    fn configure(
        &self,
        _c: &Conn<'_>,
        _old: &Settings,
        _new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        Ok(ConfigureEffects::default())
    }
    fn purge(&self, _db: &Database, _ingest: &Ingest) -> RunnerResult<usize> {
        Ok(0)
    }
    fn public_settings(&self, _db: &Database, settings: &Settings) -> RunnerResult<Value> {
        Ok(Value::Object(settings.values.clone()))
    }
    fn clear_now(&self, _ingest: &Ingest) {}
    /// Inside the settings transaction, before validation: may strip credential fields
    /// out of `values` and persist them through `c` (Trakt/Hardcover).
    fn prepare_settings(
        &self,
        _c: &Conn<'_>,
        _values: &mut Map<String, Value>,
    ) -> RunnerResult<()> {
        Ok(())
    }
    /// Invalidate any in-flight round (synchronous: called from `stop`).
    fn stop(&self) {}
    /// Candidate connection settings: current settings overlaid with `candidate`.
    fn connection_settings(
        &self,
        settings: &Settings,
        candidate: &Map<String, Value>,
    ) -> RunnerResult<Settings> {
        let mut merged = settings.values.clone();
        for (k, v) in candidate {
            merged.insert(k.clone(), v.clone());
        }
        self.validate(merged)
    }
    fn test_connection<'a>(
        &'a self,
        _ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async { Err(RunnerError::value("Bağlantı testi desteklenmiyor")) })
    }
    /// `ctx` is shared: a source may keep a background task running on it (Trakt device flow).
    fn auth<'a>(
        &'a self,
        _ctx: Arc<SourceContext>,
        _action: &'a str,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async { Err(RunnerError::value("Yetkilendirme desteklenmiyor")) })
    }
}
