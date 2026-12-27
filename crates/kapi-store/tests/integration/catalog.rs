//! Persistent media catalog integration tests: eventless upserts, cross-source identifier
//! merging, Show→Season→Episode hierarchy, indexed history pagination (`events_media_item_time`),
//! `run_maintenance()`, and a 5,000-event speed/index check. Synthetic temporary vault only.
use crate::common;
use common::create;
use kapi_model::{Event, Utc};
use kapi_store::catalog::{Catalog, MediaIdentifier, MediaItemInput, MediaKind, RelationKind};
use kapi_store::ingest::Ingest;
use kapi_store::views::ViewStore;
use kapi_store::Database;
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;

const DEVICE: &str = "00000000-0000-4000-8000-000000000099";

fn open_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = create(&dir.path().join("data"));
    let path = vault.data_dir().join("kapi.db");
    let db = Arc::new(
        Database::open_with(vault, path, &|| Ok(DEVICE.to_owned())).expect("open migrated db"),
    );
    (dir, db)
}

fn make_watch_event(
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    started_at: &str,
    duration_s: i64,
    meta: serde_json::Value,
) -> Event {
    let mut obj = json!({
        "id": id,
        "kind": "span",
        "type": "watch",
        "source": "trakt",
        "device_id": DEVICE,
        "dedup_key": format!("trakt:{id}"),
        "title": title,
        "started_at": started_at,
        "duration_s": duration_s,
        "meta": meta,
    });
    if let Some(sub) = subtitle {
        obj["subtitle"] = json!(sub);
    }
    Event::from_value(&obj).expect("valid event")
}

#[test]
fn upsert_without_events_and_merge_cross_source_identifiers() {
    let (_dir, db) = open_db();
    let owner = ViewStore::new(&db).resolve("owner").unwrap();

    let (first_id, merged_id) = db
        .transaction(|c| {
            let mut input = MediaItemInput::new(MediaKind::Game, "Hollow Knight");
            input.release_year = Some(2017);
            input.meta = json!({"genres": ["Metroidvania"]});
            input.identifiers = vec![
                MediaIdentifier::new("steam", "367520"),
                MediaIdentifier::new("igdb", "14593"),
            ];
            let first = Catalog::upsert_item(c, &input, 1_700_000_000)?;

            let mut second_input = MediaItemInput::new(MediaKind::Game, "Hollow Knight: Voidheart");
            second_input.meta = json!({"rating": 95});
            second_input.identifiers = vec![
                MediaIdentifier::new("igdb", "14593"),
                MediaIdentifier::new("ra", "12345"),
            ];
            let second = Catalog::upsert_item(c, &second_input, 1_700_000_100)?;
            Ok((first.id, second.id))
        })
        .unwrap();

    assert_eq!(
        first_id, merged_id,
        "same (igdb, 14593) must merge into one persistent id"
    );

    let detail = db
        .read(|c| Catalog::get_detail(c, &first_id, &owner, None))
        .unwrap()
        .expect("detail exists");
    assert_eq!(detail["history_summary"]["count"], 0);
    assert_eq!(detail["metadata"]["rating"], 95);
    assert_eq!(detail["metadata"]["genres"], json!(["Metroidvania"]));
    let idents = detail["identifiers"].as_array().unwrap();
    assert_eq!(idents.len(), 3);
}

