//! K59: where the VDS panel's first-use wizard stopped (`GET|PUT /v1/panel/onboarding`).
//!
//! One vault setting (`panel.onboarding`): `{"step": "connect"|"sources"|"activitywatch"|
//! "done", "skipped": [...]}`. Per vault, owner view with `admin`; like the time zone it is
//! neither synchronized nor exported (the export allow list names its settings rows). An absent
//! or damaged row reads as `{"step": "connect", "skipped": []}`.
use crate::handlers::{ok, S};
use crate::http::{object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::dbf;
use serde_json::{json, Value};

/// `settings.key` of the wizard position.
pub const KEY: &str = "panel.onboarding";
const STEPS: [&str; 4] = ["connect", "sources", "activitywatch", "done"];
/// Steps the wizard lets the owner skip.
const SKIPPABLE: [&str; 3] = ["connect", "sources", "activitywatch"];

fn default_doc() -> Value {
    json!({"step": "connect", "skipped": []})
}

/// The stored document when it is valid, else the default.
fn clean(stored: Option<Value>) -> Value {
    let Some(Value::Object(map)) = stored else {
        return default_doc();
    };
    let step = map.get("step").and_then(Value::as_str);
    let skipped: Option<Vec<&str>> = map
        .get("skipped")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect());
    match (step, skipped) {
        (Some(step), Some(skipped))
            if STEPS.contains(&step) && skipped.iter().all(|s| SKIPPABLE.contains(s)) =>
        {
            json!({"step": step, "skipped": skipped})
        }
        _ => default_doc(),
    }
}

pub fn get(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let stored = live.db.read(|c| c.setting_json(KEY)).map_err(dbf)?;
        ok(&clean(stored))
    })
}

pub fn put(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["step", "skipped"])?;
    let step = match body.get("step") {
        Some(Value::String(step)) => step.clone(),
        Some(_) => return Err(Fail::field_type()),
        None => return Err(Fail::field_missing()),
    };
    if !STEPS.contains(&step.as_str()) {
        return Err(Fail::field_invalid());
    }
    let mut skipped: Vec<String> = Vec::new();
    match body.get("skipped") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(Fail::field_type());
                };
                if !SKIPPABLE.contains(&name) {
                    return Err(Fail::field_invalid());
                }
                if !skipped.iter().any(|known| known == name) {
                    skipped.push(name.to_owned());
                }
            }
        }
        Some(_) => return Err(Fail::field_type()),
    }
    let doc = json!({"step": step, "skipped": skipped});
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        live.db
            .transaction(|c| c.put_setting_json(KEY, &doc))
            .map_err(dbf)?;
        ok(&doc)
    })
}
