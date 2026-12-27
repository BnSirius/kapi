//! Read-only local Linux MPRIS (`org.mpris.MediaPlayer2.*`) media collector.
//!
//! Uses an injectable [`MprisBackend`] trait so tests run purely in-memory without touching
//! a real D-Bus session bus. The default [`DbusMprisBackend`] queries `busctl --user` with
//! fixed arguments (no shell, bounded timeout, read-only) and reports `mpris_unavailable`
//! cleanly when `busctl` or the session bus is absent.
//!
//! Because `kapi_model::Source` does not yet define a dedicated `mpris` variant, emitted
//! events and `now` slots use [`INGEST_SOURCE`] (`"scrobble"`) with a
//! `scrobble:mpris:<sha256>` dedup key and `meta.collector = "mpris"`.
use crate::common::{pause_epoch, stable_key};
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::BoxFuture;
use crate::settings::{err, Fields, Settings};
use crate::source::{Source, SourceContext, SourceStatus, State};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::Database;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const NAME: &str = "mpris";
/// Valid `kapi_model::Source` used until a dedicated `mpris` enum variant is added.
pub const INGEST_SOURCE: &str = "scrobble";
pub const STATE_KEY: &str = "source:mpris:state";
const ROUND_TIMEOUT: Duration = Duration::from_secs(15);
const CMD_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CMD_BYTES: usize = 256 * 1024;
const MAX_PLAYERS: usize = 32;
const MAX_FILTER_ITEMS: usize = 32;
const MAX_FILTER_LEN: usize = 128;
const MAX_TEXT_LEN: usize = 500;
const BUS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
}
impl PlaybackStatus {
    pub fn parse(text: &str) -> Self {
        match py_strip(text) {
            "Playing" => Self::Playing,
            "Paused" => Self::Paused,
            _ => Self::Stopped,
        }
    }
}

/// Snapshot of one MPRIS player read from the session bus (or a mock backend).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MprisSnapshot {
    pub bus_name: String,
    pub identity: Option<String>,
    pub status: PlaybackStatus,
    pub is_video: bool,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub length_s: Option<i64>,
    pub position_s: Option<i64>,
    pub track_id: Option<String>,
}
impl MprisSnapshot {
    fn player_key(&self) -> String {
        let s = self
            .bus_name
            .strip_prefix(BUS_PREFIX)
            .unwrap_or(&self.bus_name);
        py_strip(s).to_ascii_lowercase()
    }
    fn artist_text(&self) -> String {
        let joined = self
            .artists
            .iter()
            .map(|a| py_strip(a))
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        truncate(&joined, MAX_TEXT_LEN)
    }
    fn track_key(&self) -> String {
        let kind = if self.is_video { "video" } else { "audio" };
        let album = self.album.as_deref().map(py_strip).unwrap_or("");
        let tid = self.track_id.as_deref().map(py_strip).unwrap_or("");
        format!(
            "{}|{kind}|{tid}|{}|{}|{album}",
            self.player_key(),
            py_strip(&self.title),
            self.artist_text()
        )
    }
}

/// Injectable read-only backend for querying active MPRIS players.
pub trait MprisBackend: Send + Sync {
    fn list_players(&self) -> Result<Vec<MprisSnapshot>, String>;
}

/// Production backend backed by `busctl --user` (no shell, read-only, timeout-bounded).
#[derive(Default)]
pub struct DbusMprisBackend;

