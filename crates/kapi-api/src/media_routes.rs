//! Media metadata/image reads, TMDB/MusicBrainz configuration, and enrichment jobs.
use crate::bridge::{kview, KView};
use crate::handlers::{no_content, ok, S};
use crate::http::{object, Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::state::{dbf, AppState, Live, UnlockGen};
use crate::util::percent_encode;
use crate::vault_session::{blocking_ctx as blocking, gated, three_phase_async, IoStep, PlanStep};
use kapi_model::{json_text, Event, Utc};
use kapi_store::queries;
use serde_json::{json, Value};
use std::sync::Arc;

type C = Arc<Ctx>;

pub use kapi_store::media_target::{target_for, Target};

/// K33: the track length lookup of a listen whose source reported no duration (`None` for any
/// other event: a reported duration is never estimated, and nothing is asked without a name).
pub fn length_target_for(event: &Event) -> Option<Target> {
    use kapi_model::{EventType, Source};
    if !matches!(
        event.source,
        Source::Lastfm | Source::Listenbrainz | Source::Scrobble | Source::Maloja | Source::Koito
    ) || event.event_type != EventType::Listen
        || event.duration_s.is_some()
    {
        return None;
    }
    let (artist, title) = kapi_store::track_length::event_track(event)?;
    Some(Target {
        provider: "musicbrainz",
        kind: "track_length".into(),
        ids: Vec::new(),
        artist,
        title,
        album: String::new(),
    })
}

pub struct EventTarget {
    pub live: Arc<Live>,
    pub at: Utc,
    pub target: Target,
}

/// The reference `event_target`: the event the caller may see and its media target (all `404` on miss).
pub fn event_target(
    state: S<'_>,
    ctx: &Ctx,
    event_id: &str,
    owner: bool,
) -> Result<EventTarget, Fail> {
    if state.locked() && ctx.is_public() {
        return Err(Fail::new(404));
    }
    state.require_unlocked()?;
    let (live, view) = if owner {
        let auth = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
        let view = auth.view.ok_or_else(|| Fail::new(404))?;
        (auth.live, view)
    } else {
        let (live, _, view) = state.read_view(ctx)?;
        (live, view)
    };
    if event_id.chars().count() > 200 {
        return Err(Fail::new(404));
    }
    let event = queries::event_by_id(&live.db, event_id)
        .map_err(dbf)?
        .ok_or_else(|| Fail::new(404))?;
    let kv: KView = kview(&view)?;
    if !kv.event_allowed(&event.to_value()) {
        return Err(Fail::new(404));
    }
    let target = target_for(&event).ok_or_else(|| Fail::new(404))?;
    Ok(EventTarget {
        live,
        at: event.started_at,
        target,
    })
}

/// A JPEG the panel may render: the SOI marker, and the cache's own 512 KiB bound.
fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() <= 512 * 1024 && bytes.starts_with(&[0xff, 0xd8, 0xff])
}

