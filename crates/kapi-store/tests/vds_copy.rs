//! K37: deleting the downloaded full copy. Synthetic temporary vaults and hand-written rows
//! only; the real importer round trip is covered in `kapi-sync-io/tests/copy.rs`.
mod common;
use common::golden::storage;
use kapi_store::vds_copy::{delete_copy, Refusal, Removed};
use kapi_store::vds_read_mode::{self, ReadMode};
use kapi_store::{sync_state, Database};

const ME: &str = "00000000-0000-4000-8000-000000000001";
const VDS: &str = "00000000-0000-4000-8000-0000000000aa";
const PEER: &str = "00000000-0000-4000-8000-0000000000bb";
const SRC: &str = "33333333-3333-4333-8333-333333333333";
const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000001";

fn count(db: &Database, sql: &str) -> i64 {
    db.query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
        .unwrap()
}

fn event(db: &Database, id: &str, device: &str, dedup: &str) {
    db.execute(
        "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, title, \
         started_at, duration_s, ended_at, meta_json, created_at, updated_at) \
         VALUES (?1, 'span', 'listen', 'lastfm', ?2, ?3, ?3, 'Parça', \
         '2026-11-18T09:00:00Z', 30, '2026-11-18T09:00:30Z', '{}', '2026-11-18T09:00:00Z', \
         '2026-11-18T09:00:00Z')",
        [id, device, dedup],
    )
    .unwrap();
}

fn version(db: &Database, entity: &str, key: &str, writer: &str) {
    db.execute(
        "INSERT INTO sync_entity_versions (source_id, entity, key, owner_generation, writer, seq) \
         VALUES (?1, ?2, ?3, 1, ?4, 1)",
        [SRC, entity, key, writer],
    )
    .unwrap();
}

/// Importer state of one author as the importer leaves it after applying packet 1..=3.
fn importer_state(db: &Database, author: &str) {
    db.execute(
        "INSERT INTO sync_peer_state (author, applied_seq, last_packet_hash, updated_at) \
         VALUES (?1, 3, ?2, '2026-11-18T09:00:00Z')",
        [author, HASH],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sync_packet_ledger (author, first_seq, last_seq, hash, result, applied_at) \
         VALUES (?1, 1, 3, ?2, 'applied', '2026-11-18T09:00:00Z')",
        [author, &format!("{author}{HASH}")[..64]],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sync_operations (author, seq, op_id, payload_hash, result) \
         VALUES (?1, 1, ?2, ?3, 'applied')",
        [author, &format!("op-{author}"), HASH],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sync_tombstones (source_id, entity, key, author, seq, owner_generation, \
         created_at) VALUES (?1, 'event', ?2, ?3, 1, 1, '2026-11-18T09:00:00Z')",
        [SRC, &format!("dead-{author}"), author],
    )
    .unwrap();
}

fn seeded() -> (common::golden::Storage, ()) {
    let st = storage(ME);
    let db = st.db.clone();
    // this device's own data (never removed)
    event(&db, "own-1", ME, "lastfm:own-1");
    version(&db, "event", "lastfm:own-1", ME);
    db.execute(
        "INSERT INTO usage_hours (hour, kind, name_key, name, device_id, seconds, updated_at) \
         VALUES ('2026-11-18T09:00:00Z', 'app', 'editor', 'Editor', ?1, 60, 1)",
        [ME],
    )
    .unwrap();
    // the VDS author: its own event, a usage hour, a snapshot, and importer state
    event(&db, "vds-1", VDS, "lastfm:vds-1");
    version(&db, "event", "lastfm:vds-1", VDS);
    db.execute(
        "INSERT INTO usage_hours (hour, kind, name_key, name, device_id, seconds, updated_at) \
         VALUES ('2026-11-18T10:00:00Z', 'app', 'editor', 'Editor', ?1, 60, 1)",
        [VDS],
    )
    .unwrap();
    db.execute(
        "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation, \
         device_id) VALUES ('hardcover', 'book', 'k1', '{}', 'g', ?1)",
        [VDS],
    )
    .unwrap();
    importer_state(&db, VDS);
    // a relayed member device: an event of its own and a history event of a third device it
    // sent (no device_id match, found through the version writer)
    event(&db, "peer-1", PEER, "lastfm:peer-1");
    version(&db, "event", "lastfm:peer-1", PEER);
    event(
        &db,
        "third-1",
        "00000000-0000-4000-8000-0000000000cc",
        "lastfm:third-1",
    );
    version(&db, "event", "lastfm:third-1", PEER);
    db.execute(
        "INSERT INTO sync_event_aliases (alias_id, source_id, dedup_key, canonical_id) \
         VALUES ('alias-1', ?1, 'lastfm:peer-1', 'peer-1')",
        [SRC],
    )
    .unwrap();
    importer_state(&db, PEER);
    // a pre-join history event of this device's old identity: unattributed, must stay
    event(
        &db,
        "old-own",
        "00000000-0000-4000-8000-0000000000dd",
        "lastfm:old-own",
    );
    (st, ())
}

fn set_mode(db: &Database, mode: ReadMode) {
    db.transaction(|c| vds_read_mode::set(c, mode)).unwrap();
}