impl DbusMprisBackend {
    fn run_busctl(args: &[&str]) -> Result<Value, String> {
        let fail = || "mpris_unavailable".to_owned();
        let mut child = Command::new("busctl")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| fail())?;
        let reader = child.stdout.take().map(|out| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let res = out.take(MAX_CMD_BYTES as u64 + 1).read_to_end(&mut buf);
                res.map(|_| buf)
            })
        });
        let deadline = Instant::now() + CMD_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(st)) if st.success() => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(handle) = reader {
                        let _ = handle.join();
                    }
                    return Err(fail());
                }
            }
        }
        let buf = match reader {
            Some(handle) => handle.join().map_err(|_| fail())?.map_err(|_| fail())?,
            None => Vec::new(),
        };
        if buf.len() > MAX_CMD_BYTES {
            return Err(fail());
        }
        serde_json::from_slice(&buf).map_err(|_| fail())
    }
    fn read_prop(bus: &str, prop: &str) -> Option<Value> {
        let out = Self::run_busctl(&[
            "--user",
            "--json=short",
            "call",
            bus,
            PLAYER_PATH,
            PROPS_IFACE,
            "Get",
            "ss",
            PLAYER_IFACE,
            prop,
        ])
        .ok()?;
        let data = out.get("data")?.as_array()?.first()?;
        Some(data.get("data").cloned().unwrap_or_else(|| data.clone()))
    }
    fn read_player(bus: &str) -> Option<MprisSnapshot> {
        let status = PlaybackStatus::parse(Self::read_prop(bus, "PlaybackStatus")?.as_str()?);
        let meta = Self::read_prop(bus, "Metadata")?.as_object().cloned()?;
        let vstr = |k: &str| {
            let v = meta.get(k)?;
            let s = py_strip(v.get("data").unwrap_or(v).as_str()?);
            (!s.is_empty()).then(|| truncate(s, MAX_TEXT_LEN))
        };
        let vi64 = |k: &str| {
            let inner = meta.get(k).map(|v| v.get("data").unwrap_or(v))?;
            inner
                .as_i64()
                .or_else(|| inner.as_u64().and_then(|u| i64::try_from(u).ok()))
        };
        let artists: Vec<String> = meta
            .get("xesam:artist")
            .and_then(|v| v.get("data").unwrap_or(v).as_array())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| truncate(py_strip(s), MAX_TEXT_LEN))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let title = vstr("xesam:title")?;
        let length_s = vi64("mpris:length")
            .filter(|&us| us > 0)
            .map(|us| us / 1_000_000);
        let position_s = Self::read_prop(bus, "Position")
            .and_then(|v| v.as_i64())
            .filter(|&us| us >= 0)
            .map(|us| us / 1_000_000);
        let url_hint = vstr("xesam:url").unwrap_or_default();
        let is_video = artists.is_empty()
            && (url_hint.ends_with(".mkv")
                || url_hint.ends_with(".mp4")
                || url_hint.ends_with(".webm")
                || url_hint.contains("youtube.com/watch"));
        Some(MprisSnapshot {
            bus_name: bus.to_owned(),
            identity: None,
            status,
            is_video,
            title,
            artists,
            album: vstr("xesam:album"),
            length_s,
            position_s,
            track_id: vstr("mpris:trackid"),
        })
    }
}

impl MprisBackend for DbusMprisBackend {
    fn list_players(&self) -> Result<Vec<MprisSnapshot>, String> {
        let list = Self::run_busctl(&["--user", "--json=short", "list"])?;
        let entries = list
            .as_array()
            .ok_or_else(|| "mpris_unavailable".to_owned())?;
        let names: Vec<String> = entries
            .iter()
            .filter_map(|e| e.get("name").and_then(Value::as_str))
            .filter(|n| {
                n.starts_with(BUS_PREFIX)
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            })
            .take(MAX_PLAYERS)
            .map(str::to_owned)
            .collect();
        Ok(names.iter().filter_map(|n| Self::read_player(n)).collect())
    }
}

#[derive(Debug, Clone)]
struct ActiveSession {
    track_key: String,
    player_key: String,
    is_video: bool,
    title: String,
    artist: String,
    album: Option<String>,
    length_s: Option<i64>,
    since: Utc,
    last_seen: Utc,
    played_s: i64,
    last_position_s: Option<i64>,
}

