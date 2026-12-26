//! 6.9 VDS rolü (6.1/6.2/6.4/6.5 + K1/K2/K4/K5) güvenlik incelemesinin kanıt testleri.
//! Tamamen yapay: geçici kasa, süreç içi istemci
//! ve geri döngü soketi; gerçek veri/servis yok. Her test İSTENEN güvenlik davranışını savunur;
//! başarısız olan test, adı `vN_` ile başlayan bulguyu kanıtlar (stil: `audit_7_0.rs`).
//!
//! Beklenen sonuç (inceleme anında): V1, V1b, V2, V3, V4, V5, V6 ve V8 BAŞARISIZ olur
//! (bulgu kanıtı; V7 Docker/compose bulgusudur, `deploy/` izole çalıştırıcıda bağlı olmadığı için
//! test yoktur, raporda statik kanıtla verilmiştir); `controls_*` testleri geçer (kontrol edildi, sorun yok).
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::*;
use http_body_util::BodyExt;
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{
    PushFail, PushKind, PushLimits, PushMethod, PushReply, PushRequest, PushTransport, SyncWorker,
    SystemClock, WorkerConfig,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OWNER: &str = "00000000-0000-4000-8000-0000000000a1";
const PACKET: &str = "application/vnd.kapi.sync-packet";
const PUBLIC: &str = "kapi.example.test";
const HTTPS: [(&str, &str); 2] = [("Host", PUBLIC), ("X-Forwarded-Proto", "https")];

// ---- yapay owner + sunucu kasası (tests/sync_push.rs ile aynı kurulum) --------------------------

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

/// Sunucu rolü (alıcı açık) + gruba eşleşmiş yapay owner; owner'ın mühürlü paketleri hazır.
async fn rig(limits: PushLimits) -> Rig {
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.set_role(kapi_api::role::Role::Server, None);
            config.sync.receiver_limits = limits;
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
    body: Value,
}

async fn request(
    world: &World,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: Vec<u8>,
) -> Answer {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    if method == "POST" {
        builder = builder.header(header::CONTENT_LENGTH, body.len());
    }
    for (name, value) in headers {
        builder = builder.header(*name, value.as_str());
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
    Answer {
        status: parts.status.as_u16(),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn post_packet(world: &World, body: Vec<u8>) -> Answer {
    request(
        world,
        "POST",
        "/v1/sync/packets",
        &[("content-type", PACKET.to_owned())],
        body,
    )
    .await
}

/// Owner cihazının (grupta bilinen, etkin üye) geçerli `x-kapi-auth` değeri; zaman damgası
/// SUNUCU saatine göredir.
fn owner_auth(rig: &Rig, path: &str) -> String {
    let keys = rig.owner.db.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&rig.owner.db)
        .unwrap()
        .unwrap();
    let now_s = rig.world.app.state.clock().micros() / 1_000_000;
    kapi_sync_io::sign_request(&keys.sign_seed, &trust.group_id(), OWNER, path, now_s).unwrap()
}

async fn pull(rig: &Rig, path: &str, auth: Option<String>) -> Answer {
    let headers: Vec<(&str, String)> = auth.into_iter().map(|a| ("x-kapi-auth", a)).collect();
    request(&rig.world, "GET", path, &headers, Vec::new()).await
}

// ---- V1: kimliksiz istek sunucu geneli bütçeyi tüketir (push) -------------------------------------

/// V1: `receive_packet` sunucu geneli 32 MiB/dk bütçesini paket AYRIŞTIRILMADAN ve imza
/// doğrulanmadan harcar (`https.rs:364`, `admit_global`). Kimliksiz bir saldırgan 8 x 4 MiB çöp
/// gövdeyle (yaklaşık 4,5 Mbit/s) dakikalık bütçeyi bitirir; ardından grubun meşru cihazı
/// `429 RATE_LIMITED` alır. Belge "yabancı bir istemci başkasının kotasını tüketemez" der
/// (SENKRON-HTTPS.md §Sınırlar) ama bu yalnız cihaz kotası için doğrudur.
#[tokio::test(flavor = "multi_thread")]
async fn v1_stranger_garbage_exhausts_the_global_push_budget() {
    let rig = rig(PushLimits::default()).await;
    for n in 0..8 {
        let junk = post_packet(&rig.world, vec![0; 4 * 1024 * 1024]).await;
        assert_eq!(junk.status, 400, "çöp paket #{n} ayrıştırma hatası olmalı");
    }
    let legit = post_packet(&rig.world, rig.packets[0].clone()).await;
    assert_eq!(
        legit.status, 200,
        "meşru cihazın paketi kimliksiz çöp yüzünden reddedildi: {} {}",
        legit.status, legit.body
    );
}

/// V1b: aynı kusur çekme (pull) tarafında: kimliksiz `GET` başına 512 bayt sunucu geneli bütçeden
/// düşer (`pull.rs:109`) ve header biçimi/imza denetiminden ÖNCE. Bütçe küçültülerek mekanizma
/// gösterilir (varsayılanda 32 MiB/512 B = dakikada 65 536 istek).
#[tokio::test(flavor = "multi_thread")]
async fn v1b_stranger_pull_probes_exhaust_the_global_budget() {
    let rig = rig(PushLimits {
        global_bytes_per_min: 8 * 512,
        device_burst: 100.0,
        ..PushLimits::default()
    })
    .await;
    let path = "/v1/sync/heads";
    let first = pull(&rig, path, Some(owner_auth(&rig, path))).await;
    assert_eq!(
        first.status, 200,
        "ön koşul: meşru çekme çalışmalı: {}",
        first.body
    );
    for _ in 0..7 {
        let none = pull(&rig, path, None).await;
        assert_eq!(none.status, 401);
    }
    let legit = pull(&rig, path, Some(owner_auth(&rig, path))).await;
    assert_eq!(
        legit.status, 200,
        "meşru çekme kimliksiz yoklamalar yüzünden reddedildi: {} {}",
        legit.status, legit.body
    );
}

// ---- V2: kimliksiz yavaş gövde bağlantı sınırını doldurur -------------------------------------------

/// V2: kimlik doğrulanmadan önce gövde okunur (`app.rs`, `BODY_TIMEOUT` = 30 sn, istemci başına
/// sınır yok); Caddy gövdeyi tamponlamaz ve varsayılan `read_body` zaman aşımı yoktur. Sınır
/// kadar (burada 4; üretimde 256) kimliksiz yarım gövde bağlantısı, 30 sn boyunca meşru tüm
/// istekleri `503`'e çevirir. 6 sn sonra yeni bir `GET /health` yanıtlanmalıdır.
#[tokio::test(flavor = "multi_thread")]
async fn v2_stalled_unauthenticated_bodies_hold_every_connection_slot() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    let world = World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.max_connections = 4;
            c.set_role(kapi_api::role::Role::Server, None);
        })),
        ..Options::default()
    });
    world.unlock().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(kapi_api::serve::serve(world.app.clone(), listener, async {
        let _ = stopped.await;
    }));
    let connect = || {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s
    };
    let health = || {
        let mut s = connect();
        let _ =
            s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let mut text = String::new();
        let _ = s.read_to_string(&mut text);
        text
    };
    assert!(health().starts_with("HTTP/1.1 200"), "ön koşul");
    // ön koşul bağlantısının yuvası serbest kalsın (yarış olmasın)
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stalled: Vec<TcpStream> = (0..4)
        .map(|_| {
            let mut s = connect();
            s.write_all(
                b"POST /v1/sync/packets HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                  Content-Type: application/vnd.kapi.sync-packet\r\n\
                  Content-Length: 1000000\r\n\r\nAAAA",
            )
            .unwrap();
            s
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let answer = health();
    drop(stalled);
    let _ = stop.send(());
    let _ = server.await;
    assert!(
        answer.starts_with("HTTP/1.1 200"),
        "kimliksiz yarım gövdeler 6 sn sonra hâlâ tüm bağlantıları tutuyor: {answer:?}"
    );
}

// ---- V3: dağıtık yanlış giriş, sahibi kilitler ---------------------------------------------------------

/// V3: giriş/kilit açma sınırlayıcısı istemci başına 5, TOPLAM 20 başarısızlıkta (15 dk) herkesi
/// kilitler (`sessions.rs:254`). Her denemede farklı (ör. IPv6) adres kullanan kimliksiz bir
/// saldırgan 20 yanlış parolayla sahibin doğru parolasını 15 dk boyunca `429`'a çevirir ve
/// tekrarlayabilir. Yeniden başlatma sonrası kasa kilitli olduğundan (K4: yalnız web parolası)
/// sunucu ve senkron alıcı da kilitli kalır.
#[tokio::test(flavor = "multi_thread")]
async fn v3_distributed_failed_logins_lock_the_owner_out() {
    let world = World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.allowed_hosts.insert(PUBLIC.to_owned());
            c.network
                .trusted_proxies
                .insert("127.0.0.1".parse().unwrap());
        })),
        ..Options::default()
    });
    world.unlock().await;
    for n in 0..20 {
        // 20 farklı /64 (aynı /64 içindeki adresler artık tek kovadır, 6. denemede 429 alır)
        let xff = format!("2001:db8:0:{n:x}::1");
        let bad = world
            .send(
                "POST",
                "/v1/panel/login",
                &[("Host", PUBLIC), ("X-Forwarded-For", &xff)],
                Some(json!({"password": "synthetic-wrong-password"})),
            )
            .await;
        assert_eq!(bad.status, 401, "yanlış parola #{n}");
    }
    let owner = world
        .send(
            "POST",
            "/v1/panel/login",
            &[("Host", PUBLIC), ("X-Forwarded-For", "203.0.113.77")],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(
        owner.status,
        204,
        "sahibin doğru parolası, hiç denemediği adresten bile {} (Retry-After: {:?})",
        owner.status,
        owner.header("retry-after")
    );
}

