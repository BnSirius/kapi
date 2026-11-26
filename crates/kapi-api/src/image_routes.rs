//! 7.0.3 image proxy route: `GET /v1/image/events/{event_id}` (`docs/GORSEL-PROXY.md`).
//!
//! The client names an *event*, never a URL, so this is not an open proxy. Under the API
//! mutex the handler applies the caller's view exactly like the media reads (`read` scope,
//! `event_allowed`: an event the view hides is a plain 404) and derives an [`ImageRef`] from
//! kapi's own records: the Steam app id of the event, or the TMDB poster path / MusicBrainz
//! release id / Last.fm album cover file that media enrichment stored in the media cache. The backend
//! (`kapi-sources::image_proxy`) builds and fetches the one allowed URL. The send goes through
//! the policy barrier (`handlers2::gated`), which re-resolves the reference immediately before
//! the bytes leave, so a view or token revoked during the fetch still wins.
//!
//! No query is accepted (`?url=` is a 400, after authorization). Public mode has no image
//! route at all.
use crate::bridge::kview;
use crate::handlers::S;
use crate::handlers2::{blocking, gated, target_for};
use crate::http::{Ctx, Fail, R};
use crate::runner::{ImageFail, ImageRef};
use crate::state::{dbf, AppState};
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

pub async fn image(state: S<'_>, ctx: C) -> R {
    let event_id = ctx.param(0).to_owned();
    let reference = {
        let id = event_id.clone();
        blocking(state, &ctx, move |state, ctx| {
            let _guard = state.mutex.lock();
            resolve(state, ctx, &id)
        })
        .await?
    };
    let Some(backend) = state.cfg.images.clone() else {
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
    let checker = Arc::clone(state);
    let check_ctx = Arc::clone(&ctx);
    let valid = move || {
        let _guard = checker.mutex.lock();
        if resolve(&checker, &check_ctx, &event_id)? == reference {
            Ok(())
        } else {
            Err(Fail::new(404))
        }
    };
    gated(
        state,
        200,
        data.content_type,
        data.bytes.as_ref().clone(),
        &[
            ("cache-control", BROWSER_CACHE),
            ("vary", "Authorization, Cookie"),
            ("content-security-policy", "default-src 'none'; sandbox"),
            ("cross-origin-resource-policy", "same-origin"),
        ],
        valid,
    )
    .await
}
