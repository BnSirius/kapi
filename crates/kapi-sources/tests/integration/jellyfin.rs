//! Integration tests for Jellyfin (mock HTTP transport).
//! Never touches keyring, user directories, or live network services.
use crate::support::{at, storage, Storage, DEVICE};
use kapi_sources::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
use kapi_sources::jellyfin::{Jellyfin, INGEST_SOURCE as JF_SOURCE, SECRET_NAME as JF_SECRET};
use kapi_sources::source::{ConnectionContext, Source, SourceContext, SourceStatus};
use kapi_sources::Settings;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

fn map_of(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap()
}

fn no_sleep() -> kapi_sources::source::Sleeper {
    Arc::new(|_| Box::pin(async {}))
}

fn source_ctx(
    store: &Storage,
    settings: Settings,
    transport: Arc<dyn Transport>,
) -> (SourceContext, Arc<Mutex<Vec<SourceStatus>>>) {
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let sink = statuses.clone();
    let ctx = SourceContext {
        db: store.db.clone(),
        ingest: store.ingest.clone(),
        settings,
        clock: store.clock.clone(),
        transport,
        publish: Arc::new(move |st| sink.lock().unwrap().push(st)),
        active: Arc::new(AtomicBool::new(true)),
        sleep: no_sleep(),
    };
    (ctx, statuses)
}

fn conn_ctx(
    store: &Storage,
    settings: Settings,
    transport: Arc<dyn Transport>,
) -> ConnectionContext {
    ConnectionContext {
        db: store.db.clone(),
        settings,
        clock: store.clock.clone(),
        transport,
        sleep: no_sleep(),
    }
}

struct OneChunk(Option<Vec<u8>>);
impl Body for OneChunk {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        let data = self.0.take();
        Box::pin(async move { Ok(data) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

type MockReply = Result<(u16, Vec<(String, String)>, Vec<u8>), TransportError>;
struct RawHttp {
    seen: Mutex<Vec<Request>>,
    replies: Mutex<VecDeque<MockReply>>,
}
impl RawHttp {
    fn new(replies: Vec<Result<(u16, Vec<u8>), TransportError>>) -> Arc<Self> {
        Self::with_headers(
            replies
                .into_iter()
                .map(|r| r.map(|(s, b)| (s, Vec::new(), b)))
                .collect(),
        )
    }
    fn with_headers(replies: Vec<MockReply>) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            replies: Mutex::new(replies.into()),
        })
    }
    fn json(replies: Vec<(u16, Value)>) -> Arc<Self> {
        Self::new(
            replies
                .into_iter()
                .map(|(s, v)| Ok((s, serde_json::to_vec(&v).unwrap())))
                .collect(),
        )
    }
    fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}
impl Transport for RawHttp {
    fn send(&self, req: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        self.seen.lock().unwrap().push(req);
        let next = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        Box::pin(async move {
            let (status, raw_headers, bytes) = next?;
            let headers = Headers::from_pairs(raw_headers);
            Ok(Response {
                status,
                headers,
                body: Box::new(OneChunk(Some(bytes))),
            })
        })
    }
}

