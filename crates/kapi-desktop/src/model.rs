//! GUI-free, content-free tray state.
use crate::startup::LoginStartupState;
use serde_json::Value;
use std::net::IpAddr;

/// `activitywatch` label while the core reports no ActivityWatch source at all: the tray then hides
/// the ActivityWatch line (nothing to say about a source the user never set up).
pub const AW_NOT_CONFIGURED: &str = "Yapılandırılmadı";
/// `activitywatch` label for an enabled ActivityWatch that is unreachable or has no watcher.
pub const AW_PROBLEM: &str = "Ulaşılamıyor ya da izleyici çalışmıyor";

pub const POLL_SECONDS: u64 = 5;
/// How often the tray asks its local core for the cached update status (the core, not the tray,
/// talks to GitHub; this call stays on loopback).
pub const UPDATE_POLL_SECONDS: u64 = 900;
/// How often the tray asks its local core which VDS is paired (loopback only, 7.6).
pub const VDS_POLL_SECONDS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unreachable,
    Locked,
    Paused,
    Active,
    Degraded,
    AuthError,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub kind: Kind,
    pub activitywatch: String,
    pub action_failed: bool,
}

impl Kind {
    /// The core's identity was proven for this state, so its panel URL may be handed to the
    /// browser. A locked core is verified (the panel shows the unlock form); an unreachable or
    /// unverified one is not: another local user could be listening on the same loopback port.
    pub fn panel_openable(self) -> bool {
        !matches!(self, Kind::Unreachable | Kind::Unverified)
    }
}

impl TrayState {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            activitywatch: "Bilinmiyor".to_owned(),
            action_failed: false,
        }
    }

    pub fn failed(kind: Kind) -> Self {
        Self {
            action_failed: true,
            ..Self::new(kind)
        }
    }

    /// Whether the ActivityWatch line is worth showing (it is not when the source is not set up).
    pub fn shows_activitywatch(&self) -> bool {
        self.activitywatch != AW_NOT_CONFIGURED
    }

    pub fn status_text(&self) -> &'static str {
        match self.kind {
            Kind::Unreachable => "kapi arka planda çalışmıyor",
            Kind::Unverified => "kapi doğrulanamadı (başka bir program yanıt veriyor olabilir)",
            Kind::Locked => "kapi kilitli (parola gerekir)",
            Kind::Paused => "Veri toplama duraklatıldı",
            Kind::Active => "kapi etkin",
            // The only source the status model reads is ActivityWatch, so it is named when it is the cause.
            Kind::Degraded if self.activitywatch == AW_PROBLEM => {
                "ActivityWatch'a ulaşılamıyor ya da izleyicisi çalışmıyor"
            }
            Kind::Degraded => "Bir kaynakta ya da bağlantıda sorun var",
            Kind::AuthError => "kapi bu tepsiyi tanımıyor (yetki hatası); kapi'yi yeniden başlat",
        }
    }

    pub fn tooltip(&self) -> String {
        let mut text = self.status_text().to_owned();
        if self.shows_activitywatch() {
            text.push_str(&format!("\nActivityWatch: {}", self.activitywatch));
        }
        if self.action_failed {
            text.push_str("\nİşlem yapılamadı. Paneli açıp durumu kontrol et.");
        }
        text
    }

    pub fn icon(&self) -> &'static str {
        if self.action_failed {
            return "error";
        }
        match self.kind {
            Kind::Unreachable | Kind::Unverified | Kind::Locked => "grey",
            Kind::Paused => "paused",
            Kind::Active => "normal",
            Kind::Degraded | Kind::AuthError => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuItem {
    pub text: String,
    pub action: &'static str,
    pub enabled: bool,
    pub minutes: Option<u32>,
    pub children: Vec<MenuItem>,
    pub checked: Option<bool>,
}

impl MenuItem {
    fn new(text: &str, action: &'static str, enabled: bool) -> Self {
        Self {
            text: text.to_owned(),
            action,
            enabled,
            ..Self::default()
        }
    }
}

pub fn menu_model(state: &TrayState, startup: &LoginStartupState) -> Vec<MenuItem> {
    let can_control = matches!(state.kind, Kind::Active | Kind::Paused | Kind::Degraded);
    let mut startup_text = "Oturum açılınca başlat".to_owned();
    match startup.enabled {
        None => startup_text.push_str(" (durum bilinmiyor)"),
        Some(false) if !startup.can_enable => {
            startup_text.push_str(&format!(" ({})", startup.reason))
        }
        _ => {}
    }
    let pause = |text: &str, minutes: Option<u32>| MenuItem {
        minutes,
        ..MenuItem::new(text, "pause", true)
    };
    let mut items = vec![
        MenuItem::new(state.status_text(), "", false),
        MenuItem::new(
            &format!("ActivityWatch: {}", state.activitywatch),
            "",
            false,
        ),
        // "Paneli aç" is the settings page (sources, tokens, export); "Kilidi aç" below is the unlock form.
        MenuItem::new("Paneli aç (kaynaklar ve ayarlar)", "panel", true),
        MenuItem {
            children: vec![
                pause("15 dk", Some(15)),
                pause("1 saat", Some(60)),
                pause("Ben açana kadar", None),
            ],
            ..MenuItem::new("Duraklat", "", can_control && state.kind != Kind::Paused)
        },
        MenuItem::new("Devam et", "resume", state.kind == Kind::Paused),
        if state.kind == Kind::Locked {
            MenuItem::new("Kilidi aç (parolayla)", "panel", true)
        } else {
            MenuItem::new("Kilitle", "lock", can_control)
        },
        MenuItem {
            checked: Some(startup.enabled == Some(true)),
            ..MenuItem::new(
                &startup_text,
                "autostart",
                startup.enabled.is_some() && (startup.enabled == Some(true) || startup.can_enable),
            )
        },
        MenuItem::new("", "separator", true),
        MenuItem::new("Tepsiden çık", "quit", true),
    ];
    // Nothing to say about an ActivityWatch the user never set up: drop its line.
    if !state.shows_activitywatch() {
        items.remove(1);
    }
    items
}

/// A newer release the core has verified (`GET /v1/update`, 7.5b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    pub version: String,
    pub security: bool,
}

