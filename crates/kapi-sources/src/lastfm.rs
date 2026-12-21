//! Read-only Last.fm scrobbles and first-observed current track; no enrichment.
use crate::backfill::{self, Rules};
use crate::common::{
    from_unix, initial_state, listen_event, load_state, save_state, save_state_in, stable_key,
    state_int, state_time, unix_seconds, Check, Invalid, Need, Parse,
};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::{exchange, BoxFuture, Method, ReadError, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{casefold, py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

pub const STATE_KEY: &str = "source:lastfm:state";
pub const SECRET_NAME: &str = "source:lastfm:api_key";
const MAX_HISTORY_PAGES: usize = 4;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";

type Track = (String, String, Option<String>);

#[derive(Default)]
pub struct LastFm {
    generation: AtomicU64,
    now: Mutex<Option<(Track, Utc)>>,
}

impl LastFm {
    pub fn new() -> Self {
        Self::default()
    }
}

// ---- wire parsing --------------------------------------------------------------------

/// Last.fm numbers arrive as JSON ints or ≤12-digit ASCII digit strings.
fn number(value: &Value) -> Check<i64> {
    let number = match value {
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            as_int(value).unwrap_or(i64::MAX) // u64 beyond i64 can only be out of range
        }
        Value::String(s)
            if s.is_ascii()
                && !s.is_empty()
                && s.len() <= 12
                && s.bytes().all(|b| b.is_ascii_digit()) =>
        {
            s.parse().map_err(|_| Invalid)?
        }
        _ => return Err(Invalid),
    };
    (number >= 0).then_some(number).need()
}

fn text(value: &Value, optional: bool) -> Check<String> {
    let value = match value {
        Value::Object(map) => map.get("#text").unwrap_or(&Value::Null),
        other => other,
    };
    let s = value.as_str().need()?;
    if py_len(s) > 500 || (!optional && py_strip(s).is_empty()) {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}

fn error_code(code: i64) -> (&'static str, bool, bool) {
    match code {
        10 => ("lastfm_invalid_key", false, false),
        6 => ("lastfm_user_not_found", false, false),
        29 => ("lastfm_rate_limited", false, true),
        8 | 16 => ("lastfm_unavailable", true, false),
        _ => ("lastfm_api_error", false, false),
    }
}

fn entries(value: &Value) -> Result<(&Map<String, Value>, Vec<&Value>), Parse> {
    let object = value.as_object().need()?;
    if let Some(code) = object.get("error") {
        let (reason, unreachable, degraded) = error_code(number(code)?);
        return Err(Parse::Source(SourceError::with(
            reason,
            unreachable,
            degraded,
        )));
    }
    let recent = object.get("recenttracks").need()?.as_object().need()?;
    let track = recent.get("track").need()?;
    let list = match track {
        Value::Object(_) => vec![track],
        Value::Array(items) => items.iter().collect(),
        _ => return Err(Invalid.into()),
    };
    if list.len() > 201 {
        return Err(Invalid.into());
    }
    Ok((recent, list))
}

fn nowplaying(entry: &Map<String, Value>) -> Check<bool> {
    match entry.get("@attr") {
        None => Ok(false),
        Some(Value::Object(attr)) => {
            Ok(attr.get("nowplaying").and_then(Value::as_str) == Some("true"))
        }
        Some(_) => Err(Invalid),
    }
}

struct Page {
    tracks: Vec<(Track, Utc)>,
    live: Option<Track>,
    page: i64,
}
struct PageFull {
    page: Page,
    pages: i64,
}

fn parse_page(value: &Value) -> Result<PageFull, Parse> {
    let (recent, list) = entries(value)?;
    let attr = recent.get("@attr").need()?.as_object().need()?;
    let page = number(attr.get("page").need()?)?;
    let pages = number(attr.get("totalPages").need()?)?;
    if !(1 <= page && page <= pages.max(1)) || pages > 1_000_000 {
        return Err(Invalid.into());
    }
    let (mut tracks, mut live) = (Vec::new(), None);
    for entry in list {
        let entry = entry.as_object().need()?;
        let artist = text(entry.get("artist").need()?, false)?;
        let title = text(entry.get("name").need()?, false)?;
        let album = match entry.get("album") {
            None | Some(Value::Null) => None,
            Some(value) => Some(text(value, true)?).filter(|a| !a.is_empty()),
        };
        let track = (artist, title, album);
        if nowplaying(entry)? {
            if live.is_some() {
                return Err(Invalid.into());
            }
            live = Some(track);
        } else {
            let uts = number(
                entry
                    .get("date")
                    .need()?
                    .as_object()
                    .need()?
                    .get("uts")
                    .need()?,
            )?;
            tracks.push((track, from_unix(uts)?));
        }
    }
    Ok(PageFull {
        page: Page { tracks, live, page },
        pages,
    })
}

fn connection_result(value: &Value) -> Result<Value, Parse> {
    let (_, list) = entries(value)?;
    let (mut latest, mut live): (Option<Utc>, bool) = (None, false);
    for entry in list {
        let entry = entry.as_object().need()?;
        if nowplaying(entry)? {
            live = true;
        } else if let Some(date) = entry.get("date").filter(|d| !d.is_null()) {
            // `entry["date"].get("uts")`
            let date = date.as_object().need()?;
            if let Some(uts) = date.get("uts").filter(|u| !u.is_null()) {
                let at = from_unix(number(uts)?)?;
                latest = Some(latest.map_or(at, |l| l.max(at)));
            }
        }
    }
    Ok(json!({
        "ok": true,
        "reason": if latest.is_some() { Value::Null } else { json!("lastfm_no_scrobbles") },
        "has_history": latest.is_some(),
        "latest_at": latest.map(Utc::timestamp),
        "now_playing": live,
    }))
}

// ---- request -------------------------------------------------------------------------

struct Env<'a> {
    db: &'a Database,
    settings: &'a Settings,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
}

fn check_active(ctx: &SourceContext) -> PollResult {
    if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
        return Err(PollError::Suspended);
    }
    Ok(())
}

