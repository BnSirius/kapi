//! P.5: the export allow list covers the whole schema. A table or column that
//! `kapi_store::export::POLICY` does not classify fails here, so a new migration cannot leak
//! data into an export by accident (an unlisted column is never selected, but the test makes
//! the omission a conscious decision). Synthetic vault only.
use crate::common;
use common::create;
use kapi_store::export::{Excluded, POLICY};
use kapi_store::Database;
use std::collections::{BTreeMap, BTreeSet};

fn schema(db: &Database) -> BTreeMap<String, BTreeSet<String>> {
    db.read(|c| {
        let tables = c.all(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get::<_, String>(0),
        )?;
        let mut out = BTreeMap::new();
        for table in tables {
            let columns = c.all(&format!("PRAGMA table_info({table})"), [], |r| {
                r.get::<_, String>(1)
            })?;
            out.insert(table, columns.into_iter().collect());
        }
        Ok(out)
    })
    .unwrap()
}

#[test]
fn every_table_and_column_of_the_schema_is_classified() {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = create(&directory.path().join("data"));
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    let schema = schema(&db);
    let mut problems = Vec::new();
    for (table, columns) in &schema {
        let Some(policy) = POLICY.iter().find(|p| p.table == table) else {
            problems.push(format!(
                "table `{table}` is not in export::POLICY (decide: exported columns or excluded)"
            ));
            continue;
        };
        let exported: BTreeSet<String> = policy.exported.iter().map(|c| (*c).to_owned()).collect();
        let excluded: BTreeSet<String> = match &policy.excluded {
            Excluded::Table(_) => columns.difference(&exported).cloned().collect(),
            Excluded::Columns(list) => list.iter().map(|(c, _)| (*c).to_owned()).collect(),
        };
        if matches!(policy.excluded, Excluded::Table(_)) && !exported.is_empty() {
            problems.push(format!("`{table}`: Excluded::Table with exported columns"));
        }
        for column in columns {
            let listed = exported.contains(column) as u8 + excluded.contains(column) as u8;
            if listed != 1 {
                problems.push(format!(
                    "column `{table}.{column}` must be in exactly one of exported/excluded (found {listed})"
                ));
            }
        }
        for column in exported.iter().chain(&excluded) {
            if !columns.contains(column) {
                problems.push(format!(
                    "policy names `{table}.{column}`, which does not exist"
                ));
            }
        }
    }
    for policy in POLICY {
        if !schema.contains_key(policy.table) {
            problems.push(format!(
                "policy table `{}` is not in the schema",
                policy.table
            ));
        }
    }
    assert!(problems.is_empty(), "export policy drift:\n{problems:#?}");
}

#[test]
fn secret_bearing_columns_are_never_exported() {
    let forbidden = [
        ("secrets", "ciphertext"),
        ("tokens", "hash"),
        ("media_cache", "image"),
        ("sync_keys", "ciphertext"),
        ("sync_owner", "ciphertext"),
        ("sync_devices", "sign_pk"),
        ("sync_devices", "kx_pk"),
        ("sync_outbox", "payload"),
        ("sync_packets", "packet"),
    ];
    for (table, column) in forbidden {
        let policy = POLICY.iter().find(|p| p.table == table).unwrap();
        assert!(
            !policy.exported.contains(&column),
            "{table}.{column} must never be exported"
        );
    }
    for table in [
        "secrets",
        "sync_keys",
        "sync_owner",
        "sync_trust_anchor",
        "sync_pair_owner",
        "sync_pair_join",
        "sync_outbox",
        "sync_packets",
        "sync_pending",
        "panel_grants",
    ] {
        let policy = POLICY.iter().find(|p| p.table == table).unwrap();
        assert!(policy.exported.is_empty(), "{table} stays in the vault");
    }
}
