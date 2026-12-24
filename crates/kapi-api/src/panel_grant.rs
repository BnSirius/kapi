//! K36: one-click login from the desktop app into the paired VDS's admin panel.
//!
//! **VDS side** (exists only where the server has a sync receiver):
//!
//! * `POST /v1/panel/grants` (enrol): device-signed (`kapi_sync_io::panel_auth`, domain
//!   `kapi-panel-grant-v1`, body bound) by an active member device, plus the panel password in
//!   the body (same limiter as the panel login). Answers the grant secret ONCE.
//! * `POST /v1/panel/grant-login`: device-signed, body `{"secret"}`; a valid unexpired grant is
//!   renewed and a single-use 30 s code is returned.
//! * `GET /panel/grant-login?code=`: the code becomes a panel session marked as a *grant
//!   session* (two steps, like the desktop's local login, because the window navigates from
//!   another site and `SameSite=Strict` cookies set on such a chain are dropped).
//! * `GET /v1/panel/grants`, `DELETE /v1/panel/grants/{id}`: the owner's password session only.
//! * `POST /v1/panel/grant-release`: a device-signed removal of the device's own grant.
//!
//! A grant session reaches only the routes of [`crate::grant_scope`]; its grant must still
//! exist on every request (revoking it, or revoking/leaving the device, ends the session).
//!
//! **Desktop core side** (`POST /v1/vds/panel-grant`, `POST /v1/vds/panel-login`,
//! `DELETE /v1/vds/panel-grant`): the secret lives only in the OS keyring (the `DesktopHost`),
//! never in a file, the vault or a log. These routes take the local control credential or an
//! owner admin session; the passwordless local `/app` session cannot call them.
use crate::codes;
use crate::device_key::{DesktopHost, HostFail};
use crate::handlers::{login_cookies, ok, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::sessions::{Admission, UnlockLimiter};
use crate::state::{dbf, AppState};
use crate::sync_push;
use crate::util::{empty, same_bytes, set_header, sha256_hex, token_urlsafe, Resp};
use crate::vault_access::verify_password;
use crate::vault_session::{blocking as run_blocking, blocking_ctx as blocking};
use kapi_model::Utc;
use kapi_store::panel_grants::{self as store, Redeemed};
use kapi_store::{device, sync_control, sync_state};
use kapi_sync_io::panel_auth::{
    authenticate_panel, precheck_panel, sign_panel_request, PanelCaller, PANEL_AUTH_HEADER,
};
use kapi_sync_io::{PushFail, PushRequest, Reject, StoredTrust};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const ENROLL_PATH: &str = "/v1/panel/grants";
pub const LOGIN_PATH: &str = "/v1/panel/grant-login";
pub const RELEASE_PATH: &str = "/v1/panel/grant-release";
/// Lifetime of a login code.
pub const CODE_TTL: i64 = 30;
const CODE_MAX: usize = 8;
/// Largest answer the desktop reads from the VDS.
const MAX_REPLY: usize = 4096;
/// The membership sweep runs at most this often (microseconds of the injected clock).
const SWEEP_EVERY: i64 = 15_000_000;

const GATE_BURST: f64 = 16.0;
const GATE_RATE: f64 = 2.0;
const GATE_MAX_ACTIVE: usize = 4;

/// K36 VDS-side one-click grant codes, redemption gate, failure limiter and sweep timestamp.
pub struct GrantState {
    pub codes: GrantCodes,
    pub gate: Admission,
    pub limiter: UnlockLimiter,
    pub last_sweep: std::sync::atomic::AtomicI64,
}

impl GrantState {
    pub fn new(clock: crate::state::Clock) -> Self {
        Self {
            codes: GrantCodes::new(clock),
            gate: Admission::new(GATE_BURST, GATE_RATE, GATE_MAX_ACTIVE),
            limiter: UnlockLimiter::default(),
            last_sweep: std::sync::atomic::AtomicI64::new(0),
        }
    }

    pub(crate) fn check_limit(&self, peer: &str) -> Result<(), Fail> {
        self.limiter.check_clock(peer, &self.codes.clock)
    }

    pub(crate) fn record_failure(&self, peer: &str) {
        self.limiter.fail_clock(peer, &self.codes.clock);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

// ---- single-use codes --------------------------------------------------------------------------

/// Single-use login codes (memory only, SHA-256 hashes kept), each tied to its grant.
pub struct GrantCodes {
    clock: crate::state::Clock,
    entries: Mutex<VecDeque<(String, Utc, String)>>,
}

impl GrantCodes {
    pub fn new(clock: crate::state::Clock) -> Self {
        Self {
            clock,
            entries: Mutex::new(VecDeque::new()),
        }
    }
    fn prune(entries: &mut VecDeque<(String, Utc, String)>, now: Utc) {
        entries.retain(|(_, at, _)| now.micros_since(*at) < CODE_TTL * 1_000_000);
    }
    pub fn issue(&self, grant_id: &str) -> Option<String> {
        let code = token_urlsafe()?;
        let now = (self.clock)();
        let mut entries = lock(&self.entries);
        Self::prune(&mut entries, now);
        while entries.len() >= CODE_MAX {
            entries.pop_front();
        }
        entries.push_back((sha256_hex(&code), now, grant_id.to_owned()));
        Some(code)
    }
    /// Consumes the code (one use); returns its grant id.
    pub fn consume(&self, code: &str) -> Option<String> {
        let hash = sha256_hex(code);
        let now = (self.clock)();
        let mut entries = lock(&self.entries);
        Self::prune(&mut entries, now);
        let at = entries
            .iter()
            .position(|(known, _, _)| same_bytes(known.as_bytes(), hash.as_bytes()))?;
        entries.remove(at).map(|(_, _, grant)| grant)
    }
    pub fn clear(&self) {
        lock(&self.entries).clear();
    }
}

// ---- VDS side -----------------------------------------------------------------------------------

fn no_store(response: &mut Resp) {
    set_header(response, "cache-control", "no-store");
    set_header(response, "referrer-policy", "no-referrer");
}

/// The group's active member devices (not revoked, not a server, not this device).
fn active_members(db: &kapi_store::Database) -> Vec<String> {
    let Ok(Some(trust)) = StoredTrust::load(db) else {
        return Vec::new();
    };
    let me = device::device_id(db).unwrap_or_default();
    trust
        .known_device_ids()
        .into_iter()
        .filter(|id| {
            *id != me
                && trust.device(id).is_some_and(|d| {
                    d.status == kapi_sync_io::DeviceStatus::Active
                        && d.role == kapi_sync_io::DeviceRole::Member
                })
        })
        .collect()
}

/// A one-click session is alive while its grant exists. Every [`SWEEP_EVERY`] the grants of
/// devices that are no longer active members (revoked, left) and idle ones are removed first, so
/// revoking a device ends its sessions within seconds.
pub fn session_alive(state: &AppState, live: &crate::state::Live, grant_id: &str) -> bool {
    let now = state.clock();
    let last = state
        .grants
        .last_sweep
        .load(std::sync::atomic::Ordering::SeqCst);
    if now.micros().saturating_sub(last) >= SWEEP_EVERY {
        state
            .grants
            .last_sweep
            .store(now.micros(), std::sync::atomic::Ordering::SeqCst);
        let active = active_members(&live.db);
        let _ = live.db.transaction(|c| {
            store::purge_idle(c, now)?;
            store::retain_devices(c, &active)
        });
    }
    live.db
        .read(|c| store::exists(c, grant_id))
        .unwrap_or(false)
}

/// Signature check of a device-signed `POST` (blocking). `Ok(Err(reject))` is the receiver's
/// fixed refusal, answered by the caller.
fn signed(
    state: &Arc<AppState>,
    ctx: &Ctx,
    path: &str,
) -> Result<Result<PanelCaller, Reject>, Fail> {
    let Some(gate) = &state.sync_receiver else {
        return Err(Fail::new(404));
    };
    let clock = sync_push::Clock(state.cfg.clock.clone());
    let auth = ctx.header(PANEL_AUTH_HEADER);
    if let Err(reject) = precheck_panel(&clock, auth.as_deref()) {
        return Ok(Err(reject));
    }
    state.with_live(|live| {
        Ok(authenticate_panel(
            &live.db,
            &clock,
            gate,
            &crate::sessions::client_key(&ctx.peer),
            auth.as_deref(),
            path,
            &ctx.body,
        ))
    })
}

/// `POST /v1/panel/grants` `{"password"}` -> `{"id","device_id","secret"}` (shown once).
pub async fn enroll(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let caller = match blocking(state, &ctx, |s, c| signed(s, c, ENROLL_PATH)).await? {
        Ok(caller) => caller,
        Err(reject) => return sync_push::refuse(&reject),
    };
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    let lc = state.lifecycle().await;
    verify_password(state, &lc, &ctx.peer, &password).await?;
    let device = caller.device_id.clone();
    let (id, secret) = blocking(state, &ctx, move |state, _| {
        state.with_live(|live| {
            let active = active_members(&live.db);
            if !active.contains(&device) {
                return Err(Fail::coded(401, kapi_sync_io::https::AUTH_CODE));
            }
            let now = state.clock();
            let (id, secret, replaced) = live
                .db
                .transaction(|c| {
                    store::retain_devices(c, &active)?;
                    store::enroll_replacing(c, &device, now)
                })
                .map_err(dbf)?;
            if let Some(replaced) = replaced {
                state.panel.sessions.remove_grant(&replaced);
            }
            Ok((id, secret))
        })
    })
    .await?;
    let mut response = ok(&json!({"id": id, "device_id": caller.device_id, "secret": secret}))?;
    no_store(&mut response);
    Ok(response)
}

/// `POST /v1/panel/grant-login` `{"secret"}` -> `{"code","expires_in"}`.
pub async fn login(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let caller = match blocking(state, &ctx, |s, c| signed(s, c, LOGIN_PATH)).await? {
        Ok(caller) => caller,
        Err(reject) => return sync_push::refuse(&reject),
    };
    let body = object(&ctx, &["secret"])?;
    let secret = req_str(&body, "secret")?;
    state.grants.check_limit(&ctx.peer)?;
    let shaped = crate::identity::decode_nonce(&secret).is_some();
    let device = caller.device_id.clone();
    let active = caller.active_members.clone();
    let outcome = blocking(state, &ctx, move |state, _| {
        state.with_live(|live| {
            let now = state.clock();
            let redeemed = live
                .db
                .transaction(|c| {
                    store::retain_devices(c, &active)?;
                    if shaped {
                        store::redeem(c, &device, &secret, now)
                    } else {
                        Ok(Redeemed::Unknown)
                    }
                })
                .map_err(dbf)?;
            match redeemed {
                Redeemed::Valid { id } => state
                    .grants
                    .codes
                    .issue(&id)
                    .map(Some)
                    .ok_or_else(|| Fail::new(500)),
                Redeemed::Unknown | Redeemed::Expired => Ok(None),
            }
        })
    })
    .await?;
    let Some(code) = outcome else {
        state.grants.record_failure(&ctx.peer);
        return Err(Fail::coded(401, codes::PANEL_GRANT_INVALID));
    };
    let mut response = ok(&json!({"code": code, "expires_in": CODE_TTL}))?;
    no_store(&mut response);
    Ok(response)
}

/// `POST /v1/panel/grant-release` `{}`: the signing device removes its own grant (and with it
/// every session minted from it). Idempotent.
pub async fn release(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let caller = match blocking(state, &ctx, |s, c| signed(s, c, RELEASE_PATH)).await? {
        Ok(caller) => caller,
        Err(reject) => return sync_push::refuse(&reject),
    };
    object(&ctx, &[])?;
    let device = caller.device_id.clone();
    blocking(state, &ctx, move |state, _| {
        state.with_live(|live| revoke_device(state, live, &device))
    })
    .await?;
    Ok(empty(204))
}

/// Removes a device's grant and closes its sessions under the API mutex.
pub(crate) fn revoke_device(
    state: &AppState,
    live: &crate::state::Live,
    device: &str,
) -> Result<(), Fail> {
    let removed = live
        .db
        .transaction(|c| store::revoke_device(c, device))
        .map_err(dbf)?;
    if let Some(id) = removed {
        state.panel.sessions.remove_grant(&id);
    }
    Ok(())
}

fn session_cookie(ctx: &Ctx) -> Option<String> {
    ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
}

/// The panel session of this request when it is a PASSWORD session (not a one-click one).
fn password_session(state: &AppState, ctx: &Ctx) -> Result<(), Fail> {
    match state
        .panel
        .sessions
        .get(session_cookie(ctx).as_deref(), false)
    {
        Some(session) if session.grant.is_none() => Ok(()),
        // a bearer token, a grant session or a missing cookie
        _ => Err(Fail::coded(403, codes::PASSWORD_REQUIRED)),
    }
}

/// `GET /v1/panel/grants` -> `[{"id","device_id","device_name","created_at","last_used_at",
/// "expires_at"}]`. Password session only.
pub fn list(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        password_session(state, ctx)?;
        if !state.cfg.role().issues_panel_grants() {
            return Err(Fail::new(404));
        }
        let now = state.clock();
        let active = active_members(&live.db);
        let grants = live
            .db
            .transaction(|c| {
                store::purge_idle(c, now)?;
                store::retain_devices(c, &active)?;
                let grants = store::list(c, now)?;
                grants
                    .into_iter()
                    .map(|g| {
                        let name = device::device_name_in(c, &g.device_id)?;
                        Ok((g, name))
                    })
                    .collect::<kapi_store::Result<Vec<_>>>()
            })
            .map_err(dbf)?;
        let items: Vec<Value> = grants
            .iter()
            .map(|(g, name)| {
                json!({
                    "id": g.id,
                    "device_id": g.device_id,
                    "device_name": name,
                    "created_at": g.created_at.timestamp(),
                    "last_used_at": g.last_used_at.timestamp(),
                    "expires_at": g.expires_at().timestamp(),
                })
            })
            .collect();
        ok(&Value::Array(items))
    })
}

/// `DELETE /v1/panel/grants/{id}`: password session only; also ends the sessions it opened.
pub fn revoke(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        password_session(state, ctx)?;
        if !state.cfg.role().issues_panel_grants() {
            return Err(Fail::new(404));
        }
        let id = ctx.params.first().cloned().unwrap_or_default();
        let removed = live
            .db
            .transaction(|c| store::revoke(c, &id))
            .map_err(dbf)?;
        if !removed {
            return Err(Fail::new(404));
        }
        state.panel.sessions.remove_grant(&id);
        Ok(empty(204))
    })
}

