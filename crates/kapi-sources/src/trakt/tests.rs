use super::client::Env;
use super::collect::Round;
use super::*;
use crate::common::save_state;
use crate::http::{Body, Headers, Request, Response, Transport, TransportError};
use std::path::Path;

struct MemBody(Option<Vec<u8>>);
impl Body for MemBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        let chunk = self.0.take();
        Box::pin(async move { Ok(chunk) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct ProgressTransport {
    seen: Arc<Mutex<Vec<String>>>,
}
impl Transport for ProgressTransport {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        let path = request.url.path().to_owned();
        lock(&self.seen).push(path.clone());
        let (status, body) = if path == "/shows/101/progress/watched" {
            (404, b"{}".to_vec())
        } else {
            (200, br#"{"aired":10,"completed":3}"#.to_vec())
        };
        Box::pin(async move {
            Ok(Response {
                status,
                headers: Headers::from_pairs([("content-type", "application/json")]),
                body: Box::new(MemBody(Some(body))),
            })
        })
    }
}

fn context(dir: &Path, transport: Arc<dyn Transport>) -> SourceContext {
    let (vault, _) = kapi_store::Vault::create(
        dir,
        "synthetic-test-password-123",
        kapi_store::KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    let db = Arc::new(Database::open(vault, dir.join("db.sqlite")).unwrap());
    db.set_secret(SECRET_ID, "fixture-client-id").unwrap();
    let ingest = Arc::new(Ingest::new(db.clone()));
    let clock = Arc::new(|| Utc::from_unix_seconds(1_700_000_000).unwrap());
    SourceContext {
        db,
        ingest,
        settings: Settings::default(),
        clock,
        transport,
        publish: Arc::new(|_| {}),
        active: Arc::new(AtomicBool::new(true)),
        sleep: Arc::new(|_| Box::pin(async {})),
    }
}

#[tokio::test]
async fn progress_404_removes_show_and_continues() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let ctx = context(
        dir.path(),
        Arc::new(ProgressTransport { seen: seen.clone() }),
    );
    let db = &ctx.db;
    let trakt = Trakt::new();
    let generation = trakt.inner.gen();
    let round = Round {
        env: Env::of(&ctx),
        ctx: &ctx,
        token: "fixture-token".into(),
        generation,
    };
    let mut state = json!({"progress_pending": [101, 202]})
        .as_object()
        .cloned()
        .unwrap();
    save_state(db, STATE_KEY, &Value::Object(state.clone())).unwrap();
    assert!(trakt.inner.progress(&round, &mut state).await.is_ok());
    assert_eq!(state["progress_pending"], json!([]));
    assert_eq!(
        load_state(db, STATE_KEY).unwrap().unwrap()["progress_pending"],
        json!([])
    );
    assert_eq!(
        *lock(&seen),
        vec![
            "/shows/101/progress/watched".to_owned(),
            "/shows/202/progress/watched".to_owned(),
        ]
    );
}

struct HeaderlessPages;

impl Transport for HeaderlessPages {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        assert!(matches!(
            request.url.path(),
            "/sync/history" | "/sync/watchlist"
        ));
        let params: std::collections::HashMap<_, _> = request.url.query_pairs().collect();
        assert_eq!(params["limit"], "100");
        let ids = match params["page"].as_ref() {
            "1" => 1..=100,
            "2" => 101..=200,
            "3" => 201..=201,
            page => panic!("unexpected page {page}"),
        };
        let items: Vec<_> = ids
            .map(|id| {
                json!({
                    "id": id,
                    "type": "movie",
                    "watched_at": "2023-11-14T10:00:00Z",
                    "listed_at": "2023-11-14T10:00:00Z",
                    "movie": {"title": "Fixture", "ids": {"trakt": id}},
                })
            })
            .collect();
        Box::pin(async move {
            Ok(Response {
                status: 200,
                headers: Headers::from_pairs([("content-type", "application/json")]),
                body: Box::new(MemBody(Some(serde_json::to_vec(&items).unwrap()))),
            })
        })
    }
}

#[tokio::test]
async fn full_headerless_pages_preserve_snapshots_and_history_cursor_until_short_page() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path(), Arc::new(HeaderlessPages));
    let trakt = Trakt::new();
    let round = Round {
        env: Env::of(&ctx),
        ctx: &ctx,
        token: "fixture-token".into(),
        generation: trakt.inner.gen(),
    };
    let prior_snapshot = json!({"title": "Prior fixture", "type": "movie", "trakt_id": 201});
    assert!(ctx
        .ingest
        .put_snapshot("trakt", "watchlist", "movie:201", &prior_snapshot, "prior")
        .unwrap());
    let snapshot = || {
        kapi_store::queries::source_snapshot_payload(&ctx.db, "trakt", "watchlist", "movie:201")
            .unwrap()
            .map(|payload| serde_json::from_str::<Value>(&payload).unwrap())
            .unwrap()
    };
    let since = "2023-11-01T00:00:00Z";
    let mut state = Map::from_iter([("since".into(), since.into())]);
    let activity = json!({"movies:watched_at": "2023-11-14T10:00:00Z"});
    for kind in ["watchlist", "history"] {
        assert!(trakt
            .inner
            .pages(&round, &mut state, kind, activity.clone())
            .await
            .is_ok());
    }
    assert_eq!(snapshot(), prior_snapshot);
    let mut state = state_map(&ctx.db).unwrap();
    assert_eq!(state["watchlist_job"]["page"], 3);
    assert_eq!(state["history_job"]["page"], 3);
    assert_eq!(state["since"], since);
    assert!(!state.contains_key("watchlist_activity"));
    assert!(!state.contains_key("history_activity"));

    for kind in ["watchlist", "history"] {
        assert!(trakt
            .inner
            .pages(&round, &mut state, kind, activity.clone())
            .await
            .is_ok());
    }
    let state = state_map(&ctx.db).unwrap();
    assert_eq!(snapshot()["title"], "Fixture");
    assert_eq!(state["watchlist_activity"], activity);
    assert_eq!(state["history_activity"], activity);
    assert!(!state.contains_key("watchlist_job"));
    assert!(!state.contains_key("history_job"));
    assert_eq!(state["since"], "2023-11-13T22:13:20.000000Z");
}

