//! 7.4a the desktop first-run wizard through the real server: real sockets on loopback inside
//! the isolated runner, the real `TrayClient` of the shell, the real runner with a transport that
//! reaches nothing, and an in-memory keyring. No Secret Service, systemd, window or real vault.
//! Every test shares one private `XDG_RUNTIME_DIR` (identity files are per port).
use kapi_crypto::Secret;
use kapi_desktop::client::{LoginError, SetupLoginError, SetupStage, TcpTransport, TrayClient};
use kapi_desktop::keyring::{device_unlock, Shared};
use kapi_desktop::paths::{vault_state, VaultState};
use kapi_server::adapters::RunnerHost;
use kapi_server::host::{HintDirs, SystemHost};
use kapi_server::{run, run_server_with, stdin_closed, Env, Role, ServeOptions, SetupAppOptions};
use kapi_sources::http::{BoxFuture, Request, Response, Transport, TransportError};
use kapi_sources::source::real_sleeper;
use kapi_sources::{default_sources, SourceRunner};
use kapi_store::{KdfParams, KeyringBackend, Vault, KEYFILE_NAME, SETUP_MARKER_NAME};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "kurulum-parolasi-123";
const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};
const KEY: &str = "abcdef0123456789abcdef0123456789";

fn runtime() -> &'static Path {
    use std::os::unix::fs::PermissionsExt;
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run");
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::mem::forget(dir);
        // the server writes its identity file under `$XDG_RUNTIME_DIR` (set before any server)
        std::env::set_var("XDG_RUNTIME_DIR", &path);
        path
    })
}

#[derive(Default)]
struct Memory(Mutex<HashMap<(String, String), String>>);

impl KeyringBackend for Memory {
    fn get_password(&self, s: &str, u: &str) -> kapi_store::Result<Option<Secret<String>>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(&(s.into(), u.into()))
            .cloned()
            .map(Secret::new))
    }
    fn set_password(&self, s: &str, u: &str, p: &str) -> kapi_store::Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert((s.into(), u.into()), p.into());
        Ok(())
    }
    fn delete_password(&self, s: &str, u: &str) -> kapi_store::Result<()> {
        self.0.lock().unwrap().remove(&(s.into(), u.into()));
        Ok(())
    }
}

struct Unreachable;
impl Transport for Unreachable {
    fn send(&self, _request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async { Err(TransportError("unreachable")) })
    }
}

fn runner_factory() -> kapi_api::runner::RunnerFactory {
    Arc::new(|db, ingest, clock| {
        let runner = SourceRunner::new(
            db,
            ingest,
            clock,
            Arc::new(Unreachable),
            real_sleeper(),
            default_sources(),
        );
        Arc::new(RunnerHost(Arc::new(runner))) as Arc<dyn kapi_api::runner::SourceHost>
    })
}

type Keyring = Arc<dyn Fn() -> Result<Shared, kapi_desktop::DesktopError> + Send + Sync>;

fn keyring(memory: &Arc<Memory>) -> Keyring {
    let memory = Arc::clone(memory);
    Arc::new(move || Ok(Shared(memory.clone())))
}

fn host(keyring: Keyring, systemd_exit: i32) -> Arc<dyn kapi_api::device_key::DesktopHost> {
    Arc::new(SystemHost::new(
        keyring,
        Arc::new(move |_| Ok(systemd_exit)),
        Some(HintDirs {
            path: Vec::new(),
            applications: Vec::new(),
        }),
    ))
}

