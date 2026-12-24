use super::network::{Network, MIN_WAIT};
use super::{fail, genres, lock, truthy, MediaError, Outcome, Res, Target};
use crate::net_policy::{lastfm_image_file, sniff_image_magic, LASTFM_API_HOST};
use kapi_model::normalize;
use serde_json::{json, Map, Value};

/// Escape Lucene query syntax inside a quoted, normalized content term.
fn quoted(value: &str) -> String {
    let mut out = String::from('"');
    for c in value.chars() {
        if "+-&|!(){}[]^\"~*?:\\/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn py_str(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(other) => other.to_string(),
    }
}

fn artist_matches(item: &Value, expected: &str) -> bool {
    let credits = match item.get("artist-credit") {
        None => &Vec::new(),
        Some(Value::Array(credits)) => credits,
        Some(_) => return false,
    };
    let mut joined = String::new();
    for credit in credits.iter().take(20) {
        let Some(credit) = credit.as_object() else {
            return false;
        };
        let direct = credit.get("name").filter(|n| truthy(n));
        let name = direct.or_else(|| credit.get("artist").and_then(|a| a.get("name")));
        if let Some(name) = name.and_then(Value::as_str) {
            joined.push_str(name);
            joined.push_str(&py_str(credit.get("joinphrase")));
        }
    }
    normalize(&joined) == expected
}

/// The reference `str(UUID(value))`; `None` for anything it would reject.
fn canonical_uuid(value: &Value) -> Option<String> {
    let text = value.as_str()?.replace("urn:", "").replace("uuid:", "");
    let hex = text
        .trim_matches(['{', '}'])
        .replace('-', "")
        .to_lowercase();
    (hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| {
        format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )
    })
}

/// K33: how long a track is. MusicBrainz first (the `length` of the first matching recording,
/// milliseconds), then, when the user has a Last.fm key, Last.fm `track.getInfo`. Both go
/// through the shared pace (1 request/second) and back-off windows. Only a rate limit or an
/// upstream fault is an error (retry later); no length found is a plain `not_found`.
pub(super) async fn lookup_track_length(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
    let mut result =
        json!({"status": "not_found", "provider": "musicbrainz", "kind": "track_length"});
    // Whether Last.fm could be asked at all (kept for the diagnosis, like the cover fallback).
    result["lastfm"] = json!(net.lastfm_key.is_some());
    let found = match musicbrainz_length(net, target).await? {
        Some(seconds) => Some((seconds, "musicbrainz")),
        None => lastfm_length(net, target)
            .await?
            .map(|seconds| (seconds, "lastfm")),
    };
    if let Some((seconds, source)) = found {
        result["status"] = json!("ready");
        result["length_s"] = json!(seconds);
        result["length_source"] = json!(source);
    }
    Ok((result, None))
}

/// A length in milliseconds as a whole number of seconds in `1..=MAX_LENGTH_S`.
fn length_seconds(millis: i64) -> Option<i64> {
    let seconds = (millis + 500) / 1000;
    (1..=kapi_store::track_length::MAX_LENGTH_S)
        .contains(&seconds)
        .then_some(seconds)
}

async fn musicbrainz_length(net: &mut Network<'_>, target: &Target) -> Res<Option<i64>> {
    let query = format!(
        "recording:{} AND artist:{}",
        quoted(&target.title),
        quoted(&target.artist)
    );
    let Some(search) = net
        .json(
            "https://musicbrainz.org/ws/2/recording",
            &[("query", &query), ("fmt", "json"), ("limit", "5")],
        )
        .await?
    else {
        return Ok(None);
    };
    let candidates = match search.get("recordings") {
        None => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => return fail("invalid_response"),
    };
    Ok(candidates.iter().take(5).find_map(|item| {
        let title_ok = item
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|t| normalize(t) == target.title);
        if !item.is_object() || !title_ok || !artist_matches(item, &target.artist) {
            return None;
        }
        length_seconds(item.get("length")?.as_i64()?)
    }))
}

