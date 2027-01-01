//! Integration tests for `GET /v1/changes` (cursor change feed and view isolation).
//! Synthetic vaults only.
use crate::common;
use crate::webhook_helpers::{create_view_token, make_event};
use common::contract::{load, Contract};
use common::*;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn changes_feed_cursor_pagination_and_view_isolation() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let owner_read = tokens.read.as_str();

    let (view_id, restricted_read) =
        create_view_token(&world, admin, "watch-only", &["watch"]).await;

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
    )
    .await;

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
