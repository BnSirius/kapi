//! CLI behaviour and a real-socket smoke test of `serve`.
//! Synthetic vault only; loopback sockets inside the isolated runner.
use kapi_server::{run, Env};
use kapi_store::KdfParams;
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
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
impl Sink {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

const PASSWORD: &str = "synthetic-password-1";

fn cli(args: &[&str], passwords: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let line_queue = Rc::clone(&queue);
    let mut env = Env {
        prompt: Box::new(move |_| {
            let mut q = queue.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        line: Box::new(move |_| {
            let mut q = line_queue.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    (code, out.text(), err.text())
}

#[test]
fn init_token_create_list_revoke_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    let (code, out, _) = cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]);
    assert_eq!(code, 0);
    assert!(
        out.starts_with("Kurtarma anahtarı (yalnız bir kez gösterilir):\n"),
        "{out}"
    );
    assert!(out.contains("UYARI: Bu anahtarı güvenli bir yerde sakla."));
    // a second init refuses before prompting
    let (code, _, err) = cli(&["init", "--data-dir", d], &[]);
    assert_eq!(
        (code, err.as_str()),
        (2, "Bu dizin boş değil; burada zaten bir kasa olabilir.\n")
    );
    let (code, out, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "tepsi",
            "--scope",
            "control",
            "--scope",
            "read",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    let token = out.lines().nth(1).unwrap().to_owned();
    assert!(
        out.starts_with("Token (yalnız bir kez gösterilir):\n")
            && token.starts_with("kapi_")
            && token.len() == 48
    );
    let (code, _, err) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "tepsi",
            "--scope",
            "read",
        ],
        &[PASSWORD],
    );
    assert_eq!(
        (code, err.as_str()),
        (2, "Token oluşturulamadı: bu ad kullanımda olabilir.\n")
    );
    let (code, out, _) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert_eq!(code, 0);
    assert!(out.starts_with("[{\"id\": \"") && out.contains("\"name\": \"tepsi\", \"scopes\": [\"control\", \"read\"], \"view\": \"owner\", \"created_at\": \""), "{out}");
    assert!(
        out.contains(" ")
            && out.contains("+00:00\", \"last_used_at\": null, \"revoked_at\": null}]"),
        "{out}"
    );
    assert!(!out.contains(&token), "list never shows the secret");
    let (code, out, _) = cli(&["token", "revoke", "tepsi", "--data-dir", d], &[PASSWORD]);
    assert_eq!((code, out.as_str()), (0, "Token iptal edildi.\n"));
    let (code, _, err) = cli(&["token", "revoke", "tepsi", "--data-dir", d], &[PASSWORD]);
    assert_eq!(
        (code, err.as_str()),
        (2, "Token bulunamadı veya zaten iptal edilmiş.\n")
    );
    let (_, out, _) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert!(!out.contains("\"revoked_at\": null"), "{out}");
}

#[test]
fn failures_are_fixed_messages_with_exit_code_two() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("kasa");
    let d = d.to_str().unwrap();
    let (code, _, err) = cli(&["init", "--data-dir", d], &["kisa", "kisa"]);
    assert_eq!(
        (code, err.as_str()),
        (2, "Parola en az 8 karakter olmalı.\n")
    );
    let (code, _, err) = cli(&["init", "--data-dir", d], &[PASSWORD, "baska-parola-123"]);
    assert_eq!((code, err.as_str()), (2, "Parolalar eşleşmiyor.\n"));
    let (code, _, err) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert_eq!(
        (code, err.as_str()),
        (
            2,
            format!(
                "Veri dizininde kasa bulunamadı: {d}. Yeni kasa için önce `kapi init --data-dir {d}` çalıştır.\n"
            )
            .as_str()
        )
    );
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);
    let (code, _, err) = cli(&["token", "list", "--data-dir", d], &["yanlis-parola-12"]);
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    for bad in [
        &["bogus"][..],
        &["serve"],
        &["token", "create", "--data-dir", d],
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "x",
            "--scope",
            "root",
        ],
        &["init"],
    ] {
        let (code, _, err) = cli(bad, &[]);
        assert_eq!(
            (code, err.as_str()),
            (
                2,
                "İşlem tamamlanamadı. Komutu ve kasa bilgilerini kontrol et.\n"
            ),
            "{bad:?}"
        );
    }
    assert_eq!(
        cli(&["--version"], &[]).1,
        format!("kapi {}\n", kapi_server::VERSION)
    );
    let (code, _, err) = cli(&["serve", "--data-dir", d, "--port", "0"], &[]);
    assert_eq!(code, 2, "{err}");
    let (_, _, err) = cli(
        &["serve", "--data-dir", d, "--demo", "--unlock-with-device"],
        &[],
    );
    assert_eq!(err, "Demo modunda cihaz anahtarıyla kilit açılamaz.\n");
    // K4: the server role takes no device unlock (usage error, exit 2)
    for role in [&["--role", "server"][..], &["--role=server"][..]] {
        let mut args = vec!["serve", "--data-dir", d, "--unlock-with-device"];
        args.extend_from_slice(role);
        let (code, _, err) = cli(&args, &[]);
        assert_eq!(code, 2);
        assert!(err.contains("Sunucu rolünde --unlock-with-device"), "{err}");
        assert!(err.contains("web parolasıyla"), "{err}");
    }
    assert!(
        kapi_server::is_loopback("127.0.0.1")
            && kapi_server::is_loopback("::1")
            && kapi_server::is_loopback("localhost")
    );
    assert!(!kapi_server::is_loopback("0.0.0.0") && !kapi_server::is_loopback("example.invalid"));
}

