//! Reference ↔ Rust database interoperability (R2): the same schema, the same migration
//! outcome, and Rust can open and continue a file the reference wrote. The reference side is
//! frozen: its answers and the vaults it wrote live in `tests/fixtures/reference/`
//! (see `common/reference.rs`); nothing here starts the reference.
use crate::common;
use common::reference::{expected, fixture_copy};
use common::{PASSWORD, TEST_KDF};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::schema::MIGRATIONS;
use kapi_store::{device, Database, Vault};
use rusqlite::types::Value as Sql;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

fn sql_json(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(i) => i.into(),
        Sql::Real(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
        Sql::Text(t) => Value::String(t),
        Sql::Blob(b) => Value::String(hex::encode(b)),
    }
}

/// The reference's schema has migrations 1–11 only; migrations 12–15 (sync outbox, importer state and trust, Rust-native
/// and purely additive) is hidden from the twin comparison; migration 18's two `summary_groups` columns are stripped from the dumped SQL. So are the two `source_owners` rows
/// migration 16 seeds for the Rust-native sources Maloja and Koito.
const REFERENCE_VERSION: i64 = 11;
const RUST_NATIVE_OWNERS: [&str; 7] = [
    "maloja",
    "koito",
    "scrobble",
    "heroic",
    "lutris",
    "retroachievements",
    "game_scrobble",
];

/// Rust twin of the reference `dump_all` (without the migration-12 objects).
fn dump_all(db: &Database) -> Value {
    db.read(|c| {
        let schema: Vec<Vec<Value>> = c.all(
            "SELECT type, name, tbl_name, sql FROM sqlite_master \
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
            [],
            |r| (0..4).map(|i| r.get::<_, Sql>(i).map(sql_json)).collect(),
        )?;
        let schema: Vec<Vec<Value>> = schema
            .into_iter()
            .filter(|e| !e[2].as_str().unwrap().starts_with("sync_"))
            // migration 19's handover index has no reference twin (purely additive)
            .filter(|e| e[1] != "events_source_type_time")
            // migrations 20/21's track length cache has no reference twin (purely additive)
            .filter(|e| e[1] != "track_lengths" && e[2] != "track_lengths")
            // migration 23's one-click panel grants (K36) have no reference twin (purely additive)
            .filter(|e| e[1] != "panel_grants" && e[2] != "panel_grants")
            // migration 25's media-genre revision triggers (K52) have no reference twin
            .filter(|e| !e[1].as_str().unwrap().starts_with("summary_media_genres_"))
            // migration 28's reviews table and index have no reference twin (purely additive)
            .filter(|e| e[1] != "reviews" && e[2] != "reviews")
            // migration 32's persistent media catalog tables and index have no reference twin (purely additive)
            .filter(|e| {
                !matches!(
                    e[2].as_str().unwrap_or_default(),
                    "media_items" | "media_identifiers" | "media_relations"
                ) && e[1] != "events_media_item_time"
            })
            // migration 33/35's change feed and webhook tables have no reference twin (purely additive)
            .filter(|e| {
                !matches!(
                    e[2].as_str().unwrap_or_default(),
                    "change_log" | "webhooks" | "webhook_delivery_state"
                )
            })
            .map(|mut e| {
                // migration 18 appends two columns to the transient `summary_groups` (no reference twin)
                if e[0] == "table" && e[1] == "summary_groups" {
                    let sql = e[3].as_str().unwrap().replace(", image_at TEXT", "");
                    e[3] = Value::String(sql.replace(", image_event TEXT", ""));
                }
                // migration 26 appends `event_at` to `media_cache` (no reference twin)
                if e[0] == "table" && e[1] == "media_cache" {
                    let sql = e[3].as_str().unwrap();
                    e[3] = Value::String(sql.replace(", event_at REAL NOT NULL DEFAULT 0", ""));
                }
                // migration 32 appends `media_item_id` to `events` (no reference twin)
                if e[0] == "table" && e[1] == "events" {
                    let sql = e[3].as_str().unwrap();
                    e[3] = Value::String(sql.replace(", media_item_id TEXT", ""));
                }
                e
            })
            .collect();
        let mut tables = Map::new();
        for entry in &schema {
            if entry[0] != "table" {
                continue;
            }
            let name = entry[1].as_str().unwrap();
            let columns: Vec<String> =
                c.all(&format!("PRAGMA table_info({name})"), [], |r| r.get(1))?;
            // K38: the anti-rollback mark has no reference twin
            let filter = if name == "settings" {
                " WHERE key <> 'keyfile_generation'"
            } else {
                ""
            };
            let mut rows: Vec<Value> =
                c.all(&format!("SELECT * FROM {name}{filter}"), [], |row| {
                    let mut item = Map::new();
                    for (i, column) in columns.iter().enumerate() {
                        item.insert(column.clone(), sql_json(row.get::<_, Sql>(i)?));
                    }
                    if name == "schema_version" {
                        item.insert("version".into(), REFERENCE_VERSION.into());
                    }
                    if name == "events" {
                        item.remove("media_item_id");
                    }
                    Ok(Value::Object(item))
                })?;
            if name == "source_owners" {
                rows.retain(|row| {
                    !RUST_NATIVE_OWNERS.contains(&row["source"].as_str().unwrap_or_default())
                });
            }
            rows.sort_by_key(|row| row.to_string());
            tables.insert(name.to_owned(), Value::Array(rows));
        }
        Ok(json!({"schema": schema, "tables": tables}))
    })
    .unwrap()
}

