use super::policy::{Admission, Auth, HostCheck, Route, Route::*, Scope, PUBLIC};
use super::table::{
    match_route, policy, route, route_body_limit, route_policy, Matched, MatchedPolicy, TABLE,
};
use crate::first_run::{self, StageGate};
use crate::grant_scope::Class as Grant;
use std::collections::{BTreeMap, BTreeSet};

/// K31 cache mode: whether `route` may be read through the VDS (`TABLE` policy).
fn readable(route: Route) -> bool {
    policy(route).vds_read.is_readable()
}

fn concrete_path(pattern: &str) -> String {
    if let Some(prefix) = pattern.strip_suffix("{*}") {
        format!("{prefix}x")
    } else {
        pattern.replace("{}", "x")
    }
}

#[test]
fn route_table_has_the_contract_shape() {
    assert!(matches!(route("GET", "/openapi.json"), Matched::None));
    // bundle routes differ in segment count; neither is readable through the VDS (cache mode)
    for (path, expected_route) in [
        ("/v1/sync/bundles/index/0", SyncPullBundleIndex),
        ("/v1/sync/bundles/7", SyncPullBundle),
        ("/v1/sync/bundles/from/a-b/index/0", SyncPullBundleFromIndex),
        ("/v1/sync/bundles/from/a-b/7", SyncPullBundleFrom),
    ] {
        assert!(
            matches!(route("GET", path), Matched::Handler(r) if r == expected_route),
            "{path}"
        );
        assert!(matches!(route("POST", path), Matched::Method("GET")));
        assert!(!readable(expected_route));
    }
    assert!(matches!(
        route("POST", "/public/now"),
        Matched::Method("GET")
    ));
    assert!(matches!(route("HEAD", "/health"), Matched::Method("GET")));
    assert!(matches!(route("GET", "/v1/status/"), Matched::None));
    assert!(matches!(
        route("GET", "/panel/"),
        Matched::Handler(PanelIndexSlash)
    ));
    assert!(matches!(
        route("GET", "/panel/assets/"),
        Matched::Handler(PanelAsset)
    ));
    assert!(matches!(
        route("PUT", "/v1/sources/trakt/auth"),
        Matched::Method("GET")
    ));
    assert!(matches!(route("GET", "/v1/sources//data"), Matched::None));
}

#[test]
fn every_route_variant_appears_exactly_once_in_table() {
    let mut counts = [0usize; Route::COUNT];
    let mut keys = BTreeSet::new();
    for row in TABLE {
        counts[row.route as usize] += 1;
        assert!(
            keys.insert((row.method, row.pattern)),
            "duplicate route entry: {} {}",
            row.method,
            row.pattern
        );
    }
    for (idx, &count) in counts.iter().enumerate() {
        assert_eq!(count, 1, "Route index {idx} appears {count} times in TABLE");
    }
    assert_eq!(TABLE.len(), Route::COUNT);
}

