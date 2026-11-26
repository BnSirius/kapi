//! Which URLs the shell may load. Pure, so it can be unit tested.

use tauri::Url;

/// What a navigation inside the window may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Allow,
    Deny,
    /// A link on one of the local pages that asks the shell to do something (no IPC involved).
    Action(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Retry,
    /// Open the core's management panel in the default browser.
    OpenPanel,
}

/// Navigation is locked to the core's origin. The local error pages (`tauri://localhost`, only
/// while one is shown) may link to `kapi-action:retry` / `kapi-action:panel`.
pub fn decide(core: &Url, target: &Url, local_page_shown: bool) -> Nav {
    if target.origin() == core.origin() {
        return Nav::Allow;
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
