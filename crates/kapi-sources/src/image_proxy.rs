//! 7.0.3 image proxy: poster / album cover / game art fetched *by kapi* so the client never
//! talks to a third-party CDN (no IP or viewing-habit leak, strict CSP).
//!
//! The caller never supplies a URL. It hands over an [`ImageRef`] (TMDB poster path, Cover Art
//! Archive release id, Steam app id) that the API derived from kapi's own records; this module
//! builds the URL itself and re-checks it against the exact host/path allowlist (https only,
//! no userinfo/port/query/fragment) before anything is sent. Redirects are followed only for
//! Cover Art Archive (to the Internet Archive hosts, exact `mbid-<release>` path); every other
//! redirect is refused. Responses are bounded (size, time), identity-encoded, must be
//! `image/jpeg|png|webp|gif` (never SVG) *and* start with the matching magic bytes.
//!
//! Finished images live in a RAM-only LRU bounded by total bytes; nothing touches the disk.
//! Upstream fetches are limited by a semaphore; a full gate answers [`ImageError::Busy`].
use crate::http::{exchange, Method, Request, Transport};
use crate::media::{lastfm_file_ok, redirect_release, url_allowed};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Largest image the proxy will download or serve (user decision: covers stay original size,
/// 3-20 MB).
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Default total size of the RAM cache.
pub const CACHE_BYTES: usize = 256 * 1024 * 1024;
/// Default number of simultaneous upstream fetches.
pub const MAX_FETCHES: usize = 4;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HOPS: usize = 3;
const STEAM_HOST: &str = "cdn.cloudflare.steamstatic.com";
/// Last.fm's image CDN and the one size directory the proxy builds (`/i/u/300x300/<file>`).
const LASTFM_HOST: &str = "lastfm.freetls.fastly.net";
const LASTFM_SIZE: &str = "300x300";

/// What the image is, never where it lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageRef {
    /// TMDB poster file name, exactly `/<alphanumeric>.(jpg|png)`.
    Tmdb(String),
    /// MusicBrainz release id (canonical lowercase uuid) at the Cover Art Archive.
    CoverArt(String),
    /// Steam app id (header capsule).
    Steam(u32),
    /// Last.fm *album* cover file name, `<32 lowercase hex>.(jpg|png|gif|webp)` (never the
    /// placeholder star); the CDN directory is fixed here. Artist images are not supported.
    LastFm(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// The reference is malformed or maps to no allowed URL.
    Invalid,
    /// Upstream has no such image, or it is not an acceptable image.
    NotFound,
    /// Too many upstream fetches in flight.
    Busy,
    /// Upstream failed, timed out, or broke a budget.
    Upstream,
}

#[derive(Debug, Clone)]
pub struct Image {
    pub content_type: &'static str,
    pub bytes: Arc<Vec<u8>>,
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}

impl ImageRef {
    /// The one URL this reference stands for, `None` when the reference is malformed.
    pub fn url(&self) -> Option<String> {
        let url = match self {
            Self::Tmdb(path) => {
                let file = path.strip_prefix('/')?;
                let (stem, ext) = file.rsplit_once('.')?;
                if stem.is_empty()
                    || !stem.bytes().all(|b| b.is_ascii_alphanumeric())
                    || !matches!(ext, "jpg" | "png")
                {
                    return None;
                }
                format!("https://image.tmdb.org/t/p/w500{path}")
            }
            Self::CoverArt(id) => {
                if !is_uuid(id) {
                    return None;
                }
                format!("https://coverartarchive.org/release/{id}/front")
            }
            Self::Steam(appid) => {
                if *appid == 0 {
                    return None;
                }
                format!("https://{STEAM_HOST}/steam/apps/{appid}/header.jpg")
            }
            Self::LastFm(file) => {
                if !lastfm_file_ok(file) {
                    return None;
                }
                format!("https://{LASTFM_HOST}/i/u/{LASTFM_SIZE}/{file}")
            }
        };
        allowed(&url, false).then_some(url)
    }
    fn follows_redirects(&self) -> bool {
        matches!(self, Self::CoverArt(_))
    }
    fn release(&self) -> Option<&str> {
        match self {
            Self::CoverArt(id) => Some(id),
            _ => None,
        }
    }
}

/// Exact host/path allowlist for image fetches (image hosts only: the API hosts of the
/// enrichment module are *not* reachable through the proxy).
fn allowed(url: &str, redirected: bool) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host == STEAM_HOST {
        let parts: Vec<&str> = rest[host.len()..].split('/').collect();
        return !redirected
            && url.chars().count() <= 2048
            && !url.contains(['?', '#', '@'])
            && matches!(parts.as_slice(), ["", "steam", "apps", id, "header.jpg"] if all_digits(id) && !id.starts_with('0'));
    }
    if host == LASTFM_HOST {
        let parts: Vec<&str> = rest[host.len()..].split('/').collect();
        return !redirected
            && url.chars().count() <= 2048
            && !url.contains(['?', '#', '@'])
            && matches!(parts.as_slice(), ["", "i", "u", LASTFM_SIZE, file] if lastfm_file_ok(file));
    }
    // Data nodes only ever answer a redirect, never a first request.
    let known = matches!(
        host,
        "image.tmdb.org" | "coverartarchive.org" | "archive.org" | "s3.us.archive.org"
    ) || (redirected && host_is_node(host));
    known && url_allowed(url, redirected)
}