#[test]
fn help_and_short_help_print_usage_and_exit_0() {
    for flag in ["--help", "-h"] {
        let (code, out, err) = cli(&[flag], &[]);
        assert_eq!(code, 0, "{flag}");
        assert!(err.is_empty(), "{flag}: {err}");
        assert!(
            out.contains("serve") && out.contains("init"),
            "{flag}: {out}"
        );
        assert!(
            out.contains("--version") && out.contains("--help"),
            "{flag}: {out}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_answers_over_a_real_loopback_socket_and_stops_cleanly() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    assert_eq!(
        cli(
            &["init", "--data-dir", data.to_str().unwrap()],
            &[PASSWORD, PASSWORD]
        )
        .0,
        0
    );
    let (code, out, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            data.to_str().unwrap(),
            "--name",
            "ozet",
            "--scope",
            "read",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    let token = out.lines().nth(1).unwrap().to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = kapi_server::ServeOptions {
        data_dir: data,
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
    };
    let server = tokio::spawn(kapi_server::run_server(options, listener, async {
        let _ = stopped.await;
    }));
    let ask = |request: String| async move {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        text
    };
    let health = ask(format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");
    assert!(
        health.to_lowercase().contains("cache-control: no-store")
            && health.contains("{\"status\":\"ok\"}")
            && !health.contains("version")
            && !health.contains("locked"),
        "{health}"
    );
    let locked = ask(format!(
        "GET /v1/now HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(
        locked.starts_with("HTTP/1.1 503") && locked.contains("kapi kilitli"),
        "{locked}"
    );
    // no `--panel-dir`: the panel embedded in the binary, not the "preparing" fallback
    let panel = ask(format!(
        "GET /panel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(
        panel.starts_with("HTTP/1.1 200 OK") && !panel.contains("hazırlanıyor"),
        "{panel}"
    );
    let foreign = ask("GET /panel HTTP/1.1
Host: evil.invalid
Connection: close

"
    .to_owned())
    .await;
    assert!(foreign.starts_with("HTTP/1.1 400"), "{foreign}");
    let body = format!("{{\"password\":\"{PASSWORD}\"}}");
    let unlock = ask(format!("POST /v1/unlock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await;
    assert!(unlock.starts_with("HTTP/1.1 204"), "{unlock}");
    // R6: `serve` wires the real summary backend (no 501 placeholder): an empty vault answers
    // a year summary with 200 or a 202 job, and `year` is validated by the same backend.
    let summary = ask(format!(
        "GET /v1/summary?year=2026 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(
        summary.starts_with("HTTP/1.1 200") || summary.starts_with("HTTP/1.1 202"),
        "{summary}"
    );
    let bad = ask(format!(
        "GET /v1/summary?year=abc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(
        bad.starts_with("HTTP/1.1 422") || bad.starts_with("HTTP/1.1 400"),
        "{bad}"
    );
    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

/// R5b: `kapi serve` runs with the real source runner and media backend (no placeholders).
/// Every collector is disabled in a fresh vault, so nothing leaves the process.
#[tokio::test(flavor = "multi_thread")]
async fn serve_wires_the_real_source_runner_and_media_backend() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);
    let (code, out, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "yonetim",
            "--scope",
            "admin",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    let token = out.lines().nth(1).unwrap().to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = kapi_server::ServeOptions {
        data_dir: data,
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Default::default(),
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: kapi_server::adapters::runner_factory(),
        media: kapi_server::adapters::media_backend(),
        setup: None,
        setup_app: None,
        desktop_host: None,
    };
    assert!(options.runner_factory.is_some() && options.media.is_some());
    let server = tokio::spawn(kapi_server::run_server(options, listener, async {
        let _ = stopped.await;
    }));
    let ask = |request: String| async move {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        text
    };
    let body = format!("{{\"password\":\"{PASSWORD}\"}}");
    let unlock = ask(format!("POST /v1/unlock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await;
    assert!(unlock.starts_with("HTTP/1.1 204"), "{unlock}");
    let sources = ask(format!(
        "GET /v1/sources HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(sources.starts_with("HTTP/1.1 200"), "{sources}");
    for name in [
        "activitywatch",
        "lastfm",
        "listenbrainz",
        "superproductivity",
        "trakt",
        "steam",
        "hardcover",
    ] {
        assert!(
            sources.contains(&format!("\"{name}\"")),
            "{name}: {sources}"
        );
    }
    // Wired Trakt auth reaches the real flow (an unconfigured client is refused with a code,
    // not the 404 of a missing runner).
    let auth = ask(format!(
        "GET /v1/sources/trakt/auth HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    assert!(
        auth.starts_with("HTTP/1.1 200") || auth.starts_with("HTTP/1.1 400"),
        "{auth}"
    );
    // The TMDB test needs a stored token first: 409, never 404/501 (the backend is wired).
    let tmdb = ask(format!(
        "POST /v1/media/tmdb/test HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    ))
    .await;
    assert!(tmdb.starts_with("HTTP/1.1 409"), "{tmdb}");
    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[test]
fn runner_failures_map_to_the_wire_classes() {
    use kapi_api::runner::SourceFail;
    use kapi_sources::error::RunnerError;
    let map = kapi_server::adapters::source_fail;
    assert_eq!(map(RunnerError::Value("x".into())), SourceFail::Invalid);
    assert_eq!(map(RunnerError::Conflict("x".into())), SourceFail::Conflict);
    assert_eq!(map(RunnerError::Timeout), SourceFail::Timeout);
    assert_eq!(map(RunnerError::Suspended), SourceFail::Suspended);
    assert_eq!(
        map(RunnerError::Reason("trakt_auth_denied".into())),
        SourceFail::Reason("trakt_auth_denied".into())
    );
}

#[test]
fn serve_without_a_vault_names_the_directory_and_the_init_command() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let (code, out, err) = cli(&["serve", "--data-dir", d, "--port", "1"], &[]);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert_eq!(
        err,
        format!(
            "Veri dizininde kasa bulunamadı: {d}. Yeni kasa için önce `kapi init --data-dir {d}` çalıştır.\n"
        )
    );
}

#[test]
fn token_create_accepts_the_scrobble_write_scope() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("kasa");
    let d = d.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);
    let (code, out, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "multi-scrobbler",
            "--scope",
            "scrobble.write",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    assert!(out.lines().nth(1).unwrap().starts_with("kapi_"));
    let (_, out, _) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert!(out.contains("\"scopes\": [\"scrobble.write\"]"), "{out}");
    // a near miss is refused before anything is created
    let (code, _, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "x",
            "--scope",
            "scrobble",
        ],
        &[PASSWORD],
    );
    assert_ne!(code, 0);
}

/// V3: `kapi unlock` unlocks a running server through the owner-only socket, with its own slow
/// limiter; the socket is 0600 and disappears on shutdown.
#[tokio::test(flavor = "multi_thread")]
async fn unlock_cli_uses_the_owner_socket_and_its_own_limiter() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("k");
    let data_arg = data.to_str().unwrap().to_owned();
    assert_eq!(
        cli(&["init", "--data-dir", &data_arg], &[PASSWORD, PASSWORD]).0,
        0
    );
    // no server yet: a clear error, not a hang
    let (code, _, err) = cli(&["unlock", "--data-dir", &data_arg], &[PASSWORD]);
    assert_eq!(code, 2);
    assert!(err.contains("sunucusu bulunamadı"), "{err}");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = kapi_server::ServeOptions {
        data_dir: data.clone(),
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
    };
    let server = tokio::spawn(kapi_server::run_server(options, listener, async {
        let _ = stopped.await;
    }));
    let socket = data.join("kapi-unlock.sock");
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let now = || async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let request = format!(
            "GET /v1/panel/session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        text
    };
    assert!(now().await.contains("\"locked\":true"));
    let (code, _, err) = cli(
        &["unlock", "--data-dir", &data_arg],
        &["wrong-password-xyz"],
    );
    assert_eq!((code, err.trim()), (2, "Parola yanlış."));
    // immediately again: not even tried (own limiter, 1 attempt / 2 s)
    let (code, _, err) = cli(&["unlock", "--data-dir", &data_arg], &[PASSWORD]);
    assert_eq!(code, 2);
    assert!(err.contains("sn sonra"), "{err}");
    assert!(now().await.contains("\"locked\":true"));
    tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
    let (code, out, _) = cli(&["unlock", "--data-dir", &data_arg], &[PASSWORD]);
    assert_eq!((code, out.trim()), (0, "Kasa açık."));
    assert!(now().await.contains("\"locked\":false"));
    let _ = stop.send(());
    server.await.unwrap().unwrap();
    assert!(!socket.exists(), "socket removed on shutdown");
}

/// K57: `kapi setup-code` reads the one-time code through the owner-only socket while setup is
/// pending; the socket is 0600, vanishes when the vault is created, and nothing is on disk.
#[tokio::test(flavor = "multi_thread")]
async fn setup_code_cli_shows_the_pending_code_and_the_socket_goes_away() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("k");
    std::fs::create_dir(&data).unwrap();
    let data_arg = data.to_str().unwrap().to_owned();
    // nothing pending: clear message, non-zero exit
    let (code, out, err) = cli(&["setup-code", "--data-dir", &data_arg], &[]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("Bekleyen bir ilk kurulum yok"), "{err}");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let printed = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&printed);
    let options = kapi_server::ServeOptions {
        data_dir: data.clone(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: kapi_server::Role::Server,
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: None,
        media: None,
        setup: Some(kapi_server::SetupOptions {
            kdf: KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
            log: Arc::new(move |line| sink.lock().unwrap().push_str(line)),
        }),
        setup_app: None,
        desktop_host: None,
    };
    let server = tokio::spawn(kapi_server::run_server(options, listener, async {
        let _ = stopped.await;
    }));
    let socket = data.join("kapi-setup.sock");
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let (code, out, _) = cli(&["setup-code", "--data-dir", &data_arg], &[]);
    assert_eq!(code, 0);
    let shown = out.trim().to_owned();
    assert_eq!(shown.len(), 39, "{shown}");
    assert!(
        printed.lock().unwrap().contains(&shown),
        "same code as the log"
    );
    // the code is nowhere on disk
    for entry in std::fs::read_dir(&data).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains(&shown));
        }
    }
    // create the vault through the API: the socket disappears
    let body = format!(r#"{{"code":"{shown}","password":"synthetic-password-1"}}"#);
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let request = format!(
        "POST /v1/setup HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    for _ in 0..30 {
        if !socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!socket.exists(), "socket removed once the vault exists");
    let (code, _, err) = cli(&["setup-code", "--data-dir", &data_arg], &[]);
    assert_eq!(code, 2);
    assert!(err.contains("Bekleyen bir ilk kurulum yok"), "{err}");
    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[test]
fn an_old_format_keyfile_is_reported_instead_of_a_wrong_password() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("kasa");
    let d = d.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);
    let path = std::path::Path::new(d).join(kapi_store::KEYFILE_NAME);
    let mut document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    document["format_version"] = serde_json::json!(1);
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let (code, _, err) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert_eq!(
        (code, err.as_str()),
        (
            2,
            "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.\n"
        )
    );
}

#[test]
fn token_create_accepts_game_scrobble_write_scope_only_alone() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("kasa");
    let d = d.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);
    let (code, out, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "playnite",
            "--scope",
            "game_scrobble.write",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    assert!(out.lines().nth(1).unwrap().starts_with("kapi_"));
    let (_, out, _) = cli(&["token", "list", "--data-dir", d], &[PASSWORD]);
    assert!(
        out.contains("\"scopes\": [\"game_scrobble.write\"]"),
        "{out}"
    );
    // combining with another scope is refused
    let (code, _, _) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            d,
            "--name",
            "bad-combo",
            "--scope",
            "game_scrobble.write",
            "--scope",
            "read",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 2);
}

#[test]
fn game_wrap_cli_enforces_security_flags_and_preserves_exit_code() {
    // `--dry-run` runs the child and returns its real exit code without touching the network.
    let (code, _, _) = cli(
        &[
            "game-wrap",
            "--game",
            "Hades II",
            "--platform",
            "Lutris",
            "--min-seconds",
            "30",
            "--dry-run",
            "--",
            "/bin/sh",
            "-c",
            "exit 19",
        ],
        &[],
    );
    assert_eq!(code, 19);

    // `--token` as a CLI argument is strictly refused.
    let (code, _, _) = cli(
        &[
            "game-wrap",
            "--game",
            "Hades II",
            "--token",
            "kapi_secret",
            "--",
            "/bin/true",
        ],
        &[],
    );
    assert_eq!(code, 2);

    // Non-loopback plain HTTP is refused.
    let (code, _, _) = cli(
        &[
            "game-wrap",
            "--game",
            "Hades II",
            "--url",
            "http://192.168.1.10:8765",
            "--",
            "/bin/true",
        ],
        &[],
    );
    assert_eq!(code, 2);

    // Missing `--` separator, missing `--game`, or both `--token-env` and `--token-file` are refused.
    for bad in [
        vec!["game-wrap", "--game", "Hades II", "/bin/true"],
        vec!["game-wrap", "--", "/bin/true"],
        vec!["game-wrap", "--game", "Hades II", "--"],
        vec![
            "game-wrap",
            "--game",
            "Hades II",
            "--token-env",
            "FOO",
            "--token-file",
            "/tmp/nope",
            "--",
            "/bin/true",
        ],
    ] {
        assert_eq!(cli(&bad, &[]).0, 2, "{bad:?}");
    }
}

#[test]
fn game_wrap_scrubs_token_env_from_child_process() {
    let bin = env!("CARGO_BIN_EXE_kapi");
    // Default token env var (`KAPI_GAME_TOKEN`) must not leak into the child process.
    let status = std::process::Command::new(bin)
        .env("KAPI_GAME_TOKEN", "kapi_secret_default")
        .env("KAPI_KEEP_OTHER_ENV", "still_here")
        .args([
            "game-wrap",
            "--game",
            "EnvTest",
            "--dry-run",
            "--",
            "/bin/sh",
            "-c",
            "test -z \"${KAPI_GAME_TOKEN+x}\" && test \"$KAPI_KEEP_OTHER_ENV\" = still_here",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));

    // Custom `--token-env` must also be stripped from the child process environment.
    let status = std::process::Command::new(bin)
        .env("CUSTOM_GAME_TOKEN", "kapi_secret_custom")
        .env("KAPI_KEEP_OTHER_ENV", "still_here")
        .args([
            "game-wrap",
            "--game",
            "EnvTestCustom",
            "--token-env",
            "CUSTOM_GAME_TOKEN",
            "--dry-run",
            "--",
            "/bin/sh",
            "-c",
            "test -z \"${CUSTOM_GAME_TOKEN+x}\" && test \"$KAPI_KEEP_OTHER_ENV\" = still_here",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

#[cfg(unix)]
#[test]
fn game_wrap_forwards_sigterm_to_child_and_sends_stopped_and_session() {
    use std::io::{BufRead, BufReader, Read, Write as _};
    use std::net::TcpListener;
    use std::process::{Command, Stdio};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let received: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
    let store = Arc::clone(&received);

    let server = std::thread::spawn(move || {
        for stream in listener.incoming().take(3) {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let end = pos + 4;
                        header_end = Some(end);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        let head = String::from_utf8_lossy(&buf[..end]).to_string();
                        let auth = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("authorization")
                                    .then(|| v.trim().to_owned())
                            })
                            .unwrap_or_default();
                        let body = &buf[end..end + content_len];
                        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
                            store.lock().unwrap().push((auth, json));
                        }
                        let resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}";
                        let _ = stream.write_all(resp);
                        break;
                    }
                }
            }
        }
    });

    let bin = env!("CARGO_BIN_EXE_kapi");
    let mut child = Command::new(bin)
        .env("KAPI_GAME_TOKEN", "kapi_sig_tok")
        .args([
            "game-wrap",
            "--game",
            "SigGame",
            "--url",
            &format!("http://127.0.0.1:{port}"),
            "--min-seconds",
            "0",
            "--",
            "/bin/sh",
            "-c",
            // Verify token env is absent even on the real non-dry-run path, install TERM trap, wait.
            "test -z \"${KAPI_GAME_TOKEN+x}\" || exit 99; trap 'exit 42' TERM; echo ready; while true; do sleep 1; done",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    reader.read_line(&mut ready_line).unwrap();
    assert_eq!(ready_line.trim(), "ready");

    let pid = i32::try_from(child.id()).unwrap();
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(42));
    server.join().unwrap();

    let events = received.lock().unwrap();
    assert_eq!(events.len(), 3, "{events:?}");
    for (auth, _) in events.iter() {
        assert_eq!(auth, "Bearer kapi_sig_tok");
    }
    assert_eq!(events[0].1["kind"], "playing_now");
    assert_eq!(events[0].1["game"], "SigGame");
    assert_eq!(events[1].1["kind"], "stopped");
    assert_eq!(events[2].1["kind"], "session");
    assert_eq!(events[2].1["game"], "SigGame");
    assert!(events[2].1["duration_s"].as_u64().unwrap() >= 1);
}