/// Maps a `/v1/update` payload: `Some` only when an update is available and its version is a
/// plain version string (it ends up in a menu label, so nothing else is let through).
pub fn map_update(payload: &Value) -> Option<UpdateNotice> {
    if payload.get("update_available")?.as_bool()? {
        let version = payload.get("latest")?.as_str()?;
        let plain = !version.is_empty()
            && version.len() <= 32
            && version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
        if !plain {
            return None;
        }
        return Some(UpdateNotice {
            version: version.to_owned(),
            security: payload.get("security").and_then(Value::as_bool) == Some(true),
        });
    }
    None
}

/// The menu entry for an available update; it opens the panel's update section.
pub fn update_menu_item(notice: &UpdateNotice) -> MenuItem {
    let text = if notice.security {
        format!("Güvenlik güncellemesi var: v{}", notice.version)
    } else {
        format!("Güncelleme var: v{}", notice.version)
    };
    MenuItem::new(&text, "update", true)
}

/// 7.6: the entry that opens the paired VDS's panel window. Shown only while a VDS is paired and
/// the program can open that window (the label carries the host so it is never mistaken for the
/// local "Paneli aç").
pub fn vds_menu_item(origin: &crate::vds::VdsOrigin) -> MenuItem {
    MenuItem::new(&format!("VDS paneli ({})", origin.display()), "vds", true)
}

/// Maps a `/v1/status` payload; `None` for any shape the tray does not understand.
pub fn map_status(payload: &Value) -> Option<TrayState> {
    let kapi = payload.get("kapi")?.as_object()?;
    let sources = payload.get("sources")?.as_object()?;
    let locked = kapi.get("locked")?.as_bool()?;
    let paused = kapi.get("paused")?.as_bool()?;
    let (label, bad) = match sources.get("activitywatch") {
        None | Some(Value::Null) => (AW_NOT_CONFIGURED, false),
        Some(aw) => {
            let aw = aw.as_object()?;
            if !aw.get("enabled")?.as_bool()? {
                ("Kapalı", false)
            } else if aw.get("state").and_then(Value::as_str) == Some("ok") {
                ("Çalışıyor", false)
            } else {
                (AW_PROBLEM, true)
            }
        }
    };
    let kind = if locked {
        Kind::Locked
    } else if paused {
        Kind::Paused
    } else if bad {
        Kind::Degraded
    } else {
        Kind::Active
    };
    Some(TrayState {
        kind,
        activitywatch: label.to_owned(),
        action_failed: false,
    })
}