#[test]
fn table_policy_invariants_hold() {
    for row in TABLE {
        match row.auth {
            Auth::Authorized {
                scope, owner_view, ..
            } => {
                assert_ne!(
                    row.grant,
                    Grant::NoSession,
                    "Authorized route {} {} must not use Grant::NoSession",
                    row.method,
                    row.pattern
                );
                if row.vds_read.is_readable() {
                    assert_eq!(row.method, "GET");
                    assert!(row.pattern.starts_with("/v1/"));
                    assert!(matches!(scope, Scope::Read | Scope::ReadOrControl));
                }
                if row.media_slot {
                    assert_eq!(row.method, "GET");
                    assert_eq!(scope, Scope::Read);
                    assert!(!owner_view);
                }
                assert!(!row.body.before_auth());
                assert!(!row.open_while_locked);
            }
            Auth::PasswordSessionOnly => {
                assert_eq!(row.grant, Grant::PasswordOnly);
                assert_eq!(row.host, HostCheck::Always);
                assert!(!row.body.before_auth());
                assert!(!row.open_while_locked);
            }
            Auth::Public
            | Auth::Logout
            | Auth::SetupEntry
            | Auth::SetupSession
            | Auth::LocalControl => {
                assert_eq!(row.grant, Grant::NoSession);
                assert_eq!(row.host, HostCheck::Always);
            }
            Auth::Anon
            | Auth::DeviceSignature
            | Auth::ListenBrainz { .. }
            | Auth::GameScrobble
            | Auth::Ingest => {
                assert_eq!(row.grant, Grant::NoSession);
            }
        }
        if row.auth == PUBLIC {
            assert!(!row.open_while_locked);
        } else {
            assert!(!matches!(
                row.admission,
                Admission::PublicTimeline
                    | Admission::PublicUsage
                    | Admission::PublicMedia
                    | Admission::PublicReviews
            ));
        }
        if row.admission == Admission::PublicReviews {
            assert_eq!(row.route, PublicReviews);
        }
        if row.admission == Admission::ScrobbleSubmit {
            assert_eq!(row.route, ScrobbleSubmit);
        }
        if row.admission == Admission::GameScrobbleSubmit {
            assert_eq!(row.route, GameScrobbleSubmit);
        }
        if row.admission == Admission::Ingest {
            assert!(matches!(row.route, IngestEvent | IngestBatch | IngestNow));
        }
        match row.stage {
            StageGate::SetupOrWizard => {
                assert_eq!(row.pattern, "/v1/setup");
                assert!(!row.open_while_locked);
            }
            StageGate::WizardOnly => {
                assert!(
                    row.pattern.starts_with("/v1/setup/") || row.pattern == "/v1/app/setup-login"
                );
                assert!(!row.open_while_locked);
            }
            StageGate::AllStages => assert_eq!(row.pattern, "/health"),
            StageGate::ServerSetupOpen => assert!(row.pattern.starts_with("/panel")),
            StageGate::WizardOpen => assert!(
                row.pattern == "/app"
                    || row.pattern.starts_with("/app/")
                    || matches!(
                        row.pattern,
                        "/v1/identity" | "/v1/app/session" | "/v1/app/logout"
                    )
            ),
            StageGate::Normal => {}
        }
    }
}

#[test]
fn unmatched_paths_and_method_mismatches_keep_least_privilege_defaults() {
    // 404: `MatchedPolicy::None` carries no row, no host override, no lock bypass, no admission.
    let none = match_route("GET", "/v1/no-such-route");
    assert!(matches!(none, MatchedPolicy::None));
    assert!(none.row().is_none());
    assert!(none.stage().is_none());
    assert!(!none.host_always());
    assert!(!none.open_while_locked());
    assert_eq!(none.admission(), Admission::None);
    assert!(!none.policy_mutation());

    // Unmatched paths fail closed during setup (`SetupRequired`) and never bypass lock.
    for stage in [
        first_run::Stage::ServerCode,
        first_run::Stage::AppFresh,
        first_run::Stage::AppResume,
    ] {
        assert_eq!(stage.access(none.stage()), first_run::Access::SetupRequired);
        assert!(!stage.open_while_locked(none.stage()));
    }
    assert_eq!(
        first_run::Stage::Inactive.access(none.stage()),
        first_run::Access::Allow
    );
    assert_eq!(
        first_run::Stage::AppWizard.access(none.stage()),
        first_run::Access::Allow
    );

    // 405: `MatchedPolicy::Method` retains the first matching route's stage/host/lock policy.
    let method_mismatch = match_route("DELETE", "/v1/setup/wizard");
    assert!(matches!(method_mismatch, MatchedPolicy::Method("GET", _)));
    assert_eq!(
        method_mismatch.stage(),
        Some(first_run::StageGate::WizardOnly)
    );
    assert!(method_mismatch.host_always());
    assert_eq!(
        first_run::Stage::Inactive.access(method_mismatch.stage()),
        first_run::Access::NotFound
    );
    assert_eq!(
        first_run::Stage::ServerCode.access(method_mismatch.stage()),
        first_run::Access::NotFound
    );
    assert_eq!(
        first_run::Stage::AppFresh.access(method_mismatch.stage()),
        first_run::Access::Allow
    );

    // `sync_read` inner target only admits GET routes marked `vds_read.is_readable()`.
    assert!(matches!(
        match_route("GET", "/v1/timeline"),
        MatchedPolicy::Handler(row, _) if row.vds_read.is_readable()
    ));
    assert!(!matches!(
        match_route("GET", "/v1/tokens"),
        MatchedPolicy::Handler(row, _) if row.vds_read.is_readable()
    ));
    assert!(!matches!(
        match_route("POST", "/v1/views"),
        MatchedPolicy::Handler(row, _) if row.vds_read.is_readable()
    ));
    // `ScrobbleSubmit` preauth receives its `RoutePolicy` row directly from `matched.row()`.
    let scrobble_match = match_route("POST", "/apis/listenbrainz/1/submit-listens");
    assert_eq!(scrobble_match.admission(), Admission::ScrobbleSubmit);
    assert_eq!(
        scrobble_match.row().map(|row| row.route),
        Some(ScrobbleSubmit)
    );
    let public_reviews_match = match_route("GET", "/public/reviews");
    assert_eq!(public_reviews_match.admission(), Admission::PublicReviews);
    assert_eq!(
        public_reviews_match.row().map(|row| row.route),
        Some(PublicReviews)
    );
}