/// Sort table rows so two dumps compare regardless of the producer's ordering.
fn normalized(mut dump: Value) -> Value {
    if let Some(tables) = dump.get_mut("tables").and_then(Value::as_object_mut) {
        for rows in tables.values_mut() {
            if let Some(rows) = rows.as_array_mut() {
                rows.sort_by_key(|row| row.to_string());
            }
        }
    }
    dump
}

fn open_existing(dir: &Path) -> (Arc<Vault>, Arc<Database>) {
    let vault = Vault::open(dir).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
        Ok(DEVICE.into())
    })
    .unwrap();
    (vault, Arc::new(db))
}

fn create_new(dir: &Path) -> (Arc<Vault>, Arc<Database>) {
    let (vault, _) = Vault::create(dir, PASSWORD, TEST_KDF).unwrap();
    let db = Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
        Ok(DEVICE.into())
    })
    .unwrap();
    (vault, Arc::new(db))
}

/// Rust twin of the reference `_apply_round` (same order, same result shape).
fn apply_rounds(db: &Arc<Database>, rounds: &[Value]) -> Vec<Value> {
    let clock = Arc::new(Mutex::new(Utc::parse("2026-11-15T12:30:00+00:00").unwrap()));
    let shared = clock.clone();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || *shared.lock().unwrap()));
    rounds
        .iter()
        .map(|spec| {
            let mut results = Map::new();
            *clock.lock().unwrap() = Utc::parse(spec["clock"].as_str().unwrap()).unwrap();
            if let Some(rules) = spec["never_store"].as_array() {
                let added: Vec<Value> = rules
                    .iter()
                    .map(|r| {
                        json!(ingest
                            .add_store_rule(r[0].as_str().unwrap(), r[1].as_str().unwrap())
                            .unwrap())
                    })
                    .collect();
                results.insert("never_store".into(), added.into());
            }
            if let Some(items) = spec["events"].as_array().filter(|i| !i.is_empty()) {
                let events: Vec<Event> = items
                    .iter()
                    .map(|e| Event::from_value(e).unwrap())
                    .collect();
                let r = ingest.submit_events(&events).unwrap();
                results.insert("events".into(), json!([r.inserted, r.updated, r.skipped]));
            }
            if let Some(items) = spec["usage"].as_array().filter(|i| !i.is_empty()) {
                let rows: Vec<UsageHour> = items
                    .iter()
                    .map(|e| UsageHour::from_value(e).unwrap())
                    .collect();
                let r = ingest.upsert_usage(&rows).unwrap();
                results.insert("usage".into(), json!([r.inserted, r.updated, r.skipped]));
            }
            if let Some(p) = spec.get("productivity") {
                let (tasks, days) = (
                    p["tasks"].as_array().unwrap(),
                    p["days"].as_array().unwrap(),
                );
                results.insert(
                    "productivity".into(),
                    json!(ingest.replace_productivity(tasks, days).unwrap()),
                );
            }
            if spec.get("pause").is_some() {
                ingest.pause(spec["pause"].as_i64()).unwrap();
            }
            if spec["resume"] == true {
                ingest.resume().unwrap();
            }
            if let Some(name) = spec["rename"].as_str() {
                results.insert("rename".into(), device::rename_device(db, name).unwrap());
            }
            Value::Object(results)
        })
        .collect()
}

