//! K36: device-signed `POST`s to the VDS for the one-click panel login
//! (`POST /v1/panel/grants`, `POST /v1/panel/grant-login`).
//!
//! Same trust as the `kapi-pull-v1` / `kapi-read-v1` requests (the device's Ed25519 key pinned
//! by the owner chain; known, active, non-server, not this VDS; a 60 second window; the same
//! anonymous and per-device admission), with a **new signature domain**
//! `kapi-panel-grant-v1\0` and a message that also binds the request body:
//! `CJ({group_id, device_id, method:"POST", path, ts, body_sha256})`. A pull or read signature
//! can therefore never be replayed here (nor the other way round), and a captured request
//! cannot be reused with another body (for instance another password or grant secret).
//! Every refusal before the signature is proven is the same `401 SYNC_AUTH`.
use crate::clock::Clock;
use crate::error::Result;
use crate::https::{reject_of, DevicePermit, GlobalPermit, PushGate, Reject};
use crate::pull::parse_header;
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceRole, DeviceStatus, Trust};
use kapi_crypto::{sign, Key};
use kapi_store::Database;
use kapi_sync::canonical::{cj, decode_b64url, encode_b64url};
use serde_json::json;
use sha2::{Digest, Sha256};

/// Same header as the pull requests.
pub const PANEL_AUTH_HEADER: &str = "x-kapi-auth";
const PANEL_DOMAIN: &[u8] = b"kapi-panel-grant-v1\0";

fn message(group_id: &str, device_id: &str, path: &str, ts: i64, body: &[u8]) -> Result<Vec<u8>> {
    let body = cj(&json!({
        "group_id": group_id, "device_id": device_id, "method": "POST", "path": path, "ts": ts,
        "body_sha256": hex::encode(Sha256::digest(body)),
    }))?;
    Ok([PANEL_DOMAIN, &body].concat())
}

/// The `x-kapi-auth` value of a `POST` of `body` to `path` at unix second `ts`.
pub fn sign_panel_request(
    seed: &Key,
    group_id: &str,
    device_id: &str,
    path: &str,
    ts: i64,
    body: &[u8],
) -> Result<String> {
    let signature = sign(seed, &message(group_id, device_id, path, ts, body)?);
    Ok(format!("{device_id}.{ts}.{}", encode_b64url(&signature)))
}

/// An authenticated device; the admission permits are held while this lives.
pub struct PanelCaller {
    pub device_id: String,
    /// Every device the chain currently holds as an active member (not revoked, not a server):
    /// the grants of anybody else are void.
    pub active_members: Vec<String>,
    _global: GlobalPermit,
    _device: DevicePermit,
}

/// Verifies a panel-grant request. Order as for pulls: anonymous admission, header shape and
/// timestamp, trust, known active member device, signature (over the body hash), budgets.
pub fn authenticate_panel(
    db: &Database,
    clock: &dyn Clock,
    gate: &PushGate,
    client: &str,
    header: Option<&str>,
    path: &str,
    body: &[u8],
) -> std::result::Result<PanelCaller, Reject> {
    let now = clock.now().micros();
    let global = gate.admit_anonymous(client, now)?;
    let parsed = parse_header(clock, header)?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&e))?
        .ok_or_else(|| Reject::new(409, "SYNC_NOT_ENABLED"))?;
    let me = db
        .read(kapi_store::device::device_id_in)
        .map_err(|_| Reject::new(503, "SYNC_STORE"))?;
    let Some(device) = trust.device(parsed.id) else {
        return Err(Reject::auth());
    };
    if device.status == DeviceStatus::Revoked
        || parsed.id == me
        || device.role == DeviceRole::Server
    {
        return Err(Reject::auth());
    }
    let signature: [u8; 64] = decode_b64url(parsed.signature)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(Reject::auth)?;
    let msg =
        message(&trust.group_id(), parsed.id, path, parsed.ts, body).map_err(|_| Reject::auth())?;
    kapi_crypto::verify(&device.sign_pk, &msg, &signature).map_err(|_| Reject::auth())?;
    gate.note_verified(client, now);
    gate.charge_global(now, 512)?;
    let device_permit = gate.admit_device(parsed.id, now, 512)?;
    let active_members = trust
        .known_device_ids()
        .into_iter()
        .filter(|id| {
            trust.device(id).is_some_and(|d| {
                d.status == DeviceStatus::Active && d.role == DeviceRole::Member && *id != me
            })
        })
        .collect();
    Ok(PanelCaller {
        device_id: parsed.id.to_owned(),
        active_members,
        _global: global,
        _device: device_permit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_binds_domain_path_and_body() {
        let seed = Key::random().unwrap();
        let (g, d) = ("g", "d");
        let a = sign_panel_request(&seed, g, d, "/v1/panel/grants", 100, b"{\"a\":1}").unwrap();
        let b = sign_panel_request(&seed, g, d, "/v1/panel/grants", 100, b"{\"a\":2}").unwrap();
        let c =
            sign_panel_request(&seed, g, d, "/v1/panel/grant-login", 100, b"{\"a\":1}").unwrap();
        let pull = crate::pull::sign_request(&seed, g, d, "/v1/panel/grants", 100).unwrap();
        assert!(a.starts_with("d.100."));
        assert!(a != b && a != c && a != pull);
    }
}
