//! S.3/S.4 acceptance: the ListenBrainz-compatible scrobble intake
//! (`/apis/listenbrainz/1/*`). Everything is synthetic: a temporary vault, a manual clock,
//! an in-process client; no socket, no real service.
use crate::common;
use common::*;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

const SUBMIT: &str = "/apis/listenbrainz/1/submit-listens";
const VALIDATE: &str = "/apis/listenbrainz/1/validate-token";

fn now_unix(world: &World) -> i64 {
    world.clock.load(Ordering::SeqCst) / 1_000_000
}

fn token(world: &World, scopes: &[&str]) -> String {
    let live = world.live();
    let state = &world.app.state;
    let name = format!("sc-{}", scopes.join("+"));
    let secret = state
        .tokens(&live)
        .create_token(&name, scopes, "owner")
        .unwrap();
    secret
}

fn enable(world: &World, settings: Value) {
    world
        .live()
        .db
        .transaction(|c| c.put_setting_json("source:scrobble", &settings))
        .unwrap();
}

fn count(world: &World) -> i64 {
    world
        .live()
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM events WHERE source = 'scrobble'",
                [],
                |r| r.get::<_, i64>(0),
            )?
            .unwrap_or(0))
        })
        .unwrap()
}

fn auth(token: &str) -> String {
    format!("Token {token}")
}

async fn post(world: &World, token: &str, body: Value) -> Reply {
    let header = auth(token);
    world
        .send("POST", SUBMIT, &[("authorization", &header)], Some(body))
        .await
}

fn single(world: &World, offset: i64, artist: &str, title: &str, album: Option<&str>) -> Value {
    let mut meta = json!({"artist_name": artist, "track_name": title});
    if let Some(album) = album {
        meta["release_name"] = json!(album);
    }
    json!({
        "listen_type": "single",
        "payload": [{"listened_at": now_unix(world) - offset, "track_metadata": meta}],
    })
}

