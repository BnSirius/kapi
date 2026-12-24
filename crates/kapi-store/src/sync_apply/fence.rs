//! Purge fences and effective time intervals for remote records.
use super::ApplyResult;
use crate::Conn;
use kapi_model::Utc;
use serde_json::Value;

pub(super) const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;

#[derive(Debug, Clone)]
pub(super) struct Fence {
    pub(super) device: Option<String>,
    pub(super) from: Option<i64>,
    pub(super) to: Option<i64>,
    pub(super) epoch: u64,
}

pub(super) fn load_fences(c: &Conn<'_>, source_id: &str) -> ApplyResult<Vec<Fence>> {
    Ok(c.all(
        "SELECT device_id, from_us, to_us, new_data_epoch FROM sync_purge_fences \
         WHERE source_id = ?",
        [source_id],
        |r| {
            Ok(Fence {
                device: r.get(0)?,
                from: r.get(1)?,
                to: r.get(2)?,
                epoch: r.get::<_, i64>(3)? as u64,
            })
        },
    )?)
}

fn device_matches(fence: &Fence, device: Option<&str>) -> bool {
    match (&fence.device, device) {
        (None, _) => true,
        (Some(f), Some(d)) => f == d,
        (Some(_), None) => false,
    }
}

/// A timed record `[start, end)` inside a fenced range is blocked for good, whatever its
/// epoch (the new owner re-collecting the same old period included).
pub(super) fn fence_timed(fences: &[Fence], device: Option<&str>, start: i64, end: i64) -> bool {
    let end = end.max(start + 1);
    fences.iter().any(|f| {
        device_matches(f, device)
            && f.from.is_none_or(|from| from < end)
            && f.to.is_none_or(|to| start < to)
    })
}

/// An undated record is closed by a full-source purge of a later epoch only.
pub(super) fn fence_untimed(fences: &[Fence], epoch: u64) -> bool {
    fences
        .iter()
        .any(|f| f.device.is_none() && f.from.is_none() && epoch < f.epoch)
}

/// Time of the record is unknown: be conservative whenever a fence has a time bound.
pub(super) fn fence_unknown_time(fences: &[Fence], device: Option<&str>) -> bool {
    fences
        .iter()
        .any(|f| device_matches(f, device) && (f.from.is_some() || f.to.is_some()))
}

fn day_floor(micros: i64) -> i64 {
    micros - micros.rem_euclid(DAY)
}

/// Effective interval of a book-finished instant. Date-only text, or any stated
/// precision (the code table of `source_finished_at_precision` is not specified), covers
/// the whole day: protective.
fn finished_interval(text: &str, wide: bool) -> Option<(i64, i64)> {
    let parsed = if text.len() == 10 {
        Utc::parse(&format!("{text}T00:00:00Z")).ok()?
    } else {
        Utc::parse(text).ok()?
    };
    let start = parsed.micros();
    Some(if text.len() == 10 || wide {
        let day = day_floor(start);
        (day, day + DAY)
    } else {
        (start, start + 1)
    })
}

fn precise(value: Option<&Value>) -> bool {
    value.is_some_and(|v| !v.is_null())
}

/// Effective time interval for an event from raw fields.
/// `None`: unknown time (a Hardcover read without a usable `source_finished_at`).
pub(super) fn event_interval(
    provider: &str,
    event_type: &str,
    meta: Option<&serde_json::Map<String, Value>>,
    started: Utc,
    ended: Option<Utc>,
) -> Option<(i64, i64)> {
    if provider == "hardcover" && event_type == "read" {
        let meta = meta?;
        let text = meta.get("source_finished_at").and_then(Value::as_str);
        let wide = precise(meta.get("source_finished_at_precision"));
        return text.and_then(|t| finished_interval(t, wide));
    }
    let start = started.micros();
    let end = ended.map(Utc::micros).unwrap_or(start + 1);
    Some((start, end.max(start + 1)))
}

/// `Some(None)`: timed but unknown; `None`: untimed.
pub(super) fn snapshot_interval(kind: &str, payload: &Value) -> Option<Option<(i64, i64)>> {
    if kind != "book_read" {
        return None;
    }
    let text = payload.get("source_finished_at").and_then(Value::as_str);
    let wide = precise(payload.get("source_finished_at_precision"));
    Some(text.and_then(|t| finished_interval(t, wide)))
}
