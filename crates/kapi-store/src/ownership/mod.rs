//! Local source ownership and addressed, generation-fenced, secret-free handoffs.
//!
//! An internal transport contract, not an authenticated sync importer: only an owner
//! can supply the record; future sync must authenticate the issuer and account.
mod checkpoints;
#[cfg(test)]
mod tests;

pub use checkpoints::restore_checkpoint_in;

use self::checkpoints::{checkpoint, number, validate_checkpoint};
use crate::device::{device_id, device_id_in, device_name_in};
use crate::{Conn, Database, Error, Result};
use kapi_model::{json_text, Utc};
use serde_json::{json, Map, Value};

pub const SOURCES: [&str; 14] = [
    "activitywatch",
    "superproductivity",
    "lastfm",
    "listenbrainz",
    "trakt",
    "steam",
    "retroachievements",
    "hardcover",
    "maloja",
    "koito",
    "scrobble",
    "heroic",
    "lutris",
    "game_scrobble",
];
pub(crate) const TRANSFERABLE: [&str; 11] = [
    "superproductivity",
    "lastfm",
    "listenbrainz",
    "trakt",
    "steam",
    "retroachievements",
    "hardcover",
    "maloja",
    "koito",
    "scrobble",
    "game_scrobble",
];
/// Collectors tied to a desktop machine; a server-role process neither collects them nor owns
/// them at group genesis.
pub const LOCAL_ONLY_SOURCES: [&str; 4] =
    ["activitywatch", "superproductivity", "heroic", "lutris"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckpointFamily {
    /// Time-cursor music readers (`lastfm`, `listenbrainz`, `maloja`, `koito`).
    Listen {
        account_bound: bool,
        casefold_account: bool,
    },
    Trakt,
    Hardcover,
    Steam,
    RetroAchievements,
    Productivity,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SourceCapabilities {
    pub(super) source: &'static str,
    pub(super) transferable: bool,
    pub(super) server_eligible: bool,
    pub(super) checkpoint: CheckpointFamily,
    pub(super) required_secrets: &'static [&'static str],
}

pub(super) const SOURCE_CAPABILITIES: [SourceCapabilities; 14] = [
    SourceCapabilities {
        source: "activitywatch",
        transferable: false,
        server_eligible: false,
        checkpoint: CheckpointFamily::None,
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "superproductivity",
        transferable: true,
        server_eligible: false,
        checkpoint: CheckpointFamily::Productivity,
        required_secrets: &["source:superproductivity:token"],
    },
    SourceCapabilities {
        source: "lastfm",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Listen {
            account_bound: true,
            casefold_account: true,
        },
        required_secrets: &["source:lastfm:api_key"],
    },
    SourceCapabilities {
        source: "listenbrainz",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Listen {
            account_bound: true,
            casefold_account: false,
        },
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "trakt",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Trakt,
        required_secrets: &["trakt:client_id", "trakt:oauth"],
    },
    SourceCapabilities {
        source: "steam",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Steam,
        required_secrets: &["source:steam:api_key", "source:steam:steamid64"],
    },
    SourceCapabilities {
        source: "retroachievements",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::RetroAchievements,
        required_secrets: &["source:retroachievements:api_key"],
    },
    SourceCapabilities {
        source: "hardcover",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Hardcover,
        required_secrets: &["source:hardcover:token"],
    },
    SourceCapabilities {
        source: "maloja",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Listen {
            account_bound: false,
            casefold_account: false,
        },
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "koito",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::Listen {
            account_bound: false,
            casefold_account: false,
        },
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "scrobble",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::None,
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "heroic",
        transferable: false,
        server_eligible: false,
        checkpoint: CheckpointFamily::None,
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "lutris",
        transferable: false,
        server_eligible: false,
        checkpoint: CheckpointFamily::None,
        required_secrets: &[],
    },
    SourceCapabilities {
        source: "game_scrobble",
        transferable: true,
        server_eligible: true,
        checkpoint: CheckpointFamily::None,
        required_secrets: &[],
    },
];

pub(super) fn source_capabilities(source: &str) -> Option<&'static SourceCapabilities> {
    SOURCE_CAPABILITIES.iter().find(|cap| cap.source == source)
}

