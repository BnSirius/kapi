//! Source configuration, purge, connectivity test, Trakt auth and handoff routes.
use crate::handlers::{ok, S};
use crate::http::{any_object, object, optional_object, req_str, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::role::Role;
use crate::runner::{SourceFail, SourceHost};
use crate::state::{clock_seconds, AppState};
use crate::util::json_response;
use crate::vault_session::blocking_ctx as blocking;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type C = Arc<Ctx>;

/// Defense in depth: source settings are configuration, never credentials.
pub fn safe_settings(value: &Value) -> Value {
    const SENSITIVE: [&str; 7] = [
        "secret",
        "token",
        "password",
        "api_key",
        "client_id",
        "authorization",
        "credential",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, item)| {
                    (key.ends_with("_set") && item.is_boolean())
                        || !SENSITIVE
                            .iter()
                            .any(|part| key.to_lowercase().contains(part))
                })
                .map(|(key, item)| (key.clone(), safe_settings(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(safe_settings).collect()),
        other => other.clone(),
    }
}

fn available_sources(state: S<'_>, runner: &dyn SourceHost) -> Vec<String> {
    let mut names = runner.available();
    if !state.cfg.role().collects_local_sources() {
        for name in Role::local_only_sources() {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
    }
    names
}

/// K5: on the server role, machine-local collectors are listed as disabled and never collected.
pub(crate) fn sources_status(state: &AppState, runner: &dyn SourceHost) -> Value {
    let mut status = runner.status();
    if !state.cfg.role().collects_local_sources() {
        if let Some(map) = status.as_object_mut() {
            for name in Role::local_only_sources() {
                map.insert(
                    name.to_owned(),
                    json!({"name": name, "enabled": false, "state": "off", "reason": "server_role"}),
                );
            }
        }
    }
    status
}

fn source(state: S<'_>, name: &str) -> Result<Arc<dyn SourceHost>, Fail> {
    let Some(runner) = state.runner() else {
        return Err(Fail::new(404));
    };
    if runner.available().iter().any(|n| n == name) || state.cfg.role().is_local_disabled(name) {
        Ok(runner)
    } else {
        Err(Fail::new(404))
    }
}

/// Mutating source routes: a listed-but-never-collected source (K5) answers a fixed 409.
fn collectable_source(state: S<'_>, name: &str) -> Result<Arc<dyn SourceHost>, Fail> {
    let runner = source(state, name)?;
    if state.cfg.role().is_local_disabled(name) {
        return Err(Fail::coded(409, crate::codes::SERVER_ROLE_LOCAL_SOURCE));
    }
    Ok(runner)
}

fn mark_server_role(target: &mut Map<String, Value>, state: S<'_>, name: &str) {
    if !state.cfg.role().is_local_disabled(name) {
        return;
    }
    // "Synced" = a device (not this server) owns the source, i.e. its data can arrive.
    let synced = state
        .live()
        .and_then(|live| kapi_store::ownership::ownership(&live.db, name).ok())
        .and_then(|v| v.get("owner").and_then(Value::as_str).map(str::to_owned))
        .is_some_and(|owner| owner != "server");
    target.insert("server_role_disabled".into(), json!(true));
    target.insert("synced".into(), json!(synced));
}

fn source_ownership(state: S<'_>, runner: &dyn SourceHost, name: &str) -> Option<Value> {
    if state.cfg.role().is_local_disabled(name) {
        state
            .live()
            .and_then(|live| kapi_store::ownership::describe(&live.db, name).ok())
    } else {
        runner.ownership(name)
    }
}

fn source_detail(state: S<'_>, runner: &Arc<dyn SourceHost>, name: &str) -> Value {
    let mut detail = Map::new();
    mark_server_role(&mut detail, state, name);
    let settings = if state.cfg.role().is_local_disabled(name) {
        json!({})
    } else {
        safe_settings(&runner.settings(name))
    };
    detail.insert("settings".into(), settings);
    detail.insert(
        "status".into(),
        sources_status(state, &**runner)
            .get(name)
            .cloned()
            .unwrap_or(Value::Null),
    );
    if let Some(ownership) = source_ownership(state, &**runner, name) {
        detail.insert("ownership".into(), ownership);
    }
    Value::Object(detail)
}

pub fn list_sources(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
        let Some(runner) = state.runner() else {
            return ok(&json!([]));
        };
        let statuses = sources_status(state, &*runner);
        let items: Vec<Value> = available_sources(state, &*runner)
            .iter()
            .map(|name| {
                let status = statuses.get(name).cloned().unwrap_or(Value::Null);
                let mut item = Map::new();
                item.insert("name".into(), json!(name));
                mark_server_role(&mut item, state, name);
                if let Some(ownership) = source_ownership(state, &*runner, name) {
                    item.insert("ownership".into(), ownership);
                }
                item.insert(
                    "enabled".into(),
                    status.get("enabled").cloned().unwrap_or(Value::Null),
                );
                item.insert("status".into(), status);
                Value::Object(item)
            })
            .collect();
        ok(&Value::Array(items))
    })
}

