//! Watch list routes (7.2, K29): `GET /v1/discover/follows` and
//! `PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}`.
use super::history::Watched;
use super::{
    details_of, discover_gated, only, poster, remember_poster, show_calls, title_kind,
    DiscoverCall, Fetched, TitleKind, C, MAX_FOLLOWED_MOVIES, MAX_FOLLOWED_SHOWS,
};
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::state::dbf;
use crate::util::ascii_int;
use kapi_store::follows::{self, Follows};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The watch list as this caller may see it.
#[derive(Default)]
pub(super) struct FollowSet {
    /// Followed titles the caller may see (the owner view: all; any other view: only titles of
    /// its visible history), newest first.
    pub(super) items: Vec<follows::Entry>,
    /// Shows the owner dropped (history must not bring them back into the calendar).
    pub(super) muted: BTreeSet<i64>,
}

impl FollowSet {
    pub(super) fn has(&self, kind: TitleKind, id: i64) -> bool {
        let kind = kind.follow();
        self.items.iter().any(|e| e.kind == kind && e.tmdb_id == id)
    }

    pub(super) fn of(&self, kind: follows::Kind) -> impl Iterator<Item = &follows::Entry> {
        self.items.iter().filter(move |e| e.kind == kind)
    }

    pub(super) fn stored_title(&self, kind: follows::Kind, id: i64) -> Option<&str> {
        self.of(kind)
            .find(|e| e.tmdb_id == id)
            .and_then(|e| e.title.as_deref())
    }

    pub(super) fn visible(all: &Follows, owner: bool, watched: &Watched) -> Self {
        let items = all
            .followed()
            .into_iter()
            .filter(|e| {
                owner
                    || match e.kind {
                        follows::Kind::Show => watched.shows.contains_key(&e.tmdb_id),
                        follows::Kind::Movie => watched.movies.contains_key(&e.tmdb_id),
                    }
            })
            .cloned()
            .collect();
        let muted = all
            .entries()
            .iter()
            .filter(|e| e.kind == follows::Kind::Show && e.state == follows::State::Mute)
            .map(|e| e.tmdb_id)
            .collect();
        Self { items, muted }
    }
}

/// `GET /v1/discover/follows` — the watch list the caller may see, newest follow first.
/// Needs no TMDB; when TMDB is configured the names and posters of the first titles are
/// filled in (cached answers; `enriched=false` when that was incomplete).
pub async fn list_follows(state: S<'_>, ctx: C) -> R {
    discover_gated(
        state,
        &ctx,
        false,
        true,
        |ctx| only(ctx, &[]),
        move |prep, ()| async move {
            let shows: Vec<i64> = prep
                .follows
                .of(follows::Kind::Show)
                .map(|e| e.tmdb_id)
                .take(MAX_FOLLOWED_SHOWS)
                .collect();
            let movies: Vec<i64> = prep
                .follows
                .of(follows::Kind::Movie)
                .map(|e| e.tmdb_id)
                .take(MAX_FOLLOWED_MOVIES)
                .collect();
            let mut calls = show_calls(&shows);
            calls.extend(movies.iter().map(|id| DiscoverCall::Movie { id: *id }));
            let backend = state.cfg.media.discovery.clone();
            let fetched = match (&backend, &prep.token) {
                (Some(backend), Some(token)) if !calls.is_empty() => {
                    details_of(backend.as_ref(), token, &calls).await
                }
                _ => Fetched::none(),
            };
            let asked = backend.is_some() && prep.token.is_some() && !calls.is_empty();
            let enriched = asked && fetched.complete && prep.follows.items.len() == calls.len();
            let view = Arc::new(prep.view.clone());
            let mut items = Vec::new();
            for entry in &prep.follows.items {
                let kind = title_kind(entry.kind);
                let details = match kind {
                    TitleKind::Show => fetched.show(entry.tmdb_id),
                    TitleKind::Movie => fetched.movie(entry.tmdb_id),
                };
                let history = prep
                    .watched
                    .shows
                    .get(&entry.tmdb_id)
                    .filter(|_| kind == TitleKind::Show);
                let name = history
                    .map(|show| show.name.as_str())
                    .filter(|name| !name.is_empty())
                    .or_else(|| {
                        details
                            .and_then(|d| d.get("name").or_else(|| d.get("title")))
                            .and_then(Value::as_str)
                    })
                    .or(entry.title.as_deref());
                let image = history
                    .and_then(|show| show.image.as_ref())
                    .map_or(Value::Null, |(_, event)| json!(event));
                remember_poster(state, &prep, &view, kind, entry.tmdb_id, details);
                items.push(json!({
                    "kind": kind.name(), "tmdb_id": entry.tmdb_id, "name": name,
                    "poster_path": poster(details), "image_event": image, "added_at": entry.at,
                }));
            }
            Ok(json!({"items": items, "enriched": enriched || (!asked && items.is_empty())}))
        },
    )
    .await
}