fn event_rows(store: &Storage) -> Vec<(String, String, String, String)> {
    store
        .db
        .read(|c| {
            c.all(
                "SELECT type, source, title, meta_json FROM events ORDER BY started_at ASC",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
        })
        .unwrap()
}

fn now_payload(store: &Storage, slot: &str) -> Option<(String, Value)> {
    store
        .db
        .read(|c| {
            c.one(
                "SELECT source, payload_json FROM now_state WHERE slot = ?",
                [slot],
                |r| {
                    let src: String = r.get(0)?;
                    let raw: String = r.get(1)?;
                    Ok((src, serde_json::from_str(&raw).unwrap()))
                },
            )
        })
        .unwrap()
}

#[test]
fn jellyfin_settings_validation() {
    let jf = Jellyfin::new();
    let uid = "0123456789abcdef0123456789abcdef";
    // Valid HTTPS & private/loopback HTTP
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "https://media.example.com", "user_id": uid})
        ))
        .is_ok());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "http://127.0.0.1:8096", "user_id": uid})
        ))
        .is_ok());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "http://192.168.1.50:8096", "user_id": uid})
        ))
        .is_ok());
    // Reject public cleartext HTTP, userinfo, metadata link-local, bad user_id
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "http://media.example.com", "user_id": uid})
        ))
        .is_err());
    assert!(jf.validate(map_of(json!({"enabled": true, "base_url": "https://user:pass@media.example.com", "user_id": uid}))).is_err());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "http://169.254.169.254", "user_id": uid})
        ))
        .is_err());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "https://media.example.com", "user_id": "not-hex!"})
        ))
        .is_err());
    assert!(jf.validate(map_of(json!({"enabled": true, "base_url": "https://media.example.com", "user_id": uid, "poll_seconds": 10}))).is_err());
    // Reject quotes and backslashes in API key (header injection protection)
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "https://media.example.com", "user_id": uid, "api_key": "abc\"def"})
        ))
        .is_err());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "https://media.example.com", "user_id": uid, "api_key": "abc\\def"})
        ))
        .is_err());
    assert!(jf
        .validate(map_of(
            json!({"enabled": true, "base_url": "https://media.example.com", "user_id": uid, "api_key": "valid-key_123"})
        ))
        .is_ok());
}

#[tokio::test]
async fn jellyfin_public_settings_and_test_connection_no_secret_leak() {
    let store = storage(DEVICE);
    let jf = Jellyfin::new();
    let uid = "0123456789abcdef0123456789abcdef";
    let mut cfg = jf.validate(map_of(json!({
        "enabled": true, "base_url": "https://jf.home.example", "user_id": uid, "api_key": "super-secret-token"
    }))).unwrap();
    store
        .db
        .transaction(|c| {
            c.put_setting_json("source:jellyfin", &Value::Object(cfg.values.clone()))
                .unwrap();
            jf.configure(c, &Settings::default(), &mut cfg, at())
                .unwrap();
            Ok(())
        })
        .unwrap();
    let pub_val = jf.public_settings(&store.db, &cfg).unwrap();
    assert_eq!(pub_val["api_key_set"], true);
    assert!(pub_val.get("api_key").is_none());
    assert!(store.db.has_secret(JF_SECRET).unwrap());

    // Candidate URL must NOT receive the stored API key!
    let candidate_http = RawHttp::json(vec![
        (200, json!({"ServerName": "Other", "Version": "10.9.0"})),
        (200, json!({"Id": uid})),
    ]);
    let cand_settings = jf
        .validate(map_of(json!({
            "enabled": true, "base_url": "https://other.example", "user_id": uid
        })))
        .unwrap();
    let res = jf
        .test_connection(
            &conn_ctx(&store, cand_settings, candidate_http.clone()),
            &Map::new(),
        )
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    for req in candidate_http.requests() {
        assert!(
            req.headers.get("authorization").is_none(),
            "stored key leaked to candidate URL"
        );
        assert!(!req.url.as_str().contains("super-secret-token"));
    }

    // Stored URL receives Authorization: MediaBrowser Token="..." (not query string)
    let auth_http = RawHttp::json(vec![
        (200, json!({"ServerName": "Home", "Version": "10.9.0"})),
        (200, json!({"Id": uid})),
    ]);
    let res = jf
        .test_connection(
            &conn_ctx(&store, cfg.clone(), auth_http.clone()),
            &Map::new(),
        )
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(
        auth_http.requests()[0]
            .headers
            .get("authorization")
            .as_deref(),
        Some("MediaBrowser Token=\"super-secret-token\"")
    );
    assert!(auth_http.requests()[0].url.query().is_none());

    // Error mapping: 401, 500, malformed JSON
    for (http, expected) in [
        (
            RawHttp::json(vec![(401, json!({}))]),
            "jellyfin_auth_required",
        ),
        (
            RawHttp::json(vec![(500, json!({}))]),
            "jellyfin_unavailable",
        ),
        (
            RawHttp::new(vec![Ok((200, b"{not json".to_vec()))]),
            "jellyfin_invalid_response",
        ),
    ] {
        let r = jf
            .test_connection(&conn_ctx(&store, cfg.clone(), http), &Map::new())
            .await
            .unwrap();
        assert_eq!(r["ok"], false);
        assert_eq!(r["reason"], expected);
    }
}