#[test]
fn method_not_allowed_allow_headers_are_preserved() {
    // First matching row in TABLE defines the 405 Allow header.
    let mut first_method_by_pattern: BTreeMap<&'static str, &'static str> = BTreeMap::new();
    for row in TABLE {
        first_method_by_pattern
            .entry(row.pattern)
            .or_insert(row.method);
    }
    for (pattern, expected_allow) in &first_method_by_pattern {
        let path = concrete_path(pattern);
        assert!(
            matches!(route("OPTIONS", &path), Matched::Method(allow) if allow == *expected_allow),
            "OPTIONS {path}: expected Allow={expected_allow}"
        );
    }
    // Specific multi-method Allow expectations (from first-match registration order)
    let explicit = [
        ("/v1/sources/x", "GET"),
        ("/v1/sources/trakt/auth", "GET"),
        ("/v1/panel/grants", "POST"),
        ("/v1/tokens", "GET"),
        ("/v1/rules", "GET"),
        ("/v1/device", "GET"),
        ("/v1/settings", "GET"),
        ("/v1/views", "GET"),
        ("/v1/views/x", "GET"),
        ("/v1/views/x/rules", "POST"),
        ("/v1/media/config", "GET"),
        ("/v1/summary/jobs/x", "GET"),
        ("/v1/discover/follows/show/1", "PUT"),
        ("/v1/reviews/show/tmdb:1399", "GET"),
        ("/v1/panel/onboarding", "GET"),
        ("/v1/sync/push-target", "PUT"),
        ("/v1/sync/keys", "GET"),
        ("/v1/setup", "GET"),
        ("/v1/setup/wizard", "GET"),
        ("/v1/device/key", "GET"),
        ("/v1/update", "GET"),
        ("/v1/vds/read-mode", "GET"),
        ("/v1/vds/panel-grant", "POST"),
        ("/app/local-login", "GET"),
    ];
    for (path, want) in explicit {
        assert!(
            matches!(route("PATCH", path), Matched::Method(allow) if allow == want),
            "PATCH {path}: expected Allow={want}"
        );
    }
    // Specific static route must precede `/app/{*}` catch-all.
    assert!(matches!(
        route("GET", "/app/local-login"),
        Matched::Handler(LocalLoginRedeem)
    ));
}

