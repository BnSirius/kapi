//! Integration tests for MPRIS (mock D-Bus backend) and Jellyfin (mock HTTP transport).
//! Never touches real D-Bus, keyring, user directories, or live network services.
use crate::support::{at, storage, Storage, DEVICE};
use kapi_sources::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
use kapi_sources::jellyfin::{Jellyfin, INGEST_SOURCE as JF_SOURCE, SECRET_NAME as JF_SECRET};
use kapi_sources::mpris::{
    Mpris, MprisBackend, MprisSnapshot, PlaybackStatus, INGEST_SOURCE as MP_SOURCE,
};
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

struct MockBackend {
    players: Mutex<Result<Vec<MprisSnapshot>, String>>,
}
impl MockBackend {
    fn new(players: Vec<MprisSnapshot>) -> Arc<Self> {
        Arc::new(Self {
            players: Mutex::new(Ok(players)),
        })
    }
    fn set(&self, players: Vec<MprisSnapshot>) {
        *self.players.lock().unwrap() = Ok(players);
    }
}
impl MprisBackend for MockBackend {
    fn list_players(&self) -> Result<Vec<MprisSnapshot>, String> {
        self.players.lock().unwrap().clone()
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

type MockReply = Result<(u16, Vec<u8>), TransportError>;
struct RawHttp {
    seen: Mutex<Vec<Request>>,
    replies: Mutex<VecDeque<MockReply>>,
}
impl RawHttp {
    fn new(replies: Vec<MockReply>) -> Arc<Self> {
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
            let (status, bytes) = next?;
            Ok(Response {
                status,
                headers: Headers::new(),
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

fn track(bus: &str, title: &str, artist: &str, pos: i64, len: i64) -> MprisSnapshot {
    MprisSnapshot {
        bus_name: bus.into(),
        identity: None,
        status: PlaybackStatus::Playing,
        is_video: false,
        title: title.into(),
        artists: vec![artist.into()],
        album: Some("Test Album".into()),
        length_s: Some(len),
        position_s: Some(pos),
        track_id: Some(format!("/track/{title}")),
    }
}

#[tokio::test]
async fn mpris_now_scrobble_threshold_and_ignore_filter() {
    let store = storage(DEVICE);
    let backend = MockBackend::new(vec![track(
        "org.mpris.MediaPlayer2.spotify",
        "Song A",
        "Artist A",
        0,
        180,
    )]);
    let mpris = Mpris::with_backend(backend.clone());
    let settings = mpris
        .validate(map_of(json!({
            "enabled": true, "poll_seconds": 15, "min_seconds": 30,
            "allow_players": [], "ignore_players": ["firefox"]
        })))
        .unwrap();
    let http = RawHttp::json(vec![]);
    let (ctx, _) = source_ctx(&store, settings, http);

    // Active playback -> listening now slot
    mpris.poll(&ctx).await.unwrap();
    let (src, payload) = now_payload(&store, "listening").unwrap();
    assert_eq!(src, MP_SOURCE);
    assert_eq!(payload["title"], "Song A");

    // Advance 45s (>= min_seconds=30) and switch to Song B -> Song A emitted
    store.set_time(at().checked_add_seconds(45).unwrap());
    backend.set(vec![track(
        "org.mpris.MediaPlayer2.spotify",
        "Song A",
        "Artist A",
        45,
        180,
    )]);
    mpris.poll(&ctx).await.unwrap();
    store.set_time(at().checked_add_seconds(50).unwrap());
    backend.set(vec![track(
        "org.mpris.MediaPlayer2.spotify",
        "Song B",
        "Artist B",
        0,
        200,
    )]);
    mpris.poll(&ctx).await.unwrap();
    let events = event_rows(&store);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "listen");
    assert_eq!(events[0].2, "Song A");

    // Short skip (10s < min_seconds=30 and < 50% of 200s) -> NO event emitted
    store.set_time(at().checked_add_seconds(60).unwrap());
    backend.set(vec![track(
        "org.mpris.MediaPlayer2.spotify",
        "Song B",
        "Artist B",
        10,
        200,
    )]);
    mpris.poll(&ctx).await.unwrap();
    backend.set(vec![]);
    mpris.poll(&ctx).await.unwrap();
    assert_eq!(event_rows(&store).len(), 1);
    assert!(now_payload(&store, "listening").is_none());

    // Ignored player (firefox) -> neither now nor event
    backend.set(vec![track(
        "org.mpris.MediaPlayer2.firefox",
        "Ignored",
        "Browser",
        100,
        120,
    )]);
    mpris.poll(&ctx).await.unwrap();
    assert!(now_payload(&store, "listening").is_none());
    assert_eq!(event_rows(&store).len(), 1);
}

#[tokio::test]
async fn mpris_privacy_pause_writes_nothing() {
    let store = storage(DEVICE);
    let backend = MockBackend::new(vec![track(
        "org.mpris.MediaPlayer2.mpv",
        "Secret",
        "Hidden",
        60,
        100,
    )]);
    let mpris = Mpris::with_backend(backend);
    let settings = mpris
        .validate(map_of(json!({"enabled": true, "min_seconds": 15})))
        .unwrap();
    store.ingest.pause(Some(60)).unwrap();
    let (ctx, _) = source_ctx(&store, settings, RawHttp::json(vec![]));
    mpris.poll(&ctx).await.unwrap();
    assert!(now_payload(&store, "listening").is_none());
    assert!(event_rows(&store).is_empty());
}

#[test]
fn mpris_and_jellyfin_settings_validation() {
    let mpris = Mpris::with_backend(MockBackend::new(vec![]));
    assert!(mpris.validate(map_of(json!({"poll_seconds": 5}))).is_err());
    assert!(mpris
        .validate(map_of(json!({"poll_seconds": 301})))
        .is_err());
    assert!(mpris.validate(map_of(json!({"min_seconds": 10}))).is_err());
    assert!(mpris.validate(map_of(json!({"min_seconds": 601}))).is_err());
    assert!(mpris
        .validate(map_of(json!({"unknown_key": true})))
        .is_err());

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
    assert_eq!(src, JF_SOURCE);
    assert_eq!(now["title"], "Live Film");

    let events = event_rows(&store);
    assert_eq!(events.len(), 3);
    assert!(events[0].3.contains("\"tmdb_id\":\"329865\""));
    assert!(events[0].3.contains("\"imdb_id\":\"tt2543164\""));
    assert_eq!(events[2].0, "listen");

    // Repeated poll must deduplicate cleanly
    jf.poll(&ctx).await.unwrap();
    assert_eq!(event_rows(&store).len(), 3);
}