#[test]
fn only_what_the_copy_brought_is_removed_and_the_importer_is_rewound() {
    let (st, ()) = seeded();
    let db = &st.db;
    let removed = delete_copy(db).unwrap().unwrap();
    assert_eq!(
        removed,
        Removed {
            events: 3,
            usage_hours: 1,
            snapshots: 1,
            authors: 2
        }
    );
    // own rows and the unattributed one stay
    assert_eq!(count(db, "events"), 2);
    assert_eq!(count(db, "events WHERE id IN ('own-1', 'old-own')"), 2);
    assert_eq!(count(db, "usage_hours"), 1);
    assert_eq!(
        count(
            db,
            "sync_entity_versions WHERE writer = '00000000-0000-4000-8000-000000000001'"
        ),
        1
    );
    // importer state of both authors is gone (a fresh start), derived rows too
    for table in [
        "sync_peer_state",
        "sync_packet_ledger",
        "sync_operations",
        "sync_tombstones",
        "sync_event_aliases",
        "source_snapshots",
    ] {
        assert_eq!(count(db, table), 0, "{table}");
    }
    assert_eq!(count(db, "sync_entity_versions"), 1);
    // the permanent-ledger triggers are back
    assert_eq!(
        count(
            db,
            "sqlite_master WHERE type = 'trigger' AND tbl_name = 'sync_packet_ledger'"
        ),
        3
    );
    importer_state(db, VDS);
    assert!(db.execute("DELETE FROM sync_packet_ledger", []).is_err());
}

#[test]
fn a_second_call_removes_nothing() {
    let (st, ()) = seeded();
    delete_copy(&st.db).unwrap().unwrap();
    let again = delete_copy(&st.db).unwrap().unwrap();
    assert_eq!(again, Removed::default());
    assert_eq!(count(&st.db, "events"), 2);
}

#[test]
fn it_is_refused_while_the_copy_is_active_and_with_a_sync_folder() {
    let (st, ()) = seeded();
    let db = &st.db;
    set_mode(db, ReadMode::Full);
    assert_eq!(delete_copy(db).unwrap(), Err(Refusal::Active));
    assert_eq!(count(db, "events"), 5, "nothing was touched");
    set_mode(db, ReadMode::Cache);
    db.transaction(|c| sync_state::set_folder(c, "/nonexistent/synthetic"))
        .unwrap();
    assert_eq!(delete_copy(db).unwrap(), Err(Refusal::Folder));
    assert_eq!(count(db, "events"), 5);
    assert_eq!(count(db, "sync_peer_state"), 2);
}

#[test]
fn a_failure_rolls_everything_back() {
    let (st, ()) = seeded();
    let db = &st.db;
    // a trigger that makes the last delete (the peer state) fail
    db.execute(
        "CREATE TRIGGER boom BEFORE DELETE ON sync_peer_state BEGIN SELECT RAISE(ABORT, 'x'); END",
        [],
    )
    .unwrap();
    assert!(delete_copy(db).is_err());
    assert_eq!(count(db, "events"), 5);
    assert_eq!(count(db, "sync_packet_ledger"), 2);
    assert_eq!(count(db, "usage_hours"), 2);
    assert_eq!(
        count(
            db,
            "sqlite_master WHERE type = 'trigger' AND tbl_name = 'sync_packet_ledger'"
        ),
        3,
        "ledger triggers survive a rolled back run"
    );
}

#[test]
fn the_vds_itself_never_deletes() {
    let (st, ()) = seeded();
    let db = &st.db;
    db.execute(
        "INSERT INTO sync_devices (device_id, sign_pk, kx_pk, role, status, admitted_revision) \
         VALUES (?1, randomblob(32), randomblob(32), 'server', 'active', 1)",
        [ME],
    )
    .unwrap();
    assert_eq!(delete_copy(db).unwrap(), Err(Refusal::Server));
    assert_eq!(count(db, "events"), 5);
}

#[test]
fn vds_cache_clears_on_push_target_and_read_mode_transitions() {
    use kapi_store::sync::{state, vds};

    let st = storage(ME);
    let db = &st.db;
    let seed_cache = |db: &Database| {
        db.transaction(|c| vds::cache::put(c, "/v1/timeline", "2026-11-18T09:00:00Z", b"{}", 1))
            .unwrap();
        assert_eq!(db.read(vds::cache::count).unwrap(), 1);
    };

    // Changing or clearing the VDS push target drops kept answers inside the store.
    seed_cache(db);
    db.transaction(|c| {
        state::set_push_target(
            c,
            &state::PushTarget {
                url: "https://kapi.example.test".into(),
                server_device_id: VDS.into(),
            },
        )
    })
    .unwrap();
    assert_eq!(db.read(vds::cache::count).unwrap(), 0);

    seed_cache(db);
    db.transaction(state::clear_push_target).unwrap();
    assert_eq!(db.read(vds::cache::count).unwrap(), 0);

    // Repeating `cache` keeps answers; switching `cache -> full` and `full -> cache` clears them.
    seed_cache(db);
    set_mode(db, ReadMode::Cache);
    assert_eq!(db.read(vds::cache::count).unwrap(), 1);

    set_mode(db, ReadMode::Full);
    assert_eq!(db.read(vds::cache::count).unwrap(), 0);

    seed_cache(db);
    set_mode(db, ReadMode::Cache);
    assert_eq!(db.read(vds::cache::count).unwrap(), 0);
}
