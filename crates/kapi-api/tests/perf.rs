//! P.8b performance measurement: time and memory of every API read path (and the main write
//! paths) over one large synthetic vault. Everything is invented: a temporary vault, a manual
//! clock, an in-process client; no socket, no real source.
//!
//! The test is `#[ignore]`d (it fills ~500 000 rows and takes minutes in a debug build). Run it with
//!
//! ```text
//! scripts/agent-safe-run.py --rust /usr/bin/env CARGO_INCREMENTAL=0 \
//!     /opt/kapi-rust/bin/cargo test -j 4 -p kapi-api --release --locked --offline \
//!     --test perf -- --ignored --nocapture
//! ```
//!
//! It prints a Markdown table (see `docs/PERFORMANCE.md`-style `docs/PERFORMANS.md`) and asserts
//! only machine independent properties: statuses, and that the export never buffers its result.
//! The thresholds (500 ms per read request, 64 MiB peak RSS growth) are reported, not asserted.
//! Peak memory is read from this process's own `/proc/self/status` (VmHWM, reset through
//! `/proc/self/clear_refs` before each request); no other process is looked at.
mod common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use common::*;
use http_body_util::BodyExt;
use kapi_api::state::Config;
use kapi_api::App;
use kapi_model::{Event, Utc};
use kapi_store::{KdfParams, Vault};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- scale (realistic upper bound for a few years of personal data) -----------------------------

const LISTENS: u64 = 300_000;
const WATCHES: u64 = 20_000;
const GAMES: u64 = 5_000;
const BOOKS: u64 = 2_000;
const ACHIEVEMENTS: u64 = 3_000;
/// 2024-01-01T00:00:00Z; the fixture spans 1 050 days (to 2026-11-16).
const BASE: i64 = 1_704_067_200;
const DAYS: i64 = 1_050;
const TASKS: usize = 2_000;
const WORKDAYS: usize = 5_000;

// ---- process memory (own process only) -----------------------------------------------------------

fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|l| l.strip_prefix(field))
                .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        })
        .unwrap_or(0)
}

fn rss_kb() -> u64 {
    status_kb("VmRSS:")
}

/// Reset this process's peak-RSS watermark to the current RSS.
fn reset_peak() -> bool {
    std::fs::write("/proc/self/clear_refs", "5").is_ok()
}

