//! Read-only local Lutris collector.
//!
//! Opens Lutris's `pga.db` strictly read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`,
//! `PRAGMA query_only = ON`, short `busy_timeout`) so it never locks or writes while Lutris
//! is running. Excludes `runner = 'steam'` (case-insensitive) to prevent double-counting
//! against the Steam collector. Cumulative playtime hours are converted to seconds and only
//! positive deltas after a baseline (with no intervening pause or rebaseline) emit an
//! estimated `game` span event ending at observation time.
use crate::common::load_state;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::BoxFuture;
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::{matches_rules, Ingest};
use kapi_store::{Conn, Database};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub const STATE_KEY: &str = "source:lutris:state";
pub const GAME_PREFIX: &str = "source:lutris:game:";
const MAX_GAMES: usize = 10_000;
const MAX_PLAYTIME_HOURS: f64 = 1_000_000.0;
const MAX_PATH_CHARS: usize = 4096;
const BUSY_TIMEOUT_MS: u64 = 2000;
const ROUND_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Lutris {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    rebaseline: AtomicBool,
}

impl Default for Lutris {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct LutrisGame {
    id: u64,
    slug: Option<String>,
    name: String,
    runner: Option<String>,
    total_s: u64,
}

fn game_key(id: u64) -> String {
    format!("{GAME_PREFIX}{id:010}")
}

fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn validate_local_path(value: Option<String>, error_msg: &str) -> RunnerResult<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if py_strip(&raw).is_empty() {
        return Ok(None);
    }
    if py_len(&raw) > MAX_PATH_CHARS || raw.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
        return Err(err(error_msg));
    }
    let path = Path::new(&raw);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(err(error_msg));
    }
    Ok(Some(raw))
}

fn default_db_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            candidates.push(path.join("lutris").join("pga.db"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home);
        if path.is_absolute() {
            candidates.push(
                path.join(".local")
                    .join("share")
                    .join("lutris")
                    .join("pga.db"),
            );
            candidates.push(
                path.join(".var")
                    .join("app")
                    .join("net.lutris.Lutris")
                    .join("data")
                    .join("lutris")
                    .join("pga.db"),
            );
        }
    }
    candidates
}

fn resolve_db_path(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return Some(PathBuf::from(path));
    }
    default_db_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file())
}

fn open_readonly(path: &Path) -> Result<Option<Connection>, SourceError> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SourceError::degraded("lutris_db_unreadable")),
    };
    if !meta.is_file() {
        return Err(SourceError::degraded("lutris_invalid_db"));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|_| SourceError::degraded("lutris_invalid_db"))?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(|_| SourceError::degraded("lutris_invalid_db"))?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|_| SourceError::degraded("lutris_invalid_db"))?;
    Ok(Some(conn))
}

struct GamesSchema {
    has_lastplayed: bool,
}

fn verify_games_schema(conn: &Connection) -> Result<GamesSchema, SourceError> {
    let invalid = || SourceError::degraded("lutris_invalid_db");
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'games'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|e| {
            if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
                Ok(None)
            } else {
                Err(invalid())
            }
        })?;
    if exists.is_none() {
        return Err(invalid());
    }
    let mut stmt = conn
        .prepare("PRAGMA table_info(games)")
        .map_err(|_| invalid())?;
    let mut columns = HashSet::new();
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| invalid())?;
    for col in rows {
        let name = col.map_err(|_| invalid())?;
        columns.insert(name.to_ascii_lowercase());
    }
    for required in ["id", "slug", "name", "runner", "playtime"] {
        if !columns.contains(required) {
            return Err(invalid());
        }
    }
    Ok(GamesSchema {
        has_lastplayed: columns.contains("lastplayed"),
    })
}

fn clean_opt_text(value: Option<String>, max_len: usize) -> Option<String> {
    let text = value?;
    let stripped = py_strip(&text);
    if stripped.is_empty() || py_len(stripped) > max_len {
        return None;
    }
    Some(stripped.to_owned())
}

fn parse_playtime_seconds(value: ValueRef<'_>) -> Option<u64> {
    let hours = match value {
        ValueRef::Real(f) => f,
        ValueRef::Integer(i) => i as f64,
        _ => return None,
    };
    if !hours.is_finite() || hours <= 0.0 || hours > MAX_PLAYTIME_HOURS {
        return None;
    }
    let seconds = (hours * 3600.0).round() as u64;
    (seconds > 0).then_some(seconds)
}

