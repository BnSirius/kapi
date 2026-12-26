//! Game scrobble / intake API (`POST /v1/games/scrobble`, `GET /v1/games/scrobble/validate`)
//! acceptance tests. Synthetic vault, manual clock, in-process app: no socket, no real service.
use crate::common;
use axum::body::Body;
use axum::http::{header, Request};
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

const SUBMIT: &str = "/v1/games/scrobble";
const VALIDATE: &str = "/v1/games/scrobble/validate";

fn create_scoped_token(world: &World, name: &str, scopes: &[&str]) -> String {
    let live = world.live();
    let token = world
        .app
        .state
        .tokens(&live)
        .create_token(name, scopes, "owner")
        .unwrap();
    token
}

fn enable(world: &World, settings: Value) {
    world
        .live()
        .db
        .transaction(|c| c.put_setting_json("source:game_scrobble", &settings))
        .unwrap();
}

fn event_count(world: &World) -> i64 {
    world
        .live()
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM events WHERE source = 'game_scrobble'",
                [],
                |r| r.get::<_, i64>(0),
            )?
            .unwrap_or(0))
        })
        .unwrap()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn post_game(world: &World, auth: &str, body: Value) -> Reply {
    world
        .send("POST", SUBMIT, &[("authorization", auth)], Some(body))
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn scope_isolation_and_explicit_token_rules() {
    let world = World::new();
    // Locked vault answers 503 on both routes.
    assert_eq!(world.send("GET", VALIDATE, &[], None).await.status, 503);
    assert_eq!(
        world
            .send("POST", SUBMIT, &[], Some(json!({"kind": "stopped"})))
            .await
            .status,
        503
    );

    world.unlock().await;
    enable(&world, json!({"enabled": true, "now_ttl_seconds": 7200}));
    let tokens = world.tokens();
    let game_tok = create_scoped_token(&world, "playnite", &["game_scrobble.write"]);
    let music_tok = create_scoped_token(&world, "music-sc", &["scrobble.write"]);

    // Narrow scope cannot be combined with any other scope (store and HTTP API).
    {
        let live = world.live();
        let store = world.app.state.tokens(&live);
        for combo in [
            vec!["game_scrobble.write", "read"],
            vec!["game_scrobble.write", "admin"],
            vec!["game_scrobble.write", "control"],
            vec!["game_scrobble.write", "scrobble.write"],
        ] {
            assert!(
                store.create_token("combo", &combo, "owner").is_err(),
                "{combo:?}"
            );
        }
    }
    let api_combo = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            Some(json!({"name": "bad-combo", "scopes": ["game_scrobble.write", "read"]})),
        )
        .await;
    assert_eq!(api_combo.status, 400);
    let api_ok = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", &tokens.admin)],
            Some(json!({"name": "api-game-tok", "scopes": ["game_scrobble.write"]})),
        )
        .await;
    assert_eq!(api_ok.status, 201);
    common::contract::Contract::load().check("POST", "/v1/tokens", &api_ok);

    // Admin, read, control, and music scrobble tokens are ALL rejected with 403.
    let music_auth = bearer(&music_tok);
    for other in [
        tokens.admin.as_str(),
        tokens.read.as_str(),
        tokens.control.as_str(),
        music_auth.as_str(),
    ] {
        let v = world
            .send("GET", VALIDATE, &[("authorization", other)], None)
            .await;
        assert_eq!(v.status, 403, "validate with {other}");
        let p = post_game(&world, other, json!({"kind": "stopped"})).await;
        assert_eq!(p.status, 403, "submit with {other}");
    }

    // Missing auth -> 401; query parameter ?token= is NEVER honored.
    assert_eq!(world.send("GET", VALIDATE, &[], None).await.status, 401);
    assert_eq!(
        world
            .send("GET", &format!("{VALIDATE}?token={game_tok}"), &[], None)
            .await
            .status,
        401
    );
    let game_bearer = bearer(&game_tok);
    let game_token_scheme = format!("Token {game_tok}");
    assert_eq!(
        world
            .send(
                "GET",
                &format!("{VALIDATE}?token={game_tok}"),
                &[("authorization", &game_bearer)],
                None,
            )
            .await
            .status,
        400
    );

    // Both `Bearer` and `Token` schemes work for the explicit `game_scrobble.write` token.
    for header in [&game_bearer, &game_token_scheme] {
        let reply = world
            .send("GET", VALIDATE, &[("authorization", header)], None)
            .await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            reply.json(),
            json!({"valid": true, "enabled": true, "source": "game_scrobble"})
        );
        common::contract::Contract::load().check("GET", VALIDATE, &reply);
    }

    // A `game_scrobble.write`-only token receives 403 on every other API endpoint.
    let h = [("authorization", game_bearer.as_str())];
    for (method, path, body) in [
        ("GET", "/v1/status", None),
        ("GET", "/v1/now", None),
        ("GET", "/v1/timeline", None),
        ("GET", "/v1/usage", None),
        ("GET", "/v1/tokens", None),
        ("GET", "/v1/rules", None),
        ("GET", "/v1/sources", None),
        ("GET", "/v1/views", None),
        ("GET", "/v1/device", None),
        ("GET", "/v1/sync/status", None),
        ("POST", "/v1/pause", Some(json!({"minutes": 5}))),
        ("POST", "/v1/resume", None),
        ("POST", "/v1/lock", None),
        (
            "POST",
            "/apis/listenbrainz/1/submit-listens",
            Some(json!({})),
        ),
    ] {
        let reply = world.send(method, path, &h, body).await;
        assert_eq!(reply.status, 403, "{method} {path}");
    }
    assert_eq!(world.send("GET", "/public/now", &h, None).await.status, 404);

    // Revoked token is rejected with 401 and failed attempts trip the 429 limiter.
    let live = world.live();
    let id = world
        .app
        .state
        .tokens(&live)
        .list_tokens()
        .unwrap()
        .into_iter()
        .find(|t| t.name == "playnite")
        .unwrap()
        .id;
    assert!(world.app.state.tokens(&live).revoke_token_id(&id).unwrap());
    for _ in 0..5 {
        let reply = world
            .send("GET", VALIDATE, &[("authorization", &game_bearer)], None)
            .await;
        assert_eq!(reply.status, 401);
    }
    let limited = world
        .send("GET", VALIDATE, &[("authorization", &game_bearer)], None)
        .await;
    assert_eq!(limited.status, 429);
    assert!(limited.header("retry-after").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_or_foreign_source_blocks_submissions_and_reports_enabled_false() {
    let world = World::new();
    world.unlock().await;
    let tok = bearer(&create_scoped_token(
        &world,
        "launcher",
        &["game_scrobble.write"],
    ));

    // Off by default.
    let v = world
        .send("GET", VALIDATE, &[("authorization", &tok)], None)
        .await;
    assert_eq!(v.status, 200);
    assert_eq!(
        v.json(),
        json!({"valid": true, "enabled": false, "source": "game_scrobble"})
    );
    let reply = post_game(
        &world,
        &tok,
        json!({"kind": "playing_now", "game": "Hades"}),
    )
    .await;
    assert_eq!(reply.status, 403);
    assert_eq!(event_count(&world), 0);

    // Enabled locally -> works.
    enable(&world, json!({"enabled": true, "now_ttl_seconds": 7200}));
    let v = world
        .send("GET", VALIDATE, &[("authorization", &tok)], None)
        .await;
    assert_eq!(v.json()["enabled"], true);
    let reply = post_game(
        &world,
        &tok,
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "2026-11-15T11:00:00Z",
            "duration_s": 600,
        }),
    )
    .await;
    assert_eq!(reply.status, 200);
    assert_eq!(event_count(&world), 1);

    // Handed to another device (`server`) -> validate says enabled:false and submit returns 403.
    world
        .live()
        .db
        .transaction(|c| {
            c.execute(
                "UPDATE source_owners SET owner = 'server' WHERE source = 'game_scrobble'",
                [],
            )
            .map(|_| ())
        })
        .unwrap();
    let v = world
        .send("GET", VALIDATE, &[("authorization", &tok)], None)
        .await;
    assert_eq!(v.status, 200);
    assert_eq!(v.json()["enabled"], false);
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({"kind": "playing_now", "game": "Hades"}),
        )
        .await
        .status,
        403
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn playing_now_stopped_null_clear_and_ttl_expiry() {
    let world = World::with(Options {
        configure: Some(Box::new(|cfg| {
            cfg.game_scrobble.now_ttl = Some(Duration::from_millis(90));
        })),
        ..Options::default()
    });
    world.unlock().await;
    enable(&world, json!({"enabled": true, "now_ttl_seconds": 7200}));
    let read = world.tokens().read;
    let tok = bearer(&create_scoped_token(
        &world,
        "wrap",
        &["game_scrobble.write"],
    ));

    // Set playing_now with platform.
    let reply = post_game(
        &world,
        &tok,
        json!({
            "kind": "playing_now",
            "game": "Hollow Knight",
            "platform": "Lutris",
            "external_id": "lutris-9",
        }),
    )
    .await;
    assert_eq!((reply.status, reply.json()), (200, json!({"status": "ok"})));
    common::contract::Contract::load().check("POST", SUBMIT, &reply);

    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.status, 200);
    common::contract::Contract::load().check("GET", "/v1/now", &now);
    assert_eq!(now.json()["game"]["name"], "Hollow Knight");
    assert_eq!(now.json()["game"]["platform"], "Lutris");
    assert_eq!(event_count(&world), 0);

    // Explicit `stopped` clears the slot immediately and cancels the timer handle.
    assert!(world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .is_some());
    let reply = post_game(&world, &tok, json!({"kind": "stopped"})).await;
    assert_eq!(reply.status, 200);
    assert!(world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .is_none());
    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.json()["game"], Value::Null);

    // `playing_now` with `game: null` also clears the slot and cancels the timer handle.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({"kind": "playing_now", "game": "Celeste"}),
        )
        .await
        .status,
        200
    );
    assert!(world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .is_some());
    assert_eq!(
        post_game(&world, &tok, json!({"kind": "playing_now", "game": null}))
            .await
            .status,
        200
    );
    assert!(world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .is_none());
    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.json()["game"], Value::Null);

    // AbortHandle timer clears `playing_now` automatically after TTL; a newer call aborts the old timer.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({"kind": "playing_now", "game": "First"}),
        )
        .await
        .status,
        200
    );
    let first_handle = world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .clone()
        .expect("first timer armed");
    tokio::time::sleep(Duration::from_millis(55)).await;
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({"kind": "playing_now", "game": "Second"}),
        )
        .await
        .status,
        200
    );
    assert!(first_handle.is_finished(), "previous timer must be aborted");
    // Past First's 90ms TTL, Second must still be alive.
    tokio::time::sleep(Duration::from_millis(55)).await;
    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.json()["game"]["name"], "Second");
    // Past Second's TTL, the slot clears and the timer handle is cleared.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.json()["game"], Value::Null);
    assert!(world
        .app
        .state
        .game_scrobble
        .presence
        .now_timer
        .lock()
        .unwrap()
        .is_none());

    // `stopped` never clears another source's (`steam`) game slot.
    world
        .live()
        .ingest
        .set_now(
            "game",
            "steam",
            Some(&json!({"name": "Steam Game", "since": "2026-11-15T12:00:00Z"})),
        )
        .unwrap();
    assert_eq!(
        post_game(&world, &tok, json!({"kind": "stopped"}))
            .await
            .status,
        200
    );
    let now = world
        .send("GET", "/v1/now", &[("authorization", &read)], None)
        .await;
    assert_eq!(now.json()["game"]["name"], "Steam Game");
}

