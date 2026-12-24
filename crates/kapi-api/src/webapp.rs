//! 7.0.4 `/app`: the embedded web application (`app/dist`) and its identity (docs/UYGULAMA-SUNUMU.md).
//!
//! * **Serving.** `build.rs` embeds `app/dist` like the panel (table `app_assets.rs`); the hashes
//!   are recorded in `spec/openapi/app-assets.json`. `/app/` and unknown extension-less
//!   `/app/...` paths fall back to `index.html` (client-side routing); an unknown path with a
//!   file extension is `404`.
//! * **Identity.** No public mode. A request is served only with an owner panel session
//!   (`kapi_session`) or a view-bound *app session* (`kapi_app`): `POST /v1/app/login` exchanges
//!   a read token once for an HttpOnly, SameSite=Strict, memory-only session; the token is never
//!   stored, never in a URL and never in the cookie. An app session reaches read endpoints only
//!   (`AppAccess::Read` in [`crate::app::TABLE`]) and is re-checked against the token on every request (revocation is
//!   immediate). Unauthenticated page requests go to `/app/giris` (the server-owned login page);
//!   unauthenticated file requests are `401`.
use crate::handlers::{append_cookie, ok, S};
use crate::http::{object, req_str, Ctx, Fail, R};
use crate::sessions::{lock, Admission, ABSOLUTE_SECONDS, IDLE_SECONDS};
use crate::state::{dbf, AppState, Clock, Live};
use crate::util::{same_bytes, set_header, sha256_hex, token_urlsafe, Resp};
use axum::body::Body;
use axum::http::Response;
use kapi_model::Utc;
use kapi_store::tokens::TokenInfo;
use serde_json::json;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

pub const COOKIE: &str = "kapi_app";
pub const CSRF_COOKIE: &str = "kapi_app_csrf";
/// K1: `__Host-` prefixed names, used when the effective scheme is https.
pub const HOST_COOKIE: &str = "__Host-kapi_app";
pub const HOST_CSRF_COOKIE: &str = "__Host-kapi_app_csrf";

fn cookie_name(https: bool) -> &'static str {
    if https {
        HOST_COOKIE
    } else {
        COOKIE
    }
}

fn csrf_cookie_name(https: bool) -> &'static str {
    if https {
        HOST_CSRF_COOKIE
    } else {
        CSRF_COOKIE
    }
}
/// Token id of the passwordless local session (no such token exists; never looked up).
const LOCAL_TOKEN_ID: &str = "local-app";
/// Same for the wizard's setup session.
const SETUP_TOKEN_ID: &str = "local-setup";
/// 7.3 local login code: lifetime in seconds and how many may be outstanding.
pub const LOCAL_CODE_TTL: i64 = 30;
const LOCAL_CODE_MAX: usize = 8;
/// Most app sessions alive at once; the least recently used one makes room.
const MAX_SESSIONS: usize = 32;

/// Only 'self': no inline script or style, no `data:`/`blob:` images (poster, cover and album art
/// come through the same-origin image proxy), no frames, no `<base>`, no forms.
pub const APP_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; connect-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
const HASHED_CACHE: &str = "private, max-age=31536000, immutable";

mod embedded {
    // rustdoc's doctest pass has no `OUT_DIR`; it never runs this table.
    #[cfg(not(doctest))]
    include!(concat!(env!("OUT_DIR"), "/app_assets.rs"));
    #[cfg(doctest)]
    pub static EMBEDDED: &[(&str, &[u8])] = &[];
}

const FALLBACK: &str = "<!doctype html><html lang='tr'><meta charset='utf-8'><title>kapi</title><body><p>Uygulama henüz derlenmedi.</p></body></html>";
const LOGIN_HTML: &str = include_str!("webapp/giris.html");
const LOGIN_JS: &str = include_str!("webapp/giris.js");
const LOGIN_CSS: &str = include_str!("webapp/giris.css");

/// Names of every embedded file (sorted), for the manifest test.
pub fn embedded_names() -> Vec<&'static str> {
    embedded::EMBEDDED.iter().map(|(name, _)| *name).collect()
}

fn embedded(name: &str) -> Option<&'static [u8]> {
    embedded::EMBEDDED
        .binary_search_by(|(key, _)| (*key).cmp(name))
        .ok()
        .map(|at| embedded::EMBEDDED[at].1)
}

/// Headers of every `/app` response (200, 302, 401, 404 and the 400-Host rejection).
pub fn app_headers(response: &mut Resp) {
    set_header(response, "content-security-policy", APP_CSP);
    set_header(response, "x-frame-options", "DENY");
    set_header(response, "cross-origin-resource-policy", "same-origin");
    set_header(response, "cross-origin-opener-policy", "same-origin");
    set_header(
        response,
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    );
}

// ---- sessions -----------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct AppSession {
    /// The token this session was exchanged from (id only; the secret is never kept).
    pub token_id: String,
    pub csrf_hash: String,
    pub created: Utc,
    pub touched: Utc,
    /// 7.3: passwordless local session (desktop app): read endpoints only, owner view, no token
    /// behind it; management calls answer `403 PASSWORD_REQUIRED`.
    pub local: bool,
    /// 7.4a: one-time *setup session* of the desktop wizard (implies `local`). It authorizes only
    /// the wizard routes and the routes marked `setup_session: true` in [`crate::app::TABLE`] while the wizard is unfinished.
    pub setup: bool,
}

