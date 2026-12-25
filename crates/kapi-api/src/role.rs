//! The process role of `kapi serve` (roadmap 6.1): which machine this instance runs on.
//!
//! Not to be confused with `kapi_sync::Role` / `kapi_sync_io::DeviceRole`: those describe a
//! device's role inside a sync group (persistent protocol), this is the role of the process.
//!
//! The update check (`Config::update`) exists in both roles (the server answers with the Docker
//! instruction), so it is not a role capability.

/// Which machine `kapi serve` runs on. `Desktop` is the default and keeps every behaviour
/// unchanged. `Server` is the VDS role: cloud collectors only, no ActivityWatch, Super
/// Productivity or tray, meant to sit behind a reverse proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    Desktop,
    Server,
}

impl Role {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "desktop" => Some(Self::Desktop),
            "server" => Some(Self::Server),
            _ => None,
        }
    }

    /// `"desktop"` or `"server"`: non-secret, already implied by how the instance is deployed.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Server => "server",
        }
    }

    /// Collectors that read this machine (ActivityWatch, Super Productivity, Heroic, Lutris):
    /// the server role never collects them (K5: they are listed as `server_role_disabled`,
    /// every mutating route answers `409 SERVER_ROLE_LOCAL_SOURCE`; data arrives by sync).
    pub fn local_only_sources() -> [&'static str; 4] {
        kapi_store::ownership::LOCAL_ONLY_SOURCES
    }

    pub fn collects_local_sources(self) -> bool {
        self == Self::Desktop
    }

    pub fn allows_source(self, name: &str) -> bool {
        self.collects_local_sources() || kapi_store::ownership::server_may_own(name)
    }

    /// K5: whether `name` is listed as disabled on this process role (local-only on `Server`).
    pub fn is_local_disabled(self, name: &str) -> bool {
        !self.collects_local_sources() && Self::local_only_sources().contains(&name)
    }

    pub fn has_tray(self) -> bool {
        self == Self::Desktop
    }

    /// 6.4: every role can push to a configured target; only the server receives pushes.
    pub fn receives_push(self) -> bool {
        self == Self::Server
    }

    /// K59: anonymous pairing relay (`/v1/sync/pair/*`) runs on the server (VDS) role only.
    pub fn relays_pairing(self) -> bool {
        self == Self::Server
    }

    /// K36: one-click VDS panel grants are issued and redeemed on the server role only.
    pub fn issues_panel_grants(self) -> bool {
        self == Self::Server
    }

    /// 7.3: passwordless local login (`/app` loopback shell) belongs to the desktop role only.
    pub fn allows_local_login(self) -> bool {
        self == Self::Desktop
    }

    /// K31: the VDS keeps its own sealed packets available for pulling members.
    pub fn serves_packets(self) -> bool {
        self == Self::Server
    }

    /// First-run setup of the server founds the sync group right away.
    pub fn founds_group_on_setup(self) -> bool {
        self == Self::Server
    }

    /// Sync folder of a group founded during first-run setup when `Config::server_sync_folder`
    /// is unset (same value as the panel's `DEFAULT_FOLDER`); the desktop founds no group.
    pub fn default_sync_folder(self) -> Option<&'static str> {
        match self {
            Self::Server => Some("/data/senkron"),
            Self::Desktop => None,
        }
    }

    /// `--setup`: the coded first-run setup belongs to the server.
    pub fn allows_setup_code(self) -> bool {
        self == Self::Server
    }

    /// `--setup-app`: the desktop first-run wizard belongs to the desktop.
    pub fn allows_setup_app(self) -> bool {
        self == Self::Desktop
    }

    /// Only the desktop machine has a keyring, systemd and installed hints to offer.
    pub fn has_desktop_host(self) -> bool {
        self == Self::Desktop
    }

    /// K4: only the desktop machine may unlock with a stored device key; the server
    /// unlocks with the web password (or local unlock socket) only.
    pub fn unlocks_with_device(self) -> bool {
        self == Self::Desktop
    }

    /// Device role recorded in the sync control chain when this process founds a new group.
    pub fn group_device_role(self) -> kapi_store::sync_control::Role {
        match self {
            Self::Desktop => kapi_store::sync_control::Role::Desktop,
            Self::Server => kapi_store::sync_control::Role::Server,
        }
    }

    /// The sync group a first-run setup founds on this role, if any.
    pub(crate) fn setup_group(
        self,
        configured_folder: Option<String>,
        at: kapi_model::Utc,
    ) -> Option<crate::setup::GroupSeed> {
        if !self.founds_group_on_setup() {
            return None;
        }
        let folder = configured_folder.or_else(|| self.default_sync_folder().map(str::to_owned))?;
        Some(crate::setup::GroupSeed {
            founder: self.group_device_role(),
            folder,
            at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Config;

    #[test]
    fn parse_and_names() {
        assert_eq!(Role::parse("desktop"), Some(Role::Desktop));
        assert_eq!(Role::parse("server"), Some(Role::Server));
        assert_eq!(Role::parse("x"), None);
        assert_eq!(Role::Desktop.as_str(), "desktop");
        assert_eq!(Role::Server.as_str(), "server");
        assert_eq!(Role::default(), Role::Desktop);
    }

    #[test]
    fn capabilities_follow_the_role() {
        assert!(Role::Server.receives_push() && Role::Server.serves_packets());
        assert!(!Role::Desktop.receives_push() && !Role::Desktop.serves_packets());
        assert!(Role::Server.relays_pairing() && !Role::Desktop.relays_pairing());
        assert!(Role::Server.issues_panel_grants() && !Role::Desktop.issues_panel_grants());
        assert!(Role::Desktop.allows_local_login() && !Role::Server.allows_local_login());
        assert!(Role::Server.founds_group_on_setup() && Role::Server.allows_setup_code());
        assert!(Role::Desktop.allows_setup_app() && !Role::Server.allows_setup_app());
        assert!(Role::Desktop.has_desktop_host() && !Role::Server.has_desktop_host());
        assert!(Role::Desktop.has_tray() && !Role::Server.has_tray());
        assert!(Role::Desktop.collects_local_sources() && !Role::Server.collects_local_sources());
        assert!(Role::Desktop.unlocks_with_device() && !Role::Server.unlocks_with_device());
    }

    #[test]
    fn default_sync_folder_belongs_to_the_server() {
        assert_eq!(Role::Server.default_sync_folder(), Some("/data/senkron"));
        assert_eq!(Role::Desktop.default_sync_folder(), None);
    }

    #[test]
    fn group_device_role_maps_the_process_role() {
        assert_eq!(
            Role::Desktop.group_device_role(),
            kapi_store::sync_control::Role::Desktop
        );
        assert_eq!(
            Role::Server.group_device_role(),
            kapi_store::sync_control::Role::Server
        );
    }

    #[test]
    fn setup_group_combines_role_folder_and_founder() {
        let at = kapi_model::Utc::parse("2026-11-15T12:30:00Z").unwrap();
        assert_eq!(
            Role::Server.setup_group(None, at),
            Some(crate::setup::GroupSeed {
                founder: kapi_store::sync_control::Role::Server,
                folder: "/data/senkron".into(),
                at,
            })
        );
        assert_eq!(
            Role::Server.setup_group(Some("/tmp/ozel".into()), at),
            Some(crate::setup::GroupSeed {
                founder: kapi_store::sync_control::Role::Server,
                folder: "/tmp/ozel".into(),
                at,
            })
        );
        assert_eq!(Role::Desktop.setup_group(None, at), None);
        assert_eq!(
            Role::Desktop.setup_group(Some("/tmp/ozel".into()), at),
            None
        );
    }

    #[test]
    fn local_sources_are_refused_only_on_the_server() {
        for name in Role::local_only_sources() {
            assert!(Role::Desktop.allows_source(name));
            assert!(!Role::Server.allows_source(name));
        }
        assert!(Role::Server.allows_source("lastfm"));
    }

    struct NoHost;
    impl crate::device_key::DesktopHost for NoHost {
        fn keyring_available(&self) -> bool {
            false
        }
        fn enroll_device(
            &self,
            _vault: &kapi_store::Vault,
            _identity: &str,
        ) -> Result<(), crate::device_key::HostFail> {
            Err(crate::device_key::HostFail::Unavailable)
        }
        fn systemd_user_available(&self) -> bool {
            false
        }
        fn installed_hints(&self) -> crate::device_key::InstalledHints {
            Default::default()
        }
    }

    #[test]
    fn set_role_wires_the_config() {
        let mut cfg = Config::new("/nonexistent");
        cfg.set_role(Role::Server, Some(std::sync::Arc::new(NoHost)));
        assert_eq!(cfg.role(), Role::Server);
        assert_eq!(cfg.instance_role(), "server");
        assert!(cfg.device.desktop_host.is_none());
        assert!(cfg.sync.worker.serve_packets);
        cfg.set_role(Role::Desktop, None);
        assert_eq!(cfg.instance_role(), "desktop");
        assert!(!cfg.sync.worker.serve_packets);
    }

    #[test]
    fn apply_role_invariants_enforces_all_fields_in_app_state() {
        let dir = tempfile::tempdir().unwrap();
        let kdf = kapi_store::KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        let log: crate::setup::SetupLog = std::sync::Arc::new(|_| {});

        // Server role drops desktop-only fields even when populated after set_role, and builds
        // the live push receiver gate from `Role::receives_push`.
        let mut server_cfg = Config::new(dir.path());
        server_cfg.set_role(Role::Server, None);
        server_cfg.device.desktop_host = Some(std::sync::Arc::new(NoHost));
        server_cfg.device.unlock = Some(std::sync::Arc::new(|_| Ok(())));
        server_cfg.setup = Some(crate::state::SetupMode::App(
            crate::wizard::AppSetupConfig {
                kdf,
                log: std::sync::Arc::clone(&log),
                keys_exist: false,
            },
        ));
        server_cfg.sync.worker.serve_packets = false;
        let server_state = crate::state::AppState::new(
            kapi_store::Vault::pending(dir.path()).unwrap(),
            server_cfg,
        );
        assert!(server_state.cfg.device.desktop_host.is_none());
        assert!(server_state.cfg.device.unlock.is_none());
        assert!(server_state.app_setup_phase().is_none());
        assert!(server_state.cfg.sync.worker.serve_packets);
        assert!(server_state.sync_receiver.is_some());

        // Desktop role drops server-only fields even when set_role was skipped, and has no
        // push receiver gate.
        let mut desktop_cfg = Config::new(dir.path());
        desktop_cfg.setup = Some(crate::state::SetupMode::Code(crate::setup::SetupConfig {
            code: "ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23-4567".into(),
            kdf,
            log,
        }));
        desktop_cfg.sync.worker.serve_packets = true;
        desktop_cfg.device.unlock = Some(std::sync::Arc::new(|_| Ok(())));
        let desktop_state = crate::state::AppState::new(
            kapi_store::Vault::pending(dir.path()).unwrap(),
            desktop_cfg,
        );
        assert!(!desktop_state.setup_active());
        assert!(desktop_state.sync_receiver.is_none());
        assert!(!desktop_state.cfg.sync.worker.serve_packets);
        assert!(desktop_state.cfg.device.unlock.is_some());
    }
}