#[tokio::test(flavor = "multi_thread")]
async fn session_import_idempotency_never_store_and_pause() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true, "now_ttl_seconds": 7200}));
    let tokens = world.tokens();
    let tok = bearer(&create_scoped_token(
        &world,
        "heroic",
        &["game_scrobble.write"],
    ));

    // Single session stored with expected shape and meta.
    let session = json!({
        "kind": "session",
        "game": "Balatro",
        "started_at": "2026-11-15T10:00:00Z",
        "duration_s": 2400,
        "platform": "Heroic",
        "external_id": "gog-123",
        "client": "kapi-game-wrap",
        "estimated": false,
    });
    assert_eq!(post_game(&world, &tok, session.clone()).await.status, 200);
    // Re-submitting the identical session is idempotent.
    assert_eq!(post_game(&world, &tok, session).await.status, 200);
    assert_eq!(event_count(&world), 1);

    // Session with explicit session_id deduplicates by session_id even if metadata updates.
    let sid_first = json!({
        "kind": "session",
        "game": "Dead Cells",
        "started_at": "2026-11-15T09:00:00Z",
        "duration_s": 1200,
        "platform": "Lutris",
        "estimated": true,
        "session_id": "playnite-sess-77",
    });
    let sid_second = json!({
        "kind": "session",
        "game": "Dead Cells",
        "started_at": "2026-11-15T09:00:00Z",
        "duration_s": 1500,
        "platform": "Lutris",
        "estimated": false,
        "session_id": "playnite-sess-77",
    });
    assert_eq!(post_game(&world, &tok, sid_first).await.status, 200);
    assert_eq!(post_game(&world, &tok, sid_second).await.status, 200);
    assert_eq!(event_count(&world), 2);

    // Batch import stores distinct sessions and ignores duplicates.
    let batch = json!({
        "kind": "import",
        "sessions": [
            {
                "game": "Slay the Spire",
                "started_at": "2026-11-14T20:00:00Z",
                "duration_s": 3600,
                "platform": "itch.io",
                "client": "playnite-plugin",
            },
            {
                "game": "Balatro",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 2400,
                "platform": "Heroic",
            },
        ],
    });
    assert_eq!(post_game(&world, &tok, batch).await.status, 200);
    assert_eq!(event_count(&world), 3);

    // Verify stored event fields via timeline API.
    let timeline = world
        .send(
            "GET",
            "/v1/timeline?type=game",
            &[("authorization", &tokens.read)],
            None,
        )
        .await;
    assert_eq!(timeline.status, 200);
    let items = timeline.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 3);
    let balatro = items.iter().find(|i| i["title"] == "Balatro").unwrap();
    assert_eq!(balatro["kind"], "span");
    assert_eq!(balatro["type"], "game");
    assert_eq!(balatro["source"], "game_scrobble");
    assert_eq!(balatro["duration_s"], 2400);
    assert_eq!(balatro["meta"]["game"], "Balatro");
    assert_eq!(balatro["meta"]["platform"], "Heroic");
    assert_eq!(balatro["meta"]["external_id"], "gog-123");
    assert_eq!(balatro["meta"]["client"], "kapi-game-wrap");
    assert_eq!(balatro["meta"]["estimated"], false);
    assert_eq!(balatro["meta"]["timing"], "exact");

    // Never-store rule drops both `playing_now` and `session` silently (still 200 ok).
    let add_rule = world
        .send(
            "POST",
            "/v1/rules",
            &[("authorization", &tokens.admin)],
            Some(json!({"field": "game", "value": "Gizli Oyun"})),
        )
        .await;
    assert_eq!(add_rule.status, 201);
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({"kind": "playing_now", "game": "gizli oyun"}),
        )
        .await
        .status,
        200
    );
    let now = world
        .send("GET", "/v1/now", &[("authorization", &tokens.read)], None)
        .await;
    assert_eq!(now.json()["game"], Value::Null);
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "GİZLİ OYUN",
                "started_at": "2026-11-15T11:30:00Z",
                "duration_s": 900,
            }),
        )
        .await
        .status,
        200
    );
    assert_eq!(event_count(&world), 3);

    // Privacy pause drops submissions silently.
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/pause",
                &[("authorization", &tokens.control)],
                Some(json!({"minutes": 10})),
            )
            .await
            .status,
        204
    );
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "Paused Game",
                "started_at": "2026-11-15T11:45:00Z",
                "duration_s": 300,
            }),
        )
        .await
        .status,
        200
    );
    assert_eq!(event_count(&world), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_bad_dates_durations_extra_fields_and_oversized_body() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let tok = bearer(&create_scoped_token(
        &world,
        "strict",
        &["game_scrobble.write"],
    ));

    // Clock in World::new() is 2026-11-15T12:30:00Z.
    let bad_bodies = [
        json!({}),
        json!({"kind": "nope"}),
        json!({"kind": "stopped", "extra": true}),
        json!({"kind": "playing_now", "game": ""}),
        json!({"kind": "playing_now", "game": "a".repeat(301)}),
        json!({"kind": "playing_now", "game": "Hades", "platform": "p".repeat(65)}),
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "2026-11-16T12:30:01Z",
            "duration_s": 60,
        }),
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "not-a-timestamp",
            "duration_s": 60,
        }),
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "2026-11-15T11:00:00Z",
            "duration_s": 0,
        }),
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "2026-11-15T11:00:00Z",
            "duration_s": 86_400 * 7 + 1,
        }),
        json!({
            "kind": "session",
            "game": "Hades",
            "started_at": "2026-11-15T11:00:00Z",
            "duration_s": 60,
            "unknown_key": 1,
        }),
        json!({"kind": "import", "sessions": []}),
    ];
    for body in bad_bodies {
        let reply = post_game(&world, &tok, body.clone()).await;
        assert_eq!(reply.status, 400, "{body}");
    }

    // Body exceeding 262_144 bytes is rejected with 413.
    let huge = vec![b' '; 262_145];
    let req = Request::builder()
        .method("POST")
        .uri(SUBMIT)
        .header(header::HOST, "127.0.0.1:8765")
        .header(header::AUTHORIZATION, &tok)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, huge.len())
        .body(Body::from(huge))
        .unwrap();
    let resp = world
        .app
        .handle(req, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 413);
    assert_eq!(event_count(&world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn historical_pause_interval_blocks_late_session_and_import() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let tokens = world.tokens();
    let tok = bearer(&create_scoped_token(
        &world,
        "late-import",
        &["game_scrobble.write"],
    ));

    // Clock starts at 2026-11-15T12:30:00Z. Pause for 10 min -> [12:30:00Z, 12:40:00Z).
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/pause",
                &[("authorization", &tokens.control)],
                Some(json!({"minutes": 10})),
            )
            .await
            .status,
        204
    );
    // Advance past the pause and explicitly resume.
    world.advance(1800);
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/resume",
                &[("authorization", &tokens.control)],
                None,
            )
            .await
            .status,
        204
    );

    // Late `session` completely inside the historical pause is blocked.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "Inside Pause",
                "started_at": "2026-11-15T12:32:00Z",
                "duration_s": 300,
            }),
        )
        .await
        .status,
        200
    );
    // Late `session` starting before and overlapping into the pause is blocked.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "Overlapping Pause",
                "started_at": "2026-11-15T12:25:00Z",
                "duration_s": 600,
            }),
        )
        .await
        .status,
        200
    );
    assert_eq!(event_count(&world), 0);

    // Late `import` batch drops overlapping item and stores non-overlapping item.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "import",
                "sessions": [
                    {
                        "game": "Batch Paused",
                        "started_at": "2026-11-15T12:35:00Z",
                        "duration_s": 600,
                    },
                    {
                        "game": "After Pause",
                        "started_at": "2026-11-15T12:40:00Z",
                        "duration_s": 300,
                    },
                ],
            }),
        )
        .await
        .status,
        200
    );
    assert_eq!(event_count(&world), 1);

    let timeline = world
        .send(
            "GET",
            "/v1/timeline?type=game",
            &[("authorization", &tokens.read)],
            None,
        )
        .await;
    let items = timeline.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "After Pause");
}