/// What a single-use code of the desktop shell turns into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeKind {
    /// 7.3: read-only local session.
    Local,
    /// 7.4a: setup session (only while the wizard is active).
    Setup,
}

const LOGIN_GATE_BURST: f64 = 32.0;
const LOGIN_GATE_RATE: f64 = 4.0;
const LOGIN_GATE_MAX_ACTIVE: usize = 4;

/// 7.0.4 / 7.3 `/app` view-bound sessions, local-login codes and admission gate.
pub struct WebAppState {
    pub sessions: AppSessions,
    pub local_codes: LocalCodes,
    pub login_gate: Admission,
}

impl WebAppState {
    pub fn new(clock: Clock) -> Self {
        Self {
            sessions: AppSessions::new(clock.clone()),
            local_codes: LocalCodes::new(clock),
            login_gate: Admission::new(LOGIN_GATE_BURST, LOGIN_GATE_RATE, LOGIN_GATE_MAX_ACTIVE),
        }
    }

    pub fn clear(&self) {
        self.sessions.clear();
        self.local_codes.clear();
    }
}

/// Memory-only, like the panel sessions: a restart or a vault lock logs everyone out.
pub struct AppSessions {
    clock: Clock,
    entries: Mutex<HashMap<String, AppSession>>,
}

impl AppSessions {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            entries: Mutex::new(HashMap::new()),
        }
    }
    fn prune(&self, entries: &mut HashMap<String, AppSession>, current: Utc) {
        entries.retain(|_, s| {
            current.micros_since(s.touched) < IDLE_SECONDS * 1_000_000
                && current.micros_since(s.created) < ABSOLUTE_SECONDS * 1_000_000
        });
    }
    /// `(identifier, csrf)`; only hashes are kept.
    pub fn create(&self, token_id: &str) -> Option<(String, String)> {
        self.insert(token_id, false, false)
    }
    /// 7.3: a read-only local session (see [`AppSession::local`]).
    pub fn create_local(&self) -> Option<(String, String)> {
        self.insert(LOCAL_TOKEN_ID, true, false)
    }
    /// 7.4a: a setup session (see [`AppSession::setup`]).
    pub fn create_setup(&self) -> Option<(String, String)> {
        self.insert(SETUP_TOKEN_ID, true, true)
    }
    /// Password change: local sessions end (they are not tied to any token or panel session).
    pub fn clear_local(&self) {
        lock(&self.entries).retain(|_, s| !s.local);
    }
    fn insert(&self, token_id: &str, local: bool, setup: bool) -> Option<(String, String)> {
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        while entries.len() >= MAX_SESSIONS {
            let oldest = entries
                .iter()
                .min_by_key(|(_, s)| s.touched.micros())
                .map(|(k, _)| k.clone())?;
            entries.remove(&oldest);
        }
        let (identifier, csrf) = (token_urlsafe()?, token_urlsafe()?);
        entries.insert(
            sha256_hex(&identifier),
            AppSession {
                token_id: token_id.to_owned(),
                csrf_hash: sha256_hex(&csrf),
                created: current,
                touched: current,
                local,
                setup,
            },
        );
        Some((identifier, csrf))
    }
    pub fn get(&self, identifier: Option<&str>, touch: bool) -> Option<AppSession> {
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        let session = identifier
            .filter(|i| !i.is_empty())
            .and_then(|i| entries.get_mut(&sha256_hex(i)))?;
        if touch {
            session.touched = current;
        }
        Some(session.clone())
    }
    pub fn remove(&self, identifier: Option<&str>) {
        if let Some(identifier) = identifier.filter(|i| !i.is_empty()) {
            lock(&self.entries).remove(&sha256_hex(identifier));
        }
    }
    pub fn clear(&self) {
        lock(&self.entries).clear();
    }
}

/// 7.3 single-use login codes of the desktop app (memory only, only SHA-256 hashes kept).
pub struct LocalCodes {
    clock: Clock,
    /// `(sha256 hex of the code, issued at)`, oldest first.
    entries: Mutex<VecDeque<(String, Utc, CodeKind)>>,
}