impl LastFm {
    async fn request<T>(
        &self,
        env: &Env<'_>,
        ctx: Option<&SourceContext>,
        params: &[(&str, String)],
        parse: impl FnOnce(&Value) -> Result<T, Parse>,
    ) -> PollResult<T> {
        if let Some(ctx) = ctx {
            check_active(ctx)?;
        }
        // One request per second, including live reads; each round is bounded.
        (env.sleep)(1).await;
        if let Some(ctx) = ctx {
            check_active(ctx)?;
        }
        let key = match (ctx.is_none(), env.settings.secrets.get("api_key")) {
            (true, Some(candidate)) => Some(candidate.clone()),
            _ => env.db.secret(SECRET_NAME)?.map(|s| s.to_string()),
        };
        let Some(key) = key else {
            return Err(SourceError::new("lastfm_key_missing").into());
        };
        let mut query: Vec<(String, String)> = vec![
            ("method".into(), "user.getRecentTracks".into()),
            ("format".into(), "json".into()),
            ("extended".into(), "0".into()),
            ("api_key".into(), key),
            ("user".into(), env.settings.str("username").to_owned()),
            ("limit".into(), "200".into()),
        ];
        for (name, value) in params {
            match query.iter_mut().find(|(k, _)| k == name) {
                Some(slot) => slot.1 = value.clone(),
                None => query.push(((*name).to_owned(), value.clone())),
            }
        }
        let mut url = Url::parse(ENDPOINT).map_err(|_| PollError::Other("url".into()))?;
        url.query_pairs_mut().extend_pairs(query);
        let user_agent = format!("kapi/{}", crate::VERSION);
        let request = Request::new(Method::Get, url, &[("user-agent", &user_agent)]);
        let failed: Result<T, (&str, bool, bool)> =
            match exchange(env.transport.as_ref(), request, MAX_RESPONSE_BYTES, |s| {
                s == 200
            })
            .await
            {
                Err(_) => Err(("lastfm_unavailable", true, false)),
                Ok(exchange) => match exchange.status {
                    429 => Err(("lastfm_rate_limited", false, true)),
                    s if s >= 500 => Err(("lastfm_unavailable", true, false)),
                    200 => match exchange.body {
                        Some(Ok(raw)) => match parse_unique(&raw) {
                            Ok(value) => match parse(&value) {
                                Ok(result) => Ok(result),
                                Err(Parse::Source(e)) => {
                                    Err((leak(&e.reason), e.unreachable, e.degraded))
                                }
                                Err(Parse::Invalid) => {
                                    Err(("lastfm_invalid_response", false, false))
                                }
                            },
                            Err(()) => Err(("lastfm_invalid_response", false, false)),
                        },
                        Some(Err(ReadError::Rejected | ReadError::Transport)) | None => {
                            Err(("lastfm_invalid_response", false, false))
                        }
                    },
                    _ => Err(("lastfm_http_error", false, false)),
                },
            };
        if let Some(ctx) = ctx {
            check_active(ctx)?;
        }
        failed.map_err(|(reason, unreachable, degraded)| {
            SourceError::with(reason, unreachable, degraded).into()
        })
    }
}