pub(super) fn is_transferable(source: &str) -> bool {
    source_capabilities(source).is_some_and(|cap| cap.transferable)
}

/// Whether a server-role device may collect or own `source`.
/// Unknown sources default to `false` (explicit allowlist in [`SOURCE_CAPABILITIES`]).
pub fn server_may_own(source: &str) -> bool {
    source_capabilities(source).is_some_and(|cap| cap.server_eligible)
}

const MAX_HANDOFF_BYTES: usize = 2_000_000;
const CREDENTIAL_KEYS: [&str; 5] = [
    "api_key",
    "token",
    "client_id",
    "client_secret",
    "steamid64",
];

pub(super) fn value_error(message: &str) -> Error {
    Error::Value(message.to_owned())
}
pub(super) fn conflict(message: &str) -> Error {
    Error::Conflict(message.to_owned())
}
pub(super) fn bad_record() -> Error {
    value_error("Geçersiz devir kaydı")
}

/// `"server"` or a canonical lowercase hyphenated UUID.
pub(super) fn identity(value: &Value) -> Result<String> {
    let text = value
        .as_str()
        .ok_or_else(|| value_error("Geçersiz cihaz kimliği"))?;
    let canonical = text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        });
    if text != "server" && !canonical {
        return Err(value_error("Geçersiz cihaz kimliği"));
    }
    Ok(text.to_owned())
}

/// `(owner, generation)`; owner is `None` while a handoff is in flight.
pub(crate) fn ownership_in(c: &Conn<'_>, source: &str) -> Result<(Option<String>, i64)> {
    let row = c.one(
        "SELECT owner, generation FROM source_owners WHERE source = ?",
        [source],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?)),
    )?;
    match row {
        Some(row) => Ok(row),
        // Custom test/extension sources are local; builtins are seeded by migration 11.
        None if SOURCES.contains(&source) => Err(conflict("Kaynak sahipliği bulunamadı")),
        None => Ok((Some(device_id_in(c)?), 0)),
    }
}

pub fn ownership(db: &Database, source: &str) -> Result<Value> {
    db.read(|c| {
        let (owner, generation) = ownership_in(c, source)?;
        Ok(json!({"owner": owner, "generation": generation}))
    })
}

pub fn is_local_in(c: &Conn<'_>, source: &str) -> Result<bool> {
    Ok(source == "activitywatch" || ownership_in(c, source)?.0 == Some(device_id_in(c)?))
}
pub fn is_local(db: &Database, source: &str) -> Result<bool> {
    db.read(|c| is_local_in(c, source))
}

fn describe_in(c: &Conn<'_>, source: &str) -> Result<Value> {
    let (owner, generation) = ownership_in(c, source)?;
    let local_id = device_id_in(c)?;
    let label = match owner.as_deref() {
        None => "Devredilmeyi bekliyor".to_owned(),
        Some("server") => "Sunucuda".to_owned(),
        Some(id) if id == local_id => "Bu cihazda toplanıyor".to_owned(),
        Some(id) => format!("{} cihazında", device_name_in(c, id)?),
    };
    let mut value = json!({
        "owner": owner, "generation": generation, "owner_label": label,
        "local": is_local_in(c, source)?,
    });
    // A sync group is on: name the device that collects (owner-only, content-free). With sync
    // off the answer keeps its old shape. ActivityWatch is per device and has no collector.
    if source != "activitywatch" && crate::sync_outbox::is_enabled(c)? {
        if let Some(id) = owner.as_deref() {
            let name = if id == "server" {
                "Sunucu".to_owned()
            } else {
                device_name_in(c, id)?
            };
            value["collector"] = json!({"device_id": id, "name": name, "is_self": id == local_id});
        }
        // C -> B (6.7): the source was handed to this device, its cursor is installed, but
        // the credentials (never transferred) are not entered yet. Only with sync on and only
        // while it is true, so every other answer keeps its shape.
        if source != "activitywatch"
            && owner.as_deref() == Some(local_id.as_str())
            && c.setting_json(&format!("source:{source}:resume"))?
                .is_some()
        {
            value["needs_reconnect"] = true.into();
        }
    }
    Ok(value)
}
pub fn describe(db: &Database, source: &str) -> Result<Value> {
    db.read(|c| describe_in(c, source))
}