/// `GET /panel/grant-login?code=...`: step 1 is a cookie-less page that refreshes to
/// `step=2`; step 2 spends the code and sets the one-click session. Any bad, used or expired
/// code is the same redirect to the panel's own login.
pub fn redeem(state: S, ctx: &Ctx) -> R {
    if !state.cfg.role().issues_panel_grants() {
        return Err(Fail::new(404));
    }
    let _slot = state
        .grants
        .gate
        .acquire()
        .ok_or_else(|| Fail::with(429, "retry-after", "1"))?;
    let well_formed = ctx
        .query
        .get("code")
        .filter(|code| crate::identity::decode_nonce(code).is_some());
    if let Some(code) = well_formed {
        if ctx.query.get("step") != Some("2") {
            let page = format!(
                "<!doctype html><html lang='tr'><meta charset='utf-8'><meta http-equiv='refresh' content='0;url=/panel/grant-login?code={code}&amp;step=2'><title>kapi</title><body><p><a href='/panel/grant-login?code={code}&amp;step=2'>kapi</a></p></body></html>"
            );
            let mut response = Resp::new(axum::body::Body::from(page));
            set_header(&mut response, "content-type", "text/html; charset=utf-8");
            no_store(&mut response);
            return Ok(response);
        }
    }
    state.with_state(|| {
        let grant = well_formed.and_then(|code| state.grants.codes.consume(code));
        let session = match (grant, state.live()) {
            (Some(grant), Some(live))
                if live.db.read(|c| store::exists(c, &grant)).unwrap_or(false) =>
            {
                state.panel.sessions.create_grant(&grant)
            }
            _ => None,
        };
        let mut response = empty(303);
        no_store(&mut response);
        set_header(&mut response, "location", "/panel/");
        if let Some((identifier, csrf)) = session {
            let https = ctx.scheme == "https";
            state.panel.sessions.remove(session_cookie(ctx).as_deref());
            login_cookies(&mut response, &identifier, &csrf, https);
        }
        Ok(response)
    })
}