impl LocalCodes {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            entries: Mutex::new(VecDeque::new()),
        }
    }
    fn prune(&self, entries: &mut VecDeque<(String, Utc, CodeKind)>, current: Utc) {
        entries.retain(|(_, at, _)| current.micros_since(*at) < LOCAL_CODE_TTL * 1_000_000);
    }
    /// A fresh code (43 base64url characters); the oldest outstanding one makes room at 8.
    pub fn issue(&self) -> Option<String> {
        self.issue_kind(CodeKind::Local)
    }
    /// [`LocalCodes::issue`] for a given kind (setup codes share the same eight slots).
    pub fn issue_kind(&self, kind: CodeKind) -> Option<String> {
        let code = token_urlsafe()?;
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        while entries.len() >= LOCAL_CODE_MAX {
            entries.pop_front();
        }
        entries.push_back((sha256_hex(&code), current, kind));
        Some(code)
    }
    /// Consumes the code when it is outstanding and unexpired (one use only); returns its kind.
    pub fn consume(&self, code: &str) -> Option<CodeKind> {
        let hash = sha256_hex(code);
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        let position = entries
            .iter()
            .position(|(known, _, _)| same_bytes(known.as_bytes(), hash.as_bytes()));
        position
            .and_then(|at| entries.remove(at))
            .map(|(_, _, kind)| kind)
    }
    pub fn clear(&self) {
        lock(&self.entries).clear();
    }
}

/// `Origin`, when sent, must be this server's own (same rule as the panel's CSRF check).
fn origin_ok(ctx: &Ctx) -> bool {
    ctx.origin_ok()
}

/// Double-submit CSRF for a non-GET request on an app session: cookie, `X-Kapi-CSRF` header and
/// the session's hash must agree, plus the Origin rule. (Same logic as the panel's `csrf_ok`;
/// separate cookie so a panel and an app session can live in one browser.)
fn check_csrf(ctx: &Ctx, session: &AppSession) -> Result<(), Fail> {
    if ctx.method == "GET" {
        return Ok(());
    }
    let cookie = ctx
        .cookie(csrf_cookie_name(ctx.scheme == "https"))
        .unwrap_or_default();
    let headers = ctx.header_all("x-kapi-csrf");
    let good = !cookie.is_empty()
        && headers.len() == 1
        && same_bytes(cookie.as_bytes(), headers[0].as_bytes())
        && same_bytes(sha256_hex(&cookie).as_bytes(), session.csrf_hash.as_bytes())
        && origin_ok(ctx);
    if good {
        Ok(())
    } else {
        Err(Fail::new(403))
    }
}

/// 7.4a: the setup session of this request (cookie only), while the wizard is active. The
/// wizard routes authenticate with this: direct loopback hop and loopback `Host` (no
/// `--allowed-host`), a live setup session, and for non-GET the double-submit CSRF + `Origin`.
/// No cookie or an unknown/ended session is `401`.
pub fn setup_auth(state: &AppState, ctx: &Ctx) -> Result<AppSession, Fail> {
    local_only(state, ctx)?;
    let cookie = ctx.cookie(cookie_name(ctx.scheme == "https"));
    let session = state
        .webapp
        .sessions
        .get(cookie.as_deref(), true)
        .filter(|s| s.setup && state.first_run().is_app())
        .ok_or_else(Fail::unauthorized)?;
    check_csrf(ctx, &session)?;
    Ok(session)
}

/// The setup session of the request cookie, without CSRF (page serving and `session`).
fn peek_setup(state: &AppState, ctx: &Ctx) -> bool {
    if !state.first_run().is_app() {
        return false;
    }
    let cookie = ctx.cookie(cookie_name(ctx.scheme == "https"));
    state
        .webapp
        .sessions
        .get(cookie.as_deref(), true)
        .is_some_and(|s| s.setup)
}

/// The live app session of this request, with the token's *current* read view; a revoked token
/// (or one that lost `read`) ends the session.
fn live_session(
    state: &AppState,
    ctx: &Ctx,
    live: &Live,
) -> Result<Option<(AppSession, String)>, Fail> {
    let cookie = ctx.cookie(cookie_name(ctx.scheme == "https"));
    let Some(session) = state.webapp.sessions.get(cookie.as_deref(), true) else {
        return Ok(None);
    };
    if session.local {
        return Ok(Some((session, "owner".to_owned())));
    }
    match state
        .tokens(live)
        .read_view(&session.token_id)
        .map_err(dbf)?
    {
        Some(view) => Ok(Some((session, view))),
        None => {
            state.webapp.sessions.remove(cookie.as_deref());
            Ok(None)
        }
    }
}

