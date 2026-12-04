//! Process-local application ownership and the serialized lock/unlock lifecycle.
//!
//! `mutex` is the API-level serialization point (the reference's vault `RLock`): handlers hold it
//! for their whole synchronous operation and never across an `.await`. It is re-entrant
//! because ingest callbacks (`changed`) re-enter it from a handler thread. Lock order is
//! always `mutex` → vault/database locks; nothing takes `mutex` inside a database closure.
use crate::bus::EventBus;
use crate::http::{Ctx, Fail};
use crate::identity::ServerIdentity;
use crate::runner::{ImageBackend, MediaBackend, RunnerFactory, SourceHost, SummaryBackend};
use crate::sessions::{
    csrf_ok, host_ok, lock, Admission, PanelSessions, UnlockLimiter, DEFAULT_HOSTS,
};
use crate::stream::PolicySends;
use kapi_model::{json_text, Utc, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::tokens::{TokenInfo, TokenStore};
use kapi_store::views::{View as StoreView, ViewStore};
use kapi_store::{queries, Database, Error as StoreError, Vault};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::ThreadId;
use std::time::Duration;
use tokio::task::JoinHandle;

pub type Clock = kapi_store::ingest::Clock;
pub type DeviceIdSource = Arc<dyn Fn() -> kapi_store::Result<String> + Send + Sync>;
pub type DeviceUnlock = Arc<dyn Fn(&Vault) -> kapi_store::Result<()> + Send + Sync>;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Re-entrant mutex.
#[derive(Default)]
pub struct ReMutex {
    state: Mutex<(Option<ThreadId>, usize)>,
    free: Condvar,
}

pub struct ReGuard<'a>(&'a ReMutex);

impl ReMutex {
    pub fn lock(&self) -> ReGuard<'_> {
        let me = std::thread::current().id();
        let mut state = lock(&self.state);
        loop {
            match state.0 {
                None => {
                    *state = (Some(me), 1);
                    break;
                }
                Some(owner) if owner == me => {
                    state.1 += 1;
                    break;
                }
                Some(_) => {
                    state = self.free.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        ReGuard(self)
    }
    pub fn try_lock(&self) -> Option<ReGuard<'_>> {
        let me = std::thread::current().id();
        let mut state = lock(&self.state);
        match state.0 {
            None => *state = (Some(me), 1),
            Some(owner) if owner == me => state.1 += 1,
            Some(_) => return None,
        }
        Some(ReGuard(self))
    }
}

impl Drop for ReGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.1 -= 1;
        if state.1 == 0 {
            state.0 = None;
            self.0.free.notify_one();
        }
    }
}

/// Default for [`Config::max_connections`].
pub const DEFAULT_MAX_CONNECTIONS: usize = 256;

/// Everything configurable; nothing here reads the environment.
/// `url -> text to store` (`None`: refused).
pub type PushTargetValidator = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct Config {
    pub data_dir: PathBuf,
    pub clock: Clock,
    pub allowed_hosts: BTreeSet<String>,
    /// 6.5: TCP peers whose `X-Forwarded-For/Proto` are believed (reverse proxies). Empty (the
    /// default) ignores those headers entirely (G11).
    pub trusted_proxies: BTreeSet<std::net::IpAddr>,
    /// 6.2: trusted proxy networks (CIDR) in addition to `trusted_proxies` (compose networks).
    pub trusted_proxy_nets: Vec<crate::http::Cidr>,
    /// 6.8: origins (`scheme://host[:port]`, normalized by `cors::parse_origin`) that may read the
    /// tokenless `/public/*` surface from a browser. Empty (the default) sends no CORS header.
    pub public_cors_origins: BTreeSet<String>,
    /// 6.5 (N2): simultaneous TCP connections the accept loop serves; extra ones are dropped.
    pub max_connections: usize,
    pub ping_interval: Duration,
    pub status_interval: Duration,
    pub identity_port: u16,
    pub runtime_dir: Option<PathBuf>,
    /// Directory holding `index.html` and `assets/`, served from disk; `None` serves the panel
    /// embedded at build time (see `panel.rs`).
    pub panel_dir: Option<PathBuf>,
    pub runner_factory: Option<RunnerFactory>,
    /// Test seam: replaces the real summary jobs (production leaves it `None`).
    pub summaries: Option<Arc<dyn SummaryBackend>>,
    /// The summary job constants (tests shrink them).
    pub summary_limits: kapi_store::summary_jobs::Limits,
    /// Job clock (default: monotonic seconds, as the reference).
    pub summary_clock: Option<kapi_store::summary_jobs::JobClock>,
    pub media: Option<Arc<dyn MediaBackend>>,
    /// Background media enrichment (`media_auto`); `None` (the default) runs no task. The
    /// server sets it; it also needs `media`.
    pub media_auto: Option<crate::media_auto::AutoOptions>,
    /// 7.0.3 image proxy (`GET /v1/image/events/{id}`); `None` answers 404 after authorization.
    pub images: Option<Arc<dyn ImageBackend>>,
    /// 7.0.2 discovery (`/v1/discover/*`); `None` answers 409 `TMDB_NOT_CONFIGURED`.
    pub discovery: Option<Arc<dyn crate::discover_routes::DiscoveryBackend>>,
    pub device_unlock: Option<DeviceUnlock>,
    /// Test seam: fixed device identities for migration 11 (production uses a random UUIDv4).
    pub device_id_source: Option<DeviceIdSource>,
    pub device_unlock_retries: u32,
    pub device_unlock_delay: Duration,
    /// Sync worker pacing (production keeps the §7 defaults; tests shrink it).
    pub sync_worker: kapi_sync_io::WorkerConfig,
    /// 6.4 HTTPS push receiver (`POST /v1/sync/packets`, `/v1/sync/control`); `None` (the
    /// default) answers 404. The server role sets it.
    pub sync_receiver: Option<kapi_sync_io::PushGate>,
    /// P7: validates and normalizes the HTTPS push target given to `PUT /v1/sync/push-target`
    /// (the server wires `kapi_sources::sync_push::validate_target(_, false)`: HTTPS only,
    /// userinfo/query/fragment refused, metadata addresses blocked). `None` answers 409
    /// `SYNC_FAILED`: the route never accepts a URL nobody validated.
    pub push_target_validator: Option<PushTargetValidator>,
    /// ListenBrainz-compatible intake (S.3): token bucket of accepted submissions
    /// (`burst` requests, refilled at `rate` per second); tests shrink it.
    pub scrobble_burst: f64,
    pub scrobble_rate: f64,
    /// Test seam: fixed lifetime of a `playing_now` entry (production derives it from the
    /// listen's duration, see `scrobble::now_ttl`).
    pub scrobble_now_ttl: Option<Duration>,
    /// Data export (`GET /v1/export`, P.5): token bucket of accepted exports (`burst`, refilled
    /// at `rate` per second); only one export runs at a time. Tests widen it.
    pub export_burst: f64,
    pub export_rate: f64,
    /// 6.9: first-run setup mode (`kapi serve --setup`, no key file yet). Taken into
    /// [`AppState::setup`] at construction; `None` (the default) means `/v1/setup` is `404`.
    pub setup: Option<crate::setup::SetupConfig>,
    /// 7.4a: desktop first-run wizard (`kapi serve --setup-app`): kasasız ya da yarım kurulumlu
    /// masaüstü çekirdeği. Taken into [`AppState::app_setup`] at construction. Exclusive with
    /// [`Config::setup`] (the server role's coded setup); `None` means no wizard route exists.
    pub setup_app: Option<crate::wizard::AppSetupConfig>,
    /// 7.4a: what only the desktop machine knows (keyring, systemd, installed hints). `None`
    /// (server role, most tests): the device-key routes answer `404`.
    pub desktop_host: Option<Arc<dyn crate::wizard::DesktopHost>>,
    /// 7.4a (S10): upper bound of one keyring enrollment call (20 s).
    pub device_enroll_timeout: Duration,
    /// 7.5a: the signed update check (`GET|PUT /v1/update`). `None` (most tests): `404`.
    pub update: Option<Arc<dyn crate::update_routes::UpdateHost>>,
}