pub fn get_source(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
        let runner = source(state, ctx.param(0))?;
        ok(&source_detail(state, &runner, ctx.param(0)))
    })
}

/// `GET /v1/sources/health`: secret-free operational health snapshots (owner + admin only).
pub fn sources_health(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
        ctx.query.only(&[])?;
        let sources = match state.runner() {
            Some(runner) => runner.health_snapshots(),
            None => json!([]),
        };
        ok(&json!({ "sources": sources }))
    })
}

fn runner_error(fail: SourceFail) -> Fail {
    match fail {
        SourceFail::Conflict => Fail::new(409),
        SourceFail::Timeout => Fail::new(504),
        SourceFail::Invalid => Fail::field_invalid(),
        SourceFail::Field { detail, reason } => {
            let mut fail = Fail::field_invalid();
            fail.text = Some(detail);
            fail.reason = Some(reason);
            fail
        }
        _ => Fail::new(400),
    }
}

/// Request flag of `PUT /v1/sources/{name}` (never a stored setting): switch the other enabled
/// music source off in the same transaction. Only `true` is accepted.
const REPLACE_MUSIC_SOURCE: &str = "replace_music_source";

pub async fn put_source(state: S<'_>, ctx: C) -> R {
    let mut settings = any_object(&ctx)?;
    let replace = match settings.remove(REPLACE_MUSIC_SOURCE) {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(Fail::field_invalid()),
    };
    let _lifecycle = state.lifecycle().await;
    let (runner, closed) = blocking(state, &ctx, move |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            let runner = collectable_source(state, ctx.param(0))?;
            let settings = Value::Object(settings);
            let closed = if replace {
                runner.set_settings_replacing(ctx.param(0), &settings)
            } else {
                runner
                    .set_settings(ctx.param(0), &settings)
                    .map(|()| Vec::new())
            }
            .map_err(|fail| match fail {
                // Only a refused value says why; every other failure stays the plain FIELD_INVALID.
                field @ SourceFail::Field { .. } => runner_error(field),
                _ => Fail::field_invalid(),
            })?;
            Ok((runner, closed))
        })
    })
    .await?;
    // A replaced source ends exactly like a disabled one: its task is awaited and not restarted.
    for other in &closed {
        runner.reload(other).await;
    }
    runner.reload(ctx.param(0)).await;
    blocking(state, &ctx, move |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            state.publish_status()?;
            Ok(source_detail(state, &runner, ctx.param(0)))
        })
    })
    .await
    .map(|detail| json_response(200, &detail))
}

pub async fn delete_source(state: S<'_>, ctx: C) -> R {
    let _lifecycle = state.lifecycle().await;
    let deleted = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
            let runner = collectable_source(state, ctx.param(0))?;
            let deleted = runner.purge(ctx.param(0));
            // Purged source data is output policy data: invalidate queued old frames, then close
            // streams (same order as `put_device`; the ACK barrier in `app.rs` drains the rest).
            live.ingest.advance_privacy_revision();
            state.bus.close("source_data_purged", Value::Null);
            Ok(deleted)
        })
    })
    .await?;
    ok(&json!({ "deleted": deleted }))
}

pub async fn test_source(state: S<'_>, ctx: C) -> R {
    let candidate = optional_object(&ctx)?.unwrap_or_default();
    let _lifecycle = state.lifecycle().await;
    let runner = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            collectable_source(state, ctx.param(0))
        })
    })
    .await?;
    let name = ctx.param(0).to_owned();
    let Some(test) = runner.test_connection(&name, Value::Object(candidate)) else {
        return Err(Fail::new(404));
    };
    {
        let now = clock_seconds(&state.cfg.clock);
        let mut attempts = crate::sessions::lock(&state.test_attempts);
        if attempts.get(&name).is_some_and(|last| now - last < 3.0) {
            return Err(Fail::with(429, "retry-after", "3"));
        }
        attempts.insert(name.clone(), now);
    }
    ok(&test.await.map_err(runner_error)?)
}

