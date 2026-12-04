//! 7.6: the VDS panel window's navigation policy. Pure, so it can be unit tested.
//!
//! The window loads `https://<vds>/panel/` and may only ever show pages of exactly that origin:
//! scheme https, the paired host (no other subdomain, no trailing dot), the paired port, no
//! userinfo. The remote page gets no Tauri IPC (no capability file names this window, see
//! docs/MASAUSTU-UYGULAMA.md), no downloads, no permissions and no new windows. The only thing
//! that may leave it is the existing Trakt activation allowlist, handed to the system browser.

use kapi_desktop::vds::VdsOrigin;
use tauri::Url;

use crate::url_policy::external_allowed;

/// Window label; no capability grants anything to it.
pub const LABEL: &str = "vds-panel";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VdsNav {
    Allow,
    Deny,
    /// An allowlisted external page: system browser, never in this window.
    OpenExternal,
}

/// `true` when `target` is a page of exactly the paired origin.
pub fn same_origin(origin: &VdsOrigin, target: &Url) -> bool {
    target.scheme() == "https"
        && target.username().is_empty()
        && target.password().is_none()
        && target.host_str() == Some(origin.host())
        && target.port() == origin.port()
}

pub fn decide(origin: &VdsOrigin, target: &Url) -> VdsNav {
    if same_origin(origin, target) {
        VdsNav::Allow
    } else if external_allowed(target) {
        VdsNav::OpenExternal
    } else {
        VdsNav::Deny
    }
}

/// The page the window opens: `https://<vds>/panel/` for a plain origin, or (K36) the one-click
/// login page `https://<vds>/panel/grant-login?code=<code>` of that same origin. `None` if the
/// text is neither (the shell re-checks what the tray passed, so a bad value never opens a
/// window). The login URL holds a single-use code: it is never printed or logged.
pub fn start_url(target_text: &str) -> Option<(VdsOrigin, Url)> {
    if let Ok(origin) = VdsOrigin::from_origin(target_text) {
        let url = Url::parse(&origin.panel_url()).ok()?;
        return same_origin(&origin, &url).then_some((origin, url));
    }
    let origin = kapi_desktop::vds::target_origin(target_text)?;
    let url = Url::parse(target_text).ok()?;
    same_origin(&origin, &url).then_some((origin, url))
}

