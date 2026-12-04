//! The request boundary and the router.
//!
//! Order is part of the contract (API §3.1): security headers → Host check → public timeline
//! admission → lock → media read admission → body limits → routing/handler → policy ACK
//! barrier. Unknown paths (including `/openapi.json`, decision G3) are `404`, other methods
//! `405` with `Allow`. An internal failure is a fixed `500` (`404` under `/public/`).
use crate::cors;
use crate::discover_routes as discover;
use crate::export_routes;
use crate::handlers::{self as h, S};
use crate::handlers2 as h2;
use crate::http::{resolve_client, Client, Ctx, Fail, R};
use crate::image_routes as images;
use crate::panel;
use crate::scrobble;
use crate::sessions::host_ok;
use crate::setup;
use crate::state::{AppState, Config};
use crate::stats_routes as stats;
use crate::stream::{self, BarrierTimeout};
use crate::sync_push;
use crate::sync_routes as sr;
use crate::util::{ascii_int, latin1, parse_cookies, percent_decode, set_header, Query, Resp};
use crate::webapp;
use crate::wizard;
use crate::wrapped_routes as wrapped;
use axum::body::Body;
use axum::http::{header, HeaderMap, Request};
use http_body_util::BodyExt;
use kapi_store::Vault;
use std::net::IpAddr;
use std::sync::Arc;

const BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Routes whose body is read BEFORE the caller is authenticated (the signature or password is
/// checked in the handler): no data for this long aborts the read ...
const ANON_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
/// ... the whole body must arrive within this long ...
const ANON_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// ... and after the idle window the average rate must stay above this (bytes/s). Small
/// bodies (logins) finish well before it matters; a 4 MiB packet needs ~70 s at the floor, so
/// the total cap above is what bounds slow-but-moving uploads.
const ANON_MIN_RATE: u64 = 16 * 1024;

/// A request body is read before the handler authenticates it (push/pull receivers, logins,
/// unlock): short, rate-checked read and a per-client cap on concurrent reads.
fn body_before_auth(method: &str, path: &str) -> bool {
    // 7.4a: the wizard routes authenticate with their setup session inside the handler
    (matches!(method, "POST" | "PUT") && path.starts_with("/v1/setup/"))
        || (method == "POST"
            && matches!(
                path,
                "/v1/sync/packets"
                    | "/v1/sync/control"
                    | "/v1/sync/keys"
                    | "/v1/unlock"
                    | "/v1/panel/login"
                    | "/v1/panel/grants"
                    | "/v1/panel/grant-login"
                    | "/v1/panel/grant-release"
                    | "/v1/app/login"
                    | "/v1/app/local-login"
                    | "/v1/app/setup-login"
                    | "/v1/setup"
            ))
}

/// The connection must be dropped without a (further) response.
#[derive(Debug, PartialEq, Eq)]
pub enum Abort {
    /// The client went away while its body was being read.
    Disconnected,
    /// The ACK barrier timed out: never acknowledge while an old write may live (F10).
    Barrier(BarrierTimeout),
}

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
    GetSource,
    PutSource,
    DeleteSourceData,
    TestSource,
    TraktStatus,
    TraktStart,
    TraktDisconnect,
    Now,
    Timeline,
    PanelIndex,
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
    MediaEnrich,
    MediaMeta,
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
    SyncJoinConfirm,
    SyncJoinFinish,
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
    SyncPull,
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
}

use Route::*;