pub async fn trakt_auth(state: S<'_>, ctx: C, action: &'static str) -> R {
    let _lifecycle = state.lifecycle().await;
    let runner = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            source(state, "trakt")
        })
    })
    .await?;
    let Some(call) = runner.source_auth("trakt", action) else {
        return Err(Fail::new(404));
    };
    match call.await {
        Ok(result) => {
            if action != "status" {
                blocking(state, &ctx, |state, _| state.publish_status().map(|_| ())).await?;
            }
            ok(&result)
        }
        Err(SourceFail::Suspended) => {
            let mut fail = Fail::new(409);
            fail.text = Some("Toplama duraklatıldı");
            fail.code = Some(crate::codes::SOURCE_SUSPENDED);
            Err(fail)
        }
        Err(SourceFail::Reason(reason)) => {
            // The panel reads `detail` as the machine reason (`trakt_*`); `code` is its stable
            // upper-case twin.
            use crate::codes as c;
            const REASONS: [(&str, &str); 6] = [
                ("trakt_auth_required", c::TRAKT_AUTH_REQUIRED),
                ("trakt_auth_denied", c::TRAKT_AUTH_DENIED),
                ("trakt_token_expired", c::TRAKT_TOKEN_EXPIRED),
                ("trakt_rate_limited", c::TRAKT_RATE_LIMITED),
                ("trakt_unavailable", c::TRAKT_UNAVAILABLE),
                ("trakt_invalid_client", c::TRAKT_INVALID_CLIENT),
            ];
            let (text, code) = REASONS
                .iter()
                .copied()
                .find(|(text, _)| *text == reason.as_str())
                .unwrap_or(("trakt_unavailable", c::TRAKT_UNAVAILABLE));
            let mut fail = Fail::new(400);
            fail.text = Some(text);
            fail.code = Some(code);
            Err(fail)
        }
        Err(_) => Err(Fail::new(400)),
    }
}

/// The claim body is a hand-off record: exactly its six keys with their JSON types (the values
/// are judged by the store, which answers `FIELD_INVALID`). Checked after the owner gate (an
/// unprivileged caller gets 403 whatever it sent) and before the source lookup, so a malformed
/// body is the same `400` whatever the source name.
fn check_handoff_record(map: &Map<String, Value>) -> Result<(), Fail> {
    const KEYS: [&str; 6] = [
        "version",
        "source",
        "issuer",
        "target",
        "generation",
        "cursor",
    ];
    if map.keys().any(|k| !KEYS.contains(&k.as_str())) {
        return Err(Fail::field_unknown());
    }
    for (key, fits) in [
        (
            "version",
            (|v: &Value| v.is_i64() || v.is_u64()) as fn(&Value) -> bool,
        ),
        ("source", Value::is_string),
        ("issuer", Value::is_string),
        ("target", Value::is_string),
        ("generation", |v: &Value| v.is_i64() || v.is_u64()),
        ("cursor", Value::is_object),
    ] {
        match map.get(key) {
            None => return Err(Fail::field_missing()),
            Some(value) if fits(value) => {}
            Some(_) => return Err(Fail::field_type()),
        }
    }
    Ok(())
}

pub async fn transfer(state: S<'_>, ctx: C, action: &'static str) -> R {
    let value = if action == "release" {
        let body = object(&ctx, &["target"])?;
        Value::String(req_str(&body, "target")?)
    } else {
        Value::Object(any_object(&ctx)?)
    };
    let _lifecycle = state.lifecycle().await;
    let checked = value.clone();
    let runner = blocking(state, &ctx, move |state, ctx| {
        state.with_state(|| {
            OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?;
            if let Value::Object(record) = &checked {
                check_handoff_record(record)?;
            }
            collectable_source(state, ctx.param(0))
        })
    })
    .await?;
    let name = ctx.param(0).to_owned();
    let Some(call) = runner.transfer(&name, action, value) else {
        return Err(Fail::new(404));
    };
    let result = call.await.map_err(runner_error)?;
    blocking(state, &ctx, |state, _| {
        state.with_state(|| {
            state.require_unlocked()?;
            state.publish_status().map(|_| ())
        })
    })
    .await?;
    ok(&result)
}
