//! Process-local application ownership and the serialized lock/unlock lifecycle.
//!
//! `mutex` is the API-level serialization point (the reference's vault `RLock`): handlers hold it
//! for their whole synchronous operation and never across an `.await`. It is re-entrant
//! because ingest callbacks (`changed`) re-enter it from a handler thread. Lock order is
//! always `mutex` → vault/database locks; nothing takes `mutex` inside a database closure.
use crate::bus::EventBus;
use crate::discover_routes::DiscoverState;
use crate::export_routes::{ExportConfig, ExportState};
use crate::handlers::PublicState;
use crate::http::{Ctx, Fail};
use crate::identity::ServerIdentity;
use crate::media_auto::MediaState;
use crate::panel_grant::GrantState;
use crate::role::Role;
use crate::runner::{ImageBackend, MediaBackend, RunnerFactory, SourceHost};
use crate::scrobble::{ScrobbleConfig, ScrobbleState};
use crate::sessions::{csrf_ok, host_ok, lock, PanelAuthState, DEFAULT_HOSTS};
use crate::stream::PolicySends;
use crate::summary::SummaryConfig;
use crate::vault_session::{blocking, LifecycleGuard, VaultSession};
pub use crate::vault_session::{Live, UnlockGen};
use crate::webapp::WebAppState;
use kapi_model::{json_text, Utc, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::tokens::{TokenInfo, TokenStore};
use kapi_store::views::{View as StoreView, ViewStore};
use kapi_store::{queries, Database, Error as StoreError, Vault};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

pub type Clock = kapi_store::ingest::Clock;
pub type DeviceIdSource = Arc<dyn Fn() -> kapi_store::Result<String> + Send + Sync>;
pub type DeviceUnlock = Arc<dyn Fn(&Vault) -> kapi_store::Result<()> + Send + Sync>;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default for [`Config::max_connections`].
pub const DEFAULT_MAX_CONNECTIONS: usize = 256;

/// Everything configurable; nothing here reads the environment.
/// `url -> text to store` (`None`: refused).
pub type PushTargetValidator = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// HTTP host allowlist, reverse proxy trust, CORS and socket pacing settings.
#[derive(Clone, Debug)]
pub struct NetworkConfig {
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
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            allowed_hosts: DEFAULT_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
            trusted_proxies: BTreeSet::new(),
            trusted_proxy_nets: Vec::new(),
            public_cors_origins: BTreeSet::new(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            ping_interval: Duration::from_secs(15),
            status_interval: Duration::from_secs(5),
            identity_port: 8765,
        }
    }
}

/// Media enrichment, image proxy and discovery backends.
#[derive(Default)]
pub struct MediaConfig {
    pub backend: Option<Arc<dyn MediaBackend>>,
    /// Background media enrichment (`media_auto`); `None` (the default) runs no task. The
    /// server sets it; it also needs `backend`.
    pub auto: Option<crate::media_auto::AutoOptions>,
    /// 7.0.3 image proxy (`GET /v1/image/events/{id}`); `None` answers 404 after authorization.
    pub images: Option<Arc<dyn ImageBackend>>,
    /// 7.0.2 discovery (`/v1/discover/*`); `None` answers 409 `TMDB_NOT_CONFIGURED`.
    pub discovery: Option<Arc<dyn crate::discover_routes::DiscoveryBackend>>,
}