fn event(index: u32, minutes: i64, extra: Value) -> Value {
    let mut base = json!({
        "id": format!("event-{index:06}"), "kind": "span", "type": "listen", "source": "lastfm",
        "device_id": DEVICE, "dedup_key": format!("lastfm:compat-{index}"), "title": "Bakır Rüzgâr",
        "subtitle": "Örnek Grup", "started_at": Utc::parse("2026-11-15T12:30:00Z").unwrap()
            .checked_add_seconds(minutes * 60).unwrap().json(),
        "duration_s": 30, "meta": {"artist": "Örnek Grup", "album": "Albüm", "ratio": 1.5},
    });
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}
fn usage(hour: &str, name: &str, seconds: i64) -> Value {
    json!({"hour": hour, "kind": "app", "name": name, "seconds": seconds, "device_id": DEVICE})
}

fn productivity() -> Value {
    let task = |id: &str,
                title: &str,
                parent: Option<(&str, &str)>,
                is_parent: bool,
                current: bool| {
        json!({"title": title, "task_id": id, "project_id": "proj", "project_title": "Proje",
            "parent_title": parent.map(|p| p.1), "parent_id": parent.map(|p| p.0),
            "is_parent": is_parent, "is_done": false, "is_current": current,
            "due_day": null, "time_estimate_ms": if is_parent { json!(5000) } else { json!(60000) }})
    };
    let day = |id: &str, title: &str, parent: Option<&str>, day: &str, zone: &str, hour: i64| {
        json!({"title": title, "task_id": id, "project_id": "proj", "project_title": "Proje",
            "parent_title": parent, "day": day, "spent_ms": 3_600_000, "timezone": zone,
            "day_start_hour": hour})
    };
    json!({
        "tasks": [task("p", "Üst görev", None, true, false),
            task("c", "Alt görev", Some(("p", "Üst görev")), false, false),
            task("t", "Tekil görev", None, false, true)],
        "days": [day("t", "Tekil görev", None, "2026-11-14", "UTC", 0),
            day("t", "Tekil görev", None, "2026-11-15", "Europe/Istanbul", 4),
            day("c", "Alt görev", Some("Üst görev"), "2026-11-13", "America/New_York", 5)],
    })
}

fn first_round() -> Value {
    json!({
        "productivity": productivity(),
        "clock": "2026-11-15T12:30:00+00:00",
        "rename": "Çalışma Bilgisayarı",
        "never_store": [["app", "Gizli Uygulama"]],
        "events": [event(1, 0, json!({})), event(2, 1, json!({"kind": "instant", "duration_s": null,
            "type": "rating", "dedup_key": "lastfm:compat-2", "meta": {}}))],
        "usage": [usage("2026-11-15T12:00:00Z", "Editör", 300)],
    })
}
fn later_rounds() -> Vec<Value> {
    vec![
        json!({
            "clock": "2026-11-15T12:40:00+00:00",
            "events": [event(1, 0, json!({})), // duplicate: skipped
                event(1, 0, json!({"duration_s": 90, "meta": {"artist": "Örnek Grup", "v": 2}})), // updated
                event(3, 5, json!({"title": "Yeni şarkı"})),
                event(9, 6, json!({"started_at": "2026-12-30T00:00:00Z"}))], // too far ahead
            "usage": [usage("2026-11-15T12:00:00Z", "EDİTÖR", 400), // same normalized key: update
                usage("2026-11-15T13:00:00Z", "Gizli Uygulama", 60)], // never-store rule
            "pause": 10,
        }),
        json!({
            "clock": "2026-11-15T13:10:00+00:00",
            "resume": true,
            "productivity": productivity(),
            "events": [event(5, 15, json!({"kind": "instant", "duration_s": null,
                "type": "rating", "dedup_key": "lastfm:compat-5", "meta": {}})), // inside the pause
                event(6, 40, json!({"title": "Sonraki"}))],
            "usage": [usage("2026-11-15T12:00:00Z", "Paused hour", 10), usage("2026-11-15T14:00:00Z", "Sonraki saat", 99)],
        }),
    ]
}

fn all_rounds() -> Vec<Value> {
    let mut rounds = vec![first_round()];
    rounds.extend(later_rounds());
    rounds
}

#[test]
fn migrations_are_verbatim_reference() {
    let reference = expected("migrations");
    let rust: Vec<Vec<&str>> = MIGRATIONS[..11]
        .iter()
        .map(|group| group.to_vec())
        .collect();
    assert_eq!(reference["migrations"], json!(rust));
    assert_eq!(MIGRATIONS.len(), common::LATEST_SCHEMA as usize);
}

