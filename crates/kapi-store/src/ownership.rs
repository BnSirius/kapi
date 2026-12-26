//! Local source ownership and addressed, generation-fenced, secret-free handoffs.
//!
//! An internal transport contract, not an authenticated sync importer: only an owner
//! can supply the record; future sync must authenticate the issuer and account.
use crate::device::{device_id, device_id_in, device_name_in};
use crate::{Conn, Database, Error, Result};
use kapi_model::{json_text, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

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
enum CheckpointFamily {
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
struct SourceCapabilities {
    source: &'static str,
    transferable: bool,
    server_eligible: bool,
    checkpoint: CheckpointFamily,
    required_secrets: &'static [&'static str],
}

const SOURCE_CAPABILITIES: [SourceCapabilities; 14] = [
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

fn source_capabilities(source: &str) -> Option<&'static SourceCapabilities> {
    SOURCE_CAPABILITIES.iter().find(|cap| cap.source == source)
}

fn is_transferable(source: &str) -> bool {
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

fn value_error(message: &str) -> Error {
    Error::Value(message.to_owned())
}
fn conflict(message: &str) -> Error {
    Error::Conflict(message.to_owned())
}
fn bad_record() -> Error {
    value_error("Geçersiz devir kaydı")
}

/// `"server"` or a canonical lowercase hyphenated UUID.
fn identity(value: &Value) -> Result<String> {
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

fn read(c: &Conn<'_>, key: &str) -> Result<Map<String, Value>> {
    match c.setting_json(key)? {
        None => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(Error::Invalid),
    }
}
fn write(c: &Conn<'_>, key: &str, value: Map<String, Value>) -> Result<()> {
    c.put_setting_json(key, &Value::Object(value))
}

fn date(value: &Value) -> Result<String> {
    let text = value
        .as_str()
        .filter(|t| t.chars().count() <= 40)
        .ok_or_else(bad_record)?;
    Ok(Utc::parse(text)?.timestamp())
}
fn number(value: &Value) -> Result<i64> {
    value
        .as_i64()
        .filter(|n| (0..=(1 << 53)).contains(n))
        .ok_or_else(bad_record)
}
fn account_hash(casefold_account: bool, username: &str) -> String {
    let value = if casefold_account {
        kapi_model::casefold(username)
    } else {
        username.to_owned()
    };
    hex::encode(Sha256::digest(value.as_bytes()))
}
fn field<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a Value> {
    map.get(key).ok_or_else(bad_record)
}
/// `state.get(key, {})` as an object.
fn object<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a Map<String, Value>>> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::Object(inner)) => Ok(Some(inner)),
        Some(_) => Err(Error::Invalid),
    }
}

