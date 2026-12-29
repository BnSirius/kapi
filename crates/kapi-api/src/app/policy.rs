//! Route identifiers and declarative boundary/dispatch policy types.
use crate::first_run::StageGate;
use crate::game_scrobble;
use crate::grant_scope::Class as Grant;
use crate::ingest_routes;
use crate::scrobble;

#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Identity,
    Health,
    Unlock,
    Lock,
    Status,
    Stream,
    Pause,
    Resume,
    ListSources,
    SourcesHealth,
    GetSource,
    PutSource,
    DeleteSourceData,
    TestSource,
    TraktStatus,
    TraktStart,
    TraktDisconnect,
    Now,
    PublicNow,
    Timeline,
    PublicTimeline,
    PanelIndex,
    PanelIndexSlash,
    PanelAsset,
    PanelLogin,
    PanelLogout,
    PanelSession,
    // K36 one-click panel login (VDS side), and its desktop-core counterpart
    PanelGrantEnroll,
    PanelGrantList,
    PanelGrantRevoke,
    PanelGrantLogin,
    PanelGrantRelease,
    PanelGrantRedeem,
    VdsPanelGrantPost,
    VdsPanelGrantDelete,
    VdsPanelLogin,
    AppServe,
    AppServeSlash,
    AppServePath,
    AppLogin,
    SetupLogin,
    LocalLogin,
    LocalLoginRedeem,
    AppLogout,
    AppSession,
    ListTokens,
    CreateToken,
    DeleteToken,
    ListRules,
    AddRule,
    DeleteRule,
    Usage,
    PublicUsage,
    Overview,
    GetDevice,
    PutDevice,
    SettingsGet,
    SettingsPut,
    Export,
    Handoff,
    Release,
    Claim,
    ListViews,
    CreateView,
    GetView,
    UpdateView,
    DeleteView,
    AddViewRule,
    RemoveViewRule,
    MediaConfigGet,
    MediaConfigPut,
    MediaTokenDelete,
    MediaTmdbTest,
    MediaIgdbDelete,
    MediaIgdbTest,
    MediaEnrich,
    PublicMediaMeta,
    MediaMeta,
    MediaEventDetail,
    MediaItemDetail,
    MediaItemChildren,
    MediaItemHistory,
    Search,
    PublicMediaImage,
    MediaImage,
    ImageProxy,
    DiscoverImage,
    Summary,
    SummaryJob,
    SummaryCancel,
    StatsSummary,
    StatsDetail,
    StatsSeries,
    StatsTop,
    Wrapped,
    WrappedMonthlyTop,
    WrappedDayParts,
    WrappedBusiestDays,
    WrappedGenres,
    DiscoverContinue,
    DiscoverCalendar,
    DiscoverRecommendations,
    DiscoverSimilar,
    DiscoverFollows,
    FollowPut,
    FollowDelete,
    ReviewsList,
    ReviewGet,
    ReviewPut,
    ReviewDelete,
    PublicReviews,
    ReviewsPage,
    ReviewsPageSlash,
    ReviewsJs,
    ReviewsCss,
    Title,
    Productivity,
    Worklog,
    SyncStatus,
    SyncEnable,
    SyncResume,
    SyncDisable,
    SyncFolder,
    SyncInvite,
    SyncRequest,
    SyncApprove,
    SyncReject,
    SyncFinalize,
    SyncJoin,
    SyncJoinCancel,
    SyncJoinConfirm,
    SyncJoinFinish,
    // K59 automatic pairing: the joiner's poll, the VDS's anonymous relay, the panel wizard memory
    SyncJoinStep,
    PairRequest,
    PairStatus,
    PairConfirm,
    OnboardingGet,
    OnboardingPut,
    SyncRevoke,
    SyncLeave,
    SyncLeaveApprove,
    SyncPushTargetPut,
    SyncPushTargetDelete,
    SyncCapsule,
    SyncCapsuleInstall,
    SyncGrantAw,
    SyncPushPacket,
    SyncPushControl,
    SyncPullHeads,
    SyncPullControl,
    SyncPullKeys,
    SyncPullBundleIndex,
    SyncPullBundleFromIndex,
    SyncPullBundleFrom,
    SyncPullBundle,
    SyncPushCapsule,
    AccountPassword,
    AccountRecovery,
    SetupStatus,
    SetupCreate,
    SetupResume,
    SetupEnvironment,
    SetupDeviceKey,
    SetupWizardGet,
    SetupWizardPut,
    SetupFinish,
    DeviceKeyGet,
    DeviceKeyPost,
    UpdateGet,
    UpdatePut,
    UpdateCheck,
    VdsGet,
    VdsReadModeGet,
    VdsReadModePut,
    VdsCopyDelete,
    SyncRead,
    ScrobbleSubmit,
    ScrobbleValidate,
    ScrobbleListens,
    ScrobblePlayingNow,
    GameScrobbleSubmit,
    GameScrobbleValidate,
    IngestEvent,
    IngestBatch,
    IngestNow,
    ChangesList,
    WebhooksList,
    WebhooksCreate,
    WebhooksDelete,
    SystemHealth,
    SystemStorage,
    SystemJobs,
    SystemMetrics,
    BackupsList,
    BackupsCreate,
    BackupsVerify,
}