/// V3 (düzeltme): bir saldırganın tek /64'ü içindeki farklı adresleri tek kovadır; 6. denemede
/// `429` alır ve toplam sayacı ancak o kovanın 5 başarısızlığı kadar ilerler.
#[tokio::test(flavor = "multi_thread")]
async fn v3_one_ipv6_slash_64_is_a_single_bucket() {
    let world = World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.allowed_hosts.insert(PUBLIC.to_owned());
            c.network
                .trusted_proxies
                .insert("127.0.0.1".parse().unwrap());
        })),
        ..Options::default()
    });
    world.unlock().await;
    let mut statuses = Vec::new();
    for n in 0..8 {
        let xff = format!("2001:db8:0:1::{n:x}");
        let bad = world
            .send(
                "POST",
                "/v1/panel/login",
                &[("Host", PUBLIC), ("X-Forwarded-For", &xff)],
                Some(json!({"password": "synthetic-wrong-password"})),
            )
            .await;
        statuses.push(bad.status);
    }
    assert_eq!(statuses, [401, 401, 401, 401, 401, 429, 429, 429]);
    let owner = world
        .send(
            "POST",
            "/v1/panel/login",
            &[("Host", PUBLIC), ("X-Forwarded-For", "203.0.113.77")],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(owner.status, 204);
}

