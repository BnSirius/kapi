//! Salt-okunur 7.0.x güvenlik incelemesinin kanıt testleri. Tamamen yapay: geçici kasa,
//! süreç içi istemci; gerçek veri/servis yok. Her test, İSTENEN güvenlik davranışını savunur;
//! başarısız olan test bir bulguyu kanıtlar.
use crate::common;
use common::*;
use kapi_model::Zone;
use kapi_store::stats::{Grain, Period, Section, StatsQuery};
use serde_json::json;

fn make_token(world: &World, scopes: &[&str]) -> Result<String, String> {
    let live = world.live();
    let name = format!("a-{}", scopes.join("+"));
    let made = world
        .app
        .state
        .tokens(&live)
        .create_token(&name, scopes, "owner")
        .map_err(|e| format!("{e:?}"));
    made
}

fn enable_scrobble(world: &World) {
    world
        .live()
        .db
        .transaction(|c| {
            c.put_setting_json(
                "source:scrobble",
                &json!({"enabled": true, "username": "kapi"}),
            )
        })
        .unwrap();
}

/// F1: `scrobble.write` yalnız tek başına verilebilmeli. Sunucu bugün `admin`/`read` ile
/// birlikte oluşturmaya izin veriyor; böyle bir token üçüncü taraf scrobbler'a yapıştırılınca
/// tüm veri okunur/yönetilir (UI ve belge "başka hiçbir uca erişemez" diyor).
#[tokio::test(flavor = "multi_thread")]
async fn f1_scrobble_write_cannot_be_combined_with_other_scopes() {
    let world = World::new();
    world.unlock().await;
    for other in ["admin", "read", "control"] {
        let made = make_token(&world, &["scrobble.write", other]);
        assert!(
            made.is_err(),
            "scrobble.write + {other} token was created (scope isolation is client-side only)"
        );
    }
}

/// F1b: karışık token gerçekten başka uçlara girebiliyor mu (yalnız F1 kabul edilirse anlamlı).
#[tokio::test(flavor = "multi_thread")]
async fn f1b_mixed_token_reaches_other_routes_if_created() {
    let world = World::new();
    world.unlock().await;
    if let Ok(secret) = make_token(&world, &["scrobble.write", "admin"]) {
        let header = format!("Bearer {secret}");
        let reply = world
            .send("GET", "/v1/tokens", &[("authorization", &header)], None)
            .await;
        assert_ne!(reply.status, 200, "mixed token lists tokens");
    }
}

/// Kapsam yalıtımı taraması: yalnız `scrobble.write` taşıyan token tüm (açık olmayan)
/// rotalarda 2xx/5xx dönmemeli.
#[tokio::test(flavor = "multi_thread")]
async fn scrobble_only_token_is_refused_by_every_other_route() {
    let world = World::new();
    world.unlock().await;
    enable_scrobble(&world);
    let secret = make_token(&world, &["scrobble.write"]).unwrap();
    let header = format!("Bearer {secret}");
    let routes: &[(&str, &str)] = &[
        ("GET", "/v1/status"),
        ("POST", "/v1/pause"),
        ("POST", "/v1/resume"),
        ("POST", "/v1/lock"),
        ("GET", "/v1/sources"),
        ("GET", "/v1/sources/maloja"),
        ("PUT", "/v1/sources/maloja"),
        ("DELETE", "/v1/sources/maloja/data"),
        ("POST", "/v1/sources/maloja/test"),
        ("GET", "/v1/sources/trakt/auth"),
        ("GET", "/v1/now"),
        ("GET", "/v1/timeline"),
        ("GET", "/v1/tokens"),
        ("POST", "/v1/tokens"),
        ("DELETE", "/v1/tokens/x"),
        ("GET", "/v1/rules"),
        ("POST", "/v1/rules"),
        ("GET", "/v1/usage"),
        ("GET", "/v1/panel/overview"),
        ("GET", "/v1/device"),
        ("PUT", "/v1/device"),
        ("GET", "/v1/sources/maloja/handoff"),
        ("POST", "/v1/sources/maloja/release"),
        ("POST", "/v1/sources/maloja/claim"),
        ("GET", "/v1/views"),
        ("POST", "/v1/views"),
        ("GET", "/v1/views/public"),
        ("GET", "/v1/media/config"),
        ("PUT", "/v1/media/config"),
        ("DELETE", "/v1/media/tmdb/token"),
        ("POST", "/v1/media/tmdb/test"),
        ("GET", "/v1/media/events/x"),
        ("GET", "/v1/media/events/x/image"),
        ("GET", "/v1/image/events/x"),
        ("GET", "/v1/summary?year=2026"),
        ("GET", "/v1/summary/jobs/x"),
        ("GET", "/v1/stats/summary?period=2026"),
        ("GET", "/v1/stats/detail/music?period=2026"),
        ("GET", "/v1/stats/series?period=2026"),
        ("GET", "/v1/stats/top?kind=tracks&period=all"),
        ("GET", "/v1/discover/continue"),
        ("GET", "/v1/discover/calendar"),
        ("GET", "/v1/discover/recommendations"),
        ("GET", "/v1/discover/similar?kind=show&tmdb_id=1"),
        ("GET", "/v1/discover/follows"),
        ("PUT", "/v1/discover/follows/show/1"),
        ("DELETE", "/v1/discover/follows/show/1"),
        ("GET", "/v1/productivity"),
        ("GET", "/v1/sync/status"),
        ("POST", "/v1/sync/enable"),
        ("POST", "/v1/account/password"),
        ("POST", "/v1/account/recovery-key"),
    ];
    for (method, path) in routes {
        let body = (*method != "GET").then(|| json!({}));
        let reply = world
            .send(method, path, &[("authorization", &header)], body)
            .await;
        assert!(
            (400..500).contains(&reply.status),
            "{method} {path} -> {}",
            reply.status
        );
        assert_ne!(reply.status, 200, "{method} {path}");
    }
}