/// Sync worker pacing, HTTPS push receiver and pairing relay limits.
pub struct SyncConfig {
    /// Sync worker pacing (production keeps the §7 defaults; tests shrink it).
    pub worker: kapi_sync_io::WorkerConfig,
    /// 6.4 HTTPS push receiver admission limits (`POST /v1/sync/packets`, `/v1/sync/control`,
    /// `/v1/sync/keys`, `/v1/sync/heads`, `/v1/sync/read`, panel grants). The live receiver gate
    /// lives on [`AppState::sync_receiver`] and is constructed only when [`Config::role`] has
    /// [`Role::receives_push`] (server role); tests may customize the limits here.
    pub receiver_limits: kapi_sync_io::PushLimits,
    /// P7: validates and normalizes the HTTPS push target given to `PUT /v1/sync/push-target`
    /// (the server wires `kapi_server::sync_push::validate_target(_, false)`: HTTPS only,
    /// userinfo/query/fragment refused, metadata addresses blocked). `None` answers 409
    /// `SYNC_FAILED`: the route never accepts a URL nobody validated.
    pub push_target_validator: Option<PushTargetValidator>,
    /// K59: admission limits of the anonymous pairing relay (`/v1/sync/pair/*`, server role):
    /// per client address and server wide. Tighter than the packet receiver; tests shrink them.
    pub pair_limits: kapi_sync_io::PushLimits,
    /// Server role: the sync folder of the group founded by first-run setup. `None` uses
    /// `Role::default_sync_folder`.
    pub server_sync_folder: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            worker: kapi_sync_io::WorkerConfig::default(),
            receiver_limits: kapi_sync_io::PushLimits::default(),
            push_target_validator: None,
            pair_limits: kapi_sync_io::PushLimits {
                anon_rate: 2.0,
                anon_burst: 8.0,
                global_in_flight: 2,
                ..kapi_sync_io::PushLimits::default()
            },
            server_sync_folder: None,
        }
    }
}

/// First-run setup mode taken once at [`AppState::new`]; `None` disables `/v1/setup*`.
pub enum SetupMode {
    /// 6.9: server role's coded setup (`kapi serve --setup`, no key file yet). Taken into
    /// [`SetupState::code`] at construction.
    Code(crate::setup::SetupConfig),
    /// 7.4a: desktop first-run wizard (`kapi serve --setup-app`): kasasız ya da yarım kurulumlu
    /// masaüstü çekirdeği. Taken into [`SetupState::app`] at construction.
    App(crate::wizard::AppSetupConfig),
}

/// Persistent device identity, desktop host hooks and device-unlock settings.
pub struct DeviceConfig {
    /// 7.4a: what only the desktop machine knows (keyring, systemd, installed hints). `None`
    /// (server role, most tests): the device-key routes answer `404`. [`Config::set_role`]
    /// accepts it for the desktop role only.
    pub desktop_host: Option<Arc<dyn crate::device_key::DesktopHost>>,
    /// 7.4a (S10): upper bound of one keyring enrollment call (20 s).
    pub enroll_timeout: Duration,
    pub unlock: Option<DeviceUnlock>,
    /// Test seam: fixed device identities for migration 11 (production uses a random UUIDv4).
    pub id_source: Option<DeviceIdSource>,
    pub unlock_retries: u32,
    pub unlock_delay: Duration,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            desktop_host: None,
            enroll_timeout: crate::device_key::ENROLL_TIMEOUT,
            unlock: None,
            id_source: None,
            unlock_retries: 6,
            unlock_delay: Duration::from_secs(10),
        }
    }
}

pub struct Config {
    pub data_dir: PathBuf,
    pub clock: Clock,
    pub runtime_dir: Option<PathBuf>,
    /// Directory holding `index.html` and `assets/`, served from disk; `None` serves the panel
    /// embedded at build time (see `panel.rs`).
    pub panel_dir: Option<PathBuf>,
    pub runner_factory: Option<RunnerFactory>,
    /// 7.5a: the signed update check (`GET|PUT /v1/update`). `None` (most tests): `404`.
    pub update: Option<Arc<dyn crate::update_routes::UpdateHost>>,
    pub network: NetworkConfig,
    pub media: MediaConfig,
    pub sync: SyncConfig,
    pub setup: Option<SetupMode>,
    pub device: DeviceConfig,
    pub summary: SummaryConfig,
    pub scrobble: ScrobbleConfig,
    pub export: ExportConfig,
    /// The process role (`kapi serve --role server`), reported as `instance_role` by
    /// `GET /v1/panel/session` and `GET /v1/sync/status`. Default = desktop; set it with
    /// [`Config::set_role`], read it with [`Config::role`].
    role: Role,
}

