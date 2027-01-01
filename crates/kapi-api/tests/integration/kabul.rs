//! `spec/security/KABUL.md` R4 items not already covered by `api.rs` / `stream.rs`:
//! F03 (startup device unlock), F05 (HTTP half), media reads, panel asset hashes, streamed
//! body bounds and the runner/summary seams with fakes.
use crate::common;
use common::*;
use kapi_api::runner::{
    BoxFuture, SourceFail, SourceHost, SummaryBackend, SummaryFail, SummaryParams,
};
use kapi_model::Event;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

#[tokio::test(flavor = "multi_thread")]
async fn f03_startup_device_unlock_never_overrides_a_later_user_decision() {
    // A keyring that unlocks only on the 3rd attempt, like a login-time keyring.
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&attempts);
    let password_vault = Arc::new(Mutex::new(None::<Arc<kapi_store::Vault>>));
    let slot = Arc::clone(&password_vault);
    let build = |retry_delay_ms: u64| {
        let (counter, slot) = (Arc::clone(&counter), Arc::clone(&slot));
        World::with(Options {
            configure: Some(Box::new(move |config| {
                config.device.unlock_delay = Duration::from_millis(retry_delay_ms);
                config.device.unlock_retries = 5;
                config.device.unlock = Some(Arc::new(move |vault| {
                    *slot.lock().unwrap() = None;
                    if counter.fetch_add(1, Ordering::SeqCst) < 2 {
                        return Err(kapi_store::Error::Unlock);
                    }
                    vault.unlock(PASSWORD)
                }));
            })),
            ..Options::default()
        })
    };
    // 1. retries succeed in the background
    let world = build(40);
    world.app.state.startup(true).await;
    for _ in 0..100 {
        if !world.app.state.locked() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(!world.app.state.locked(), "unlocked by the third attempt");
    assert!(attempts.load(Ordering::SeqCst) >= 3);
    world.app.state.shutdown().await;
    // 2. a user's lock revokes the authority: no retry may reopen the vault
    attempts.store(0, Ordering::SeqCst);
    let world = build(150);
    world.app.state.startup(true).await; // first attempt fails (counter 0 → error)
    assert!(world.app.state.locked());
    {
        let lc = world.app.state.lifecycle().await;
        lc.lock(true).await; // explicit user decision
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        world.app.state.locked(),
        "a retry after a manual lock must not unlock"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "the pending retries stopped trying"
    );
    world.app.state.shutdown().await;
    // 3. unlocking with the password also revokes it, and shutdown cancels pending retries
    attempts.store(0, Ordering::SeqCst);
    let world = build(100);
    world.app.state.startup(true).await;
    world.unlock().await;
    world
        .send(
            "POST",
            "/v1/lock",
            &[("Authorization", &world.tokens().control)],
            None,
        )
        .await;
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(
        world.app.state.locked(),
        "password unlock revoked the startup authority"
    );
    world.app.state.shutdown().await;
    assert!(
        !world.runtime.path().join("kapi/server-8765.key").exists(),
        "identity file removed at shutdown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn f05_http_half_public_timeline_admission_and_budget_exhaustion() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    let owner = auth(&t.admin);
    let open = json!({"name":"Public","event_types":["listen","watch"],"now_slots":["listening"],"usage_kinds":["app"],"enabled":true});
    assert_eq!(
        world
            .send("PUT", "/v1/views/public", &owner, Some(open))
            .await
            .status,
        200
    );
    // token bucket: burst 4 then 429 + Retry-After 1; never queued
    let mut statuses = Vec::new();
    for _ in 0..8 {
        statuses.push(world.send("GET", "/public/timeline", &[], None).await);
    }
    let ok = statuses.iter().filter(|r| r.status == 200).count();
    let limited: Vec<&Reply> = statuses.iter().filter(|r| r.status == 429).collect();
    assert!(
        (4..=5).contains(&ok) && ok + limited.len() == 8,
        "burst 4 (+ at most one refill): {ok} ok"
    );
    assert!(limited
        .iter()
        .all(|r| r.header("retry-after").as_deref() == Some("1")));
    // a disabled public view keeps its 404 even when the bucket is empty
    let closed = json!({"name":"Public","event_types":["listen"],"now_slots":["listening"],"usage_kinds":[],"enabled":false});
    assert_eq!(
        world
            .send("PUT", "/v1/views/public", &owner, Some(closed))
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .send("GET", "/public/timeline", &[], None)
            .await
            .status,
        404
    );
    // budget exhaustion: 4097 hidden candidates, nothing visible → 422 fixed text, no partial page
    let live = world.live();
    let hidden: Vec<Event> = (0..4097u32)
        .map(|n| Event::from_value(&json!({
            "id": format!("b-{n:06}"), "kind": "span", "type": "listen", "source": "lastfm", "device_id": DEVICE,
            "dedup_key": format!("lastfm:b-{n}"), "title": format!("t{n}"), "subtitle": "Gizli Grup",
            "started_at": AT, "duration_s": 1, "meta": {"artist": "Gizli Grup"},
        })).unwrap())
        .collect();
    live.ingest.submit_events(&hidden).unwrap();
    let views = world.app.state.views(&live);
    let view = views.create("dar", &["listen"], &[], &[], false).unwrap();
    views.rule(&view.id, "artist", "Gizli Grup", false).unwrap();
    let narrow = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&live)
            .create_token("dar", &["read"], &view.id)
            .unwrap()
    );
    let reply = world
        .send("GET", "/v1/timeline?limit=500", &auth(&narrow), None)
        .await;
    assert_eq!(
        (reply.status, reply.json()),
        (
            422,
            json!({"detail": "Sorgu bütçesi aşıldı; tarih aralığını daralt.", "code": "VALIDATION"})
        )
    );
    // the owner's page is unaffected and capped at 500
    let page = world
        .send("GET", "/v1/timeline?limit=500", &owner, None)
        .await
        .json();
    assert_eq!(page["items"].as_array().unwrap().len(), 500);
    assert_eq!(
        world
            .send("GET", "/v1/timeline?limit=501", &owner, None)
            .await
            .status,
        400
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn streamed_bodies_are_bounded_without_a_content_length() {
    let world = World::new();
    world.unlock().await;
    let request = |size: usize, path: &str| {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(vec![b' '; size]))
            .unwrap()
    };
    let over = world
        .app
        .handle(request(4097, "/v1/unlock"), None)
        .await
        .unwrap();
    assert_eq!(over.status().as_u16(), 413, "counted while streaming");
    let bad_length = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/unlock")
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .header("content-length", "abc")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        world
            .app
            .handle(bad_length, None)
            .await
            .unwrap()
            .status()
            .as_u16(),
        400
    );
    let negative = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/unlock")
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .header("content-length", "-1")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        world
            .app
            .handle(negative, None)
            .await
            .unwrap()
            .status()
            .as_u16(),
        400
    );
    let big_claim = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/sources/x/claim")
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .header("content-length", "2000001")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        world
            .app
            .handle(big_claim, None)
            .await
            .unwrap()
            .status()
            .as_u16(),
        413,
        "locked 503 comes first"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn panel_assets_are_byte_identical_to_the_recorded_hashes() {
    let world = World::new();
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("spec/openapi/panel-assets.json")).unwrap(),
    )
    .unwrap();
    let files = manifest["files"].as_array().unwrap();
    assert_eq!(files.len(), 57);
    let mut listed: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        kapi_api::panel::embedded_names(),
        "manifest and embedded table list the same files"
    );
    for entry in files {
        let url = entry["url"].as_str().unwrap();
        let reply = world.send("GET", url, &[], None).await;
        assert_eq!(reply.status, 200, "{url}");
        assert_eq!(
            hex::encode(Sha256::digest(&reply.body)),
            entry["sha256"].as_str().unwrap(),
            "{url}"
        );
        assert_eq!(
            reply.body.len() as u64,
            entry["size"].as_u64().unwrap(),
            "{url}"
        );
        assert_eq!(
            reply.header("content-type").as_deref(),
            entry["content_type"].as_str(),
            "{url}"
        );
        assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
        assert!(
            reply.header("content-security-policy").is_some()
                && reply.header("x-frame-options").as_deref() == Some("DENY")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn media_reads_come_only_from_the_cache_and_obey_the_event_policy() {
    let world = World::new();
    world.unlock().await;
    let t = world.tokens();
    world.seed();
    let live = world.live();
    // the media target of a Last.fm listen event: album cover by artist/album
    let event = kapi_store::queries::event_by_id(&live.db, "event-000001")
        .unwrap()
        .unwrap();
    let target = kapi_api::media_routes::target_for(&event).expect("listen target");
    assert_eq!(
        (target.provider, target.kind.as_str()),
        ("musicbrainz", "album_cover")
    );
    assert_eq!(
        (
            target.artist.as_str(),
            target.album.as_str(),
            target.title.as_str()
        ),
        ("örnek grup", "örnek albüm", "")
    );
    assert_eq!(target.key().len(), 64);
    let jpeg = b"\xff\xd8\xff\xe0fake-jpeg-bytes".to_vec();
    kapi_store::media::put(
        &live.db,
        &target.key(),
        &json!({"status": "ready", "provider": "musicbrainz", "kind": "album_cover"}),
        Some((&jpeg, 2, 3)),
        0.0,
        kapi_model::Utc::MIN,
    )
    .unwrap();
    let read = auth(&t.read);
    let meta = world
        .send("GET", "/v1/media/events/event-000001", &read, None)
        .await;
    assert_eq!(meta.status, 200);
    assert_eq!(
        meta.json()["image"],
        json!({"url": "/v1/media/events/event-000001/image", "content_type": "image/jpeg", "width": 2, "height": 3})
    );
    let image = world
        .send("GET", "/v1/media/events/event-000001/image", &read, None)
        .await;
    assert_eq!((image.status, image.body.to_vec()), (200, jpeg));
    assert_eq!(image.header("content-type").as_deref(), Some("image/jpeg"));
    assert_eq!(
        image.header("content-security-policy").as_deref(),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        image.header("content-disposition").as_deref(),
        Some("inline; filename=\"cover.jpg\"")
    );
    assert_eq!(
        image.header("cross-origin-resource-policy").as_deref(),
        Some("same-origin")
    );
    // a restricted view that hides the artist gets 404, not the image
    let hidden = Event::from_value(&event_payload(70, "x", "Gizli Grup", "listen")).unwrap();
    live.ingest.submit_events(&[hidden]).unwrap();
    let hidden_target = kapi_api::media_routes::target_for(
        &kapi_store::queries::event_by_id(&live.db, "live-000070")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    kapi_store::media::put(
        &live.db,
        &hidden_target.key(),
        &json!({"status": "ready"}),
        Some((b"\xff\xd8x", 1, 1)),
        0.0,
        kapi_model::Utc::MIN,
    )
    .unwrap();
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/media/events/live-000070",
                &auth(&t.private),
                None
            )
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("GET", "/v1/media/events/live-000070", &read, None)
            .await
            .status,
        200
    );
    // unsupported events, overlong ids and the public view
    assert_eq!(
        world
            .send("GET", "/v1/media/events/event-000003", &read, None)
            .await
            .status,
        404,
        "trakt watch without ids"
    );
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/media/events/{}", "x".repeat(201)),
                &read,
                None
            )
            .await
            .status,
        404
    );
    assert_eq!(
        world
            .send("GET", "/public/media/events/event-000001", &[], None)
            .await
            .status,
        404,
        "public closed"
    );
    // image reads are rate limited process-wide (burst 32, 4 concurrent): 429 + Retry-After
    let mut limited = 0;
    for _ in 0..40 {
        if world
            .send("GET", "/v1/media/events/event-000001/image", &read, None)
            .await
            .status
            == 429
        {
            limited += 1;
        }
    }
    assert!(limited >= 1, "the media read bucket eventually answers 429");
}