/// `{"code": <status>, "error": "<text>"}` and nothing else.
fn assert_lb_error(reply: &Reply, status: u16) {
    assert_eq!(reply.status, status, "{:?}", reply.json());
    let body = reply.json();
    assert_eq!(body["code"], status, "{body}");
    assert!(
        body["error"].as_str().is_some_and(|t| !t.is_empty()),
        "{body}"
    );
    assert_eq!(body.as_object().unwrap().len(), 2, "{body}");
    common::contract::Contract::load().check_schema("LbError", &body);
    assert!(
        reply.header("x-kapi-lb").is_none(),
        "internal marker leaked"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn intake_is_off_until_the_owner_enables_it() {
    let world = World::new();
    world.unlock().await;
    let secret = token(&world, &["scrobble.write"]);
    let header = auth(&secret);

    let reply = post(&world, &secret, single(&world, 60, "A", "T", None)).await;
    assert_lb_error(&reply, 403);
    assert_eq!(count(&world), 0);
    let reply = world
        .send("GET", VALIDATE, &[("authorization", &header)], None)
        .await;
    assert_lb_error(&reply, 403);
    // an unknown token learns nothing about the switch
    let reply = world
        .send(
            "GET",
            VALIDATE,
            &[(
                "authorization",
                "Token kapi_unknown-unknown-unknown-unknown-aaaa",
            )],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["valid"], false);

    // switched on but stored `enabled: false`
    enable(&world, json!({"enabled": false, "username": "kapi"}));
    assert_eq!(
        post(&world, &secret, single(&world, 60, "A", "T", None))
            .await
            .status,
        403
    );

    enable(&world, json!({"enabled": true, "username": "kapi"}));
    assert_eq!(
        post(&world, &secret, single(&world, 60, "A", "T", None))
            .await
            .status,
        200
    );
    assert_eq!(count(&world), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn validate_token_has_the_listenbrainz_shape() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);

    let reply = world
        .send("GET", VALIDATE, &[("authorization", &auth(&secret))], None)
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json(),
        json!({"code": 200, "message": "Token valid.", "valid": true, "user_name": "kapi"})
    );
    common::contract::Contract::load().check("GET", VALIDATE, &reply);
    // both schemes work, the configured name is reported
    enable(&world, json!({"enabled": true, "username": "ev-sunucusu"}));
    let bearer = format!("Bearer {secret}");
    let reply = world
        .send("GET", VALIDATE, &[("authorization", &bearer)], None)
        .await;
    assert_eq!(reply.json()["user_name"], "ev-sunucusu");

    // no header: 400 like ListenBrainz; a `token` query parameter is never honoured
    let reply = world.send("GET", VALIDATE, &[], None).await;
    assert_lb_error(&reply, 400);
    let reply = world
        .send("GET", &format!("{VALIDATE}?token={secret}"), &[], None)
        .await;
    assert_lb_error(&reply, 400);
    // wrong credentials: 200 valid:false, and a token without the scope is not valid here
    let read_only = token(&world, &["read"]);
    for bad in [
        "Token nope".to_owned(),
        "Basic abcdef".to_owned(),
        auth(&read_only),
        format!("Token {secret} extra"),
    ] {
        let reply = world
            .send("GET", VALIDATE, &[("authorization", &bad)], None)
            .await;
        assert_eq!(reply.status, 200, "{bad}");
        assert_eq!(
            reply.json(),
            json!({"code": 200, "message": "Token invalid.", "valid": false})
        );
        common::contract::Contract::load().check("GET", VALIDATE, &reply);
    }
    // a revoked token is invalid
    let live = world.live();
    let id = world
        .app
        .state
        .tokens(&live)
        .list_tokens()
        .unwrap()
        .into_iter()
        .find(|t| t.scopes.contains("scrobble.write"))
        .unwrap()
        .id;
    assert!(world.app.state.tokens(&live).revoke_token_id(&id).unwrap());
    let reply = world
        .send("GET", VALIDATE, &[("authorization", &auth(&secret))], None)
        .await;
    assert_eq!(reply.json()["valid"], false);
    // five failures from this client so far: the failed-auth limiter now answers 429
    assert_lb_error(
        &post(&world, &secret, single(&world, 5, "A", "T", None)).await,
        429,
    );
    assert_eq!(count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn single_listens_are_stored_once() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);

    let body = single(
        &world,
        120,
        "Örnek Grup",
        "Bakır Rüzgâr",
        Some("Örnek Albüm"),
    );
    let reply = post(&world, &secret, body.clone()).await;
    assert_eq!((reply.status, reply.json()), (200, json!({"status": "ok"})));
    common::contract::Contract::load().check("POST", SUBMIT, &reply);
    assert_eq!(count(&world), 1);

    let event = world
        .live()
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT type, source, title, subtitle, device_id, kind, meta_json, started_at \
                 FROM events WHERE source = 'scrobble'",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(event.0, "listen");
    assert_eq!(event.1, "scrobble");
    assert_eq!(
        (event.2.as_str(), event.3.as_str()),
        ("Bakır Rüzgâr", "Örnek Grup")
    );
    assert_eq!((event.4.as_str(), event.5.as_str()), (DEVICE, "instant"));
    let meta: Value = serde_json::from_str(&event.6).unwrap();
    assert_eq!(
        meta,
        json!({"album": "Örnek Albüm", "artist": "Örnek Grup"})
    );

    // the same listen again, even with another album: still one row
    assert_eq!(post(&world, &secret, body).await.status, 200);
    let other_album = single(&world, 120, "Örnek Grup", "Bakır Rüzgâr", Some("Başka"));
    assert_eq!(post(&world, &secret, other_album).await.status, 200);
    assert_eq!(count(&world), 1);
    // another timestamp or another track is another listen
    assert_eq!(
        post(
            &world,
            &secret,
            single(&world, 121, "Örnek Grup", "Bakır Rüzgâr", None)
        )
        .await
        .status,
        200
    );
    assert_eq!(
        post(
            &world,
            &secret,
            single(&world, 120, "Örnek Grup", "Başka Parça", None)
        )
        .await
        .status,
        200
    );
    assert_eq!(count(&world), 3);

    // the owner reads it back through the ordinary timeline, with the source name
    let tokens = world.tokens();
    let reply = world
        .send(
            "GET",
            "/v1/timeline?type=listen",
            &[("authorization", &tokens.read)],
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    let items = reply.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|i| i["source"] == "scrobble"));
}