// ---- V4: /app oturum türü K1 `__Host-` adını tanımıyor ---------------------------------------------

/// V4: `webapp::kind_of` panel oturumunu sabit `kapi_session` adıyla arar (`webapp.rs:361`);
/// K1 https'te yalnız `__Host-kapi_session` verir. Sonuç: https'te sahibin panel oturumu
/// `/v1/app/session` ve `/app` için "oturum yok" sayılır (işlevsel gerileme) ve https'te
/// önek-siz `kapi_session` adı hâlâ okunan tek yer burasıdır (K1'in çerez-atma korumasında delik).
#[tokio::test(flavor = "multi_thread")]
async fn v4_app_session_kind_must_follow_the_host_prefixed_panel_cookie() {
    let world = World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.allowed_hosts.insert(PUBLIC.to_owned());
            c.network
                .trusted_proxies
                .insert("127.0.0.1".parse().unwrap());
        })),
        ..Options::default()
    });
    world.unlock().await;
    let login = world
        .send(
            "POST",
            "/v1/panel/login",
            &HTTPS,
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(login.status, 204);
    let session = login
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .find(|c| c.starts_with("__Host-kapi_session="))
        .map(|c| c.split(';').next().unwrap().to_owned())
        .expect("https girişi __Host- oturum çerezi verir");
    let headers = [
        ("Host", PUBLIC),
        ("X-Forwarded-Proto", "https"),
        ("Cookie", session.as_str()),
    ];
    // ön koşul: aynı çerezle panel oturumu geçerli
    let panel = world.send("GET", "/v1/panel/session", &headers, None).await;
    assert_eq!(panel.json()["authenticated"], json!(true), "ön koşul");
    let app = world.send("GET", "/v1/app/session", &headers, None).await;
    assert_eq!(
        app.json()["kind"],
        json!("owner"),
        "https'te sahibin panel oturumu /v1/app/session'da tanınmıyor: {}",
        String::from_utf8_lossy(&app.body)
    );
    let shell = world.send("GET", "/app/", &headers, None).await;
    assert_eq!(
        shell.status, 200,
        "/app kabuğu sahibe 302 /app/giris veriyor"
    );
}