pub struct Mpris {
    backend: Arc<dyn MprisBackend>,
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    active: Mutex<Option<ActiveSession>>,
}
impl Default for Mpris {
    fn default() -> Self {
        Self::new()
    }
}
impl Mpris {
    pub fn new() -> Self {
        Self::with_backend(Arc::new(DbusMprisBackend))
    }
    pub fn with_backend(backend: Arc<dyn MprisBackend>) -> Self {
        Self {
            backend,
            generation: AtomicU64::new(0),
            poll_lock: tokio::sync::Mutex::new(()),
            active: Mutex::new(None),
        }
    }
    fn clear_active_and_now(&self, ingest: &Ingest) {
        *lock(&self.active) = None;
        let _ = ingest.clear_now_if_source("listening", INGEST_SOURCE);
        let _ = ingest.clear_now_if_source("watching", INGEST_SOURCE);
    }
    fn qualifies(s: &ActiveSession, min_seconds: i64) -> bool {
        s.played_s > 0
            && (s.played_s >= min_seconds
                || s.length_s
                    .is_some_and(|len| len > 0 && s.played_s * 2 >= len))
    }
    fn build_event(ctx: &SourceContext, s: &ActiveSession) -> PollResult<Event> {
        let device_id = kapi_store::device::device_id(&ctx.db)?;
        let ev_type = if s.is_video { "watch" } else { "listen" };
        let hash = stable_key(&json!([
            NAME,
            ev_type,
            s.player_key,
            s.track_key,
            s.since.timestamp()
        ]))?;
        let artist = if s.artist.is_empty() {
            Value::Null
        } else {
            json!(s.artist)
        };
        let val = json!({
            "kind": "span", "type": ev_type, "source": INGEST_SOURCE, "device_id": device_id,
            "dedup_key": format!("{INGEST_SOURCE}:mpris:{hash}"), "title": s.title, "subtitle": artist,
            "started_at": s.since.json(), "duration_s": s.played_s.max(1),
            "meta": { "collector": NAME, "player": s.player_key, "artist": artist, "album": s.album, "length_s": s.length_s },
        });
        Ok(Event::from_value(&val)?)
    }
    fn write_now(ctx: &SourceContext, s: &ActiveSession) -> PollResult {
        if s.is_video {
            let _ = ctx.ingest.clear_now_if_source("listening", INGEST_SOURCE);
            ctx.ingest.set_now(
                "watching",
                INGEST_SOURCE,
                Some(&json!({"title": s.title, "since": s.since.json(), "type": "movie"})),
            )?;
        } else {
            let _ = ctx.ingest.clear_now_if_source("watching", INGEST_SOURCE);
            let artist = if s.artist.is_empty() {
                "Unknown Artist"
            } else {
                s.artist.as_str()
            };
            ctx.ingest.set_now("listening", INGEST_SOURCE, Some(&json!({"artist": artist, "title": s.title, "album": s.album, "since": s.since.json()})))?;
        }
        Ok(())
    }
    fn matches_filters(snap: &MprisSnapshot, allow: &[String], ignore: &[String]) -> bool {
        let key = snap.player_key();
        let ident = snap
            .identity
            .as_deref()
            .map(|s| py_strip(s).to_ascii_lowercase())
            .unwrap_or_default();
        let any = |xs: &[String]| {
            xs.iter().any(|p| {
                key.starts_with(p.as_str()) || (!ident.is_empty() && ident.starts_with(p.as_str()))
            })
        };
        (allow.is_empty() || any(allow)) && (ignore.is_empty() || !any(ignore))
    }
    fn advance(prev: &mut ActiveSession, snap: &MprisSnapshot, now: Utc, poll_s: i64) {
        let wall = (now.micros() - prev.last_seen.micros()).div_euclid(1_000_000);
        let max_step = (poll_s * 4).max(30);
        let pos = match (prev.last_position_s, snap.position_s) {
            (Some(a), Some(b)) if b >= a => Some(b - a),
            _ => None,
        };
        prev.played_s = prev
            .played_s
            .saturating_add(pos.unwrap_or_else(|| wall.max(0)).clamp(0, max_step));
        prev.last_seen = now;
        prev.last_position_s = snap.position_s;
        if prev.length_s.is_none() {
            prev.length_s = snap.length_s;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn truncate(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
fn string_list(values: &Map<String, Value>, key: &str) -> RunnerResult<Vec<String>> {
    let Some(val) = values.get(key) else {
        return Ok(Vec::new());
    };
    let arr = val
        .as_array()
        .ok_or_else(|| err("Oynatıcı listesi dizi olmalı"))?;
    if arr.len() > MAX_FILTER_ITEMS {
        return Err(err("Oynatıcı listesi çok uzun"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| err("Oynatıcı adı metin olmalı"))?;
        let c = py_strip(s).to_ascii_lowercase();
        if c.is_empty() || py_len(&c) > MAX_FILTER_LEN || c.bytes().any(|b| b <= b' ' || b == 0x7f)
        {
            return Err(err("Geçersiz oynatıcı adı"));
        }
        out.push(c);
    }
    Ok(out)
}
fn read_filter(settings: &Settings, key: &str) -> Vec<String> {
    settings
        .values
        .get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

impl Source for Mpris {
    fn name(&self) -> &'static str {
        NAME
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "mpris_unavailable"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let raw_values = values.clone();
        let f = Fields::new(
            values,
            &[
                "enabled",
                "poll_seconds",
                "allow_players",
                "ignore_players",
                "min_seconds",
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let poll_seconds = f.integer("poll_seconds", 15, 10, 300)?;
        let min_seconds = f.integer("min_seconds", 30, 15, 600)?;
        let allow_players = string_list(&raw_values, "allow_players")?;
        let ignore_players = string_list(&raw_values, "ignore_players")?;
        let mut s = Settings::default();
        s.values.extend([
            ("enabled".into(), enabled.into()),
            ("poll_seconds".into(), poll_seconds.into()),
            ("min_seconds".into(), min_seconds.into()),
            ("allow_players".into(), json!(allow_players)),
            ("ignore_players".into(), json!(ignore_players)),
        ]);
        Ok(s)
    }

    fn clear_now(&self, ingest: &Ingest) {
        self.clear_active_and_now(ingest);
    }
    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.clear_active_and_now(ingest);
        Ok(0)
    }
    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_active_and_now(&ctx.ingest) })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_active_and_now(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_active_and_now(&ctx.ingest) })
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let gen = self.generation.load(Ordering::SeqCst);
            let epoch = pause_epoch(&ctx.db)?;
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.clear_active_and_now(&ctx.ingest);
                return Ok(());
            }
            let backend = self.backend.clone();
            let players = tokio::task::spawn_blocking(move || backend.list_players())
                .await
                .map_err(|_| SourceError::unreachable("mpris_unavailable"))?
                .map_err(|_| SourceError::unreachable("mpris_unavailable"))?;
            if gen != self.generation.load(Ordering::SeqCst)
                || !ctx.is_active()
                || !ctx.settings.enabled()
                || ctx.ingest.is_paused()?
                || pause_epoch(&ctx.db)? != epoch
            {
                self.clear_active_and_now(&ctx.ingest);
                return Err(PollError::Suspended);
            }
            let allow = read_filter(&ctx.settings, "allow_players");
            let ignore = read_filter(&ctx.settings, "ignore_players");
            let min_seconds = ctx
                .settings
                .values
                .get("min_seconds")
                .and_then(Value::as_i64)
                .unwrap_or(30);
            let poll_s = ctx
                .settings
                .values
                .get("poll_seconds")
                .and_then(Value::as_i64)
                .unwrap_or(15);
            let now = ctx.now();
            let playing = players.into_iter().find(|p| {
                p.status == PlaybackStatus::Playing
                    && !py_strip(&p.title).is_empty()
                    && Self::matches_filters(p, &allow, &ignore)
            });
            let (to_finalize, current_now) = {
                let mut guard = lock(&self.active);
                match playing {
                    Some(snap) => {
                        let key = snap.track_key();
                        if let Some(prev) = guard.as_mut().filter(|s| s.track_key == key) {
                            Self::advance(prev, &snap, now, poll_s);
                            (None, Some(prev.clone()))
                        } else {
                            let finished = guard.take();
                            let next = ActiveSession {
                                track_key: key,
                                player_key: snap.player_key(),
                                is_video: snap.is_video,
                                title: truncate(py_strip(&snap.title), MAX_TEXT_LEN),
                                artist: snap.artist_text(),
                                album: snap
                                    .album
                                    .as_deref()
                                    .map(py_strip)
                                    .filter(|s| !s.is_empty())
                                    .map(|s| truncate(s, MAX_TEXT_LEN)),
                                length_s: snap.length_s.filter(|&l| l > 0),
                                since: now,
                                last_seen: now,
                                played_s: snap.position_s.unwrap_or(0).max(0),
                                last_position_s: snap.position_s,
                            };
                            *guard = Some(next.clone());
                            (finished, Some(next))
                        }
                    }
                    None => (guard.take(), None),
                }
            };
            if let Some(prev) = to_finalize.filter(|p| Self::qualifies(p, min_seconds)) {
                ctx.ingest
                    .submit_events(&[Self::build_event(ctx, &prev)?])?;
            }
            if let Some(s) = current_now.as_ref() {
                Self::write_now(ctx, s)?;
            } else {
                let _ = ctx.ingest.clear_now_if_source("listening", INGEST_SOURCE);
                let _ = ctx.ingest.clear_now_if_source("watching", INGEST_SOURCE);
            }
            ctx.publish(SourceStatus::new(NAME, true, State::Ok).last_sync(now));
            Ok(())
        })
    }
}