pub async fn media_read(state: S<'_>, ctx: C, image: bool) -> R {
    let event_id = ctx.param(0).to_owned();
    let (entry, target, gen, public) = {
        let event_id = event_id.clone();
        blocking(state, &ctx, move |state, ctx| {
            state.with_state(|| {
                let found = event_target(state, ctx, &event_id, false)?;
                let mut cached =
                    kapi_store::media::cached(&found.live.db, &found.target.key()).map_err(dbf)?;
                // P7-07: the route labels the bytes `image/jpeg` and the panel trusts that (and the
                // 512 KiB bound). Whatever else the cache may hold is not an image to anyone.
                if let Some(entry) = cached.as_mut() {
                    if entry.image.as_deref().is_some_and(|bytes| !is_jpeg(bytes)) {
                        entry.image = None;
                    }
                }
                match cached {
                    Some(entry) if !(image && entry.image.is_none()) => {
                        Ok((entry, found.target, found.live.gen, ctx.is_public()))
                    }
                    _ => Err(Fail::new(404)),
                }
            })
        })
        .await?
    };
    let check_ctx = Arc::clone(&ctx);
    let expected = target.clone();
    let valid = move |checker: &Arc<AppState>| {
        let current = event_target(checker, &check_ctx, &event_id, false)?;
        if current.live.gen == gen && current.target == expected {
            Ok(())
        } else {
            Err(Fail::new(404))
        }
    };
    if image {
        let bytes = entry.image.unwrap_or_default();
        return gated(
            state,
            200,
            "image/jpeg",
            bytes,
            &[
                ("content-security-policy", "default-src 'none'; sandbox"),
                ("content-disposition", "inline; filename=\"cover.jpg\""),
                ("cross-origin-resource-policy", "same-origin"),
            ],
            valid,
        )
        .await;
    }
    let mut metadata = entry.metadata;
    if public {
        // display fields only: no provider catalog paths/ids or unknown keys
        metadata = kapi_views::public::project_media(&metadata);
    }
    if entry.image.is_some() {
        let prefix = if public { "/public" } else { "/v1" };
        if let Some(map) = metadata.as_object_mut() {
            map.insert(
                "image".into(),
                json!({
                    "url": format!("{prefix}/media/events/{}/image", percent_encode(ctx.param(0))),
                    "content_type": "image/jpeg",
                    "width": entry.width,
                    "height": entry.height,
                }),
            );
        }
    }
    let text = json_text(&metadata).map_err(|_| Fail::new(500))?;
    gated(
        state,
        200,
        "application/json",
        text.into_bytes(),
        &[],
        valid,
    )
    .await
}

/// What the media service sends to MusicBrainz when the owner left the field empty (the same
/// text as `kapi-sources::media::DEFAULT_AGENT`; both crates share the workspace version).
pub(crate) const DEFAULT_USER_AGENT: &str = concat!(
    "kapi/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/BnSirius/kapi)"
);

pub(crate) const MEDIA_SECRET: &str = "media.tmdb.read_access_token";
pub(crate) const IGDB_CLIENT_ID_SECRET: &str = "media.igdb.client_id";
pub(crate) const IGDB_CLIENT_SECRET_SECRET: &str = "media.igdb.client_secret";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaConfigState {
    pub tmdb: bool,
    pub music: bool,
    pub igdb: bool,
    pub agent: String,
}

