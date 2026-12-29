// ---- validators ------------------------------------------------------------------------

use super::{
    sha_hex, Fail, Steam, GAME_PREFIX, MAX_ACHIEVEMENTS, MAX_GAMES, MAX_RECENT, QUEUE_PREFIX, R,
};
use crate::common::Invalid;
use crate::error::SourceError;
use crate::http::py_int;
use crate::json::as_int;
use kapi_model::{py_len, py_strip, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;

/// The reference `_integer`: an `int` in `0..=maximum`, or an ASCII digit string of ≤20 digits.
pub(super) fn integer(value: Option<&Value>, maximum: u64) -> Result<u64, Invalid> {
    let number = match value.ok_or(Invalid)? {
        Value::String(s) if s.is_ascii() && !s.is_empty() && s.len() <= 20 => {
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Invalid);
            }
            s.parse::<u128>().map_err(|_| Invalid)?
        }
        Value::Number(n) => match (n.as_u64(), n.as_i64()) {
            (Some(u), _) => u128::from(u),
            (None, Some(i)) if i >= 0 => i as u128,
            _ => return Err(Invalid),
        },
        _ => return Err(Invalid),
    };
    if number > u128::from(maximum) {
        return Err(Invalid);
    }
    Ok(number as u64)
}
pub(super) fn int_u32(value: Option<&Value>) -> Result<u64, Invalid> {
    integer(value, u64::from(u32::MAX))
}
pub(super) fn text(value: Option<&Value>, maximum: usize) -> Result<String, Invalid> {
    let s = value.and_then(Value::as_str).ok_or(Invalid)?;
    if py_strip(s).is_empty() || py_len(s) > maximum {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}

#[derive(Clone)]
pub(super) struct Game {
    pub(super) appid: u64,
    pub(super) name: String,
    pub(super) total: u64,
    pub(super) icon: String,
}
/// The reference `_game`.
fn game(item: &Value) -> Result<Game, Invalid> {
    let item = item.as_object().ok_or(Invalid)?;
    let appid = item.get("appid").and_then(as_int).ok_or(Invalid)?;
    let appid = int_u32(Some(&json!(appid)))?;
    if appid == 0 {
        return Err(Invalid);
    }
    let name = text(item.get("name"), 500)?;
    let total = int_u32(item.get("playtime_forever"))?;
    let icon = match item.get("img_icon_url") {
        None => String::new(),
        Some(Value::String(s))
            if s.is_empty() || (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            s.to_ascii_lowercase()
        }
        Some(_) => String::new(),
    };
    Ok(Game {
        appid,
        name,
        total,
        icon,
    })
}

/// The reference `_games`: validated games (and, for recent games, their two-week minutes).
pub(super) fn games(value: &Value, recent: bool) -> R<Vec<(Game, u64)>> {
    let body = value
        .get("response")
        .and_then(Value::as_object)
        .ok_or(Fail::Bad)?;
    let count_name = if recent { "total_count" } else { "game_count" };
    let Some(count) = body.get(count_name) else {
        return Err(SourceError::degraded("steam_library_unavailable").into());
    };
    let count = int_u32(Some(count))?;
    let maximum = if recent {
        MAX_RECENT
    } else {
        MAX_GAMES as usize
    };
    if !recent && count > maximum as u64 {
        return Err(SourceError::degraded("steam_library_limit").into());
    }
    let list = match body.get("games") {
        Some(Value::Array(list)) => list.as_slice(),
        None if count == 0 => &[],
        _ => return Err(Fail::Bad),
    };
    if list.len() > maximum {
        return Err(Fail::Bad);
    }
    if (!recent && count != list.len() as u64)
        || (recent && list.len() as u64 != count.min(maximum as u64))
    {
        return Err(Fail::Bad);
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in list {
        let g = game(item)?;
        if !seen.insert(g.appid) {
            return Err(Fail::Bad);
        }
        let weeks = if recent {
            int_u32(item.get("playtime_2weeks"))?
        } else {
            0
        };
        result.push((g, weeks));
    }
    Ok(result)
}

/// The reference `_summary`: `(gameid, name)` of the game being played, if any.
pub(super) fn summary(value: &Value, steamid: &str) -> R<Option<(u64, String)>> {
    let players = value
        .get("response")
        .and_then(|r| r.get("players"))
        .and_then(Value::as_array)
        .ok_or(Fail::Bad)?;
    if players.len() > 1 {
        return Err(Fail::Bad);
    }
    let Some(player) = players.first() else {
        return Err(SourceError::degraded("steam_profile_missing").into());
    };
    let player = player.as_object().ok_or(Fail::Bad)?;
    if player.get("steamid").ok_or(Fail::Bad)? != &Value::from(steamid) {
        return Err(Fail::Bad);
    }
    if int_u32(player.get("communityvisibilitystate"))? != 3 {
        return Err(SourceError::degraded("steam_profile_private").into());
    }
    let Some(gameid) = player.get("gameid") else {
        return Ok(None);
    };
    let gameid = integer(Some(gameid), u64::MAX)?;
    // Non-Steam shortcuts have large game IDs and are outside this source's scope.
    if gameid == 0 || gameid > u64::from(u32::MAX) {
        return Ok(None);
    }
    Ok(Some((
        gameid,
        text(Some(player.get("gameextrainfo").ok_or(Fail::Bad)?), 500)?,
    )))
}

pub(super) fn retry_seconds(header: Option<&str>, now: Utc) -> i64 {
    let seconds = if let Some(n) = header.and_then(py_int) {
        n.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    } else if let Some(at) = header.and_then(crate::superproductivity::http_date) {
        at.micros_since(now) / 1_000_000
    } else {
        60
    };
    seconds.clamp(1, 86_400)
}

pub(super) fn game_key(appid: u64) -> String {
    format!("{GAME_PREFIX}{appid:010}")
}
pub(super) fn queue_key(appid: u64) -> String {
    format!("{QUEUE_PREFIX}{appid:010}")
}

impl Steam {
    /// The reference `_achievement_entries`.
    pub(super) fn achievement_entries<'v>(
        value: &'v Value,
        appid: u64,
        now: Utc,
        account: &str,
    ) -> R<&'v Vec<Value>> {
        let stats = value
            .get("playerstats")
            .and_then(Value::as_object)
            .ok_or(Fail::Bad)?;
        if stats.get("success") != Some(&Value::Bool(true)) {
            return Err(SourceError::degraded("steam_achievements_unavailable").into());
        }
        // Bind optional identity fields when present; AppID is fixed by our request.
        if let Some(game_id) = stats.get("gameID") {
            let id = int_u32(Some(game_id))?;
            if id == 0 || id != appid {
                return Err(Fail::Bad);
            }
        }
        if let Some(remote) = stats.get("steamID") {
            if sha_hex(&text(Some(remote), 17)?) != account {
                return Err(Fail::Bad);
            }
        }
        static EMPTY: Vec<Value> = Vec::new();
        let entries = match stats.get("achievements") {
            None => &EMPTY,
            Some(Value::Array(entries)) if entries.len() <= MAX_ACHIEVEMENTS => entries,
            _ => return Err(Fail::Bad),
        };
        let mut seen = HashSet::new();
        for item in entries {
            let item = item.as_object().ok_or(Fail::Bad)?;
            let api_name = text(item.get("apiname"), 200)?;
            let achieved = integer(item.get("achieved"), 1)?;
            if !seen.insert(api_name.clone()) || achieved > 1 {
                return Err(Fail::Bad);
            }
            match item.get("name") {
                None | Some(Value::Null) => {
                    text(Some(&Value::from(api_name.as_str())), 500)?;
                }
                Some(Value::String(s)) if py_strip(s).is_empty() => {
                    text(Some(&Value::from(api_name.as_str())), 500)?;
                }
                Some(other) => {
                    text(Some(other), 500)?;
                }
            }
            let unlocked = int_u32(Some(item.get("unlocktime").unwrap_or(&json!(0))))?;
            if unlocked as i64 > now.micros().div_euclid(1_000_000) {
                return Err(Fail::Bad);
            }
        }
        Ok(entries)
    }
}