#[test]
fn fresh_databases_have_identical_schema_and_seed_rows() {
    let root = tempfile::tempdir().unwrap();
    let (vault, db) = create_new(&root.path().join("rust"));
    let ours = dump_all(&db);
    assert_eq!(db.schema_version().unwrap(), Some(common::LATEST_SCHEMA));
    vault.lock();
    let theirs = expected("fresh");
    assert_eq!(
        normalized(ours),
        normalized(json!({"schema": theirs["schema"], "tables": theirs["tables"]}))
    );
}

#[test]
fn reference_v10_database_migrates_to_the_same_v11_in_rust() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("v10");
    // A schema-10 vault written by the reference, and the dump the reference's own migration produced.
    fixture_copy("v10", &source);
    assert_eq!(expected("v10_version")["version"], 10);
    let theirs = expected("v10_dump");
    assert_eq!(theirs["version"], 11);

    let (vault, db) = open_existing(&source);
    assert_eq!(db.schema_version().unwrap(), Some(common::LATEST_SCHEMA));
    let ours = dump_all(&db);
    vault.lock();
    assert_eq!(
        normalized(ours),
        normalized(json!({"schema": theirs["schema"], "tables": theirs["tables"]}))
    );
    // Spot-check the data migration itself: devices seeded from rows, owners seeded.
    let devices = &theirs["tables"]["devices"];
    assert!(devices
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["id"] == "dev-a"));
    assert_eq!(theirs["tables"]["source_snapshots"][0]["device_id"], DEVICE);
}

#[test]
fn rust_migration_is_idempotent_and_refuses_unknown_versions() {
    let root = tempfile::tempdir().unwrap();
    let (vault, db) = create_new(&root.path().join("data"));
    let before = dump_all(&db);
    db.migrate(&|| Ok("other".into())).unwrap();
    assert_eq!(normalized(before), normalized(dump_all(&db)));
    db.execute("UPDATE schema_version SET version = version + 1", [])
        .unwrap();
    let error = db.migrate(&|| Ok("x".into())).unwrap_err();
    assert_eq!(error.to_string(), "Desteklenmeyen şema sürümü");
    db.execute("DELETE FROM schema_version", []).unwrap();
    assert_eq!(
        db.migrate(&|| Ok("x".into())).unwrap_err().to_string(),
        "Geçersiz şema sürümü"
    );
    db.execute("DROP TABLE schema_version", []).unwrap();
    assert_eq!(
        db.migrate(&|| Ok("x".into())).unwrap_err().to_string(),
        "Sürümsüz veritabanı açılamaz"
    );
    vault.lock();
}

fn assert_same(ours: Vec<Value>, theirs: &Value, rust_dump: Value) {
    assert_eq!(json!(ours), theirs["results"]);
    assert_eq!(
        normalized(rust_dump),
        normalized(json!({"schema": theirs["schema"], "tables": theirs["tables"]}))
    );
}

#[test]
fn rust_continues_a_reference_written_database() {
    let root = tempfile::tempdir().unwrap();
    // The vault the reference wrote after round 1, and the reference's answers for rounds 2-3 on it.
    fixture_copy("round1", &root.path().join("rust"));
    let theirs = expected("later_rounds");
    let (vault, db) = open_existing(&root.path().join("rust"));
    let ours = apply_rounds(&db, &later_rounds());
    let rust_dump = dump_all(&db);
    vault.lock();
    assert_same(ours, &theirs, rust_dump);
}

#[test]
fn whole_history_is_identical_in_both_implementations() {
    let root = tempfile::tempdir().unwrap();
    let theirs = expected("whole_history");
    let (vault, db) = create_new(&root.path().join("rust"));
    let ours = apply_rounds(&db, &all_rounds());
    let rust_dump = dump_all(&db);
    vault.lock();
    assert_same(ours, &theirs, rust_dump);
    // Round 2 really exercised update/skip/pause paths (not a vacuous comparison).
    assert_eq!(theirs["results"][1]["events"], json!([1, 1, 2]));
    assert_eq!(theirs["results"][1]["usage"], json!([0, 1, 1]));
    assert_eq!(theirs["results"][2]["events"], json!([1, 0, 1]));
    // Productivity: stored in rounds 1 and 3; the pause pruned the overlapping day in between.
    assert_eq!(theirs["results"][0]["productivity"], json!(true));
    assert_eq!(theirs["results"][2]["productivity"], json!(true));
    let snapshots = theirs["tables"]["source_snapshots"].as_array().unwrap();
    let count = |kind: &str| snapshots.iter().filter(|r| r["kind"] == kind).count();
    assert_eq!((count("task"), count("workday")), (3, 2));
}

