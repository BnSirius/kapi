//! Title detail (yol haritası 6, ön yüz Ö11): `GET /v1/titles/{kind}/{tmdb_id}` for a movie or
//! a show — the TMDB description of the title next to the caller's own history of it.
//!
//! The rules are the discovery routes' (`discover_routes`): the identity is the owner session or
//! a `read` token bound to a view, there is no public route, and only a title of the caller's
//! *visible* history (a watch or a rating the view shows), or one the owner follows, may be
//! asked about, so the route is not an open TMDB proxy and a view never learns of a title it
//! cannot see. Everything else is the same uniform `404`.
//!
//! The history is read all-time through the view, one page per hold of the API mutex
//! ([`MAX_PAGES`] pages of [`PAGE`] watch/rating events at most; `history.complete` is `false`
//! when the bound cut the walk short). TMDB is optional: without the token, or when TMDB does
//! not answer, the history still comes back with `metadata: null` and `metadata_status` saying
//! why. The answer goes through the same policy barrier as discovery.
use super::follows::follow_target;
use super::history::{next_unwatched, seasons};
use super::trakt::{self, TraktItem};
use super::{only, send_view, tmdb_ready, DiscoverCall, DiscoverFail, TitleKind, C, PAGE, SECRET};
use crate::bridge::{kview, Policy};
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::state::{dbf, UnlockGen};
use crate::vault_session::blocking_ctx as blocking;
use kapi_store::follows;
use kapi_store::queries::{self, Timeline};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

const MAX_PAGES: usize = 40;

#[derive(Default)]
struct History {
    name: Option<String>,
    plays: u64,
    first: Option<String>,
    last: Option<String>,
    image: Option<(String, String)>,
    rating: Option<(String, i64)>,
    episodes: BTreeSet<(i64, i64)>,
    last_episode: Option<(String, i64, i64)>,
    complete: bool,
}

impl History {
    fn known(&self) -> bool {
        self.plays > 0 || self.rating.is_some()
    }

    fn set_name(&mut self, candidate: Option<String>) {
        if self.name.as_deref().is_none_or(str::is_empty) {
            self.name = candidate.filter(|s| !s.is_empty());
        }
    }

    fn add(&mut self, kind: TitleKind, id: i64, event: &kapi_model::Event) {
        let Some(item) = trakt::parse(event) else {
            return;
        };
        let at = event.started_at.timestamp();
        match (kind, item) {
            (TitleKind::Movie, TraktItem::MovieWatch { tmdb_id }) if tmdb_id == id => {
                self.watch(&at, &event.id);
                self.set_name(Some(event.title.clone()));
            }
            (
                TitleKind::Show,
                TraktItem::EpisodeWatch {
                    show_tmdb_id,
                    season,
                    episode,
                    show_name,
                },
            ) if show_tmdb_id == id => {
                self.watch(&at, &event.id);
                let show_name = show_name
                    .filter(|s| !s.is_empty())
                    .or_else(|| event.subtitle.clone());
                self.set_name(show_name);
                self.episodes.insert((season, episode));
                let newer = self
                    .last_episode
                    .as_ref()
                    .is_none_or(|(last, s, e)| (&at, season, episode) > (last, *s, *e));
                if newer {
                    self.last_episode = Some((at, season, episode));
                }
            }
            (TitleKind::Movie, TraktItem::MovieRating { tmdb_id, rating }) if tmdb_id == id => {
                self.rate(at, rating);
                self.set_name(Some(event.title.clone()));
            }
            (TitleKind::Show, TraktItem::ShowRating { tmdb_id, rating }) if tmdb_id == id => {
                self.rate(at, rating);
                self.set_name(Some(event.title.clone()));
            }
            _ => {}
        }
    }

