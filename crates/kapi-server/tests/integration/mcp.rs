//! `kapi mcp`: view-scoped, read-only stdio JSON-RPC 2.0 MCP server tests.
//! Covers CLI safety checks, mocked stdio protocol/polling/errors, and an end-to-end
//! loopback HTTP server with a restricted view token. Synthetic vault only.
use kapi_model::{Event, UsageHour};
use kapi_server::mcp::{
    serve_stdio, validate_mcp_url, ApiReply, ClientError, HttpMcpClient, McpClient,
};
use kapi_server::{run, Env, ServeOptions, VERSION};
use kapi_store::catalog::{
    upsert_item, MediaIdentifier, MediaItemInput, MediaKind, MediaRelation, RelationKind,
};
use kapi_store::ingest::Ingest;
use kapi_store::reviews::{
    upsert as upsert_review, Kind as ReviewKind, UpsertInput as ReviewUpsertInput,
    Visibility as ReviewVisibility,
};
use kapi_store::tokens::TokenStore;
use kapi_store::views::ViewStore;
use kapi_store::{Database, KdfParams, Vault};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Cursor, Write};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PASSWORD: &str = "synthetic-password-1";
const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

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

fn cli(args: &[&str], passwords: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let next = Rc::clone(&queue);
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
            let mut q = next.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        kdf: KDF,
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    (code, out.text(), err.text())
}

struct MockClient {
    replies: RefCell<VecDeque<Result<ApiReply, ClientError>>>,
    requests: RefCell<Vec<String>>,
    sleeps: RefCell<Vec<Duration>>,
}

impl MockClient {
    fn new(replies: Vec<Result<ApiReply, ClientError>>) -> Self {
        Self {
            replies: RefCell::new(replies.into()),
            requests: RefCell::new(Vec::new()),
            sleeps: RefCell::new(Vec::new()),
        }
    }
    fn requests(&self) -> Vec<String> {
        self.requests.borrow().clone()
    }
    fn sleep_count(&self) -> usize {
        self.sleeps.borrow().len()
    }
}

impl McpClient for MockClient {
    fn get(&self, path_and_query: &str) -> Result<ApiReply, ClientError> {
        self.requests.borrow_mut().push(path_and_query.to_owned());
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or(Err(ClientError::Network))
    }
    fn sleep(&self, duration: Duration) {
        self.sleeps.borrow_mut().push(duration);
    }
}

