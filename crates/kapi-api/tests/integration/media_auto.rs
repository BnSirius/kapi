//! Background media enrichment (`kapi_api::media_auto`). Synthetic only: a fake `MediaBackend`
//! stands in for TMDB/MusicBrainz (no socket, no real service) and the world's fake clock
//! drives the retry window. These tests prove what the *job* does: skip conditions, per-key
//! de-duplication, round quotas, newest-first progress with a resumable cursor, the retry
//! window, the provider breaker, the lock pattern (no API mutex over the network, re-verify
//! before commit) and the stored progress.
use crate::common;
use common::*;
use kapi_api::media_auto::{self, AutoOptions, Outcome};
use kapi_api::runner::{
    BoxFuture, MediaBackend, MediaFail, MediaFetched, MediaPlan, MediaTask, MediaTestTask,
};
use kapi_api::state::{clock_seconds, AppState};
use kapi_model::Event;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "abcdefghijklmnop_1234";
const AGENT: &str = "kapi/0.0.1 (https://example.invalid/contact)";

type Hook = Arc<dyn Fn(&Arc<AppState>) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
struct Fake {
    state: Mutex<Option<Arc<AppState>>>,
    /// `(provider, key)` of every fetch, in order.
    fetched: Mutex<Vec<(String, String)>>,
    plans: AtomicUsize,
    commits: AtomicUsize,
    /// What a fetch answers per provider: `None` = ready.
    answer: Mutex<std::collections::HashMap<String, Value>>,
    limited: Mutex<Option<String>>,
    hook: Mutex<Option<Hook>>,
    fail_commit: std::sync::atomic::AtomicBool,
}

impl Fake {
    fn providers(&self) -> Vec<String> {
        self.fetched
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.0.clone())
            .collect()
    }
    fn fetches(&self) -> usize {
        self.fetched.lock().unwrap().len()
    }
}

struct Task {
    key: String,
    provider: String,
    /// A K33 track length target (stored in `track_lengths`, recorded as provider `length`).
    length: bool,
}

impl MediaBackend for Fake {
    fn plan_test(&self, _: &kapi_store::Database) -> Result<MediaTestTask, MediaFail> {
        Ok(MediaTestTask::new(()))
    }
    fn fetch_test(&self, _: MediaTestTask) -> BoxFuture<'_, Result<Value, MediaFail>> {
        Box::pin(async { Ok(json!({"ok": true})) })
    }
    fn plan_enrich(
        &self,
        db: &kapi_store::Database,
        key: &str,
        target: &Value,
    ) -> Result<MediaPlan, MediaFail> {
        self.plans.fetch_add(1, Ordering::SeqCst);
        if let Some(provider) = self.limited.lock().unwrap().as_deref() {
            if target["provider"] == provider {
                return Err(MediaFail::RateLimited);
            }
        }
        // the real service's own cache rule
        let now = clock_seconds(&self.state.lock().unwrap().as_ref().unwrap().cfg.clock);
        let length = target["kind"] == "track_length";
        if length {
            if kapi_store::track_length::get(db, key)
                .unwrap()
                .is_some_and(|entry| entry.is_live(now))
            {
                return Ok(MediaPlan::Ready(json!({"status": "ready"})));
            }
        } else if let Some(entry) = kapi_store::media::cached(db, key).unwrap() {
            if entry.is_live(now, false) {
                return Ok(MediaPlan::Ready(entry.metadata));
            }
        }
        Ok(MediaPlan::Fetch(MediaTask::new(Task {
            key: key.to_owned(),
            provider: target["provider"].as_str().unwrap().to_owned(),
            length,
        })))
    }
    fn fetch_enrich(&self, task: MediaTask) -> BoxFuture<'_, Result<MediaFetched, MediaFail>> {
        Box::pin(async move {
            let task: Task = task.downcast()?;
            self.fetched.lock().unwrap().push((
                if task.length {
                    "length".to_owned()
                } else {
                    task.provider.clone()
                },
                task.key.clone(),
            ));
            let state = self.state.lock().unwrap().clone().unwrap();
            let hook = self.hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(&state).await;
            }
            Ok(MediaFetched::new(task))
        })
    }
    fn commit_enrich(
        &self,
        db: &kapi_store::Database,
        fetched: MediaFetched,
        event_at: kapi_model::Utc,
    ) -> Result<Value, MediaFail> {
        if self.fail_commit.load(Ordering::SeqCst) {
            return Err(MediaFail::Other);
        }
        let task: Task = fetched.downcast()?;
        let state = self.state.lock().unwrap().clone().unwrap();
        if task.length {
            kapi_store::track_length::put(
                db,
                &task.key,
                Some(200),
                "musicbrainz",
                0.0,
                clock_seconds(&state.cfg.clock),
            )
            .unwrap();
            self.commits.fetch_add(1, Ordering::SeqCst);
            return Ok(json!({"status": "ready", "kind": "track_length", "length_s": 200}));
        }
        let metadata = self
            .answer
            .lock()
            .unwrap()
            .get(&task.provider)
            .cloned()
            .unwrap_or_else(|| json!({"status": "ready", "provider": task.provider}));
        let retry_at = if metadata["status"] == "unavailable" {
            clock_seconds(&state.cfg.clock) + 900.0
        } else if metadata["status"] == "not_found" {
            clock_seconds(&state.cfg.clock) + 7.0 * 86_400.0
        } else {
            0.0
        };
        kapi_store::media::put(db, &task.key, &metadata, None, retry_at, event_at).unwrap();
        self.commits.fetch_add(1, Ordering::SeqCst);
        Ok(metadata)
    }
}