#[test]
fn source_data_purge_is_a_policy_mutation_and_nothing_wider() {
    let is_mutation = |method, path| match_route(method, path).policy_mutation();
    assert!(is_mutation("DELETE", "/v1/sources/lastfm/data"));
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
        assert!(!is_mutation(method, path), "{method} {path}");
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
        ("POST", "/v1/media/igdb/test", Some(256)),
        ("DELETE", "/v1/media/igdb/credentials", None),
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
        ("GET", "/v1/reviews", None),
        ("GET", "/v1/reviews/show/tmdb:1399", None),
        ("PUT", "/v1/reviews/show/tmdb:1399", Some(65_536)),
        ("DELETE", "/v1/reviews/show/tmdb:1399", None),
        ("GET", "/public/reviews", None),
        ("GET", "/reviews", None),
        ("GET", "/reviews/", None),
        ("GET", "/reviews/app.js", None),
        ("GET", "/reviews/style.css", None),
        ("PUT", "/v1/update", Some(256)),
        ("GET", "/v1/update", None),
        ("POST", "/v1/update/check", None),
        ("POST", "/v1/sources/lastfm/release", Some(1024)),
        ("POST", "/v1/sources/lastfm/claim", Some(2_000_000)),
        ("POST", "/v1/lock", None),
        ("POST", "/v1/sources/trakt/auth", None),
        ("DELETE", "/v1/tokens/x", None),
        ("POST", "/v1/sync/enable", Some(8192)),
        ("POST", "/v1/sync/invite", Some(512)),
        ("POST", "/v1/sync/join-step", Some(256)),
        ("POST", "/v1/sync/pair/request", Some(16_384)),
        ("POST", "/v1/sync/pair/confirm", Some(16_384)),
        ("GET", "/v1/sync/pair/x", None),
        ("PUT", "/v1/panel/onboarding", Some(1024)),
        ("GET", "/v1/panel/onboarding", None),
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
        ("POST", "/v1/games/scrobble", Some(262_144)),
        ("GET", "/v1/games/scrobble/validate", None),
    ];
    for (method, path, want) in cases {
        assert_eq!(route_body_limit(method, path), want, "{method} {path}");
    }
}

/// Reverse of `table_policy_invariants_hold`: a path prefix decides its first-run gate, so a
/// route added under `/v1/setup/`, `/panel` or `/app` cannot silently stay `Normal`.
#[test]
fn first_run_prefixes_force_their_stage_gate() {
    for row in TABLE {
        let want = if row.pattern == "/v1/setup" {
            Some(StageGate::SetupOrWizard)
        } else if row.pattern.starts_with("/v1/setup/") {
            Some(StageGate::WizardOnly)
        } else if row.pattern == "/panel" || row.pattern.starts_with("/panel/") {
            Some(StageGate::ServerSetupOpen)
        } else if row.pattern == "/app" || row.pattern.starts_with("/app/") {
            Some(StageGate::WizardOpen)
        } else {
            None
        };
        if let Some(want) = want {
            assert_eq!(row.stage, want, "{} {}", row.method, row.pattern);
        }
    }
}

