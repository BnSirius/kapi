use super::network::Network;
use super::{
    clean_display_text, fail, genres, truthy, Outcome, Res, Target, DOWNLOAD_BYTES, IMAGE_BYTES,
};
use crate::net_policy::tmdb_poster_file_ok;
use kapi_store::media::MAX_METADATA_BYTES;
use serde_json::{json, Value};

const OVERVIEW_MAX_CHARS: usize = 1500;
const SHORT_TEXT_MAX_CHARS: usize = 200;
/// Leave headroom for `poster_path`, `image_kind`, `image_scope`, and JSON overhead.
const METADATA_SOFT_LIMIT_BYTES: usize = MAX_METADATA_BYTES - 512;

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

fn parse_release_year(value: Option<&Value>) -> Value {
    let Some(text) = value.and_then(Value::as_str) else {
        return Value::Null;
    };
    let Some(prefix) = text
        .get(..4)
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
    else {
        return Value::Null;
    };
    match prefix.parse::<i64>() {
        Ok(year) if (1870..=2100).contains(&year) => json!(year),
        _ => Value::Null,
    }
}

fn positive_count(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_i64()?;
    (1..=10_000).contains(&n).then_some(n)
}

fn trim_metadata_to_budget(result: &mut Value) {
    for key in ["show_overview", "overview"] {
        if kapi_model::json_text(result).is_ok_and(|s| s.len() <= METADATA_SOFT_LIMIT_BYTES) {
            return;
        }
        let Some(text) = result.get(key).and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            let new_len = chars.len() / 2;
            chars.truncate(new_len);
            let candidate: String = chars.iter().collect();
            let trimmed = candidate.trim_end();
            if trimmed.is_empty() {
                if let Some(obj) = result.as_object_mut() {
                    obj.remove(key);
                }
                break;
            }
            result[key] = json!(trimmed);
            if kapi_model::json_text(result).is_ok_and(|s| s.len() <= METADATA_SOFT_LIMIT_BYTES) {
                return;
            }
        }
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
    let date_key = if target.kind == "movie" {
        "release_date"
    } else {
        "first_air_date"
    };
    let mut result = json!({
        "status": "ready", "provider": "tmdb", "kind": target.kind,
        "genres": genres(&parent)?, "duration_s": runtime, "duration_scope": scope,
        "release_year": parse_release_year(parent.get(date_key)),
        "attribution": "This product uses the TMDB API but is not endorsed or certified by TMDB.",
    });
    if let Some(overview) = clean_display_text(data.get("overview"), OVERVIEW_MAX_CHARS) {
        result["overview"] = json!(overview);
    }
    if target.kind == "episode" || target.kind == "season" {
        if let Some(show_overview) = clean_display_text(parent.get("overview"), OVERVIEW_MAX_CHARS)
        {
            result["show_overview"] = json!(show_overview);
        }
    }
    if target.kind == "movie" || target.kind == "show" {
        if let Some(tagline) = clean_display_text(parent.get("tagline"), SHORT_TEXT_MAX_CHARS) {
            result["tagline"] = json!(tagline);
        }
    }
    if target.kind == "episode" {
        if let Some(name) = clean_display_text(data.get("name"), SHORT_TEXT_MAX_CHARS) {
            result["episode_name"] = json!(name);
        }
    }
    if target.kind == "show" {
        if let Some(seasons) = positive_count(parent.get("number_of_seasons")) {
            result["seasons_count"] = json!(seasons);
        }
        if let Some(episodes) = positive_count(parent.get("number_of_episodes")) {
            result["episodes_count"] = json!(episodes);
        }
    }
    trim_metadata_to_budget(&mut result);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
    use crate::media::{Clocks, MediaService};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    struct MemBody(Option<Vec<u8>>);
    impl Body for MemBody {
        fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
            let chunk = self.0.take();
            Box::pin(async move { Ok(chunk) })
        }
        fn close(&mut self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    struct MapTransport(Mutex<HashMap<String, Value>>);
    impl Transport for MapTransport {
        fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            let path = request.url.path().to_owned();
            let body = self
                .0
                .lock()
                .unwrap()
                .get(&path)
                .map(|v| serde_json::to_vec(v).unwrap())
                .unwrap_or_default();
            let status = if body.is_empty() { 404 } else { 200 };
            Box::pin(async move {
                Ok(Response {
                    status,
                    headers: Headers::from_pairs([("content-type", "application/json")]),
                    body: Box::new(MemBody(Some(body))),
                })
            })
        }
    }

    fn make_service(routes: Vec<(&str, Value)>) -> MediaService {
        let mut map = HashMap::new();
        for (k, v) in routes {
            map.insert(k.to_owned(), v);
        }
        MediaService::with(
            Arc::new(MapTransport(Mutex::new(map))),
            Arc::new(NoCodec),
            Clocks {
                unix: Arc::new(|| 1_700_000_000.0),
                monotonic: Arc::new(|| 1000.0),
                sleep: Arc::new(|_| Box::pin(async {})),
            },
        )
    }

    #[tokio::test]
    async fn tmdb_extracts_richer_movie_show_and_episode_fields() {
        let long_overview = "a".repeat(1600);
        let service = make_service(vec![
            (
                "/3/movie/10",
                json!({
                    "id": 10,
                    "runtime": 120,
                    "release_date": "1999-03-31",
                    "genres": [{"name": "Sci-Fi"}],
                    "overview": format!("  Line one\n\x07Line two {long_overview}"),
                    "tagline": "  Free your\tmind.\x00  "
                }),
            ),
            (
                "/3/tv/20",
                json!({
                    "id": 20,
                    "episode_run_time": [55],
                    "first_air_date": "2011-04-17",
                    "number_of_seasons": 8,
                    "number_of_episodes": 73,
                    "genres": [{"name": "Drama"}],
                    "overview": "Parent show synopsis.",
                    "tagline": "Winter is coming."
                }),
            ),
            (
                "/3/tv/20/season/1/episode/2",
                json!({
                    "season_number": 1,
                    "episode_number": 2,
                    "runtime": 56,
                    "name": "  The Kingsroad\n ",
                    "overview": "Episode specific summary."
                }),
            ),
        ]);
        let mut net = service
            .network_with("kapi/test".into(), Some("tok".into()), None)
            .unwrap();

        let movie_target = Target {
            provider: "tmdb".into(),
            kind: "movie".into(),
            ids: vec![10],
            artist: String::new(),
            title: String::new(),
            album: String::new(),
        };
        let (movie, _) = tmdb(&mut net, &movie_target).await.unwrap();
        assert_eq!(movie["release_year"], 1999);
        assert_eq!(movie["tagline"], "Free your mind.");
        let ov = movie["overview"].as_str().unwrap();
        assert!(ov.starts_with("Line one Line two "));
        assert_eq!(ov.chars().count(), OVERVIEW_MAX_CHARS);
        assert!(!ov.chars().any(char::is_control));
        assert!(movie.get("show_overview").is_none());

        let show_target = Target {
            provider: "tmdb".into(),
            kind: "show".into(),
            ids: vec![20],
            artist: String::new(),
            title: String::new(),
            album: String::new(),
        };
        let (show, _) = tmdb(&mut net, &show_target).await.unwrap();
        assert_eq!(show["release_year"], 2011);
        assert_eq!(show["overview"], "Parent show synopsis.");
        assert_eq!(show["tagline"], "Winter is coming.");
        assert_eq!(show["seasons_count"], 8);
        assert_eq!(show["episodes_count"], 73);
        assert!(show.get("show_overview").is_none());

        let ep_target = Target {
            provider: "tmdb".into(),
            kind: "episode".into(),
            ids: vec![20, 1, 2],
            artist: String::new(),
            title: String::new(),
            album: String::new(),
        };
        let (ep, _) = tmdb(&mut net, &ep_target).await.unwrap();
        assert_eq!(ep["release_year"], 2011);
        assert_eq!(ep["overview"], "Episode specific summary.");
        assert_eq!(ep["show_overview"], "Parent show synopsis.");
        assert_eq!(ep["episode_name"], "The Kingsroad");
        assert!(ep.get("tagline").is_none());
    }

    #[test]
    fn release_year_bounds_and_metadata_budget_guard() {
        assert_eq!(parse_release_year(Some(&json!("1869-01-01"))), Value::Null);
        assert_eq!(parse_release_year(Some(&json!("1870-01-01"))), json!(1870));
        assert_eq!(parse_release_year(Some(&json!("2100-12-31"))), json!(2100));
        assert_eq!(parse_release_year(Some(&json!("2101-01-01"))), Value::Null);
        assert_eq!(parse_release_year(Some(&json!("abcd-01-01"))), Value::Null);

        let emoji_overview = "😀".repeat(OVERVIEW_MAX_CHARS);
        let mut meta = json!({
            "status": "ready",
            "provider": "tmdb",
            "kind": "episode",
            "overview": emoji_overview,
            "show_overview": emoji_overview,
        });
        trim_metadata_to_budget(&mut meta);
        let encoded = kapi_model::json_text(&meta).unwrap();
        assert!(encoded.len() <= MAX_METADATA_BYTES);
    }
}