async fn lastfm_length(net: &mut Network<'_>, target: &Target) -> Res<Option<i64>> {
    let Some(key) = net.lastfm_key.clone() else {
        return Ok(None);
    };
    let params = [
        ("method", "track.getInfo"),
        ("api_key", key.as_str()),
        ("artist", target.artist.as_str()),
        ("track", target.title.as_str()),
        ("autocorrect", "1"),
        ("format", "json"),
    ];
    let body = match net
        .json(&format!("https://{LASTFM_API_HOST}/2.0/"), &params)
        .await
    {
        Ok(Some(body)) => body,
        Ok(None) => return Ok(None),
        Err(MediaError(reason @ ("rate_limited" | "upstream_error"))) => return fail(reason),
        Err(_) => return Ok(None),
    };
    if let Some(code) = body.get("error") {
        return if code.as_i64() == Some(29) {
            net.limit(LASTFM_API_HOST, "lastfm_29", MIN_WAIT);
            fail("rate_limited")
        } else {
            Ok(None)
        };
    }
    // `duration` is milliseconds as a string (`"0"` when Last.fm does not know it).
    let millis = match body.get("track").and_then(|t| t.get("duration")) {
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        Some(Value::Number(number)) => number.as_i64(),
        _ => None,
    };
    Ok(millis.and_then(length_seconds))
}

/// MusicBrainz release + Cover Art Archive; when the archive has no cover (no match, no
/// release art) and the user has a Last.fm key, that album's `album.getInfo` cover is the
/// fallback. Last.fm artist images are never used (a placeholder since 2019).
pub(super) async fn music(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
    let (mut result, image) = music_brainz(net, target).await?;
    if image.is_none() && result.get("cover_source").is_none() && !target.album.is_empty() {
        // Whether Last.fm could be asked: a key added later reopens the entry (`CacheEntry::is_live`).
        result["lastfm"] = json!(net.lastfm_key.is_some());
        if let Some(file) = lastfm_cover(net, target).await? {
            result["status"] = json!("ready");
            result["cover_source"] = json!("lastfm");
            result["lastfm_image"] = json!(file);
        }
    }
    Ok((result, image))
}

