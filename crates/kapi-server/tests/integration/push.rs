//! HTTPS push end to end on a loopback socket (6.4): a synthetic owner vault pushes through the
//! real `HttpsPush` sender to a synthetic `--role server` vault served by `run_server`. Nothing
//! outside the temp directories and 127.0.0.1 is touched.
use kapi_model::{Event, Utc};
use kapi_server::sync_push::HttpsPush;
use kapi_server::{run_server, Role, ServeOptions};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::worker::PushHandle;
use kapi_sync_io::{
    PushFail, PushKind, PushRequest, PushTransport, SyncWorker, SystemClock, WorkerConfig,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "synthetic-password-1";
const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";
const SERVER: &str = "00000000-0000-4000-8000-0000000000e5";
const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

fn event(index: u32) -> Event {
    Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "listen", "source": "lastfm", "device_id": OWNER,
        "dedup_key": format!("lastfm:{index}"), "title": format!("Parça {index}"),
        "subtitle": "Örnek Grup", "started_at": "2026-11-10T09:00:00Z", "duration_s": 30,
        "meta": {"artist": "Örnek Grup"}}))
    .unwrap()
}

async fn ask(port: u16, request: String) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_pushes_through_the_real_sender_and_frees_its_outbox_after_the_servers_ack() {
    let dir = tempfile::tempdir().unwrap();
    // Owner vault with history.
    let (ovault, recovery) = Vault::create(dir.path().join("owner"), PASSWORD, KDF).unwrap();
    let odb = Arc::new(
        Database::open_with(ovault.clone(), ovault.data_dir().join("kapi.db"), &|| {
            Ok(OWNER.to_owned())
        })
        .unwrap(),
    );
    let clock: IngestClock = Arc::new(Utc::now);
    Ingest::with_clock(odb.clone(), clock)
        .submit_events(&[event(1), event(2)])
        .unwrap();
    let key = ovault.verified_recovery_key(&recovery.to_string()).unwrap();
    odb.transaction(|c| {
        control::create_group_in(c, &key, control::Role::Desktop, Utc::now())?;
        sync_state::start_baselines(c, Utc::now())
    })
    .unwrap();
    // Server vault, paired as a group member, then locked on disk.
    let sdir = dir.path().join("server");
    let (svault, _) = Vault::create(&sdir, PASSWORD, KDF).unwrap();
    {
        let sdb = Database::open_with(svault.clone(), sdir.join("kapi.db"), &|| {
            Ok(SERVER.to_owned())
        })
        .unwrap();
        let now = Utc::now();
        let invite = pairing::owner_create_invite(&odb, now).unwrap();
        let started =
            pairing::join_begin(&sdb, &invite.text, &invite.owner_fingerprint, "VDS", now).unwrap();
        let info = pairing::owner_open_request(&odb, &started.request, now).unwrap();
        let offer =
            pairing::owner_approve(&odb, &info.pair_id, &started.sign_fingerprint, true, now)
                .unwrap();
        let confirm = pairing::join_confirm(&sdb, &offer, now).unwrap();
        let done = pairing::owner_finalize(&odb, &confirm, now).unwrap();
        pairing::join_finish(&sdb, &done.complete, now).unwrap();
        sdb.close();
    }
    svault.lock();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let options = ServeOptions {
        data_dir: sdir.clone(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Role::Server,
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: kapi_server::adapters::runner_factory_for(Role::Server),
        media: None,
        setup: None,
        setup_app: None,
        desktop_host: None,
    };
    let server = tokio::spawn(run_server(options, listener, async {
        let _ = stopped.await;
    }));

    // Locked: 503, nothing acknowledged.
    let packet_request = |body_len: usize| {
        format!("POST /v1/sync/packets HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/vnd.kapi.sync-packet\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n")
    };
    let locked = ask(port, format!("{}{}", packet_request(4), "abcd")).await;
    assert!(locked.starts_with("HTTP/1.1 503"), "{locked}");
    let body = format!("{{\"password\":\"{PASSWORD}\"}}");
    let unlock = ask(port, format!("POST /v1/unlock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await;
    assert!(unlock.starts_with("HTTP/1.1 204"), "{unlock}");
    let garbage = ask(port, format!("{}{}", packet_request(4), "abcd")).await;
    assert!(garbage.starts_with("HTTP/1.1 400"), "{garbage}");
    assert!(!garbage.contains("receipt"));

    // The owner's worker with the production transport, run on the blocking pool like the
    // server's own sync loop.
    odb.transaction(|c| {
        sync_state::set_push_target(
            c,
            &PushTarget {
                url: format!("http://127.0.0.1:{port}"),
                server_device_id: SERVER.into(),
            },
        )
    })
    .unwrap();
    let transport = HttpsPush::shared().unwrap();
    let worker_db = odb.clone();
    let report = tokio::task::spawn_blocking(move || {
        let mut worker = SyncWorker::new(
            worker_db,
            Arc::new(SystemClock),
            WorkerConfig {
                export_wait: Duration::ZERO,
                push: Some(PushHandle(transport)),
                ..WorkerConfig::default()
            },
        );
        worker.tick()
    })
    .await
    .unwrap();
    assert_eq!(report.error, None, "{report:?}");
    assert!(report.push && report.pushed >= 1, "{report:?}");
    let signed: i64 = odb
        .query_row(
            "SELECT COUNT(*) FROM sync_receipts WHERE receiver = ? AND signed IS NOT NULL",
            [SERVER],
            |r| r.get(0),
        )
        .unwrap();
    assert!(signed >= 1, "the server's signed receipt is stored");
    let queued: i64 = odb
        .query_row("SELECT COUNT(*) FROM sync_outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(queued, 0, "released only after the ACK");

    // A plain-http, non-loopback target never reaches the network.
    let refused = transport_refuses();
    assert_eq!(refused, PushFail::Url);

    let _ = stop.send(());
    server.await.unwrap().unwrap();
    // The server applied the owner's history durably.
    let _ = svault.unlock(PASSWORD);
    let sdb = Database::open_with(svault.clone(), sdir.join("kapi.db"), &|| {
        Ok(SERVER.to_owned())
    })
    .unwrap();
    let events: i64 = sdb
        .query_row(
            "SELECT COUNT(*) FROM events WHERE source = 'lastfm'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(events, 2);
}

fn transport_refuses() -> PushFail {
    let transport = HttpsPush::new().unwrap();
    transport
        .send(PushRequest::post_push(
            "http://example.invalid",
            PushKind::Packet,
            b"x",
        ))
        .unwrap_err()
}

// ---- `kapi sync push-target` / `push-clear` ---------------------------------------------------

mod cli_support {
    use kapi_server::{run, Env};
    use kapi_store::KdfParams;
    use std::io::Write;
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
    pub fn cli(args: &[&str], password: &str) -> (i32, String, String) {
        let (out, err) = (Sink::default(), Sink::default());
        let (p1, p2) = (password.to_owned(), password.to_owned());
        let mut env = Env {
            prompt: Box::new(move |_| p1.clone()),
            line: Box::new(move |_| p2.clone()),
            kdf: KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
        };
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let code = run(&args, &mut env);
        let text = |s: &Sink| String::from_utf8(s.0.lock().unwrap().clone()).unwrap();
        (code, text(&out), text(&err))
    }
}

#[test]
fn push_target_is_set_validated_shown_and_cleared_from_the_cli() {
    let dir = tempfile::tempdir().unwrap();
    let odir = dir.path().join("owner");
    let (ovault, recovery) = Vault::create(&odir, PASSWORD, KDF).unwrap();
    {
        let odb = Database::open_with(ovault.clone(), odir.join("kapi.db"), &|| {
            Ok(OWNER.to_owned())
        })
        .unwrap();
        let key = ovault.verified_recovery_key(&recovery.to_string()).unwrap();
        odb.transaction(|c| control::create_group_in(c, &key, control::Role::Desktop, Utc::now()))
            .unwrap();
        let sdir = dir.path().join("server");
        let (svault, _) = Vault::create(&sdir, PASSWORD, KDF).unwrap();
        let sdb = Database::open_with(svault.clone(), sdir.join("kapi.db"), &|| {
            Ok(SERVER.to_owned())
        })
        .unwrap();
        let now = Utc::now();
        let invite = pairing::owner_create_invite(&odb, now).unwrap();
        let started =
            pairing::join_begin(&sdb, &invite.text, &invite.owner_fingerprint, "VDS", now).unwrap();
        let info = pairing::owner_open_request(&odb, &started.request, now).unwrap();
        let offer =
            pairing::owner_approve(&odb, &info.pair_id, &started.sign_fingerprint, true, now)
                .unwrap();
        let confirm = pairing::join_confirm(&sdb, &offer, now).unwrap();
        let done = pairing::owner_finalize(&odb, &confirm, now).unwrap();
        pairing::join_finish(&sdb, &done.complete, now).unwrap();
        odb.close();
        sdb.close();
    }
    ovault.lock();
    let d = odir.to_str().unwrap();
    let run = |args: &[&str]| cli_support::cli(args, PASSWORD);

    // Not https, not loopback: refused before anything is stored.
    let (code, _, err) = run(&[
        "sync",
        "push-target",
        "http://vds.example.org",
        "--data-dir",
        d,
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("Hedef adres geçersiz"), "{err}");
    // The device list has no role=server member (the synthetic server joined as a desktop):
    // without --server-device the choice is not guessed.
    let (code, _, err) = run(&[
        "sync",
        "push-target",
        "https://vds.example.org",
        "--data-dir",
        d,
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("--server-device"), "{err}");
    // Unknown id: refused.
    let (code, _, _) = run(&[
        "sync",
        "push-target",
        "https://vds.example.org",
        "--server-device",
        "00000000-0000-4000-8000-0000000000ff",
        "--data-dir",
        d,
    ]);
    assert_ne!(code, 0);
    // Pinned explicitly: stored and shown.
    let (code, out, err) = run(&[
        "sync",
        "push-target",
        "https://vds.example.org",
        "--server-device",
        SERVER,
        "--data-dir",
        d,
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(SERVER), "{out}");
    let (_, status, _) = run(&["sync", "status", "--data-dir", d]);
    assert!(
        status.contains("HTTPS hedefi: https://vds.example.org"),
        "{status}"
    );
    let (code, _, _) = run(&["sync", "push-clear", "--data-dir", d]);
    assert_eq!(code, 0);
    let (_, status, _) = run(&["sync", "status", "--data-dir", d]);
    assert!(!status.contains("HTTPS hedefi"), "{status}");
}

#[test]
fn migrate_to_server_is_a_dry_run_by_default_and_apply_waits_for_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let odir = dir.path().join("owner");
    let (ovault, recovery) = Vault::create(&odir, PASSWORD, KDF).unwrap();
    {
        let odb = Database::open_with(ovault.clone(), odir.join("kapi.db"), &|| {
            Ok(OWNER.to_owned())
        })
        .unwrap();
        let key = ovault.verified_recovery_key(&recovery.to_string()).unwrap();
        odb.transaction(|c| control::create_group_in(c, &key, control::Role::Desktop, Utc::now()))
            .unwrap();
        let sdir = dir.path().join("server");
        let (svault, _) = Vault::create(&sdir, PASSWORD, KDF).unwrap();
        let sdb = Database::open_with(svault.clone(), sdir.join("kapi.db"), &|| {
            Ok(SERVER.to_owned())
        })
        .unwrap();
        let now = Utc::now();
        let invite = pairing::owner_create_invite(&odb, now).unwrap();
        let started =
            pairing::join_begin(&sdb, &invite.text, &invite.owner_fingerprint, "VDS", now).unwrap();
        let info = pairing::owner_open_request(&odb, &started.request, now).unwrap();
        let offer =
            pairing::owner_approve(&odb, &info.pair_id, &started.sign_fingerprint, true, now)
                .unwrap();
        let confirm = pairing::join_confirm(&sdb, &offer, now).unwrap();
        let done = pairing::owner_finalize(&odb, &confirm, now).unwrap();
        pairing::join_finish(&sdb, &done.complete, now).unwrap();
        odb.close();
        sdb.close();
    }
    ovault.lock();
    let d = odir.to_str().unwrap();
    let run = |args: &[&str]| cli_support::cli(args, PASSWORD);

    // Dry-run: shows the plan, changes nothing (no target is stored).
    let (code, out, err) = run(&[
        "sync",
        "migrate-to-server",
        "--server-device",
        SERVER,
        "--data-dir",
        d,
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("lastfm: sunucuya devredilecek"), "{out}");
    assert!(out.contains("hiçbir şey değişmedi"), "{out}");
    let (_, status, _) = run(&["sync", "status", "--data-dir", d]);
    assert!(!status.contains("HTTPS hedefi"), "{status}");
    // A bad address is refused before anything is stored.
    let (code, _, err) = run(&[
        "sync",
        "migrate-to-server",
        "http://vds.example.org",
        "--server-device",
        SERVER,
        "--apply",
        "--data-dir",
        d,
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("Hedef adres geçersiz"), "{err}");
    // Apply: the target is set, but the history has not reached the server (nothing acked), so
    // no source moves.
    let (code, out, err) = run(&[
        "sync",
        "migrate-to-server",
        "https://vds.example.org",
        "--server-device",
        SERVER,
        "--apply",
        "--data-dir",
        d,
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Bekliyor"), "{out}");
    assert!(!out.contains("Devredildi"), "{out}");
    let (_, status, _) = run(&["sync", "status", "--data-dir", d]);
    assert!(
        status.contains("HTTPS hedefi: https://vds.example.org"),
        "{status}"
    );
}
