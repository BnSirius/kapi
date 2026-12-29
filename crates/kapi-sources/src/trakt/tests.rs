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