#[tokio::test(flavor = "multi_thread")]
async fn preserve_existing_meta_works_with_session_id_platform_and_batch_import() {
    let world = World::new();
    world.unlock().await;
    enable(&world, json!({"enabled": true}));
    let tokens = world.tokens();
    let tok = bearer(&create_scoped_token(
        &world,
        "meta-preserve",
        &["game_scrobble.write"],
    ));

    // Initial session with session_id sets platform, external_id, client.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "Tunic",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 600,
                "platform": "Lutris",
                "external_id": "lutris-42",
                "client": "kapi-game-wrap",
                "session_id": "sess-meta-1",
            }),
        )
        .await
        .status,
        200
    );
    // Update with same session_id omitting platform, external_id, client preserves all three.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "session",
                "game": "Tunic",
                "started_at": "2026-11-15T10:00:00Z",
                "duration_s": 1200,
                "session_id": "sess-meta-1",
            }),
        )
        .await
        .status,
        200
    );

    // Same-batch import merges non-null meta from earlier item with the same dedup_key.
    assert_eq!(
        post_game(
            &world,
            &tok,
            json!({
                "kind": "import",
                "sessions": [
                    {
                        "game": "Outer Wilds",
                        "started_at": "2026-11-14T21:00:00Z",
                        "duration_s": 300,
                        "platform": "Heroic",
                        "external_id": "gog-77",
                        "client": "playnite",
                        "session_id": "sess-batch-1",
                    },
                    {
                        "game": "Outer Wilds",
                        "started_at": "2026-11-14T21:00:00Z",
                        "duration_s": 900,
                        "session_id": "sess-batch-1",
                    },
                    // Also combines DB-stored meta (platform, client) with batch-updated external_id.
                    {
                        "game": "Tunic",
                        "started_at": "2026-11-15T10:00:00Z",
                        "duration_s": 1300,
                        "external_id": "lutris-42-updated",
                        "session_id": "sess-meta-1",
                    },
                    {
                        "game": "Tunic",
                        "started_at": "2026-11-15T10:00:00Z",
                        "duration_s": 1500,
                        "session_id": "sess-meta-1",
                    },
                ],
            }),
        )
        .await
        .status,
        200
    );
    assert_eq!(event_count(&world), 2);

    let timeline = world
        .send(
            "GET",
            "/v1/timeline?type=game",
            &[("authorization", &tokens.read)],
            None,
        )
        .await;
    assert_eq!(timeline.status, 200);
    let items = timeline.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 2);

    let tunic = items.iter().find(|i| i["title"] == "Tunic").unwrap();
    assert_eq!(tunic["duration_s"], 1500);
    assert_eq!(tunic["meta"]["platform"], "Lutris");
    assert_eq!(tunic["meta"]["external_id"], "lutris-42-updated");
    assert_eq!(tunic["meta"]["client"], "kapi-game-wrap");

    let ow = items.iter().find(|i| i["title"] == "Outer Wilds").unwrap();
    assert_eq!(ow["duration_s"], 900);
    assert_eq!(ow["meta"]["platform"], "Heroic");
    assert_eq!(ow["meta"]["external_id"], "gog-77");
    assert_eq!(ow["meta"]["client"], "playnite");
}
