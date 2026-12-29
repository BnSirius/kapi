//! Integration tests for `GET /v1/changes` (cursor change feed) and `/v1/webhooks`
//! (opt-in signed webhooks). Synthetic vaults only.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_crypto::local_identity::hmac_sha256;
use kapi_store::webhooks;
use serde_json::{json, Value};

fn make_event(id: &str, event_type: &str, source: &str, title: &str) -> kapi_model::Event {
    let val = json!({
        "id": id,
        "kind": "span",
        "type": event_type,
        "source": source,
        "device_id": "00000000-0000-4000-8000-000000000001",
        "dedup_key": format!("{source}:{id}"),
        "title": title,
        "started_at": "2026-11-01T20:00:00Z",
        "duration_s": 1800,
        "meta": {}
    });
    kapi_model::Event::from_value(&val).unwrap()
}

fn create_view_token(
    world: &World,
    admin: &str,
    name: &str,
    event_types: &[&str],
) -> (String, String) {
    let view_reply = world.send_sync(
        "POST",
        "/v1/views",
        &[("Authorization", admin)],
        Some(json!({
            "name": name,
            "event_types": event_types,
            "now_slots": [],
            "usage_kinds": [],
            "show_device_names": false
        })),
    );
    assert_eq!(view_reply.status, 201);
    let view_id = view_reply.json()["id"].as_str().unwrap().to_owned();
    let tok_reply = world.send_sync(
        "POST",
        "/v1/tokens",
        &[("Authorization", admin)],
        Some(json!({
            "name": format!("{name}-tok"),
            "scopes": ["read"],
            "view": view_id
        })),
    );
    assert_eq!(tok_reply.status, 201);
    let bearer = format!("Bearer {}", tok_reply.json()["token"].as_str().unwrap());
    (view_id, bearer)
}

impl World {
    fn send_sync(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        futures_lite_block(self.send(method, path, headers, body))
    }
}