/// F5: `period`/`start`/`end`/`bucket` ayrıştırıcısı ve doğrulayıcı panik etmemeli.
#[test]
fn stats_parsers_never_panic() {
    let mut texts: Vec<String> = vec![
        "",
        "1970",
        "1970-01",
        "1970-W02",
        "1970-01-01",
        "9998",
        "9998-12",
        "9998-W52",
        "9998-W53",
        "9998-12-31",
        "9999",
        "9999-01",
        "0000",
        "２０２６",
        "2026-W53",
        "2026-02-29",
        "2024-02-29",
        "1969-12-31",
        "\u{0}",
        "20\u{e9}6",
        "2026-1\u{e9}",
        "202\u{e9}-11",
        "2026-W\u{e9}",
        "é2026-11-0",
        "9998-12-30",
        "9998-12-31",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for y in [1970, 1971, 2024, 2026, 9997, 9998] {
        for m in 1..=12 {
            texts.push(format!("{y}-{m:02}"));
            texts.push(format!("{y}-{m:02}-01"));
            texts.push(format!("{y}-{m:02}-31"));
        }
        for w in 0..=54 {
            texts.push(format!("{y}-W{w:02}"));
        }
        texts.push(format!("{y}"));
    }
    let grains = [Grain::Hour, Grain::Day, Grain::Week, Grain::Month];
    for a in &texts {
        if let Ok(p) = Period::parse(a, &Zone::utc()) {
            for compare in [false, true] {
                for section in [Section::Summary, Section::Music, Section::Usage] {
                    let q = StatsQuery::for_period(
                        section,
                        p.clone(),
                        compare,
                        10,
                        None,
                        kapi_model::Utc::parse("9999-12-31T00:00:00Z").unwrap(),
                    );
                    let _ = q.validate();
                }
            }
        }
        for b in &texts {
            if let Ok(p) = Period::range(a, b, &Zone::utc()) {
                for grain in grains {
                    let q = StatsQuery {
                        section: Section::Series,
                        period: p.clone(),
                        previous: None,
                        grain,
                        limit: 1,
                        device_id: None,
                    };
                    let _ = q.validate();
                }
            }
        }
    }
    let _ = Period::all(&Zone::utc());
}

/// F6: `/v1/stats/top?period=all` ve dev aralıklar bütçe dışına çıkmadan 4xx/422 vermeli
/// ve sunucu 5xx dönmemeli (boş kasada hızlı yol).
#[tokio::test(flavor = "multi_thread")]
async fn stats_parameter_matrix_never_5xx() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let header = format!("Bearer {}", tokens.read);
    let paths = [
        "/v1/stats/summary?period=2026&limit=20&compare=1",
        "/v1/stats/summary?period=2026&limit=21",
        "/v1/stats/summary?period=2026&limit=-1",
        "/v1/stats/summary?period=2026&limit=99999999999999999999",
        "/v1/stats/summary?period=2026&device_id=%00",
        "/v1/stats/summary?period=2026&device_id=%27%20OR%201%3D1--",
        "/v1/stats/summary?period=2026&period=2025",
        "/v1/stats/series?start=1970-01-01&end=9999-01-01&bucket=month",
        "/v1/stats/series?start=1970-01-01&end=9999-01-01&bucket=hour",
        "/v1/stats/series?period=9998&bucket=month",
        "/v1/stats/top?kind=devices&period=all",
        "/v1/stats/top?kind=tracks&period=all&limit=100",
        "/v1/stats/top?kind=tracks&start=1970-01-01&end=9999-01-01",
        "/v1/stats/detail/..%2f..%2fx?period=2026",
        "/v1/stats/detail/music?period=%E2%80%AE2026",
    ];
    for path in paths {
        let reply = world
            .send("GET", path, &[("authorization", &header)], None)
            .await;
        assert!(reply.status < 500, "{path} -> {}", reply.status);
        assert_eq!(
            reply.header("cache-control").as_deref(),
            Some("no-store"),
            "{path}"
        );
    }
}