fn send_lines<C: McpClient>(lines: &[&str], client: &C) -> Vec<Value> {
    let input = format!("{}\n", lines.join("\n"));
    let mut out = Vec::new();
    serve_stdio(Cursor::new(input.as_bytes()), &mut out, client).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn cli_rejects_raw_token_non_loopback_http_and_unsafe_token_files() {
    // `--help` documents both `mcp` and `query`.
    let (code, help, err) = cli(&["--help"], &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(help.contains("mcp") && help.contains("query"), "{help}");

    // Token is never accepted as a CLI flag.
    let (code, _, _) = cli(&["mcp", "--token", "kapi_secret_token"], &[]);
    assert_eq!(code, 2);

    // Non-loopback http:// URLs are refused.
    for bad_url in [
        "http://kapi.example.invalid:8765",
        "http://192.168.1.5:8765",
        "http://0.0.0.0:8765",
        "https://169.254.169.254",
    ] {
        let (code, out, err) = cli(&["mcp", "--url", bad_url], &[]);
        assert_eq!(code, 2, "{bad_url}");
        assert!(out.is_empty());
        assert!(err.contains("--url"), "{bad_url}: {err}");
    }

    // Cannot combine --token-env and --token-file.
    let (code, _, err) = cli(
        &[
            "mcp",
            "--token-env",
            "KAPI_TEST_TOKEN",
            "--token-file",
            "/tmp/nonexistent",
        ],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("birlikte kullanılamaz"), "{err}");

    // Missing env var fails cleanly without leaking secrets.
    let (code, _, err) = cli(
        &["mcp", "--token-env", "KAPI_DEFINITELY_UNSET_MCP_TOKEN_TEST"],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("tanımlı değil"), "{err}");

    // Symlink token file is rejected.
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("token.txt");
    std::fs::write(&real, "kapi_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n").unwrap();
    let link = dir.path().join("token.link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let (code, _, err) = cli(&["mcp", "--token-file", link.to_str().unwrap()], &[]);
    assert_eq!(code, 2);
    assert!(err.contains("sembolik bağ"), "{err}");
    assert!(!err.contains("kapi_aaa"));
}

#[test]
fn stdio_protocol_polling_edge_cases_and_safe_error_mapping() {
    // Path traversal job_id in a 202 response must be rejected without polling.
    let client = MockClient::new(vec![
        Ok(ApiReply {
            status: 202,
            body: json!({"status": "pending", "job_id": "../secret"}).to_string(),
            retry_after: None,
        }),
        // Multiple 202s + 429 retry then 200 completion.
        Ok(ApiReply {
            status: 202,
            body: json!({"status": "pending", "job_id": "job_ok_1"}).to_string(),
            retry_after: None,
        }),
        Ok(ApiReply {
            status: 202,
            body: json!({"status": "pending", "job_id": "job_ok_1"}).to_string(),
            retry_after: None,
        }),
        Ok(ApiReply {
            status: 429,
            body: "busy".to_owned(),
            retry_after: Some(1),
        }),
        Ok(ApiReply {
            status: 200,
            body: json!({"kind": "artists", "items": [{"name": "Test", "count": 4}]}).to_string(),
            retry_after: None,
        }),
        // Transport errors.
        Err(ClientError::Timeout),
        Err(ClientError::Network),
        Err(ClientError::ReplyTooLarge),
    ]);

    let responses = send_lines(
        &[
            r#"{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":2026}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"artists"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_now"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_now"}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_now"}}"#,
            // Strict argument validation cases.
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"artists","start":"2026-01-01"}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"invalid_kind"}}}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"start":"2026-02-01T00:00:00Z","end":"2026-01-01T00:00:00Z"}}}"#,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"kapi_wrapped","arguments":{"year":"2025"}}}"#,
        ],
        &client,
    );

    assert_eq!(responses.len(), 10);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(responses[0]["result"]["serverInfo"]["version"], VERSION);

    // Malicious job_id rejected without polling it.
    assert_eq!(responses[1]["result"]["isError"], true);
    assert!(client.requests().iter().all(|r| !r.contains("secret")));

    // Default `period=all` used when start/end omitted on kapi_stats_top; polled through 202 + 429 -> 200.
    assert_eq!(responses[2]["result"]["isError"], false);
    assert!(responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Test"));
    assert_eq!(client.sleep_count(), 3);
    assert!(client
        .requests()
        .contains(&"/v1/stats/top?kind=artists&period=all".to_owned()));

    // Transport failures -> isError: true with fixed Turkish messages.
    assert_eq!(responses[3]["result"]["isError"], true);
    assert!(responses[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("zaman aşımı"));
    assert_eq!(responses[4]["result"]["isError"], true);
    assert!(responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("bağlanılamadı"));
    assert_eq!(responses[5]["result"]["isError"], true);
    assert!(responses[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("boyut sınırını"));

    // Invalid tool arguments -> JSON-RPC -32602.
    for response in &responses[6..=9] {
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_mcp_client_enforces_view_scope_against_real_loopback_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);

    // Populate vault with visible + hidden records and create a view-scoped read token.
    let vault = Vault::open(&data).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Arc::new(Database::open(Arc::clone(&vault), data.join("kapi.db")).unwrap());
    let ingest = Ingest::new(Arc::clone(&db));

    let events = vec![
        Event::from_value(&json!({
            "id": "mcp-e1",
            "kind": "instant",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "lastfm:mcp-e1",
            "title": "Acik Parca",
            "subtitle": "Gorunur Grup",
            "started_at": "2025-06-15T12:00:00Z",
            "duration_s": null,
            "meta": {"artist": "Gorunur Grup"}
        }))
        .unwrap(),
        Event::from_value(&json!({
            "id": "mcp-e2",
            "kind": "instant",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "lastfm:mcp-e2",
            "title": "Gizli Parca",
            "subtitle": "Gizli Sanatci",
            "started_at": "2025-06-15T12:05:00Z",
            "duration_s": null,
            "meta": {"artist": "Gizli Sanatci"}
        }))
        .unwrap(),
    ];
    ingest.submit_events(&events).unwrap();

    let usage = vec![
        UsageHour::from_value(&json!({
            "hour": "2025-06-15T12:00:00Z",
            "kind": "app",
            "name": "Firefox",
            "seconds": 600,
            "device_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
        UsageHour::from_value(&json!({
            "hour": "2025-06-15T12:00:00Z",
            "kind": "app",
            "name": "GizliUygulama",
            "seconds": 900,
            "device_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
    ];
    ingest.upsert_usage(&usage).unwrap();

    ingest
        .set_now(
            "listening",
            "lastfm",
            Some(&json!({
                "title": "Gizli Parca",
                "artist": "Gizli Sanatci",
                "album": null,
                "since": "2025-06-15T12:05:00Z"
            })),
        )
        .unwrap();
    ingest
        .set_now(
            "game",
            "steam",
            Some(&json!({
                "name": "Satranc",
                "since": "2025-06-15T12:00:00Z"
            })),
        )
        .unwrap();

    let views = ViewStore::new(&db);
    let restricted = views
        .create(
            "ai-ozet",
            &["listen"],
            &["listening", "game"],
            &["app"],
            false,
        )
        .unwrap();
    views
        .rule(&restricted.id, "artist", "Gizli Sanatci", false)
        .unwrap();
    views
        .rule(&restricted.id, "app", "GizliUygulama", false)
        .unwrap();

    let token = TokenStore::new(&db)
        .create_token("mcp-ai", &["read"], &restricted.id)
        .unwrap();
    drop(views);
    drop(db);
    vault.lock();

    // Start real loopback server and unlock it.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = ServeOptions {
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

    let unlock_body = format!("{{\"password\":\"{PASSWORD}\"}}");
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!(
        "POST /v1/unlock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{unlock_body}",
        unlock_body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 204"), "{resp}");

    // Exercise HttpMcpClient inside spawn_blocking (it owns its own sync runtime).
    let base_url = validate_mcp_url(&format!("http://127.0.0.1:{port}")).unwrap();
    let responses = tokio::task::spawn_blocking(move || {
        let client = HttpMcpClient::new(base_url.clone(), token).unwrap();
        let ok_res = send_lines(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_now"}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"limit":10}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":2025}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"artists","start":"2025-01-01","end":"2026-01-01","limit":10}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_wrapped","arguments":{"year":2025}}}"#,
            ],
            &client,
        );
        // Invalid token must fail with isError: true and never leak token.
        let bad_token = "kapi_invalid_token_do_not_leak_000000000000000".to_owned();
        let bad_client = HttpMcpClient::new(base_url, bad_token.clone()).unwrap();
        let err_res = send_lines(
            &[r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kapi_now"}}"#],
            &bad_client,
        );
        (ok_res, err_res, bad_token)
    })
    .await
    .unwrap();

    let (ok_res, err_res, bad_token) = responses;
    assert_eq!(ok_res.len(), 6);
    for r in &ok_res {
        assert_eq!(r["result"]["isError"], false, "{r}");
        let body = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            !body.contains("Gizli Sanatci"),
            "hidden artist leaked: {body}"
        );
        assert!(!body.contains("GizliUygulama"), "hidden app leaked: {body}");
    }
    // Visible data is present across tools.
    let now_body: Value =
        serde_json::from_str(ok_res[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(now_body["listening"].is_null());
    assert_eq!(now_body["game"]["name"], "Satranc");

    let timeline_text = ok_res[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(timeline_text.contains("Gorunur Grup"), "{timeline_text}");

    let top_text = ok_res[4]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(top_text.contains("Gorunur Grup"), "{top_text}");

    assert_eq!(err_res[0]["result"]["isError"], true);
    let err_text = err_res[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!err_text.contains(&bad_token), "{err_text}");

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_search_media_and_reviews_enforce_view_isolation() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let d = data.to_str().unwrap();
    assert_eq!(cli(&["init", "--data-dir", d], &[PASSWORD, PASSWORD]).0, 0);

    let vault = Vault::open(&data).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Arc::new(Database::open(Arc::clone(&vault), data.join("kapi.db")).unwrap());
    let ingest = Ingest::new(Arc::clone(&db));

    // Seed a visible show with season/episode hierarchy + watch event, plus a hidden show.
    let (show_id, ep_id) = db
        .transaction(|c| {
            let show = upsert_item(
                c,
                &MediaItemInput {
                    kind: MediaKind::Show,
                    title: "Acik Dizi".to_owned(),
                    subtitle: None,
                    release_year: Some(2024),
                    meta: json!({}),
                    identifiers: vec![MediaIdentifier::new("tmdb", "1001")],
                    relations: Vec::new(),
                },
                1_750_000_000,
            )?;
            let season = upsert_item(
                c,
                &MediaItemInput {
                    kind: MediaKind::Season,
                    title: "Sezon 1".to_owned(),
                    subtitle: Some("Acik Dizi".to_owned()),
                    release_year: Some(2024),
                    meta: json!({"season": 1}),
                    identifiers: vec![MediaIdentifier::new("tmdb", "1001-s1")],
                    relations: vec![MediaRelation {
                        parent_id: show.id.clone(),
                        child_id: String::new(),
                        rel: RelationKind::SeasonOf,
                        position: Some(1),
                    }],
                },
                1_750_000_000,
            )?;
            let ep = upsert_item(
                c,
                &MediaItemInput {
                    kind: MediaKind::Episode,
                    title: "Ilk Bolum".to_owned(),
                    subtitle: Some("Acik Dizi".to_owned()),
                    release_year: Some(2024),
                    meta: json!({"season": 1, "episode": 1}),
                    identifiers: vec![MediaIdentifier::new("tmdb", "1001-s1e1")],
                    relations: vec![MediaRelation {
                        parent_id: season.id.clone(),
                        child_id: String::new(),
                        rel: RelationKind::EpisodeOf,
                        position: Some(1),
                    }],
                },
                1_750_000_000,
            )?;
            upsert_item(
                c,
                &MediaItemInput {
                    kind: MediaKind::Show,
                    title: "Gizli Dizi".to_owned(),
                    subtitle: None,
                    release_year: Some(2024),
                    meta: json!({}),
                    identifiers: vec![MediaIdentifier::new("tmdb", "9999")],
                    relations: Vec::new(),
                },
                1_750_000_000,
            )?;
            upsert_review(
                c,
                &ReviewUpsertInput {
                    kind: ReviewKind::Show,
                    item_key: "tmdb:1001".to_owned(),
                    title: "Acik Dizi".to_owned(),
                    rating: Some(9),
                    body: "Cok basarili bir bilimkurgu.".to_owned(),
                    spoiler: false,
                    visibility: ReviewVisibility::Public,
                },
                "2025-06-15T12:00:00.000000Z",
            )?;
            upsert_review(
                c,
                &ReviewUpsertInput {
                    kind: ReviewKind::Show,
                    item_key: "tmdb:9999".to_owned(),
                    title: "Gizli Dizi".to_owned(),
                    rating: Some(8),
                    body: "Bu inceleme gizli kalmali.".to_owned(),
                    spoiler: false,
                    visibility: ReviewVisibility::Private,
                },
                "2025-06-15T12:05:00.000000Z",
            )?;
            Ok((show.id, ep.id))
        })
        .unwrap();

    let watch_event = Event::from_value(&json!({
        "id": "mcp-watch-1",
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": "00000000-0000-4000-8000-000000000001",
        "dedup_key": "trakt:mcp-watch-1",
        "title": "Ilk Bolum",
        "subtitle": "Acik Dizi",
        "started_at": "2025-06-15T11:00:00Z",
        "duration_s": 2400,
        "meta": {"show": "Acik Dizi"}
    }))
    .unwrap();
    ingest.submit_events(&[watch_event]).unwrap();
    db.transaction(|c| {
        c.execute(
            "UPDATE events SET media_item_id = ? WHERE id = ?",
            [show_id.as_str(), "mcp-watch-1"],
        )?;
        Ok(())
    })
    .unwrap();

    let views = ViewStore::new(&db);
    let restricted = views
        .create("ai-katalog", &["watch"], &[], &[], false)
        .unwrap();
    views
        .rule(&restricted.id, "show", "Gizli Dizi", false)
        .unwrap();

    let tokens = TokenStore::new(&db);
    let owner_token = tokens
        .create_token("mcp-owner", &["read"], "owner")
        .unwrap();
    let restricted_token = tokens
        .create_token("mcp-restricted", &["read"], &restricted.id)
        .unwrap();
    drop(tokens);
    drop(views);
    drop(db);
    vault.lock();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = ServeOptions {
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

    let unlock_body = format!("{{\"password\":\"{PASSWORD}\"}}");
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!(
        "POST /v1/unlock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{unlock_body}",
        unlock_body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 204"), "{resp}");

    let base_url = validate_mcp_url(&format!("http://127.0.0.1:{port}")).unwrap();
    let show_id_for_task = show_id.clone();
    let restricted_token_copy = restricted_token.clone();
    let (owner_res, restricted_res) = tokio::task::spawn_blocking(move || {
        let owner_client = HttpMcpClient::new(base_url.clone(), owner_token).unwrap();
        let owner_calls = [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"Dizi"}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"visibility":"private"}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:9999"}}})
                .to_string(),
        ];
        let owner_refs: Vec<&str> = owner_calls.iter().map(String::as_str).collect();
        let owner_res = send_lines(&owner_refs, &owner_client);

        let restricted_client =
            HttpMcpClient::new(base_url, restricted_token_copy).unwrap();
        let restricted_calls = [
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"Dizi","kind":"show","limit":10}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":show_id_for_task}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":show_id_for_task,"section":"children","season":1}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":show_id_for_task,"section":"history","limit":5}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:1001"}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"visibility":"private"}}})
                .to_string(),
            json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:9999"}}})
                .to_string(),
        ];
        let restricted_refs: Vec<&str> = restricted_calls.iter().map(String::as_str).collect();
        let restricted_res = send_lines(&restricted_refs, &restricted_client);
        (owner_res, restricted_res)
    })
    .await
    .unwrap();

    // Owner read token sees both public and private records.
    for r in &owner_res {
        assert_eq!(r["result"]["isError"], false, "{r}");
    }
    let owner_search = owner_res[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        owner_search.contains("Acik Dizi") && owner_search.contains("Gizli Dizi"),
        "{owner_search}"
    );
    let owner_private_list = owner_res[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        owner_private_list.contains("Gizli Dizi"),
        "{owner_private_list}"
    );
    let owner_private_one = owner_res[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        owner_private_one.contains("Bu inceleme gizli kalmali."),
        "{owner_private_one}"
    );

    // Restricted view sees only allowed items/children/history/public reviews.
    let search_text = restricted_res[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        restricted_res[0]["result"]["isError"], false,
        "{search_text}"
    );
    assert!(search_text.contains("Acik Dizi"), "{search_text}");
    assert!(!search_text.contains("Gizli Dizi"), "{search_text}");

    let detail_json: Value = serde_json::from_str(
        restricted_res[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        restricted_res[1]["result"]["isError"], false,
        "{detail_json}"
    );
    assert_eq!(detail_json["id"], show_id);
    assert_eq!(detail_json["title"], "Acik Dizi");

    let children_json: Value = serde_json::from_str(
        restricted_res[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        restricted_res[2]["result"]["isError"], false,
        "{children_json}"
    );
    assert_eq!(children_json["items"][0]["id"], ep_id);

    let history_json: Value = serde_json::from_str(
        restricted_res[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        restricted_res[3]["result"]["isError"], false,
        "{history_json}"
    );
    assert_eq!(history_json["items"][0]["id"], "mcp-watch-1");

    let reviews_text = restricted_res[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        restricted_res[4]["result"]["isError"], false,
        "{reviews_text}"
    );
    assert!(reviews_text.contains("Acik Dizi"), "{reviews_text}");
    assert!(!reviews_text.contains("Gizli Dizi"), "{reviews_text}");
    assert!(!reviews_text.contains("gizli kalmali"), "{reviews_text}");

    let public_one: Value = serde_json::from_str(
        restricted_res[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        restricted_res[5]["result"]["isError"], false,
        "{public_one}"
    );
    assert_eq!(public_one["item_key"], "tmdb:1001");
    assert_eq!(public_one["rating"], 9);

    // Asking for private reviews on a restricted view -> safe 403 error with no secret leak.
    assert_eq!(restricted_res[6]["result"]["isError"], true);
    let forbidden_text = restricted_res[6]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        forbidden_text.contains("Erişim reddedildi"),
        "{forbidden_text}"
    );
    assert!(
        !forbidden_text.contains(&restricted_token),
        "{forbidden_text}"
    );
    assert!(
        !forbidden_text.contains("gizli kalmali"),
        "{forbidden_text}"
    );

    // Fetching a private review directly on a restricted view -> safe 404 error.
    assert_eq!(restricted_res[7]["result"]["isError"], true);
    let not_found_text = restricted_res[7]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(not_found_text.contains("bulunamadı"), "{not_found_text}");
    assert!(
        !not_found_text.contains(&restricted_token),
        "{not_found_text}"
    );
    assert!(
        !not_found_text.contains("gizli kalmali"),
        "{not_found_text}"
    );

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}
