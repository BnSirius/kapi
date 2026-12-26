//! View-scoped event media detail endpoint: `GET /v1/media/events/{event_id}/detail`.
//!
//! Purely local read (never hits the external network): combines the stored event, any cached
//! TMDB/IGDB provider metadata from `media_cache`, personal watch/play/read history across
//! view-allowed events, canonical `review_target`, and the view-scoped `review` (if any).
use crate::bridge::{kview, Policy};
use crate::handlers::{ok, S};
use crate::http::{Ctx, Fail, R};
use crate::media_routes::target_for;
use crate::state::dbf;
use kapi_model::{normalize, Event, EventType, Source};
use kapi_store::media_target::Target;
use kapi_store::queries::{self, Timeline};
use kapi_store::reviews::{self, Kind as ReviewKind};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_EVENT_ID_CHARS: usize = 200;
const HISTORY_PAGE_SIZE: i64 = 500;
const MAX_HISTORY_PAGES: usize = 40;
const MAX_RECENT_ITEMS: usize = 10;
const MAX_TMDB_ID: i64 = 2_147_483_647;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Event,
    Show,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaType {
    Show,
    Movie,
    Episode,
    Game,
    Book,
}

impl MediaType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Movie => "movie",
            Self::Episode => "episode",
            Self::Game => "game",
            Self::Book => "book",
        }
    }
}

struct ReviewTarget {
    kind: ReviewKind,
    item_key: String,
    title: String,
}

impl ReviewTarget {
    fn to_value(&self) -> Value {
        json!({
            "kind": self.kind.name(),
            "item_key": self.item_key,
            "title": self.title,
        })
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn non_empty_opt_str(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn pos_i64(value: Option<&Value>, max: i64) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .filter(|n| *n >= 1 && *n <= max)
}

fn valid_id_segment(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 100
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b':' | b'-'))
}

fn prefixed_item_key(prefix: &str, text: &str) -> String {
    let norm = normalize(text);
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in norm.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let digest = hex::encode(Sha256::digest(norm.as_bytes()));
    let short_hash = &digest[..8];
    if slug.is_empty() {
        format!("{prefix}:{short_hash}")
    } else {
        format!("{prefix}:{slug}-{short_hash}")
    }
}

fn title_item_key(title: &str) -> String {
    prefixed_item_key("title", title)
}

fn book_item_key(event: &Event, canonical_title: &str) -> String {
    let meta = &event.meta;
    if let Some(id) = pos_i64(meta.get("hardcover_book_id"), i64::MAX)
        .or_else(|| pos_i64(meta.get("hardcover_id"), i64::MAX))
    {
        return format!("hc:{id}");
    }
    if let Some(slug) = meta
        .get("hardcover_slug")
        .and_then(Value::as_str)
        .filter(|s| valid_id_segment(s))
    {
        return format!("hc:{slug}");
    }
    if let Some(id) = meta
        .get("hardcover_id")
        .and_then(Value::as_str)
        .filter(|s| valid_id_segment(s))
    {
        return format!("hc:{id}");
    }
    if let Some(isbn) = meta
        .get("isbn_uid")
        .or_else(|| meta.get("isbn"))
        .and_then(Value::as_str)
        .filter(|s| valid_id_segment(s))
    {
        return format!("isbn:{isbn}");
    }
    let author = non_empty_str(meta.get("author")).or_else(|| non_empty_opt_str(&event.subtitle));
    match author {
        Some(a) => prefixed_item_key("book", &format!("{canonical_title} {a}")),
        None => prefixed_item_key("book", canonical_title),
    }
}

