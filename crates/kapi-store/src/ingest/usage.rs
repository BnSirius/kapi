use super::{value_error, Ingest, IngestResult};
use crate::sync_hooks::Emitter;
use crate::{Conn, Error, Result};
use kapi_model::{UsageHour, UsageKind, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const UPSERT_USAGE: &str = "INSERT INTO usage_hours (hour, kind, name_key, device_id, name, \
    seconds, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT(hour, kind, name_key, device_id) DO UPDATE SET name = excluded.name, \
    seconds = excluded.seconds, updated_at = excluded.updated_at";

struct HourScope<'a> {
    hour: Utc,
    device_id: &'a str,
    kinds: &'a [&'a str],
}

enum UsageWrite<'a> {
    Upsert,
    Replace(HourScope<'a>),
    Partial {
        state_key: &'a str,
        hour: Utc,
        device_id: &'a str,
    },
}

/// Fixed usage totals from before the first write for the clipped hour.
#[derive(Deserialize, Serialize)]
struct PartialBase {
    hour: Utc,
    apps: BTreeMap<String, i64>,
    domains: BTreeMap<String, i64>,
}

impl PartialBase {
    fn load_or_freeze(c: &Conn<'_>, state_key: &str, hour: Utc, device_id: &str) -> Result<Self> {
        let Some(Value::Object(mut state)) = c.setting_json(state_key)? else {
            return Err(value_error("state"));
        };
        if let Some(value) = state.get("partial_base") {
            let base = Self::deserialize(value).map_err(|_| value_error("state.partial_base"))?;
            if base.hour == hour {
                return Ok(base);
            }
        }

        let mut base = Self {
            hour,
            apps: BTreeMap::new(),
            domains: BTreeMap::new(),
        };
        let rows = c.all(
            "SELECT kind, name_key, seconds FROM usage_hours WHERE hour = ? AND device_id = ?",
            params![hour.timestamp(), device_id],
            |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)),
        )?;
        for (kind, key, seconds) in rows {
            match kind.as_str() {
                "app" => base.apps.insert(key, seconds),
                "domain" => base.domains.insert(key, seconds),
                _ => continue,
            };
        }
        state.insert("partial_base".into(), serde_json::to_value(&base)?);
        c.put_setting_json(state_key, &Value::Object(state))?;
        Ok(base)
    }

    fn merged_seconds(&self, row: &UsageHour, name_key: &str) -> i64 {
        let base = match row.kind {
            UsageKind::App => &self.apps,
            UsageKind::Domain => &self.domains,
        };
        base.get(name_key).map_or(row.seconds, |seconds| {
            row.seconds.saturating_add(*seconds).clamp(0, 3600)
        })
    }
}

impl Ingest {
    pub fn upsert_usage(&self, rows: &[UsageHour]) -> Result<IngestResult> {
        self.write_usage(rows, UsageWrite::Upsert)
    }

    /// Merge clipped totals for one device and hour, preserving rows outside the clip.
    /// Reuse the frozen baseline in the existing collector state at `state_key`, or
    /// save it on the first write in the same transaction as the totals and outbox.
    pub fn merge_partial_usage_hour(
        &self,
        state_key: &str,
        hour: Utc,
        device_id: &str,
        rows: &[UsageHour],
    ) -> Result<IngestResult> {
        if rows
            .iter()
            .any(|row| row.hour != hour || row.device_id != device_id)
        {
            return Err(value_error("Kullanım satırı kısmi saat kapsamı dışında"));
        }
        self.write_usage(
            rows,
            UsageWrite::Partial {
                state_key,
                hour,
                device_id,
            },
        )
    }

    /// Replace the complete hour for one device and the supplied usage kinds.
    /// An empty replacement deletes the existing rows for those kinds.
    pub fn replace_usage_hour(
        &self,
        hour: Utc,
        device_id: &str,
        kinds: &[&str],
        rows: &[UsageHour],
    ) -> Result<IngestResult> {
        if kinds.iter().any(|&kind| !matches!(kind, "app" | "domain")) {
            return Err(Error::Invalid);
        }
        if rows.iter().any(|row| {
            row.hour != hour || row.device_id != device_id || !kinds.contains(&row.kind.as_str())
        }) {
            return Err(value_error("Kullanım satırı değiştirme kapsamı dışında"));
        }
        self.write_usage(
            rows,
            UsageWrite::Replace(HourScope {
                hour,
                device_id,
                kinds,
            }),
        )
    }

