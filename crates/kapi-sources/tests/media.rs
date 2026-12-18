//! R5b: media enrichment: URL allowlist, bounded responses, provider
//! matching, caching/retry, pacing and the TMDB connection test. Fully synthetic: a scripted
//! transport answers by URL; no socket, no real service.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
mod support;

use kapi_sources::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
use kapi_sources::media::{
    is_global, lastfm_file_ok, lastfm_image_file, url_allowed, Clocks, ImageSanitizer, JobError,
    MediaError, MediaService, Sanitized, LASTFM_PLACEHOLDER, LASTFM_SECRET_NAME, SECRET_NAME,
};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use support::*;

const UUID: &str = "11111111-2222-3333-4444-555555555555";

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

const JPEG_HEAD: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0, 0x10];

/// A body of `total` bytes (JPEG magic first) in 32-byte chunks; counts bytes handed out.
struct Stream {
    total: usize,
    sent: usize,
    read: Arc<std::sync::atomic::AtomicUsize>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}
impl Body for Stream {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move {
            if self.sent >= self.total {
                return Ok(None);
            }
            let n = 32.min(self.total - self.sent);
            let mut chunk = vec![0u8; n];
            if self.sent == 0 {
                chunk[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
            }
            self.sent += n;
            self.read.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(chunk))
        })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async {})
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

/// Answers by `host + path` (query ignored), queue per route; records every request.
#[derive(Default)]
struct Net {
    routes: Mutex<HashMap<String, VecDeque<Reply>>>,
    seen: Mutex<Vec<(String, Headers)>>,
    /// route -> (status, content-length header, total body bytes): answered as a [`Stream`].
    streams: Mutex<HashMap<String, (u16, usize)>>,
    read: Arc<std::sync::atomic::AtomicUsize>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}