impl Config {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            clock: Arc::new(Utc::now),
            allowed_hosts: DEFAULT_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
            trusted_proxies: BTreeSet::new(),
            trusted_proxy_nets: Vec::new(),
            public_cors_origins: BTreeSet::new(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            ping_interval: Duration::from_secs(15),
            status_interval: Duration::from_secs(5),
            identity_port: 8765,
            runtime_dir: None,
            panel_dir: None,
            runner_factory: None,
            summaries: None,
            summary_limits: kapi_store::summary_jobs::Limits::default(),
            summary_clock: None,
            media: None,
            media_auto: None,
            images: None,
            discovery: None,
            device_unlock: None,
            device_id_source: None,
            device_unlock_retries: 6,
            device_unlock_delay: Duration::from_secs(10),
            sync_worker: kapi_sync_io::WorkerConfig::default(),
            sync_receiver: None,
            push_target_validator: None,
            scrobble_burst: 30.0,
            scrobble_rate: 2.0,
            scrobble_now_ttl: None,
            export_burst: 5.0,
            export_rate: 5.0 / 60.0,
            setup: None,
            setup_app: None,
            desktop_host: None,
            device_enroll_timeout: crate::wizard::ENROLL_TIMEOUT,
            update: None,
        }
    }
}

/// Why an unlock/open attempt failed. Only `Password` may count against the rate limiter:
/// the other two are reported without being a password oracle (the key file is read before
/// any password work, and storage failures happen after the password was accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFail {
    /// The password (or device key) did not open the key file.
    Password,
    /// The key file's `format_version` is not this build's (an older vault).
    KeyfileFormat,
    /// Anything else: rollback, database open, install, runner start.
    Storage,
}

impl OpenFail {
    /// The fixed HTTP answer for a non-password failure; `None` for `Password` (the caller
    /// counts it against the limiter and answers 401).
    pub(crate) fn fail(self) -> Option<Fail> {
        match self {
            Self::Password => None,
            Self::KeyfileFormat => Some(crate::setup::failure(
                409,
                crate::codes::VAULT_KEYFILE_OLD,
                "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
            )),
            Self::Storage => Some(crate::setup::failure(
                503,
                crate::codes::VAULT_OPEN_FAILED,
                "Kasa açılamadı (parola sorunu değil). Kayıtlara bak.",
            )),
        }
    }
}

/// The running sync worker of this unlock (see [`AppState::ensure_sync`]).
struct SyncTask {
    handle: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
}

/// The server's injectable clock as the sync crate's time source.
struct SyncClock(Clock);
impl kapi_sync_io::Clock for SyncClock {
    fn now(&self) -> Utc {
        (self.0)()
    }
}

/// The unlocked services; replaced wholesale on every unlock.
pub struct Live {
    pub db: Arc<Database>,
    pub ingest: Arc<Ingest>,
    /// The 4.1 summary jobs of this unlock; dropped (and cleared) with the vault lock.
    pub summaries: Arc<dyn SummaryBackend>,
}

/// Per-client cap of concurrent body reads on routes that are read before authentication, so
/// one client cannot hold the whole `--max-connections` pool with stalled uploads.
#[derive(Default)]
pub struct BodyReads(Mutex<HashMap<String, u32>>);
/// Concurrent unauthenticated body reads one client address may have.
pub const MAX_BODY_READS_PER_CLIENT: u32 = 4;
/// Releases one body-read slot when dropped.
pub struct BodyReadSlot(Arc<BodyReads>, String);
impl BodyReads {
    pub fn acquire(self: &Arc<Self>, client: &str) -> Option<BodyReadSlot> {
        let mut map = self.0.lock().ok()?;
        let count = map.entry(client.to_owned()).or_insert(0);
        if *count >= MAX_BODY_READS_PER_CLIENT {
            return None;
        }
        *count += 1;
        Some(BodyReadSlot(Arc::clone(self), client.to_owned()))
    }
}
impl Drop for BodyReadSlot {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0 .0.lock() {
            if let Some(count) = map.get_mut(&self.1) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.1);
                }
            }
        }
    }
}