fn host_is_node(host: &str) -> bool {
    crate::media::data_node_host(host)
}

/// A redirect target must be this very release's cover (same uuid in directory and file name)
/// on `archive.org`, `s3.us.archive.org` or an Internet Archive data node.
fn redirect_matches_release(url: &str, release: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    redirect_release(host, &rest[host.len()..]) == Some(release)
}

/// Canonical content type from the declared one and the leading bytes (both must agree).
fn sniff(declared: &str, data: &[u8]) -> Option<&'static str> {
    let (name, ok) = match declared {
        "image/jpeg" => ("image/jpeg", data.starts_with(&[0xff, 0xd8, 0xff])),
        "image/png" => (
            "image/png",
            data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        ),
        "image/webp" => (
            "image/webp",
            data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP",
        ),
        "image/gif" => (
            "image/gif",
            data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        ),
        _ => return None,
    };
    ok.then_some(name)
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub cache_bytes: usize,
    pub max_fetches: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            cache_bytes: CACHE_BYTES,
            max_fetches: MAX_FETCHES,
        }
    }
}

#[derive(Default)]
struct Lru {
    entries: HashMap<ImageRef, (Image, u64)>,
    bytes: usize,
    tick: u64,
}
impl Lru {
    fn get(&mut self, key: &ImageRef) -> Option<Image> {
        self.tick += 1;
        let tick = self.tick;
        self.entries.get_mut(key).map(|(image, used)| {
            *used = tick;
            image.clone()
        })
    }
    fn put(&mut self, key: ImageRef, image: Image, limit: usize) {
        let size = image.bytes.len();
        // One image never takes more than a quarter of the cache (served, not kept).
        if size > limit / 4 {
            return;
        }
        if let Some((old, _)) = self.entries.remove(&key) {
            self.bytes -= old.bytes.len();
        }
        while self.bytes + size > limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _)) = self.entries.remove(&oldest) {
                self.bytes -= old.bytes.len();
            }
        }
        self.tick += 1;
        self.bytes += size;
        self.entries.insert(key, (image, self.tick));
    }
}

pub struct ImageProxy {
    transport: Arc<dyn Transport>,
    cache: Mutex<Lru>,
    gate: Semaphore,
    limits: Limits,
}

impl ImageProxy {
    pub fn new(transport: Arc<dyn Transport>, limits: Limits) -> Self {
        Self {
            transport,
            cache: Mutex::new(Lru::default()),
            gate: Semaphore::new(limits.max_fetches.max(1)),
            limits,
        }
    }

    /// Bytes currently cached (tests, diagnostics).
    pub fn cached_bytes(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }

    pub async fn get(&self, reference: &ImageRef) -> Result<Image, ImageError> {
        let url = reference.url().ok_or(ImageError::Invalid)?;
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(reference)
        {
            return Ok(hit);
        }
        let _permit = self.gate.try_acquire().map_err(|_| ImageError::Busy)?;
        let image = tokio::time::timeout(TOTAL_TIMEOUT, self.fetch(reference, url))
            .await
            .map_err(|_| ImageError::Upstream)??;
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).put(
            reference.clone(),
            image.clone(),
            self.limits.cache_bytes,
        );
        Ok(image)
    }

    async fn fetch(&self, reference: &ImageRef, first: String) -> Result<Image, ImageError> {
        let mut url = first;
        for hop in 0..=MAX_HOPS {
            if !allowed(&url, hop > 0) {
                return Err(ImageError::Upstream);
            }
            if hop > 0 {
                let release = reference.release().ok_or(ImageError::Upstream)?;
                if !redirect_matches_release(&url, release) {
                    return Err(ImageError::Upstream);
                }
            }
            let target = url::Url::parse(&url).map_err(|_| ImageError::Upstream)?;
            let request = Request::new(
                Method::Get,
                target.clone(),
                &[
                    ("accept", "image/jpeg, image/png, image/webp, image/gif"),
                    (
                        "user-agent",
                        concat!("kapi/", env!("CARGO_PKG_VERSION"), " (image proxy)"),
                    ),
                ],
            );
            let done = exchange(self.transport.as_ref(), request, MAX_IMAGE_BYTES, |s| {
                s == 200
            })
            .await
            .map_err(|_| ImageError::Upstream)?;
            match done.status {
                200 => {
                    let Some(Ok(data)) = done.body else {
                        return Err(ImageError::Upstream);
                    };
                    let declared = done
                        .headers
                        .get("content-type")
                        .unwrap_or_default()
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let content_type = sniff(&declared, &data).ok_or(ImageError::NotFound)?;
                    return Ok(Image {
                        content_type,
                        bytes: Arc::new(data),
                    });
                }
                301 | 302 | 303 | 307 | 308
                    if reference.follows_redirects()
                        && hop < MAX_HOPS
                        && !host_is_node(target.host_str().unwrap_or("")) =>
                {
                    let location = done.headers.get("location").unwrap_or_default();
                    let next = target.join(&location).map_err(|_| ImageError::Upstream)?;
                    url = next.to_string();
                }
                404 | 410 => return Err(ImageError::NotFound),
                _ => return Err(ImageError::Upstream),
            }
        }
        Err(ImageError::Upstream)
    }
}