impl Net {
    fn stream(&self, route: &str, status: u16, total: usize) {
        self.streams
            .lock()
            .unwrap()
            .insert(route.to_owned(), (status, total));
    }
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
    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
    fn urls(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect()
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
            self.seen
                .lock()
                .unwrap()
                .push((url, request.headers.clone()));
            if let Some(&(status, total)) = self.streams.lock().unwrap().get(&key) {
                return Ok(Response {
                    status,
                    headers: Headers::from_pairs([
                        ("content-type", "image/jpeg".to_owned()),
                        ("content-length", total.to_string()),
                    ]),
                    body: Box::new(Stream {
                        total,
                        sent: 0,
                        read: self.read.clone(),
                        closed: self.closed.clone(),
                    }),
                });
            }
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

struct Fixed(Mutex<Option<Sanitized>>, Mutex<usize>);
impl ImageSanitizer for Fixed {
    fn sanitize(&self, _: &[u8], _: &str) -> Result<Option<Sanitized>, MediaError> {
        *self.1.lock().unwrap() += 1;
        Ok(self.0.lock().unwrap().clone())
    }
}

struct Time {
    unix: Mutex<f64>,
    mono: Mutex<f64>,
    slept: Mutex<Vec<f64>>,
}
fn time() -> (Arc<Time>, Clocks) {
    let t = Arc::new(Time {
        unix: Mutex::new(1_700_000_000.0),
        mono: Mutex::new(1000.0),
        slept: Mutex::new(Vec::new()),
    });
    let (a, b, c) = (t.clone(), t.clone(), t.clone());
    let clocks = Clocks {
        unix: Arc::new(move || *a.unix.lock().unwrap()),
        monotonic: Arc::new(move || *b.mono.lock().unwrap()),
        sleep: Arc::new(move |s| {
            c.slept.lock().unwrap().push(s);
            *c.mono.lock().unwrap() += s;
            Box::pin(async {})
        }),
    };
    (t, clocks)
}

struct Rig {
    s: Storage,
    net: Arc<Net>,
    time: Arc<Time>,
    service: MediaService,
    codec: Arc<Fixed>,
    logs: Arc<Mutex<Vec<String>>>,
}
fn rig(tmdb: bool, music: bool) -> Rig {
    let s = storage(DEVICE);
    let net = Arc::new(Net::default());
    let (time, clocks) = time();
    let codec = Arc::new(Fixed(
        Mutex::new(Some((vec![0xff, 0xd8, 0xff], 600, 900))),
        Mutex::new(0),
    ));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = logs.clone();
    let service =
        MediaService::with(net.clone(), codec.clone(), clocks).with_log(Arc::new(move |line| {
            sink.lock().unwrap().push(line.to_owned())
        }));
    s.db.transaction(|c| {
        c.put_setting_json(
            "media.config",
            &json!({"tmdb_enabled": tmdb, "music_enabled": music,
                    "user_agent": "kapi/1.0 (https://example.invalid/contact)"}),
        )?;
        c.set_secret(SECRET_NAME, "synthetic-token-0123456789")
    })
    .unwrap();
    Rig {
        s,
        net,
        time,
        service,
        codec,
        logs,
    }
}

fn tmdb_target(kind: &str, ids: &[i64]) -> Value {
    json!({"provider": "tmdb", "kind": kind, "ids": ids, "artist": "", "title": "", "album": ""})
}
fn music_target(artist: &str, title: &str, album: &str) -> Value {
    json!({"provider": "musicbrainz", "kind": "album_cover", "ids": [],
           "artist": artist, "title": title, "album": album})
}

#[tokio::test]
async fn tmdb_movie_is_enriched_cached_and_sends_only_the_token_to_tmdb() {
    let r = rig(true, false);
    r.net.on(
        "api.themoviedb.org/3/movie/603",
        json_reply(
            json!({"id": 603, "runtime": 136, "genres": [{"name": "Action"}, {"name": "Action"},
            {"name": "Sci-Fi"}, {"name": ""}, {"nom": "x"}], "poster_path": "/abc123.jpg"}),
        ),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/abc123.jpg",
        image_reply("image/jpeg", b"jpegdata"),
    );
    let target = tmdb_target("movie", &[603]);
    let got = r.service.enrich(&r.s.db, "k1", &target).await.unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["genres"], json!(["Action", "Sci-Fi"]));
    assert_eq!(got["duration_s"], 8160);
    assert_eq!(got["duration_scope"], "movie");
    assert_eq!(got["image_kind"], "poster");
    assert_eq!(got["image_scope"], "movie");
    let cached = kapi_store::media::cached(&r.s.db, "k1").unwrap().unwrap();
    assert_eq!((cached.width, cached.height), (Some(600), Some(900)));
    assert_eq!(cached.image.as_deref(), Some(&[0xff, 0xd8, 0xff][..]));
    assert_eq!(cached.retry_at, 0.0);
    // The cache answers the second call without any request.
    let before = r.net.count();
    assert_eq!(r.service.enrich(&r.s.db, "k1", &target).await.unwrap(), got);
    assert_eq!(r.net.count(), before);
    // Token only to TMDB's API host; identity encoding; configured contact User-Agent.
    for (url, headers) in r.net.seen.lock().unwrap().iter() {
        let api = url.starts_with("https://api.themoviedb.org/");
        assert_eq!(headers.get("authorization").is_some(), api, "{url}");
        assert_eq!(headers.get("accept-encoding").as_deref(), Some("identity"));
        assert_eq!(
            headers.get("user-agent").as_deref(),
            Some("kapi/1.0 (https://example.invalid/contact)")
        );
    }
}

#[tokio::test]
async fn episode_uses_the_shows_poster_and_season_uses_its_own() {
    let r = rig(true, false);
    r.net.on(
        "api.themoviedb.org/3/tv/7",
        json_reply(json!({"id": 7, "poster_path": "/show.png", "episode_run_time": [45]})),
    );
    r.net.on(
        "api.themoviedb.org/3/tv/7/season/2/episode/3",
        json_reply(
            json!({"season_number": 2, "episode_number": 3, "runtime": 50,
                          "poster_path": "/ignored.jpg"}),
        ),
    );
    r.net.on(
        "api.themoviedb.org/3/tv/7/season/2",
        json_reply(json!({"season_number": 2, "poster_path": "/season.jpg"})),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/show.png",
        image_reply("image/png", b"p"),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/season.jpg",
        image_reply("image/jpeg", b"j"),
    );
    let episode = r
        .service
        .enrich(&r.s.db, "e", &tmdb_target("episode", &[7, 2, 3]))
        .await
        .unwrap();
    assert_eq!(episode["duration_s"], 3000);
    assert_eq!(episode["image_scope"], "show");
    let season = r
        .service
        .enrich(&r.s.db, "s", &tmdb_target("season", &[7, 2]))
        .await
        .unwrap();
    assert_eq!(season["image_scope"], "season");
    assert!(r.net.urls().iter().any(|u| u.ends_with("/season.jpg")));
    let show = r
        .service
        .enrich(&r.s.db, "w", &tmdb_target("show", &[7]))
        .await
        .unwrap();
    assert_eq!(show["duration_s"], 2700);
    assert_eq!(show["duration_scope"], "typical_episode");
}

#[tokio::test]
async fn not_found_mismatch_and_unsafe_values_follow_reference() {
    let r = rig(true, false);
    // 404 → not_found, cached with no retry.
    r.net
        .on("api.themoviedb.org/3/movie/1", status_reply(404, vec![]));
    let got = r
        .service
        .enrich(&r.s.db, "a", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(got, json!({"status": "not_found", "provider": "tmdb"}));
    // A different id in the body → invalid_response, cached 15 min as unavailable.
    r.net
        .on("api.themoviedb.org/3/movie/2", json_reply(json!({"id": 3})));
    let got = r
        .service
        .enrich(&r.s.db, "b", &tmdb_target("movie", &[2]))
        .await
        .unwrap();
    assert_eq!(
        got,
        json!({"status": "unavailable", "provider": "tmdb", "reason": "invalid_response"})
    );
    let entry = kapi_store::media::cached(&r.s.db, "b").unwrap().unwrap();
    assert_eq!(entry.retry_at, 1_700_000_900.0);
    // Within 15 minutes: cached; after: fetched again.
    let calls = r.net.count();
    r.service
        .enrich(&r.s.db, "b", &tmdb_target("movie", &[2]))
        .await
        .unwrap();
    assert_eq!(r.net.count(), calls);
    *r.time.unix.lock().unwrap() += 901.0;
    r.net
        .set("api.themoviedb.org/3/movie/2", json_reply(json!({"id": 2})));
    let got = r
        .service
        .enrich(&r.s.db, "b", &tmdb_target("movie", &[2]))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    // A poster path that is not exactly `/[A-Za-z0-9]+.(jpg|png)` is refused before any fetch.
    for (id, poster) in [
        (4, "/../x.jpg"),
        (5, "/a/b.jpg"),
        (6, "/a.gif"),
        (8, "https://evil/x.jpg"),
    ] {
        r.net.on(
            &format!("api.themoviedb.org/3/movie/{id}"),
            json_reply(json!({"id": id, "poster_path": poster})),
        );
        let got = r
            .service
            .enrich(&r.s.db, &format!("p{id}"), &tmdb_target("movie", &[id]))
            .await
            .unwrap();
        assert_eq!(got["reason"], "unsafe_url", "{poster}");
    }
    assert!(!r
        .net
        .urls()
        .iter()
        .any(|u| u.contains("evil") || u.contains("image.tmdb.org")));
}

#[tokio::test]
async fn a_disabled_provider_makes_no_request_and_is_a_job_error() {
    let r = rig(false, true);
    let err = r
        .service
        .enrich(&r.s.db, "x", &tmdb_target("movie", &[1]))
        .await
        .unwrap_err();
    assert_eq!(err, JobError::Other("disabled"));
    assert_eq!(r.net.count(), 0);
    assert!(kapi_store::media::cached(&r.s.db, "x").unwrap().is_none());
    // An unsupported target shape never reaches the network either.
    let err = r
        .service
        .enrich(&r.s.db, "y", &json!({"provider": "tmdb"}))
        .await
        .unwrap_err();
    assert_eq!(err, JobError::Other("unsupported_content"));
}

#[tokio::test]
async fn response_budgets_are_enforced_on_the_wire() {
    let r = rig(true, false);
    let mut big = json_reply(json!({"id": 1}));
    big.headers.push(("content-length", "262145".into()));
    r.net.on("api.themoviedb.org/3/movie/1", big);
    let mut gz = json_reply(json!({"id": 2}));
    gz.headers.push(("content-encoding", "gzip".into()));
    r.net.on("api.themoviedb.org/3/movie/2", gz);
    let mut plus = json_reply(json!({"id": 3}));
    plus.headers.push(("content-length", "+5".into()));
    r.net.on("api.themoviedb.org/3/movie/3", plus);
    r.net.on(
        "api.themoviedb.org/3/movie/4",
        Reply {
            status: 200,
            headers: vec![("content-type", "text/html".into())],
            body: b"{}".to_vec(),
        },
    );
    r.net.on(
        "api.themoviedb.org/3/movie/5",
        Reply {
            status: 200,
            headers: vec![("content-type", "application/json".into())],
            body: vec![b' '; 262_145],
        },
    );
    r.net.on(
        "api.themoviedb.org/3/movie/6",
        Reply {
            status: 200,
            headers: vec![("content-type", "application/json".into())],
            body: b"[1]".to_vec(),
        },
    );
    r.net
        .on("api.themoviedb.org/3/movie/7", status_reply(500, vec![]));
    for (id, reason) in [
        (1, "response_limit"),
        (2, "response_limit"),
        (3, "response_limit"),
        (4, "invalid_response"),
        (5, "response_limit"),
        (6, "invalid_response"),
        (7, "upstream_error"),
    ] {
        let got = r
            .service
            .enrich(&r.s.db, &format!("k{id}"), &tmdb_target("movie", &[id]))
            .await
            .unwrap();
        assert_eq!(got["reason"], reason, "movie {id}");
    }
}

#[tokio::test]
async fn an_oversized_or_wrongly_typed_image_is_invalid_and_never_decoded() {
    let r = rig(true, false);
    r.net.on(
        "api.themoviedb.org/3/movie/9",
        json_reply(json!({"id": 9, "poster_path": "/p.jpg"})),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/p.jpg",
        image_reply("image/gif", b"GIF89a"),
    );
    let got = r
        .service
        .enrich(&r.s.db, "g", &tmdb_target("movie", &[9]))
        .await
        .unwrap();
    assert_eq!(got["reason"], "invalid_image");
    assert_eq!(*r.codec.1.lock().unwrap(), 0);
}

#[tokio::test]
async fn tmdb_test_reports_ok_reason_and_the_shared_backoff() {
    let r = rig(true, false);
    r.net.on(
        "api.themoviedb.org/3/authentication",
        json_reply(json!({"success": true})),
    );
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap(),
        json!({"ok": true})
    );
    r.net.set(
        "api.themoviedb.org/3/authentication",
        json_reply(json!({"success": false})),
    );
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap(),
        json!({"ok": false})
    );
    r.net.set(
        "api.themoviedb.org/3/authentication",
        status_reply(401, vec![]),
    );
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap(),
        json!({"ok": false, "reason": "upstream_error"})
    );
    // 429 with a small Retry-After is raised to 60 s; while it lasts every job is refused.
    r.net.set(
        "api.themoviedb.org/3/authentication",
        status_reply(429, vec![("retry-after", "5".into())]),
    );
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap(),
        json!({"ok": false, "reason": "rate_limited"})
    );
    let calls = r.net.count();
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap_err(),
        JobError::RateLimited
    );
    // enrich during the window is recorded as unavailable/rate_limited (the reference: inside the try).
    let got = r
        .service
        .enrich(&r.s.db, "z", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(got["reason"], "rate_limited");
    assert_eq!(r.net.count(), calls);
    *r.time.mono.lock().unwrap() += 61.0;
    r.net.set(
        "api.themoviedb.org/3/authentication",
        json_reply(json!({"success": true})),
    );
    assert_eq!(
        r.service.test_tmdb(&r.s.db).await.unwrap(),
        json!({"ok": true})
    );
}

fn album_routes(r: &Rig) {
    r.net.on(
        "musicbrainz.org/ws/2/release",
        json_reply(json!({"releases": [
            {"id": "ffffffff-ffff-ffff-ffff-ffffffffffff", "title": "Other",
             "artist-credit": [{"name": "Someone"}]},
            {"id": UUID.to_uppercase(), "title": "OK Computer",
             "artist-credit": [{"name": "Radio", "joinphrase": ""}, {"artist": {"name": "head"}}]}]})),
    );
    r.net.on(
        &format!("musicbrainz.org/ws/2/release/{UUID}"),
        json_reply(
            json!({"id": UUID, "title": "OK  Computer", "genres": [{"name": "rock"}],
            "artist-credit": [{"name": "Radio"}, {"artist": {"name": "head"}}]}),
        ),
    );
}

