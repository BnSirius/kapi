//! 7.0.3 image proxy route: `GET /v1/image/events/{event_id}` (`docs/GORSEL-PROXY.md`).
//!
//! The client names an *event*, never a URL, so this is not an open proxy. Under the API
//! mutex the handler applies the caller's view exactly like the media reads (`read` scope,
//! `event_allowed`: an event the view hides is a plain 404) and derives an [`ImageRef`] from
//! kapi's own records: the Steam app id of the event, or the TMDB poster path / MusicBrainz
//! release id / Last.fm album cover file that media enrichment stored in the media cache. The backend
//! (`kapi-sources::image_proxy`) builds and fetches the one allowed URL. The send goes through
//! the policy barrier (`vault_session::gated`), which re-resolves the reference immediately before
//! the bytes leave, so a view or token revoked during the fetch still wins.
//!
//! `GET /v1/image/discover/{kind}/{tmdb_id}` serves the poster of a title that `recommendations`
//! or `similar` showed this very token under this very view (`discover_routes::Posters`, RAM
//! only). The client never names a poster file; a title that is not in that memory, a bad
//! `kind` or a bad id is a plain 404, so the route is not an open TMDB proxy. Everything after
//! the reference is resolved (fetch, policy barrier, headers) is shared with the event route.
//!
//! No query is accepted (`?url=` is a 400, after authorization). Public mode has no image
//! route at all.
use crate::bridge::kview;
use crate::discover_routes::TitleKind;
use crate::handlers::S;
use crate::http::{Ctx, Fail, R};
use crate::media_routes::target_for;
use crate::runner::{ImageFail, ImageRef};
use crate::state::{dbf, AppState};
use crate::util::ascii_int;
use crate::vault_session::{three_phase_gated, GatedResponse, PlanStep};
use kapi_model::{Event, Source};
use kapi_store::queries;
use serde_json::Value;
use std::sync::Arc;

type C = Arc<Ctx>;

/// Images are never stored by a browser or shared cache.
const BROWSER_CACHE: &str = "no-store";

fn steam_ref(event: &Event) -> Option<ImageRef> {
    if event.source != Source::Steam {
        return None;
    }
    let appid = event.meta.get("appid").and_then(Value::as_u64)?;
    u32::try_from(appid)
        .ok()
        .filter(|id| *id > 0)
        .map(ImageRef::Steam)
}

fn cached_ref(db: &kapi_store::Database, event: &Event) -> Option<ImageRef> {
    let target = target_for(event)?;
    let entry = kapi_store::media::cached(db, &target.key()).ok()??;
    let meta = &entry.metadata;
    if meta.get("status").and_then(Value::as_str) != Some("ready") {
        return None;
    }
    let text = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
    match target.provider {
        "tmdb" => text("poster_path").map(ImageRef::Tmdb),
        // The cover source is recorded at enrichment time; entries without one (older cache
        // rows) were Cover Art Archive matches.
        "musicbrainz" if meta.get("cover_source").and_then(Value::as_str) == Some("lastfm") => {
            text("lastfm_image").map(ImageRef::LastFm)
        }
        "musicbrainz" => text("release_mbid").map(ImageRef::CoverArt),
        "igdb" => text("cover_image_id").map(ImageRef::Igdb),
        _ => None,
    }
}

/// The caller's view decides first (all misses are 404); only then is a reference derived.
fn resolve(state: &AppState, ctx: &Ctx, event_id: &str) -> Result<ImageRef, Fail> {
    let (live, _, view) = state.read_view(ctx)?;
    if !ctx.query.0.is_empty() {
        return Err(Fail::query_invalid());
    }
    if event_id.chars().count() > 200 {
        return Err(Fail::new(404));
    }
    let event = queries::event_by_id(&live.db, event_id)
        .map_err(dbf)?
        .ok_or_else(|| Fail::new(404))?;
    if !kview(&view)?.event_allowed(&event.to_value()) {
        return Err(Fail::new(404));
    }
    steam_ref(&event)
        .or_else(|| cached_ref(&live.db, &event))
        .ok_or_else(|| Fail::new(404))
}

/// A remembered discovery poster (`kind` / `tmdb_id` are path text, validated here).
fn resolve_discover(state: &AppState, ctx: &Ctx, kind: &str, id: &str) -> Result<ImageRef, Fail> {
    let (_, info, view) = state.read_view(ctx)?;
    if !ctx.query.0.is_empty() {
        return Err(Fail::query_invalid());
    }
    let kind = TitleKind::parse(kind).ok_or_else(|| Fail::new(404))?;
    let id = ascii_int(id)
        .filter(|n| (1..=2_147_483_647).contains(n) && id.len() <= 10)
        .ok_or_else(|| Fail::new(404))?;
    state
        .discover
        .posters
        .lookup(&info.id, &view.payload(), kind, id)
        .map(ImageRef::Tmdb)
        .ok_or_else(|| Fail::new(404))
}

pub async fn image(state: S<'_>, ctx: C) -> R {
    let event_id = ctx.param(0).to_owned();
    serve(state, ctx, move |state, ctx| resolve(state, ctx, &event_id)).await
}

pub async fn discover_image(state: S<'_>, ctx: C) -> R {
    let (kind, id) = (ctx.param(0).to_owned(), ctx.param(1).to_owned());
    serve(state, ctx, move |state, ctx| {
        resolve_discover(state, ctx, &kind, &id)
    })
    .await
}

/// Resolve under the mutex, fetch without it, then re-resolve inside the policy barrier.
async fn serve<F>(state: S<'_>, ctx: C, resolver: F) -> R
where
    F: Fn(&AppState, &Ctx) -> Result<ImageRef, Fail> + Clone + Send + 'static,
{
    let plan_resolver = resolver.clone();
    let backend = state.cfg.media.images.clone();
    three_phase_gated(
        state,
        &ctx,
        move |state, ctx| {
            let reference = plan_resolver(state, ctx)?;
            let live = state.require_unlocked()?;
            Ok(PlanStep::Io((reference, live.gen)))
        },
        move |(reference, gen)| async move {
            let Some(backend) = backend else {
                return Err(Fail::new(404));
            };
            // No mutex, no database while the network is in use.
            let data = backend
                .fetch(reference.clone())
                .await
                .map_err(|fail| match fail {
                    ImageFail::Invalid | ImageFail::NotFound => Fail::new(404),
                    ImageFail::Busy => Fail::with(429, "retry-after", "1"),
                    ImageFail::Upstream => Fail::new(502),
                })?;
            Ok((
                GatedResponse {
                    status: 200,
                    content_type: data.content_type,
                    body: data.bytes.as_ref().clone(),
                    headers: vec![
                        ("cache-control", BROWSER_CACHE),
                        ("vary", "Authorization, Cookie"),
                        ("content-security-policy", "default-src 'none'; sandbox"),
                        ("cross-origin-resource-policy", "same-origin"),
                    ],
                },
                (reference, gen),
            ))
        },
        move |checker, check_ctx, (reference, gen)| {
            let current_live = checker.require_unlocked()?;
            if current_live.gen != *gen {
                return Err(Fail::new(404));
            }
            if resolver(checker, check_ctx)? == *reference {
                Ok(())
            } else {
                Err(Fail::new(404))
            }
        },
    )
    .await
}
