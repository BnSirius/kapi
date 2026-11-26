//! Read-only, bounded Super Productivity local REST collector
//! (Python `sources/superproductivity.py`). Loopback only; three GETs per round
//! (`/tasks`, `/projects`, `/status`); a round either replaces the whole snapshot
//! generation or leaves the last good one untouched.
use crate::common::{load_state, Check, Invalid, Need};
use crate::error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
use crate::http::{exchange, py_int, BoxFuture, Method, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, sp_base_url, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{local_today, py_strip, valid_day, valid_timezone, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const SECRET: &str = "source:superproductivity:token";
const SETTINGS_KEY: &str = "source:superproductivity";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const ROUND_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Default)]
pub struct SuperProductivity {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
    failures: AtomicU32,
}

impl SuperProductivity {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- wire parsing ----------------------------------------------------------------------

fn text(value: &Value, limit: usize) -> Check<&str> {
    let s = value.as_str().need()?;
    if py_strip(s).is_empty() || s.chars().count() > limit {
        return Err(Invalid);
    }
    Ok(s)
}
fn title(value: &Value) -> Check<String> {
    Ok(py_strip(text(value, 500)?).to_owned())
}
/// `_id` returns the original (unstripped) value.
fn id(value: &Value) -> Check<String> {
    Ok(text(value, 128)?.to_owned())
}
fn optional_id(value: Option<&Value>) -> Check<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => id(v).map(Some),
    }
}
fn number(value: &Value, limit: i64) -> Check<i64> {
    if !(value.is_i64() || value.is_u64()) {
        return Err(Invalid);
    }
    let n = as_int(value).need()?;
    (0..=limit).contains(&n).then_some(n).need()
}
fn day(value: &Value) -> Check<String> {
    let s = value.as_str().need()?;
    valid_day(s).map_err(|_| Invalid)?;
    Ok(s.to_owned())
}
fn token_ok(value: &Value) -> RunnerResult<String> {
    let bad = || err("Geçersiz token");
    let s = value.as_str().ok_or_else(bad)?;
    let n = s.chars().count();
    if !(1..=4096).contains(&n) || s.chars().any(|c| !('!'..='~').contains(&c)) {
        return Err(bad());
    }
    Ok(s.to_owned())
}

struct Parsed<'a> {
    item: &'a Map<String, Value>,
    children: Vec<String>,
    parent: Option<String>,
    project: Option<String>,
    done: bool,
    due: Option<String>,
    entries: Vec<(String, i64)>,
}