/// Error codes are chosen by this module, so they are always one of a few literals.
fn leak(reason: &str) -> &'static str {
    match reason {
        "lastfm_invalid_key" => "lastfm_invalid_key",
        "lastfm_user_not_found" => "lastfm_user_not_found",
        "lastfm_rate_limited" => "lastfm_rate_limited",
        "lastfm_unavailable" => "lastfm_unavailable",
        _ => "lastfm_api_error",
    }
}

// ---- source --------------------------------------------------------------------------

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
struct Pending {
    from: i64,
    to: i64,
    page: i64,
}

impl LastFm {
    fn set_now(&self, ctx: &SourceContext, track: Option<Track>) -> PollResult {
        let Some(track) = track else {
            self.clear_now(&ctx.ingest);
            return Ok(());
        };
        let since = {
            let mut now = lock(&self.now);
            match now.as_ref() {
                Some((current, since)) if *current == track => *since,
                _ => {
                    let since = ctx.now();
                    *now = Some((track.clone(), since));
                    since
                }
            }
        };
        let (artist, title, album) = track;
        ctx.ingest.set_now(
            "listening",
            "lastfm",
            Some(&json!({"artist": artist, "title": title, "album": album, "since": since.json()})),
        )?;
        Ok(())
    }

    fn events(
        &self,
        ctx: &SourceContext,
        tracks: &[(Track, Utc)],
        since: Utc,
        pending: &Pending,
    ) -> PollResult<Vec<Event>> {
        let identity = kapi_store::device::device_id(&ctx.db)?;
        let username = casefold(ctx.settings.str("username"));
        let mut events = Vec::new();
        for ((artist, title, album), at) in tracks {
            let seconds = unix_seconds(*at);
            if *at < since || !(pending.from <= seconds && seconds <= pending.to) {
                continue;
            }
            let key = stable_key(&json!([username, seconds, artist, title]))?;
            events.push(listen_event(
                "lastfm",
                &identity,
                &format!("lastfm:{key}"),
                title,
                artist,
                album.as_deref(),
                *at,
                None,
            )?);
        }
        Ok(events)
    }

    fn save(
        &self,
        ctx: &SourceContext,
        since: Utc,
        watermark: i64,
        pending: Option<&Pending>,
    ) -> PollResult {
        let mut state = json!({"collect_since": since.timestamp(), "watermark": watermark});
        if let Some(p) = pending {
            state["pending"] = json!({"from": p.from, "to": p.to, "page": p.page});
        }
        save_state(&ctx.db, STATE_KEY, &state)?;
        Ok(())
    }
}