#[test]
fn show_season_episode_hierarchy_and_auto_link_on_ingest() {
    let (_dir, db) = open_db();
    let fixed_now = Utc::parse("2026-12-01T12:00:00Z").unwrap();
    let ingest = Ingest::with_clock(db.clone(), Arc::new(move || fixed_now));
    let owner = ViewStore::new(&db).resolve("owner").unwrap();

    let ep1 = make_watch_event(
        "ep-1",
        "Pilot",
        Some("Dark"),
        "2026-11-10T20:00:00Z",
        3000,
        json!({"type": "episode", "show": "Dark", "show_tmdb_id": 70523, "tmdb_id": 1001, "season": 1, "episode": 1}),
    );
    let ep2 = make_watch_event(
        "ep-2",
        "Lies",
        Some("Dark"),
        "2026-11-11T20:00:00Z",
        2700,
        json!({"type": "episode", "show": "Dark", "show_tmdb_id": 70523, "tmdb_id": 1002, "season": 1, "episode": 2}),
    );
    let res = ingest.submit_events(&[ep1, ep2]).unwrap();
    assert_eq!(res.inserted, 2);

    let show_id: String = db
        .read(|c| {
            c.one(
                "SELECT media_item_id FROM media_identifiers WHERE scheme = 'tmdb' AND value = 'show:70523'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .expect("show auto-linked");

    let detail = db
        .read(|c| Catalog::get_detail(c, &show_id, &owner, None))
        .unwrap()
        .unwrap();
    assert_eq!(detail["children_summary"]["season_count"], 1);
    assert_eq!(detail["children_summary"]["episode_count"], 2);

    let episodes = db
        .read(|c| Catalog::list_children(c, &show_id, Some(1), &owner, None))
        .unwrap()
        .unwrap();
    let list = episodes["items"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["title"], "Pilot");
    assert_eq!(list[0]["position"], 1);
    assert_eq!(list[0]["play_count"], 1);
    assert_eq!(list[1]["title"], "Lies");
    assert_eq!(list[1]["position"], 2);
    assert_eq!(list[1]["play_count"], 1);
}

#[test]
fn indexed_history_pagination_and_maintenance_on_5000_events() {
    let (_dir, db) = open_db();
    let owner = ViewStore::new(&db).resolve("owner").unwrap();

    let (target_id, other_id) = db
        .transaction(|c| {
            let t = Catalog::upsert_item(c, &MediaItemInput::new(MediaKind::Track, "Echoes"), 1_700_000_000)?;
            let o = Catalog::upsert_item(c, &MediaItemInput::new(MediaKind::Track, "Noise"), 1_700_000_000)?;
            let album = Catalog::upsert_item(c, &MediaItemInput::new(MediaKind::Album, "Meddle"), 1_700_000_000)?;
            let mut rel_in = MediaItemInput::new(MediaKind::Album, "Meddle");
            rel_in.relations = vec![kapi_store::catalog::MediaRelation {
                parent_id: album.id.clone(),
                child_id: t.id.clone(),
                rel: RelationKind::TrackOf,
                position: Some(6),
            }];
            let _ = Catalog::upsert_item(c, &rel_in, 1_700_000_000)?;

            for i in 0..5_000_i64 {
                let is_target = i % 10 == 0;
                let mid = if is_target { &t.id } else { &o.id };
                let secs = 1_700_000_000 + i;
                let ts = Utc::from_unix_seconds(secs).unwrap().timestamp();
                let id = format!("ev-{i:05}");
                c.execute(
                    "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, \
                     title, subtitle, started_at, duration_s, ended_at, meta_json, created_at, \
                     updated_at, media_item_id) VALUES (?, 'instant', 'listen', 'lastfm', ?, ?, 'ck', \
                     'Echoes', 'Pink Floyd', ?, NULL, NULL, '{}', ?, ?, ?)",
                    rusqlite::params![id, DEVICE, format!("lastfm:{id}"), ts, ts, ts, mid],
                )?;
            }
            Ok((t.id, o.id))
        })
        .unwrap();

    // Verify planner uses the partial covering index `events_media_item_time`.
    let plan: String = db
        .read(|c| {
            let rows: Vec<String> = c.all(
                "EXPLAIN QUERY PLAN SELECT id FROM events WHERE media_item_id = ? \
                 ORDER BY started_at DESC, id DESC LIMIT 25",
                [target_id.as_str()],
                |r| r.get::<_, String>(3),
            )?;
            Ok(rows.join(" | "))
        })
        .unwrap();
    assert!(
        plan.contains("events_media_item_time"),
        "expected events_media_item_time in query plan, got: {plan}"
    );

    // Measure indexed paginated read latency across 500 target events inside 5,000 total rows.
    let started = Instant::now();
    let page1 = db
        .read(|c| Catalog::list_history(c, &target_id, &owner, None, 20, None))
        .unwrap_or_else(|e| panic!("list_history failed: {e}"))
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(page1["items"].as_array().unwrap().len(), 20);
    let cursor = page1["next_cursor"].as_str().expect("next cursor present");
    let page2 = db
        .read(|c| Catalog::list_history(c, &target_id, &owner, None, 20, Some(cursor)))
        .unwrap()
        .unwrap();
    assert_eq!(page2["items"].as_array().unwrap().len(), 20);
    assert_ne!(page1["items"][0]["id"], page2["items"][0]["id"]);
    assert!(
        elapsed.as_millis() < 2000,
        "indexed page read took too long: {elapsed:?}"
    );

    // Ensure other_id count is exact (4,500).
    let other_detail = db
        .read(|c| Catalog::get_detail(c, &other_id, &owner, None))
        .unwrap()
        .unwrap();
    assert_eq!(other_detail["history_summary"]["count"], 4500);

    // Maintenance (`PRAGMA wal_checkpoint(PASSIVE)` + `PRAGMA optimize`) must succeed.
    db.run_maintenance().expect("run_maintenance succeeds");
}
