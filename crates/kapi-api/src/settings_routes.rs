//! Vault settings endpoints (`GET|PUT /v1/settings`, P.4).
use crate::handlers::{ok, S};
use crate::http::{object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::{dbf, Live};
use serde_json::{json, Value};

fn settings_payload(live: &Live, state: S<'_>) -> Result<Value, Fail> {
    let zone = state.vault_zone(live)?;
    Ok(json!({"timezone": zone.name()}))
}

/// `GET /v1/settings`: owner-view admin access (like `/v1/media/config`; other views read `404`).
pub fn get_settings(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ok(&settings_payload(&live, state)?)
    })
}

/// `PUT /v1/settings` `{"timezone": "<IANA name>"}`: the vault's reporting time zone. Stored in
/// the vault, never synchronized (per device). A name the tz database lacks is
/// `400 TIMEZONE_INVALID`; periods are computed per request, so no cache needs clearing (the
/// summary job key carries the zone).
pub fn put_settings(state: S<'_>, ctx: &Ctx) -> R {
    let body = object(ctx, &["timezone"])?;
    let name = match body.get("timezone") {
        Some(Value::String(name)) => name.clone(),
        None => return Err(Fail::field_missing()),
        Some(_) => return Err(Fail::field_type()),
    };
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        let zone = kapi_model::Zone::parse(&name)
            .ok_or_else(|| Fail::coded(400, crate::codes::TIMEZONE_INVALID))?;
        live.db
            .transaction(|c| c.put_setting_json("timezone", &json!(zone.name())))
            .map_err(dbf)?;
        ok(&settings_payload(&live, state)?)
    })
}
