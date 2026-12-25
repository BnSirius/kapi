//! IGDB game metadata & cover enrichment integration tests (100% synthetic `Transport`).
//! Covers: Twitch OAuth token cache & refresh, `/v4/games` Apicalypse query & matching,
//! genres / release_year / developer / cover / attribution, SSRF/unsafe URL rejection,
//! `ImageProxy` IGDB cover support, `test_igdb`, and OpenAPI `MediaMetadata` schema validation.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
mod support;

use kapi_sources::http::{
    Body, BoxFuture, Headers, Method, Request, Response, Transport, TransportError,
};
use kapi_sources::image_proxy::{ImageError, ImageProxy, ImageRef, Limits};
use kapi_sources::media::{
    post_url_allowed, url_allowed, Clocks, ImageSanitizer, JobError, MediaError, MediaService,
    Sanitized, IGDB_CLIENT_ID_SECRET, IGDB_CLIENT_SECRET_SECRET,
};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use support::*;

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}
fn json_reply(value: Value) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type", "application/json; charset=utf-8".into())],
        body: serde_json::to_vec(&value).unwrap(),
    }
}
fn image_reply(mime: &str, bytes: &[u8]) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type", mime.into())],
        body: bytes.to_vec(),
    }
}
fn status_reply(status: u16, headers: Vec<(&'static str, String)>) -> Reply {
    Reply {
        status,
        headers,
        body: Vec::new(),
    }
}

struct One(Option<Vec<u8>>);
impl Body for One {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move { Ok(self.0.take()) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Clone)]
struct Recorded {
    method: Method,
    url: String,
    headers: Headers,
    body: String,
}

#[derive(Default)]
struct Net {
    routes: Mutex<HashMap<String, VecDeque<Reply>>>,
    seen: Mutex<Vec<Recorded>>,
}
impl Net {
    fn on(&self, route: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .entry(route.to_owned())
            .or_default()
            .push_back(reply);
    }
    fn set(&self, route: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .insert(route.to_owned(), VecDeque::from([reply]));
    }
    fn recorded(&self) -> Vec<Recorded> {
        self.seen.lock().unwrap().clone()
    }
    fn count_host(&self, host: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.url.contains(host))
            .count()
    }
}
impl Transport for Net {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let url = request.url.as_str().to_owned();
            let key = format!(
                "{}{}",
                request.url.host_str().unwrap_or(""),
                request.url.path()
            );
            let body = request
                .body
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            self.seen.lock().unwrap().push(Recorded {
                method: request.method,
                url,
                headers: request.headers.clone(),
                body,
            });
            let mut routes = self.routes.lock().unwrap();
            let queue = routes
                .get_mut(&key)
                .unwrap_or_else(|| panic!("unrouted {key}"));
            let reply = if queue.len() > 1 {
                queue.pop_front().unwrap()
            } else {
                let last = queue.front().unwrap();
                Reply {
                    status: last.status,
                    headers: last.headers.clone(),
                    body: last.body.clone(),
                }
            };
            Ok(Response {
                status: reply.status,
                headers: Headers::from_pairs(reply.headers.iter().map(|(k, v)| (*k, v.as_str()))),
                body: Box::new(One(Some(reply.body))),
            })
        })
    }
}

struct FixedSanitizer;
impl ImageSanitizer for FixedSanitizer {
    fn sanitize(&self, _: &[u8], _: &str) -> Result<Option<Sanitized>, MediaError> {
        Ok(Some((vec![0xff, 0xd8, 0xff, 0xe0], 264, 352)))
    }
}

struct Time {
    unix: Mutex<f64>,
    mono: Mutex<f64>,
}
fn clocks() -> (Arc<Time>, Clocks) {
    let t = Arc::new(Time {
        unix: Mutex::new(1_700_000_000.0),
        mono: Mutex::new(1000.0),
    });
    let (a, b, c) = (t.clone(), t.clone(), t.clone());
    (
        t,
        Clocks {
            unix: Arc::new(move || *a.unix.lock().unwrap()),
            monotonic: Arc::new(move || *b.mono.lock().unwrap()),
            sleep: Arc::new(move |s| {
                *c.mono.lock().unwrap() += s;
                Box::pin(async {})
            }),
        },
    )
}