/// The Last.fm cover file of `target.album`, `None` when Last.fm has none (or only its
/// placeholder). Only a rate limit or an upstream fault is an error (retry later); anything
/// else about this optional fallback never discards the MusicBrainz result.
async fn lastfm_cover(net: &mut Network<'_>, target: &Target) -> Res<Option<String>> {
    let Some(key) = net.lastfm_key.clone() else {
        return Ok(None);
    };
    let params = [
        ("method", "album.getInfo"),
        ("api_key", key.as_str()),
        ("artist", target.artist.as_str()),
        ("album", target.album.as_str()),
        ("autocorrect", "1"),
        ("format", "json"),
    ];
    let body = match net
        .json(&format!("https://{LASTFM_API_HOST}/2.0/"), &params)
        .await
    {
        Ok(Some(body)) => body,
        Ok(None) => return Ok(None),
        Err(MediaError(reason @ ("rate_limited" | "upstream_error"))) => return fail(reason),
        Err(_) => return Ok(None),
    };
    // Last.fm reports errors as `{"error": <code>, "message": …}`; 29 is its rate limit.
    if let Some(code) = body.get("error") {
        return if code.as_i64() == Some(29) {
            net.limit(LASTFM_API_HOST, "lastfm_29", MIN_WAIT);
            fail("rate_limited")
        } else {
            Ok(None)
        };
    }
    let Some(Value::Array(images)) = body.get("album").and_then(|a| a.get("image")) else {
        return Ok(None);
    };
    for wanted in ["extralarge", "large", "mega", "medium"] {
        let found = images
            .iter()
            .filter(|item| item.get("size").and_then(Value::as_str) == Some(wanted))
            .find_map(|item| item.get("#text")?.as_str().and_then(lastfm_image_file));
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

async fn music_brainz(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
    let album = !target.album.is_empty();
    let entity = if album { "release" } else { "recording" };
    let term = if album { &target.album } else { &target.title };
    let query = format!(
        "{entity}:{} AND artist:{}",
        quoted(term),
        quoted(&target.artist)
    );
    let search = net
        .json(
            &format!("https://musicbrainz.org/ws/2/{entity}"),
            &[("query", &query), ("fmt", "json"), ("limit", "5")],
        )
        .await?;
    let mut result = json!({
        "status": "not_found", "provider": "musicbrainz", "kind": "music", "genres": [],
        "artist_image": null, "artist_image_reason": "itunes_artist_portrait_not_documented",
    });
    let Some(search) = search else {
        return Ok((result, None));
    };
    let candidates = match search.get(if album { "releases" } else { "recordings" }) {
        None => &Vec::new(),
        Some(Value::Array(items)) => items,
        Some(_) => return fail("invalid_response"),
    };
    let mut release: Option<&Value> = None;
    for item in candidates.iter().take(5) {
        let title_ok = item
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|t| normalize(t) == *term);
        if !item.is_object() || !title_ok || !artist_matches(item, &target.artist) {
            continue;
        }
        if album {
            release = Some(item);
        } else if let Some(Value::Array(releases)) = item.get("releases") {
            release = releases.iter().take(5).find(|r| {
                r.is_object()
                    && (r.get("artist-credit").is_none() || artist_matches(r, &target.artist))
            });
        }
        if release.is_some() {
            break;
        }
    }
    let Some(release) = release else {
        return Ok((result, None));
    };
    let Some(ident) = release.get("id").and_then(canonical_uuid) else {
        return fail("invalid_response");
    };
    let Some(detail) = net
        .json(
            &format!("https://musicbrainz.org/ws/2/release/{ident}"),
            &[("fmt", "json"), ("inc", "genres+artists")],
        )
        .await?
    else {
        return Ok((result, None));
    };
    let detail_value = Value::Object(detail.clone());
    if detail.get("id").and_then(Value::as_str) != Some(ident.as_str())
        || !artist_matches(&detail_value, &target.artist)
    {
        return fail("invalid_response");
    }
    if album {
        let title = match detail.get("title") {
            None => "",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return fail("invalid_response"),
        };
        if normalize(title) != target.album {
            return fail("invalid_response");
        }
    }
    result["status"] = json!("ready");
    result["release_mbid"] = json!(ident);
    result["genres"] = Value::Array(genres(&detail)?);
    if result["genres"].as_array().is_some_and(Vec::is_empty) {
        // K52: a release without genres falls back to its (single) artist's genres.
        if let Some(found) = artist_genres(net, &detail).await? {
            result["genres"] = Value::Array(found);
        }
    }
    let cover = format!("https://coverartarchive.org/release/{ident}/front");
    let Some((raw, mime)) = net.image(&cover, Some(&ident)).await? else {
        return Ok((result, None));
    };
    // `raw` is only the first PROBE_BYTES: enough to prove a valid image exists, never kept
    // (the original is shown through the image proxy, which fetches it on demand).
    if sniff_image_magic(&mime, &raw).is_none() {
        return fail("invalid_image");
    }
    result["cover_source"] = json!("coverartarchive");
    Ok((result, None))
}

/// Most artists whose genres the service remembers (a bounded in-memory map; cleared when full).
const ARTIST_GENRE_CAP: usize = 512;

/// K52: the genres of the release's artist, asked once per artist (the answer, an empty one
/// included, is remembered). Only a release credited to exactly one artist with a valid MBID
/// is followed; a failed or limited request is not remembered.
async fn artist_genres(
    net: &mut Network<'_>,
    release: &Map<String, Value>,
) -> Res<Option<Vec<Value>>> {
    let credits = match release.get("artist-credit") {
        Some(Value::Array(credits)) if credits.len() == 1 => credits,
        _ => return Ok(None),
    };
    let Some(ident) = credits[0]
        .get("artist")
        .and_then(|a| a.get("id"))
        .and_then(canonical_uuid)
    else {
        return Ok(None);
    };
    if let Some(known) = lock(&net.service.artist_genres).get(&ident) {
        return Ok(Some(known.clone()));
    }
    let Some(detail) = net
        .json(
            &format!("https://musicbrainz.org/ws/2/artist/{ident}"),
            &[("fmt", "json"), ("inc", "genres")],
        )
        .await?
    else {
        return Ok(None);
    };
    if detail.get("id").and_then(Value::as_str) != Some(ident.as_str()) {
        return fail("invalid_response");
    }
    let found = genres(&detail)?;
    let mut cache = lock(&net.service.artist_genres);
    if cache.len() >= ARTIST_GENRE_CAP {
        cache.clear();
    }
    cache.insert(ident, found.clone());
    Ok(Some(found))
}