fn mib(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

// ---- the big world ---------------------------------------------------------------------------------

fn big_world(kdf: KdfParams) -> World {
    let data = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let (vault, _recovery) = Vault::create(data.path(), PASSWORD, kdf).unwrap();
    vault.lock();
    let clock = Arc::new(AtomicI64::new(Utc::parse(AT).unwrap().micros()));
    let shared = Arc::clone(&clock);
    let mut config = Config::new(data.path());
    config.clock = Arc::new(move || Utc::from_micros(shared.load(Ordering::SeqCst)).unwrap());
    config.runtime_dir = Some(runtime.path().to_owned());
    config.panel_dir = Some(panel_dir());
    config.device_id_source = Some(Arc::new(|| Ok(DEVICE.to_owned())));
    config.export_burst = 1000.0;
    config.export_rate = 1000.0;
    World {
        app: App::new(vault, config),
        clock,
        data,
        runtime,
    }
}

fn iso(expr: &str) -> String {
    format!("strftime('%Y-%m-%dT%H:%M:%S', {expr}, 'unixepoch') || '.000000Z'")
}

/// Bulk rows through one recursive CTE each (the ingest path is measured separately).
fn fill(world: &World) {
    let db = &world.live().db;
    let device = DEVICE;
    let stamp = "'2026-11-15T12:30:00.000000Z'";
    let cols = "id, kind, type, source, device_id, dedup_key, content_key, title, subtitle, \
                started_at, duration_s, ended_at, meta_json, created_at, updated_at";
    let cte = |n: u64| {
        format!(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < {})",
            n - 1
        )
    };
    // listens: 600 artists, 9 000 track names, 1 800 albums
    let at = |step: i64| format!("{BASE} + i * {step} + (i * 7919) % 300");
    let listen = format!(
        "{} INSERT INTO events ({cols}) SELECT printf('l-%07d', i), 'span', 'listen', 'lastfm', '{device}', \
         'lastfm:l-' || i, 'ck-l-' || i, 'Parça ' || (i % 9000), 'Sanatçı ' || ((i * 31) % 600), \
         {s}, 30 + i % 300, {e}, \
         '{{\"artist\":\"Sanatçı ' || ((i * 31) % 600) || '\",\"album\":\"Albüm ' || ((i * 31) % 600 * 3 + i % 3) || '\"}}', \
         {stamp}, {stamp} FROM n",
        cte(LISTENS),
        s = iso(&at(302)),
        e = iso(&format!("{} + 30 + i % 300", at(302))),
    );
    let watch = format!(
        "{} INSERT INTO events ({cols}) SELECT printf('w-%07d', i), 'span', 'watch', 'trakt', '{device}', \
         'trakt:w-' || i, 'ck-w-' || i, 'Bölüm ' || (i % 40), 'Dizi ' || (i % 60), {s}, 600 + i % 6000, {e}, \
         '{{\"show\":\"Dizi ' || (i % 60) || '\",\"season\":' || (1 + i % 4) || '}}', {stamp}, {stamp} FROM n",
        cte(WATCHES),
        s = iso(&at(4536)),
        e = iso(&format!("{} + 600 + i % 6000", at(4536))),
    );
    let game = format!(
        "{} INSERT INTO events ({cols}) SELECT printf('g-%07d', i), 'span', 'game', 'steam', '{device}', \
         'steam:g-' || i, 'ck-g-' || i, 'Oyun ' || (i % 80), NULL, {s}, 60 + i % 7200, {e}, \
         '{{\"estimated\":false}}', {stamp}, {stamp} FROM n",
        cte(GAMES),
        s = iso(&at(18_144)),
        e = iso(&format!("{} + 60 + i % 7200", at(18_144))),
    );
    let book = format!(
        "{} INSERT INTO events ({cols}) SELECT printf('b-%07d', i), 'instant', 'read', 'hardcover', '{device}', \
         'hardcover:b-' || i, 'ck-b-' || i, 'Kitap ' || (i % 300), NULL, {s}, NULL, NULL, \
         '{{\"source_completion_current\":true,\"time_precision\":\"day\",\"source_finished_at\":\"' || date({t}, 'unixepoch') || '\",\"source_title\":\"Kitap ' || (i % 300) || '\"}}', {stamp}, {stamp} FROM n",
        cte(BOOKS),
        s = iso(&at(45_360)),
        t = at(45_360),
    );
    let achievement = format!(
        "{} INSERT INTO events ({cols}) SELECT printf('a-%07d', i), 'instant', 'achievement', 'steam', '{device}', \
         'steam:a-' || i, 'ck-a-' || i, 'Başarım ' || (i % 30), NULL, {s}, NULL, NULL, \
         '{{\"game\":\"Oyun ' || (i % 80) || '\"}}', {stamp}, {stamp} FROM n",
        cte(ACHIEVEMENTS),
        s = iso(&at(30_240)),
    );
    // usage: one row per hour × (4 apps + 3 domains)
    let hours = DAYS as u64 * 24;
    let usage = format!(
        "WITH RECURSIVE h(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM h WHERE i < {}), \
         k(j) AS (SELECT 0 UNION ALL SELECT j + 1 FROM k WHERE j < 6) \
         INSERT INTO usage_hours (hour, kind, name_key, name, device_id, seconds, updated_at) \
         SELECT {hour}, CASE WHEN j < 4 THEN 'app' ELSE 'domain' END, \
         CASE WHEN j < 4 THEN 'uygulama ' || j ELSE 'alan' || j || '.example.test' END, \
         CASE WHEN j < 4 THEN 'Uygulama ' || j ELSE 'alan' || j || '.example.test' END, \
         '{device}', 1 + (i * 31 + j * 17) % 3600, {stamp} FROM h, k",
        hours - 1,
        hour = iso(&format!("{BASE} + i * 3600")),
    );
    let started = Instant::now();
    for (name, sql) in [
        ("listen", listen),
        ("watch", watch),
        ("game", game),
        ("read", book),
        ("achievement", achievement),
        ("usage", usage),
    ] {
        let t = Instant::now();
        db.execute(&sql, []).unwrap();
        eprintln!("fixture {name}: {:?}", t.elapsed());
    }
    // Super Productivity: tasks and workdays through the real writer
    let task = |i: usize| {
        let project = i % 40;
        json!({
            "task_id": format!("t-{i}"), "title": format!("Görev {i}"),
            "project_id": format!("p-{project}"), "project_title": format!("Proje {project}"),
            "parent_id": null, "parent_title": null, "is_parent": false, "is_done": i.is_multiple_of(3),
            "is_current": i == 0, "due_day": null, "time_estimate_ms": 3_600_000,
        })
    };
    let tasks: Vec<Value> = (0..TASKS).map(task).collect();
    let days: Vec<Value> = (0..WORKDAYS)
        .map(|i| {
            let t = &tasks[i % TASKS];
            let day = Utc::from_civil(2024, 1, 1, 0, 0, 0, 0)
                .unwrap()
                .checked_add_seconds((i as i64 % DAYS) * 86_400)
                .unwrap()
                .json();
            json!({
                "task_id": t["task_id"], "title": t["title"], "project_id": t["project_id"],
                "project_title": t["project_title"], "parent_title": null, "day": &day[..10],
                "spent_ms": 600_000 + (i as i64 % 7) * 600_000, "timezone": "UTC", "day_start_hour": 0,
            })
        })
        .collect();
    assert!(world
        .live()
        .ingest
        .replace_productivity(&tasks, &days)
        .unwrap());
    eprintln!("fixture total: {:?}", started.elapsed());
}

