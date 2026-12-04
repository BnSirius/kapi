//! K36: what a one-click ("grant") panel session may call.
//!
//! Decision of 3 December 2026, "Hassaslar parolalı": a session the desktop opened with the
//! paired device's panel grant can manage sources, tokens (list, delete), views, rules, media
//! configuration, settings and read everything. It can NOT create tokens (that would escalate),
//! touch the password or recovery key, manage devices/sync, delete data, export, or manage
//! grants. Those answer `403 PASSWORD_REQUIRED` until the owner signs in with the password
//! (the same browser then gets a normal session).
//!
//! **Deny by default.** A route is allowed only when it is in [`class`]'s `Allow` list; every
//! other route (including every route added later) is refused for a grant session. The unit
//! test `every_route_is_classified` fails when a route of the router has no decision here, so
//! a new mutating route cannot be forgotten.
use crate::app::{route, Matched, Route};

/// The decision recorded for a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A grant session may call it.
    Allow,
    /// Needs the password session: a grant session gets `403 PASSWORD_REQUIRED`.
    PasswordOnly,
    /// Does not authenticate through a panel session at all (login, device-signed or public
    /// routes, pages); a grant session gains nothing from it.
    NoSession,
}

/// The recorded decision of `route`; `None` = nobody decided yet (a test failure).
pub(crate) fn class(route: Route) -> Option<Class> {
    use Route::*;
    Some(match route {
        // reads, and the settings-like writes the owner decided to allow
        Status
        | Stream
        | Now
        | Timeline
        | Usage
        | Overview
        | GetDevice
        | SettingsGet
        | ListSources
        | GetSource
        | TraktStatus
        | ListTokens
        | ListRules
        | ListViews
        | GetView
        | MediaConfigGet
        | MediaMeta
        | MediaImage
        | ImageProxy
        | DiscoverImage
        | Summary
        | SummaryJob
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
        | DiscoverRecommendations
        | DiscoverSimilar
        | DiscoverFollows
        | Productivity
        | Worklog
        | SyncStatus
        | UpdateGet
        | VdsGet
        | VdsReadModeGet => Class::Allow,
        // sources
        PutSource | TestSource | TraktStart | TraktDisconnect | Pause | Resume => Class::Allow,
        // tokens (delete only), rules, views, device name, settings, media, update switch
        DeleteToken | AddRule | DeleteRule | CreateView | UpdateView | DeleteView | AddViewRule
        | RemoveViewRule | PutDevice | SettingsPut | MediaConfigPut | MediaTokenDelete
        | MediaTmdbTest | MediaEnrich | UpdatePut | UpdateCheck | SummaryCancel | FollowPut
        | FollowDelete => Class::Allow,

        // creating a token would escalate; data deletion; moving a source; full export
        CreateToken | DeleteSourceData | Handoff | Release | Claim | Export | Lock => {
            Class::PasswordOnly
        }
        // the VDS password and the recovery key
        AccountPassword | AccountRecovery => Class::PasswordOnly,
        // every device / sync management route
        SyncEnable | SyncResume | SyncDisable | SyncFolder | SyncInvite | SyncRequest
        | SyncApprove | SyncReject | SyncFinalize | SyncJoin | SyncJoinConfirm | SyncJoinFinish
        | SyncRevoke | SyncLeave | SyncLeaveApprove | SyncPushTargetPut | SyncPushTargetDelete
        | SyncCapsule | SyncCapsuleInstall | SyncGrantAw | DeviceKeyGet | DeviceKeyPost
        | VdsReadModePut | VdsCopyDelete => Class::PasswordOnly,
        // grant management itself, and the desktop core's own grant client routes
        PanelGrantList | PanelGrantRevoke | VdsPanelGrantPost | VdsPanelGrantDelete
        | VdsPanelLogin => Class::PasswordOnly,

        // login, logout, pages, wizard and device-signed receiver/intake routes
        Identity | Health | Unlock | PanelIndex | PanelAsset | PanelLogin | PanelLogout
        | PanelSession | PanelGrantEnroll | PanelGrantLogin | PanelGrantRelease
        | PanelGrantRedeem | AppServe | AppLogin | SetupLogin | LocalLogin | LocalLoginRedeem
        | AppLogout | AppSession | SetupStatus | SetupCreate | SetupResume | SetupEnvironment
        | SetupDeviceKey | SetupWizardGet | SetupWizardPut | SetupFinish | SyncPushPacket
        | SyncPushControl | SyncPull | SyncPushCapsule | SyncRead | ScrobbleSubmit
        | ScrobbleValidate | ScrobbleListens | ScrobblePlayingNow => Class::NoSession,
        #[allow(unreachable_patterns)]
        _ => return None,
    })
}

/// Whether a grant session may call `method path`. Unknown routes are refused.
pub fn allowed(method: &str, path: &str) -> bool {
    matches!(route(method, path), Matched::Handler(r, _) if class(r) == Some(Class::Allow))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::TABLE;

    #[test]
    fn every_route_is_classified() {
        let missing: Vec<String> = TABLE
            .iter()
            .filter(|(_, _, r)| class(*r).is_none())
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect();
        assert!(
            missing.is_empty(),
            "routes without a K36 grant-session decision (grant_scope::class): {missing:?}"
        );
    }

    #[test]
    fn every_mutating_route_that_a_session_can_reach_is_decided_on_purpose() {
        // the allowed writes, spelled out: a change here is a review point
        let mut writes: Vec<String> = TABLE
            .iter()
            .filter(|(m, _, r)| *m != "GET" && class(*r) == Some(Class::Allow))
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect();
        writes.sort();
        assert_eq!(
            writes,
            [
                "DELETE /v1/discover/follows/{}/{}",
                "DELETE /v1/media/tmdb/token",
                "DELETE /v1/rules",
                "DELETE /v1/sources/trakt/auth",
                "DELETE /v1/summary/jobs/{}",
                "DELETE /v1/tokens/{}",
                "DELETE /v1/views/{}",
                "DELETE /v1/views/{}/rules",
                "POST /v1/media/events/{}/enrich",
                "POST /v1/media/tmdb/test",
                "POST /v1/pause",
                "POST /v1/resume",
                "POST /v1/rules",
                "POST /v1/sources/trakt/auth",
                "POST /v1/sources/{}/test",
                "POST /v1/update/check",
                "POST /v1/views",
                "POST /v1/views/{}/rules",
                "PUT /v1/device",
                "PUT /v1/discover/follows/{}/{}",
                "PUT /v1/media/config",
                "PUT /v1/settings",
                "PUT /v1/sources/{}",
                "PUT /v1/update",
                "PUT /v1/views/{}",
            ]
        );
    }

    #[test]
    fn unknown_paths_and_wrong_methods_are_refused() {
        assert!(!allowed("GET", "/v1/does-not-exist"));
        assert!(!allowed("POST", "/v1/tokens"));
        assert!(!allowed("DELETE", "/v1/sources/lastfm/data"));
        assert!(allowed("GET", "/v1/tokens"));
        assert!(allowed("DELETE", "/v1/tokens/abc"));
    }
}
