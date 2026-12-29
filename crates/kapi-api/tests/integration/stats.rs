//! 7.0.1 acceptance: the `/v1/stats/*` statistics endpoints and the store layer under them
//! (`kapi-store::stats` + `Steps::stats`). Everything is synthetic: temporary vaults, manual
//! clocks, an in-process transport.
//!
//! The privacy proof is an *oracle* test: a store holding every record answers a restricted
//! view; a second store holding only the records that view may see answers the same questions;
//! the two answers must be identical JSON for every endpoint and every period. Nothing a view
//! hides can therefore reach any count, total, ranking, series bucket or comparison.
use crate::common;
use common::*;
use kapi_api::bridge::{kview, Policy};
use kapi_model::{Event, UsageHour, Utc, Zone};
use kapi_store::ingest::Ingest;
use kapi_store::stats::{top_kind, Grain, Period, Section, StatsQuery};
use kapi_store::summary_jobs::{JobError, Limits, SummaryJobs};
use kapi_store::views::{event_type_names, View, ViewStore};
use kapi_store::{Database, Error, Vault};
use serde_json::{json, Value};
use std::sync::Arc;

const D2: &str = "00000000-0000-4000-8000-000000000002";
const D3: &str = "00000000-0000-4000-8000-000000000003";

// ---- fixtures ------------------------------------------------------------------------------------

struct Store {
    _dir: tempfile::TempDir,
    _vault: Arc<Vault>,
    db: Arc<Database>,
    ingest: Ingest,
}

fn store() -> Store {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(dir.path().join("data"), PASSWORD, TEST_KDF).unwrap();
    let db = Arc::new(
        Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
            Ok(DEVICE.to_owned())
        })
        .unwrap(),
    );
    let at = kapi_model::Utc::parse("2030-01-01T00:00:00Z").unwrap();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || at));
    kapi_store::device::rename_device(&db, "Masaüstü").unwrap();
    db.execute(
        "INSERT INTO devices (id, name) VALUES (?, ?)",
        [D2, "Dizüstü"],
    )
    .unwrap();
    db.execute(
        "INSERT INTO devices (id, name) VALUES (?, ?)",
        [D3, "Gizli Cihaz"],
    )
    .unwrap();
    Store {
        _dir: dir,
        _vault: vault,
        db,
        ingest,
    }
}

/// One synthetic record plus the `field:value` hide rules that would hide it.
enum Item {
    Event(Value),
    Usage(Value),
    /// `(task, [workdays])`
    Work(Value, Vec<Value>),
}

struct Rec {
    item: Item,
    hidden_by: Vec<&'static str>,
}

#[allow(clippy::too_many_arguments)]
fn event(
    id: &str,
    kind: &str,
    source: &str,
    at: &str,
    title: &str,
    subtitle: Option<&str>,
    duration: Option<i64>,
    meta: Value,
) -> Value {
    json!({
        "id": id, "kind": if duration.is_some() { "span" } else { "instant" },
        "type": kind, "source": source, "device_id": DEVICE,
        "dedup_key": format!("{source}:{id}"), "title": title, "subtitle": subtitle,
        "started_at": at, "duration_s": duration, "meta": meta,
    })
}

fn on(mut value: Value, device: &str) -> Value {
    value["device_id"] = json!(device);
    value
}

fn listen(id: &str, at: &str, title: &str, artist: &str, album: &str, d: Option<i64>) -> Value {
    event(
        id,
        "listen",
        "lastfm",
        at,
        title,
        Some(artist),
        d,
        json!({"artist": artist, "album": album}),
    )
}

fn episode(id: &str, at: &str, title: &str, show: &str, s: i64, e: i64, d: i64) -> Value {
    event(
        id,
        "watch",
        "trakt",
        at,
        title,
        Some(show),
        Some(d),
        json!({"type": "episode", "show": show, "season": s, "episode": e}),
    )
}

fn movie(id: &str, at: &str, title: &str, d: i64) -> Value {
    event(
        id,
        "watch",
        "trakt",
        at,
        title,
        None,
        Some(d),
        json!({"type": "movie"}),
    )
}

fn game(id: &str, at: &str, title: &str, d: i64, estimated: bool) -> Value {
    event(
        id,
        "game",
        "steam",
        at,
        title,
        None,
        Some(d),
        json!({"estimated": estimated}),
    )
}

fn achievement(id: &str, at: &str, title: &str, game: &str) -> Value {
    event(
        id,
        "achievement",
        "steam",
        at,
        title,
        Some(game),
        None,
        json!({"game": game}),
    )
}

fn book(id: &str, at: &str, title: &str, finished: &str) -> Value {
    event(
        id,
        "read",
        "hardcover",
        at,
        title,
        None,
        None,
        json!({
            "source_completion_current": true, "time_precision": "day",
            "source_finished_at": finished, "source_title": title,
        }),
    )
}

fn rating(id: &str, at: &str, title: &str) -> Value {
    event(
        id,
        "rating",
        "trakt",
        at,
        title,
        None,
        None,
        json!({"type": "movie", "rating": 8}),
    )
}

fn use_hour(hour: &str, kind: &str, name: &str, seconds: i64, device: &str) -> Value {
    json!({
        "hour": hour, "kind": kind, "name": name, "seconds": seconds,
        "device_id": device, "source": "activitywatch",
    })
}

fn task(id: &str, title: &str, project: Option<(&str, &str)>) -> Value {
    json!({
        "task_id": id, "title": title,
        "project_id": project.map(|p| p.0), "project_title": project.map(|p| p.1),
        "parent_id": null, "parent_title": null, "is_parent": false, "is_done": false,
        "is_current": false, "due_day": null, "time_estimate_ms": 0,
    })
}

fn workday(task: &Value, day: &str, ms: i64) -> Value {
    json!({
        "task_id": task["task_id"], "title": task["title"], "project_id": task["project_id"],
        "project_title": task["project_title"], "parent_title": null, "day": day,
        "spent_ms": ms, "timezone": "UTC", "day_start_hour": 0,
    })
}

fn rec(item: Item) -> Rec {
    Rec {
        item,
        hidden_by: Vec::new(),
    }
}

