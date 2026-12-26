//! P.7 güvenlik denetiminin regresyon/kanıt testleri. Tamamen yapay: geçici kasa, süreç içi
//! istemci; gerçek veri/servis/ağ yok. Her test İSTENEN güvenlik davranışını savunur; düzeltmeden
//! önce düşen test bir bulguyu kanıtlar.
use crate::common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use common::*;
use http_body_util::BodyExt;
use kapi_model::Zone;
use serde_json::{json, Value};

fn bearer(token: &str) -> [(&str, &str); 1] {
    [("authorization", token)]
}

fn export_world() -> World {
    World::with(Options {
        configure: Some(Box::new(|config| {
            config.export.burst = 1000.0;
            config.export.rate = 1000.0;
        })),
        ..Options::default()
    })
}

async fn export_text(world: &World, query: &str, token: &str) -> (u16, String) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/v1/export{query}"))
        .header(header::HOST, "127.0.0.1:8765")
        .header("authorization", token)
        .body(Body::empty())
        .unwrap();
    let response = world
        .app
        .handle(request, Some("127.0.0.1".parse().unwrap()))
        .await
        .expect("connection aborted");
    let (parts, body) = response.into_parts();
    let bytes = body
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    (
        parts.status.as_u16(),
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn put_setting(world: &World, key: &str, value: Value) {
    world
        .live()
        .db
        .transaction(|c| c.put_setting_json(key, &value))
        .unwrap();
}

/// P7-01: kaynak ayarındaki `base_url` içinde ham `/`, `?` ya da `#` bulunan bir parola, URL
/// ayrıştırıcısı yetki bölümünü yanlış kesince dışa aktarmaya sızıyordu.
#[tokio::test(flavor = "multi_thread")]
async fn p7_01_export_base_url_never_carries_userinfo_even_when_malformed() {
    let world = export_world();
    world.unlock().await;
    let tokens = world.tokens();
    let marks = [
        ("slash", "https://aw:P7SLASHSECRET1/x@host.example:5600/api"),
        ("query", "https://aw:P7QUERYSECRET2?z@host.example:5600/api"),
        ("hash", "https://aw:P7HASHSECRET3#z@host.example:5600/api"),
        ("back", "https://aw:P7BACKSECRET4\\z@host.example:5600/api"),
        (
            "semi",
            "https://host.example:5600/api;jsessionid=P7MATRIXSECRET5",
        ),
        (
            "plain",
            "https://aw:P7PLAINSECRET6@host.example:5600/api?k=P7PLAINQ",
        ),
    ];
    for (name, url) in marks {
        put_setting(
            &world,
            &format!("source:{name}"),
            json!({"enabled": true, "base_url": url}),
        );
    }
    let (status, text) = export_text(&world, "", &tokens.admin).await;
    assert_eq!(status, 200);
    for needle in [
        "P7SLASHSECRET1",
        "P7QUERYSECRET2",
        "P7HASHSECRET3",
        "P7BACKSECRET4",
        "P7MATRIXSECRET5",
        "P7PLAINSECRET6",
        "P7PLAINQ",
    ] {
        assert!(!text.contains(needle), "export leaked {needle}");
    }
}

/// P7-02: kimlik bilgisi anahtarı adı varyasyonları (`accessToken`, `x-api-key`, `Cookie`, …)
/// `meta` / `payload` / `metadata` içinde olduğu gibi çıkıyordu (yalnızca eski yazımlar atılıyordu).
#[tokio::test(flavor = "multi_thread")]
async fn p7_02_export_scrub_catches_key_name_variants() {
    let world = export_world();
    world.unlock().await;
    let tokens = world.tokens();
    let live = world.live();
    let variants = [
        "accessToken",
        "refreshToken",
        "x-api-key",
        "X-Api-Key",
        "api-key",
        "apiKey",
        "Authorization",
        "cookie",
        "Set-Cookie",
        "sessionId",
        "bearer",
        "client_secret",
        "passphrase",
        "idToken",
        "auth_token",
        "private-key",
    ];
    let mut meta = serde_json::Map::new();
    for (index, key) in variants.iter().enumerate() {
        meta.insert((*key).to_owned(), json!(format!("P7VARIANT{index:02}")));
    }
    meta.insert("artist".into(), json!("Örnek"));
    meta.insert("tokens_used".into(), json!(3));
    let event = kapi_model::Event::from_value(&json!({
        "id": "event-000900", "kind": "instant", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": "lastfm:p7-02", "title": "T", "subtitle": null,
        "started_at": AT, "duration_s": null, "meta": Value::Object(meta),
    }))
    .unwrap();
    live.ingest.submit_events(&[event]).unwrap();
    let (status, text) = export_text(&world, "?kind=event", &tokens.admin).await;
    assert_eq!(status, 200);
    for (index, key) in variants.iter().enumerate() {
        let needle = format!("P7VARIANT{index:02}");
        assert!(
            !text.contains(&needle),
            "key {key:?} leaked through the scrub"
        );
    }
    // harmless look-alikes stay
    assert!(text.contains("tokens_used"), "scrub removed a counter");
    assert!(text.contains("Örnek"));
}

/// P7-03 (kontrol): zaman dilimi adı bir dosya yoluna dönüşemez; yalnız gerçek IANA adları geçer.
#[test]
fn p7_03_zone_names_cannot_reach_other_files() {
    let nasty = [
        "",
        "/etc/passwd",
        "etc/passwd",
        "../etc/passwd",
        "Europe/../../etc/passwd",
        "Europe/Istanbul/..",
        "Europe/Istanbul\0",
        "Europe/Istanbul\n",
        "Europe\\Istanbul",
        "%2e%2e/etc/passwd",
        "Europe/Istanbul/",
        "Europe//Istanbul",
        "localtime",
        "posixrules",
        "Factory",
        "leapseconds",
        "tzdata.zi",
        "zone.tab",
        "iso3166.tab",
        ".",
        "..",
        "~",
        "$HOME",
        "Europe/İstanbul",
        &"A".repeat(65),
        &"Europe/".repeat(20),
    ];
    for name in nasty {
        let parsed = Zone::parse(name);
        // `localtime`, `posixrules` and `Factory` can exist in a tz database; if one does, it must
        // at least be a real zone and never an arbitrary file.
        if let Some(zone) = &parsed {
            assert_eq!(zone.name(), name);
            assert!(
                matches!(name, "localtime" | "posixrules" | "Factory"),
                "{name:?} was accepted as a zone"
            );
        }
    }
}

/// P7-04b: geçerli adlar da her istekte makul sürede çözülür (önbellek şişmesi/IO fırtınası yok).
#[test]
fn p7_04b_repeated_valid_zone_names_are_cheap() {
    let Some(_) = Zone::parse("Europe/Istanbul") else {
        eprintln!("tz database unavailable; skipped");
        return;
    };
    let names = [
        "Europe/Istanbul",
        "America/New_York",
        "Asia/Tokyo",
        "Etc/GMT+12",
        "Australia/Lord_Howe",
        "posix/Europe/Berlin",
        "right/UTC",
    ];
    let started = std::time::Instant::now();
    for n in 0..3000 {
        let _ = Zone::parse(names[n % names.len()]);
    }
    eprintln!("3000 valid parses: {:?}", started.elapsed());
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}

/// P7-04: çok sayıda farklı (geçersiz biçimli) ad ucuz reddedilir; dosya sistemine her biri için
/// vurmaz ve süre sınırlıdır.
#[test]
fn p7_04_many_distinct_bad_zone_names_are_cheap() {
    let started = std::time::Instant::now();
    for n in 0..20_000 {
        assert!(Zone::parse(&format!("Mars/Base{n}")).is_none());
        assert!(Zone::parse(&format!("../x{n}")).is_none());
    }
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

fn fill(template: &str, real: bool) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('}').unwrap() + start;
        let name = &rest[start + 1..end];
        out.push_str(match (name, real) {
            ("name", true) => "lastfm",
            ("name", false) => "nope",
            ("id", true) => "owner",
            ("id", false) => "zzzzzzzz",
            ("event_id", true) => "event-000001",
            ("event_id", false) => "event-999999",
            ("section", _) => "listening",
            ("revision", _) => "1",
            ("user_name", _) => "kapi",
            ("path", _) => "index.html",
            (_, true) => "owner",
            _ => "zzzzzzzz",
        });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// P7-05: kimliksiz çağıran (kasa açık) korumalı bir uçta var/yok, geçerli/geçersiz girdi ayrımı
/// göremez: gövde/yol/sorgu doğrulaması ve kaynak aramaları yetkiden sonra çalışır.
#[tokio::test(flavor = "multi_thread")]
async fn p7_05_unauthenticated_callers_learn_nothing_from_input_checks() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let skip = |method: &str, path: &str| {
        path.starts_with("/public/")
            || path.starts_with("/panel")
            || path.starts_with("/app")
            || path.starts_with("/apis/")
            || path == "/health"
            || path == "/v1/identity"
            || path == "/v1/unlock"
            || path == "/v1/lock"
            || path == "/v1/panel/login"
            || path == "/v1/app/login"
            || path == "/v1/panel/session"
            || path == "/v1/app/session"
            || path == "/v1/panel/logout"
            || path == "/v1/app/logout"
            || path == "/v1/stream"
            || (path.starts_with("/v1/sync/")
                && matches!(
                    path,
                    "/v1/sync/packets" | "/v1/sync/control" | "/v1/sync/heads" | "/v1/sync/keys"
                )
                || path.starts_with("/v1/sync/control/"))
            || method == "HEAD"
    };
    let mut leaks: Vec<String> = Vec::new();
    for (method, template) in kapi_api::app::route_inventory() {
        let template_path = template.clone();
        if skip(method, &template_path) {
            continue;
        }
        let mut seen: Vec<(u16, Value, String)> = Vec::new();
        // Same (schema-valid) body for every variant: only the path ids and the query differ.
        // (Body-shape validation before authorization is the documented P.3 rule and depends on
        // no vault state.)
        let body = match method {
            "GET" | "DELETE" => None,
            _ => Some(json!({})),
        };
        // (`GET /v1/summary` answers a missing `year` with 400 before authorization on purpose:
        // the answer names a parameter, never vault state.)
        let base = "";
        for (real, query) in [
            (true, base),
            (false, base),
            (
                true,
                "?limit=zz&tz=Mars/Base&start=bad&year=1&type=nope&kind=x&format=y",
            ),
            (true, "?tz=Europe/Istanbul&year=2026&month=3&limit=5"),
            (false, "?cursor=bad&period=day&device_id=nope"),
        ] {
            let mut query = query.to_owned();
            if template_path == "/v1/summary" && !query.contains("year=2026") {
                query.push_str(if query.is_empty() {
                    "?year=2026"
                } else {
                    "&year=2026"
                });
            }
            let path = format!("{}{query}", fill(&template, real));
            let reply = world.send(method, &path, &[], body.clone()).await;
            seen.push((
                reply.status,
                reply.json(),
                format!("{method} {path} body={body:?}"),
            ));
        }
        let first = seen[0].clone();
        for other in &seen[1..] {
            if (other.0, &other.1) != (first.0, &first.1) {
                leaks.push(format!(
                    "{} -> {} {} | {} -> {} {}",
                    first.2, first.0, first.1, other.2, other.0, other.1
                ));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "differing unauthenticated answers:\n{}",
        leaks.join("\n")
    );
}

/// P7-06: kimliksiz çağıranlar süreç geneli TMDB iş bütçesini (4 patlama, saniyede 1) harcayamaz;
/// yetkili sahibin `tmdb/test` çağrısı 429 almaz.
#[tokio::test(flavor = "multi_thread")]
async fn p7_06_anonymous_calls_cannot_spend_the_shared_media_job_budget() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    for n in 0..12 {
        let reply = world
            .send("POST", "/v1/media/tmdb/test", &[], Some(json!({})))
            .await;
        assert_eq!(reply.status, 401, "anonymous call {n}");
        let reply = world
            .send(
                "POST",
                "/v1/media/events/event-000001/enrich",
                &bearer("Bearer kapi_nope"),
                Some(json!({})),
            )
            .await;
        assert_eq!(reply.status, 401, "bogus token call {n}");
    }
    let reply = world
        .send(
            "POST",
            "/v1/media/tmdb/test",
            &bearer(&tokens.admin),
            Some(json!({})),
        )
        .await;
    assert_ne!(
        reply.status,
        429,
        "owner starved by anonymous traffic: {}",
        reply.json()
    );
}

/// P7-07: önbellekteki baytlar JPEG değilse (ya da 512 KiB'ı aşıyorsa) sunucu bunları
/// `image/jpeg` diye sunmaz: meta yanıtında `image` yok, görsel ucu 404.
#[tokio::test(flavor = "multi_thread")]
async fn p7_07_media_image_is_served_as_jpeg_only_when_it_is_one() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    let live = world.live();
    let event = kapi_store::queries::event_by_id(&live.db, "event-000001")
        .unwrap()
        .unwrap();
    let target = kapi_api::media_routes::target_for(&event).expect("listen target");
    let auth = bearer(&tokens.read);
    let cases: [(&str, Vec<u8>, bool); 4] = [
        ("png", b"\x89PNG\r\n\x1a\n-not-a-jpeg".to_vec(), false),
        ("html", b"<script>alert(1)</script>".to_vec(), false),
        ("jpeg", b"\xff\xd8\xff\xe0real-jpeg-bytes".to_vec(), true),
        (
            "oversized",
            {
                let mut bytes = vec![0xff, 0xd8, 0xff];
                bytes.resize(512 * 1024 + 1, 0);
                bytes
            },
            false,
        ),
    ];
    for (name, bytes, servable) in cases {
        let stored = kapi_store::media::put(
            &live.db,
            &target.key(),
            &json!({"status": "ready"}),
            Some((&bytes, 2, 3)),
            0.0,
            kapi_model::Utc::MIN,
        );
        if stored.is_err() {
            // the schema's own 512 KiB CHECK refuses it before the route is involved
            assert_eq!(name, "oversized");
            continue;
        }
        let meta = world
            .send("GET", "/v1/media/events/event-000001", &auth, None)
            .await;
        assert_eq!(meta.status, 200, "{name}");
        assert_eq!(meta.json().get("image").is_some(), servable, "{name} meta");
        let image = world
            .send("GET", "/v1/media/events/event-000001/image", &auth, None)
            .await;
        if servable {
            assert_eq!(image.status, 200, "{name}");
            assert_eq!(image.header("content-type").as_deref(), Some("image/jpeg"));
            assert_eq!(&image.body[..], &bytes[..]);
        } else {
            assert_eq!(image.status, 404, "{name}");
            assert!(image
                .header("content-type")
                .is_none_or(|t| !t.starts_with("image/")));
        }
    }
}

/// P7-08: uç saat dilimleri × uç dönemler: hiçbir kombinasyon 5xx/panik vermez (zaman dilimi
/// sınır dönüşümleri `expect` ile korunan yollardan geçer).
#[tokio::test(flavor = "multi_thread")]
async fn p7_08_extreme_zone_and_period_combinations_never_5xx() {
    if Zone::parse("Pacific/Kiritimati").is_none() {
        eprintln!("tz database unavailable; skipped");
        return;
    }
    let world = World::new();
    world.unlock().await;
    world.seed();
    let tokens = world.tokens();
    let auth = bearer(&tokens.admin);
    let zones = [
        "UTC",
        "Pacific/Kiritimati",
        "Pacific/Pago_Pago",
        "Etc/GMT-14",
        "Etc/GMT+12",
        "Asia/Kolkata",
        "America/St_Johns",
        "Australia/Lord_Howe",
    ];
    let periods = [
        "1970",
        "1970-01",
        "1970-01-01",
        "1970-01-02",
        "1970-W02",
        "1970-W01",
        "2026-11-15",
        "9998",
        "9998-12",
        "9998-12-31",
        "9998-W52",
        "9998-W53",
        "9999",
        "1969",
        "all",
    ];
    let mut failures = Vec::new();
    for zone in zones {
        for period in periods {
            let mut paths = vec![
                format!("/v1/stats/summary?period={period}&tz={zone}"),
                format!("/v1/stats/top?kind=artists&period={period}&tz={zone}"),
                format!("/v1/stats/series?period={period}&tz={zone}"),
                format!("/v1/stats/series?period={period}&bucket=month&tz={zone}"),
                format!("/v1/stats/series?period={period}&bucket=week&tz={zone}"),
                format!("/v1/stats/detail/music?period={period}&tz={zone}"),
            ];
            if let Some((year, rest)) = period.split_once('-') {
                if let (Ok(_), Some(month)) = (year.parse::<i64>(), rest.get(..2)) {
                    paths.push(format!("/v1/summary?year={year}&month={month}&tz={zone}"));
                }
            } else if period.len() == 4 {
                paths.push(format!("/v1/summary?year={period}&tz={zone}"));
            }
            for path in paths {
                let reply = world.send("GET", &path, &auth, None).await;
                if reply.status >= 500 {
                    failures.push(format!("{path} -> {} {}", reply.status, reply.json()));
                }
            }
        }
        for (start, end) in [
            ("1970-01-01", "1970-01-02"),
            ("1970-01-01", "9999-01-01"),
            ("9998-12-30", "9999-01-01"),
            ("9998-01-01", "9999-01-01"),
        ] {
            for bucket in ["day", "week", "month", "hour"] {
                let path =
                    format!("/v1/stats/series?start={start}&end={end}&bucket={bucket}&tz={zone}");
                let reply = world.send("GET", &path, &auth, None).await;
                if reply.status >= 500 {
                    failures.push(format!("{path} -> {} {}", reply.status, reply.json()));
                }
            }
        }
    }
    assert!(failures.is_empty(), "5xx answers:\n{}", failures.join("\n"));
}

/// P7-09 (P.8 kontrolü): `+type IN (...)` yalnız bir ön süzgeçtir; kısıtlı görünüm birden çok
/// `type` isteğinde de görünüm türleri ve gizlilik kuralları dışındakini göremez, sayfalama
/// imleci gizli bir kayıttan türemez.
#[tokio::test(flavor = "multi_thread")]
async fn p7_09_restricted_view_still_filters_with_several_types_and_paging() {
    let world = World::new();
    world.unlock().await;
    world.seed();
    let tokens = world.tokens();
    let auth = bearer(&tokens.private);
    for query in [
        "type=listen,watch,achievement,game,rating,read",
        "type=watch,listen",
        "type=watch,game",
        "",
    ] {
        let mut seen: Vec<String> = Vec::new();
        let mut cursor = String::new();
        loop {
            let path = format!("/v1/timeline?{query}&limit=1{cursor}");
            let reply = world.send("GET", &path, &auth, None).await;
            assert_eq!(reply.status, 200, "{path}: {}", reply.json());
            let body = reply.json();
            let text = body.to_string();
            assert!(!text.contains("Gizli"), "hidden artist leaked: {path}");
            assert!(!text.contains("event-000002"), "hidden id in {path}");
            for item in body["items"].as_array().unwrap() {
                assert_eq!(item["type"], "listen", "{path}: another type is visible");
                seen.push(item["id"].as_str().unwrap().to_owned());
            }
            match body["next_cursor"].as_str() {
                Some(next) => cursor = format!("&cursor={next}"),
                None => break,
            }
            assert!(seen.len() < 10, "paging does not end");
        }
        let expected: Vec<String> = if query.contains("listen") || query.is_empty() {
            vec!["event-000001".to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(seen, expected, "query {query:?}");
    }
}

/// P7-10 (kontrol): kaynak ayarları izin listesiyle çıkar; anahtar adı varyasyonları (hangi yazımla
/// olursa olsun) hiçbir zaman çıkmaz, bilinen yapılandırma anahtarları çıkar.
#[tokio::test(flavor = "multi_thread")]
async fn p7_10_source_settings_export_is_an_allow_list() {
    let world = export_world();
    world.unlock().await;
    let tokens = world.tokens();
    put_setting(
        &world,
        "source:lastfm",
        json!({
            "enabled": true, "username": "ornek", "poll_seconds": 60,
            "apiKey": "P7SRCA", "API-KEY": "P7SRCB", "accessToken": "P7SRCC", "Token": "P7SRCD",
            "client_id": "P7SRCE", "x-api-key": "P7SRCF", "extra": {"password": "P7SRCG"},
            "session": "P7SRCH", "base_url": "https://aw.example:5600/p",
        }),
    );
    put_setting(
        &world,
        "source:lastfm:state",
        json!({"watermark": 1, "x": "P7SRCI"}),
    );
    put_setting(
        &world,
        "source:lastfm:resume",
        json!({"watermark": 2, "x": "P7SRCJ"}),
    );
    let (status, text) = export_text(&world, "?kind=source", &tokens.admin).await;
    assert_eq!(status, 200);
    for letter in "ABCDEFGHIJ".chars() {
        assert!(
            !text.contains(&format!("P7SRC{letter}")),
            "leaked P7SRC{letter}"
        );
    }
    assert!(text.contains("\"username\":\"ornek\""));
    assert!(text.contains("\"base_url\":\"https://aw.example:5600/p\""));
}

/// P7-11 (kontrol): `/app` görünüme bağlı oturumu (yalnız okuma) ve yerel denetim token'ı dışa
/// aktarma / zaman dilimi ayarı / HTTPS hedefi gibi owner uçlarına giremez.
#[tokio::test(flavor = "multi_thread")]
async fn p7_11_app_session_and_control_token_cannot_reach_owner_routes() {
    let world = export_world();
    world.unlock().await;
    let tokens = world.tokens();
    let bare = tokens.read.strip_prefix("Bearer ").unwrap().to_owned();
    let login = world
        .send("POST", "/v1/app/login", &[], Some(json!({"token": bare})))
        .await;
    assert_eq!(login.status, 204, "{}", login.json());
    let jar: Vec<String> = login
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect();
    let cookie = jar.join("; ");
    let csrf = jar
        .iter()
        .find_map(|c| c.strip_prefix("kapi_app_csrf="))
        .unwrap_or("x")
        .to_owned();
    let with_cookie = [("cookie", cookie.as_str()), ("x-kapi-csrf", csrf.as_str())];
    for (method, path, body) in [
        ("GET", "/v1/export", None),
        ("GET", "/v1/settings", None),
        ("PUT", "/v1/settings", Some(json!({"timezone": "UTC"}))),
        (
            "PUT",
            "/v1/sync/push-target",
            Some(json!({"url": "https://x.test"})),
        ),
        ("DELETE", "/v1/sync/push-target", None),
        ("GET", "/v1/sync/status", None),
        ("POST", "/v1/sync/leave", Some(json!({}))),
    ] {
        let reply = world.send(method, path, &with_cookie, body.clone()).await;
        assert!(
            matches!(reply.status, 401 | 403 | 404),
            "{method} {path} with an /app session -> {}",
            reply.status
        );
        let reply = world
            .send(method, path, &bearer(&tokens.control), body)
            .await;
        assert_eq!(reply.status, 403, "{method} {path} with a control token");
    }
}

/// P7-05b: `/v1` medya/görsel okuma bütçesi kimlik doğrulandıktan sonra alınır. Kimliksiz ve sahte
/// token istekleri bütçeyi harcamaz; `/public` trafiği ayrı bütçeden gider; sahibin kendi bütçesi
/// (32 patlama) hâlâ uygulanır.
#[tokio::test(flavor = "multi_thread")]
async fn p7_05b_media_read_budget_is_spent_only_after_authentication() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    let paths = [
        "/v1/media/events/event-000001",
        "/v1/media/events/event-000001/image",
        "/v1/image/events/event-000001",
    ];
    for n in 0..80 {
        let path = paths[n % 3];
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            401,
            "anon {n}"
        );
        let reply = world
            .send("GET", path, &bearer("Bearer kapi_nope"), None)
            .await;
        assert!(
            matches!(reply.status, 401 | 403),
            "bogus {n}: {}",
            reply.status
        );
        // anonymous /public traffic spends its own budget (404 closed or 429), never the owner's
        let reply = world
            .send("GET", "/public/media/events/event-000001", &[], None)
            .await;
        assert!(matches!(reply.status, 404 | 429), "public {n}");
    }
    let read = bearer(&tokens.read);
    let first = world
        .send("GET", "/v1/media/events/event-000001", &read, None)
        .await;
    assert_ne!(first.status, 429, "owner starved: {}", first.json());
    // the owner's own budget still applies
    let mut limited = 0;
    for _ in 0..50 {
        if world
            .send("GET", "/v1/media/events/event-000001/image", &read, None)
            .await
            .status
            == 429
        {
            limited += 1;
        }
    }
    assert!(limited > 0, "owner budget no longer enforced");
}
