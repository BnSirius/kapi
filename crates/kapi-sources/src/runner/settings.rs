//! Settings validation, configuration transactions, and music-source exclusivity.
use super::{lock, to_store, SourceRunner, MUSIC_SOURCES};
use crate::error::{RunnerError, RunnerResult};
use crate::scheduler::SchedulerState;
use crate::settings::Settings;
use crate::source::{ConfigureEffects, Source};
use kapi_model::Utc;
use kapi_store::ownership;
use serde_json::{Map, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl SourceRunner {
    fn read_settings(&self, c: &kapi_store::Conn<'_>, name: &str) -> RunnerResult<Settings> {
        let source = self.source(name)?;
        let stored = c.setting_json(&format!("source:{name}"))?;
        let map = match stored {
            None => Map::new(),
            Some(Value::Object(map)) => map,
            Some(_) => return Err(RunnerError::value("Geçersiz kaynak ayarı")),
        };
        source.validate(map)
    }

    /// The validated stored settings of `name` (secrets are not part of them).
    pub fn settings(&self, name: &str) -> RunnerResult<Settings> {
        self.source(name)?;
        Ok(self
            .db
            .read(|c| self.read_settings(c, name).map_err(to_store))?)
    }

    pub fn get_settings(&self, name: &str) -> RunnerResult<Value> {
        let source = self.source(name)?;
        source.public_settings(&self.db, &self.settings(name)?)
    }

    pub fn set_settings(&self, name: &str, settings: &Value) -> RunnerResult<Value> {
        self.set_settings_replacing(name, settings, false)
            .map(|(public, _)| public)
    }

    /// [`Self::set_settings`]; with `replace` (music sources only, the request flag
    /// `replace_music_source`, never stored) another enabled music source is switched off in the
    /// same transaction instead of refusing. Returns the public settings and the names of the
    /// sources that were closed: the caller must [`Self::reload`] each of them (the same step
    /// that follows a normal disable) so their running task ends.
    pub fn set_settings_replacing(
        &self,
        name: &str,
        settings: &Value,
        replace: bool,
    ) -> RunnerResult<(Value, Vec<String>)> {
        let source = self.source(name)?.clone();
        if !ownership::is_local(&self.db, name)? {
            return Err(RunnerError::Conflict(
                "Kaynak başka cihazda toplanıyor".into(),
            ));
        }
        if replace && !MUSIC_SOURCES.contains(&name) {
            return Err(RunnerError::value(
                "Kaynak değiştirme yalnız müzik kaynaklarında kullanılabilir",
            ));
        }
        let Value::Object(values) = settings else {
            return Err(RunnerError::value("Geçersiz kaynak ayarı"));
        };
        let now = (self.clock)();
        // The whole change (validation, generation bump, persistence, cancelling the
        // running round) is one critical section against `Database::exclusive` users:
        // an in-flight round either finished its guarded write before it, or sees the
        // new generation / inactive context afterwards (the reference holds `vault._mutex`).
        self.db
            .exclusive(|| self.set_settings_exclusive(name, &source, values, now, replace))
    }

    /// Validate, configure and persist `values` of `name` (the body of the settings
    /// transaction). Enabling a music source while another one is enabled is refused, or, with
    /// `replace`, reported in the returned list (those sources still have to be disabled).
    fn apply_settings(
        &self,
        c: &kapi_store::Conn<'_>,
        name: &str,
        source: &Arc<dyn Source>,
        values: &Map<String, Value>,
        now: Utc,
        replace: bool,
    ) -> RunnerResult<(Settings, ConfigureEffects, Vec<String>)> {
        let old = self.read_settings(c, name)?;
        let mut values = values.clone();
        source.prepare_settings(c, &mut values)?;
        let mut merged = old.values.clone();
        merged.extend(values);
        let mut new = source.validate(merged)?;
        let mut enabled_others = Vec::new();
        if new.enabled() && MUSIC_SOURCES.contains(&name) {
            for other in MUSIC_SOURCES.iter().filter(|other| **other != name) {
                if self.sources.contains_key(*other) && self.read_settings(c, other)?.enabled() {
                    if !replace {
                        return Err(RunnerError::value(
                            "Aynı anda yalnız bir müzik kaynağı etkin olabilir",
                        ));
                    }
                    enabled_others.push((*other).to_owned());
                }
            }
        }
        let effects = source.configure(c, &old, &mut new, now)?;
        c.put_setting_json(
            &format!("source:{name}"),
            &Value::Object(new.values.clone()),
        )?;
        ownership::restore_checkpoint_in(c, name, new.enabled())?;
        Ok((new, effects, enabled_others))
    }

    fn set_settings_exclusive(
        &self,
        name: &str,
        source: &Arc<dyn Source>,
        values: &Map<String, Value>,
        now: Utc,
        replace: bool,
    ) -> RunnerResult<(Value, Vec<String>)> {
        let (closed, new, effects) = self.db.transaction(|c| {
            let run = || -> RunnerResult<_> {
                let (new, effects, enabled_others) =
                    self.apply_settings(c, name, source, values, now, replace)?;
                // The old source goes through the very same path as a plain disable.
                let mut closed = Vec::new();
                for other in enabled_others {
                    if !ownership::is_local_in(c, &other)? {
                        return Err(RunnerError::Conflict(
                            "Kaynak başka cihazda toplanıyor".into(),
                        ));
                    }
                    let other_source = self.source(&other)?.clone();
                    let disable = Map::from_iter([("enabled".to_owned(), Value::Bool(false))]);
                    let (settings, effects, _) =
                        self.apply_settings(c, &other, &other_source, &disable, now, false)?;
                    closed.push((other, other_source, settings, effects));
                }
                Ok((closed, new, effects))
            };
            run().map_err(to_store)
        })?;
        for (other, other_source, settings, effects) in &closed {
            self.after_settings_commit(other, other_source, settings, *effects)?;
        }
        self.after_settings_commit(name, source, &new, effects)?;
        Ok((
            source.public_settings(&self.db, &new)?,
            closed.into_iter().map(|(other, ..)| other).collect(),
        ))
    }

    /// After the settings transaction committed: effects that must not re-enter the store.
    fn after_settings_commit(
        &self,
        name: &str,
        source: &Arc<dyn Source>,
        new: &Settings,
        effects: ConfigureEffects,
    ) -> RunnerResult<()> {
        if effects.clear_productivity {
            self.ingest.clear_productivity_current()?;
        }
        // Synchronous cancellation prevents an old in-flight request being applied after
        // disabling; `reload` awaits the cleanup before starting a replacement.
        let now = (self.clock)();
        {
            let mut state = lock(&self.state);
            let scheduler = state
                .schedulers
                .entry(name.to_owned())
                .or_insert_with(|| SchedulerState::new(name, new.poll_seconds(), now));
            scheduler.set_base_poll_seconds(new.poll_seconds());
            scheduler.set_enabled(new.enabled());
            scheduler.on_settings_changed(now);
            if let Some(running) = state.running.get(name) {
                running.context.active.store(false, Ordering::SeqCst);
                let _ = running.cancel.send(true);
                running.wake.notify_waiters();
            }
            state.statuses.remove(name);
        }
        if !new.enabled() {
            source.clear_now(&self.ingest);
        }
        Ok(())
    }
}
