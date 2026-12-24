//! Optional ActivityWatch hourly usage and current app; no raw-event endpoint, plus the
//! optional Hyprland active-window listener.
//!
//! Privacy/data choices (kept from the reference): ignore IP literals, localhost and non-PSL/local
//! domains using the bundled offline PSL including private suffixes; skip ANY UTC hour that
//! intersects a privacy pause permanently, even for explicit backfills; enable clips the first
//! partial hour at the enable instant unless a backfill was requested. The completed-hour
//! watermark is the NEXT hour to collect. Current and previous hours are re-queried for
//! growing events; catch-up is bounded to 24 periods per round. No automatic AW reads while
//! paused; explicit connection tests may read. Responses carry titles/URLs over loopback
//! (current aw-core keeps whole event data): parsers keep only `(app | $domain, seconds)`
//! tuples and drop everything else immediately.
use crate::backfill;
use crate::common::{load_state, save_state, save_state_in, Check, Invalid, Need};
use crate::desktop_names::DesktopNames;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, BoxFuture, Method, Request, Transport};
use crate::json::parse_plain;
use crate::settings::{aw_base_url, err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State, WatcherStatus,
};
use kapi_model::{normalize, py_strip, UsageHour, Utc};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::task::JoinHandle;
use url::Url;

pub const STATE_KEY: &str = "source:activitywatch:state";
const HOUR_MICROS: i64 = 3_600_000_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const TYPES: [(&str, &str); 3] = [
    ("window", "currentwindow"),
    ("afk", "afkstatus"),
    ("web", "web.tab.current"),
];
const DEFAULT_BROWSERS: [&str; 8] = [
    "firefox",
    "Firefox",
    "firefox-esr",
    "librewolf",
    "LibreWolf",
    "zen",
    "zen-alpha",
    "floorp",
];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn hour_of(at: Utc) -> Utc {
    Utc::from_micros(at.micros() - at.micros().rem_euclid(HOUR_MICROS)).unwrap_or(at)
}

/// `_date`: an aware ISO-8601 text.
fn date(value: &str) -> Check<Utc> {
    Utc::parse(value).map_err(|_| Invalid)
}

/// `^steam_app_\d+$`.
fn is_steam(raw: &str) -> bool {
    raw.strip_prefix("steam_app_").is_some_and(|d| {
        !d.is_empty()
            && d.chars()
                .all(|c| c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric()))
    })
}

/// `json.dumps(str)` (ASCII-only output, as the reference's default `ensure_ascii=True`).
fn py_dumps(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e && c as u32 != 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The reference `json.dumps(list_of_str)` (`", "` separators, ASCII output).
fn py_dumps_list(items: &[String]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|i| py_dumps(i))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

// ---- shared (listener + poll) state ---------------------------------------------------

#[derive(Default)]
struct Live {
    not_afk: bool,
    afk_checked: Option<Utc>,
    now_name: Option<String>,
    now_since: Option<Utc>,
}

struct Inner {
    names: DesktopNames,
    socket_override: Option<PathBuf>,
    live: Mutex<Live>,
    generation: AtomicU64,
    listener: Mutex<Option<JoinHandle<()>>>,
}

pub struct ActivityWatch {
    inner: Arc<Inner>,
}

impl Default for ActivityWatch {
    fn default() -> Self {
        Self::with_options(DesktopNames::default(), None)
    }
}

impl ActivityWatch {
    pub fn new() -> Self {
        Self::default()
    }
    /// The Hyprland event socket this source would listen on (`None` when absent/invalid).
    pub fn hyprland_socket(&self) -> Option<PathBuf> {
        self.inner.socket_path()
    }
    /// `desktop_names`/`socket_path` overrides exist for tests (fake Unix socket).
    pub fn with_options(names: DesktopNames, socket_path: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Inner {
                names,
                socket_override: socket_path,
                live: Mutex::new(Live::default()),
                generation: AtomicU64::new(0),
                listener: Mutex::new(None),
            }),
        }
    }
}

