//! 6.8: `/public/*` shows an allow-listed projection of visible events (no `device_id`,
//! `dedup_key`, accounts or raw provider payloads), `/v1` is unchanged, and a wrong method on a
//! public path is the same `405` whatever the vault and the public view are doing.
//! Synthetic events only.
use crate::common;
use common::*;
use kapi_model::Event;
use serde_json::{json, Value};

fn event(value: Value) -> Event {
    Event::from_value(&value).unwrap()
}

fn fixtures() -> Vec<Event> {
    let base = |id: &str, kind: &str, typ: &str, source: &str, key: &str, title: &str| {
        json!({
            "id": id, "kind": kind, "type": typ, "source": source, "device_id": DEVICE,
            "dedup_key": key, "title": title, "started_at": AT,
        })
    };
    let mut lastfm = base(
        "pj-lastfm",
        "instant",
        "listen",
        "lastfm",
        "lastfm:0a1b2c3d-hash-of-username",
        "Bakır Rüzgâr",
    );
    lastfm["subtitle"] = json!("Örnek Grup");
    lastfm["meta"] = json!({
        "artist": "Örnek Grup", "album": "Örnek Albüm",
        "username": "hesap-adi", "profile_url": "https://www.last.fm/user/hesap-adi",
        "mbid": "00000000-0000-4000-8000-0000000000aa", "raw": {"nested": "ham yük"},
    });
    let mut steam = base(
        "pj-steam",
        "span",
        "game",
        "steam",
        "steam:play:ACCOUNTHASH:42:10:20",
        "Örnek Oyun",
    );
    steam["duration_s"] = json!(600);
    steam["meta"] = json!({
        "appid": 42, "estimated": true, "timing": "estimated", "icon_hash": "abc",
        "playtime_before_minutes": 10, "playtime_after_minutes": 20, "steam_account": "ACCOUNTHASH",
    });
    let mut watch = base(
        "pj-trakt",
        "span",
        "watch",
        "trakt",
        "trakt:history:123456",
        "Bölüm Adı",
    );
    watch["subtitle"] = json!("Örnek Dizi");
    watch["duration_s"] = json!(2400);
    watch["meta"] = json!({
        "type": "episode", "show": "Örnek Dizi", "season": 1, "episode": 2,
        "trakt_id": 111, "tmdb_id": 222, "show_trakt_id": 333, "show_tmdb_id": 444,
        "watched_at": 1_700_000_000, "duration_basis": "content_runtime", "user_slug": "kisi",
    });
    let mut rating = base(
        "pj-rating",
        "instant",
        "rating",
        "trakt",
        "trakt:rating:movie:5:1700000000",
        "Örnek Film",
    );
    rating["meta"] = json!({"type": "movie", "trakt_id": 5, "rating": 8, "tmdb_id": 6});
    let mut read = base(
        "pj-read",
        "instant",
        "read",
        "hardcover",
        "hardcover:read:9:1",
        "Örnek Kitap",
    );
    read["meta"] = json!({
        "status": "Read", "rating": 4.5, "rating_scale": 5, "hardcover_user_id": 9,
        "hardcover_book_id": 1, "source_title": "Ham Başlık", "timestamp_basis": "calendar_date_utc_anchor",
    });
    let mut achievement = base(
        "pj-ach",
        "instant",
        "achievement",
        "steam",
        "steam:achievement:ACCOUNTHASH:42:x",
        "Başarım Adı",
    );
    achievement["meta"] = json!({"appid": 42, "achievement_id": "ACH_X", "game": "Örnek Oyun"});
    vec![
        event(lastfm),
        event(steam),
        event(watch),
        event(rating),
        event(read),
        event(achievement),
    ]
}

async fn open_public(world: &World, kinds: &[&str]) -> String {
    let live = world.live();
    let token = world
        .app
        .state
        .tokens(&live)
        .create_token("pj-admin", &["admin"], "owner")
        .unwrap();
    let admin = format!("Bearer {token}");
    let body = json!({
        "name": "Public", "event_types": kinds, "now_slots": ["listening"],
        "usage_kinds": [], "enabled": true,
    });
    let reply = world
        .send(
            "PUT",
            "/v1/views/public",
            &[("Authorization", admin.as_str())],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 200);
    admin
}