fn secret(item: Item, hidden_by: &[&'static str]) -> Rec {
    Rec {
        item,
        hidden_by: hidden_by.to_vec(),
    }
}

/// The week of 2026-11-16 (ISO 2026-W47) is the centre of the fixture; the week before, the
/// week after, and other years supply comparison and boundary data.
fn records() -> Vec<Rec> {
    let e = Item::Event;
    let u = Item::Usage;
    let editor_task = task("t-a", "Görev A", Some(("p-1", "Proje 1")));
    let plain_task = task("t-b", "Görev B", None);
    let secret_task = task("t-s", "Gizli Görev", None);
    vec![
        // music (Last.fm): the week, its boundaries, the previous week, an October event
        rec(e(listen(
            "l1",
            "2026-11-16T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            Some(200),
        ))),
        rec(e(listen(
            "l2",
            "2026-11-16T10:10:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            Some(200),
        ))),
        // crosses midnight of the 17th: 60 s on the 17th, 60 s on the 18th
        rec(e(listen(
            "l3",
            "2026-11-17T23:59:00Z",
            "Parça B",
            "Sanatçı X",
            "Albüm 1",
            Some(120),
        ))),
        rec(e(listen(
            "l4",
            "2026-11-19T08:00:00Z",
            "Parça C",
            "Sanatçı Y",
            "Albüm 2",
            None,
        ))),
        rec(e(listen(
            "l5",
            "2026-11-09T12:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            None,
        ))),
        // the last second of the week / the first instant of the next one
        rec(e(listen(
            "l6",
            "2026-11-22T23:59:59Z",
            "Parça D",
            "Sanatçı Y",
            "Albüm 2",
            None,
        ))),
        rec(e(listen(
            "l7",
            "2026-11-23T00:00:00Z",
            "Parça D",
            "Sanatçı Y",
            "Albüm 2",
            None,
        ))),
        rec(e(listen(
            "l8",
            "2026-10-31T23:00:00Z",
            "Parça C",
            "Sanatçı Y",
            "Albüm 2",
            None,
        ))),
        rec(e(on(
            listen(
                "l9",
                "2026-11-18T12:00:00Z",
                "Parça A",
                "Sanatçı X",
                "Albüm 1",
                Some(100),
            ),
            D2,
        ))),
        // watching (Trakt)
        rec(e(episode(
            "w1",
            "2026-11-18T20:00:00Z",
            "Pilot",
            "Dizi Bir",
            1,
            1,
            2700,
        ))),
        rec(e(episode(
            "w2",
            "2026-11-18T21:00:00Z",
            "İkinci",
            "Dizi Bir",
            1,
            2,
            2700,
        ))),
        rec(e(movie("w3", "2026-11-19T20:00:00Z", "Film Z", 7200))),
        rec(e(episode(
            "w4",
            "2026-11-19T22:00:00Z",
            "Pilot",
            "Dizi Bir",
            1,
            1,
            2700,
        ))),
        rec(e(movie("w5", "2026-11-10T20:00:00Z", "Film Z", 6000))),
        rec(e(rating("rt1", "2026-11-19T21:00:00Z", "Film Z"))),
        // games (Steam) and achievements
        rec(e(game("g1", "2026-11-17T18:00:00Z", "Oyun Q", 3600, false))),
        rec(e(game("g2", "2026-11-19T18:00:00Z", "Oyun Q", 1800, false))),
        rec(e(game("g3", "2026-11-18T09:00:00Z", "Oyun R", 600, true))),
        rec(e(achievement(
            "a1",
            "2026-11-17T19:00:00Z",
            "Başarım 1",
            "Oyun Q",
        ))),
        rec(e(achievement(
            "a2",
            "2026-11-19T19:00:00Z",
            "Başarım 2",
            "Oyun Q",
        ))),
        rec(e(achievement(
            "a3",
            "2026-11-18T10:00:00Z",
            "Başarım 3",
            "Oyun R",
        ))),
        // books (Hardcover): the finish day decides, not the row's timestamp
        rec(e(book(
            "r1",
            "2026-12-30T12:00:00Z",
            "Kitap 1",
            "2026-11-18",
        ))),
        rec(e(book(
            "r2",
            "2026-11-10T12:00:00Z",
            "Kitap 2",
            "2026-11-10",
        ))),
        // usage (ActivityWatch): two devices
        rec(u(use_hour(
            "2026-11-17T10:00:00Z",
            "app",
            "Editör",
            3000,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-17T10:00:00Z",
            "domain",
            "example.invalid",
            600,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-17T11:00:00Z",
            "app",
            "Editör",
            1000,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-19T09:00:00Z",
            "app",
            "Tarayıcı",
            1800,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-19T09:00:00Z",
            "domain",
            "example.invalid",
            900,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-09T09:00:00Z",
            "app",
            "Editör",
            500,
            DEVICE,
        ))),
        rec(u(use_hour(
            "2026-11-18T09:00:00Z",
            "app",
            "Editör",
            200,
            D2,
        ))),
        // work (Super Productivity): source day labels
        rec(Item::Work(
            editor_task.clone(),
            vec![
                workday(&editor_task, "2026-11-17", 3_600_000),
                workday(&editor_task, "2026-11-19", 900_000),
                workday(&editor_task, "2026-11-09", 1000),
            ],
        )),
        rec(Item::Work(
            plain_task.clone(),
            vec![workday(&plain_task, "2026-11-17", 1_800_000)],
        )),
        // ---- hidden things: every one of them sits in the current week, in the previous
        // week, or in another year, so every endpoint has something to leak
        secret(
            e(listen(
                "h1",
                "2026-11-18T10:00:00Z",
                "Gizli Parça",
                "Sanatçı X",
                "Albüm 1",
                Some(500),
            )),
            &["title:Gizli Parça"],
        ),
        secret(
            e(listen(
                "h2",
                "2026-11-17T12:00:00Z",
                "Parça Z",
                "Gizli Sanatçı",
                "Albüm 3",
                Some(300),
            )),
            &["artist:Gizli Sanatçı"],
        ),
        secret(
            e(listen(
                "h3",
                "2026-11-10T12:00:00Z",
                "Parça Z",
                "Gizli Sanatçı",
                "Albüm 3",
                Some(300),
            )),
            &["artist:Gizli Sanatçı"],
        ),
        secret(
            e(listen(
                "h4",
                "2025-06-01T12:00:00Z",
                "Gizli Parça",
                "Sanatçı X",
                "Albüm 1",
                Some(60),
            )),
            &["title:Gizli Parça"],
        ),
        secret(
            e(game(
                "h5",
                "2026-11-18T14:00:00Z",
                "Gizli Oyun",
                5000,
                false,
            )),
            &["game:Gizli Oyun"],
        ),
        secret(
            e(achievement(
                "h6",
                "2026-11-18T15:00:00Z",
                "Gizli Başarım",
                "Gizli Oyun",
            )),
            &["game:Gizli Oyun"],
        ),
        secret(
            e(episode(
                "h7",
                "2026-11-18T22:30:00Z",
                "Gizli Bölüm",
                "Gizli Dizi",
                1,
                1,
                3000,
            )),
            &["show:Gizli Dizi"],
        ),
        secret(
            e(book(
                "h8",
                "2026-11-18T12:00:00Z",
                "Gizli Kitap",
                "2026-11-18",
            )),
            &["title:Gizli Kitap"],
        ),
        secret(
            u(use_hour(
                "2026-11-17T10:00:00Z",
                "app",
                "Gizli Uygulama",
                900,
                D3,
            )),
            &["app:Gizli Uygulama"],
        ),
        secret(
            u(use_hour(
                "2026-11-17T12:00:00Z",
                "app",
                "Gizli Uygulama",
                700,
                DEVICE,
            )),
            &["app:Gizli Uygulama"],
        ),
        secret(
            u(use_hour(
                "2026-11-10T10:00:00Z",
                "app",
                "Gizli Uygulama",
                400,
                D3,
            )),
            &["app:Gizli Uygulama"],
        ),
        secret(
            u(use_hour(
                "2026-11-17T10:00:00Z",
                "domain",
                "gizli.invalid",
                400,
                DEVICE,
            )),
            &["domain:gizli.invalid"],
        ),
        secret(
            Item::Work(
                secret_task.clone(),
                vec![workday(&secret_task, "2026-11-18", 7_200_000)],
            ),
            &["title:Gizli Görev"],
        ),
    ]
}

fn load(store: &Store, records: &[&Rec]) {
    let events: Vec<Event> = records
        .iter()
        .filter_map(|r| match &r.item {
            Item::Event(value) => Some(Event::from_value(value).unwrap()),
            _ => None,
        })
        .collect();
    if !events.is_empty() {
        store.ingest.submit_events(&events).unwrap();
    }
    let usage: Vec<UsageHour> = records
        .iter()
        .filter_map(|r| match &r.item {
            Item::Usage(value) => Some(UsageHour::from_value(value).unwrap()),
            _ => None,
        })
        .collect();
    if !usage.is_empty() {
        store.ingest.upsert_usage(&usage).unwrap();
    }
    let (mut tasks, mut days) = (Vec::new(), Vec::new());
    for r in records {
        if let Item::Work(task, d) = &r.item {
            tasks.push(task.clone());
            days.extend(d.iter().cloned());
        }
    }
    if !tasks.is_empty() {
        assert!(store.ingest.replace_productivity(&tasks, &days).unwrap());
    }
}

fn policy(view: &View) -> Arc<Policy> {
    Arc::new(Policy(kview(view).unwrap()))
}

fn finish(jobs: &SummaryJobs, id: &str) -> Result<Value, JobError> {
    for _ in 0..100_000 {
        if let Some(text) = jobs.advance(id)? {
            return Ok(serde_json::from_str(&text).unwrap());
        }
    }
    panic!("the job never settled within its row budget");
}

fn jobs_with(store: &Store, limits: Limits) -> SummaryJobs {
    SummaryJobs::with(
        store.db.clone(),
        kapi_store::summary_jobs::monotonic_clock(),
        limits,
    )
    .unwrap()
}

fn ask(jobs: &SummaryJobs, view: &View, query: &StatsQuery) -> Result<Value, JobError> {
    let id = jobs.start_stats("reader", view, policy(view), query)?;
    finish(jobs, &id)
}

fn run(store: &Store, view: &View, query: &StatsQuery) -> Value {
    ask(&jobs_with(store, Limits::default()), view, query).unwrap()
}

fn by_period(section: Section, period: &str, limit: i64) -> StatsQuery {
    StatsQuery::for_period(
        section,
        Period::parse(period, &Zone::utc()).unwrap(),
        true,
        limit,
        None,
        Utc::parse("9999-12-31T00:00:00Z").unwrap(),
    )
}

fn range_query(section: Section, start: &str, end: &str, grain: Grain, limit: i64) -> StatsQuery {
    StatsQuery {
        section,
        period: Period::range(start, end, &Zone::utc()).unwrap(),
        previous: None,
        grain,
        limit,
        device_id: None,
    }
}

fn top(kind: &str, period: Period, limit: i64) -> StatsQuery {
    StatsQuery {
        section: Section::Top(top_kind(kind).unwrap()),
        period,
        previous: None,
        grain: Grain::None,
        limit,
        device_id: None,
    }
}

// ---- views of the matrix ---------------------------------------------------------------------------

/// A view configuration: allow-lists, device names and `(field, value)` hide rules.
struct Cfg {
    name: &'static str,
    types: Vec<&'static str>,
    usage: Vec<&'static str>,
    names: bool,
    rules: Vec<(&'static str, &'static str)>,
    /// Use the built-in `public` view (enabled and widened for the test).
    public: bool,
}

impl Cfg {
    fn tags(&self) -> Vec<String> {
        self.rules.iter().map(|(f, v)| format!("{f}:{v}")).collect()
    }

    /// May this view see the record at all, before any hide rule?
    fn allows(&self, record: &Rec) -> bool {
        match &record.item {
            Item::Event(value) => {
                let kind = value["type"].as_str().unwrap();
                self.types.contains(&kind) && !(self.public && kind == "achievement")
            }
            Item::Usage(value) => self.usage.contains(&value["kind"].as_str().unwrap()),
            Item::Work(..) => self.types.contains(&"work"),
        }
    }

    /// The independent oracle: the record exists for this view.
    fn visible(&self, record: &Rec) -> bool {
        let tags = self.tags();
        self.allows(record)
            && !record
                .hidden_by
                .iter()
                .any(|t| tags.contains(&(*t).to_owned()))
    }
}

fn all_rules() -> Vec<(&'static str, &'static str)> {
    vec![
        ("artist", "Gizli Sanatçı"),
        ("title", "Gizli Parça"),
        ("title", "Gizli Kitap"),
        ("title", "Gizli Görev"),
        ("game", "Gizli Oyun"),
        ("show", "Gizli Dizi"),
        ("app", "Gizli Uygulama"),
        ("domain", "gizli.invalid"),
    ]
}

fn make_view(store: &Store, cfg: &Cfg, rules: bool) -> View {
    let views = ViewStore::new(&store.db);
    let id = if cfg.public {
        let types = json!(cfg.types).to_string();
        let kinds = json!(cfg.usage).to_string();
        store
            .db
            .execute(
                "UPDATE views SET enabled = 1, event_types_json = ?, usage_kinds_json = ? \
                 WHERE id = 'public'",
                [types, kinds],
            )
            .unwrap();
        "public".to_owned()
    } else {
        views
            .create(cfg.name, &cfg.types, &[], &cfg.usage, cfg.names)
            .unwrap()
            .id
    };
    if rules {
        for (field, value) in &cfg.rules {
            views.rule(&id, field, value, false).unwrap();
        }
    }
    views.resolve(&id).unwrap()
}

fn configs() -> Vec<Cfg> {
    let everything = event_type_names();
    vec![
        // everything allowed; the hide rules alone separate the two worlds
        Cfg {
            name: "alles",
            types: everything.clone(),
            usage: vec!["app", "domain"],
            names: true,
            rules: all_rules(),
            public: false,
        },
        // music and shows only, no device names, only some rules
        Cfg {
            name: "müzik",
            types: vec!["listen", "watch"],
            usage: vec!["app"],
            names: false,
            rules: vec![
                ("artist", "Gizli Sanatçı"),
                ("show", "Gizli Dizi"),
                ("app", "Gizli Uygulama"),
            ],
            public: false,
        },
        // games, books and work with device names
        Cfg {
            name: "oyun",
            types: vec!["game", "achievement", "read", "work"],
            usage: vec!["domain"],
            names: true,
            rules: vec![
                ("game", "Gizli Oyun"),
                ("title", "Gizli Görev"),
                ("title", "Gizli Kitap"),
            ],
            public: false,
        },
        // nothing allowed
        Cfg {
            name: "boş",
            types: vec![],
            usage: vec![],
            names: false,
            rules: vec![],
            public: false,
        },
        // the public view with achievements forced into its list (they must stay out)
        Cfg {
            name: "public",
            types: vec!["listen", "watch", "read", "game", "achievement", "rating"],
            usage: vec![],
            names: false,
            rules: all_rules(),
            public: true,
        },
    ]
}

// ---- hand-computed expectations ----------------------------------------------------------------

fn total(count: i64, seconds: Value, known: i64, estimated: i64) -> Value {
    json!({
        "count": count, "duration_s": seconds,
        "duration_known_count": known, "estimated_count": estimated,
    })
}

/// Checks that movies + episodes + other add up to `totals.watch`, then drops the split so the
/// totals compare with answers frozen before it existed.
fn without_watch_split(totals: &Value, label: &str) -> Value {
    let mut totals = totals.clone();
    let watch = totals["watch"].as_object_mut().unwrap();
    // the distinct counts are Rust-native too (the reference never had them)
    watch.remove("shows_count").unwrap();
    let mut split: Vec<Value> = ["movies", "episodes", "other"]
        .iter()
        .map(|k| watch.remove(*k).unwrap())
        .collect();
    split[0]
        .as_object_mut()
        .unwrap()
        .remove("distinct_count")
        .unwrap();
    for field in ["count", "duration_known_count", "estimated_count"] {
        let sum: i64 = split.iter().map(|p| p[field].as_i64().unwrap()).sum();
        assert_eq!(json!(sum), watch[field], "{label} watch split {field}");
    }
    totals
}

/// `totals.watch`: the main total is the field-wise sum of movies, episodes and other.
/// `shows` = distinct shows, `distinct` = distinct movies (hand-counted by the caller).
fn watch_total(shows: i64, distinct: i64, movies: Value, episodes: Value, other: Value) -> Value {
    let mut movies = movies;
    movies["distinct_count"] = json!(distinct);
    let parts = [&movies, &episodes, &other];
    let sum = |key: &str| -> i64 { parts.iter().map(|p| p[key].as_i64().unwrap()).sum() };
    let seconds = parts
        .iter()
        .filter_map(|p| p["duration_s"].as_i64())
        .fold(None, |acc: Option<i64>, v| Some(acc.unwrap_or(0) + v));
    let mut all = total(
        sum("count"),
        seconds.map_or(Value::Null, |v| json!(v)),
        sum("duration_known_count"),
        sum("estimated_count"),
    );
    all["shows_count"] = json!(shows);
    all["movies"] = movies;
    all["episodes"] = episodes;
    all["other"] = other;
    all
}

fn zero() -> Value {
    total(0, Value::Null, 0, 0)
}

fn rank(name: &str, count: i64, seconds: Value) -> Value {
    json!({"name": name, "count": count, "seconds": seconds, "estimated_count": 0})
}

/// The row with the `image_event` stats rankings of an image kind carry.
fn img(mut row: Value, event: &str) -> Value {
    row["image_event"] = json!(event);
    row
}

/// Rankings as `/v1/summary` reports them: no `image_event` anywhere.
fn without_images(rows: &Value) -> Value {
    let mut rows = rows.clone();
    for row in rows.as_array_mut().into_iter().flatten() {
        row.as_object_mut().unwrap().remove("image_event");
    }
    rows
}

fn estimated(mut row: Value) -> Value {
    row["estimated_count"] = json!(1);
    row
}

fn ranked(name: &str, id: &str, count: i64, seconds: Value) -> Value {
    json!({"name": name, "id": id, "count": count, "seconds": seconds, "estimated_count": 0})
}

fn period_json(kind: &str, key: Option<&str>, start: &str, end: &str, bucket: Value) -> Value {
    json!({
        "kind": kind, "key": key, "timezone": "UTC", "start": start, "end": end, "bucket": bucket,
    })
}

/// One series bucket with every count zero and every unknown second `null`.
fn bucket(
    key: &str,
    start: &str,
    end: &str,
    counts: &[(&str, i64)],
    seconds: &[(&str, Value)],
) -> Value {
    let mut c = json!({
        "listen": 0, "watch": 0, "read": 0, "game": 0, "achievement": 0, "rating": 0, "work": 0,
    });
    let mut s = json!({
        "listen": null, "watch": null, "read": null, "game": null,
        "app": 0, "domain": 0, "work": 0.0,
    });
    for (name, n) in counts {
        c[*name] = json!(n);
    }
    for (name, n) in seconds {
        s[*name] = n.clone();
    }
    json!({
        "key": key, "date": &start[..10], "start": start, "end": end, "counts": c, "seconds": s,
    })
}

fn days(first: &str) -> Vec<(String, String, String)> {
    // `(key, start, end)` of seven consecutive UTC days from `first` (inside 2026-11)
    let base: i64 = first[8..10].parse().unwrap();
    (0..7)
        .map(|i| {
            let (d, n) = (base + i, base + i + 1);
            (
                format!("2026-11-{d:02}"),
                format!("2026-11-{d:02}T00:00:00Z"),
                format!("2026-11-{n:02}T00:00:00Z"),
            )
        })
        .collect()
}

/// The seven daily buckets of 2026-W47 for the fixture as seen by the "alles" view.
fn week_series() -> Value {
    let d = days("2026-11-16");
    let at = |i: usize, counts: &[(&str, i64)], seconds: &[(&str, Value)]| {
        bucket(&d[i].0, &d[i].1, &d[i].2, counts, seconds)
    };
    json!([
        at(0, &[("listen", 2)], &[("listen", json!(400))]),
        at(
            1,
            &[("listen", 1), ("game", 1), ("achievement", 1), ("work", 2)],
            &[
                ("listen", json!(60)),
                ("game", json!(3600)),
                ("app", json!(4000)),
                ("domain", json!(600)),
                ("work", json!(5400.0)),
            ],
        ),
        at(
            2,
            &[
                ("listen", 1),
                ("watch", 2),
                ("game", 1),
                ("achievement", 1),
                ("read", 1)
            ],
            &[
                ("listen", json!(160)),
                ("watch", json!(5400)),
                ("game", json!(600)),
                ("app", json!(200)),
            ],
        ),
        at(
            3,
            &[
                ("listen", 1),
                ("watch", 2),
                ("game", 1),
                ("achievement", 1),
                ("rating", 1),
                ("work", 1)
            ],
            &[
                ("watch", json!(9900)),
                ("game", json!(1800)),
                ("app", json!(1800)),
                ("domain", json!(900)),
                ("work", json!(900.0)),
            ],
        ),
        at(4, &[], &[]),
        at(5, &[], &[]),
        at(6, &[("listen", 1)], &[]),
    ])
}

fn week_period(bucket_name: &str) -> Value {
    period_json(
        "week",
        Some("2026-W47"),
        "2026-11-16T00:00:00Z",
        "2026-11-23T00:00:00Z",
        json!(bucket_name),
    )
}

fn previous_week_period() -> Value {
    period_json(
        "week",
        Some("2026-W46"),
        "2026-11-09T00:00:00Z",
        "2026-11-16T00:00:00Z",
        json!("day"),
    )
}

fn visible_world() -> (Store, View, Vec<Rec>) {
    let s = store();
    let all = records();
    load(&s, &all.iter().collect::<Vec<_>>());
    let cfg = &configs()[0];
    let view = make_view(&s, cfg, true);
    (s, view, all)
}

#[test]
fn the_week_summary_is_exactly_the_hand_computed_result_and_hidden_rows_do_not_exist() {
    let (s, view, _) = visible_world();
    let got = run(&s, &view, &by_period(Section::Summary, "2026-W47", 10));
    assert_eq!(got["period"], week_period("day"));
    assert_eq!(
        got["totals"],
        json!({
            "listen": total(6, json!(620), 4, 0),
            "watch": watch_total(1, 1, total(1, json!(7200), 1, 0), total(3, json!(8100), 3, 0), zero()),
            "read": total(1, Value::Null, 0, 0),
            "game": total(3, json!(6000), 3, 1),
            "achievement": total(3, Value::Null, 0, 0),
            "rating": total(1, Value::Null, 0, 0),
            "work": total(3, json!(6300.0), 3, 0),
        })
    );
    assert_eq!(got["usage"], json!({"app": 6000, "domain": 1500}));
    assert_eq!(
        got["rankings"],
        json!({
            "tracks": [
                img(rank("Parça A · Sanatçı X", 3, json!(500)), "l9"),
                img(rank("Parça B · Sanatçı X", 1, json!(120)), "l3"),
                img(rank("Parça C · Sanatçı Y", 1, Value::Null), "l4"),
                img(rank("Parça D · Sanatçı Y", 1, Value::Null), "l6"),
            ],
            "artists": [
                img(rank("Sanatçı X", 4, json!(620)), "l9"),
                img(rank("Sanatçı Y", 2, Value::Null), "l6"),
            ],
            "albums": [
                img(rank("Albüm 1 · Sanatçı X", 4, json!(620)), "l9"),
                img(rank("Albüm 2 · Sanatçı Y", 2, Value::Null), "l6"),
            ],
            "movies": [img(rank("Film Z", 1, json!(7200)), "w3")],
            "shows": [img(rank("Dizi Bir", 3, json!(8100)), "w4")],
            "episodes": [
                img(rank("Dizi Bir · S01E01 · Pilot", 2, json!(5400)), "w4"),
                img(rank("Dizi Bir · S01E02 · İkinci", 1, json!(2700)), "w2"),
            ],
            "books": [img(rank("Kitap 1", 1, Value::Null), "r1")],
            "games": [
                img(rank("Oyun Q", 2, json!(5400)), "g2"),
                img(estimated(rank("Oyun R", 1, json!(600))), "g3"),
            ],
            "achievements": [
                img(rank("Oyun Q", 2, Value::Null), "a2"),
                img(rank("Oyun R", 1, Value::Null), "a3"),
            ],
            "apps": [rank("Editör", 3, json!(4200)), rank("Tarayıcı", 1, json!(1800))],
            "domains": [rank("example.invalid", 2, json!(1500))],
            "devices": [
                ranked("Masaüstü", DEVICE, 3, json!(5800)),
                ranked("Dizüstü", D2, 1, json!(200)),
            ],
            "tasks": [
                ranked("Görev A", "t-a", 2, json!(4500.0)),
                ranked("Görev B", "t-b", 1, json!(1800.0)),
            ],
            "projects": [ranked("Proje 1", "p-1", 2, json!(4500.0))],
        })
    );
    assert_eq!(got["series"], week_series());
    assert_eq!(
        got["comparison"],
        json!({
            "partial": false,
            "period": previous_week_period(),
            "totals": {
                "listen": total(1, Value::Null, 0, 0),
                "watch": watch_total(0, 1, total(1, json!(6000), 1, 0), zero(), zero()),
                "read": total(1, Value::Null, 0, 0),
                "game": total(0, Value::Null, 0, 0),
                "achievement": total(0, Value::Null, 0, 0),
                "rating": total(0, Value::Null, 0, 0),
                "work": total(1, json!(1.0), 1, 0),
            },
            "usage": {"app": 500, "domain": 0},
        })
    );
    // the same request twice is one cached result with the same bytes
    assert_eq!(
        run(&s, &view, &by_period(Section::Summary, "2026-W47", 10)),
        got
    );
}

#[test]
fn a_limit_only_shortens_the_rankings() {
    let (s, view, _) = visible_world();
    let one = run(&s, &view, &by_period(Section::Summary, "2026-W47", 1));
    let ten = run(&s, &view, &by_period(Section::Summary, "2026-W47", 10));
    assert_eq!(one["totals"], ten["totals"]);
    assert_eq!(one["series"], ten["series"]);
    for (kind, list) in ten["rankings"].as_object().unwrap() {
        assert_eq!(
            one["rankings"][kind],
            json!(list.as_array().unwrap().iter().take(1).collect::<Vec<_>>()),
            "{kind}"
        );
    }
}

#[test]
fn the_day_has_hourly_buckets_and_clips_spans_and_the_previous_day_shows_the_spill() {
    let (s, view, _) = visible_world();
    let got = run(&s, &view, &by_period(Section::Summary, "2026-11-19", 10));
    assert_eq!(
        got["period"],
        period_json(
            "day",
            Some("2026-11-19"),
            "2026-11-19T00:00:00Z",
            "2026-11-20T00:00:00Z",
            json!("hour"),
        )
    );
    let series = got["series"].as_array().unwrap();
    assert_eq!(series.len(), 24);
    let keys: Vec<&str> = series.iter().map(|b| b["key"].as_str().unwrap()).collect();
    assert_eq!(keys[0], "2026-11-19T00");
    assert_eq!(keys[23], "2026-11-19T23");
    let hour = |h: usize| series[h].clone();
    // the work day label lands in hour 0
    let expected = bucket(
        "2026-11-19T00",
        "2026-11-19T00:00:00Z",
        "2026-11-19T01:00:00Z",
        &[("work", 1)],
        &[("work", json!(900.0))],
    );
    assert_eq!(hour(0), expected);
    assert_eq!(hour(8)["counts"]["listen"], 1);
    assert_eq!(hour(9)["seconds"]["app"], 1800);
    assert_eq!(hour(9)["seconds"]["domain"], 900);
    assert_eq!(hour(18)["seconds"]["game"], 1800);
    assert_eq!(hour(19)["counts"]["achievement"], 1);
    // a two hour movie from 20:00 spreads over hours 20 and 21; the episode at 22:00 sits in 22
    assert_eq!(hour(20)["seconds"]["watch"], 3600);
    assert_eq!(hour(20)["counts"]["watch"], 1);
    assert_eq!(hour(21)["seconds"]["watch"], 3600);
    assert_eq!(hour(21)["counts"]["rating"], 1);
    assert_eq!(hour(22)["seconds"]["watch"], 2700);
    assert_eq!(series[23]["end"], "2026-11-20T00:00:00Z");
    // the previous day counts the listen that started on the 18th and the 60 s spilling over
    // from the 17th (a duration without a count)
    assert_eq!(got["comparison"]["period"]["key"], "2026-11-18");
    assert_eq!(
        got["comparison"]["totals"]["listen"],
        total(1, json!(160), 2, 0)
    );
}

#[test]
fn the_month_and_the_year_use_daily_and_monthly_buckets_like_the_old_summary() {
    let (s, view, _) = visible_world();
    let month = run(&s, &view, &by_period(Section::Summary, "2026-11", 10));
    let series = month["series"].as_array().unwrap();
    assert_eq!(series.len(), 30);
    assert_eq!(series[0]["key"], "2026-11-01");
    assert_eq!(series[29]["end"], "2026-12-01T00:00:00Z");
    assert_eq!(month["comparison"]["period"]["key"], "2026-10");
    // October's last-day listen is the only one before the month
    assert_eq!(month["comparison"]["totals"]["listen"]["count"], 1);
    assert_eq!(month["totals"]["listen"]["count"], 8);
    let year = run(&s, &view, &by_period(Section::Summary, "2026", 10));
    let series = year["series"].as_array().unwrap();
    assert_eq!(series.len(), 12);
    assert_eq!(series[0]["key"], "2026-01");
    assert_eq!(series[10]["key"], "2026-11");
    assert_eq!(series[10]["counts"]["listen"], 8);
    assert_eq!(series[9]["counts"]["listen"], 1);
    assert_eq!(year["comparison"]["period"]["key"], "2025");
    // the 2025 listen is hidden by the title rule: the previous year is empty for this view
    assert_eq!(year["comparison"]["totals"]["listen"]["count"], 0);
    // book dates count by their finish day, not by the row's timestamp (December 30)
    assert_eq!(series[10]["counts"]["read"], 2);
    assert_eq!(series[11]["counts"]["read"], 0);
}

// ---- the other sections, exactly -------------------------------------------------------------

/// A series row of the full fixture restricted to the given count and second names.
fn slim(rows: &Value, counts: &[&str], seconds: &[&str]) -> Value {
    Value::Array(
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let pick = |from: &Value, names: &[&str]| {
                    Value::Object(
                        names
                            .iter()
                            .map(|n| ((*n).to_owned(), from[*n].clone()))
                            .collect(),
                    )
                };
                json!({
                    "key": row["key"], "date": row["date"], "start": row["start"],
                    "end": row["end"],
                    "counts": pick(&row["counts"], counts),
                    "seconds": pick(&row["seconds"], seconds),
                })
            })
            .collect(),
    )
}

