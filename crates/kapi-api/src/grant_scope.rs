//! K36: what a one-click ("grant") panel session may call.
//!
//! Decision of 3 December 2026, "Hassaslar parolalı": a session the desktop opened with the
//! paired device's panel grant can manage sources, tokens (list, delete), views, rules, media
//! configuration, settings and read everything. It can NOT create tokens (that would escalate),
//! touch the password or recovery key, manage devices/sync, delete data, export, or manage
//! grants. Those answer `403 PASSWORD_REQUIRED` until the owner signs in with the password
//! (the same browser then gets a normal session).
//!
//! **Deny by default.** Each row in [`crate::app::TABLE`] records its `grant` decision; every
//! route (including every route added later) must specify it explicitly, and
//! `app::tests::every_route_variant_appears_exactly_once_in_table` guarantees no `Route` variant
//! can be forgotten.
#[cfg(test)]
use crate::app::Route;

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

/// The recorded decision of `route`; read directly from the route's policy row in `app::TABLE`.
#[cfg(test)]
pub(crate) fn class(route: Route) -> Class {
    crate::app::policy(route).grant
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::TABLE;

    #[test]
    fn every_mutating_route_that_a_session_can_reach_is_decided_on_purpose() {
        // the allowed writes, spelled out: a change here is a review point
        let mut writes: Vec<String> = TABLE
            .iter()
            .filter(|row| row.method != "GET" && class(row.route) == Class::Allow)
            .map(|row| format!("{} {}", row.method, row.pattern))
            .collect();
        writes.sort();
        assert_eq!(
            writes,
            [
                "DELETE /v1/discover/follows/{}/{}",
                "DELETE /v1/media/igdb/credentials",
                "DELETE /v1/media/tmdb/token",
                "DELETE /v1/reviews/{}/{}",
                "DELETE /v1/rules",
                "DELETE /v1/sources/trakt/auth",
                "DELETE /v1/summary/jobs/{}",
                "DELETE /v1/tokens/{}",
                "DELETE /v1/views/{}",
                "DELETE /v1/views/{}/rules",
                "POST /v1/media/events/{}/enrich",
                "POST /v1/media/igdb/test",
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
                "PUT /v1/reviews/{}/{}",
                "PUT /v1/settings",
                "PUT /v1/sources/{}",
                "PUT /v1/update",
                "PUT /v1/views/{}",
            ]
        );
    }
}