pub(super) fn read(c: &Conn<'_>, key: &str) -> Result<Map<String, Value>> {
    match c.setting_json(key)? {
        None => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(Error::Invalid),
    }
}
pub(super) fn write(c: &Conn<'_>, key: &str, value: Map<String, Value>) -> Result<()> {
    c.put_setting_json(key, &Value::Object(value))
}

fn clear_credentials(c: &Conn<'_>, source: &str, settings: &mut Map<String, Value>) -> Result<()> {
    for key in CREDENTIAL_KEYS {
        if settings.contains_key(key) {
            settings.insert(key.into(), Value::Null);
        }
    }
    c.execute(
        "DELETE FROM secrets WHERE name LIKE ? OR name LIKE ?",
        [format!("source:{source}:%"), format!("{source}:%")],
    )?;
    Ok(())
}

/// Give the source away: owner becomes `NULL`, credentials are wiped, and a secret-free
/// record addressed to `target` is returned (and kept in `source_handoffs`).
pub fn release(db: &Database, source: &str, target: &str) -> Result<Value> {
    let local = device_id(db)?;
    db.transaction(|c| release_in(c, source, target, &local, |_, _| Ok(())).map(|r| r.record))
}

/// Raw `payload_json` of a released source's stored handoff record (`None` when absent).
pub fn handoff_payload(db: &Database, source: &str) -> Result<Option<String>> {
    db.read(|c| {
        c.one(
            "SELECT payload_json FROM source_handoffs WHERE source = ?",
            [source],
            |r| r.get::<_, String>(0),
        )
    })
}

/// What [`release_in`] produced: the addressed record and, when sync is on, the
/// `(handoff_id, final_seq)` the owner's `handoff` source grant must name.
#[derive(Debug, Clone)]
pub struct Released {
    pub record: Value,
    pub sync: Option<(String, u64)>,
}

