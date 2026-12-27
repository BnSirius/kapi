//! Admin system diagnostics and encrypted backup endpoints.
//!
//! All seven routes are protected by [`OwnerGate::admin`] with [`OwnerDenied::NotFound`]:
//! unauthenticated requests get `401`, non-admin scopes get `403`, and restricted views get
//! `404` before any query or body parsing runs. None of these routes return personal content or
//! secrets.
use crate::handlers::{ok, S};
use crate::http::{opt_bool, optional_object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::dbf;
use crate::vault_session::blocking;
use kapi_store::backups::{storage_snapshot, BackupError, BackupManager, BackupPolicy};
use kapi_store::Error as StoreError;
use serde_json::{json, Value};
use std::sync::Arc;

type C = Arc<Ctx>;

fn backup_fail(err: BackupError) -> Fail {
    match err {
        BackupError::Locked => Fail::new(503),
        BackupError::InvalidId => Fail::field_invalid(),
        BackupError::NotFound => Fail::new(404),
        BackupError::Symlink | BackupError::Unencrypted | BackupError::Corrupt(_) => Fail::new(422),
        BackupError::InsufficientSpace { .. } => Fail::new(409),
        BackupError::Store(StoreError::Locked) => Fail::new(503),
        BackupError::Store(StoreError::QueryBudget) => Fail::budget(),
        BackupError::Io(_) | BackupError::Store(_) | BackupError::Database(_) => Fail::new(500),
    }
}

fn schema_version(db: &kapi_store::Database) -> Result<Option<i64>, Fail> {
    db.read(|c| {
        let has_table = c
            .one(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version'",
                [],
                |_| Ok(()),
            )?
            .is_some();
        if !has_table {
            return Ok(None);
        }
        c.one("SELECT version FROM schema_version", [], |r| r.get(0))
    })
    .map_err(dbf)
}

/// `GET /v1/system/health`: operational health summary (no personal content or secrets).
pub fn health(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ctx.query.only(&[])?;
        let schema_version = schema_version(&live.db)?;
        let sources: Value = match state.runner() {
            Some(runner) => runner.health_snapshots(),
            None => json!([]),
        };
        ok(&json!({
            "status": "ok",
            "vault": "unlocked",
            "schema_version": schema_version,
            "role": state.cfg.instance_role(),
            "sources": sources,
        }))
    })
}

/// `GET /v1/system/storage`: aggregate database, WAL, backup, and table-count metrics.
pub fn storage(state: S, ctx: &Ctx) -> R {
    let (data_dir, db) = state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ctx.query.only(&[])?;
        Ok::<_, Fail>((state.cfg.data_dir.clone(), Arc::clone(&live.db)))
    })?;
    let snapshot = storage_snapshot(&data_dir, &db).map_err(backup_fail)?;
    ok(&json!(snapshot))
}

/// `GET /v1/system/jobs`: aggregate state of background/async job lanes (no personal content).
pub fn jobs(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
        ctx.query.only(&[])?;
        let summary_active = state.summary_worker.active();
        let media_active = state.media.jobs.active();
        ok(&json!({
            "jobs": [
                {
                    "kind": "summary",
                    "active": summary_active,
                    "state": if summary_active > 0 { "running" } else { "idle" },
                },
                {
                    "kind": "media_enrich",
                    "active": media_active,
                    "state": if media_active > 0 { "running" } else { "idle" },
                }
            ]
        }))
    })
}

/// `GET /v1/system/metrics`: basic operational counters (no personal content or secrets).
pub fn metrics(state: S, ctx: &Ctx) -> R {
    let (data_dir, db, sources_count) = state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ctx.query.only(&[])?;
        let sources_count = state.runner().map_or(0, |runner| runner.available().len());
        Ok::<_, Fail>((
            state.cfg.data_dir.clone(),
            Arc::clone(&live.db),
            sources_count,
        ))
    })?;
    let snapshot = storage_snapshot(&data_dir, &db).map_err(backup_fail)?;
    ok(&json!({
        "schema_version": snapshot.schema_version,
        "events_count": snapshot.events_count,
        "reviews_count": snapshot.reviews_count,
        "media_items_count": snapshot.media_items_count,
        "backups_count": snapshot.backups_count,
        "sources_count": sources_count,
    }))
}

/// `GET /v1/backups`: lists encrypted backup files under `<data_dir>/backups/`.
pub fn list_backups(state: S, ctx: &Ctx) -> R {
    let data_dir = state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
        ctx.query.only(&[])?;
        Ok::<_, Fail>(state.cfg.data_dir.clone())
    })?;
    let backups = BackupManager::new(data_dir)
        .list_backups()
        .map_err(backup_fail)?;
    ok(&json!({ "backups": backups }))
}

/// `POST /v1/backups`: creates an encrypted backup (and optionally prunes with default policy).
pub async fn create_backup(state: S<'_>, ctx: C) -> R {
    let _guard = state.lifecycle().await;
    let (data_dir, db, prune) = {
        let state = Arc::clone(state);
        let ctx = Arc::clone(&ctx);
        blocking(move || {
            state.with_state(|| {
                let live = OwnerGate::admin(&state, &ctx, OwnerDenied::NotFound)?.live;
                ctx.query.only(&[])?;
                let body = optional_object(&ctx)?.unwrap_or_default();
                for key in body.keys() {
                    if key != "prune" {
                        return Err(Fail::field_unknown());
                    }
                }
                let prune = opt_bool(&body, "prune", false)?;
                Ok((state.cfg.data_dir.clone(), Arc::clone(&live.db), prune))
            })
        })
        .await??
    };
    let (backup, pruned) = blocking(move || {
        let mgr = BackupManager::new(data_dir);
        let entry = mgr.create_backup(&db).map_err(backup_fail)?;
        let pruned = if prune {
            mgr.prune(&BackupPolicy::default())
                .map_err(backup_fail)?
                .deleted
                .len()
        } else {
            0
        };
        Ok::<_, Fail>((entry, pruned))
    })
    .await??;
    ok(&json!({ "backup": backup, "pruned": pruned }))
}

/// `POST /v1/backups/{id}/verify`: verifies encryption, vault-key decryption and integrity.
pub async fn verify_backup(state: S<'_>, ctx: C) -> R {
    let _guard = state.lifecycle().await;
    let (data_dir, vault, id) = {
        let state = Arc::clone(state);
        let ctx = Arc::clone(&ctx);
        blocking(move || {
            state.with_state(|| {
                OwnerGate::admin(&state, &ctx, OwnerDenied::NotFound)?;
                ctx.query.only(&[])?;
                let body = optional_object(&ctx)?.unwrap_or_default();
                if !body.is_empty() {
                    return Err(Fail::field_unknown());
                }
                Ok((
                    state.cfg.data_dir.clone(),
                    Arc::clone(&state.vault),
                    ctx.param(0).to_owned(),
                ))
            })
        })
        .await??
    };
    let result = blocking(move || {
        BackupManager::new(data_dir)
            .verify_backup(&vault, &id)
            .map_err(backup_fail)
    })
    .await??;
    ok(&json!(result))
}
