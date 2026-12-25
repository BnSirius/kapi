use super::network::Network;
use super::{fail, genres, truthy, Outcome, Res, Target, DOWNLOAD_BYTES, IMAGE_BYTES};
use crate::net_policy::tmdb_poster_file_ok;
use serde_json::{json, Value};

/// `(jpeg bytes, width, height)` of a sanitized image.
pub type Sanitized = (Vec<u8>, i64, i64);

/// Decode a bounded raster and re-encode it as a metadata-free JPEG.
pub trait ImageSanitizer: Send + Sync {
    /// `Ok(None)`: no codec is available, so no image is kept. `Err`: the image is invalid.
    fn sanitize(&self, data: &[u8], content_type: &str) -> Res<Option<Sanitized>>;
}

/// No image codec is vendored: never keep raw upstream bytes (EXIF/trailing payloads).
pub struct NoCodec;
impl ImageSanitizer for NoCodec {
    fn sanitize(&self, _: &[u8], _: &str) -> Res<Option<Sanitized>> {
        Ok(None)
    }
}

/// The codec-independent checks of the reference's `sanitize_image`, then the codec.
pub(super) fn sanitize(
    codec: &dyn ImageSanitizer,
    data: &[u8],
    mime: &str,
) -> Res<Option<Sanitized>> {
    if !matches!(mime, "image/jpeg" | "image/png" | "image/webp")
        || data.is_empty()
        || data.len() > DOWNLOAD_BYTES
    {
        return fail("invalid_image");
    }
    match codec.sanitize(data, mime)? {
        Some((bytes, w, h)) if bytes.len() > IMAGE_BYTES || w <= 0 || h <= 0 => {
            fail("invalid_image")
        }
        other => Ok(other),
    }
}

fn duration(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_i64) {
        Some(minutes) if minutes > 0 && minutes <= 14400 => json!(minutes * 60),
        _ => Value::Null,
    }
}

pub(super) async fn tmdb(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
    let not_found = || json!({"status": "not_found", "provider": "tmdb"});
    let ident = target.ids[0];
    let base = format!(
        "https://api.themoviedb.org/3/{}/{ident}",
        if target.kind == "movie" {
            "movie"
        } else {
            "tv"
        }
    );
    let Some(parent) = net.json(&base, &[]).await? else {
        return Ok((not_found(), None));
    };
    if parent.get("id").and_then(Value::as_i64) != Some(ident) {
        return fail("invalid_response");
    }
    let mut data = parent.clone();
    if target.kind == "episode" || target.kind == "season" {
        let mut path = format!("{base}/season/{}", target.ids[1]);
        if target.kind == "episode" {
            path.push_str(&format!("/episode/{}", target.ids[2]));
        }
        let Some(child) = net.json(&path, &[]).await? else {
            return Ok((not_found(), None));
        };
        if child.get("season_number").and_then(Value::as_i64) != Some(target.ids[1]) {
            return fail("invalid_response");
        }
        if target.kind == "episode"
            && child.get("episode_number").and_then(Value::as_i64) != Some(target.ids[2])
        {
            return fail("invalid_response");
        }
        data = child;
    }
    let runtime = if target.kind == "show" {
        match parent.get("episode_run_time") {
            Some(Value::Array(times)) if !times.is_empty() => duration(times.first()),
            _ => Value::Null,
        }
    } else {
        duration(data.get("runtime"))
    };
    let scope = if target.kind == "show" {
        "typical_episode"
    } else {
        target.kind.as_str()
    };
    let mut result = json!({
        "status": "ready", "provider": "tmdb", "kind": target.kind,
        "genres": genres(&parent)?, "duration_s": runtime, "duration_scope": scope,
        "attribution": "This product uses the TMDB API but is not endorsed or certified by TMDB.",
    });
    // Episodes use the show's poster, never label still_path as a poster.
    let poster = if target.kind == "season" {
        data.get("poster_path")
    } else {
        parent.get("poster_path")
    };
    let Some(poster) = poster.filter(|p| truthy(p)) else {
        return Ok((result, None));
    };
    let path = poster
        .as_str()
        .filter(|path| path.strip_prefix('/').is_some_and(tmdb_poster_file_ok));
    let Some(path) = path else {
        return fail("unsafe_url");
    };
    // Kept so the 7.0.3 image proxy can fetch the poster later (`/v1/image/events/{id}`).
    result["poster_path"] = json!(path);
    let url = format!("https://image.tmdb.org/t/p/w500{path}");
    let Some((raw, mime)) = net.image(&url, None).await? else {
        return Ok((result, None));
    };
    let Some(image) = sanitize(net.service.sanitizer.as_ref(), &raw, &mime)? else {
        return Ok((result, None));
    };
    result["image_kind"] = json!("poster");
    result["image_scope"] = json!(if target.kind == "episode" {
        "show"
    } else {
        target.kind.as_str()
    });
    Ok((result, Some(image)))
}