impl Source for LastFm {
    fn name(&self) -> &'static str {
        "lastfm"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["username", "api_key"]
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "username",
                "api_key",
                "poll_seconds",
                backfill::MODE_KEY,
                backfill::DAYS_KEY,
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let username = f.string("username", "", 15)?;
        if !username.is_empty()
            && (!(2..=15).contains(&py_len(&username))
                || !username.is_ascii()
                || username
                    .chars()
                    .any(|c| !(c.is_alphanumeric() || c == '_' || c == '-')))
        {
            return Err(err("Geçersiz Last.fm kullanıcı adı"));
        }
        let api_key = f.secret("api_key")?;
        if let Some(key) = &api_key {
            if key.chars().count() != 32 || !key.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(err("Geçersiz Last.fm API anahtarı"));
            }
        }
        let poll = f.integer("poll_seconds", 30, 15, 300)?;
        let (mode, days) = backfill::validate(&f, Rules::MUSIC)?;
        if enabled && username.is_empty() {
            return Err(err("Last.fm kullanıcı adı gerekli"));
        }
        let mut settings = Settings::default();
        settings.values.insert("enabled".into(), enabled.into());
        settings.values.insert("username".into(), username.into());
        settings.values.insert("poll_seconds".into(), poll.into());
        backfill::insert(&mut settings, mode, days);
        if let Some(key) = api_key {
            settings.secrets.insert("api_key".into(), key);
        }
        Ok(settings)
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert("api_key_set".into(), db.has_secret(SECRET_NAME)?.into());
        Ok(Value::Object(values))
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(key) = new.secrets.remove("api_key") {
            c.set_secret(SECRET_NAME, &key)?;
        }
        let request = backfill::requested(new);
        if new.enabled()
            && (!old.enabled()
                || casefold(old.str("username")) != casefold(new.str("username"))
                || request != backfill::Request::None)
        {
            let start = backfill::start(c, "lastfm", request, now)?.unwrap_or(now);
            save_state_in(c, STATE_KEY, &initial_state(start))?;
            backfill::reset(new);
        }
        Ok(ConfigureEffects::default())
    }

    fn clear_now(&self, ingest: &Ingest) {
        *lock(&self.now) = None;
        let _ = ingest.clear_now_if_source("listening", "lastfm");
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("lastfm")?;
        self.clear_now(ingest);
        Ok(count)
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.clear_now(&ctx.ingest);
                return Ok(());
            }
            let generation = self.generation.load(Ordering::SeqCst);
            let now = ctx.now();
            let env = Env {
                db: &ctx.db,
                settings: &ctx.settings,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
            };
            let mut state = match load_state(&ctx.db, STATE_KEY)? {
                Some(Value::Object(map)) => map,
                Some(_) => return Err(PollError::Other("state".into())),
                None => {
                    let state = initial_state(now);
                    save_state(&ctx.db, STATE_KEY, &state)?;
                    state.as_object().cloned().unwrap_or_default()
                }
            };
            let since = state_time(&state, "collect_since")?;
            let mut watermark = state_int(&state, "watermark")?;
            let mut pending: Option<Pending> = match state.get("pending") {
                None => None,
                Some(p) => {
                    let p = p
                        .as_object()
                        .ok_or_else(|| PollError::Other("pending".into()))?;
                    Some(Pending {
                        from: state_int(p, "from")?,
                        to: state_int(p, "to")?,
                        page: state_int(p, "page")?,
                    })
                }
            };
            let live = self
                .request(&env, Some(ctx), &[], |v| parse_page(v).map(|p| p.page.live))
                .await?;
            // The generation check and the writes it protects are one critical section
            // against purge / settings / stop (`Database::exclusive`).
            let current = ctx.db.exclusive(|| -> PollResult<bool> {
                if generation != self.generation.load(Ordering::SeqCst) || !ctx.is_active() {
                    return Ok(false);
                }
                self.set_now(ctx, live)?;
                if pending.is_none() {
                    // Revisit five minutes for delayed submissions; dedup absorbs repeats.
                    let created = Pending {
                        from: unix_seconds(since).max(watermark - 300),
                        to: unix_seconds(now),
                        page: 1,
                    };
                    self.save(ctx, since, watermark, Some(&created))?;
                    pending = Some(created);
                }
                Ok(true)
            })?;
            if !current {
                return Ok(());
            }
            state.clear();
            for _ in 0..MAX_HISTORY_PAGES {
                let Some(current) = pending.clone() else {
                    break;
                };
                let params = [
                    ("from", (current.from - 1).max(0).to_string()),
                    ("to", (current.to + 1).to_string()),
                    ("page", current.page.to_string()),
                ];
                let full = self.request(&env, Some(ctx), &params, parse_page).await?;
                let outcome = ctx.db.exclusive(|| -> PollResult<bool> {
                    if generation != self.generation.load(Ordering::SeqCst) || !ctx.is_active() {
                        return Ok(false);
                    }
                    if full.page.page != current.page {
                        return Err(SourceError::new("lastfm_invalid_response").into());
                    }
                    ctx.ingest.submit_events(&self.events(
                        ctx,
                        &full.page.tracks,
                        since,
                        &current,
                    )?)?;
                    if full.page.page >= full.pages {
                        watermark = current.to;
                        pending = None;
                    } else {
                        pending = Some(Pending {
                            page: current.page + 1,
                            ..current
                        });
                    }
                    self.save(ctx, since, watermark, pending.as_ref())?;
                    Ok(true)
                })?;
                if !outcome {
                    return Ok(());
                }
                if pending.is_none() {
                    break;
                }
            }
            let catching_up = pending.is_some();
            let status = SourceStatus::new(
                "lastfm",
                true,
                if catching_up {
                    State::Degraded
                } else {
                    State::Ok
                },
            )
            .last_sync(now);
            ctx.publish(if catching_up {
                status.reason("lastfm_backfill_pending")
            } else {
                status
            });
            Ok(())
        })
    }

    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_now(&ctx.ingest) })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let failed = |reason: &str| {
                json!({"ok": false, "reason": reason, "has_history": false,
                       "latest_at": null, "now_playing": false})
            };
            if ctx.settings.str("username").is_empty() {
                return Ok(failed("lastfm_user_not_found"));
            }
            let env = Env {
                db: &ctx.db,
                settings: &ctx.settings,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
            };
            match self
                .request(&env, None, &[("limit", "1".into())], connection_result)
                .await
            {
                Ok(result) => Ok(result),
                Err(PollError::Source(e)) => Ok(failed(&e.reason)),
                Err(PollError::Suspended) => Err(RunnerError::value("Kaynak durduruldu")),
                Err(PollError::Other(m)) => Err(RunnerError::value(&m)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_with_album(album: Option<Value>) -> Value {
        let mut track = json!({
            "artist": {"#text": "Fixture Artist"},
            "name": "Fixture Track",
            "date": {"uts": "1700000000"},
        });
        if let Some(value) = album {
            track["album"] = value;
        }
        json!({
            "recenttracks": {
                "@attr": {"page": "1", "totalPages": "1"},
                "track": [track],
            }
        })
    }

    #[test]
    fn null_or_absent_album_becomes_none() {
        for album in [
            None,
            Some(Value::Null),
            Some(json!("")),
            Some(json!({"#text": ""})),
        ] {
            let parsed = parse_page(&page_with_album(album)).unwrap();
            assert_eq!(parsed.page.tracks.len(), 1);
            assert_eq!(parsed.page.tracks[0].0 .2, None);
        }
        let parsed = parse_page(&page_with_album(Some(json!({"#text": "Album"})))).unwrap();
        assert_eq!(parsed.page.tracks[0].0 .2.as_deref(), Some("Album"));
        assert!(matches!(
            parse_page(&page_with_album(Some(json!(123)))),
            Err(Parse::Invalid)
        ));
    }
}
