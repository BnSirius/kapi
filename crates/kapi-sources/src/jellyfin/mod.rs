//! Read-only self-hosted Jellyfin media server collector.
//!
//! * `base_url` allows only `https://`, or `http://` targeting loopback/private LAN hosts.
//!   Credentials/userinfo, query, fragment, port 0, and unspecified/link-local/multicast
//!   addresses (including cloud metadata) are always rejected.
//! * `api_key` is write-only: `public_settings()` exposes only `api_key_set: bool`, and
//!   the key travels strictly in `Authorization: MediaBrowser Token="<key>"`.
//! * `test_connection` never leaks a stored `api_key` to a candidate `base_url` or `user_id`.
//!
//! Until `kapi_model::Source` defines a `jellyfin` variant, events and `now` slots use
//! [`INGEST_SOURCE`] (`"scrobble"`) with `scrobble:jellyfin:<sha256>` and `meta.collector`.
use crate::common::pause_epoch;
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, BoxFuture, Method, Request, Transport};
use crate::json::parse_unique;
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_strip, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const NAME: &str = "jellyfin";
pub const INGEST_SOURCE: &str = "scrobble";
pub const SECRET_NAME: &str = "source:jellyfin:api_key";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const ROUND_TIMEOUT: Duration = Duration::from_secs(25);
const HISTORY_LIMIT: usize = 100;
const TICKS_PER_SECOND: i64 = 10_000_000;
const MAX_DURATION_S: i64 = 7 * 86_400;
const MAX_TEXT_LEN: usize = 500;

pub struct Jellyfin {
    generation: AtomicU64,
    poll_lock: tokio::sync::Mutex<()>,
    http_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
}
impl Default for Jellyfin {
    fn default() -> Self {
        Self::new()
    }
}
impl Jellyfin {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            poll_lock: tokio::sync::Mutex::new(()),
            http_lock: tokio::sync::Mutex::new(()),
            retry_at: Mutex::new(None),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
mod parse;

use parse::{history_event, retry_seconds, session_item, validate_api_key};
pub use parse::{validate_base_url, validate_user_id};

struct Env<'a> {
    base_url: &'a str,
    key: Option<String>,
    transport: &'a Arc<dyn Transport>,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
}
struct Guard {
    generation: u64,
    epoch: i64,
}

impl Jellyfin {
    fn ready(&self, ctx: &SourceContext, g: &Guard) -> PollResult {
        if g.generation != self.generation.load(Ordering::SeqCst)
            || !ctx.is_active()
            || !ctx.settings.enabled()
            || ctx.ingest.is_paused()?
            || pause_epoch(&ctx.db)? != g.epoch
        {
            return Err(PollError::Suspended);
        }
        Ok(())
    }
    fn req(&self, env: &Env<'_>, path: &str, params: &[(&str, String)]) -> PollResult<Request> {
        let mut url = Url::parse(&format!("{}{path}", env.base_url))
            .map_err(|_| PollError::Other("url".into()))?;
        if !params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(params.iter().map(|(k, v)| (*k, v.as_str())));
        }
        let agent = format!("kapi/{}", crate::VERSION);
        let auth = env
            .key
            .as_deref()
            .map(|k| format!("MediaBrowser Token=\"{k}\""));
        Ok(match auth.as_deref() {
            Some(h) => Request::new(
                Method::Get,
                url,
                &[("user-agent", &agent), ("authorization", h)],
            ),
            None => Request::new(Method::Get, url, &[("user-agent", &agent)]),
        })
    }
    async fn send_json(
        &self,
        env: &Env<'_>,
        guarded: Option<(&SourceContext, &Guard)>,
        req: Request,
    ) -> PollResult<Value> {
        let _http = self.http_lock.lock().await;
        if let Some((ctx, g)) = guarded {
            self.ready(ctx, g)?;
        }
        if lock(&self.retry_at).is_some_and(|at| (env.clock)() < at) {
            return Err(SourceError::degraded("jellyfin_rate_limited").into());
        }
        let mut retry = None;
        let out: Result<Value, (&'static str, bool, bool)> =
            match exchange(env.transport.as_ref(), req, MAX_RESPONSE_BYTES, |s| {
                s == 200
            })
            .await
            {
                Err(_) => Err(("jellyfin_unavailable", true, false)),
                Ok(ex) => match ex.status {
                    200 => match ex.body {
                        Some(Ok(raw)) => parse_unique(&raw)
                            .map_err(|_| ("jellyfin_invalid_response", false, false)),
                        _ => Err(("jellyfin_invalid_response", false, false)),
                    },
                    401 | 403 => Err(("jellyfin_auth_required", false, false)),
                    404 => Err(("jellyfin_not_found", false, false)),
                    429 => {
                        retry = Some(retry_seconds(&ex.headers));
                        Err(("jellyfin_rate_limited", false, true))
                    }
                    s if s >= 500 => Err(("jellyfin_unavailable", true, false)),
                    _ => Err(("jellyfin_http_error", false, false)),
                },
            };
        if let Some((ctx, g)) = guarded {
            self.ready(ctx, g)?;
        }
        if let Some(secs) = retry {
            *lock(&self.retry_at) = (env.clock)().checked_add_seconds(secs);
        }
        out.map_err(|(r, u, d)| SourceError::with(r, u, d).into())
    }
    async fn fetch_test(&self, env: &Env<'_>, path: &str) -> Result<Value, String> {
        let req = self
            .req(env, path, &[])
            .map_err(|_| "jellyfin_invalid_url".to_owned())?;
        self.send_json(env, None, req).await.map_err(|e| match e {
            PollError::Source(se) => se.reason,
            _ => "jellyfin_unavailable".to_owned(),
        })
    }
    fn clear_both_now(&self, ingest: &Ingest) {
        let _ = ingest.clear_now_if_source("listening", INGEST_SOURCE);
        let _ = ingest.clear_now_if_source("watching", INGEST_SOURCE);
    }
}

