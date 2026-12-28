use super::{value_error, Ingest, HOUR_MICROS};
use crate::productivity::{clear_current_task, prune_productivity_days};
use crate::sync_hooks::Emitter;
use crate::{Conn, Error, Result};
use kapi_model::{normalize, Event, EventKind, NowPayload, NowSlot, UsageKind, Utc};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

pub const RULE_FIELDS: [&str; 6] = ["artist", "title", "show", "app", "domain", "game"];

/// Why an event was rejected by the storage policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockReason {
    Paused,
    Blocked,
}

/// The reference `_matches`: candidates are normalized here; `title` rules are substring
/// matches, all others equality.
pub fn matches_rules(rules: &[(String, String)], probe: &[(&str, Vec<String>)]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let folded: Vec<(&str, Vec<String>)> = probe
        .iter()
        .map(|(name, values)| (*name, values.iter().map(|s| normalize(s)).collect()))
        .collect();
    rules.iter().any(|(field, key)| {
        folded
            .iter()
            .filter(|(name, _)| name == field)
            .any(|(_, values)| {
                values.iter().any(|item| {
                    if field == "title" {
                        item.contains(key.as_str())
                    } else {
                        item == key
                    }
                })
            })
    })
}

impl Ingest {
    pub(crate) fn paused(&self, c: &Conn<'_>, current: Utc) -> Result<bool> {
        Self::paused_in(c, current)
    }

