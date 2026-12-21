//! Bounded, public ListenBrainz listens; no account credentials or enrichment.
use crate::backfill::{self, Rules};
use crate::common::{
    from_unix, initial_state, listen_event, load_state, pause_epoch, save_state, save_state_in,
    stable_key, state_int, state_time, unix_seconds, Check, Invalid, Need,
};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::{exchange, quote, BoxFuture, Headers, Method, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const STATE_KEY: &str = "source:listenbrainz:state";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HISTORY_PAGES: usize = 4;
const PAGE_SIZE: usize = 1000;
const ROUND_TIMEOUT: Duration = Duration::from_secs(25);

type Track = (String, String, Option<String>);
type Listens = Vec<(Track, Option<i64>)>;

#[derive(Default)]
pub struct ListenBrainz {
    generation: AtomicU64,
    now: Mutex<Option<(Track, Utc)>>,
    poll_lock: tokio::sync::Mutex<()>,
    http_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
}

impl ListenBrainz {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- settings validators ---------------------------------------------------------------

fn is_cc(c: char) -> bool {
    c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c)
}

/// `kapi/<version> (<https url | local@domain>)` (`_CONTACT.fullmatch`).
fn contact_ok(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("kapi/") else {
        return false;
    };
    let version_len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .unwrap_or(rest.len());
    let (version, rest) = rest.split_at(version_len);
    if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let Some(inner) = rest.strip_prefix(" (").and_then(|r| r.strip_suffix(')')) else {
        return false;
    };
    let plain = |s: &str, extra: bool| {
        !s.is_empty()
            && !s
                .chars()
                .any(|c| c.is_whitespace() || c == '(' || c == ')' || (extra && c == '@'))
    };
    if inner
        .strip_prefix("https://")
        .is_some_and(|r| plain(r, false))
    {
        return true;
    }
    inner
        .split_once('@')
        .is_some_and(|(local, domain)| plain(local, true) && plain(domain, true))
}

// ---- wire parsing ----------------------------------------------------------------------

fn text(value: Option<&Value>, optional: bool) -> Check<String> {
    let s = value.and_then(Value::as_str).need()?;
    if py_len(s) > 500 || (!optional && py_strip(s).is_empty()) {
        return Err(Invalid);
    }
    if s.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err(Invalid);
    }
    Ok(py_strip(s).to_owned())
}

/// Parsed listens; history rows carry their `listened_at`.
fn parse(data: &Value, live: bool) -> Check<Vec<(Track, Option<i64>)>> {
    let payload = data
        .as_object()
        .need()?
        .get("payload")
        .need()?
        .as_object()
        .need()?;
    let entries = payload.get("listens").need()?.as_array().need()?;
    if entries.len() > if live { 1 } else { PAGE_SIZE } {
        return Err(Invalid);
    }
    let count = payload
        .get("count")
        .filter(|c| c.is_i64() || c.is_u64())
        .need()?;
    if as_int(count) != Some(entries.len() as i64) {
        return Err(Invalid);
    }
    if live && payload.get("playing_now") != Some(&Value::Bool(true)) {
        return Err(Invalid);
    }
    let mut result = Vec::new();
    let mut previous: Option<i64> = None;
    for entry in entries {
        let entry = entry.as_object().need()?;
        let meta = entry.get("track_metadata").need()?.as_object().need()?;
        let track = (
            text(meta.get("artist_name"), false)?,
            text(meta.get("track_name"), false)?,
            match meta.get("release_name") {
                None | Some(Value::Null) => None,
                Some(value) => Some(text(Some(value), true)?).filter(|a| !a.is_empty()),
            },
        );
        if live {
            if entry.contains_key("listened_at") {
                return Err(Invalid);
            }
            result.push((track, None));
        } else {
            let at = entry
                .get("listened_at")
                .filter(|v| v.is_i64() || v.is_u64())
                .and_then(as_int)
                .need()?;
            if !(0..=253_402_300_799).contains(&at) || previous.is_some_and(|p| at > p) {
                return Err(Invalid);
            }
            previous = Some(at);
            result.push((track, Some(at)));
        }
    }
    Ok(result)
}

/// The reference `float(text)` for header values.
fn py_float(text: &str) -> Option<f64> {
    let text = text.trim();
    let cleaned: String = if text.contains('_') {
        let bytes = text.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            if *b == b'_'
                && !(i > 0
                    && i + 1 < bytes.len()
                    && bytes[i - 1].is_ascii_digit()
                    && bytes[i + 1].is_ascii_digit())
            {
                return None;
            }
        }
        text.replace('_', "")
    } else {
        text.to_owned()
    };
    cleaned.parse::<f64>().ok()
}