/// `{kind}` and `{tmdb_id}` of the write and title routes; anything else is a plain `404`.
pub(super) fn follow_target(ctx: &Ctx) -> Result<(TitleKind, i64), Fail> {
    let kind = TitleKind::parse(ctx.param(0)).ok_or_else(|| Fail::new(404))?;
    let text = ctx.param(1);
    let id = ascii_int(text)
        .filter(|n| (1..=2_147_483_647).contains(n) && text.len() <= 10)
        .filter(|_| text.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| Fail::new(404))?;
    Ok((kind, id))
}

/// The optional `{"title": "…"}` body of a follow (a display fallback only).
fn follow_title(ctx: &Ctx) -> Result<Option<String>, Fail> {
    let Some(map) = crate::http::optional_object(ctx)? else {
        return Ok(None);
    };
    if map.keys().any(|key| key != "title") {
        return Err(Fail::field_unknown());
    }
    match map.get("title") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(Fail::field_type()),
    }
}

fn follow_answer(kind: TitleKind, id: i64, followed: bool) -> R {
    crate::handlers::ok(&json!({"kind": kind.name(), "tmdb_id": id, "followed": followed}))
}

/// `PUT /v1/discover/follows/{kind}/{tmdb_id}` `[{"title": "…"}]` — follow a title (idempotent;
/// a dropped show is followed again). Owner view, `admin` scope. No TMDB is involved: the id is
/// not checked against TMDB (an unknown id simply never produces a row). `409` when the list is
/// full of follows.
pub fn put_follow(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = crate::owner_gate::OwnerGate::admin(
            state,
            ctx,
            crate::owner_gate::OwnerDenied::NotFound,
        )?
        .live;
        only(ctx, &[])?;
        let (kind, id) = follow_target(ctx)?;
        let title = follow_title(ctx)?;
        let now = state.clock().timestamp();
        let change = live
            .db
            .transaction(|c| follows::put(c, kind.follow(), id, title.as_deref(), &now))
            .map_err(dbf)?;
        if change == follows::Change::Full {
            return Err(Fail::new(409));
        }
        follow_answer(kind, id, true)
    })
}

/// `DELETE /v1/discover/follows/{kind}/{tmdb_id}` — drop a title (idempotent). A show is
/// remembered as dropped, so it leaves the calendar even when watch history would bring it
/// back; following it again undoes that. Owner view, `admin` scope.
pub fn delete_follow(state: S<'_>, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = crate::owner_gate::OwnerGate::admin(
            state,
            ctx,
            crate::owner_gate::OwnerDenied::NotFound,
        )?
        .live;
        only(ctx, &[])?;
        let (kind, id) = follow_target(ctx)?;
        let now = state.clock().timestamp();
        let change = live
            .db
            .transaction(|c| follows::delete(c, kind.follow(), id, &now))
            .map_err(dbf)?;
        if change == follows::Change::Full {
            return Err(Fail::new(409));
        }
        follow_answer(kind, id, false)
    })
}
