//! Media enrichment (owner-triggered or the background job of `kapi-api::media_auto`): TMDB,
//! MusicBrainz, Cover Art Archive and the Last.fm cover fallback. Imports and reads perform no I/O; only an
//! owner job reaches this module, and it only ever sends content identifiers/names.
//!
//! Everything goes through a [`Transport`](crate::http::Transport) (tests inject scripted ones). Hosts and paths are a
//! finite allowlist checked on the *logical* URL before anything is sent; production uses
//! [`PinnedTransport`], whose resolver refuses any non-global address.
//!
//! Image decoding/re-encoding is behind [`ImageSanitizer`]: no image codec is vendored in the
//! workspace, so the default [`NoCodec`] keeps no image (metadata only). See the R5b report.
use serde_json::{json, Map, Value};
use std::sync::Mutex;

mod igdb;
mod music;
mod network;
mod service;
mod tmdb;

pub use crate::net_policy::{
    is_global, lastfm_file_ok, lastfm_image_file, post_url_allowed, redirect_release, url_allowed,
    PinnedTransport, LASTFM_PLACEHOLDER,
};
pub use network::Clocks;
pub use service::{
    EnrichPlan, EnrichTask, Fetched, IgdbTestTask, JobError, MediaService, TestTask,
};
pub use tmdb::{ImageSanitizer, NoCodec, Sanitized};

pub const SECRET_NAME: &str = "media.tmdb.read_access_token";
pub const IGDB_CLIENT_ID_SECRET: &str = "media.igdb.client_id";
pub const IGDB_CLIENT_SECRET_SECRET: &str = "media.igdb.client_secret";
/// The Last.fm source's own API key (`lastfm.rs`); read-only here, used for the cover fallback.
pub const LASTFM_SECRET_NAME: &str = "source:lastfm:api_key";
pub const JSON_BYTES: usize = 256 * 1024;
pub const DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const IMAGE_BYTES: usize = 512 * 1024;
/// Cover existence probe: only this many leading bytes are read (magic-byte check); the
/// original image (3-20 MB) is never downloaded by enrichment.
pub const PROBE_BYTES: usize = 64;
/// MusicBrainz asks for `name/version (contact)`; used when the owner left the field empty.
pub const DEFAULT_AGENT: &str = concat!(
    "kapi/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/BnSirius/kapi)"
);

/// The reference `MediaError(reason)`: a content-free reason code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaError(pub &'static str);

type Res<T> = Result<T, MediaError>;

fn fail<T>(reason: &'static str) -> Res<T> {
    Err(MediaError(reason))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Content identity of one target.
struct Target {
    provider: String,
    kind: String,
    ids: Vec<i64>,
    artist: String,
    title: String,
    album: String,
}
impl Target {
    fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key)?.as_str().map(str::to_owned);
        let target = Self {
            provider: text("provider")?,
            kind: text("kind")?,
            ids: value
                .get("ids")?
                .as_array()?
                .iter()
                .map(Value::as_i64)
                .collect::<Option<_>>()?,
            artist: text("artist")?,
            title: text("title")?,
            album: text("album")?,
        };
        let needed = match target.kind.as_str() {
            "movie" | "show" => 1,
            "season" => 2,
            "episode" => 3,
            _ => 0,
        };
        if target.kind == "track_length" {
            // K33: a track length is looked up by artist and title only.
            return (target.provider == "musicbrainz"
                && target.ids.is_empty()
                && !target.artist.is_empty()
                && !target.title.is_empty()
                && target.album.is_empty())
            .then_some(target);
        }
        if target.provider == "igdb" {
            return (target.kind == "game" && target.ids.is_empty() && !target.title.is_empty())
                .then_some(target);
        }
        (target.provider != "tmdb" || target.ids.len() == needed).then_some(target)
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn genres(data: &Map<String, Value>) -> Res<Vec<Value>> {
    let items = match data.get("genres") {
        None => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return fail("invalid_response"),
    };
    let mut seen: Vec<&str> = Vec::new();
    for item in items.iter().take(20) {
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            let size = name.chars().count();
            if size > 0 && size <= 80 && !seen.contains(&name) {
                seen.push(name);
            }
        }
    }
    Ok(seen.into_iter().map(|n| json!(n)).collect())
}

/// Clean an optional display string: map line breaks/tabs to spaces, drop other control chars,
/// trim whitespace, and cap at `max_chars` Unicode scalar values.
pub(super) fn clean_display_text(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter_map(|ch| {
            if matches!(ch, '\n' | '\r' | '\t') {
                Some(' ')
            } else if ch.is_control() {
                None
            } else {
                Some(ch)
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(max_chars).collect();
    let bounded = bounded.trim_end();
    (!bounded.is_empty()).then(|| bounded.to_owned())
}

/// Leave headroom for `poster_path`, `cover_image_id`, `image_kind`, `image_scope`, and JSON overhead.
const METADATA_SOFT_LIMIT_BYTES: usize = kapi_store::media::MAX_METADATA_BYTES - 512;

/// Trim optional display fields so serialized `metadata_json` stays under `MAX_METADATA_BYTES`
/// even for multi-byte UTF-8 text.
pub(super) fn trim_metadata_to_budget(result: &mut Value) {
    for key in ["show_overview", "overview", "tagline"] {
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
    while !kapi_model::json_text(result).is_ok_and(|s| s.len() <= METADATA_SOFT_LIMIT_BYTES) {
        let Some(arr) = result.get_mut("genres").and_then(Value::as_array_mut) else {
            break;
        };
        if arr.pop().is_none() {
            break;
        }
    }
}

type Outcome = (Value, Option<Sanitized>);
