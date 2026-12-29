//! The route policy table, route matching and contract inventory helpers.
use super::policy::{
    delete, get, post, put, Admission, HostCheck, Route, RoutePolicy, ANON, AUTH_CONTROL,
    AUTH_OWNER, AUTH_OWNER_CONTROL, AUTH_OWNER_LOCAL, AUTH_OWNER_SETUP, AUTH_READ, AUTH_READ_APP,
    AUTH_READ_OR_CONTROL, AUTH_UPDATE_CHECK, AUTH_UPDATE_GET, AUTH_VDS_READ, CAPSULE_CT, CAP_LIM,
    CONTROL_CT, CTL_LIM, DEVICE, GAME_SCROBBLE, GAME_SCROBBLE_LIM, INGEST, INGEST_BATCH_LIM,
    INGEST_EVENT_LIM, INGEST_NOW_LIM, LB_LIM, LB_READ, LB_WRITE, LOCAL_CTRL, LOGOUT, PACKET_CT,
    PKT_LIM, PUBLIC, PW_SESSION, SETUP_ENTRY, SETUP_SESSION,
};
use crate::first_run::StageGate;
use Route::*;

/// Registration order is explicit and part of the contract:
/// 1. First path match determines the `Allow` header of a `405` response.
/// 2. Specific static paths (e.g. `/app/local-login`) must precede catch-all patterns (`/app/{*}`).
pub(crate) const TABLE: &[RoutePolicy] = &[
    post("/v1/identity", Identity, ANON)
        .json(256)
        .open_locked()
        .stage(StageGate::WizardOpen),
    get("/health", Health, ANON)
        .open_locked()
        .stage(StageGate::AllStages),
    post("/v1/unlock", Unlock, ANON)
        .json_before_auth(4096)
        .host_always()
        .open_locked(),
    post("/v1/lock", Lock, AUTH_CONTROL).pw().policy_mutation(),
    get("/v1/status", Status, AUTH_READ_OR_CONTROL),
    get("/v1/stream", Stream, AUTH_READ),
    post("/v1/pause", Pause, AUTH_CONTROL)
        .json(16_384)
        .policy_mutation(),
    post("/v1/resume", Resume, AUTH_CONTROL).json_empty(16_384),
    get("/v1/sources", ListSources, AUTH_OWNER_SETUP),
    get("/v1/sources/health", SourcesHealth, AUTH_OWNER),
    get("/v1/sources/{}", GetSource, AUTH_OWNER_SETUP),
    put("/v1/sources/{}", PutSource, AUTH_OWNER_SETUP).json(16_384),
    delete("/v1/sources/{}/data", DeleteSourceData, AUTH_OWNER)
        .pw()
        .policy_mutation(),
    post("/v1/sources/{}/test", TestSource, AUTH_OWNER_SETUP).json_empty(2048),
    get("/v1/sources/trakt/auth", TraktStatus, AUTH_OWNER_SETUP),
    post("/v1/sources/trakt/auth", TraktStart, AUTH_OWNER_SETUP),
    delete("/v1/sources/trakt/auth", TraktDisconnect, AUTH_OWNER),
    get("/v1/now", Now, AUTH_READ_APP),
    get("/public/now", PublicNow, PUBLIC),
    get("/v1/timeline", Timeline, AUTH_READ).vds_readable(),
    get("/public/timeline", PublicTimeline, PUBLIC).admit(Admission::PublicTimeline),
    get("/panel", PanelIndex, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::ServerSetupOpen),
    get("/panel/", PanelIndexSlash, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::ServerSetupOpen),
    get("/panel/assets/{*}", PanelAsset, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::ServerSetupOpen),
    post("/v1/panel/login", PanelLogin, ANON)
        .json_before_auth(4096)
        .host_always()
        .open_locked()
        .policy_mutation(),
    post("/v1/panel/logout", PanelLogout, LOGOUT)
        .open_locked()
        .policy_mutation(),
    get("/v1/panel/session", PanelSession, ANON)
        .host_always()
        .open_locked(),
    // K36: a paired device enrolls (device-signed + password) and later redeems a grant; the
    // owner lists and revokes grants (password session only)
    post("/v1/panel/grants", PanelGrantEnroll, DEVICE)
        .json_before_auth(4096)
        .host_always()
        .policy_mutation(),
    get("/v1/panel/grants", PanelGrantList, PW_SESSION),
    delete("/v1/panel/grants/{}", PanelGrantRevoke, PW_SESSION).policy_mutation(),
    post("/v1/panel/grant-login", PanelGrantLogin, DEVICE)
        .json_before_auth(1024)
        .host_always(),
    post("/v1/panel/grant-release", PanelGrantRelease, DEVICE)
        .json_before_auth(256)
        .host_always()
        .policy_mutation(),
    get("/panel/grant-login", PanelGrantRedeem, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::ServerSetupOpen),
    // 7.0.4 web app (docs/UYGULAMA-SUNUMU.md): embedded files + view-bound session exchange
    get("/app/local-login", LocalLoginRedeem, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::WizardOpen),
    post("/v1/app/local-login", LocalLogin, LOCAL_CTRL).json_before_auth_empty(256),
    // 7.4a: the desktop wizard's single-use setup code (only while `--setup-app` runs)
    post("/v1/app/setup-login", SetupLogin, LOCAL_CTRL)
        .json_before_auth_empty(256)
        .stage(StageGate::WizardOnly),
    get("/app", AppServe, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::WizardOpen),
    get("/app/", AppServeSlash, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::WizardOpen),
    get("/app/{*}", AppServePath, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::WizardOpen),
    post("/v1/app/login", AppLogin, ANON)
        .json_before_auth(4096)
        .host_always()
        .open_locked(),
    post("/v1/app/logout", AppLogout, LOGOUT)
        .open_locked()
        .stage(StageGate::WizardOpen),
    get("/v1/app/session", AppSession, ANON)
        .host_always()
        .open_locked()
        .stage(StageGate::WizardOpen),
    get("/v1/tokens", ListTokens, AUTH_OWNER),
    post("/v1/tokens", CreateToken, AUTH_OWNER)
        .pw()
        .json(16_384)
        .policy_mutation(),
    delete("/v1/tokens/{}", DeleteToken, AUTH_OWNER).policy_mutation(),
    get("/v1/rules", ListRules, AUTH_OWNER),
    post("/v1/rules", AddRule, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    delete("/v1/rules", DeleteRule, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    get("/v1/usage", Usage, AUTH_READ).vds_readable_tz(),
    get("/public/usage", PublicUsage, PUBLIC).admit(Admission::PublicUsage),
    get("/v1/panel/overview", Overview, AUTH_READ).host_always(),
    get("/v1/device", GetDevice, AUTH_OWNER_SETUP),
    put("/v1/device", PutDevice, AUTH_OWNER_SETUP)
        .json(1024)
        .policy_mutation(),
    // P.4 vault time zone (docs/API-SOZLESMESI.md): owner view, admin scope
    get("/v1/settings", SettingsGet, AUTH_OWNER_SETUP),
    put("/v1/settings", SettingsPut, AUTH_OWNER_SETUP).json(256),
    // P.5 data export (docs/DISA-AKTARMA.md): owner view, admin scope, streamed download
    get("/v1/export", Export, AUTH_OWNER).pw(),
    get("/v1/sources/{}/handoff", Handoff, AUTH_OWNER).pw(),
    post("/v1/sources/{}/release", Release, AUTH_OWNER)
        .pw()
        .json(1024),
    post("/v1/sources/{}/claim", Claim, AUTH_OWNER)
        .pw()
        .json(2_000_000),
    get("/v1/views", ListViews, AUTH_OWNER),
    post("/v1/views", CreateView, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    get("/v1/views/{}", GetView, AUTH_OWNER),
    put("/v1/views/{}", UpdateView, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    delete("/v1/views/{}", DeleteView, AUTH_OWNER).policy_mutation(),
    post("/v1/views/{}/rules", AddViewRule, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    delete("/v1/views/{}/rules", RemoveViewRule, AUTH_OWNER)
        .json(16_384)
        .policy_mutation(),
    get("/v1/media/config", MediaConfigGet, AUTH_OWNER_SETUP),
    put("/v1/media/config", MediaConfigPut, AUTH_OWNER_SETUP).json(8192),
    delete("/v1/media/tmdb/token", MediaTokenDelete, AUTH_OWNER),
    post("/v1/media/tmdb/test", MediaTmdbTest, AUTH_OWNER_SETUP).json(256),
    delete("/v1/media/igdb/credentials", MediaIgdbDelete, AUTH_OWNER),
    post("/v1/media/igdb/test", MediaIgdbTest, AUTH_OWNER_SETUP).json(256),
    post("/v1/media/events/{}/enrich", MediaEnrich, AUTH_OWNER).json(256),
    get("/public/media/events/{}", PublicMediaMeta, PUBLIC).admit(Admission::PublicMedia),
    get("/v1/media/events/{}", MediaMeta, AUTH_READ).media_slot(),
    get(
        "/v1/media/events/{}/detail",
        MediaEventDetail,
        AUTH_READ_APP,
    )
    .vds_readable(),
    get("/v1/media/{}/children", MediaItemChildren, AUTH_READ_APP).vds_readable(),
    get("/v1/media/{}/history", MediaItemHistory, AUTH_READ_APP).vds_readable(),
    get("/v1/media/{}", MediaItemDetail, AUTH_READ_APP).vds_readable(),
    get("/v1/search", Search, AUTH_READ_APP).vds_readable(),
    get("/public/media/events/{}/image", PublicMediaImage, PUBLIC).admit(Admission::PublicMedia),
    get("/v1/media/events/{}/image", MediaImage, AUTH_READ).media_slot(),
    // 7.0.3 image proxy (docs/GORSEL-PROXY.md): the client names an event, never a URL
    get("/v1/image/events/{}", ImageProxy, AUTH_READ_APP).media_slot(),
    // poster of a title that recommendations/similar showed this token (RAM memory; no URL, no file name)
    get("/v1/image/discover/{}/{}", DiscoverImage, AUTH_READ_APP).media_slot(),
    get("/v1/summary", Summary, AUTH_READ_APP).vds_readable_tz(),
    get("/v1/summary/jobs/{}", SummaryJob, AUTH_READ_APP).vds_readable(),
    delete("/v1/summary/jobs/{}", SummaryCancel, AUTH_READ_APP),
    // 7.0.1 statistics (docs/ISTATISTIK-API.md); jobs are polled at /v1/summary/jobs/{}
    get("/v1/stats/summary", StatsSummary, AUTH_READ_APP).vds_readable_tz(),
    get("/v1/stats/detail/{}", StatsDetail, AUTH_READ_APP).vds_readable_tz(),
    get("/v1/stats/series", StatsSeries, AUTH_READ_APP).vds_readable_tz(),
    get("/v1/stats/top", StatsTop, AUTH_READ_APP).vds_readable_tz(),
    // 8.3 yearly highlights (docs/WRAPPED.md); polled like a stats job
    get("/v1/wrapped/{}", Wrapped, AUTH_READ_APP).vds_readable_tz(),
    // K19 separate extra documents of the same year (docs/WRAPPED.md)
    get(
        "/v1/wrapped/{}/monthly-top",
        WrappedMonthlyTop,
        AUTH_READ_APP,
    )
    .vds_readable_tz(),
    get("/v1/wrapped/{}/day-parts", WrappedDayParts, AUTH_READ_APP).vds_readable_tz(),
    get(
        "/v1/wrapped/{}/busiest-days",
        WrappedBusiestDays,
        AUTH_READ_APP,
    )
    .vds_readable_tz(),
    get("/v1/wrapped/{}/genres", WrappedGenres, AUTH_READ_APP).vds_readable_tz(),
    // 7.0.2 discovery (docs/KESIF-API.md); no public route
    get("/v1/discover/continue", DiscoverContinue, AUTH_READ_APP).vds_readable(),
    get("/v1/discover/calendar", DiscoverCalendar, AUTH_READ_APP).vds_readable(),
    get(
        "/v1/discover/recommendations",
        DiscoverRecommendations,
        AUTH_READ_APP,
    ),
    get("/v1/discover/similar", DiscoverSimilar, AUTH_READ_APP),
    // 7.2 (K29) watch list: read scope to list, owner-view admin scope to change
    get("/v1/discover/follows", DiscoverFollows, AUTH_READ_APP).vds_readable(),
    put("/v1/discover/follows/{}/{}", FollowPut, AUTH_OWNER_LOCAL).json_empty(1024),
    delete("/v1/discover/follows/{}/{}", FollowDelete, AUTH_OWNER_LOCAL),
    // Show, movie and game reviews & ratings + opt-in public showcase
    get("/v1/reviews", ReviewsList, AUTH_READ_APP).vds_readable(),
    get("/v1/reviews/{}/{}", ReviewGet, AUTH_READ_APP).vds_readable(),
    put("/v1/reviews/{}/{}", ReviewPut, AUTH_OWNER_LOCAL).json(65_536),
    delete("/v1/reviews/{}/{}", ReviewDelete, AUTH_OWNER_LOCAL),
    get("/public/reviews", PublicReviews, PUBLIC).admit(Admission::PublicReviews),
    get("/reviews", ReviewsPage, PUBLIC),
    get("/reviews/", ReviewsPageSlash, PUBLIC),
    get("/reviews/app.js", ReviewsJs, PUBLIC),
    get("/reviews/style.css", ReviewsCss, PUBLIC),
    // 7.0.2+ / yol haritası 6: TMDB metadata + caller's own history; no public route
    get("/v1/titles/{}/{}", Title, AUTH_READ_APP).vds_readable(),
    get("/v1/productivity", Productivity, AUTH_READ).vds_readable(),
    get("/v1/productivity/worklog", Worklog, AUTH_READ).vds_readable(),
    get("/v1/sync/status", SyncStatus, AUTH_OWNER_SETUP),
    post("/v1/sync/enable", SyncEnable, AUTH_OWNER)
        .pw()
        .json(8192),
    post("/v1/sync/resume", SyncResume, AUTH_OWNER)
        .pw()
        .json(256),
    post("/v1/sync/disable", SyncDisable, AUTH_OWNER)
        .pw()
        .json(256),
    put("/v1/sync/folder", SyncFolder, AUTH_OWNER)
        .pw()
        .json(8192),
    post("/v1/sync/invite", SyncInvite, AUTH_OWNER)
        .pw()
        .json(512),
    post("/v1/sync/request", SyncRequest, AUTH_OWNER)
        .pw()
        .json(16_384),
    post("/v1/sync/approve", SyncApprove, AUTH_OWNER)
        .pw()
        .json(1024),
    post("/v1/sync/reject", SyncReject, AUTH_OWNER)
        .pw()
        .json(512),
    post("/v1/sync/finalize", SyncFinalize, AUTH_OWNER)
        .pw()
        .json(380_000),
    post("/v1/sync/join", SyncJoin, AUTH_OWNER_SETUP)
        .pw()
        .json(380_000),
    post("/v1/sync/join-cancel", SyncJoinCancel, AUTH_OWNER_SETUP)
        .pw()
        .json(512),
    post("/v1/sync/join-confirm", SyncJoinConfirm, AUTH_OWNER_SETUP)
        .pw()
        .json(380_000),
    post("/v1/sync/join-finish", SyncJoinFinish, AUTH_OWNER_SETUP)
        .pw()
        .json(380_000),
    post("/v1/sync/join-step", SyncJoinStep, AUTH_OWNER_SETUP)
        .pw()
        .json_empty(256),
    post("/v1/sync/pair/request", PairRequest, ANON).json_before_auth(16_384),
    post("/v1/sync/pair/confirm", PairConfirm, ANON).json_before_auth(16_384),
    get("/v1/sync/pair/{}", PairStatus, ANON),
    get("/v1/panel/onboarding", OnboardingGet, AUTH_OWNER)
        .pw()
        .host_always(),
    put("/v1/panel/onboarding", OnboardingPut, AUTH_OWNER)
        .pw()
        .json(1024)
        .host_always(),
    post("/v1/sync/revoke", SyncRevoke, AUTH_OWNER)
        .pw()
        .json(1024)
        .policy_mutation(),
    post("/v1/sync/leave", SyncLeave, AUTH_OWNER)
        .pw()
        .json(4096),
    post("/v1/sync/leave-approve", SyncLeaveApprove, AUTH_OWNER)
        .pw()
        .json(1024)
        .policy_mutation(),
    // P7: the HTTPS push target (until now CLI-only), owner view, admin scope
    put("/v1/sync/push-target", SyncPushTargetPut, AUTH_OWNER_SETUP)
        .pw()
        .json(1024),
    delete("/v1/sync/push-target", SyncPushTargetDelete, AUTH_OWNER).pw(),
    post("/v1/sync/capsule", SyncCapsule, AUTH_OWNER)
        .pw()
        .json(1024),
    post("/v1/sync/capsule-install", SyncCapsuleInstall, AUTH_OWNER)
        .pw()
        .json(16_384),
    post("/v1/sync/grant-activitywatch", SyncGrantAw, AUTH_OWNER)
        .pw()
        .json(256),
    // 6.4 HTTPS push receiver: authenticated by the packet signature, not by a token
    post("/v1/sync/packets", SyncPushPacket, ANON).raw(PKT_LIM, PACKET_CT),
    post("/v1/sync/control", SyncPushControl, ANON).raw(CTL_LIM, CONTROL_CT),
    // 6.4b pull side: device-signed `x-kapi-auth` header (GET), owner capsule upload (POST)
    get("/v1/sync/heads", SyncPullHeads, DEVICE),
    get("/v1/sync/control/{}", SyncPullControl, DEVICE),
    get("/v1/sync/keys", SyncPullKeys, DEVICE),
    // K31 full copy: the VDS's own sealed packets (index of a cursor, one bundle by first_seq)
    get("/v1/sync/bundles/index/{}", SyncPullBundleIndex, DEVICE),
    get(
        "/v1/sync/bundles/from/{}/index/{}",
        SyncPullBundleFromIndex,
        DEVICE,
    ),
    get("/v1/sync/bundles/from/{}/{}", SyncPullBundleFrom, DEVICE),
    get("/v1/sync/bundles/{}", SyncPullBundle, DEVICE),
    post("/v1/sync/keys", SyncPushCapsule, ANON).raw(CAP_LIM, CAPSULE_CT),
    post("/v1/account/password", AccountPassword, AUTH_OWNER)
        .pw()
        .json(4096)
        .policy_mutation(),
    post(
        "/v1/account/recovery-key",
        AccountRecovery,
        AUTH_OWNER_SETUP,
    )
    .pw()
    .json(4096),
    // 6.9 first-run setup: exists only while `kapi serve --setup` (or `--setup-app`) runs
    get("/v1/setup", SetupStatus, SETUP_ENTRY).stage(StageGate::SetupOrWizard),
    post("/v1/setup", SetupCreate, SETUP_ENTRY)
        .json_before_auth(crate::setup::BODY_LIMIT)
        .stage(StageGate::SetupOrWizard),
    // 7.4a desktop first-run wizard (`kapi serve --setup-app`): setup session, `404` otherwise
    post("/v1/setup/resume", SetupResume, SETUP_SESSION)
        .json_before_auth(crate::wizard::BODY_LIMIT)
        .stage(StageGate::WizardOnly),
    get("/v1/setup/environment", SetupEnvironment, SETUP_SESSION).stage(StageGate::WizardOnly),
    post("/v1/setup/device-key", SetupDeviceKey, SETUP_SESSION)
        .json_before_auth_empty(256)
        .stage(StageGate::WizardOnly),
    get("/v1/setup/wizard", SetupWizardGet, SETUP_SESSION).stage(StageGate::WizardOnly),
    put("/v1/setup/wizard", SetupWizardPut, SETUP_SESSION)
        .json_before_auth(1024)
        .stage(StageGate::WizardOnly),
    post("/v1/setup/finish", SetupFinish, SETUP_SESSION)
        .json_before_auth_empty(256)
        .stage(StageGate::WizardOnly),
    // 7.4d repair: enroll this device's key into the keyring while the vault is open
    get("/v1/device/key", DeviceKeyGet, AUTH_OWNER).pw(),
    post("/v1/device/key", DeviceKeyPost, AUTH_OWNER)
        .pw()
        .json_empty(256),
    // 7.5a automatic update check (K28): cached status, on/off setting
    get("/v1/update", UpdateGet, AUTH_UPDATE_GET),
    put("/v1/update", UpdatePut, AUTH_OWNER_SETUP).json(256),
    // 7.5c "Şimdi denetle": one check now (the one route that waits on the network)
    post("/v1/update/check", UpdateCheck, AUTH_UPDATE_CHECK),
    // 7.6: which VDS this computer is bound to (B mode), read-only
    get("/v1/vds", VdsGet, AUTH_VDS_READ),
    // K31: how a B computer reads (cache through the VDS, or a full copy), owner view
    get("/v1/vds/read-mode", VdsReadModeGet, AUTH_VDS_READ),
    put("/v1/vds/read-mode", VdsReadModePut, AUTH_OWNER_SETUP)
        .pw()
        .json(256),
    // K37: delete the full copy kept on this computer (owner + admin; read mode must be cache)
    delete("/v1/vds/copy", VdsCopyDelete, AUTH_OWNER).pw(),
    // K36 (desktop core): enroll / use / forget this computer's one-click login to the VDS panel
    post("/v1/vds/panel-grant", VdsPanelGrantPost, AUTH_OWNER_CONTROL)
        .pw()
        .json(4096),
    delete(
        "/v1/vds/panel-grant",
        VdsPanelGrantDelete,
        AUTH_OWNER_CONTROL,
    )
    .pw(),
    post("/v1/vds/panel-login", VdsPanelLogin, AUTH_OWNER_CONTROL)
        .pw()
        .json_empty(256),
    // K31 cache mode, VDS side: a paired device's signed read-through of an allowlisted GET
    get("/v1/sync/read", SyncRead, DEVICE),
    // ListenBrainz-compatible scrobble intake (S.3); `scrobble.write` tokens only.
    post(
        "/apis/listenbrainz/1/submit-listens",
        ScrobbleSubmit,
        LB_WRITE,
    )
    .json(LB_LIM)
    .admit(Admission::ScrobbleSubmit),
    get(
        "/apis/listenbrainz/1/validate-token",
        ScrobbleValidate,
        LB_READ,
    ),
    get(
        "/apis/listenbrainz/1/user/{}/listens",
        ScrobbleListens,
        LB_WRITE,
    ),
    get(
        "/apis/listenbrainz/1/user/{}/playing-now",
        ScrobblePlayingNow,
        LB_WRITE,
    ),
    // Game scrobble / intake API; `game_scrobble.write` tokens only.
    post("/v1/games/scrobble", GameScrobbleSubmit, GAME_SCROBBLE)
        .json(GAME_SCROBBLE_LIM)
        .admit(Admission::GameScrobbleSubmit),
    get(
        "/v1/games/scrobble/validate",
        GameScrobbleValidate,
        GAME_SCROBBLE,
    ),
    // Generic push ingest API; isolated `ingest:<name>` tokens only.
    post("/v1/ingest/events", IngestEvent, INGEST)
        .json(INGEST_EVENT_LIM)
        .admit(Admission::Ingest),
    post("/v1/ingest/batch", IngestBatch, INGEST)
        .json(INGEST_BATCH_LIM)
        .admit(Admission::Ingest),
    post("/v1/ingest/now", IngestNow, INGEST)
        .json(INGEST_NOW_LIM)
        .admit(Admission::Ingest),
    // Incremental change feed & opt-in signed webhooks.
    get("/v1/changes", ChangesList, AUTH_READ),
    get("/v1/webhooks", WebhooksList, AUTH_OWNER),
    post("/v1/webhooks", WebhooksCreate, AUTH_OWNER)
        .pw()
        .json(16_384)
        .policy_mutation(),
    delete("/v1/webhooks/{}", WebhooksDelete, AUTH_OWNER)
        .pw()
        .policy_mutation(),
    // Admin system diagnostics and encrypted backups (owner/admin only).
    get("/v1/system/health", SystemHealth, AUTH_OWNER),
    get("/v1/system/storage", SystemStorage, AUTH_OWNER),
    get("/v1/system/jobs", SystemJobs, AUTH_OWNER),
    get("/v1/system/metrics", SystemMetrics, AUTH_OWNER),
    get("/v1/backups", BackupsList, AUTH_OWNER),
    post("/v1/backups", BackupsCreate, AUTH_OWNER)
        .pw()
        .json_empty(1024),
    post("/v1/backups/{}/verify", BackupsVerify, AUTH_OWNER)
        .pw()
        .json_empty(256),
];

const _: () = {
    assert!(TABLE.len() == Route::COUNT);
    let mut seen = [false; Route::COUNT];
    let mut i = 0;
    while i < TABLE.len() {
        let idx = TABLE[i].route as usize;
        assert!(idx < Route::COUNT);
        assert!(!seen[idx]);
        seen[idx] = true;
        i += 1;
    }
};

/// Returns the policy row for `route`.
#[cfg(test)]
pub(crate) fn policy(route: Route) -> &'static RoutePolicy {
    for entry in TABLE {
        if entry.route == route {
            return entry;
        }
    }
    unreachable!("every Route variant has an entry in TABLE")
}

/// P.1 contract inventory: every registered `(method, path)` with the path in OpenAPI form
/// (`{}` becomes a named parameter, the catch-all `{*}` becomes `{path}`), in table order.
/// `spec/openapi/kapi.json` must describe exactly this set (`tests/contract.rs`).
pub fn route_inventory() -> Vec<(&'static str, String)> {
    TABLE
        .iter()
        .map(|row| (row.method, openapi_path(row.pattern)))
        .collect()
}

/// The body bound of a concrete request path (`None` = the body is not read); the contract
/// test compares it with `x-kapi-body-limit`.
pub fn route_body_limit(method: &str, path: &str) -> Option<usize> {
    match match_route(method, path) {
        MatchedPolicy::Handler(row, _) => row.body.limit(),
        _ => None,
    }
}

fn openapi_path(pattern: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for segment in pattern.split('/') {
        let named = match segment {
            "{*}" => "{path}".to_owned(),
            "{}" => {
                let name = match out.last().map(String::as_str) {
                    Some("sources") => "name",
                    Some("media") => "id",
                    Some("tokens" | "views" | "jobs" | "grants" | "webhooks" | "backups") => "id",
                    Some("pair") => "pair_id",
                    Some("events") => "event_id",
                    Some("discover" | "follows" | "titles" | "reviews") => "kind",
                    Some("{kind}") => {
                        if out.len() >= 2 && out[out.len() - 2] == "reviews" {
                            "item_key"
                        } else {
                            "tmdb_id"
                        }
                    }
                    Some("detail") => "section",
                    Some("wrapped") => "year",
                    Some("control") => "revision",
                    Some("user") => "user_name",
                    Some("index") => "after",
                    Some("bundles") => "first_seq",
                    Some("from") => "author",
                    Some("{author}") => "first_seq",
                    _ => "param",
                };
                format!("{{{name}}}")
            }
            other => other.to_owned(),
        };
        out.push(named);
    }
    out.join("/")
}

#[cfg(test)]
pub(crate) enum Matched {
    Handler(Route),
    Method(&'static str),
    None,
}

pub(super) enum MatchedPolicy {
    Handler(&'static RoutePolicy, Vec<String>),
    Method(&'static str, &'static RoutePolicy),
    None,
}

impl MatchedPolicy {
    pub(super) fn host_always(&self) -> bool {
        match self {
            Self::Handler(row, _) | Self::Method(_, row) => row.host == HostCheck::Always,
            Self::None => false,
        }
    }

    pub(super) fn open_while_locked(&self) -> bool {
        match self {
            Self::Handler(row, _) | Self::Method(_, row) => row.open_while_locked,
            Self::None => false,
        }
    }

    pub(super) fn admission(&self) -> Admission {
        match self {
            Self::Handler(row, _) => row.admission,
            Self::Method(_, _) | Self::None => Admission::None,
        }
    }

    pub(super) fn policy_mutation(&self) -> bool {
        matches!(self, Self::Handler(row, _) if row.policy_mutation)
    }

    pub(super) fn stage(&self) -> Option<StageGate> {
        match self {
            Self::Handler(row, _) | Self::Method(_, row) => Some(row.stage),
            Self::None => None,
        }
    }

    pub(super) fn row(&self) -> Option<&'static RoutePolicy> {
        match self {
            Self::Handler(row, _) | Self::Method(_, row) => Some(row),
            Self::None => None,
        }
    }
}

fn pattern_match(pattern: &str, path: &str) -> Option<Vec<String>> {
    if let Some(prefix) = pattern.strip_suffix("{*}") {
        return path.strip_prefix(prefix).map(|rest| vec![rest.to_owned()]);
    }
    let mut want = pattern.split('/');
    let mut got = path.split('/');
    let mut has_params = false;
    loop {
        match (want.next(), got.next()) {
            (None, None) => break,
            (Some(expected), Some(actual)) => {
                if expected == "{}" {
                    if actual.is_empty() {
                        return None;
                    }
                    has_params = true;
                } else if expected != actual {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !has_params {
        return Some(Vec::new());
    }
    Some(
        pattern
            .split('/')
            .zip(path.split('/'))
            .filter(|&(expected, _)| expected == "{}")
            .map(|(_, actual)| actual.to_owned())
            .collect(),
    )
}

pub(super) fn match_route(method: &str, path: &str) -> MatchedPolicy {
    let mut partial: Option<(&'static str, &'static RoutePolicy)> = None;
    for row in TABLE {
        if let Some(params) = pattern_match(row.pattern, path) {
            if row.method == method {
                return MatchedPolicy::Handler(row, params);
            }
            partial.get_or_insert((row.method, row));
        }
    }
    match partial {
        Some((allowed, row)) => MatchedPolicy::Method(allowed, row),
        None => MatchedPolicy::None,
    }
}

#[cfg(test)]
pub(crate) fn route(method: &str, path: &str) -> Matched {
    match match_route(method, path) {
        MatchedPolicy::Handler(row, _) => Matched::Handler(row.route),
        MatchedPolicy::Method(allowed, _) => Matched::Method(allowed),
        MatchedPolicy::None => Matched::None,
    }
}

#[cfg(test)]
pub(crate) fn route_policy(method: &str, path: &str) -> Option<&'static RoutePolicy> {
    match match_route(method, path) {
        MatchedPolicy::Handler(row, _) => Some(row),
        MatchedPolicy::Method(_, _) | MatchedPolicy::None => None,
    }
}

#[cfg(test)]
pub(crate) fn route_stage_gate(path: &str) -> Option<StageGate> {
    match_route("GET", path).stage()
}
