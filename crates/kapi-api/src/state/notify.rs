//! Change notifications, status publishing, privacy pause and SSE frame formatting.
use super::{dbf, AppState, UnlockGen, VERSION};
use crate::http::Fail;
use crate::sessions::lock;
use kapi_model::json_text;
use kapi_store::{queries, Database, Error as StoreError};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

impl AppState {
    // ---- change notifications --------------------------------------------------------------

    /// Ingest invokes this after COMMIT. The mutex protects the reread against lock and other
    /// writers; nothing here awaits.
    pub(super) fn changed(
        &self,
        gen: UnlockGen,
        db: &Arc<Database>,
        kind: &str,
        identifiers: &[Value],
    ) {
        self.with_state(|| {
            let Some(live) = self.live() else { return };
            if live.gen != gen {
                return;
            }
            match kind {
                "privacy" => self.bus.close("privacy_changed", Value::Null),
                "now" => {
                    if let Ok(state) = queries::now(db, || self.clock()) {
                        if let Ok(value) = serde_json::to_value(&state) {
                            self.bus.publish("now", value);
                        }
                    }
                }
                "usage" => {
                    let mut rows: Vec<Value> = Vec::new();
                    let mut seen = BTreeSet::new();
                    for key in identifiers {
                        let Some(parts) = key.as_array() else {
                            continue;
                        };
                        let (Some(hour), Some(kind_name), Some(name_key)) = (
                            parts.first().and_then(Value::as_str),
                            parts.get(1).and_then(Value::as_str),
                            parts.get(2).and_then(Value::as_str),
                        ) else {
                            continue;
                        };
                        if !seen.insert((
                            hour.to_owned(),
                            kind_name.to_owned(),
                            name_key.to_owned(),
                        )) {
                            continue;
                        }
                        if let Ok(Some(row)) =
                            queries::usage_hour_row(db, hour, kind_name, name_key)
                        {
                            rows.push(row);
                        }
                    }
                    if !rows.is_empty() {
                        self.bus.publish("usage", Value::Array(rows));
                    }
                }
                "event" => {
                    for identity in identifiers {
                        if let Some(id) = identity.as_str() {
                            if let Ok(Some(event)) = queries::event_by_id(db, id) {
                                self.bus.publish("event", event.to_value());
                            }
                        }
                    }
                }
                "source_data" if identifiers.iter().any(|v| v == "superproductivity") => {
                    // Only owner streams accept this topic; no task data crosses the bus.
                    self.bus.publish("productivity", json!({}));
                }
                _ => {}
            }
        });
    }

    // ---- status ----------------------------------------------------------------------------

    pub fn status(&self) -> Result<Value, Fail> {
        self.with_live(|live| {
            let paused = live.ingest.is_paused().map_err(dbf)?;
            let pause = live
                .db
                .read(|c| c.setting_json("privacy_pause"))
                .map_err(dbf)?;
            let until = pause
                .as_ref()
                .and_then(|p| p.get("until"))
                .cloned()
                .unwrap_or(Value::Null);
            let sources = self
                .runner()
                .map_or_else(|| json!({}), |r| crate::sources_routes::sources_status(self, &*r));
            Ok(json!({
                "kapi": {"locked": false, "paused": paused, "paused_until": until, "version": VERSION},
                "sources": sources,
            }))
        })
    }

    pub fn publish_status(&self) -> Result<Value, Fail> {
        self.with_state(|| {
            let status = self.status()?;
            let mut last = lock(&self.last_status);
            if last.as_ref() != Some(&status) {
                *last = Some(status.clone());
                self.bus.publish("status", status.clone());
            }
            Ok(status)
        })
    }

    pub fn pause(&self, minutes: Option<i64>) -> Result<(), Fail> {
        self.with_live(|live| {
            let had_now = queries::has_now_state(&live.db).map_err(dbf)?;
            live.ingest.pause(minutes).map_err(|error| match error {
                StoreError::Value(_) => Fail::field_invalid(),
                other => dbf(other),
            })?;
            if !had_now {
                self.changed(live.gen, &live.db, "now", &[json!("pause")]);
            }
            self.publish_status()?;
            Ok(())
        })
    }
}

/// `json_text` of an SSE payload (sorted keys, compact, no ASCII escaping).
pub fn frame(kind: &str, payload: &Value) -> String {
    format!(
        "event: {kind}\ndata: {}\n\n",
        json_text(payload).unwrap_or_else(|_| "null".into())
    )
}
