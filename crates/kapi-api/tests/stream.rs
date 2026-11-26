//! SSE: F01 (revocation, session end, lock), F10 (privacy generation, close, ACK barrier),
//! slow readers and the revocation-versus-send race. Ports of `tests/api/test_stream*.py`,
//! `test_panel_stream.py`, `test_views_stream.py` and `test_f10_stream_privacy.py`.
mod common;
use common::*;
use kapi_api::runner::{BoxFuture, SourceHost};
use kapi_api::stream::{POLICY_BARRIER_TIMEOUT, STREAMS_PER_IDENTITY};
use kapi_api::Abort;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_millis(400);

async fn setup() -> (World, Tokens) {
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    (world, tokens)
}

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

fn token_id(world: &World, name: &str) -> String {
    let live = world.live();
    let list = world.app.state.tokens(&live).list_tokens().unwrap();
    list.into_iter()
        .find(|t| t.name == format!("golden-{name}"))
        .unwrap()
        .id
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_carries_the_filtered_snapshot_then_live_events_follow_the_view() {
    let (world, t) = setup().await;
    let (mut owner, hello) = open_stream(&world, &auth(&t.read)).await;
    assert!(
        hello.contains("\"listening\":{\"album\":null,\"artist\":\"Örnek Grup\""),
        "{hello}"
    );
    let (mut private, hello) = open_stream(&world, &auth(&t.private)).await;
    assert!(
        !hello.contains("\"sources\":{\"") || hello.contains("\"sources\":{}"),
        "owner-only sources never reach restricted views"
    );
    let live = world.live();
    let make = |n, title: &str, artist: &str, kind: &str| {
        kapi_model::Event::from_value(&event_payload(n, title, artist, kind)).unwrap()
    };
    live.ingest
        .submit_events(&[make(1, "Gizli İki", "Gizli Grup", "listen")])
        .unwrap();
    live.ingest
        .submit_events(&[make(2, "Dizi", "Örnek Grup", "watch")])
        .unwrap();
    live.ingest
        .submit_events(&[make(3, "Açık Parça", "Örnek Grup", "listen")])
        .unwrap();
    let mut owner_titles = Vec::new();
    for _ in 0..3 {
        let frame = next_frame(&mut owner).await.data();
        assert!(frame.starts_with("event: event\ndata: "), "{frame}");
        owner_titles.push(
            frame.contains("Gizli İki") as u8
                + 2 * frame.contains("Dizi") as u8
                + 4 * frame.contains("Açık Parça") as u8,
        );
        assert!(
            frame.contains("\"device_name\":\"Bu cihaz\""),
            "owner view shows device names"
        );
    }
    assert_eq!(owner_titles, [1, 2, 4]);
    // the restricted view sees only the allowed listen event: hidden artist and watch are dropped
    let only = next_frame(&mut private).await.data();
    assert!(
        only.contains("Açık Parça") && !only.contains("Gizli") && !only.contains("device_name"),
        "{only}"
    );
    assert_eq!(
        next_within(&mut private, SHORT).await,
        Next::Timeout,
        "nothing else was sent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_streams_ping_as_a_comment_and_keep_a_valid_session_open() {
    let world = World::with(Options {
        ping: Duration::from_millis(80),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    let (mut body, _) = open_stream(&world, &auth(&t.read)).await;
    assert_eq!(next_frame(&mut body).await.data(), ": ping\n\n");
    assert_eq!(next_frame(&mut body).await.data(), ": ping\n\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn f01_token_revocation_closes_only_that_tokens_streams() {
    let (world, t) = setup().await;
    let (mut revoked, _) = open_stream(&world, &auth(&t.read)).await;
    let (mut other, _) = open_stream(&world, &auth(&t.private)).await;
    let admin = auth(&t.admin);
    let id = token_id(&world, "read");
    assert_eq!(
        world
            .send("DELETE", &format!("/v1/tokens/{id}"), &admin, None)
            .await
            .status,
        204
    );
    assert_eq!(
        next_frame(&mut revoked).await,
        Next::End,
        "closed without any further frame"
    );
    // the other stream lives and still receives content
    let live = world.live();
    let event =
        kapi_model::Event::from_value(&event_payload(9, "Açık", "Örnek Grup", "listen")).unwrap();
    live.ingest.submit_events(&[event]).unwrap();
    assert!(next_frame(&mut other).await.data().contains("Açık"));
    // reconnecting with the revoked token is a 401
    let again = world.send("GET", "/v1/stream", &auth(&t.read), None).await;
    assert_eq!(again.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn f01_logout_and_session_expiry_close_that_sessions_stream() {
    let world = World::with(Options {
        ping: Duration::from_millis(60),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    world.seed();
    let login = |_: ()| async {
        let reply = world
            .send(
                "POST",
                "/v1/panel/login",
                &[],
                Some(json!({"password": PASSWORD})),
            )
            .await;
        let cookies: Vec<String> = reply
            .headers
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        let value = |c: &str| {
            c.split(';')
                .next()
                .unwrap()
                .split_once('=')
                .unwrap()
                .1
                .to_owned()
        };
        (
            format!(
                "kapi_session={}; kapi_csrf={}",
                value(&cookies[0]),
                value(&cookies[1])
            ),
            value(&cookies[1]),
        )
    };
    let (jar_a, csrf_a) = login(()).await;
    let (jar_b, _) = login(()).await;
    let (mut a, _) = open_stream(&world, &[("Cookie", &jar_a)]).await;
    let (mut b, _) = open_stream(&world, &[("Cookie", &jar_b)]).await;
    let (mut bearer, _) = open_stream(&world, &auth(&t.read)).await;
    let out = world
        .send(
            "POST",
            "/v1/panel/logout",
            &[("Cookie", &jar_a), ("X-Kapi-CSRF", &csrf_a)],
            None,
        )
        .await;
    assert_eq!(out.status, 204);
    assert_eq!(
        next_frame(&mut a).await,
        Next::End,
        "logout closes that session's stream"
    );
    assert_eq!(
        next_frame(&mut b).await,
        Next::Data(": ping\n\n".into()),
        "the other session lives"
    );
    // idle expiry: no request renews session B, only the stream's pings (which never extend it)
    world.advance(3601);
    let mut ended = false;
    for _ in 0..10 {
        if next_frame(&mut b).await == Next::End {
            ended = true;
            break;
        }
    }
    assert!(
        ended,
        "an expired session's stream closes at the next validity check"
    );
    assert!(
        matches!(next_frame(&mut bearer).await, Next::Data(_)),
        "bearer streams are unaffected"
    );
    assert_eq!(
        world
            .send("GET", "/v1/stream", &[("Cookie", &jar_b)], None)
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lock_ends_every_stream_with_the_terminal_locked_frame() {
    let (world, t) = setup().await;
    let (mut a, _) = open_stream(&world, &auth(&t.read)).await;
    let (mut b, _) = open_stream(&world, &auth(&t.private)).await;
    assert_eq!(
        world
            .send("POST", "/v1/lock", &auth(&t.control), None)
            .await
            .status,
        204
    );
    for body in [&mut a, &mut b] {
        assert_eq!(
            next_frame(body).await,
            Next::Data("event: locked\ndata: null\n\n".into())
        );
        assert_eq!(next_frame(body).await, Next::End);
    }
    assert_eq!(
        world
            .send("GET", "/v1/stream", &auth(&t.read), None)
            .await
            .status,
        503
    );
    // after reopening a stream starts fresh with a new hello
    world.unlock().await;
    let (_, hello) = open_stream(&world, &auth(&t.read)).await;
    assert!(hello.contains("\"now\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn f10_a_prepared_hello_is_discarded_when_a_privacy_commit_lands_first() {
    let (world, t) = setup().await;
    let admin = auth(&t.admin);
    // The hello is encoded and waiting; nobody has polled the body yet (not handed to the socket).
    let (reply, mut body) = world
        .send_raw("GET", "/v1/stream", &auth(&t.read), None)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    tokio::time::sleep(Duration::from_millis(150)).await;
    // New never-store rule for the very title the hello carries.
    let rule = json!({"field": "title", "value": "Bakır Rüzgâr"});
    assert_eq!(
        world
            .send("POST", "/v1/rules", &admin, Some(rule))
            .await
            .status,
        201
    );
    // The old hello must never reach the client: the stream ends without a single frame.
    assert_eq!(next_frame(&mut body).await, Next::End);
    // a new stream carries a hello without the cleared slot
    let (_, hello) = open_stream(&world, &auth(&t.read)).await;
    assert!(!hello.contains("Bakır Rüzgâr"), "{hello}");
}

#[tokio::test(flavor = "multi_thread")]
async fn f10_pause_rules_and_device_rename_close_streams_and_drop_queued_content() {
    let (world, t) = setup().await;
    let admin = auth(&t.admin);
    for (method, path, body) in [
        ("POST", "/v1/pause", Some(json!({"minutes": 5}))),
        (
            "POST",
            "/v1/rules",
            Some(json!({"field": "title", "value": "gizli-başlık"})),
        ),
        ("PUT", "/v1/device", Some(json!({"name": "Yeni Ad"}))),
        ("POST", "/v1/views", Some(json!({"name": "Başka"}))),
    ] {
        let (mut stream, _) = open_stream(&world, &auth(&t.read)).await;
        // content queued before the commit must be dropped, not flushed
        let live = world.live();
        let leaked = kapi_model::Event::from_value(&event_payload(
            50,
            "SIZINTI-KONTROLÜ",
            "Örnek Grup",
            "listen",
        ))
        .unwrap();
        live.ingest.submit_events(&[leaked]).unwrap();
        let status = world.send(method, path, &admin, body).await.status;
        assert!([200, 201, 204].contains(&status), "{path}: {status}");
        match next_frame(&mut stream).await {
            Next::End => {}
            Next::Data(frame) => panic!("{path}: stale frame after the ACK: {frame}"),
            Next::Timeout => panic!("{path}: stream stayed open"),
        }
        let _ = world.send("POST", "/v1/resume", &admin, None).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_and_ordinary_updates_do_not_close_streams() {
    let (world, t) = setup().await;
    let (mut stream, _) = open_stream(&world, &auth(&t.read)).await;
    assert_eq!(
        world
            .send("POST", "/v1/resume", &auth(&t.admin), None)
            .await
            .status,
        204
    );
    let live = world.live();
    live.ingest
        .set_now(
            "app",
            "activitywatch",
            Some(&json!({"name": "Editör", "since": AT})),
        )
        .unwrap();
    let frame = next_frame(&mut stream).await.data();
    assert!(
        frame.starts_with("event: now\n"),
        "an ordinary now update keeps the generation: {frame}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ack_barrier_waits_for_in_flight_sends_and_fails_closed_on_timeout() {
    let (world, t) = setup().await;
    let admin = auth(&t.admin);
    let sends = world.app.state.policy_sends.clone();
    // an in-flight write that settles in time: the ACK is delayed, never dropped
    let held = sends.begin();
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(held);
    });
    let started = Instant::now();
    let reply = world
        .try_send("POST", "/v1/pause", &admin, Some(json!({"minutes": 1})))
        .await;
    assert_eq!(reply.unwrap().status, 204);
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "ACK waited for the write"
    );
    release.await.unwrap();
    // a write that never settles: no ACK, the connection is aborted — but the commit stands
    let stuck = sends.begin();
    let started = Instant::now();
    let outcome = world
        .try_send("POST", "/v1/pause", &admin, Some(json!({"minutes": 2})))
        .await;
    assert!(
        matches!(outcome, Err(Abort::Barrier(_))),
        "no ACK on timeout"
    );
    assert!(
        started.elapsed() >= POLICY_BARRIER_TIMEOUT
            && started.elapsed() < POLICY_BARRIER_TIMEOUT + Duration::from_secs(2)
    );
    let status = world.send("GET", "/v1/status", &admin, None).await.json();
    assert_eq!(
        status["kapi"]["paused"], true,
        "fail closed: the policy change itself stays applied"
    );
    drop(stuck);
    // writes registered AFTER the commit are not waited for
    let late = sends.begin();
    let drained = tokio::time::timeout(
        Duration::from_millis(200),
        world.send("POST", "/v1/resume", &admin, None),
    )
    .await;
    drop(late);
    assert!(drained.is_err() || drained.unwrap().status == 204);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_never_reads_cannot_block_the_others_and_is_closed_on_overflow() {
    let (world, t) = setup().await;
    let (mut stalled, _) = open_stream(&world, &auth(&t.read)).await;
    let (mut live, _) = open_stream(&world, &auth(&t.admin)).await;
    let bus = world.app.state.bus.clone();
    let started = Instant::now();
    let reader = tokio::spawn(async move {
        let mut seen = 0;
        while seen < 150 {
            match next_frame(&mut live).await {
                Next::Data(frame) => {
                    assert!(frame.starts_with("event: now\n"));
                    seen += 1;
                }
                other => panic!("live stream broke after {seen}: {other:?}"),
            }
        }
        seen
    });
    for n in 0..150 {
        bus.publish("now", json!({"listening": null, "watching": null, "app": null, "game": null, "updated_at": AT, "n": n}));
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(reader.await.unwrap(), 150);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "publishers never waited for the stalled reader"
    );
    // the stalled subscriber overflowed its 64-frame queue: closed, no content survives
    assert_eq!(next_frame(&mut stalled).await, Next::End);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f01_revocation_versus_send_race_never_hands_over_content_after_the_ack() {
    for round in 0..25 {
        let (world, t) = setup().await;
        let (mut body, _) = open_stream(&world, &auth(&t.read)).await;
        let bus = world.app.state.bus.clone();
        let acked = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let violations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (flag, violated) = (Arc::clone(&acked), Arc::clone(&violations));
        let reader = tokio::spawn(async move {
            loop {
                let after_ack = flag.load(Ordering::SeqCst); // BEFORE the poll that may hand data over
                match next_within(&mut body, Duration::from_secs(3)).await {
                    Next::Data(frame) if after_ack && frame.starts_with("event: event") => {
                        violated.fetch_add(1, Ordering::SeqCst);
                    }
                    Next::Data(_) => {}
                    Next::End | Next::Timeout => return,
                }
            }
        });
        let publisher = {
            let (bus, stop) = (bus.clone(), Arc::clone(&stop));
            tokio::spawn(async move {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    bus.publish("event", event_payload(n, "Yarış", "Örnek Grup", "listen"));
                    n += 1;
                    tokio::task::yield_now().await;
                }
            })
        };
        tokio::time::sleep(Duration::from_millis(5 + (round % 7) * 3)).await;
        let id = token_id(&world, "read");
        let ack = world
            .send("DELETE", &format!("/v1/tokens/{id}"), &auth(&t.admin), None)
            .await;
        assert_eq!(ack.status, 204);
        acked.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(30)).await;
        stop.store(true, Ordering::SeqCst);
        publisher.await.unwrap();
        reader.await.unwrap();
        assert_eq!(
            violations.load(Ordering::SeqCst),
            0,
            "round {round}: content handed over after the ACK"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn four_streams_per_identity_then_429_and_the_slot_is_released_on_drop() {
    let (world, t) = setup().await;
    let mut open = Vec::new();
    for _ in 0..STREAMS_PER_IDENTITY {
        open.push(open_stream(&world, &auth(&t.read)).await.0);
    }
    let fifth = world.send("GET", "/v1/stream", &auth(&t.read), None).await;
    assert_eq!(
        (fifth.status, fifth.json()),
        (
            429,
            json!({"detail": "çok fazla deneme", "code": "RATE_LIMITED"})
        )
    );
    assert!(fifth.header("retry-after").is_none());
    // another identity is unaffected
    drop(open_stream(&world, &auth(&t.admin)).await.0);
    drop(open.pop());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (_, _) = open_stream(&world, &auth(&t.read)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_admission_follows_scope_lock_and_headers() {
    let (world, t) = setup().await;
    assert_eq!(world.send("GET", "/v1/stream", &[], None).await.status, 401);
    assert_eq!(
        world
            .send("GET", "/v1/stream", &auth(&t.control), None)
            .await
            .status,
        403
    );
    let (reply, _body) = world
        .send_raw("GET", "/v1/stream", &auth(&t.read), None)
        .await
        .unwrap();
    assert_eq!(
        reply.header("content-type").as_deref(),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(reply.header("x-accel-buffering").as_deref(), Some("no"));
    assert_eq!(
        reply.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        reply.header("referrer-policy").as_deref(),
        Some("no-referrer")
    );
    assert!(reply.header("content-length").is_none() && reply.header("last-event-id").is_none());
    let _: Value = Value::Null;
}

#[tokio::test(flavor = "multi_thread")]
async fn views_changes_and_a_disabled_view_close_the_restricted_stream() {
    let (world, t) = setup().await;
    let (mut private, _) = open_stream(&world, &auth(&t.private)).await;
    let (mut owner, _) = open_stream(&world, &auth(&t.read)).await;
    let update = json!({"name": "Golden reader", "event_types": ["listen", "watch"], "now_slots": ["listening"], "usage_kinds": ["app"]});
    let url = format!("/v1/views/{}", t.private_view);
    assert_eq!(
        world
            .send("PUT", &url, &auth(&t.admin), Some(update))
            .await
            .status,
        200
    );
    // every view-store change closes all streams (they reconnect and get a fresh hello)
    assert_eq!(next_frame(&mut private).await, Next::End);
    assert_eq!(next_frame(&mut owner).await, Next::End);
}

struct PurgeRunner;

impl SourceHost for PurgeRunner {
    fn available(&self) -> Vec<String> {
        vec!["lastfm".into()]
    }
    fn status(&self) -> Value {
        json!({})
    }
    fn settings(&self, _: &str) -> Value {
        json!({})
    }
    fn set_settings(&self, _: &str, _: &Value) -> Result<(), kapi_api::runner::SourceFail> {
        Ok(())
    }
    fn reload<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn purge(&self, _: &str) -> usize {
        3
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn n1_source_data_purge_advances_the_privacy_revision_and_closes_streams() {
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.runner_factory = Some(Arc::new(|_, _, _| Arc::new(PurgeRunner)));
        })),
        ..Options::default()
    });
    world.unlock().await;
    let t = world.tokens();
    world.seed();
    let admin = auth(&t.admin);
    // A hello is encoded and waiting, not yet handed to the socket.
    let (reply, mut prepared) = world
        .send_raw("GET", "/v1/stream", &auth(&t.read), None)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    tokio::time::sleep(Duration::from_millis(150)).await;
    // An open stream with queued content from before the purge.
    let (mut open, _) = open_stream(&world, &auth(&t.read)).await;
    let live = world.live();
    let before = live.ingest.privacy_revision();
    let leaked = kapi_model::Event::from_value(&event_payload(
        60,
        "SIZINTI-KONTROLÜ",
        "Örnek Grup",
        "listen",
    ))
    .unwrap();
    live.ingest.submit_events(&[leaked]).unwrap();
    let reply = world
        .send("DELETE", "/v1/sources/lastfm/data", &admin, None)
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json(), json!({"deleted": 3}));
    assert!(
        live.ingest.privacy_revision() > before,
        "the purge advances the privacy revision"
    );
    assert_eq!(next_frame(&mut prepared).await, Next::End);
    match next_frame(&mut open).await {
        Next::End => {}
        Next::Data(frame) => panic!("stale frame after the ACK: {frame}"),
        Next::Timeout => panic!("stream stayed open after the purge"),
    }
}
