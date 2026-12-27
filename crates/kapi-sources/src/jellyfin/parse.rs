//! Pure URL, credential, session, and history item parsing helpers for Jellyfin.
use crate::common::stable_key;
use crate::error::{PollResult, RunnerResult};
use crate::http::{py_int, Headers};
use crate::net_policy::is_global;
use crate::selfhosted::base_url as validate_selfhosted_url;
use crate::settings::err;
use kapi_model::{py_len, py_strip, Event, Utc};
use serde_json::{json, Map, Value};
use std::net::IpAddr;
use url::{Host, Url};

use super::{INGEST_SOURCE, MAX_DURATION_S, MAX_TEXT_LEN, NAME, TICKS_PER_SECOND};

fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
fn sf(o: &Map<String, Value>, k: &str) -> Option<String> {
    let s = py_strip(o.get(k)?.as_str()?);
    (!s.is_empty()).then(|| trunc(s, MAX_TEXT_LEN))
}
pub(super) fn validate_api_key(value: &str) -> RunnerResult<String> {
    let key = py_strip(value);
    if py_len(key) > 512
        || key
            .chars()
            .any(|c| !('!'..='~').contains(&c) || matches!(c, '"' | '\\'))
    {
        return Err(err("Geçersiz API anahtarı"));
    }
    Ok(key.to_owned())
}
pub(super) fn retry_seconds(headers: &Headers) -> i64 {
    headers
        .get("retry-after")
        .as_deref()
        .and_then(py_int)
        .map_or(60, |n| n.clamp(1, 3600) as i64)
}

/// Allow `https://`, or `http://` only for loopback / private LAN hosts.
pub fn validate_base_url(raw: &str) -> RunnerResult<String> {
    let cleaned = validate_selfhosted_url(raw)?;
    let url = Url::parse(&cleaned).map_err(|_| err("Geçersiz sunucu adresi"))?;
    if url.scheme() == "http" {
        let local = match url.host() {
            Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost") || d.ends_with(".local"),
            Some(Host::Ipv4(ip)) => !is_global(IpAddr::V4(ip)),
            Some(Host::Ipv6(ip)) => !is_global(IpAddr::V6(ip)),
            None => false,
        };
        if !local {
            return Err(err("Genel adresler için HTTPS zorunlu"));
        }
    }
    Ok(cleaned)
}

/// Validate Jellyfin `user_id` against `^[0-9a-fA-F-]{16,64}$`.
pub fn validate_user_id(raw: &str) -> RunnerResult<String> {
    let s = py_strip(raw);
    if !(16..=64).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(err("Geçersiz Jellyfin kullanıcı kimliği"));
    }
    Ok(s.to_owned())
}

fn extract_artist(item: &Map<String, Value>) -> Option<String> {
    item.get("Artists")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(py_strip)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .map(|s| trunc(&s, MAX_TEXT_LEN))
        .or_else(|| sf(item, "AlbumArtist"))
}

fn extract_provider_ids(item: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in item
        .get("ProviderIds")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let Some(val) = v.as_str().map(py_strip).filter(|s| !s.is_empty()) {
            let key = k.to_ascii_lowercase();
            if matches!(key.as_str(), "tmdb" | "imdb" | "tvdb" | "musicbrainztrack") {
                out.insert(key, json!(trunc(val, 64)));
            }
        }
    }
    out
}

pub(super) fn session_item(
    item: &Map<String, Value>,
    music: bool,
    video: bool,
    now: Utc,
) -> Option<(&'static str, Value)> {
    let title = sf(item, "Name")?;
    match item.get("Type").and_then(Value::as_str).unwrap_or("") {
        "Audio" if music => Some((
            "listening",
            json!({"artist": extract_artist(item).unwrap_or_else(|| "Unknown Artist".into()), "title": title, "album": sf(item, "Album"), "since": now.json()}),
        )),
        "Movie" if video => Some((
            "watching",
            json!({"title": title, "type": "movie", "since": now.json()}),
        )),
        "Episode" if video => Some((
            "watching",
            json!({"title": title, "type": "episode", "show": sf(item, "SeriesName"), "season": item.get("ParentIndexNumber").and_then(Value::as_i64).filter(|&n| n >= 0), "episode_number": item.get("IndexNumber").and_then(Value::as_i64).filter(|&n| n >= 0), "since": now.json()}),
        )),
        _ => None,
    }
}

pub(super) fn history_event(
    item: &Map<String, Value>,
    device_id: &str,
    music: bool,
    video: bool,
) -> PollResult<Option<Event>> {
    let kind = item.get("Type").and_then(Value::as_str).unwrap_or("");
    let (ev_type, ok) = match kind {
        "Movie" | "Episode" => ("watch", video),
        "Audio" => ("listen", music),
        _ => return Ok(None),
    };
    let (Some(title), Some(Ok(played_at))) = (
        sf(item, "Name"),
        item.get("UserData")
            .and_then(|u| u.get("LastPlayedDate"))
            .and_then(Value::as_str)
            .map(Utc::parse),
    ) else {
        return Ok(None);
    };
    if !ok {
        return Ok(None);
    }
    let item_id = item
        .get("Id")
        .and_then(Value::as_str)
        .map(py_strip)
        .unwrap_or("");
    let pids = extract_provider_ids(item);
    let dur = item
        .get("RunTimeTicks")
        .and_then(Value::as_i64)
        .filter(|&t| t > 0)
        .map(|t| t / TICKS_PER_SECOND)
        .filter(|&s| (1..=MAX_DURATION_S).contains(&s));
    let subtitle = match kind {
        "Audio" => extract_artist(item)
            .map(Value::String)
            .unwrap_or(Value::Null),
        "Episode" => sf(item, "SeriesName")
            .map(Value::String)
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let hash = stable_key(&json!([
        NAME,
        ev_type,
        item_id,
        played_at.timestamp(),
        pids
    ]))?;
    let mut meta = Map::from_iter([
        ("collector".into(), json!(NAME)),
        ("jellyfin_type".into(), json!(kind.to_ascii_lowercase())),
    ]);
    if !item_id.is_empty() {
        meta.insert("item_id".into(), json!(item_id));
    }
    if !pids.is_empty() {
        meta.insert("provider_ids".into(), Value::Object(pids.clone()));
        for k in ["tmdb", "imdb"] {
            if let Some(v) = pids.get(k) {
                meta.insert(format!("{k}_id"), v.clone());
            }
        }
    }
    let genres: Vec<String> = item
        .get("Genres")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| trunc(py_strip(s), 64))
        .filter(|s| !s.is_empty())
        .take(10)
        .collect();
    if !genres.is_empty() {
        meta.insert("genres".into(), json!(genres));
    }
    if kind == "Audio" {
        if let Some(a) = extract_artist(item) {
            meta.insert("artist".into(), json!(a));
        }
        if let Some(al) = sf(item, "Album") {
            meta.insert("album".into(), json!(al));
        }
    }
    let mut val = json!({"kind": if dur.is_some() { "span" } else { "instant" }, "type": ev_type, "source": INGEST_SOURCE, "device_id": device_id, "dedup_key": format!("{INGEST_SOURCE}:jellyfin:{hash}"), "title": title, "subtitle": subtitle, "started_at": played_at.json(), "meta": meta});
    if let Some(d) = dur {
        val["duration_s"] = json!(d);
    }
    Ok(Some(Event::from_value(&val)?))
}