fn opts() -> AutoOptions {
    AutoOptions {
        start_delay: Duration::ZERO,
        busy_delay: Duration::ZERO,
        idle_delay: Duration::ZERO,
        music_per_round: 2,
        length_per_round: 0,
        tmdb_per_round: 2,
        tmdb_gap: Duration::ZERO,
        igdb_per_round: 2,
        igdb_gap: Duration::ZERO,
        page: 3,
        scan_pages: 100,
    }
}

async fn world() -> (World, Arc<Fake>, String) {
    let fake = Arc::new(Fake::default());
    let shared = Arc::clone(&fake);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn MediaBackend>)
        })),
        ..Options::default()
    });
    world.unlock().await;
    *fake.state.lock().unwrap() = Some(Arc::clone(&world.app.state));
    // `tokens()` creates named tokens: once per world
    let admin = world.tokens().admin;
    (world, fake, admin)
}

fn at(minute: u32) -> String {
    format!("2026-11-10T10:{minute:02}:00Z")
}

fn listen(id: &str, artist: &str, album: &str, minute: u32) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "span", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:{id}"),
        "title": "Parça", "subtitle": artist, "started_at": at(minute), "duration_s": 30,
        "meta": {"artist": artist, "album": album},
    }))
    .unwrap()
}

fn movie(id: &str, tmdb_id: i64, minute: u32) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "span", "type": "watch", "source": "trakt",
        "device_id": DEVICE, "dedup_key": format!("trakt:{id}"),
        "title": "Film", "subtitle": null, "started_at": at(minute), "duration_s": 600,
        "meta": {"type": "movie", "tmdb_id": tmdb_id},
    }))
    .unwrap()
}

fn submit(world: &World, events: &[Event]) {
    world.live().ingest.submit_events(events).unwrap();
}

