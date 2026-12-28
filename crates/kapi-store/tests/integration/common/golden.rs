//! Shared helpers for golden-case drivers: synthetic storage and the normalized dump.
#![allow(dead_code)]
use super::{PASSWORD, TEST_KDF};
use kapi_store::{Conn, Database, Vault};
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value};
use std::sync::Arc;

/// The golden table list.
pub const TABLES: [&str; 10] = [
    "events",
    "usage_hours",
    "now_state",
    "pause_intervals",
    "store_rules",
    "source_snapshots",
    "devices",
    "source_owners",
    "source_handoffs",
    "settings",
];

pub struct Storage {
    pub _directory: tempfile::TempDir,
    pub vault: Arc<Vault>,
    pub db: Arc<Database>,
}

/// A fresh vault + database whose migration 11 mints exactly `device_id`.
pub fn storage(device_id: &str) -> Storage {
    let directory = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(directory.path().join("data"), PASSWORD, TEST_KDF).unwrap();
    let identity = device_id.to_owned();
    let db = Database::open_with(
        vault.clone(),
        vault.data_dir().join("kapi.db"),
        &move || Ok(identity.clone()),
    )
    .unwrap();
    Storage {
        _directory: directory,
        vault,
        db: Arc::new(db),
    }
}

fn sql_to_json(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(i) => i.into(),
        Sql::Real(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
        Sql::Text(t) => Value::String(t),
        Sql::Blob(b) => Value::String(hex_of(&b)),
    }
}
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn table_dump(c: &Conn<'_>, table: &str) -> Vec<Value> {
    let columns: Vec<String> = c
        .all(&format!("PRAGMA table_info({table})"), [], |r| r.get(1))
        .unwrap();
    // K38: the key-file anti-rollback mark is bookkeeping with no reference twin.
    let filter = if table == "settings" {
        " WHERE key <> 'keyfile_generation'"
    } else {
        ""
    };
    let mut rows: Vec<Value> = c
        .all(&format!("SELECT * FROM {table}{filter}"), [], |row| {
            let mut item = Map::new();
            for (index, name) in columns.iter().enumerate() {
                // Migration 32 adds a local catalog UUIDv7 pointer not present in frozen R2 goldens.
                if table == "events" && name == "media_item_id" {
                    continue;
                }
                let value = sql_to_json(row.get::<_, Sql>(index)?);
                let value = match (&value, name.ends_with("_json")) {
                    (Value::String(text), true) => serde_json::from_str(text).unwrap(),
                    _ => value,
                };
                item.insert(name.clone(), value);
            }
            Ok(Value::Object(item))
        })
        .unwrap();
    // Migration 16 seeds `source_owners` rows for the Rust-native sources Maloja and Koito; the
    // frozen reference goldens know nothing about them (like the `sync_*` tables of migrations 12+).
    if table == "source_owners" {
        rows.retain(|row| {
            ![
                "maloja",
                "koito",
                "scrobble",
                "heroic",
                "lutris",
                "retroachievements",
                "game_scrobble",
            ]
            .contains(&row["source"].as_str().unwrap_or(""))
        });
    }
    // The reference sorts by canonical JSON text; any total order works if both sides use it.
    rows.sort_by_key(|row| serde_json::to_string(row).unwrap());
    rows
}

/// `dump(db)`: the listed tables, rows sorted canonically, `*_json` columns decoded.
pub fn dump(db: &Database) -> Value {
    db.read(|c| {
        let mut tables = Map::new();
        for table in TABLES {
            tables.insert(table.into(), Value::Array(table_dump(c, table)));
        }
        Ok(Value::Object(tables))
    })
    .unwrap()
}

/// Order-insensitive normalization of a dump (expected side comes sorted by the reference).
pub fn normalized(mut value: Value) -> Value {
    fn walk(value: &mut Value, in_tables: bool) {
        match value {
            Value::Object(map) => {
                for (key, item) in map.iter_mut() {
                    walk(item, TABLES.contains(&key.as_str()));
                }
            }
            Value::Array(items) if in_tables => {
                items.sort_by_key(|row| serde_json::to_string(row).unwrap());
            }
            _ => {}
        }
    }
    walk(&mut value, false);
    value
}

pub fn secret_count(db: &Database) -> i64 {
    db.read(|c| {
        Ok(c.one("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))?
            .unwrap())
    })
    .unwrap()
}