/// `X-RateLimit-Reset-In` clamped to 1..=86400 seconds (60 when absent/invalid).
fn reset_in(headers: &Headers) -> f64 {
    let seconds = headers
        .get("x-ratelimit-reset-in")
        .map_or(Some(60.0), |h| py_float(&h))
        .filter(|s| s.is_finite())
        .unwrap_or(60.0);
    seconds.clamp(1.0, 86400.0)
}

// ---- request ---------------------------------------------------------------------------

struct Env<'a> {
    settings: &'a Settings,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
}

struct Guard {
    generation: u64,
    epoch: i64,
}

impl ListenBrainz {
    fn ready(&self, ctx: &SourceContext, guard: &Guard) -> PollResult {
        if guard.generation != self.generation.load(Ordering::SeqCst)
            || !ctx.is_active()
            || !ctx.settings.enabled()
            || ctx.ingest.is_paused()?
            || pause_epoch(&ctx.db)? != guard.epoch
        {
            return Err(PollError::Suspended);
        }
        Ok(())
    }

    async fn request(
        &self,
        env: &Env<'_>,
        guarded: Option<(&SourceContext, &Guard)>,
        endpoint: &str,
        params: &[(&str, i64)],
    ) -> PollResult<Vec<(Track, Option<i64>)>> {
        let _http = self.http_lock.lock().await;
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        if lock(&self.retry_at).is_some_and(|at| (env.clock)() < at) {
            return Err(SourceError::degraded("listenbrainz_rate_limited").into());
        }
        (env.sleep)(1).await;
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        let mut url = Url::parse(&format!(
            "https://api.listenbrainz.org/1/user/{}/{}",
            quote(env.settings.str("username")),
            endpoint
        ))
        .map_err(|_| PollError::Other("url".into()))?;
        if !params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(params.iter().map(|(k, v)| (*k, v.to_string())));
        }
        let agent = match env.settings.str("user_agent") {
            "" => crate::media::DEFAULT_AGENT.to_owned(),
            custom => custom.to_owned(),
        };
        let request = Request::new(Method::Get, url, &[("user-agent", &agent)]);
        let mut retry: Option<f64> = None;
        let outcome: Result<Listens, (&'static str, bool, bool)> =
            match exchange(env.transport.as_ref(), request, MAX_RESPONSE_BYTES, |s| {
                s == 200
            })
            .await
            {
                Err(_) => Err(("listenbrainz_unavailable", true, false)),
                Ok(ex) => match ex.status {
                    429 => {
                        retry = Some(reset_in(&ex.headers));
                        Err(("listenbrainz_rate_limited", false, true))
                    }
                    404 => Err(("listenbrainz_user_not_found", false, false)),
                    s if s >= 500 => Err(("listenbrainz_unavailable", true, false)),
                    200 => {
                        if ex.headers.get("x-ratelimit-remaining").as_deref() == Some("0") {
                            retry = Some(reset_in(&ex.headers));
                        }
                        let invalid = ("listenbrainz_invalid_response", false, false);
                        match ex.body {
                            Some(Ok(raw)) => match parse_unique(&raw)
                                .map_err(|_| Invalid)
                                .and_then(|v| parse(&v, endpoint == "playing-now"))
                            {
                                Ok(result) => {
                                    let limit = params
                                        .iter()
                                        .find(|(k, _)| *k == "count")
                                        .map_or(PAGE_SIZE as i64, |(_, v)| *v);
                                    if result.len() as i64 > limit {
                                        Err(invalid)
                                    } else {
                                        Ok(result)
                                    }
                                }
                                Err(Invalid) => Err(invalid),
                            },
                            _ => Err(invalid),
                        }
                    }
                    _ => Err(("listenbrainz_http_error", false, false)),
                },
            };
        if let Some((ctx, guard)) = guarded {
            self.ready(ctx, guard)?;
        }
        if let Some(seconds) = retry {
            *lock(&self.retry_at) = (env.clock)().checked_add_micros((seconds * 1e6) as i64);
        }
        outcome.map_err(|(reason, unreachable, degraded)| {
            SourceError::with(reason, unreachable, degraded).into()
        })
    }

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
            "listenbrainz",
            Some(&json!({"artist": artist, "title": title, "album": album, "since": since.json()})),
        )?;
        Ok(())
    }

    fn events(
        &self,
        ctx: &SourceContext,
        tracks: &[(Track, Option<i64>)],
        since: Utc,
        from: i64,
        to: i64,
    ) -> PollResult<Vec<Event>> {
        let identity = kapi_store::device::device_id(&ctx.db)?;
        let username = ctx.settings.str("username");
        let mut events = Vec::new();
        for ((artist, title, album), at) in tracks {
            let at = at.ok_or_else(|| PollError::Other("listened_at".into()))?;
            let moment = from_unix(at)?;
            if moment < since || !(from <= at && at <= to) {
                continue;
            }
            let key = stable_key(&json!([username, at, artist, title, album]))?;
            events.push(listen_event(
                "listenbrainz",
                &identity,
                &format!("listenbrainz:{key}"),
                title,
                artist,
                album.as_deref(),
                moment,
                None,
            )?);
        }
        Ok(events)
    }
}

