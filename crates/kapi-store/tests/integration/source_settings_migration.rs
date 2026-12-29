//! Migration 19 turns the stored one-shot `backfill_days_on_first_enable` into
//! `backfill_on_first_enable` / `backfill_days`. Synthetic temporary vault only.
use crate::common;
use common::create;
use kapi_store::Database;
use serde_json::{json, Value};
use std::sync::Arc;

const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

fn stored(db: &Database, key: &str) -> Option<Value> {
    db.read(|c| c.setting_json(key)).unwrap()
}

#[test]
fn old_backfill_key_is_converted_and_everything_else_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = create(&dir.path().join("data"));
    let path = vault.data_dir().join("kapi.db");
    let db = Database::open_with(vault.clone(), path.clone(), &|| Ok(DEVICE.to_owned())).unwrap();
    let rows = [
        (
            "source:lastfm",
            json!({"enabled": true, "username": "u", "backfill_days_on_first_enable": 7}),
        ),
        (
            "source:listenbrainz",
            json!({"enabled": false, "backfill_days_on_first_enable": 0}),
        ),
        (
            "source:trakt",
            json!({"poll_seconds": 60, "backfill_days_on_first_enable": 3650}),
        ),
        (
            "source:maloja",
            json!({"base_url": "http://x", "backfill_days_on_first_enable": null}),
        ),
        (
            "source:activitywatch",
            json!({"enabled": true, "backfill_days_on_first_enable": 120}),
        ),
        (
            "source:koito",
            json!({"enabled": false, "poll_seconds": 30}),
        ),
        (
            "source:lastfm:state",
            json!({"backfill_days_on_first_enable": 5}),
        ),
        ("source:steam", json!({"enabled": true})),
    ];
    db.transaction(|c| {
        for (key, value) in &rows {
            c.put_setting_json(key, value)?;
        }
        Ok(())
    })
    .unwrap();
    // Rewinding to 18 re-runs migration 24, which adds columns: take them off first.
    for sql in [
        "DROP INDEX sync_devices_kx_pq_pk",
        "ALTER TABLE sync_devices DROP COLUMN kx_pq_pk",
        "ALTER TABLE sync_pair_owner DROP COLUMN kx_pq_pk",
        "ALTER TABLE media_cache DROP COLUMN event_at",
        "DROP INDEX IF EXISTS events_media_item_time",
        "ALTER TABLE events DROP COLUMN media_item_id",
        "DROP TABLE webhooks",
    ] {
        db.execute(sql, []).unwrap();
    }
    db.execute("UPDATE schema_version SET version = 18", [])
        .unwrap();
    db.close();
    let db = Arc::new(Database::open(vault.clone(), path).unwrap());
    assert_eq!(db.schema_version().unwrap(), Some(34));

    assert_eq!(
        stored(&db, "source:lastfm").unwrap(),
        json!({"enabled": true, "username": "u", "backfill_on_first_enable": "days", "backfill_days": 7})
    );
    assert_eq!(
        stored(&db, "source:listenbrainz").unwrap(),
        json!({"enabled": false})
    );
    assert_eq!(
        stored(&db, "source:trakt").unwrap(),
        json!({"poll_seconds": 60, "backfill_on_first_enable": "days", "backfill_days": 3650})
    );
    assert_eq!(
        stored(&db, "source:maloja").unwrap(),
        json!({"base_url": "http://x"})
    );
    assert_eq!(
        stored(&db, "source:activitywatch").unwrap(),
        json!({"enabled": true, "backfill_on_first_enable": "days", "backfill_days": 90}),
        "clamped to ActivityWatch's bound"
    );
    // untouched: no old key, bookkeeping records, other sources
    assert_eq!(stored(&db, "source:koito").unwrap(), rows[5].1);
    assert_eq!(stored(&db, "source:lastfm:state").unwrap(), rows[6].1);
    assert_eq!(stored(&db, "source:steam").unwrap(), rows[7].1);

    // running it again changes nothing
    // Rewinding to 18 re-runs migration 24, which adds columns: take them off first.
    for sql in [
        "DROP INDEX sync_devices_kx_pq_pk",
        "ALTER TABLE sync_devices DROP COLUMN kx_pq_pk",
        "ALTER TABLE sync_pair_owner DROP COLUMN kx_pq_pk",
        "ALTER TABLE media_cache DROP COLUMN event_at",
        "DROP INDEX IF EXISTS events_media_item_time",
        "ALTER TABLE events DROP COLUMN media_item_id",
        "DROP TABLE webhooks",
    ] {
        db.execute(sql, []).unwrap();
    }
    db.execute("UPDATE schema_version SET version = 18", [])
        .unwrap();
    let before = stored(&db, "source:lastfm");
    db.migrate(&|| Ok(DEVICE.to_owned())).unwrap();
    assert_eq!(stored(&db, "source:lastfm"), before);
}