impl Inner {
    /// `_set_now`: publish the focused app only while AFK state is fresh and not AFK.
    fn set_now(&self, ingest: &Ingest, clock: &Clock, active: bool, raw: Option<&str>) {
        let now = clock();
        let mut live = lock(&self.live);
        let stale = live
            .afk_checked
            .is_none_or(|checked| now.micros_since(checked) > 15_000_000);
        let hidden = match raw {
            None => true,
            Some(r) => r.is_empty() || is_steam(r) || r.chars().count() > 255,
        };
        if !active || !live.not_afk || stale || ingest.is_paused().unwrap_or(true) || hidden {
            live.now_name = None;
            live.now_since = None;
            drop(live);
            let _ = ingest.set_now("app", "activitywatch", None);
            return;
        }
        let display = self.names.resolve(raw.unwrap_or_default());
        if live.now_name.as_deref() != Some(display.as_str()) {
            live.now_name = Some(display.clone());
            live.now_since = Some(now);
        }
        let since = live.now_since.unwrap_or(now);
        drop(live);
        let _ = ingest.set_now(
            "app",
            "activitywatch",
            Some(&json!({"name": display, "since": since.json()})),
        );
    }

    fn clear(&self, ingest: &Ingest) {
        *lock(&self.live) = Live::default();
        let _ = ingest.set_now("app", "activitywatch", None);
    }

    fn socket_path(&self) -> Option<PathBuf> {
        use std::os::unix::fs::FileTypeExt;
        let path = match &self.socket_override {
            Some(path) => path.clone(),
            None => {
                let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
                let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
                if signature.is_empty()
                    || runtime.is_empty()
                    || signature.contains('/')
                    || signature == "."
                    || signature == ".."
                {
                    return None;
                }
                PathBuf::from(runtime)
                    .join("hypr")
                    .join(signature)
                    .join(".socket2.sock")
            }
        };
        std::fs::metadata(&path)
            .ok()
            .filter(|m| m.file_type().is_socket())
            .map(|_| path)
    }
}

