//! Full-copy status for `GET /v1/vds`: what the last rounds stored in `vds.copy_status`,
//! merged with the live import positions. Never touches the network.
use super::{CopyReport, STATUS_KEY};
use crate::clock::Clock;
use crate::pull::now_s;
use kapi_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What `GET /v1/vds` can show. Fixed codes and counters only; member device ids are never
/// emitted here (`GET /v1/vds` is readable by non-admin callers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyStatus {
    /// Read mode is `full` and a push target is set: the worker pulls.
    pub active: bool,
    pub last_attempt_at: Option<i64>,
    pub last_ok_at: Option<i64>,
    pub error: Option<String>,
    pub imported_total: u64,
    /// Position of the VDS author in this vault.
    pub through: u64,
    /// Sum of applied sequence numbers across tracked authors (each clamped to its known VDS head
    /// once heads are known).
    pub applied: u64,
    /// Sum of per-author VDS heads learned in the last round, or `None` when unknown.
    pub total: Option<u64>,
    /// Whole percentage (`0..=100`, floored so `100` means complete), or `None` when `total` is
    /// unknown.
    pub percent: Option<u8>,
    /// `true` once `total` is known and every tracked author has reached its VDS head.
    pub complete: bool,
}
impl CopyStatus {
    pub fn to_json(&self) -> Value {
        json!({
            "active": self.active,
            "last_attempt_at": self.last_attempt_at,
            "last_ok_at": self.last_ok_at,
            "error": self.error,
            "imported_total": self.imported_total,
            "through": self.through,
            "applied": self.applied,
            "total": self.total,
            "percent": self.percent,
            "complete": self.complete,
        })
    }
}