struct FakeRunner {
    calls: Mutex<Vec<String>>,
}

impl SourceHost for FakeRunner {
    fn available(&self) -> Vec<String> {
        vec!["lastfm".into(), "trakt".into()]
    }
    fn status(&self) -> Value {
        json!({"lastfm": {"name": "lastfm", "enabled": true, "state": "ok", "last_sync": null, "reason": null, "watchers": {}},
               "trakt": {"name": "trakt", "enabled": false, "state": "off", "last_sync": null, "reason": null, "watchers": {}}})
    }
    fn settings(&self, name: &str) -> Value {
        json!({"enabled": true, "username": name, "api_key": "SECRET", "api_key_set": true, "client_secret": "S2", "poll_seconds": 30, "nested": {"token": "T", "token_set": true}})
    }
    fn ownership(&self, _: &str) -> Option<Value> {
        Some(
            json!({"owner": null, "generation": 0, "owner_label": "Bu cihazda toplanıyor", "local": true}),
        )
    }
    fn set_settings(&self, name: &str, settings: &Value) -> Result<(), SourceFail> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("set {name} {settings}"));
        if settings.get("bad").is_some() {
            Err(SourceFail::Invalid)
        } else if settings.get("no_username").is_some() {
            Err(SourceFail::Field {
                detail: "Last.fm kullanıcı adı gerekli",
                reason: "lastfm_username_required",
            })
        } else {
            Ok(())
        }
    }
    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.calls.lock().unwrap().push(format!("reload {name}")) })
    }
    fn purge(&self, _: &str) -> usize {
        7
    }
    fn test_connection<'a>(
        &'a self,
        _name: &'a str,
        candidate: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            match candidate.get("mode").and_then(Value::as_str) {
                Some("timeout") => Err(SourceFail::Timeout),
                Some("bad") => Err(SourceFail::Invalid),
                _ => Ok(json!({"ok": true, "reason": null})),
            }
        }))
    }
    fn source_auth<'a>(
        &'a self,
        _: &'a str,
        action: &'a str,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            match action {
                "start" => Err(SourceFail::Suspended),
                "disconnect" => Err(SourceFail::Reason("something_else".into())),
                _ => Ok(json!({"state": "none", "reason": null})),
            }
        }))
    }
    fn transfer<'a>(
        &'a self,
        _: &'a str,
        action: &'a str,
        value: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            if value == json!("conflict") {
                Err(SourceFail::Conflict)
            } else {
                Ok(json!({"action": action}))
            }
        }))
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn source_endpoints_with_a_runner_never_return_secrets_and_map_failures() {
    let runner = Arc::new(FakeRunner {
        calls: Mutex::new(Vec::new()),
    });
    let shared = Arc::clone(&runner);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.runner_factory = Some(Arc::new(move |_, _, _| {
                Arc::clone(&shared) as Arc<dyn SourceHost>
            }));
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let admin = auth(&t.admin);
    let list = world.send("GET", "/v1/sources", &admin, None).await.json();
    assert_eq!(list[0]["name"], "lastfm");
    assert_eq!(list[0]["enabled"], true);
    assert_eq!(list[0]["ownership"]["local"], true);
    let detail = world.send("GET", "/v1/sources/lastfm", &admin, None).await;
    let text = String::from_utf8_lossy(&detail.body).into_owned();
    assert!(
        !text.contains("SECRET") && !text.contains("\"S2\"") && !text.contains("\"T\""),
        "secrets filtered: {text}"
    );
    let settings = detail.json()["settings"].clone();
    assert_eq!(settings["api_key_set"], true);
    assert_eq!(settings["nested"], json!({"token_set": true}));
    // ownership is shown to owner-view admins only
    let restricted = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&world.live())
            .create_token("ra", &["admin"], &t.private_view)
            .unwrap()
    );
    assert!(world
        .send("GET", "/v1/sources/lastfm", &auth(&restricted), None)
        .await
        .json()
        .get("ownership")
        .is_none());
    assert_eq!(
        world
            .send("GET", "/v1/sources/nope", &admin, None)
            .await
            .status,
        404
    );
    let put = world
        .send(
            "PUT",
            "/v1/sources/lastfm",
            &admin,
            Some(json!({"poll_seconds": 60})),
        )
        .await;
    assert_eq!(put.status, 200);
    assert!(runner
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|c| c == "reload lastfm"));
    assert_eq!(
        world
            .send("PUT", "/v1/sources/lastfm", &admin, Some(json!({"bad": 1})))
            .await
            .status,
        400
    );
    let refused = world
        .send(
            "PUT",
            "/v1/sources/lastfm",
            &admin,
            Some(json!({"enabled": true, "no_username": 1})),
        )
        .await;
    assert_eq!(refused.status, 400);
    let body: Value = serde_json::from_slice(&refused.body).unwrap();
    assert_eq!(body["code"], "FIELD_INVALID");
    assert_eq!(body["reason"], "lastfm_username_required");
    assert_eq!(body["detail"], "Last.fm kullanıcı adı gerekli");
    // A refusal without a known reason keeps the plain body (no `reason` field).
    let plain = world
        .send("PUT", "/v1/sources/lastfm", &admin, Some(json!({"bad": 1})))
        .await;
    let plain: Value = serde_json::from_slice(&plain.body).unwrap();
    assert_eq!(plain["code"], "FIELD_INVALID");
    assert!(plain.get("reason").is_none());
    assert_eq!(
        world
            .send("DELETE", "/v1/sources/lastfm/data", &admin, None)
            .await
            .json(),
        json!({"deleted": 7})
    );
    // connection test: 504 on timeout, 400 on invalid, 429 within 3 s for the same source
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/test",
                &admin,
                Some(json!({"mode": "timeout"}))
            )
            .await
            .status,
        504
    );
    let again = world
        .send("POST", "/v1/sources/lastfm/test", &admin, None)
        .await;
    assert_eq!(
        (again.status, again.header("retry-after").as_deref()),
        (429, Some("3"))
    );
    world.advance(4);
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/test",
                &admin,
                Some(json!({"mode": "bad"}))
            )
            .await
            .status,
        400
    );
    world.advance(4);
    assert_eq!(
        world
            .send("POST", "/v1/sources/lastfm/test", &admin, None)
            .await
            .json(),
        json!({"ok": true, "reason": null})
    );
    // trakt auth: suspended → 409 with the one Turkish body; unknown reason → trakt_unavailable
    let start = world
        .send("POST", "/v1/sources/trakt/auth", &admin, None)
        .await;
    assert_eq!(
        (start.status, start.json()),
        (
            409,
            json!({"detail": "Toplama duraklatıldı", "code": "SOURCE_SUSPENDED"})
        )
    );
    let gone = world
        .send("DELETE", "/v1/sources/trakt/auth", &admin, None)
        .await;
    assert_eq!(
        (gone.status, gone.json()),
        (
            400,
            json!({"detail": "trakt_unavailable", "code": "TRAKT_UNAVAILABLE"})
        )
    );
    assert_eq!(
        world
            .send("GET", "/v1/sources/trakt/auth", &admin, None)
            .await
            .json(),
        json!({"state": "none", "reason": null})
    );
    // release/claim: owner-bound admin; conflict → 409
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/release",
                &admin,
                Some(json!({"target": "server"}))
            )
            .await
            .json(),
        json!({"action": "release"})
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/release",
                &admin,
                Some(json!({"target": "conflict"}))
            )
            .await
            .status,
        409
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/claim",
                &admin,
                // P.3: the body is a complete hand-off record (the stub runner accepts it).
                Some(json!({
                    "version": 1, "source": "lastfm", "issuer": "a", "target": "b",
                    "generation": 1, "cursor": {}
                }))
            )
            .await
            .json(),
        json!({"action": "claim"})
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/sources/lastfm/claim",
                &auth(&restricted),
                Some(json!({}))
            )
            .await
            .status,
        403
    );
    let status = world
        .send("GET", "/v1/status", &auth(&t.read), None)
        .await
        .json();
    assert_eq!(status["sources"]["lastfm"]["state"], "ok");
}

