//! The HTTPS push receiver routes (6.4) in process: a synthetic server vault behind
//! `App::handle`, a synthetic owner vault whose sealed packets are posted by hand. No sockets.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::{World, DEVICE};
use http_body_util::BodyExt;
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{
    PushFail, PushKind, PushLimits, PushMethod, PushReply, PushRequest, PushTransport, ReceiptDoc,
    SyncWorker, SystemClock, WorkerConfig,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";
const PACKET: &str = "application/vnd.kapi.sync-packet";
const CONTROL: &str = "application/vnd.kapi.sync-control";

struct Owner {
    _dir: tempfile::TempDir,
    db: Arc<Database>,
}
impl Owner {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (vault, recovery) = Vault::create(
            dir.path().join("data"),
            "synthetic-password-1",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let db = Arc::new(
            Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
                Ok(OWNER.to_owned())
            })
            .unwrap(),
        );
        let key = vault.verified_recovery_key(&recovery.to_string()).unwrap();
        let clock: IngestClock = Arc::new(Utc::now);
        let event = Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": "lastfm", "device_id": OWNER,
            "dedup_key": "lastfm:1", "title": "Parça", "subtitle": "Örnek Grup",
            "started_at": "2026-11-10T09:00:00Z", "duration_s": 30,
            "meta": {"artist": "Örnek Grup"}}))
        .unwrap();
        Ingest::with_clock(db.clone(), clock)
            .submit_events(&[event])
            .unwrap();
        db.transaction(|c| {
            control::create_group_in(c, &key, control::Role::Desktop, Utc::now())?;
            sync_state::start_baselines(c, Utc::now())
        })
        .unwrap();
        Self { _dir: dir, db }
    }
}

fn pair(owner: &Database, joiner: &Database) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(owner, now).unwrap();
    let started = pairing::join_begin(
        joiner,
        &invite.text,
        &invite.owner_fingerprint,
        "Sunucu",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(owner, &started.request, now).unwrap();
    let offer =
        pairing::owner_approve(owner, &info.pair_id, &started.sign_fingerprint, true, now).unwrap();
    let confirm = pairing::join_confirm(joiner, &offer, now).unwrap();
    let done = pairing::owner_finalize(owner, &confirm, now).unwrap();
    pairing::join_finish(joiner, &done.complete, now).unwrap();
}

/// Remembers what the sender would have sent and answers 503.
#[derive(Default)]
struct Capture(Mutex<Vec<Vec<u8>>>);
impl PushTransport for Capture {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Get {
            return Ok(PushReply {
                status: 404,
                body: Vec::new(),
                retry_after: None,
            });
        }
        if req.path == PushKind::Packet.path() {
            if let Some(body) = req.body {
                self.0.lock().unwrap().push(body.to_vec());
            }
        }
        Ok(PushReply {
            status: if req.path == PushKind::Control.path() {
                200
            } else {
                503
            },
            body: Vec::new(),
            retry_after: None,
        })
    }
}