fn futures_lite_block<F: std::future::Future>(fut: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_feed_cursor_pagination_and_view_isolation() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let owner_read = tokens.read.as_str();

    let (view_id, restricted_read) = create_view_token(&world, admin, "watch-only", &["watch"]);

    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[
            make_event("chg-w1", "watch", "trakt", "Dune"),
            make_event("chg-w2", "watch", "trakt", "Hidden Movie"),
            make_event("chg-l1", "listen", "lastfm", "Secret Track"),
        ])
        .unwrap();

    // Private and public reviews
    let r_priv = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:100",
            &[("Authorization", admin)],
            Some(json!({"title": "Private Film", "rating": 7, "body": "Gizli", "visibility": "private"})),
        )
        .await;
    assert_eq!(r_priv.status, 200);
    let r_pub = world
        .send(
            "PUT",
            "/v1/reviews/movie/tmdb:200",
            &[("Authorization", admin)],
            Some(json!({"title": "Public Film", "rating": 9, "body": "Açık", "visibility": "public"})),
        )
        .await;
    assert_eq!(r_pub.status, 200);
    let r_del = world
        .send(
            "DELETE",
            "/v1/reviews/movie/tmdb:100",
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(r_del.status, 204);

    // Owner paginates with limit=2 across all 6 changes
    let mut seen_ids = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let path = match &cursor {
            Some(c) => format!("/v1/changes?limit=2&cursor={c}"),
            None => "/v1/changes?limit=2".to_owned(),
        };
        let reply = world
            .send("GET", &path, &[("Authorization", owner_read)], None)
            .await;
        assert_eq!(reply.status, 200);
        contract.check("GET", "/v1/changes", &reply);
        let body = reply.json();
        for ch in body["changes"].as_array().unwrap() {
            seen_ids.push((
                ch["type"].as_str().unwrap().to_owned(),
                ch["id"].as_str().unwrap().to_owned(),
            ));
        }
        pages += 1;
        let next = body["next_cursor"].as_str().unwrap().to_owned();
        if !body["has_more"].as_bool().unwrap() {
            cursor = Some(next);
            break;
        }
        cursor = Some(next);
    }
    assert_eq!(pages, 3);
    assert_eq!(seen_ids.len(), 6);
    assert!(seen_ids
        .iter()
        .any(|(t, id)| t == "review.deleted" && id == "movie:tmdb:100"));

    // Polling again with last cursor yields empty page
    let tail = world
        .send(
            "GET",
            &format!("/v1/changes?cursor={}", cursor.unwrap()),
            &[("Authorization", owner_read)],
            None,
        )
        .await;
    assert_eq!(tail.status, 200);
    assert_eq!(tail.json()["changes"].as_array().unwrap().len(), 0);
    assert_eq!(tail.json()["has_more"], false);

    // Restricted view sees watch events + public review only (no listen, no private review, no delete)
    let r_reply = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(r_reply.status, 200);
    let r_body = r_reply.json();
    let r_items: Vec<(String, String)> = r_body["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["type"].as_str().unwrap().to_owned(),
                c["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        r_items,
        vec![
            ("event.created".to_owned(), "chg-w1".to_owned()),
            ("event.created".to_owned(), "chg-w2".to_owned()),
            ("review.updated".to_owned(), "movie:tmdb:200".to_owned()),
        ]
    );
    let restricted_cursor = r_body["next_cursor"].as_str().unwrap().to_owned();

    // Mutate view rules -> old cursor must return 409 CURSOR_EXPIRED
    let rule_reply = world
        .send(
            "POST",
            &format!("/v1/views/{view_id}/rules"),
            &[("Authorization", admin)],
            Some(json!({"field": "title", "value": "Hidden Movie"})),
        )
        .await;
    assert_eq!(rule_reply.status, 201);

    let expired = world
        .send(
            "GET",
            &format!("/v1/changes?cursor={restricted_cursor}"),
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(expired.status, 409);
    assert_eq!(expired.json()["code"], "CURSOR_EXPIRED");

    // Re-reading without cursor hides "Hidden Movie"
    let fresh = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(fresh.status, 200);
    let fresh_body = fresh.json();
    let fresh_ids: Vec<&str> = fresh_body["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(!fresh_ids.contains(&"chg-w2"));
    assert!(fresh_ids.contains(&"chg-w1"));

    // Auth and malformed cursor checks
    assert_eq!(
        world.send("GET", "/v1/changes", &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/changes?cursor=badcursor",
                &[("Authorization", owner_read)],
                None
            )
            .await
            .status,
        400
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_feed_enforces_full_kapi_views_hide_rules() {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();

    let (view_id, restricted_read) = create_view_token(
        &world,
        admin,
        "full-media-restricted",
        &["listen", "watch", "game"],
    );

    // Add rules targeting kapi-views field paths that Ingest::event_probe_of did not inspect:
    // meta.album -> title, subtitle -> artist, subtitle/meta.episode_title -> show/title,
    // meta.game -> game, and meta.app/meta.domain -> app/domain.
    for (field, value) in [
        ("title", "Hidden Album"),
        ("artist", "Hidden Subtitle Artist"),
        ("show", "Hidden Subtitle Show"),
        ("title", "Hidden Episode Subtitle"),
        ("game", "Hidden Meta Game"),
        ("app", "SecretApp"),
        ("domain", "secret.example"),
    ] {
        let r = world
            .send(
                "POST",
                &format!("/v1/views/{view_id}/rules"),
                &[("Authorization", admin)],
                Some(json!({"field": field, "value": value})),
            )
            .await;
        assert_eq!(r.status, 201, "rule {field}={value}");
    }

    let make = |id: &str,
                event_type: &str,
                source: &str,
                title: &str,
                subtitle: Option<&str>,
                meta: Value| {
        let mut val = json!({
            "id": id,
            "kind": "span",
            "type": event_type,
            "source": source,
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": format!("{source}:{id}"),
            "title": title,
            "started_at": "2026-11-01T20:00:00Z",
            "duration_s": 600,
            "meta": meta,
        });
        if let Some(sub) = subtitle {
            val["subtitle"] = json!(sub);
        }
        kapi_model::Event::from_value(&val).unwrap()
    };

    let live = world.app.state.live().unwrap();
    live.ingest
        .submit_events(&[
            make(
                "chg-hide-album",
                "listen",
                "lastfm",
                "Benign Track",
                Some("Benign Artist"),
                json!({"album": "Hidden Album"}),
            ),
            make(
                "chg-hide-sub-artist",
                "listen",
                "lastfm",
                "Another Track",
                Some("Hidden Subtitle Artist"),
                json!({}),
            ),
            make(
                "chg-hide-sub-show",
                "watch",
                "trakt",
                "Episode One",
                Some("Hidden Subtitle Show"),
                json!({}),
            ),
            make(
                "chg-hide-ep-title",
                "watch",
                "trakt",
                "Benign Show",
                None,
                json!({"episode_title": "Hidden Episode Subtitle"}),
            ),
            make(
                "chg-hide-meta-game",
                "game",
                "steam",
                "Generic Launcher",
                None,
                json!({"game": "Hidden Meta Game"}),
            ),
            make(
                "chg-hide-app",
                "watch",
                "ingest",
                "Window Event",
                None,
                json!({"app": "SecretApp"}),
            ),
            make(
                "chg-hide-domain",
                "watch",
                "ingest",
                "Browser Event",
                None,
                json!({"domain": "secret.example"}),
            ),
            make(
                "chg-visible-ok",
                "listen",
                "lastfm",
                "Allowed Track",
                Some("Allowed Artist"),
                json!({"album": "Allowed Album"}),
            ),
        ])
        .unwrap();

    // Verify /v1/timeline and /v1/changes agree: only `chg-visible-ok` is visible.
    let timeline = world
        .send(
            "GET",
            "/v1/timeline",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(timeline.status, 200);
    let timeline_json = timeline.json();
    let tl_ids: Vec<&str> = timeline_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(tl_ids, vec!["chg-visible-ok"]);

    let changes = world
        .send(
            "GET",
            "/v1/changes",
            &[("Authorization", restricted_read.as_str())],
            None,
        )
        .await;
    assert_eq!(changes.status, 200);
    let changes_json = changes.json();
    let ch_ids: Vec<&str> = changes_json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ch_ids, vec!["chg-visible-ok"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn webhooks_auth_one_time_secret_validation_signing_and_delete() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // 401 without auth, 403/404 with read-only token
    assert_eq!(
        world.send("GET", "/v1/webhooks", &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send("POST", "/v1/webhooks", &[], Some(json!({})))
            .await
            .status,
        401
    );
    assert_eq!(
        world
            .send("GET", "/v1/webhooks", &[("Authorization", read)], None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", read)],
                Some(json!({"name": "h", "url": "https://example.com/hook", "events": ["event.created"]})),
            )
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/webhooks/missing",
                &[("Authorization", read)],
                None
            )
            .await
            .status,
        403
    );

    // Reject public http://, userinfo, invalid event, port 0, metadata, and SSRF targets
    for bad in [
        json!({"name": "h1", "url": "http://example.com/hook", "events": ["event.created"]}),
        json!({"name": "h2", "url": "https://user:pass@example.com/hook", "events": ["event.created"]}),
        json!({"name": "h3", "url": "https://example.com/hook", "events": ["unknown.event"]}),
        json!({"name": "h4", "url": "http://127.0.0.1:9999/hook", "events": ["event.created"]}),
        json!({"name": "h5", "url": "https://169.254.169.254/hook", "events": ["event.created"]}),
        json!({"name": "h6", "url": "https://127.0.0.1/hook", "events": ["event.created"]}),
        json!({"name": "h7", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"]}),
        json!({"name": "h8", "url": "https://example.com:0/hook", "events": ["event.created"]}),
        json!({"name": "h9", "url": "https://169.254.169.254/hook", "events": ["event.created"], "allow_local": true}),
        json!({"name": "h10", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"], "allow_local": true}),
    ] {
        let r = world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", admin)],
                Some(bad),
            )
            .await;
        assert_eq!(r.status, 400);
    }

    // Valid https:// webhook: disabled by default, secret returned once
    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "primary",
                "url": "https://example.com/kapi-hook",
                "events": ["event.created", "review.updated"]
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    contract.check("POST", "/v1/webhooks", &created);
    let cbody = created.json();
    let id = cbody["id"].as_str().unwrap().to_owned();
    let secret = cbody["secret"].as_str().unwrap().to_owned();
    assert_eq!(secret.len(), 64);
    assert_eq!(cbody["enabled"], false);

    // Local http:// allowed explicitly with allow_local: true
    let local_wh = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "local",
                "url": "http://127.0.0.1:8088/hook",
                "events": ["sync.completed"],
                "allow_local": true
            })),
        )
        .await;
    assert_eq!(local_wh.status, 201);

    // GET /v1/webhooks never leaks secret or secret_hex
    let listed = world
        .send("GET", "/v1/webhooks", &[("Authorization", admin)], None)
        .await;
    assert_eq!(listed.status, 200);
    contract.check("GET", "/v1/webhooks", &listed);
    let raw_list = serde_json::to_string(&listed.json()).unwrap();
    assert!(!raw_list.contains(&secret));
    assert!(!raw_list.contains("secret_hex"));
    assert!(!raw_list.contains("\"secret\""));

    // HMAC signature verification
    let ts = 1_766_000_000_i64;
    let payload = br#"{"type":"event.created","id":"e1"}"#;
    let sig = webhooks::sign_payload(&secret, ts, payload).unwrap();
    let mut msg = format!("{ts}.").into_bytes();
    msg.extend_from_slice(payload);
    let expected = format!(
        "sha256={}",
        hex::encode(hmac_sha256(&hex::decode(&secret).unwrap(), &msg))
    );
    assert_eq!(sig, expected);

    // DELETE existing -> 204, missing -> 404
    let del = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del.status, 204);
    let del_again = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del_again.status, 404);
}