struct FakeSummaries {
    advances: AtomicUsize,
    discarded: Mutex<Vec<String>>,
}

impl SummaryBackend for FakeSummaries {
    fn start(
        &self,
        principal: &str,
        _: &kapi_store::views::View,
        params: &SummaryParams,
    ) -> Result<String, SummaryFail> {
        if params.year == 2000 {
            Err(SummaryFail::Busy)
        } else {
            Ok(format!("{principal}:job"))
        }
    }
    fn get(
        &self,
        id: &str,
        principal: &str,
        _: &kapi_store::views::View,
    ) -> Result<(), SummaryFail> {
        if !id.starts_with(principal) {
            return Err(SummaryFail::Missing);
        }
        if id.ends_with("stale") {
            return Err(SummaryFail::Stale);
        }
        Ok(())
    }
    fn advance(&self, _: &str) -> Result<Option<String>, SummaryFail> {
        Ok((self.advances.fetch_add(1, Ordering::SeqCst) >= 1)
            .then(|| "{\"totals\":{}}".to_owned()))
    }
    fn discard(&self, id: &str) {
        self.discarded.lock().unwrap().push(id.to_owned());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn summary_flow_200_202_409_429_cancel_and_the_policy_barrier() {
    let backend = Arc::new(FakeSummaries {
        advances: AtomicUsize::new(0),
        discarded: Mutex::new(Vec::new()),
    });
    let shared = Arc::clone(&backend);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.summary.backend = Some(shared as Arc<dyn SummaryBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let read = auth(&t.read);
    let pending = world
        .send("GET", "/v1/summary?year=2026&month=11", &read, None)
        .await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    assert_eq!(pending.json()["status"], "pending");
    let done = world
        .send("GET", &format!("/v1/summary/jobs/{job}"), &read, None)
        .await;
    assert_eq!((done.status, done.json()), (200, json!({"totals": {}})));
    // another principal cannot see the job
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{job}"),
                &auth(&t.private),
                None
            )
            .await
            .status,
        404
    );
    let principal = world
        .app
        .state
        .tokens(&world.live())
        .list_tokens()
        .unwrap()
        .into_iter()
        .find(|x| x.name == "golden-read")
        .unwrap()
        .id;
    assert_eq!(
        world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{principal}:stale"),
                &read,
                None
            )
            .await
            .status,
        409
    );
    let busy = world
        .send("GET", "/v1/summary?year=2000", &read, None)
        .await;
    assert_eq!(
        (busy.status, busy.header("retry-after").as_deref()),
        (429, Some("1"))
    );
    for bad in [
        "year=1969",
        "year=2026&month=0",
        "year=2026&month=13",
        "year=2026&limit=21",
        "year=2026&limit=0",
        "year=2026&device_id=%00",
    ] {
        assert_eq!(
            world
                .send("GET", &format!("/v1/summary?{bad}"), &read, None)
                .await
                .status,
            400,
            "{bad}"
        );
    }
    // cancel: 204, discards the job, and waits for in-flight writes first
    let sends = world.app.state.policy_sends.clone();
    let held = sends.begin();
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        drop(held);
    });
    let started = std::time::Instant::now();
    let cancelled = world
        .send("DELETE", &format!("/v1/summary/jobs/{job}"), &read, None)
        .await;
    assert_eq!(cancelled.status, 204);
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "cancel is ACKed after the in-flight write"
    );
    release.await.unwrap();
    assert_eq!(backend.discarded.lock().unwrap().as_slice(), [job.as_str()]);
    // the response itself passes the policy gate: a token revoked during the work yields 401, not a result
    let id = world
        .app
        .state
        .tokens(&world.live())
        .list_tokens()
        .unwrap()
        .into_iter()
        .find(|x| x.name == "golden-read")
        .unwrap()
        .id;
    world
        .app
        .state
        .tokens(&world.live())
        .revoke_token_id(&id)
        .unwrap();
    assert_eq!(
        world
            .send("GET", "/v1/summary?year=2026", &read, None)
            .await
            .status,
        401
    );
}