pub(crate) fn media_config(db: &kapi_store::Database) -> Result<MediaConfigState, Fail> {
    let stored = db.read(|c| c.setting_json("media.config")).map_err(dbf)?;
    let flag = |key: &str| {
        stored
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let agent = stored
        .as_ref()
        .and_then(|v| v.get("user_agent"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok(MediaConfigState {
        tmdb: flag("tmdb_enabled"),
        music: flag("music_enabled"),
        igdb: flag("igdb_enabled"),
        agent,
    })
}

fn media_payload(db: &kapi_store::Database) -> Result<Value, Fail> {
    let cfg = media_config(db)?;
    let token_set = db.has_secret(MEDIA_SECRET).map_err(dbf)?;
    let igdb_configured = db.has_secret(IGDB_CLIENT_ID_SECRET).map_err(dbf)?
        && db.has_secret(IGDB_CLIENT_SECRET_SECRET).map_err(dbf)?;
    Ok(json!({
        "tmdb_enabled": cfg.tmdb, "music_enabled": cfg.music, "user_agent": cfg.agent,
        "tmdb_token_set": token_set, "igdb_enabled": cfg.igdb, "igdb_configured": igdb_configured,
        "artist_image_supported": false,
        "default_user_agent": DEFAULT_USER_AGENT,
        "auto_enabled": crate::media_auto::auto_enabled(db),
        "auto": crate::media_auto::status(db),
    }))
}

/// `kapi/<digit>[A-Za-z0-9.-]* (https://…|name@host)` — the contact `User-Agent` shape.
fn contact_ok(agent: &str) -> bool {
    let Some(rest) = agent.strip_prefix("kapi/") else {
        return false;
    };
    let Some((version, tail)) = rest.split_once(' ') else {
        return false;
    };
    let mut chars = version.chars();
    let version_ok = chars.next().is_some_and(|c| c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let Some(inner) = tail.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else {
        return false;
    };
    let plain = |s: &str| !s.chars().any(|c| c.is_whitespace() || c == '(' || c == ')');
    let https = inner
        .strip_prefix("https://")
        .is_some_and(|u| !u.is_empty() && plain(u));
    let mail = inner.split_once('@').is_some_and(|(l, r)| {
        !l.is_empty()
            && !r.is_empty()
            && plain(l)
            && plain(r)
            && !l.contains('@')
            && !r.contains('@')
    });
    version_ok && (https || mail)
}

pub fn get_media_config(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        ok(&media_payload(&live.db)?)
    })
}

pub fn put_media_config(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        let body = object(
            ctx,
            &[
                "tmdb_enabled",
                "music_enabled",
                "user_agent",
                "tmdb_token",
                "auto_enabled",
                "igdb_enabled",
                "igdb_client_id",
                "igdb_client_secret",
            ],
        )?;
        let flag = |key: &str| match body.get(key) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            _ => Err(Fail::field_type()),
        };
        let (tmdb, music) = (flag("tmdb_enabled")?, flag("music_enabled")?);
        // Absent keeps the stored choice (the other flags are a full write, these two are not).
        let auto = match body.get("auto_enabled") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            _ => return Err(Fail::field_type()),
        };
        let igdb_opt = match body.get("igdb_enabled") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            _ => return Err(Fail::field_type()),
        };
        let agent = match body.get("user_agent") {
            None => String::new(),
            Some(Value::String(s)) if s.chars().count() <= 256 => s.clone(),
            Some(Value::String(_)) => return Err(Fail::field_invalid()),
            Some(_) => return Err(Fail::field_type()),
        };
        let token = match body.get("tmdb_token") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.chars().count() <= 4096 => Some(s.clone()),
            Some(Value::String(_)) => return Err(Fail::field_invalid()),
            Some(_) => return Err(Fail::field_type()),
        };
        let igdb_secret = |key: &str| match body.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.chars().count() <= 256 => Ok(Some(s.clone())),
            Some(Value::String(_)) => Err(Fail::field_invalid()),
            Some(_) => Err(Fail::field_type()),
        };
        let igdb_client_id = igdb_secret("igdb_client_id")?;
        let igdb_client_secret = igdb_secret("igdb_client_secret")?;
        let igdb_credentials_changed = igdb_client_id.is_some() || igdb_client_secret.is_some();
        let current = media_config(&live.db)?;
        let igdb = igdb_opt.unwrap_or(current.igdb);
        // ValueError → 400 (config_action)
        if !agent.is_empty()
            && (!agent.is_ascii() || agent.chars().any(|c| (c as u32) < 32 || c as u32 == 127))
        {
            return Err(Fail::field_invalid());
        }
        // Empty is fine: the service then sends `DEFAULT_USER_AGENT`.
        if music && !agent.is_empty() && !contact_ok(&agent) {
            return Err(Fail::field_invalid());
        }
        if let Some(token) = &token {
            let valid = (16..=4096).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
            if !valid {
                return Err(Fail::field_invalid());
            }
        }
        for secret in [&igdb_client_id, &igdb_client_secret].into_iter().flatten() {
            let valid = (1..=256).contains(&secret.len())
                && secret
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            if !valid {
                return Err(Fail::field_invalid());
            }
        }
        let config = json!({
            "tmdb_enabled": tmdb,
            "music_enabled": music,
            "igdb_enabled": igdb,
            "user_agent": agent,
        });
        live.db
            .transaction(|c| {
                if let Some(token) = &token {
                    c.set_secret(MEDIA_SECRET, token)?;
                }
                if let Some(id) = &igdb_client_id {
                    c.set_secret(IGDB_CLIENT_ID_SECRET, id)?;
                }
                if let Some(secret) = &igdb_client_secret {
                    c.set_secret(IGDB_CLIENT_SECRET_SECRET, secret)?;
                }
                if tmdb && !c.has_secret(MEDIA_SECRET)? {
                    return Err(kapi_store::Error::Value("Token gerekli".into()));
                }
                if igdb
                    && !(c.has_secret(IGDB_CLIENT_ID_SECRET)?
                        && c.has_secret(IGDB_CLIENT_SECRET_SECRET)?)
                {
                    return Err(kapi_store::Error::Value(
                        "IGDB kimlik bilgisi gerekli".into(),
                    ));
                }
                c.put_setting_json("media.config", &config)
            })
            .map_err(|e| match e {
                kapi_store::Error::Value(_) => Fail::field_invalid(),
                other => dbf(other),
            })?;
        if let Some(enabled) = auto {
            crate::media_auto::set_enabled(&live.db, enabled).map_err(dbf)?;
        }
        state
            .media
            .revision
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if igdb_credentials_changed {
            if let Some(backend) = &state.cfg.media.backend {
                backend.clear_igdb_token();
            }
        }
        ok(&media_payload(&live.db)?)
    })
}