/// `parse_productivity`: strict validation, then `(tasks, days)` records.
pub fn parse_productivity(
    tasks: &Value,
    projects: &Value,
    status: &Value,
    timezone: &str,
    day_start_hour: i64,
) -> Check<(Vec<Value>, Vec<Value>)> {
    let tasks = tasks.as_array().filter(|t| t.len() <= 5000).need()?;
    let projects = projects.as_array().filter(|p| p.len() <= 1000).need()?;
    let status = status.as_object().need()?;
    let mut project_map: HashMap<String, String> = HashMap::new();
    for project in projects {
        let project = project.as_object().need()?;
        let ident = id(project.get("id").need()?)?;
        if project_map.contains_key(&ident) {
            return Err(Invalid);
        }
        project_map.insert(ident, title(project.get("title").need()?)?);
    }
    let current = optional_id(Some(status.get("currentTaskId").need()?))?;
    let mut order: Vec<String> = Vec::new();
    let mut parsed: HashMap<String, Parsed<'_>> = HashMap::new();
    for item in tasks {
        let item = item.as_object().need()?;
        let ident = id(item.get("id").need()?)?;
        if parsed.contains_key(&ident) {
            return Err(Invalid);
        }
        let children = item
            .get("subTaskIds")
            .need()?
            .as_array()
            .need()?
            .iter()
            .map(id)
            .collect::<Check<Vec<_>>>()?;
        if children.iter().collect::<HashSet<_>>().len() != children.len() {
            return Err(Invalid);
        }
        let parent = optional_id(item.get("parentId"))?;
        let project = optional_id(item.get("projectId"))?;
        let done = item.get("isDone").and_then(Value::as_bool).need()?;
        let due = match item.get("dueDay") {
            None | Some(Value::Null) => None,
            Some(v) => Some(day(v)?),
        };
        let mut entries = Vec::new();
        for (d, ms) in item.get("timeSpentOnDay").need()?.as_object().need()? {
            entries.push((day(&Value::String(d.clone()))?, number(ms, 86_400_000)?));
        }
        order.push(ident.clone());
        parsed.insert(
            ident,
            Parsed {
                item,
                children,
                parent,
                project,
                done,
                due,
                entries,
            },
        );
    }
    for ident in &order {
        let task = &parsed[ident];
        if let Some(parent) = &task.parent {
            let parent_task = parsed.get(parent).need()?;
            if !parent_task.children.contains(ident) {
                return Err(Invalid);
            }
            // SP has two levels. Reject deeper chains instead of walking an
            // attacker-controlled O(tasks**2) ancestor graph.
            if !task.children.is_empty() || parent_task.parent.is_some() {
                return Err(Invalid);
            }
        }
        for child in &task.children {
            if parsed.get(child).need()?.parent.as_deref() != Some(ident.as_str()) {
                return Err(Invalid);
            }
        }
        let mut seen: HashSet<&str> = HashSet::from([ident.as_str()]);
        let mut cursor = task.parent.as_deref();
        while let Some(parent) = cursor {
            if !seen.insert(parent) {
                return Err(Invalid);
            }
            cursor = parsed.get(parent).need()?.parent.as_deref();
        }
    }
    let (mut output, mut days) = (Vec::new(), Vec::new());
    for ident in &order {
        let task = &parsed[ident];
        let name = title(task.item.get("title").need()?)?;
        // The lifetime total can include hidden descendants or paused days. Validate the
        // wire field but persist only filtered daily work records.
        number(task.item.get("timeSpent").need()?, (1 << 53) - 1)?;
        let estimate = number(task.item.get("timeEstimate").need()?, (1 << 53) - 1)?;
        let parent_title = match &task.parent {
            Some(parent) => Some(title(parsed[parent].item.get("title").need()?)?),
            None => None,
        };
        let project_title = task.project.as_ref().and_then(|p| project_map.get(p));
        let common = json!({
            "title": name, "task_id": ident, "project_id": task.project,
            "project_title": project_title, "parent_title": parent_title,
        });
        let mut record = common.as_object().cloned().need()?;
        record.insert("parent_id".into(), json!(task.parent));
        record.insert("is_parent".into(), json!(!task.children.is_empty()));
        record.insert("is_done".into(), json!(task.done));
        record.insert(
            "is_current".into(),
            json!(current.as_deref() == Some(ident.as_str())),
        );
        record.insert("due_day".into(), json!(task.due));
        record.insert(
            "time_estimate_ms".into(),
            if task.children.is_empty() {
                json!(estimate)
            } else {
                Value::Null
            },
        );
        output.push(Value::Object(record));
        if task.children.is_empty() {
            for (day, spent) in &task.entries {
                if *spent != 0 {
                    let mut row = common.as_object().cloned().need()?;
                    row.insert("day".into(), json!(day));
                    row.insert("spent_ms".into(), json!(spent));
                    row.insert("timezone".into(), json!(timezone));
                    row.insert("day_start_hour".into(), json!(day_start_hour));
                    days.push(Value::Object(row));
                    if days.len() > 20_000 {
                        return Err(Invalid);
                    }
                }
            }
        }
    }
    Ok((output, days))
}

// ---- Retry-After -----------------------------------------------------------------------

/// RFC 5322 / HTTP-date → epoch seconds (`email.utils.parsedate_to_datetime`); naive
/// (`-0000`) or unparsable dates are `None`.
pub(crate) fn http_date(text: &str) -> Option<Utc> {
    let text = text.trim();
    let text = text.split_once(',').map_or(text, |(_, rest)| rest).trim();
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [day, month, year, clock, zone] = parts[..] else {
        return None;
    };
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|m| m.eq_ignore_ascii_case(month))? as i64
        + 1;
    let mut hms = clock.split(':');
    let (h, m, s): (i64, i64, i64) = (
        hms.next()?.parse().ok()?,
        hms.next()?.parse().ok()?,
        hms.next().map_or(Some(0), |s| s.parse().ok())?,
    );
    let offset = match zone {
        "GMT" | "UTC" | "UT" | "Z" | "+0000" => 0,
        "-0000" => return None,
        z if z.len() == 5 && (z.starts_with('+') || z.starts_with('-')) => {
            let n: i64 = z[1..].parse().ok()?;
            let secs = (n / 100 * 60 + n % 100) * 60;
            if z.starts_with('-') {
                -secs
            } else {
                secs
            }
        }
        _ => return None,
    };
    let at = Utc::from_civil(year.parse().ok()?, month, day.parse().ok()?, h, m, s, 0)?;
    at.checked_add_seconds(-offset)
}