/// Persisted shape of `vds.copy_status` (older vaults have neither `server` nor `heads`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct StoredStatus {
    last_attempt_at: Option<i64>,
    last_ok_at: Option<i64>,
    error: Option<String>,
    imported_total: u64,
    server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    heads: Option<BTreeMap<String, u64>>,
}
impl StoredStatus {
    fn from_value(value: Option<Value>) -> Self {
        let mut status: Self = value
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if status.heads.as_ref().is_some_and(BTreeMap::is_empty) {
            status.heads = None;
        }
        status
    }
    /// Stored heads usable for `server`: legacy records without `server` still apply;
    /// a different server's heads do not.
    fn heads_for(&self, server: &str) -> Option<&BTreeMap<String, u64>> {
        self.server
            .as_deref()
            .is_none_or(|s| s == server)
            .then_some(self.heads.as_ref())
            .flatten()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Progress {
    applied: u64,
    total: Option<u64>,
    percent: Option<u8>,
    complete: bool,
}

fn progress(heads: &BTreeMap<String, u64>, peers: &BTreeMap<String, u64>, me: &str) -> Progress {
    let mut seen = false;
    let mut applied = 0u64;
    let mut total = 0u64;
    for (author, &head) in heads {
        if author == me {
            continue;
        }
        seen = true;
        let seq = peers.get(author).copied().unwrap_or(0);
        applied = applied.saturating_add(seq.min(head));
        total = total.saturating_add(head);
    }
    if !seen {
        return Progress::default();
    }
    let complete = applied >= total;
    let percent = if total == 0 {
        100
    } else {
        ((u128::from(applied) * 100) / u128::from(total)) as u8
    };
    Progress {
        applied,
        total: Some(total),
        percent: Some(percent),
        complete,
    }
}

/// Current status; works in every mode (`active: false` once the mode is `cache`). Never touches
/// the network: merges the per-author heads last stored by [`record`] with live `applied_seq`
/// values from `sync_peer_state`.
pub fn status(db: &Database) -> kapi_store::Result<CopyStatus> {
    let (stored, target, mode, me, peers) = db.read(|c| {
        let stored = c.setting_json(STATUS_KEY)?;
        let target = kapi_store::sync_state::push_target(c)?;
        let mode = kapi_store::vds_read_mode::get(c)?;
        let me = kapi_store::device::device_id_in(c)?;
        let peers = kapi_store::sync_ledger::peer_applied_seqs_except(c, &me)?;
        Ok((stored, target, mode, me, peers))
    })?;
    let stored = StoredStatus::from_value(stored);
    let through = target
        .as_ref()
        .and_then(|t| peers.get(&t.server_device_id).copied())
        .unwrap_or(0);
    let prog = match &target {
        None => Progress::default(),
        Some(t) => match stored.heads_for(&t.server_device_id) {
            Some(heads) => progress(heads, &peers, &me),
            None => Progress {
                applied: peers.values().copied().fold(0u64, u64::saturating_add),
                ..Progress::default()
            },
        },
    };
    Ok(CopyStatus {
        active: target.is_some() && mode == kapi_store::vds_read_mode::ReadMode::Full,
        last_attempt_at: stored.last_attempt_at,
        last_ok_at: stored.last_ok_at,
        error: stored.error,
        imported_total: stored.imported_total,
        through,
        applied: prog.applied,
        total: prog.total,
        percent: prog.percent,
        complete: prog.complete,
    })
}

/// Merge a finished round into the stored status, or return `None` when nothing changed and the
/// previous attempt is less than 60 seconds old.
fn merge_record(old: &StoredStatus, report: &CopyReport, now: i64) -> Option<StoredStatus> {
    let (heads, learned_change) = match &report.heads {
        Some(heads) => {
            let changed = old.heads.as_ref() != Some(heads)
                || old.server.as_deref() != Some(report.server.as_str());
            (Some(heads.clone()), changed)
        }
        None => (old.heads_for(&report.server).cloned(), false),
    };
    let changed = old.error.as_deref() != report.error || report.imported > 0 || learned_change;
    let stale = old.last_attempt_at.is_none_or(|at| now - at >= 60);
    if !changed && !stale {
        return None;
    }
    Some(StoredStatus {
        last_attempt_at: Some(now),
        last_ok_at: if report.error.is_none() {
            Some(now)
        } else {
            old.last_ok_at
        },
        error: report.error.map(str::to_owned),
        imported_total: old.imported_total + report.imported as u64,
        server: Some(report.server.clone()),
        heads,
    })
}

/// Persist the outcome of a round. Written when something changed or at most once a minute,
/// never per idle tick.
pub fn record(db: &Database, clock: &dyn Clock, report: &CopyReport) -> kapi_store::Result<()> {
    let now = now_s(clock);
    let old = StoredStatus::from_value(db.read(|c| c.setting_json(STATUS_KEY))?);
    let Some(next) = merge_record(&old, report, now) else {
        return Ok(());
    };
    let value = serde_json::to_value(&next).map_err(|_| kapi_store::Error::Invalid)?;
    db.transaction(|c| c.put_setting_json(STATUS_KEY, &value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::Halt;

    fn map(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
        entries.iter().map(|&(k, v)| (k.to_owned(), v)).collect()
    }

    #[test]
    fn progress_handles_empty_vds_clamping_rounding_and_self_author() {
        // Empty VDS (0/0) -> 100% and complete.
        assert_eq!(
            progress(&map(&[("a", 0)]), &map(&[]), "b"),
            Progress {
                applied: 0,
                total: Some(0),
                percent: Some(100),
                complete: true,
            }
        );
        // Per-author clamping: an author ahead of its head does not hide one behind.
        assert_eq!(
            progress(
                &map(&[("a", 5), ("c", 5)]),
                &map(&[("a", 10), ("c", 0)]),
                "b"
            ),
            Progress {
                applied: 5,
                total: Some(10),
                percent: Some(50),
                complete: false,
            }
        );
        // Floor rounding: 999/1000 is 99, never 100 until complete.
        assert_eq!(
            progress(&map(&[("a", 1000)]), &map(&[("a", 999)]), "b"),
            Progress {
                applied: 999,
                total: Some(1000),
                percent: Some(99),
                complete: false,
            }
        );
        // Own author is skipped; if only own author (or none) is present, progress is unknown.
        assert_eq!(
            progress(
                &map(&[("a", 4), ("b", 10)]),
                &map(&[("a", 2), ("b", 10)]),
                "b"
            ),
            Progress {
                applied: 2,
                total: Some(4),
                percent: Some(50),
                complete: false,
            }
        );
        assert_eq!(
            progress(&map(&[("b", 10)]), &map(&[("b", 10)]), "b"),
            Progress::default()
        );
        assert_eq!(
            progress(&map(&[]), &map(&[("a", 3)]), "b"),
            Progress::default()
        );
    }

    #[test]
    fn stored_status_defaults_legacy_and_corrupt_json_and_omits_absent_heads() {
        let legacy = StoredStatus::from_value(Some(json!({
            "last_attempt_at": 100,
            "last_ok_at": 90,
            "error": null,
            "imported_total": 7,
        })));
        assert_eq!(
            legacy,
            StoredStatus {
                last_attempt_at: Some(100),
                last_ok_at: Some(90),
                error: None,
                imported_total: 7,
                server: None,
                heads: None,
            }
        );
        // Empty heads map counts as unknown.
        let empty_heads = StoredStatus::from_value(Some(json!({
            "server": "a",
            "heads": {},
        })));
        assert_eq!(empty_heads.heads, None);
        // Corrupt/unexpected JSON falls back to defaults.
        assert_eq!(StoredStatus::from_value(None), StoredStatus::default());
        assert_eq!(
            StoredStatus::from_value(Some(Value::Null)),
            StoredStatus::default()
        );
        assert_eq!(
            StoredStatus::from_value(Some(json!("corrupt"))),
            StoredStatus::default()
        );
        // Serialized JSON omits `heads` when `None` and matches the persisted schema.
        let without_heads = serde_json::to_value(StoredStatus {
            last_attempt_at: Some(100),
            last_ok_at: None,
            error: Some("PUSH_5XX".into()),
            imported_total: 2,
            server: Some("a".into()),
            heads: None,
        })
        .unwrap();
        assert_eq!(
            without_heads,
            json!({
                "last_attempt_at": 100,
                "last_ok_at": null,
                "error": "PUSH_5XX",
                "imported_total": 2,
                "server": "a",
            })
        );
    }

    #[test]
    fn merge_record_applies_heads_server_and_staleness_rules() {
        let base = StoredStatus {
            last_attempt_at: Some(100),
            last_ok_at: Some(100),
            error: None,
            imported_total: 3,
            server: Some("a".into()),
            heads: Some(map(&[("a", 5)])),
        };
        // Idle round within 60s: no write.
        let mut idle = CopyReport::new("a");
        idle.heads = Some(map(&[("a", 5)]));
        assert_eq!(merge_record(&base, &idle, 159), None);
        // Same round at >= 60s: stale write updates timestamps.
        let stale = merge_record(&base, &idle, 160).unwrap();
        assert_eq!(stale.last_attempt_at, Some(160));
        assert_eq!(stale.last_ok_at, Some(160));
        assert_eq!(stale.heads, Some(map(&[("a", 5)])));
        // Error without heads on the same server keeps previous heads and last_ok_at.
        let err_same = CopyReport::new("a").stop("PUSH_5XX", Halt::Retry(None));
        let merged = merge_record(&base, &err_same, 110).unwrap();
        assert_eq!(merged.error.as_deref(), Some("PUSH_5XX"));
        assert_eq!(merged.last_ok_at, Some(100));
        assert_eq!(merged.heads, Some(map(&[("a", 5)])));
        // Error without heads on a different server drops the old server's heads.
        let err_other = CopyReport::new("z").stop("PUSH_5XX", Halt::Retry(None));
        let switched = merge_record(&base, &err_other, 110).unwrap();
        assert_eq!(switched.server.as_deref(), Some("z"));
        assert_eq!(switched.heads, None);
        // Legacy record (no stored server): error without heads keeps old heads.
        let legacy = StoredStatus {
            server: None,
            ..base.clone()
        };
        let legacy_err = merge_record(&legacy, &err_other, 110).unwrap();
        assert_eq!(legacy_err.heads, Some(map(&[("a", 5)])));
        assert_eq!(legacy_err.server.as_deref(), Some("z"));
    }
}