async fn put_config(world: &World, admin: &str, body: Value) -> Value {
    let reply = world
        .send(
            "PUT",
            "/v1/media/config",
            &[("Authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.json()
}

async fn get_config(world: &World, admin: &str) -> Value {
    world
        .send("GET", "/v1/media/config", &[("Authorization", admin)], None)
        .await
        .json()
}

fn config_music() -> Value {
    json!({"tmdb_enabled": false, "music_enabled": true, "user_agent": AGENT})
}
fn config_both() -> Value {
    json!({"tmdb_enabled": true, "music_enabled": true, "user_agent": AGENT, "tmdb_token": TOKEN})
}

fn stored_auto(world: &World) -> Option<Value> {
    world
        .live()
        .db
        .read(|c| c.setting_json(media_auto::SETTING))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_read_or_written_until_a_provider_is_on() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[listen("l1", "grup a", "albüm a", 1), movie("m1", 603, 2)],
    );
    // no media.config at all
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Skipped);
    // TMDB switched on needs the saved token; deleting the token switches it off again
    put_config(&world, &admin, config_both()).await;
    world
        .send(
            "DELETE",
            "/v1/media/tmdb/token",
            &[("Authorization", &admin)],
            None,
        )
        .await;
    put_config(
        &world,
        &admin,
        json!({"tmdb_enabled": false, "music_enabled": false, "user_agent": ""}),
    )
    .await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Skipped);
    assert_eq!((fake.plans.load(Ordering::SeqCst), fake.fetches()), (0, 0));
    assert_eq!(stored_auto(&world), None, "a skipped round leaves no trace");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_enabled_provider_runs_and_tmdb_needs_its_token() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[listen("l1", "grup a", "albüm a", 1), movie("m1", 603, 2)],
    );
    put_config(&world, &admin, config_music()).await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Worked, 1));
    assert_eq!(fake.providers(), ["musicbrainz"]);
    // TMDB on (token saved): the movie follows, the album is cached already
    put_config(&world, &admin, config_both()).await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Worked, 1));
    assert_eq!(fake.providers(), ["musicbrainz", "tmdb"]);
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Idle, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn items_sharing_a_cache_key_are_matched_once() {
    let (world, fake, admin) = world().await;
    // eight listens of one album, one more album, the same movie twice
    let mut events: Vec<Event> = (0..8)
        .map(|n| listen(&format!("same{n}"), "grup a", "albüm a", n + 1))
        .collect();
    events.push(listen("other", "grup b", "albüm b", 20));
    events.push(movie("m1", 603, 21));
    events.push(movie("m2", 603, 22));
    submit(&world, &events);
    put_config(&world, &admin, config_both()).await;
    let big = AutoOptions {
        music_per_round: 50,
        tmdb_per_round: 50,
        ..opts()
    };
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.processed, 3, "two albums and one movie");
    assert_eq!(fake.fetches(), 3);
    let keys: std::collections::HashSet<_> = fake
        .fetched
        .lock()
        .unwrap()
        .iter()
        .map(|f| f.1.clone())
        .collect();
    assert_eq!(keys.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn rounds_are_bounded_newest_first_and_the_backlog_is_reached_over_rounds() {
    let (world, fake, admin) = world().await;
    // ten distinct albums, album n listened at minute n + 1 (so album 9 is the newest)
    let events: Vec<Event> = (0..10)
        .map(|n| listen(&format!("l{n}"), "grup", &format!("albüm {n}"), n + 1))
        .collect();
    submit(&world, &events);
    put_config(&world, &admin, config_music()).await;
    let key_of = |n: u32| {
        let event = kapi_store::queries::event_by_id(&world.live().db, &format!("l{n}"))
            .unwrap()
            .unwrap();
        kapi_api::media_routes::target_for(&event).unwrap().key()
    };
    // quota 2 per round: the two newest first
    let first = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((first.outcome, first.processed), (Outcome::Worked, 2));
    let fetched = |fake: &Fake| -> Vec<String> {
        fake.fetched
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.1.clone())
            .collect()
    };
    assert_eq!(fetched(&fake), [key_of(9), key_of(8)]);
    // the next rounds walk backwards; the first backlog round does not repeat answered items
    let second = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(second.processed, 2);
    assert_eq!(fetched(&fake)[2..], [key_of(7), key_of(6)]);
    for _ in 0..3 {
        media_auto::round(&world.app.state, &opts()).await;
    }
    assert_eq!(fake.fetches(), 10, "every album exactly once");
    let done = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((done.outcome, done.processed), (Outcome::Idle, 0));
    // a new, newest album is picked up by the fresh-events pass before the backlog
    submit(&world, &[listen("fresh", "grup", "albüm neu", 30)]);
    let fresh = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(fresh.processed, 1);
    assert_eq!(fake.fetches(), 11);
    // progress is stored
    let status = stored_auto(&world).unwrap();
    assert_eq!(status["total_processed"], 11);
    assert_eq!(status["last_round_processed"], 1);
    assert_eq!(status["last_error"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_per_provider_quota_does_not_starve_the_other_provider() {
    let (world, fake, admin) = world().await;
    let mut events: Vec<Event> = (0..6)
        .map(|n| listen(&format!("l{n}"), "grup", &format!("albüm {n}"), n + 1))
        .collect();
    events.extend((0..6).map(|n| movie(&format!("m{n}"), 100 + i64::from(n), n + 10)));
    submit(&world, &events);
    put_config(&world, &admin, config_both()).await;
    let round = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(round.processed, 4);
    let mut providers = fake.providers();
    providers.sort();
    assert_eq!(providers, ["musicbrainz", "musicbrainz", "tmdb", "tmdb"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unavailable_answers_wait_out_their_retry_window_and_trip_the_provider() {
    let (world, fake, admin) = world().await;
    let events: Vec<Event> = (0..4)
        .map(|n| movie(&format!("m{n}"), 100 + i64::from(n), n + 1))
        .collect();
    submit(&world, &events);
    put_config(&world, &admin, config_both()).await;
    fake.answer.lock().unwrap().insert(
        "tmdb".into(),
        json!({"status": "unavailable", "provider": "tmdb", "reason": "upstream_error"}),
    );
    let big = AutoOptions {
        tmdb_per_round: 10,
        ..opts()
    };
    // three unavailable answers in a row stop TMDB for the round (the fourth is never asked)
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.outcome, Outcome::Failed("upstream_error"));
    assert_eq!(fake.fetches(), 3);
    assert_eq!(stored_auto(&world).unwrap()["last_error"], "upstream_error");
    // within the window nothing is retried: only the never-asked fourth is new
    fake.answer.lock().unwrap().clear();
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Worked, 1));
    assert_eq!(stored_auto(&world).unwrap()["last_error"], Value::Null);
    // after 15 minutes the three are retried (and now succeed)
    world.advance(901);
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.processed, 3);
    assert_eq!(fake.fetches(), 3 + 1 + 3);
    let done = media_auto::round(&world.app.state, &big).await;
    assert_eq!(done.outcome, Outcome::Idle);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_stops_that_provider_at_once() {
    let (world, fake, admin) = world().await;
    let mut events: Vec<Event> = (0..3)
        .map(|n| listen(&format!("l{n}"), "grup", &format!("albüm {n}"), n + 1))
        .collect();
    events.push(movie("m1", 603, 10));
    submit(&world, &events);
    put_config(&world, &admin, config_both()).await;
    *fake.limited.lock().unwrap() = Some("musicbrainz".into());
    let big = AutoOptions {
        music_per_round: 10,
        ..opts()
    };
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.outcome, Outcome::Failed("rate_limited"));
    assert_eq!(
        fake.providers(),
        ["tmdb"],
        "the music items were never fetched"
    );
    assert_eq!(
        fake.plans.load(Ordering::SeqCst),
        2,
        "one refused plan, then the breaker"
    );
    // a unavailable answer with the provider's own rate-limit reason trips it too
    *fake.limited.lock().unwrap() = None;
    fake.answer.lock().unwrap().insert(
        "musicbrainz".into(),
        json!({"status": "unavailable", "provider": "musicbrainz", "reason": "rate_limited"}),
    );
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.outcome, Outcome::Failed("rate_limited"));
    assert_eq!(report.processed, 1, "only the first item was asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_rate_limit_is_kept_as_host_status_wait_and_time() {
    let (world, fake, admin) = world().await;
    submit(&world, &[listen("l1", "grup", "albüm", 1)]);
    put_config(&world, &admin, config_music()).await;
    assert_eq!(
        get_config(&world, &admin).await["auto"]["last_limited"],
        Value::Null
    );
    fake.answer.lock().unwrap().insert(
        "musicbrainz".into(),
        json!({"status": "unavailable", "provider": "musicbrainz", "reason": "rate_limited",
               "limited_host": "archive.org", "limited_status": "503", "retry_in": 600}),
    );
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Failed("rate_limited"));
    let limited = get_config(&world, &admin).await["auto"]["last_limited"].clone();
    assert_eq!(limited["host"], "archive.org");
    assert_eq!(limited["status"], "503");
    assert_eq!(limited["wait_seconds"], 600);
    assert!(limited["at"].is_number(), "{limited}");
    // content never reaches the state: only these four keys
    assert_eq!(limited.as_object().unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_api_mutex_is_not_held_over_the_network_and_the_event_is_reverified() {
    let (world, fake, admin) = world().await;
    submit(&world, &[listen("l1", "grup a", "albüm a", 1)]);
    put_config(&world, &admin, config_music()).await;
    // 1. during the fetch another thread can take the API mutex
    let free = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&free);
    *fake.hook.lock().unwrap() = Some(Arc::new(move |state| {
        let state = Arc::clone(state);
        let seen = Arc::clone(&seen);
        Box::pin(async move {
            let got = tokio::task::spawn_blocking(move || {
                state.with_state(|| ());
            });
            assert!(
                tokio::time::timeout(Duration::from_secs(3), got)
                    .await
                    .is_ok(),
                "timed out waiting for mutex"
            );
            *seen.lock().unwrap() = Some(true);
        })
    }));
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.processed, 1);
    assert_eq!(
        *free.lock().unwrap(),
        Some(true),
        "the mutex was free during the fetch"
    );
    // 2. the event is deleted during the fetch: nothing is committed
    submit(&world, &[listen("l2", "grup b", "albüm b", 2)]);
    let live = world.live();
    *fake.hook.lock().unwrap() = Some(Arc::new(move |_| {
        let live = Arc::clone(&live);
        Box::pin(async move {
            live.db
                .transaction(|c| {
                    c.execute("DELETE FROM events WHERE id = ?", ["l2"])?;
                    Ok(())
                })
                .unwrap();
        })
    }));
    let before = fake.commits.load(Ordering::SeqCst);
    media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(
        fake.commits.load(Ordering::SeqCst),
        before,
        "stale event, no commit"
    );
    // 3. the settings change during the fetch: nothing is committed
    submit(&world, &[listen("l3", "grup c", "albüm c", 3)]);
    let state = Arc::clone(&world.app.state);
    *fake.hook.lock().unwrap() = Some(Arc::new(move |_| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            state
                .media
                .revision
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    }));
    media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(
        fake.commits.load(Ordering::SeqCst),
        before,
        "stale settings, no commit"
    );
    // 4. a collector pause during the fetch: nothing is committed
    submit(&world, &[listen("l4", "grup d", "albüm d", 4)]);
    let live = world.live();
    *fake.hook.lock().unwrap() = Some(Arc::new(move |_| {
        let live = Arc::clone(&live);
        Box::pin(async move { live.ingest.pause(Some(5)).unwrap() })
    }));
    media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(
        fake.commits.load(Ordering::SeqCst),
        before,
        "paused, no commit"
    );
    // paused: the next round does not even plan
    let plans = fake.plans.load(Ordering::SeqCst);
    *fake.hook.lock().unwrap() = None;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Skipped);
    assert_eq!(fake.plans.load(Ordering::SeqCst), plans);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_and_reunlock_during_fetch_rejects_commit_via_unlock_gen() {
    let (world, fake, admin) = world().await;
    submit(&world, &[listen("l-gen", "grup gen", "albüm gen", 1)]);
    put_config(&world, &admin, config_music()).await;
    let gen_before = world.live().gen;
    let state = Arc::clone(&world.app.state);
    *fake.hook.lock().unwrap() = Some(Arc::new(move |_| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            let lc = state.lifecycle().await;
            lc.lock(true).await;
            lc.unlock(PASSWORD).await.unwrap();
        })
    }));
    let commits_before = fake.commits.load(Ordering::SeqCst);
    let report = media_auto::round(&world.app.state, &opts()).await;
    *fake.hook.lock().unwrap() = None;
    assert_ne!(
        world.live().gen,
        gen_before,
        "re-unlocking must advance UnlockGen"
    );
    assert_eq!(
        fake.commits.load(Ordering::SeqCst),
        commits_before,
        "three-phase barrier must reject commit when UnlockGen changed during IO"
    );
    assert_eq!(report.processed, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_commit_ends_the_round_with_its_code() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[
            listen("l1", "grup a", "albüm a", 1),
            listen("l2", "grup b", "albüm b", 2),
        ],
    );
    put_config(&world, &admin, config_music()).await;
    fake.fail_commit.store(true, Ordering::SeqCst);
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Failed("commit_failed"));
    assert_eq!(
        fake.fetches(),
        1,
        "the round ended after the first failed commit"
    );
    assert_eq!(stored_auto(&world).unwrap()["last_error"], "commit_failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switch_is_in_the_config_defaults_on_and_keeps_progress() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[
            listen("l1", "grup a", "albüm a", 1),
            listen("l2", "grup b", "albüm b", 2),
        ],
    );
    let config = put_config(&world, &admin, config_music()).await;
    assert_eq!(config["auto_enabled"], true);
    media_auto::round(&world.app.state, &opts()).await;
    let config = get_config(&world, &admin).await;
    assert_eq!(config["auto"]["last_round_processed"], 2);
    assert_eq!(config["auto"]["total_processed"], 2);
    assert!(config["auto"]["last_round_at"].as_f64().unwrap() > 1.0e9);
    assert_eq!(config["auto"].get("cursor"), None, "the cursor is internal");
    // off: PUT with the flag; the job skips, progress stays
    let mut body = config_music();
    body["auto_enabled"] = json!(false);
    let config = put_config(&world, &admin, body).await;
    assert_eq!(config["auto_enabled"], false);
    assert_eq!(config["auto"]["total_processed"], 2);
    submit(&world, &[listen("l3", "grup c", "albüm c", 3)]);
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Skipped);
    assert_eq!(fake.fetches(), 2);
    // a PUT without the flag (the panel's older body) keeps the choice
    let config = put_config(&world, &admin, config_music()).await;
    assert_eq!(config["auto_enabled"], false);
    // wrong type is rejected like every other flag
    let mut bad = config_music();
    bad["auto_enabled"] = json!("yes");
    let reply = world
        .send(
            "PUT",
            "/v1/media/config",
            &[("Authorization", &admin)],
            Some(bad),
        )
        .await;
    assert_eq!(reply.status, 400);
    // on again: the pending album is matched
    let mut body = config_music();
    body["auto_enabled"] = json!(true);
    put_config(&world, &admin, body).await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.processed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_vault_is_skipped_and_the_loop_starts_with_the_unlock_and_stops_with_the_lock() {
    let fake = Arc::new(Fake::default());
    let shared = Arc::clone(&fake);
    let world = World::with(Options {
        configure: Some(Box::new(move |config| {
            config.media.backend = Some(shared as Arc<dyn MediaBackend>);
            config.media.auto = Some(AutoOptions {
                start_delay: Duration::from_millis(100),
                busy_delay: Duration::from_millis(50),
                idle_delay: Duration::from_millis(50),
                ..opts()
            });
        })),
        ..Options::default()
    });
    *fake.state.lock().unwrap() = Some(Arc::clone(&world.app.state));
    // locked: a direct round finds no vault
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.outcome, Outcome::Skipped);
    world.unlock().await;
    let admin = world.tokens().admin;
    submit(&world, &[listen("l1", "grup a", "albüm a", 1)]);
    put_config(&world, &admin, config_music()).await;
    // the task of this unlock picks it up by itself
    for _ in 0..200 {
        if fake.commits.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(fake.commits.load(Ordering::SeqCst), 1);
    // after the lock nothing runs any more
    let reply = world
        .send("POST", "/v1/lock", &[("Authorization", &admin)], None)
        .await;
    assert_eq!(reply.status, 204);
    let (plans, fetches) = (fake.plans.load(Ordering::SeqCst), fake.fetches());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        (fake.plans.load(Ordering::SeqCst), fake.fetches()),
        (plans, fetches)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn results_are_counted_the_rejected_host_is_kept_and_not_found_is_retried_after_a_week() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[movie("m1", 100, 1), listen("l1", "grup", "albüm", 2)],
    );
    put_config(&world, &admin, config_both()).await;
    {
        let mut answer = fake.answer.lock().unwrap();
        answer.insert(
            "tmdb".into(),
            json!({"status": "not_found", "provider": "tmdb"}),
        );
        answer.insert(
            "musicbrainz".into(),
            json!({"status": "unavailable", "provider": "musicbrainz", "reason": "unsafe_url",
                   "rejected_host": "ia1.us.archive.org"}),
        );
    }
    let big = AutoOptions {
        tmdb_per_round: 10,
        music_per_round: 10,
        ..opts()
    };
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!(report.processed, 2);
    let first =
        json!({"ready": 0, "ready_no_cover": 0, "not_found": 1, "unavailable": {"unsafe_url": 1}});
    let auto = get_config(&world, &admin).await["auto"].clone();
    assert_eq!(auto["last_results"], first);
    assert_eq!(auto["total_results"], first);
    assert_eq!(auto["last_rejected_host"], "ia1.us.archive.org");
    // inside the windows nothing is asked again
    let idle = media_auto::round(&world.app.state, &big).await;
    assert_eq!((idle.outcome, fake.fetches()), (Outcome::Idle, 2));
    // 15 minutes: only the unavailable one is retried; now it has a cover
    fake.answer.lock().unwrap().insert(
        "musicbrainz".into(),
        json!({"status": "ready", "provider": "musicbrainz", "cover_source": "coverartarchive"}),
    );
    world.advance(901);
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!((report.processed, fake.fetches()), (1, 3));
    let auto = get_config(&world, &admin).await["auto"].clone();
    assert_eq!(
        auto["last_results"],
        json!({"ready": 1, "ready_no_cover": 0, "not_found": 0, "unavailable": {}})
    );
    assert_eq!(
        auto["total_results"],
        json!({"ready": 1, "ready_no_cover": 0, "not_found": 1, "unavailable": {"unsafe_url": 1}})
    );
    assert_eq!(auto["last_rejected_host"], Value::Null);
    // a week later the not_found one is asked again (a new provider or key may know it)
    fake.answer.lock().unwrap().insert(
        "tmdb".into(),
        json!({"status": "ready", "provider": "tmdb"}),
    );
    world.advance(7 * 86_400);
    let report = media_auto::round(&world.app.state, &big).await;
    assert_eq!((report.processed, fake.fetches()), (1, 4));
    let auto = get_config(&world, &admin).await["auto"].clone();
    assert_eq!(
        auto["last_results"],
        json!({"ready": 0, "ready_no_cover": 1, "not_found": 0, "unavailable": {}})
    );
}