/// Registration order decides the `Allow` header of a 405 (first path match), (first path match wins).
pub(crate) const TABLE: &[(&str, &str, Route)] = &[
    ("POST", "/v1/identity", Identity),
    ("GET", "/health", Health),
    ("POST", "/v1/unlock", Unlock),
    ("POST", "/v1/lock", Lock),
    ("GET", "/v1/status", Status),
    ("GET", "/v1/stream", Stream),
    ("POST", "/v1/pause", Pause),
    ("POST", "/v1/resume", Resume),
    ("GET", "/v1/sources", ListSources),
    ("GET", "/v1/sources/{}", GetSource),
    ("PUT", "/v1/sources/{}", PutSource),
    ("DELETE", "/v1/sources/{}/data", DeleteSourceData),
    ("POST", "/v1/sources/{}/test", TestSource),
    ("GET", "/v1/sources/trakt/auth", TraktStatus),
    ("POST", "/v1/sources/trakt/auth", TraktStart),
    ("DELETE", "/v1/sources/trakt/auth", TraktDisconnect),
    ("GET", "/v1/now", Now),
    ("GET", "/public/now", Now),
    ("GET", "/v1/timeline", Timeline),
    ("GET", "/public/timeline", Timeline),
    ("GET", "/panel", PanelIndex),
    ("GET", "/panel/", PanelIndex),
    ("GET", "/panel/assets/{*}", PanelAsset),
    ("POST", "/v1/panel/login", PanelLogin),
    ("POST", "/v1/panel/logout", PanelLogout),
    ("GET", "/v1/panel/session", PanelSession),
    // K36: a paired device enrolls (device-signed + password) and later redeems a grant; the
    // owner lists and revokes grants (password session only)
    ("POST", "/v1/panel/grants", PanelGrantEnroll),
    ("GET", "/v1/panel/grants", PanelGrantList),
    ("DELETE", "/v1/panel/grants/{}", PanelGrantRevoke),
    ("POST", "/v1/panel/grant-login", PanelGrantLogin),
    ("POST", "/v1/panel/grant-release", PanelGrantRelease),
    ("GET", "/panel/grant-login", PanelGrantRedeem),
    // 7.0.4 web app (docs/UYGULAMA-SUNUMU.md): embedded files + view-bound session exchange
    ("GET", "/app/local-login", LocalLoginRedeem),
    ("POST", "/v1/app/local-login", LocalLogin),
    // 7.4a: the desktop wizard's single-use setup code (only while `--setup-app` runs)
    ("POST", "/v1/app/setup-login", SetupLogin),
    ("GET", "/app", AppServe),
    ("GET", "/app/", AppServe),
    ("GET", "/app/{*}", AppServe),
    ("POST", "/v1/app/login", AppLogin),
    ("POST", "/v1/app/logout", AppLogout),
    ("GET", "/v1/app/session", AppSession),
    ("GET", "/v1/tokens", ListTokens),
    ("POST", "/v1/tokens", CreateToken),
    ("DELETE", "/v1/tokens/{}", DeleteToken),
    ("GET", "/v1/rules", ListRules),
    ("POST", "/v1/rules", AddRule),
    ("DELETE", "/v1/rules", DeleteRule),
    ("GET", "/v1/usage", Usage),
    ("GET", "/public/usage", Usage),
    ("GET", "/v1/panel/overview", Overview),
    ("GET", "/v1/device", GetDevice),
    ("PUT", "/v1/device", PutDevice),
    // P.4 vault time zone (docs/API-SOZLESMESI.md): owner view, admin scope
    ("GET", "/v1/settings", SettingsGet),
    ("PUT", "/v1/settings", SettingsPut),
    // P.5 data export (docs/DISA-AKTARMA.md): owner view, admin scope, streamed download
    ("GET", "/v1/export", Export),
    ("GET", "/v1/sources/{}/handoff", Handoff),
    ("POST", "/v1/sources/{}/release", Release),
    ("POST", "/v1/sources/{}/claim", Claim),
    ("GET", "/v1/views", ListViews),
    ("POST", "/v1/views", CreateView),
    ("GET", "/v1/views/{}", GetView),
    ("PUT", "/v1/views/{}", UpdateView),
    ("DELETE", "/v1/views/{}", DeleteView),
    ("POST", "/v1/views/{}/rules", AddViewRule),
    ("DELETE", "/v1/views/{}/rules", RemoveViewRule),
    ("GET", "/v1/media/config", MediaConfigGet),
    ("PUT", "/v1/media/config", MediaConfigPut),
    ("DELETE", "/v1/media/tmdb/token", MediaTokenDelete),
    ("POST", "/v1/media/tmdb/test", MediaTmdbTest),
    ("POST", "/v1/media/events/{}/enrich", MediaEnrich),
    ("GET", "/public/media/events/{}", MediaMeta),
    ("GET", "/v1/media/events/{}", MediaMeta),
    ("GET", "/public/media/events/{}/image", MediaImage),
    ("GET", "/v1/media/events/{}/image", MediaImage),
    // 7.0.3 image proxy (docs/GORSEL-PROXY.md): the client names an event, never a URL
    ("GET", "/v1/image/events/{}", ImageProxy),
    // poster of a title that recommendations/similar showed this token (RAM memory; no URL, no file name)
    ("GET", "/v1/image/discover/{}/{}", DiscoverImage),
    ("GET", "/v1/summary", Summary),
    ("GET", "/v1/summary/jobs/{}", SummaryJob),
    ("DELETE", "/v1/summary/jobs/{}", SummaryCancel),
    // 7.0.1 statistics (docs/ISTATISTIK-API.md); jobs are polled at /v1/summary/jobs/{}
    ("GET", "/v1/stats/summary", StatsSummary),
    ("GET", "/v1/stats/detail/{}", StatsDetail),
    ("GET", "/v1/stats/series", StatsSeries),
    ("GET", "/v1/stats/top", StatsTop),
    // 8.3 yearly highlights (docs/WRAPPED.md); polled like a stats job
    ("GET", "/v1/wrapped/{}", Wrapped),
    // K19 separate extra documents of the same year (docs/WRAPPED.md)
    ("GET", "/v1/wrapped/{}/monthly-top", WrappedMonthlyTop),
    ("GET", "/v1/wrapped/{}/day-parts", WrappedDayParts),
    ("GET", "/v1/wrapped/{}/busiest-days", WrappedBusiestDays),
    ("GET", "/v1/wrapped/{}/genres", WrappedGenres),
    // 7.0.2 discovery (docs/KESIF-API.md); no public route
    ("GET", "/v1/discover/continue", DiscoverContinue),
    ("GET", "/v1/discover/calendar", DiscoverCalendar),
    (
        "GET",
        "/v1/discover/recommendations",
        DiscoverRecommendations,
    ),
    ("GET", "/v1/discover/similar", DiscoverSimilar),
    // 7.2 (K29) watch list: read scope to list, owner-view admin scope to change
    ("GET", "/v1/discover/follows", DiscoverFollows),
    ("PUT", "/v1/discover/follows/{}/{}", FollowPut),
    ("DELETE", "/v1/discover/follows/{}/{}", FollowDelete),
    ("GET", "/v1/productivity", Productivity),
    ("GET", "/v1/productivity/worklog", Worklog),
    ("GET", "/v1/sync/status", SyncStatus),
    ("POST", "/v1/sync/enable", SyncEnable),
    ("POST", "/v1/sync/resume", SyncResume),
    ("POST", "/v1/sync/disable", SyncDisable),
    ("PUT", "/v1/sync/folder", SyncFolder),
    ("POST", "/v1/sync/invite", SyncInvite),
    ("POST", "/v1/sync/request", SyncRequest),
    ("POST", "/v1/sync/approve", SyncApprove),
    ("POST", "/v1/sync/reject", SyncReject),
    ("POST", "/v1/sync/finalize", SyncFinalize),
    ("POST", "/v1/sync/join", SyncJoin),
    ("POST", "/v1/sync/join-confirm", SyncJoinConfirm),
    ("POST", "/v1/sync/join-finish", SyncJoinFinish),
    ("POST", "/v1/sync/revoke", SyncRevoke),
    ("POST", "/v1/sync/leave", SyncLeave),
    ("POST", "/v1/sync/leave-approve", SyncLeaveApprove),
    // P7: the HTTPS push target (until now CLI-only), owner view, admin scope
    ("PUT", "/v1/sync/push-target", SyncPushTargetPut),
    ("DELETE", "/v1/sync/push-target", SyncPushTargetDelete),
    ("POST", "/v1/sync/capsule", SyncCapsule),
    ("POST", "/v1/sync/capsule-install", SyncCapsuleInstall),
    ("POST", "/v1/sync/grant-activitywatch", SyncGrantAw),
    // 6.4 HTTPS push receiver: authenticated by the packet signature, not by a token
    ("POST", "/v1/sync/packets", SyncPushPacket),
    ("POST", "/v1/sync/control", SyncPushControl),
    // 6.4b pull side: device-signed `x-kapi-auth` header (GET), owner capsule upload (POST)
    ("GET", "/v1/sync/heads", SyncPull),
    ("GET", "/v1/sync/control/{}", SyncPull),
    ("GET", "/v1/sync/keys", SyncPull),
    // K31 full copy: the VDS's own sealed packets (index of a cursor, one bundle by first_seq)
    ("GET", "/v1/sync/bundles/index/{}", SyncPull),
    ("GET", "/v1/sync/bundles/from/{}/index/{}", SyncPull),
    ("GET", "/v1/sync/bundles/from/{}/{}", SyncPull),
    ("GET", "/v1/sync/bundles/{}", SyncPull),
    ("POST", "/v1/sync/keys", SyncPushCapsule),
    ("POST", "/v1/account/password", AccountPassword),
    ("POST", "/v1/account/recovery-key", AccountRecovery),
    // 6.9 first-run setup: exists only while `kapi serve --setup` runs without a vault
    ("GET", "/v1/setup", SetupStatus),
    ("POST", "/v1/setup", SetupCreate),
    // 7.4a desktop first-run wizard (`kapi serve --setup-app`): setup session, `404` otherwise
    ("POST", "/v1/setup/resume", SetupResume),
    ("GET", "/v1/setup/environment", SetupEnvironment),
    ("POST", "/v1/setup/device-key", SetupDeviceKey),
    ("GET", "/v1/setup/wizard", SetupWizardGet),
    ("PUT", "/v1/setup/wizard", SetupWizardPut),
    ("POST", "/v1/setup/finish", SetupFinish),
    // 7.4d repair: enroll this device's key into the keyring while the vault is open
    ("GET", "/v1/device/key", DeviceKeyGet),
    ("POST", "/v1/device/key", DeviceKeyPost),
    // 7.5a automatic update check (K28): cached status, on/off setting
    ("GET", "/v1/update", UpdateGet),
    ("PUT", "/v1/update", UpdatePut),
    // 7.5c "Şimdi denetle": one check now (the one route that waits on the network)
    ("POST", "/v1/update/check", UpdateCheck),
    // 7.6: which VDS this computer is bound to (B mode), read-only
    ("GET", "/v1/vds", VdsGet),
    // K31: how a B computer reads (cache through the VDS, or a full copy), owner view
    ("GET", "/v1/vds/read-mode", VdsReadModeGet),
    ("PUT", "/v1/vds/read-mode", VdsReadModePut),
    // K37: delete the full copy kept on this computer (owner + admin; read mode must be cache)
    ("DELETE", "/v1/vds/copy", VdsCopyDelete),
    // K36 (desktop core): enroll / use / forget this computer's one-click login to the VDS panel
    ("POST", "/v1/vds/panel-grant", VdsPanelGrantPost),
    ("DELETE", "/v1/vds/panel-grant", VdsPanelGrantDelete),
    ("POST", "/v1/vds/panel-login", VdsPanelLogin),
    // K31 cache mode, VDS side: a paired device's signed read-through of an allowlisted GET
    ("GET", "/v1/sync/read", SyncRead),
    // ListenBrainz-compatible scrobble intake (S.3); `scrobble.write` tokens only.
    (
        "POST",
        "/apis/listenbrainz/1/submit-listens",
        ScrobbleSubmit,
    ),
    (
        "GET",
        "/apis/listenbrainz/1/validate-token",
        ScrobbleValidate,
    ),
    (
        "GET",
        "/apis/listenbrainz/1/user/{}/listens",
        ScrobbleListens,
    ),
    (
        "GET",
        "/apis/listenbrainz/1/user/{}/playing-now",
        ScrobblePlayingNow,
    ),
];