fn derive_review_target(
    media_type: MediaType,
    event: &Event,
    tmdb_id: Option<i64>,
    canonical_title: &str,
) -> Option<ReviewTarget> {
    let (kind, item_key) = match media_type {
        MediaType::Book => (ReviewKind::Book, book_item_key(event, canonical_title)),
        MediaType::Show | MediaType::Episode => {
            let key = tmdb_id
                .map(|id| format!("tmdb:{id}"))
                .unwrap_or_else(|| title_item_key(canonical_title));
            (ReviewKind::Show, key)
        }
        MediaType::Movie => {
            let key = tmdb_id
                .map(|id| format!("tmdb:{id}"))
                .unwrap_or_else(|| title_item_key(canonical_title));
            (ReviewKind::Movie, key)
        }
        MediaType::Game => {
            let meta = &event.meta;
            let key = if let Some(appid) = pos_i64(meta.get("appid"), i64::MAX)
                .or_else(|| pos_i64(meta.get("steam_appid"), i64::MAX))
            {
                format!("steam:{appid}")
            } else if let Some(ra_id) = pos_i64(meta.get("ra_game_id"), i64::MAX).or_else(|| {
                (event.source == Source::Retroachievements)
                    .then(|| pos_i64(meta.get("game_id"), i64::MAX))
                    .flatten()
            }) {
                format!("ra:{ra_id}")
            } else if let Some(app_name) = (event.source == Source::Heroic)
                .then(|| meta.get("app_name").and_then(Value::as_str))
                .flatten()
                .filter(|s| valid_id_segment(s))
            {
                format!("heroic:{app_name}")
            } else if let Some(slug) = (event.source == Source::Lutris)
                .then(|| meta.get("slug").and_then(Value::as_str))
                .flatten()
                .filter(|s| valid_id_segment(s))
            {
                format!("lutris:{slug}")
            } else {
                title_item_key(canonical_title)
            };
            (ReviewKind::Game, key)
        }
    };
    let item_key = reviews::validate_item_key(&item_key).ok()?;
    let sanitized_title: String = canonical_title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(reviews::MAX_TITLE_CHARS)
        .collect();
    let title = reviews::validate_title(&sanitized_title).ok()?;
    Some(ReviewTarget {
        kind,
        item_key,
        title,
    })
}