fn only_rankings(all: &Value, names: &[&str]) -> Value {
    Value::Object(
        names
            .iter()
            .map(|n| ((*n).to_owned(), all[*n].clone()))
            .collect(),
    )
}

#[test]
fn every_detail_section_carries_only_its_own_data_and_matches_the_summary() {
    let (s, view, _) = visible_world();
    let summary = run(&s, &view, &by_period(Section::Summary, "2026-W47", 10));
    let rows = week_series();
    let detail = |section: Section| run(&s, &view, &by_period(section, "2026-W47", 10));
    let comparison = |totals: Value| json!({"partial": false, "period": previous_week_period(), "totals": totals});

    let music = detail(Section::Music);
    assert_eq!(
        music,
        json!({
            "section": "music",
            "period": week_period("day"),
            "totals": {"listen": summary["totals"]["listen"]},
            "rankings": only_rankings(&summary["rankings"], &["tracks", "artists", "albums"]),
            "series": slim(&rows, &["listen"], &["listen"]),
            "comparison": comparison(json!({"listen": total(1, Value::Null, 0, 0)})),
        })
    );
    let watch = detail(Section::Watch);
    assert_eq!(
        watch,
        json!({
            "section": "watch",
            "period": week_period("day"),
            "totals": {"watch": summary["totals"]["watch"]},
            "rankings": only_rankings(&summary["rankings"], &["movies", "shows", "episodes"]),
            "series": slim(&rows, &["watch"], &["watch"]),
            "comparison": comparison(json!({"watch": watch_total(0, 1, total(1, json!(6000), 1, 0), zero(), zero())})),
        })
    );
    let games = detail(Section::Games);
    assert_eq!(
        games,
        json!({
            "section": "games",
            "period": week_period("day"),
            "totals": {
                "game": summary["totals"]["game"],
                "achievement": summary["totals"]["achievement"],
            },
            "rankings": only_rankings(&summary["rankings"], &["games", "achievements"]),
            "series": slim(&rows, &["game", "achievement"], &["game"]),
            "comparison": comparison(json!({
                "game": total(0, Value::Null, 0, 0),
                "achievement": total(0, Value::Null, 0, 0),
            })),
        })
    );
    let books = detail(Section::Books);
    assert_eq!(
        books,
        json!({
            "section": "books",
            "period": week_period("day"),
            "totals": {"read": summary["totals"]["read"]},
            "rankings": only_rankings(&summary["rankings"], &["books"]),
            "series": slim(&rows, &["read"], &["read"]),
            "comparison": comparison(json!({"read": total(1, Value::Null, 0, 0)})),
        })
    );
    let usage = detail(Section::Usage);
    assert_eq!(
        usage,
        json!({
            "section": "usage",
            "period": week_period("day"),
            "usage": {"app": 6000, "domain": 1500},
            "rankings": only_rankings(&summary["rankings"], &["apps", "domains", "devices"]),
            "series": slim(&rows, &[], &["app", "domain"]),
            "comparison": {"partial": false, "period": previous_week_period(), "usage": {"app": 500, "domain": 0}},
        })
    );
    let work = detail(Section::Work);
    assert_eq!(
        work,
        json!({
            "section": "work",
            "period": week_period("day"),
            "totals": {"work": summary["totals"]["work"]},
            "rankings": only_rankings(&summary["rankings"], &["tasks", "projects"]),
            "series": slim(&rows, &["work"], &["work"]),
            "comparison": comparison(json!({"work": total(1, json!(1.0), 1, 0)})),
        })
    );
    // `compare=false` leaves the comparison out
    let mut query = by_period(Section::Music, "2026-W47", 10);
    query.previous = None;
    assert_eq!(run(&s, &view, &query)["comparison"], Value::Null);
}