/// Explicit allowlist: never export settings blobs, secrets or OAuth state.
fn checkpoint(c: &Conn<'_>, source: &str) -> Result<Map<String, Value>> {
    let family = source_capabilities(source)
        .map(|cap| cap.checkpoint)
        .unwrap_or(CheckpointFamily::None);
    let state = read(c, &format!("source:{source}:state"))?;
    let resume = read(c, &format!("source:{source}:resume"))?;
    let mut result = Map::new();
    match family {
        CheckpointFamily::Listen {
            account_bound,
            casefold_account,
        } => {
            if let Some(v) = state.get("collect_since") {
                result.insert("collect_since".into(), date(v)?.into());
            }
            if let Some(v) = state.get("watermark") {
                result.insert("watermark".into(), number(v)?.into());
            }
            // Restart a pending page window, including its original lower bound.
            if let Some(pending) = object(&state, "pending")?.filter(|p| !p.is_empty()) {
                let from = number(field(pending, "from")?)?;
                let current = result
                    .get("watermark")
                    .and_then(Value::as_i64)
                    .unwrap_or(from);
                result.insert("watermark".into(), current.min(from).into());
            }
            if account_bound {
                let username = read(c, &format!("source:{source}"))?
                    .get("username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !username.is_empty() {
                    result.insert(
                        "account".into(),
                        account_hash(casefold_account, &username).into(),
                    );
                } else if let Some(v) = resume.get("account") {
                    result.insert("account".into(), v.clone());
                }
            }
        }
        CheckpointFamily::Trakt => {
            for key in ["since", "collect_since"] {
                if let Some(v) = state.get(key) {
                    result.insert(key.into(), date(v)?.into());
                }
            }
            if let Some(start) = object(&state, "history_job")?.and_then(|j| j.get("start")) {
                // The reference compares the raw default with the normalized text as plain strings.
                let normalized = date(start)?;
                let raw = start.as_str().ok_or(Error::Invalid)?.to_owned();
                let current = match result.get("since") {
                    Some(v) => v.as_str().ok_or(Error::Invalid)?.to_owned(),
                    None => raw,
                };
                result.insert("since".into(), current.min(normalized).into());
            }
        }
        CheckpointFamily::Hardcover => {
            if let Some(v) = state.get("user_id") {
                result.insert("user_id".into(), number(v)?.into());
            }
            if let Some(job) = state.get("pending") {
                let job = job.as_object().ok_or(Error::Invalid)?;
                result.insert(
                    "pending".into(),
                    json!({
                        "after": (number(field(job, "after")?)? - 1).max(0),
                        "ceiling": number(field(job, "ceiling")?)?,
                        "started_at": date(field(job, "started_at")?)?,
                        "generation": identity(field(job, "generation")?)?,
                    }),
                );
            }
        }
        CheckpointFamily::Steam => {
            match c
                .secret("source:steam:steamid64")?
                .filter(|s| !s.is_empty())
            {
                Some(id) => {
                    result.insert("account".into(), account_hash(false, &id).into());
                }
                None => {
                    if let Some(v) = resume.get("account") {
                        result.insert("account".into(), v.clone());
                    }
                }
            }
            let rows: Vec<(String, String)> = c.all(
                "SELECT key, value_json FROM settings WHERE key GLOB ? ORDER BY key LIMIT 20001",
                ["source:steam:game:*"],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut games = Vec::new();
            for (key, raw) in rows {
                let previous: Value = serde_json::from_str(&raw)?;
                let previous = previous.as_object().ok_or(Error::Invalid)?;
                // Pending write-ahead deltas must be replayed before releasing.
                if previous.contains_key("pending_event") {
                    return Err(conflict("Bekleyen oyun kaydı tamamlanmalı"));
                }
                let appid: i64 = key
                    .rsplit(':')
                    .next()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(bad_record)?;
                games.push(json!({
                    "appid": number(&json!(appid))?,
                    "total": number(field(previous, "total")?)?,
                    "observed_at": date(field(previous, "observed_at")?)?,
                }));
            }
            if games.len() > 20000 {
                return Err(value_error("Devir bütçesi aşıldı"));
            }
            result.insert("games".into(), games.into());
        }
        CheckpointFamily::RetroAchievements => {
            let username = read(c, "source:retroachievements")?
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !username.is_empty() {
                result.insert("account".into(), account_hash(true, &username).into());
            } else if let Some(v) = resume.get("account") {
                result.insert("account".into(), v.clone());
            }
            let rows: Vec<(String, String)> = c.all(
                "SELECT key, value_json FROM settings WHERE key GLOB ? ORDER BY key LIMIT 20001",
                ["source:retroachievements:game:*"],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut games = Vec::new();
            for (key, raw) in rows {
                let previous: Value = serde_json::from_str(&raw)?;
                let previous = previous.as_object().ok_or(Error::Invalid)?;
                let game_id: i64 = key
                    .rsplit(':')
                    .next()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(bad_record)?;
                let synced = match previous.get("achievements_synced") {
                    Some(v) => v,
                    None => field(previous, "num_achieved")?,
                };
                games.push(json!({
                    "game_id": number(&json!(game_id))?,
                    "last_played": date(field(previous, "last_played")?)?,
                    "num_achieved": number(synced)?,
                }));
            }
            if games.len() > 20000 {
                return Err(value_error("Devir bütçesi aşıldı"));
            }
            result.insert("games".into(), games.into());
        }
        CheckpointFamily::Productivity | CheckpointFamily::None => {}
    }
    Ok(result)
}

fn validate_checkpoint(source: &str, value: &Value) -> Result<Map<String, Value>> {
    let value = value.as_object().ok_or_else(bad_record)?;
    let family = source_capabilities(source)
        .map(|cap| cap.checkpoint)
        .unwrap_or(CheckpointFamily::None);
    let allowed: &[&str] = match family {
        CheckpointFamily::Listen {
            account_bound: true,
            ..
        } => &["collect_since", "watermark", "account"],
        CheckpointFamily::Listen {
            account_bound: false,
            ..
        } => &["collect_since", "watermark"],
        CheckpointFamily::Trakt => &["since", "collect_since"],
        CheckpointFamily::Hardcover => &["user_id", "pending"],
        CheckpointFamily::Steam | CheckpointFamily::RetroAchievements => &["games", "account"],
        CheckpointFamily::Productivity | CheckpointFamily::None => &[],
    };
    if value.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(bad_record());
    }
    let mut clean = Map::new();
    for (key, item) in value {
        let cleaned: Value = match key.as_str() {
            "collect_since" | "since" => date(item)?.into(),
            "account" => {
                let text = item
                    .as_str()
                    .ok_or_else(|| value_error("Geçersiz hesap bağlamı"))?;
                if text.len() != 64
                    || !text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(value_error("Geçersiz hesap bağlamı"));
                }
                item.clone()
            }
            "pending" => {
                let job = item.as_object().ok_or_else(bad_record)?;
                let expected = ["after", "ceiling", "started_at", "generation"];
                if job.len() != 4 || !expected.iter().all(|k| job.contains_key(*k)) {
                    return Err(bad_record());
                }
                let (after, ceiling) = (number(&job["after"])?, number(&job["ceiling"])?);
                let started_at = date(&job["started_at"])?;
                let generation = identity(&job["generation"])?;
                if after > ceiling || generation == "server" {
                    return Err(bad_record());
                }
                json!({"after": after, "ceiling": ceiling, "started_at": started_at, "generation": generation})
            }
            "games" => {
                let list = item
                    .as_array()
                    .ok_or_else(|| value_error("Devir bütçesi aşıldı"))?;
                if list.len() > 20000 {
                    return Err(value_error("Devir bütçesi aşıldı"));
                }
                let mut games = Vec::new();
                let mut seen = HashSet::new();
                for game in list {
                    let game = game.as_object().ok_or_else(bad_record)?;
                    match family {
                        CheckpointFamily::RetroAchievements => {
                            let expected = ["game_id", "last_played", "num_achieved"];
                            if game.len() != 3 || !expected.iter().all(|k| game.contains_key(*k)) {
                                return Err(bad_record());
                            }
                            let game_id = number(&game["game_id"])?;
                            if game_id == 0 || !seen.insert(game_id) {
                                return Err(bad_record());
                            }
                            games.push(json!({
                                "game_id": game_id,
                                "last_played": date(&game["last_played"])?,
                                "num_achieved": number(&game["num_achieved"])?,
                            }));
                        }
                        CheckpointFamily::Steam => {
                            let expected = ["appid", "total", "observed_at"];
                            if game.len() != 3 || !expected.iter().all(|k| game.contains_key(*k)) {
                                return Err(bad_record());
                            }
                            let appid = number(&game["appid"])?;
                            if !seen.insert(appid) {
                                return Err(bad_record());
                            }
                            games.push(json!({
                                "appid": appid,
                                "total": number(&game["total"])?,
                                "observed_at": date(&game["observed_at"])?,
                            }));
                        }
                        _ => return Err(bad_record()),
                    }
                }
                games.into()
            }
            _ => number(item)?.into(),
        };
        clean.insert(key.clone(), cleaned);
    }
    Ok(clean)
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

/// Inside an open transaction (R5a: `Runner.set_settings` runs it with the settings write).
pub fn restore_checkpoint_in(c: &Conn<'_>, source: &str, finish: bool) -> Result<()> {
    let resume_key = format!("source:{source}:resume");
    let Some(cursor) = c.setting_json(&resume_key)? else {
        return Ok(());
    };
    let cursor = cursor.as_object().ok_or(Error::Invalid)?.clone();
    let mut state: Map<String, Value> = cursor
        .iter()
        .filter(|(k, _)| !["account", "games"].contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let cap = source_capabilities(source);
    let family = cap.map(|c| c.checkpoint).unwrap_or(CheckpointFamily::None);
    if finish {
        let required = cap.map(|c| c.required_secrets).unwrap_or(&[]);
        let mut all = true;
        for name in required {
            all &= c.has_secret(name)?;
        }
        if all {
            // Consume before collection starts: a later partial poll or settings edit
            // must never rewind Steam's already advanced counter baselines.
            c.execute("DELETE FROM settings WHERE key = ?", [&resume_key])?;
        }
    }
    match family {
        CheckpointFamily::Listen {
            account_bound,
            casefold_account,
        } => {
            if account_bound {
                let username = read(c, &format!("source:{source}"))?
                    .get("username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !username.is_empty()
                    && cursor.get("account").is_some_and(|a| {
                        a.as_str() != Some(&account_hash(casefold_account, &username))
                    })
                {
                    return Err(conflict("Devredilen hesapla yeniden bağlan"));
                }
            }
            if !(cursor.contains_key("collect_since") && cursor.contains_key("watermark")) {
                return Ok(());
            }
        }
        CheckpointFamily::Hardcover if state.contains_key("pending") => {
            let mut pending = state["pending"].as_object().ok_or(Error::Invalid)?.clone();
            for key in ["book", "read_after", "read_count", "books"] {
                pending.insert(key.into(), 0.into());
            }
            state.insert("pending".into(), pending.into());
        }
        CheckpointFamily::Trakt if state.contains_key("since") => {
            let since = Utc::parse(state["since"].as_str().ok_or(Error::Invalid)?)?;
            let earlier = since
                .checked_add_seconds(-300)
                .ok_or_else(|| value_error("Geçersiz zaman"))?;
            state.insert("since".into(), earlier.timestamp().into());
        }
        CheckpointFamily::Steam => {
            if let Some(id) = c
                .secret("source:steam:steamid64")?
                .filter(|s| !s.is_empty())
            {
                if cursor
                    .get("account")
                    .is_some_and(|a| a.as_str() != Some(&account_hash(false, &id)))
                {
                    return Err(conflict("Devredilen hesapla yeniden bağlan"));
                }
            }
            state = Map::new();
            state.insert("rebaseline".into(), false.into());
            state.insert("library_cursor".into(), 0.into());
            for game in cursor
                .get("games")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let mut entry = game.as_object().ok_or(Error::Invalid)?.clone();
                let appid = entry
                    .get("appid")
                    .and_then(Value::as_i64)
                    .ok_or(Error::Invalid)?;
                entry.insert("name".into(), "".into());
                entry.insert("icon_hash".into(), Value::Null);
                write(c, &format!("source:steam:game:{appid:010}"), entry)?;
            }
        }
        CheckpointFamily::RetroAchievements => {
            let username = read(c, "source:retroachievements")?
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !username.is_empty()
                && cursor
                    .get("account")
                    .is_some_and(|a| a.as_str() != Some(&account_hash(true, &username)))
            {
                return Err(conflict("Devredilen hesapla yeniden bağlan"));
            }
            state = Map::new();
            state.insert("rebaseline".into(), false.into());
            for game in cursor
                .get("games")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let mut entry = game.as_object().ok_or(Error::Invalid)?.clone();
                let game_id = entry
                    .get("game_id")
                    .and_then(Value::as_i64)
                    .ok_or(Error::Invalid)?;
                let num_achieved = entry
                    .get("num_achieved")
                    .and_then(Value::as_i64)
                    .ok_or(Error::Invalid)?;
                entry.insert("achievements_synced".into(), num_achieved.into());
                entry.insert("title".into(), "".into());
                entry.insert("console".into(), "".into());
                write(
                    c,
                    &format!("source:retroachievements:game:{game_id:010}"),
                    entry,
                )?;
            }
        }
        CheckpointFamily::Trakt
        | CheckpointFamily::Hardcover
        | CheckpointFamily::Productivity
        | CheckpointFamily::None => {}
    }
    write(c, &format!("source:{source}:state"), state)
}

#[cfg(test)]
mod tests {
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
}