/// `AppState::authorize` fallback (called under the API mutex, only when no `Authorization`
/// header and no live panel session decided): the app session as a `read`-only principal.
pub fn principal(state: &AppState, ctx: &Ctx, live: &Live) -> Result<Option<TokenInfo>, Fail> {
    if ctx.cookie(cookie_name(ctx.scheme == "https")).is_none() {
        return Ok(None);
    }
    state.check_host(ctx)?;
    let Some((session, view)) = live_session(state, ctx, live)? else {
        return Ok(None);
    };
    let (app_access, setup_session) = match ctx.policy.map(|row| row.auth) {
        Some(crate::app::Auth::Authorized {
            app, setup_session, ..
        }) => (app, setup_session),
        _ => (crate::app::AppAccess::None, false),
    };
    if session.setup {
        // 7.4a: the wizard's own gate: only while the wizard is unlocked and running, and only
        // the `setup_session: true` routes; anything else needs the password.
        let wizard = state.first_run() == crate::first_run::Stage::AppWizard;
        if !(wizard && setup_session) {
            return Err(Fail::coded(403, crate::codes::PASSWORD_REQUIRED));
        }
        check_csrf(ctx, &session)?;
        return Ok(Some(TokenInfo {
            id: session.token_id,
            name: "app-setup".into(),
            scopes: BTreeSet::from(["admin".to_owned()]),
            view: "owner".into(),
            created_at: session.created,
            last_used_at: Some(session.touched),
            revoked_at: None,
        }));
    }
    if session.local && app_access == crate::app::AppAccess::LocalOnly {
        check_csrf(ctx, &session)?;
        return Ok(Some(TokenInfo {
            id: session.token_id,
            name: "app-local".into(),
            // `admin` only for these routes (the path gate above); the handler still
            // requires the owner view, which a local session always has.
            scopes: BTreeSet::from(["admin".to_owned()]),
            view,
            created_at: session.created,
            last_used_at: Some(session.touched),
            revoked_at: None,
        }));
    }
    if app_access != crate::app::AppAccess::Read {
        // The one central read-only gate of the local session (7.3): every management route
        // authorizes through here, so none needs its own check.
        return Err(if session.local {
            Fail::coded(403, crate::codes::PASSWORD_REQUIRED)
        } else {
            Fail::new(403)
        });
    }
    check_csrf(ctx, &session)?;
    Ok(Some(TokenInfo {
        id: session.token_id,
        name: if session.local { "app-local" } else { "app" }.into(),
        scopes: BTreeSet::from(["read".to_owned()]),
        view,
        created_at: session.created,
        last_used_at: Some(session.touched),
        revoked_at: None,
    }))
}

// ---- login / logout / session ------------------------------------------------------------------------

fn cookie_flags(https: bool) -> &'static str {
    if https {
        "; Secure"
    } else {
        ""
    }
}

/// `POST /v1/app/login {"token": "kapi_..."}`: one-time exchange of a `read` token for the
/// app session cookies. The failed-attempt limiter is the panel's (5 per client, IPv6 per /64; 200 overall
/// in 15 minutes).
pub fn login(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["token"])?;
    let token = req_str(&body, "token")?;
    if !origin_ok(ctx) {
        return Err(Fail::new(403));
    }
    state.with_state(|| {
        state.panel.check_limit(&ctx.peer)?;
        let live = state.require_unlocked()?;
        let info = state.tokens(&live).authenticate(&token).map_err(dbf)?;
        let Some(info) = info.filter(|info| info.revoked_at.is_none() && info.allows("read"))
        else {
            state.panel.record_failure(&ctx.peer);
            return Err(Fail::new(401));
        };
        state
            .webapp
            .sessions
            .remove(ctx.cookie(cookie_name(ctx.scheme == "https")).as_deref());
        let (identifier, csrf) = state
            .webapp
            .sessions
            .create(&info.id)
            .ok_or_else(|| Fail::new(500))?;
        let flags = cookie_flags(ctx.scheme == "https");
        let mut response = crate::util::empty(204);
        append_cookie(
            &mut response,
            &format!(
                "{}={identifier}; HttpOnly; Path=/; SameSite=Strict{flags}",
                cookie_name(ctx.scheme == "https")
            ),
        );
        append_cookie(
            &mut response,
            &format!(
                "{}={csrf}; Path=/; SameSite=Strict{flags}",
                csrf_cookie_name(ctx.scheme == "https")
            ),
        );
        Ok(response)
    })
}

/// 7.3: the endpoints of the passwordless login exist only on the desktop role and only for a
/// direct loopback hop: no server role, TCP peer loopback without forwarding headers, `Host`
/// one of the loopback names (a configured public host name does not count).
fn local_only(state: &AppState, ctx: &Ctx) -> Result<(), Fail> {
    let loopback_peer = ctx
        .peer
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
        && [
            "x-forwarded-for",
            "x-forwarded-proto",
            "x-forwarded-host",
            "forwarded",
        ]
        .iter()
        .all(|name| !ctx.headers.contains_key(*name));
    let loopback_hosts: BTreeSet<String> = crate::sessions::DEFAULT_HOSTS
        .iter()
        .map(|h| (*h).to_owned())
        .collect();
    if !state.cfg.role().allows_local_login()
        || !loopback_peer
        || !crate::sessions::host_ok(&ctx.header_all("host"), &loopback_hosts)
    {
        return Err(Fail::new(403));
    }
    Ok(())
}

fn no_store(response: &mut Resp) {
    set_header(response, "cache-control", "no-store");
    set_header(response, "referrer-policy", "no-referrer");
}