fn read_lutris_games(configured: Option<String>) -> Result<Vec<LutrisGame>, SourceError> {
    let Some(path) = resolve_db_path(configured.as_deref()) else {
        return Ok(Vec::new());
    };
    let Some(conn) = open_readonly(&path)? else {
        return Ok(Vec::new());
    };
    let schema = verify_games_schema(&conn)?;
    let invalid = || SourceError::degraded("lutris_invalid_db");
    let sql = if schema.has_lastplayed {
        "SELECT id, slug, name, runner, playtime, lastplayed FROM games \
         WHERE playtime IS NOT NULL AND playtime > 0 \
         AND (runner IS NULL OR lower(trim(runner)) != 'steam') \
         ORDER BY id LIMIT 10001"
    } else {
        "SELECT id, slug, name, runner, playtime, NULL FROM games \
         WHERE playtime IS NOT NULL AND playtime > 0 \
         AND (runner IS NULL OR lower(trim(runner)) != 'steam') \
         ORDER BY id LIMIT 10001"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| invalid())?;
    let mut rows = stmt.query([]).map_err(|_| invalid())?;
    let mut games = Vec::new();
    let mut seen = 0usize;
    while let Some(row) = rows.next().map_err(|_| invalid())? {
        seen += 1;
        if seen > MAX_GAMES {
            return Err(SourceError::degraded("lutris_library_limit"));
        }
        let Ok(raw_id) = row.get::<_, i64>(0) else {
            continue;
        };
        if raw_id <= 0 {
            continue;
        }
        let slug = clean_opt_text(row.get::<_, Option<String>>(1).ok().flatten(), 200);
        let raw_name = clean_opt_text(row.get::<_, Option<String>>(2).ok().flatten(), 500);
        let runner = clean_opt_text(row.get::<_, Option<String>>(3).ok().flatten(), 128);
        if runner
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("steam"))
        {
            continue;
        }
        let Some(name) = raw_name.or_else(|| slug.clone()) else {
            continue;
        };
        let Ok(playtime_ref) = row.get_ref(4) else {
            continue;
        };
        let Some(total_s) = parse_playtime_seconds(playtime_ref) else {
            continue;
        };
        games.push(LutrisGame {
            id: raw_id as u64,
            slug,
            name,
            runner,
            total_s,
        });
    }
    Ok(games)
}

fn check_lutris_connection(configured: Option<String>) -> Value {
    let Some(path) = resolve_db_path(configured.as_deref()) else {
        return json!({"ok": false, "reason": "lutris_db_not_found", "game_count": null});
    };
    let conn = match open_readonly(&path) {
        Ok(Some(conn)) => conn,
        Ok(None) => {
            return json!({"ok": false, "reason": "lutris_db_not_found", "game_count": null});
        }
        Err(error) => {
            return json!({"ok": false, "reason": error.reason, "game_count": null});
        }
    };
    if let Err(error) = verify_games_schema(&conn) {
        return json!({"ok": false, "reason": error.reason, "game_count": null});
    }
    let count: Result<i64, _> = conn.query_row(
        "SELECT COUNT(*) FROM games WHERE runner IS NULL OR lower(trim(runner)) != 'steam'",
        [],
        |row| row.get(0),
    );
    match count {
        Ok(n) if n >= 0 => json!({"ok": true, "reason": null, "game_count": n}),
        _ => json!({"ok": false, "reason": "lutris_invalid_db", "game_count": null}),
    }
}