// ---- V5: /health anonim sürüm bilgisi veriyor ------------------------------------------------------

/// V5 (sertleştirme): `GET /health` internetten kimliksiz erişilebilir ve `version` +
/// `locked` döner (`handlers.rs:44`). Docker HEALTHCHECK yalnız 200 durumuna bakar.
#[tokio::test(flavor = "multi_thread")]
async fn v5_health_must_not_disclose_version_to_anonymous_callers() {
    let world = World::new();
    world.unlock().await;
    let reply = world
        .send("GET", "/health", &[("Host", "127.0.0.1:8765")], None)
        .await;
    assert_eq!(reply.status, 200);
    assert!(
        reply.json().get("version").is_none(),
        "anonim /health sürüm sızdırıyor: {}",
        String::from_utf8_lossy(&reply.body)
    );
}

// ---- V6: güvenilen vekil CIDR'ı her şeyi kapsayabiliyor -------------------------------------------

/// V6 (sertleştirme): `Cidr::parse("0.0.0.0/0")`/`::/0` kabul edilir; yapılandırma bir yazım
/// hatasıyla `X-Forwarded-For/Proto` güvenini tüm internete açar (sınırlayıcı atlatma, sahte
/// Secure/HSTS). `docs/SUNUCU-ROLU.md` örnek olarak `172.16.0.0/12` (tüm Docker ağları) verir.
#[test]
fn v6_trusted_proxy_cidr_must_refuse_match_everything_prefixes() {
    use kapi_api::http::Cidr;
    for wide in ["0.0.0.0/0", "::/0", "0.0.0.0/1"] {
        assert!(
            Cidr::parse(wide).is_none(),
            "{wide} güvenilen vekil olarak kabul edildi"
        );
    }
}

// ---- V8: pull zaman damgası aşırı değerlerde taşma (yalnız debug; release sarar) --------------

/// V8 (gizli, yalnız `overflow-checks` açık derlemede): `pull.rs:140` `now_s(clock) - ts`
/// ts = i64::MIN iken taşar. Release'te sarar ve `STALE_REQUEST` döner; test/debug
/// derlemesinde panik -> 500. `saturating_sub`/`checked_sub` bunu kapatır.
#[tokio::test(flavor = "multi_thread")]
async fn v8_pull_timestamp_extremes_are_a_clean_stale_request() {
    let rig = rig(PushLimits::default()).await;
    for ts in ["-9223372036854775808", "9223372036854775807"] {
        let auth = format!("{OWNER}.{ts}.AAAA");
        let answer = pull(&rig, "/v1/sync/heads", Some(auth)).await;
        assert_eq!(
            (answer.status, answer.body["code"].clone()),
            (401, json!("SYNC_AUTH")),
            "ts={ts}"
        );
    }
}

// ---- Kontrol edildi, sorun yok (geçmesi beklenir) -------------------------------------------------