// ---- desktop core side --------------------------------------------------------------------------

/// What the desktop core needs to talk to its VDS (read under the vault mutex, used outside).
struct Link {
    base_url: String,
    origin: String,
    server_device_id: String,
    keys: kapi_crypto::Key,
    group: String,
    me: String,
    service: String,
    transport: Arc<dyn kapi_sync_io::PushTransport>,
    host: Arc<dyn DesktopHost>,
    now_s: i64,
}

impl Link {
    fn account(&self) -> String {
        format!("vds-panel:{}", self.server_device_id)
    }
    fn post(&self, path: &str, body: &[u8]) -> Result<kapi_sync_io::PushReply, PushFail> {
        let auth = sign_panel_request(&self.keys, &self.group, &self.me, path, self.now_s, body)
            .map_err(|_| PushFail::Url)?;
        self.transport.send(PushRequest::post_signed(
            &self.base_url,
            path,
            &auth,
            body,
            MAX_REPLY,
        ))
    }
}

/// Authorizes the desktop route and collects the [`Link`] (blocking, vault mutex).
fn link(state: &Arc<AppState>, ctx: &Ctx) -> Result<Link, Fail> {
    state.with_state(|| {
        let live = OwnerGate::require(state, ctx, "control", &[], OwnerDenied::Forbidden)?.live;
        if !state.cfg.role().has_desktop_host() {
            // the VDS itself has no VDS
            return Err(Fail::new(404));
        }
        // a core without a desktop host (the server role, most tests) has no such route
        let host = state
            .cfg
            .device
            .desktop_host
            .clone()
            .ok_or_else(|| Fail::new(404))?;
        let transport = state
            .cfg
            .sync
            .worker
            .push
            .as_ref()
            .map(|p| Arc::clone(&p.0))
            .ok_or_else(|| Fail::coded(409, codes::PANEL_GRANT_NO_VDS))?;
        let (target, keys, me) = live
            .db
            .read(|c| {
                Ok((
                    sync_state::push_target(c)?,
                    sync_control::device_keys(c)?,
                    device::device_id_in(c)?,
                ))
            })
            .map_err(dbf)?;
        let (Some(target), Some(keys)) = (target, keys) else {
            return Err(Fail::coded(409, codes::PANEL_GRANT_NO_VDS));
        };
        let origin = crate::sync_helpers::https_origin(&target.url)
            .ok_or_else(|| Fail::coded(409, codes::PANEL_GRANT_NO_VDS))?;
        let group = StoredTrust::load(&live.db)
            .map_err(|_| Fail::new(500))?
            .ok_or_else(|| Fail::coded(409, codes::PANEL_GRANT_NO_VDS))?
            .group_id();
        Ok(Link {
            base_url: target.url,
            origin,
            server_device_id: target.server_device_id,
            keys: keys.sign_seed,
            group,
            me,
            service: state.vault.keyring_service().to_owned(),
            transport,
            host,
            now_s: state.clock().micros().div_euclid(1_000_000),
        })
    })
}