impl Lutris {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            poll_lock: tokio::sync::Mutex::new(()),
            rebaseline: AtomicBool::new(false),
        }
    }

    fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn check(&self, ctx: &SourceContext, generation: u64) -> PollResult {
        ctx.db.read(|_| Ok(()))?;
        if generation != self.gen() {
            return Err(PollError::Suspended);
        }
        if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
            self.rebaseline.store(true, Ordering::SeqCst);
            return Err(PollError::Suspended);
        }
        Ok(())
    }

    fn guarded_in_tx(
        ctx: &SourceContext,
        key: &str,
        names: &[String],
        writes: &[(String, Value)],
    ) -> kapi_store::Result<bool> {
        ctx.db.transaction(|c| {
            let rules = Ingest::store_rules(c)?;
            let probe = [("game", names.to_vec()), ("title", names.to_vec())];
            if matches_rules(&rules, &probe) {
                c.delete_setting(key)?;
                return Ok(false);
            }
            for (k, v) in writes {
                c.put_setting_json(k, v)?;
            }
            Ok(true)
        })
    }

    fn guarded_state(
        &self,
        ctx: &SourceContext,
        generation: u64,
        key: &str,
        names: &[String],
        writes: &[(String, Value)],
    ) -> PollResult<bool> {
        ctx.db.exclusive(|| -> PollResult<bool> {
            self.check(ctx, generation)?;
            Ok(Self::guarded_in_tx(ctx, key, names, writes)?)
        })
    }

    fn submit_guarded(
        &self,
        ctx: &SourceContext,
        generation: u64,
        key: &str,
        names: &[String],
        events: &[Event],
    ) -> PollResult<bool> {
        ctx.db.exclusive(|| -> PollResult<bool> {
            self.check(ctx, generation)?;
            if !Self::guarded_in_tx(ctx, key, names, &[])? {
                return Ok(false);
            }
            ctx.ingest.submit_events(events)?;
            Ok(true)
        })
    }

    #[allow(clippy::too_many_lines)]
    fn apply_games(
        &self,
        ctx: &SourceContext,
        games: &[LutrisGame],
        generation: u64,
    ) -> PollResult {
        let now = ctx.now();
        let mut state = object_of(load_state(&ctx.db, STATE_KEY)?);
        if self.rebaseline.swap(false, Ordering::SeqCst) {
            state.insert("rebaseline".into(), true.into());
        }
        let rebaseline = state.get("rebaseline").and_then(Value::as_bool) == Some(true);
        let identity = kapi_store::device::device_id(&ctx.db)?;

        for item in games {
            self.check(ctx, generation)?;
            let key = game_key(item.id);
            let mut previous = load_state(&ctx.db, &key)?.map(|v| object_of(Some(v)));
            let mut names = vec![item.name.clone()];
            if let Some(slug) = &item.slug {
                names.push(slug.clone());
            }
            if let Some(prev) = &previous {
                for field in ["name", "slug"] {
                    names.extend(prev.get(field).and_then(Value::as_str).map(str::to_owned));
                }
                let pending = prev.get("pending_event");
                for field in ["title", "subtitle"] {
                    names.extend(
                        pending
                            .and_then(|p| p.get(field))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    );
                }
            }
            if !self.guarded_state(ctx, generation, &key, &names, &[])? {
                continue;
            }
            // Write-ahead recovery: finish a previously staged event before deriving any new delta.
            if previous
                .as_ref()
                .is_some_and(|p| p.contains_key("pending_event"))
            {
                if !rebaseline {
                    if let Some(pending) = previous
                        .as_ref()
                        .and_then(|p| p.get("pending_event"))
                        .cloned()
                    {
                        let event = Event::from_value(&pending)?;
                        if !self.submit_guarded(ctx, generation, &key, &names, &[event])? {
                            continue;
                        }
                        self.check(ctx, generation)?;
                    }
                }
                if let Some(prev) = previous.as_mut() {
                    prev.remove("pending_event");
                }
                let write = [(
                    key.clone(),
                    Value::Object(previous.clone().unwrap_or_default()),
                )];
                if !self.guarded_state(ctx, generation, &key, &names, &write)? {
                    continue;
                }
            }

            let before = previous
                .as_ref()
                .and_then(|p| p.get("total_s").and_then(Value::as_u64));
            let high = before.map_or(item.total_s, |b| b.max(item.total_s));
            let paused_gap = match &previous {
                Some(prev) => match prev.get("observed_at").and_then(Value::as_str) {
                    Some(observed) => kapi_store::queries::pause_overlaps_range(
                        &ctx.db,
                        observed,
                        &now.timestamp(),
                    )?,
                    None => true,
                },
                None => false,
            };

            if let Some(b) = before.filter(|b| item.total_s > *b && !rebaseline && !paused_gap) {
                let delta_s = item.total_s - b;
                let observed_from = previous
                    .as_ref()
                    .and_then(|p| p.get("observed_at"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let started = now
                    .checked_add_seconds(-(delta_s as i64))
                    .ok_or_else(|| PollError::Other("timestamp overflow".into()))?;
                let meta = json!({
                    "lutris_id": item.id,
                    "slug": item.slug,
                    "runner": item.runner,
                    "timing": "estimated",
                    "estimated": true,
                    "observed_from": observed_from,
                    "observed_until": now.timestamp(),
                    "playtime_before_seconds": b,
                    "playtime_after_seconds": item.total_s,
                });
                let event = Event::from_value(&json!({
                    "kind": "span",
                    "type": "game",
                    "source": "lutris",
                    "device_id": identity,
                    "dedup_key": format!("lutris:play:{}:{b}:{}", item.id, item.total_s),
                    "title": item.name,
                    "started_at": started.json(),
                    "duration_s": delta_s,
                    "meta": meta,
                }))?;
                let write = [(
                    key.clone(),
                    json!({
                        "total_s": high,
                        "observed_at": now.timestamp(),
                        "lutris_id": item.id,
                        "slug": item.slug,
                        "name": item.name,
                        "runner": item.runner,
                        "pending_event": event.to_value(),
                    }),
                )];
                if !self.guarded_state(ctx, generation, &key, &names, &write)? {
                    continue;
                }
                if !self.submit_guarded(ctx, generation, &key, &names, &[event])? {
                    continue;
                }
                self.check(ctx, generation)?;
            }

            let write = [(
                key.clone(),
                json!({
                    "total_s": high,
                    "observed_at": now.timestamp(),
                    "lutris_id": item.id,
                    "slug": item.slug,
                    "name": item.name,
                    "runner": item.runner,
                }),
            )];
            self.guarded_state(ctx, generation, &key, &names, &write)?;
        }

        state.insert("rebaseline".into(), false.into());
        ctx.db.exclusive(|| -> PollResult {
            self.check(ctx, generation)?;
            ctx.db
                .transaction(|c| c.put_setting_json(STATE_KEY, &Value::Object(state.clone())))?;
            Ok(())
        })?;
        Ok(())
    }
}

impl Source for Lutris {
    fn name(&self) -> &'static str {
        "lutris"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["db_path"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "lutris_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "db_path", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let db_path = validate_local_path(
            f.optional_string("db_path")?,
            "Geçersiz Lutris veritabanı yolu",
        )?;
        let poll = f.integer("poll_seconds", 300, 30, 86_400)?;
        let mut settings = Settings::default();
        settings.values.insert("enabled".into(), enabled.into());
        settings.values.insert("db_path".into(), json!(db_path));
        settings.values.insert("poll_seconds".into(), poll.into());
        Ok(settings)
    }

    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let path_changed = old.opt_str("db_path") != new.opt_str("db_path");
        if path_changed {
            Ingest::clear_source_state_in(c, "lutris")?;
        }
        if path_changed || old.enabled() != new.enabled() {
            let mut state = object_of(c.setting_json(STATE_KEY)?);
            state.insert("rebaseline".into(), true.into());
            c.put_setting_json(STATE_KEY, &Value::Object(state))?;
        }
        Ok(ConfigureEffects::default())
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(ingest.delete_source_data("lutris")?)
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let generation = self.gen();
            self.check(ctx, generation)?;
            let configured = ctx.settings.opt_str("db_path").map(str::to_owned);
            let games = tokio::task::spawn_blocking(move || read_lutris_games(configured))
                .await
                .map_err(|_| PollError::Other("lutris reader join".into()))??;
            self.check(ctx, generation)?;
            self.apply_games(ctx, &games, generation)?;
            ctx.publish(SourceStatus::new("lutris", true, State::Ok).last_sync(ctx.now()));
            Ok(())
        })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let configured = ctx.settings.opt_str("db_path").map(str::to_owned);
            let result = tokio::task::spawn_blocking(move || check_lutris_connection(configured))
                .await
                .map_err(|_| crate::error::RunnerError::value("Lutris kontrolü başarısız"))?;
            Ok(result)
        })
    }

    fn paused<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.rebaseline.store(true, Ordering::SeqCst);
        })
    }
}
