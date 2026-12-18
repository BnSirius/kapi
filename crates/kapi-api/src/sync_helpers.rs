//! Shared sync helpers used across sync/vds routes, setup, pairing, and panel grants.
use crate::codes;
use crate::handlers::S;
use crate::http::{req_str, Ctx, Fail};
use crate::state::{dbf, Live};
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::Error as StoreError;
use serde_json::{json, Map, Value};
use std::path::Path;

/// Longest folder path / name / fingerprint / id accepted (characters).
pub(crate) const MAX_PATH: usize = 4096;
pub(crate) const MAX_SHORT: usize = 256;
/// A pairing message is at most one armored `MAX_MESSAGE_BYTES` (256 KiB).
pub(crate) const MAX_MESSAGE: usize = 360_000;
pub(crate) const MAX_SECRET: usize = 1024;

/// A store failure as a content-free coded failure.
pub(crate) fn sync_fail(error: StoreError) -> Fail {
    match error {
        StoreError::Value(code) => Fail::coded(400, codes::passthrough(&code)),
        StoreError::Outbox(o) => Fail::coded(409, o.code()),
        StoreError::Invalid => Fail::coded(400, codes::SYNC_FAILED),
        other => dbf(other),
    }
}

pub(crate) fn require_on(live: &Live) -> Result<(), Fail> {
    match live.db.read(kapi_store::sync_outbox::is_enabled) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Fail::coded(409, codes::SYNC_OFF)),
        Err(error) => Err(dbf(error)),
    }
}

/// A string field within `1..=max` characters (400 `SYNC_INPUT` otherwise).
pub(crate) fn text(map: &Map<String, Value>, key: &str, max: usize) -> Result<String, Fail> {
    let value = req_str(map, key)?;
    let value = value.trim().to_owned();
    if value.is_empty() || value.chars().count() > max {
        return Err(Fail::coded(400, codes::SYNC_INPUT));
    }
    Ok(value)
}

pub(crate) fn now(state: S) -> Utc {
    state.clock()
}

/// Retry-After gate shared with unlock/login: wrong secrets on these routes count there.
pub(crate) fn limited(state: S, ctx: &Ctx) -> Result<(), Fail> {
    state.panel.check_limit(&ctx.peer)
}

pub(crate) fn wrong(state: S, ctx: &Ctx, code: &'static str) -> Fail {
    state.panel.record_failure(&ctx.peer);
    Fail::coded(400, code)
}

/// Create (the user asked) and pin the sync folder on the machine running kapi. Mirrors
/// `kapi sync`'s `prepare_folder`; relative paths are refused because the server's working
/// directory is not something the panel user can see.
pub(crate) fn prepare_folder(raw: &str) -> Result<String, Fail> {
    use std::os::unix::fs::DirBuilderExt;
    let bad = || Fail::coded(400, codes::SYNC_FOLDER);
    let dir = Path::new(raw);
    if !dir.is_absolute() || raw.contains('\0') {
        return Err(bad());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| bad())?;
    let path = dir.canonicalize().map_err(|_| bad())?;
    if !path.is_dir() {
        return Err(bad());
    }
    path.to_str().map(str::to_owned).ok_or_else(bad)
}

/// HTTPS push target (6.4): set and cleared by the CLI or `PUT/DELETE /v1/sync/push-target`.
/// `null` while the folder transport is in use. The last worker error is `worker.error`
/// (`PUSH_*`).
pub(crate) fn push_json(live: &Live, me: Option<&str>) -> Result<Value, Fail> {
    live.db
        .read(|c| {
            let Some(target) = sync_state::push_target(c)? else {
                return Ok(Value::Null);
            };
            let acked = match me {
                Some(me) => kapi_store::sync_ledger::receipt_applied_seq(
                    c,
                    target.server_device_id.as_str(),
                    me,
                )?,
                None => 0,
            };
            let server_status = control::device_status(c, target.server_device_id.as_str())?;
            Ok(json!({
                "url": target.url,
                "server_device_id": target.server_device_id,
                "server_status": server_status,
                "acked_through": acked,
            }))
        })
        .map_err(dbf)
}