    fn watch(&mut self, at: &str, event_id: &str) {
        self.plays += 1;
        if self.first.as_deref().is_none_or(|first| at < first) {
            self.first = Some(at.to_owned());
        }
        if self.last.as_deref().is_none_or(|last| at > last) {
            self.last = Some(at.to_owned());
        }
        let shot = (at.to_owned(), event_id.to_owned());
        if self.image.as_ref().is_none_or(|current| shot > *current) {
            self.image = Some(shot);
        }
    }

    fn rate(&mut self, at: String, rating: Option<i64>) {
        let Some(rating) = rating else {
            return;
        };
        if self.rating.as_ref().is_none_or(|(last, _)| at > *last) {
            self.rating = Some((at, rating));
        }
    }
}

struct Found {
    gen: UnlockGen,
    kind: TitleKind,
    id: i64,
    history: History,
    followed: bool,
    stored_title: Option<String>,
    token: Option<String>,
    view: Value,
    owner: String,
}

fn scan(state: &Arc<crate::state::AppState>, ctx: &Ctx) -> Result<Found, Fail> {
    let (live, info, store_view, kind, id, token, follow) = state.with_state(|| {
        let (live, info, store_view) = state.read_view(ctx)?;
        only(ctx, &[])?;
        let (kind, id) = follow_target(ctx)?;
        if let Some(retry) = state.discover.budget.take(&info.id, state.clock().micros()) {
            return Err(Fail::with(429, "retry-after", retry.to_string()));
        }
        let token = if tmdb_ready(&live.db)? {
            live.db
                .secret(SECRET)
                .map_err(dbf)?
                .map(|secret| (*secret).clone())
        } else {
            None
        };
        let stored = live.db.read(follows::load).map_err(dbf)?;
        let follow = stored
            .followed()
            .into_iter()
            .find(|e| e.kind == kind.follow() && e.tmdb_id == id)
            .map(|e| e.title.clone());
        Ok((live, info, store_view, kind, id, token, follow))
    })?;
    let policy = Policy(kview(&store_view)?);
    let mut history = History::default();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let query = Timeline {
            start: None,
            end: None,
            types: Some(vec!["watch", "rating"]),
            limit: Some(PAGE),
            cursor: cursor.as_deref(),
            view: Some(&store_view),
        };
        let (events, next) =
            state.with_state(|| queries::timeline(&live.db, &query, Some(&policy)).map_err(dbf))?;
        for event in &events {
            history.add(kind, id, event);
        }
        match next {
            Some(next) => cursor = Some(next),
            None => {
                history.complete = true;
                break;
            }
        }
    }
    let owner = info.view == "owner";
    let followed = follow.is_some() && (owner || history.known());
    if !history.known() && !followed {
        return Err(Fail::new(404));
    }
    Ok(Found {
        gen: live.gen,
        kind,
        id,
        history,
        followed,
        stored_title: if followed { follow.flatten() } else { None },
        token,
        view: store_view.payload(),
        owner: info.id,
    })
}

fn metadata_status(fail: DiscoverFail) -> &'static str {
    match fail {
        DiscoverFail::NotFound => "not_found",
        DiscoverFail::Busy | DiscoverFail::Budget { .. } => "busy",
        DiscoverFail::Upstream => "unavailable",
    }
}

fn episode(value: Option<(i64, i64)>) -> Value {
    value.map_or(
        Value::Null,
        |(season, episode)| json!({"season": season, "episode": episode}),
    )
}