fn by_id<'a>(items: &'a [Value], id: &str) -> &'a Value {
    items
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing"))
}

#[tokio::test(flavor = "multi_thread")]
async fn public_timeline_is_an_allow_listed_projection_and_v1_is_unchanged() {
    let world = World::new();
    world.unlock().await;
    world.live().ingest.submit_events(&fixtures()).unwrap();
    let t = world.tokens();
    open_public(
        &world,
        &["listen", "watch", "game", "read", "rating", "achievement"],
    )
    .await;

    let public = world.send("GET", "/public/timeline", &[], None).await;
    assert_eq!(public.status, 200);
    let body = public.json();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 5, "achievement never public");
    for item in items {
        let keys: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in &keys {
            assert!(
                [
                    "id",
                    "kind",
                    "type",
                    "source",
                    "title",
                    "subtitle",
                    "started_at",
                    "duration_s",
                    "meta",
                    "device_name"
                ]
                .contains(key),
                "unexpected top-level key {key}"
            );
        }
        assert!(item.get("device_id").is_none() && item.get("dedup_key").is_none());
    }
    let text = serde_json::to_string(&body).unwrap();
    for secret in [
        "hesap-adi",
        "last.fm",
        "ACCOUNTHASH",
        "hash-of-username",
        DEVICE,
        "kisi",
        "ham yük",
        "00000000-0000-4000-8000-0000000000aa",
        "Ham Başlık",
        "ACH_X",
        "Başarım Adı",
        "icon_hash",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    // whitelisted display fields survive, the id stays (the image endpoint needs it)
    assert_eq!(
        by_id(items, "pj-lastfm")["meta"],
        json!({"artist": "Örnek Grup", "album": "Örnek Albüm"})
    );
    assert_eq!(by_id(items, "pj-lastfm")["subtitle"], "Örnek Grup");
    assert_eq!(by_id(items, "pj-lastfm")["started_at"], AT);
    assert_eq!(
        by_id(items, "pj-trakt")["meta"],
        json!({"type": "episode", "show": "Örnek Dizi", "season": 1, "episode": 2})
    );
    assert_eq!(by_id(items, "pj-trakt")["duration_s"], 2400);
    assert_eq!(
        by_id(items, "pj-rating")["meta"],
        json!({"type": "movie", "rating": 8})
    );
    assert_eq!(
        by_id(items, "pj-read")["meta"],
        json!({"status": "Read", "rating": 4.5, "rating_scale": 5})
    );
    assert_eq!(
        by_id(items, "pj-steam")["meta"],
        json!({"appid": 42, "estimated": true})
    );

    // `/v1` (owner and a restricted view) keeps every field
    let owner = world
        .send(
            "GET",
            "/v1/timeline?limit=50",
            &[("Authorization", t.read.as_str())],
            None,
        )
        .await;
    assert_eq!(owner.status, 200);
    let all = owner.json();
    let all = all["items"].as_array().unwrap();
    let full = by_id(all, "pj-lastfm");
    assert_eq!(full["device_id"], DEVICE);
    assert_eq!(full["dedup_key"], "lastfm:0a1b2c3d-hash-of-username");
    assert_eq!(full["meta"]["username"], "hesap-adi");
    assert_eq!(
        by_id(all, "pj-steam")["dedup_key"],
        "steam:play:ACCOUNTHASH:42:10:20"
    );
    assert_eq!(by_id(all, "pj-trakt")["meta"]["trakt_id"], 111);
    assert!(
        all.iter().any(|i| i["id"] == "pj-ach"),
        "owner still sees the achievement"
    );

    // `/public/now` carries only the typed slot fields
    let now = world.send("GET", "/public/now", &[], None).await;
    assert_eq!(now.status, 200);
    let keys: Vec<String> = now.json().as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["app", "game", "listening", "updated_at", "watching"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn public_media_metadata_keeps_display_fields_only() {
    let world = World::new();
    world.unlock().await;
    let live = world.live();
    live.ingest.submit_events(&fixtures()).unwrap();
    let t = world.tokens();
    open_public(&world, &["listen"]).await;
    let stored = kapi_store::queries::event_by_id(&live.db, "pj-lastfm")
        .unwrap()
        .unwrap();
    let target = kapi_api::media_routes::target_for(&stored).unwrap();
    let jpeg = b"\xff\xd8\xff\xe0fake-jpeg-bytes".to_vec();
    kapi_store::media::put(
        &live.db,
        &target.key(),
        &json!({
            "status": "ready", "provider": "musicbrainz", "kind": "album_cover",
            "genres": ["Rock"], "release_mbid": "00000000-0000-4000-8000-0000000000bb",
            "poster_path": "/ham.jpg", "internal": {"x": 1},
        }),
        Some((&jpeg, 2, 3)),
        0.0,
        kapi_model::Utc::MIN,
    )
    .unwrap();
    let public = world
        .send("GET", "/public/media/events/pj-lastfm", &[], None)
        .await;
    assert_eq!(public.status, 200);
    assert_eq!(
        public.json(),
        json!({
            "status": "ready", "provider": "musicbrainz", "kind": "album_cover", "genres": ["Rock"],
            "image": {"url": "/public/media/events/pj-lastfm/image", "content_type": "image/jpeg", "width": 2, "height": 3},
        })
    );
    let owner = world
        .send(
            "GET",
            "/v1/media/events/pj-lastfm",
            &[("Authorization", t.read.as_str())],
            None,
        )
        .await;
    assert_eq!(
        owner.json()["release_mbid"],
        "00000000-0000-4000-8000-0000000000bb"
    );
    assert_eq!(owner.json()["internal"], json!({"x": 1}));
}

/// Locked / unlocked × public closed / open: one fixed answer for a wrong method.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_method_on_a_public_path_never_reveals_the_vault_or_the_view() {
    let paths = [
        "/public/now",
        "/public/timeline",
        "/public/usage",
        "/public/media/events/x",
        "/public/media/events/x/image",
    ];
    let methods = ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"];
    let expected = json!({"detail": "yöntem desteklenmiyor", "code": "METHOD_NOT_ALLOWED"});

    async fn sweep(world: &World, label: &str, paths: &[&str], methods: &[&str], expected: &Value) {
        for path in paths {
            for method in methods {
                let reply = world.send(method, path, &[], None).await;
                assert_eq!(reply.status, 405, "{label} {method} {path}");
                assert_eq!(
                    reply.header("allow").as_deref(),
                    Some("GET"),
                    "{label} {method} {path}"
                );
                assert_eq!(&reply.json(), expected, "{label} {method} {path}");
                assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
            }
            // an unknown public path is the same 404 in every state, and a wrong Host stays 400
            let unknown = world.send("GET", "/public/nope", &[], None).await;
            assert_eq!(unknown.status, 404, "{label}");
            let evil = world
                .send("POST", path, &[("Host", "evil.invalid")], None)
                .await;
            assert_eq!(evil.status, 400, "{label}");
        }
    }

    // locked (never unlocked)
    let world = World::new();
    sweep(&world, "locked", &paths, &methods, &expected).await;
    // unlocked, public closed (the default)
    world.unlock().await;
    sweep(&world, "unlocked+closed", &paths, &methods, &expected).await;
    // unlocked, public open
    let admin = open_public(&world, &["listen"]).await;
    sweep(&world, "unlocked+open", &paths, &methods, &expected).await;
    // locked again after having been open
    let locked = world
        .send(
            "POST",
            "/v1/lock",
            &[("Authorization", admin.as_str())],
            None,
        )
        .await;
    assert_eq!(locked.status, 204);
    sweep(&world, "locked+was-open", &paths, &methods, &expected).await;
    // GET keeps its own equality: locked is the same 404 as closed
    let get = world.send("GET", "/public/now", &[], None).await;
    assert_eq!(
        (get.status, get.json()),
        (404, json!({"detail": "bulunamadı", "code": "NOT_FOUND"}))
    );
}