/// `scheme://host[:port]` of a validated HTTPS push URL, `None` for anything else (the CLI
/// also accepts loopback `http`, which is never an origin the shell may open).
pub(crate) fn https_origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("https://{authority}"))
}

/// Founds the owner group and switches the worker on, in the caller's transaction. Shared by
/// `POST /v1/sync/enable` and the server role's first-run setup (the recovery key is in hand
/// there, so the panel never has to ask for it again).
pub(crate) fn found_group(
    c: &kapi_store::Conn<'_>,
    key: &kapi_crypto::Key,
    founder: kapi_store::sync_control::Role,
    folder: &str,
    at: Utc,
) -> kapi_store::Result<()> {
    control::create_group_in(c, key, founder, at)?;
    sync_state::set_folder(c, folder)?;
    sync_state::set_worker_enabled(c, true)?;
    sync_state::start_baselines(c, at)?;
    Ok(())
}

/// A VDS origin for the connection code: `https://host[:port]`, nothing else, and acceptable to
/// the push-target validator too (the desktop sets it as its HTTPS target after pairing).
pub(crate) fn connect_origin(state: S, url: &str) -> Result<String, Fail> {
    if !pairing::valid_origin(url) {
        return Err(Fail::field_invalid());
    }
    let validate = state
        .cfg
        .sync
        .push_target_validator
        .as_ref()
        .ok_or_else(|| Fail::coded(409, codes::SYNC_FAILED))?;
    match validate(url) {
        Some(valid) if valid == url => Ok(valid),
        _ => Err(Fail::field_invalid()),
    }
}

/// After `join_finish`: this device must not collect what the group gave to the owner (5.8c
/// item 7); wakes the worker. Returns the reconciled sources.
pub(crate) fn after_install(state: S, live: &Live) -> Result<Vec<String>, Fail> {
    let changed = live
        .db
        .transaction(sync_state::reconcile_source_owners)
        .map_err(sync_fail)?;
    state.wake_sync();
    Ok(changed)
}

/// Validate `url` (same rules as `PUT /v1/sync/push-target`), pick the server device (`wanted`,
/// or the one active `role=server` member) and store the HTTPS target. Caller holds the vault
/// mutex and has checked that sync is on.
pub(crate) fn bind_push_target(
    state: S,
    live: &Live,
    url: &str,
    wanted: Option<&str>,
) -> Result<(), Fail> {
    let validate = state
        .cfg
        .sync
        .push_target_validator
        .as_ref()
        .ok_or_else(|| Fail::coded(409, codes::SYNC_FAILED))?;
    let url = validate(url).ok_or_else(|| Fail::coded(400, codes::SYNC_PUSH_URL))?;
    let server = live
        .db
        .read(|c| kapi_store::sync_migration::server_device(c, wanted))
        .map_err(dbf)?
        .map_err(|_| Fail::coded(409, codes::SYNC_PUSH_SERVER))?;
    live.db
        .transaction(|c| {
            sync_state::set_push_target(
                c,
                &sync_state::PushTarget {
                    url,
                    server_device_id: server,
                },
            )
        })
        .map_err(sync_fail)?;
    state.vds_reads.reset();
    state.wake_sync();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::https_origin;

    #[test]
    fn the_origin_is_scheme_host_and_port_of_an_https_target_only() {
        assert_eq!(
            https_origin("https://kapi.example.test/vds/x").as_deref(),
            Some("https://kapi.example.test")
        );
        assert_eq!(
            https_origin("https://kapi.example.test:8443").as_deref(),
            Some("https://kapi.example.test:8443")
        );
        for bad in [
            "http://127.0.0.1:8080",
            "https://",
            "https:///x",
            "https://u:p@kapi.example.test",
            "ftp://kapi.example.test",
            "kapi.example.test",
        ] {
            assert_eq!(https_origin(bad), None, "{bad}");
        }
    }
}