/// The app-session gates spelled out independently of `TABLE`: a change to any of these sets is
/// a review point, not something a table edit may carry along silently.
#[test]
fn app_session_gate_sets_are_pinned() {
    use super::policy::AppAccess;
    let mut read = Vec::new();
    let mut local = Vec::new();
    let mut setup = Vec::new();
    for row in TABLE {
        if let Auth::Authorized {
            app, setup_session, ..
        } = row.auth
        {
            let key = format!("{} {}", row.method, row.pattern);
            match app {
                AppAccess::Read => read.push(key.clone()),
                AppAccess::LocalOnly => local.push(key.clone()),
                AppAccess::None => {}
            }
            if setup_session {
                setup.push(key);
            }
        }
    }
    read.sort();
    local.sort();
    setup.sort();
    let expected_read: Vec<&str> = vec![
        "DELETE /v1/summary/jobs/{}",
        "GET /v1/discover/calendar",
        "GET /v1/discover/continue",
        "GET /v1/discover/follows",
        "GET /v1/discover/recommendations",
        "GET /v1/discover/similar",
        "GET /v1/image/discover/{}/{}",
        "GET /v1/image/events/{}",
        "GET /v1/media/events/{}/detail",
        "GET /v1/media/{}",
        "GET /v1/media/{}/children",
        "GET /v1/media/{}/history",
        "GET /v1/now",
        "GET /v1/reviews",
        "GET /v1/reviews/{}/{}",
        "GET /v1/search",
        "GET /v1/stats/detail/{}",
        "GET /v1/stats/series",
        "GET /v1/stats/summary",
        "GET /v1/stats/top",
        "GET /v1/summary",
        "GET /v1/summary/jobs/{}",
        "GET /v1/titles/{}/{}",
        "GET /v1/vds",
        "GET /v1/vds/read-mode",
        "GET /v1/wrapped/{}",
        "GET /v1/wrapped/{}/busiest-days",
        "GET /v1/wrapped/{}/day-parts",
        "GET /v1/wrapped/{}/genres",
        "GET /v1/wrapped/{}/monthly-top",
    ];
    let expected_local: Vec<&str> = vec![
        "DELETE /v1/discover/follows/{}/{}",
        "DELETE /v1/reviews/{}/{}",
        "GET /v1/update",
        "POST /v1/update/check",
        "PUT /v1/discover/follows/{}/{}",
        "PUT /v1/reviews/{}/{}",
    ];
    let expected_setup: Vec<&str> = vec![
        "GET /v1/device",
        "GET /v1/media/config",
        "GET /v1/settings",
        "GET /v1/sources",
        "GET /v1/sources/trakt/auth",
        "GET /v1/sources/{}",
        "GET /v1/sync/status",
        "GET /v1/update",
        "GET /v1/vds",
        "GET /v1/vds/read-mode",
        "POST /v1/account/recovery-key",
        "POST /v1/media/igdb/test",
        "POST /v1/media/tmdb/test",
        "POST /v1/sources/trakt/auth",
        "POST /v1/sources/{}/test",
        "POST /v1/sync/join",
        "POST /v1/sync/join-cancel",
        "POST /v1/sync/join-confirm",
        "POST /v1/sync/join-finish",
        "POST /v1/sync/join-step",
        "PUT /v1/device",
        "PUT /v1/media/config",
        "PUT /v1/settings",
        "PUT /v1/sources/{}",
        "PUT /v1/sync/push-target",
        "PUT /v1/update",
        "PUT /v1/vds/read-mode",
    ];
    assert_eq!(read, expected_read, "AppAccess::Read");
    assert_eq!(local, expected_local, "AppAccess::LocalOnly");
    assert_eq!(setup, expected_setup, "setup_session");
}

#[test]
fn vds_read_tz_eligibility_matches_route_policy() {
    for path in [
        "/v1/usage",
        "/v1/summary",
        "/v1/stats/summary",
        "/v1/stats/detail/x",
        "/v1/stats/series",
        "/v1/stats/top",
        "/v1/wrapped/2026",
        "/v1/wrapped/2026/monthly-top",
        "/v1/wrapped/2026/day-parts",
        "/v1/wrapped/2026/busiest-days",
        "/v1/wrapped/2026/genres",
    ] {
        let row = route_policy("GET", path).unwrap_or_else(|| panic!("missing GET {path}"));
        assert!(row.vds_read.is_readable(), "{path} should be readable");
        assert!(row.vds_read.accepts_tz(), "{path} should accept tz");
    }
    for path in [
        "/v1/timeline",
        "/v1/media/events/ev-1/detail",
        "/v1/summary/jobs/abc",
        "/v1/discover/continue",
        "/v1/discover/calendar",
        "/v1/discover/follows",
        "/v1/reviews",
        "/v1/reviews/show/tmdb:1399",
        "/v1/titles/movie/42",
        "/v1/productivity",
        "/v1/productivity/worklog",
    ] {
        let row = route_policy("GET", path).unwrap_or_else(|| panic!("missing GET {path}"));
        assert!(row.vds_read.is_readable(), "{path} should be readable");
        assert!(!row.vds_read.accepts_tz(), "{path} should not accept tz");
    }
    let tokens = route_policy("GET", "/v1/tokens").expect("missing GET /v1/tokens");
    assert!(!tokens.vds_read.is_readable());
    assert!(!tokens.vds_read.accepts_tz());
}