// ---- source ----------------------------------------------------------------------------

#[derive(Clone)]
struct Pending {
    from: i64,
    to: i64,
    max_ts: i64,
}

fn save(ctx: &SourceContext, since: Utc, watermark: i64, pending: Option<&Pending>) -> PollResult {
    let mut state = json!({"collect_since": since.timestamp(), "watermark": watermark});
    if let Some(p) = pending {
        state["pending"] = json!({"from": p.from, "to": p.to, "max_ts": p.max_ts});
    }
    save_state(&ctx.db, STATE_KEY, &state)?;
    Ok(())
}

impl Source for ListenBrainz {
    fn name(&self) -> &'static str {
        "listenbrainz"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["username", "user_agent"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "listenbrainz_unavailable"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "username",
                "poll_seconds",
                backfill::MODE_KEY,
                backfill::DAYS_KEY,
                "user_agent",
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let raw = f.string("username", "", 64)?;
        let bad = || err("Geçersiz ListenBrainz kullanıcı adı");
        if raw.chars().any(|c| is_cc(c) || "/\\?#".contains(c)) {
            return Err(bad());
        }
        let username = py_strip(&raw).to_owned();
        if username == "." || username == ".." {
            return Err(bad());
        }
        let poll = f.integer("poll_seconds", 30, 15, 300)?;
        let (mode, days) = backfill::validate(&f, Rules::MUSIC)?;
        let agent = f.string("user_agent", "", 256)?;
        if !agent.is_empty()
            && (!agent.is_ascii()
                || agent.bytes().any(|b| b < 32 || b == 127)
                || !contact_ok(&agent))
        {
            return Err(err("Geçersiz User-Agent"));
        }
        if enabled && username.is_empty() {
            return Err(err("ListenBrainz kullanıcı adı gerekli"));
        }
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("username", username.into()),
            ("poll_seconds", poll.into()),
            ("user_agent", agent.into()),
        ] {
            settings.values.insert(k.into(), v);
        }
        backfill::insert(&mut settings, mode, days);
        Ok(settings)
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let request = backfill::requested(new);
        if new.enabled()
            && (!old.enabled()
                || old.str("username") != new.str("username")
                || request != backfill::Request::None)
        {
            let start = backfill::start(c, "listenbrainz", request, now)?.unwrap_or(now);
            save_state_in(c, STATE_KEY, &initial_state(start))?;
            backfill::reset(new);
        }
        *lock(&self.retry_at) = None;
        Ok(ConfigureEffects::default())
    }

    fn clear_now(&self, ingest: &Ingest) {
        *lock(&self.now) = None;
        let _ = ingest.clear_now_if_source("listening", "listenbrainz");
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("listenbrainz")?;
        self.clear_now(ingest);
        Ok(count)
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let guard = Guard {
                generation: self.generation.load(Ordering::SeqCst),
                epoch: pause_epoch(&ctx.db)?,
            };
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.clear_now(&ctx.ingest);
                return Ok(());
            }
            self.ready(ctx, &guard)?;
            let now = ctx.now();
            let state = match load_state(&ctx.db, STATE_KEY)? {
                Some(Value::Object(map)) => map,
                Some(_) => return Err(PollError::Other("state".into())),
                None => initial_state(now).as_object().cloned().unwrap_or_default(),
            };
            let since = state_time(&state, "collect_since")?;
            let mut watermark = state_int(&state, "watermark")?;
            let mut pending = match state.get("pending") {
                None => None,
                Some(p) => {
                    let p = p
                        .as_object()
                        .ok_or_else(|| PollError::Other("pending".into()))?;
                    Some(Pending {
                        from: state_int(p, "from")?,
                        to: state_int(p, "to")?,
                        max_ts: state_int(p, "max_ts")?,
                    })
                }
            };
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                settings: &ctx.settings,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock,
            };
            let round = async {
                let live = self
                    .request(&env, Some((ctx, &guard)), "playing-now", &[])
                    .await?;
                // Readiness check and the writes it protects are one critical section:
                // purge/settings/stop cannot slip in between.
                ctx.db.exclusive(|| -> PollResult {
                    self.ready(ctx, &guard)?;
                    self.set_now(ctx, live.into_iter().next().map(|(t, _)| t))?;
                    if pending.is_none() {
                        let created = Pending {
                            from: unix_seconds(since).max(watermark - 300),
                            to: unix_seconds(now),
                            max_ts: unix_seconds(now) + 1,
                        };
                        save(ctx, since, watermark, Some(&created))?;
                        pending = Some(created);
                    }
                    Ok(())
                })?;
                for _ in 0..MAX_HISTORY_PAGES {
                    let Some(current) = pending.clone() else {
                        break;
                    };
                    // Most polls need only the five-minute overlap, not the user's latest
                    // thousand historical listens every time.
                    // `from == 0` (backfill "all"): a `min_ts`-only request is answered with the
                    // OLDEST page of the account, so the whole history is walked from the newest
                    // end with `max_ts`, exactly like every later page.
                    let first_page = current.max_ts == current.to + 1 && current.from > 0;
                    let min_ts = (current.from - 1).max(0);
                    let params = if first_page {
                        [("count", PAGE_SIZE as i64), ("min_ts", min_ts)]
                    } else {
                        [("count", PAGE_SIZE as i64), ("max_ts", current.max_ts)]
                    };
                    let tracks = self
                        .request(&env, Some((ctx, &guard)), "listens", &params)
                        .await?;
                    let done = ctx.db.exclusive(|| -> PollResult<bool> {
                        self.ready(ctx, &guard)?;
                        let at_of = |row: &(Track, Option<i64>)| row.1.unwrap_or(0);
                        let current_time = unix_seconds(ctx.now());
                        if tracks.iter().any(|row| {
                            let at = at_of(row);
                            at > current_time
                                || (first_page && at <= min_ts)
                                || (!first_page && at >= current.max_ts)
                        }) {
                            return Err(SourceError::new("listenbrainz_invalid_response").into());
                        }
                        if tracks.len() == PAGE_SIZE
                            && tracks.last().map(at_of) == tracks.first().map(at_of)
                        {
                            return Err(SourceError::new("listenbrainz_timestamp_limit").into());
                        }
                        // Ingest owns its transaction. A crash before saving the cursor repeats
                        // this page, and its stable keys deduplicate it.
                        ctx.ingest.submit_events(&self.events(
                            ctx,
                            &tracks,
                            since,
                            current.from,
                            current.to,
                        )?)?;
                        let last = tracks.last().map(at_of);
                        if tracks.len() < PAGE_SIZE || last.is_some_and(|at| at < current.from) {
                            watermark = current.to;
                            pending = None;
                        } else {
                            let next_max = last.unwrap_or(0) + 1;
                            if next_max >= current.max_ts {
                                return Err(SourceError::new("listenbrainz_timestamp_limit").into());
                            }
                            pending = Some(Pending {
                                max_ts: next_max,
                                ..current
                            });
                        }
                        save(ctx, since, watermark, pending.as_ref())?;
                        Ok(pending.is_none())
                    })?;
                    if done {
                        break;
                    }
                }
                ctx.db.exclusive(|| -> PollResult {
                    self.ready(ctx, &guard)?;
                    let catching_up = pending.is_some();
                    let status = SourceStatus::new(
                        "listenbrainz",
                        true,
                        if catching_up {
                            State::Degraded
                        } else {
                            State::Ok
                        },
                    )
                    .last_sync(now);
                    ctx.publish(if catching_up {
                        status.reason("listenbrainz_backfill_pending")
                    } else {
                        status
                    });
                    Ok(())
                })?;
                Ok(())
            };
            match tokio::time::timeout(ROUND_TIMEOUT, round).await {
                Ok(result) => result,
                Err(_) => Err(SourceError::unreachable("listenbrainz_unavailable").into()),
            }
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
            let failed = |reason: &str| json!({"ok": false, "reason": reason, "has_history": false, "latest_at": null});
            if ctx.settings.str("username").is_empty() {
                return Ok(failed("listenbrainz_username_required"));
            }
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                settings: &ctx.settings,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock,
            };
            let result = async {
                let tracks = self.request(&env, None, "listens", &[("count", 1)]).await?;
                let first = tracks.first().and_then(|t| t.1);
                if first.is_some_and(|at| at > unix_seconds(ctx.now())) {
                    return Err(SourceError::new("listenbrainz_invalid_response").into());
                }
                let latest = first.map(from_unix).transpose()?.map(Utc::timestamp);
                Ok::<_, PollError>(json!({
                    "ok": true, "reason": null, "has_history": first.is_some(), "latest_at": latest,
                }))
            };
            match result.await {
                Ok(value) => Ok(value),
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

    #[test]
    fn contact_user_agent_rules() {
        for good in [
            "kapi/1.0 (fixture@example.invalid)",
            "kapi/0.1.0-dev (https://example.org/contact)",
        ] {
            assert!(contact_ok(good), "{good}");
        }
        for bad in [
            "kapi/1.0",
            "kapi/x (a@b)",
            "kapi/1.0 (a b@c)",
            "kapi/1.0 ()",
            "kapi/1.0 (a@)",
            "kapi/1.0 (@b)",
            "kapi/1.0 (http://example.org)",
            "Mozilla/5.0 (a@b)",
            "kapi/1.0 (a@b) extra",
        ] {
            assert!(!contact_ok(bad), "{bad}");
        }
    }

    fn lb_values(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn enabling_needs_only_a_username() {
        let ok = ListenBrainz::new()
            .validate(lb_values(
                json!({"enabled": true, "username": "fixture-user"}),
            ))
            .unwrap();
        assert_eq!(ok.str("user_agent"), "");
        let missing = ListenBrainz::new().validate(lb_values(json!({"enabled": true})));
        assert!(
            matches!(&missing, Err(RunnerError::Value(m)) if m == "ListenBrainz kullanıcı adı gerekli")
        );
        let custom = ListenBrainz::new().validate(lb_values(
            json!({"enabled": true, "username": "u", "user_agent": "kapi/1.0 (a@b.example)"}),
        ));
        assert!(custom.is_ok());
        let bad = ListenBrainz::new().validate(lb_values(
            json!({"enabled": true, "username": "u", "user_agent": "Mozilla/5.0"}),
        ));
        assert!(matches!(&bad, Err(RunnerError::Value(m)) if m == "Geçersiz User-Agent"));
    }

    #[test]
    fn reference_float_for_rate_limit_headers() {
        assert_eq!(py_float(" 12.5 "), Some(12.5));
        assert_eq!(py_float("1_0"), Some(10.0));
        assert_eq!(py_float("1__0"), None);
        assert_eq!(py_float("abc"), None);
        let h = |v: &str| Headers::from_pairs([("X-RateLimit-Reset-In", v)]);
        assert_eq!(reset_in(&h("5")), 5.0);
        assert_eq!(reset_in(&h("0")), 1.0);
        assert_eq!(reset_in(&h("1e9")), 86400.0);
        for bad in ["nan", "inf", "-inf", "x"] {
            assert_eq!(reset_in(&h(bad)), 60.0, "{bad}");
        }
        assert_eq!(reset_in(&Headers::new()), 60.0);
    }

    #[test]
    fn null_or_absent_release_name_becomes_none() {
        let make = |release: Option<Value>| {
            let mut meta = json!({
                "artist_name": "Fixture Artist",
                "track_name": "Fixture Track",
            });
            if let Some(value) = release {
                meta["release_name"] = value;
            }
            json!({
                "payload": {
                    "count": 1,
                    "listens": [{
                        "listened_at": 1700000000,
                        "track_metadata": meta,
                    }]
                }
            })
        };
        for release in [None, Some(Value::Null), Some(json!(""))] {
            let parsed = parse(&make(release), false).unwrap();
            assert_eq!(parsed.len(), 1);
            assert_eq!(parsed[0].0 .2, None);
        }
        let parsed = parse(&make(Some(json!("Fixture Album"))), false).unwrap();
        assert_eq!(parsed[0].0 .2.as_deref(), Some("Fixture Album"));
        assert!(parse(&make(Some(json!(123))), false).is_err());
    }
}