impl Source for Jellyfin {
    fn name(&self) -> &'static str {
        NAME
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["base_url", "user_id", "api_key"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "jellyfin_unavailable"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(
            values,
            &[
                "enabled",
                "base_url",
                "user_id",
                "api_key",
                "poll_seconds",
                "include_music",
                "include_video",
            ],
        )?;
        let enabled = f.boolean("enabled", false)?;
        let raw_url = f.string("base_url", "", usize::MAX)?;
        let url = if py_strip(&raw_url).is_empty() {
            String::new()
        } else {
            validate_base_url(&raw_url)?
        };
        let raw_uid = f.string("user_id", "", 128)?;
        let uid = if py_strip(&raw_uid).is_empty() {
            String::new()
        } else {
            validate_user_id(&raw_uid)?
        };
        let key = f
            .secret("api_key")?
            .map(|k| validate_api_key(&k))
            .transpose()?;
        let poll = f.integer("poll_seconds", 60, 30, 86_400)?;
        let (music, video) = (
            f.boolean("include_music", true)?,
            f.boolean("include_video", true)?,
        );
        if enabled && (url.is_empty() || uid.is_empty()) {
            return Err(err("Sunucu adresi ve kullanıcı kimliği gerekli"));
        }
        let mut s = Settings::default();
        let vals = [
            ("enabled", json!(enabled)),
            ("base_url", json!(url)),
            ("user_id", json!(uid)),
            ("poll_seconds", json!(poll)),
            ("include_music", json!(music)),
            ("include_video", json!(video)),
        ];
        for (k, v) in vals {
            s.values.insert(k.into(), v);
        }
        if let Some(k) = key {
            s.secrets.insert("api_key".into(), k);
        }
        Ok(s)
    }
    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut v = settings.values.clone();
        v.insert("api_key_set".into(), db.has_secret(SECRET_NAME)?.into());
        Ok(Value::Object(v))
    }
    fn configure(
        &self,
        c: &Conn<'_>,
        old: &Settings,
        new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let changed =
            old.str("base_url") != new.str("base_url") || old.str("user_id") != new.str("user_id");
        if changed && !new.secrets.contains_key("api_key") {
            c.delete_secret(SECRET_NAME)?;
        }
        if let Some(k) = new.secrets.remove("api_key") {
            if k.is_empty() {
                c.delete_secret(SECRET_NAME)?;
            } else {
                c.set_secret(SECRET_NAME, &k)?;
            }
        }
        *lock(&self.retry_at) = None;
        Ok(ConfigureEffects::default())
    }
    fn clear_now(&self, ingest: &Ingest) {
        self.clear_both_now(ingest);
    }
    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.clear_both_now(ingest);
        Ok(0)
    }
    fn paused<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_both_now(&ctx.ingest) })
    }
    fn failed<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_both_now(&ctx.ingest) })
    }
    fn close<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.clear_both_now(&ctx.ingest) })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        _candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            let failed = |r: &str| json!({"ok": false, "reason": r});
            let (url, uid) = (ctx.settings.str("base_url"), ctx.settings.str("user_id"));
            if url.is_empty() || uid.is_empty() {
                return Ok(failed("jellyfin_settings_required"));
            }
            let stored = ctx
                .db
                .read(|c| c.setting_json("source:jellyfin"))?
                .and_then(|v| {
                    Some((
                        v.get("base_url")?.as_str()?.to_owned(),
                        v.get("user_id")?.as_str()?.to_owned(),
                    ))
                });
            let same = stored.as_ref().is_some_and(|(u, id)| u == url && id == uid);
            let key = match ctx.settings.secrets.get("api_key") {
                Some(c) if !c.is_empty() => Some(c.clone()),
                Some(_) => None,
                None if same => ctx.db.secret(SECRET_NAME)?.map(|s| s.to_string()),
                None => None,
            };
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                base_url: url,
                key,
                transport: &ctx.transport,
                clock,
            };
            let info = match self.fetch_test(&env, "/System/Info/Public").await {
                Ok(v) => v,
                Err(r) => return Ok(failed(&r)),
            };
            let user = match self.fetch_test(&env, &format!("/Users/{uid}")).await {
                Ok(v) => v,
                Err(r) => return Ok(failed(&r)),
            };
            if user.get("Id").and_then(Value::as_str).is_none() {
                return Ok(failed("jellyfin_invalid_response"));
            }
            Ok(
                json!({"ok": true, "reason": null, "server_name": info.get("ServerName").and_then(Value::as_str), "version": info.get("Version").and_then(Value::as_str)}),
            )
        })
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let guard = Guard {
                generation: self.generation.load(Ordering::SeqCst),
                epoch: pause_epoch(&ctx.db)?,
            };
            if !ctx.is_active() || !ctx.settings.enabled() || ctx.ingest.is_paused()? {
                self.clear_both_now(&ctx.ingest);
                return Ok(());
            }
            self.ready(ctx, &guard)?;
            let (url, uid) = (ctx.settings.str("base_url"), ctx.settings.str("user_id"));
            if url.is_empty() || uid.is_empty() {
                return Err(SourceError::new("jellyfin_settings_required").into());
            }
            let music = ctx
                .settings
                .values
                .get("include_music")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let video = ctx
                .settings
                .values
                .get("include_video")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let key = ctx.db.secret(SECRET_NAME)?.map(|s| s.to_string());
            let clock: &(dyn Fn() -> Utc + Send + Sync) = ctx.clock.as_ref();
            let env = Env {
                base_url: url,
                key,
                transport: &ctx.transport,
                clock,
            };
            let now = ctx.now();
            let round = async {
                let sreq = self.req(&env, "/Sessions", &[])?;
                let sessions = self.send_json(&env, Some((ctx, &guard)), sreq).await?;
                self.ready(ctx, &guard)?;
                let items = sessions
                    .as_array()
                    .ok_or_else(|| SourceError::new("jellyfin_invalid_response"))?;
                let (mut audio, mut vid) = (None, None);
                for s in items.iter().filter(|s| {
                    s.get("UserId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .eq_ignore_ascii_case(uid)
                }) {
                    if let Some((slot, payload)) = s
                        .get("NowPlayingItem")
                        .and_then(Value::as_object)
                        .and_then(|i| session_item(i, music, video, now))
                    {
                        if slot == "listening" && audio.is_none() {
                            audio = Some(payload);
                        } else if slot == "watching" && vid.is_none() {
                            vid = Some(payload);
                        }
                    }
                }
                ctx.ingest
                    .set_now("listening", INGEST_SOURCE, audio.as_ref())?;
                ctx.ingest
                    .set_now("watching", INGEST_SOURCE, vid.as_ref())?;
                let mut types = Vec::new();
                if video {
                    types.extend(["Movie", "Episode"]);
                }
                if music {
                    types.push("Audio");
                }
                if !types.is_empty() {
                    let params = [
                        ("Filters", "IsPlayed".into()),
                        ("Recursive", "true".into()),
                        ("IncludeItemTypes", types.join(",")),
                        ("SortBy", "DatePlayed".into()),
                        ("SortOrder", "Descending".into()),
                        ("Fields", "ProviderIds,Overview,Genres,RunTimeTicks".into()),
                        ("Limit", HISTORY_LIMIT.to_string()),
                    ];
                    let ireq = self.req(&env, &format!("/Users/{uid}/Items"), &params)?;
                    let data = self.send_json(&env, Some((ctx, &guard)), ireq).await?;
                    self.ready(ctx, &guard)?;
                    let rows = data
                        .get("Items")
                        .and_then(Value::as_array)
                        .ok_or_else(|| SourceError::new("jellyfin_invalid_response"))?;
                    let device_id = kapi_store::device::device_id(&ctx.db)?;
                    let mut events = Vec::new();
                    for item in rows.iter().filter_map(Value::as_object) {
                        if let Some(ev) = history_event(item, &device_id, music, video)? {
                            events.push(ev);
                        }
                    }
                    if !events.is_empty() {
                        ctx.ingest.submit_events(&events)?;
                    }
                }
                ctx.publish(SourceStatus::new(NAME, true, State::Ok).last_sync(now));
                Ok(())
            };
            tokio::time::timeout(ROUND_TIMEOUT, round)
                .await
                .unwrap_or_else(|_| Err(SourceError::unreachable("jellyfin_unavailable").into()))
        })
    }
}