pub struct AppState {
    pub cfg: Config,
    pub vault: Arc<Vault>,
    pub mutex: ReMutex,
    pub lifecycle: tokio::sync::Mutex<()>,
    live: Mutex<Option<Arc<Live>>>,
    closing: AtomicBool,
    pub bus: EventBus,
    pub sessions: PanelSessions,
    /// 7.0.4 view-bound `/app` sessions (token exchanged once; memory only).
    pub app_sessions: crate::webapp::AppSessions,
    /// 7.3 single-use codes of the passwordless local login (desktop role).
    pub local_codes: crate::webapp::LocalCodes,
    /// 7.3: token bucket of both local-login endpoints (burst 32, four per second).
    pub local_login_gate: Arc<Admission>,
    /// K36 (VDS side): single-use codes of the one-click panel login, their redemption gate and
    /// the failure limiter of wrong grant secrets / panel passwords at enrolment.
    pub grant_codes: crate::panel_grant::GrantCodes,
    pub grant_gate: Arc<Admission>,
    pub grant_limiter: UnlockLimiter,
    /// K36: when the membership sweep of the one-click sessions last ran (clock micros).
    pub grant_sweep: std::sync::atomic::AtomicI64,
    pub policy_sends: PolicySends,
    pub limiter: UnlockLimiter,
    /// Failed scrobble-token authentications (separate from panel login).
    pub scrobble_limiter: UnlockLimiter,
    /// Per-token request budget of the discovery routes.
    pub discover_budget: crate::discover_routes::Budget,
    /// Posters handed out by `recommendations` / `similar` (`/v1/image/discover/...`).
    pub discover_posters: crate::discover_routes::Posters,
    /// 7.6 (K31 cache mode): serialisation and back-off of the reads this computer sends to
    /// its VDS.
    pub vds_reads: crate::vds_read::Reader,
    pub identity: ServerIdentity,
    pub public_timeline: Arc<Admission>,
    /// `GET /public/usage`: its own small budget (an aggregate scan under the vault mutex).
    pub public_usage: Arc<Admission>,
    pub media_jobs: Arc<Admission>,
    /// `/v1` media/image reads: taken only after authentication (P7-05b).
    pub media_reads: Arc<Admission>,
    /// `/public/media` reads: a separate budget, so anonymous traffic cannot spend the owner's.
    pub media_reads_public: Arc<Admission>,
    /// Concurrent request-body reads of not-yet-authenticated routes, per client address.
    pub body_reads: Arc<BodyReads>,
    pub summary_worker: Arc<Admission>,
    /// Accepted `submit-listens` requests (token bucket, S.3).
    pub scrobble_gate: Arc<Admission>,
    /// Generation of the current `playing_now` entry; a timer clears only its own.
    pub scrobble_now_gen: std::sync::atomic::AtomicU64,
    /// The one running data export (`409 EXPORT_BUSY` for a second) and the per-minute budget.
    pub export_active: Arc<Admission>,
    pub export_budget: Arc<Admission>,
    pub streams: Mutex<HashMap<String, usize>>,
    pub startup_device_unlock_allowed: AtomicBool,
    /// 6.9: `Some` only while the first-run setup is pending; removed for good on success.
    pub setup: Mutex<Option<crate::setup::SetupGate>>,
    /// 7.4a: `Some` while the desktop wizard is unfinished; removed for good by `finish`.
    pub app_setup: Mutex<Option<crate::wizard::AppSetup>>,
    /// 7.4a: notified once when `POST /v1/setup/finish` succeeded; the server then exits.
    pub setup_done: tokio::sync::Notify,
    runner: Mutex<Option<Arc<dyn SourceHost>>>,
    last_status: Mutex<Option<Value>>,
    poll_task: Mutex<Option<JoinHandle<()>>>,
    auto_task: Mutex<Option<JoinHandle<()>>>,
    retry_task: Mutex<Option<JoinHandle<()>>>,
    sync_task: Mutex<Option<SyncTask>>,
    collectors_paused: AtomicBool,
    pub test_attempts: Mutex<HashMap<String, f64>>,
    /// Media settings revision.
    pub media_revision: std::sync::atomic::AtomicU64,
    me: Weak<AppState>,
}

pub fn dbf(error: StoreError) -> Fail {
    match error {
        StoreError::Locked => Fail::new(503),
        StoreError::QueryBudget => Fail::budget(),
        _ => Fail::new(500),
    }
}

pub fn clock_seconds(clock: &Clock) -> f64 {
    clock().micros() as f64 / 1e6
}

impl AppState {
    pub fn new(vault: Arc<Vault>, mut cfg: Config) -> Arc<Self> {
        let setup = cfg.setup.take().map(crate::setup::SetupGate::new);
        let app_setup = cfg
            .setup_app
            .take()
            .filter(|_| setup.is_none())
            .map(crate::wizard::AppSetup::new);
        let (scrobble_burst, scrobble_rate) = (cfg.scrobble_burst, cfg.scrobble_rate);
        let (export_burst, export_rate) = (cfg.export_burst, cfg.export_rate);
        Arc::new_cyclic(|me| {
            let bus = EventBus::new();
            let removal_bus = bus.clone();
            Self {
                sessions: PanelSessions::new(
                    cfg.clock.clone(),
                    Box::new(move |principal| removal_bus.close_principal(principal)),
                ),
                app_sessions: crate::webapp::AppSessions::new(cfg.clock.clone()),
                local_codes: crate::webapp::LocalCodes::new(cfg.clock.clone()),
                local_login_gate: Admission::new(32.0, 4.0, 4),
                grant_codes: crate::panel_grant::GrantCodes::new(cfg.clock.clone()),
                grant_gate: Admission::new(16.0, 2.0, 4),
                grant_limiter: UnlockLimiter::default(),
                grant_sweep: std::sync::atomic::AtomicI64::new(0),
                identity: ServerIdentity::new(cfg.identity_port, cfg.runtime_dir.clone()),
                cfg,
                vault,
                mutex: ReMutex::default(),
                lifecycle: tokio::sync::Mutex::new(()),
                live: Mutex::new(None),
                closing: AtomicBool::new(false),
                bus,
                policy_sends: PolicySends::default(),
                limiter: UnlockLimiter::with_global(crate::sessions::PANEL_GLOBAL_FAILURES),
                scrobble_limiter: UnlockLimiter::default(),
                discover_budget: Default::default(),
                discover_posters: Default::default(),
                vds_reads: Default::default(),
                public_timeline: Admission::new(4.0, 1.0, 1),
                public_usage: Admission::new(4.0, 1.0, 1),
                media_jobs: Admission::new(4.0, 1.0, 1),
                media_reads: Admission::new(32.0, 8.0, 4),
                media_reads_public: Admission::new(32.0, 8.0, 4),
                body_reads: Arc::default(),
                summary_worker: Admission::new(1.0e9, 0.0, 1),
                scrobble_gate: Admission::new(scrobble_burst, scrobble_rate, 4),
                scrobble_now_gen: std::sync::atomic::AtomicU64::new(0),
                export_active: Admission::new(1.0e9, 0.0, 1),
                export_budget: Admission::new(export_burst, export_rate, usize::MAX),
                streams: Mutex::new(HashMap::new()),
                startup_device_unlock_allowed: AtomicBool::new(true),
                setup: Mutex::new(setup),
                app_setup: Mutex::new(app_setup),
                setup_done: tokio::sync::Notify::new(),
                runner: Mutex::new(None),
                last_status: Mutex::new(None),
                poll_task: Mutex::new(None),
                auto_task: Mutex::new(None),
                retry_task: Mutex::new(None),
                sync_task: Mutex::new(None),
                collectors_paused: AtomicBool::new(false),
                test_attempts: Mutex::new(HashMap::new()),
                media_revision: std::sync::atomic::AtomicU64::new(0),
                me: me.clone(),
            }
        })
    }