/// Kimliksiz/sahte kimlikli tüm yeni uçlar sabit kodlu hata verir, `receipt` sızdırmaz ve
/// `no-store` taşır; imza olmadan hiçbir uç 200 vermez.
#[tokio::test(flavor = "multi_thread")]
async fn controls_anonymous_calls_to_push_and_pull_routes_never_succeed() {
    let rig = rig(PushLimits::default()).await;
    for path in ["/v1/sync/heads", "/v1/sync/control/1", "/v1/sync/keys"] {
        let a = pull(&rig, path, None).await;
        assert_eq!(a.status, 401, "{path}");
        assert_eq!(a.body["code"], "SYNC_AUTH", "{path}");
        for bad in [
            "x".to_owned(),
            format!("{OWNER}.1.AAAA"),
            format!("{OWNER}.notanumber.AAAA"),
            format!("{}.1.2", "a".repeat(300)),
        ] {
            let a = pull(&rig, path, Some(bad)).await;
            assert!(matches!(a.status, 401 | 403), "{path}: {}", a.status);
        }
    }
    // başka yola bağlı imza yeniden kullanılamaz (yol imzaya dahil)
    let for_heads = owner_auth(&rig, "/v1/sync/heads");
    let a = pull(&rig, "/v1/sync/control/1", Some(for_heads)).await;
    assert_eq!(
        (a.status, a.body["code"].clone()),
        (401, json!("SYNC_AUTH"))
    );
    // gövde yollarında tür yanlışsa 400, kimlik yoksa asla 200
    for (path, ct) in [
        ("/v1/sync/control", "application/vnd.kapi.sync-control"),
        ("/v1/sync/keys", "application/vnd.kapi.sync-capsule"),
    ] {
        let a = request(
            &rig.world,
            "POST",
            path,
            &[("content-type", ct.to_owned())],
            vec![1; 64],
        )
        .await;
        assert!(matches!(a.status, 400 | 401), "{path}: {}", a.status);
        assert!(a.body.get("receipt").is_none());
    }
}

/// Zaman penceresi: ±60 sn dışı reddedilir (ileri ve geri), pencere içi kabul.
#[tokio::test(flavor = "multi_thread")]
async fn controls_pull_signature_window_is_sixty_seconds() {
    let rig = rig(PushLimits {
        device_burst: 100.0,
        ..PushLimits::default()
    })
    .await;
    let keys = rig.owner.db.read(control::device_keys).unwrap().unwrap();
    let trust = kapi_sync_io::StoredTrust::load(&rig.owner.db)
        .unwrap()
        .unwrap();
    let group = trust.group_id();
    let now_s = rig.world.app.state.clock().micros() / 1_000_000;
    let at = |delta: i64| {
        kapi_sync_io::sign_request(
            &keys.sign_seed,
            &group,
            OWNER,
            "/v1/sync/heads",
            now_s + delta,
        )
        .unwrap()
    };
    for (delta, want) in [(-61, 401), (61, 401), (-59, 200), (59, 200), (0, 200)] {
        let a = pull(&rig, "/v1/sync/heads", Some(at(delta))).await;
        assert_eq!(a.status, want, "delta={delta}: {}", a.body);
    }
}

/// Paket yolunda kimliksiz/bozuk/yanlış türde gövde asla ACK (`receipt`) üretmez; uygulanmış
/// paket sonrası aynı paket `duplicate` döner ve yeni olay yazmaz.
#[tokio::test(flavor = "multi_thread")]
async fn controls_packets_without_a_valid_device_signature_get_no_receipt() {
    let rig = rig(PushLimits::default()).await;
    let mut flipped = rig.packets[0].clone();
    let at = flipped.len() / 2;
    flipped[at] ^= 0x55;
    for body in [vec![7; 200], flipped, rig.packets[0][..40].to_vec()] {
        let a = post_packet(&rig.world, body).await;
        assert!(matches!(a.status, 400 | 401 | 403), "{}", a.status);
        assert!(a.body.get("receipt").is_none() && a.body["code"].is_string());
    }
    let ok = post_packet(&rig.world, rig.packets[0].clone()).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let again = post_packet(&rig.world, rig.packets[0].clone()).await;
    assert_eq!(again.body["status"], "duplicate");
}

/// Yeni uçlar çerez/Bearer ile kimlik kabul etmez: geçerli bir panel oturumu veya admin token
/// `/v1/sync/heads` için imza yerine geçmez (kapsam karışması yok).
#[tokio::test(flavor = "multi_thread")]
async fn controls_panel_session_and_admin_token_do_not_authenticate_pull_routes() {
    let rig = rig(PushLimits::default()).await;
    let tokens = rig.world.tokens();
    let bearer = format!("Bearer {}", tokens.admin);
    let a = request(
        &rig.world,
        "GET",
        "/v1/sync/heads",
        &[("authorization", bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(a.status, 401);
    let b = request(
        &rig.world,
        "POST",
        "/v1/sync/packets",
        &[
            ("authorization", format!("Bearer {}", tokens.admin)),
            ("content-type", PACKET.to_owned()),
        ],
        vec![1; 100],
    )
    .await;
    assert!(matches!(b.status, 400 | 401), "{}", b.status);
}