// ---- K33: track lengths ------------------------------------------------------------------------

fn instant(id: &str, artist: &str, title: &str, minute: u32) -> Event {
    Event::from_value(&json!({
        "id": id, "kind": "instant", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:{id}"),
        "title": title, "subtitle": artist, "started_at": at(minute),
        "meta": {"artist": artist, "album": null},
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn listens_without_a_duration_get_their_track_length_looked_up_within_the_quota() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[
            instant("a1", "Sanatçı", "Bir", 1),
            instant("a2", "Sanatçı", "Bir", 2), // same track: one lookup
            instant("a3", "Sanatçı", "İki", 3),
            instant("a4", "Sanatçı", "Üç", 4),
            listen("s1", "Sanatçı", "Albüm", 5), // reported 30 s: nothing to estimate
        ],
    );
    put_config(&world, &admin, config_music()).await;
    let lengths = AutoOptions {
        music_per_round: 0,
        length_per_round: 2,
        ..opts()
    };
    let report = media_auto::round(&world.app.state, &lengths).await;
    assert_eq!(report.outcome, Outcome::Worked);
    assert_eq!(report.processed, 2);
    assert_eq!(
        fake.providers(),
        ["length", "length"],
        "quota of two lengths"
    );
    let second = media_auto::round(&world.app.state, &lengths).await;
    assert_eq!(
        second.processed, 1,
        "the third track, the first two are cached"
    );
    assert_eq!(fake.fetches(), 3);
    let third = media_auto::round(&world.app.state, &lengths).await;
    assert_eq!(third.outcome, Outcome::Idle);
    assert_eq!(fake.fetches(), 3, "answered lengths are not asked again");
    // the answer is in the length cache, and a cover tally never counts it
    let key = kapi_store::track_length::key("sanatçi", "bir");
    assert_eq!(
        kapi_store::track_length::get(&world.live().db, &key)
            .unwrap()
            .unwrap()
            .length_s,
        Some(200)
    );
    let status = media_auto::status(&world.live().db);
    assert_eq!(status["total_results"]["ready"], 0);
    assert_eq!(status["total_processed"], 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limited_music_provider_stops_length_lookups_for_the_round() {
    let (world, fake, admin) = world().await;
    submit(
        &world,
        &[
            instant("a1", "Sanatçı", "Bir", 1),
            instant("a2", "Sanatçı", "İki", 2),
            instant("a3", "Sanatçı", "Üç", 3),
        ],
    );
    put_config(&world, &admin, config_music()).await;
    *fake.limited.lock().unwrap() = Some("musicbrainz".to_owned());
    let lengths = AutoOptions {
        music_per_round: 0,
        length_per_round: 5,
        ..opts()
    };
    let report = media_auto::round(&world.app.state, &lengths).await;
    assert_eq!(report.outcome, Outcome::Failed("rate_limited"));
    assert_eq!(fake.fetches(), 0);
    assert_eq!(
        fake.plans.load(Ordering::SeqCst),
        1,
        "the breaker ends the round after one plan"
    );
}

/// K52: the genres of a provider answer land in the media cache under the event's own content
/// key, which is where the Wrapped genres document reads them; budgets stay the cover job's.
#[tokio::test(flavor = "multi_thread")]
async fn genres_of_the_answers_are_cached_under_the_event_content_key() {
    let (world, fake, admin) = world().await;
    fake.answer.lock().unwrap().insert(
        "tmdb".into(),
        json!({"status": "ready", "provider": "tmdb", "genres": ["Action", "Sci-Fi"]}),
    );
    fake.answer.lock().unwrap().insert(
        "musicbrainz".into(),
        json!({"status": "ready", "provider": "musicbrainz", "genres": ["rock"]}),
    );
    let events = [movie("m1", 603, 2), listen("l1", "grup a", "albüm a", 1)];
    submit(&world, &events);
    put_config(&world, &admin, config_both()).await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(report.processed, 2);
    let live = world.live();
    for (event, expected) in [
        (&events[0], json!(["Action", "Sci-Fi"])),
        (&events[1], json!(["rock"])),
    ] {
        let key = kapi_api::media_routes::target_for(event).unwrap().key();
        let entry = kapi_store::media::cached(&live.db, &key).unwrap().unwrap();
        assert_eq!(entry.metadata["genres"], expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_cache_makes_room_for_new_listens_and_skips_older_ones() {
    let (world, fake, admin) = world().await;
    let middle = kapi_model::Utc::parse(&at(5)).unwrap().micros() as f64 / 1e6;
    world
        .live()
        .db
        .transaction(|c| {
            for i in 0..kapi_store::media::MAX_ENTRIES {
                c.execute(
                    "INSERT INTO media_cache (content_id, metadata_json, event_at) \
                     VALUES (?, '{\"status\": \"ready\"}', ?)",
                    (format!("fill:{i:05}"), middle),
                )?;
            }
            Ok(())
        })
        .unwrap();
    submit(
        &world,
        &[
            listen("old", "grup a", "eski albüm", 1),
            listen("new", "grup b", "yeni albüm", 9),
        ],
    );
    put_config(&world, &admin, config_music()).await;
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Worked, 1));
    // Only the newer listen was looked up; the older one would only be refused.
    assert_eq!(fake.fetches(), 1);
    let key = fake.fetched.lock().unwrap()[0].1.clone();
    assert!(kapi_store::media::cached(&world.live().db, &key)
        .unwrap()
        .is_some());
    let count: i64 = world
        .live()
        .db
        .read(|c| c.one("SELECT COUNT(*) FROM media_cache", [], |r| r.get(0)))
        .unwrap()
        .unwrap();
    assert_eq!(count, kapi_store::media::MAX_ENTRIES);
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, fake.fetches()), (Outcome::Idle, 1));
    assert_eq!(stored_auto(&world).unwrap()["last_error"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn igdb_auto_enriches_game_events_when_enabled_with_credentials() {
    let (world, fake, admin) = world().await;
    let game = Event::from_value(&json!({
        "id": "ra-game-1",
        "kind": "instant",
        "type": "game",
        "source": "retroachievements",
        "device_id": DEVICE,
        "dedup_key": "retroachievements:play:acct:1:2026-11-10T10:05:00Z",
        "title": "Chrono Trigger",
        "subtitle": "SNES",
        "started_at": at(5),
        "meta": {"ra_game_id": 1, "console": "SNES", "num_achieved": 5, "num_possible": 50},
    }))
    .unwrap();
    submit(&world, std::slice::from_ref(&game));
    // Disabled by default: nothing runs
    let skipped = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!(skipped.outcome, Outcome::Skipped);
    // Enable IGDB with credentials
    put_config(
        &world,
        &admin,
        json!({
            "tmdb_enabled": false,
            "music_enabled": false,
            "user_agent": "",
            "igdb_enabled": true,
            "igdb_client_id": "fixture_client_id",
            "igdb_client_secret": "fixture_client_secret",
        }),
    )
    .await;
    fake.answer.lock().unwrap().insert(
        "igdb".into(),
        json!({
            "status": "ready",
            "provider": "igdb",
            "kind": "game",
            "genres": ["Role-playing (RPG)"],
            "release_year": 1995,
            "developer": "Square",
            "cover_image_id": "co1234",
            "attribution": "Data provided by IGDB.",
        }),
    );
    let report = media_auto::round(&world.app.state, &opts()).await;
    assert_eq!((report.outcome, report.processed), (Outcome::Worked, 1));
    assert_eq!(fake.providers(), ["igdb"]);
    let key = kapi_api::media_routes::target_for(&game).unwrap().key();
    let cached = kapi_store::media::cached(&world.live().db, &key)
        .unwrap()
        .unwrap();
    assert_eq!(cached.metadata["cover_image_id"], "co1234");
    assert_eq!(stored_auto(&world).unwrap()["total_results"]["ready"], 1);
}