/// `true` for the one-click login page (the open window must navigate to it even when the
/// origin did not change).
pub fn is_login(url: &Url) -> bool {
    url.path() == kapi_desktop::vds::GRANT_LOGIN_PATH
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn origin(text: &str) -> VdsOrigin {
        VdsOrigin::from_origin(text).unwrap()
    }

    #[test]
    fn start_url_is_the_panel_of_the_origin() {
        let (o, url) = start_url("https://vds.example.com").unwrap();
        assert_eq!(url.as_str(), "https://vds.example.com/panel/");
        assert_eq!(o.display(), "vds.example.com");
        let (_, url) = start_url("https://vds.example.com:8443").unwrap();
        assert_eq!(url.as_str(), "https://vds.example.com:8443/panel/");
        for bad in [
            "http://vds.example.com",
            "https://vds.example.com/panel",
            "https://u@vds.example.com",
            "https://127.0.0.1:8765",
            "",
        ] {
            assert!(start_url(bad).is_none(), "{bad:?} opened");
        }
    }

    #[test]
    fn the_one_click_login_page_of_the_origin_is_a_start_url_and_nothing_else_is() {
        let code = "A".repeat(43);
        let good = format!("https://vds.example.com/panel/grant-login?code={code}");
        let (o, url) = start_url(&good).unwrap();
        assert_eq!(
            (o.display().as_str(), url.as_str()),
            ("vds.example.com", good.as_str())
        );
        assert!(is_login(&url));
        assert!(!is_login(&start_url("https://vds.example.com").unwrap().1));
        // the navigation policy still allows exactly this origin (the page redirects within it)
        assert_eq!(decide(&o, &url), VdsNav::Allow);
        for bad in [
            format!("https://vds.example.com/panel/grant-login?code={code}&x=1"),
            format!("https://vds.example.com/panel/other?code={code}"),
            format!("http://vds.example.com/panel/grant-login?code={code}"),
            format!("https://u@vds.example.com/panel/grant-login?code={code}"),
            format!("https://127.0.0.1:8765/panel/grant-login?code={code}"),
            format!("https://vds.example.com/panel/grant-login?code={code}#f"),
        ] {
            assert!(start_url(&bad).is_none(), "{bad} opened");
        }
    }

    #[test]
    fn only_the_exact_origin_is_allowed() {
        let o = origin("https://vds.example.com");
        for ok in [
            "https://vds.example.com/panel/",
            "https://vds.example.com/api/x?y=1#z",
            "https://VDS.example.com:443/panel/",
        ] {
            assert_eq!(decide(&o, &u(ok)), VdsNav::Allow, "{ok}");
        }
        for bad in [
            "http://vds.example.com/panel/",
            "https://vds.example.com:8443/panel/",
            "https://other.example.com/panel/",
            "https://sub.vds.example.com/panel/",
            "https://example.com/",
            "https://vds.example.com.evil.example/",
            "https://vds.example.com.@evil.example/",
            "https://user@vds.example.com/panel/",
            "https://vds.example.com@evil.example/",
            "https://vds.example.com./panel/",
            "wss://vds.example.com/",
            "file:///etc/passwd",
            "data:text/html,x",
            "javascript:alert(1)",
            "about:blank",
            "blob:https://vds.example.com/1",
            "tauri://localhost/index.html",
            "kapi-action:panel",
            "http://127.0.0.1:8765/app/",
        ] {
            assert_eq!(decide(&o, &u(bad)), VdsNav::Deny, "{bad}");
        }
    }

    #[test]
    fn a_non_default_port_must_match_exactly() {
        let o = origin("https://vds.example.com:8443");
        assert_eq!(
            decide(&o, &u("https://vds.example.com:8443/x")),
            VdsNav::Allow
        );
        assert_eq!(decide(&o, &u("https://vds.example.com/x")), VdsNav::Deny);
        assert_eq!(
            decide(&o, &u("https://vds.example.com:8444/x")),
            VdsNav::Deny
        );
    }

    #[test]
    fn only_the_trakt_activation_pages_leave_for_the_system_browser() {
        let o = origin("https://vds.example.com");
        assert_eq!(
            decide(&o, &u("https://trakt.tv/activate")),
            VdsNav::OpenExternal
        );
        assert_eq!(
            decide(&o, &u("https://auth.trakt.tv/activate")),
            VdsNav::OpenExternal
        );
        assert_eq!(
            decide(&o, &u("https://trakt.tv/activate?x=1")),
            VdsNav::Deny
        );
        assert_eq!(decide(&o, &u("https://trakt.tv/")), VdsNav::Deny);
    }

    #[test]
    fn a_vds_called_trakt_is_still_its_own_origin_not_external() {
        // The VDS origin check comes first; the allowlist never widens it.
        let o = origin("https://trakt.tv");
        assert_eq!(decide(&o, &u("https://trakt.tv/panel/")), VdsNav::Allow);
    }

    /// The remote page's isolation rests on configuration, not code: no capability grants IPC to
    /// any window, the global Tauri object is off and no window is declared statically.
    #[test]
    fn config_grants_no_ipc_to_remote_pages() {
        let conf = include_str!("../tauri.conf.json");
        assert!(conf.contains("\"withGlobalTauri\": false"));
        assert!(conf.contains("\"windows\": []"));
        for forbidden in [
            "capabilities",
            "dangerous",
            "remote",
            "assetProtocol",
            "ignoreCertificate",
        ] {
            assert!(
                !conf.contains(forbidden),
                "tauri.conf.json mentions {forbidden}"
            );
        }
        assert!(
            !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("capabilities")
                .exists(),
            "a capabilities/ directory would grant windows IPC"
        );
    }
}
