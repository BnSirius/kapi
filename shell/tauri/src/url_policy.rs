//! Which URLs the shell may load. Pure, so it can be unit tested.

use tauri::Url;

/// What a navigation inside the window may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Allow,
    Deny,
    /// A link on one of the local pages that asks the shell to do something (no IPC involved).
    Action(Action),
    /// An allowlisted external page (see [`external_allowed`]): hand it to the system browser,
    /// never load it in the window.
    OpenExternal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Retry,
    /// Open the core's management panel in the default browser.
    OpenPanel,
    /// 7.4c: unlock the core, then show the device-key repair screen (`/app/kurulum/onarim`).
    Repair,
}

/// Where the repair screen lives (7.4d); opened by the shell only after a local session exists.
pub const REPAIR_PATH: &str = "/app/kurulum/onarim";

/// The only pages outside the core the shell opens, always in the system browser: the Trakt
/// device-code confirmation pages the wizard links to, and the official pages where a user
/// creates the key for a source ("Nereden alırım?" hints in the wizard). Exact (host, path)
/// pairs: https, default port, no userinfo, no query or fragment. Everything else stays denied.
const EXTERNAL_PAGES: [(&str, &str); 7] = [
    ("trakt.tv", "/activate"),
    ("auth.trakt.tv", "/activate"),
    ("trakt.tv", "/oauth/applications/new"),
    ("www.last.fm", "/api/account/create"),
    ("steamcommunity.com", "/dev/apikey"),
    ("hardcover.app", "/account/api"),
    ("www.themoviedb.org", "/settings/api"),
];

pub fn external_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            EXTERNAL_PAGES
                .iter()
                .any(|(h, path)| *h == host && *path == url.path())
        })
}

/// `true` when `url` is a finished page of the core's app root (`/app/`), where a pending
/// follow-up page (repair) may be opened: the local login has just redirected there.
pub fn is_app_root(core: &Url, url: &Url) -> bool {
    url.origin() == core.origin() && matches!(url.path(), "/app" | "/app/")
}

/// The follow-up page `path` on the core's origin.
pub fn page_url(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    url.set_query(None);
    url
}

/// 7.4c: the first-run wizard's entry. `step=2` consumes the code at once (no intermediate page);
/// the server answers `303 /app/kurulum` and sets the setup session. Carries a secret: never log.
pub fn setup_login_url(base: &Url, code: &str) -> Url {
    let mut url = login_url(base, code);
    url.query_pairs_mut().append_pair("step", "2");
    url
}

/// Navigation is locked to the core's origin. The local error pages (`tauri://localhost`, only
/// while one is shown) may link to `kapi-action:retry` / `kapi-action:panel`.
pub fn decide(core: &Url, target: &Url, local_page_shown: bool) -> Nav {
    if target.origin() == core.origin() {
        return Nav::Allow;
    }
    if external_allowed(target) {
        return Nav::OpenExternal;
    }
    if !local_page_shown {
        return Nav::Deny;
    }
    if target.scheme() == "tauri" && target.host_str() == Some("localhost") {
        return Nav::Allow;
    }
    match (target.scheme(), target.path()) {
        ("kapi-action", "retry") => Nav::Action(Action::Retry),
        ("kapi-action", "panel") => Nav::Action(Action::OpenPanel),
        ("kapi-action", "repair") => Nav::Action(Action::Repair),
        _ => Nav::Deny,
    }
}

/// Page the window opens once the core handed out a login code.
pub fn login_url(base: &Url, code: &str) -> Url {
    let mut url = base.clone();
    url.set_path("/app/local-login");
    url.query_pairs_mut().clear().append_pair("code", code);
    url
}

/// The management panel (opened in the browser, never inside the shell).
pub fn panel_url(base: &Url) -> Url {
    let mut url = base.clone();
    url.set_path("/panel");
    url.set_query(None);
    url
}