impl Config {
    /// `"server"` or `"desktop"`: non-secret, already implied by how the instance is deployed.
    pub fn instance_role(&self) -> &'static str {
        self.role.as_str()
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// Enforces every role-dependent field invariant on this configuration.
    ///
    /// Called by both [`Config::set_role`] and [`AppState::new`], so mutating fields out of
    /// order (or skipping `set_role`) still produces a role-consistent [`AppState`]:
    /// * desktop-only hooks (`device.desktop_host`, `device.unlock`, `SetupMode::App`) are dropped
    ///   on the server role;
    /// * server-only setup (`SetupMode::Code`) is dropped on the desktop role;
    /// * `sync.worker.serve_packets` always matches [`Role::serves_packets`].
    pub fn apply_role_invariants(&mut self) {
        if !self.role.has_desktop_host() {
            self.device.desktop_host = None;
        }
        if !self.role.unlocks_with_device() {
            self.device.unlock = None;
        }
        match &self.setup {
            Some(SetupMode::Code(_)) if !self.role.allows_setup_code() => self.setup = None,
            Some(SetupMode::App(_)) if !self.role.allows_setup_app() => self.setup = None,
            _ => {}
        }
        self.sync.worker.serve_packets = self.role.serves_packets();
    }

    /// The one place the role is chosen.
    pub fn set_role(
        &mut self,
        role: Role,
        desktop_host: Option<Arc<dyn crate::device_key::DesktopHost>>,
    ) {
        self.role = role;
        self.device.desktop_host = desktop_host;
        self.apply_role_invariants();
    }

    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            clock: Arc::new(Utc::now),
            runtime_dir: None,
            panel_dir: None,
            runner_factory: None,
            update: None,
            network: NetworkConfig::default(),
            media: MediaConfig::default(),
            sync: SyncConfig::default(),
            setup: None,
            device: DeviceConfig::default(),
            summary: SummaryConfig::default(),
            scrobble: ScrobbleConfig::default(),
            export: ExportConfig::default(),
            role: Role::Desktop,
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
            Self::KeyfileFormat => Some(Fail::coded_text(
                409,
                crate::codes::VAULT_KEYFILE_OLD,
                "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
            )),
            Self::Storage => Some(Fail::coded_text(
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

/// Per-client cap of concurrent body reads on routes that are read before authentication, so
/// one client cannot hold the whole `--max-connections` pool with stalled uploads.
///
/// Cheap to clone (shared inner state).
#[derive(Clone, Default)]
pub struct BodyReads(Arc<Mutex<HashMap<String, u32>>>);
/// Concurrent unauthenticated body reads one client address may have.
pub const MAX_BODY_READS_PER_CLIENT: u32 = 4;
/// Releases one body-read slot when dropped.
pub struct BodyReadSlot(Arc<Mutex<HashMap<String, u32>>>, String);
impl BodyReads {
    pub fn acquire(&self, client: &str) -> Option<BodyReadSlot> {
        let mut map = self.0.lock().ok()?;
        let count = map.entry(client.to_owned()).or_insert(0);
        if *count >= MAX_BODY_READS_PER_CLIENT {
            return None;
        }
        *count += 1;
        Some(BodyReadSlot(Arc::clone(&self.0), client.to_owned()))
    }
}
impl Drop for BodyReadSlot {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0.lock() {
            if let Some(count) = map.get_mut(&self.1) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.1);
                }
            }
        }
    }
}

/// First-run setup gates and completion signal (`--setup` / `--setup-app`).
pub struct SetupState {
    /// 6.9: `Some` only while the first-run setup is pending; removed for good on success.
    pub code: Mutex<Option<crate::setup::SetupGate>>,
    /// 7.4a: `Some` while the desktop wizard is unfinished; removed for good by `finish`.
    pub app: Mutex<Option<crate::wizard::AppSetup>>,
    /// 7.4a: notified once when `POST /v1/setup/finish` succeeded; the server then exits.
    pub done: tokio::sync::Notify,
}

