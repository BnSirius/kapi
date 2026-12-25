//! Read-only local Heroic Games Launcher collector.
//!
//! Reads cumulative playtime minutes from `<config_dir>/store/timestamp.json` and resolves
//! game titles/platforms from Heroic's local Epic (Legendary), GOG, Amazon (Nile) and
//! Sideload metadata files. Cumulative counters are never session clocks: only positive
//! deltas after a baseline (with no intervening pause or rebaseline) emit an estimated
//! `game` span event ending at observation time.
use crate::common::load_state;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::BoxFuture;
use crate::json::parse_plain;
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::{matches_rules, Ingest};
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub const STATE_KEY: &str = "source:heroic:state";
pub const GAME_PREFIX: &str = "source:heroic:game:";
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_GAMES: usize = 10_000;
const MAX_PLAYTIME_MINUTES: u64 = 10_000_000;
const MAX_PATH_CHARS: usize = 4096;
const ROUND_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Heroic {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    rebaseline: AtomicBool,
}

impl Default for Heroic {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct HeroicGame {
    app_name: String,
    title: String,
    platform: &'static str,
    total_minutes: u64,
}

enum ReadFileError {
    Io,
    Invalid,
}

fn sha_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn game_key(app_name: &str) -> String {
    format!("{GAME_PREFIX}{}", sha_hex(app_name))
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

fn default_config_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            candidates.push(path.join("heroic"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home);
        if path.is_absolute() {
            candidates.push(path.join(".config").join("heroic"));
            candidates.push(
                path.join(".var")
                    .join("app")
                    .join("com.heroicgameslauncher.hgl")
                    .join("config")
                    .join("heroic"),
            );
        }
    }
    candidates
}

fn resolve_config_dir(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return Some(PathBuf::from(path));
    }
    let candidates = default_config_candidates();
    for candidate in &candidates {
        if candidate.join("store").join("timestamp.json").is_file() {
            return Some(candidate.clone());
        }
    }
    candidates.into_iter().find(|candidate| candidate.is_dir())
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, ReadFileError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ReadFileError::Io),
    };
    let meta = file.metadata().map_err(|_| ReadFileError::Io)?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
        return Err(ReadFileError::Invalid);
    }
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ReadFileError::Io)?;
    if buf.len() > MAX_FILE_BYTES {
        return Err(ReadFileError::Invalid);
    }
    Ok(Some(buf))
}

fn parse_total_minutes(value: &Value) -> Option<u64> {
    let Value::Number(number) = value else {
        return None;
    };
    if let Some(u) = number.as_u64() {
        return (u <= MAX_PLAYTIME_MINUTES).then_some(u);
    }
    if let Some(i) = number.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_PLAYTIME_MINUTES).then_some(i as u64);
    }
    let f = number.as_f64()?;
    if f.is_finite() && (0.0..=(MAX_PLAYTIME_MINUTES as f64)).contains(&f) {
        Some(f.round() as u64)
    } else {
        None
    }
}

fn clean_title(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    let stripped = py_strip(text);
    if stripped.is_empty() || py_len(stripped) > 500 {
        return None;
    }
    Some(stripped.to_owned())
}

fn clean_app_name(text: &str) -> Option<String> {
    let stripped = py_strip(text);
    if stripped.is_empty() || py_len(stripped) > 200 {
        return None;
    }
    Some(stripped.to_owned())
}