/// Accepts `http`/`https` on loopback (127.0.0.1, localhost, [::1]) or `https` on any host.
/// Rejects userinfo, other schemes and plain http to non-loopback hosts.
pub fn validate(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|e| format!("geçersiz URL ({e})"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL kullanıcı bilgisi içeremez".into());
    }
    // The parser lowercases domains and canonicalizes IPv4 (e.g. 0x7f.1 -> 127.0.0.1) and IPv6.
    let host = url.host_str().ok_or("URL'de host yok")?;
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        "http" => Err("http yalnız 127.0.0.1, localhost veya [::1] için kabul edilir".into()),
        other => Err(format!("şema kabul edilmez: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn navigation_is_locked_to_the_core_origin() {
        let core = u("http://127.0.0.1:8765");
        assert_eq!(
            decide(&core, &u("http://127.0.0.1:8765/app/x?y=1"), false),
            Nav::Allow
        );
        for denied in [
            "http://127.0.0.1:8766/app/",
            "https://127.0.0.1:8765/app/",
            "http://localhost:8765/app/",
            "https://example.com/",
            "tauri://localhost/kilitli.html",
            "kapi-action:retry",
            "file:///etc/passwd",
        ] {
            assert_eq!(decide(&core, &u(denied), false), Nav::Deny, "{denied}");
        }
    }

    #[test]
    fn local_pages_get_their_origin_and_two_actions_only() {
        let core = u("http://127.0.0.1:8765");
        assert_eq!(
            decide(&core, &u("tauri://localhost/kilitli.html"), true),
            Nav::Allow
        );
        assert_eq!(
            decide(&core, &u("kapi-action:retry"), true),
            Nav::Action(Action::Retry)
        );
        assert_eq!(
            decide(&core, &u("kapi-action:panel"), true),
            Nav::Action(Action::OpenPanel)
        );
        for denied in [
            "kapi-action:other",
            "kapi-action:retry/x",
            "tauri://evil/",
            "https://example.com/",
            "http://tauri.localhost/",
        ] {
            assert_eq!(decide(&core, &u(denied), true), Nav::Deny, "{denied}");
        }
    }

    #[test]
    fn repair_is_a_local_page_action_only() {
        let core = u("http://127.0.0.1:8765");
        assert_eq!(
            decide(&core, &u("kapi-action:repair"), true),
            Nav::Action(Action::Repair)
        );
        assert_eq!(decide(&core, &u("kapi-action:repair"), false), Nav::Deny);
        assert_eq!(decide(&core, &u("kapi-action:repair/x"), true), Nav::Deny);
    }

    #[test]
    fn the_two_trakt_pages_are_the_only_external_targets() {
        for ok in [
            "https://trakt.tv/activate",
            "https://auth.trakt.tv/activate",
            "https://TRAKT.TV/activate",
            "https://trakt.tv:443/activate",
            "https://trakt.tv/./activate",
        ] {
            assert!(external_allowed(&u(ok)), "{ok}");
        }
        for bad in [
            "http://trakt.tv/activate",
            "http://auth.trakt.tv/activate",
            "https://trakt.tv:8443/activate",
            "https://trakt.tv:80/activate",
            "https://user@trakt.tv/activate",
            "https://trakt.tv@evil.example/activate",
            "https://trakt.tv:pw@evil.example/activate",
            "https://evil.example/activate",
            "https://evil.example/trakt.tv/activate",
            "https://trakt.tv.evil.example/activate",
            "https://evil-trakt.tv/activate",
            "https://eviltrakt.tv/activate",
            "https://www.trakt.tv/activate",
            "https://api.trakt.tv/activate",
            "https://x.auth.trakt.tv/activate",
            "https://trakt.tv./activate",
            "https://trakt.tv/activate/",
            "https://trakt.tv/activate?code=A",
            "https://trakt.tv/activate#x",
            "https://trakt.tv/",
            "https://trakt.tv/activateX",
            "https://trakt.tv/%61ctivate",
            "https://trakt.tv/activate%2f",
            "https://trakt.tv/oauth/authorize",
            "https://trakt.tv/x/../oauth",
            "https://trakt.tv%2eevil.example/activate",
            "https://trakt.tv\\@evil.example/activate",
            "https://127.0.0.1/activate",
            "https://[::1]/activate",
            "https://203.0.113.5/activate",
            "ftp://trakt.tv/activate",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///activate",
            "kapi-action:retry",
            "tauri://localhost/activate",
        ] {
            // Some of these do not even parse; an unparsable URL is never opened either.
            if let Ok(url) = Url::parse(bad) {
                assert!(!external_allowed(&url), "{bad}");
            }
        }
    }

    #[test]
    fn the_source_key_pages_are_external_targets_but_only_exactly() {
        for ok in [
            "https://www.last.fm/api/account/create",
            "https://steamcommunity.com/dev/apikey",
            "https://hardcover.app/account/api",
            "https://www.themoviedb.org/settings/api",
            "https://trakt.tv/oauth/applications/new",
            "https://STEAMCOMMUNITY.com/dev/apikey",
        ] {
            assert!(external_allowed(&u(ok)), "{ok}");
        }
        for bad in [
            "http://www.last.fm/api/account/create",
            "https://last.fm/api/account/create",
            "https://www.last.fm/api/account/create/",
            "https://www.last.fm/api/account",
            "https://www.last.fm/api/account/create?x=1",
            "https://www.last.fm.evil.example/api/account/create",
            "https://evil.example/www.last.fm/api/account/create",
            "https://steamcommunity.com/dev",
            "https://steamcommunity.com/dev/apikey#a",
            "https://steamcommunity.com:444/dev/apikey",
            "https://store.steamcommunity.com/dev/apikey",
            "https://steamcommunity.com.evil.example/dev/apikey",
            "https://hardcover.app/account",
            "https://api.hardcover.app/account/api",
            "https://hardcover.app/account/api/x",
            "https://themoviedb.org/settings/api",
            "https://www.themoviedb.org/settings/api?x=1",
            "https://www.themoviedb.org/settings",
            "https://trakt.tv/oauth/applications",
            "https://trakt.tv/oauth/applications/new/x",
            "https://auth.trakt.tv/oauth/applications/new",
            "https://user@trakt.tv/oauth/applications/new",
            // The host of one page must not unlock the path of another.
            "https://steamcommunity.com/activate",
            "https://hardcover.app/dev/apikey",
            "https://www.last.fm/dev/apikey",
        ] {
            assert!(!external_allowed(&u(bad)), "{bad}");
        }
        let core = u("http://127.0.0.1:8765");
        assert_eq!(
            decide(&core, &u("https://hardcover.app/account/api"), true),
            Nav::OpenExternal
        );
        assert_eq!(
            decide(&core, &u("https://hardcover.app/account/x"), false),
            Nav::Deny
        );
    }

    #[test]
    fn external_pages_are_opened_outside_and_never_navigated_to() {
        let core = u("http://127.0.0.1:8765");
        for shown in [false, true] {
            assert_eq!(
                decide(&core, &u("https://trakt.tv/activate"), shown),
                Nav::OpenExternal
            );
            assert_eq!(
                decide(&core, &u("https://trakt.tv/activate/x"), shown),
                Nav::Deny
            );
            assert_eq!(
                decide(&core, &u("https://example.com/activate"), shown),
                Nav::Deny
            );
        }
    }

    #[test]
    fn setup_login_url_consumes_the_code_in_one_step_on_the_core_origin() {
        let base = u("http://127.0.0.1:8799");
        let url = setup_login_url(&base, "ab-_9");
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:8799/app/local-login?code=ab-_9&step=2"
        );
        assert_eq!(url.origin(), base.origin());
    }

    #[test]
    fn follow_up_pages_open_only_from_the_app_root_of_the_core() {
        let core = u("http://127.0.0.1:8765");
        assert!(is_app_root(&core, &u("http://127.0.0.1:8765/app/")));
        assert!(is_app_root(&core, &u("http://127.0.0.1:8765/app")));
        for no in [
            "http://127.0.0.1:8765/app/giris",
            "http://127.0.0.1:8765/app/local-login?code=x",
            "http://127.0.0.1:8765/app/kurulum",
            "http://127.0.0.1:8766/app/",
            "https://127.0.0.1:8765/app/",
            "tauri://localhost/kilitli.html",
        ] {
            assert!(!is_app_root(&core, &u(no)), "{no}");
        }
        assert_eq!(
            page_url(&core, REPAIR_PATH).as_str(),
            "http://127.0.0.1:8765/app/kurulum/onarim"
        );
    }

    #[test]
    fn login_and_panel_urls_stay_on_the_core_origin() {
        let base = u("http://127.0.0.1:8765");
        let login = login_url(&base, "ab-_9");
        assert_eq!(
            login.as_str(),
            "http://127.0.0.1:8765/app/local-login?code=ab-_9"
        );
        assert_eq!(login.origin(), base.origin());
        assert_eq!(panel_url(&base).as_str(), "http://127.0.0.1:8765/panel");
        let v6 = u("http://[::1]:8765");
        assert_eq!(
            login_url(&v6, "x").as_str(),
            "http://[::1]:8765/app/local-login?code=x"
        );
    }

    #[test]
    fn accepts_loopback_http() {
        for u in [
            "http://127.0.0.1:18474/app/?senaryo=dolu",
            "http://localhost:3000/",
            "http://LOCALHOST/",
            "http://[::1]:8080/x",
            "https://127.0.0.1/",
        ] {
            assert!(validate(u).is_ok(), "{u}");
        }
    }

    #[test]
    fn accepts_any_https() {
        assert!(validate("https://kapi.example.com/app/").is_ok());
        assert!(validate("https://203.0.113.5:8443/").is_ok());
    }

    #[test]
    fn rejects_the_rest() {
        for u in [
            "file:///etc/passwd",
            "data:text/html,hi",
            "javascript:alert(1)",
            "ftp://127.0.0.1/",
            "http://example.com/",
            "http://192.168.1.2/",
            "http://127.0.0.2/",
            "http://0.0.0.0/",
            "http://user@127.0.0.1/",
            "https://user:pw@example.com/",
            "http://127.0.0.1.evil.com/",
            "not a url",
            "",
        ] {
            assert!(validate(u).is_err(), "{u}");
        }
    }
}
