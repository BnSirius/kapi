//! 7.3 end to end: the real desktop `TrayClient` (identity proof + `POST /v1/app/local-login`)
//! against a real `run_server_with` on loopback, then the redemption the webview does. Both
//! sides were written separately and only tested against fakes; this proves they fit together.
//! Synthetic temp vault, temp runtime dir, in-memory keyring: nothing real is touched.
use kapi_crypto::Secret;
use kapi_desktop::client::{LoginError, TcpTransport, TrayClient};
use kapi_desktop::keyring::{device_unlock, Shared};
use kapi_server::{run_server_with, run_with, Desktop, Env, ServeOptions};
use kapi_store::{KdfParams, KeyringBackend, Vault};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

const PASSWORD: &str = "synthetic-password-1";

fn cli(memory: &Arc<Memory>, args: &[&str]) -> i32 {
    let shared = |memory: &Arc<Memory>| -> Arc<dyn Fn() -> Result<Shared, kapi_desktop::DesktopError> + Send + Sync> {
        let memory = memory.clone();
        Arc::new(move || Ok(Shared(memory.clone())))
    };
    let desktop = Desktop {
        keyring: shared(memory),
        enroll_keyring: shared(memory),
        systemctl: Arc::new(|_| Ok(0)),
        config_home: None,
        executable: None,
    };
    let mut env = Env {
        prompt: Box::new(|_| PASSWORD.to_owned()),
        line: Box::new(|_| String::new()),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(std::io::sink()),
        err: Box::new(std::io::sink()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    run_with(&args, &mut env, &desktop)
}

fn options(data: &str, port: u16) -> ServeOptions {
    ServeOptions {
        data_dir: data.into(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Default::default(),
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: None,
        media: None,
        setup: None,
        setup_app: None,
        desktop_host: None,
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
}

/// What a browser sends: `Host: 127.0.0.1:<port>`, optional cookies.
async fn browser(port: u16, method: &str, path: &str, cookie: Option<&str>) -> Reply {
    browser_body(port, method, path, cookie, "").await
}

async fn browser_body(
    port: u16,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: &str,
) -> Reply {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let cookie = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    stream
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{cookie}Accept: */*\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: head[9..12].parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

async fn serve(
    data: &str,
    unlock: Option<kapi_api::state::DeviceUnlock>,
) -> (
    u16,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(run_server_with(
        options(data, port),
        listener,
        async {
            let _ = stopped.await;
        },
        unlock,
    ));
    (port, stop, server)
}

async fn login(port: u16, runtime: &std::path::Path) -> Result<String, LoginError> {
    let runtime = runtime.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let base = format!("http://127.0.0.1:{port}");
        TrayClient::new(&base, TcpTransport::new(&base).unwrap(), Some(runtime))
            .unwrap()
            .local_login_code()
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn real_client_logs_in_to_a_real_core_read_only_and_a_locked_core_says_locked() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The server writes its identity file under `$XDG_RUNTIME_DIR`; this is the only test here.
    std::env::set_var("XDG_RUNTIME_DIR", &runtime);
    let data = dir.path().join("kasa").to_str().unwrap().to_owned();
    let memory = Arc::new(Memory::default());
    assert_eq!(cli(&memory, &["init", "--data-dir", &data]), 0);

    // Locked: no device key enrolled yet.
    let (port, stop, server) = serve(&data, None).await;
    assert_eq!(login(port, &runtime).await, Err(LoginError::Locked));
    let _ = stop.send(());
    server.await.unwrap().unwrap();

    // The reported sequence: started locked, unlocked with the password through the same HTTP
    // path the panel uses, then the window asks again (retry) and opens the page it was given.
    let (port, stop, server) = serve(&data, None).await;
    assert_eq!(login(port, &runtime).await, Err(LoginError::Locked));
    let unlocked = browser_body(
        port,
        "POST",
        "/v1/unlock",
        None,
        &format!("{{\"password\":\"{PASSWORD}\"}}"),
    )
    .await;
    assert_eq!(unlocked.status, 204, "{}", unlocked.body);
    let code = login(port, &runtime).await.expect("code after unlock");
    // Step 1 (cross-site initiated in the app): no cookie, code kept.
    let first = browser(port, "GET", &format!("/app/local-login?code={code}"), None).await;
    assert_eq!(first.status, 200, "{}", first.head);
    assert!(first.header("set-cookie").is_empty(), "{}", first.head);
    assert!(
        first.body.contains("http-equiv='refresh'"),
        "{}",
        first.body
    );
    let second = browser(
        port,
        "GET",
        &format!("/app/local-login?code={code}&step=2"),
        None,
    )
    .await;
    assert_eq!(second.status, 303, "{}", second.head);
    assert_eq!(second.header("location"), ["/app/"]);
    let cookie = second
        .header("set-cookie")
        .iter()
        .map(|c| c.split(';').next().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("; ");
    let page = browser(port, "GET", "/app/", Some(&cookie)).await;
    assert_eq!(page.status, 200, "{}", page.head);
    let session = browser(port, "GET", "/v1/app/session", Some(&cookie)).await;
    assert!(session.body.contains("\"local\""), "{}", session.body);
    let _ = stop.send(());
    server.await.unwrap().unwrap();

    // Unlocked with the enrolled device key.
    assert_eq!(cli(&memory, &["device", "enroll", "--data-dir", &data]), 0);
    let shared = Shared(memory.clone());
    let unlock: kapi_api::state::DeviceUnlock =
        Arc::new(move |vault: &Vault| device_unlock(shared.clone())(vault));
    let (port, stop, server) = serve(&data, Some(unlock)).await;
    let mut code = Err(LoginError::Unreachable);
    for _ in 0..100 {
        code = login(port, &runtime).await;
        if code != Err(LoginError::Locked) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    let code = code.expect("real client gets a login code from the real core");

    let redeemed = browser(
        port,
        "GET",
        &format!("/app/local-login?code={code}&step=2"),
        None,
    )
    .await;
    assert_eq!(redeemed.status, 303, "{}", redeemed.head);
    assert_eq!(redeemed.header("location"), ["/app/"]);
    let cookies: Vec<String> = redeemed
        .header("set-cookie")
        .iter()
        .map(|c| c.split(';').next().unwrap().to_owned())
        .collect();
    assert_eq!(cookies.len(), 2, "{}", redeemed.head);
    let cookie = cookies.join("; ");

    let session = browser(port, "GET", "/v1/app/session", Some(&cookie)).await;
    assert_eq!(session.status, 200, "{}", session.body);
    assert!(session.body.contains("\"local\""), "{}", session.body);
    let now = browser(port, "GET", "/v1/now", Some(&cookie)).await;
    assert_eq!(now.status, 200, "{}", now.body);
    let manage = browser(port, "GET", "/v1/tokens", Some(&cookie)).await;
    assert_eq!(manage.status, 403, "{}", manage.body);
    assert!(manage.body.contains("PASSWORD_REQUIRED"), "{}", manage.body);

    // The code is single use.
    let again = browser(
        port,
        "GET",
        &format!("/app/local-login?code={code}&step=2"),
        None,
    )
    .await;
    assert_eq!(again.header("location"), ["/app/giris"]);

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}