/// Shared by both code-minting routes: control credential only, loopback only, empty body.
fn mint(state: S, ctx: &Ctx, kind: CodeKind) -> R {
    local_only(state, ctx)?;
    // Body rules first, like every other body-reading route (nothing to learn from them).
    if let Some(map) = crate::http::optional_object(ctx)? {
        if !map.is_empty() {
            return Err(Fail::field_unknown());
        }
    }
    let authorization = ctx.header_all("authorization");
    let presented = match authorization.as_slice() {
        [one] => one
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")),
        _ => None,
    };
    let Some((_, credential)) = presented else {
        return Err(Fail::unauthorized());
    };
    if !state.identity.matches_control(credential) {
        return Err(Fail::unauthorized());
    }
    if !ctx.origin_ok() {
        return Err(Fail::new(403));
    }
    let _slot = state
        .webapp
        .login_gate
        .acquire()
        .ok_or_else(|| Fail::with(429, "retry-after", "1"))?;
    state.with_state(|| {
        match kind {
            CodeKind::Local => {
                state.require_unlocked()?;
            }
            CodeKind::Setup => {
                if !state.first_run().is_app() {
                    return Err(Fail::new(404));
                }
            }
        }
        let code = state
            .webapp
            .local_codes
            .issue_kind(kind)
            .ok_or_else(|| Fail::new(500))?;
        let mut response = ok(&json!({"code": code, "expires_in": LOCAL_CODE_TTL}))?;
        no_store(&mut response);
        Ok(response)
    })
}

/// `POST /v1/app/local-login`: `Bearer <local-control credential>` only (no cookie, no token)
/// mints a single-use code for [`local_login_redeem`].
pub fn local_login(state: S, ctx: &Ctx) -> R {
    mint(state, ctx, CodeKind::Local)
}

/// 7.4a `POST /v1/app/setup-login`: the same exchange for the desktop wizard (`404` unless the
/// wizard is active). The code turns into a *setup session* at `/app/local-login`.
pub fn setup_login(state: S, ctx: &Ctx) -> R {
    mint(state, ctx, CodeKind::Setup)
}

/// `GET /app/local-login?code=...`: a well-formed code first gets a no-cookie interstitial page
/// that refreshes to `...&step=2`; step 2 redeems the code (one use) for the read-only local
/// session and redirects into the app. A bad, used or expired code is one and the same redirect to the
/// login page. The code is never logged; it is echoed only into the step-1 page of the same request.
pub fn local_login_redeem(state: S, ctx: &Ctx) -> R {
    local_only(state, ctx)?;
    let _slot = state
        .webapp
        .login_gate
        .acquire()
        .ok_or_else(|| Fail::with(429, "retry-after", "1"))?;
    let well_formed = ctx
        .query
        .get("code")
        .filter(|code| crate::identity::decode_nonce(code).is_some());
    // Step 1 (what the window opens, possibly from another site such as `tauri://localhost`):
    // browsers drop or refuse `SameSite=Strict` cookies on a navigation chain that began
    // cross-site, so no cookie is set here and the code is not spent. A tiny page sends the
    // browser on to step 2 itself, which is then a same-site navigation.
    if let Some(code) = well_formed {
        if ctx.query.get("step") != Some("2") {
            let mut response = file(
                format!(
                    "<!doctype html><html lang='tr'><meta charset='utf-8'><meta http-equiv='refresh' content='0;url=/app/local-login?code={code}&amp;step=2'><title>kapi</title><body><p><a href='/app/local-login?code={code}&amp;step=2'>kapi</a></p></body></html>"
                )
                .as_bytes(),
                Some("text/html; charset=utf-8"),
            );
            no_store(&mut response);
            return Ok(response);
        }
    }
    state.with_state(|| {
        let kind = well_formed.and_then(|code| state.webapp.local_codes.consume(code));
        let session = match kind {
            Some(CodeKind::Local) if state.live().is_some() => state.webapp.sessions.create_local(),
            Some(CodeKind::Setup) if state.first_run().is_app() => {
                state.webapp.sessions.create_setup()
            }
            _ => None,
        };
        let mut response = crate::util::empty(303);
        no_store(&mut response);
        let Some((identifier, csrf)) = session else {
            set_header(&mut response, "location", "/app/giris");
            return Ok(response);
        };
        let https = ctx.scheme == "https";
        state
            .webapp
            .sessions
            .remove(ctx.cookie(cookie_name(https)).as_deref());
        let flags = cookie_flags(https);
        let landing = if kind == Some(CodeKind::Setup) {
            "/app/kurulum"
        } else {
            "/app/"
        };
        set_header(&mut response, "location", landing);
        append_cookie(
            &mut response,
            &format!(
                "{}={identifier}; HttpOnly; Path=/; SameSite=Strict{flags}",
                cookie_name(https)
            ),
        );
        append_cookie(
            &mut response,
            &format!(
                "{}={csrf}; Path=/; SameSite=Strict{flags}",
                csrf_cookie_name(https)
            ),
        );
        Ok(response)
    })
}

/// `POST /v1/app/logout`: idempotent; a live session needs its CSRF proof.
pub fn logout(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let cookie = ctx.cookie(cookie_name(ctx.scheme == "https"));
        if let Some(session) = state.webapp.sessions.get(cookie.as_deref(), false) {
            check_csrf(ctx, &session)?;
        }
        state.webapp.sessions.remove(cookie.as_deref());
        let flags = cookie_flags(ctx.scheme == "https");
        let expired = "expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=Strict";
        let mut response = crate::util::empty(204);
        append_cookie(
            &mut response,
            &format!(
                "{}=\"\"; {expired}; HttpOnly{flags}",
                cookie_name(ctx.scheme == "https")
            ),
        );
        append_cookie(
            &mut response,
            &format!(
                "{}=\"\"; {expired}{flags}",
                csrf_cookie_name(ctx.scheme == "https")
            ),
        );
        Ok(response)
    })
}