    pub fn clock(&self) -> Utc {
        (self.cfg.clock)()
    }

    pub fn runner(&self) -> Option<Arc<dyn SourceHost>> {
        lock(&self.runner).clone()
    }

    // ---- lock state ----------------------------------------------------------------------

    pub fn live(&self) -> Option<Arc<Live>> {
        if self.closing.load(Ordering::SeqCst) || self.vault.is_locked() {
            return None;
        }
        lock(&self.live).clone()
    }

    /// 6.9: the first-run setup is pending (no vault yet).
    pub fn setup_active(&self) -> bool {
        lock(&self.setup).is_some()
    }

    /// 7.4a: where the desktop wizard stands (`None` once it is finished or never was).
    pub fn app_setup_phase(&self) -> Option<crate::wizard::Phase> {
        let keys = lock(&self.app_setup).as_ref()?.keys;
        Some(if !keys {
            crate::wizard::Phase::Fresh
        } else if self.locked() {
            crate::wizard::Phase::Resume
        } else {
            crate::wizard::Phase::Wizard
        })
    }

    pub fn locked(&self) -> bool {
        self.live().is_none()
    }

    pub fn require_unlocked(&self) -> Result<Arc<Live>, Fail> {
        self.live().ok_or_else(|| Fail::new(503))
    }

    /// The calendar of period boundaries (P.4): the request's `?tz=` when given, else the vault
    /// setting `timezone`, else UTC. A name the tz database does not know is never replaced by
    /// UTC: a bad `?tz=` is `400 TIMEZONE_INVALID`, a stored name that cannot be loaded
    /// (missing tzdata) is `500 TIMEZONE_UNAVAILABLE`.
    pub fn zone_for(&self, live: &Live, ctx: &Ctx) -> Result<Zone, Fail> {
        if let Some(name) = ctx.query.get("tz") {
            return Zone::parse(name)
                .ok_or_else(|| Fail::coded(400, crate::codes::TIMEZONE_INVALID));
        }
        self.vault_zone(live)
    }

    /// The vault-wide setting alone (no query override).
    pub fn vault_zone(&self, live: &Live) -> Result<Zone, Fail> {
        let stored = live.db.read(|c| c.setting_json("timezone")).map_err(dbf)?;
        match stored.as_ref().and_then(Value::as_str) {
            None => Ok(Zone::utc()),
            Some(name) => Zone::parse(name)
                .ok_or_else(|| Fail::coded(500, crate::codes::TIMEZONE_UNAVAILABLE)),
        }
    }

    pub fn tokens<'a>(&'a self, live: &'a Live) -> TokenStore<'a> {
        TokenStore::with_clock(&live.db, self.cfg.clock.clone())
            .on_revoke(move |id| self.bus.close_principal(id))
    }

    pub fn views<'a>(&'a self, live: &'a Live) -> ViewStore<'a> {
        ViewStore::new(&live.db).on_change(move || {
            self.bus.close("views_changed", Value::Null);
        })
    }

    // ---- authorization -------------------------------------------------------------------

    pub fn check_host(&self, ctx: &Ctx) -> Result<(), Fail> {
        if host_ok(&ctx.header_all("host"), &self.cfg.allowed_hosts) {
            Ok(())
        } else {
            Err(Fail::new(400))
        }
    }

    fn check_csrf(&self, ctx: &Ctx, session: &crate::sessions::Session) -> Result<(), Fail> {
        if ctx.method == "GET" {
            return Ok(());
        }
        let expected = format!(
            "{}://{}",
            ctx.scheme,
            ctx.header("host").unwrap_or_default()
        );
        if csrf_ok(
            ctx.cookie_header().as_deref(),
            crate::sessions::csrf_cookie_name(ctx.scheme == "https"),
            &ctx.header_all("x-kapi-csrf"),
            &ctx.header_all("origin"),
            &expected,
            session,
        ) {
            Ok(())
        } else {
            Err(Fail::new(403))
        }
    }