#[derive(Default)]
struct FakeMedia {
    limited: std::sync::atomic::AtomicBool,
    /// While set, the (lock-free) fetch phase blocks like a slow network.
    hold: std::sync::atomic::AtomicBool,
    inside: AtomicUsize,
    committed: AtomicUsize,
    igdb_token_cleared: AtomicUsize,
}

impl FakeMedia {
    async fn wait_network(&self) {
        self.inside.fetch_add(1, Ordering::SeqCst);
        while self.hold.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl kapi_api::runner::MediaBackend for FakeMedia {
    fn clear_igdb_token(&self) {
        self.igdb_token_cleared.fetch_add(1, Ordering::SeqCst);
    }
    fn plan_test(
        &self,
        _: &kapi_store::Database,
    ) -> Result<kapi_api::runner::MediaTestTask, kapi_api::runner::MediaFail> {
        Ok(kapi_api::runner::MediaTestTask::new(()))
    }
    fn fetch_test(
        &self,
        _: kapi_api::runner::MediaTestTask,
    ) -> kapi_api::runner::BoxFuture<'_, Result<Value, kapi_api::runner::MediaFail>> {
        Box::pin(async move {
            self.wait_network().await;
            Ok(json!({"ok": true}))
        })
    }
    fn plan_igdb_test(
        &self,
        _: &kapi_store::Database,
    ) -> Result<kapi_api::runner::MediaTestTask, kapi_api::runner::MediaFail> {
        Ok(kapi_api::runner::MediaTestTask::new(()))
    }
    fn fetch_igdb_test(
        &self,
        _: kapi_api::runner::MediaTestTask,
    ) -> kapi_api::runner::BoxFuture<'_, Result<Value, kapi_api::runner::MediaFail>> {
        Box::pin(async move {
            self.wait_network().await;
            Ok(json!({"ok": true}))
        })
    }
    fn plan_enrich(
        &self,
        _: &kapi_store::Database,
        key: &str,
        target: &Value,
    ) -> Result<kapi_api::runner::MediaPlan, kapi_api::runner::MediaFail> {
        if self.limited.load(Ordering::SeqCst) {
            return Err(kapi_api::runner::MediaFail::RateLimited);
        }
        Ok(kapi_api::runner::MediaPlan::Fetch(
            kapi_api::runner::MediaTask::new((key.len(), target["provider"].clone())),
        ))
    }
    fn fetch_enrich(
        &self,
        task: kapi_api::runner::MediaTask,
    ) -> kapi_api::runner::BoxFuture<
        '_,
        Result<kapi_api::runner::MediaFetched, kapi_api::runner::MediaFail>,
    > {
        Box::pin(async move {
            self.wait_network().await;
            let payload: (usize, Value) = task.downcast()?;
            Ok(kapi_api::runner::MediaFetched::new(payload))
        })
    }
    fn commit_enrich(
        &self,
        _: &kapi_store::Database,
        fetched: kapi_api::runner::MediaFetched,
        _: kapi_model::Utc,
    ) -> Result<Value, kapi_api::runner::MediaFail> {
        let (len, provider): (usize, Value) = fetched.downcast()?;
        self.committed.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"status": "ready", "provider": provider, "key_len": len}))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn media_jobs_need_owner_admin_config_token_and_an_unpaused_collector() {
    let media = Arc::new(FakeMedia::default());
    let shared = Arc::clone(&media);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn kapi_api::runner::MediaBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    world.seed();
    let admin = auth(&t.admin);
    // bodies are `{}` only; reads cannot run jobs; restricted-view admins read 404
    assert_eq!(
        world
            .send("POST", "/v1/media/tmdb/test", &admin, Some(json!({"x": 1})))
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/media/tmdb/test",
                &auth(&t.read),
                Some(json!({}))
            )
            .await
            .status,
        403
    );
    // no token → 409; with a token → the backend's answer
    assert_eq!(
        world
            .send("POST", "/v1/media/tmdb/test", &admin, Some(json!({})))
            .await
            .status,
        409
    );
    let config = json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": "", "tmdb_token": "abcdefghijklmnop_1234"});
    assert_eq!(
        world
            .send("PUT", "/v1/media/config", &admin, Some(config))
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .send("POST", "/v1/media/tmdb/test", &admin, Some(json!({})))
            .await
            .json(),
        json!({"ok": true})
    );
    let enrich = |id: &str| format!("/v1/media/events/{id}/enrich");
    let done = world
        .send("POST", &enrich("event-000001"), &admin, Some(json!({})))
        .await;
    assert_eq!(
        (done.status, done.json()["status"].clone()),
        (200, json!("ready"))
    );
    // the process-wide job bucket (burst 4, 1/s) is spent: wait for a refill before going on
    tokio::time::sleep(Duration::from_millis(4200)).await;
    assert_eq!(
        world
            .send("POST", &enrich("event-000003"), &admin, Some(json!({})))
            .await
            .status,
        404,
        "unsupported content"
    );
    assert_eq!(
        world
            .send("POST", &enrich("missing"), &admin, Some(json!({})))
            .await
            .status,
        404
    );
    // paused collector → 409; backend rate limit → 429 without Retry-After (only admission sets it)
    assert_eq!(
        world
            .send("POST", "/v1/pause", &admin, Some(json!({"minutes": 5})))
            .await
            .status,
        204
    );
    assert_eq!(
        world
            .send("POST", &enrich("event-000001"), &admin, Some(json!({})))
            .await
            .status,
        409
    );
    assert_eq!(
        world.send("POST", "/v1/resume", &admin, None).await.status,
        204
    );
    media.limited.store(true, Ordering::SeqCst);
    let limited = world
        .send("POST", &enrich("event-000001"), &admin, Some(json!({})))
        .await;
    assert_eq!((limited.status, limited.header("retry-after")), (429, None));
    // admission: one job at a time, burst 4 per second process-wide
    media.limited.store(false, Ordering::SeqCst);
    let mut busy = 0;
    for _ in 0..8 {
        if world
            .send("POST", "/v1/media/tmdb/test", &admin, Some(json!({})))
            .await
            .status
            == 429
        {
            busy += 1;
        }
    }
    assert!(busy >= 1, "the media job bucket (burst 4, 1/s) answers 429");
}

