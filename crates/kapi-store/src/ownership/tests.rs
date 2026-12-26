use super::*;

#[test]
fn capability_registry_matches_exported_lists_and_denies_unknown_sources() {
    let cap_sources: Vec<&str> = SOURCE_CAPABILITIES.iter().map(|c| c.source).collect();
    assert_eq!(cap_sources, SOURCES);
    let cap_transferable: Vec<&str> = SOURCE_CAPABILITIES
        .iter()
        .filter(|c| c.transferable)
        .map(|c| c.source)
        .collect();
    assert_eq!(cap_transferable, TRANSFERABLE);
    let cap_local_only: Vec<&str> = SOURCE_CAPABILITIES
        .iter()
        .filter(|c| !c.server_eligible)
        .map(|c| c.source)
        .collect();
    assert_eq!(cap_local_only, LOCAL_ONLY_SOURCES);

    // Super Productivity is transferable yet NOT server-eligible.
    assert!(is_transferable("superproductivity"));
    assert!(!server_may_own("superproductivity"));

    // Unknown sources default to NOT server-eligible and NOT transferable.
    assert!(!server_may_own("unknown_source"));
    assert!(!is_transferable("unknown_source"));
}

#[test]
fn a_server_owns_cloud_sources_but_no_local_ones() {
    for source in LOCAL_ONLY_SOURCES {
        assert!(!server_may_own(source), "{source}");
    }
    assert!(!server_may_own("heroic"));
    assert!(!server_may_own("lutris"));
    assert!(!TRANSFERABLE.contains(&"heroic"));
    assert!(!TRANSFERABLE.contains(&"lutris"));
    assert!(server_may_own("lastfm"));
}

#[test]
fn retroachievements_handoff_preserves_unsynced_achievements() {
    let kdf = crate::KdfParams {
        opslimit: 1,
        memlimit: 8192,
    };
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let (vault_a, _) = crate::Vault::create(dir_a.path(), "synthetic-pass-a", kdf).unwrap();
    let (vault_b, _) = crate::Vault::create(dir_b.path(), "synthetic-pass-b", kdf).unwrap();
    let db_a = Database::open_with(vault_a, dir_a.path().join("kapi.db"), &|| {
        Ok("11111111-1111-4111-8111-111111111111".into())
    })
    .unwrap();
    let db_b = Database::open_with(vault_b, dir_b.path().join("kapi.db"), &|| {
        Ok("22222222-2222-4222-8222-222222222222".into())
    })
    .unwrap();
    let peer_b = device_id(&db_b).unwrap();

    db_a.transaction(|c| {
        c.put_setting_json(
            "source:retroachievements",
            &json!({"enabled": true, "username": "Retro_Hero"}),
        )?;
        c.put_setting_json(
            "source:retroachievements:game:0000000042",
            &json!({
                "game_id": 42,
                "last_played": "2026-11-15T12:00:00Z",
                "num_achieved": 10,
                "achievements_synced": 3,
                "title": "Chrono Trigger",
                "console": "SNES",
            }),
        )?;
        // Legacy entry without achievements_synced falls back to num_achieved.
        c.put_setting_json(
            "source:retroachievements:game:0000000099",
            &json!({
                "game_id": 99,
                "last_played": "2026-11-14T10:00:00Z",
                "num_achieved": 7,
                "title": "EarthBound",
                "console": "SNES",
            }),
        )
    })
    .unwrap();

    let record = release(&db_a, "retroachievements", &peer_b).unwrap();
    let games = record["cursor"]["games"].as_array().unwrap();
    assert_eq!(games.len(), 2);
    assert_eq!(games[0]["game_id"], 42);
    assert_eq!(games[0]["num_achieved"], 3);
    assert_eq!(games[1]["game_id"], 99);
    assert_eq!(games[1]["num_achieved"], 7);

    claim(&db_b, "retroachievements", &record).unwrap();
    let restored_42 = db_b
        .read(|c| c.setting_json("source:retroachievements:game:0000000042"))
        .unwrap()
        .unwrap();
    assert_eq!(restored_42["achievements_synced"], 3);
    let restored_99 = db_b
        .read(|c| c.setting_json("source:retroachievements:game:0000000099"))
        .unwrap()
        .unwrap();
    assert_eq!(restored_99["achievements_synced"], 7);
}