/// Loopback-only base URL: `http(s)://<loopback>[:port]`,
/// `localhost` pinned to 127.0.0.1, nothing else (no userinfo, path, query, fragment).
pub fn validate_base_url(value: &str) -> Result<String, &'static str> {
    const BAD: &str = "kapi adresi yalnız loopback olmalı";
    if value
        .chars()
        .any(|c| c.is_whitespace() || (c as u32) < 32 || c == '\\')
    {
        return Err(BAD);
    }
    let (scheme, rest) = value.split_once("://").ok_or(BAD)?;
    if scheme != "http" && scheme != "https" {
        return Err(BAD);
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() || rest.contains(['/', '@', '?', '#']) {
        return Err(BAD);
    }
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (host, tail) = inner.split_once(']').ok_or(BAD)?;
        let port = match tail {
            "" => None,
            _ => Some(tail.strip_prefix(':').ok_or(BAD)?),
        };
        (host, port)
    } else {
        match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        }
    };
    let port = match port {
        None => None,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            Some(p.parse::<u16>().ok().filter(|p| *p >= 1).ok_or(BAD)?)
        }
        Some(_) => return Err(BAD),
    };
    let host = if host == "localhost" {
        "127.0.0.1"
    } else {
        host
    };
    let ip: IpAddr = host.parse().map_err(|_| BAD)?;
    if !ip.is_loopback() {
        return Err(BAD);
    }
    let host = if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    Ok(format!(
        "{scheme}://{host}{}",
        port.map(|p| format!(":{p}")).unwrap_or_default()
    ))
}

