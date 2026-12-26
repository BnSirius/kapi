//! Checkpoint extraction, validation, and restoration for transferable source handoffs.
use super::{
    bad_record, conflict, identity, read, source_capabilities, value_error, write, CheckpointFamily,
};
use crate::{Conn, Error, Result};
use kapi_model::Utc;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) fn date(value: &Value) -> Result<String> {
    let text = value
        .as_str()
        .filter(|t| t.chars().count() <= 40)
        .ok_or_else(bad_record)?;
    Ok(Utc::parse(text)?.timestamp())
}

pub(super) fn number(value: &Value) -> Result<i64> {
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
pub(super) fn checkpoint(c: &Conn<'_>, source: &str) -> Result<Map<String, Value>> {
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

pub(super) fn validate_checkpoint(source: &str, value: &Value) -> Result<Map<String, Value>> {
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