impl Route {
    /// Total number of `Route` variants (`BackupsVerify` is kept last; the compile-time
    /// `TABLE` check and exhaustive `dispatch` match prevent omitting a variant).
    pub(crate) const COUNT: usize = Self::BackupsVerify as usize + 1;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Read,
    Admin,
    Control,
    ReadOrControl,
    AdminOrControl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppAccess {
    /// Refused to all `/app` cookie sessions.
    None,
    /// Allowed for view-bound `/app` sessions and passwordless local `/app` sessions.
    Read,
    /// Allowed only for passwordless local `/app` sessions (with CSRF on writes).
    LocalOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Auth {
    /// Anonymous endpoint (pages, assets, health, identity, login/session/redeem, pairing relay,
    /// body-signed push/capsule).
    Anon,
    /// `/public/*`: anonymous read bound to the built-in `public` view (`404` when disabled/locked).
    Public,
    /// Idempotent logout: CSRF if a cookie session is live (`admin` if `Authorization` on panel).
    Logout,
    /// First-run setup entry (`GET|POST /v1/setup`): code-in-body on `ServerCode`, setup session on
    /// `AppWizard` `POST`.
    SetupEntry,
    /// Desktop first-run wizard endpoint (`SetupSession` cookie + loopback + CSRF on non-GET).
    SetupSession,
    /// Loopback-only local control credential (`Bearer kapi_local_...`).
    LocalControl,
    /// Paired device `X-Kapi-Auth` Ed25519 signature (pull, read-through, K36 grant ops).
    DeviceSignature,
    /// ListenBrainz `Authorization: Token|Bearer <kapi token>`.
    ListenBrainz { require_scrobble_write: bool },
    /// Game scrobble intake `Authorization: Bearer|Token <kapi token>` (`game_scrobble.write`).
    GameScrobble,
    /// Generic ingest intake `Authorization: Bearer|Token <kapi token>` (isolated `ingest:<name>`).
    Ingest,
    /// Owner password panel cookie session only (bearer tokens, grant/app sessions refused).
    PasswordSessionOnly,
    /// Standard `AppState::authorize` route (Bearer / panel cookie w/ CSRF / app session w/ CSRF).
    Authorized {
        scope: Scope,
        owner_view: bool,
        app: AppAccess,
        setup_session: bool,
    },
}

pub(super) const ANON: Auth = Auth::Anon;
pub(super) const PUBLIC: Auth = Auth::Public;
pub(super) const LOGOUT: Auth = Auth::Logout;
pub(super) const SETUP_ENTRY: Auth = Auth::SetupEntry;
pub(super) const SETUP_SESSION: Auth = Auth::SetupSession;
pub(super) const LOCAL_CTRL: Auth = Auth::LocalControl;
pub(super) const DEVICE: Auth = Auth::DeviceSignature;
pub(super) const PW_SESSION: Auth = Auth::PasswordSessionOnly;
pub(super) const LB_WRITE: Auth = Auth::ListenBrainz {
    require_scrobble_write: true,
};
pub(super) const LB_READ: Auth = Auth::ListenBrainz {
    require_scrobble_write: false,
};
pub(super) const GAME_SCROBBLE: Auth = Auth::GameScrobble;
pub(super) const INGEST: Auth = Auth::Ingest;

pub(super) const PACKET_CT: &str = kapi_sync_io::https::PACKET_CONTENT_TYPE;
pub(super) const CONTROL_CT: &str = kapi_sync_io::https::CONTROL_CONTENT_TYPE;
pub(super) const CAPSULE_CT: &str = kapi_sync_io::pull::CAPSULE_CONTENT_TYPE;
pub(super) const PKT_LIM: usize = kapi_store::sync_outbox::MAX_PACKET_BYTES;
pub(super) const CTL_LIM: usize = kapi_sync_io::trust::MAX_CONTROL_BYTES;
pub(super) const CAP_LIM: usize = kapi_sync_io::pull::MAX_CAPSULE_BYTES;
pub(super) const LB_LIM: usize = scrobble::MAX_BODY_BYTES;
pub(super) const GAME_SCROBBLE_LIM: usize = game_scrobble::MAX_BODY_BYTES;
pub(super) const INGEST_EVENT_LIM: usize = ingest_routes::MAX_EVENT_BODY_BYTES;
pub(super) const INGEST_BATCH_LIM: usize = ingest_routes::MAX_BATCH_BODY_BYTES;
pub(super) const INGEST_NOW_LIM: usize = ingest_routes::MAX_NOW_BODY_BYTES;

pub(super) const AUTH_READ: Auth = Auth::Authorized {
    scope: Scope::Read,
    owner_view: false,
    app: AppAccess::None,
    setup_session: false,
};
pub(super) const AUTH_READ_APP: Auth = Auth::Authorized {
    scope: Scope::Read,
    owner_view: false,
    app: AppAccess::Read,
    setup_session: false,
};
pub(super) const AUTH_READ_OR_CONTROL: Auth = Auth::Authorized {
    scope: Scope::ReadOrControl,
    owner_view: false,
    app: AppAccess::None,
    setup_session: false,
};
pub(super) const AUTH_CONTROL: Auth = Auth::Authorized {
    scope: Scope::Control,
    owner_view: false,
    app: AppAccess::None,
    setup_session: false,
};
pub(super) const AUTH_OWNER_CONTROL: Auth = Auth::Authorized {
    scope: Scope::Control,
    owner_view: true,
    app: AppAccess::None,
    setup_session: false,
};
pub(super) const AUTH_OWNER: Auth = Auth::Authorized {
    scope: Scope::Admin,
    owner_view: true,
    app: AppAccess::None,
    setup_session: false,
};
pub(super) const AUTH_OWNER_SETUP: Auth = Auth::Authorized {
    scope: Scope::Admin,
    owner_view: true,
    app: AppAccess::None,
    setup_session: true,
};
pub(super) const AUTH_OWNER_LOCAL: Auth = Auth::Authorized {
    scope: Scope::Admin,
    owner_view: true,
    app: AppAccess::LocalOnly,
    setup_session: false,
};
pub(super) const AUTH_VDS_READ: Auth = Auth::Authorized {
    scope: Scope::ReadOrControl,
    owner_view: true,
    app: AppAccess::Read,
    setup_session: true,
};
pub(super) const AUTH_UPDATE_GET: Auth = Auth::Authorized {
    scope: Scope::AdminOrControl,
    owner_view: true,
    app: AppAccess::LocalOnly,
    setup_session: true,
};
pub(super) const AUTH_UPDATE_CHECK: Auth = Auth::Authorized {
    scope: Scope::AdminOrControl,
    owner_view: true,
    app: AppAccess::LocalOnly,
    setup_session: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyPolicy {
    /// Body is not read.
    None,
    /// `application/json` body up to `limit` bytes.
    Json {
        limit: usize,
        before_auth: bool,
        allows_empty: bool,
    },
    /// Raw payload with a route-specific `Content-Type` (6.4 push/capsule), read before auth.
    Raw {
        limit: usize,
        content_type: &'static str,
    },
}

impl BodyPolicy {
    pub(crate) const fn limit(self) -> Option<usize> {
        match self {
            Self::None => None,
            Self::Json { limit, .. } | Self::Raw { limit, .. } => Some(limit),
        }
    }

    pub(crate) const fn before_auth(self) -> bool {
        match self {
            Self::None => false,
            Self::Json { before_auth, .. } => before_auth,
            Self::Raw { .. } => true,
        }
    }

    pub(crate) const fn allows_empty(self) -> bool {
        match self {
            Self::Json { allows_empty, .. } => allows_empty,
            Self::None | Self::Raw { .. } => false,
        }
    }

    pub(crate) const fn content_type(self) -> &'static str {
        match self {
            Self::Raw { content_type, .. } => content_type,
            Self::None | Self::Json { .. } => "application/json",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostCheck {
    /// Host allowlist checked only when a session cookie is sent without `Authorization`.
    OnCookie,
    /// Host allowlist always checked.
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    None,
    PublicTimeline,
    PublicUsage,
    PublicMedia,
    PublicReviews,
    ScrobbleSubmit,
    GameScrobbleSubmit,
    Ingest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VdsRead {
    /// Not readable through the VDS.
    No,
    /// Readable through the VDS without forwarding the local timezone.
    Plain,
    /// Readable through the VDS; forwards the local `timezone` setting as `?tz=` when absent.
    WithTz,
}

impl VdsRead {
    pub const fn is_readable(self) -> bool {
        !matches!(self, Self::No)
    }

    pub const fn accepts_tz(self) -> bool {
        matches!(self, Self::WithTz)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RoutePolicy {
    pub method: &'static str,
    pub pattern: &'static str,
    pub route: Route,
    pub auth: Auth,
    pub grant: Grant,
    pub body: BodyPolicy,
    pub host: HostCheck,
    pub open_while_locked: bool,
    pub admission: Admission,
    pub policy_mutation: bool,
    pub vds_read: VdsRead,
    pub media_slot: bool,
    pub stage: StageGate,
}

const fn default_grant(auth: Auth) -> Grant {
    match auth {
        Auth::PasswordSessionOnly => Grant::PasswordOnly,
        Auth::Authorized { .. } => Grant::Allow,
        Auth::Anon
        | Auth::Public
        | Auth::Logout
        | Auth::SetupEntry
        | Auth::SetupSession
        | Auth::LocalControl
        | Auth::DeviceSignature
        | Auth::ListenBrainz { .. }
        | Auth::GameScrobble
        | Auth::Ingest => Grant::NoSession,
    }
}

const fn default_host(auth: Auth) -> HostCheck {
    match auth {
        Auth::Public
        | Auth::SetupSession
        | Auth::SetupEntry
        | Auth::Logout
        | Auth::LocalControl
        | Auth::PasswordSessionOnly => HostCheck::Always,
        Auth::Anon
        | Auth::DeviceSignature
        | Auth::ListenBrainz { .. }
        | Auth::GameScrobble
        | Auth::Ingest
        | Auth::Authorized { .. } => HostCheck::OnCookie,
    }
}

const fn row(method: &'static str, pattern: &'static str, route: Route, auth: Auth) -> RoutePolicy {
    RoutePolicy {
        method,
        pattern,
        route,
        auth,
        grant: default_grant(auth),
        body: BodyPolicy::None,
        host: default_host(auth),
        open_while_locked: false,
        admission: Admission::None,
        policy_mutation: false,
        vds_read: VdsRead::No,
        media_slot: false,
        stage: StageGate::Normal,
    }
}

pub(super) const fn get(pattern: &'static str, route: Route, auth: Auth) -> RoutePolicy {
    row("GET", pattern, route, auth)
}
pub(super) const fn post(pattern: &'static str, route: Route, auth: Auth) -> RoutePolicy {
    row("POST", pattern, route, auth)
}
pub(super) const fn put(pattern: &'static str, route: Route, auth: Auth) -> RoutePolicy {
    row("PUT", pattern, route, auth)
}
pub(super) const fn delete(pattern: &'static str, route: Route, auth: Auth) -> RoutePolicy {
    row("DELETE", pattern, route, auth)
}

impl RoutePolicy {
    pub(super) const fn pw(mut self) -> Self {
        self.grant = Grant::PasswordOnly;
        self
    }
    pub(super) const fn json(mut self, limit: usize) -> Self {
        self.body = BodyPolicy::Json {
            limit,
            before_auth: false,
            allows_empty: false,
        };
        self
    }
    pub(super) const fn json_before_auth(mut self, limit: usize) -> Self {
        self.body = BodyPolicy::Json {
            limit,
            before_auth: true,
            allows_empty: false,
        };
        self
    }
    pub(super) const fn json_empty(mut self, limit: usize) -> Self {
        self.body = BodyPolicy::Json {
            limit,
            before_auth: false,
            allows_empty: true,
        };
        self
    }
    pub(super) const fn json_before_auth_empty(mut self, limit: usize) -> Self {
        self.body = BodyPolicy::Json {
            limit,
            before_auth: true,
            allows_empty: true,
        };
        self
    }
    pub(super) const fn raw(mut self, limit: usize, content_type: &'static str) -> Self {
        self.body = BodyPolicy::Raw {
            limit,
            content_type,
        };
        self
    }
    pub(super) const fn host_always(mut self) -> Self {
        self.host = HostCheck::Always;
        self
    }
    pub(super) const fn open_locked(mut self) -> Self {
        self.open_while_locked = true;
        self
    }
    pub(super) const fn admit(mut self, admission: Admission) -> Self {
        self.admission = admission;
        self
    }
    pub(super) const fn policy_mutation(mut self) -> Self {
        self.policy_mutation = true;
        self
    }
    pub(super) const fn vds_readable(mut self) -> Self {
        self.vds_read = VdsRead::Plain;
        self
    }
    pub(super) const fn vds_readable_tz(mut self) -> Self {
        self.vds_read = VdsRead::WithTz;
        self
    }
    pub(super) const fn media_slot(mut self) -> Self {
        self.media_slot = true;
        self
    }
    pub(super) const fn stage(mut self, stage: StageGate) -> Self {
        self.stage = stage;
        self
    }
}