// ---- measuring --------------------------------------------------------------------------------------

struct Row {
    name: String,
    status: u16,
    cold: Duration,
    warm: Duration,
    peak_kb: u64,
    bytes: usize,
    polls: u32,
    /// The slowest single HTTP request of the cold run (a job is many requests).
    request: Duration,
}

/// One request; a `202` job is polled to its end. `(status, bytes, polls, slowest single request)`.
async fn fetch(world: &World, path: &str, headers: &[(&str, &str)]) -> (u16, usize, u32, Duration) {
    let mut slowest = Duration::ZERO;
    let mut timed = |started: Instant| slowest = slowest.max(started.elapsed());
    let started = Instant::now();
    let mut reply = world.send("GET", path, headers, None).await;
    timed(started);
    let mut polls = 0;
    while reply.status == 202 || reply.status == 429 {
        if reply.status == 429 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let started = Instant::now();
            reply = world.send("GET", path, headers, None).await;
            timed(started);
            continue;
        }
        let id = reply.json()["job_id"].as_str().unwrap().to_owned();
        polls += 1;
        let started = Instant::now();
        reply = world
            .send("GET", &format!("/v1/summary/jobs/{id}"), headers, None)
            .await;
        timed(started);
        assert!(polls < 100_000, "the job never settled");
    }
    if reply.status != 200 {
        eprintln!("note: {path} answered {}: {:?}", reply.status, reply.json());
    }
    (reply.status, reply.body.len(), polls, slowest)
}

async fn measure(world: &World, name: &str, path: &str, headers: &[(&str, &str)]) -> Row {
    let before = rss_kb();
    reset_peak();
    let started = Instant::now();
    let (status, bytes, polls, request) = fetch(world, path, headers).await;
    let cold = started.elapsed();
    let mut peak = status_kb("VmHWM:").saturating_sub(before);
    let before = rss_kb();
    reset_peak();
    let started = Instant::now();
    let again = fetch(world, path, headers).await;
    let warm = started.elapsed();
    peak = peak.max(status_kb("VmHWM:").saturating_sub(before));
    assert_eq!(again.0, status, "{name}: the second call answers the same");
    let row = Row {
        name: name.to_owned(),
        status,
        cold,
        warm,
        peak_kb: peak,
        bytes,
        polls,
        request,
    };
    print_row(&row);
    row
}

fn print_row(r: &Row) {
    println!(
        "| {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} |",
        r.name,
        r.status,
        r.cold.as_secs_f64() * 1000.0,
        r.request.as_secs_f64() * 1000.0,
        r.warm.as_secs_f64() * 1000.0,
        mib(r.peak_kb),
        r.bytes,
        r.polls
    );
}

struct Streamed {
    status: u16,
    first_byte: Duration,
    total: Duration,
    bytes: usize,
    frames: usize,
    biggest: usize,
}

