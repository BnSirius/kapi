// ---- validators -----------------------

use crate::common::{Check, Invalid, Need};
use crate::error::{PollError, PollResult, RunnerResult};
use crate::http::py_int;
use crate::json::as_int;
use crate::settings::err;
use kapi_model::{py_len, py_strip, Utc};
use serde_json::{Map, Value};

pub(super) fn object(value: Option<&Value>) -> Check<&Map<String, Value>> {
    value.and_then(Value::as_object).need()
}
pub(super) fn text(value: Option<&Value>, maximum: usize) -> Check<String> {
    let s = value.and_then(Value::as_str).need()?;
    if py_strip(s).is_empty() || py_len(s) > maximum {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}
pub(super) fn integer(value: Option<&Value>, minimum: i64, maximum: i64) -> Check<i64> {
    let n = value.and_then(as_int).need()?;
    if !(minimum..=maximum).contains(&n) {
        return Err(Invalid);
    }
    Ok(n)
}
pub(super) fn date(value: Option<&Value>) -> Check<Utc> {
    Utc::parse(&text(value, 64)?).map_err(|_| Invalid)
}
pub(super) fn state_date(value: Option<&Value>) -> PollResult<Utc> {
    value
        .and_then(Value::as_str)
        .and_then(|t| Utc::parse(t).ok())
        .ok_or_else(|| PollError::Other("state date".into()))
}
pub(super) fn credential(value: &Value) -> RunnerResult<String> {
    match value.as_str() {
        Some(s) if !py_strip(s).is_empty() && py_len(s) <= 512 => Ok(py_strip(s).to_owned()),
        _ => Err(err("Geçersiz Trakt uygulama bilgisi")),
    }
}

/// The reference `_media`: `(title, media object, meta)`.
pub(super) type Media<'a> = (String, &'a Map<String, Value>, Map<String, Value>);
pub(super) fn media(raw: &Value) -> Check<Media<'_>> {
    let raw = raw.as_object().need()?;
    let kind = raw.get("type").and_then(Value::as_str).need()?;
    if !["movie", "episode", "show", "season"].contains(&kind) {
        return Err(Invalid);
    }
    let media = object(raw.get(kind))?;
    let ids = object(media.get("ids"))?;
    let ident = integer(ids.get("trakt"), 1, i64::MAX)?;
    let show = if kind == "episode" || kind == "season" {
        Some(object(raw.get("show"))?)
    } else {
        None
    };
    let title = if kind == "season" {
        text(show.and_then(|s| s.get("title")), 500)?
    } else {
        text(media.get("title"), 500)?
    };
    let mut meta = Map::new();
    meta.insert("type".into(), kind.into());
    meta.insert("trakt_id".into(), ident.into());
    if kind == "show" {
        meta.insert("show".into(), title.clone().into());
    }
    if let Some(tmdb) = ids.get("tmdb").filter(|v| !v.is_null()) {
        meta.insert("tmdb_id".into(), integer(Some(tmdb), 1, i64::MAX)?.into());
    }
    if let Some(show) = show {
        meta.insert("show".into(), text(show.get("title"), 500)?.into());
        let show_ids = object(show.get("ids"))?;
        meta.insert(
            "show_trakt_id".into(),
            integer(show_ids.get("trakt"), 1, i64::MAX)?.into(),
        );
        if let Some(tmdb) = show_ids.get("tmdb").filter(|v| !v.is_null()) {
            meta.insert(
                "show_tmdb_id".into(),
                integer(Some(tmdb), 1, i64::MAX)?.into(),
            );
        }
        let season = media.get("season").or_else(|| media.get("number"));
        meta.insert("season".into(), integer(season, 0, 10000)?.into());
        if kind == "episode" {
            meta.insert(
                "episode".into(),
                integer(media.get("number"), 0, 100_000)?.into(),
            );
        }
    }
    Ok((title, media, meta))
}

pub(super) fn meta_str<'a>(meta: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    meta.get(key).and_then(Value::as_str)
}

/// `{"group:field": timestamp}`.
pub(super) fn activity(raw: &Map<String, Value>, field: &str, groups: &[&str]) -> Check<Value> {
    let mut values = Map::new();
    for group in groups {
        let found = match raw.get(*group) {
            None => None,
            Some(v) => object(Some(v))?.get(field),
        };
        if let Some(value) = found.filter(|v| !v.is_null()) {
            values.insert(
                format!("{group}:{field}"),
                date(Some(value))?.timestamp().into(),
            );
        }
    }
    Ok(Value::Object(values))
}

/// The reference `_retry_after`.
pub(super) fn retry_after(now: Utc, header: Option<&str>) -> Utc {
    if let Some(n) = header.and_then(py_int) {
        let seconds = n.clamp(1, i64::MAX as i128) as i64;
        return now.checked_add_seconds(seconds).unwrap_or(Utc::MAX);
    }
    if let Some(at) = header.and_then(crate::superproductivity::http_date) {
        let floor = now.checked_add_seconds(1).unwrap_or(Utc::MAX);
        return at.max(floor);
    }
    now.checked_add_seconds(60).unwrap_or(Utc::MAX)
}