#[tokio::test(flavor = "multi_thread")]
async fn igdb_config_test_and_delete_credentials_endpoints() {
    let media = Arc::new(FakeMedia::default());
    let shared = Arc::clone(&media);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn kapi_api::runner::MediaBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let admin = auth(&t.admin);

    // Enabling IGDB without credentials fails with 400
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/media/config",
                &admin,
                Some(json!({"tmdb_enabled": false, "music_enabled": false, "igdb_enabled": true, "user_agent": ""}))
            )
            .await
            .status,
        400
    );
    // Test without credentials fails with 409
    assert_eq!(
        world
            .send("POST", "/v1/media/igdb/test", &admin, Some(json!({})))
            .await
            .status,
        409
    );
    // Test with unexpected field fails with 400
    assert_eq!(
        world
            .send("POST", "/v1/media/igdb/test", &admin, Some(json!({"x": 1})))
            .await
            .status,
        400
    );
    // Save IGDB credentials + enable: secrets never echoed
    let saved = world
        .send(
            "PUT",
            "/v1/media/config",
            &admin,
            Some(json!({
                "tmdb_enabled": false,
                "music_enabled": false,
                "user_agent": "",
                "igdb_enabled": true,
                "igdb_client_id": "synthetic_igdb_id",
                "igdb_client_secret": "synthetic_igdb_secret",
            })),
        )
        .await;
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json()["igdb_enabled"], true);
    assert_eq!(saved.json()["igdb_configured"], true);
    let raw = String::from_utf8_lossy(&saved.body);
    assert!(!raw.contains("synthetic_igdb_id"));
    assert!(!raw.contains("synthetic_igdb_secret"));

    // Test with credentials succeeds
    let tested = world
        .send("POST", "/v1/media/igdb/test", &admin, Some(json!({})))
        .await;
    assert_eq!(tested.status, 200);
    assert_eq!(tested.json(), json!({"ok": true}));

    // Delete credentials disables IGDB and clears secrets
    assert_eq!(
        world
            .send("DELETE", "/v1/media/igdb/credentials", &admin, None)
            .await
            .status,
        204
    );
    let after = world
        .send("GET", "/v1/media/config", &admin, None)
        .await
        .json();
    assert_eq!(after["igdb_enabled"], false);
    assert_eq!(after["igdb_configured"], false);
    assert_eq!(
        world
            .send("POST", "/v1/media/igdb/test", &admin, Some(json!({})))
            .await
            .status,
        409
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn media_auth_gates_run_before_body_validation_and_igdb_token_clears_on_change_delete_and_lock(
) {
    let media = Arc::new(FakeMedia::default());
    let shared = Arc::clone(&media);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn kapi_api::runner::MediaBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let admin = auth(&t.admin);
    let read = auth(&t.read);
    let restricted = format!(
        "Bearer {}",
        world
            .app
            .state
            .tokens(&world.live())
            .create_token("ra-media", &["admin"], &t.private_view)
            .unwrap()
    );
    let restricted_hdr = auth(&restricted);

    // Unauthenticated (401), read-scope (403), and restricted-view admin (404) never see 400
    // for invalid JSON or unexpected fields on PUT /v1/media/config or POST /v1/media/igdb/test.
    for (method, path) in [("PUT", "/v1/media/config"), ("POST", "/v1/media/igdb/test")] {
        for (label, headers, expected) in [
            ("unauth", &[][..], 401),
            ("read", &read[..], 403),
            ("restricted_admin", &restricted_hdr[..], 404),
        ] {
            let (raw_reply, _) = common::send_app(
                &world.app,
                method,
                path,
                "127.0.0.1",
                headers,
                Some(b"{not-json"),
                Some("application/json"),
            )
            .await
            .unwrap();
            assert_eq!(raw_reply.status, expected, "{method} {path} raw {label}");
            assert_eq!(
                world
                    .send(method, path, headers, Some(json!({"unexpected": 1})))
                    .await
                    .status,
                expected,
                "{method} {path} unexpected {label}"
            );
        }
    }

    // Owner admin still gets 400 on invalid fields.
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/media/config",
                &admin,
                Some(json!({"unexpected": 1}))
            )
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .send("POST", "/v1/media/igdb/test", &admin, Some(json!({"x": 1})))
            .await
            .status,
        400
    );

    // IGDB token cache is cleared when credentials change, on delete, and on vault lock.
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 0);
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/media/config",
                &admin,
                Some(json!({
                    "tmdb_enabled": false,
                    "music_enabled": false,
                    "user_agent": "",
                    "igdb_enabled": true,
                    "igdb_client_id": "synthetic_igdb_id_1",
                    "igdb_client_secret": "synthetic_igdb_secret_1",
                }))
            )
            .await
            .status,
        200
    );
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 1);

    // Updating non-IGDB settings leaves the token cache intact.
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/media/config",
                &admin,
                Some(json!({
                    "tmdb_enabled": false,
                    "music_enabled": false,
                    "user_agent": "kapi/1.0 (https://example.invalid/contact)",
                }))
            )
            .await
            .status,
        200
    );
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 1);

    // Changing only igdb_client_secret clears the token cache.
    assert_eq!(
        world
            .send(
                "PUT",
                "/v1/media/config",
                &admin,
                Some(json!({
                    "tmdb_enabled": false,
                    "music_enabled": false,
                    "user_agent": "",
                    "igdb_client_secret": "synthetic_igdb_secret_2",
                }))
            )
            .await
            .status,
        200
    );
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 2);

    // Deleting IGDB credentials clears the token cache atomically with config & secrets.
    assert_eq!(
        world
            .send("DELETE", "/v1/media/igdb/credentials", &admin, None)
            .await
            .status,
        204
    );
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 3);
    let after_del = world
        .send("GET", "/v1/media/config", &admin, None)
        .await
        .json();
    assert_eq!(after_del["igdb_enabled"], false);
    assert_eq!(after_del["igdb_configured"], false);

    // Locking the vault clears any cached IGDB token from RAM.
    assert_eq!(
        world
            .send("POST", "/v1/lock", &auth(&t.control), None)
            .await
            .status,
        204
    );
    assert_eq!(media.igdb_token_cleared.load(Ordering::SeqCst), 4);
}