    fn write_usage(&self, rows: &[UsageHour], write: UsageWrite<'_>) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
            let (replacement, base) = match write {
                UsageWrite::Upsert => (None, None),
                UsageWrite::Replace(scope) => (Some(scope), None),
                UsageWrite::Partial {
                    state_key,
                    hour,
                    device_id,
                } => (
                    None,
                    Some(PartialBase::load_or_freeze(c, state_key, hour, device_id)?),
                ),
            };
            let current = self.now();
            if self.paused(c, current)? {
                result.skipped = rows.len() as u64;
                cleared = Self::clear_now(c)?;
                return Ok(());
            }
            // Even a partial pause overlap excludes the whole UTC hour.
            if let Some(scope) = &replacement {
                if Self::usage_hour_paused_in(c, scope.hour)? {
                    result.skipped = rows.len() as u64;
                    return Ok(());
                }
            }
            let rules = Self::store_rules(c)?;
            let mut accepted = Vec::new();
            for row in rows {
                if (replacement.is_none() && Self::usage_hour_paused_in(c, row.hour)?)
                    || Self::usage_name_blocked(&rules, row.kind, &row.name)
                {
                    result.skipped += 1;
                    continue;
                }
                accepted.push((row.key(), row));
            }
            let entries: Vec<_> = if replacement.is_some() {
                accepted
                    .into_iter()
                    .collect::<BTreeMap<_, _>>()
                    .into_iter()
                    .collect()
            } else {
                accepted
            };

            let mut existing = BTreeMap::new();
            if let Some(scope) = &replacement {
                let hour = scope.hour.timestamp();
                let device = scope.device_id.to_owned();
                for &kind in scope.kinds {
                    let slice = c.all(
                        "SELECT name_key, name, seconds FROM usage_hours WHERE hour = ? \
                         AND kind = ? AND device_id = ?",
                        params![hour, kind, device],
                        |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))),
                    )?;
                    for (name_key, stored) in slice {
                        existing.insert((hour.clone(), kind, name_key, device.clone()), stored);
                    }
                }
            }

            let at = current.timestamp();
            let mut slices = BTreeSet::new();
            for (key, row) in &entries {
                let (hour, kind, name_key, device) = key;
                let seconds = base
                    .as_ref()
                    .map_or(row.seconds, |base| base.merged_seconds(row, name_key));
                let stored = if replacement.is_some() {
                    existing.remove(key)
                } else {
                    c.one(
                        "SELECT name, seconds FROM usage_hours WHERE hour = ? AND kind = ? \
                         AND name_key = ? AND device_id = ?",
                        params![hour, kind, name_key, device],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                    )?
                };
                match stored {
                    Some((name, stored_seconds))
                        if name == row.name && stored_seconds == seconds =>
                    {
                        result.skipped += 1;
                        continue;
                    }
                    Some(_) => result.updated += 1,
                    None => result.inserted += 1,
                }
                c.execute(
                    UPSERT_USAGE,
                    params![hour, kind, name_key, device, row.name, seconds, at],
                )?;
                slices.insert((hour.clone(), (*kind).to_owned(), device.clone()));
                changed.push(json!([hour, kind, name_key, device]));
            }

            for (hour, kind, name_key, device) in existing.into_keys() {
                c.execute(
                    "DELETE FROM usage_hours WHERE hour = ? AND kind = ? \
                     AND name_key = ? AND device_id = ?",
                    params![hour, kind, name_key, device],
                )?;
                result.updated += 1;
                slices.insert((hour.clone(), kind.to_owned(), device.clone()));
                changed.push(json!([hour, kind, name_key, device]));
            }
            if let Some(sync) = Emitter::open(c, current)? {
                sync.usage_slices(c, &slices)?;
            }
            Ok(())
        })?;
        self.notify("now", cleared.into_iter().map(Value::String).collect());
        self.notify("usage", changed);
        Ok(result)
    }
}