/// P.1 contract inventory: every registered `(method, path)` with the path in OpenAPI form
/// (`{}` becomes a named parameter, the catch-all `{*}` becomes `{path}`), in table order.
/// `spec/openapi/kapi.json` must describe exactly this set (`tests/contract.rs`).
pub fn route_inventory() -> Vec<(&'static str, String)> {
    TABLE
        .iter()
        .map(|(method, pattern, _)| (*method, openapi_path(pattern)))
        .collect()
}

/// The body bound of a concrete request path (`None` = the body is not read); the contract
/// test compares it with `x-kapi-body-limit`.
pub fn route_body_limit(method: &str, path: &str) -> Option<usize> {
    body_limit(method, path)
}

fn openapi_path(pattern: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for segment in pattern.split('/') {
        let named = match segment {
            "{*}" => "{path}".to_owned(),
            "{}" => {
                let name = match out.last().map(String::as_str) {
                    Some("sources") => "name",
                    Some("tokens" | "views" | "jobs" | "grants") => "id",
                    Some("events") => "event_id",
                    Some("discover" | "follows") => "kind",
                    Some("{kind}") => "tmdb_id",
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

pub(crate) enum Matched {
    Handler(Route, Vec<String>),
    Method(&'static str),
    None,
}

fn pattern_match(pattern: &str, path: &str) -> Option<Vec<String>> {
    if let Some(prefix) = pattern.strip_suffix("{*}") {
        return path.strip_prefix(prefix).map(|rest| vec![rest.to_owned()]);
    }
    let (want, got): (Vec<&str>, Vec<&str>) =
        (pattern.split('/').collect(), path.split('/').collect());
    if want.len() != got.len() {
        return None;
    }
    let mut params = Vec::new();
    for (expected, actual) in want.iter().zip(&got) {
        if *expected == "{}" {
            if actual.is_empty() {
                return None;
            }
            params.push((*actual).to_owned());
        } else if expected != actual {
            return None;
        }
    }
    Some(params)
}

pub(crate) fn route(method: &str, path: &str) -> Matched {
    let mut partial = None;
    for (verb, pattern, route) in TABLE {
        if let Some(params) = pattern_match(pattern, path) {
            if *verb == method {
                return Matched::Handler(*route, params);
            }
            partial.get_or_insert(*verb);
        }
    }
    partial.map_or(Matched::None, Matched::Method)
}

fn last_header(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get_all(name)
        .iter()
        .next_back()
        .map(|v| latin1(v.as_bytes()))
}

fn is_policy_mutation(method: &str, path: &str) -> bool {
    if is_source_data_purge(method, path) {
        return true;
    }
    ["POST", "PUT", "PATCH", "DELETE"].contains(&method)
        && (path == "/v1/device"
            || path == "/v1/views"
            || path.starts_with("/v1/views/")
            || path == "/v1/tokens"
            || path.starts_with("/v1/tokens/")
            || [
                "/v1/lock",
                "/v1/pause",
                "/v1/rules",
                "/v1/panel/login",
                "/v1/panel/logout",
            ]
            .contains(&path)
            || path.starts_with("/v1/panel/grants/"))
}

/// `DELETE /v1/sources/{name}/data` (exactly one non-empty name segment).
fn is_source_data_purge(method: &str, path: &str) -> bool {
    method == "DELETE"
        && path
            .strip_prefix("/v1/sources/")
            .and_then(|rest| rest.strip_suffix("/data"))
            .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// Body bound of the request (`None` = the body is not read).
fn body_limit(method: &str, path: &str) -> Option<usize> {
    let mut limit = None;
    if path == "/v1/identity" && method == "POST" {
        limit = Some(256);
    }
    if (path == "/v1/settings" || path == "/v1/update") && method == "PUT" {
        limit = Some(256);
    }
    if path.starts_with("/v1/media/") && (method == "POST" || method == "PUT") {
        limit = Some(if path == "/v1/media/config" {
            8192
        } else {
            256
        });
    }
    if (path == "/v1/app/local-login" || path == "/v1/app/setup-login") && method == "POST" {
        limit = Some(256);
    }
    // K36: the grant secret / the panel password travel in these small JSON bodies
    if method == "POST" && path == "/v1/panel/grant-login" {
        limit = Some(1024);
    }
    if method == "POST" && path == "/v1/panel/grant-release" {
        limit = Some(256);
    }
    if method == "POST" && (path == "/v1/panel/grants" || path == "/v1/vds/panel-grant") {
        limit = Some(4096);
    }
    if method == "POST" && path == "/v1/vds/panel-login" {
        limit = Some(256);
    }
    // 7.4a: the wizard (password bodies 4096; the rest are tiny JSON objects)
    if method == "POST" && (path == "/v1/setup/resume") {
        limit = Some(wizard::BODY_LIMIT);
    }
    if method == "POST"
        && (path == "/v1/setup/device-key"
            || path == "/v1/setup/finish"
            || path == "/v1/device/key")
    {
        limit = Some(256);
    }
    if method == "PUT" && path == "/v1/setup/wizard" {
        limit = Some(1024);
    }
    // 7.2: follow a title (optional `{"title"}` body); the DELETE has no body
    if method == "PUT" && path.starts_with("/v1/discover/follows/") {
        limit = Some(1024);
    }
    if (path == "/v1/unlock" || path == "/v1/panel/login" || path == "/v1/app/login")
        && method == "POST"
    {
        limit = Some(4096);
    } else if path == "/v1/setup" && method == "POST" {
        limit = Some(setup::BODY_LIMIT);
    } else if ((path == "/v1/pause" || path == "/v1/resume") && method == "POST")
        || (path.starts_with("/v1/sources/") && method == "PUT")
    {
        limit = Some(16_384);
    }
    if (path == "/v1/tokens" || path == "/v1/rules") && (method == "POST" || method == "DELETE") {
        limit = Some(16_384);
    }
    if (path == "/v1/views" || path.starts_with("/v1/views/"))
        && ["POST", "PUT", "DELETE"].contains(&method)
        && (method != "DELETE" || path.ends_with("/rules"))
    {
        limit = Some(16_384);
    }
    if path == "/apis/listenbrainz/1/submit-listens" && method == "POST" {
        limit = Some(scrobble::MAX_BODY_BYTES);
    }
    if method == "POST" && path == "/v1/sync/packets" {
        limit = Some(kapi_store::sync_outbox::MAX_PACKET_BYTES);
    }
    if method == "POST" && path == "/v1/sync/control" {
        limit = Some(kapi_sync_io::folder::MAX_CONTROL_BYTES);
    }
    if method == "POST" && path == "/v1/sync/keys" {
        limit = Some(kapi_sync_io::pull::MAX_CAPSULE_BYTES);
    }
    if let Some(sync) = sync_limit(method, path) {
        limit = Some(sync);
    }
    if connection_test(method, path) {
        limit = Some(2048);
    }
    if path == "/v1/device" && method == "PUT" {
        limit = Some(1024);
    }
    if path == "/v1/vds/read-mode" && method == "PUT" {
        limit = Some(256);
    }
    if path.starts_with("/v1/sources/") && method == "POST" {
        if path.ends_with("/release") {
            limit = Some(1024);
        } else if path.ends_with("/claim") {
            limit = Some(2_000_000);
        }
    }
    limit
}

/// Sync and account bodies: small JSON objects; only the armored pairing messages that carry a
/// control chain may be large (`MAX_MESSAGE_BYTES` = 256 KiB armored).
fn sync_limit(method: &str, path: &str) -> Option<usize> {
    if method != "POST" && method != "PUT" {
        return None;
    }
    Some(match path {
        "/v1/sync/resume"
        | "/v1/sync/disable"
        | "/v1/sync/invite"
        | "/v1/sync/reject"
        | "/v1/sync/grant-activitywatch" => 256,
        "/v1/sync/enable" | "/v1/sync/folder" => 8192,
        "/v1/sync/approve" | "/v1/sync/revoke" | "/v1/sync/capsule" => 1024,
        "/v1/sync/leave-approve" => 1024,
        "/v1/sync/push-target" => 1024,
        "/v1/sync/leave" => 4096,
        "/v1/sync/request" | "/v1/sync/capsule-install" => 16_384,
        "/v1/sync/join" => 380_000,
        "/v1/sync/join-confirm" | "/v1/sync/join-finish" | "/v1/sync/finalize" => 380_000,
        "/v1/account/password" | "/v1/account/recovery-key" => 4096,
        _ => return None,
    })
}

fn connection_test(method: &str, path: &str) -> bool {
    path.starts_with("/v1/sources/") && path.ends_with("/test") && method == "POST"
}

fn reject(status: u16, extra: &[(&'static str, &str)]) -> Resp {
    let mut fail = Fail::new(status);
    for (name, value) in extra {
        fail.headers.push((*name, (*value).to_owned()));
    }
    fail.into_response(false)
}

fn reject_coded(status: u16, code: &'static str) -> Resp {
    Fail::coded(status, code).into_response(false)
}

#[derive(Clone)]
pub struct App {
    pub state: Arc<AppState>,
}

impl App {
    pub fn new(vault: Arc<Vault>, config: Config) -> Self {
        Self {
            state: AppState::new(vault, config),
        }
    }

    /// Handles one request. Always secured headers; `Err` means "drop the connection".
    pub async fn handle(
        &self,
        request: Request<Body>,
        peer: Option<IpAddr>,
    ) -> Result<Resp, Abort> {
        let method = request.method().as_str().to_owned();
        let path = percent_decode(request.uri().path(), false);
        let panel = path == "/panel" || path.starts_with("/panel/");
        let web_app = path == "/app" || path.starts_with("/app/");
        let mutation = is_policy_mutation(&method, &path);
        let client = resolve_client(
            peer,
            request.headers(),
            &self.state.cfg.trusted_proxies,
            &self.state.cfg.trusted_proxy_nets,
        );
        let https = client.scheme == "https";
        // 6.8: CORS exists only on `/public/*` and only while an allowlist is configured.
        let allowed_origins = &self.state.cfg.public_cors_origins;
        let cors_active = path.starts_with("/public/") && !allowed_origins.is_empty();
        let cors_origin = cors_active
            .then(|| cors::allowed_origin(request.headers(), allowed_origins))
            .flatten();
        // A preflight is answered from its headers alone (no vault, no admission slot); the Host
        // allowlist still applies to it.
        let preflight = (cors_active && method == "OPTIONS")
            .then(|| cors::preflight(request.headers(), allowed_origins))
            .flatten()
            .map(|answer| {
                let hosts: Vec<String> = request
                    .headers()
                    .get_all(header::HOST)
                    .iter()
                    .map(|v| latin1(v.as_bytes()))
                    .collect();
                if host_ok(&hosts, &self.state.cfg.allowed_hosts) {
                    answer
                } else {
                    reject(400, &[])
                }
            });
        let mut response = match preflight {
            Some(answer) => answer,
            None => {
                let mut response = self
                    .boundary(request, &client, &method, &path, panel)
                    .await?;
                if cors_active {
                    // data and error answers alike, so a page can tell a 404/429 from a blocked read
                    cors::decorate(&mut response, cors_origin.as_deref());
                }
                response
            }
        };
        if path.starts_with(scrobble::PREFIX) {
            scrobble::finish(&mut response);
        }
        secure(&mut response, panel);
        if https {
            set_header(
                &mut response,
                "strict-transport-security",
                "max-age=31536000",
            );
        }
        if web_app {
            webapp::app_headers(&mut response);
        }
        if mutation {
            // The mutation (including a vault lock) has ALREADY run. Drain earlier SSE writes
            // concurrently before its ACK; on timeout abort the connection instead.
            self.state
                .policy_sends
                .drain()
                .await
                .map_err(Abort::Barrier)?;
        }
        Ok(response)
    }

    async fn boundary(
        &self,
        request: Request<Body>,
        client: &Client,
        method: &str,
        path: &str,
        panel: bool,
    ) -> Result<Resp, Abort> {
        let state = &self.state;
        let (parts, body) = request.into_parts();
        let headers = parts.headers;
        let public = path.starts_with("/public/");
        // 6.9: outside setup mode the setup route does not exist, whatever the method, headers
        // or body; in setup mode only the panel files, `/health` and `/v1/setup` answer.
        let setup_mode = state.setup_active();
        // 7.4a: the desktop wizard adds `/v1/setup/*` and `/v1/app/setup-login`; both exist
        // only while it runs (before any authentication: a finished wizard answers 404).
        let app_phase = state.app_setup_phase();
        let wizard_route = path.starts_with("/v1/setup/") || path == "/v1/app/setup-login";
        if (path == "/v1/setup" && !setup_mode && app_phase.is_none())
            || (wizard_route && app_phase.is_none())
        {
            return Ok(reject(404, &[]));
        }
        if setup_mode && !(panel || path == "/health" || path == "/v1/setup") {
            return Ok(setup::required().into_response(false));
        }
        // Without an open vault (fresh or interrupted wizard) only the wizard's own surface
        // answers; `/v1/app/local-login` and every data route say `503 SETUP_REQUIRED`.
        if matches!(
            app_phase,
            Some(wizard::Phase::Fresh | wizard::Phase::Resume)
        ) && !wizard_open(path)
        {
            return Ok(setup::required().into_response(false));
        }
        let cookie_header = headers.get(header::COOKIE).map(|v| latin1(v.as_bytes()));
        let has_session = parse_cookies(cookie_header.as_deref())
            .iter()
            .any(|(n, _)| {
                n == "kapi_session"
                    || n == "__Host-kapi_session"
                    || n == webapp::COOKIE
                    || n == webapp::HOST_COOKIE
            });
        let cookie_auth = has_session && !headers.contains_key(header::AUTHORIZATION);
        let shell = panel || path == "/app" || path.starts_with("/app/");
        if shell
            || path.starts_with("/v1/panel/")
            || path.starts_with("/v1/app/")
            || path == "/v1/unlock"
            || path.starts_with("/v1/setup")
            || cookie_auth
            || public
        {
            let hosts: Vec<String> = headers
                .get_all(header::HOST)
                .iter()
                .map(|v| latin1(v.as_bytes()))
                .collect();
            if !host_ok(&hosts, &state.cfg.allowed_hosts) {
                return Ok(reject(400, &[]));
            }
        }
        // A wrong method on a public path is the same fixed `405` whatever the vault or the
        // public view is doing: decided before any lock/enabled check, so it reveals neither.
        if public {
            if let Matched::Method(allowed) = route(method, path) {
                return Ok(reject(405, &[("allow", allowed)]));
            }
        }
        // Anonymous aggregate reads take a slot from their own process-wide budget before any
        // lock or database work (one at a time, 4 burst, 1/s refill). A disabled/locked public
        // keeps its 404 when that can be checked immediately; a busy vault answers 429.
        let mut _public_slot = None;
        if method == "GET" && (path == "/public/timeline" || path == "/public/usage") {
            let budget = if path == "/public/timeline" {
                &state.public_timeline
            } else {
                &state.public_usage
            };
            _public_slot = budget.acquire();
            if _public_slot.is_none() {
                let unavailable = state.mutex.try_lock().is_some_and(|_guard| {
                    state.live().is_none_or(|live| !public_enabled(&live.db))
                });
                return Ok(if unavailable {
                    reject(404, &[])
                } else {
                    reject(429, &[("retry-after", "1")])
                });
            }
        }
        const OPEN: [&str; 10] = [
            "/health",
            "/v1/setup",
            "/v1/identity",
            "/v1/unlock",
            "/v1/panel/login",
            "/v1/panel/logout",
            "/v1/panel/session",
            "/v1/app/login",
            "/v1/app/logout",
            "/v1/app/session",
        ];
        let wizard_surface = app_phase.is_some() && (path == "/v1/setup" || wizard_route);
        if !shell && !OPEN.contains(&path) && !wizard_surface && state.locked() {
            return Ok(reject(if public { 404 } else { 503 }, &[]));
        }
        let mut _media = None;
        // `/v1` reads take their slot after authentication (see `dispatch`); only the anonymous
        // `/public` surface is admitted here, from its own budget.
        if public && path.contains("/media/events/") && method == "GET" {
            _media = state.media_reads_public.acquire();
            if _media.is_none() {
                if public {
                    let unavailable = state.mutex.try_lock().is_some_and(|_guard| {
                        state.live().is_none_or(|live| !public_enabled(&live.db))
                    });
                    if unavailable {
                        return Ok(reject(404, &[]));
                    }
                }
                return Ok(reject(429, &[("retry-after", "1")]));
            }
        }
        // Scrobble submissions: authenticate from the headers and take a slot BEFORE the body
        // is read; the slot is held until the response is built.
        let mut _scrobble_slot = None;
        if path == "/apis/listenbrainz/1/submit-listens" && method == "POST" {
            let early = Arc::new(Ctx {
                method: method.to_owned(),
                path: path.to_owned(),
                query: Query::parse(parts.uri.query().unwrap_or("")),
                headers: headers.clone(),
                body: bytes::Bytes::new(),
                peer: client.ip.clone(),
                scheme: client.scheme,
                params: Vec::new(),
                owner_read: false,
            });
            match scrobble::preauth(state, &early).await {
                Ok(slot) => _scrobble_slot = Some(slot),
                Err(fail) => return Ok(fail.into_response(false)),
            }
        }
        let mut payload = bytes::Bytes::new();
        if let Some(limit) = body_limit(method, path) {
            let length = last_header(&headers, header::CONTENT_LENGTH);
            if let Some(text) = &length {
                match ascii_int(text.trim_matches(|c: char| c.is_ascii_whitespace())) {
                    None => return Ok(reject(400, &[])),
                    Some(value) if value as usize > limit => return Ok(reject(413, &[])),
                    Some(_) => {}
                }
            }
            let empty_action = (path == "/v1/resume"
                || path == "/v1/vds/panel-login"
                || path == "/v1/app/local-login"
                || path == "/v1/app/setup-login"
                || path == "/v1/setup/device-key"
                || path == "/v1/setup/finish"
                || path == "/v1/device/key"
                // 7.2: following needs no body (the `{"title"}` is optional)
                || (method == "PUT" && path.starts_with("/v1/discover/follows/"))
                || connection_test(method, path))
                && length.as_deref().unwrap_or("0").as_bytes() == b"0"
                && !headers.contains_key(header::TRANSFER_ENCODING);
            // `json`: the body type this route expects (the 6.4 push routes carry raw bytes).
            let expected = match (method, path) {
                ("POST", "/v1/sync/packets") => kapi_sync_io::https::PACKET_CONTENT_TYPE,
                ("POST", "/v1/sync/control") => kapi_sync_io::https::CONTROL_CONTENT_TYPE,
                ("POST", "/v1/sync/keys") => kapi_sync_io::pull::CAPSULE_CONTENT_TYPE,
                _ => "application/json",
            };
            let json = last_header(&headers, header::CONTENT_TYPE)
                .is_some_and(|ct| ct.split(';').next().unwrap_or("").trim() == expected);
            if !empty_action && !json {
                return Ok(reject_coded(400, crate::codes::BAD_CONTENT_TYPE));
            }
            // A client that stalls mid-body must not hold the connection forever.
            let anonymous = body_before_auth(method, path);
            let _body_slot = if anonymous {
                match state
                    .body_reads
                    .acquire(&crate::sessions::client_key(&client.ip))
                {
                    Some(slot) => Some(slot),
                    None => return Ok(reject(429, &[("retry-after", "1")])),
                }
            } else {
                None
            };
            let read = async {
                let started = std::time::Instant::now();
                let mut collected = Vec::new();
                let mut body = body;
                loop {
                    let next = if anonymous {
                        match tokio::time::timeout(ANON_IDLE_TIMEOUT, body.frame()).await {
                            Ok(next) => next,
                            Err(_) => return Err(Abort::Disconnected),
                        }
                    } else {
                        body.frame().await
                    };
                    let Some(frame) = next else { break };
                    let Ok(frame) = frame else {
                        return Err(Abort::Disconnected);
                    };
                    if let Ok(data) = frame.into_data() {
                        collected.extend_from_slice(&data);
                        if collected.len() > limit {
                            return Ok(None);
                        }
                    }
                    if anonymous {
                        let elapsed = started.elapsed();
                        if elapsed > ANON_IDLE_TIMEOUT
                            && (collected.len() as u64) < elapsed.as_secs() * ANON_MIN_RATE
                        {
                            return Err(Abort::Disconnected);
                        }
                    }
                }
                Ok(Some(collected))
            };
            let total = if anonymous {
                ANON_BODY_TIMEOUT
            } else {
                BODY_TIMEOUT
            };
            let collected = match tokio::time::timeout(total, read).await {
                Err(_) => return Err(Abort::Disconnected),
                Ok(Err(abort)) => return Err(abort),
                Ok(Ok(None)) => return Ok(reject(413, &[])),
                Ok(Ok(Some(collected))) => collected,
            };
            if !collected.is_empty() && !json {
                return Ok(reject_coded(400, crate::codes::BAD_CONTENT_TYPE));
            }
            payload = collected.into();
        }
        let (route, params) = match route(method, path) {
            Matched::Handler(route, params) => (route, params),
            Matched::Method(allowed) => return Ok(reject(405, &[("allow", allowed)])),
            Matched::None => return Ok(reject(404, &[])),
        };
        let ctx = Arc::new(Ctx {
            method: method.to_owned(),
            path: path.to_owned(),
            query: Query::parse(parts.uri.query().unwrap_or("")),
            headers,
            body: payload,
            peer: client.ip.clone(),
            scheme: client.scheme,
            params,
            owner_read: false,
        });
        // A panic (or any unexpected failure) must never reach the client or the log.
        let task = {
            let state = Arc::clone(state);
            tokio::spawn(async move { dispatch(&state, ctx, route).await })
        };
        let outcome = match task.await {
            Ok(outcome) => outcome,
            Err(_) => Err(Fail::new(500)),
        };
        Ok(match outcome {
            Ok(response) => response,
            Err(fail) => {
                let fail = if public && fail.status >= 500 && fail.status != 503 {
                    Fail::new(404)
                } else {
                    fail
                };
                fail.into_response(path == "/v1/unlock")
            }
        })
    }
}

/// What answers while the wizard has no open vault: its own routes, the identity proof the shell
/// checks, the session pages (`/app/*`, including the one-time code redemption) and `/health`.
fn wizard_open(path: &str) -> bool {
    matches!(
        path,
        "/health"
            | "/v1/identity"
            | "/v1/app/setup-login"
            | "/v1/app/session"
            | "/v1/app/logout"
            | "/v1/setup"
            | "/app"
    ) || path.starts_with("/app/")
        || path.starts_with("/v1/setup/")
}

fn public_enabled(db: &kapi_store::Database) -> bool {
    db.read(|c| {
        c.one("SELECT enabled FROM views WHERE id = ?", ["public"], |r| {
            r.get::<_, i64>(0)
        })
    })
    .ok()
    .flatten()
        == Some(1)
}

/// General headers on every response; panel paths add the CSP pair.
fn secure(response: &mut Resp, panel: bool) {
    // Only the image proxy sets its own (private) cache policy; everything else is no-store.
    if !response.headers().contains_key("cache-control") {
        set_header(response, "cache-control", "no-store");
    }
    set_header(response, "x-content-type-options", "nosniff");
    set_header(response, "referrer-policy", "no-referrer");
    if panel {
        panel::panel_headers(response);
    }
}

/// P7-05b: `/v1` media/image reads authenticate first; only then is the shared read budget
/// spent. `/public` requests were already admitted (from their own budget) in `boundary`.
async fn media_slot(
    state: S<'_>,
    ctx: &Arc<Ctx>,
) -> Result<Option<crate::sessions::AdmissionGuard>, Fail> {
    if ctx.is_public() {
        return Ok(None);
    }
    h2::preauthorize(state, ctx, "read").await?;
    match state.media_reads.acquire() {
        Some(slot) => Ok(Some(slot)),
        None => Err(Fail::with(429, "retry-after", "1")),
    }
}

/// K31 cache mode: the routes a paired device may read through its VDS, and that this computer
/// answers from the VDS in cache mode. Read-only `GET`s of the owner's data and nothing else:
/// no write, admin, token, view, source, sync/control or live (`now`, `stream`) route, no media
/// or image route (their ids are per device), no discovery that calls out (`recommendations`,
/// `similar`).
fn readable(route: Route) -> bool {
    matches!(
        route,
        Timeline
            | Usage
            | StatsSummary
            | StatsDetail
            | StatsSeries
            | StatsTop
            | Wrapped
            | WrappedMonthlyTop
            | WrappedDayParts
            | WrappedBusiestDays
            | WrappedGenres
            | DiscoverContinue
            | DiscoverCalendar
            | DiscoverFollows
            | Productivity
            | Worklog
            | Summary
            | SummaryJob
    )
}

/// K36 deny-by-default for one-click sessions: a request that carries such a session cookie and
/// no `Authorization` header may only call `Allow` routes (and the session-less ones).
fn grant_gate(state: S<'_>, ctx: &Ctx, route: Route) -> Result<(), Fail> {
    use crate::grant_scope::{class, Class};
    if ctx.headers.contains_key(header::AUTHORIZATION) {
        return Ok(());
    }
    let Some(cookie) = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
    else {
        return Ok(());
    };
    let grant_session = state
        .sessions
        .get(Some(&cookie), false)
        .is_some_and(|session| session.grant.is_some());
    if grant_session && !matches!(class(route), Some(Class::Allow | Class::NoSession)) {
        return Err(Fail::coded(403, crate::codes::PASSWORD_REQUIRED));
    }
    Ok(())
}

/// How long the VDS may take to run one read-through request.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// `GET /v1/sync/read?p=<target>` (VDS side of K31 cache mode, see `vds_read`).
async fn sync_read(state: S<'_>, ctx: Arc<Ctx>) -> R {
    use crate::vds_read as vr;
    let prepared = h2::blocking(state, &ctx, vr::authenticate).await?;
    let (target, permit) = match prepared {
        Ok(ok) => ok,
        Err(reject) => return sync_push::refuse(&reject),
    };
    let denied = |code: &'static str, status: u16| {
        sync_push::refuse(&kapi_sync_io::Reject::new(status, code))
    };
    let Some((path, query)) = vr::split_target(&target) else {
        return denied("READ_TARGET", 400);
    };
    let (inner_route, params) = match route("GET", &path) {
        Matched::Handler(route, params) if readable(route) => (route, params),
        _ => return denied("READ_FORBIDDEN", 403),
    };
    let inner = Arc::new(Ctx {
        method: "GET".to_owned(),
        path,
        query,
        headers: HeaderMap::new(),
        body: bytes::Bytes::new(),
        peer: ctx.peer.clone(),
        scheme: "https",
        params,
        owner_read: true,
    });
    let answered = tokio::time::timeout(
        READ_TIMEOUT,
        Box::pin(async {
            let response = match dispatch(state, inner, inner_route).await {
                Ok(response) => response,
                Err(fail) => fail.into_response(false),
            };
            let status = response.status().as_u16();
            let body =
                http_body_util::Limited::new(response.into_body(), crate::vds_read::MAX_INNER)
                    .collect()
                    .await
                    .map(|collected| collected.to_bytes());
            (status, body)
        }),
    )
    .await;
    let Ok((status, body)) = answered else {
        return denied("READ_TIMEOUT", 504);
    };
    let Ok(body) = body else {
        return denied("READ_TOO_LARGE", 502);
    };
    permit.spend(body.len());
    Ok(crate::util::raw_json(200, vr::envelope(status, &body)))
}

async fn dispatch(state: S<'_>, ctx: Arc<Ctx>, route: Route) -> R {
    use h2::blocking;
    // K36: a one-click session reaches only the allowlisted routes (decided here, before any
    // handler reads its body, and again by `authorize`); login/logout/pages pass untouched
    grant_gate(state, &ctx, route)?;
    // K31 cache mode: an owner's allowlisted read goes through the VDS (and its encrypted copy)
    if ctx.method == "GET" && ctx.path.starts_with("/v1/") && readable(route) && !ctx.owner_read {
        if let Some(answer) = crate::vds_read::through(state, &ctx).await {
            return answer;
        }
    }
    match route {
        Health => blocking(state, &ctx, h::health).await,
        Identity => blocking(state, &ctx, h::identity).await,
        Unlock => h2::unlock(state, ctx).await,
        Lock => h2::lock(state, ctx).await,
        Status => blocking(state, &ctx, h::status).await,
        Stream => stream::stream_response(state, ctx).await,
        Pause => blocking(state, &ctx, h::pause).await,
        Resume => blocking(state, &ctx, h::resume).await,
        ListSources => blocking(state, &ctx, h2::list_sources).await,
        GetSource => blocking(state, &ctx, h2::get_source).await,
        PutSource => h2::put_source(state, ctx).await,
        DeleteSourceData => h2::delete_source(state, ctx).await,
        TestSource => h2::test_source(state, ctx).await,
        TraktStatus => h2::trakt_auth(state, ctx, "status").await,
        TraktStart => h2::trakt_auth(state, ctx, "start").await,
        TraktDisconnect => h2::trakt_auth(state, ctx, "disconnect").await,
        Now => blocking(state, &ctx, h::now).await,
        Timeline => blocking(state, &ctx, h::timeline).await,
        PanelIndex => blocking(state, &ctx, panel::index).await,
        PanelAsset => blocking(state, &ctx, panel::asset).await,
        PanelLogin => h2::panel_login(state, ctx).await,
        PanelLogout => blocking(state, &ctx, h::panel_logout).await,
        PanelSession => blocking(state, &ctx, h::panel_session).await,
        PanelGrantEnroll => crate::panel_grant::enroll(state, ctx).await,
        PanelGrantList => blocking(state, &ctx, crate::panel_grant::list).await,
        PanelGrantRevoke => blocking(state, &ctx, crate::panel_grant::revoke).await,
        PanelGrantLogin => crate::panel_grant::login(state, ctx).await,
        PanelGrantRelease => crate::panel_grant::release(state, ctx).await,
        PanelGrantRedeem => blocking(state, &ctx, crate::panel_grant::redeem).await,
        VdsPanelGrantPost => crate::panel_grant::client_enroll(state, ctx).await,
        VdsPanelGrantDelete => crate::panel_grant::client_forget(state, ctx).await,
        VdsPanelLogin => crate::panel_grant::client_login(state, ctx).await,
        AppServe => blocking(state, &ctx, webapp::serve).await,
        AppLogin => blocking(state, &ctx, webapp::login).await,
        SetupLogin => blocking(state, &ctx, webapp::setup_login).await,
        LocalLogin => blocking(state, &ctx, webapp::local_login).await,
        LocalLoginRedeem => blocking(state, &ctx, webapp::local_login_redeem).await,
        AppLogout => blocking(state, &ctx, webapp::logout).await,
        AppSession => blocking(state, &ctx, webapp::session).await,
        ListTokens => blocking(state, &ctx, h::list_tokens).await,
        CreateToken => blocking(state, &ctx, h::create_token).await,
        DeleteToken => blocking(state, &ctx, h::delete_token).await,
        ListRules => blocking(state, &ctx, h::list_rules).await,
        AddRule => blocking(state, &ctx, h::add_rule).await,
        DeleteRule => blocking(state, &ctx, h::delete_rule).await,
        Usage => blocking(state, &ctx, h::usage).await,
        Overview => blocking(state, &ctx, h::overview).await,
        GetDevice => blocking(state, &ctx, h::get_device).await,
        PutDevice => blocking(state, &ctx, h::put_device).await,
        SettingsGet => blocking(state, &ctx, h2::get_settings).await,
        SettingsPut => blocking(state, &ctx, h2::put_settings).await,
        Export => export_routes::export(state, ctx).await,
        Handoff => blocking(state, &ctx, h::get_handoff).await,
        Release => h2::transfer(state, ctx, "release").await,
        Claim => h2::transfer(state, ctx, "claim").await,
        ListViews => blocking(state, &ctx, h::list_views).await,
        CreateView => blocking(state, &ctx, h::create_view).await,
        GetView => blocking(state, &ctx, h::get_view).await,
        UpdateView => blocking(state, &ctx, h::update_view).await,
        DeleteView => blocking(state, &ctx, h::delete_view).await,
        AddViewRule => blocking(state, &ctx, h::add_view_rule).await,
        RemoveViewRule => blocking(state, &ctx, h::remove_view_rule).await,
        MediaConfigGet => blocking(state, &ctx, h2::get_media_config).await,
        MediaConfigPut => blocking(state, &ctx, h2::put_media_config).await,
        MediaTokenDelete => blocking(state, &ctx, h2::delete_media_token).await,
        MediaTmdbTest => h2::media_job(state, ctx, false).await,
        MediaEnrich => h2::media_job(state, ctx, true).await,
        MediaMeta => {
            let _slot = media_slot(state, &ctx).await?;
            h2::media_read(state, ctx, false).await
        }
        MediaImage => {
            let _slot = media_slot(state, &ctx).await?;
            h2::media_read(state, ctx, true).await
        }
        ImageProxy => {
            let _slot = media_slot(state, &ctx).await?;
            images::image(state, ctx).await
        }
        DiscoverImage => {
            let _slot = media_slot(state, &ctx).await?;
            images::discover_image(state, ctx).await
        }
        Summary => h2::get_summary(state, ctx).await,
        SummaryJob => h2::get_job(state, ctx).await,
        SummaryCancel => h2::cancel_job(state, ctx).await,
        StatsSummary => stats::summary(state, ctx).await,
        StatsDetail => stats::detail(state, ctx).await,
        StatsSeries => stats::series(state, ctx).await,
        StatsTop => stats::top(state, ctx).await,
        Wrapped => wrapped::wrapped(state, ctx).await,
        WrappedMonthlyTop => wrapped::monthly_top(state, ctx).await,
        WrappedDayParts => wrapped::day_parts(state, ctx).await,
        WrappedBusiestDays => wrapped::busiest_days(state, ctx).await,
        WrappedGenres => wrapped::genres(state, ctx).await,
        DiscoverContinue => discover::continue_watching(state, ctx).await,
        DiscoverCalendar => discover::calendar(state, ctx).await,
        DiscoverRecommendations => discover::recommendations(state, ctx).await,
        DiscoverSimilar => discover::similar(state, ctx).await,
        DiscoverFollows => discover::list_follows(state, ctx).await,
        FollowPut => blocking(state, &ctx, discover::put_follow).await,
        FollowDelete => blocking(state, &ctx, discover::delete_follow).await,
        Productivity => blocking(state, &ctx, h::productivity).await,
        Worklog => blocking(state, &ctx, h::worklog).await,
        SyncStatus => blocking(state, &ctx, sr::status).await,
        SyncEnable => blocking(state, &ctx, sr::enable).await,
        SyncResume => blocking(state, &ctx, sr::resume).await,
        SyncDisable => blocking(state, &ctx, sr::disable).await,
        SyncFolder => blocking(state, &ctx, sr::folder).await,
        SyncInvite => blocking(state, &ctx, sr::invite).await,
        SyncRequest => blocking(state, &ctx, sr::request).await,
        SyncApprove => blocking(state, &ctx, sr::approve).await,
        SyncReject => blocking(state, &ctx, sr::reject).await,
        SyncFinalize => blocking(state, &ctx, sr::finalize).await,
        SyncJoin => blocking(state, &ctx, sr::join).await,
        SyncJoinConfirm => blocking(state, &ctx, sr::join_confirm).await,
        SyncJoinFinish => blocking(state, &ctx, sr::join_finish).await,
        SyncRevoke => blocking(state, &ctx, sr::revoke).await,
        SyncLeave => blocking(state, &ctx, sr::leave).await,
        SyncLeaveApprove => blocking(state, &ctx, sr::leave_approve).await,
        SyncPushTargetPut => blocking(state, &ctx, sr::push_target_put).await,
        SyncPushTargetDelete => blocking(state, &ctx, sr::push_target_delete).await,
        SyncCapsule => blocking(state, &ctx, sr::capsule).await,
        SyncCapsuleInstall => blocking(state, &ctx, sr::capsule_install).await,
        SyncGrantAw => blocking(state, &ctx, sr::grant_activitywatch).await,
        SyncPushPacket => blocking(state, &ctx, sync_push::packet).await,
        SyncPushControl => blocking(state, &ctx, sync_push::control).await,
        SyncPull => blocking(state, &ctx, sync_push::pull).await,
        SyncPushCapsule => blocking(state, &ctx, sync_push::capsule).await,
        AccountPassword => blocking(state, &ctx, sr::change_password).await,
        AccountRecovery => blocking(state, &ctx, sr::rotate_recovery_key).await,
        SetupStatus if state.app_setup_phase().is_some() => wizard::status(state, &ctx),
        SetupStatus => setup::status(state, &ctx),
        SetupCreate if state.app_setup_phase().is_some() => wizard::create(state, ctx).await,
        SetupCreate => setup::create(state, ctx).await,
        SetupResume => wizard::resume(state, ctx).await,
        SetupEnvironment => blocking(state, &ctx, wizard::environment).await,
        SetupDeviceKey => wizard::device_key(state, ctx).await,
        SetupWizardGet => blocking(state, &ctx, wizard::wizard_get).await,
        SetupWizardPut => blocking(state, &ctx, wizard::wizard_put).await,
        SetupFinish => wizard::finish(state, ctx).await,
        DeviceKeyGet => blocking(state, &ctx, wizard::device_key_status).await,
        DeviceKeyPost => wizard::repair_device_key(state, ctx).await,
        UpdateGet => blocking(state, &ctx, crate::update_routes::get).await,
        UpdatePut => blocking(state, &ctx, crate::update_routes::put).await,
        UpdateCheck => blocking(state, &ctx, crate::update_routes::check).await,
        VdsGet => blocking(state, &ctx, sr::vds).await,
        VdsReadModeGet => blocking(state, &ctx, sr::read_mode_get).await,
        VdsReadModePut => blocking(state, &ctx, sr::read_mode_put).await,
        VdsCopyDelete => blocking(state, &ctx, sr::copy_delete).await,
        SyncRead => sync_read(state, ctx).await,
        ScrobbleSubmit => scrobble::submit_listens(state, ctx).await,
        ScrobbleValidate => blocking(state, &ctx, scrobble::validate_token).await,
        ScrobbleListens => blocking(state, &ctx, scrobble::user_listens).await,
        ScrobblePlayingNow => blocking(state, &ctx, scrobble::user_playing_now).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_table_has_the_contract_shape() {
        // 58 OpenAPI operations + the two panel pages + the asset route = 61 contract handlers,
        // + 17 sync routes and 2 account routes (panel Senkron/Hesap pages) = 80
        // + 4 ListenBrainz-compatible scrobble intake routes (S.3) = 84
        // + 4 statistics routes (7.0.1) = 88
        // + 1 image proxy route (7.0.3) = 89
        // + 4 discovery routes (7.0.2) = 93
        // + 3 `/app` file routes and 3 `/v1/app/*` session routes (7.0.4) = 99
        // + 2 HTTPS push receiver routes (6.4) = 101
        // + 3 pull GETs and the owner capsule POST (6.4b) = 105
        // + GET/PUT /v1/settings (P.4 time zone) = 107
        // (the 62nd, `/openapi.json`, is deliberately not served: decision G3).
        // + POST /v1/sync/leave and /v1/sync/leave-approve (P.6, K6b) = 109
        // + GET /v1/export (P.5 data export) = 110
        // + PUT/DELETE /v1/sync/push-target (P7) = 112
        // + GET /v1/wrapped/{year} (8.3) = 113
        // + GET/POST /v1/setup (6.9 first-run setup) = 115
        // + POST /v1/app/local-login and GET /app/local-login (7.3 passwordless local login) = 117
        // + GET /v1/image/discover/{kind}/{tmdb_id} (discovery posters) = 118
        // + 6 wizard routes under /v1/setup/*, POST /v1/app/setup-login (7.4a) = 125
        // + GET/POST /v1/device/key (7.4d repair) = 127
        // + GET /v1/discover/follows, PUT/DELETE /v1/discover/follows/{kind}/{tmdb_id} (7.2) = 130
        // + GET/PUT /v1/update (7.5a update check) = 132
        // + GET /v1/wrapped/{year}/{monthly-top,day-parts,busiest-days,genres} (K19) = 136
        // + GET /v1/vds (7.6 which VDS this computer is bound to) = 137
        // + GET/PUT /v1/vds/read-mode and GET /v1/sync/read (K31 cache mode) = 140
        // + GET /v1/sync/bundles/index/{after} and /v1/sync/bundles/{first_seq} (K31 full copy) = 142
        // + DELETE /v1/vds/copy (K37 delete the downloaded copy) = 143
        // + GET /v1/sync/bundles/from/{author}/index/{after} and /from/{author}/{first_seq} (K37 relay) = 145
        // + POST/GET /v1/panel/grants, DELETE /v1/panel/grants/{id}, POST /v1/panel/grant-login,
        //   POST /v1/panel/grant-release, GET /panel/grant-login (K36 VDS side) = 151
        // + POST/DELETE /v1/vds/panel-grant, POST /v1/vds/panel-login (K36 desktop core) = 154
        // + POST /v1/update/check (7.5c "Şimdi denetle") = 155
        assert_eq!(TABLE.len(), 155, "route count");
        assert!(matches!(route("GET", "/openapi.json"), Matched::None));
        // bundle routes differ in segment count; neither is readable through the VDS (cache mode)
        for path in [
            "/v1/sync/bundles/index/0",
            "/v1/sync/bundles/7",
            "/v1/sync/bundles/from/a-b/index/0",
            "/v1/sync/bundles/from/a-b/7",
        ] {
            assert!(
                matches!(route("GET", path), Matched::Handler(SyncPull, _)),
                "{path}"
            );
            assert!(matches!(route("POST", path), Matched::Method("GET")));
        }
        assert!(!readable(SyncPull));
        assert!(matches!(
            route("POST", "/public/now"),
            Matched::Method("GET")
        ));
        assert!(matches!(route("HEAD", "/health"), Matched::Method("GET")));
        assert!(matches!(route("GET", "/v1/status/"), Matched::None));
        assert!(matches!(
            route("GET", "/panel/"),
            Matched::Handler(PanelIndex, _)
        ));
        assert!(matches!(
            route("GET", "/panel/assets/"),
            Matched::Handler(PanelAsset, _)
        ));
        assert!(matches!(
            route("PUT", "/v1/sources/trakt/auth"),
            Matched::Method("GET")
        ));
        assert!(matches!(route("GET", "/v1/sources//data"), Matched::None));
    }

    #[test]
    fn source_data_purge_is_a_policy_mutation_and_nothing_wider() {
        assert!(is_policy_mutation("DELETE", "/v1/sources/lastfm/data"));
        for (method, path) in [
            ("GET", "/v1/sources/lastfm/data"),
            ("POST", "/v1/sources/lastfm/data"),
            ("DELETE", "/v1/sources/lastfm"),
            ("DELETE", "/v1/sources//data"),
            ("DELETE", "/v1/sources/a/b/data"),
            ("PUT", "/v1/sources/lastfm"),
            ("POST", "/v1/sources/lastfm/test"),
            ("GET", "/v1/sources"),
        ] {
            assert!(!is_policy_mutation(method, path), "{method} {path}");
        }
    }

    #[test]
    fn body_limits_follow_the_contract_table() {
        let cases = [
            ("POST", "/v1/identity", Some(256)),
            ("POST", "/v1/unlock", Some(4096)),
            ("POST", "/v1/panel/login", Some(4096)),
            ("PUT", "/v1/media/config", Some(8192)),
            ("POST", "/v1/media/tmdb/test", Some(256)),
            ("POST", "/v1/media/events/x/enrich", Some(256)),
            ("POST", "/v1/pause", Some(16_384)),
            ("POST", "/v1/resume", Some(16_384)),
            ("PUT", "/v1/sources/lastfm", Some(16_384)),
            ("POST", "/v1/tokens", Some(16_384)),
            ("DELETE", "/v1/rules", Some(16_384)),
            ("POST", "/v1/views", Some(16_384)),
            ("DELETE", "/v1/views/x", None),
            ("DELETE", "/v1/views/x/rules", Some(16_384)),
            ("POST", "/v1/sources/lastfm/test", Some(2048)),
            ("PUT", "/v1/device", Some(1024)),
            ("PUT", "/v1/settings", Some(256)),
            ("PUT", "/v1/discover/follows/show/1", Some(1024)),
            ("DELETE", "/v1/discover/follows/show/1", None),
            ("PUT", "/v1/update", Some(256)),
            ("GET", "/v1/update", None),
            ("POST", "/v1/update/check", None),
            ("POST", "/v1/sources/lastfm/release", Some(1024)),
            ("POST", "/v1/sources/lastfm/claim", Some(2_000_000)),
            ("POST", "/v1/lock", None),
            ("POST", "/v1/sources/trakt/auth", None),
            ("DELETE", "/v1/tokens/x", None),
            ("POST", "/v1/sync/enable", Some(8192)),
            ("POST", "/v1/sync/invite", Some(256)),
            ("POST", "/v1/sync/join-finish", Some(380_000)),
            ("PUT", "/v1/sync/folder", Some(8192)),
            ("GET", "/v1/sync/status", None),
            ("POST", "/v1/account/password", Some(4096)),
            ("POST", "/v1/setup", Some(4096)),
            ("GET", "/v1/setup", None),
            ("POST", "/v1/setup/resume", Some(4096)),
            ("POST", "/v1/setup/device-key", Some(256)),
            ("POST", "/v1/setup/finish", Some(256)),
            ("PUT", "/v1/setup/wizard", Some(1024)),
            ("GET", "/v1/setup/wizard", None),
            ("POST", "/v1/app/setup-login", Some(256)),
            ("POST", "/v1/device/key", Some(256)),
            (
                "POST",
                "/apis/listenbrainz/1/submit-listens",
                Some(2 * 1024 * 1024),
            ),
            ("GET", "/apis/listenbrainz/1/validate-token", None),
        ];
        for (method, path, want) in cases {
            assert_eq!(body_limit(method, path), want, "{method} {path}");
        }
    }
}
