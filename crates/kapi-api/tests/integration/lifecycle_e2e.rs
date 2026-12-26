//! End-to-end synthetic lifecycle & hybrid-role acceptance tests (#03.3 and #03.6).
//!
//! No real vaults, ActivityWatch, keyring, sockets, external accounts, or home directories:
//! everything runs in-process over temporary vaults with a manual clock and a store-backed
//! `SourceHost` enforcing real `kapi_store::ownership` and `Role::allows_source` invariants.
use crate::common;
use common::{panel_dir, test_config, PanelClient, Reply, World, PASSWORD, TEST_KDF};
use kapi_api::role::Role;
use kapi_api::runner::{BoxFuture, RunnerFactory, SourceFail, SourceHost};
use kapi_api::setup::{self, SetupConfig};
use kapi_api::state::SetupMode;
use kapi_api::App;
use kapi_model::Utc;
use kapi_store::ingest::Ingest;
use kapi_store::{ownership, Database, Vault, KEYFILE_NAME};
use serde_json::{json, Map, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

const DESKTOP_DEVICE: &str = "00000000-0000-4000-8000-0000000000d1";
const SERVER_DEVICE: &str = "00000000-0000-4000-8000-0000000000a2";

const WAVE_AND_CORE_SOURCES: [&str; 5] = [
    "heroic",
    "lutris",
    "retroachievements",
    "game_scrobble",
    "lastfm",
];

/// Real `kapi_store::ownership`-backed `SourceHost` with no network access.
/// Mirrors `kapi_server::adapters::runner_factory_for(role)`: server role omits local-only
/// sources from `available()`, and mutations/tests fail with `Conflict` when not local owner.
struct StoreBackedRunner {
    db: Arc<Database>,
    ingest: Arc<Ingest>,
    role: Role,
}

impl StoreBackedRunner {
    fn factory(role: Role) -> RunnerFactory {
        Arc::new(move |db, ingest, _clock| {
            Arc::new(Self { db, ingest, role }) as Arc<dyn SourceHost>
        })
    }

    fn read_settings(&self, name: &str) -> Map<String, Value> {
        self.db
            .read(|c| c.setting_json(&format!("source:{name}")))
            .ok()
            .flatten()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    fn has_secret(&self, name: &str, key: &str) -> bool {
        self.db
            .read(|c| c.secret(&format!("source:{name}:{key}")))
            .ok()
            .flatten()
            .is_some_and(|v| !v.is_empty())
    }
}

impl SourceHost for StoreBackedRunner {
    fn available(&self) -> Vec<String> {
        ownership::SOURCES
            .iter()
            .copied()
            .filter(|name| self.role.allows_source(name))
            .map(str::to_owned)
            .collect()
    }

    fn status(&self) -> Value {
        let mut out = Map::new();
        for name in self.available() {
            let settings = self.read_settings(&name);
            let enabled = settings
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let local = ownership::is_local(&self.db, &name).unwrap_or(false);
            let (state, reason) = if !local {
                ("off", json!("collected_elsewhere"))
            } else if enabled {
                ("ok", Value::Null)
            } else {
                ("off", Value::Null)
            };
            out.insert(
                name.clone(),
                json!({
                    "name": name,
                    "enabled": enabled && local,
                    "state": state,
                    "last_sync": null,
                    "reason": reason,
                    "watchers": {},
                }),
            );
        }
        Value::Object(out)
    }

    fn settings(&self, name: &str) -> Value {
        let mut map = self.read_settings(name);
        if self.has_secret(name, "api_key") {
            // Raw secret is intentionally exposed here so the API layer's `safe_settings` filter
            // is also exercised end-to-end.
            map.insert(
                "api_key".into(),
                self.db
                    .read(|c| c.secret(&format!("source:{name}:api_key")))
                    .ok()
                    .flatten()
                    .map(|s| Value::String(s.as_str().to_owned()))
                    .unwrap_or(Value::Null),
            );
            map.insert("api_key_set".into(), json!(true));
        } else {
            map.insert("api_key_set".into(), json!(false));
        }
        Value::Object(map)
    }

    fn ownership(&self, name: &str) -> Option<Value> {
        ownership::describe(&self.db, name).ok()
    }

    fn set_settings(&self, name: &str, incoming: &Value) -> Result<(), SourceFail> {
        if !ownership::is_local(&self.db, name).unwrap_or(false) {
            return Err(SourceFail::Conflict);
        }
        let Some(patch) = incoming.as_object() else {
            return Err(SourceFail::Invalid);
        };
        let mut current = self.read_settings(name);
        let mut secret_update: Option<Option<String>> = None;
        for (key, value) in patch {
            if key == "api_key" {
                secret_update = Some(value.as_str().map(str::to_owned));
                continue;
            }
            current.insert(key.clone(), value.clone());
        }
        let res = self.db.transaction(|c| {
            c.put_setting_json(&format!("source:{name}"), &Value::Object(current))?;
            if let Some(val) = secret_update {
                let secret_key = format!("source:{name}:api_key");
                match val {
                    Some(secret) if !secret.is_empty() => c.set_secret(&secret_key, &secret)?,
                    _ => {
                        c.execute("DELETE FROM secrets WHERE name = ?", [secret_key])?;
                    }
                }
            }
            Ok(())
        });
        res.map_err(|_| SourceFail::Invalid)
    }

    fn reload<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn purge(&self, name: &str) -> usize {
        self.ingest.delete_source_data(name).unwrap_or(0)
    }

    fn test_connection<'a>(
        &'a self,
        name: &'a str,
        _candidate: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        let local = ownership::is_local(&self.db, name).unwrap_or(false);
        Some(Box::pin(async move {
            if !local {
                return Err(SourceFail::Conflict);
            }
            Ok(json!({"ok": true, "reason": null}))
        }))
    }

    fn transfer<'a>(
        &'a self,
        name: &'a str,
        action: &'a str,
        value: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        let name = name.to_owned();
        let db = Arc::clone(&self.db);
        Some(Box::pin(async move {
            let result = match (action, value) {
                ("release", Value::String(target)) => ownership::release(&db, &name, &target),
                ("claim", record) => ownership::claim(&db, &name, &record),
                _ => return Err(SourceFail::Invalid),
            };
            result.map_err(|err| match err {
                kapi_store::Error::Conflict(_) => SourceFail::Conflict,
                _ => SourceFail::Invalid,
            })
        }))
    }

    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Node {
    world: World,
    panel: PanelClient,
    folder: tempfile::TempDir,
}

impl Node {
    async fn desktop(device: &'static str) -> Self {
        let world = World::with(common::Options {
            configure: Some(Box::new(move |config| {
                config.device.id_source = Some(Arc::new(move || Ok(device.to_owned())));
                config.set_role(Role::Desktop, None);
                config.runner_factory = Some(StoreBackedRunner::factory(Role::Desktop));
            })),
            ..Default::default()
        });
        world.unlock().await;
        let panel = world.panel_login(PASSWORD).await;
        Self {
            world,
            panel,
            folder: tempfile::tempdir().unwrap(),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Reply {
        self.panel
            .call_checked(&self.world, method, path, body)
            .await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.call("POST", path, Some(body)).await
    }

    async fn ok(&self, path: &str, body: Value) -> Value {
        let reply = self.post(path, body).await;
        assert_eq!(reply.status, 200, "{path}: {}", reply.json());
        reply.json()
    }

    fn folder(&self) -> String {
        self.folder.path().to_str().unwrap().to_owned()
    }
}

fn build_server_pending(device: &'static str) -> (World, tempfile::TempDir, String) {
    let data = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(Utc::parse(common::AT).unwrap().micros()));
    let code = setup::generate_code().unwrap();
    let vault = Vault::pending(data.path()).unwrap();
    let mut config = test_config(data.path(), runtime.path(), &clock);
    config.device.id_source = Some(Arc::new(move || Ok(device.to_owned())));
    config.set_role(Role::Server, None);
    config.setup = Some(SetupMode::Code(SetupConfig {
        code: code.clone(),
        kdf: TEST_KDF,
        log: Arc::new(|_| {}),
    }));
    config.sync.server_sync_folder =
        Some(folder.path().join("senkron").to_str().unwrap().to_owned());
    config.runner_factory = Some(StoreBackedRunner::factory(Role::Server));
    (
        World {
            app: App::new(vault, config),
            clock,
            data,
            runtime,
        },
        folder,
        code,
    )
}

fn restart_app(world: &mut World, role: Role, device: &'static str) {
    let sync_folder = world.app.state.cfg.sync.server_sync_folder.clone();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let vault = Vault::open(world.data.path()).unwrap();
    let mut config = test_config(world.data.path(), runtime.path(), &world.clock);
    config.device.id_source = Some(Arc::new(move || Ok(device.to_owned())));
    config.panel_dir = Some(panel_dir());
    config.set_role(role, None);
    config.sync.server_sync_folder = sync_folder;
    config.runner_factory = Some(StoreBackedRunner::factory(role));
    world.app = App::new(vault, config);
    world.runtime = runtime;
}

fn synthetic_source_settings(name: &str) -> Value {
    match name {
        "heroic" => json!({"enabled": true, "poll_seconds": 300}),
        "lutris" => json!({"enabled": true, "poll_seconds": 300}),
        "retroachievements" => json!({
            "enabled": true,
            "username": "synthetic-ra-user",
            "api_key": "RA_SYNTHETIC_SECRET",
            "poll_seconds": 180
        }),
        "game_scrobble" => json!({"enabled": true, "now_ttl_seconds": 7200}),
        "lastfm" => json!({
            "enabled": true,
            "username": "synthetic-lfm-user",
            "api_key": "LFM_SYNTHETIC_SECRET",
            "poll_seconds": 60
        }),
        other => panic!("unexpected source {other}"),
    }
}

/// #03.3 (empty vault): first-run setup -> vault creation + recovery key -> lock -> unlock ->
/// add existing and Wave 1-2 sources -> lock -> unlock -> verify all source settings persist.
#[tokio::test(flavor = "multi_thread")]
async fn first_run_create_lock_unlock_and_add_sources_empty_vault() {
    let device = DESKTOP_DEVICE;
    let (mut world, _folder, code) = build_server_pending(device);

    // First-run gate: setup required, timeline refused with 503 SETUP_REQUIRED.
    let status = world.send("GET", "/v1/setup", &[], None).await;
    assert_eq!(status.status, 200);
    assert_eq!(
        status.json(),
        json!({"setup_required": true, "code_active": true})
    );
    let gated = world.send("GET", "/v1/timeline", &[], None).await;
    assert_eq!(gated.status, 503);
    assert_eq!(gated.json()["code"], "SETUP_REQUIRED");

    // Create vault via first-run setup.
    let created = world
        .send(
            "POST",
            "/v1/setup",
            &[],
            Some(json!({
                "code": code,
                "password": PASSWORD,
                "device_name": "İlk Kurulum",
                "timezone": "Europe/Istanbul",
            })),
        )
        .await;
    assert_eq!(created.status, 200, "{}", created.json());
    let recovery = created.json()["recovery_key"].as_str().unwrap().to_owned();
    assert!(recovery.len() >= 20);
    assert!(world.data.path().join(KEYFILE_NAME).exists());
    assert!(world.data.path().join("kapi.db").exists());

    // Vault starts locked; lock gate returns 503 LOCKED.
    let locked = world.send("GET", "/v1/timeline", &[], None).await;
    assert_eq!(locked.status, 503);
    assert_eq!(locked.json()["code"], "LOCKED");

    // Reopen on the same vault directory in desktop role to configure both local (Heroic, Lutris)
    // and cloud/intake (RetroAchievements, Game Scrobble, Last.fm) sources.
    world.app.state.shutdown().await;
    restart_app(&mut world, Role::Desktop, device);

    // Unlock and verify vault is empty.
    world.unlock().await;
    let tokens = world.tokens();
    let admin = [("Authorization", tokens.admin.as_str())];
    let timeline = world.send("GET", "/v1/timeline", &admin, None).await;
    assert_eq!(timeline.status, 200);
    assert_eq!(timeline.json()["items"].as_array().unwrap().len(), 0);

    // Add and enable existing + Wave 1-2 sources with synthetic settings (no network).
    for name in WAVE_AND_CORE_SOURCES {
        let put = world
            .send(
                "PUT",
                &format!("/v1/sources/{name}"),
                &admin,
                Some(synthetic_source_settings(name)),
            )
            .await;
        assert_eq!(put.status, 200, "{name}: {}", put.json());
        let text = String::from_utf8_lossy(&put.body);
        assert!(
            !text.contains("SYNTHETIC_SECRET"),
            "secret must never echo for {name}"
        );
        assert_eq!(put.json()["status"]["enabled"], true, "{name}");
    }

    // Lock vault -> /v1/timeline returns 503 LOCKED.
    let lock_reply = world
        .send(
            "POST",
            "/v1/lock",
            &[("Authorization", &tokens.control)],
            None,
        )
        .await;
    assert_eq!(lock_reply.status, 204);
    let after_lock = world.send("GET", "/v1/timeline", &admin, None).await;
    assert_eq!(after_lock.status, 503);
    assert_eq!(after_lock.json()["code"], "LOCKED");

    // Unlock again -> all source settings, enabled states, and secret flags are preserved.
    world.unlock().await;
    for name in WAVE_AND_CORE_SOURCES {
        let detail = world
            .send("GET", &format!("/v1/sources/{name}"), &admin, None)
            .await;
        assert_eq!(detail.status, 200, "{name}");
        let body = detail.json();
        assert_eq!(body["status"]["enabled"], true, "{name}");
        assert_eq!(body["settings"]["enabled"], true, "{name}");
        assert_eq!(body["ownership"]["local"], true, "{name}");
        if matches!(name, "lastfm" | "retroachievements") {
            assert_eq!(body["settings"]["api_key_set"], true, "{name}");
            let raw = String::from_utf8_lossy(&detail.body);
            assert!(!raw.contains("SYNTHETIC_SECRET"), "{name}");
        }
    }

    // Recovery key returned at first-run genuinely unlocks the vault.
    world.app.state.shutdown().await;
    let reopened = Vault::open(world.data.path()).unwrap();
    reopened
        .unlock_with_recovery(&recovery, "rotated-synthetic-pass-123")
        .unwrap();
}

/// #03.3 (populated vault): events + reviews + enabled sources survive lock/unlock intact,
/// while all protected routes return 503 and public routes return 404 when locked.
#[tokio::test(flavor = "multi_thread")]
async fn populated_vault_lock_unlock_preserves_data_reviews_and_sources() {
    let node = Node::desktop(DESKTOP_DEVICE).await;
    node.world.seed();
    let tokens = node.world.tokens();
    let admin = [("Authorization", tokens.admin.as_str())];
    let read = [("Authorization", tokens.read.as_str())];

    // Add two reviews (private show + private game).
    for (path, payload) in [
        (
            "/v1/reviews/show/tmdb:1399",
            json!({"title": "Yapay Dizi", "rating": 9, "body": "Sentetik not", "spoiler": false}),
        ),
        (
            "/v1/reviews/game/steam:730",
            json!({"title": "Yapay Oyun", "rating": 8, "body": "Oyun incelemesi", "spoiler": false}),
        ),
    ] {
        let reply = node.world.send("PUT", path, &admin, Some(payload)).await;
        assert_eq!(reply.status, 200, "{path}: {}", reply.json());
    }

    // Configure sources.
    for name in ["lastfm", "heroic", "retroachievements", "game_scrobble"] {
        let put = node
            .world
            .send(
                "PUT",
                &format!("/v1/sources/{name}"),
                &admin,
                Some(synthetic_source_settings(name)),
            )
            .await;
        assert_eq!(put.status, 200, "{name}");
    }

    // Snapshot counts before locking.
    let before_events = node
        .world
        .send("GET", "/v1/timeline", &read, None)
        .await
        .json()["items"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before_events, 3);
    let before_reviews = node
        .world
        .send("GET", "/v1/reviews", &read, None)
        .await
        .json()["items"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before_reviews, 2);

    // Lock the populated vault.
    let lock_reply = node
        .world
        .send(
            "POST",
            "/v1/lock",
            &[("Authorization", tokens.control.as_str())],
            None,
        )
        .await;
    assert_eq!(lock_reply.status, 204);

    // Every protected route answers 503 LOCKED while locked.
    for path in [
        "/v1/timeline",
        "/v1/reviews",
        "/v1/sources",
        "/v1/status",
        "/v1/sync/status",
        "/v1/stats/overview",
    ] {
        let reply = node.world.send("GET", path, &admin, None).await;
        assert_eq!(reply.status, 503, "{path}");
        assert_eq!(reply.json()["code"], "LOCKED", "{path}");
    }

    // Public endpoints return 404 while locked.
    for path in ["/public/now", "/public/timeline", "/public/reviews"] {
        let reply = node.world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 404, "{path}");
    }

    // Unlock and verify events, reviews, and sources are completely preserved.
    node.world.unlock().await;

    let after_timeline = node
        .world
        .send("GET", "/v1/timeline", &read, None)
        .await
        .json();
    let items = after_timeline["items"].as_array().unwrap();
    assert_eq!(items.len(), before_events);
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"event-000001"));
    assert!(ids.contains(&"event-000002"));
    assert!(ids.contains(&"event-000003"));

    let after_reviews = node
        .world
        .send("GET", "/v1/reviews", &read, None)
        .await
        .json();
    let reviews = after_reviews["items"].as_array().unwrap();
    assert_eq!(reviews.len(), before_reviews);
    assert!(reviews
        .iter()
        .any(|r| r["title"] == "Yapay Dizi" && r["rating"] == 9));
    assert!(reviews
        .iter()
        .any(|r| r["title"] == "Yapay Oyun" && r["rating"] == 8));

    for name in ["lastfm", "heroic", "retroachievements", "game_scrobble"] {
        let detail = node
            .world
            .send("GET", &format!("/v1/sources/{name}"), &admin, None)
            .await;
        assert_eq!(detail.status, 200, "{name}");
        let body = detail.json();
        assert_eq!(body["status"]["enabled"], true, "{name}");
        assert_eq!(body["settings"]["enabled"], true, "{name}");
    }
    let ra = node
        .world
        .send("GET", "/v1/sources/retroachievements", &admin, None)
        .await
        .json();
    assert_eq!(ra["settings"]["username"], "synthetic-ra-user");
    assert_eq!(ra["settings"]["api_key_set"], true);
}