#[test]
fn series_use_any_aligned_range_and_bucket() {
    let (s, view, _) = visible_world();
    let week = run(
        &s,
        &view,
        &range_query(Section::Series, "2026-11-02", "2026-12-07", Grain::Week, 1),
    );
    assert_eq!(
        week["period"],
        period_json(
            "range",
            None,
            "2026-11-02T00:00:00Z",
            "2026-12-07T00:00:00Z",
            json!("week")
        )
    );
    let keys: Vec<&str> = week["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        ["2026-W45", "2026-W46", "2026-W47", "2026-W48", "2026-W49"]
    );
    let listens: Vec<i64> = week["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["counts"]["listen"].as_i64().unwrap())
        .collect();
    assert_eq!(listens, [0, 1, 6, 1, 0]);
    assert!(week.get("rankings").is_none() && week.get("totals").is_none());
    // the week bucket of the series is the sum of the daily buckets of the summary
    assert_eq!(week["series"][2]["seconds"]["listen"], 620);
    assert_eq!(week["series"][2]["seconds"]["app"], 6000);
    assert_eq!(week["series"][2]["counts"]["work"], 3);

    let months = run(
        &s,
        &view,
        &range_query(Section::Series, "2026-01-01", "2027-01-01", Grain::Month, 1),
    );
    let months = months["series"].as_array().unwrap();
    assert_eq!(months.len(), 12);
    assert_eq!(months[9]["counts"]["listen"], 1);
    assert_eq!(months[10]["counts"]["listen"], 8);
    assert_eq!(months[10]["key"], "2026-11");
    assert_eq!(months[11]["end"], "2027-01-01T00:00:00Z");

    let hours = run(
        &s,
        &view,
        &range_query(Section::Series, "2026-11-17", "2026-11-19", Grain::Hour, 1),
    );
    let hours = hours["series"].as_array().unwrap();
    assert_eq!(hours.len(), 48);
    assert_eq!(hours[23]["key"], "2026-11-17T23");
    // l3 starts at 23:59 on the 17th: counted in hour 23, 60 s there and 60 s after midnight
    assert_eq!(hours[23]["counts"]["listen"], 1);
    assert_eq!(hours[23]["seconds"]["listen"], 60);
    assert_eq!(hours[24]["seconds"]["listen"], 60);
    // a period as range with its own bucket
    let by_day = run(
        &s,
        &view,
        &StatsQuery {
            section: Section::Series,
            period: Period::parse("2026-11", &Zone::utc()).unwrap(),
            previous: None,
            grain: Grain::Day,
            limit: 1,
            device_id: None,
        },
    );
    assert_eq!(by_day["series"].as_array().unwrap().len(), 30);
    assert_eq!(by_day["period"]["key"], "2026-11");
}

#[test]
fn top_rankings_run_over_any_range_with_their_own_totals() {
    let (s, view, _) = visible_world();
    let ask = |kind: &str, period: Period, limit: i64| run(&s, &view, &top(kind, period, limit));
    let everything = period_json(
        "range",
        None,
        "1970-01-01T00:00:00Z",
        "9999-01-01T00:00:00Z",
        Value::Null,
    );
    let artists = ask("artists", Period::all(&Zone::utc()), 1);
    assert_eq!(
        artists,
        json!({
            "kind": "artists", "period": everything, "limit": 1,
            "total": {"unit": "count", "value": 9},
            "items": [img(rank("Sanatçı X", 5, json!(620)), "l9")],
        })
    );
    let games = ask("games", Period::all(&Zone::utc()), 10);
    assert_eq!(games["total"], json!({"unit": "seconds", "value": 6000}));
    assert_eq!(games["items"][0], img(rank("Oyun Q", 2, json!(5400)), "g2"));
    let episodes = ask(
        "episodes",
        Period::parse("2026-11", &Zone::utc()).unwrap(),
        10,
    );
    assert_eq!(episodes["total"], json!({"unit": "count", "value": 5}));
    assert_eq!(episodes["items"][0]["name"], "Dizi Bir · S01E01 · Pilot");
    let devices = ask("devices", Period::all(&Zone::utc()), 10);
    assert_eq!(devices["total"], json!({"unit": "seconds", "value": 6500}));
    assert_eq!(
        devices["items"],
        json!([
            ranked("Masaüstü", DEVICE, 4, json!(6300)),
            ranked("Dizüstü", D2, 1, json!(200)),
        ])
    );
    let tasks = ask(
        "tasks",
        Period::parse("2026-W47", &Zone::utc()).unwrap(),
        10,
    );
    assert_eq!(tasks["total"], json!({"unit": "seconds", "value": 6300.0}));
    assert_eq!(
        tasks["items"][0],
        ranked("Görev A", "t-a", 2, json!(4500.0))
    );
    // an arbitrary range: only the three days of the 17th to the 19th
    let range = Period::range("2026-11-17", "2026-11-20", &Zone::utc()).unwrap();
    let albums = ask("albums", range, 10);
    // l3 (23:59 on the 17th) and l9 (the 18th); the 16th and the 19th's other listen are out
    assert_eq!(
        albums["items"][0],
        img(rank("Albüm 1 · Sanatçı X", 2, json!(220)), "l9")
    );
    assert_eq!(
        albums["items"][1],
        img(rank("Albüm 2 · Sanatçı Y", 1, Value::Null), "l4")
    );
    // every ranking kind answers with its own name and a bounded list
    for kind in kapi_store::summaries::ALL_RANKS {
        let answer = ask(kind, Period::all(&Zone::utc()), 2);
        assert_eq!(answer["kind"], kind);
        assert!(answer["items"].as_array().unwrap().len() <= 2, "{kind}");
    }
}

#[test]
fn legacy_summary_rankings_stay_the_eleven_of_the_contract() {
    use kapi_store::summaries::{summary, SummaryQuery, RANKS};
    let (s, view, _) = visible_world();
    let q = SummaryQuery {
        year: 2026,
        month: Some(11),
        limit: 10,
        device_id: None,
        zone: Zone::utc(),
    };
    let old = summary(&s.db, &q, &view, &*policy(&view)).unwrap();
    let keys: Vec<&str> = old["rankings"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut want = RANKS.to_vec();
    want.sort_unstable();
    assert_eq!(keys, want);
    assert_eq!(
        old["period"],
        json!({
            "year": 2026, "month": 11, "timezone": "UTC",
            "start": "2026-11-01T00:00:00Z", "end": "2026-12-01T00:00:00Z",
        })
    );
    // and the new month summary agrees with it on everything they both report
    let new = run(&s, &view, &by_period(Section::Summary, "2026-11", 10));
    assert_eq!(new["totals"], old["totals"]);
    assert_eq!(new["usage"], old["usage"]);
    assert_eq!(new["comparison"]["totals"], old["comparison"]["totals"]);
    for kind in RANKS {
        assert!(old["rankings"][kind]
            .to_string()
            .find("image_event")
            .is_none());
        assert_eq!(
            without_images(&new["rankings"][kind]),
            old["rankings"][kind],
            "{kind}"
        );
    }
}

// ---- calendar edges ------------------------------------------------------------------------------

fn calendar_store() -> (Store, View) {
    let s = store();
    let items = [
        // ISO week 2026-W53 runs 2026-12-28 .. 2027-01-03; 2027-W01 starts on the 4th
        listen("c1", "2026-12-31T23:59:59Z", "T", "S", "A", None),
        listen("c2", "2027-01-03T23:59:59Z", "T", "S", "A", None),
        listen("c3", "2027-01-04T00:00:00Z", "T", "S", "A", None),
        // a leap day and its neighbours
        listen("c4", "2024-02-29T12:00:00Z", "T", "S", "A", None),
        listen("c5", "2024-03-01T00:00:00Z", "T", "S", "A", None),
        listen("c6", "2024-02-28T23:59:59.999999Z", "T", "S", "A", None),
        // spans over the year, the week and the day boundary
        listen("c7", "2026-12-31T23:59:00Z", "Y", "S", "A", Some(120)),
        listen("c8", "2026-11-22T23:59:30Z", "W", "S", "A", Some(60)),
    ];
    let events: Vec<Event> = items
        .iter()
        .map(|v| Event::from_value(v).unwrap())
        .collect();
    s.ingest.submit_events(&events).unwrap();
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    (s, view)
}

#[test]
fn week_year_leap_and_midnight_boundaries_use_utc_calendar_days() {
    let (s, view) = calendar_store();
    let summary = |period: &str| run(&s, &view, &by_period(Section::Summary, period, 10));
    let count = |v: &Value| v["totals"]["listen"]["count"].as_i64().unwrap();
    // ISO week 53 belongs to 2026 although it ends in 2027; c7 (23:59 on the 31st) is in it too
    let w53 = summary("2026-W53");
    assert_eq!(w53["period"]["start"], "2026-12-28T00:00:00Z");
    assert_eq!(w53["period"]["end"], "2027-01-04T00:00:00Z");
    assert_eq!(count(&w53), 3);
    assert_eq!(w53["series"].as_array().unwrap().len(), 7);
    assert_eq!(w53["series"][3]["key"], "2026-12-31");
    assert_eq!(w53["series"][3]["counts"]["listen"], 2);
    assert_eq!(w53["series"][6]["key"], "2027-01-03");
    assert_eq!(w53["series"][6]["counts"]["listen"], 1);
    let w01 = summary("2027-W01");
    assert_eq!(count(&w01), 1, "00:00:00 on the 4th is the new week");
    assert_eq!(w01["comparison"]["period"]["key"], "2026-W53");
    assert_eq!(w01["comparison"]["totals"]["listen"]["count"], 3);
    // the year boundary clips a span: 60 s on each side, counted once (in 2026)
    let y26 = summary("2026");
    let y27 = summary("2027");
    // c1, c7 (60 s inside 2026) and c8 (60 s, wholly inside) count in 2026
    assert_eq!(y26["totals"]["listen"], total(3, json!(120), 2, 0));
    assert_eq!(y27["totals"]["listen"], total(2, json!(60), 1, 0));
    // the week boundary splits c8 at midnight into 30 s and 30 s
    let w47 = summary("2026-W47");
    let w48 = summary("2026-W48");
    assert_eq!(w47["totals"]["listen"], total(1, json!(30), 1, 0));
    assert_eq!(w48["totals"]["listen"], total(0, json!(30), 1, 0));
    assert_eq!(w47["series"][6]["seconds"]["listen"], 30);
    assert_eq!(w48["series"][0]["seconds"]["listen"], 30);
    // leap day: February 2024 has 29 buckets, the 29th holds one event, 03-01 00:00 is March
    let feb = summary("2024-02");
    assert_eq!(feb["series"].as_array().unwrap().len(), 29);
    assert_eq!(feb["series"][28]["key"], "2024-02-29");
    assert_eq!(feb["series"][28]["counts"]["listen"], 1);
    assert_eq!(
        feb["series"][27]["counts"]["listen"], 1,
        "23:59:59.999999 on the 28th"
    );
    assert_eq!(count(&feb), 2);
    let leap_day = summary("2024-02-29");
    assert_eq!(count(&leap_day), 1);
    let march_first = summary("2024-03-01");
    assert_eq!(count(&march_first), 1);
    assert_eq!(march_first["comparison"]["period"]["key"], "2024-02-29");
    assert_eq!(march_first["comparison"]["totals"]["listen"]["count"], 1);
    assert_eq!(
        summary("2024-03")["comparison"]["totals"]["listen"]["count"],
        2
    );
    assert_eq!(summary("2023-02")["series"].as_array().unwrap().len(), 28);
    // the period says what calendar was used
    assert_eq!(w01["period"]["timezone"], "UTC");
}

#[test]
fn an_empty_period_is_complete_zero_data_never_a_missing_answer() {
    let s = store();
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    let got = run(&s, &view, &by_period(Section::Summary, "2026-W47", 10));
    for (kind, t) in got["totals"].as_object().unwrap() {
        let want = if kind == "watch" {
            watch_total(0, 0, zero(), zero(), zero())
        } else {
            zero()
        };
        assert_eq!(t, &want, "{kind}");
    }
    assert_eq!(got["usage"], json!({"app": 0, "domain": 0}));
    for (kind, list) in got["rankings"].as_object().unwrap() {
        assert_eq!(list, &json!([]), "{kind}");
    }
    assert_eq!(got["rankings"].as_object().unwrap().len(), 14);
    let series = got["series"].as_array().unwrap();
    assert_eq!(series.len(), 7);
    assert!(series.iter().all(|b| b["counts"]["listen"] == 0
        && b["seconds"]["listen"].is_null()
        && b["seconds"]["app"] == 0));
    assert_eq!(got["comparison"]["totals"]["listen"]["count"], 0);
    for section in [
        Section::Music,
        Section::Watch,
        Section::Games,
        Section::Books,
        Section::Usage,
        Section::Work,
    ] {
        let detail = run(&s, &view, &by_period(section, "2026", 5));
        assert_eq!(detail["series"].as_array().unwrap().len(), 12);
        for (_, list) in detail["rankings"].as_object().unwrap() {
            assert_eq!(list, &json!([]));
        }
    }
    let top = run(&s, &view, &top("games", Period::all(&Zone::utc()), 5));
    assert_eq!(top["items"], json!([]));
    assert_eq!(top["total"], json!({"unit": "seconds", "value": null}));
}

#[test]
fn the_device_filter_narrows_every_section_and_hidden_rows_stay_hidden() {
    let (s, view, _) = visible_world();
    let mut query = by_period(Section::Summary, "2026-W47", 10);
    query.device_id = Some(D2.to_owned());
    let got = run(&s, &view, &query);
    assert_eq!(got["totals"]["listen"], total(1, json!(100), 1, 0));
    assert_eq!(got["totals"]["watch"]["count"], 0);
    assert_eq!(
        got["totals"]["work"]["count"], 0,
        "workdays belong to the local device"
    );
    assert_eq!(got["usage"], json!({"app": 200, "domain": 0}));
    assert_eq!(
        got["rankings"]["devices"],
        json!([ranked("Dizüstü", D2, 1, json!(200))])
    );
    // the device whose only usage is hidden by an app rule has nothing to show
    query.device_id = Some(D3.to_owned());
    let hidden = run(&s, &view, &query);
    assert_eq!(hidden["usage"], json!({"app": 0, "domain": 0}));
    assert_eq!(hidden["rankings"]["devices"], json!([]));
    assert!(!hidden.to_string().contains("Gizli"));
}

// ---- privacy: the oracle matrix -------------------------------------------------------------------

/// Every question of the matrix, as `(label, query)`; `devices` rankings a view may not see are
/// listed separately.
fn questions() -> Vec<(String, StatsQuery)> {
    let mut all = Vec::new();
    for period in ["2026", "2026-11", "2026-W47", "2026-11-18", "2025"] {
        all.push((
            format!("summary {period}"),
            by_period(Section::Summary, period, 20),
        ));
    }
    for (name, section) in [
        ("music", Section::Music),
        ("watch", Section::Watch),
        ("games", Section::Games),
        ("books", Section::Books),
        ("usage", Section::Usage),
        ("work", Section::Work),
    ] {
        for period in ["2026-W47", "2026-11", "2026"] {
            all.push((
                format!("detail {name} {period}"),
                by_period(section, period, 100),
            ));
        }
    }
    for (start, end, grain) in [
        ("2026-11-01", "2026-12-01", Grain::Day),
        ("2026-10-26", "2026-12-07", Grain::Week),
        ("2025-01-01", "2027-01-01", Grain::Month),
        ("2026-11-17", "2026-11-19", Grain::Hour),
    ] {
        all.push((
            format!("series {start} {grain:?}"),
            range_query(Section::Series, start, end, grain, 1),
        ));
    }
    for kind in kapi_store::summaries::ALL_RANKS {
        for period in [
            Period::all(&Zone::utc()),
            Period::parse("2026-11", &Zone::utc()).unwrap(),
        ] {
            all.push((format!("top {kind}"), top(kind, period, 100)));
        }
    }
    all
}

#[test]
fn no_endpoint_lets_what_a_view_hides_show_through_counts_totals_series_or_rankings() {
    let all = records();
    let queries = questions();
    for cfg in configs() {
        // world A: everything is stored, the view hides; world B: only what the view may see
        let (a, b) = (store(), store());
        load(&a, &all.iter().collect::<Vec<_>>());
        let visible: Vec<&Rec> = all.iter().filter(|r| cfg.visible(r)).collect();
        assert!(
            cfg.name == "boş" || !visible.is_empty(),
            "{}: the oracle needs something to compare",
            cfg.name
        );
        load(&b, &visible);
        let (view_a, view_b) = (make_view(&a, &cfg, true), make_view(&b, &cfg, false));
        let (jobs_a, jobs_b) = (
            jobs_with(&a, Limits::default()),
            jobs_with(&b, Limits::default()),
        );
        let mut hidden_markers: Vec<String> =
            cfg.rules.iter().map(|(_, v)| (*v).to_owned()).collect();
        hidden_markers.push("Gizli Cihaz".to_owned());
        if cfg.rules.iter().any(|(f, _)| *f == "game") {
            hidden_markers.push("Gizli Başarım".to_owned());
        }
        if cfg.rules.iter().any(|(f, _)| *f == "show") {
            hidden_markers.push("Gizli Bölüm".to_owned());
        }
        let mut answered = 0;
        for (label, query) in &queries {
            if !query.allowed_for(&view_a) {
                // the device ranking of a view without device names is refused outright
                assert!(!cfg.names, "{} {label}", cfg.name);
                assert_eq!(query.section, Section::Top(top_kind("devices").unwrap()));
                continue;
            }
            let got = ask(&jobs_a, &view_a, query).unwrap();
            let want = ask(&jobs_b, &view_b, query).unwrap();
            assert_eq!(
                got, want,
                "{} / {label}: a hidden record changed the answer",
                cfg.name
            );
            let text = got.to_string();
            for marker in &hidden_markers {
                assert!(
                    !text.contains(marker.as_str()),
                    "{} / {label}: {marker:?} leaked: {text}",
                    cfg.name
                );
            }
            answered += 1;
        }
        assert!(answered >= queries.len() - 2, "{}", cfg.name);
    }
}

#[test]
fn the_devices_ranking_exists_only_for_views_that_show_device_names() {
    let all = records();
    let s = store();
    load(&s, &all.iter().collect::<Vec<_>>());
    let cfgs = configs();
    let (named, unnamed) = (&cfgs[0], &cfgs[1]);
    let with_names = make_view(&s, named, true);
    let without = make_view(&s, unnamed, true);
    let summary = |view: &View| run(&s, view, &by_period(Section::Summary, "2026-W47", 10));
    assert!(summary(&with_names)["rankings"].get("devices").is_some());
    assert!(summary(&without)["rankings"].get("devices").is_none());
    let usage = run(&s, &without, &by_period(Section::Usage, "2026-W47", 10));
    assert!(usage["rankings"].get("devices").is_none());
    assert!(usage["rankings"].get("apps").is_some());
    let q = top("devices", Period::all(&Zone::utc()), 10);
    assert!(q.allowed_for(&with_names) && !q.allowed_for(&without));
    // even if a caller skips the check, the engine answers with no rows at all
    let forced = run(&s, &without, &q);
    assert!(forced["items"].is_null(), "{forced}");
    assert!(!forced.to_string().contains("Masaüstü"));
}

#[test]
fn a_view_that_may_not_see_a_type_reads_none_of_it() {
    // nothing is even *decoded* for a type the view lacks: the SQL type filter precedes the read
    let s = store();
    load(&s, &records().iter().collect::<Vec<_>>());
    let views = ViewStore::new(&s.db);
    let only_music = views.create("music", &["listen"], &[], &[], false).unwrap();
    let before =
        s.db.read(|c| {
            c.one("SELECT revision FROM summary_revision", [], |r| {
                r.get::<_, i64>(0)
            })
        })
        .unwrap();
    for section in [
        Section::Watch,
        Section::Games,
        Section::Books,
        Section::Work,
        Section::Usage,
    ] {
        let got = run(&s, &only_music, &by_period(section, "2026-W47", 10));
        assert_eq!(got["series"].as_array().unwrap().len(), 7);
        for (_, list) in got["rankings"].as_object().unwrap() {
            assert_eq!(list, &json!([]));
        }
        assert!(got["series"].as_array().unwrap().iter().all(|b| b["counts"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == 0)));
    }
    let after =
        s.db.read(|c| {
            c.one("SELECT revision FROM summary_revision", [], |r| {
                r.get::<_, i64>(0)
            })
        })
        .unwrap();
    assert_eq!(
        before, after,
        "reading statistics never changes the data revision"
    );
}

// ---- budgets -------------------------------------------------------------------------------------------

fn count(store: &Store, table: &str) -> i64 {
    store
        .db
        .read(|c| c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)))
        .unwrap()
        .unwrap()
}