#[tokio::test]
async fn album_is_matched_by_normalized_title_and_artist_and_the_cover_follows_a_redirect() {
    let r = rig(false, true);
    album_routes(&r);
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(
            307,
            vec![(
                "location",
                format!("https://archive.org/download/mbid-{UUID}/mbid-{UUID}-123-500.jpg"),
            )],
        ),
    );
    r.net.on(
        &format!("archive.org/download/mbid-{UUID}/mbid-{UUID}-123-500.jpg"),
        status_reply(
            302,
            vec![(
                "location",
                format!("https://s3.us.archive.org/mbid-{UUID}/mbid-{UUID}-123.jpg"),
            )],
        ),
    );
    r.net.on(
        &format!("s3.us.archive.org/mbid-{UUID}/mbid-{UUID}-123.jpg"),
        image_reply("image/jpeg", JPEG_HEAD),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["release_mbid"], UUID);
    assert_eq!(got["genres"], json!(["rock"]));
    assert_eq!(got["cover_source"], "coverartarchive");
    assert_eq!(got["artist_image"], Value::Null);
    let first = r.net.urls().remove(0);
    let query = url::Url::parse(&first).unwrap();
    let pairs: HashMap<_, _> = query.query_pairs().into_owned().collect();
    assert_eq!(
        pairs["query"],
        r#"release:"ok computer" AND artist:"radiohead""#
    );
    assert_eq!(
        (pairs["fmt"].as_str(), pairs["limit"].as_str()),
        ("json", "5")
    );
    // MusicBrainz and the archive are paced one second apart (3 paced calls after the first).
    assert_eq!(r.time.slept.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn lucene_syntax_in_names_is_escaped() {
    let r = rig(false, true);
    r.net
        .on("musicbrainz.org/ws/2/recording", status_reply(404, vec![]));
    r.service
        .enrich(&r.s.db, "q", &music_target(r#"a"b\c"#, "x:(y) OR z", ""))
        .await
        .unwrap();
    let url = url::Url::parse(&r.net.urls()[0]).unwrap();
    let query = url
        .query_pairs()
        .find(|(k, _)| k == "query")
        .unwrap()
        .1
        .into_owned();
    assert_eq!(query, r#"recording:"x\:\(y\) OR z" AND artist:"a\"b\\c""#);
}

#[tokio::test]
async fn recording_uses_the_first_matching_release_and_mismatches_are_not_found() {
    let r = rig(false, true);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        json_reply(
            json!({"recordings": [{"title": "Song", "artist-credit": [{"name": "Band"}],
            "releases": [{"id": UUID, "artist-credit": [{"name": "Different"}]},
                         {"id": UUID}]}]}),
        ),
    );
    r.net.on(
        &format!("musicbrainz.org/ws/2/release/{UUID}"),
        json_reply(json!({"id": UUID, "artist-credit": [{"name": "Band"}]})),
    );
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(404, vec![]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "r", &music_target("band", "song", ""))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert!(got.get("image_kind").is_none());
    // Wrong artist → not_found without a detail request.
    let before = r.net.count();
    let got = r
        .service
        .enrich(&r.s.db, "n", &music_target("nobody", "song", ""))
        .await
        .unwrap();
    assert_eq!(got["status"], "not_found");
    assert_eq!(r.net.count(), before + 1);
    // A detail whose id or artist differs is an invalid response.
    r.net.set(
        &format!("musicbrainz.org/ws/2/release/{UUID}"),
        json_reply(json!({"id": "00000000-0000-0000-0000-000000000000"})),
    );
    let got = r
        .service
        .enrich(&r.s.db, "d", &music_target("band", "song", ""))
        .await
        .unwrap();
    assert_eq!(got["reason"], "invalid_response");
}

#[tokio::test]
async fn a_cover_redirect_to_another_release_or_host_is_refused() {
    for location in [
        format!("https://evil.example/mbid-{UUID}/mbid-{UUID}-1.jpg"),
        "https://archive.org/download/mbid-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee/mbid-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee-1.jpg".to_owned(),
        format!("http://archive.org/download/mbid-{UUID}/mbid-{UUID}-1.jpg"),
        format!("https://archive.org:8443/download/mbid-{UUID}/mbid-{UUID}-1.jpg"),
        format!("https://archive.org/download/mbid-{UUID}/mbid-{UUID}-1.jpg?x=1"),
        format!("https://user@archive.org/download/mbid-{UUID}/mbid-{UUID}-1.jpg"),
        "https://api.themoviedb.org/3/movie/1".to_string(),
    ] {
        let r = rig(false, true);
        album_routes(&r);
        r.net.on(&format!("coverartarchive.org/release/{UUID}/front"), status_reply(302, vec![("location", location.clone())]));
        let got = r.service.enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer")).await.unwrap();
        assert_eq!(got["reason"], "unsafe_url", "{location}");
        assert!(!r.net.urls().iter().any(|u| u.contains("evil") || u.contains("8443") || u.starts_with("http://")));
    }
    // A redirect from a non-image fetch (TMDB API) is never followed.
    let r = rig(true, false);
    r.net.on(
        "api.themoviedb.org/3/movie/1",
        status_reply(302, vec![("location", "https://archive.org/x".into())]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "t", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(got["reason"], "unsafe_url");
}

#[tokio::test]
async fn redirect_chains_are_bounded() {
    let r = rig(false, true);
    album_routes(&r);
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(302, vec![("location", format!("/release/{UUID}/front"))]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["reason"], "unsafe_url");
}

#[tokio::test]
async fn pacing_refuses_to_wait_over_two_seconds() {
    let r = rig(false, true);
    r.net
        .on("musicbrainz.org/ws/2/recording", status_reply(404, vec![]));
    r.service
        .enrich(&r.s.db, "a", &music_target("x", "y", ""))
        .await
        .unwrap();
    assert!(r.time.slept.lock().unwrap().is_empty());
    *r.time.mono.lock().unwrap() -= 0.5; // 1.5 s of pacing left → waits
    r.service
        .enrich(&r.s.db, "b", &music_target("x", "z", ""))
        .await
        .unwrap();
    assert_eq!(r.time.slept.lock().unwrap().len(), 1);
    *r.time.mono.lock().unwrap() -= 3.0; // 3.5 s left → refuses
    let got = r
        .service
        .enrich(&r.s.db, "c", &music_target("x", "w", ""))
        .await
        .unwrap();
    assert_eq!(got["reason"], "rate_limited");
}

#[test]
fn only_global_addresses_are_dialled() {
    for ok in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
        assert!(is_global(ok.parse().unwrap()), "{ok}");
    }
    for bad in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "198.18.0.1",
        "192.0.2.1",
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "2001:db8::1",
    ] {
        assert!(!is_global(bad.parse().unwrap()), "{bad}");
    }
}

#[tokio::test]
async fn the_cache_is_bounded_by_entries() {
    let r = rig(true, false);
    r.net
        .on("api.themoviedb.org/3/movie/1", status_reply(404, vec![]));
    r.s.db
        .transaction(|c| {
            for i in 0..kapi_store::media::MAX_ENTRIES {
                c.execute(
                    "INSERT INTO media_cache (content_id, metadata_json) VALUES (?, '{}')",
                    [format!("filler{i}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let err = r
        .service
        .enrich(&r.s.db, "new", &tmdb_target("movie", &[1]))
        .await
        .unwrap_err();
    assert_eq!(err, JobError::Other("cache"));
}

#[test]
fn the_url_allowlist_is_exact() {
    let ok = [
        "https://api.themoviedb.org/3/authentication",
        "https://api.themoviedb.org/3/configuration",
        "https://api.themoviedb.org/3/movie/603",
        "https://api.themoviedb.org/3/tv/7",
        "https://api.themoviedb.org/3/tv/7/season/0",
        "https://api.themoviedb.org/3/tv/7/season/2/episode/3",
        "https://image.tmdb.org/t/p/w500/abc123.jpg",
        "https://image.tmdb.org/t/p/w500/abc123.png",
        "https://musicbrainz.org/ws/2/recording",
        "https://musicbrainz.org/ws/2/release",
        "https://musicbrainz.org/ws/2/release/11111111-2222-3333-4444-555555555555",
        "https://musicbrainz.org/ws/2/artist/11111111-2222-3333-4444-555555555555",
        "https://coverartarchive.org/release/11111111-2222-3333-4444-555555555555/front",
        "https://ws.audioscrobbler.com/2.0/",
    ];
    for url in ok {
        assert!(url_allowed(url, false), "{url}");
    }
    let bad = [
        "http://api.themoviedb.org/3/movie/603",
        "https://api.themoviedb.org/3/movie/0",
        "https://api.themoviedb.org/3/movie/603/",
        "https://api.themoviedb.org/3/movie/603?x=1",
        "https://api.themoviedb.org/3/movie/603#f",
        "https://api.themoviedb.org:443/3/movie/603",
        "https://user@api.themoviedb.org/3/movie/603",
        "https://API.themoviedb.org/3/movie/603",
        "https://evil.example/3/movie/603",
        "https://api.themoviedb.org.evil.example/3/movie/603",
        "https://api.themoviedb.org/3/account",
        "https://image.tmdb.org/t/p/original/abc.jpg",
        "https://image.tmdb.org/t/p/w500/a/b.jpg",
        "https://image.tmdb.org/t/p/w500/abc.gif",
        "https://musicbrainz.org/ws/2/artist",
        "https://musicbrainz.org/ws/2/release/NOT-A-UUID",
        "https://coverartarchive.org/release/11111111-2222-3333-4444-555555555555/back",
        "https://example.com/",
        "https://musicbrainz.org/ws/2/release/11111111-2222-3333-4444-555555555555 ",
        "ftp://musicbrainz.org/ws/2/release",
        "https://ws.audioscrobbler.com/2.0",
        "https://ws.audioscrobbler.com/2.0/?method=x",
        "https://ws.audioscrobbler.com/1.0/",
        "https://ws.audioscrobbler.com:443/2.0/",
        "https://audioscrobbler.com/2.0/",
        "https://last.fm/2.0/",
    ];
    for url in bad {
        assert!(!url_allowed(url, false), "{url}");
    }
    // Redirect targets: only the cover CDNs, never an API host.
    let cdn = "https://archive.org/download/mbid-11111111-2222-3333-4444-555555555555/mbid-11111111-2222-3333-4444-555555555555-12-250.jpg";
    let s3 = "https://s3.us.archive.org/mbid-11111111-2222-3333-4444-555555555555/mbid-11111111-2222-3333-4444-555555555555-12.jpg";
    assert!(url_allowed(cdn, true) && url_allowed(s3, true));
    assert!(!url_allowed("https://api.themoviedb.org/3/movie/603", true));
    assert!(!url_allowed("https://ws.audioscrobbler.com/2.0/", true));
    assert!(!url_allowed(&cdn.replace("-250.jpg", "-300.jpg"), true));
    // Original files keep their stored format (artwork-redirect: `<id>.<image_type.suffix>`).
    for ext in ["jpg", "png", "gif"] {
        assert!(
            url_allowed(&cdn.replace("-250.jpg", &format!(".{ext}")), true),
            "{ext}"
        );
    }
    // `_thumb<size>` names (what `/front-<size>` redirects to) are no longer requested.
    for bad in [
        "_thumb500.jpg",
        "_thumb1200.jpg",
        ".webp",
        ".jpg.png",
        "_thumb500-500.jpg",
        "-500.svg",
    ] {
        assert!(!url_allowed(&cdn.replace("-250.jpg", bad), true), "{bad}");
    }
    let caa = "https://coverartarchive.org/release/11111111-2222-3333-4444-555555555555";
    assert!(url_allowed(&format!("{caa}/front"), false));
    for bad in [
        "front-250",
        "front-500",
        "front-300",
        "front-1200",
        "front-500/",
        "back-500",
        "front-500x",
    ] {
        assert!(!url_allowed(&format!("{caa}/{bad}"), false), "{bad}");
    }
}

/// P.8a: every record the service can produce satisfies the documented `MediaMetadata` /
/// `MediaTestResult` schemas (`spec/openapi/kapi.json`).
#[tokio::test]
async fn produced_records_satisfy_the_documented_schemas() {
    let contract = contract::Contract::load();
    let metadata = |value: &Value| contract.check_schema("MediaMetadata", value);
    let r = rig(true, true);
    r.net.on(
        "api.themoviedb.org/3/movie/603",
        json_reply(
            json!({"id": 603, "runtime": 136, "genres": [{"name": "Action"}],
                          "poster_path": "/abc123.jpg"}),
        ),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/abc123.jpg",
        image_reply("image/jpeg", b"jpegdata"),
    );
    r.net.on(
        "api.themoviedb.org/3/movie/604",
        json_reply(json!({"id": 604, "runtime": 0})),
    );
    r.net
        .on("api.themoviedb.org/3/movie/1", status_reply(404, vec![]));
    r.net
        .on("api.themoviedb.org/3/movie/2", json_reply(json!({"id": 3})));
    r.net.on(
        "api.themoviedb.org/3/tv/7",
        json_reply(json!({"id": 7, "poster_path": "/show.png", "episode_run_time": [45]})),
    );
    r.net.on(
        "api.themoviedb.org/3/tv/7/season/2/episode/3",
        json_reply(json!({"season_number": 2, "episode_number": 3, "runtime": 50})),
    );
    r.net.on(
        "image.tmdb.org/t/p/w500/show.png",
        image_reply("image/png", b"p"),
    );
    for (key, target) in [
        ("poster", tmdb_target("movie", &[603])),
        ("bare", tmdb_target("movie", &[604])),
        ("missing", tmdb_target("movie", &[1])),
        ("mismatch", tmdb_target("movie", &[2])),
        ("episode", tmdb_target("episode", &[7, 2, 3])),
    ] {
        let got = r.service.enrich(&r.s.db, key, &target).await.unwrap();
        metadata(&got);
    }
    album_routes(&r);
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        image_reply("image/jpeg", JPEG_HEAD),
    );
    let got = r
        .service
        .enrich(
            &r.s.db,
            "album",
            &music_target("radiohead", "", "ok computer"),
        )
        .await
        .unwrap();
    assert_eq!(got["cover_source"], "coverartarchive");
    metadata(&got);
    let got = r
        .service
        .enrich(
            &r.s.db,
            "nobody",
            &music_target("nobody", "", "ok computer"),
        )
        .await
        .unwrap();
    assert_eq!(got["status"], "not_found");
    metadata(&got);
    // The stored form (what `GET /v1/media/events/{id}` serves) is the same record.
    let cached = kapi_store::media::cached(&r.s.db, "poster")
        .unwrap()
        .unwrap();
    metadata(&cached.metadata);
    // The connection test.
    r.net.on(
        "api.themoviedb.org/3/authentication",
        json_reply(json!({"success": true})),
    );
    let ok = r.service.test_tmdb(&r.s.db).await.unwrap();
    contract.check_schema("MediaTestResult", &ok);
    r.net.set(
        "api.themoviedb.org/3/authentication",
        status_reply(401, vec![]),
    );
    let bad = r.service.test_tmdb(&r.s.db).await.unwrap();
    contract.check_schema("MediaTestResult", &bad);
}

// ---- Last.fm cover fallback ------------------------------------------------------------------

const HASH: &str = "0123456789abcdef0123456789abcdef";
const LASTFM: &str = "ws.audioscrobbler.com/2.0/";

fn with_lastfm_key(r: &Rig) {
    r.s.db
        .transaction(|c| c.set_secret(LASTFM_SECRET_NAME, "synthetic-lastfm-key"))
        .unwrap();
}
fn lastfm_album(images: Value) -> Reply {
    json_reply(json!({"album": {"name": "OK Computer", "image": images}}))
}
fn cdn(size: &str, file: &str) -> String {
    format!("https://lastfm.freetls.fastly.net/i/u/{size}/{file}")
}
fn no_cover_art(r: &Rig) {
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(404, vec![]),
    );
}
fn lastfm_requests(r: &Rig) -> Vec<url::Url> {
    r.net
        .urls()
        .iter()
        .map(|u| url::Url::parse(u).unwrap())
        .filter(|u| u.host_str() == Some("ws.audioscrobbler.com"))
        .collect()
}

#[test]
fn lastfm_image_urls_reduce_to_a_validated_file_name() {
    let good = format!("{HASH}.png");
    for url in [
        cdn("300x300", &good),
        cdn("174s", &good),
        cdn("ar0", &good),
        format!("https://lastfm.freetls.fastly.net/i/u/{good}"),
        format!("https://lastfm-img2.akamaized.net/i/u/300x300/{good}"),
    ] {
        assert_eq!(
            lastfm_image_file(&url).as_deref(),
            Some(good.as_str()),
            "{url}"
        );
    }
    let placeholder = format!("{LASTFM_PLACEHOLDER}.png");
    for url in [
        cdn("300x300", &placeholder),
        format!("http://lastfm.freetls.fastly.net/i/u/300x300/{good}"),
        format!("https://evil.example/i/u/300x300/{good}"),
        format!("https://lastfm.freetls.fastly.net.evil.example/i/u/300x300/{good}"),
        format!("https://user@lastfm.freetls.fastly.net/i/u/300x300/{good}"),
        format!("https://lastfm.freetls.fastly.net:8443/i/u/300x300/{good}"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/{good}?x=1"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/{good}#f"),
        format!("https://lastfm.freetls.fastly.net/i/u/999x999/{good}"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/../{good}"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/%2e%2e/{good}"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/./{good}"),
        format!("https://lastfm.freetls.fastly.net/x/u/300x300/{good}"),
        format!("https://lastfm.freetls.fastly.net/i/u/300x300/{HASH}.svg"),
        "https://lastfm.freetls.fastly.net/i/u/300x300/ABCDEF0123456789ABCDEF0123456789.png"
            .to_string(),
        "https://lastfm.freetls.fastly.net/i/u/300x300/short.png".to_string(),
        String::new(),
    ] {
        assert_eq!(lastfm_image_file(&url), None, "{url}");
    }
    assert!(lastfm_file_ok(&good) && !lastfm_file_ok(&placeholder));
}

#[tokio::test]
async fn lastfm_covers_a_release_that_cover_art_archive_lacks() {
    let r = rig(false, true);
    with_lastfm_key(&r);
    album_routes(&r);
    no_cover_art(&r);
    // artist images and the placeholder star are never taken; the next size is
    r.net.on(
        LASTFM,
        lastfm_album(json!([
            {"#text": cdn("34s", &format!("{HASH}.png")), "size": "small"},
            {"#text": cdn("300x300", &format!("{LASTFM_PLACEHOLDER}.png")), "size": "extralarge"},
            {"#text": cdn("174s", &format!("{HASH}.png")), "size": "large"},
        ])),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["release_mbid"], UUID);
    assert_eq!(got["cover_source"], "lastfm");
    assert_eq!(got["lastfm_image"], format!("{HASH}.png"));
    assert!(got.get("image_kind").is_none(), "no blob was kept");
    let calls = lastfm_requests(&r);
    assert_eq!(calls.len(), 1);
    let pairs: HashMap<_, _> = calls[0].query_pairs().into_owned().collect();
    assert_eq!(pairs["method"], "album.getInfo");
    assert_eq!(pairs["artist"], "radiohead");
    assert_eq!(pairs["album"], "ok computer");
    assert_eq!(pairs["format"], "json");
    assert_eq!(pairs["api_key"], "synthetic-lastfm-key");
    // The Last.fm key goes to the Last.fm API host only; the TMDB token never does.
    for (url, headers) in r.net.seen.lock().unwrap().iter() {
        let host = url::Url::parse(url).unwrap();
        assert_eq!(
            url.contains("synthetic-lastfm-key"),
            host.host_str() == Some("ws.audioscrobbler.com"),
            "{url}"
        );
        assert!(headers.get("authorization").is_none(), "{url}");
    }
    // Cached: the second call neither searches nor asks Last.fm again.
    let before = r.net.count();
    r.service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(r.net.count(), before);
}

#[tokio::test]
async fn lastfm_also_covers_an_album_musicbrainz_does_not_know() {
    let r = rig(false, true);
    with_lastfm_key(&r);
    r.net.on(
        "musicbrainz.org/ws/2/release",
        json_reply(json!({"releases": []})),
    );
    r.net.on(
        LASTFM,
        lastfm_album(
            json!([{"#text": cdn("300x300", &format!("{HASH}.jpg")), "size": "extralarge"}]),
        ),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("obscure", "", "rare album"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["cover_source"], "lastfm");
    assert_eq!(got["lastfm_image"], format!("{HASH}.jpg"));
    assert!(got.get("release_mbid").is_none());
}

#[tokio::test]
async fn lastfm_is_not_asked_when_the_archive_has_a_cover_without_a_key_or_for_tracks() {
    // the archive has the cover: no Last.fm request even with a key
    let r = rig(false, true);
    with_lastfm_key(&r);
    album_routes(&r);
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        image_reply("image/jpeg", JPEG_HEAD),
    );
    let got = r
        .service
        .enrich(&r.s.db, "a", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["cover_source"], "coverartarchive");
    assert!(lastfm_requests(&r).is_empty());
    // no key: no request, no cover source
    let r = rig(false, true);
    album_routes(&r);
    no_cover_art(&r);
    let got = r
        .service
        .enrich(&r.s.db, "b", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert!(got.get("cover_source").is_none());
    assert!(lastfm_requests(&r).is_empty());
    // a track without an album: `album.getInfo` has nothing to ask
    let r = rig(false, true);
    with_lastfm_key(&r);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        json_reply(json!({"recordings": []})),
    );
    let got = r
        .service
        .enrich(&r.s.db, "c", &music_target("artist", "some track", ""))
        .await
        .unwrap();
    assert_eq!(got["status"], "not_found");
    assert!(lastfm_requests(&r).is_empty());
}

#[tokio::test]
async fn lastfm_without_a_usable_cover_changes_nothing_and_faults_are_retried() {
    for reply in [
        // only the placeholder
        lastfm_album(
            json!([{"#text": cdn("300x300", &format!("{LASTFM_PLACEHOLDER}.png")), "size": "extralarge"}]),
        ),
        // unknown album, hostile URLs, odd shapes
        json_reply(json!({"error": 6, "message": "Album not found"})),
        status_reply(404, vec![]),
        lastfm_album(
            json!([{"#text": "https://evil.example/i/u/300x300/0123456789abcdef0123456789abcdef.png", "size": "extralarge"}]),
        ),
        json_reply(json!({"album": {"image": "x"}})),
        json_reply(json!({"album": {}})),
    ] {
        let r = rig(false, true);
        with_lastfm_key(&r);
        album_routes(&r);
        no_cover_art(&r);
        r.net.on(LASTFM, reply);
        let got = r
            .service
            .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["status"], "ready");
        assert!(got.get("cover_source").is_none(), "{got}");
    }
    // Last.fm's rate limit and a server fault: the whole entry is `unavailable` (retried later)
    for (reply, reason) in [
        (
            json_reply(json!({"error": 29, "message": "Rate Limit Exceeded"})),
            "rate_limited",
        ),
        (status_reply(500, vec![]), "upstream_error"),
    ] {
        let r = rig(false, true);
        with_lastfm_key(&r);
        album_routes(&r);
        no_cover_art(&r);
        r.net.on(LASTFM, reply);
        let got = r
            .service
            .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["status"], "unavailable");
        assert_eq!(got["reason"], reason);
        let entry = kapi_store::media::cached(&r.s.db, "m").unwrap().unwrap();
        assert!(entry.retry_at > 0.0);
    }
}

// ---- Internet Archive data nodes, diagnosis, retry and the default agent ----------------------

const COVER: &str = "mbid-11111111-2222-3333-4444-555555555555-123.jpg";

fn chain_to(r: &Rig, node_url: &str) {
    let route = |url: &str| {
        url.trim_start_matches("https://")
            .split('?')
            .next()
            .unwrap()
            .to_owned()
    };
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(
            307,
            vec![(
                "location",
                format!("https://archive.org/download/mbid-{UUID}/{COVER}"),
            )],
        ),
    );
    r.net.on(
        &format!("archive.org/download/mbid-{UUID}/{COVER}"),
        status_reply(302, vec![("location", node_url.to_owned())]),
    );
    r.net
        .on(&route(node_url), image_reply("image/jpeg", JPEG_HEAD));
}

#[tokio::test]
async fn the_full_cover_chain_ends_on_an_internet_archive_data_node() {
    for node in [
        "ia800204.us.archive.org/12/items",
        "dn721601.ca.archive.org/0/items",
        "ia1.us.archive.org/1/items",
    ] {
        let r = rig(false, true);
        album_routes(&r);
        chain_to(&r, &format!("https://{node}/mbid-{UUID}/{COVER}"));
        let got = r
            .service
            .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["status"], "ready", "{node}");
        assert_eq!(got["cover_source"], "coverartarchive", "{node}");
        assert!(got.get("rejected_host").is_none());
    }
}

#[tokio::test]
async fn bad_data_nodes_and_paths_are_refused_with_only_the_host_reported() {
    let good = format!("mbid-{UUID}/{COVER}");
    let other = "mbid-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let cases: Vec<(String, &str)> = vec![
        (
            format!("https://ia1.evil.org/1/items/{good}"),
            "ia1.evil.org",
        ),
        (
            format!("https://ia1.us.archive.org.evil/1/items/{good}"),
            "ia1.us.archive.org.evil",
        ),
        (
            format!("https://x.ia1.us.archive.org/1/items/{good}"),
            "x.ia1.us.archive.org",
        ),
        (
            format!("https://ia.us.archive.org/1/items/{good}"),
            "ia.us.archive.org",
        ),
        (
            format!("https://ia123456789.us.archive.org/1/items/{good}"),
            "ia123456789.us.archive.org",
        ),
        (
            format!("https://ia1.eu.archive.org/1/items/{good}"),
            "ia1.eu.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org:8443/1/items/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org:443/1/items/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://user:pw@ia1.us.archive.org/1/items/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/{other}/{other}-123.jpg"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/mbid-{UUID}/mbid-{other}-123.jpg"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/mbid-{UUID}/other.jpg"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/mbid-{UUID}/../{COVER}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/mbid-{UUID}/%2e%2e/{COVER}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/x/items/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1234567/items/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/files/{good}"),
            "ia1.us.archive.org",
        ),
        (
            format!("https://ia1.us.archive.org/1/items/{good}?x=1"),
            "ia1.us.archive.org",
        ),
        (
            format!("http://ia1.us.archive.org/1/items/{good}"),
            "ia1.us.archive.org",
        ),
    ];
    for (location, host) in cases {
        let r = rig(false, true);
        album_routes(&r);
        r.net.on(
            &format!("coverartarchive.org/release/{UUID}/front"),
            status_reply(
                307,
                vec![(
                    "location",
                    format!("https://archive.org/download/mbid-{UUID}/{COVER}"),
                )],
            ),
        );
        r.net.on(
            &format!("archive.org/download/mbid-{UUID}/{COVER}"),
            status_reply(302, vec![("location", location.clone())]),
        );
        let got = r
            .service
            .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["reason"], "unsafe_url", "{location}");
        assert_eq!(got["rejected_host"], host, "{location}");
        let text = got.to_string();
        assert!(
            !text.contains("items") && !text.contains("mbid") && !text.contains("user"),
            "{text}"
        );
        assert!(
            !r.net
                .urls()
                .iter()
                .any(|u| u.contains("evil") || u.contains("8443") || u.starts_with("http://")),
            "{location}"
        );
    }
}

#[tokio::test]
async fn a_data_node_is_never_a_first_request_and_never_redirects() {
    let node = format!("https://ia1.us.archive.org/1/items/mbid-{UUID}/{COVER}");
    assert!(url_allowed(&node, true));
    assert!(!url_allowed(&node, false));
    assert!(!url_allowed(&node.replace("ia1.us", "ia1.us.evil"), true));
    // the node answering with a redirect (even to itself) ends the chain
    let r = rig(false, true);
    album_routes(&r);
    chain_to(&r, &node);
    r.net.set(
        &format!("ia1.us.archive.org/1/items/mbid-{UUID}/{COVER}"),
        status_reply(302, vec![("location", node.clone())]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["reason"], "unsafe_url");
    // more than three redirects: the fourth hop is refused and its target host named
    let r = rig(false, true);
    album_routes(&r);
    let archive = format!("https://archive.org/download/mbid-{UUID}/{COVER}");
    let s3 = format!("https://s3.us.archive.org/mbid-{UUID}/{COVER}");
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(307, vec![("location", archive.clone())]),
    );
    r.net.on(
        &format!("archive.org/download/mbid-{UUID}/{COVER}"),
        status_reply(302, vec![("location", s3.clone())]),
    );
    r.net.on(
        &format!("s3.us.archive.org/mbid-{UUID}/{COVER}"),
        status_reply(302, vec![("location", archive)]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["reason"], "unsafe_url");
    assert_eq!(got["rejected_host"], "s3.us.archive.org");
}

#[tokio::test]
async fn a_merged_release_redirect_to_another_uuid_is_not_followed() {
    let r = rig(false, true);
    album_routes(&r);
    let moved = "99999999-2222-3333-4444-555555555555";
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(
            307,
            vec![(
                "location",
                format!("https://coverartarchive.org/release/{moved}/front"),
            )],
        ),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["reason"], "unsafe_url");
    assert_eq!(got["rejected_host"], "coverartarchive.org");
}

#[tokio::test]
async fn not_found_is_asked_again_after_a_week_and_a_new_lastfm_key_reopens_covers() {
    let r = rig(true, true);
    r.net
        .on("api.themoviedb.org/3/movie/1", status_reply(404, vec![]));
    r.service
        .enrich(&r.s.db, "a", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    let entry = kapi_store::media::cached(&r.s.db, "a").unwrap().unwrap();
    assert_eq!(entry.retry_at, 1_700_000_000.0 + 7.0 * 86_400.0);
    let calls = r.net.count();
    r.service
        .enrich(&r.s.db, "a", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(r.net.count(), calls, "cached inside the week");
    *r.time.unix.lock().unwrap() += 7.0 * 86_400.0 + 1.0;
    r.service
        .enrich(&r.s.db, "a", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(r.net.count(), calls + 1);

    // music: no Last.fm key then, a key now
    album_routes(&r);
    no_cover_art(&r);
    let target = music_target("radiohead", "", "ok computer");
    let got = r.service.enrich(&r.s.db, "m", &target).await.unwrap();
    assert_eq!(
        (got["status"].as_str(), got["lastfm"].as_bool()),
        (Some("ready"), Some(false))
    );
    let calls = r.net.count();
    r.service.enrich(&r.s.db, "m", &target).await.unwrap();
    assert_eq!(r.net.count(), calls, "no key: still cached");
    with_lastfm_key(&r);
    r.net.on(
        LASTFM,
        lastfm_album(
            json!([{"#text": cdn("300x300", &format!("{HASH}.png")), "size": "extralarge"}]),
        ),
    );
    let got = r.service.enrich(&r.s.db, "m", &target).await.unwrap();
    assert_eq!(got["cover_source"], "lastfm");
    assert_eq!(got["lastfm"], true);
}

#[tokio::test]
async fn an_empty_user_agent_falls_back_to_the_default_contact_agent() {
    let r = rig(false, true);
    r.s.db
        .transaction(|c| {
            c.put_setting_json(
                "media.config",
                &json!({"tmdb_enabled": false, "music_enabled": true, "user_agent": ""}),
            )
        })
        .unwrap();
    r.net
        .on("musicbrainz.org/ws/2/release", status_reply(404, vec![]));
    r.service
        .enrich(&r.s.db, "m", &music_target("a", "", "b"))
        .await
        .unwrap();
    let seen = r.net.seen.lock().unwrap();
    let agent = seen[0].1.get("user-agent").unwrap();
    assert_eq!(agent, kapi_sources::media::DEFAULT_AGENT);
    assert!(
        agent.starts_with("kapi/") && agent.ends_with(" (https://github.com/BnSirius/kapi)"),
        "{agent}"
    );
}

// ---- rate-limit diagnosis and per-family windows -------------------------------------------

fn cover_route(r: &Rig, reply: Reply) {
    r.net
        .on(&format!("coverartarchive.org/release/{UUID}/front"), reply);
}

#[tokio::test]
async fn a_429_or_503_reports_host_status_and_the_applied_wait() {
    let cases: [(u16, Option<&str>, u64); 8] = [
        (429, None, 60),
        (429, Some("5"), 60),
        (429, Some("120"), 120),
        (429, Some("99999"), 3600),
        (429, Some("soon"), 60),
        (503, None, 60),
        (503, Some("300"), 300),
        (503, Some("123456789"), 60),
    ];
    for (status, retry, wait) in cases {
        let r = rig(false, true);
        album_routes(&r);
        let headers = retry.map_or(vec![], |v| vec![("retry-after", v.to_owned())]);
        cover_route(&r, status_reply(status, headers));
        let got = r
            .service
            .enrich(&r.s.db, "a", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["reason"], "rate_limited", "{status} {retry:?}");
        assert_eq!(got["limited_host"], "coverartarchive.org");
        assert_eq!(got["limited_status"], status.to_string());
        assert_eq!(got["retry_in"], wait, "{status} {retry:?}");
        let logs = r.logs.lock().unwrap().clone();
        assert_eq!(
            logs,
            [format!(
                "kapi: medya: hız sınırı: coverartarchive.org ({status}), {wait} sn bekleme"
            )]
        );
        assert!(!logs[0].to_lowercase().contains("radiohead"));
        assert!(!logs[0].to_lowercase().contains("computer"));
    }
}

#[tokio::test]
async fn a_limited_archive_family_leaves_musicbrainz_and_tmdb_open_and_logs_once() {
    let r = rig(true, true);
    album_routes(&r);
    cover_route(&r, status_reply(429, vec![("retry-after", "600".into())]));
    let first = r
        .service
        .enrich(&r.s.db, "a", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(first["retry_in"], 600);
    let cover_calls = |r: &Rig| {
        r.net
            .urls()
            .iter()
            .filter(|u| u.contains("coverartarchive.org"))
            .count()
    };
    let before = (r.net.count(), cover_calls(&r));
    *r.time.mono.lock().unwrap() += 100.0;
    // MusicBrainz is asked again, the archive family is refused without a request.
    let second = r
        .service
        .enrich(&r.s.db, "b", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(second["reason"], "rate_limited");
    assert_eq!(second["limited_host"], "coverartarchive.org");
    assert_eq!(second["limited_status"], "429");
    let left = second["retry_in"].as_u64().unwrap();
    assert!((499..=500).contains(&left), "{left}");
    assert!(r.net.count() > before.0, "musicbrainz was asked");
    assert_eq!(
        cover_calls(&r),
        before.1,
        "no archive request in the window"
    );
    assert_eq!(r.logs.lock().unwrap().len(), 1, "one line per window");
    // TMDB is a different family and still works.
    r.net.on(
        "api.themoviedb.org/3/movie/1",
        json_reply(json!({"id": 1, "runtime": 90, "genres": []})),
    );
    let movie = r
        .service
        .enrich(&r.s.db, "m", &tmdb_target("movie", &[1]))
        .await
        .unwrap();
    assert_eq!(movie["status"], "ready");
    // After the window the archive is asked again.
    *r.time.mono.lock().unwrap() += 501.0;
    r.net.set(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(404, vec![]),
    );
    let third = r
        .service
        .enrich(&r.s.db, "c", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(third["status"], "ready");
}

#[tokio::test]
async fn a_musicbrainz_limit_does_not_block_the_cover_archive_or_tmdb() {
    let r = rig(true, true);
    r.net
        .on("musicbrainz.org/ws/2/release", status_reply(503, vec![]));
    let got = r
        .service
        .enrich(&r.s.db, "a", &music_target("x", "", "y"))
        .await
        .unwrap();
    assert_eq!(got["limited_host"], "musicbrainz.org");
    assert_eq!(got["limited_status"], "503");
    assert_eq!(got["retry_in"], 60);
    r.net.on(
        "api.themoviedb.org/3/movie/2",
        json_reply(json!({"id": 2, "runtime": 90, "genres": []})),
    );
    let movie = r
        .service
        .enrich(&r.s.db, "m", &tmdb_target("movie", &[2]))
        .await
        .unwrap();
    assert_eq!(movie["status"], "ready");
}

#[tokio::test]
async fn lastfm_error_29_reports_its_own_status_and_opens_a_lastfm_window() {
    let r = rig(false, true);
    with_lastfm_key(&r);
    album_routes(&r);
    no_cover_art(&r);
    r.net.on(
        LASTFM,
        json_reply(json!({"error": 29, "message": "Rate Limit Exceeded"})),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["reason"], "rate_limited");
    assert_eq!(got["limited_host"], "ws.audioscrobbler.com");
    assert_eq!(got["limited_status"], "lastfm_29");
    assert_eq!(got["retry_in"], 60);
    assert_eq!(
        r.logs.lock().unwrap().clone(),
        ["kapi: medya: hız sınırı: ws.audioscrobbler.com (lastfm_29), 60 sn bekleme"]
    );
    let asked = lastfm_requests(&r).len();
    let again = r
        .service
        .enrich(&r.s.db, "n", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(again["limited_status"], "lastfm_29");
    assert_eq!(
        lastfm_requests(&r).len(),
        asked,
        "window open: no Last.fm request"
    );
    assert_eq!(r.logs.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_held_rate_limit_is_shown_from_the_cache_with_the_time_left() {
    let r = rig(false, true);
    album_routes(&r);
    cover_route(&r, status_reply(429, vec![("retry-after", "5".into())]));
    let target = music_target("radiohead", "", "ok computer");
    let first = r.service.enrich(&r.s.db, "a", &target).await.unwrap();
    assert!(first.get("cached").is_none());
    let calls = r.net.count();
    *r.time.unix.lock().unwrap() += 100.0;
    *r.time.mono.lock().unwrap() += 100.0;
    let again = r.service.enrich(&r.s.db, "a", &target).await.unwrap();
    assert_eq!(r.net.count(), calls, "the cache answers, no request");
    assert_eq!(again["reason"], "rate_limited");
    assert_eq!(again["cached"], true);
    assert_eq!(again["retry_in"], 800);
    assert_eq!(again["limited_host"], "coverartarchive.org");
    // A long window holds the entry as long as the window.
    let r = rig(false, true);
    album_routes(&r);
    cover_route(&r, status_reply(429, vec![("retry-after", "3600".into())]));
    r.service.enrich(&r.s.db, "a", &target).await.unwrap();
    *r.time.unix.lock().unwrap() += 1000.0;
    let again = r.service.enrich(&r.s.db, "a", &target).await.unwrap();
    assert_eq!(again["cached"], true);
    assert_eq!(again["retry_in"], 2600);
}

/// The cover existence check reads only the first bytes (never the 3-20 MB original) and
/// asks for them with a `Range` header; 200 (Range ignored) and 206 both count.
#[tokio::test]
async fn cover_existence_is_proven_by_the_first_bytes_only() {
    use std::sync::atomic::Ordering::SeqCst;
    for (status, total) in [(200u16, 20 * 1024 * 1024), (206, 64), (200, 10)] {
        let r = rig(false, true);
        album_routes(&r);
        r.net.on(
            &format!("coverartarchive.org/release/{UUID}/front"),
            status_reply(
                307,
                vec![(
                    "location",
                    format!("https://archive.org/download/mbid-{UUID}/mbid-{UUID}-123.jpg"),
                )],
            ),
        );
        r.net.stream(
            &format!("archive.org/download/mbid-{UUID}/mbid-{UUID}-123.jpg"),
            status,
            total,
        );
        let got = r
            .service
            .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
            .await
            .unwrap();
        assert_eq!(got["status"], "ready", "{status}/{total}");
        assert_eq!(got["cover_source"], "coverartarchive", "{status}/{total}");
        assert!(
            r.net.read.load(SeqCst) <= 64,
            "read {}",
            r.net.read.load(SeqCst)
        );
        assert!(r.net.closed.load(SeqCst));
        let seen = r.net.seen.lock().unwrap();
        for (url, headers) in seen.iter() {
            let cover =
                url.contains("coverartarchive.org/release") || url.contains("archive.org/download");
            assert_eq!(headers.get("range").is_some(), cover, "{url}");
            if cover {
                assert_eq!(headers.get("range").unwrap(), "bytes=0-63");
            }
        }
        assert_eq!(*r.codec.1.lock().unwrap(), 0, "no image kept or decoded");
    }
}

#[tokio::test]
async fn a_cover_that_is_not_an_image_is_refused_and_a_big_declared_size_is_not_a_limit() {
    let r = rig(false, true);
    album_routes(&r);
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        image_reply("image/jpeg", b"<html>not an image</html>"),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await;
    if let Ok(value) = got {
        assert!(value.get("cover_source").is_none(), "{value}");
    }
    // a 20 MiB original behind content-length 20971520 does not trip `response_limit`
    let r = rig(false, true);
    album_routes(&r);
    r.net.stream(
        &format!("coverartarchive.org/release/{UUID}/front"),
        200,
        20 * 1024 * 1024,
    );
    let got = r
        .service
        .enrich(&r.s.db, "m", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["cover_source"], "coverartarchive");
}

// ---- K33: track lengths ----------------------------------------------------------------------

fn length_target(artist: &str, title: &str) -> Value {
    json!({"provider": "musicbrainz", "kind": "track_length", "ids": [],
           "artist": artist, "title": title, "album": ""})
}
fn length_key(artist: &str, title: &str) -> String {
    kapi_store::track_length::key(artist, title)
}
fn recordings(items: Value) -> Reply {
    json_reply(json!({"recordings": items}))
}
fn lastfm_track(duration: Value) -> Reply {
    json_reply(json!({"track": {"name": "Parça", "duration": duration}}))
}
fn recording(title: &str, artist: &str, length: Value) -> Value {
    json!({"id": UUID, "title": title, "length": length,
           "artist-credit": [{"name": artist, "joinphrase": ""}]})
}

#[tokio::test]
async fn musicbrainz_recording_length_is_stored_and_not_asked_again() {
    let r = rig(false, true);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        recordings(json!([
            recording("Başka", "Sanatçı", json!(1000)),
            recording("Parça", "Sanatçı", json!(215_400)),
        ])),
    );
    let key = length_key("sanatçi", "parça");
    let got = r
        .service
        .enrich(&r.s.db, &key, &length_target("sanatçi", "parça"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["length_s"], 215);
    assert_eq!(got["length_source"], "musicbrainz");
    assert_eq!(r.net.count(), 1, "one request, Last.fm not asked");
    let entry = kapi_store::track_length::get(&r.s.db, &key)
        .unwrap()
        .unwrap();
    assert_eq!((entry.length_s, entry.retry_at), (Some(215), 0.0));
    // a found length is final: a year later there is still no request
    *r.time.unix.lock().unwrap() += 365.0 * 86_400.0;
    let again = r
        .service
        .enrich(&r.s.db, &key, &length_target("sanatçi", "parça"))
        .await
        .unwrap();
    assert_eq!(again["length_s"], 215);
    assert_eq!(r.net.count(), 1);
}

#[tokio::test]
async fn lastfm_track_info_is_the_fallback_when_musicbrainz_has_no_length() {
    let r = rig(false, true);
    with_lastfm_key(&r);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        recordings(json!([recording("Parça", "Sanatçı", Value::Null)])),
    );
    r.net.on(LASTFM, lastfm_track(json!("187000")));
    let key = length_key("sanatçi", "parça");
    let got = r
        .service
        .enrich(&r.s.db, &key, &length_target("sanatçi", "parça"))
        .await
        .unwrap();
    assert_eq!(
        (got["status"].as_str(), got["length_s"].as_i64()),
        (Some("ready"), Some(187))
    );
    assert_eq!(got["length_source"], "lastfm");
    let asked = lastfm_requests(&r);
    assert_eq!(asked.len(), 1);
    let pairs: HashMap<_, _> = asked[0].query_pairs().into_owned().collect();
    assert_eq!(pairs["method"], "track.getInfo");
    assert_eq!(pairs["track"], "parça");
    assert_eq!(pairs["artist"], "sanatçi");
    // MusicBrainz and Last.fm share the one-request-per-second pace
    assert!(
        r.time
            .slept
            .lock()
            .unwrap()
            .iter()
            .any(|s| (*s - 1.0).abs() < 1e-6),
        "the second request waited out the pace"
    );
}

#[tokio::test]
async fn no_length_is_never_invented_and_a_miss_is_retried_after_a_week() {
    let r = rig(false, true);
    // no Last.fm key: MusicBrainz without a length is the end
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        recordings(json!([recording("Parça", "Sanatçı", Value::Null)])),
    );
    let key = length_key("sanatçi", "parça");
    let target = length_target("sanatçi", "parça");
    let got = r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(got["status"], "not_found");
    assert!(got.get("length_s").is_none());
    let entry = kapi_store::track_length::get(&r.s.db, &key)
        .unwrap()
        .unwrap();
    assert_eq!(entry.length_s, None);
    assert_eq!(entry.retry_at, 1_700_000_000.0 + 7.0 * 86_400.0);
    let known =
        r.s.db
            .read(|c| kapi_store::track_length::lengths(c, std::slice::from_ref(&key)))
            .unwrap();
    assert!(known.is_empty(), "a miss is not a length");
    // inside the week: answered from the cache, no request
    let calls = r.net.count();
    r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(r.net.count(), calls);
    *r.time.unix.lock().unwrap() += 7.0 * 86_400.0 + 1.0;
    r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(r.net.count(), calls + 1, "asked again after the week");

    // Last.fm "0" (unknown), a title mismatch and an absurd length all stay not found
    let r = rig(false, true);
    with_lastfm_key(&r);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        recordings(json!([
            recording("Başka", "Sanatçı", json!(200_000)),
            recording("Parça", "Başkası", json!(200_000)),
            recording("Parça", "Sanatçı", json!(90_000_000)),
        ])),
    );
    r.net.on(LASTFM, lastfm_track(json!("0")));
    let got = r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(got["status"], "not_found");
}

#[tokio::test]
async fn length_lookups_respect_rate_limits_and_back_off() {
    // MusicBrainz 429: nothing stored as a length, the window stops the next lookup
    let r = rig(false, true);
    r.net.on(
        "musicbrainz.org/ws/2/recording",
        status_reply(429, vec![("retry-after", "120".to_owned())]),
    );
    let key = length_key("sanatçi", "parça");
    let target = length_target("sanatçi", "parça");
    let got = r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(got["reason"], "rate_limited");
    assert_eq!(got["retry_in"], 120);
    let entry = kapi_store::track_length::get(&r.s.db, &key)
        .unwrap()
        .unwrap();
    assert_eq!(entry.length_s, None);
    assert!(
        entry.retry_at >= 1_700_000_000.0 + 120.0,
        "held past the window"
    );
    let calls = r.net.count();
    let other = length_target("sanatçi", "başka");
    let again = r
        .service
        .enrich(&r.s.db, &length_key("sanatçi", "başka"), &other)
        .await
        .unwrap();
    assert_eq!(again["reason"], "rate_limited");
    assert_eq!(r.net.count(), calls, "window open: no request at all");

    // Last.fm error 29 opens its own window; the miss is held, not stored as a length
    let r = rig(false, true);
    with_lastfm_key(&r);
    r.net
        .on("musicbrainz.org/ws/2/recording", recordings(json!([])));
    r.net.on(
        LASTFM,
        json_reply(json!({"error": 29, "message": "Rate Limit Exceeded"})),
    );
    let got = r.service.enrich(&r.s.db, &key, &target).await.unwrap();
    assert_eq!(got["reason"], "rate_limited");
    assert_eq!(got["limited_status"], "lastfm_29");
    let asked = lastfm_requests(&r).len();
    let got = r
        .service
        .enrich(&r.s.db, &length_key("sanatçi", "başka"), &other)
        .await
        .unwrap();
    assert_eq!(got["reason"], "rate_limited");
    assert_eq!(
        lastfm_requests(&r).len(),
        asked,
        "no Last.fm request inside its window"
    );
}

#[tokio::test]
async fn length_lookups_need_the_music_provider_and_a_name() {
    let r = rig(false, false);
    let got = r
        .service
        .enrich(&r.s.db, &length_key("a", "b"), &length_target("a", "b"))
        .await;
    assert!(matches!(got, Err(JobError::Other("disabled"))));
    assert_eq!(r.net.count(), 0);
    let r = rig(false, true);
    let got = r
        .service
        .enrich(&r.s.db, "k", &length_target("", "b"))
        .await;
    assert!(matches!(got, Err(JobError::Other("unsupported_content"))));
}

/// K52: a release without genres falls back to its artist's genres, asked once per artist.
#[tokio::test]
async fn a_release_without_genres_uses_the_artists_genres_asked_once() {
    const ARTIST: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
    let r = rig(false, true);
    r.net.on(
        "musicbrainz.org/ws/2/release",
        json_reply(json!({"releases": [
            {"id": UUID, "title": "OK Computer", "artist-credit": [{"name": "Radiohead"}]}]})),
    );
    r.net.on(
        &format!("musicbrainz.org/ws/2/release/{UUID}"),
        json_reply(json!({"id": UUID, "title": "OK Computer", "genres": [],
            "artist-credit": [{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}]})),
    );
    r.net.on(
        &format!("musicbrainz.org/ws/2/artist/{ARTIST}"),
        json_reply(
            json!({"id": ARTIST, "genres": [{"name": "rock"}, {"name": "alternative rock"}]}),
        ),
    );
    r.net.on(
        &format!("coverartarchive.org/release/{UUID}/front"),
        status_reply(404, vec![]),
    );
    let got = r
        .service
        .enrich(&r.s.db, "m1", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(got["status"], "ready");
    assert_eq!(got["genres"], json!(["rock", "alternative rock"]));
    let artist_calls = |r: &Rig| {
        r.net
            .urls()
            .iter()
            .filter(|u| u.contains("/ws/2/artist/"))
            .count()
    };
    assert_eq!(artist_calls(&r), 1);
    // a second album of the same artist: the artist is not asked again
    let again = r
        .service
        .enrich(&r.s.db, "m2", &music_target("radiohead", "", "ok computer"))
        .await
        .unwrap();
    assert_eq!(again["genres"], json!(["rock", "alternative rock"]));
    assert_eq!(artist_calls(&r), 1);
}