/// The optional Hyprland hint channel: `activewindow>>class,title` lines. Bytes after the
/// first comma are discarded immediately and never decoded, logged or passed on.
async fn listen(
    inner: Arc<Inner>,
    path: PathBuf,
    ingest: Arc<Ingest>,
    clock: Clock,
    active: Arc<AtomicBool>,
) {
    const LIMIT: u64 = 65_536;
    let mut backoff = 1u64;
    loop {
        if let Ok(stream) = tokio::net::UnixStream::connect(&path).await {
            backoff = 1;
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = Vec::new();
                let read = (&mut reader)
                    .take(LIMIT + 1)
                    .read_until(b'\n', &mut line)
                    .await;
                // EOF, I/O error or an over-long line → reconnect.
                if read.is_err()
                    || line.is_empty()
                    || (line.len() as u64 > LIMIT && !line.ends_with(b"\n"))
                {
                    break;
                }
                if let Some(rest) = line.strip_prefix(b"activewindow>>") {
                    let class = rest.split(|b| *b == b',').next().unwrap_or_default();
                    let class = String::from_utf8_lossy(class).into_owned();
                    drop(line);
                    inner.set_now(
                        &ingest,
                        &clock,
                        active.load(Ordering::SeqCst),
                        Some(py_strip(&class)),
                    );
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

// ---- domains ---------------------------------------------------------------------------

/// `urlsplit("//" + name).hostname`, lower-cased; `None` for malformed brackets.
fn netloc_hostname(name: &str) -> Option<String> {
    let host_port = name.rsplit_once('@').map_or(name, |(_, h)| h);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']')?.0
    } else if host_port.contains(['[', ']']) {
        return None;
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    Some(host.to_lowercase()).filter(|h| !h.is_empty())
}

/// Registrable domain (PSL with private suffixes) or `None` for IPs, localhost, single
/// labels and unknown suffixes.
pub fn registrable_domain(name: &str) -> Option<String> {
    if name.chars().any(|c| "/\\?#\r\n\t ".contains(c)) {
        return None;
    }
    let host = netloc_hostname(name)?;
    let host = host.trim_end_matches('.');
    let host = match url::Host::parse(host).ok()? {
        url::Host::Domain(domain) => domain.to_lowercase(),
        _ => return None,
    };
    if host == "localhost" || host.ends_with(".localhost") || !host.contains('.') {
        return None;
    }
    let suffix = psl::suffix(host.as_bytes())?;
    if !suffix.is_known() {
        return None;
    }
    psl::domain_str(&host).map(str::to_owned)
}

// ---- parsing ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct Minimal {
    apps: Vec<(String, f64)>,
    /// `$domain` pairs for hourly queries, `status` pairs for the live query.
    other: Vec<(String, f64)>,
}

fn minimal(value: &Value, count: usize, now_at: Option<Utc>) -> Check<Vec<Minimal>> {
    let periods = value.as_array().filter(|p| p.len() == count).need()?;
    let fields: [(&str, &str); 2] = if now_at.is_some() {
        [("apps", "app"), ("afk", "status")]
    } else {
        [("apps", "app"), ("domains", "$domain")]
    };
    let mut result = Vec::new();
    for period in periods {
        let period = period.as_object().need()?;
        let mut out = Minimal::default();
        for (index, (field, key)) in fields.iter().enumerate() {
            let mut pairs = Vec::new();
            for event in period.get(*field).need()?.as_array().need()? {
                let event = event.as_object().need()?;
                let name = event.get("data").need()?.as_object().need()?.get(*key);
                let seconds = event.get("duration").need()?;
                let name = match name {
                    None | Some(Value::Null) => continue,
                    Some(n) => n,
                };
                let name = name.as_str().filter(|n| n.chars().count() <= 1024).need()?;
                let seconds = match seconds {
                    Value::Number(n) => n.as_f64().filter(|s| s.is_finite() && *s >= 0.0).need()?,
                    _ => return Err(Invalid),
                };
                let mut name = name.to_owned();
                if let Some(at) = now_at {
                    let end = date(event.get("timestamp").need()?.as_str().need()?)?
                        .checked_add_micros((seconds * 1e6).round() as i64)
                        .need()?;
                    if end.micros_since(at) < -15_000_000 || end.micros_since(at) > 15_000_000 {
                        continue;
                    }
                } else if *key == "$domain" {
                    match registrable_domain(&name) {
                        Some(domain) => name = domain,
                        None => continue,
                    }
                }
                pairs.push((name, seconds));
            }
            if index == 0 {
                out.apps = pairs;
            } else {
                out.other = pairs;
            }
        }
        result.push(out);
    }
    Ok(result)
}

/// `(identity, last_updated, created)` of the best bucket per watcher type.
type Buckets = BTreeMap<&'static str, (String, Option<Utc>, Option<Utc>)>;
/// `(rank, identity, last_updated, created)` of the best bucket per watcher type.
type Ranked = ((Option<Utc>, String), String, Option<Utc>, Option<Utc>);
/// `((kind, normalized name), (display name, seconds))`.
type Total = ((&'static str, String), (String, f64));

fn parse_info(value: &Value) -> Check<String> {
    Ok(value
        .as_object()
        .need()?
        .get("hostname")
        .need()?
        .as_str()
        .need()?
        .to_owned())
}

fn parse_buckets(value: &Value, host: &str) -> Check<Buckets> {
    let mut found: BTreeMap<&'static str, Ranked> = BTreeMap::new();
    for (identity, metadata) in value.as_object().need()? {
        let Some(metadata) = metadata.as_object() else {
            continue;
        };
        if metadata.get("hostname").and_then(Value::as_str) != Some(host) {
            continue;
        }
        for (key, kind) in TYPES {
            if metadata.get("type").and_then(Value::as_str) != Some(kind) {
                continue;
            }
            let seen = metadata
                .get("last_updated")
                .and_then(Value::as_str)
                .and_then(|s| date(s).ok());
            // Multiple watchers of a type: most recently updated, id tie break. Never sum.
            let rank = (seen, identity.clone());
            let created = metadata
                .get("created")
                .and_then(Value::as_str)
                .and_then(|s| date(s).ok());
            if found.get(key).is_none_or(|(best, ..)| rank > *best) {
                found.insert(key, (rank, identity.clone(), seen, created));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(k, (_, id, seen, created))| (k, (id, seen, created)))
        .collect())
}

fn queries(buckets: &Buckets, browsers: &[String], live: bool) -> Vec<String> {
    let window = py_dumps(&buckets["window"].0);
    let afk = py_dumps(&buckets["afk"].0);
    if live {
        // Both datastores return newest-first. Limit BEFORE merge: repeated A -> B -> A must
        // yield the latest A, not the first merged timestamp.
        return vec![
            format!("w = limit_events(query_bucket({window}), 1);"),
            format!("a = limit_events(query_bucket({afk}), 1);"),
            "RETURN = {\"apps\": merge_events_by_keys(w, [\"app\"]), \"afk\": merge_events_by_keys(a, [\"status\"])};"
                .to_owned(),
        ];
    }
    let mut lines = vec![
        format!("w = flood(query_bucket({window}));"),
        format!("a = flood(query_bucket({afk}));"),
        "active = filter_keyvals(a, \"status\", [\"not-afk\"]);".to_owned(),
        "apps = merge_events_by_keys(filter_period_intersect(w, active), [\"app\"]);".to_owned(),
    ];
    if let Some((web, ..)) = buckets.get("web") {
        lines.push(format!("web = query_bucket({});", py_dumps(web)));
        lines.push(format!(
            "focused = filter_keyvals(w, \"app\", {});",
            py_dumps_list(browsers)
        ));
        lines.push(
            "web = filter_period_intersect(filter_period_intersect(web, focused), active);".into(),
        );
        lines.push("domains = merge_events_by_keys(split_url_events(web), [\"$domain\"]);".into());
        lines.push(
            "RETURN = {\"apps\": sort_by_duration(apps), \"domains\": sort_by_duration(domains)};"
                .into(),
        );
    } else {
        lines.push("RETURN = {\"apps\": sort_by_duration(apps), \"domains\": []};".into());
    }
    lines
}

// ---- request ---------------------------------------------------------------------------

struct Env<'a> {
    settings: &'a Settings,
    transport: &'a Arc<dyn Transport>,
}

fn suspended(ctx: &SourceContext) -> PollResult {
    if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
        return Err(PollError::Suspended);
    }
    Ok(())
}

async fn request<T>(
    env: &Env<'_>,
    ctx: Option<&SourceContext>,
    method: Method,
    path: &str,
    body: Option<Value>,
    parse: impl FnOnce(&Value) -> Check<T>,
) -> PollResult<T> {
    if let Some(ctx) = ctx {
        suspended(ctx)?;
    }
    let url = Url::parse(&format!("{}{}", env.settings.str("base_url"), path))
        .map_err(|_| PollError::Other("url".into()))?;
    let agent = format!("kapi/{}", crate::VERSION);
    let mut request = Request::new(method, url, &[("user-agent", &agent)]);
    if let Some(body) = body {
        request = request.json(body);
    }
    let failed: Result<T, (&str, bool)> =
        match exchange(env.transport.as_ref(), request, MAX_BYTES, |s| s == 200).await {
            Err(_) => Err(("aw_unreachable", true)),
            Ok(ex) => match ex.status {
                401 | 403 => Err(("aw_auth_required", false)),
                200 => match ex.body {
                    Some(Ok(raw)) => match parse_plain(&raw)
                        .map_err(|_| Invalid)
                        .and_then(|v| parse(&v))
                    {
                        Ok(result) => Ok(result),
                        Err(Invalid) => Err(("aw_invalid_response", false)),
                    },
                    _ => Err(("aw_invalid_response", false)),
                },
                _ => Err(("aw_http_error", false)),
            },
        };
    if let Some(ctx) = ctx {
        suspended(ctx)?;
    }
    failed.map_err(|(reason, unreachable)| SourceError::with(reason, unreachable, false).into())
}

async fn discover(env: &Env<'_>, ctx: Option<&SourceContext>) -> PollResult<Buckets> {
    let reported = request(env, ctx, Method::Get, "/api/0/info", None, parse_info).await?;
    let host = match env.settings.opt_str("hostname").filter(|h| !h.is_empty()) {
        Some(h) => h.to_owned(),
        None if !reported.is_empty() => reported,
        None => std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|h| h.trim().to_owned())
            .unwrap_or_default(),
    };
    request(env, ctx, Method::Get, "/api/0/buckets/", None, |v| {
        parse_buckets(v, &host)
    })
    .await
}

// ---- source ----------------------------------------------------------------------------

/// Start of an `all` history when no bucket reports a usable `created`.
const ALL_FALLBACK_DAYS: i64 = 365;

/// Earliest `created` among the buckets kapi reads (window / afk / web) that is not in the
/// future; `None` when no bucket has one.
fn earliest_created(buckets: &Buckets, now: Utc) -> Option<Utc> {
    buckets
        .values()
        .filter_map(|b| b.2)
        .filter(|c| *c <= now)
        .min()
}

fn period(from: Utc, to: Utc) -> String {
    format!("{}/{}", from.timestamp(), to.timestamp())
}

impl ActivityWatch {
    fn rows(&self, hour: Utc, minimal: &Minimal, identity: &str) -> PollResult<Vec<UsageHour>> {
        let mut totals: Vec<Total> = Vec::new();
        for (kind, pairs) in [("app", &minimal.apps), ("domain", &minimal.other)] {
            for (raw, seconds) in pairs {
                let name = if kind == "app" {
                    if is_steam(raw) {
                        continue;
                    }
                    self.inner.names.resolve(raw)
                } else {
                    match registrable_domain(raw) {
                        Some(d) => d,
                        None => continue,
                    }
                };
                let key = normalize(&name);
                if name.is_empty() || name.chars().count() > 255 || key.is_empty() {
                    continue;
                }
                match totals.iter_mut().find(|(k, _)| k.0 == kind && k.1 == key) {
                    Some((_, (_, total))) => *total += seconds,
                    None => totals.push(((kind, key), (name, *seconds))),
                }
            }
        }
        totals
            .into_iter()
            .map(|((kind, _), (name, seconds))| {
                Ok(UsageHour::from_value(&json!({
                    "hour": hour.json(), "kind": kind, "name": name, "device_id": identity,
                    "seconds": seconds.clamp(0.0, 3600.0) as i64,
                }))?)
            })
            .collect()
    }

    fn watchers(buckets: &Buckets, now: Utc) -> BTreeMap<String, WatcherStatus> {
        TYPES
            .iter()
            .map(|(key, _)| {
                let seen = buckets.get(key).and_then(|b| b.1);
                let age = if *key == "web" { 30 } else { 5 } * 60_000_000;
                let ok = seen.is_some_and(|s| {
                    let delta = now.micros_since(s);
                    (-15_000_000..=age).contains(&delta)
                });
                (
                    (*key).to_owned(),
                    WatcherStatus {
                        ok,
                        last_seen: seen,
                    },
                )
            })
            .collect()
    }
}

impl Source for ActivityWatch {
    fn name(&self) -> &'static str {
        "activitywatch"
    }
    fn watcher_names(&self) -> &'static [&'static str] {
        &["window", "afk", "web"]
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["base_url"]
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "base_url",
                "poll_seconds",
                "hyprland_listener",
                "browser_apps",
                backfill::MODE_KEY,
                backfill::DAYS_KEY,
                "hostname",
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let base_url = aw_base_url(&f.string("base_url", "http://127.0.0.1:5600", usize::MAX)?)?;
        let poll = f.integer("poll_seconds", 5, 2, 60)?;
        let hyprland = f.boolean("hyprland_listener", true)?;
        let apps = f
            .string_list("browser_apps")?
            .unwrap_or_else(|| DEFAULT_BROWSERS.iter().map(|s| (*s).to_owned()).collect());
        if apps.len() > 100
            || apps
                .iter()
                .any(|a| py_strip(a).is_empty() || a.chars().count() > 255)
        {
            return Err(err("Geçersiz tarayıcı sınıfı"));
        }
        let (mode, days) = backfill::validate(&f, backfill::Rules::LOCAL)?;
        let hostname = f.optional_string("hostname")?;
        if hostname
            .as_deref()
            .is_some_and(|h| py_strip(h).is_empty() || h.chars().count() > 255)
        {
            return Err(err("Geçersiz hostname"));
        }
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("base_url", base_url.into()),
            ("poll_seconds", poll.into()),
            ("hyprland_listener", hyprland.into()),
            ("browser_apps", apps.into()),
            ("hostname", hostname.into()),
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
        let request = backfill::requested(new);
        let all = request == backfill::Request::All;
        let days = match request {
            backfill::Request::Days(days) => days,
            // `all`: the true start (oldest bucket `created`) is only known from AW itself, so
            // the first poll resolves it; until then the bounded fallback is the start.
            backfill::Request::All => ALL_FALLBACK_DAYS,
            _ => 0,
        };
        if new.enabled()
            && (!old.enabled()
                || old.str("base_url") != new.str("base_url")
                || old.opt_str("hostname") != new.opt_str("hostname")
                || days > 0)
        {
            let start = hour_of(now)
                .checked_add_seconds(-days * 86_400)
                .unwrap_or(now);
            let mut state = json!({
                "watermark": start.timestamp(),
                "collect_since": if days > 0 { start } else { now }.timestamp(),
            });
            if all {
                state["resolve_all"] = Value::Bool(true);
            }
            save_state_in(c, STATE_KEY, &state)?;
            // Backfill is a one-shot request, never a sticky re-enable policy.
            backfill::reset(new);
        }
        Ok(ConfigureEffects::default())
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        // Invalidate any request currently awaiting AW without stopping the loop.
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("activitywatch")?;
        let _ = ingest.set_now("app", "activitywatch", None);
        let mut live = lock(&self.inner.live);
        live.not_afk = false;
        live.now_name = None;
        Ok(count)
    }

    fn clear_now(&self, ingest: &Ingest) {
        self.inner.clear(ingest);
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let env = Env {
                settings: &ctx.settings,
                transport: &ctx.transport,
            };
            let watchers = |found: &dyn Fn(&str) -> bool| {
                let map: Map<String, Value> = TYPES
                    .iter()
                    .map(|(k, _)| ((*k).to_owned(), Value::Bool(found(k))))
                    .collect();
                Value::Object(map)
            };
            match discover(&env, None).await {
                Ok(buckets) => Ok(json!({
                    "ok": true, "reason": null,
                    "watchers": watchers(&|k| buckets.contains_key(k)),
                })),
                Err(PollError::Source(e)) => Ok(json!({
                    "ok": false, "reason": e.reason, "watchers": watchers(&|_| false),
                })),
                Err(PollError::Suspended) => {
                    Err(crate::error::RunnerError::value("Kaynak durduruldu"))
                }
                Err(PollError::Other(m)) => Err(crate::error::RunnerError::value(&m)),
            }
        })
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                return Ok(());
            }
            let generation = self.inner.generation.load(Ordering::SeqCst);
            let stale =
                || generation != self.inner.generation.load(Ordering::SeqCst) || !ctx.is_active();
            let now = ctx.now();
            let env = Env {
                settings: &ctx.settings,
                transport: &ctx.transport,
            };
            let buckets = discover(&env, Some(ctx)).await?;
            if stale() {
                return Ok(());
            }
            let watchers = Self::watchers(&buckets, now);
            let healthy = watchers.values().all(|w| w.ok);
            if !buckets.contains_key("window") || !buckets.contains_key("afk") {
                self.failed(ctx).await;
                ctx.publish(
                    SourceStatus::new("activitywatch", true, State::Degraded)
                        .reason("aw_watchers_missing")
                        .watchers(watchers),
                );
                return Ok(());
            }
            let current = hour_of(now);
            let mut state = match load_state(&ctx.db, STATE_KEY)? {
                Some(Value::Object(map)) => map,
                Some(_) => return Err(PollError::Other("state".into())),
                None => {
                    // Backfill is initialized explicitly by configure on enable. Missing state
                    // after purge starts now, never reimports the deleted history.
                    let state =
                        json!({"watermark": current.timestamp(), "collect_since": now.timestamp()});
                    save_state(&ctx.db, STATE_KEY, &state)?;
                    state.as_object().cloned().unwrap_or_default()
                }
            };
            // `all` backfill: pick the real start once, before any hour is collected.
            if state.get("resolve_all").and_then(Value::as_bool) == Some(true) {
                if let Some(first) = earliest_created(&buckets, now) {
                    let start = hour_of(first);
                    state.insert("watermark".into(), Value::String(start.timestamp()));
                    state.insert("collect_since".into(), Value::String(start.timestamp()));
                }
                state.remove("resolve_all");
                let superseded = ctx.db.exclusive(|| -> PollResult<bool> {
                    if stale() {
                        return Ok(true);
                    }
                    save_state(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
                    Ok(false)
                })?;
                if superseded {
                    return Ok(());
                }
            }
            let text = |key: &str| {
                state
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(|t| date(t).ok())
                    .ok_or_else(|| PollError::Other(format!("state.{key}")))
            };
            let watermark = text("watermark")?;
            let since = text("collect_since")?;
            // At most 24 catch-up hours per poll, plus the live pair. Persist only
            // successfully processed contiguous completed hours, including exclusions.
            let mut cursor = watermark;
            let mut hours: BTreeSet<i64> = BTreeSet::new();
            let mut taken = 0;
            while cursor < current && taken < 24 {
                hours.insert(cursor.micros());
                taken += 1;
                cursor = cursor
                    .checked_add_micros(HOUR_MICROS)
                    .ok_or(PollError::Other("hour".into()))?;
            }
            hours.insert(current.micros() - HOUR_MICROS);
            hours.insert(current.micros());
            let mut wanted = Vec::new();
            for micros in hours {
                let hour = Utc::from_micros(micros).ok_or(PollError::Other("hour".into()))?;
                if micros + HOUR_MICROS > since.micros() && !ctx.ingest.usage_hour_paused(hour)? {
                    wanted.push(hour);
                }
            }
            let identity = kapi_store::device::device_id(&ctx.db)?;
            let browsers = ctx.settings.strings("browser_apps");
            let kinds: &[&str] = if buckets.contains_key("web") {
                &["app", "domain"]
            } else {
                &["app"]
            };
            for batch in wanted.chunks(24) {
                // At an exact hour boundary the live period is empty; don't query it.
                let selected: Vec<(Utc, String, bool)> = batch
                    .iter()
                    .filter_map(|h| {
                        let from = (*h).max(since);
                        let to = Utc::from_micros(h.micros() + HOUR_MICROS)?.min(now);
                        (from < to).then(|| (*h, period(from, to), from == *h))
                    })
                    .collect();
                if selected.is_empty() {
                    continue;
                }
                let body = json!({
                    "timeperiods": selected.iter().map(|(_, p, _)| p).collect::<Vec<_>>(),
                    "query": queries(&buckets, &browsers, false),
                });
                let count = selected.len();
                let values = request(
                    &env,
                    Some(ctx),
                    Method::Post,
                    "/api/0/query/",
                    Some(body),
                    |v| minimal(v, count, None),
                )
                .await?;
                // Staleness check and the writes it protects: one critical section against
                // purge / settings / stop (`Database::exclusive`).
                let superseded = ctx.db.exclusive(|| -> PollResult<bool> {
                    if stale() {
                        return Ok(true);
                    }
                    for ((hour, _, full_start), minimal) in selected.iter().zip(values.iter()) {
                        let rows = self.rows(*hour, minimal, &identity)?;
                        if *full_start {
                            ctx.ingest
                                .replace_usage_hour(*hour, &identity, kinds, &rows)?;
                        } else {
                            // A partial-hour query (collect_since > hour, e.g. re-enable mid-hour)
                            // only observes the tail of the hour; never delete earlier rows.
                            ctx.ingest.upsert_usage(&rows)?;
                        }
                    }
                    Ok(false)
                })?;
                if superseded {
                    return Ok(());
                }
            }
            let advanced = watermark.max(cursor);
            state.insert("watermark".into(), Value::String(advanced.timestamp()));
            let superseded = ctx.db.exclusive(|| -> PollResult<bool> {
                if stale() {
                    return Ok(true);
                }
                save_state(&ctx.db, STATE_KEY, &Value::Object(state))?;
                Ok(false)
            })?;
            if superseded {
                return Ok(());
            }
            let body = json!({
                "timeperiods": [period(
                    now.checked_add_seconds(-120).unwrap_or(now), now)],
                "query": queries(&buckets, &browsers, true),
            });
            let live = request(
                &env,
                Some(ctx),
                Method::Post,
                "/api/0/query/",
                Some(body),
                |v| minimal(v, 1, Some(now)),
            )
            .await?;
            let Some(live) = live.into_iter().next() else {
                return Err(PollError::Other("live".into()));
            };
            if stale() {
                return Ok(());
            }
            {
                let mut shared = lock(&self.inner.live);
                shared.not_afk = watchers["afk"].ok
                    && live
                        .other
                        .first()
                        .is_some_and(|(status, _)| status == "not-afk");
                shared.afk_checked = Some(now);
            }
            let app = live
                .apps
                .first()
                .filter(|_| watchers["window"].ok)
                .map(|(name, _)| name.as_str());
            self.inner
                .set_now(&ctx.ingest, &ctx.clock, ctx.is_active(), app);
            if ctx.settings.bool("hyprland_listener") {
                let mut listener = lock(&self.inner.listener);
                if listener.is_none() {
                    if let Some(path) = self.inner.socket_path() {
                        *listener = Some(tokio::spawn(listen(
                            self.inner.clone(),
                            path,
                            ctx.ingest.clone(),
                            ctx.clock.clone(),
                            ctx.active.clone(),
                        )));
                    }
                }
            }
            let status = SourceStatus::new(
                "activitywatch",
                true,
                if healthy { State::Ok } else { State::Degraded },
            )
            .watchers(watchers)
            .last_sync(now);
            ctx.publish(if healthy {
                status
            } else {
                status.reason("aw_watchers_stale")
            });
            Ok(())
        })
    }

    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.failed(ctx).await })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.inner.clear(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let handle = lock(&self.inner.listener).take();
            if let Some(handle) = handle {
                handle.abort();
                let _ = handle.await;
            }
            self.failed(ctx).await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_or_invalid_domains_are_dropped() {
        for domain in [
            "",
            "127.0.0.1",
            "[::1]:5600",
            "localhost",
            "x.localhost",
            "file:///etc/passwd",
            "secret.invalid",
            "com",
            "one.internal",
            "a..b",
            "example.com:80 x",
        ] {
            assert_eq!(registrable_domain(domain), None, "{domain:?}");
        }
    }

    #[test]
    fn port_credentials_idn_and_psl() {
        for (input, want) in [
            ("user:fake@music.youtube.com:443", "youtube.com"),
            ("ders.example.com.tr", "example.com.tr"),
            ("foo.blogspot.com", "foo.blogspot.com"),
            ("Music.YouTube.COM.", "youtube.com"),
            ("bücher.example.com", "example.com"),
            ("www.bücher.de", "xn--bcher-kva.de"),
        ] {
            assert_eq!(registrable_domain(input).as_deref(), Some(want), "{input}");
        }
    }

    #[test]
    fn json_dumps_matches_reference_ensure_ascii() {
        assert_eq!(
            py_dumps("a\"b\\c\n\u{7f}é😀"),
            "\"a\\\"b\\\\c\\n\u{7f}\\u00e9\\ud83d\\ude00\""
        );
        assert_eq!(
            py_dumps_list(&["x".into(), "ç".into()]),
            "[\"x\", \"\\u00e7\"]"
        );
    }

    #[test]
    fn steam_pseudo_apps_are_recognised() {
        assert!(is_steam("steam_app_12345"));
        for other in ["steam_app_", "steam_app_1a", "Steam_app_1", "steam_app_1\n"] {
            assert!(!is_steam(other), "{other:?}");
        }
    }
}