    /// The reference `authorize`: bearer first (a present `Authorization` header decides alone),
    /// then the panel cookie with CSRF. `scope` or any of `alternatives` must be allowed.
    pub fn authorize(
        &self,
        ctx: &Ctx,
        scope: &str,
        alternatives: &[&str],
    ) -> Result<TokenInfo, Fail> {
        let live = self.require_unlocked()?;
        if ctx.owner_read {
            // 7.6 (K31): the VDS's read-through route verified a paired device's signature;
            // this inner `GET` is the owner view's `read` scope and nothing else.
            let info = TokenInfo {
                id: "vds-read".into(),
                name: "VDS okuma".into(),
                scopes: BTreeSet::from(["read".to_owned()]),
                view: "owner".into(),
                created_at: self.clock(),
                last_used_at: None,
                revoked_at: None,
            };
            return if std::iter::once(scope)
                .chain(alternatives.iter().copied())
                .any(|required| info.allows(required))
            {
                Ok(info)
            } else {
                Err(Fail::new(403))
            };
        }
        let authorization = ctx.header_all("authorization");
        let mut info: Option<TokenInfo> = None;
        if !authorization.is_empty() {
            let parts: Vec<&str> = if authorization.len() == 1 {
                authorization[0].split(' ').collect()
            } else {
                Vec::new()
            };
            if parts.len() == 2 && parts[0].to_lowercase() == "bearer" {
                if self.identity.matches_control(parts[1]) {
                    info = Some(TokenInfo {
                        id: "local-control".into(),
                        name: "Yerel denetim".into(),
                        scopes: BTreeSet::from(["control".to_owned()]),
                        view: "owner".into(),
                        created_at: self.clock(),
                        last_used_at: None,
                        revoked_at: None,
                    });
                } else {
                    info = self.tokens(&live).authenticate(parts[1]).map_err(dbf)?;
                }
            }
        } else {
            let cookie = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"));
            if cookie.is_some() {
                self.check_host(ctx)?;
            }
            if let Some(session) = self.sessions.get(cookie.as_deref(), true) {
                self.check_csrf(ctx, &session)?;
                // K36: a one-click session reaches only the allowlisted routes; everything
                // else needs the password session (deny by default, see `grant_scope`)
                if let Some(grant) = &session.grant {
                    if !crate::panel_grant::session_alive(self, &live, grant) {
                        self.sessions.remove(cookie.as_deref());
                        return Err(Fail::unauthorized());
                    }
                    if !crate::grant_scope::allowed(&ctx.method, &ctx.path) {
                        return Err(Fail::coded(403, crate::codes::PASSWORD_REQUIRED));
                    }
                }
                info = Some(session.token_info());
            } else {
                // 7.0.4: a view-bound `/app` session (read endpoints only, see webapp.rs)
                info = crate::webapp::principal(self, ctx, &live)?;
            }
        }
        let info = info.ok_or_else(Fail::unauthorized)?;
        if std::iter::once(scope)
            .chain(alternatives.iter().copied())
            .any(|required| info.allows(required))
        {
            Ok(info)
        } else {
            Err(Fail::new(403))
        }
    }

    /// Logout's CSRF check for a live cookie session (`check_csrf` with the session).
    pub fn csrf_for_session(
        &self,
        ctx: &Ctx,
        session: &crate::sessions::Session,
    ) -> Result<(), Fail> {
        self.check_csrf(ctx, session)
    }

    pub fn view_for(&self, live: &Live, info: &TokenInfo) -> Result<StoreView, Fail> {
        match self.views(live).resolve(&info.view) {
            Ok(view) => Ok(view),
            Err(StoreError::ViewMissing) => Err(Fail::new(403)),
            Err(other) => Err(dbf(other)),
        }
    }

    /// The view a read is bound to: `/public/*` is always `public` (never selectable).
    pub fn read_view(&self, ctx: &Ctx) -> Result<(Arc<Live>, TokenInfo, StoreView), Fail> {
        if ctx.is_public() {
            let live = self.live().ok_or_else(|| Fail::new(404))?;
            let resolved = self.views(&live).resolve("public");
            return match resolved {
                Ok(view) => {
                    let info = TokenInfo {
                        id: "public".into(),
                        name: "public".into(),
                        scopes: BTreeSet::new(),
                        view: "public".into(),
                        created_at: self.clock(),
                        last_used_at: None,
                        revoked_at: None,
                    };
                    Ok((live, info, view))
                }
                Err(StoreError::ViewMissing) => Err(Fail::new(404)),
                Err(other) => Err(dbf(other)),
            };
        }
        let info = self.authorize(ctx, "read", &[])?;
        let live = self.require_unlocked()?;
        let view = self.view_for(&live, &info)?;
        Ok((live, info, view))
    }

    // ---- stream validity -----------------------------------------------------------------

    pub fn stream_valid(&self, identity: &str) -> bool {
        let _guard = self.mutex.lock();
        let Some(live) = self.live() else {
            return false;
        };
        match identity.strip_prefix("panel:") {
            Some(session) => self.sessions.contains(session),
            None => self.tokens(&live).allows_read(identity).unwrap_or(false),
        }
    }

    /// The reference `policy_valid`: re-read under the mutex, immediately before any send.
    pub fn policy_valid(
        &self,
        identity: &str,
        ingest: &Arc<Ingest>,
        revision: u64,
        view: &StoreView,
    ) -> bool {
        let _guard = self.mutex.lock();
        let Some(live) = self.live() else {
            return false;
        };
        let current_view = if identity.starts_with("panel:") {
            Some("owner".to_owned())
        } else {
            match self.tokens(&live).read_view(identity) {
                Ok(view) => view,
                Err(_) => return false,
            }
        };
        let Some(current_view) = current_view else {
            return false;
        };
        self.stream_valid(identity)
            && Arc::ptr_eq(&live.ingest, ingest)
            && ingest.privacy_revision() == revision
            && current_view == view.id
            && self
                .views(&live)
                .resolve(&current_view)
                .is_ok_and(|resolved| &resolved == view)
    }

    // ---- change notifications --------------------------------------------------------------