/// `GET /v1/titles/{kind}/{tmdb_id}` (`kind`: `movie` | `show`).
pub async fn title(state: S<'_>, ctx: C) -> R {
    let found = blocking(state, &ctx, scan).await?;
    let (kind, id) = (found.kind, found.id);
    let (details, status) = match (&found.token, state.cfg.media.discovery.clone()) {
        (Some(token), Some(backend)) => {
            let call = match kind {
                TitleKind::Movie => DiscoverCall::Movie { id },
                TitleKind::Show => DiscoverCall::Show { id },
            };
            match backend.fetch(token, call).await {
                Ok(value) => (Some(value), "ok"),
                Err(fail) => (None, metadata_status(fail)),
            }
        }
        _ => (None, "not_configured"),
    };
    let history = &found.history;
    let name = details
        .as_ref()
        .and_then(|d| {
            d.get(if kind == TitleKind::Movie {
                "title"
            } else {
                "name"
            })
        })
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| history.name.clone())
        .or_else(|| found.stored_title.clone().filter(|s| !s.is_empty()));
    let view = Arc::new(found.view.clone());
    if let Some(path) = details
        .as_ref()
        .and_then(|d| d.get("poster_path"))
        .and_then(Value::as_str)
    {
        state
            .discover
            .posters
            .record(&found.owner, &view, kind, id, path);
    }
    let imdb = details
        .as_ref()
        .and_then(|d| d.get("imdb_id"))
        .and_then(Value::as_str)
        .map(|imdb| format!("https://www.imdb.com/title/{imdb}/"));
    let path = if kind == TitleKind::Movie {
        "movie"
    } else {
        "tv"
    };
    let mut own = json!({
        "plays": history.plays,
        "first_at": history.first,
        "last_at": history.last,
        "rating": history.rating.as_ref().map(|(_, r)| *r),
        "rated_at": history.rating.as_ref().map(|(at, _)| at.clone()),
        "complete": history.complete,
    });
    if kind == TitleKind::Show {
        let last = history.last_episode.as_ref().map(|(_, s, e)| (*s, *e));
        let table = details.as_ref().map(seasons).unwrap_or_default();
        let next = last.and_then(|last| next_unwatched(last, &history.episodes, &table));
        own["episodes_watched"] = json!(history.episodes.len());
        own["last_episode"] = episode(last);
        own["next_episode"] = if details.is_some() {
            episode(next)
        } else {
            Value::Null
        };
    }
    let body = json!({
        "kind": kind.name(),
        "tmdb_id": id,
        "title": name,
        "followed": found.followed,
        "image_event": history.image.as_ref().map(|(_, event)| event.clone()),
        "metadata_status": status,
        "metadata": details,
        "links": {"tmdb": format!("https://www.themoviedb.org/{path}/{id}"), "imdb": imdb},
        "history": own,
    });
    send_view(state, &ctx, found.gen, found.view, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::Event;

    #[test]
    fn empty_show_meta_falls_back_to_subtitle_and_invalid_rating_still_sets_name() {
        let ep = Event::from_value(&json!({
            "id": "w-1",
            "kind": "span",
            "type": "watch",
            "source": "trakt",
            "device_id": "dev-1",
            "dedup_key": "trakt:w-1",
            "title": "Ep 1",
            "subtitle": "Subtitle Show",
            "started_at": "2026-11-10T20:00:00Z",
            "duration_s": 2700,
            "meta": {"type": "episode", "show": "", "show_tmdb_id": 100, "season": 1, "episode": 1},
        }))
        .unwrap();
        let mut show_hist = History::default();
        show_hist.add(TitleKind::Show, 100, &ep);
        assert_eq!(show_hist.name.as_deref(), Some("Subtitle Show"));

        let bad_rating = Event::from_value(&json!({
            "id": "r-1",
            "kind": "instant",
            "type": "rating",
            "source": "trakt",
            "device_id": "dev-1",
            "dedup_key": "trakt:r-1",
            "title": "Movie Title",
            "subtitle": null,
            "started_at": "2026-11-11T12:00:00Z",
            "duration_s": null,
            "meta": {"type": "movie", "tmdb_id": 603, "rating": 0},
        }))
        .unwrap();
        let mut movie_hist = History::default();
        movie_hist.add(TitleKind::Movie, 603, &bad_rating);
        assert!(!movie_hist.known());
        assert_eq!(movie_hist.rating, None);
        assert_eq!(movie_hist.name.as_deref(), Some("Movie Title"));
    }
}