fn options(
    data: &Path,
    port: u16,
    wizard: bool,
    desktop_host: Option<Arc<dyn kapi_api::device_key::DesktopHost>>,
    log: &Arc<Mutex<Vec<String>>>,
) -> ServeOptions {
    let sink = Arc::clone(log);
    ServeOptions {
        data_dir: data.to_owned(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Role::Desktop,
        allowed_hosts: vec!["rebind.example".into()],
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: Some(runner_factory()),
        media: None,
        setup: None,
        setup_app: wizard.then(|| SetupAppOptions {
            kdf: KDF,
            log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
        }),
        desktop_host,
    }
}

struct Core {
    port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start(
    options: impl FnOnce(u16) -> ServeOptions,
    unlock: Option<kapi_api::state::DeviceUnlock>,
) -> Core {
    let _ = runtime();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(run_server_with(
        options(port),
        listener,
        async {
            let _ = stopped.await;
        },
        unlock,
    ));
    Core {
        port,
        stop: Some(stop),
        server,
    }
}

impl Core {
    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.server.await.unwrap().unwrap();
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Vec<String> {
        self.head
            .lines()
            .filter_map(|l| l.split_once(": "))
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.to_owned())
            .collect()
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

async fn ask(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let extra: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let host = if headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
        String::new()
    } else {
        format!("Host: 127.0.0.1:{port}\r\n")
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\n{host}{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: head[9..12].parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

/// What the shell's client does, on a worker thread (it is blocking).
async fn shell<R: Send + 'static>(
    port: u16,
    work: impl FnOnce(&TrayClient<TcpTransport>) -> R + Send + 'static,
) -> R {
    let runtime = runtime().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let base = format!("http://127.0.0.1:{port}");
        let client =
            TrayClient::new(&base, TcpTransport::new(&base).unwrap(), Some(runtime)).unwrap();
        work(&client)
    })
    .await
    .unwrap()
}

/// The window: redeems the setup code and keeps its cookies; returns the cookie header and CSRF.
async fn window(port: u16, code: &str) -> (String, String) {
    let first = ask(
        port,
        "GET",
        &format!("/app/local-login?code={code}"),
        &[],
        "",
    )
    .await;
    assert_eq!(first.status, 200, "{}", first.head);
    assert!(first.header("set-cookie").is_empty(), "step 1 sets nothing");
    let second = ask(
        port,
        "GET",
        &format!("/app/local-login?code={code}&step=2"),
        &[],
        "",
    )
    .await;
    assert_eq!(second.status, 303, "{}", second.head);
    assert_eq!(second.header("location"), ["/app/kurulum"]);
    let cookies: Vec<String> = second
        .header("set-cookie")
        .iter()
        .map(|c| c.split(';').next().unwrap().to_owned())
        .collect();
    assert_eq!(cookies.len(), 2);
    let csrf = cookies[1].split_once('=').unwrap().1.to_owned();
    (cookies.join("; "), csrf)
}

async fn page(port: u16, cookie: &(String, String), method: &str, path: &str, body: &str) -> Reply {
    let origin = format!("http://127.0.0.1:{port}");
    ask(
        port,
        method,
        path,
        &[
            ("Cookie", &cookie.0),
            ("X-Kapi-CSRF", &cookie.1),
            ("Origin", &origin),
        ],
        body,
    )
    .await
}

// ---- the whole first open ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn first_open_creates_the_vault_enrolls_the_device_binds_sources_and_ends_in_a_normal_core() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    assert_eq!(vault_state(&data), VaultState::Missing);
    let memory = Arc::new(Memory::default());
    let log = Arc::new(Mutex::new(Vec::new()));
    let core = start(
        |port| options(&data, port, true, Some(host(keyring(&memory), 0)), &log),
        None,
    )
    .await;
    let port = core.port;

    // The shell asks the verified core: wizard? then takes a setup code.
    assert_eq!(
        shell(port, |c| c.setup_stage()).await,
        Ok(Some(SetupStage::Fresh))
    );
    assert_eq!(
        shell(port, |c| c.local_login_code()).await,
        Err(LoginError::Locked),
        "the 7.3 login is not offered to a core without a vault"
    );
    let code = shell(port, |c| c.setup_login_code()).await.unwrap();
    let cookie = window(port, &code).await;

    // another program of the same user opening the page in a browser gets nothing
    let stranger = ask(
        port,
        "POST",
        "/v1/setup",
        &[],
        &json!({"password": PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(stranger.status, 401);
    let forged = ask(
        port,
        "POST",
        "/v1/setup",
        &[
            ("Cookie", "kapi_app=x; kapi_app_csrf=y"),
            ("X-Kapi-CSRF", "y"),
        ],
        &json!({"password": PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(forged.status, 401);
    // a configured extra host name is not honoured while the wizard runs (DNS rebinding)
    let rebound = ask(port, "GET", "/v1/setup", &[("Host", "rebind.example")], "").await;
    assert_eq!(rebound.status, 400);
    assert!(!data.join(KEYFILE_NAME).exists());

    // environment (before the vault exists), then the vault
    let env = page(port, &cookie, "GET", "/v1/setup/environment", "").await;
    assert_eq!(env.status, 200, "{}", env.body);
    assert_eq!(env.json()["keyring"]["available"], true);
    assert_eq!(env.json()["systemd_user"]["available"], true);
    assert_eq!(env.json()["activitywatch"]["installed_hint"], false);
    let created = page(
        port,
        &cookie,
        "POST",
        "/v1/setup",
        &json!({"password": PASSWORD, "device_name": "Masaüstü"}).to_string(),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let recovery = created.json()["recovery_key"].as_str().unwrap().to_owned();
    assert!(data.join(SETUP_MARKER_NAME).is_file());
    assert_eq!(vault_state(&data), VaultState::Pending);
    assert_eq!(
        shell(port, |c| c.setup_stage()).await,
        Ok(Some(SetupStage::Wizard))
    );

    // device key: into the core's keyring backend, no CLI
    let enrolled = page(port, &cookie, "POST", "/v1/setup/device-key", "").await;
    assert_eq!(enrolled.status, 200, "{}", enrolled.body);
    assert_eq!(memory.0.lock().unwrap().len(), 1, "one keyring item");

    // sources: the existing routes, with the one-time history choice per card (S11 b)
    let list = page(port, &cookie, "GET", "/v1/sources", "").await;
    assert_eq!(list.status, 200, "{}", list.body);
    let names: Vec<String> = list
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"lastfm".to_owned()) && names.contains(&"trakt".to_owned()));
    let lastfm = |extra: Value| {
        let mut body = json!({"enabled": false, "username": "fixture-user", "api_key": KEY});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body.to_string()
    };
    for (what, extra, want) in [
        ("only from now on", json!({}), 200),
        (
            "last year",
            json!({"backfill_on_first_enable": "days", "backfill_days": 365}),
            200,
        ),
        (
            "everything",
            json!({"backfill_on_first_enable": "all"}),
            200,
        ),
        (
            "after the other music source",
            json!({"backfill_on_first_enable": "previous_source"}),
            200,
        ),
        (
            "days are required",
            json!({"backfill_on_first_enable": "days"}),
            400,
        ),
        (
            "not a mode",
            json!({"backfill_on_first_enable": "forever"}),
            400,
        ),
    ] {
        let reply = page(port, &cookie, "PUT", "/v1/sources/lastfm", &lastfm(extra)).await;
        assert_eq!(reply.status, want, "{what}: {}", reply.body);
    }
    // each source offers what it can serve: ActivityWatch keeps at most 90 days and no "all"
    let aw = |body: Value| {
        let text = body.to_string();
        let cookie = &cookie;
        async move { page(port, cookie, "PUT", "/v1/sources/activitywatch", &text).await }
    };
    assert_eq!(
        aw(json!({"enabled": false, "backfill_on_first_enable": "days", "backfill_days": 30}))
            .await
            .status,
        200
    );
    assert_eq!(
        aw(json!({"enabled": false, "backfill_on_first_enable": "days", "backfill_days": 365}))
            .await
            .status,
        400
    );
    assert_eq!(
        // 4 Dec 2026: ActivityWatch accepts "all" (start = earliest bucket `created`).
        aw(json!({"enabled": false, "backfill_on_first_enable": "all"}))
            .await
            .status,
        200
    );
    let trakt = page(
        port,
        &cookie,
        "PUT",
        "/v1/sources/trakt",
        &json!({"enabled": false, "backfill_on_first_enable": "previous_source"}).to_string(),
    )
    .await;
    assert_eq!(trakt.status, 400, "Trakt is not a music source");
    // secrets are write-only in the answer
    let detail = page(port, &cookie, "GET", "/v1/sources/lastfm", "").await;
    assert!(!detail.body.contains(KEY), "{}", detail.body);
    // the connection tests never leave the machine here (no network); they answer content-free
    let test = page(
        port,
        &cookie,
        "POST",
        "/v1/sources/lastfm/test",
        &json!({"username": "fixture-user", "api_key": KEY}).to_string(),
    )
    .await;
    assert!(!test.body.contains(KEY), "{}", test.body);
    // management beyond the wizard's set needs the password
    let tokens = page(port, &cookie, "GET", "/v1/tokens", "").await;
    assert_eq!(
        (tokens.status, tokens.json()["code"].as_str()),
        (403, Some("PASSWORD_REQUIRED"))
    );

    // finish: the answer arrives, then the process ends by itself
    let progress = page(
        port,
        &cookie,
        "PUT",
        "/v1/setup/wizard",
        &json!({"step": "finish", "recovery_ack": true}).to_string(),
    )
    .await;
    assert_eq!(progress.status, 200);
    let done = page(port, &cookie, "POST", "/v1/setup/finish", "").await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(done.json(), json!({"finished": true, "device_key": true}));
    let ended = tokio::time::timeout(Duration::from_secs(10), core.server)
        .await
        .expect("the core ends after finish")
        .unwrap();
    assert!(ended.is_ok());
    assert_eq!(
        vault_state(&data),
        VaultState::Present,
        "no marker any more"
    );
    // nothing secret in the fixed-text process log
    let lines = log.lock().unwrap().join("\n");
    assert!(lines.contains("tamamlandı"));
    assert!(!lines.contains(&recovery) && !lines.contains(PASSWORD) && !lines.contains(&code));

    // The next start is a normal core that opens by itself with the enrolled key.
    let shared = Shared(memory.clone());
    let unlock: kapi_api::state::DeviceUnlock =
        Arc::new(move |vault: &Vault| device_unlock(shared.clone())(vault));
    let normal = start(|port| options(&data, port, false, None, &log), Some(unlock)).await;
    let port = normal.port;
    let mut got = Err(LoginError::Locked);
    for _ in 0..100 {
        got = shell(port, |c| c.local_login_code()).await;
        if got != Err(LoginError::Locked) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(got.is_ok(), "the device key opened the vault: {got:?}");
    assert_eq!(
        shell(port, |c| c.setup_stage()).await,
        Ok(None),
        "no wizard any more"
    );
    assert_eq!(
        shell(port, |c| c.setup_login_code()).await,
        Err(SetupLoginError::NotInSetup)
    );
    let gone = ask(port, "GET", "/v1/setup", &[], "").await;
    assert_eq!(gone.status, 404);
    // the old window session is dead in the new process too
    let stale = page(port, &cookie, "GET", "/v1/setup/wizard", "").await;
    assert_eq!(stale.status, 404);
    normal.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_wizard_is_resumed_from_the_marker_and_a_normal_vault_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let log = Arc::new(Mutex::new(Vec::new()));
    let memory = Arc::new(Memory::default());
    let core = start(
        |port| options(&data, port, true, Some(host(keyring(&memory), 1)), &log),
        None,
    )
    .await;
    let port = core.port;
    let code = shell(port, |c| c.setup_login_code()).await.unwrap();
    let cookie = window(port, &code).await;
    let env = page(port, &cookie, "GET", "/v1/setup/environment", "").await;
    assert_eq!(
        env.json()["systemd_user"]["available"],
        false,
        "a failing systemctl probe"
    );
    let created = page(
        port,
        &cookie,
        "POST",
        "/v1/setup",
        &json!({"password": PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(created.status, 200);
    let first_key = created.json()["recovery_key"].as_str().unwrap().to_owned();
    // the user quits (tray "exit"): the core stops without finish
    core.stop().await;
    assert_eq!(vault_state(&data), VaultState::Pending);

    // The shell sees "Pending" and starts the wizard again, now with the vault locked.
    let again = start(
        |port| options(&data, port, true, Some(host(keyring(&memory), 0)), &log),
        None,
    )
    .await;
    let port = again.port;
    assert_eq!(
        shell(port, |c| c.setup_stage()).await,
        Ok(Some(SetupStage::Resume))
    );
    let code = shell(port, |c| c.setup_login_code()).await.unwrap();
    let cookie = window(port, &code).await;
    let wrong = page(
        port,
        &cookie,
        "POST",
        "/v1/setup/resume",
        &json!({"password": "yanlis-parola-123"}).to_string(),
    )
    .await;
    assert_eq!(wrong.status, 401);
    let resumed = page(
        port,
        &cookie,
        "POST",
        "/v1/setup/resume",
        &json!({"password": PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let second_key = resumed.json()["recovery_key"].as_str().unwrap().to_owned();
    assert_ne!(first_key, second_key, "the unseen key was replaced");
    assert_eq!(
        shell(port, |c| c.setup_stage()).await,
        Ok(Some(SetupStage::Wizard))
    );
    again.stop().await;
    assert!(data.join(SETUP_MARKER_NAME).is_file(), "still unfinished");

    // A vault without the marker is a normal one: the wizard refuses to start on it.
    std::fs::remove_file(data.join(SETUP_MARKER_NAME)).unwrap();
    let _ = runtime();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused = run_server_with(
        options(&data, 0, true, None, &log),
        listener,
        std::future::ready(()),
        None,
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(vault_state(&data), VaultState::Present);
    // and the wizard role/host rules hold at this level too
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut server_role = options(&dir.path().join("other"), 0, true, None, &log);
    server_role.role = Role::Server;
    assert!(
        run_server_with(server_role, listener, std::future::ready(()), None)
            .await
            .is_err()
    );
}

// ---- command line rules ----------------------------------------------------------------------------------

struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn cli(args: &[&str]) -> (i32, String) {
    let err = Arc::new(Mutex::new(Vec::new()));
    let mut env = Env {
        prompt: Box::new(|_| String::new()),
        line: Box::new(|_| String::new()),
        kdf: KDF,
        out: Box::new(std::io::sink()),
        err: Box::new(Sink(Arc::clone(&err))),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    drop(env);
    let text = String::from_utf8(err.lock().unwrap().clone()).unwrap();
    (code, text)
}

#[test]
fn setup_app_flag_rules_fail_before_anything_is_bound_or_created() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    // the two setups never mix, whichever way the server role's one is switched on
    let (code, text) = cli(&[
        "serve",
        "--setup-app",
        "--setup",
        "--role",
        "server",
        "--data-dir",
        d,
    ]);
    assert_eq!(code, 2);
    assert!(text.contains("birlikte kullanılamaz"), "{text}");
    let (code, text) = cli(&["serve", "--setup-app", "--setup", "--data-dir", d]);
    assert_eq!(code, 2);
    assert!(text.contains("birlikte kullanılamaz"), "{text}");
    // desktop role only, loopback only, no device auto-unlock
    let (code, text) = cli(&["serve", "--setup-app", "--role", "server", "--data-dir", d]);
    assert_eq!(code, 2);
    assert!(text.contains("masaüstü rolünde"), "{text}");
    for host in ["0.0.0.0", "192.0.2.1", "example.org"] {
        let (code, text) = cli(&["serve", "--setup-app", "--host", host, "--data-dir", d]);
        assert_eq!(code, 2, "{host}");
        assert!(text.contains("loopback"), "{text}");
    }
    let (code, text) = cli(&[
        "serve",
        "--setup-app",
        "--unlock-with-device",
        "--data-dir",
        d,
    ]);
    assert_eq!(code, 2);
    assert!(text.contains("--unlock-with-device"), "{text}");
    // no environment/config twin: the variable is an unknown setting, not a way to switch it on
    let (code, _) = cli(&["serve", "--data-dir", d, "--role", "server", "--setup-app"]);
    assert_eq!(code, 2);
    // a data directory with a database but no key file is refused (no new key for it)
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("kapi.db"), b"x").unwrap();
    let (code, text) = cli(&["serve", "--setup-app", "--data-dir", d, "--port", "1"]);
    assert_eq!(code, 2);
    assert!(text.contains("kapi.db var"), "{text}");
    assert!(!data.join(KEYFILE_NAME).exists());
    // a finished vault is not a wizard target
    let other = dir.path().join("var");
    Vault::create(&other, PASSWORD, KDF).unwrap().0.lock();
    let (code, text) = cli(&[
        "serve",
        "--setup-app",
        "--data-dir",
        other.to_str().unwrap(),
        "--port",
        "1",
    ]);
    assert_eq!(code, 2);
    assert!(text.contains("kasa zaten var"), "{text}");
    // the flag `--exit-on-stdin-eof` is understood (the refusal is the missing vault, not usage)
    let empty = dir.path().join("bos");
    let (code, text) = cli(&[
        "serve",
        "--exit-on-stdin-eof",
        "--data-dir",
        empty.to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(text.contains("kasa bulunamadı"), "{text}");
    // the server role's `--setup` is still desktop-refused and still works for the server role
    let (code, text) = cli(&["serve", "--setup", "--data-dir", d]);
    assert_eq!(code, 2);
    assert!(text.contains("yalnız sunucu rolünde"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stdin_closed_waits_for_the_end_of_the_pipe_and_ignores_what_is_sent() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    let wait = tokio::spawn(stdin_closed(reader));
    writer.write_all(b"anything the shell might write").unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!wait.is_finished(), "data is not an end");
    drop(writer);
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("end of file ends the wait")
        .unwrap();
    // a reader that fails ends the wait too (the shell is gone either way)
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("closed"))
        }
    }
    tokio::time::timeout(Duration::from_secs(5), stdin_closed(Broken))
        .await
        .expect("a broken pipe ends the wait");
}

// ---- the machine adapter ------------------------------------------------------------------------------------

#[test]
fn the_system_host_maps_keyring_systemd_and_hints_without_touching_anything_real() {
    use kapi_api::device_key::{DesktopHost, HostFail};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (bin, apps) = (dir.path().join("bin"), dir.path().join("apps"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&apps).unwrap();
    let memory = Arc::new(Memory::default());
    let make = |keyring: Keyring, exit: Result<i32, ()>| {
        SystemHost::new(
            keyring,
            Arc::new(move |args: &[&str]| {
                assert_eq!(args, ["show-environment"], "only the harmless probe");
                exit
            }),
            Some(HintDirs {
                path: vec![bin.clone()],
                applications: vec![apps.clone()],
            }),
        )
    };
    let working = make(keyring(&memory), Ok(0));
    assert!(working.keyring_available());
    assert!(working.systemd_user_available());
    assert!(!make(keyring(&memory), Ok(1)).systemd_user_available());
    assert!(!make(keyring(&memory), Err(())).systemd_user_available());
    let missing = make(Arc::new(|| Err(kapi_desktop::keyring::UNAVAILABLE)), Ok(0));
    assert!(!missing.keyring_available());

    // hints: names on PATH and .desktop file names only
    let hints = working.installed_hints();
    assert!(!hints.activitywatch && !hints.superproductivity);
    std::fs::write(bin.join("aw-qt"), b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(bin.join("aw-qt"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(apps.join("superproductivity.desktop"), b"").unwrap();
    let hints = working.installed_hints();
    assert!(hints.activitywatch && hints.superproductivity);

    // enrollment: success, repeat, no keyring
    let vault = Vault::create(dir.path().join("kasa"), PASSWORD, KDF)
        .unwrap()
        .0;
    assert_eq!(working.enroll_device(&vault, "dev-1"), Ok(()));
    assert_eq!(memory.0.lock().unwrap().len(), 1);
    assert_eq!(
        working.enroll_device(&vault, "dev-1"),
        Ok(()),
        "enrolled before: same end state"
    );
    assert_eq!(
        missing.enroll_device(&vault, "dev-2"),
        Err(HostFail::Unavailable)
    );
    assert_eq!(vault.enrolled_devices().unwrap(), vec!["dev-1".to_owned()]);
    // a keyring that refuses to store
    struct Refuses;
    impl KeyringBackend for Refuses {
        fn get_password(&self, _: &str, _: &str) -> kapi_store::Result<Option<Secret<String>>> {
            Ok(None)
        }
        fn set_password(&self, _: &str, _: &str, _: &str) -> kapi_store::Result<()> {
            Err(kapi_store::Error::Backend)
        }
    }
    let refusing = make(Arc::new(|| Ok(Shared(Arc::new(Refuses)))), Ok(0));
    assert_eq!(
        refusing.enroll_device(&vault, "dev-3"),
        Err(HostFail::Unavailable)
    );
    assert_eq!(
        vault.enrolled_devices().unwrap(),
        vec!["dev-1".to_owned()],
        "no slot without a key"
    );
}