/// [`release`] inside the caller's transaction. `after_sync` runs once the handoff records
/// are queued (sync on only) with `(handoff_id, final_seq)`, still in the same transaction:
/// the migration uses it to commit the owner's grant, so the grant and the release stand or
/// fall together.
pub fn release_in(
    c: &Conn<'_>,
    source: &str,
    target: &str,
    local: &str,
    after_sync: impl FnOnce(&Conn<'_>, &(String, u64)) -> Result<()>,
) -> Result<Released> {
    if !is_transferable(source) {
        return Err(value_error("Bu kaynak devredilemez"));
    }
    let target = identity(&json!(target))?;
    if target == local {
        return Err(conflict("Hedef başka cihaz olmalı"));
    }
    let (owner, generation) = ownership_in(c, source)?;
    if owner.as_deref() != Some(local) {
        return Err(conflict("Kaynak bu cihazda değil"));
    }
    let cursor = checkpoint(c, source)?;
    let record = json!({
        "version": 1, "source": source, "issuer": local, "target": target,
        "generation": generation + 1, "cursor": cursor,
    });
    let encoded = json_text(&record)?;
    if encoded.len() > MAX_HANDOFF_BYTES {
        return Err(value_error("Devir bütçesi aşıldı"));
    }
    c.execute(
        "UPDATE source_owners SET owner = NULL, generation = ? WHERE source = ?",
        rusqlite::params![generation + 1, source],
    )?;
    c.execute(
        "INSERT INTO source_handoffs VALUES (?, ?, ?) ON CONFLICT(source) \
         DO UPDATE SET generation = excluded.generation, payload_json = excluded.payload_json",
        rusqlite::params![source, generation + 1, encoded],
    )?;
    let mut settings = read(c, &format!("source:{source}"))?;
    settings.insert("enabled".into(), false.into());
    clear_credentials(c, source, &mut settings)?;
    write(c, &format!("source:{source}"), settings)?;
    c.execute(
        "DELETE FROM settings WHERE key = ?",
        [format!("source:{source}:resume")],
    )?;
    // §4.6/§5: the final data, the handoff records and the released state commit
    // together; a queue error rolls the whole release back.
    let mut granted = None;
    if let Some(sync) = crate::sync_hooks::Emitter::open(c, Utc::now())? {
        granted = sync.handoff(c, source, &target, &cursor, generation)?;
    }
    if let Some(ids) = &granted {
        after_sync(c, ids)?;
    }
    Ok(Released {
        record,
        sync: granted,
    })
}

/// K6b: give a source up without naming a successor (`kapi sync leave --release`). Like
/// [`release_in`] the collector stops, the credentials are wiped and the owner becomes `NULL`,
/// but no handoff record exists: the group owner takes the source over when it removes this
/// device (a `forced` grant, no cursor), so the next collector starts from scratch and its
/// events dedup on their upstream key. Only the caller's own transferable source.
pub(crate) fn abandon_in(c: &Conn<'_>, source: &str, local: &str) -> Result<()> {
    if !is_transferable(source) {
        return Err(value_error("Bu kaynak devredilemez"));
    }
    let (owner, generation) = ownership_in(c, source)?;
    if owner.as_deref() != Some(local) {
        return Err(conflict("Kaynak bu cihazda değil"));
    }
    c.execute(
        "UPDATE source_owners SET owner = NULL, generation = ? WHERE source = ?",
        rusqlite::params![generation, source],
    )?;
    let mut settings = read(c, &format!("source:{source}"))?;
    settings.insert("enabled".into(), false.into());
    clear_credentials(c, source, &mut settings)?;
    write(c, &format!("source:{source}"), settings)?;
    c.execute(
        "DELETE FROM settings WHERE key = ?",
        [format!("source:{source}:resume")],
    )?;
    Ok(())
}

/// C -> B (6.7), receiving side: install the cursor of every handoff the control chain gave
/// to this device (`sync_handoffs.status = 'ready'`, assembled by the importer from the old
/// owner's `handoff.chunk`s) and mark it `consumed`. Like [`claim`] it leaves the source
/// disabled and without credentials: nothing secret travels, so the source shows
/// `needs_reconnect` until the owner enters them. The cursor goes in only while this device
/// never collected the source (no `source:<name>:state`), so it can never rewind live state;
/// re-collected overlap is harmless anyway (events dedup on their upstream key). Returns the
/// sources taken over. Idempotent.
pub(crate) fn accept_sync_handoffs(c: &Conn<'_>) -> Result<Vec<String>> {
    let me = device_id_in(c)?;
    let rows: Vec<(String, String, i64, Vec<u8>)> = c.all(
        "SELECT h.handoff_id, v.source, h.to_generation, h.cursor FROM sync_handoffs h \
         JOIN sync_source_versions v ON v.source_id = h.source_id \
         WHERE h.status = 'ready' AND h.to_device_id = ? AND v.owner_device_id = ? \
           AND v.owner_generation = h.to_generation ORDER BY h.created_at, h.handoff_id",
        [me.as_str(), me.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut taken = Vec::new();
    for (handoff_id, source, to_generation, cursor) in rows {
        if !is_transferable(&source) {
            continue;
        }
        // An unusable cursor still hands the source over (the server then collects from
        // scratch and the events dedup); it must not leave the handoff pending forever.
        let cursor = serde_json::from_slice::<Value>(&cursor)
            .map_err(|_| bad_record())
            .and_then(|v| validate_checkpoint(&source, &v))
            .ok();
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = ? WHERE source = ? \
             AND (owner IS NOT ? OR generation < ?)",
            rusqlite::params![me, to_generation - 1, source, me, to_generation - 1],
        )?;
        let mut settings = read(c, &format!("source:{source}"))?;
        settings.insert("enabled".into(), false.into());
        clear_credentials(c, source.as_str(), &mut settings)?;
        write(c, &format!("source:{source}"), settings)?;
        if let Some(cursor) = cursor.filter(|_| {
            c.setting_json(&format!("source:{source}:state"))
                .map(|state| state.is_none())
                .unwrap_or(false)
        }) {
            write(c, &format!("source:{source}:resume"), cursor)?;
            // P7-12: an account already configured here that differs from the handed one is not
            // an error of the *handoff*. Failing would roll back the whole reconcile
            // transaction on every worker round (no handoff completes, ownership alignment
            // stops, only a store error code shows). The cursor stays as `resume`: the source
            // shows `needs_reconnect`, and saving credentials for another account is still
            // refused with "Devredilen hesapla yeniden bağlan" when the operator does it.
            match restore_checkpoint_in(c, &source, false) {
                Ok(()) | Err(Error::Conflict(_)) => {}
                Err(other) => return Err(other),
            }
        }
        c.execute(
            "UPDATE sync_handoffs SET status = 'consumed' WHERE handoff_id = ?",
            [&handoff_id],
        )?;
        taken.push(source);
    }
    Ok(taken)
}

/// Whether [`accept_sync_handoffs`] has something to do (read-only, for the worker).
pub(crate) fn sync_handoffs_pending(c: &Conn<'_>) -> Result<bool> {
    let me = device_id_in(c)?;
    Ok(c.one(
        "SELECT 1 FROM sync_handoffs h JOIN sync_source_versions v ON v.source_id = h.source_id \
         WHERE h.status = 'ready' AND h.to_device_id = ? AND v.owner_device_id = ? \
           AND v.owner_generation = h.to_generation LIMIT 1",
        [me.as_str(), me.as_str()],
        |_| Ok(()),
    )?
    .is_some())
}

/// Accept a record addressed to this device; stale, replayed or foreign records fail.
pub fn claim(db: &Database, source: &str, record: &Value) -> Result<Value> {
    let keys = [
        "version",
        "source",
        "issuer",
        "target",
        "generation",
        "cursor",
    ];
    let map = record
        .as_object()
        .filter(|m| {
            is_transferable(source) && m.len() == 6 && keys.iter().all(|k| m.contains_key(*k))
        })
        .ok_or_else(bad_record)?;
    if !map["version"].as_i64().is_some_and(|v| v == 1) || map["source"].as_str() != Some(source) {
        return Err(bad_record());
    }
    if json_text(record)?.len() > MAX_HANDOFF_BYTES {
        return Err(value_error("Devir bütçesi aşıldı"));
    }
    let (issuer, target) = (identity(&map["issuer"])?, identity(&map["target"])?);
    let generation = number(&map["generation"])?;
    let cursor = validate_checkpoint(source, &map["cursor"])?;
    let local = device_id(db)?;
    if target != local || issuer == local || generation == 0 {
        return Err(conflict("Devir hedefi uyuşmuyor"));
    }
    db.transaction(|c| {
        let (owner, current) = ownership_in(c, source)?;
        if (generation <= current || (current != 0 && owner.as_deref() != Some(issuer.as_str())))
            // A released local source may return with a newer addressed record.
            && !(generation > current && owner.is_none())
        {
            return Err(conflict("Eski veya çakışan devir"));
        }
        c.execute(
            "UPDATE source_owners SET owner = ?, generation = ? WHERE source = ?",
            rusqlite::params![local, generation, source],
        )?;
        let mut settings = read(c, &format!("source:{source}"))?;
        settings.insert("enabled".into(), false.into());
        clear_credentials(c, source, &mut settings)?;
        write(c, &format!("source:{source}"), settings)?;
        write(c, &format!("source:{source}:resume"), cursor)?;
        restore_checkpoint_in(c, source, false)?;
        describe_in(c, source)
    })
}

#[allow(dead_code)]
pub(crate) fn restore_checkpoint(db: &Database, source: &str, finish: bool) -> Result<()> {
    db.transaction(|c| restore_checkpoint_in(c, source, finish))
}