async fn wait_inside(media: &FakeMedia, count: usize) {
    for _ in 0..500 {
        if media.inside.load(Ordering::SeqCst) >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the media job never reached its network phase");
}

async fn media_world(media: &Arc<FakeMedia>) -> (World, String) {
    let shared = Arc::clone(media);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn kapi_api::runner::MediaBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    world.seed();
    let admin = world.tokens().admin;
    let config = json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": "", "tmdb_token": "abcdefghijklmnop_1234"});
    assert_eq!(
        world
            .send("PUT", "/v1/media/config", &auth(&admin), Some(config))
            .await
            .status,
        200
    );
    (world, admin)
}

#[tokio::test(flavor = "multi_thread")]
async fn media_enrich_does_not_hold_the_api_mutex_over_the_network() {
    let media = Arc::new(FakeMedia::default());
    let (world, admin) = media_world(&media).await;
    let world = Arc::new(world);
    media.hold.store(true, Ordering::SeqCst);
    let job = {
        let (world, admin) = (Arc::clone(&world), admin.clone());
        tokio::spawn(async move {
            world
                .send(
                    "POST",
                    "/v1/media/events/event-000001/enrich",
                    &auth(&admin),
                    Some(json!({})),
                )
                .await
        })
    };
    wait_inside(&media, 1).await;
    // mutex-taking endpoints answer at once while the network phase is blocked
    for path in ["/v1/status", "/v1/media/config"] {
        let answered = tokio::time::timeout(
            Duration::from_secs(2),
            world.send("GET", path, &auth(&admin), None),
        )
        .await
        .expect("an endpoint waited behind the media network phase");
        assert_eq!(answered.status, 200, "{path}");
    }
    media.hold.store(false, Ordering::SeqCst);
    let done = job.await.unwrap();
    assert_eq!(
        (done.status, done.json()["status"].clone()),
        (200, json!("ready"))
    );
    assert_eq!(media.committed.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn media_enrich_writes_nothing_when_the_world_changed_during_the_fetch() {
    let media = Arc::new(FakeMedia::default());
    let (world, admin) = media_world(&media).await;
    let world = Arc::new(world);
    let enrich = |world: &Arc<World>, admin: &str| {
        let (world, admin) = (Arc::clone(world), admin.to_owned());
        tokio::spawn(async move {
            world
                .send(
                    "POST",
                    "/v1/media/events/event-000001/enrich",
                    &auth(&admin),
                    Some(json!({})),
                )
                .await
        })
    };
    // settings changed (revision bump) → 409
    media.hold.store(true, Ordering::SeqCst);
    let job = enrich(&world, &admin);
    wait_inside(&media, 1).await;
    let config = json!({"tmdb_enabled": true, "music_enabled": false, "user_agent": ""});
    assert_eq!(
        world
            .send("PUT", "/v1/media/config", &auth(&admin), Some(config))
            .await
            .status,
        200
    );
    media.hold.store(false, Ordering::SeqCst);
    assert_eq!(job.await.unwrap().status, 409);
    // collector paused → 409
    tokio::time::sleep(Duration::from_millis(1100)).await;
    media.hold.store(true, Ordering::SeqCst);
    let job = enrich(&world, &admin);
    wait_inside(&media, 2).await;
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/pause",
                &auth(&admin),
                Some(json!({"minutes": 5}))
            )
            .await
            .status,
        204
    );
    media.hold.store(false, Ordering::SeqCst);
    assert_eq!(job.await.unwrap().status, 409);
    assert_eq!(
        world
            .send("POST", "/v1/resume", &auth(&admin), None)
            .await
            .status,
        204
    );
    // vault locked → no answer from the old unlock, nothing written
    tokio::time::sleep(Duration::from_millis(1100)).await;
    media.hold.store(true, Ordering::SeqCst);
    let job = enrich(&world, &admin);
    wait_inside(&media, 3).await;
    assert_eq!(
        world
            .send("POST", "/v1/lock", &auth(&admin), None)
            .await
            .status,
        204
    );
    media.hold.store(false, Ordering::SeqCst);
    let status = job.await.unwrap().status;
    assert!(matches!(status, 404 | 503), "{status}");
    assert_eq!(media.committed.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn server_role_marks_heroic_and_lutris_disabled_and_refuses_mutations() {
    let runner = Arc::new(FakeRunner {
        calls: Mutex::new(Vec::new()),
    });
    let shared = Arc::clone(&runner);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.set_role(kapi_api::role::Role::Server, None);
            config.runner_factory = Some(Arc::new(move |_, _, _| {
                Arc::clone(&shared) as Arc<dyn SourceHost>
            }));
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let admin = auth(&t.admin);
    let list = world.send("GET", "/v1/sources", &admin, None).await;
    assert_eq!(list.status, 200);
    let items = list.json();
    let items = items.as_array().unwrap();
    for name in ["heroic", "lutris"] {
        let entry = items
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("missing {name} in {items:?}"));
        assert_eq!(entry["server_role_disabled"], true, "{name}: {entry}");
        assert_eq!(entry["enabled"], false, "{name}: {entry}");
        assert_eq!(entry["status"]["state"], "off", "{name}: {entry}");
        assert_eq!(entry["status"]["reason"], "server_role", "{name}: {entry}");

        let detail = world
            .send("GET", &format!("/v1/sources/{name}"), &admin, None)
            .await;
        assert_eq!(detail.status, 200, "{name}");
        assert_eq!(detail.json()["server_role_disabled"], true, "{name}");

        let put = world
            .send(
                "PUT",
                &format!("/v1/sources/{name}"),
                &admin,
                Some(json!({"enabled": true})),
            )
            .await;
        assert_eq!(put.status, 409, "{name}");
        assert_eq!(put.json()["code"], "SERVER_ROLE_LOCAL_SOURCE", "{name}");

        let test = world
            .send(
                "POST",
                &format!("/v1/sources/{name}/test"),
                &admin,
                Some(json!({})),
            )
            .await;
        assert_eq!(test.status, 409, "{name}");
        assert_eq!(test.json()["code"], "SERVER_ROLE_LOCAL_SOURCE", "{name}");

        let purge = world
            .send("DELETE", &format!("/v1/sources/{name}/data"), &admin, None)
            .await;
        assert_eq!(purge.status, 409, "{name}");
        assert_eq!(purge.json()["code"], "SERVER_ROLE_LOCAL_SOURCE", "{name}");
    }
}