fn format_ep_code(season: Option<i64>, episode: Option<i64>) -> Option<String> {
    match (season, episode) {
        (Some(s), Some(e)) if s >= 0 && e >= 0 => Some(format!("S{s:02}E{e:02}")),
        _ => None,
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn ready_cache(db: &kapi_store::Database, target: &Target) -> Result<Option<Value>, Fail> {
    Ok(kapi_store::media::cached(db, &target.key())
        .map_err(dbf)?
        .map(|entry| entry.metadata)
        .filter(|meta| meta.get("status").and_then(Value::as_str) == Some("ready")))
}

fn build_metadata(
    media_type: MediaType,
    event: &Event,
    primary_cache: Option<&Value>,
    fallback_cache: Option<&Value>,
) -> Value {
    let meta = &event.meta;
    let pick_str = |key: &str| {
        primary_cache
            .and_then(|c| non_empty_str(c.get(key)))
            .or_else(|| fallback_cache.and_then(|c| non_empty_str(c.get(key))))
    };
    let pick_i64 = |key: &str| {
        primary_cache
            .and_then(|c| c.get(key).and_then(Value::as_i64))
            .or_else(|| fallback_cache.and_then(|c| c.get(key).and_then(Value::as_i64)))
    };

    let provider = pick_str("provider");
    let attribution = pick_str("attribution");
    let (overview, show_overview) = match media_type {
        MediaType::Show => {
            let ov = primary_cache
                .and_then(|c| non_empty_str(c.get("overview")))
                .or_else(|| fallback_cache.and_then(|c| non_empty_str(c.get("show_overview"))));
            (ov, None)
        }
        MediaType::Episode => {
            let ov = primary_cache.and_then(|c| non_empty_str(c.get("overview")));
            let sov = primary_cache
                .and_then(|c| non_empty_str(c.get("show_overview")))
                .or_else(|| fallback_cache.and_then(|c| non_empty_str(c.get("overview"))));
            (ov, sov)
        }
        MediaType::Movie | MediaType::Game | MediaType::Book => (pick_str("overview"), None),
    };
    let tagline = match media_type {
        MediaType::Show | MediaType::Movie => pick_str("tagline"),
        MediaType::Episode | MediaType::Game | MediaType::Book => None,
    };
    let episode_name = if media_type == MediaType::Episode {
        primary_cache
            .and_then(|c| non_empty_str(c.get("episode_name")))
            .or_else(|| non_empty_str(meta.get("episode_title")))
    } else {
        None
    };
    let (season, episode) = if media_type == MediaType::Episode {
        (
            meta.get("season").and_then(Value::as_i64),
            meta.get("episode").and_then(Value::as_i64),
        )
    } else {
        (None, None)
    };
    let release_year = pick_i64("release_year")
        .or_else(|| meta.get("release_year").and_then(Value::as_i64))
        .or_else(|| meta.get("year").and_then(Value::as_i64));
    let developer = pick_str("developer").or_else(|| non_empty_str(meta.get("developer")));
    let genres = primary_cache
        .map(|c| string_list(c.get("genres")))
        .filter(|g| !g.is_empty())
        .or_else(|| {
            fallback_cache
                .map(|c| string_list(c.get("genres")))
                .filter(|g| !g.is_empty())
        })
        .unwrap_or_else(|| string_list(meta.get("genres")));
    let duration_s = pick_i64("duration_s").or(event.duration_s);
    let seasons_count = if media_type == MediaType::Show {
        pick_i64("seasons_count")
    } else {
        None
    };
    let episodes_count = if media_type == MediaType::Show {
        pick_i64("episodes_count")
    } else {
        None
    };
    let author = non_empty_str(meta.get("author")).or_else(|| {
        if media_type == MediaType::Book {
            non_empty_opt_str(&event.subtitle)
        } else {
            None
        }
    });
    let platform = non_empty_str(meta.get("platform"))
        .or_else(|| non_empty_str(meta.get("console")))
        .or_else(|| {
            if media_type == MediaType::Game {
                non_empty_opt_str(&event.subtitle)
            } else {
                None
            }
        });

    json!({
        "provider": provider,
        "overview": overview,
        "show_overview": show_overview,
        "tagline": tagline,
        "episode_name": episode_name,
        "season": season,
        "episode": episode,
        "release_year": release_year,
        "developer": developer,
        "genres": genres,
        "duration_s": duration_s,
        "seasons_count": seasons_count,
        "episodes_count": episodes_count,
        "author": author,
        "platform": platform,
        "attribution": attribution,
    })
}

struct MatchSpec {
    history_type: &'static str,
    media_type: MediaType,
    tmdb_id: Option<i64>,
    norm_show: String,
    norm_title: String,
    season: Option<i64>,
    episode: Option<i64>,
    hardcover_book_id: Option<i64>,
}

impl MatchSpec {
    fn matches(&self, ev: &Event) -> bool {
        let meta = &ev.meta;
        let ev_kind = meta.get("type").and_then(Value::as_str);
        match self.media_type {
            MediaType::Show => {
                if !matches!(ev_kind, Some("show" | "episode" | "season") | None) {
                    return false;
                }
                if let Some(id) = self.tmdb_id {
                    let ev_id = pos_i64(meta.get("show_tmdb_id"), MAX_TMDB_ID).or_else(|| {
                        if ev_kind == Some("show") {
                            pos_i64(meta.get("tmdb_id"), MAX_TMDB_ID)
                        } else {
                            None
                        }
                    });
                    ev_id == Some(id)
                } else {
                    let ev_show = non_empty_str(meta.get("show")).or_else(|| {
                        if ev_kind == Some("show") {
                            Some(ev.title.clone())
                        } else {
                            None
                        }
                    });
                    !self.norm_show.is_empty()
                        && ev_show.is_some_and(|s| normalize(&s) == self.norm_show)
                }
            }
            MediaType::Movie => {
                if matches!(ev_kind, Some("show" | "episode" | "season")) {
                    return false;
                }
                if let Some(id) = self.tmdb_id {
                    pos_i64(meta.get("tmdb_id"), MAX_TMDB_ID) == Some(id)
                } else {
                    !self.norm_title.is_empty() && normalize(&ev.title) == self.norm_title
                }
            }
            MediaType::Episode => {
                if ev_kind != Some("episode") {
                    return false;
                }
                if meta.get("season").and_then(Value::as_i64) != self.season
                    || meta.get("episode").and_then(Value::as_i64) != self.episode
                {
                    return false;
                }
                if let Some(id) = self.tmdb_id {
                    pos_i64(meta.get("show_tmdb_id"), MAX_TMDB_ID) == Some(id)
                } else {
                    let ev_show = non_empty_str(meta.get("show"));
                    !self.norm_show.is_empty()
                        && ev_show.is_some_and(|s| normalize(&s) == self.norm_show)
                }
            }
            MediaType::Game => {
                !self.norm_title.is_empty() && normalize(&ev.title) == self.norm_title
            }
            MediaType::Book => {
                if let Some(id) = self.hardcover_book_id {
                    meta.get("hardcover_book_id").and_then(Value::as_i64) == Some(id)
                } else {
                    !self.norm_title.is_empty() && normalize(&ev.title) == self.norm_title
                }
            }
        }
    }

    fn recent_label(&self, ev: &Event) -> Option<String> {
        let meta = &ev.meta;
        match self.media_type {
            MediaType::Show => {
                let code = format_ep_code(
                    meta.get("season").and_then(Value::as_i64),
                    meta.get("episode").and_then(Value::as_i64),
                );
                let ep_title = non_empty_str(meta.get("episode_title")).or_else(|| {
                    if meta.get("type").and_then(Value::as_str) == Some("episode") {
                        let trimmed = ev.title.trim();
                        (!trimmed.is_empty()).then(|| trimmed.to_owned())
                    } else {
                        None
                    }
                });
                match (code, ep_title) {
                    (Some(c), Some(t)) => Some(format!("{c} · {t}")),
                    (Some(c), None) => Some(c),
                    (None, Some(t)) => Some(t),
                    (None, None) => non_empty_opt_str(&ev.subtitle),
                }
            }
            MediaType::Episode => {
                non_empty_str(meta.get("episode_title")).or_else(|| non_empty_opt_str(&ev.subtitle))
            }
            MediaType::Movie => non_empty_opt_str(&ev.subtitle),
            MediaType::Game => non_empty_str(meta.get("platform"))
                .or_else(|| non_empty_str(meta.get("console")))
                .or_else(|| non_empty_opt_str(&ev.subtitle)),
            MediaType::Book => {
                non_empty_str(meta.get("status")).or_else(|| non_empty_opt_str(&ev.subtitle))
            }
        }
    }
}

/// `GET /v1/media/events/{event_id}/detail[?scope=event|show]`
pub fn media_detail(state: S<'_>, ctx: &Ctx) -> R {
    let (live, view, kv, event, scope) = state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        ctx.query.only(&["scope"])?;
        let scope = match ctx.query.get("scope") {
            None | Some("event") => Scope::Event,
            Some("show") => Scope::Show,
            Some(_) => return Err(Fail::query_invalid()),
        };
        let event_id = ctx.param(0);
        if event_id.chars().count() > MAX_EVENT_ID_CHARS {
            return Err(Fail::new(404));
        }
        let event = queries::event_by_id(&live.db, event_id)
            .map_err(dbf)?
            .ok_or_else(|| Fail::new(404))?;
        let kv = kview(&view)?;
        if !kv.event_allowed(&event.to_value()) {
            return Err(Fail::new(404));
        }
        Ok((live, view, kv, event, scope))
    })?;

    let meta = &event.meta;
    let media_type = match event.event_type {
        EventType::Read => MediaType::Book,
        EventType::Game => MediaType::Game,
        EventType::Watch | EventType::Rating => match meta.get("type").and_then(Value::as_str) {
            Some("movie") => MediaType::Movie,
            Some("episode") if scope == Scope::Event => MediaType::Episode,
            Some("show") => MediaType::Show,
            Some("episode") if scope == Scope::Show => MediaType::Show,
            Some("season") => MediaType::Show,
            _ if pos_i64(meta.get("show_tmdb_id"), MAX_TMDB_ID).is_some()
                || non_empty_str(meta.get("show")).is_some() =>
            {
                MediaType::Show
            }
            _ => MediaType::Movie,
        },
        _ => return Err(Fail::new(404)),
    };

    let show_name = non_empty_str(meta.get("show"));
    let season = meta.get("season").and_then(Value::as_i64);
    let episode = meta.get("episode").and_then(Value::as_i64);

    let (title, subtitle, tmdb_id, canonical_title) = match media_type {
        MediaType::Show => {
            let title = show_name.clone().unwrap_or_else(|| event.title.clone());
            let tmdb_id = pos_i64(meta.get("show_tmdb_id"), MAX_TMDB_ID)
                .or_else(|| pos_i64(meta.get("tmdb_id"), MAX_TMDB_ID));
            (title.clone(), None, tmdb_id, title)
        }
        MediaType::Episode => {
            let title =
                non_empty_str(meta.get("episode_title")).unwrap_or_else(|| event.title.clone());
            let ep_code = format_ep_code(season, episode);
            let subtitle = match (show_name.as_deref(), ep_code.as_deref()) {
                (Some(s), Some(c)) => Some(format!("{s} · {c}")),
                (Some(s), None) => Some(s.to_owned()),
                (None, Some(c)) => Some(c.to_owned()),
                (None, None) => non_empty_opt_str(&event.subtitle),
            };
            let tmdb_id = pos_i64(meta.get("show_tmdb_id"), MAX_TMDB_ID);
            let canonical = show_name
                .clone()
                .or_else(|| non_empty_opt_str(&event.subtitle))
                .unwrap_or_else(|| event.title.clone());
            (title, subtitle, tmdb_id, canonical)
        }
        MediaType::Movie => {
            let tmdb_id = pos_i64(meta.get("tmdb_id"), MAX_TMDB_ID);
            (
                event.title.clone(),
                non_empty_opt_str(&event.subtitle),
                tmdb_id,
                event.title.clone(),
            )
        }
        MediaType::Game => {
            let subtitle = non_empty_str(meta.get("platform"))
                .or_else(|| non_empty_str(meta.get("console")))
                .or_else(|| non_empty_opt_str(&event.subtitle));
            (event.title.clone(), subtitle, None, event.title.clone())
        }
        MediaType::Book => {
            let subtitle =
                non_empty_str(meta.get("author")).or_else(|| non_empty_opt_str(&event.subtitle));
            (event.title.clone(), subtitle, None, event.title.clone())
        }
    };

    let image_event = target_for(&event).map(|_| event.id.clone());
    let review_target = derive_review_target(media_type, &event, tmdb_id, &canonical_title);

    let (primary_cache, fallback_cache, review_value) = state.with_state(|| {
        state.require_unlocked()?;
        let event_target = target_for(&event);
        let (primary, fallback) = match (media_type, tmdb_id) {
            (MediaType::Show, Some(id)) => {
                let show_target = Target {
                    provider: "tmdb",
                    kind: "show".into(),
                    ids: vec![id],
                    artist: String::new(),
                    title: String::new(),
                    album: String::new(),
                };
                let show_meta = ready_cache(&live.db, &show_target)?;
                let need_fallback = show_meta
                    .as_ref()
                    .and_then(|c| non_empty_str(c.get("overview")))
                    .is_none();
                let ev_meta = if need_fallback {
                    match &event_target {
                        Some(t) if t != &show_target => ready_cache(&live.db, t)?,
                        _ => None,
                    }
                } else {
                    None
                };
                (show_meta, ev_meta)
            }
            (MediaType::Episode, Some(id)) => {
                let ep_meta = match &event_target {
                    Some(t) => ready_cache(&live.db, t)?,
                    None => None,
                };
                let need_show_fallback = ep_meta
                    .as_ref()
                    .and_then(|c| non_empty_str(c.get("show_overview")))
                    .is_none();
                let show_meta = if need_show_fallback {
                    let show_target = Target {
                        provider: "tmdb",
                        kind: "show".into(),
                        ids: vec![id],
                        artist: String::new(),
                        title: String::new(),
                        album: String::new(),
                    };
                    ready_cache(&live.db, &show_target)?
                } else {
                    None
                };
                (ep_meta, show_meta)
            }
            _ => {
                let ev_meta = match &event_target {
                    Some(t) => ready_cache(&live.db, t)?,
                    None => None,
                };
                (ev_meta, None)
            }
        };
        let review = match &review_target {
            Some(rt) => live
                .db
                .read(|c| reviews::get_for_view(c, &view, rt.kind, &rt.item_key))
                .map_err(dbf)?
                .map(|r| r.to_api_value()),
            None => None,
        };
        Ok((primary, fallback, review))
    })?;

    let metadata = build_metadata(
        media_type,
        &event,
        primary_cache.as_ref(),
        fallback_cache.as_ref(),
    );

    let spec = MatchSpec {
        history_type: match media_type {
            MediaType::Show | MediaType::Movie | MediaType::Episode => "watch",
            MediaType::Game => "game",
            MediaType::Book => "read",
        },
        media_type,
        tmdb_id,
        norm_show: show_name
            .as_deref()
            .or(if media_type == MediaType::Show {
                Some(title.as_str())
            } else {
                None
            })
            .map(normalize)
            .unwrap_or_default(),
        norm_title: normalize(&title),
        season,
        episode,
        hardcover_book_id: meta.get("hardcover_book_id").and_then(Value::as_i64),
    };

    let policy = Policy(kv);
    let mut cursor: Option<String> = None;
    let mut count: u64 = 0;
    let mut total_seconds: i64 = 0;
    let mut has_duration = false;
    let mut first_at: Option<String> = None;
    let mut last_at: Option<String> = None;
    let mut recent: Vec<Value> = Vec::new();

    for _ in 0..MAX_HISTORY_PAGES {
        let query = Timeline {
            start: None,
            end: None,
            types: Some(vec![spec.history_type]),
            limit: Some(HISTORY_PAGE_SIZE),
            cursor: cursor.as_deref(),
            view: Some(&view),
        };
        let (events, next) = state.with_state(|| {
            state.require_unlocked()?;
            queries::timeline(&live.db, &query, Some(&policy)).map_err(dbf)
        })?;
        for ev in &events {
            if !spec.matches(ev) {
                continue;
            }
            count += 1;
            if let Some(d) = ev.duration_s.filter(|d| *d > 0) {
                total_seconds = total_seconds.saturating_add(d);
                has_duration = true;
            }
            let at = ev.started_at.timestamp();
            if first_at.as_deref().is_none_or(|cur| at.as_str() < cur) {
                first_at = Some(at.clone());
            }
            if last_at.as_deref().is_none_or(|cur| at.as_str() > cur) {
                last_at = Some(at.clone());
            }
            if recent.len() < MAX_RECENT_ITEMS {
                recent.push(json!({
                    "at": at,
                    "duration_s": ev.duration_s,
                    "label": spec.recent_label(ev),
                }));
            }
        }
        match next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }

    ok(&json!({
        "event_id": event.id,
        "media_type": media_type.as_str(),
        "title": title,
        "subtitle": subtitle,
        "image_event": image_event,
        "tmdb_id": tmdb_id,
        "metadata": metadata,
        "history": {
            "count": count,
            "total_seconds": has_duration.then_some(total_seconds),
            "first_at": first_at,
            "last_at": last_at,
            "recent": recent,
        },
        "review_target": review_target.as_ref().map(ReviewTarget::to_value),
        "review": review_value,
    }))
}
