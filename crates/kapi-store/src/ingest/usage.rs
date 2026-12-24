use super::{matches_rules, value_error, Ingest, IngestResult};
use crate::sync_hooks::Emitter;
use crate::{Error, Result};
use kapi_model::{UsageHour, Utc};
use rusqlite::params;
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

impl Ingest {
    pub fn upsert_usage(&self, rows: &[UsageHour]) -> Result<IngestResult> {
        self.write_usage(rows, None)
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
            Some(HourScope {
                hour,
                device_id,
                kinds,
            }),
        )
    }

    fn write_usage(
        &self,
        rows: &[UsageHour],
        replacement: Option<HourScope<'_>>,
    ) -> Result<IngestResult> {
        let mut result = IngestResult::default();
        let (mut changed, mut cleared) = (Vec::new(), Vec::new());
        self.tx(|c| {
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
                    || matches_rules(&rules, &[(row.kind.as_str(), vec![row.name.clone()])])
                {
                    result.skipped += 1;
                    continue;
                }
                accepted.push((row.key(), row));
            }
            // Replacement keeps the last allowed row per key. Upsert processes input in order.
            let wanted: BTreeMap<_, _> = if replacement.is_some() {
                accepted.drain(..).collect()
            } else {
                BTreeMap::new()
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
            for (key, row) in accepted
                .iter()
                .map(|(key, row)| (key, row))
                .chain(wanted.iter())
            {
                let (hour, kind, name_key, device) = key;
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
                    Some((name, seconds)) if name == row.name && seconds == row.seconds => {
                        result.skipped += 1;
                        continue;
                    }
                    Some(_) => result.updated += 1,
                    None => result.inserted += 1,
                }
                c.execute(
                    UPSERT_USAGE,
                    params![hour, kind, name_key, device, row.name, row.seconds, at],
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
