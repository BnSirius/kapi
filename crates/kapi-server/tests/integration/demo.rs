//! Isolated synthetic `--demo` mode tests.
use kapi_server::demo::{
    prepare_demo_vault, DEMO_MARKER_CONTENT, DEMO_MARKER_NAME, DEMO_PASSPHRASE,
};
use kapi_server::{run, run_demo_server, Env, Role, ServeOptions};
use kapi_store::KdfParams;
use serde_json::Value;
use std::io::Write;
use std::sync::{Arc, Mutex};

const TEST_KDF: KdfParams = KdfParams {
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
    let mut queue: Vec<String> = passwords.iter().map(|s| (*s).to_owned()).collect();
    let mut line_queue = queue.clone();
    let (out, err) = (Sink::default(), Sink::default());
    let mut env = Env {
        prompt: Box::new(move |_| {
            if queue.is_empty() {
                String::new()
            } else {
                queue.remove(0)
            }
        }),
        line: Box::new(move |_| {
            if line_queue.is_empty() {
                String::new()
            } else {
                line_queue.remove(0)
            }
        }),
        kdf: TEST_KDF,
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&owned, &mut env);
    (code, out.text(), err.text())
}

#[test]
fn demo_cli_rejects_unsafe_flag_combinations() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();

    // Exact existing error message for device unlock.
    let (code, _, err) = cli(
        &["serve", "--data-dir", d, "--demo", "--unlock-with-device"],
        &[],
    );
    assert_eq!(code, 2);
    assert_eq!(err, "Demo modunda cihaz anahtarıyla kilit açılamaz.\n");

    // Non-desktop role is refused.
    let (code, _, err) = cli(
        &["serve", "--data-dir", d, "--demo", "--role", "server"],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("masaüstü"), "{err}");

    // `--setup` (on desktop role) is refused.
    let (code, _, err) = cli(&["serve", "--data-dir", d, "--demo", "--setup"], &[]);
    assert_eq!(code, 2);
    assert!(err.contains("--setup"), "{err}");

    // `--setup-app` is refused.
    let (code, _, err) = cli(&["serve", "--data-dir", d, "--demo", "--setup-app"], &[]);
    assert_eq!(code, 2);
    assert!(err.contains("--setup"), "{err}");

    // Non-loopback host is refused.
    let (code, _, err) = cli(
        &["serve", "--data-dir", d, "--demo", "--host", "0.0.0.0"],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("loopback"), "{err}");
}

