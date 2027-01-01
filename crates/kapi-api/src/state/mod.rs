//! Process-local application ownership and the serialized lock/unlock lifecycle.
//!
//! `mutex` is the API-level serialization point (the reference's vault `RLock`): handlers hold it
//! for their whole synchronous operation and never across an `.await`. It is re-entrant
//! because ingest callbacks (`changed`) re-enter it from a handler thread. Lock order is
//! always `mutex` → vault/database locks; nothing takes `mutex` inside a database closure.
mod auth;
mod lifecycle;
mod notify;

pub use lifecycle::OpenFail;
pub use notify::frame;

use crate::bus::EventBus;
use crate::discover_routes::DiscoverState;
use crate::export_routes::{ExportConfig, ExportState};
use crate::game_scrobble::{GameScrobbleConfig, GameScrobbleState};
use crate::handlers::PublicState;
use crate::http::{Ctx, Fail};
use crate::identity::ServerIdentity;
use crate::ingest_routes::{IngestConfig, IngestState};
use crate::media_auto::MediaState;
use crate::panel_grant::GrantState;
use crate::role::Role;
use crate::runner::{ImageBackend, MediaBackend, RunnerFactory, SourceHost};
use crate::scrobble::{ScrobbleConfig, ScrobbleState};
use crate::sessions::{lock, PanelAuthState, DEFAULT_HOSTS};
use crate::stream::PolicySends;
use crate::summary::SummaryConfig;
use crate::sync_runtime::SyncSupervisor;
use crate::vault_session::{LifecycleGuard, VaultSession};
pub use crate::vault_session::{Live, UnlockGen};
use crate::webapp::WebAppState;
pub use crate::webhook_worker::{WebhookCancellations, WebhookTransport};
use kapi_model::{Utc, Zone};
use kapi_store::tokens::TokenStore;
use kapi_store::views::ViewStore;
use kapi_store::{Error as StoreError, Vault};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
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
    pub game_scrobble: GameScrobbleConfig,
    pub ingest_api: IngestConfig,
    pub export: ExportConfig,
    /// Opt-in background HTTP webhook delivery transport (`WebhookTransport::Disabled` in tests
    /// unless explicitly configured so no outbound worker task is spawned by default).
    pub webhook_transport: WebhookTransport,
    /// Pacing and backoff options for the background webhook delivery worker.
    pub webhook_options: crate::webhook_worker::WebhookDeliveryOptions,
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
            game_scrobble: GameScrobbleConfig::default(),
            ingest_api: IngestConfig::default(),
            export: ExportConfig::default(),
            webhook_transport: WebhookTransport::Disabled,
            webhook_options: crate::webhook_worker::WebhookDeliveryOptions::default(),
            role: Role::Desktop,
        }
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
    pub game_scrobble: GameScrobbleState,
    pub ingest_api: IngestState,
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
    webhook_task: Mutex<Option<JoinHandle<()>>>,
    pub webhook_cancellations: WebhookCancellations,
    retry_task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) sync: SyncSupervisor,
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
        let game_scrobble = GameScrobbleState::new(&cfg.game_scrobble);
        let ingest_api = IngestState::new(&cfg.ingest_api);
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
                game_scrobble,
                ingest_api,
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
                webhook_task: Mutex::new(None),
                webhook_cancellations: WebhookCancellations::default(),
                retry_task: Mutex::new(None),
                sync: SyncSupervisor::new(),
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

    /// Current runtime status of the outbound webhook HTTP transport (`KAPI-312`).
    pub fn webhook_transport_status(&self) -> &'static str {
        self.cfg.webhook_transport.as_str()
    }

    /// Enable or disable a webhook under the API serialization mutex, cancelling any in-flight
    /// delivery immediately when disabling (`KAPI-304`).
    pub fn set_webhook_enabled(&self, id: &str, enabled: bool) -> kapi_store::Result<bool> {
        self.with_state(|| {
            let Some(live) = self.live() else {
                return Err(StoreError::Locked);
            };
            let updated = kapi_store::webhooks::set_webhook_enabled(&live.db, id, enabled)?;
            if updated && !enabled {
                self.webhook_cancellations.cancel(id);
            }
            Ok(updated)
        })
    }

    /// Delete a webhook under the API serialization mutex, cancelling any in-flight delivery
    /// immediately (`KAPI-304`).
    pub fn delete_webhook(&self, id: &str) -> kapi_store::Result<bool> {
        self.with_state(|| {
            let Some(live) = self.live() else {
                return Err(StoreError::Locked);
            };
            let deleted = kapi_store::webhooks::delete_webhook(&live.db, id)?;
            if deleted {
                self.webhook_cancellations.cancel(id);
            }
            Ok(deleted)
        })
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
}