/// #03.6: desktop, server-only, and hybrid (desktop + server paired) flows.
/// Proves that after handing off `lastfm` and `retroachievements` to the server, the desktop
/// is no longer local owner (cannot collect/reconfigure), the server is the single owner,
/// replaying a handoff fails, and local-only sources (`activitywatch`, `superproductivity`,
/// `heroic`, `lutris`) stay disabled and rejected on the server.
#[tokio::test(flavor = "multi_thread")]
async fn desktop_server_and_hybrid_never_collect_same_source_on_two_devices() {
    let server_id = SERVER_DEVICE;

    // 1. Server-only first-run setup (founds a sync group automatically).
    let (server_world, server_folder, code) = build_server_pending(server_id);
    let setup_reply = server_world
        .send(
            "POST",
            "/v1/setup",
            &[],
            Some(json!({
                "code": code,
                "password": PASSWORD,
                "device_name": "Sunucu",
                "timezone": "Europe/Istanbul",
            })),
        )
        .await;
    assert_eq!(setup_reply.status, 200, "{}", setup_reply.json());
    server_world.unlock().await;
    let server_panel = server_world.panel_login(PASSWORD).await;
    let server = Node {
        world: server_world,
        panel: server_panel,
        folder: server_folder,
    };

    // Server-only: all four local-only sources are disabled and reject every mutating call.
    assert_server_rejects_local_only(&server).await;

    // 2. Pair a desktop node into the server's group (hybrid mode).
    let server_status = server.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(server_status["enabled"], true);
    assert_eq!(server_status["instance_role"], "server");

    let server_invite = server.ok("/v1/sync/invite", json!({})).await;
    let server_fp = server_invite["owner_fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();

    let desktop = Node::desktop(DESKTOP_DEVICE).await;
    let started = desktop
        .ok(
            "/v1/sync/join",
            json!({
                "folder": desktop.folder(),
                "invite": server_invite["invite"],
                "fingerprint": server_fp,
                "name": "Masaüstü",
            }),
        )
        .await;
    let sign_fp = started["sign_fingerprint"].as_str().unwrap().to_owned();
    let req_info = server
        .ok("/v1/sync/request", json!({"request": started["request"]}))
        .await;
    let pair_id = req_info["pair_id"].as_str().unwrap().to_owned();
    let offer = server
        .ok(
            "/v1/sync/approve",
            json!({"pair_id": pair_id, "fingerprint": sign_fp}),
        )
        .await;
    let confirm = desktop
        .ok("/v1/sync/join-confirm", json!({"offer": offer["offer"]}))
        .await;
    let finalized = server
        .ok("/v1/sync/finalize", json!({"confirm": confirm["confirm"]}))
        .await;
    desktop
        .ok(
            "/v1/sync/join-finish",
            json!({"complete": finalized["complete"]}),
        )
        .await;

    let d_sync = desktop.call("GET", "/v1/sync/status", None).await.json();
    let s_sync = server.call("GET", "/v1/sync/status", None).await.json();
    assert_eq!(d_sync["enabled"], true);
    assert_eq!(s_sync["enabled"], true);
    assert_eq!(d_sync["fingerprint"], s_sync["fingerprint"]);
    assert_eq!(d_sync["devices"].as_array().unwrap().len(), 2);
    assert_eq!(s_sync["devices"].as_array().unwrap().len(), 2);

    // 3. Single-owner enforcement & bidirectional handoff for `lastfm` and `retroachievements`.
    // When server founded the group and desktop joined, server owns cloud sources initially.
    for cloud in ["lastfm", "retroachievements"] {
        // Initial state: server owns it locally; desktop does not.
        let s_initial = server
            .call("GET", &format!("/v1/sources/{cloud}"), None)
            .await
            .json();
        let d_initial = desktop
            .call("GET", &format!("/v1/sources/{cloud}"), None)
            .await
            .json();
        assert_eq!(
            s_initial["ownership"]["local"], true,
            "server initial {cloud}"
        );
        assert_eq!(
            d_initial["ownership"]["local"], false,
            "desktop initial {cloud}"
        );

        // Desktop cannot configure/collect while server is owner.
        let d_denied = desktop
            .call(
                "PUT",
                &format!("/v1/sources/{cloud}"),
                Some(synthetic_source_settings(cloud)),
            )
            .await;
        assert_eq!(
            d_denied.status, 400,
            "desktop blocked before handoff {cloud}"
        );

        // Server configures and hands off to desktop.
        let s_put = server
            .call(
                "PUT",
                &format!("/v1/sources/{cloud}"),
                Some(synthetic_source_settings(cloud)),
            )
            .await;
        assert_eq!(s_put.status, 200, "server PUT {cloud}: {}", s_put.json());

        let s_release = server
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/release"),
                Some(json!({"target": DESKTOP_DEVICE})),
            )
            .await;
        assert_eq!(
            s_release.status,
            200,
            "server release {cloud}: {}",
            s_release.json()
        );
        let to_desktop = s_release.json();
        assert_eq!(to_desktop["source"], cloud);
        assert_eq!(to_desktop["issuer"], server_id);
        assert_eq!(to_desktop["target"], DESKTOP_DEVICE);
        let gen1 = to_desktop["generation"].as_i64().unwrap();
        assert!(gen1 >= 1);

        // Server is no longer owner: disabled, secret wiped, cannot be re-enabled.
        let s_after = server
            .call("GET", &format!("/v1/sources/{cloud}"), None)
            .await
            .json();
        assert_eq!(
            s_after["ownership"]["local"], false,
            "server released {cloud}"
        );
        assert_eq!(s_after["ownership"]["owner"], Value::Null, "{cloud}");
        assert_eq!(s_after["settings"]["enabled"], false, "{cloud}");
        assert_eq!(s_after["settings"]["api_key_set"], false, "{cloud}");
        let s_blocked = server
            .call(
                "PUT",
                &format!("/v1/sources/{cloud}"),
                Some(json!({"enabled": true})),
            )
            .await;
        assert_eq!(s_blocked.status, 400, "server must not re-enable {cloud}");

        // Desktop claims the handoff record -> single owner.
        let d_claim = desktop
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/claim"),
                Some(to_desktop.clone()),
            )
            .await;
        assert_eq!(
            d_claim.status,
            200,
            "desktop claim {cloud}: {}",
            d_claim.json()
        );
        assert_eq!(d_claim.json()["local"], true, "{cloud}");
        assert_eq!(d_claim.json()["owner"], DESKTOP_DEVICE, "{cloud}");
        assert_eq!(d_claim.json()["generation"], gen1, "{cloud}");

        // Replaying the same handoff record fails with 409.
        let d_replay = desktop
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/claim"),
                Some(to_desktop),
            )
            .await;
        assert_eq!(d_replay.status, 409, "replayed to_desktop {cloud}");

        // Desktop enables & hands back to server.
        let d_put = desktop
            .call(
                "PUT",
                &format!("/v1/sources/{cloud}"),
                Some(synthetic_source_settings(cloud)),
            )
            .await;
        assert_eq!(d_put.status, 200, "desktop PUT {cloud}: {}", d_put.json());

        let d_release = desktop
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/release"),
                Some(json!({"target": server_id})),
            )
            .await;
        assert_eq!(
            d_release.status,
            200,
            "desktop release {cloud}: {}",
            d_release.json()
        );
        let to_server = d_release.json();
        assert_eq!(to_server["source"], cloud);
        assert_eq!(to_server["issuer"], DESKTOP_DEVICE);
        assert_eq!(to_server["target"], server_id);
        let gen2 = to_server["generation"].as_i64().unwrap();
        assert!(gen2 > gen1);

        // Desktop is no longer local owner: disabled, secret wiped, cannot be re-enabled.
        let d_detail = desktop
            .call("GET", &format!("/v1/sources/{cloud}"), None)
            .await
            .json();
        assert_eq!(d_detail["ownership"]["local"], false, "{cloud}");
        assert_eq!(d_detail["ownership"]["owner"], Value::Null, "{cloud}");
        assert_eq!(d_detail["settings"]["enabled"], false, "{cloud}");
        assert_eq!(d_detail["settings"]["api_key_set"], false, "{cloud}");
        let d_blocked = desktop
            .call(
                "PUT",
                &format!("/v1/sources/{cloud}"),
                Some(json!({"enabled": true})),
            )
            .await;
        assert_eq!(d_blocked.status, 400, "desktop must not re-enable {cloud}");

        // Server claims back -> single owner.
        let s_claim = server
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/claim"),
                Some(to_server.clone()),
            )
            .await;
        assert_eq!(
            s_claim.status,
            200,
            "server claim {cloud}: {}",
            s_claim.json()
        );
        let s_ownership = s_claim.json();
        assert_eq!(s_ownership["local"], true, "{cloud}");
        assert_eq!(s_ownership["owner"], server_id, "{cloud}");
        assert_eq!(s_ownership["generation"], gen2, "{cloud}");

        // Replaying the same handoff record on server fails with 409.
        let s_replay = server
            .call(
                "POST",
                &format!("/v1/sources/{cloud}/claim"),
                Some(to_server),
            )
            .await;
        assert_eq!(s_replay.status, 409, "replayed to_server {cloud}");

        // Server owns the source again, still disabled with no secrets transferred.
        let s_detail = server
            .call("GET", &format!("/v1/sources/{cloud}"), None)
            .await
            .json();
        assert_eq!(s_detail["ownership"]["local"], true, "{cloud}");
        assert_eq!(s_detail["settings"]["enabled"], false, "{cloud}");
        assert_eq!(s_detail["settings"]["api_key_set"], false, "{cloud}");
    }

    // 4. Local-only sources stay disabled and rejected on the paired server too.
    assert_server_rejects_local_only(&server).await;
}

