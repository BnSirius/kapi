//! Server role (roadmap 6.1): no local-machine collectors, safe default bind, Host allowlist.
//! Synthetic vault only; loopback sockets inside the isolated runner.
use kapi_server::{run, Env, Role, ServeOptions};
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

fn serve_options(data: std::path::PathBuf, port: u16, role: Role, hosts: &[&str]) -> ServeOptions {
    ServeOptions {
        data_dir: data,
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role,
        allowed_hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: kapi_server::adapters::runner_factory_for(role),
        media: None,
        setup: None,
        setup_app: None,
        desktop_host: None,
    }
}

/// Runs a role on a loopback socket and answers `(status line of each path)` for the given
/// `(path, Host header)` requests. Only reads; no collector is enabled.
async fn probe(role: Role, hosts: &[&str], requests: &[(&str, &str)]) -> Vec<String> {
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
            "y",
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
    let server = tokio::spawn(kapi_server::run_server(
        serve_options(data, port, role, hosts),
        listener,
        async {
            let _ = stopped.await;
        },
    ));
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
    let mut answers = Vec::new();
    for (path, host) in requests {
        // "METHOD /path" sends that method with an empty JSON object body
        let (method, path) = path.split_once(' ').unwrap_or(("GET", path));
        let body = match method {
            "GET" | "DELETE" => "",
            _ if path.ends_with("/release") => "{\"target\":\"server\"}",
            _ => "{}",
        };
        let content_type = if path.ends_with("/sync/packets") {
            "application/vnd.kapi.sync-packet"
        } else {
            "application/json"
        };
        let text = ask(format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
        .await;
        answers.push(text);
    }
    let _ = stop.send(());
    server.await.unwrap().unwrap();
    answers
}

#[test]
fn role_parses_and_defaults_to_desktop() {
    assert_eq!(Role::default(), Role::Desktop);
    assert_eq!(Role::parse("server"), Some(Role::Server));
    assert_eq!(Role::parse("desktop"), Some(Role::Desktop));
    assert_eq!(Role::parse("Server"), None);
    assert_eq!(Role::parse(""), None);
    for name in Role::local_only_sources() {
        assert!(Role::Desktop.allows_source(name), "{name}");
        assert!(!Role::Server.allows_source(name), "{name}");
    }
    for name in [
        "lastfm",
        "listenbrainz",
        "trakt",
        "steam",
        "hardcover",
        "maloja",
        "koito",
    ] {
        assert!(Role::Server.allows_source(name), "{name}");
    }
    assert!(Role::Desktop.has_tray() && !Role::Server.has_tray());
}

#[test]
fn default_bind_address_is_loopback_and_bad_role_flags_are_usage_errors() {
    assert!(kapi_server::is_loopback(kapi_server::DEFAULT_HOST));
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("kasa");
    let d = d.to_str().unwrap();
    for extra in [
        vec!["--role", "bogus"],
        vec!["--allowed-host", "https://x.test"],
        vec!["--allowed-host", "x.test:443"],
        vec!["--allowed-host", ""],
        vec!["--trusted-proxy", "not-an-ip"],
        vec!["--max-connections", "0"],
        vec!["--max-connections", "x"],
    ] {
        let mut args = vec!["serve", "--data-dir", d];
        args.extend(extra);
        assert_eq!(cli(&args, &[]).0, 2, "{args:?}");
    }
    // `--role` belongs to `serve` only
    assert_eq!(
        cli(&["init", "--data-dir", d, "--role", "server"], &[]).0,
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn server_role_hides_and_refuses_local_machine_sources() {
    let host = "127.0.0.1";
    let requests = [
        ("/v1/sources", host),
        ("/v1/sources/activitywatch", host),
        ("/v1/sources/superproductivity", host),
        ("/v1/sources/heroic", host),
        ("/v1/sources/lutris", host),
        ("/v1/sources/lastfm", host),
        ("PUT /v1/sources/activitywatch", host),
        ("POST /v1/sources/activitywatch/test", host),
        ("DELETE /v1/sources/superproductivity/data", host),
        ("POST /v1/sources/superproductivity/release", host),
        ("PUT /v1/sources/heroic", host),
        ("POST /v1/sources/heroic/test", host),
        ("PUT /v1/sources/lutris", host),
        ("DELETE /v1/sources/lutris/data", host),
    ];
    let server = probe(Role::Server, &[], &requests).await;
    assert!(server[0].starts_with("HTTP/1.1 200"), "{}", server[0]);
    for name in ["activitywatch", "superproductivity", "heroic", "lutris"] {
        assert!(
            server[0].contains(&format!("\"{name}\"")),
            "{name}: {}",
            server[0]
        );
    }
    assert!(
        server[0].contains("\"server_role_disabled\":true"),
        "{}",
        server[0]
    );
    for name in [
        "lastfm",
        "listenbrainz",
        "trakt",
        "steam",
        "hardcover",
        "maloja",
        "koito",
    ] {
        assert!(server[0].contains(&format!("\"{name}\"")), "{name}");
    }
    for answer in &server[1..5] {
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("\"server_role_disabled\":true"), "{answer}");
        assert!(!answer.contains("\"enabled\":true"), "{answer}");
    }
    assert!(!server[5].contains("server_role_disabled"), "{}", server[5]);
    assert!(server[5].starts_with("HTTP/1.1 200"), "{}", server[5]);
    // enable/configure/test/purge/transfer: fixed error, nothing is collected or contacted
    for (n, answer) in server[6..14].iter().enumerate() {
        assert!(answer.starts_with("HTTP/1.1 409"), "{n}: {answer}");
        assert!(answer.contains("SERVER_ROLE_LOCAL_SOURCE"), "{answer}");
    }
    // desktop role: unchanged, the local sources exist
    let desktop = probe(Role::Desktop, &[], &requests).await;
    for name in ["activitywatch", "heroic", "lutris"] {
        assert!(
            desktop[0].contains(&format!("\"{name}\"")),
            "{}",
            desktop[0]
        );
    }
    for answer in &desktop[1..5] {
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
    assert!(
        !desktop[0].contains("server_role_disabled"),
        "{}",
        desktop[0]
    );
}

/// Behind a reverse proxy the public name arrives in `Host`; the panel shell accepts it only
/// when configured (`--allowed-host`), never by default (DNS-rebinding guard).
#[tokio::test(flavor = "multi_thread")]
async fn public_host_is_refused_unless_configured() {
    let denied = probe(Role::Server, &[], &[("/app/", "kapi.example.test")]).await;
    assert!(denied[0].starts_with("HTTP/1.1 400"), "{}", denied[0]);
    let allowed = probe(
        Role::Server,
        &["kapi.example.test"],
        &[("/app/", "Kapi.Example.Test"), ("/app/", "other.test")],
    )
    .await;
    assert!(!allowed[0].starts_with("HTTP/1.1 400"), "{}", allowed[0]);
    assert!(allowed[1].starts_with("HTTP/1.1 400"), "{}", allowed[1]);
}

/// `run_server` wires the role through `Config::set_role`: only the server receives pushes
/// (`POST /v1/sync/packets` exists); the desktop has no such route.
#[tokio::test(flavor = "multi_thread")]
async fn serve_wiring_follows_the_role() {
    let requests = [("POST /v1/sync/packets", "127.0.0.1")];
    let server = probe(Role::Server, &[], &requests).await;
    assert!(!server[0].starts_with("HTTP/1.1 404"), "{}", server[0]);
    let desktop = probe(Role::Desktop, &[], &requests).await;
    assert!(desktop[0].starts_with("HTTP/1.1 404"), "{}", desktop[0]);
}