#[test]
fn every_budget_ends_in_a_budget_error_never_in_a_partial_answer() {
    type Setting = fn(&mut Limits);
    let settings: [(&str, Setting); 4] = [
        ("job_rows", |l| l.job_rows = 5),
        ("max_groups", |l| l.max_groups = 1),
        ("max_group_bytes", |l| l.max_group_bytes = 100),
        ("max_result_bytes", |l| l.max_result_bytes = 100),
    ];
    for (name, apply) in settings {
        let s = store();
        load(&s, &records().iter().collect::<Vec<_>>());
        let view = make_view(&s, &configs()[0], true);
        let mut limits = Limits::default();
        apply(&mut limits);
        let jobs = jobs_with(&s, limits);
        for query in [
            by_period(Section::Summary, "2026-W47", 10),
            by_period(Section::Music, "2026-11", 10),
            top("artists", Period::all(&Zone::utc()), 10),
        ] {
            let id = jobs
                .start_stats("one", &view, policy(&view), &query)
                .unwrap();
            let outcome = finish(&jobs, &id);
            assert!(
                matches!(outcome, Err(JobError::Store(Error::QueryBudget))),
                "{name}: {outcome:?}"
            );
            assert_eq!(jobs.job_count(), 0, "{name}");
            assert_eq!(count(&s, "summary_work"), 0, "{name}");
            assert_eq!(count(&s, "summary_groups"), 0, "{name}");
        }
    }
    // a series builds no groups: only the row and result limits can stop it
    let s = store();
    load(&s, &records().iter().collect::<Vec<_>>());
    let view = make_view(&s, &configs()[0], true);
    let tight = jobs_with(
        &s,
        Limits {
            max_groups: 0,
            max_group_bytes: 0,
            ..Limits::default()
        },
    );
    let series = range_query(Section::Series, "2026-11-01", "2026-12-01", Grain::Day, 1);
    assert_eq!(
        ask(&tight, &view, &series).unwrap()["series"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
}

#[test]
fn the_sql_step_budget_of_a_page_stops_statistics_too() {
    let s = store();
    let events: Vec<Event> = (0..300)
        .map(|n| {
            Event::from_value(&listen(
                &format!("bulk-{n}"),
                "2026-11-17T12:00:00Z",
                "Parça",
                "Sanatçı",
                "Albüm",
                None,
            ))
            .unwrap()
        })
        .collect();
    s.ingest.submit_events(&events).unwrap();
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    let starved = jobs_with(
        &s,
        Limits {
            sql_steps_per_page: 1000,
            ..Limits::default()
        },
    );
    let query = by_period(Section::Summary, "2026-11", 10);
    assert!(matches!(
        ask(&starved, &view, &query),
        Err(JobError::Store(Error::QueryBudget))
    ));
    assert_eq!(count(&s, "summary_work"), 0);
    let healthy = run(&s, &view, &query);
    assert_eq!(healthy["totals"]["listen"]["count"], 300);
}

#[test]
fn a_dense_year_is_answered_exactly_in_pages_and_over_budget_it_is_refused() {
    // 20 000 listens in each of 2023 and 2024 (synthetic bulk rows), 100 a day
    let s = store();
    let template = listen(
        "template",
        "2020-01-01T00:00:00Z",
        "Şablon",
        "Sanatçı",
        "Albüm",
        None,
    );
    s.ingest
        .submit_events(&[Event::from_value(&template).unwrap()])
        .unwrap();
    let sql = "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
               title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
               updated_at) SELECT ?, kind, type, source, device_id, ?, content_key, ?, \
               subtitle, ?, duration_s, ended_at, meta_json, created_at, updated_at \
               FROM events WHERE id = 'template'";
    s.db.transaction(|c| {
        for i in 0..40_000_i64 {
            let year = if i < 20_000 { 2023 } else { 2024 };
            let at = kapi_model::Utc::from_civil(year, 1, 1, 0, 0, 0, 0)
                .unwrap()
                .checked_add_seconds((i % 20_000) / 100 * 86_400)
                .unwrap();
            c.execute_cached(
                sql,
                [
                    i.to_string(),
                    format!("lastfm:{i}"),
                    format!("Song{:05}", i % 20_000),
                    at.timestamp(),
                ],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    let jobs = jobs_with(&s, Limits::default());
    let year = ask(&jobs, &view, &by_period(Section::Summary, "2024", 20)).unwrap();
    assert_eq!(year["totals"]["listen"]["count"], 20_000);
    assert_eq!(year["comparison"]["totals"]["listen"]["count"], 20_000);
    assert_eq!(year["rankings"]["artists"][0]["count"], 20_000);
    let per_month: i64 = year["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["counts"]["listen"].as_i64().unwrap())
        .sum();
    assert_eq!(per_month, 20_000);
    let everything = ask(&jobs, &view, &top("tracks", Period::all(&Zone::utc()), 100)).unwrap();
    assert_eq!(
        everything["total"],
        json!({"unit": "count", "value": 40_001})
    );
    assert_eq!(everything["items"].as_array().unwrap().len(), 100);
    assert_eq!(
        everything["items"][0]["count"], 2,
        "Song00000 once in each year"
    );
    assert_eq!(count(&s, "summary_groups"), 0);
    // over the row budget of a job: refused, nothing partial survives
    let small = jobs_with(
        &s,
        Limits {
            job_rows: 30_000,
            ..Limits::default()
        },
    );
    assert!(matches!(
        ask(
            &small,
            &view,
            &top("tracks", Period::all(&Zone::utc()), 100)
        ),
        Err(JobError::Store(Error::QueryBudget))
    ));
    assert_eq!(count(&s, "summary_groups"), 0);
    assert_eq!(count(&s, "summary_work"), 0);
}

// ---- equivalence with the frozen reference summaries --------------------------------------------------

fn golden_case(id: &str) -> Value {
    use sha2::{Digest, Sha256};
    let root = repo_root().join("spec/golden");
    let bytes = std::fs::read(root.join("r6").join(format!("{id}.json"))).unwrap();
    let sums = std::fs::read_to_string(root.join("SHA256SUMS")).unwrap();
    let wanted = sums
        .lines()
        .find_map(|l| {
            l.split_once("  r6/")
                .filter(|(_, n)| *n == format!("{id}.json"))
        })
        .unwrap_or_else(|| panic!("{id} is not pinned"))
        .0;
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        wanted,
        "{id} differs from its pin"
    );
    serde_json::from_slice(&bytes).unwrap()
}

fn golden_view(store: &Store, spec: &Value) -> View {
    let views = ViewStore::new(&store.db);
    if spec["id"] == "owner" {
        return views.resolve("owner").unwrap();
    }
    let names = |list: &Value, default: Vec<&str>| -> Vec<String> {
        match list.as_array() {
            Some(items) => items
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            None => default.iter().map(|s| (*s).to_owned()).collect(),
        }
    };
    let allow = &spec["izin"];
    let types = names(&allow["event_types"], event_type_names());
    let kinds = names(&allow["usage_kinds"], vec!["app", "domain"]);
    let (types, kinds): (Vec<&str>, Vec<&str>) = (
        types.iter().map(String::as_str).collect(),
        kinds.iter().map(String::as_str).collect(),
    );
    let created = views
        .create("golden-view", &types, &[], &kinds, false)
        .unwrap();
    for rule in spec["kurallar"].as_array().unwrap() {
        views
            .rule(
                &created.id,
                rule[0].as_str().unwrap(),
                rule[1].as_str().unwrap(),
                false,
            )
            .unwrap();
    }
    views.resolve(&created.id).unwrap()
}

/// The 7.0.1 month/year summary of a reference-frozen case must be the frozen reference answer for
/// everything the old summary reports (the old summary is itself proven against these files in
/// `golden_r6.rs`).
fn equals_reference(id: &str) {
    let case = golden_case(id);
    let input = &case["girdi"];
    assert!(
        input["olaylar"].is_array(),
        "{id}: generated cases are covered by golden_r6"
    );
    let s = store();
    for chunk in input["olaylar"].as_array().unwrap().chunks(500) {
        let batch: Vec<Event> = chunk
            .iter()
            .map(|e| Event::from_value(e).unwrap())
            .collect();
        s.ingest.submit_events(&batch).unwrap();
    }
    let usage: Vec<UsageHour> = input["kullanim"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| UsageHour::from_value(u).unwrap())
        .collect();
    s.ingest.upsert_usage(&usage).unwrap();
    if let Some(tasks) = input.get("gorevler") {
        assert!(s
            .ingest
            .replace_productivity(
                tasks.as_array().unwrap(),
                input["gunler"].as_array().unwrap()
            )
            .unwrap());
    }
    let view = golden_view(&s, &input["gorunum"]);
    let jobs = jobs_with(&s, Limits::default());
    let plan = input["sorgular"].as_array().unwrap();
    let expected = case["beklenen"]["ozetler"].as_array().unwrap();
    assert_eq!(plan.len(), expected.len());
    for (q, want) in plan.iter().zip(expected) {
        let want = &want["ozet"];
        let period = match q["ay"].as_i64() {
            Some(month) => format!("{}-{month:02}", q["yil"]),
            None => q["yil"].to_string(),
        };
        let mut request = by_period(Section::Summary, &period, q["limit"].as_i64().unwrap());
        request.device_id = q["cihaz"].as_str().map(str::to_owned);
        let got = ask(&jobs, &view, &request).unwrap();
        let label = format!("{id} {period} device={}", q["cihaz"]);
        assert_eq!(got["period"]["start"], want["period"]["start"], "{label}");
        assert_eq!(got["period"]["end"], want["period"]["end"], "{label}");
        // the frozen reference answers predate the movies/episodes/other split
        assert_eq!(
            without_watch_split(&got["totals"], &label),
            want["totals"],
            "{label}"
        );
        assert_eq!(got["usage"], want["usage"], "{label}");
        for kind in kapi_store::summaries::RANKS {
            assert_eq!(
                without_images(&got["rankings"][kind]),
                want["rankings"][kind],
                "{label} {kind}"
            );
        }
        let (rows, old) = (
            got["series"].as_array().unwrap(),
            want["series"].as_array().unwrap(),
        );
        assert_eq!(rows.len(), old.len(), "{label}");
        for (new, old) in rows.iter().zip(old) {
            assert_eq!(new["date"], old["date"], "{label}");
            assert_eq!(new["counts"], old["counts"], "{label} {}", old["date"]);
            assert_eq!(new["seconds"], old["seconds"], "{label} {}", old["date"]);
        }
        assert_eq!(
            without_watch_split(&got["comparison"]["totals"], &label),
            want["comparison"]["totals"],
            "{label}"
        );
        assert_eq!(
            got["comparison"]["usage"], want["comparison"]["usage"],
            "{label}"
        );
        assert_eq!(
            got["comparison"]["period"]["start"], want["comparison"]["period"]["start"],
            "{label}"
        );
    }
}

#[test]
fn month_and_year_summaries_equal_the_frozen_reference_answers() {
    for id in [
        "r6-small-year-owner",
        "r6-small-year-hide-title-app",
        "r6-small-year-listen-only",
        "r6-medium-year-owner",
        "r6-medium-year-hide-title-app",
        "r6-boundaries-work-owner",
        "r6-boundaries-work-restricted",
        "r6-boundaries-work-no-work",
    ] {
        equals_reference(id);
    }
}

// ---- HTTP level ----------------------------------------------------------------------------------------------

fn auth(token: &str) -> [(&str, &str); 1] {
    [("Authorization", token)]
}

async fn world_with(configure: impl FnOnce(&mut kapi_api::Config) + 'static) -> (World, Tokens) {
    let world = World::with(Options {
        configure: Some(Box::new(configure)),
        ..Options::default()
    });
    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    (world, tokens)
}

/// Follow a `202` through `GET /v1/summary/jobs/{id}` until the answer is final.
async fn settle(world: &World, token: &str, first: Reply) -> Reply {
    let mut reply = first;
    for _ in 0..60 {
        if reply.status != 202 {
            return reply;
        }
        let job = reply.json()["job_id"].as_str().unwrap().to_owned();
        reply = world
            .send(
                "GET",
                &format!("/v1/summary/jobs/{job}"),
                &auth(token),
                None,
            )
            .await;
    }
    panic!("never finished: {}", reply.status);
}

async fn get(world: &World, token: &str, path: &str) -> Reply {
    let first = world.send("GET", path, &auth(token), None).await;
    settle(world, token, first).await
}

fn db_count(world: &World, table: &str) -> i64 {
    world
        .live()
        .db
        .read(|c| c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)))
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn http_endpoints_authorize_before_they_look_at_parameters_and_follow_the_scope_model() {
    let world = World::new();
    // locked vault
    assert_eq!(
        world
            .send("GET", "/v1/stats/summary?period=2026-11", &[], None)
            .await
            .status,
        503
    );
    world.unlock().await;
    let t = world.tokens();
    let live = world.live();
    // `ingest` was removed (it never authorised anything); it can no longer be granted
    assert!(world
        .app
        .state
        .tokens(&live)
        .create_token("ingest-only", &["ingest"], "owner")
        .is_err());
    let paths = [
        "/v1/stats/summary?period=2026-11",
        "/v1/stats/detail/music?period=2026-11",
        "/v1/stats/series?start=2026-11-01&end=2026-11-08&bucket=day",
        "/v1/stats/top?kind=artists&period=all",
        // not even a malformed request is told apart from an unauthenticated one
        "/v1/stats/summary",
        "/v1/stats/series?bogus=1",
    ];
    for path in paths {
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            401,
            "{path}"
        );
        assert_eq!(
            world
                .send("GET", path, &auth("Bearer nonsense"), None)
                .await
                .status,
            401,
            "{path}"
        );
        assert_eq!(
            world
                .send("GET", path, &auth(&t.control), None)
                .await
                .status,
            403,
            "control {path}"
        );
    }
    // read and admin may read; the answer is never cached by an intermediary
    for token in [&t.read, &t.admin, &t.private] {
        let reply = get(&world, token, "/v1/stats/summary?period=2026-11").await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("cache-control").as_deref(), Some("no-store"));
        assert_eq!(
            reply.header("content-type").as_deref(),
            Some("application/json")
        );
    }
    // methods: GET only
    for path in [
        "/v1/stats/summary",
        "/v1/stats/series",
        "/v1/stats/top",
        "/v1/stats/detail/music",
    ] {
        let reply = world
            .send("POST", path, &auth(&t.read), Some(json!({})))
            .await;
        assert_eq!(reply.status, 405, "{path}");
        assert_eq!(reply.header("allow").as_deref(), Some("GET"));
    }
    // there is no public mode
    for path in [
        "/public/stats/summary?period=2026-11",
        "/public/stats/top?kind=artists&period=all",
    ] {
        assert_eq!(
            world.send("GET", path, &[], None).await.status,
            404,
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_parameters_are_validated_strictly() {
    let (world, t) = world_with(|_| {}).await;
    let bad = [
        "/v1/stats/summary",
        "/v1/stats/summary?period=",
        "/v1/stats/summary?period=2026-13",
        "/v1/stats/summary?period=2026-W54",
        "/v1/stats/summary?period=2026-W1",
        "/v1/stats/summary?period=1969",
        "/v1/stats/summary?period=9999",
        "/v1/stats/summary?period=2026-02-30",
        "/v1/stats/summary?period=all",
        "/v1/stats/summary?period=2026-11&limit=0",
        "/v1/stats/summary?period=2026-11&limit=21",
        "/v1/stats/summary?period=2026-11&limit=x",
        "/v1/stats/summary?period=2026-11&limit=-1",
        "/v1/stats/summary?period=2026-11&compare=maybe",
        "/v1/stats/summary?period=2026-11&device_id=",
        // the view of a token is not selectable, and typos are not ignored
        "/v1/stats/summary?period=2026-11&view=owner",
        "/v1/stats/summary?period=2026-11&perod=2026",
        "/v1/stats/detail/music",
        "/v1/stats/detail/music?period=2026-11&limit=101",
        "/v1/stats/series",
        "/v1/stats/series?start=2026-11-01",
        "/v1/stats/series?start=2026-11-01&end=2026-11-01",
        "/v1/stats/series?start=2026-11-08&end=2026-11-01",
        "/v1/stats/series?start=2026-11-01&end=2026-11-08&period=2026-11",
        "/v1/stats/series?start=2026-11-01&end=2026-11-08&bucket=year",
        "/v1/stats/series?start=2026-11-01T00:00:00Z&end=2026-11-08",
        // misaligned and too many buckets
        "/v1/stats/series?start=2026-11-03&end=2026-11-24&bucket=week",
        "/v1/stats/series?start=2026-01-15&end=2026-03-01&bucket=month",
        "/v1/stats/series?start=2020-01-01&end=2026-01-01&bucket=day",
        "/v1/stats/series?period=2026-11&bucket=week",
        "/v1/stats/top",
        "/v1/stats/top?kind=bogus&period=all",
        "/v1/stats/top?kind=artists",
        "/v1/stats/top?kind=artists&period=all&limit=101",
        "/v1/stats/top?kind=artists&period=all&start=2026-01-01&end=2026-02-01",
        "/v1/stats/top?kind=artists&start=1969-01-01&end=2026-02-01",
    ];
    for path in bad {
        let reply = world.send("GET", path, &auth(&t.read), None).await;
        assert_eq!(reply.status, 400, "{path}");
        assert_eq!(reply.json()["detail"], "geçersiz istek", "{path}");
    }
    assert_eq!(
        world
            .send(
                "GET",
                "/v1/stats/detail/nonsense?period=2026-11",
                &auth(&t.read),
                None
            )
            .await
            .status,
        404
    );
    // the boundaries of the allowed values are fine
    for path in [
        "/v1/stats/summary?period=2026-W53&limit=20&compare=false",
        "/v1/stats/summary?period=1970-01-01&compare=1",
        "/v1/stats/summary?period=9998",
        "/v1/stats/detail/games?period=2026&limit=100",
        "/v1/stats/series?start=2025-01-01&end=2026-02-05&bucket=day",
        "/v1/stats/series?period=2026-11-18&bucket=hour",
        "/v1/stats/top?kind=episodes&period=all&limit=100",
        "/v1/stats/top?kind=albums&start=2026-11-01&end=2026-12-01&limit=1",
    ] {
        let reply = get(&world, &t.read, path).await;
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_answers_follow_the_view_of_the_token_and_never_carry_hidden_data() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 2).await;
    let owner = get(&world, &t.read, "/v1/stats/summary?period=2026-11").await;
    assert_eq!(owner.status, 200);
    let body = owner.json();
    assert_eq!(body["totals"]["listen"]["count"], 2);
    assert_eq!(body["totals"]["watch"]["count"], 1);
    assert_eq!(body["usage"], json!({"app": 300, "domain": 300}));
    assert!(body["rankings"].get("devices").is_some());
    // the private token: listen + app only, artist "Gizli Grup" hidden, no device names
    for path in [
        "/v1/stats/summary?period=2026-11",
        "/v1/stats/summary?period=2026-W46",
        "/v1/stats/detail/music?period=2026-11",
        "/v1/stats/detail/watch?period=2026-11",
        "/v1/stats/detail/usage?period=2026-11",
        "/v1/stats/series?period=2026-11&bucket=day",
        "/v1/stats/top?kind=artists&period=all",
        "/v1/stats/top?kind=apps&period=all",
        "/v1/stats/top?kind=domains&period=all",
        "/v1/stats/top?kind=episodes&period=all",
    ] {
        let reply = get(&world, &t.private, path).await;
        assert_eq!(reply.status, 200, "{path}");
        let text = String::from_utf8(reply.body.to_vec()).unwrap();
        assert!(!text.contains("Gizli"), "{path}: {text}");
        assert!(
            !text.contains("Film"),
            "{path}: watch is not in the view: {text}"
        );
        assert!(
            !text.contains("example.invalid"),
            "{path}: domains are not in the view"
        );
    }
    let private = get(&world, &t.private, "/v1/stats/summary?period=2026-11")
        .await
        .json();
    assert_eq!(private["totals"]["listen"]["count"], 1);
    assert_eq!(private["totals"]["watch"]["count"], 0);
    assert_eq!(private["usage"], json!({"app": 300, "domain": 0}));
    assert!(private["rankings"].get("devices").is_none());
    // device ranking: allowed for the owner view, refused for a view without device names
    let top = "/v1/stats/top?kind=devices&period=all";
    assert_eq!(get(&world, &t.read, top).await.status, 200);
    assert_eq!(get(&world, &t.private, top).await.status, 403);
    // a view-bound token has its own job: the owner's job id means nothing to it
    let pending = world
        .send(
            "GET",
            "/v1/stats/summary?period=2026-11&limit=3",
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    let path = format!("/v1/summary/jobs/{job}");
    assert_eq!(
        world
            .send("GET", &path, &auth(&t.private), None)
            .await
            .status,
        404
    );
    assert_eq!(
        world.send("GET", &path, &auth(&t.admin), None).await.status,
        404
    );
    assert_eq!(
        world
            .send("DELETE", &path, &auth(&t.read), None)
            .await
            .status,
        204
    );
    assert_eq!(
        world.send("GET", &path, &auth(&t.read), None).await.status,
        404
    );
    assert_eq!(db_count(&world, "summary_work"), 0);
    assert_eq!(db_count(&world, "summary_groups"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn http_jobs_are_shared_cached_and_go_stale_with_the_data() {
    let (world, t) = world_with(|c| c.summary.limits.pages_per_turn = 1).await;
    let path = "/v1/stats/detail/music?period=2026-11";
    let first = world.send("GET", path, &auth(&t.read), None).await;
    assert_eq!(first.status, 202);
    assert_eq!(first.json()["status"], "pending");
    // the same request while it runs is the same job
    let again = world.send("GET", path, &auth(&t.read), None).await;
    assert_eq!(again.status, 202);
    assert_eq!(again.json()["job_id"], first.json()["job_id"]);
    assert_eq!(db_count(&world, "summary_work"), 1);
    let done = settle(&world, &t.read, first).await;
    assert_eq!(done.status, 200);
    assert_eq!(done.json()["totals"]["listen"]["count"], 2);
    // cached for a short while: the same bytes at once
    let cached = world.send("GET", path, &auth(&t.read), None).await;
    assert_eq!((cached.status, &cached.body), (200, &done.body));
    // a new event must not hide behind the cache
    world
        .live()
        .ingest
        .submit_events(&[
            Event::from_value(&event_payload(9, "Yeni", "Örnek Grup", "listen")).unwrap(),
        ])
        .unwrap();
    let after = get(&world, &t.read, path).await;
    assert_eq!(after.json()["totals"]["listen"]["count"], 3);
    // a running job goes stale (409) when the data changes underneath it
    let pending = world
        .send(
            "GET",
            "/v1/stats/top?kind=tracks&period=all",
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    world.live().ingest.add_store_rule("title", "Yeni").unwrap();
    let stale = world
        .send(
            "GET",
            &format!("/v1/summary/jobs/{job}"),
            &auth(&t.read),
            None,
        )
        .await;
    assert_eq!(stale.status, 409);
    assert_eq!(db_count(&world, "summary_groups"), 0);
    // a changed view rule invalidates a running job of the view-bound token
    let pending = world
        .send(
            "GET",
            "/v1/stats/summary?period=2026-11",
            &auth(&t.private),
            None,
        )
        .await;
    assert_eq!(pending.status, 202);
    let job = pending.json()["job_id"].as_str().unwrap().to_owned();
    world
        .app
        .state
        .views(&world.live())
        .rule(&t.private_view, "title", "Bakır Rüzgâr", false)
        .unwrap();
    let gone = world
        .send(
            "GET",
            &format!("/v1/summary/jobs/{job}"),
            &auth(&t.private),
            None,
        )
        .await;
    assert!(matches!(gone.status, 404 | 409), "{}", gone.status);
    let fresh = get(&world, &t.private, "/v1/stats/summary?period=2026-11").await;
    // "Bakır Rüzgâr" is hidden now; the event stored later ("Yeni") stays visible
    assert_eq!(fresh.json()["totals"]["listen"]["count"], 1);
    assert!(!String::from_utf8(fresh.body.to_vec())
        .unwrap()
        .contains("Bakır"));
}

#[tokio::test(flavor = "multi_thread")]
async fn http_budget_overrun_is_a_422_with_the_fixed_text_and_nothing_partial() {
    let (world, t) = world_with(|c| c.summary.limits.job_rows = 1).await;
    for path in [
        "/v1/stats/summary?period=2026-11",
        "/v1/stats/detail/usage?period=2026",
        "/v1/stats/series?period=2026-11&bucket=day",
        "/v1/stats/top?kind=artists&period=all",
    ] {
        let reply = get(&world, &t.read, path).await;
        assert_eq!(reply.status, 422, "{path}");
        assert_eq!(
            reply.json(),
            json!({"detail": "Sorgu bütçesi aşıldı; tarih aralığını daralt.", "code": "VALIDATION"}),
            "{path}"
        );
        assert_eq!(db_count(&world, "summary_work"), 0);
        assert_eq!(db_count(&world, "summary_groups"), 0);
    }
}

#[test]
fn a_narrow_section_does_not_wade_through_the_rows_of_other_types() {
    // 30 000 listens and 700 games in one month: the games detail must find its rows through
    // the (type, time) index; a page budget far below the cost of scanning every listen holds.
    let s = store();
    let template = listen(
        "template",
        "2026-11-01T00:00:00Z",
        "Şablon",
        "Sanatçı",
        "Albüm",
        None,
    );
    s.ingest
        .submit_events(&[Event::from_value(&template).unwrap()])
        .unwrap();
    let sql = "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
               title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
               updated_at) SELECT ?, kind, type, source, device_id, ?, content_key, ?, \
               subtitle, ?, duration_s, ended_at, meta_json, created_at, updated_at \
               FROM events WHERE id = 'template'";
    s.db.transaction(|c| {
        for i in 0..30_000_i64 {
            let at = kapi_model::Utc::from_civil(2026, 11, 1, 0, 0, 0, 0)
                .unwrap()
                .checked_add_seconds(i * 80)
                .unwrap();
            c.execute_cached(
                sql,
                [
                    i.to_string(),
                    format!("lastfm:{i}"),
                    "Parça".to_owned(),
                    at.timestamp(),
                ],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let games: Vec<Event> = (0..700)
        .map(|n| {
            let at = kapi_model::Utc::from_civil(2026, 11, 1, 0, 0, 0, 0)
                .unwrap()
                .checked_add_seconds(n * 3000)
                .unwrap();
            Event::from_value(&game(
                &format!("game-{n}"),
                &at.json(),
                &format!("Oyun {}", n % 3),
                60,
                false,
            ))
            .unwrap()
        })
        .collect();
    s.ingest.submit_events(&games).unwrap();
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    let jobs = jobs_with(
        &s,
        Limits {
            sql_steps_per_page: 150_000,
            ..Limits::default()
        },
    );
    let got = ask(&jobs, &view, &by_period(Section::Games, "2026-11", 10)).unwrap();
    assert_eq!(got["totals"]["game"]["count"], 700);
    assert_eq!(got["rankings"]["games"].as_array().unwrap().len(), 3);
    assert_eq!(got["rankings"]["games"][0]["count"], 234);
    assert_eq!(got["totals"]["achievement"]["count"], 0);
    // the listens are all still there for the section that wants them
    let music = run(&s, &view, &by_period(Section::Music, "2026-11", 10));
    assert_eq!(music["totals"]["listen"]["count"], 30_001);
}

// ---- image_event (the newest visible contributing event of an image row) ----------------------------

fn image_world() -> (Store, View) {
    let e = Item::Event;
    let all = vec![
        // before the week, the week, after the week: the newest *in the period* is `i2`
        rec(e(listen(
            "i0",
            "2026-11-10T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            None,
        ))),
        rec(e(listen(
            "i1",
            "2026-11-16T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            None,
        ))),
        rec(e(listen(
            "i2",
            "2026-11-17T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            None,
        ))),
        rec(e(listen(
            "i3",
            "2026-11-23T10:00:00Z",
            "Parça A",
            "Sanatçı X",
            "Albüm 1",
            None,
        ))),
        // same instant: the greater id wins, whatever the arrival order
        rec(e(listen(
            "tz",
            "2026-11-18T10:00:00Z",
            "Parça B",
            "Sanatçı Z",
            "Albüm 2",
            None,
        ))),
        rec(e(listen(
            "ta",
            "2026-11-18T10:00:00Z",
            "Parça B",
            "Sanatçı Z",
            "Albüm 2",
            None,
        ))),
        // hidden by title, newer than every visible event, same artist and album as `i2`
        secret(
            e(listen(
                "hid",
                "2026-11-20T10:00:00Z",
                "Gizli Parça",
                "Sanatçı X",
                "Albüm 1",
                None,
            )),
            &["title:Gizli Parça"],
        ),
        rec(e(game("g1", "2026-11-17T18:00:00Z", "Oyun Q", 3600, false))),
        rec(Item::Usage(use_hour(
            "2026-11-17T10:00:00Z",
            "app",
            "Editör",
            3000,
            DEVICE,
        ))),
    ];
    let s = store();
    load(&s, &all.iter().collect::<Vec<_>>());
    let cfg = Cfg {
        name: "görsel",
        types: event_type_names(),
        usage: vec!["app", "domain"],
        names: true,
        rules: vec![("title", "Gizli Parça")],
        public: false,
    };
    let view = make_view(&s, &cfg, true);
    (s, view)
}

#[test]
fn image_event_is_the_newest_visible_event_of_the_period_and_never_a_hidden_one() {
    let (s, view) = image_world();
    let week = run(&s, &view, &by_period(Section::Summary, "2026-W47", 10));
    let r = &week["rankings"];
    assert_eq!(r["tracks"][0]["name"], "Parça A · Sanatçı X");
    // `i3` is after the period, `i0` before it, `hid` is hidden
    assert_eq!(r["tracks"][0]["image_event"], "i2");
    assert_eq!(r["artists"][0]["image_event"], "i2");
    assert_eq!(r["albums"][0]["image_event"], "i2");
    assert_eq!(r["games"][0]["image_event"], "g1");
    // same instant: the greatest id, deterministic
    let tz = r["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "Parça B · Sanatçı Z")
        .unwrap();
    assert_eq!(tz["image_event"], "tz");
    // apps / domains / tasks / projects / devices never carry one
    for kind in ["apps", "domains", "tasks", "projects", "devices"] {
        for row in r[kind].as_array().unwrap() {
            assert!(row.get("image_event").is_none(), "{kind}");
        }
    }
    assert!(!week.to_string().contains("\"hid\""));
    // detail and top report the same id
    let detail = run(&s, &view, &by_period(Section::Music, "2026-W47", 10));
    assert_eq!(detail["rankings"]["tracks"], r["tracks"]);
    let top = run(&s, &view, &top("albums", Period::all(&Zone::utc()), 10));
    assert_eq!(top["items"][0]["image_event"], "i3");
    // a period holding only the hidden event has no group at all
    let day = run(&s, &view, &by_period(Section::Summary, "2026-11-20", 10));
    assert!(day["rankings"]["tracks"].as_array().unwrap().is_empty());
}

#[test]
fn the_summary_endpoint_never_reports_image_event() {
    use kapi_store::summaries::{summary, SummaryQuery};
    let (s, view) = image_world();
    let q = SummaryQuery {
        year: 2026,
        month: Some(11),
        limit: 10,
        device_id: None,
        zone: Zone::utc(),
    };
    let old = summary(&s.db, &q, &view, &*policy(&view)).unwrap();
    assert!(!old.to_string().contains("image_event"));
    assert!(!old["rankings"]["tracks"].as_array().unwrap().is_empty());
}

#[test]
fn memory_and_sql_groups_agree_on_image_event() {
    use kapi_store::summaries::{Groups, Step, Steps, ROW_BUDGET, SQL_STEPS};
    let (s, view) = image_world();
    for period in ["2026-W47", "2026-11", "2026"] {
        let query = by_period(Section::Summary, period, 10);
        let sql = run(&s, &view, &query);
        let mut steps = Steps::stats(&query, &view, Groups::memory(), ROW_BUDGET).unwrap();
        let pol = policy(&view);
        let memory =
            s.db.read(|c| {
                c.read_budget(SQL_STEPS, || loop {
                    if let Step::Done(value) = steps.step(c, &*pol)? {
                        return Ok(value);
                    }
                })
            })
            .unwrap();
        assert_eq!(memory["rankings"], sql["rankings"], "{period}");
        assert!(sql["rankings"]["tracks"][0].get("image_event").is_some());
    }
}

// ---- watch totals split into movies / episodes / other ---------------------------------------

fn split_world(view_rules: Vec<(&'static str, &'static str)>) -> (Store, View) {
    let s = store();
    let t = |id: &str, at: &str, title: &str, d: Option<i64>, meta: Value| Rec {
        item: Item::Event(event(id, "watch", "trakt", at, title, None, d, meta)),
        hidden_by: Vec::new(),
    };
    let ep = |id: &str, at: &str, show: &str, d: i64| {
        rec(Item::Event(episode(id, at, "Bölüm", show, 1, 1, d)))
    };
    let records = vec![
        // current week 2026-W47
        rec(Item::Event(movie(
            "m1",
            "2026-11-18T10:00:00Z",
            "Film A",
            7200,
        ))),
        rec(Item::Event(movie(
            "m2",
            "2026-11-19T10:00:00Z",
            "Film B",
            5000,
        ))),
        ep("e1", "2026-11-18T20:00:00Z", "Dizi Bir", 2700),
        ep("e2", "2026-11-19T20:00:00Z", "Dizi Bir", 2700),
        // a show-level record, an untyped one, an unknown type, and one without a duration
        t(
            "s1",
            "2026-11-17T09:00:00Z",
            "Dizi Bir",
            Some(100),
            json!({"type": "show", "show": "Dizi Bir"}),
        ),
        t("u1", "2026-11-17T10:00:00Z", "Türsüz", Some(60), json!({})),
        t(
            "x1",
            "2026-11-17T11:00:00Z",
            "Özel",
            None,
            json!({"type": "special"}),
        ),
        t(
            "m3",
            "2026-11-20T10:00:00Z",
            "Film C",
            None,
            json!({"type": "movie"}),
        ),
        // hidden by the rules below
        rec(Item::Event(movie(
            "hm",
            "2026-11-20T12:00:00Z",
            "Gizli Film",
            9000,
        ))),
        ep("he", "2026-11-20T13:00:00Z", "Gizli Dizi", 3000),
        // previous week 2026-W46
        rec(Item::Event(movie(
            "pm",
            "2026-11-10T10:00:00Z",
            "Film P",
            6000,
        ))),
        ep("pe", "2026-11-11T10:00:00Z", "Dizi Bir", 1500),
        t(
            "pu",
            "2026-11-12T10:00:00Z",
            "Türsüz Eski",
            Some(40),
            json!({}),
        ),
    ];
    load(&s, &records.iter().collect::<Vec<_>>());
    let cfg = Cfg {
        name: "kırılım",
        types: vec!["watch"],
        usage: vec![],
        names: false,
        rules: view_rules,
        public: false,
    };
    let view = make_view(&s, &cfg, true);
    (s, view)
}

fn assert_watch_invariant(watch: &Value, label: &str) {
    for field in ["count", "duration_known_count", "estimated_count"] {
        let sum: i64 = ["movies", "episodes", "other"]
            .iter()
            .map(|k| watch[*k][field].as_i64().unwrap())
            .sum();
        assert_eq!(json!(sum), watch[field], "{label} {field}");
    }
    let parts: Vec<i64> = ["movies", "episodes", "other"]
        .iter()
        .filter_map(|k| watch[*k]["duration_s"].as_i64())
        .collect();
    let want = if parts.is_empty() {
        Value::Null
    } else {
        json!(parts.iter().sum::<i64>())
    };
    assert_eq!(want, watch["duration_s"], "{label} duration_s");
}

#[test]
fn watch_totals_split_into_movies_episodes_and_other_and_add_up() {
    let (s, view) = split_world(vec![("title", "Gizli Film"), ("show", "Gizli Dizi")]);
    let expected = watch_total(
        1,
        3,
        // Film C has no duration: counted, never a made-up length
        total(3, json!(12200), 2, 0),
        total(2, json!(5400), 2, 0),
        // show-level, untyped and unknown records land in `other`
        total(3, json!(160), 2, 0),
    );
    let expected_previous = watch_total(
        1,
        1,
        total(1, json!(6000), 1, 0),
        total(1, json!(1500), 1, 0),
        total(1, json!(40), 1, 0),
    );
    for section in [Section::Summary, Section::Watch] {
        let got = run(&s, &view, &by_period(section, "2026-W47", 10));
        assert_eq!(got["totals"]["watch"], expected, "{section:?}");
        assert_eq!(
            got["comparison"]["totals"]["watch"], expected_previous,
            "{section:?} comparison"
        );
        assert_watch_invariant(&got["totals"]["watch"], "current");
        assert_watch_invariant(&got["comparison"]["totals"]["watch"], "previous");
    }
}

#[test]
fn hidden_watches_do_not_leak_into_the_split_and_an_empty_split_is_zero_objects() {
    // without rules the hidden pair is visible; with them it must not show in any part
    let (s, open) = split_world(vec![]);
    let all = run(&s, &open, &by_period(Section::Summary, "2026-W47", 10));
    assert_eq!(all["totals"]["watch"]["movies"]["count"], 4);
    assert_eq!(all["totals"]["watch"]["episodes"]["count"], 3);
    assert_watch_invariant(&all["totals"]["watch"], "open");

    let (s, hidden) = split_world(vec![("title", "Gizli Film"), ("show", "Gizli Dizi")]);
    let got = run(&s, &hidden, &by_period(Section::Summary, "2026-W47", 10));
    assert_eq!(got["totals"]["watch"]["movies"]["count"], 3);
    assert_eq!(got["totals"]["watch"]["episodes"]["count"], 2);

    // a week with no watches: three zero objects, never null
    let empty = run(&s, &hidden, &by_period(Section::Watch, "2026-W30", 10));
    assert_eq!(
        empty["totals"]["watch"],
        watch_total(0, 0, zero(), zero(), zero())
    );
}

// ---- distinct shows / movies in totals.watch ------------------------------------------------------

fn distinct(watch: &Value) -> (i64, i64) {
    (
        watch["shows_count"].as_i64().unwrap(),
        watch["movies"]["distinct_count"].as_i64().unwrap(),
    )
}

#[test]
fn distinct_counts_follow_the_visible_watches_of_both_periods() {
    let (s, hidden) = split_world(vec![("title", "Gizli Film"), ("show", "Gizli Dizi")]);
    let got = run(&s, &hidden, &by_period(Section::Watch, "2026-W47", 10));
    // three movies, one show (two episodes + a show-level record of the same show)
    assert_eq!(distinct(&got["totals"]["watch"]), (1, 3));
    assert_eq!(distinct(&got["comparison"]["totals"]["watch"]), (1, 1));
    // `other` and `episodes` carry no distinct field
    assert!(got["totals"]["watch"]["other"]
        .get("distinct_count")
        .is_none());
    assert!(got["totals"]["watch"]["episodes"]
        .get("distinct_count")
        .is_none());
    // hidden ones count when the view shows them
    let (s, open) = split_world(vec![]);
    let all = run(&s, &open, &by_period(Section::Summary, "2026-W47", 10));
    assert_eq!(distinct(&all["totals"]["watch"]), (2, 4));
}

/// One show with many episodes, a second show, a show-level record without episodes, a movie
/// watched twice; and a week without any of them.
fn distinct_world() -> (Store, View) {
    let s = store();
    let t = |id: &str, at: &str, title: &str, meta: Value| {
        rec(Item::Event(event(
            id,
            "watch",
            "trakt",
            at,
            title,
            None,
            Some(60),
            meta,
        )))
    };
    let mut records = Vec::new();
    for n in 0..5 {
        records.push(rec(Item::Event(episode(
            &format!("a{n}"),
            &format!("2026-11-1{}T10:00:00Z", 6 + n % 3),
            "Bölüm",
            "Dizi Bir",
            1,
            n + 1,
            1000,
        ))));
    }
    records.push(rec(Item::Event(episode(
        "b1",
        "2026-11-17T12:00:00Z",
        "Bölüm",
        "Dizi İki",
        1,
        1,
        1000,
    ))));
    // a show-level record without an episode forms its own show
    records.push(t(
        "c1",
        "2026-11-18T12:00:00Z",
        "Dizi Üç",
        json!({"type": "show"}),
    ));
    // an untyped record never forms a show or a movie
    records.push(t("d1", "2026-11-18T13:00:00Z", "Türsüz", json!({})));
    for (id, at) in [
        ("f1", "2026-11-18T14:00:00Z"),
        ("f2", "2026-11-19T14:00:00Z"),
    ] {
        records.push(rec(Item::Event(movie(id, at, "Film A", 3000))));
    }
    // previous week: Dizi Bir again plus a show and a movie that are new
    records.push(rec(Item::Event(episode(
        "p1",
        "2026-11-10T10:00:00Z",
        "Bölüm",
        "Dizi Bir",
        1,
        1,
        1000,
    ))));
    records.push(rec(Item::Event(episode(
        "p2",
        "2026-11-11T10:00:00Z",
        "Bölüm",
        "Dizi Dört",
        1,
        1,
        1000,
    ))));
    records.push(rec(Item::Event(movie(
        "p3",
        "2026-11-11T12:00:00Z",
        "Film B",
        3000,
    ))));
    load(&s, &records.iter().collect::<Vec<_>>());
    let view = ViewStore::new(&s.db).resolve("owner").unwrap();
    (s, view)
}

#[test]
fn distinct_counts_ignore_repeats_the_limit_and_match_the_unlimited_rankings() {
    let (s, view) = distinct_world();
    for section in [Section::Summary, Section::Watch] {
        for limit in [1, 2, 20] {
            let got = run(&s, &view, &by_period(section, "2026-W47", limit));
            let watch = &got["totals"]["watch"];
            // 5 episodes of one show + another show + a show-level record = 3 shows
            assert_eq!(distinct(watch), (3, 1), "{section:?} limit {limit}");
            // the same movie twice: two watches, one film
            assert_eq!(watch["movies"]["count"], 2);
            assert_eq!(watch["episodes"]["count"], 6);
            assert_eq!(
                distinct(&got["comparison"]["totals"]["watch"]),
                (2, 1),
                "{section:?} limit {limit} comparison"
            );
            assert_eq!(
                got["rankings"]["shows"].as_array().unwrap().len() as i64,
                limit.min(3)
            );
            if limit == 20 {
                // an unlimited ranking has exactly as many rows as the distinct count
                assert_eq!(
                    got["rankings"]["shows"].as_array().unwrap().len() as i64,
                    watch["shows_count"].as_i64().unwrap()
                );
                assert_eq!(
                    got["rankings"]["movies"].as_array().unwrap().len() as i64,
                    watch["movies"]["distinct_count"].as_i64().unwrap()
                );
            }
        }
    }
}

#[test]
fn distinct_counts_are_exact_or_the_group_budget_refuses_the_whole_answer() {
    // the groups of the rankings are bounded; over that bound the request ends in a budget
    // error (never a partial answer), so a returned shows_count / distinct_count is always exact
    let (s, view) = distinct_world();
    let tight = jobs_with(
        &s,
        Limits {
            max_groups: 3,
            ..Limits::default()
        },
    );
    let watch = by_period(Section::Watch, "2026-W47", 1);
    assert!(matches!(
        ask(&tight, &view, &watch),
        Err(JobError::Store(Error::QueryBudget))
    ));
    // room for all groups of the period (3 shows + 1 movie + 6 episodes): the answer is exact
    let roomy = jobs_with(
        &s,
        Limits {
            max_groups: 10,
            ..Limits::default()
        },
    );
    let ok = ask(&roomy, &view, &watch).unwrap();
    assert_eq!(distinct(&ok["totals"]["watch"]), (3, 1));
    assert_eq!(distinct(&ok["comparison"]["totals"]["watch"]), (2, 1));
}

#[test]
fn the_synchronous_memory_path_reports_the_same_distinct_counts() {
    use kapi_store::summaries::{Groups, Step, Steps, ROW_BUDGET, SQL_STEPS};
    let (s, view) = distinct_world();
    let query = by_period(Section::Summary, "2026-W47", 1);
    let sql = run(&s, &view, &query);
    let mut steps = Steps::stats(&query, &view, Groups::memory(), ROW_BUDGET).unwrap();
    let pol = policy(&view);
    let memory =
        s.db.read(|c| {
            c.read_budget(SQL_STEPS, || loop {
                if let Step::Done(value) = steps.step(c, &*pol)? {
                    return Ok(value);
                }
            })
        })
        .unwrap();
    assert_eq!(memory["totals"]["watch"], sql["totals"]["watch"]);
    assert_eq!(distinct(&memory["totals"]["watch"]), (3, 1));
}

// ---- tmdb_id (movie / show rows of the stats rankings) -----------------------------------------------

fn with_meta(mut value: Value, extra: Value) -> Value {
    for (key, item) in extra.as_object().unwrap() {
        value["meta"][key] = item.clone();
    }
    value
}

fn tmdb_world() -> (Store, View) {
    let e = Item::Event;
    let all = vec![
        // the same movie watched twice, once without an id (older sync): one row, count 2, id kept
        rec(e(with_meta(
            movie("m1", "2026-11-17T10:00:00Z", "Film A", 100),
            json!({"tmdb_id": 603}),
        ))),
        rec(e(movie("m2", "2026-11-18T10:00:00Z", "Film A", 100))),
        // a movie that never had an id: null/absent
        rec(e(movie("m3", "2026-11-19T10:00:00Z", "Film B", 100))),
        // two ids on one title (bad data): the smallest wins, deterministically
        rec(e(with_meta(
            movie("m4", "2026-11-19T11:00:00Z", "Film C", 100),
            json!({"tmdb_id": 900}),
        ))),
        rec(e(with_meta(
            movie("m5", "2026-11-19T12:00:00Z", "Film C", 100),
            json!({"tmdb_id": 700}),
        ))),
        // episodes use the show's id, never the episode's own `tmdb_id`
        rec(e(with_meta(
            episode(
                "e1",
                "2026-11-17T20:00:00Z",
                "Bölüm 1",
                "Dizi X",
                1,
                1,
                1500,
            ),
            json!({"show_tmdb_id": 1396, "tmdb_id": 62085}),
        ))),
        rec(e(with_meta(
            episode(
                "e2",
                "2026-11-18T20:00:00Z",
                "Bölüm 2",
                "Dizi X",
                1,
                2,
                1500,
            ),
            json!({"show_tmdb_id": 1396}),
        ))),
        rec(e(episode(
            "e3",
            "2026-11-18T21:00:00Z",
            "Bölüm 1",
            "Dizi Y",
            1,
            1,
            1500,
        ))),
        // hidden by title: its id must not appear anywhere
        secret(
            e(with_meta(
                movie("h1", "2026-11-20T10:00:00Z", "Gizli Film", 100),
                json!({"tmdb_id": 31337}),
            )),
            &["title:Gizli Film"],
        ),
        // a nonsense id is ignored
        rec(e(with_meta(
            movie("m6", "2026-11-20T11:00:00Z", "Film D", 100),
            json!({"tmdb_id": -5}),
        ))),
    ];
    let s = store();
    load(&s, &all.iter().collect::<Vec<_>>());
    let cfg = Cfg {
        name: "tmdb",
        types: event_type_names(),
        usage: vec!["app", "domain"],
        names: true,
        rules: vec![("title", "Gizli Film")],
        public: false,
    };
    let view = make_view(&s, &cfg, true);
    (s, view)
}

fn row<'a>(rows: &'a Value, name: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no row {name}"))
}

#[test]
fn watch_rows_carry_the_tmdb_id_when_known_and_never_a_hidden_one() {
    let (s, view) = tmdb_world();
    let week = run(&s, &view, &by_period(Section::Watch, "2026-W47", 20));
    let r = &week["rankings"];
    // grouping stays by title: the id-less watch joins the row that has an id
    assert_eq!(row(&r["movies"], "Film A")["count"], 2);
    assert_eq!(row(&r["movies"], "Film A")["tmdb_id"], 603);
    assert!(row(&r["movies"], "Film B").get("tmdb_id").is_none());
    assert_eq!(row(&r["movies"], "Film B")["count"], 1);
    assert_eq!(row(&r["movies"], "Film C")["tmdb_id"], 700);
    assert!(row(&r["movies"], "Film D").get("tmdb_id").is_none());
    assert_eq!(row(&r["shows"], "Dizi X")["tmdb_id"], 1396);
    assert_eq!(row(&r["shows"], "Dizi X")["count"], 2);
    assert!(row(&r["shows"], "Dizi Y").get("tmdb_id").is_none());
    // episodes, other kinds and `id` never take it
    for ep in r["episodes"].as_array().unwrap() {
        assert!(ep.get("tmdb_id").is_none() && ep.get("id").is_none());
    }
    for movie in r["movies"].as_array().unwrap() {
        assert!(movie.get("id").is_none());
    }
    // hidden title: neither the row nor its id
    assert!(!week.to_string().contains("31337"));
    assert!(!week.to_string().contains("Gizli Film"));
    // top and the overview report the same ids
    let top = run(&s, &view, &top("movies", Period::all(&Zone::utc()), 20));
    assert_eq!(row(&top["items"], "Film A")["tmdb_id"], 603);
    let all = run(&s, &view, &by_period(Section::Summary, "2026-W47", 20));
    assert_eq!(row(&all["rankings"]["shows"], "Dizi X")["tmdb_id"], 1396);
}

#[test]
fn a_running_week_compares_with_the_same_length_head_of_the_previous_one() {
    let (s, view, _) = visible_world();
    let period = Period::parse("2026-W47", &Zone::utc()).unwrap();
    let now = Utc::parse("2026-11-18T09:00:00Z").unwrap();
    let query = StatsQuery::for_period(Section::Summary, period, true, 10, None, now);
    let got = run(&s, &view, &query);
    let comparison = &got["comparison"];
    assert_eq!(comparison["partial"], json!(true));
    assert_eq!(comparison["period"]["start"], json!("2026-11-09T00:00:00Z"));
    assert_eq!(comparison["period"]["end"], json!("2026-11-12T00:00:00Z"));
    assert_eq!(comparison["period"]["key"], json!("2026-W46"));
}