struct Rig {
    s: Storage,
    net: Arc<Net>,
    time: Arc<Time>,
    service: MediaService,
}
fn rig(igdb_enabled: bool) -> Rig {
    let s = storage(DEVICE);
    let net = Arc::new(Net::default());
    let (time, clocks) = clocks();
    let service = MediaService::with(net.clone(), Arc::new(FixedSanitizer), clocks);
    s.db.transaction(|c| {
        c.put_setting_json(
            "media.config",
            &json!({
                "tmdb_enabled": false,
                "music_enabled": false,
                "igdb_enabled": igdb_enabled,
                "user_agent": "kapi/1.0 (https://example.invalid/contact)",
            }),
        )?;
        c.set_secret(IGDB_CLIENT_ID_SECRET, "synthetic_client_id")?;
        c.set_secret(IGDB_CLIENT_SECRET_SECRET, "synthetic_client_secret")
    })
    .unwrap();
    Rig {
        s,
        net,
        time,
        service,
    }
}

fn game_target(title: &str) -> Value {
    json!({
        "provider": "igdb",
        "kind": "game",
        "ids": [],
        "artist": "",
        "title": title,
        "album": "",
    })
}

#[tokio::test]
async fn igdb_enriches_game_caches_twitch_token_and_matches_schema() {
    let contract = contract::Contract::load();
    let r = rig(true);
    r.net.on(
        "id.twitch.tv/oauth2/token",
        json_reply(
            json!({"access_token": "twitch_tok_1", "expires_in": 3600, "token_type": "bearer"}),
        ),
    );
    r.net.on(
        "api.igdb.com/v4/games",
        json_reply(json!([
            {
                "name": "Hades II",
                "first_release_date": 1715000000,
                "genres": [{"name": "Hack and slash"}],
                "cover": {"image_id": "co_wrong"}
            },
            {
                "name": "Hades",
                "first_release_date": 1600300800,
                "genres": [{"name": "Role-playing (RPG)"}, {"name": "Indie"}],
                "cover": {"image_id": "co2i5r"},
                "involved_companies": [
                    {"developer": false, "company": {"name": "Publisher X"}},
                    {"developer": true, "company": {"name": "Supergiant Games"}}
                ]
            }
        ])),
    );
    r.net.on(
        "images.igdb.com/igdb/image/upload/t_cover_big/co2i5r.jpg",
        image_reply("image/jpeg", &[0xff, 0xd8, 0xff, 0xe0]),
    );

    let got = r
        .service
        .enrich(&r.s.db, "g1", &game_target("hades"))
        .await
        .unwrap();
    contract.check_schema("MediaMetadata", &got);
    assert_eq!(got["status"], "ready");
    assert_eq!(got["provider"], "igdb");
    assert_eq!(got["kind"], "game");
    assert_eq!(got["genres"], json!(["Role-playing (RPG)", "Indie"]));
    assert_eq!(got["release_year"], 2020);
    assert_eq!(got["developer"], "Supergiant Games");
    assert_eq!(got["cover_image_id"], "co2i5r");
    assert_eq!(got["image_kind"], "cover");
    assert_eq!(got["image_scope"], "game");
    assert_eq!(got["attribution"], "Data provided by IGDB.");

    // Verify Twitch token request used POST form body (secret never in URL)
    let recorded = r.net.recorded();
    assert_eq!(recorded[0].method, Method::Post);
    assert_eq!(recorded[0].url, "https://id.twitch.tv/oauth2/token");
    assert!(recorded[0].body.contains("client_id=synthetic_client_id"));
    assert!(recorded[0].body.contains("grant_type=client_credentials"));
    assert_eq!(recorded[1].method, Method::Post);
    assert_eq!(
        recorded[1].headers.get("client-id").as_deref(),
        Some("synthetic_client_id")
    );
    assert_eq!(
        recorded[1].headers.get("authorization").as_deref(),
        Some("Bearer twitch_tok_1")
    );

    // Second distinct game reuses the cached Twitch token (no second call to id.twitch.tv!)
    r.net.set(
        "api.igdb.com/v4/games",
        json_reply(json!([{
            "name": "Celeste",
            "first_release_date": 1516838400,
            "genres": [{"name": "Platform"}],
            "involved_companies": [{"developer": true, "company": {"name": "Maddy Makes Games"}}]
        }])),
    );
    let got2 = r
        .service
        .enrich(&r.s.db, "g2", &game_target("celeste"))
        .await
        .unwrap();
    assert_eq!(got2["status"], "ready");
    assert_eq!(got2["release_year"], 2018);
    assert_eq!(got2["developer"], "Maddy Makes Games");
    assert_eq!(r.net.count_host("id.twitch.tv"), 1, "token was cached");

    // Explicit clear_igdb_token() forces a fresh Twitch token fetch before expiry
    r.service.clear_igdb_token();
    r.net.set(
        "id.twitch.tv/oauth2/token",
        json_reply(json!({"access_token": "twitch_tok_cleared", "expires_in": 3600})),
    );
    r.net.set(
        "api.igdb.com/v4/games",
        json_reply(json!([{
            "name": "Hollow Knight",
            "first_release_date": 1487894400,
            "genres": [{"name": "Platform"}]
        }])),
    );
    let got_after_clear = r
        .service
        .enrich(&r.s.db, "g2b", &game_target("hollow knight"))
        .await
        .unwrap();
    assert_eq!(got_after_clear["status"], "ready");
    assert_eq!(
        r.net.count_host("id.twitch.tv"),
        2,
        "cleared token forced refresh"
    );

    // Advance past token TTL (3600s) -> token is refreshed
    *r.time.mono.lock().unwrap() += 3600.0;
    r.net.set(
        "id.twitch.tv/oauth2/token",
        json_reply(json!({"access_token": "twitch_tok_2", "expires_in": 3600})),
    );
    r.net.set("api.igdb.com/v4/games", json_reply(json!([])));
    let miss = r
        .service
        .enrich(&r.s.db, "g3", &game_target("unknown game"))
        .await
        .unwrap();
    assert_eq!(miss, json!({"status": "not_found", "provider": "igdb"}));
    assert_eq!(
        r.net.count_host("id.twitch.tv"),
        3,
        "expired token refreshed"
    );
}