struct Rig {
    world: World,
    owner: Owner,
    packets: Vec<Vec<u8>>,
}
async fn rig(receiver: Option<PushLimits>) -> Rig {
    let world = World::with(common::Options {
        configure: Some(Box::new(move |config| {
            if let Some(limits) = receiver {
                config.set_role(kapi_api::role::Role::Server, None);
                config.sync.receiver_limits = limits;
            }
        })),
        ..Default::default()
    });
    world.unlock().await;
    let owner = Owner::new();
    pair(&owner.db, &world.live().db);
    owner
        .db
        .transaction(|c| {
            sync_state::set_push_target(
                c,
                &PushTarget {
                    url: "https://kapi.example.test".into(),
                    server_device_id: DEVICE.into(),
                },
            )
        })
        .unwrap();
    let capture = Arc::new(Capture::default());
    let mut worker = SyncWorker::new(
        owner.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            push: Some(kapi_sync_io::worker::PushHandle(
                capture.clone() as Arc<dyn PushTransport>
            )),
            ..WorkerConfig::default()
        },
    );
    worker.tick();
    assert!(!capture.0.lock().unwrap().is_empty());
    let packets: Vec<Vec<u8>> = owner
        .db
        .read(|c| {
            c.all(
                "SELECT packet FROM sync_packets ORDER BY first_seq",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert!(!packets.is_empty());
    Rig {
        world,
        owner,
        packets,
    }
}

struct Answer {
    status: u16,
    retry_after: Option<String>,
    cache: Option<String>,
    body: Value,
}
async fn post(world: &World, path: &str, content_type: Option<&str>, body: Vec<u8>) -> Answer {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765")
        .header(header::CONTENT_LENGTH, body.len());
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::from(body)).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .unwrap_or_else(|_| panic!("aborted"));
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let header = |n: &str| parts.headers.get(n).map(|v| v.to_str().unwrap().to_owned());
    Answer {
        status: parts.status.as_u16(),
        retry_after: header("retry-after"),
        cache: header("cache-control"),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// P.8a: the answer satisfies the documented schema of `METHOD template`.
fn conforms(method: &str, template: &str, answer: &Answer) {
    common::contract::Contract::load().check_raw(
        method,
        template,
        answer.status,
        &serde_json::to_vec(&answer.body).unwrap(),
    );
}

fn lastfm(world: &World) -> i64 {
    world
        .live()
        .db
        .query_row(
            "SELECT COUNT(*) FROM events WHERE source = 'lastfm'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_receiver_the_routes_do_not_exist() {
    let world = World::new();
    world.unlock().await;
    for (path, ct) in [("/v1/sync/packets", PACKET), ("/v1/sync/control", CONTROL)] {
        let answer = post(&world, path, Some(ct), vec![1; 16]).await;
        assert_eq!(answer.status, 404, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_vault_is_a_503_with_no_ack() {
    let rig = rig(Some(PushLimits::default())).await;
    {
        let lc = rig.world.app.state.lifecycle().await;
        lc.lock(true).await;
    }
    let answer = post(
        &rig.world,
        "/v1/sync/packets",
        Some(PACKET),
        rig.packets[0].clone(),
    )
    .await;
    assert_eq!(answer.status, 503);
    assert!(answer.body.get("receipt").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_packet_is_applied_then_acknowledged_with_the_servers_signed_receipt() {
    let rig = rig(Some(PushLimits::default())).await;
    let path = "/v1/sync/packets";
    // Body type and size are checked before anything else.
    assert_eq!(
        post(&rig.world, path, None, rig.packets[0].clone())
            .await
            .status,
        400
    );
    assert_eq!(
        post(
            &rig.world,
            path,
            Some("application/json"),
            rig.packets[0].clone()
        )
        .await
        .status,
        400
    );
    let huge = post(&rig.world, path, Some(PACKET), vec![0; 4 * 1024 * 1024 + 1]).await;
    assert_eq!(huge.status, 413);
    assert_eq!(lastfm(&rig.world), 0);

    // Garbage is a fixed 400, not an ack.
    let garbage = post(&rig.world, path, Some(PACKET), vec![7; 200]).await;
    assert_eq!(garbage.status, 400);
    conforms("POST", "/v1/sync/packets", &garbage);
    assert!(garbage.body["code"].is_string() && garbage.body.get("receipt").is_none());

    let (first_ack, mut applied) = (None::<Value>, 0);
    let mut first_ack = first_ack;
    for bytes in &rig.packets {
        let answer = post(&rig.world, path, Some(PACKET), bytes.clone()).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.cache.as_deref(), Some("no-store"));
        assert_eq!(answer.body["status"], "applied");
        conforms("POST", "/v1/sync/packets", &answer);
        applied += 1;
        first_ack.get_or_insert(answer.body);
    }
    assert!(applied >= 1);
    assert_eq!(lastfm(&rig.world), 1, "durably applied");
    // K37: the HTTPS receiver keeps the exact applied bytes for the full-copy relay.
    let relayed: Vec<Vec<u8>> = rig
        .world
        .live()
        .db
        .read(|c| {
            c.all(
                "SELECT packet FROM sync_relay WHERE author = ? ORDER BY first_seq",
                [OWNER],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(relayed, rig.packets, "relayed byte for byte, once each");

    // The receipt is the server's, verifiable with its pinned key, and covers the packet.
    let ack = first_ack.unwrap();
    let receipt = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(ack["receipt"].as_str().unwrap())
            .unwrap()
    };
    let server_pk = rig
        .world
        .live()
        .db
        .read(control::device_keys)
        .unwrap()
        .unwrap()
        .sign_pk();
    let doc = ReceiptDoc::open(&receipt, &server_pk).unwrap();
    assert_eq!(doc.receiver, DEVICE);
    assert_eq!(doc.author, OWNER);
    assert_eq!(doc.applied_seq, ack["ack_seq"].as_u64().unwrap());
    assert_eq!(doc.hash, ack["ack_id"].as_str().unwrap());

    // The same package again: idempotent, "duplicate", the same position.
    let again = post(&rig.world, path, Some(PACKET), rig.packets[0].clone()).await;
    assert_eq!(again.status, 200);
    assert_eq!(again.body["status"], "duplicate");
    conforms("POST", "/v1/sync/packets", &again);
    assert_eq!(lastfm(&rig.world), 1);
    drop(rig.owner);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_rate_is_limited_per_device_with_retry_after() {
    let rig = rig(Some(PushLimits {
        device_burst: 1.0,
        device_rate: 0.0001,
        ..PushLimits::default()
    }))
    .await;
    let path = "/v1/sync/packets";
    let first = post(&rig.world, path, Some(PACKET), rig.packets[0].clone()).await;
    assert_eq!(first.status, 200);
    let second = post(&rig.world, path, Some(PACKET), rig.packets[0].clone()).await;
    assert_eq!(second.status, 429);
    assert_eq!(second.retry_after.as_deref(), Some("5"));
    assert_eq!(second.body["code"], "RATE_LIMITED");
    conforms("POST", "/v1/sync/packets", &second);
    assert!(second.body.get("receipt").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_signed_control_document_is_accepted_and_nothing_else_is() {
    let rig = rig(Some(PushLimits::default())).await;
    let docs = rig.owner.db.read(control::documents).unwrap();
    assert!(!docs.is_empty());
    let path = "/v1/sync/control";
    let ok = post(&rig.world, path, Some(CONTROL), docs[0].clone()).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(
        ok.body["status"], "duplicate",
        "the server paired with it already"
    );
    conforms("POST", "/v1/sync/control", &ok);
    assert_eq!(
        post(&rig.world, path, Some(PACKET), docs[0].clone())
            .await
            .status,
        400
    );
    let mut forged = docs[0].clone();
    let n = forged.len() / 2;
    forged[n] ^= 1;
    let bad = post(&rig.world, path, Some(CONTROL), forged).await;
    assert!(matches!(bad.status, 400 | 409), "{}", bad.status);
    assert!(bad.body["code"].is_string());
    conforms("POST", "/v1/sync/control", &bad);
}

async fn get(world: &World, path: &str, auth: Option<&str>) -> Answer {
    let mut builder = Request::builder()
        .method("GET")
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    if let Some(auth) = auth {
        builder = builder.header("x-kapi-auth", auth);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .unwrap_or_else(|_| panic!("aborted"));
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let header = |n: &str| parts.headers.get(n).map(|v| v.to_str().unwrap().to_owned());
    Answer {
        status: parts.status.as_u16(),
        retry_after: header("retry-after"),
        cache: header("cache-control"),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn signed(path: &str) -> String {
    let db = Owner::new();
    let keys = db.db.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&db.db).unwrap().unwrap();
    kapi_sync_io::sign_request(
        &keys.sign_seed,
        &trust.group_id(),
        OWNER,
        path,
        Utc::now().micros() / 1_000_000,
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pull_routes_need_a_receiver_a_device_signature_and_an_unlocked_vault() {
    // Desktop role: the routes do not exist.
    let world = World::new();
    world.unlock().await;
    for path in ["/v1/sync/heads", "/v1/sync/control/1", "/v1/sync/keys"] {
        assert_eq!(get(&world, path, None).await.status, 404, "{path}");
    }
    assert_eq!(
        post(
            &world,
            "/v1/sync/keys",
            Some("application/vnd.kapi.sync-capsule"),
            vec![1; 8]
        )
        .await
        .status,
        404
    );
    // Server role: no header, a foreign device, a bad route.
    let rig = rig(Some(PushLimits::default())).await;
    let none = get(&rig.world, "/v1/sync/heads", None).await;
    assert_eq!(
        (none.status, none.body["code"].clone()),
        (401, json!("SYNC_AUTH"))
    );
    conforms("GET", "/v1/sync/heads", &none);
    assert_eq!(none.cache.as_deref(), Some("no-store"));
    // OWNER is a known device of this server's group; a signature of a different group's key
    // (a fresh synthetic vault with the same id) is rejected, never answered.
    let stranger = signed("/v1/sync/heads");
    let answer = get(&rig.world, "/v1/sync/heads", Some(&stranger)).await;
    assert_eq!(answer.status, 401, "{:?}", answer.body);
    assert_eq!(
        get(&rig.world, "/v1/sync/control/x", Some(&stranger))
            .await
            .status,
        401
    );
    // Locked: 503.
    {
        let lc = rig.world.app.state.lifecycle().await;
        lc.lock(true).await;
    }
    assert_eq!(
        get(&rig.world, "/v1/sync/heads", Some(&stranger))
            .await
            .status,
        503
    );
}

/// A raw-body GET: status, content type and the bytes.
async fn get_raw(world: &World, path: &str, auth: Option<&str>) -> (u16, Option<String>, Vec<u8>) {
    let mut builder = Request::builder()
        .method("GET")
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    if let Some(auth) = auth {
        builder = builder.header("x-kapi-auth", auth);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .unwrap_or_else(|_| panic!("aborted"));
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes().to_vec();
    let ct = parts
        .headers
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_owned());
    (parts.status.as_u16(), ct, bytes)
}

/// K31 full copy: a paired device fetches the index and one sealed bundle of the VDS through the
/// real router; the packet body comes back raw with the packet content type.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_fetches_the_bundle_index_and_a_bundle_through_the_router() {
    // Desktop role (no receiver): the routes do not exist.
    let plain = World::new();
    plain.unlock().await;
    for path in ["/v1/sync/bundles/index/0", "/v1/sync/bundles/1"] {
        assert_eq!(get(&plain, path, None).await.status, 404, "{path}");
    }

    let rig = rig(Some(PushLimits::default())).await;
    // The VDS (the world) seals its own packets.
    let vds = rig.world.live().db.clone();
    let clock: IngestClock = Arc::new(Utc::now);
    let event = Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "listen", "source": "lastfm", "device_id": DEVICE,
        "dedup_key": "lastfm:vds-1", "title": "VDS parçası", "subtitle": "Örnek Grup",
        "started_at": "2026-11-11T09:00:00Z", "duration_s": 30,
        "meta": {"artist": "Örnek Grup"}}))
    .unwrap();
    Ingest::with_clock(vds.clone(), clock)
        .submit_events(&[event])
        .unwrap();
    let mut sealer = SyncWorker::new(
        vds,
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            serve_packets: true,
            ..WorkerConfig::default()
        },
    );
    let report = sealer.tick();
    assert_eq!(report.error, None, "{report:?}");

    let keys = rig.owner.db.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&rig.owner.db)
        .unwrap()
        .unwrap();
    let sign = |path: &str| {
        kapi_sync_io::sign_request(
            &keys.sign_seed,
            &trust.group_id(),
            OWNER,
            path,
            rig.world.app.state.clock().micros() / 1_000_000,
        )
        .unwrap()
    };

    let index_path = "/v1/sync/bundles/index/0";
    let (status, ct, body) = get_raw(&rig.world, index_path, Some(&sign(index_path))).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(ct.as_deref(), Some("application/json"));
    let index: Value = serde_json::from_slice(&body).unwrap();
    let items = index["items"].as_array().unwrap();
    assert!(!items.is_empty(), "{index}");
    assert!(index["through"].as_u64().unwrap() >= 1);
    let first = items[0]["first_seq"].as_u64().unwrap();
    let bytes = items[0]["bytes"].as_u64().unwrap() as usize;

    let bundle_path = format!("/v1/sync/bundles/{first}");
    let (status, ct, body) = get_raw(&rig.world, &bundle_path, Some(&sign(&bundle_path))).await;
    assert_eq!(status, 200);
    assert_eq!(ct.as_deref(), Some(PACKET));
    assert_eq!(body.len(), bytes);
    assert!(!body.is_empty() && body.len() <= kapi_store::sync_outbox::MAX_PACKET_BYTES);

    // Unknown bundle: fixed 404 code, bad cursor: 400 (both only after authentication).
    let unknown = "/v1/sync/bundles/999999";
    let miss = get(&rig.world, unknown, Some(&sign(unknown))).await;
    assert_eq!(
        (miss.status, miss.body["code"].clone()),
        (404, json!("BUNDLE_UNKNOWN"))
    );
    let bad = "/v1/sync/bundles/index/x";
    let bad = get(&rig.world, bad, Some(&sign(bad))).await;
    assert_eq!(
        (bad.status, bad.body["code"].clone()),
        (400, json!("BAD_CURSOR"))
    );

    // No header, a stranger's signature, a signature for another path: all the same 401.
    for path in [index_path, bundle_path.as_str()] {
        let none = get(&rig.world, path, None).await;
        assert_eq!(
            (none.status, none.body["code"].clone()),
            (401, json!("SYNC_AUTH")),
            "{path}"
        );
        assert_eq!(none.cache.as_deref(), Some("no-store"));
        let stranger = get(&rig.world, path, Some(&signed(path))).await;
        assert_eq!(stranger.status, 401, "{path}");
        assert_eq!(stranger.body["code"], json!("SYNC_AUTH"));
    }
    let wrong = get(&rig.world, &bundle_path, Some(&sign(index_path))).await;
    assert_eq!(
        (wrong.status, wrong.body["code"].clone()),
        (401, json!("SYNC_AUTH"))
    );
    // Not a read-through route: the owner token path never serves bundles.
    let owner_read = get(&rig.world, &bundle_path, None).await;
    assert_eq!(owner_read.status, 401);
}
