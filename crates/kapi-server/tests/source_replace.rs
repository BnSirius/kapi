//! `PUT /v1/sources/{name}` with the request flag `replace_music_source` over real HTTP, the real
//! runner and a transport that never reaches anything. Synthetic vault only; loopback sockets
//! inside the isolated runner.
use kapi_api::runner::SourceHost;
use kapi_server::adapters::RunnerHost;
use kapi_server::{run, Env, Role, ServeOptions};
use kapi_sources::http::{BoxFuture, Request, Response, Transport, TransportError};
use kapi_sources::source::real_sleeper;
use kapi_sources::{default_sources, SourceRunner};
use kapi_store::KdfParams;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "synthetic-password-1";
const KEY: &str = "abcdef0123456789abcdef0123456789";
const AGENT: &str = "kapi/1.0 (fixture@example.invalid)";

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

/// Every request fails: no source ever reaches a service.
struct Unreachable;
impl Transport for Unreachable {
    fn send(&self, _request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async { Err(TransportError("unreachable")) })
    }
}

fn cli(args: &[&str]) -> (i32, String) {
    let out = Sink::default();
    let mut passwords = vec![PASSWORD.to_owned(), PASSWORD.to_owned()];
    let queue = Arc::new(Mutex::new(std::mem::take(&mut passwords)));
    let mut env = Env {
        prompt: Box::new(move |_| {
            let mut q = queue.lock().unwrap();
            if q.is_empty() {
                PASSWORD.to_owned()
            } else {
                q.remove(0)
            }
        }),
        line: Box::new(|_| String::new()),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(out.clone()),
        err: Box::new(Sink::default()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    (code, text)
}

#[tokio::test(flavor = "multi_thread")]
async fn replace_music_source_switches_sources_over_http() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d]).0, 0);
    let (code, out) = cli(&[
        "token",
        "create",
        "--data-dir",
        d,
        "--name",
        "y",
        "--scope",
        "admin",
    ]);
    assert_eq!(code, 0);
    let token = out.lines().nth(1).unwrap().to_owned();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let factory: kapi_api::runner::RunnerFactory = Arc::new(|db, ingest, clock| {
        let runner = SourceRunner::new(
            db,
            ingest,
            clock,
            Arc::new(Unreachable),
            real_sleeper(),
            default_sources(),
        );
        Arc::new(RunnerHost(Arc::new(runner))) as Arc<dyn SourceHost>
    });
    let options = ServeOptions {
        data_dir: data,
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Role::Desktop,
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: Some(factory),
        media: None,
        setup: None,
        setup_app: None,
        desktop_host: None,
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(kapi_server::run_server(options, listener, async {
        let _ = stopped.await;
    }));
    let ask = |method: &'static str, path: &'static str, auth: bool, body: String| {
        let token = token.clone();
        async move {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let bearer = if auth {
                format!("Authorization: Bearer {token}\r\n")
            } else {
                String::new()
            };
            let request = format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{bearer}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).await.unwrap();
            let status: u16 = text[9..12].parse().unwrap();
            let json = text
                .split_once("\r\n\r\n")
                .and_then(|(_, b)| serde_json::from_str::<Value>(b).ok())
                .unwrap_or(Value::Null);
            (status, json)
        }
    };
    let put = |path: &'static str, body: Value| ask("PUT", path, true, body.to_string());
    let get = |path: &'static str| ask("GET", path, true, String::new());

    let unlock = ask(
        "POST",
        "/v1/unlock",
        false,
        json!({"password": PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(unlock.0, 204);

    // A refused write says why: stable `reason` plus the validator's own fixed Turkish text.
    for (path, reason, detail) in [
        (
            "/v1/sources/listenbrainz",
            "listenbrainz_username_required",
            "ListenBrainz kullanıcı adı gerekli",
        ),
        (
            "/v1/sources/lastfm",
            "lastfm_username_required",
            "Last.fm kullanıcı adı gerekli",
        ),
    ] {
        let (status, body) = put(path, json!({"enabled": true})).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(
            body,
            json!({"detail": detail, "code": "FIELD_INVALID", "reason": reason})
        );
    }
    // Anything the validators do not name stays the plain body without a reason.
    let (status, body) = put("/v1/sources/lastfm", json!({"poll_seconds": "x"})).await;
    assert_eq!(status, 400);
    assert_eq!(
        body,
        json!({"detail": "geçersiz istek", "code": "FIELD_INVALID"})
    );

    let lastfm = json!({"enabled": true, "username": "fixture-user", "api_key": KEY});
    let listenbrainz = json!({"enabled": true, "username": "fixture-user", "user_agent": AGENT});
    assert_eq!(put("/v1/sources/lastfm", lastfm).await.0, 200);

    // without the flag the second music source is still refused
    let (status, refused) = put("/v1/sources/listenbrainz", listenbrainz.clone()).await;
    assert_eq!(status, 400);
    assert_eq!(refused["reason"], "another_music_source_enabled");
    // the flag is exactly `true`, for music sources only
    for bad in [json!(false), json!("true"), json!(1), json!(null)] {
        let mut body = listenbrainz.clone();
        body["replace_music_source"] = bad;
        assert_eq!(put("/v1/sources/listenbrainz", body).await.0, 400);
    }
    assert_eq!(
        put(
            "/v1/sources/trakt",
            json!({"enabled": true, "replace_music_source": true})
        )
        .await
        .0,
        400
    );
    let (status, detail) = get("/v1/sources/lastfm").await;
    assert_eq!(status, 200);
    assert_eq!(
        detail["settings"]["enabled"], true,
        "nothing changed so far"
    );

    // with the flag: lastfm is closed, listenbrainz opens
    let mut body = listenbrainz.clone();
    body["replace_music_source"] = json!(true);
    let (status, detail) = put("/v1/sources/listenbrainz", body).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["settings"]["enabled"], true);
    assert!(detail["settings"].get("replace_music_source").is_none());
    let (_, old) = get("/v1/sources/lastfm").await;
    assert_eq!(old["settings"]["enabled"], false);
    assert_eq!(old["status"]["enabled"], false);
    assert_eq!(old["status"]["state"], "off");
    assert!(old["status"].as_object().unwrap().contains_key("handover"));
    assert_eq!(
        old["settings"]["api_key_set"], true,
        "the old source keeps its credentials"
    );
    let (_, list) = get("/v1/sources").await;
    let enabled: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["enabled"] == true)
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(enabled, vec!["listenbrainz"]);

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}