/// A streamed GET that never keeps the body (what a real client does with `curl > /dev/null`).
async fn stream(world: &World, path: &str, headers: &[(&str, &str)]) -> Streamed {
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let started = Instant::now();
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .expect("connection aborted");
    let (parts, mut body) = response.into_parts();
    let mut out = Streamed {
        status: parts.status.as_u16(),
        first_byte: Duration::ZERO,
        total: Duration::ZERO,
        bytes: 0,
        frames: 0,
        biggest: 0,
    };
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else { break };
        if let Ok(data) = frame.into_data() {
            if out.frames == 0 {
                out.first_byte = started.elapsed();
            }
            out.frames += 1;
            out.bytes += data.len();
            out.biggest = out.biggest.max(data.len());
        }
    }
    out.total = started.elapsed();
    out
}

fn dir_size(path: &std::path::Path) -> u64 {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_size(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

fn perf_event(n: u64, at: Utc) -> Event {
    Event::from_value(&json!({
        "id": format!("perf-{n:07}"), "kind": "span", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:perf-{n}"),
        "title": format!("Yeni Parça {}", n % 777), "subtitle": format!("Sanatçı {}", n % 600),
        "started_at": at.checked_add_seconds(-(n as i64) * 200).unwrap().json(), "duration_s": 180,
        "meta": {"artist": format!("Sanatçı {}", n % 600), "album": format!("Albüm {}", n % 50)},
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "P.8b measurement; run with --ignored --nocapture (see the module docs)"]
async fn large_vault_api_performance() {
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    println!(
        "build: {build}, cores: {cores}, clear_refs: {}",
        reset_peak()
    );
    println!("rss at start: {:.1} MiB", mib(rss_kb()));

    // ---- vault creation and unlock with the production Argon2id parameters
    let started = Instant::now();
    let world = big_world(KdfParams::default());
    let create = started.elapsed();
    let started = Instant::now();
    world.unlock().await;
    let first_unlock = started.elapsed();
    let rss_unlocked_empty = rss_kb();
    println!("create (Argon2id default): {create:?}; unlock of the empty vault: {first_unlock:?}");

    fill(&world);
    let tokens = world.tokens();
    {
        let live = world.live();
        let views = world.app.state.views(&live);
        for (field, value) in [
            ("artist", "Sanatçı 7"),
            ("artist", "Sanatçı 11"),
            ("artist", "Sanatçı 301"),
            ("app", "Uygulama 2"),
            ("domain", "alan5.example.test"),
            ("title", "Parça 13"),
            ("game", "Oyun 5"),
            ("show", "Dizi 3"),
        ] {
            views
                .rule(&tokens.private_view, field, value, false)
                .unwrap();
        }
    }
    {
        // the built-in public view is closed by default: open it so /public/* is measured too
        let live = world.live();
        let views = world.app.state.views(&live);
        views
            .update(
                "public",
                "Public",
                &["listen", "watch", "game", "read", "achievement"],
                &["listening", "watching", "app", "game"],
                &["app", "domain"],
                Some(true),
                false,
            )
            .unwrap();
        views.rule("public", "artist", "Sanatçı 5", false).unwrap();
    }
    let rss_filled = rss_kb();

    // ---- lock, then unlock the big vault (Argon2 + database open + storage checks)
    let admin = [("authorization", tokens.admin.as_str())];
    assert_eq!(
        world.send("POST", "/v1/lock", &admin, None).await.status,
        204
    );
    let started = Instant::now();
    world.unlock().await;
    let big_unlock = started.elapsed();
    let sizes = dir_size(world.data.path());
    println!(
        "unlock of the big vault: {big_unlock:?}; vault directory {:.1} MiB; rss unlocked-empty {:.1} MiB, after fill {:.1} MiB, after re-unlock {:.1} MiB",
        sizes as f64 / 1_048_576.0,
        mib(rss_unlocked_empty),
        mib(rss_filled),
        mib(rss_kb())
    );
    // (the lock dropped the session tokens' unlocked state only; tokens stay valid)

    let read = [("authorization", tokens.read.as_str())];
    let private = [("authorization", tokens.private.as_str())];
    println!("\n| uç | durum | soğuk ms (iş toplamı) | en yavaş istek ms | sıcak ms | tepe RSS MiB | bayt | yoklama |");
    println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    let mut rows: Vec<Row> = Vec::new();
    let mut paths: Vec<(String, String, bool)> = Vec::new(); // (name, path, also private)
    let mut add = |name: &str, path: &str, private: bool| {
        paths.push((name.to_owned(), path.to_owned(), private));
    };
    add("summary yıl 2025", "/v1/summary?year=2025", true);
    add("summary yıl 2026", "/v1/summary?year=2026", false);
    add(
        "summary ay 2025-06 limit=20",
        "/v1/summary?year=2025&month=6&limit=20",
        false,
    );
    add(
        "stats/summary yıl 2025",
        "/v1/stats/summary?period=2025",
        true,
    );
    add(
        "stats/summary ay 2026-10",
        "/v1/stats/summary?period=2026-10",
        false,
    );
    add(
        "stats/summary hafta 2026-W45",
        "/v1/stats/summary?period=2026-W45",
        false,
    );
    add(
        "stats/summary gün 2026-11-10",
        "/v1/stats/summary?period=2026-11-10",
        false,
    );
    for section in ["music", "watch", "games", "books", "usage", "work"] {
        add(
            &format!("stats/detail/{section} yıl 2025"),
            &format!("/v1/stats/detail/{section}?period=2025"),
            false,
        );
    }
    add(
        "stats/series yıl 2025 ay",
        "/v1/stats/series?period=2025&bucket=month",
        false,
    );
    add(
        "stats/series ay 2026-10 gün",
        "/v1/stats/series?period=2026-10&bucket=day",
        false,
    );
    add(
        "stats/series gün 2026-11-10 saat",
        "/v1/stats/series?period=2026-11-10",
        false,
    );
    add(
        "stats/series 2024-01-01..2026-11-02 hafta",
        "/v1/stats/series?start=2024-01-01&end=2026-11-02&bucket=week",
        false,
    );
    add(
        "stats/series 400 gün",
        "/v1/stats/series?start=2024-01-01&end=2025-02-04&bucket=day",
        false,
    );
    for kind in kapi_store::summaries::ALL_RANKS {
        add(
            &format!("stats/top {kind} tümü"),
            &format!("/v1/stats/top?kind={kind}&period=all&limit=100"),
            kind == "tracks",
        );
    }
    add(
        "stats/top tracks yıl 2025",
        "/v1/stats/top?kind=tracks&period=2025",
        false,
    );
    add(
        "stats/top artists 2024-06..2025-06",
        "/v1/stats/top?kind=artists&start=2024-06-01&end=2025-06-01",
        false,
    );
    // 8.3: the yearly highlights; 2024 has no history, 2025 one year and 2026 two years of it
    add("wrapped 2024 (geçmişsiz)", "/v1/wrapped/2024", false);
    add("wrapped 2025", "/v1/wrapped/2025", true);
    add("wrapped 2026 (kısmi)", "/v1/wrapped/2026", false);
    add("timeline (ilk sayfa 50)", "/v1/timeline", true);
    add("timeline limit=500", "/v1/timeline?limit=500", false);
    add(
        "timeline type=listen hafta",
        "/v1/timeline?type=listen&start=2026-11-02T00:00:00Z&end=2026-11-09T00:00:00Z&limit=500",
        false,
    );
    add(
        "timeline type=watch tüm zaman",
        "/v1/timeline?type=watch&limit=100",
        false,
    );
    add(
        "usage total 366 gün",
        "/v1/usage?start=2025-11-14T00:00:00Z&end=2026-11-15T00:00:00Z&limit=500",
        true,
    );
    add(
        "usage total app 366 gün",
        "/v1/usage?kind=app&start=2025-11-14T00:00:00Z&end=2026-11-15T00:00:00Z",
        false,
    );
    add(
        "usage group=hour 31 gün",
        "/v1/usage?group=hour&start=2026-10-15T00:00:00Z&end=2026-11-15T00:00:00Z",
        false,
    );
    add(
        "usage group=hour 366 gün",
        "/v1/usage?group=hour&start=2025-11-14T00:00:00Z&end=2026-11-15T00:00:00Z",
        false,
    );
    add("now", "/v1/now", false);
    add("public/now", "/public/now", false);
    add("public/timeline", "/public/timeline", false);
    add("public/usage", "/public/usage", false);
    add("productivity", "/v1/productivity", false);
    add(
        "productivity limit=100",
        "/v1/productivity?limit=100",
        false,
    );
    add(
        "productivity/worklog 365 gün limit=100",
        "/v1/productivity/worklog?limit=100&start=2025-01-01&end=2026-01-01",
        false,
    );
    add("sources", "/v1/sources", false);
    add("sync/status", "/v1/sync/status", false);
    add("status", "/v1/status", false);
    add("panel/overview", "/v1/panel/overview", false);
    add("tokens", "/v1/tokens", false);
    add("views", "/v1/views", false);
    add("rules", "/v1/rules", false);
    add("settings", "/v1/settings", false);
    add("device", "/v1/device", false);
    add("discover/continue", "/v1/discover/continue", false);
    // calendar / recommendations / similar need a TMDB token and the network: not measured
    for (name, path, also_private) in paths {
        let headers: &[(&str, &str)] = if path.starts_with("/public/") {
            &[]
        } else if [
            "/v1/tokens",
            "/v1/views",
            "/v1/rules",
            "/v1/panel",
            "/v1/status",
            "/v1/device",
            "/v1/settings",
            "/v1/sync",
            "/v1/sources",
        ]
        .iter()
        .any(|p| path.starts_with(p))
        {
            &admin
        } else {
            &read
        };
        rows.push(measure(&world, &name, &path, headers).await);
        if also_private {
            rows.push(
                measure(
                    &world,
                    &format!("{name} [kısıtlı görünüm]"),
                    &path,
                    &private,
                )
                .await,
            );
        }
    }

    // ---- deep timeline paging (a cursor chain of 500-row pages, newest first)
    println!("\ntimeline derin sayfalama (limit=500, her 20. sayfa):");
    for (label, headers) in [("sahip", &read[..]), ("kısıtlı görünüm", &private[..])] {
        let mut cursor: Option<String> = None;
        let mut line = Vec::new();
        for page in 1..=100 {
            let path = match &cursor {
                None => "/v1/timeline?limit=500".to_owned(),
                Some(c) => format!("/v1/timeline?limit=500&cursor={c}"),
            };
            let started = Instant::now();
            let reply = world.send("GET", &path, headers, None).await;
            let took = started.elapsed();
            assert_eq!(reply.status, 200, "page {page}");
            if page == 1 || page % 20 == 0 {
                line.push(format!("s{page}: {:.1} ms", took.as_secs_f64() * 1000.0));
            }
            cursor = reply.json()["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        println!("| timeline sayfalama [{label}] | {} |", line.join(", "));
    }

    // ---- export (streamed, never buffered)
    println!("\nexport:");
    for (name, path) in [
        ("export tamamı (ndjson)", "/v1/export"),
        ("export kind=view", "/v1/export?kind=view"),
    ] {
        let before = rss_kb();
        reset_peak();
        let s = stream(&world, path, &admin).await;
        let peak = status_kb("VmHWM:").saturating_sub(before);
        println!(
            "| {name} | {} | ilk bayt {:.1} ms | toplam {:.1} ms | tepe {:.1} MiB | {} bayt | {} çerçeve (en büyük {}) |",
            s.status,
            s.first_byte.as_secs_f64() * 1000.0,
            s.total.as_secs_f64() * 1000.0,
            mib(peak),
            s.bytes,
            s.frames,
            s.biggest
        );
        assert_eq!(s.status, 200);
        if path == "/v1/export" {
            assert!(s.bytes > 50_000_000, "{}", s.bytes);
            // machine independent: the result is streamed in small frames, never one buffer
            assert!(
                s.biggest * 100 < s.bytes,
                "largest frame {} of {}",
                s.biggest,
                s.bytes
            );
            assert!(s.frames > 500, "{} frames", s.frames);
        }
    }

    // ---- write paths
    println!("\nyazma yolları:");
    let now = Utc::from_micros(world.clock.load(Ordering::SeqCst)).unwrap();
    let live = world.live();
    let batch: Vec<Event> = (0..1000).map(|n| perf_event(n, now)).collect();
    let t = Instant::now();
    let result = live.ingest.submit_events(&batch).unwrap();
    println!(
        "| submit_events 1000 yeni olay | {:.1} ms | {result:?} |",
        t.elapsed().as_secs_f64() * 1000.0
    );
    let t = Instant::now();
    let result = live.ingest.submit_events(&batch).unwrap();
    println!(
        "| submit_events 1000 olay (hepsi yinelenen) | {:.1} ms | {result:?} |",
        t.elapsed().as_secs_f64() * 1000.0
    );
    let t = Instant::now();
    live.ingest
        .upsert_usage(
            &(0..1000)
                .map(|i| {
                    kapi_model::UsageHour::from_value(&json!({
                        "hour": Utc::from_civil(2026, 11, 1, 0, 0, 0, 0).unwrap()
                            .checked_add_seconds((i % 300) * 3600).unwrap().json(),
                        "kind": "app", "name": format!("Yeni Uygulama {}", i / 300), "seconds": 120,
                        "device_id": DEVICE,
                    }))
                    .unwrap()
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    println!(
        "| upsert_usage ~1000 saat satırı | {:.1} ms | |",
        t.elapsed().as_secs_f64() * 1000.0
    );

    live.db
        .transaction(|c| c.put_setting_json("source:scrobble", &json!({"enabled": true})))
        .unwrap();
    let scrobble = world
        .app
        .state
        .tokens(&live)
        .create_token("perf-scrobble", &["scrobble.write"], "owner")
        .unwrap();
    let auth = format!("Token {scrobble}");
    let unix = world.clock.load(Ordering::SeqCst) / 1_000_000;
    let single = |offset: i64| {
        json!({"listen_type": "single", "payload": [{"listened_at": unix - offset,
            "track_metadata": {"artist_name": "Perf Sanatçı", "track_name": format!("Tek {offset}")}}]})
    };
    let mut singles = Vec::new();
    for k in 0..5 {
        let t = Instant::now();
        let r = world
            .send(
                "POST",
                "/apis/listenbrainz/1/submit-listens",
                &[("authorization", &auth)],
                Some(single(60 + k)),
            )
            .await;
        assert_eq!(r.status, 200, "{:?}", r.json());
        singles.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    println!("| scrobble single (5 çağrı) | ms: {singles:.1?} | |");
    let import = |tag: &str| {
        let list: Vec<Value> = (0..1000)
            .map(|i| json!({"listened_at": unix - 500_000 + i * 200,
                "track_metadata": {"artist_name": format!("İçe {}", i % 50), "track_name": format!("{tag}{i}")}}))
            .collect();
        json!({"listen_type": "import", "payload": list})
    };
    for (label, tag) in [
        ("scrobble import 1000 yeni", "A"),
        ("scrobble import 1000 (hepsi yinelenen)", "A"),
    ] {
        let before = rss_kb();
        reset_peak();
        let t = Instant::now();
        let r = world
            .send(
                "POST",
                "/apis/listenbrainz/1/submit-listens",
                &[("authorization", &auth)],
                Some(import(tag)),
            )
            .await;
        assert_eq!(r.status, 200, "{:?}", r.json());
        println!(
            "| {label} | {:.1} ms | tepe {:.1} MiB |",
            t.elapsed().as_secs_f64() * 1000.0,
            mib(status_kb("VmHWM:").saturating_sub(before))
        );
    }

    // ---- summary of the offenders
    let mut slow: Vec<&Row> = rows.iter().collect();
    slow.sort_by_key(|r| std::cmp::Reverse(r.cold.max(r.warm)));
    println!("\nen yavaş 10:");
    for r in slow.iter().take(10) {
        print_row(r);
    }
    let over: Vec<&Row> = rows
        .iter()
        .filter(|r| r.request > Duration::from_millis(500) || r.peak_kb > 64 * 1024)
        .collect();
    println!(
        "\neşik aşanlar (tek istek >500 ms ya da tepe >64 MiB): {}",
        over.len()
    );
    for r in &over {
        print_row(r);
    }
    println!(
        "rss at end: {:.1} MiB, VmHWM: {:.1} MiB",
        mib(rss_kb()),
        mib(status_kb("VmHWM:"))
    );
    // regression (P.8b): a multi-type timeline filter once forced a 300k-row sort, which the
    // restricted-view step budget turned into a 422
    let public_page = rows.iter().find(|r| r.name == "public/timeline").unwrap();
    assert_eq!(
        public_page.status, 200,
        "public/timeline must not overrun its query budget"
    );
    // every endpoint answered something sensible (a 4xx here would be a wrong measurement)
    for r in &rows {
        assert!(
            r.status == 200 || r.status == 404 || r.status == 422 || r.status == 429,
            "{}: status {}",
            r.name,
            r.status
        );
    }
}