/// Shape of what multi-scrobbler's ListenBrainz client sends for one track (synthetic values).
#[tokio::test(flavor = "multi_thread")]
async fn multi_scrobbler_style_body() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let at = now_unix(&world) - 215;
    let body = json!({
        "listen_type": "single",
        "payload": [{
            "listened_at": at,
            "track_metadata": {
                "artist_name": "Örnek Grup",
                "track_name": "Bakır Rüzgâr",
                "release_name": "Örnek Albüm",
                "additional_info": {
                    "submission_client": "multi-scrobbler",
                    "submission_client_version": "0.0.0-test",
                    "media_player": "Subsonic",
                    "music_service": "example.invalid",
                    "origin_url": "https://music.example.invalid/track/1",
                    "tracknumber": "3",
                    "duration": 215,
                    "artist_mbids": ["00000000-0000-4000-8000-000000000002"],
                    "release_mbid": "00000000-0000-4000-8000-000000000003",
                    "recording_mbid": "00000000-0000-4000-8000-000000000004",
                    "tags": ["örnek"]
                }
            }
        }]
    });
    // the headers such a client sends
    let header = auth(&secret);
    let reply = world
        .send(
            "POST",
            SUBMIT,
            &[
                ("authorization", &header),
                (
                    "user-agent",
                    "multi-scrobbler/0.0.0-test (https://example.invalid)",
                ),
            ],
            Some(body),
        )
        .await;
    assert_eq!((reply.status, reply.json()), (200, json!({"status": "ok"})));
    assert_eq!(count(&world), 1);
    // `application/json; charset=utf-8` is fine too
    let raw = serde_json::to_vec(&single(&world, 10, "A", "T", None)).unwrap();
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(SUBMIT)
        .header("host", "127.0.0.1:8765")
        .header("authorization", &header)
        .header("content-type", "application/json; charset=utf-8")
        .header("content-length", raw.len())
        .body(axum::body::Body::from(raw))
        .unwrap();
    let reply = world.app.handle(request, None).await.unwrap();
    assert_eq!(reply.status().as_u16(), 200);
    assert_eq!(count(&world), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn import_is_bounded_and_idempotent() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let base = now_unix(&world) - 300_000;
    let listens = |n: i64| -> Vec<Value> {
        (0..n)
            .map(|i| {
                json!({"listened_at": base + i * 200, "track_metadata": {
                    "artist_name": "A", "track_name": format!("T{i}")}})
            })
            .collect()
    };
    let reply = post(
        &world,
        &secret,
        json!({"listen_type": "import", "payload": listens(50)}),
    )
    .await;
    assert_eq!(reply.status, 200);
    assert_eq!(count(&world), 50);
    // replay with 10 new ones: only those are added
    let reply = post(
        &world,
        &secret,
        json!({"listen_type": "import", "payload": listens(60)}),
    )
    .await;
    assert_eq!(reply.status, 200);
    assert_eq!(count(&world), 60);
    // a batch with a duplicate inside it
    let mut dup = listens(2);
    dup.push(dup[0].clone());
    assert_eq!(
        post(
            &world,
            &secret,
            json!({"listen_type": "import", "payload": dup})
        )
        .await
        .status,
        200
    );
    assert_eq!(count(&world), 60);
    // 1000 is the ceiling, 1001 is refused whole (nothing stored)
    let reply = post(
        &world,
        &secret,
        json!({"listen_type": "import", "payload": listens(1000)}),
    )
    .await;
    assert_eq!(reply.status, 200, "{:?}", reply.json());
    assert_eq!(count(&world), 1000);
    let before = count(&world);
    let many: Vec<Value> = (0..1001)
        .map(|i| json!({"listened_at": base - 500_000 + i, "track_metadata": {"artist_name": "B", "track_name": "T"}}))
        .collect();
    let reply = post(
        &world,
        &secret,
        json!({"listen_type": "import", "payload": many}),
    )
    .await;
    assert_lb_error(&reply, 413);
    assert_eq!(count(&world), before);
    // one invalid entry refuses the whole batch
    let mut mixed = listens(3);
    mixed
        .push(json!({"listened_at": 5, "track_metadata": {"artist_name": "A", "track_name": "T"}}));
    let reply = post(
        &world,
        &secret,
        json!({"listen_type": "import", "payload": mixed}),
    )
    .await;
    assert_lb_error(&reply, 400);
    assert!(reply.json()["error"]
        .as_str()
        .unwrap()
        .contains("payload[3]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn schema_errors_are_listenbrainz_shaped_and_content_free() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let canary = "GİZLİ-İÇERİK-KANARYA";
    let bad: Vec<Value> = vec![
        json!({"listen_type": "single", "payload": [{"listened_at": now_unix(&world) - 5,
            "track_metadata": {"artist_name": canary}}]}),
        json!({"listen_type": canary, "payload": []}),
        json!({"listen_type": "single", "payload": [{"listened_at": canary, "track_metadata": {}}]}),
        json!({"listen_type": "single", "payload": [], canary: 1}),
        json!({"listen_type": "playing_now", "payload": [{"listened_at": now_unix(&world),
            "track_metadata": {"artist_name": canary, "track_name": "T"}}]}),
    ];
    for body in bad {
        let reply = post(&world, &secret, body).await;
        assert_lb_error(&reply, 400);
        assert!(!String::from_utf8_lossy(&reply.body).contains("KANARYA"));
    }
    // not JSON at all, and not an object
    for raw in [&b"not json"[..], b"[1,2]", b"", b"{\"listen_type\":"] {
        let header = auth(&secret);
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(SUBMIT)
            .header("host", "127.0.0.1:8765")
            .header("authorization", &header)
            .header("content-type", "application/json")
            .header("content-length", raw.len())
            .body(axum::body::Body::from(raw.to_vec()))
            .unwrap();
        let reply = world.app.handle(request, None).await.unwrap();
        assert_eq!(reply.status().as_u16(), 400);
    }
    assert_eq!(count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn body_and_listen_size_limits() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let header = auth(&secret);

    // a declared body above the 2 MiB ceiling never gets read
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(SUBMIT)
        .header("host", "127.0.0.1:8765")
        .header("authorization", &header)
        .header("content-type", "application/json")
        .header("content-length", 2 * 1024 * 1024 + 1)
        .body(axum::body::Body::empty())
        .unwrap();
    let reply = world.app.handle(request, None).await.unwrap();
    assert_eq!(reply.status().as_u16(), 413);
    let bytes = http_body_util::BodyExt::collect(reply.into_body())
        .await
        .unwrap()
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], 413);
    assert!(body["error"].is_string());

    // one listen above 10240 bytes
    let mut big = single(&world, 30, "A", "T", None);
    big["payload"][0]["track_metadata"]["additional_info"] = json!({"x": "y".repeat(10_300)});
    assert_lb_error(&post(&world, &secret, big).await, 413);
    // a single/playing_now request with padding beyond one listen
    let mut padded = single(&world, 30, "A", "T", None);
    padded["payload"][0]["x"] = json!("z".repeat(9_000));
    padded["payload"][0]["y"] = json!("z".repeat(9_000));
    assert_lb_error(&post(&world, &secret, padded).await, 413);
    // a listen just under the limit passes
    let mut edge = single(&world, 30, "A", "T", None);
    edge["payload"][0]["track_metadata"]["additional_info"] = json!({"x": "y".repeat(9_900)});
    assert_eq!(post(&world, &secret, edge).await.status, 200);
    assert_eq!(count(&world), 1);

    // wrong content type is refused by the boundary (LB-shaped)
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(SUBMIT)
        .header("host", "127.0.0.1:8765")
        .header("authorization", &header)
        .header("content-type", "text/plain")
        .header("content-length", 2)
        .body(axum::body::Body::from("{}"))
        .unwrap();
    let reply = world.app.handle(request, None).await.unwrap();
    assert_eq!(reply.status().as_u16(), 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn playing_now_is_short_lived_and_never_stored() {
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.scrobble.now_ttl = Some(Duration::from_millis(250));
        })),
        ..Options::default()
    });
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let tokens = world.tokens();
    let body = json!({"listen_type": "playing_now", "payload": [{
        "track_metadata": {"artist_name": "Örnek Grup", "track_name": "Bakır Rüzgâr",
            "release_name": "Örnek Albüm", "additional_info": {"duration_ms": 215_000}}}]});
    let reply = post(&world, &secret, body.clone()).await;
    assert_eq!((reply.status, reply.json()), (200, json!({"status": "ok"})));
    assert_eq!(count(&world), 0, "playing_now is not a listen");

    let now = world
        .send("GET", "/v1/now", &[("authorization", &tokens.read)], None)
        .await
        .json();
    assert_eq!(now["listening"]["title"], "Bakır Rüzgâr");
    assert_eq!(now["listening"]["artist"], "Örnek Grup");
    assert_eq!(now["listening"]["album"], "Örnek Albüm");
    let source: String = world
        .live()
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT source FROM now_state WHERE slot = 'listening'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(source, "scrobble");

    // it disappears by itself
    tokio::time::sleep(Duration::from_millis(900)).await;
    let now = world
        .send("GET", "/v1/now", &[("authorization", &tokens.read)], None)
        .await
        .json();
    assert!(now["listening"].is_null(), "{now}");

    // a newer one replaces an older one and the older timer must not clear the newer
    assert_eq!(post(&world, &secret, body.clone()).await.status, 200);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut second = body;
    second["payload"][0]["track_metadata"]["track_name"] = json!("İkinci Parça");
    assert_eq!(post(&world, &secret, second).await.status, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let now = world
        .send("GET", "/v1/now", &[("authorization", &tokens.read)], None)
        .await
        .json();
    assert_eq!(now["listening"]["title"], "İkinci Parça", "{now}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let now = world
        .send("GET", "/v1/now", &[("authorization", &tokens.read)], None)
        .await
        .json();
    assert!(now["listening"].is_null());
    assert_eq!(count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scrobble_token_reaches_nothing_else_and_nobody_else_reaches_the_intake() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    world.seed();
    let secret = token(&world, &["scrobble.write"]);
    let header = format!("Bearer {secret}");
    let h = [("authorization", header.as_str())];

    for (method, path, body) in [
        ("GET", "/v1/status", None),
        ("GET", "/v1/now", None),
        ("GET", "/v1/timeline", None),
        ("GET", "/v1/usage", None),
        ("GET", "/v1/summary?year=2026", None),
        ("GET", "/v1/stream", None),
        ("GET", "/v1/tokens", None),
        (
            "POST",
            "/v1/tokens",
            Some(json!({"name": "x", "scopes": ["admin"]})),
        ),
        ("GET", "/v1/sources", None),
        (
            "PUT",
            "/v1/sources/scrobble",
            Some(json!({"enabled": false})),
        ),
        ("DELETE", "/v1/sources/scrobble/data", None),
        ("GET", "/v1/rules", None),
        ("GET", "/v1/views", None),
        ("POST", "/v1/pause", Some(json!({"minutes": 5}))),
        ("POST", "/v1/lock", None),
        ("GET", "/v1/panel/overview", None),
        ("GET", "/v1/sync/status", None),
        ("GET", "/v1/media/config", None),
    ] {
        let reply = world.send(method, path, &h, body).await;
        assert_eq!(reply.status, 403, "{method} {path}");
    }
    // the same token on the public paths is no different from anonymous: no extra data
    assert_eq!(world.send("GET", "/public/now", &h, None).await.status, 404);

    // other scopes cannot use the intake; `admin` deliberately does not imply it
    let tokens = world.tokens();
    for credential in [&tokens.read, &tokens.admin, &tokens.control] {
        let credential = credential.replace("Bearer ", "Token ");
        let reply = world
            .send(
                "POST",
                SUBMIT,
                &[("authorization", &credential)],
                Some(single(&world, 10, "A", "T", None)),
            )
            .await;
        assert_lb_error(&reply, 403);
    }
    // no credential at all, and a panel-style cookie, are not accepted
    let reply = world
        .send(
            "POST",
            SUBMIT,
            &[],
            Some(single(&world, 10, "A", "T", None)),
        )
        .await;
    assert_lb_error(&reply, 401);
    let reply = world
        .send(
            "POST",
            SUBMIT,
            &[(
                "cookie",
                "kapi_session=abcdefabcdefabcdefabcdefabcdefabcdefabcdefa",
            )],
            Some(single(&world, 10, "A", "T", None)),
        )
        .await;
    assert_lb_error(&reply, 401);
    assert_eq!(count(&world), 0);

    // an admin creates the token through the ordinary API; unknown scopes stay refused
    let reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            Some(json!({"name": "navidrome", "scopes": ["scrobble.write"]})),
        )
        .await;
    assert_eq!(reply.status, 201);
    let created = reply.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(
        post(&world, &created, single(&world, 10, "A", "T", None))
            .await
            .status,
        200
    );
    let reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            Some(json!({"name": "x", "scopes": ["scrobble.read"]})),
        )
        .await;
    assert_eq!(reply.status, 400);
    let listed = world
        .send(
            "GET",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            None,
        )
        .await
        .json();
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "navidrome" && t["scopes"] == json!(["scrobble.write"])));
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limit_answers_429_in_listenbrainz_shape() {
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.scrobble.burst = 3.0;
            config.scrobble.rate = 0.0;
        })),
        ..Options::default()
    });
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    for n in 0..3 {
        let reply = post(&world, &secret, single(&world, 10 + n, "A", "T", None)).await;
        assert_eq!(reply.status, 200, "{n}");
    }
    let reply = post(&world, &secret, single(&world, 99, "A", "T", None)).await;
    assert_lb_error(&reply, 429);
    assert_eq!(reply.header("retry-after").as_deref(), Some("1"));
    assert_eq!(count(&world), 3);
    // anonymous traffic does not spend the bucket
    let reply = world
        .send(
            "POST",
            SUBMIT,
            &[],
            Some(single(&world, 10, "A", "T", None)),
        )
        .await;
    assert_lb_error(&reply, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_token_auth_is_limited_and_precedes_body_reading() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    // A wrong token is refused before the (invalid) body is even looked at.
    let bad = auth("kapi_nope");
    for _ in 0..5 {
        let reply = world
            .send("POST", SUBMIT, &[("authorization", &bad)], None)
            .await;
        assert_lb_error(&reply, 401);
    }
    // Sixth failure from the same client: throttled, with Retry-After.
    let reply = world
        .send("POST", SUBMIT, &[("authorization", &bad)], None)
        .await;
    assert_lb_error(&reply, 429);
    assert!(reply.header("retry-after").is_some());
    // The throttle is per client, so even the right token from it waits; no listen stored.
    let reply = post(&world, &secret, single(&world, 10, "A", "T", None)).await;
    assert_lb_error(&reply, 429);
    assert_eq!(count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn boundary_failures_use_the_listenbrainz_shape() {
    let world = World::new();
    // locked vault
    let reply = world
        .send("GET", VALIDATE, &[("authorization", "Token x")], None)
        .await;
    assert_lb_error(&reply, 503);
    world.unlock().await;
    assert_lb_error(&world.send("GET", SUBMIT, &[], None).await, 405);
    assert_eq!(
        world
            .send("GET", SUBMIT, &[], None)
            .await
            .header("allow")
            .as_deref(),
        Some("POST")
    );
    assert_lb_error(
        &world
            .send("GET", "/apis/listenbrainz/1/unknown", &[], None)
            .await,
        404,
    );
    assert_lb_error(
        &world
            .send("POST", "/apis/listenbrainz/2/submit-listens", &[], None)
            .await,
        404,
    );
    // the rest of the API keeps its own error body
    let reply = world.send("GET", "/v1/status", &[], None).await;
    assert_eq!(reply.status, 401);
    assert!(reply.json().get("detail").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn user_reads_are_empty_pages_for_the_configured_user_only() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true, "username": "tester"}));
    world.seed();
    let secret = token(&world, &["scrobble.write"]);
    assert_eq!(
        post(&world, &secret, single(&world, 10, "A", "T", None))
            .await
            .status,
        200
    );
    let header = auth(&secret);
    let h = [("authorization", header.as_str())];

    let reply = world
        .send(
            "GET",
            "/apis/listenbrainz/1/user/tester/listens?count=100",
            &h,
            None,
        )
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json(),
        json!({"payload": {"count": 0, "listens": [], "user_id": "tester"}})
    );
    common::contract::Contract::load().check(
        "GET",
        "/apis/listenbrainz/1/user/{user_name}/listens",
        &reply,
    );
    let reply = world
        .send(
            "GET",
            "/apis/listenbrainz/1/user/tester/playing-now",
            &h,
            None,
        )
        .await;
    assert_eq!(
        reply.json(),
        json!({"payload": {"count": 0, "listens": [], "playing_now": true, "user_id": "tester"}})
    );
    common::contract::Contract::load().check(
        "GET",
        "/apis/listenbrainz/1/user/{user_name}/playing-now",
        &reply,
    );
    assert_lb_error(
        &world
            .send("GET", "/apis/listenbrainz/1/user/baska/listens", &h, None)
            .await,
        404,
    );
    assert_lb_error(
        &world
            .send("GET", "/apis/listenbrainz/1/user/tester/listens", &[], None)
            .await,
        401,
    );
    let tokens = world.tokens();
    assert_lb_error(
        &world
            .send(
                "GET",
                "/apis/listenbrainz/1/user/tester/listens",
                &[("authorization", &tokens.admin.replace("Bearer", "Token"))],
                None,
            )
            .await,
        403,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_collection_drops_scrobbles_like_every_other_source() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let tokens = world.tokens();
    let reply = world
        .send(
            "POST",
            "/v1/pause",
            &[("authorization", &tokens.control)],
            Some(json!({"minutes": 10})),
        )
        .await;
    assert_eq!(reply.status, 204);
    assert_eq!(
        post(&world, &secret, single(&world, 10, "A", "T", None))
            .await
            .status,
        200
    );
    assert_eq!(count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_does_not_own_the_source_refuses() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    assert_eq!(
        post(&world, &secret, single(&world, 10, "A", "T", None))
            .await
            .status,
        200
    );
    // another device (here: the server) now collects the intake
    world
        .live()
        .db
        .execute(
            "UPDATE source_owners SET owner = 'server' WHERE source = 'scrobble'",
            [],
        )
        .unwrap();
    let reply = post(&world, &secret, single(&world, 20, "A", "T2", None)).await;
    assert_lb_error(&reply, 403);
    assert!(reply.json()["error"]
        .as_str()
        .unwrap()
        .contains("another device"));
    let header = auth(&secret);
    let reply = world
        .send("GET", VALIDATE, &[("authorization", &header)], None)
        .await;
    assert_lb_error(&reply, 403);
    assert_eq!(count(&world), 1);
}

/// `(year, month)` of a Unix time (proleptic Gregorian, UTC).
fn year_month(unix: i64) -> (i64, i64) {
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

fn length_rows(world: &World) -> Vec<(String, Option<i64>, String)> {
    world
        .live()
        .db
        .read(|c| {
            c.all(
                "SELECT track_key, length_s, source FROM track_lengths ORDER BY track_key",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap()
}

fn cached(world: &World, artist: &str, title: &str) -> Option<(Option<i64>, String)> {
    let key = kapi_store::track_length::key(
        &kapi_model::normalize(artist),
        &kapi_model::normalize(title),
    );
    length_rows(world)
        .into_iter()
        .find(|row| row.0 == key)
        .map(|row| (row.1, row.2))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_sent_length_is_the_track_length_cached_as_an_estimate_not_a_known_duration() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let secret = token(&world, &["scrobble.write"]);
    let now = now_unix(&world);
    // A found MusicBrainz length and a cached miss exist before the client speaks.
    let live = world.live();
    let put = |artist: &str, title: &str, length: Option<i64>, source: &str| {
        let key = kapi_store::track_length::key(
            &kapi_model::normalize(artist),
            &kapi_model::normalize(title),
        );
        kapi_store::track_length::put(&live.db, &key, length, source, 9e9, 1.0).unwrap();
    };
    put("A", "mb", Some(300), "musicbrainz");
    put("A", "miss", None, "none");
    let body = json!({"listen_type": "import", "payload": [
        {"listened_at": now - 600, "track_metadata": {"artist_name": "A", "track_name": "ms",
            "additional_info": {"duration_ms": 215_400}}},
        {"listened_at": now - 500, "track_metadata": {"artist_name": "A", "track_name": "secs",
            "additional_info": {"duration": 180}}},
        {"listened_at": now - 400, "track_metadata": {"artist_name": "A", "track_name": "none"}},
        {"listened_at": now - 300, "track_metadata": {"artist_name": "A", "track_name": "absurd",
            "additional_info": {"duration_ms": 999_999_999_999_i64}}},
        {"listened_at": now - 200, "track_metadata": {"artist_name": "A", "track_name": "mb",
            "additional_info": {"duration_ms": 100_000}}},
        {"listened_at": now - 100, "track_metadata": {"artist_name": "A", "track_name": "miss",
            "additional_info": {"duration_ms": 120_000}}},
    ]});
    let reply = post(&world, &secret, body).await;
    assert_eq!(reply.status, 200);

    // Every listen stays an instant: the client length is never a known duration.
    let rows: Vec<(String, String, Option<i64>)> = live
        .db
        .read(|c| {
            c.all(
                "SELECT title, kind, duration_s FROM events WHERE source = 'scrobble' ORDER BY started_at",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap();
    assert_eq!(rows.len(), 6);
    assert!(
        rows.iter().all(|r| r.1 == "instant" && r.2.is_none()),
        "{rows:?}"
    );

    // The cache: client lengths recorded, nothing for none/absurd, MB kept, a miss overwritten.
    assert_eq!(
        cached(&world, "A", "ms"),
        Some((Some(215), "client".into()))
    );
    assert_eq!(
        cached(&world, "A", "secs"),
        Some((Some(180), "client".into()))
    );
    assert_eq!(cached(&world, "A", "none"), None);
    assert_eq!(cached(&world, "A", "absurd"), None);
    assert_eq!(
        cached(&world, "A", "mb"),
        Some((Some(300), "musicbrainz".into()))
    );
    assert_eq!(
        cached(&world, "A", "miss"),
        Some((Some(120), "client".into()))
    );

    // The summary counts them as estimated (the cached MB length for "mb"), none as known.
    let (year, month) = year_month(now);
    let tokens = world.tokens();
    let path = format!("/v1/summary?year={year}&month={month}&tz=UTC");
    let mut reply = world
        .send("GET", &path, &[("authorization", &tokens.read)], None)
        .await;
    for _ in 0..40 {
        if reply.status != 202 {
            break;
        }
        let id = reply.json()["job_id"].as_str().unwrap().to_owned();
        reply = world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{id}"),
                &[("authorization", &tokens.read)],
                None,
            )
            .await;
    }
    assert_eq!(reply.status, 200);
    let listen = &reply.json()["totals"]["listen"];
    assert_eq!(listen["count"], 6);
    assert_eq!(listen["estimated_count"], 4, "{listen}");
    assert_eq!(listen["duration_known_count"], 4);
    assert_eq!(listen["duration_s"], 215 + 180 + 300 + 120);
}