struct CredentialResetOnPath {
    target_path: &'static str,
    response_body: Vec<u8>,
    on_hit: Arc<dyn Fn() + Send + Sync>,
}

impl Transport for CredentialResetOnPath {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        assert_eq!(request.url.path(), self.target_path);
        (self.on_hit)();
        let body = self.response_body.clone();
        Box::pin(async move {
            Ok(Response {
                status: 200,
                headers: Headers::from_pairs([("content-type", "application/json")]),
                body: Box::new(MemBody(Some(body))),
            })
        })
    }
}

fn reset_trakt_credentials(trakt: &Trakt, db: &Database, new_client_id: &str) {
    db.transaction(|c| {
        let mut values = Map::from_iter([("client_id".into(), Value::from(new_client_id))]);
        trakt.prepare_settings(c, &mut values).unwrap();
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn oauth_refresh_does_not_restore_token_after_credential_reset() {
    let dir = tempfile::tempdir().unwrap();
    let trakt = Arc::new(Trakt::new());
    let db_slot: Arc<Mutex<Option<Arc<Database>>>> = Arc::new(Mutex::new(None));
    let trakt_for_hook = Arc::clone(&trakt);
    let db_for_hook = Arc::clone(&db_slot);
    let refreshed_token = json!({
        "access_token": "stale-refreshed-access",
        "refresh_token": "stale-refreshed-refresh",
        "expires_in": 7200,
    });
    let transport = Arc::new(CredentialResetOnPath {
        target_path: "/oauth/token",
        response_body: serde_json::to_vec(&refreshed_token).unwrap(),
        on_hit: Arc::new(move || {
            let db = lock(&db_for_hook).as_ref().unwrap().clone();
            reset_trakt_credentials(&trakt_for_hook, &db, "rotated-client-id");
        }),
    });
    let ctx = context(dir.path(), transport);
    *lock(&db_slot) = Some(Arc::clone(&ctx.db));

    // Seed an expiring OAuth token so `access_token` initiates a refresh request.
    trakt
        .store_token(
            &ctx,
            &json!({
                "access_token": "old-access",
                "refresh_token": "old-refresh",
                "expires_in": 60,
            }),
        )
        .unwrap();
    let env = Env::of(&ctx);
    let generation = trakt.inner.gen();

    let err = trakt
        .inner
        .access_token(&env, generation)
        .await
        .unwrap_err();
    assert!(matches!(err.0, PollError::Suspended));
    assert!(oauth(&ctx.db).unwrap().is_none());
    assert_eq!(trakt.inner.auth_status(&env).unwrap()["state"], "none");

    // Directly exercise the post-response TOCTOU window: writing with a stale generation
    // must be rejected atomically inside `Database::exclusive`.
    let guarded_err = trakt
        .inner
        .store_token_guarded(&env, generation, &refreshed_token)
        .unwrap_err();
    assert!(matches!(guarded_err.0, PollError::Suspended));
    assert!(oauth(&ctx.db).unwrap().is_none());
    assert_eq!(trakt.inner.auth_status(&env).unwrap()["state"], "none");
}

#[tokio::test]
async fn device_poll_does_not_write_token_after_credential_reset() {
    let dir = tempfile::tempdir().unwrap();
    let trakt = Arc::new(Trakt::new());
    let db_slot: Arc<Mutex<Option<Arc<Database>>>> = Arc::new(Mutex::new(None));
    let trakt_for_hook = Arc::clone(&trakt);
    let db_for_hook = Arc::clone(&db_slot);
    let device_token = json!({
        "access_token": "stale-device-access",
        "refresh_token": "stale-device-refresh",
        "expires_in": 7200,
    });
    let transport = Arc::new(CredentialResetOnPath {
        target_path: "/oauth/device/token",
        response_body: serde_json::to_vec(&device_token).unwrap(),
        on_hit: Arc::new(move || {
            let db = lock(&db_for_hook).as_ref().unwrap().clone();
            reset_trakt_credentials(&trakt_for_hook, &db, "rotated-client-id-device");
        }),
    });
    let ctx = Arc::new(context(dir.path(), transport));
    *lock(&db_slot) = Some(Arc::clone(&ctx.db));

    let generation = trakt.inner.gen();
    {
        let mut auth = lock(&trakt.inner.auth);
        auth.state = "pending";
        auth.reason = None;
        auth.pending_until = Some(ctx.now().checked_add_seconds(600).unwrap());
    }

    trakt
        .inner
        .device_poll(
            Arc::clone(&ctx),
            "fixture-device-code".into(),
            1,
            generation,
        )
        .await;

    let env = Env::of(&ctx);
    assert!(oauth(&ctx.db).unwrap().is_none());
    let status = trakt.inner.auth_status(&env).unwrap();
    assert_eq!(status["state"], "none");
    assert!(status["reason"].is_null());
}

struct DeviceCodeTransport;

impl Transport for DeviceCodeTransport {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        let body = match request.url.path() {
            "/oauth/device/code" => serde_json::to_vec(&json!({
                "device_code": "fixture-device-code",
                "user_code": "ABCD-1234",
                "verification_url": "https://trakt.tv/activate",
                "expires_in": 600,
                "interval": 5,
            }))
            .unwrap(),
            "/oauth/device/token" => serde_json::to_vec(&json!({
                "access_token": "stale-poll-access",
                "refresh_token": "stale-poll-refresh",
                "expires_in": 7200,
            }))
            .unwrap(),
            other => panic!("unexpected trakt path {other}"),
        };
        Box::pin(async move {
            Ok(Response {
                status: 200,
                headers: Headers::from_pairs([("content-type", "application/json")]),
                body: Box::new(MemBody(Some(body))),
            })
        })
    }
}

#[tokio::test]
async fn start_auth_increments_generation_and_isolates_canceled_device_poll() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = context(dir.path(), Arc::new(DeviceCodeTransport));
    ctx.sleep = Arc::new(|secs| {
        if secs <= 1 {
            Box::pin(async {})
        } else {
            Box::pin(std::future::pending())
        }
    });
    let ctx = Arc::new(ctx);
    let trakt = Trakt::new();

    let gen0 = trakt.inner.gen();
    let first = trakt
        .inner
        .start_auth(Arc::clone(&ctx))
        .await
        .ok()
        .expect("first start_auth succeeds");
    assert_eq!(first["user_code"], "ABCD-1234");
    let gen1 = trakt.inner.gen();
    assert_eq!(gen1, gen0 + 1);

    let second = trakt
        .inner
        .start_auth(Arc::clone(&ctx))
        .await
        .ok()
        .expect("second start_auth succeeds");
    assert_eq!(second["user_code"], "ABCD-1234");
    let gen2 = trakt.inner.gen();
    assert_eq!(gen2, gen1 + 1);

    // A stale device_poll from gen1 must exit without storing a token or clobbering gen2's pending state.
    trakt
        .inner
        .device_poll(Arc::clone(&ctx), "stale-code".into(), 1, gen1)
        .await;

    let env = Env::of(&ctx);
    assert!(oauth(&ctx.db).unwrap().is_none());
    let status = trakt.inner.auth_status(&env).unwrap();
    assert_eq!(status["state"], "pending");
    assert!(status["reason"].is_null());

    trakt.inner.cancel_auth();
}