#[tokio::test]
async fn igdb_rejects_unsafe_cover_ids_and_enforces_url_allowlist() {
    // Allowlist checks
    assert!(post_url_allowed("https://id.twitch.tv/oauth2/token"));
    assert!(post_url_allowed("https://api.igdb.com/v4/games"));
    for bad in [
        "http://id.twitch.tv/oauth2/token",
        "https://id.twitch.tv/oauth2/token?client_secret=x",
        "https://api.igdb.com/v4/games?x=1",
        "https://api.igdb.com/v4/platforms",
        "https://api.igdb.com:8443/v4/games",
        "https://user@api.igdb.com/v4/games",
        "https://evil.example/v4/games",
    ] {
        assert!(!post_url_allowed(bad), "{bad}");
        assert!(!url_allowed(bad, false), "{bad}");
    }
    // GET allowlist never allows Twitch/IGDB API endpoints
    assert!(!url_allowed("https://id.twitch.tv/oauth2/token", false));
    assert!(!url_allowed("https://api.igdb.com/v4/games", false));
    // Cover image URL allowlist
    for ok in [
        "https://images.igdb.com/igdb/image/upload/t_cover_big/co1234.jpg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/co_abc_99.png",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/ab12.webp",
    ] {
        assert!(url_allowed(ok, false), "{ok}");
        assert!(!url_allowed(ok, true), "no redirects for IGDB: {ok}");
    }
    for bad in [
        "https://images.igdb.com/igdb/image/upload/t_cover_big/CO1234.jpg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/../secret.jpg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/a/b.jpg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/co1234.svg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/co1234.gif",
        "https://images.igdb.com/igdb/image/upload/t_original/co1234.jpg",
        "https://images.igdb.com/igdb/image/upload/t_cover_big/co1234.jpg?x=1",
    ] {
        assert!(!url_allowed(bad, false), "{bad}");
    }

    // Malicious cover.image_id in IGDB JSON -> unsafe_url without fetching images.igdb.com
    let r = rig(true);
    r.net.on(
        "id.twitch.tv/oauth2/token",
        json_reply(json!({"access_token": "tok", "expires_in": 3600})),
    );
    for (idx, bad_id) in ["../evil", "CO123", "https://evil.example/a", "a/b"]
        .into_iter()
        .enumerate()
    {
        r.net.set(
            "api.igdb.com/v4/games",
            json_reply(json!([{"name": "Game", "cover": {"image_id": bad_id}}])),
        );
        let got = r
            .service
            .enrich(&r.s.db, &format!("bad-{idx}"), &game_target("game"))
            .await
            .unwrap();
        assert_eq!(got["reason"], "unsafe_url", "{bad_id}");
    }
    assert_eq!(r.net.count_host("images.igdb.com"), 0);
}

