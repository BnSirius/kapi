//! K36: device-signed `POST`s to the VDS for the one-click panel login
//! (`POST /v1/panel/grants`, `POST /v1/panel/grant-login`).
//!
//! Same trust as the `kapi-pull-v1` / `kapi-read-v1` requests (the device's Ed25519 key pinned
//! by the owner chain; known, active, non-server, not this VDS; a 60 second window; the same
//! anonymous and per-device admission), with a **new signature domain**
//! `kapi-panel-grant-v1\0` and a message that also binds the request body:
//! `CJ({group_id, device_id, method:"POST", path, ts, nonce, body_sha256})`. A pull or read signature
//! can therefore never be replayed here (nor the other way round), and a captured request
//! cannot be reused with another body (for instance another password or grant secret).
//! Every refusal before the signature is proven is the same `401 SYNC_AUTH`.
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::https::{reject_of, DevicePermit, GlobalPermit, PushGate, Reject};
use crate::pull::parse_header;
use crate::stored_trust::StoredTrust;
use crate::trust::{DeviceRole, DeviceStatus};
use kapi_crypto::{sign, Key};
use kapi_store::Database;
use kapi_sync::canonical::{cj, decode_b64url, encode_b64url};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Same header as the pull requests.
pub const PANEL_AUTH_HEADER: &str = "x-kapi-auth";
const PANEL_DOMAIN: &[u8] = b"kapi-panel-grant-v1\0";

fn message(
    group_id: &str,
    device_id: &str,
    path: &str,
    ts: i64,
    nonce: &str,
    body: &[u8],
) -> Result<Vec<u8>> {
    let body = cj(&json!({
        "group_id": group_id, "device_id": device_id, "method": "POST", "path": path, "ts": ts,
        "nonce": nonce, "body_sha256": hex::encode(Sha256::digest(body)),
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
    let nonce = encode_b64url(&kapi_crypto::random_bytes::<16>().map_err(kapi_store::Error::from)?);
    let signature = sign(seed, &message(group_id, device_id, path, ts, &nonce, body)?);
    Ok(format!(
        "{device_id}.{ts}.{nonce}.{}",
        encode_b64url(&signature)
    ))
}

struct PanelHeader<'a> {
    id: &'a str,
    ts: i64,
    nonce: &'a str,
    nonce_bytes: [u8; 16],
    signature: [u8; 64],
}

fn panel_header<'a>(
    clock: &dyn Clock,
    header: Option<&'a str>,
) -> std::result::Result<PanelHeader<'a>, Reject> {
    let header = parse_header(clock, header)?;
    let (nonce, signature) = header.signature.split_once('.').ok_or_else(Reject::auth)?;
    let nonce_bytes = decode_b64url(nonce)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(Reject::auth)?;
    let signature = decode_b64url(signature)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(Reject::auth)?;
    Ok(PanelHeader {
        id: header.id,
        ts: header.ts,
        nonce,
        nonce_bytes,
        signature,
    })
}

/// Rejects malformed or stale panel signatures before taking the vault mutex.
pub fn precheck_panel(clock: &dyn Clock, header: Option<&str>) -> std::result::Result<(), Reject> {
    panel_header(clock, header).map(|_| ())
}

// A request first accepted 60 s ahead can remain valid for 120 s. Allow 10 s more.
const REPLAY_TTL: Duration = Duration::from_secs(130);
const REPLAY_CAPACITY: usize = 4096;

#[derive(Default)]
pub(crate) struct ReplayCache {
    entries: HashMap<(String, [u8; 16]), Instant>,
}

impl ReplayCache {
    pub(crate) fn check(
        &self,
        device: &str,
        nonce: [u8; 16],
        now: Instant,
    ) -> std::result::Result<(), Reject> {
        if self
            .entries
            .get(&(device.to_owned(), nonce))
            .is_some_and(|at| now.duration_since(*at) < REPLAY_TTL)
        {
            return Err(Reject::auth());
        }
        Ok(())
    }

    /// Records verified requests only. At capacity, keep all unexpired entries.
    pub(crate) fn record(
        &mut self,
        device: &str,
        nonce: [u8; 16],
        now: Instant,
    ) -> std::result::Result<(), Reject> {
        self.check(device, nonce, now)?;
        if self.entries.len() >= REPLAY_CAPACITY {
            self.entries
                .retain(|_, at| now.duration_since(*at) < REPLAY_TTL);
            if self.entries.len() >= REPLAY_CAPACITY {
                return Err(Reject::new(429, "RATE_LIMITED"));
            }
        }
        self.entries.insert((device.to_owned(), nonce), now);
        Ok(())
    }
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
    let parsed = panel_header(clock, header)?;
    let trust = StoredTrust::load(db)
        .map_err(|e| reject_of(&Error::from(e)))?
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
    let msg = message(
        &trust.group_id(),
        parsed.id,
        path,
        parsed.ts,
        parsed.nonce,
        body,
    )
    .map_err(|_| Reject::auth())?;
    kapi_crypto::verify(&device.sign_pk, &msg, &parsed.signature).map_err(|_| Reject::auth())?;
    gate.check_panel_nonce(parsed.id, parsed.nonce_bytes)?;
    gate.note_verified(client, now);
    gate.charge_global(now, 512)?;
    let device_permit = gate.admit_device(parsed.id, now, 512)?;
    gate.record_panel_nonce(parsed.id, parsed.nonce_bytes)?;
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
    fn the_signature_binds_path_body_and_nonce() {
        let seed = Key::random().unwrap();
        let pk = kapi_crypto::signing_public_key(&seed);
        let (group, device, path, ts, body) = ("g", "d", "/v1/panel/grants", 100, b"{}");
        let auth = sign_panel_request(&seed, group, device, path, ts, body).unwrap();
        let (_, tail) = auth.split_once("d.100.").unwrap();
        let (nonce, signature) = tail.split_once('.').unwrap();
        let signature: [u8; 64] = decode_b64url(signature).unwrap().try_into().unwrap();
        let verify = |path, nonce, body| {
            let msg = message(group, device, path, ts, nonce, body).unwrap();
            kapi_crypto::verify(&pk, &msg, &signature)
        };
        assert!(verify(path, nonce, body).is_ok());
        assert!(verify("/v1/panel/grant-login", nonce, body).is_err());
        assert!(verify(path, nonce, b"{ }").is_err());
        let different = encode_b64url(&[0; 16]);
        let different = if nonce == different {
            encode_b64url(&[1; 16])
        } else {
            different
        };
        assert!(verify(path, &different, body).is_err());
    }

    #[test]
    fn full_replay_cache_keeps_live_nonces_and_reclaims_expired_entries() {
        let mut cache = ReplayCache::default();
        let now = Instant::now();
        for n in 0..REPLAY_CAPACITY {
            cache
                .record("device", (n as u128).to_be_bytes(), now)
                .unwrap();
        }
        let nonce = 0u128.to_be_bytes();
        let next = now + REPLAY_TTL - Duration::from_secs(1);
        assert_eq!(cache.record("device", nonce, next), Err(Reject::auth()));
        assert_eq!(cache.record("other", nonce, next).unwrap_err().status, 429);
        assert!(cache.record("other", nonce, now + REPLAY_TTL).is_ok());
        assert_eq!(cache.entries.len(), 1);
    }
}