fn keyring_fail(error: HostFail) -> Fail {
    let _ = error;
    Fail::coded(409, codes::PANEL_GRANT_KEYRING_UNAVAILABLE)
}

fn reply_json(reply: &kapi_sync_io::PushReply) -> Option<Value> {
    serde_json::from_slice(&reply.body).ok()
}

/// The VDS answered something other than success: a fixed answer of ours.
fn vds_fail(reply: &kapi_sync_io::PushReply) -> Fail {
    match reply.status {
        429 => Fail::with(
            429,
            "retry-after",
            reply.retry_after.unwrap_or(1).min(3600).to_string(),
        ),
        401 => Fail::new(401),
        404 => Fail::coded(409, codes::PANEL_GRANT_UNSUPPORTED),
        _ => Fail::coded(503, codes::VDS_UNAVAILABLE),
    }
}

fn unreachable_vds(_: PushFail) -> Fail {
    Fail::coded(503, codes::VDS_UNAVAILABLE)
}

/// `POST /v1/vds/panel-grant` `{"password"}`: enrols this computer at the VDS and keeps the
/// secret in the OS keyring. `{"enrolled": true}`.
pub async fn client_enroll(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let body = object(&ctx, &["password"])?;
    let password = req_str(&body, "password")?;
    let link = blocking(state, &ctx, link).await?;
    let request = serde_json::to_vec(&json!({"password": password})).map_err(|_| Fail::new(500))?;
    let outcome = run_blocking(move || -> Result<(), Fail> {
        // the keyring must work BEFORE a grant is created (no orphan on the VDS)
        link.host
            .panel_secret_get(&link.service, &link.account())
            .map_err(keyring_fail)?;
        let reply = link.post(ENROLL_PATH, &request).map_err(unreachable_vds)?;
        if reply.status != 200 {
            return Err(vds_fail(&reply));
        }
        let secret = reply_json(&reply)
            .and_then(|v| v.get("secret").and_then(Value::as_str).map(str::to_owned))
            .filter(|s| crate::identity::decode_nonce(s).is_some())
            .ok_or_else(|| Fail::coded(503, codes::VDS_UNAVAILABLE))?;
        link.host
            .panel_secret_set(&link.service, &link.account(), &secret)
            .map_err(keyring_fail)?;
        Ok(())
    })
    .await?;
    outcome?;
    mark(state, &ctx, true).await?;
    ok(&json!({"enrolled": true}))
}