#[tokio::test]
async fn igdb_test_endpoint_and_backoff_and_image_proxy() {
    let r = rig(false);
    // Disabled IGDB refuses enrich with disabled
    let err = r
        .service
        .enrich(&r.s.db, "x", &game_target("hades"))
        .await
        .unwrap_err();
    assert_eq!(err, JobError::Other("disabled"));

    // test_igdb works even while igdb_enabled is false (credentials are present)
    r.net.on(
        "id.twitch.tv/oauth2/token",
        json_reply(json!({"access_token": "tok", "expires_in": 3600})),
    );
    r.net
        .on("api.igdb.com/v4/games", json_reply(json!([{"id": 1}])));
    assert_eq!(
        r.service.test_igdb(&r.s.db).await.unwrap(),
        json!({"ok": true})
    );

    // 401 -> ok: false, reason: unauthorized
    r.net
        .set("id.twitch.tv/oauth2/token", status_reply(401, vec![]));
    r.net
        .set("api.igdb.com/v4/games", status_reply(401, vec![]));
    assert_eq!(
        r.service.test_igdb(&r.s.db).await.unwrap(),
        json!({"ok": false, "reason": "unauthorized"})
    );

    // 429 opens the shared IGDB backoff window
    r.net.set(
        "id.twitch.tv/oauth2/token",
        status_reply(429, vec![("retry-after", "90".into())]),
    );
    assert_eq!(
        r.service.test_igdb(&r.s.db).await.unwrap(),
        json!({"ok": false, "reason": "rate_limited"})
    );
    assert_eq!(
        r.service.test_igdb(&r.s.db).await.unwrap_err(),
        JobError::RateLimited
    );

    // ImageProxy resolves valid ImageRef::Igdb and rejects invalid ones
    let proxy_net = Arc::new(Net::default());
    proxy_net.on(
        "images.igdb.com/igdb/image/upload/t_cover_big/co9999.jpg",
        image_reply("image/jpeg", &[0xff, 0xd8, 0xff, 0xe0, 1, 2]),
    );
    let proxy = ImageProxy::new(proxy_net.clone(), Limits::default());
    let img = proxy.get(&ImageRef::Igdb("co9999".into())).await.unwrap();
    assert_eq!(img.content_type, "image/jpeg");
    for bad in ["../evil", "CO99", "a/b", "", "co1.jpg"] {
        assert_eq!(
            proxy.get(&ImageRef::Igdb(bad.into())).await.unwrap_err(),
            ImageError::Invalid,
            "{bad}"
        );
    }
}
