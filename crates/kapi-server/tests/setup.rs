//! 6.9 first-run setup through the real server loop: the one-time code reaches the log exactly
//! once, the vault is created over a loopback socket, a restart never re-enters setup mode and
//! the flags that start it are checked. Synthetic data directories only.
use kapi_server::{run, run_server, Env, Role, ServeOptions, SetupOptions};
use kapi_store::KdfParams;
use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};
const PASSWORD: &str = "kurulum-parolasi-123";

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

fn cli(args: &[&str], passwords: &[&str]) -> (i32, String) {
    let queue = Arc::new(Mutex::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let next = move |_: &str| {
        let mut q = queue.lock().unwrap();
        if q.is_empty() {
            String::new()
        } else {
            q.remove(0)
        }
    };
    let line = next.clone();
    let mut env = Env {
        prompt: Box::new(next),
        line: Box::new(line),
        kdf: KDF,
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    let text = String::from_utf8(err.0.lock().unwrap().clone()).unwrap();
    (code, text)
}

type Log = Arc<Mutex<Vec<String>>>;

fn options(data: std::path::PathBuf, role: Role, log: &Log) -> ServeOptions {
    let sink = Arc::clone(log);
    ServeOptions {
        data_dir: data,
        host: "127.0.0.1".into(),
        port: 0,
        panel_dir: None,
        role,
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: None,
        media: None,
        setup: Some(SetupOptions {
            kdf: KDF,
            log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
        }),
        setup_app: None,
        desktop_host: None,
    }
}

struct Running {
    port: u16,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start(options: ServeOptions) -> Running {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(run_server(options, listener, async {
        let _ = stopped.await;
    }));
    Running { port, stop, server }
}

impl Running {
    async fn ask(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port))
            .await
            .unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        let status = text.split(' ').nth(1).unwrap().parse().unwrap();
        let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        (status, body.to_owned())
    }

    async fn finish(self) {
        let _ = self.stop.send(());
        self.server.await.unwrap().unwrap();
    }
}

/// The one-time code as printed: the 8 groups of 4 on their own line.
fn printed_codes(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .flat_map(|entry| {
            entry
                .lines()
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|line| {
            line.len() == 39
                && line.split('-').count() == 8
                && line
                    .bytes()
                    .all(|b| b == b'-' || b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
        })
        .collect()
}

/// The server task logs right after it starts; wait for the first line.
async fn first_line(log: &Log) {
    for _ in 0..250 {
        if !log.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the server logged nothing");
}

fn count_in_log(log: &Log, needle: &str) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .map(|entry| entry.matches(needle).count())
        .sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_over_a_socket_then_restart_is_a_normal_locked_server() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa"); // does not exist yet
    let log: Log = Arc::default();
    let first = start(options(data.clone(), Role::Server, &log)).await;
    first_line(&log).await;

    let codes = printed_codes(&log);
    assert_eq!(codes.len(), 1, "{:?}", log.lock().unwrap());
    let code = codes[0].clone();
    assert_eq!(
        count_in_log(&log, &code),
        1,
        "the code is printed exactly once"
    );

    let (status, body) = first.ask("GET", "/v1/setup", "").await;
    assert_eq!(status, 200);
    assert!(body.contains("\"setup_required\":true"), "{body}");
    let (status, body) = first.ask("GET", "/v1/status", "").await;
    assert_eq!(status, 503);
    assert!(body.contains("SETUP_REQUIRED"), "{body}");
    let (status, _) = first.ask("GET", "/health", "").await;
    assert_eq!(status, 200);

    let wrong = format!("{{\"code\":\"AAAA-AAAA\",\"password\":\"{PASSWORD}\"}}");
    assert_eq!(first.ask("POST", "/v1/setup", &wrong).await.0, 403);
    let right = format!(
        "{{\"code\":\"{code}\",\"password\":\"{PASSWORD}\",\"device_name\":\"Sunucu\",\"timezone\":\"UTC\"}}"
    );
    let (status, body) = first.ask("POST", "/v1/setup", &right).await;
    assert_eq!(status, 200, "{body}");
    let recovery = serde_json::from_str::<serde_json::Value>(&body).unwrap()["recovery_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(first.ask("POST", "/v1/setup", &right).await.0, 404);
    assert_eq!(first.ask("GET", "/v1/setup", "").await.0, 404);
    // the same process is now an ordinary locked server that the web password opens
    let (status, body) = first.ask("GET", "/v1/status", "").await;
    assert_eq!((status, body.contains("LOCKED")), (503, true), "{body}");
    let open = format!("{{\"password\":\"{PASSWORD}\"}}");
    assert_eq!(first.ask("POST", "/v1/unlock", &open).await.0, 204);
    first.finish().await;

    // neither the code, the password nor the recovery key was ever logged again
    assert_eq!(count_in_log(&log, &code), 1);
    assert_eq!(count_in_log(&log, PASSWORD), 0);
    assert_eq!(count_in_log(&log, &recovery), 0);

    // a restart with the flag still given: the vault exists, setup mode is ignored (noted in the log)
    let again: Log = Arc::default();
    let second = start(options(data, Role::Server, &again)).await;
    first_line(&again).await;
    assert!(printed_codes(&again).is_empty());
    assert!(
        count_in_log(&again, "yok sayıldı") == 1,
        "{:?}",
        again.lock().unwrap()
    );
    assert_eq!(second.ask("GET", "/v1/setup", "").await.0, 404);
    assert_eq!(second.ask("POST", "/v1/setup", &right).await.0, 404);
    let (status, body) = second.ask("GET", "/v1/status", "").await;
    assert_eq!((status, body.contains("LOCKED")), (503, true), "{body}");
    second.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_start_prints_a_fresh_code_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let (a, b): (Log, Log) = (Arc::default(), Arc::default());
    let first = start(options(data.clone(), Role::Server, &a)).await;
    first_line(&a).await;
    let body = format!("{{\"code\":\"AAAA-AAAA\",\"password\":\"{PASSWORD}\"}}");
    // (the attempt ceiling itself is covered in kapi-api/tests/setup.rs with a manual clock)
    for _ in 0..3 {
        assert_eq!(first.ask("POST", "/v1/setup", &body).await.0, 403);
    }
    first.finish().await;
    let second = start(options(data, Role::Server, &b)).await;
    first_line(&b).await;
    second.finish().await;
    let (one, two) = (printed_codes(&a), printed_codes(&b));
    assert_eq!((one.len(), two.len()), (1, 1));
    assert_ne!(one, two, "a restart generates a new code");
    assert_eq!(count_in_log(&a, &one[0]), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_role_never_enters_setup_mode() {
    let dir = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let result = run_server(
        options(dir.path().join("kasa"), Role::Desktop, &log),
        listener,
        std::future::ready(()),
    )
    .await;
    assert!(result.is_err());
    assert!(printed_codes(&log).is_empty());
}

#[test]
fn the_flag_is_server_only_and_a_missing_vault_still_fails_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    // without the flag nothing changes
    let (code, err) = cli(&["serve", "--role", "server", "--data-dir", d], &[]);
    assert_eq!(code, 2);
    assert!(err.contains("kasa bulunamadı"), "{err}");
    // the desktop role (default and explicit) refuses it
    for args in [
        vec!["serve", "--setup", "--data-dir", d],
        vec!["serve", "--setup", "--role", "desktop", "--data-dir", d],
    ] {
        let (code, err) = cli(&args, &[]);
        assert_eq!(code, 2, "{args:?}");
        assert!(err.contains("--role server"), "{err}");
    }
    assert!(!data.exists(), "a refused start creates nothing");
    // an orphan database without a key file is not a place to start a fresh key
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("kapi.db"), b"x").unwrap();
    let (code, err) = cli(
        &["serve", "--setup", "--role", "server", "--data-dir", d],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("kapi.db"), "{err}");
}

#[test]
fn init_stays_available_as_the_fallback_path() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    let (code, _) = cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]);
    assert_eq!(code, 0);
    assert!(data.join(kapi_store::KEYFILE_NAME).is_file());
}