pub fn server_url(host: &str, port: u16) -> Result<String, &'static str> {
    if host.chars().any(|c| "/@?#[]\\".contains(c)) {
        return Err("Geçersiz loopback adresi");
    }
    if port == 0 {
        return Err("Port 1–65535 arasında olmalı");
    }
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    validate_base_url(&format!("http://{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn update_payloads_map_to_a_notice_or_nothing() {
        let found =
            map_update(&json!({"update_available": true, "latest": "0.2.0", "security": false}));
        assert_eq!(
            found,
            Some(UpdateNotice {
                version: "0.2.0".into(),
                security: false
            })
        );
        let urgent = map_update(
            &json!({"update_available": true, "latest": "1.0.0-rc.1", "security": true}),
        );
        assert!(urgent.is_some_and(|n| n.security));
        // no update, missing/odd fields and labels that are not plain versions
        assert_eq!(
            map_update(&json!({"update_available": false, "latest": "0.2.0"})),
            None
        );
        assert_eq!(map_update(&json!({"update_available": true})), None);
        assert_eq!(
            map_update(&json!({"update_available": "yes", "latest": "1"})),
            None
        );
        for bad in ["", "1 2", "1_0", "<b>", &"9".repeat(33)] {
            assert_eq!(
                map_update(&json!({"update_available": true, "latest": bad})),
                None,
                "{bad}"
            );
        }
        // a missing security flag is not a security release
        let plain = map_update(&json!({"update_available": true, "latest": "2"})).unwrap();
        assert!(!plain.security);
    }

    #[test]
    fn vds_entry_names_the_host_and_has_its_own_action() {
        let origin = crate::vds::VdsOrigin::from_origin("https://vds.example.com:8443").unwrap();
        let item = vds_menu_item(&origin);
        assert_eq!(
            (item.text.as_str(), item.action, item.enabled),
            ("VDS paneli (vds.example.com:8443)", "vds", true)
        );
    }

    #[test]
    fn update_menu_wording_is_stronger_for_security_releases() {
        let plain = update_menu_item(&UpdateNotice {
            version: "0.2.0".into(),
            security: false,
        });
        assert_eq!(
            (plain.text.as_str(), plain.action, plain.enabled),
            ("Güncelleme var: v0.2.0", "update", true)
        );
        let urgent = update_menu_item(&UpdateNotice {
            version: "0.2.1".into(),
            security: true,
        });
        assert_eq!(urgent.text, "Güvenlik güncellemesi var: v0.2.1");
    }

    #[test]
    fn loopback_validation_matches_reference() {
        assert_eq!(
            server_url("127.0.0.1", 8765).unwrap(),
            "http://127.0.0.1:8765"
        );
        assert_eq!(
            server_url("localhost", 8765).unwrap(),
            "http://127.0.0.1:8765"
        );
        assert_eq!(server_url("::1", 8877).unwrap(), "http://[::1]:8877");
        assert_eq!(
            validate_base_url("https://127.0.0.1/").unwrap(),
            "https://127.0.0.1"
        );
        for bad in [
            "http://example.org:80",
            "http://127.0.0.1:0",
            "http://127.0.0.1:70000",
            "http://user@127.0.0.1",
            "http://127.0.0.1/path",
            "http://127.0.0.1?x",
            "http://127.0.0.1#x",
            "http://127.0.0.1:",
            "ftp://127.0.0.1",
            "http://127.0.0.1\\x",
            "http://127.0.0.1 ",
            "http://[::1]x",
            "http://10.0.0.1",
            "http://0.0.0.0:8765",
        ] {
            assert!(validate_base_url(bad).is_err(), "{bad}");
        }
        assert!(server_url("a/b", 1).is_err());
        assert!(server_url("127.0.0.1", 0).is_err());
        assert!(server_url("[::1]", 1).is_err());
    }

    fn status(locked: bool, paused: bool, aw: Value) -> Value {
        json!({"kapi": {"locked": locked, "paused": paused}, "sources": {"activitywatch": aw}})
    }

    #[test]
    fn status_mapping_prefers_locked_then_paused_then_degraded() {
        let ok = json!({"enabled": true, "state": "ok"});
        let sick = json!({"enabled": true, "state": "error"});
        let off = json!({"enabled": false});
        assert_eq!(
            map_status(&status(true, true, ok.clone())).unwrap().kind,
            Kind::Locked
        );
        assert_eq!(
            map_status(&status(false, true, sick.clone())).unwrap().kind,
            Kind::Paused
        );
        let degraded = map_status(&status(false, false, sick)).unwrap();
        assert_eq!(degraded.kind, Kind::Degraded);
        assert_eq!(degraded.activitywatch, AW_PROBLEM);
        assert_eq!(
            degraded.status_text(),
            "ActivityWatch'a ulaşılamıyor ya da izleyicisi çalışmıyor"
        );
        let active = map_status(&status(false, false, ok)).unwrap();
        assert_eq!(
            (active.kind, active.activitywatch.as_str()),
            (Kind::Active, "Çalışıyor")
        );
        assert_eq!(
            map_status(&status(false, false, off))
                .unwrap()
                .activitywatch,
            "Kapalı"
        );
        let none = json!({"kapi": {"locked": false, "paused": false}, "sources": {}});
        let unconfigured = map_status(&none).unwrap();
        assert_eq!(unconfigured.activitywatch, AW_NOT_CONFIGURED);
        // An ActivityWatch the user never set up is not mentioned at all.
        assert!(!unconfigured.shows_activitywatch());
        assert_eq!(unconfigured.tooltip(), "kapi etkin");
        let menu = menu_model(&unconfigured, &LoginStartupState::default());
        assert!(menu.iter().all(|i| !i.text.starts_with("ActivityWatch")));
        assert_eq!(menu[1].action, "panel");
        let configured = menu_model(&TrayState::new(Kind::Active), &LoginStartupState::default());
        assert!(configured[1].text.starts_with("ActivityWatch: "));
        assert_eq!(configured[2].action, "panel");
    }

    #[test]
    fn malformed_status_is_rejected() {
        for bad in [
            json!([]),
            json!({}),
            json!({"kapi": {"locked": 1, "paused": false}, "sources": {}}),
            json!({"kapi": {"locked": false}, "sources": {}}),
            json!({"kapi": {"locked": false, "paused": false}, "sources": []}),
            status(false, false, json!({"enabled": "yes"})),
            status(false, false, json!("x")),
        ] {
            assert!(map_status(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn icons_texts_and_tooltips() {
        let mut state = TrayState::new(Kind::Active);
        assert_eq!(
            (state.icon(), state.status_text()),
            ("normal", "kapi etkin")
        );
        assert_eq!(
            TrayState::new(Kind::Locked).status_text(),
            "kapi kilitli (parola gerekir)"
        );
        assert_eq!(
            TrayState::new(Kind::Paused).status_text(),
            "Veri toplama duraklatıldı"
        );
        assert_eq!(state.tooltip(), "kapi etkin\nActivityWatch: Bilinmiyor");
        state.action_failed = true;
        assert_eq!(state.icon(), "error");
        assert!(state
            .tooltip()
            .ends_with("İşlem yapılamadı. Paneli açıp durumu kontrol et."));
        for (kind, icon) in [
            (Kind::Unreachable, "grey"),
            (Kind::Unverified, "grey"),
            (Kind::Locked, "grey"),
            (Kind::Paused, "paused"),
            (Kind::Degraded, "error"),
            (Kind::AuthError, "error"),
        ] {
            assert_eq!(TrayState::new(kind).icon(), icon);
        }
    }

    fn find<'a>(menu: &'a [MenuItem], text: &str) -> &'a MenuItem {
        menu.iter().find(|i| i.text.starts_with(text)).unwrap()
    }

    #[test]
    fn menu_enables_actions_by_state() {
        let startup = LoginStartupState::default();
        let active = menu_model(&TrayState::new(Kind::Active), &startup);
        assert!(find(&active, "Duraklat").enabled);
        assert_eq!(find(&active, "Duraklat").children.len(), 3);
        assert_eq!(find(&active, "Duraklat").children[0].minutes, Some(15));
        assert!(!find(&active, "Devam et").enabled);
        assert_eq!(find(&active, "Kilitle").action, "lock");
        let paused = menu_model(&TrayState::new(Kind::Paused), &startup);
        assert!(!find(&paused, "Duraklat").enabled);
        assert!(find(&paused, "Devam et").enabled);
        let locked = menu_model(&TrayState::new(Kind::Locked), &startup);
        assert_eq!(find(&locked, "Kilidi aç").action, "panel");
        // Two different panel entries are told apart by their labels.
        assert!(find(&active, "Paneli aç")
            .text
            .contains("kaynaklar ve ayarlar"));
        assert_eq!(find(&locked, "Kilidi aç").text, "Kilidi aç (parolayla)");
        assert!(!find(&locked, "Duraklat").enabled);
        let unreachable = menu_model(&TrayState::new(Kind::Unreachable), &startup);
        assert!(!find(&unreachable, "Kilitle").enabled);
        assert_eq!(unreachable.last().unwrap().action, "quit");
        assert_eq!(unreachable[unreachable.len() - 2].action, "separator");
    }

    #[test]
    fn autostart_entry_text_and_state() {
        let state = TrayState::new(Kind::Active);
        let unknown = menu_model(
            &state,
            &LoginStartupState {
                enabled: None,
                ..Default::default()
            },
        );
        let entry = find(&unknown, "Oturum açılınca başlat");
        assert!(entry.text.ends_with("(durum bilinmiyor)") && !entry.enabled);
        let cannot = LoginStartupState {
            enabled: Some(false),
            can_enable: false,
            ..Default::default()
        };
        let entry = &menu_model(&state, &cannot)[6];
        assert!(entry.text.contains("kapi serve ile açılan tray'de") && !entry.enabled);
        assert_eq!(entry.checked, Some(false));
        let can = LoginStartupState {
            enabled: Some(false),
            can_enable: true,
            ..Default::default()
        };
        assert!(menu_model(&state, &can)[6].enabled);
        let on = LoginStartupState {
            enabled: Some(true),
            can_enable: false,
            ..Default::default()
        };
        let entry = &menu_model(&state, &on)[6];
        assert!(
            entry.enabled && entry.checked == Some(true) && entry.text == "Oturum açılınca başlat"
        );
    }
}