async fn assert_server_rejects_local_only(node: &Node) {
    let list = node.call("GET", "/v1/sources", None).await;
    assert_eq!(list.status, 200);
    let items = list.json();
    for local in Role::local_only_sources() {
        let entry = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == local)
            .unwrap_or_else(|| panic!("missing local source {local} in server list"));
        assert_eq!(entry["server_role_disabled"], true, "{local}");
        assert_eq!(entry["enabled"], false, "{local}");
        assert_eq!(entry["status"]["reason"], "server_role", "{local}");

        let put = node
            .call(
                "PUT",
                &format!("/v1/sources/{local}"),
                Some(json!({"enabled": true})),
            )
            .await;
        assert_eq!(put.status, 409, "PUT {local}");
        assert_eq!(
            put.json()["code"],
            "SERVER_ROLE_LOCAL_SOURCE",
            "PUT {local}"
        );

        let test = node
            .call(
                "POST",
                &format!("/v1/sources/{local}/test"),
                Some(json!({})),
            )
            .await;
        assert_eq!(test.status, 409, "test {local}");
        assert_eq!(test.json()["code"], "SERVER_ROLE_LOCAL_SOURCE");

        let del = node
            .call("DELETE", &format!("/v1/sources/{local}/data"), None)
            .await;
        assert_eq!(del.status, 409, "DELETE {local}");
        assert_eq!(del.json()["code"], "SERVER_ROLE_LOCAL_SOURCE");

        let rel = node
            .call(
                "POST",
                &format!("/v1/sources/{local}/release"),
                Some(json!({"target": DESKTOP_DEVICE})),
            )
            .await;
        assert_eq!(rel.status, 409, "release {local}");
        assert_eq!(rel.json()["code"], "SERVER_ROLE_LOCAL_SOURCE");
    }
}