async fn mark(state: S<'_>, ctx: &Arc<Ctx>, present: bool) -> Result<(), Fail> {
    blocking(state, ctx, move |state, _| {
        state.with_live(|live| {
            let now = state.clock();
            live.db
                .transaction(|c| {
                    if present {
                        match sync_state::push_target(c)? {
                            Some(t) => store::local_mark(c, &t.server_device_id, now),
                            None => Ok(()),
                        }
                    } else {
                        store::local_clear(c)
                    }
                })
                .map_err(dbf)
        })
    })
    .await
}

/// `POST /v1/vds/panel-login` (control credential): `{"url"}` of the one-click page, or a fixed
/// refusal the tray answers by opening the plain `/panel/` URL (`NO_PANEL_GRANT`,
/// `PANEL_GRANT_INVALID`, `PANEL_GRANT_KEYRING_UNAVAILABLE`, `VDS_UNAVAILABLE`, ...).
pub async fn client_login(state: S<'_>, ctx: Arc<Ctx>) -> R {
    if let Some(map) = crate::http::optional_object(&ctx)? {
        if !map.is_empty() {
            return Err(Fail::field_unknown());
        }
    }
    let link = blocking(state, &ctx, link).await?;
    let (answer, stale) = run_blocking(move || -> (Result<String, Fail>, bool) {
        let secret = match link.host.panel_secret_get(&link.service, &link.account()) {
            Ok(Some(secret)) => secret,
            Ok(None) => return (Err(Fail::coded(409, codes::NO_PANEL_GRANT)), true),
            Err(e) => return (Err(keyring_fail(e)), false),
        };
        let request = match serde_json::to_vec(&json!({"secret": secret.as_str()})) {
            Ok(request) => request,
            Err(_) => return (Err(Fail::new(500)), false),
        };
        let reply = match link.post(LOGIN_PATH, &request) {
            Ok(reply) => reply,
            Err(e) => return (Err(unreachable_vds(e)), false),
        };
        if reply.status == 200 {
            let code = reply_json(&reply)
                .and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_owned))
                .filter(|c| crate::identity::decode_nonce(c).is_some());
            return match code {
                Some(code) => (
                    Ok(format!("{}/panel/grant-login?code={code}", link.origin)),
                    false,
                ),
                None => (Err(Fail::coded(503, codes::VDS_UNAVAILABLE)), false),
            };
        }
        // only the VDS's own "this grant is dead" answer deletes the keyring item; a signature
        // refusal (clock skew, revoked device) keeps it
        let dead = reply.status == 401
            && reply_json(&reply)
                .and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_owned))
                .as_deref()
                == Some(codes::PANEL_GRANT_INVALID);
        if dead {
            let _ = link
                .host
                .panel_secret_delete(&link.service, &link.account());
            return (Err(Fail::coded(409, codes::PANEL_GRANT_INVALID)), true);
        }
        (Err(vds_fail_login(&reply)), false)
    })
    .await?;
    if stale {
        let _ = mark(state, &ctx, false).await;
    }
    let url = answer?;
    let mut response = ok(&json!({"url": url}))?;
    no_store(&mut response);
    Ok(response)
}

/// A refusal at login time is never a 401 of ours (that would read as "wrong password").
fn vds_fail_login(reply: &kapi_sync_io::PushReply) -> Fail {
    match reply.status {
        429 => vds_fail(reply),
        404 => Fail::coded(409, codes::PANEL_GRANT_UNSUPPORTED),
        _ => Fail::coded(503, codes::VDS_UNAVAILABLE),
    }
}

/// `DELETE /v1/vds/panel-grant`: forget the grant here (keyring item and marker) and, best
/// effort, ask the VDS to drop it. `204`.
pub async fn client_forget(state: S<'_>, ctx: Arc<Ctx>) -> R {
    let link = blocking(state, &ctx, link).await?;
    let result = run_blocking(move || -> Result<(), Fail> {
        link.host
            .panel_secret_delete(&link.service, &link.account())
            .map_err(keyring_fail)?;
        // best effort: an unreachable VDS leaves the grant to expire or to be revoked in its panel
        let _ = link.post(RELEASE_PATH, b"{}");
        Ok(())
    })
    .await?;
    result?;
    mark(state, &ctx, false).await?;
    Ok(empty(204))
}