pub struct AppState {
    pub cfg: Config,
    pub vault: Arc<Vault>,
    session: VaultSession,
    pub bus: EventBus,
    pub panel: PanelAuthState,
    pub webapp: WebAppState,
    pub grants: GrantState,
    pub policy_sends: PolicySends,
    pub scrobble: ScrobbleState,
    pub discover: DiscoverState,
    /// 7.6 (K31 cache mode): serialisation and back-off of the reads this computer sends to
    /// its VDS.
    pub vds_reads: crate::vds_read::Reader,
    /// K59 anonymous pairing relay admission gate.
    pub pair_gate: kapi_sync_io::PushGate,
    /// 6.4 HTTPS push receiver admission gate; `Some` iff `cfg.role().receives_push()`.
    pub sync_receiver: Option<kapi_sync_io::PushGate>,
    pub identity: ServerIdentity,
    pub public: PublicState,
    pub media: MediaState,
    /// Concurrent request-body reads of not-yet-authenticated routes, per client address.
    pub body_reads: BodyReads,
    pub summary_worker: crate::sessions::Admission,
    pub export: ExportState,
    pub streams: Mutex<HashMap<String, usize>>,
    pub startup_device_unlock_allowed: AtomicBool,
    pub setup: SetupState,
    runner: Mutex<Option<Arc<dyn SourceHost>>>,
    last_status: Mutex<Option<Value>>,
    poll_task: Mutex<Option<JoinHandle<()>>>,
    auto_task: Mutex<Option<JoinHandle<()>>>,
    retry_task: Mutex<Option<JoinHandle<()>>>,
    sync_task: Mutex<Option<SyncTask>>,
    collectors_paused: AtomicBool,
    pub test_attempts: Mutex<HashMap<String, f64>>,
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
        cfg.apply_role_invariants();
        let sync_receiver = cfg
            .role
            .receives_push()
            .then(|| kapi_sync_io::PushGate::new(cfg.sync.receiver_limits));
        let (setup_code, setup_app) = match cfg.setup.take() {
            Some(SetupMode::Code(c)) => (Some(crate::setup::SetupGate::new(c)), None),
            Some(SetupMode::App(a)) => (None, Some(crate::wizard::AppSetup::new(a))),
            None => (None, None),
        };
        let scrobble = ScrobbleState::new(&cfg.scrobble);
        let export = ExportState::new(&cfg.export);
        let pair_gate = kapi_sync_io::PushGate::new(cfg.sync.pair_limits);
        Arc::new_cyclic(|me| {
            let bus = EventBus::new();
            let removal_bus = bus.clone();
            Self {
                panel: PanelAuthState::new(
                    cfg.clock.clone(),
                    Box::new(move |principal| removal_bus.close_principal(principal)),
                ),
                webapp: WebAppState::new(cfg.clock.clone()),
                grants: GrantState::new(cfg.clock.clone()),
                identity: ServerIdentity::new(cfg.network.identity_port, cfg.runtime_dir.clone()),
                cfg,
                vault,
                session: VaultSession::new(),
                bus,
                policy_sends: PolicySends::default(),
                scrobble,
                discover: DiscoverState::default(),
                vds_reads: Default::default(),
                pair_gate,
                sync_receiver,
                public: PublicState::new(),
                media: MediaState::new(),
                body_reads: BodyReads::default(),
                summary_worker: crate::summary::worker_gate(),
                export,
                streams: Mutex::new(HashMap::new()),
                startup_device_unlock_allowed: AtomicBool::new(true),
                setup: SetupState {
                    code: Mutex::new(setup_code),
                    app: Mutex::new(setup_app),
                    done: tokio::sync::Notify::new(),
                },
                runner: Mutex::new(None),
                last_status: Mutex::new(None),
                poll_task: Mutex::new(None),
                auto_task: Mutex::new(None),
                retry_task: Mutex::new(None),
                sync_task: Mutex::new(None),
                collectors_paused: AtomicBool::new(false),
                test_attempts: Mutex::new(HashMap::new()),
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

    /// Runs `work` under the API serialization mutex.
    pub fn with_state<T>(&self, work: impl FnOnce() -> T) -> T {
        self.session.with_mutex(work)
    }

    /// Tries to run `work` under the API serialization mutex without blocking.
    pub fn try_with_state<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        self.session.try_with_mutex(work)
    }

    /// Runs `work` under the API serialization mutex when the vault is unlocked (`503` if locked).
    pub fn with_live<T>(
        &self,
        work: impl FnOnce(&Arc<Live>) -> Result<T, Fail>,
    ) -> Result<T, Fail> {
        self.session.with_mutex(|| {
            let live = self.require_unlocked()?;
            work(&live)
        })
    }

    /// Acquires the serialized lifecycle lock and returns a [`LifecycleGuard`] that permits
    /// `unlock`, `unlock_with_device`, and `lock`.
    pub async fn lifecycle(self: &Arc<Self>) -> LifecycleGuard<'_> {
        let guard = self.session.lock_lifecycle().await;
        LifecycleGuard::new(self, guard)
    }

    pub fn live(&self) -> Option<Arc<Live>> {
        self.session.live(&self.vault)
    }

    /// First-run setup stage across both roles (single source of truth, see [`crate::first_run`]).
    pub fn first_run(&self) -> crate::first_run::Stage {
        let code = lock(&self.setup.code).is_some();
        if code {
            return crate::first_run::Stage::ServerCode;
        }
        let app_keys = lock(&self.setup.app).as_ref().map(|app| app.keys);
        crate::first_run::Stage::resolve(false, app_keys, || self.locked())
    }

    /// 6.9: the first-run setup is pending (no vault yet).
    pub fn setup_active(&self) -> bool {
        self.first_run().is_server_code()
    }

    /// 7.4a: where the desktop wizard stands (`None` once it is finished or never was).
    pub fn app_setup_phase(&self) -> Option<crate::wizard::Phase> {
        self.first_run().app_phase()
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
        if host_ok(&ctx.header_all("host"), &self.cfg.network.allowed_hosts) {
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
            if let Some(session) = self.panel.sessions.get(cookie.as_deref(), true) {
                self.check_csrf(ctx, &session)?;
                // K36: `dispatch::grant_gate` already blocked PasswordOnly routes for grant
                // sessions before the handler ran; here we only verify the grant is still alive.
                if let Some(grant) = &session.grant {
                    if !crate::panel_grant::session_alive(self, &live, grant) {
                        self.panel.sessions.remove(cookie.as_deref());
                        return Err(Fail::unauthorized());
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
        self.with_state(|| {
            let Some(live) = self.live() else {
                return false;
            };
            match identity.strip_prefix("panel:") {
                Some(session) => self.panel.sessions.contains(session),
                None => self.tokens(&live).allows_read(identity).unwrap_or(false),
            }
        })
    }

    /// The reference `policy_valid`: re-read under the mutex, immediately before any send.
    pub fn policy_valid(
        &self,
        identity: &str,
        gen: UnlockGen,
        revision: u64,
        view: &StoreView,
    ) -> bool {
        self.with_state(|| {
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
                && live.gen == gen
                && live.ingest.privacy_revision() == revision
                && current_view == view.id
                && self
                    .views(&live)
                    .resolve(&current_view)
                    .is_ok_and(|resolved| &resolved == view)
        })
    }

    // ---- change notifications --------------------------------------------------------------

    /// Ingest invokes this after COMMIT. The mutex protects the reread against lock and other
    /// writers; nothing here awaits.
    fn changed(&self, gen: UnlockGen, db: &Arc<Database>, kind: &str, identifiers: &[Value]) {
        self.with_state(|| {
            let Some(live) = self.live() else { return };
            if live.gen != gen {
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
                        if !seen.insert((
                            hour.to_owned(),
                            kind_name.to_owned(),
                            name_key.to_owned(),
                        )) {
                            continue;
                        }
                        if let Ok(Some(row)) =
                            queries::usage_hour_row(db, hour, kind_name, name_key)
                        {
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
        });
    }

    // ---- status ----------------------------------------------------------------------------

    pub fn status(&self) -> Result<Value, Fail> {
        self.with_live(|live| {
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
            let sources = self
                .runner()
                .map_or_else(|| json!({}), |r| crate::sources_routes::sources_status(self, &*r));
            Ok(json!({
                "kapi": {"locked": false, "paused": paused, "paused_until": until, "version": VERSION},
                "sources": sources,
            }))
        })
    }

    pub fn publish_status(&self) -> Result<Value, Fail> {
        self.with_state(|| {
            let status = self.status()?;
            let mut last = lock(&self.last_status);
            if last.as_ref() != Some(&status) {
                *last = Some(status.clone());
                self.bus.publish("status", status.clone());
            }
            Ok(status)
        })
    }

    pub fn pause(&self, minutes: Option<i64>) -> Result<(), Fail> {
        self.with_live(|live| {
            let had_now = queries::has_now_state(&live.db).map_err(dbf)?;
            live.ingest.pause(minutes).map_err(|error| match error {
                StoreError::Value(_) => Fail::field_invalid(),
                other => dbf(other),
            })?;
            if !had_now {
                self.changed(live.gen, &live.db, "now", &[json!("pause")]);
            }
            self.publish_status()?;
            Ok(())
        })
    }

    // ---- lifecycle -------------------------------------------------------------------------

    fn install(&self, db: Arc<Database>) -> kapi_store::Result<()> {
        let gen = self.session.next_generation();
        let weak = self.me.clone();
        let callback_db = Arc::clone(&db);
        let ingest = Ingest::with_clock(Arc::clone(&db), self.cfg.clock.clone()).on_change(
            Arc::new(move |kind, ids| {
                if let Some(state) = weak.upgrade() {
                    state.changed(gen, &callback_db, kind, ids);
                }
            }),
        );
        let summaries: Arc<dyn crate::runner::SummaryBackend> = match &self.cfg.summary.backend {
            Some(backend) => Arc::clone(backend),
            None => Arc::new(crate::summary::StoreSummaries::new(
                Arc::clone(&db),
                self.cfg.summary.limits,
                self.cfg
                    .summary
                    .clock
                    .clone()
                    .unwrap_or_else(kapi_store::summary_jobs::monotonic_clock),
            )?),
        };
        let live = Arc::new(Live {
            gen,
            db,
            ingest: Arc::new(ingest),
            summaries,
        });
        self.session.install_live(Arc::clone(&live));
        // A `playing_now` of the scrobble intake is short-lived and never survives a lock
        // or restart (its expiry timer is process-local).
        let _ = live.ingest.clear_now_if_source("listening", "scrobble");
        Ok(())
    }

    fn open_storage(
        &self,
        unlock: impl FnOnce(&Vault) -> kapi_store::Result<()>,
    ) -> kapi_store::Result<()> {
        self.with_state(|| {
            if !self.locked() {
                return Ok(());
            }
            let opened = (|| {
                unlock(&self.vault)?;
                let path = self.cfg.data_dir.join("kapi.db");
                let db = match &self.cfg.device.id_source {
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
        })
    }

    /// Clears all in-memory panel/webapp sessions and one-time grant codes.
    pub(crate) fn forget_all_sessions(&self) {
        self.panel.sessions.clear();
        self.webapp.clear();
        self.grants.codes.clear();
    }

    fn lock_storage(&self) {
        self.with_state(|| {
            self.forget_all_sessions();
            // Generators and partial groups have no authorization after the lock.
            if let Some(live) = self.session.take_live() {
                live.summaries.close();
            }
            self.vault.lock();
            self.session.set_closing(false);
        });
    }

    async fn start_runner(self: &Arc<Self>) -> Result<(), ()> {
        let Some(live) = self.session.current_live() else {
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
            let paused = blocking(move || {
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
        let status = blocking(move || this.status()).await.map_err(|_| ())?;
        *lock(&self.last_status) = status.ok();
        let this = Arc::clone(self);
        let interval = self.cfg.network.status_interval;
        *lock(&self.poll_task) = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let worker = Arc::clone(&this);
                // Runner failures must never kill polling or leak their text.
                let _ = blocking(move || worker.publish_status()).await;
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
        let gen = live.gen;
        let db = Arc::clone(&live.db);
        let enabled = blocking(move || {
            db.read(kapi_store::sync_outbox::is_enabled)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if !enabled {
            return;
        }
        let mut slot = lock(&self.sync_task);
        if Self::clear_finished_sync(&mut slot) || self.live().is_none_or(|now| now.gen != gen) {
            return;
        }
        let worker = kapi_sync_io::SyncWorker::new(
            Arc::clone(&live.db),
            Arc::new(SyncClock(self.cfg.clock.clone())),
            self.cfg.sync.worker.clone(),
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
            let probe = blocking(move || {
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
            let tick_out = blocking(move || {
                let report = worker.tick();
                (worker, report)
            })
            .await;
            let Ok((back, report)) = tick_out else { return };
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

    /// Only callable via [`LifecycleGuard::unlock`].
    pub(crate) async fn unlock_under_lifecycle(
        self: &Arc<Self>,
        password: &str,
    ) -> Result<(), OpenFail> {
        let password = password.to_owned();
        self.open(move |vault| vault.unlock(&password)).await?;
        self.startup_device_unlock_allowed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Only callable via [`LifecycleGuard::unlock_with_device`].
    /// `device_unlock` is the injected keyring path (R7 wires the real one).
    pub(crate) async fn unlock_with_device_under_lifecycle(
        self: &Arc<Self>,
    ) -> Result<(), OpenFail> {
        let Some(unlock) = self.cfg.device.unlock.clone() else {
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
        let opened = blocking(move || this.open_storage(unlock)).await;
        match opened {
            Ok(Ok(())) => {}
            other => {
                self.lock_under_lifecycle(false).await;
                return Err(match other {
                    Ok(Err(kapi_store::Error::Unlock)) => OpenFail::Password,
                    Ok(Err(kapi_store::Error::KeyfileFormat)) => OpenFail::KeyfileFormat,
                    _ => OpenFail::Storage,
                });
            }
        }
        if self.start_runner().await.is_err() {
            self.lock_under_lifecycle(false).await;
            return Err(OpenFail::Storage);
        }
        Ok(())
    }

    /// Only callable via [`LifecycleGuard::lock`]. Runs to completion even if the caller is
    /// cancelled.
    pub(crate) async fn lock_under_lifecycle(self: &Arc<Self>, user_requested: bool) {
        if user_requested {
            self.startup_device_unlock_allowed
                .store(false, Ordering::SeqCst);
        }
        let this = Arc::clone(self);
        let _ = tokio::spawn(async move { this.close().await }).await;
    }

    async fn close(self: &Arc<Self>) {
        self.with_state(|| {
            // Unavailable before the runner is awaited; the DB stays open until it stops.
            self.session.set_closing(true);
            self.bus.close("locked", Value::Null);
            self.forget_all_sessions();
        });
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
        let _ = blocking(move || this.lock_storage()).await;
    }

    // ---- startup / shutdown (the reference lifespan) -------------------------------------------------

    /// Starts the identity file and the one-shot, revocable device unlock with bounded retries.
    pub async fn startup(self: &Arc<Self>, unlock_with_device: bool) {
        self.identity.start();
        if unlock_with_device && !self.try_device_unlock().await {
            let this = Arc::clone(self);
            if self.cfg.device.unlock_retries > 0 {
                *lock(&self.retry_task) = Some(tokio::spawn(async move {
                    for _ in 0..this.cfg.device.unlock_retries {
                        tokio::time::sleep(this.cfg.device.unlock_delay).await;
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
        let lc = self.lifecycle().await;
        // Recheck after acquiring the lifecycle: an explicit lock/unlock decision wins (F03).
        if !self.startup_device_unlock_allowed.load(Ordering::SeqCst) || !self.locked() {
            return true;
        }
        match lc.unlock_with_device().await {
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
        let lc = self.lifecycle().await;
        lc.lock(false).await;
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

    #[test]
    fn default_config_and_limiter_constants_stay_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::pending(dir.path()).unwrap();
        let cfg = Config::new(dir.path());

        assert_eq!(cfg.network.max_connections, DEFAULT_MAX_CONNECTIONS);
        assert_eq!(cfg.network.max_connections, 256);
        assert_eq!(cfg.network.ping_interval, Duration::from_secs(15));
        assert_eq!(cfg.network.status_interval, Duration::from_secs(5));
        assert_eq!(cfg.network.identity_port, 8765);
        assert_eq!(cfg.device.unlock_retries, 6);
        assert_eq!(cfg.device.unlock_delay, Duration::from_secs(10));
        assert_eq!(cfg.device.enroll_timeout, Duration::from_secs(20));
        assert_eq!(cfg.scrobble.burst, 30.0);
        assert_eq!(cfg.scrobble.rate, 2.0);
        assert_eq!(cfg.scrobble.now_ttl, None);
        assert_eq!(cfg.export.burst, 5.0);
        assert_eq!(cfg.export.rate, 5.0 / 60.0);
        assert_eq!(cfg.sync.pair_limits.anon_rate, 2.0);
        assert_eq!(cfg.sync.pair_limits.anon_burst, 8.0);
        assert_eq!(cfg.sync.pair_limits.global_in_flight, 2);
        let receiver_defaults = kapi_sync_io::PushLimits::default();
        assert_eq!(
            cfg.sync.receiver_limits.anon_rate,
            receiver_defaults.anon_rate
        );
        assert_eq!(
            cfg.sync.receiver_limits.anon_burst,
            receiver_defaults.anon_burst
        );
        assert_eq!(
            cfg.sync.receiver_limits.global_in_flight,
            receiver_defaults.global_in_flight
        );

        let state = AppState::new(vault, cfg);
        assert_eq!(state.panel.limiter.limits(), (5, 200, 900.0));
        assert_eq!(state.grants.limiter.limits(), (5, 20, 900.0));
        assert_eq!(state.scrobble.limiter.limits(), (5, 20, 900.0));
        assert_eq!(state.webapp.login_gate.limits(), (32.0, 4.0, 4));
        assert_eq!(state.grants.gate.limits(), (16.0, 2.0, 4));
        assert_eq!(state.public.timeline.limits(), (4.0, 1.0, 1));
        assert_eq!(state.public.usage.limits(), (4.0, 1.0, 1));
        assert_eq!(state.media.jobs.limits(), (4.0, 1.0, 1));
        assert_eq!(state.media.reads.limits(), (32.0, 8.0, 4));
        assert_eq!(state.media.reads_public.limits(), (32.0, 8.0, 4));
        assert_eq!(state.summary_worker.limits(), (1.0e9, 0.0, 1));
        assert_eq!(state.scrobble.gate.limits(), (30.0, 2.0, 4));
        assert_eq!(state.export.active.limits(), (1.0e9, 0.0, 1));
        assert_eq!(state.export.budget.limits(), (5.0, 5.0 / 60.0, usize::MAX));
    }
}