/// Who is looking: `"owner"` (panel session), `"view"` (app session), `"local"` (7.3 passwordless
/// read-only session of the desktop app) or `None`.
fn kind_of(state: &AppState, ctx: &Ctx) -> Result<Option<&'static str>, Fail> {
    // 7.4a: the wizard's session needs no vault (the key file may not exist yet).
    if peek_setup(state, ctx) {
        return Ok(Some("setup"));
    }
    let Some(live) = state.live() else {
        return Ok(None);
    };
    let cookie = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"));
    if state
        .panel
        .sessions
        .get(cookie.as_deref(), false)
        .is_some_and(|session| state.panel_session_alive(&live, &session))
        && state.panel.sessions.get(cookie.as_deref(), true).is_some()
    {
        return Ok(Some("owner"));
    }
    Ok(live_session(state, ctx, &live)?
        .map(|(session, _)| if session.local { "local" } else { "view" }))
}

/// `GET /v1/app/session`: `{"authenticated", "kind", "locked"}` plus `"read_only"` while
/// authenticated (false only for the owner panel session). No secrets; no auth needed.
pub fn session(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let locked = state.locked();
        let kind = kind_of(state, ctx)?;
        let mut body = json!({"authenticated": kind.is_some(), "kind": kind, "locked": locked});
        if let Some(kind) = kind {
            body["read_only"] = json!(!matches!(kind, "owner" | "setup"));
        }
        ok(&body)
    })
}

// ---- pages and files -------------------------------------------------------------------------------------

fn file(bytes: &[u8], content_type: Option<&str>) -> Resp {
    let mut response = Response::new(Body::from(bytes.to_vec()));
    if let Some(content_type) = content_type {
        set_header(&mut response, "content-type", content_type);
    }
    response
}

