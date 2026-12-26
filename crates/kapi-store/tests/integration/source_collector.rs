//! `ownership::describe` names the collecting device only inside a sync group. Synthetic vault.
use crate::common;
use common::create;
use kapi_model::Utc;
use kapi_store::sync_outbox as outbox;
use kapi_store::{ownership, Database};
use serde_json::json;

const SELF_ID: &str = "00000000-0000-4000-8000-0000000000a1";
const PEER: &str = "00000000-0000-4000-8000-0000000000b2";

#[test]
fn collector_appears_only_with_sync_on_and_names_the_other_device() {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = create(&dir.path().join("data"));
    let db = Database::open_with(vault.clone(), vault.data_dir().join("kapi.db"), &|| {
        Ok(SELF_ID.to_owned())
    })
    .unwrap();
    // Sync off: the answer keeps its old four keys.
    let off = ownership::describe(&db, "lastfm").unwrap();
    assert!(off.get("collector").is_none());
    assert_eq!(off["local"], true);

    db.execute(
        "INSERT OR IGNORE INTO devices (id, name) VALUES (?, 'Dizüstü')",
        [PEER],
    )
    .unwrap();
    db.execute("UPDATE devices SET name = 'Dizüstü' WHERE id = ?", [PEER])
        .unwrap();
    db.transaction(|c| outbox::init_group(c, "g", "fp", Utc::now()))
        .unwrap();

    // Collected here: collector is this device.
    let own = ownership::describe(&db, "lastfm").unwrap();
    assert_eq!(own["collector"]["device_id"], SELF_ID);
    assert_eq!(own["collector"]["is_self"], true);

    // The chain gave the source to the peer: not local, collector names it.
    db.execute(
        "UPDATE source_owners SET owner = ? WHERE source = 'lastfm'",
        [PEER],
    )
    .unwrap();
    let other = ownership::describe(&db, "lastfm").unwrap();
    assert_eq!(other["local"], false);
    assert_eq!(other["owner_label"], "Dizüstü cihazında");
    assert_eq!(
        other["collector"],
        json!({"device_id": PEER, "name": "Dizüstü", "is_self": false})
    );
    // ActivityWatch is per device: never a collector; handoff in flight: none either.
    assert!(ownership::describe(&db, "activitywatch")
        .unwrap()
        .get("collector")
        .is_none());
    db.execute(
        "UPDATE source_owners SET owner = NULL WHERE source = 'lastfm'",
        [],
    )
    .unwrap();
    assert!(ownership::describe(&db, "lastfm")
        .unwrap()
        .get("collector")
        .is_none());
}