    /// Whether a privacy pause is active at `current` (expired pauses are closed here).
    pub(crate) fn paused_in(c: &Conn<'_>, current: Utc) -> Result<bool> {
        let bad = || value_error("Geçersiz gizlilik ayarı");
        let Some(raw) = c.one(
            "SELECT value_json FROM settings WHERE key = ?",
            ["privacy_pause"],
            |r| r.get::<_, String>(0),
        )?
        else {
            return Ok(false);
        };
        let value: Value = serde_json::from_str(&raw).map_err(|_| bad())?;
        if matches!(value, Value::Null | Value::Bool(false)) {
            return Ok(false);
        }
        let until = value.as_object().and_then(|o| o.get("until"));
        if let Some(until) = until.filter(|u| !u.is_null()) {
            let expires = until
                .as_str()
                .ok_or_else(bad)
                .and_then(|text| Utc::parse(text).map_err(|_| bad()))?;
            if expires <= current {
                c.execute("DELETE FROM settings WHERE key = ?", ["privacy_pause"])?;
                c.execute(
                    "UPDATE pause_intervals SET ended_at = ? WHERE ended_at IS NULL",
                    [expires.timestamp()],
                )?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn clear_now(c: &Conn<'_>) -> Result<Vec<String>> {
        let slots = c.all("SELECT slot FROM now_state ORDER BY slot", [], |r| r.get(0))?;
        c.execute("DELETE FROM now_state", [])?;
        Ok(slots)
    }

    pub fn store_rules(c: &Conn<'_>) -> Result<Vec<(String, String)>> {
        c.all(
            "SELECT field, value_key FROM store_rules ORDER BY field, value_key",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub(crate) fn usage_hour_paused_in(c: &Conn<'_>, hour: Utc) -> Result<bool> {
        let end = hour.checked_add_micros(HOUR_MICROS).ok_or(Error::Invalid)?;
        Self::interval_paused(c, hour, end)
    }

    /// Whether the half-open interval overlaps a historical or active pause.
    pub(crate) fn interval_paused(c: &Conn<'_>, start: Utc, end: Utc) -> Result<bool> {
        Ok(c.one(
            "SELECT 1 FROM pause_intervals WHERE started_at < ? \
             AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
            [end.timestamp(), start.timestamp()],
            |_| Ok(()),
        )?
        .is_some())
    }

    pub(crate) fn moment_paused_in(c: &Conn<'_>, at: Utc) -> Result<bool> {
        let stamp = at.timestamp();
        Ok(c.one(
            "SELECT 1 FROM pause_intervals WHERE started_at <= ? \
             AND (ended_at IS NULL OR ended_at > ?) LIMIT 1",
            [&stamp, &stamp],
            |_| Ok(()),
        )?
        .is_some())
    }

    pub(crate) fn event_paused(c: &Conn<'_>, event: &Event) -> Result<bool> {
        match event.kind {
            EventKind::Instant => Self::moment_paused_in(c, event.started_at),
            EventKind::Span => match event
                .ended_at()
                .map_err(|_| value_error("Geçersiz olay zamanı"))?
            {
                Some(ended_at) if ended_at > event.started_at => {
                    Self::interval_paused(c, event.started_at, ended_at)
                }
                _ => Self::moment_paused_in(c, event.started_at),
            },
        }
    }

    /// Storage policy reason for one event: more than 24 h in the future, an instant inside a
    /// historical pause, a span overlapping a historical pause, or a never-store rule
    /// (artist/title/show/game paths).
    pub(crate) fn event_block_reason(
        c: &Conn<'_>,
        rules: &[(String, String)],
        event: &Event,
        now: Utc,
    ) -> Result<Option<BlockReason>> {
        if event.started_at.micros_since(now) > 24 * HOUR_MICROS {
            return Ok(Some(BlockReason::Blocked));
        }
        if Self::event_paused(c, event)? {
            return Ok(Some(BlockReason::Paused));
        }
        if matches_rules(rules, &Self::event_probe_of(event)) {
            return Ok(Some(BlockReason::Blocked));
        }
        Ok(None)
    }

    /// Storage policy for one event: more than 24 h in the future, an instant inside a
    /// historical pause, a span overlapping a historical pause, or a never-store rule
    /// (artist/title/show/game paths).
    pub(crate) fn event_blocked(
        c: &Conn<'_>,
        rules: &[(String, String)],
        event: &Event,
        now: Utc,
    ) -> Result<bool> {
        Self::event_block_reason(c, rules, event, now).map(|r| r.is_some())
    }

    /// A never-store rule matches a general snapshot payload.
    pub(crate) fn snapshot_blocked(rules: &[(String, String)], payload: &Value) -> bool {
        matches_rules(rules, &Self::snapshot_probe_of(payload))
    }

    /// A usage name matches a never-store rule (`kind` is `app` or `domain`).
    pub(crate) fn usage_name_blocked(
        rules: &[(String, String)],
        kind: UsageKind,
        name: &str,
    ) -> bool {
        matches_rules(rules, &[(kind.as_str(), vec![name.to_owned()])])
    }

    /// A local privacy action (pause, source data deletion, new never-store rule) makes every
    /// staged, not yet committed SP generation `policy_discarded` and drops the staged parts,
    /// so no plain task title outlives the action in staging (§4.3). Runs in the caller's
    /// transaction.
    pub(super) fn discard_sp_staging(c: &Conn<'_>) -> Result<()> {
        c.execute(
            "UPDATE sync_snapshot_stage SET status = 'policy_discarded' WHERE status = 'staging'",
            [],
        )?;
        c.execute(
            "DELETE FROM sync_snapshot_parts WHERE snapshot_id IN \
             (SELECT snapshot_id FROM sync_snapshot_stage WHERE status = 'policy_discarded')",
            [],
        )?;
        Ok(())
    }

    // ---- pause -------------------------------------------------------------------------

    pub fn pause(&self, minutes: Option<i64>) -> Result<()> {
        if minutes.is_some_and(|m| !(1..=1440).contains(&m)) {
            return Err(value_error("Duraklama 1–1440 dakika olmalı"));
        }
        let (mut changed, mut productivity_changed) = (Vec::new(), 0);
        self.tx(|c| {
            let current = self.now();
            let at = current.timestamp();
            let sync = Emitter::open(c, current)?;
            let already_paused = self.paused(c, current)?;
            let until = minutes
                .map(|m| {
                    current
                        .checked_add_seconds(m * 60)
                        .map(Utc::timestamp)
                        .ok_or(Error::Invalid)
                })
                .transpose()?;
            if !already_paused {
                c.execute("INSERT INTO pause_intervals (started_at) VALUES (?)", [&at])?;
            }
            c.put_setting_json("privacy_pause", &json!({ "until": until }))?;
            changed = Self::clear_now(c)?;
            productivity_changed = clear_current_task(c)?;
            Self::discard_sp_staging(c)?;
            let started = c
                .one(
                    "SELECT MIN(started_at) FROM pause_intervals WHERE ended_at IS NULL",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )?
                .flatten();
            productivity_changed += prune_productivity_days(
                c,
                started.as_deref().unwrap_or(&at),
                until.as_deref(),
                sync.as_ref(),
            )?;
            self.privacy_revision.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })?;
        self.notify("privacy", vec![json!("pause")]);
        self.notify("now", changed.into_iter().map(Value::String).collect());
        if productivity_changed > 0 {
            self.notify("source_data", vec![json!("superproductivity")]);
        }
        Ok(())
    }

    pub fn resume(&self) -> Result<()> {
        self.db.transaction(|c| {
            let current = self.now();
            // Close timed intervals at expiry, not at this later call.
            self.paused(c, current)?;
            c.execute(
                "UPDATE pause_intervals SET ended_at = ? WHERE ended_at IS NULL",
                [current.timestamp()],
            )?;
            c.execute("DELETE FROM settings WHERE key = ?", ["privacy_pause"])?;
            Ok(())
        })
    }

    /// Whether this hour overlaps any historical or currently active pause.
    pub fn usage_hour_paused(&self, hour: Utc) -> Result<bool> {
        self.db.transaction(|c| {
            self.paused(c, self.now())?;
            Self::usage_hour_paused_in(c, hour)
        })
    }

    pub fn is_paused(&self) -> Result<bool> {
        let mut changed = Vec::new();
        let paused = self.db.transaction(|c| {
            let paused = self.paused(c, self.now())?;
            if paused {
                changed = Self::clear_now(c)?;
            }
            Ok(paused)
        })?;
        self.notify("now", changed.into_iter().map(Value::String).collect());
        Ok(paused)
    }

    pub fn moment_paused(&self, at: Utc) -> Result<bool> {
        self.db.transaction(|c| {
            self.paused(c, self.now())?;
            Self::moment_paused_in(c, at)
        })
    }

    // ---- never-store rules -------------------------------------------------------------

    fn rule(field: &str, value: &str) -> Result<(String, String)> {
        let key = normalize(value);
        if !RULE_FIELDS.contains(&field) || key.is_empty() {
            return Err(value_error("Geçersiz saklamama kuralı"));
        }
        Ok((field.to_owned(), key))
    }

    pub fn add_store_rule(&self, field: &str, value: &str) -> Result<bool> {
        let (field, key) = Self::rule(field, value)?;
        let mut cleared = Vec::new();
        let mut added = false;
        self.tx(|c| {
            let sync = Emitter::open(c, self.now())?;
            added = c.execute(
                "INSERT INTO store_rules (field, value_key, created_at) VALUES (?, ?, ?) \
                 ON CONFLICT(field, value_key) DO NOTHING",
                [&field, &key, &self.now().timestamp()],
            )? > 0;
            let slots: Vec<(String, String)> = c.all(
                "SELECT slot, payload_json FROM now_state ORDER BY slot",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            for (slot, payload) in slots {
                let kind = NowSlot::parse(&slot).ok_or(Error::Invalid)?;
                let model = NowPayload::from_value(kind, &serde_json::from_str(&payload)?)?;
                let rule = [(field.clone(), key.clone())];
                if matches_rules(&rule, &model.rule_fields()) {
                    c.execute("DELETE FROM now_state WHERE slot = ?", [&slot])?;
                    cleared.push(slot);
                }
            }
            if added {
                Self::discard_sp_staging(c)?;
            }
            if added || !cleared.is_empty() {
                self.privacy_revision.fetch_add(1, Ordering::SeqCst);
            }
            if let (Some(sync), true) = (&sync, added) {
                // §5: unsealed outbox items are re-filtered against the new rule.
                sync.refilter_unsealed(c, &Self::store_rules(c)?)?;
            }
            Ok(())
        })?;
        if added || !cleared.is_empty() {
            self.notify("privacy", vec![json!("store_rule")]);
        }
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        Ok(added)
    }

    pub fn remove_store_rule(&self, field: &str, value: &str) -> Result<bool> {
        let (field, key) = Self::rule(field, value)?;
        Ok(self.db.transaction(|c| {
            c.execute(
                "DELETE FROM store_rules WHERE field = ? AND value_key = ?",
                [&field, &key],
            )
        })? > 0)
    }

    pub fn list_store_rules(&self) -> Result<Vec<(String, String)>> {
        self.db.read(Self::store_rules)
    }

    /// Match current rules against raw candidate strings.
    pub fn matches_store_rule(&self, probe: &[(&str, Vec<String>)]) -> Result<bool> {
        self.db
            .read(|c| Ok(matches_rules(&Self::store_rules(c)?, probe)))
    }
}