fn content_type(name: &str) -> Option<&'static str> {
    Some(match Path::new(name).extension()?.to_str()? {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "ico" => "image/vnd.microsoft.icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

/// A path whose last segment has a file extension is a file request, never a client route.
fn has_extension(name: &str) -> bool {
    name.rsplit('/')
        .next()
        .and_then(|last| last.rsplit_once('.'))
        .is_some_and(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
}

/// `assets/<stem>-<hash>.<ext>` (Vite's fingerprinted output): content-addressed, so cacheable.
fn is_hashed(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("assets/") else {
        return false;
    };
    let Some((stem, _)) = rest.rsplit_once('.') else {
        return false;
    };
    stem.rsplit_once('-').is_some_and(|(_, hash)| {
        hash.len() >= 8
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// The panel's normalization: `.`/empty segments vanish, `..` pops, leaving the root is no file.
fn normalize(requested: &str) -> Option<String> {
    if requested.contains(['\0', '\\']) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in requested.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

fn login_page(name: &str) -> Option<Resp> {
    let (body, kind) = match name {
        "giris" => (LOGIN_HTML, "text/html; charset=utf-8"),
        "giris.js" => (LOGIN_JS, "text/javascript; charset=utf-8"),
        "giris.css" => (LOGIN_CSS, "text/css; charset=utf-8"),
        _ => return None,
    };
    Some(file(body.as_bytes(), Some(kind)))
}

/// `GET /app`, `/app/` and `/app/{*}`.
pub fn serve(state: S, ctx: &Ctx) -> R {
    let not_found = || Fail::new(404);
    let name = normalize(ctx.param(0)).ok_or_else(not_found)?;
    if let Some(page) = login_page(&name) {
        return Ok(page);
    }
    let kind = state.with_state(|| kind_of(state, ctx))?;
    if kind.is_none() {
        if has_extension(&name) {
            return Err(Fail::unauthorized());
        }
        let mut response = crate::util::empty(302);
        set_header(&mut response, "location", "/app/giris");
        return Ok(response);
    }
    if !name.is_empty() {
        if let Some(bytes) = embedded(&name) {
            let mut response = file(bytes, content_type(&name));
            if is_hashed(&name) {
                set_header(&mut response, "cache-control", HASHED_CACHE);
            }
            return Ok(response);
        }
        if has_extension(&name) {
            return Err(not_found());
        }
    }
    Ok(file(
        embedded("index.html").unwrap_or(FALLBACK.as_bytes()),
        Some("text/html; charset=utf-8"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{route_policy, AppAccess, Auth};
    use std::sync::Arc;

    fn read_allowed(method: &str, path: &str) -> bool {
        matches!(
            route_policy(method, path).map(|row| row.auth),
            Some(Auth::Authorized {
                app: AppAccess::Read,
                ..
            })
        )
    }

    fn local_write_allowed(method: &str, path: &str) -> bool {
        matches!(
            route_policy(method, path).map(|row| row.auth),
            Some(Auth::Authorized {
                app: AppAccess::LocalOnly,
                ..
            })
        )
    }

    fn setup_allowed(method: &str, path: &str) -> bool {
        matches!(
            route_policy(method, path).map(|row| row.auth),
            Some(Auth::Authorized {
                setup_session: true,
                ..
            })
        )
    }

    #[test]
    fn extension_and_hash_rules() {
        assert!(has_extension("assets/app.js"));
        assert!(has_extension("favicon.ico"));
        assert!(!has_extension("ozet/aylik"));
        assert!(!has_extension(".hidden"));
        assert!(!has_extension("ozet.v2/aylik"));
        assert!(is_hashed("assets/index-Bx3k9aQz.js"));
        assert!(!is_hashed("assets/index.js"));
        assert!(!is_hashed("index-Bx3k9aQz.js"));
        assert!(!is_hashed("assets/a-b.js"));
    }

    #[test]
    fn normalization_never_leaves_the_root() {
        assert_eq!(normalize("a/./b//c").as_deref(), Some("a/b/c"));
        assert_eq!(normalize("a/../b").as_deref(), Some("b"));
        assert_eq!(normalize("../x"), None);
        assert_eq!(normalize("a\\b"), None);
        assert_eq!(normalize("a\0"), None);
    }

    #[test]
    fn setup_set_is_narrow_and_includes_only_the_update_switch() {
        assert!(setup_allowed("GET", "/v1/update"));
        assert!(setup_allowed("PUT", "/v1/update"));
        for (method, path) in [
            ("POST", "/v1/update"),
            ("DELETE", "/v1/update"),
            ("GET", "/v1/update/"),
            ("GET", "/v1/update/x"),
            ("PUT", "/v1/updates"),
            ("GET", "/v1/tokens"),
            ("DELETE", "/v1/sources/lastfm"),
        ] {
            assert!(!setup_allowed(method, path), "{method} {path}");
        }
    }

    #[test]
    fn allow_list_is_read_only() {
        assert!(read_allowed("GET", "/v1/stats/summary"));
        assert!(read_allowed("GET", "/v1/now"));
        assert!(read_allowed("GET", "/v1/image/events/e1"));
        assert!(read_allowed("GET", "/v1/image/discover/show/100"));
        assert!(read_allowed("DELETE", "/v1/summary/jobs/j"));
        assert!(!read_allowed("GET", "/v1/tokens"));
        assert!(!read_allowed("GET", "/v1/stream"));
        assert!(!read_allowed("POST", "/v1/stats/summary"));
        assert!(!read_allowed("GET", "/v1/stats"));
        assert!(!read_allowed("GET", "/v1/sources"));
        assert!(read_allowed("GET", "/v1/discover/follows"));
        // the watch list is the local session's only write; never a view-bound session's
        assert!(!read_allowed("PUT", "/v1/discover/follows/show/1"));
        assert!(local_write_allowed("PUT", "/v1/discover/follows/show/1"));
        assert!(local_write_allowed(
            "DELETE",
            "/v1/discover/follows/movie/99"
        ));
        // 7.5c: the local session may read the update status and press "Şimdi denetle", nothing else
        assert!(local_write_allowed("GET", "/v1/update"));
        assert!(local_write_allowed("POST", "/v1/update/check"));
        for (method, path) in [
            ("PUT", "/v1/update"),
            ("POST", "/v1/update"),
            ("GET", "/v1/update/check"),
            ("POST", "/v1/update/check/"),
            ("DELETE", "/v1/update"),
        ] {
            assert!(!local_write_allowed(method, path), "{method} {path}");
        }
        for (method, path) in [
            ("GET", "/v1/discover/follows/show/1"),
            ("POST", "/v1/discover/follows/show/1"),
            ("PUT", "/v1/discover/follows"),
            ("PUT", "/v1/discover/follows/"),
            ("PUT", "/v1/discover/follows/show"),
            ("PUT", "/v1/discover/follows/show/"),
            ("PUT", "/v1/discover/follows/show/1/x"),
            ("PUT", "/v1/discover/calendar"),
            ("PUT", "/v1/settings"),
        ] {
            assert!(!local_write_allowed(method, path), "{method} {path}");
        }
    }

    #[tokio::test]
    async fn principal_fails_closed_when_ctx_has_no_route_policy() {
        let dir = tempfile::tempdir().unwrap();
        let vault = kapi_store::Vault::pending(dir.path()).unwrap();
        let kdf = kapi_store::KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        vault.create_keys("parola-test-1234", kdf).unwrap();
        let mut cfg = crate::state::Config::new(dir.path());
        cfg.setup = Some(crate::state::SetupMode::App(
            crate::wizard::AppSetupConfig {
                kdf,
                log: Arc::new(|_| {}),
                keys_exist: true,
            },
        ));
        let state = AppState::new(vault, cfg);
        state
            .lifecycle()
            .await
            .unlock("parola-test-1234")
            .await
            .unwrap();
        let live = state.live().unwrap();

        let (local_id, _) = state.webapp.sessions.create_local().unwrap();
        let (setup_id, _) = state.webapp.sessions.create_setup().unwrap();
        let plaintext = state
            .tokens(&live)
            .create_token("read-tok", &["read"], "owner")
            .unwrap();
        let token_info = state
            .tokens(&live)
            .authenticate(&plaintext)
            .unwrap()
            .unwrap();
        let (app_id, _) = state.webapp.sessions.create(&token_info.id).unwrap();

        let make_ctx = |cookie_id: &str, policy| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::HOST, "127.0.0.1:8765".parse().unwrap());
            headers.insert(
                axum::http::header::COOKIE,
                format!("{COOKIE}={cookie_id}").parse().unwrap(),
            );
            Ctx {
                method: "GET".into(),
                path: "/v1/now".into(),
                query: crate::util::Query::default(),
                headers,
                body: bytes::Bytes::new(),
                peer: "127.0.0.1".into(),
                scheme: "http",
                params: Vec::new(),
                owner_read: false,
                policy,
            }
        };

        // Synthetic context without a route policy (`policy: None`) refuses every session kind.
        let err_setup = principal(&state, &make_ctx(&setup_id, None), &live).unwrap_err();
        assert_eq!(err_setup.status, 403);
        assert_eq!(err_setup.code, Some(crate::codes::PASSWORD_REQUIRED));

        let err_local = principal(&state, &make_ctx(&local_id, None), &live).unwrap_err();
        assert_eq!(err_local.status, 403);
        assert_eq!(err_local.code, Some(crate::codes::PASSWORD_REQUIRED));

        let err_app = principal(&state, &make_ctx(&app_id, None), &live).unwrap_err();
        assert_eq!(err_app.status, 403);
        assert_eq!(err_app.code, None);

        // Matching route policy allows the appropriate session kinds.
        let now_row = route_policy("GET", "/v1/now");
        assert!(principal(&state, &make_ctx(&app_id, now_row), &live).is_ok());
        assert!(principal(&state, &make_ctx(&local_id, now_row), &live).is_ok());
        let update_row = route_policy("GET", "/v1/update");
        assert!(principal(&state, &make_ctx(&setup_id, update_row), &live).is_ok());

        // Non-Authorized route (`Auth::Anon`) also refuses every session kind.
        let anon_row = route_policy("GET", "/health");
        assert!(anon_row.is_some());
        assert_eq!(
            principal(&state, &make_ctx(&local_id, anon_row), &live)
                .unwrap_err()
                .status,
            403
        );
        assert_eq!(
            principal(&state, &make_ctx(&app_id, anon_row), &live)
                .unwrap_err()
                .status,
            403
        );
    }
}

#[cfg(test)]
mod setup_vds_tests {
    use crate::app::{route_policy, AppAccess, Auth};

    fn read_allowed(method: &str, path: &str) -> bool {
        matches!(
            route_policy(method, path).map(|row| row.auth),
            Some(Auth::Authorized {
                app: AppAccess::Read,
                ..
            })
        )
    }

    fn setup_allowed(method: &str, path: &str) -> bool {
        matches!(
            route_policy(method, path).map(|row| row.auth),
            Some(Auth::Authorized {
                setup_session: true,
                ..
            })
        )
    }

    #[test]
    fn the_setup_session_gets_the_joiner_half_of_the_pairing_and_nothing_else_of_sync() {
        for (method, path) in [
            ("GET", "/v1/sync/status"),
            ("POST", "/v1/sync/join"),
            ("POST", "/v1/sync/join-confirm"),
            ("POST", "/v1/sync/join-finish"),
            ("POST", "/v1/sync/join-step"),
            ("PUT", "/v1/sync/push-target"),
            ("GET", "/v1/vds"),
            ("GET", "/v1/vds/read-mode"),
            ("PUT", "/v1/vds/read-mode"),
        ] {
            assert!(setup_allowed(method, path), "{method} {path}");
        }
        for (method, path) in [
            ("POST", "/v1/sync/enable"),
            ("POST", "/v1/sync/invite"),
            ("POST", "/v1/sync/approve"),
            ("POST", "/v1/sync/finalize"),
            ("POST", "/v1/sync/revoke"),
            ("POST", "/v1/sync/leave"),
            ("PUT", "/v1/sync/folder"),
            ("DELETE", "/v1/sync/push-target"),
            ("GET", "/v1/sync/packets"),
            ("POST", "/v1/sync/join/x"),
            ("POST", "/v1/sync/join-step/x"),
            ("POST", "/v1/sync/pair/request"),
            ("GET", "/v1/panel/onboarding"),
            ("PUT", "/v1/vds"),
            ("POST", "/v1/vds/read-mode"),
            ("DELETE", "/v1/vds/read-mode"),
            // K37: destructive, needs the password (not the wizard, not the local session)
            ("DELETE", "/v1/vds/copy"),
            ("GET", "/v1/vds/read-mode/x"),
        ] {
            assert!(!setup_allowed(method, path), "{method} {path}");
        }
        assert!(read_allowed("GET", "/v1/vds"));
        assert!(!read_allowed("PUT", "/v1/vds"));
        assert!(read_allowed("GET", "/v1/vds/read-mode"));
        assert!(!read_allowed("PUT", "/v1/vds/read-mode"));
        assert!(!read_allowed("DELETE", "/v1/vds/copy"));
    }
}