#[test]
fn demo_refuses_existing_non_demo_vault_without_modifying_it() {
    for filename in ["vault.db", "kapi.db", kapi_store::KEYFILE_NAME] {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(filename);
        let original = b"untouched-user-vault-bytes";
        std::fs::write(&target, original).unwrap();

        let err = prepare_demo_vault(dir.path(), TEST_KDF).unwrap_err();
        assert!(err.contains("mevcut kasa dizinini değiştiremez"), "{err}");
        assert!(!dir.path().join(DEMO_MARKER_NAME).exists());
        assert_eq!(std::fs::read(&target).unwrap(), original);
    }

    // Marker with invalid content is refused.
    let bad_marker = tempfile::tempdir().unwrap();
    std::fs::write(bad_marker.path().join(DEMO_MARKER_NAME), "fake\n").unwrap();
    let err = prepare_demo_vault(bad_marker.path(), TEST_KDF).unwrap_err();
    assert!(err.contains("mevcut kasa dizinini değiştiremez"), "{err}");

    // Marker present with kapi.db but missing kapi.key is refused fail-closed.
    let partial = tempfile::tempdir().unwrap();
    std::fs::write(partial.path().join(DEMO_MARKER_NAME), DEMO_MARKER_CONTENT).unwrap();
    std::fs::write(partial.path().join("kapi.db"), b"partial-db").unwrap();
    let err = prepare_demo_vault(partial.path(), TEST_KDF).unwrap_err();
    assert!(err.contains("mevcut kasa dizinini değiştiremez"), "{err}");

    // Symlink data_dir or symlink `.kapi-demo` is refused on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let base = tempfile::tempdir().unwrap();
        let real_dir = base.path().join("real");
        std::fs::create_dir(&real_dir).unwrap();
        let link_dir = base.path().join("link");
        symlink(&real_dir, &link_dir).unwrap();
        assert!(prepare_demo_vault(&link_dir, TEST_KDF).is_err());

        let dir_with_link = base.path().join("with-link-marker");
        std::fs::create_dir(&dir_with_link).unwrap();
        let marker_target = base.path().join("external-marker");
        std::fs::write(&marker_target, DEMO_MARKER_CONTENT).unwrap();
        symlink(&marker_target, dir_with_link.join(DEMO_MARKER_NAME)).unwrap();
        assert!(prepare_demo_vault(&dir_with_link, TEST_KDF).is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn run_demo_server_refuses_directory_without_valid_marker() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let options = ServeOptions {
        data_dir: dir.path().to_path_buf(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Role::Desktop,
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
    let err = run_demo_server(options, listener, std::future::pending())
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("mevcut kasa dizinini değiştiremez"),
        "{err}"
    );
}

fn http_body(raw: &str) -> &str {
    raw.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[tokio::test(flavor = "multi_thread")]
async fn demo_vault_seeds_synthetic_data_serves_api_and_reopens_cleanly() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("demo");

    // First call creates `.kapi-demo`, creates the vault, and seeds all categories.
    let vault = prepare_demo_vault(&data, TEST_KDF).unwrap();
    assert_eq!(
        std::fs::read_to_string(data.join(DEMO_MARKER_NAME)).unwrap(),
        DEMO_MARKER_CONTENT
    );
    vault.lock();
    drop(vault);

    // Second call reopens cleanly without failing or losing data.
    let vault_again = prepare_demo_vault(&data, TEST_KDF).unwrap();
    vault_again.lock();
    drop(vault_again);

    // Create a read token against the demo vault using the fixed synthetic passphrase.
    let (code, out, err) = cli(
        &[
            "token",
            "create",
            "--data-dir",
            data.to_str().unwrap(),
            "--name",
            "demo-reader",
            "--scope",
            "read",
        ],
        &[DEMO_PASSPHRASE],
    );
    assert_eq!(code, 0, "{err}");
    let token = out.lines().nth(1).unwrap().to_owned();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = ServeOptions {
        data_dir: data.clone(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Role::Desktop,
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
    let server = tokio::spawn(run_demo_server(options, listener, async {
        let _ = stopped.await;
    }));

    let get = |path: &str, bearer: Option<&str>| {
        let path = path.to_owned();
        let bearer = bearer.map(str::to_owned);
        async move {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let auth = bearer
                .map(|t| format!("Authorization: Bearer {t}\r\n"))
                .unwrap_or_default();
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}Connection: close\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut raw = String::new();
            stream.read_to_string(&mut raw).await.unwrap();
            raw
        }
    };

    // Server starts unlocked without keyring.
    let session = get("/v1/panel/session", None).await;
    assert!(session.starts_with("HTTP/1.1 200 OK"), "{session}");
    let session_json: Value = serde_json::from_str(http_body(&session)).unwrap();
    assert_eq!(session_json["locked"], false, "{session_json}");

    // `/v1/timeline` returns listen, watch, game, and read events.
    let timeline = get("/v1/timeline?limit=50", Some(&token)).await;
    assert!(timeline.starts_with("HTTP/1.1 200 OK"), "{timeline}");
    let timeline_json: Value = serde_json::from_str(http_body(&timeline)).unwrap();
    let items = timeline_json["items"].as_array().unwrap();
    assert!(
        items.len() >= 14,
        "expected >= 14 demo events, got {}",
        items.len()
    );
    for ty in ["listen", "watch", "game", "read"] {
        assert!(
            items.iter().any(|ev| ev["type"] == ty),
            "missing event type `{ty}` in timeline"
        );
    }

    // `/v1/media/events/{id}/detail` returns seeded rich metadata (`overview` included).
    for (event_id, expected_type) in [
        ("demo-ep-1", "episode"),
        ("demo-movie-1", "movie"),
        ("demo-game-steam", "game"),
    ] {
        let detail = get(&format!("/v1/media/events/{event_id}/detail"), Some(&token)).await;
        assert!(
            detail.starts_with("HTTP/1.1 200 OK"),
            "{event_id}: {detail}"
        );
        let json: Value = serde_json::from_str(http_body(&detail)).unwrap();
        assert_eq!(json["media_type"], expected_type, "{json}");
        let overview = json["metadata"]["overview"].as_str().unwrap_or("");
        assert!(
            !overview.is_empty(),
            "empty overview for {event_id}: {json}"
        );
    }

    // `/v1/reviews` returns all 4 seeded reviews (show, movie, game, book; including private and spoiler).
    let reviews_resp = get("/v1/reviews", Some(&token)).await;
    assert!(
        reviews_resp.starts_with("HTTP/1.1 200 OK"),
        "{reviews_resp}"
    );
    let reviews_json: Value = serde_json::from_str(http_body(&reviews_resp)).unwrap();
    let all_reviews = reviews_json["items"].as_array().unwrap();
    assert_eq!(all_reviews.len(), 4, "{reviews_json}");
    for kind in ["show", "movie", "game", "book"] {
        assert!(
            all_reviews.iter().any(|r| r["kind"] == kind),
            "missing review kind `{kind}`: {reviews_json}"
        );
    }
    assert!(all_reviews.iter().any(|r| r["visibility"] == "private"));
    assert!(all_reviews.iter().any(|r| r["spoiler"] == true));

    // `/public/reviews` works immediately (built-in `public` view is enabled).
    let public_resp = get("/public/reviews", None).await;
    assert!(public_resp.starts_with("HTTP/1.1 200 OK"), "{public_resp}");
    let public_json: Value = serde_json::from_str(http_body(&public_resp)).unwrap();
    let public_reviews = public_json["items"].as_array().unwrap();
    assert_eq!(public_reviews.len(), 3, "{public_json}");
    assert!(public_reviews.iter().any(|r| r["kind"] == "book"));

    // `/reviews` and `/panel` HTML pages respond cleanly, and runtime identity stays inside data_dir/.runtime.
    let reviews_html = get("/reviews", None).await;
    assert!(
        reviews_html.starts_with("HTTP/1.1 200 OK"),
        "{reviews_html}"
    );
    let panel_html = get("/panel", None).await;
    assert!(panel_html.starts_with("HTTP/1.1 200 OK"), "{panel_html}");
    assert!(
        data.join(".runtime")
            .join("kapi")
            .join(format!("server-{port}.key"))
            .is_file(),
        "demo identity key must be isolated inside data_dir/.runtime/kapi"
    );

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[test]
fn demo_atomic_staging_cleans_up_on_failure_and_leaves_no_temp_dirs() {
    let base = tempfile::tempdir().unwrap();
    let has_staging = || {
        std::fs::read_dir(base.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".kapi-demo-staging-")
            })
    };

    // Invalid KDF fails before publish: target dir must not be created and staging dir is removed.
    let missing = base.path().join("failed-demo");
    let bad_kdf = KdfParams {
        opslimit: 0,
        memlimit: 0,
    };
    assert!(prepare_demo_vault(&missing, bad_kdf).is_err());
    assert!(!missing.exists(), "failed init must not publish data_dir");
    assert!(!has_staging(), "failed init must clean up staging dir");

    // Existing empty directory is initialized atomically without leftover staging dirs.
    let empty = base.path().join("empty-demo");
    std::fs::create_dir(&empty).unwrap();
    let vault = prepare_demo_vault(&empty, TEST_KDF).unwrap();
    assert_eq!(
        std::fs::read_to_string(empty.join(DEMO_MARKER_NAME)).unwrap(),
        DEMO_MARKER_CONTENT
    );
    assert!(empty.join(kapi_store::KEYFILE_NAME).is_file());
    assert!(empty.join("kapi.db").is_file());
    assert!(!has_staging(), "successful init must leave no staging dir");
    vault.lock();
}