pub fn delete_media_token(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        let cfg = media_config(&live.db)?;
        let config = json!({
            "tmdb_enabled": false,
            "music_enabled": cfg.music,
            "igdb_enabled": cfg.igdb,
            "user_agent": cfg.agent,
        });
        live.db
            .transaction(|c| c.put_setting_json("media.config", &config))
            .map_err(dbf)?;
        state
            .media
            .revision
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        live.db.delete_secret(MEDIA_SECRET).map_err(dbf)?;
        no_content()
    })
}

pub fn delete_igdb_credentials(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live;
        let cfg = media_config(&live.db)?;
        let config = json!({
            "tmdb_enabled": cfg.tmdb,
            "music_enabled": cfg.music,
            "igdb_enabled": false,
            "user_agent": cfg.agent,
        });
        live.db
            .transaction(|c| {
                c.put_setting_json("media.config", &config)?;
                c.delete_secret(IGDB_CLIENT_ID_SECRET)?;
                c.delete_secret(IGDB_CLIENT_SECRET_SECRET)
            })
            .map_err(dbf)?;
        state
            .media
            .revision
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(backend) = &state.cfg.media.backend {
            backend.clear_igdb_token();
        }
        no_content()
    })
}

/// Lock-guarded media session and policy snapshot shared by [`media_job`] and
/// [`crate::media_auto`].
pub(crate) struct MediaPolicySnapshot {
    pub gen: UnlockGen,
    pub config: MediaConfigState,
    pub revision: u64,
}

/// Caller context for [`verify_media_enrich`].
pub(crate) enum MediaVerifyScope<'a> {
    /// Owner HTTP job (`POST /v1/media/events/{id}/enrich` or `/test`).
    OwnerRequest { ctx: &'a Ctx, event_id: &'a str },
    /// Background `media_auto` worker item.
    BackgroundAuto { event_id: &'a str },
}

/// The lock-guarded facts a media job re-verifies after its network phase.
struct Snapshot {
    policy: MediaPolicySnapshot,
    target: Option<(Target, Utc)>,
}

fn media_fail(fail: crate::runner::MediaFail) -> Fail {
    match fail {
        crate::runner::MediaFail::RateLimited => Fail::new(429),
        crate::runner::MediaFail::Other => Fail::new(409),
    }
}