fn retry_seconds(header: Option<&str>, now: Utc, failures: u32) -> i64 {
    if let Some(seconds) = header.and_then(py_int) {
        return seconds.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    }
    if let Some(at) = header.and_then(http_date) {
        return at.micros_since(now) / 1_000_000;
    }
    3600.min(30 * 2_i64.pow(failures))
}

// ---- request ---------------------------------------------------------------------------

struct Env<'a> {
    db: &'a Database,
    settings: &'a Settings,
    transport: &'a Arc<dyn Transport>,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
}

impl SuperProductivity {
    /// `_check`: generation always; the heavy guard only for real rounds (`test=false`).
    fn check(&self, db: &Database, generation: u64, ctx: Option<&SourceContext>) -> PollResult {
        if generation != self.generation.load(Ordering::SeqCst) {
            return Err(PollError::Suspended);
        }
        // A locked vault surfaces as `Locked` from the store, which means Suspended.
        db.read(|_| Ok(()))?;
        if let Some(ctx) = ctx {
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                return Err(PollError::Suspended);
            }
            let stored = match load_state(&ctx.db, SETTINGS_KEY)? {
                Some(Value::Object(map)) => map,
                _ => return Err(PollError::Other("settings row".into())),
            };
            let stored = self
                .validate(stored)
                .map_err(|e| PollError::Other(e.to_string()))?;
            if stored.values != ctx.settings.values {
                return Err(PollError::Suspended);
            }
        }
        Ok(())
    }

    async fn request(
        &self,
        env: &Env<'_>,
        ctx: Option<&SourceContext>,
        path: &str,
        token: &str,
        generation: u64,
    ) -> PollResult<Value> {
        self.check(env.db, generation, ctx)?;
        let test = ctx.is_none();
        if !test && lock(&self.retry_at).is_some_and(|at| (env.clock)() < at) {
            return Err(SourceError::degraded("superproductivity_backoff").into());
        }
        let mut url = Url::parse(&format!("{}{}", env.settings.str("base_url"), path))
            .map_err(|_| PollError::Other("url".into()))?;
        if path == "/tasks" {
            url.query_pairs_mut()
                .append_pair("includeDone", "true")
                .append_pair("source", "all");
        }
        let agent = format!("kapi/{}", crate::VERSION);
        let bearer = format!("Bearer {token}");
        let request = Request::new(
            Method::Get,
            url,
            &[("authorization", &bearer), ("user-agent", &agent)],
        );
        let unavailable = || SourceError::unreachable("superproductivity_unavailable");
        let exchange = exchange(env.transport.as_ref(), request, MAX_BYTES, |s| s == 200)
            .await
            .map_err(|_| unavailable())?;
        match exchange.status {
            429 | 503 => {
                if !test {
                    self.check(env.db, generation, ctx)?;
                    let failures = (self.failures.load(Ordering::SeqCst) + 1).min(10);
                    self.failures.store(failures, Ordering::SeqCst);
                    let now = (env.clock)();
                    let seconds = retry_seconds(
                        exchange.headers.get("retry-after").as_deref(),
                        now,
                        failures,
                    );
                    *lock(&self.retry_at) = now.checked_add_seconds(seconds.clamp(1, 86_400));
                }
                return Err(unavailable().into());
            }
            401 | 403 => return Err(SourceError::new("superproductivity_auth_required").into()),
            200 => {}
            _ => return Err(SourceError::new("superproductivity_http_error").into()),
        }
        let invalid = || SourceError::new("superproductivity_invalid_response");
        let raw = match exchange.body {
            Some(Ok(raw)) => raw,
            _ => return Err(invalid().into()),
        };
        let value = parse_unique(&raw).map_err(|_| invalid())?;
        let Some(object) = value.as_object() else {
            return Err(invalid().into());
        };
        if object.get("ok") != Some(&Value::Bool(true)) || !object.contains_key("data") {
            return Err(invalid().into());
        }
        self.check(env.db, generation, ctx)?;
        Ok(object["data"].clone())
    }
}