fn parse_timestamps(raw: &[u8]) -> Result<Vec<(String, u64)>, SourceError> {
    let value = parse_plain(raw).map_err(|()| SourceError::degraded("heroic_invalid_data"))?;
    let Some(map) = value.as_object() else {
        return Err(SourceError::degraded("heroic_invalid_data"));
    };
    if map.len() > MAX_GAMES {
        return Err(SourceError::degraded("heroic_library_limit"));
    }
    let mut entries = Vec::new();
    for (raw_name, item) in map {
        let Some(app_name) = clean_app_name(raw_name) else {
            continue;
        };
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(total) = entry.get("totalPlayed").and_then(parse_total_minutes) else {
            continue;
        };
        entries.push((app_name, total));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn insert_entry(
    catalog: &mut HashMap<String, (String, &'static str)>,
    app_name: Option<&str>,
    title: Option<&Value>,
    platform: &'static str,
) {
    let Some(app_name) = app_name.and_then(clean_app_name) else {
        return;
    };
    let Some(title) = clean_title(title) else {
        return;
    };
    catalog.entry(app_name).or_insert((title, platform));
}

fn extract_list_entries(
    catalog: &mut HashMap<String, (String, &'static str)>,
    items: &[Value],
    platform: &'static str,
) {
    for item in items.iter().take(MAX_GAMES) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let app_name = obj
            .get("appName")
            .or_else(|| obj.get("app_name"))
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str);
        insert_entry(catalog, app_name, obj.get("title"), platform);
    }
}

fn ingest_metadata_file(
    catalog: &mut HashMap<String, (String, &'static str)>,
    path: &Path,
    platform: &'static str,
    array_keys: &[&str],
    allow_object_map: bool,
) {
    let Ok(Some(raw)) = read_bounded(path) else {
        return;
    };
    let Ok(value) = parse_plain(&raw) else {
        return;
    };
    match &value {
        Value::Array(items) => extract_list_entries(catalog, items, platform),
        Value::Object(map) => {
            let mut matched_list = false;
            for key in array_keys {
                if let Some(Value::Array(items)) = map.get(*key) {
                    extract_list_entries(catalog, items, platform);
                    matched_list = true;
                }
            }
            if !matched_list && allow_object_map {
                for (app_name, entry) in map.iter().take(MAX_GAMES) {
                    if let Some(obj) = entry.as_object() {
                        insert_entry(catalog, Some(app_name), obj.get("title"), platform);
                    }
                }
            }
        }
        _ => {}
    }
}

fn load_catalog(config_dir: &Path) -> HashMap<String, (String, &'static str)> {
    let mut catalog = HashMap::new();
    // Epic / Legendary
    ingest_metadata_file(
        &mut catalog,
        &config_dir
            .join("legendaryConfig")
            .join("legendary")
            .join("installed.json"),
        "epic",
        &[],
        true,
    );
    ingest_metadata_file(
        &mut catalog,
        &config_dir
            .join("store_cache")
            .join("legendary_library.json"),
        "epic",
        &["library", "games"],
        true,
    );
    // GOG
    ingest_metadata_file(
        &mut catalog,
        &config_dir.join("gog_store").join("installed.json"),
        "gog",
        &["installed"],
        false,
    );
    ingest_metadata_file(
        &mut catalog,
        &config_dir.join("store_cache").join("gog_library.json"),
        "gog",
        &["games", "library", "installed"],
        false,
    );
    // Amazon / Nile
    ingest_metadata_file(
        &mut catalog,
        &config_dir
            .join("nile_config")
            .join("nile")
            .join("installed.json"),
        "amazon",
        &["installed"],
        true,
    );
    ingest_metadata_file(
        &mut catalog,
        &config_dir.join("store_cache").join("nile_library.json"),
        "amazon",
        &["library", "games"],
        true,
    );
    // Sideload
    ingest_metadata_file(
        &mut catalog,
        &config_dir.join("sideload_apps").join("library.json"),
        "sideload",
        &["games"],
        false,
    );
    catalog
}

fn read_heroic_games(configured: Option<String>) -> Result<Vec<HeroicGame>, SourceError> {
    let Some(config_dir) = resolve_config_dir(configured.as_deref()) else {
        return Ok(Vec::new());
    };
    let timestamp_path = config_dir.join("store").join("timestamp.json");
    let raw = match read_bounded(&timestamp_path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Vec::new()),
        Err(ReadFileError::Io | ReadFileError::Invalid) => {
            return Err(SourceError::degraded("heroic_invalid_data"));
        }
    };
    let timestamps = parse_timestamps(&raw)?;
    let catalog = load_catalog(&config_dir);
    let games = timestamps
        .into_iter()
        .map(|(app_name, total_minutes)| {
            let (title, platform) = catalog
                .get(&app_name)
                .cloned()
                .unwrap_or_else(|| (app_name.clone(), "heroic"));
            HeroicGame {
                app_name,
                title,
                platform,
                total_minutes,
            }
        })
        .collect();
    Ok(games)
}

fn check_heroic_connection(configured: Option<String>) -> Value {
    let Some(config_dir) = resolve_config_dir(configured.as_deref()) else {
        return json!({"ok": false, "reason": "heroic_dir_not_found", "game_count": null});
    };
    if !config_dir.is_dir() {
        return json!({"ok": false, "reason": "heroic_dir_not_found", "game_count": null});
    }
    let timestamp_path = config_dir.join("store").join("timestamp.json");
    let raw = match read_bounded(&timestamp_path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return json!({"ok": false, "reason": "heroic_timestamp_missing", "game_count": null});
        }
        Err(ReadFileError::Io | ReadFileError::Invalid) => {
            return json!({"ok": false, "reason": "heroic_invalid_data", "game_count": null});
        }
    };
    match parse_timestamps(&raw) {
        Ok(entries) => json!({"ok": true, "reason": null, "game_count": entries.len()}),
        Err(error) => json!({"ok": false, "reason": error.reason, "game_count": null}),
    }
}

impl Heroic {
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
        games: &[HeroicGame],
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
            let key = game_key(&item.app_name);
            let mut previous = load_state(&ctx.db, &key)?.map(|v| object_of(Some(v)));
            let mut names = vec![item.title.clone(), item.app_name.clone()];
            if let Some(prev) = &previous {
                for field in ["title", "app_name"] {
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
            // Write-ahead recovery: replay a previously staged event before computing any new delta.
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
                .and_then(|p| p.get("total").and_then(Value::as_u64));
            let high = before.map_or(item.total_minutes, |b| b.max(item.total_minutes));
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

            if let Some(b) =
                before.filter(|b| item.total_minutes > *b && !rebaseline && !paused_gap)
            {
                let delta_min = item.total_minutes - b;
                let delta_s = delta_min.saturating_mul(60);
                let observed_from = previous
                    .as_ref()
                    .and_then(|p| p.get("observed_at"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let started = now
                    .checked_add_seconds(-(delta_s as i64))
                    .ok_or_else(|| PollError::Other("timestamp overflow".into()))?;
                let meta = json!({
                    "app_name": item.app_name,
                    "platform": item.platform,
                    "timing": "estimated",
                    "estimated": true,
                    "observed_from": observed_from,
                    "observed_until": now.timestamp(),
                    "playtime_before_minutes": b,
                    "playtime_after_minutes": item.total_minutes,
                });
                let event = Event::from_value(&json!({
                    "kind": "span",
                    "type": "game",
                    "source": "heroic",
                    "device_id": identity,
                    "dedup_key": format!("heroic:play:{}:{b}:{}", item.app_name, item.total_minutes),
                    "title": item.title,
                    "started_at": started.json(),
                    "duration_s": delta_s,
                    "meta": meta,
                }))?;
                let write = [(
                    key.clone(),
                    json!({
                        "total": high,
                        "observed_at": now.timestamp(),
                        "app_name": item.app_name,
                        "title": item.title,
                        "platform": item.platform,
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
                key,
                json!({
                    "total": high,
                    "observed_at": now.timestamp(),
                    "app_name": item.app_name,
                    "title": item.title,
                    "platform": item.platform,
                }),
            )];
            self.guarded_state(ctx, generation, &game_key(&item.app_name), &names, &write)?;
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

impl Source for Heroic {
    fn name(&self) -> &'static str {
        "heroic"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["config_dir"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "heroic_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "config_dir", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let config_dir = validate_local_path(
            f.optional_string("config_dir")?,
            "Geçersiz Heroic yapılandırma dizini",
        )?;
        let poll = f.integer("poll_seconds", 300, 30, 86_400)?;
        let mut settings = Settings::default();
        settings.values.insert("enabled".into(), enabled.into());
        settings
            .values
            .insert("config_dir".into(), json!(config_dir));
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
        let dir_changed = old.opt_str("config_dir") != new.opt_str("config_dir");
        if dir_changed {
            Ingest::clear_source_state_in(c, "heroic")?;
        }
        if dir_changed || old.enabled() != new.enabled() {
            let mut state = object_of(c.setting_json(STATE_KEY)?);
            state.insert("rebaseline".into(), true.into());
            c.put_setting_json(STATE_KEY, &Value::Object(state))?;
        }
        Ok(ConfigureEffects::default())
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(ingest.delete_source_data("heroic")?)
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let generation = self.gen();
            self.check(ctx, generation)?;
            let configured = ctx.settings.opt_str("config_dir").map(str::to_owned);
            let games = tokio::task::spawn_blocking(move || read_heroic_games(configured))
                .await
                .map_err(|_| PollError::Other("heroic reader join".into()))??;
            self.check(ctx, generation)?;
            self.apply_games(ctx, &games, generation)?;
            ctx.publish(SourceStatus::new("heroic", true, State::Ok).last_sync(ctx.now()));
            Ok(())
        })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let configured = ctx.settings.opt_str("config_dir").map(str::to_owned);
            let result = tokio::task::spawn_blocking(move || check_heroic_connection(configured))
                .await
                .map_err(|_| crate::error::RunnerError::value("Heroic kontrolü başarısız"))?;
            Ok(result)
        })
    }

    fn paused<'a>(&'a self, _ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.rebaseline.store(true, Ordering::SeqCst);
        })
    }
}