/// Must run under the API mutex: same unlocked vault (`UnlockGen`), same event/target, same
/// media settings and revision, collector not paused (`404` on identity/session, `409` on policy).
pub(crate) fn verify_media_enrich(
    state: &Arc<AppState>,
    scope: MediaVerifyScope<'_>,
    policy: &MediaPolicySnapshot,
    expected_target: Option<&Target>,
) -> Result<Arc<Live>, Fail> {
    let live = match scope {
        MediaVerifyScope::OwnerRequest { ctx, event_id } => match expected_target {
            Some(expected) => {
                let current = event_target(state, ctx, event_id, true)?;
                if &current.target != expected {
                    return Err(Fail::new(404));
                }
                current.live
            }
            None => OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live,
        },
        MediaVerifyScope::BackgroundAuto { event_id } => {
            let live = state.require_unlocked().map_err(|_| Fail::new(404))?;
            if live.gen != policy.gen {
                return Err(Fail::new(404));
            }
            let expected = expected_target.ok_or_else(|| Fail::new(404))?;
            let resolved = queries::event_by_id(&live.db, event_id)
                .ok()
                .flatten()
                .and_then(|event| {
                    if expected.kind == "track_length" {
                        length_target_for(&event)
                    } else {
                        target_for(&event)
                    }
                });
            if resolved.as_ref() != Some(expected) {
                return Err(Fail::new(404));
            }
            if !crate::media_auto::auto_enabled(&live.db) {
                return Err(Fail::new(409));
            }
            live
        }
    };
    if live.gen != policy.gen {
        return Err(Fail::new(404));
    }
    if expected_target.is_some()
        && (media_config(&live.db)? != policy.config
            || state
                .media
                .revision
                .load(std::sync::atomic::Ordering::SeqCst)
                != policy.revision
            || live.ingest.is_paused().map_err(dbf)?)
    {
        return Err(Fail::new(409));
    }
    Ok(live)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MediaJobKind {
    Enrich,
    TestTmdb,
    TestIgdb,
}

enum JobTask {
    Enrich(crate::runner::MediaTask),
    TestTmdb(crate::runner::MediaTestTask),
    TestIgdb(crate::runner::MediaTestTask),
}

enum JobFetched {
    Enrich(crate::runner::MediaFetched),
    Test(Value),
}

/// Owner media jobs have no waiting queue: admission first, then the worker owns the slot.
/// The API mutex is held only to plan and to re-verify/commit, never over the network.
pub async fn media_job(state: S<'_>, ctx: C, kind: MediaJobKind) -> R {
    // P7-05: authenticate and verify owner view before body parsing or spending the process-wide
    // job budget (4 burst, 1 per second); otherwise unauthorized callers could probe validation
    // or starve the owner.
    blocking(state, &ctx, |state, ctx| {
        state.with_state(|| OwnerGate::admin(state, ctx, OwnerDenied::NotFound).map(|_| ()))
    })
    .await?;
    let _ = object(&ctx, &[])?;
    let Some(slot) = state.media.jobs.acquire() else {
        return Err(Fail::with(429, "retry-after", "1"));
    };
    let event_id = ctx.param(0).to_owned();
    let outcome = {
        let _slot = slot;
        let plan_event_id = event_id.clone();
        let commit_event_id = event_id;
        three_phase_async(
            state,
            &ctx,
            move |state, ctx| {
                let (live, target) = if kind == MediaJobKind::Enrich {
                    let found = event_target(state, ctx, &plan_event_id, true)?;
                    (found.live, Some((found.target, found.at)))
                } else {
                    (
                        OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?.live,
                        None,
                    )
                };
                if kind == MediaJobKind::TestTmdb
                    && !live.db.has_secret(MEDIA_SECRET).map_err(dbf)?
                {
                    return Err(Fail::new(409));
                }
                if kind == MediaJobKind::TestIgdb
                    && !(live.db.has_secret(IGDB_CLIENT_ID_SECRET).map_err(dbf)?
                        && live.db.has_secret(IGDB_CLIENT_SECRET_SECRET).map_err(dbf)?)
                {
                    return Err(Fail::new(409));
                }
                let config = media_config(&live.db)?;
                if kind == MediaJobKind::Enrich
                    && (live.ingest.is_paused().map_err(dbf)?
                        || !(config.tmdb || config.music || config.igdb))
                {
                    return Err(Fail::new(409));
                }
                let backend = state
                    .cfg
                    .media
                    .backend
                    .clone()
                    .ok_or_else(|| Fail::new(409))?;
                let plan = match &target {
                    Some((target, _)) => backend
                        .plan_enrich(&live.db, &target.key(), &target.to_value())
                        .map_err(media_fail)?,
                    None => {
                        let job_task = match kind {
                            MediaJobKind::TestTmdb => {
                                JobTask::TestTmdb(backend.plan_test(&live.db).map_err(media_fail)?)
                            }
                            MediaJobKind::TestIgdb => JobTask::TestIgdb(
                                backend.plan_igdb_test(&live.db).map_err(media_fail)?,
                            ),
                            MediaJobKind::Enrich => unreachable!(),
                        };
                        let policy = MediaPolicySnapshot {
                            gen: live.gen,
                            config,
                            revision: state
                                .media
                                .revision
                                .load(std::sync::atomic::Ordering::SeqCst),
                        };
                        return Ok(PlanStep::Io((
                            Snapshot { policy, target },
                            (backend, job_task),
                        )));
                    }
                };
                let policy = MediaPolicySnapshot {
                    gen: live.gen,
                    config,
                    revision: state
                        .media
                        .revision
                        .load(std::sync::atomic::Ordering::SeqCst),
                };
                match plan {
                    crate::runner::MediaPlan::Ready(value) => Ok(PlanStep::Done((
                        value,
                        target.map(|(target, _)| target),
                        policy.gen,
                    ))),
                    crate::runner::MediaPlan::Fetch(task) => Ok(PlanStep::Io((
                        Snapshot { policy, target },
                        (backend, JobTask::Enrich(task)),
                    ))),
                }
            },
            |(backend, task)| async move {
                let fetched = match task {
                    JobTask::Enrich(task) => {
                        JobFetched::Enrich(backend.fetch_enrich(task).await.map_err(media_fail)?)
                    }
                    JobTask::TestTmdb(task) => {
                        JobFetched::Test(backend.fetch_test(task).await.map_err(media_fail)?)
                    }
                    JobTask::TestIgdb(task) => {
                        JobFetched::Test(backend.fetch_igdb_test(task).await.map_err(media_fail)?)
                    }
                };
                Ok(IoStep::Commit(fetched))
            },
            move |state, ctx, snap, fetched| {
                let expected = snap.target.as_ref().map(|(target, _)| target);
                let live = verify_media_enrich(
                    state,
                    MediaVerifyScope::OwnerRequest {
                        ctx,
                        event_id: &commit_event_id,
                    },
                    &snap.policy,
                    expected,
                )?;
                match fetched {
                    JobFetched::Test(value) => Ok((value, None, snap.policy.gen)),
                    JobFetched::Enrich(fetched) => {
                        let (target, at) = snap.target.ok_or_else(|| Fail::new(409))?;
                        let backend = state
                            .cfg
                            .media
                            .backend
                            .as_ref()
                            .ok_or_else(|| Fail::new(409))?;
                        let value = backend
                            .commit_enrich(&live.db, fetched, at)
                            .map_err(media_fail)?;
                        Ok((value, Some(target), snap.policy.gen))
                    }
                }
            },
        )
        .await?
    };
    let (value, target, gen) = outcome;
    let text = json_text(&value).map_err(|_| Fail::new(500))?;
    let check_ctx = Arc::clone(&ctx);
    let event_id = ctx.param(0).to_owned();
    gated(
        state,
        200,
        "application/json",
        text.into_bytes(),
        &[],
        move |checker| {
            let live = match &target {
                Some(expected) => {
                    let current = event_target(checker, &check_ctx, &event_id, true)?;
                    if &current.target != expected {
                        return Err(Fail::new(404));
                    }
                    current.live
                }
                None => OwnerGate::admin(checker, &check_ctx, OwnerDenied::NotFound)?.live,
            };
            if live.gen != gen {
                return Err(Fail::new(404));
            }
            Ok(())
        },
    )
    .await
}