    /// Ingest invokes this after COMMIT. The mutex protects the reread against lock and other
    /// writers; nothing here awaits.
    fn changed(&self, db: &Arc<Database>, kind: &str, identifiers: &[Value]) {
        let _guard = self.mutex.lock();
        let Some(live) = self.live() else { return };
        if !Arc::ptr_eq(&live.db, db) {
            return;
        }
        match kind {
            "privacy" => self.bus.close("privacy_changed", Value::Null),
            "now" => {
                if let Ok(state) = queries::now(db, || self.clock()) {
                    if let Ok(value) = serde_json::to_value(&state) {
                        self.bus.publish("now", value);
                    }
                }
            }
            "usage" => {
                let mut rows: Vec<Value> = Vec::new();
                let mut seen = BTreeSet::new();
                for key in identifiers {
                    let Some(parts) = key.as_array() else {
                        continue;
                    };
                    let (Some(hour), Some(kind_name), Some(name_key)) = (
                        parts.first().and_then(Value::as_str),
                        parts.get(1).and_then(Value::as_str),
                        parts.get(2).and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    if !seen.insert((hour.to_owned(), kind_name.to_owned(), name_key.to_owned())) {
                        continue;
                    }
                    let row = db.read(|c| {
                        c.one(
                            "SELECT hour, kind, MIN(name), SUM(seconds) FROM usage_hours \
                             WHERE hour = ? AND kind = ? AND name_key = ? GROUP BY hour, kind",
                            [hour, kind_name, name_key],
                            |r| {
                                Ok(json!({
                                    "hour": r.get::<_, String>(0)?,
                                    "kind": r.get::<_, String>(1)?,
                                    "name": r.get::<_, String>(2)?,
                                    "seconds": r.get::<_, i64>(3)?,
                                }))
                            },
                        )
                    });
                    if let Ok(Some(row)) = row {
                        rows.push(row);
                    }
                }
                if !rows.is_empty() {
                    self.bus.publish("usage", Value::Array(rows));
                }
            }
            "event" => {
                for identity in identifiers {
                    if let Some(id) = identity.as_str() {
                        if let Ok(Some(event)) = queries::event_by_id(db, id) {
                            self.bus.publish("event", event.to_value());
                        }
                    }
                }
            }
            "source_data" if identifiers.iter().any(|v| v == "superproductivity") => {
                // Only owner streams accept this topic; no task data crosses the bus.
                self.bus.publish("productivity", json!({}));
            }
            _ => {}
        }
    }

    // ---- status ----------------------------------------------------------------------------

    pub fn status(&self) -> Result<Value, Fail> {
        let _guard = self.mutex.lock();
        let live = self.require_unlocked()?;
        let paused = live.ingest.is_paused().map_err(dbf)?;
        let pause = live
            .db
            .read(|c| c.setting_json("privacy_pause"))
            .map_err(dbf)?;
        let until = pause
            .as_ref()
            .and_then(|p| p.get("until"))
            .cloned()
            .unwrap_or(Value::Null);
        let sources = self.runner().map_or_else(|| json!({}), |r| r.status());
        Ok(json!({
            "kapi": {"locked": false, "paused": paused, "paused_until": until, "version": VERSION},
            "sources": sources,
        }))
    }

    pub fn publish_status(&self) -> Result<Value, Fail> {
        let _guard = self.mutex.lock();
        let status = self.status()?;
        let mut last = lock(&self.last_status);
        if last.as_ref() != Some(&status) {
            *last = Some(status.clone());
            self.bus.publish("status", status.clone());
        }
        Ok(status)
    }

    pub fn pause(&self, minutes: Option<i64>) -> Result<(), Fail> {
        let _guard = self.mutex.lock();
        let live = self.require_unlocked()?;
        let had_now = live
            .db
            .read(|c| c.one("SELECT 1 FROM now_state LIMIT 1", [], |_| Ok(())))
            .map_err(dbf)?
            .is_some();
        live.ingest.pause(minutes).map_err(|error| match error {
            StoreError::Value(_) => Fail::field_invalid(),
            other => dbf(other),
        })?;
        if !had_now {
            self.changed(&live.db, "now", &[json!("pause")]);
        }
        self.publish_status()?;
        Ok(())
    }

    // ---- lifecycle -------------------------------------------------------------------------

    fn install(&self, db: Arc<Database>) -> kapi_store::Result<()> {
        let weak = self.me.clone();
        let callback_db = Arc::clone(&db);
        let ingest = Ingest::with_clock(Arc::clone(&db), self.cfg.clock.clone()).on_change(
            Arc::new(move |kind, ids| {
                if let Some(state) = weak.upgrade() {
                    state.changed(&callback_db, kind, ids);
                }
            }),
        );
        let summaries: Arc<dyn SummaryBackend> = match &self.cfg.summaries {
            Some(backend) => Arc::clone(backend),
            None => Arc::new(crate::summary::StoreSummaries::new(
                Arc::clone(&db),
                self.cfg.summary_limits,
                self.cfg
                    .summary_clock
                    .clone()
                    .unwrap_or_else(kapi_store::summary_jobs::monotonic_clock),
            )?),
        };
        let live = Arc::new(Live {
            db,
            ingest: Arc::new(ingest),
            summaries,
        });
        *lock(&self.live) = Some(Arc::clone(&live));
        // A `playing_now` of the scrobble intake is short-lived and never survives a lock
        // or restart (its expiry timer is process-local).
        let _ = live.ingest.clear_now_if_source("listening", "scrobble");
        Ok(())
    }

    fn open_storage(
        &self,
        unlock: impl FnOnce(&Vault) -> kapi_store::Result<()>,
    ) -> kapi_store::Result<()> {
        let _guard = self.mutex.lock();
        if !self.locked() {
            return Ok(());
        }
        let opened = (|| {
            unlock(&self.vault)?;
            let path = self.cfg.data_dir.join("kapi.db");
            let db = match &self.cfg.device_id_source {
                Some(source) => Database::open_with(Arc::clone(&self.vault), path, &**source)?,
                None => Database::open(Arc::clone(&self.vault), path)?,
            };
            self.install(Arc::new(db))?;
            Ok(())
        })();
        if opened.is_err() {
            self.lock_storage();
        }
        opened
    }

    fn lock_storage(&self) {
        let _guard = self.mutex.lock();
        self.sessions.clear();
        self.app_sessions.clear();
        self.local_codes.clear();
        self.grant_codes.clear();
        // Generators and partial groups have no authorization after the lock.
        if let Some(live) = lock(&self.live).as_ref() {
            live.summaries.close();
        }
        self.vault.lock();
        *lock(&self.live) = None;
        self.closing.store(false, Ordering::SeqCst);
    }

    async fn start_runner(self: &Arc<Self>) -> Result<(), ()> {
        let Some(live) = lock(&self.live).clone() else {
            return Err(());
        };
        if let Some(factory) = &self.cfg.runner_factory {
            let runner = factory(
                Arc::clone(&live.db),
                Arc::clone(&live.ingest),
                self.cfg.clock.clone(),
            );
            *lock(&self.runner) = Some(Arc::clone(&runner));
            // §10.4: while this device's baseline runs the collectors stay stopped (the
            // sync worker starts them when it is done). Without sync this is one failed
            // lookup and nothing else.
            let db = Arc::clone(&live.db);
            let paused = tokio::task::spawn_blocking(move || {
                db.read(|c| {
                    let gate = kapi_store::sync_state::gate(c)?;
                    Ok(gate.enabled
                        && gate.worker_on
                        && gate.folder.is_some()
                        && kapi_store::sync_state::baseline_pending(c)?)
                })
                .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            self.collectors_paused.store(paused, Ordering::SeqCst);
            if !paused {
                runner.start().await;
            }
        }
        let this = Arc::clone(self);
        let status = tokio::task::spawn_blocking(move || this.status())
            .await
            .map_err(|_| ())?;
        *lock(&self.last_status) = status.ok();
        let this = Arc::clone(self);
        let interval = self.cfg.status_interval;
        *lock(&self.poll_task) = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let worker = Arc::clone(&this);
                // Runner failures must never kill polling or leak their text.
                let _ = tokio::task::spawn_blocking(move || worker.publish_status()).await;
                // `kapi sync enable` may have run since the unlock: the cheap check.
                this.ensure_sync().await;
            }
        }));
        self.ensure_sync().await;
        *lock(&self.auto_task) = crate::media_auto::spawn(self);
        Ok(())
    }

    /// Whether the sync worker task of this unlock exists.
    pub fn sync_running(&self) -> bool {
        Self::clear_finished_sync(&mut lock(&self.sync_task))
    }
    /// S-11: a worker task that panicked or ended on its own leaves a finished handle in
    /// the slot; it is dropped here so `ensure_sync` can start a fresh one. `true` when a
    /// live task remains.
    fn clear_finished_sync(slot: &mut Option<SyncTask>) -> bool {
        if slot.as_ref().is_some_and(|task| task.handle.is_finished()) {
            *slot = None;
        }
        slot.is_some()
    }
    /// Run the worker's next tick now instead of after its idle delay: after enable, resume,
    /// folder change, join finish. Starts the worker when none runs (the group may just have
    /// been created); a running one is woken (`Notify` keeps one permit, so a wake that
    /// races the sleep is not lost). Callable from sync handlers; no-op outside a runtime.
    pub fn wake_sync(self: &Arc<Self>) {
        if let Some(task) = lock(&self.sync_task).as_ref() {
            if !task.handle.is_finished() {
                task.wake.notify_one();
                return;
            }
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let this = Arc::clone(self);
            runtime.spawn(async move { this.ensure_sync().await });
        }
    }
    /// Whether the collectors are held back by an unfinished baseline.
    pub fn collectors_paused(&self) -> bool {
        self.collectors_paused.load(Ordering::SeqCst)
    }

    /// Start the sync worker when (and only when) a `sync_group` exists and the vault is
    /// unlocked. With sync off this is one single-row read; no task, no write, no folder.
    async fn ensure_sync(self: &Arc<Self>) {
        if self.sync_running() {
            return;
        }
        let Some(live) = self.live() else { return };
        let db = Arc::clone(&live.db);
        let enabled = tokio::task::spawn_blocking(move || {
            db.read(kapi_store::sync_outbox::is_enabled)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if !enabled {
            return;
        }
        let mut slot = lock(&self.sync_task);
        if Self::clear_finished_sync(&mut slot)
            || self
                .live()
                .is_none_or(|now| !Arc::ptr_eq(&now.db, &live.db))
        {
            return;
        }
        let worker = kapi_sync_io::SyncWorker::new(
            Arc::clone(&live.db),
            Arc::new(SyncClock(self.cfg.clock.clone())),
            self.cfg.sync_worker.clone(),
        );
        let stop = worker.stop_flag();
        let wake = Arc::new(tokio::sync::Notify::new());
        let handle = tokio::spawn(Self::sync_loop(
            Arc::clone(self),
            worker,
            Arc::clone(&stop),
            Arc::clone(&wake),
        ));
        *slot = Some(SyncTask { handle, stop, wake });
    }

    async fn sync_loop(
        this: Arc<Self>,
        mut worker: kapi_sync_io::SyncWorker,
        stop: Arc<AtomicBool>,
        wake: Arc<tokio::sync::Notify>,
    ) {
        let mut last_error: Option<&'static str> = None;
        while !stop.load(Ordering::SeqCst) {
            // §10.4: the collectors are stopped before the baseline chunks run.
            let probe = tokio::task::spawn_blocking(move || {
                let active = worker.baseline_active();
                (worker, active)
            })
            .await;
            let Ok((back, baseline)) = probe else { return };
            worker = back;
            if baseline && !this.collectors_paused.swap(true, Ordering::SeqCst) {
                if let Some(runner) = this.runner() {
                    runner.stop().await;
                }
            }
            let blocking = tokio::task::spawn_blocking(move || {
                let report = worker.tick();
                (worker, report)
            })
            .await;
            let Ok((back, report)) = blocking else { return };
            worker = back;
            if report.error != last_error {
                last_error = report.error;
                if let Some(code) = report.error {
                    // Fixed codes only; never any content.
                    eprintln!("kapi: senkron: {code}");
                }
            }
            this.after_sync_tick(&report).await;
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let delay = worker.next_delay(&report);
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = wake.notified() => {}
            }
        }
    }

    /// Collector resume after the baseline and reloads after owner reconciliation.
    async fn after_sync_tick(self: &Arc<Self>, report: &kapi_sync_io::TickReport) {
        let Some(runner) = self.runner() else { return };
        if !report.baseline_pending && self.collectors_paused.swap(false, Ordering::SeqCst) {
            runner.start().await;
        }
        for source in &report.reconciled {
            runner.reload(source).await;
        }
    }

    /// Caller holds `lifecycle`.
    pub async fn unlock(self: &Arc<Self>, password: &str) -> Result<(), OpenFail> {
        let password = password.to_owned();
        self.open(move |vault| vault.unlock(&password)).await?;
        self.startup_device_unlock_allowed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Caller holds `lifecycle`. `device_unlock` is the injected keyring path (R7 wires the real one).
    pub async fn unlock_with_device(self: &Arc<Self>) -> Result<(), OpenFail> {
        let Some(unlock) = self.cfg.device_unlock.clone() else {
            return Err(OpenFail::Storage);
        };
        self.open(move |vault| unlock(vault)).await?;
        self.startup_device_unlock_allowed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    async fn open(
        self: &Arc<Self>,
        unlock: impl FnOnce(&Vault) -> kapi_store::Result<()> + Send + 'static,
    ) -> Result<(), OpenFail> {
        if !self.locked() {
            return Ok(());
        }
        let this = Arc::clone(self);
        let opened = tokio::task::spawn_blocking(move || this.open_storage(unlock)).await;
        match opened {
            Ok(Ok(())) => {}
            other => {
                self.lock(false).await;
                return Err(match other {
                    Ok(Err(kapi_store::Error::Unlock)) => OpenFail::Password,
                    Ok(Err(kapi_store::Error::KeyfileFormat)) => OpenFail::KeyfileFormat,
                    _ => OpenFail::Storage,
                });
            }
        }
        if self.start_runner().await.is_err() {
            self.lock(false).await;
            return Err(OpenFail::Storage);
        }
        Ok(())
    }

    /// Caller holds `lifecycle`. Runs to completion even if the caller is cancelled.
    pub async fn lock(self: &Arc<Self>, user_requested: bool) {
        if user_requested {
            self.startup_device_unlock_allowed
                .store(false, Ordering::SeqCst);
        }
        let this = Arc::clone(self);
        let _ = tokio::spawn(async move { this.close().await }).await;
    }

    async fn close(self: &Arc<Self>) {
        {
            // Unavailable before the runner is awaited; the DB stays open until it stops.
            let _guard = self.mutex.lock();
            self.closing.store(true, Ordering::SeqCst);
            self.bus.close("locked", Value::Null);
            self.sessions.clear();
            self.app_sessions.clear();
            self.local_codes.clear();
            self.grant_codes.clear();
        }
        let poll = lock(&self.poll_task).take();
        if let Some(poll) = poll {
            poll.abort();
            let _ = poll.await;
        }
        // Background media enrichment next: a round in flight finds the vault gone (the
        // `closing` flag is set) and writes nothing.
        let auto = lock(&self.auto_task).take();
        if let Some(auto) = auto {
            auto.abort();
            let _ = auto.await;
        }
        // The worker first: its tick finishes (bounded), then the vault may lock.
        let sync = lock(&self.sync_task).take();
        if let Some(task) = sync {
            task.stop.store(true, Ordering::SeqCst);
            task.wake.notify_one();
            let _ = task.handle.await;
        }
        self.collectors_paused.store(false, Ordering::SeqCst);
        let runner = lock(&self.runner).take();
        if let Some(runner) = runner {
            runner.stop().await;
        }
        *lock(&self.last_status) = None;
        let this = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || this.lock_storage()).await;
    }

    // ---- startup / shutdown (the reference lifespan) -------------------------------------------------

    /// Starts the identity file and the one-shot, revocable device unlock with bounded retries.
    pub async fn startup(self: &Arc<Self>, unlock_with_device: bool) {
        self.identity.start();
        if unlock_with_device && !self.try_device_unlock().await {
            let this = Arc::clone(self);
            if self.cfg.device_unlock_retries > 0 {
                *lock(&self.retry_task) = Some(tokio::spawn(async move {
                    for _ in 0..this.cfg.device_unlock_retries {
                        tokio::time::sleep(this.cfg.device_unlock_delay).await;
                        if this.try_device_unlock().await {
                            return;
                        }
                    }
                }));
            }
        }
    }

    /// `true` = done (unlocked, or a newer user decision revoked the authority).
    pub async fn try_device_unlock(self: &Arc<Self>) -> bool {
        let _lifecycle = self.lifecycle.lock().await;
        // Recheck after acquiring the lifecycle: an explicit lock/unlock decision wins (F03).
        if !self.startup_device_unlock_allowed.load(Ordering::SeqCst) || !self.locked() {
            return true;
        }
        match self.unlock_with_device().await {
            Ok(()) => true,
            Err(OpenFail::KeyfileFormat) => {
                // Retrying cannot help: the key file stays in the old format.
                eprintln!("kapi: kasa anahtar dosyası eski biçimde; bu sürüm açamıyor");
                true
            }
            Err(_) => false,
        }
    }

    pub async fn shutdown(self: &Arc<Self>) {
        self.identity.close();
        if let Some(task) = lock(&self.retry_task).take() {
            task.abort();
        }
        let _lifecycle = self.lifecycle.lock().await;
        self.lock(false).await;
    }
}

/// `json_text` of an SSE payload (sorted keys, compact, no ASCII escaping).
pub fn frame(kind: &str, payload: &Value) -> String {
    format!(
        "event: {kind}\ndata: {}\n\n",
        json_text(payload).unwrap_or_else(|_| "null".into())
    )
}

#[cfg(test)]
mod sync_slot_tests {
    use super::*;

    fn task(handle: JoinHandle<()>) -> SyncTask {
        SyncTask {
            handle,
            stop: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// S-11: a worker that panicked (or ended) must not keep the slot occupied, or
    /// `ensure_sync` would never start a replacement; a live worker stays.
    #[tokio::test]
    async fn s11_finished_or_panicked_worker_is_cleared_and_a_live_one_is_kept() {
        let mut slot = None;
        assert!(!AppState::clear_finished_sync(&mut slot));

        let panicked = tokio::spawn(async { panic!("synthetic worker panic") });
        while !panicked.is_finished() {
            tokio::task::yield_now().await;
        }
        slot = Some(task(panicked));
        assert!(!AppState::clear_finished_sync(&mut slot));
        assert!(slot.is_none(), "the dead handle is dropped");

        let ended = tokio::spawn(async {});
        while !ended.is_finished() {
            tokio::task::yield_now().await;
        }
        slot = Some(task(ended));
        assert!(!AppState::clear_finished_sync(&mut slot));
        assert!(slot.is_none());

        let live = tokio::spawn(std::future::pending::<()>());
        slot = Some(task(live));
        assert!(AppState::clear_finished_sync(&mut slot));
        assert!(slot.is_some(), "a running worker is left alone");
        slot.take().unwrap().handle.abort();
    }
}