#[tokio::test]
async fn jellyfin_collect_movie_episode_audio_and_now_slot() {
    let store = storage(DEVICE);
    let jf = Jellyfin::new();
    let uid = "0123456789abcdef0123456789abcdef";
    let mut cfg = jf.validate(map_of(json!({
        "enabled": true, "base_url": "http://192.168.1.20:8096", "user_id": uid, "api_key": "jf-key"
    }))).unwrap();
    store
        .db
        .transaction(|c| {
            jf.configure(c, &Settings::default(), &mut cfg, at())
                .unwrap();
            Ok(())
        })
        .unwrap();

    let sessions = json!([{
        "UserId": uid,
        "NowPlayingItem": {"Type": "Movie", "Name": "Live Film"}
    }]);
    let items = json!({"Items": [
        {
            "Id": "m1", "Type": "Movie", "Name": "Arrival", "RunTimeTicks": 69_600_000_000_i64,
            "ProviderIds": {"Tmdb": "329865", "Imdb": "tt2543164"},
            "Genres": ["Sci-Fi"], "UserData": {"LastPlayedDate": "2026-11-15T10:00:00Z"}
        },
        {
            "Id": "e1", "Type": "Episode", "Name": "Pilot", "SeriesName": "Severance",
            "RunTimeTicks": 33_000_000_000_i64, "ProviderIds": {"Tmdb": "95396"},
            "UserData": {"LastPlayedDate": "2026-11-15T11:00:00Z"}
        },
        {
            "Id": "a1", "Type": "Audio", "Name": "Track One", "Artists": ["Band X"], "Album": "LP1",
            "RunTimeTicks": 2_100_000_000_i64, "UserData": {"LastPlayedDate": "2026-11-15T12:00:00Z"}
        }
    ]});
    let http = RawHttp::json(vec![
        (200, sessions.clone()),
        (200, items.clone()),
        (200, sessions),
        (200, items),
    ]);
    let (ctx, _) = source_ctx(&store, cfg, http);

    jf.poll(&ctx).await.unwrap();
    let (src, now) = now_payload(&store, "watching").unwrap();
    assert_eq!(JF_SOURCE, "jellyfin");
    assert_eq!(src, "jellyfin");
    assert_eq!(now["title"], "Live Film");

    let events = event_rows(&store);
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|e| e.1 == "jellyfin"));
    assert!(events[0].3.contains("\"tmdb_id\":\"329865\""));
    assert!(events[0].3.contains("\"imdb_id\":\"tt2543164\""));
    assert_eq!(events[2].0, "listen");

    // Repeated poll must deduplicate cleanly
    jf.poll(&ctx).await.unwrap();
    assert_eq!(event_rows(&store).len(), 3);

    // Purge must remove jellyfin events and clear now slots
    assert_eq!(jf.purge(&store.db, &store.ingest).unwrap(), 3);
    assert!(event_rows(&store).is_empty());
    assert!(now_payload(&store, "watching").is_none());
}

#[tokio::test]
async fn jellyfin_rate_limited_propagates_retry_after() {
    let store = storage(DEVICE);
    let jf = Jellyfin::new();
    let uid = "0123456789abcdef0123456789abcdef";
    let mut cfg = jf
        .validate(map_of(json!({
            "enabled": true, "base_url": "http://192.168.1.20:8096", "user_id": uid, "api_key": "jf-key"
        })))
        .unwrap();
    store
        .db
        .transaction(|c| {
            jf.configure(c, &Settings::default(), &mut cfg, at())
                .unwrap();
            Ok(())
        })
        .unwrap();
    let http = RawHttp::with_headers(vec![Ok((
        429,
        vec![("retry-after".into(), "120".into())],
        b"{}".to_vec(),
    ))]);
    let (ctx, _) = source_ctx(&store, cfg, http);
    let err = jf.poll(&ctx).await.unwrap_err();
    match err {
        kapi_sources::PollError::Source(se) => {
            assert_eq!(se.reason, "jellyfin_rate_limited");
            assert!(se.degraded);
            assert_eq!(se.retry_after_s(), Some(120));
        }
        other => panic!("expected Source error, got {other:?}"),
    }
}