#[test]
fn day_bounds_match_reference_across_dst_gaps_and_folds() {
    let cases = [
        ("UTC", "2026-11-15", 0),
        ("Europe/Istanbul", "2026-11-15", 4),
        ("America/New_York", "2026-03-08", 2), // spring-forward gap at 02:00
        ("America/New_York", "2026-11-01", 1), // fall-back fold at 01:00
        ("America/New_York", "2026-03-07", 2), // ends inside the gap
        ("Europe/Berlin", "2026-03-29", 2),
        ("Europe/Berlin", "2026-10-25", 2),
        ("Asia/Kolkata", "2026-06-01", 23),
        ("Australia/Lord_Howe", "2026-10-04", 2),
        ("Pacific/Apia", "2026-12-30", 12),
    ];
    let theirs = expected("day_bounds");
    for (index, (zone, day, hour)) in cases.iter().enumerate() {
        let model = kapi_model::ProductivityDay::from_value(&json!({
            "title": "t", "task_id": "t", "project_id": null, "project_title": null,
            "parent_title": null, "day": day, "spent_ms": 1, "timezone": zone, "day_start_hour": hour}))
        .unwrap();
        let (start, end) = model.bounds().unwrap();
        assert_eq!(
            json!([start.timestamp(), end.timestamp()]),
            theirs["bounds"][index],
            "{zone} {day} {hour}"
        );
    }
}

/// K52 (migration 25): only a media cache write that touches a genre list moves the summary
/// revision, so the media job's other writes do not flush the cached statistics.
#[test]
fn only_genre_writes_to_the_media_cache_move_the_summary_revision() {
    let root = tempfile::tempdir().unwrap();
    let (vault, db) = create_new(&root.path().join("data"));
    let revision = || -> i64 {
        db.read(|c| c.one("SELECT revision FROM summary_revision", [], |r| r.get(0)))
            .unwrap()
            .unwrap()
    };
    let put = |key: &str, metadata: Value| {
        kapi_store::media::put(&db, key, &metadata, None, 0.0, kapi_model::Utc::MIN).unwrap();
    };
    let start = revision();
    put("a", json!({"status": "ready", "genres": []}));
    put("b", json!({"status": "not_found"}));
    assert_eq!(revision(), start);
    put("c", json!({"status": "ready", "genres": ["Drama"]}));
    assert_eq!(revision(), start + 1);
    put(
        "c",
        json!({"status": "ready", "genres": ["Drama"], "poster_path": "/p.jpg"}),
    );
    assert_eq!(revision(), start + 1);
    put(
        "c",
        json!({"status": "ready", "genres": ["Drama", "Komedi"]}),
    );
    assert_eq!(revision(), start + 2);
    db.execute("DELETE FROM media_cache WHERE content_id = 'c'", [])
        .unwrap();
    assert_eq!(revision(), start + 3);
    vault.lock();
}

#[test]
fn webhook_local_permission_is_persisted_per_registration() {
    use kapi_store::webhooks::{create_webhook, list_webhooks};
    let root = tempfile::tempdir().unwrap();
    let (_vault, db) = create_new(&root.path().join("rust"));
    for local in [false, true] {
        create_webhook(
            &db,
            if local { "local" } else { "remote" },
            "https://example.com/hook",
            &["event.created".into()],
            local,
            false,
        )
        .unwrap();
    }
    let hooks = list_webhooks(&db).unwrap();
    assert_eq!(hooks.len(), 2);
    for hook in hooks {
        assert_eq!(hook.allow_local, hook.name == "local");
    }
}

#[test]
fn migration_34_denies_local_delivery_for_old_registrations() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    for sql in MIGRATIONS[32] {
        db.execute_batch(sql).unwrap();
    }
    db.execute(
        "INSERT INTO webhooks VALUES ('old','test','http://localhost/','[]','fixture',1,1,1)",
        [],
    )
    .unwrap();
    for sql in MIGRATIONS[33] {
        db.execute_batch(sql).unwrap();
    }
    let permitted: bool = db
        .query_row("SELECT allow_local FROM webhooks", [], |row| row.get(0))
        .unwrap();
    assert!(!permitted);
}