fn pause_epoch(db: &Database) -> kapi_store::Result<i64> {
    db.read(|c| {
        Ok(c.one(
            "SELECT COALESCE(MAX(id), 0) FROM pause_intervals",
            [],
            |r| r.get::<_, i64>(0),
        )?
        .unwrap_or(0))
    })
}

impl Source for SuperProductivity {
    fn name(&self) -> &'static str {
        "superproductivity"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["base_url", "token"]
    }
    fn failure_reason(&self) -> &'static str {
        "superproductivity_error"
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "token",
                "base_url",
                "poll_seconds",
                "timezone",
                "day_start_hour",
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let token = f.secret("token")?;
        let base_url = sp_base_url(&f.string("base_url", "http://127.0.0.1:3876", usize::MAX)?)?;
        let poll = f.integer("poll_seconds", 60, 15, 3600)?;
        let zone = f.string("timezone", "UTC", 128)?;
        if zone.is_empty() || zone.starts_with('/') || !valid_timezone(&zone) {
            return Err(err("Geçersiz saat dilimi"));
        }
        let hour = f.integer("day_start_hour", 0, 0, 23)?;
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("base_url", base_url.into()),
            ("poll_seconds", poll.into()),
            ("timezone", zone.into()),
            ("day_start_hour", hour.into()),
        ] {
            settings.values.insert(k.into(), v);
        }
        if let Some(token) = token {
            settings.secrets.insert("token".into(), token);
        }
        Ok(settings)
    }

    fn prepare_settings(&self, _c: &Conn<'_>, values: &mut Map<String, Value>) -> RunnerResult<()> {
        if let Some(token) = values.get("token") {
            let valid = token_ok(token)?;
            values.insert("token".into(), Value::String(valid));
        }
        Ok(())
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        *lock(&self.retry_at) = None;
        self.failures.store(0, Ordering::SeqCst);
        let token = new.secrets.remove("token");
        let stored = c.secret(SECRET)?;
        // Preserve the last successful dataset if a replacement credential is
        // mistyped/unreachable. Only a full successful poll replaces it.
        let clear = old.str("base_url") != new.str("base_url")
            || token
                .as_ref()
                .is_some_and(|t| stored.as_ref().map(|s| s.as_str()) != Some(t.as_str()));
        if let Some(token) = token {
            c.set_secret(SECRET, &token)?;
        }
        Ok(ConfigureEffects {
            clear_productivity: clear,
        })
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert("token_set".into(), db.has_secret(SECRET)?.into());
        Ok(Value::Object(values))
    }

    fn connection_settings(
        &self,
        settings: &Settings,
        candidate: &Map<String, Value>,
    ) -> RunnerResult<Settings> {
        if candidate
            .keys()
            .any(|k| !self.test_fields().contains(&k.as_str()))
        {
            return Err(err("Geçersiz bağlantı ayarı"));
        }
        if let Some(token) = candidate.get("token") {
            token_ok(token)?;
        }
        let mut merged = settings.values.clone();
        for (k, v) in candidate.iter().filter(|(k, _)| *k != "token") {
            merged.insert(k.clone(), v.clone());
        }
        self.validate(merged)
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let token = match candidate.get("token") {
                Some(t) => Some(token_ok(t)?),
                None => ctx.db.secret(SECRET)?.map(|s| s.to_string()),
            };
            let outcome = async {
                let token = token
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| SourceError::new("superproductivity_auth_required"))?;
                let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
                let env = Env {
                    db: &ctx.db,
                    settings: &ctx.settings,
                    transport: &ctx.transport,
                    clock,
                };
                let generation = self.generation.load(Ordering::SeqCst);
                let status = tokio::time::timeout(
                    ROUND_TIMEOUT,
                    self.request(&env, None, "/status", &token, generation),
                )
                .await
                .map_err(|_| PollError::Suspended)??;
                let valid = status
                    .as_object()
                    .and_then(|s| s.get("currentTaskId"))
                    .is_some_and(|c| optional_id(Some(c)).is_ok());
                if !valid {
                    return Err(SourceError::new("superproductivity_invalid_response").into());
                }
                Ok::<_, PollError>(())
            };
            match outcome.await {
                Ok(()) => Ok(json!({"ok": true, "reason": null})),
                Err(PollError::Source(e)) => Ok(json!({"ok": false, "reason": e.reason})),
                Err(PollError::Suspended) => {
                    Ok(json!({"ok": false, "reason": "superproductivity_unavailable"}))
                }
                Err(PollError::Other(m)) => Err(RunnerError::value(&m)),
            }
        })
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let generation = self.generation.load(Ordering::SeqCst);
            self.check(&ctx.db, generation, Some(ctx))?;
            let epoch = pause_epoch(&ctx.db)?;
            let token = ctx
                .db
                .secret(SECRET)?
                .map(|s| s.to_string())
                .unwrap_or_default();
            if token.is_empty() {
                return Err(SourceError::new("superproductivity_auth_required").into());
            }
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                db: &ctx.db,
                settings: &ctx.settings,
                transport: &ctx.transport,
                clock,
            };
            let round = async {
                let tasks = self
                    .request(&env, Some(ctx), "/tasks", &token, generation)
                    .await?;
                let projects = self
                    .request(&env, Some(ctx), "/projects", &token, generation)
                    .await?;
                let status = self
                    .request(&env, Some(ctx), "/status", &token, generation)
                    .await?;
                let invalid = || SourceError::new("superproductivity_invalid_response");
                let zone = ctx.settings.str("timezone");
                let hour = ctx.settings.int("day_start_hour");
                let (tasks, days) = parse_productivity(&tasks, &projects, &status, zone, hour)
                    .map_err(|_| invalid())?;
                let today = local_today(zone, hour, ctx.now()).map_err(|_| invalid())?;
                for item in &days {
                    let number = item["day"]
                        .as_str()
                        .and_then(|d| valid_day(d).ok())
                        .ok_or_else(invalid)?;
                    if number > today {
                        return Err(invalid().into());
                    }
                }
                // Check and replacement are one critical section against purge/settings/stop
                // (Python `with vault._mutex`).
                ctx.db.exclusive(|| -> PollResult {
                    self.check(&ctx.db, generation, Some(ctx))?;
                    if pause_epoch(&ctx.db)? != epoch {
                        return Err(PollError::Suspended);
                    }
                    if !ctx.ingest.replace_productivity(&tasks, &days)? {
                        return Err(PollError::Suspended);
                    }
                    Ok(())
                })?;
                *lock(&self.retry_at) = None;
                self.failures.store(0, Ordering::SeqCst);
                ctx.publish(
                    SourceStatus::new("superproductivity", true, State::Ok).last_sync(ctx.now()),
                );
                Ok(())
            };
            match tokio::time::timeout(ROUND_TIMEOUT, round).await {
                Ok(result) => result,
                Err(_) => Err(SourceError::unreachable("superproductivity_unavailable").into()),
            }
        })
    }

    fn clear_now(&self, ingest: &Ingest) {
        let _ = ingest.clear_productivity_current();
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
    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(ingest.delete_source_data("superproductivity")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: i64, m: i64, s: i64) -> Utc {
        Utc::from_civil(2026, 11, 15, h, m, s, 0).unwrap()
    }

    #[test]
    fn retry_after_seconds_http_date_and_default() {
        let now = at(12, 30, 0);
        assert_eq!(retry_seconds(Some("7"), now, 1), 7);
        assert_eq!(retry_seconds(Some(" +9 "), now, 1), 9);
        assert_eq!(
            retry_seconds(Some("Sun, 15 Nov 2026 12:31:30 GMT"), now, 1),
            90
        );
        assert_eq!(
            retry_seconds(Some("Sun, 15 Nov 2026 12:29:00 GMT"), now, 1),
            -60
        );
        assert_eq!(
            retry_seconds(Some("Sun, 15 Nov 2026 13:30:00 +0100"), now, 1),
            0
        );
        // naive (-0000), garbage and absent fall back to bounded exponential backoff
        assert_eq!(
            retry_seconds(Some("Sun, 15 Nov 2026 12:31:30 -0000"), now, 1),
            60
        );
        assert_eq!(retry_seconds(Some("soon"), now, 2), 120);
        assert_eq!(retry_seconds(None, now, 10), 3600);
    }

    #[test]
    fn token_rules() {
        for good in ["a", "abc.DEF-123~!", &"x".repeat(4096)] {
            assert!(token_ok(&json!(good)).is_ok());
        }
        for bad in [
            json!(""),
            json!("a b"),
            json!("é"),
            json!(null),
            json!(5),
            json!("x".repeat(4097)),
        ] {
            assert!(token_ok(&bad).is_err(), "{bad}");
        }
    }
}
