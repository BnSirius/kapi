//! Media enrichment (owner-triggered or the background job of `kapi-api::media_auto`): TMDB,
//! MusicBrainz, Cover Art Archive and the Last.fm cover fallback. Imports and reads perform no I/O; only an
//! owner job reaches this module, and it only ever sends content identifiers/names.
//!
//! Everything goes through a [`Transport`] (tests inject scripted ones). Hosts and paths are a
//! finite allowlist checked on the *logical* URL before anything is sent; production uses
//! [`PinnedTransport`], whose resolver refuses any non-global address.
//!
//! Image decoding/re-encoding is behind [`ImageSanitizer`]: no image codec is vendored in the
//! workspace, so the default [`NoCodec`] keeps no image (metadata only). See the R5b report.
use crate::http::{read_bounded, BoxFuture, Headers, Method, Request, Transport, IO_TIMEOUT};
use kapi_model::{normalize, Utc};
use kapi_store::{media as cache, track_length, Database};
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SECRET_NAME: &str = "media.tmdb.read_access_token";
/// The Last.fm source's own API key (`lastfm.rs`); read-only here, used for the cover fallback.
pub const LASTFM_SECRET_NAME: &str = "source:lastfm:api_key";
/// Last.fm's grey "no image" star: the same hash for every album Last.fm has no art for.
pub const LASTFM_PLACEHOLDER: &str = "2a96cbd8b46e442fc41c2b86b821562f";
const LASTFM_API_HOST: &str = "ws.audioscrobbler.com";
/// Hosts Last.fm names in `album.getInfo` image URLs (the current CDN and the legacy one).
const LASTFM_CDN_HOSTS: [&str; 2] = ["lastfm.freetls.fastly.net", "lastfm-img2.akamaized.net"];
pub const JSON_BYTES: usize = 256 * 1024;
pub const DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const IMAGE_BYTES: usize = 512 * 1024;
/// Cover existence probe: only this many leading bytes are read (magic-byte check); the
/// original image (3-20 MB) is never downloaded by enrichment.
pub const PROBE_BYTES: usize = 64;
const BUDGET_SECONDS: f64 = 25.0;
const MAX_REQUESTS: u32 = 8;
/// MusicBrainz asks for `name/version (contact)`; used when the owner left the field empty.
pub const DEFAULT_AGENT: &str = concat!(
    "kapi/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/BnSirius/kapi)"
);
/// A `not_found` answer is asked again after this long (a new provider or key may know it).
const NOT_FOUND_RETRY_SECONDS: f64 = 7.0 * 86_400.0;
/// Event time for [`MediaService::enrich`] (test-only shortcut with no event): older than every
/// real event and default-migrated row, so it never displaces them in a full cache.
const ANY_TIME: Utc = Utc::MIN;

/// The reference `MediaError(reason)`: a content-free reason code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaError(pub &'static str);

type Res<T> = Result<T, MediaError>;

fn fail<T>(reason: &'static str) -> Res<T> {
    Err(MediaError(reason))
}

// ---- URL allowlist -----------------------------------------------------------------------------

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
fn positive(s: &str) -> bool {
    all_digits(s) && !s.starts_with('0')
}
fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}
fn alnum(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `mbid-<uuid>-<digits>(-250|-500|-1200)?.(jpg|png|gif)`; returns the leading uuid. The
/// original (`/front`) keeps its stored format (artwork-redirect builds
/// `<id>.<image_type.suffix>` from the MIME type), so the extension is not always `jpg`.
fn cover_file(file: &str) -> Option<&str> {
    let rest = file.strip_prefix("mbid-")?;
    let uuid = rest.get(..36)?;
    let tail = rest.get(36..)?.strip_prefix('-')?;
    let tail = [".jpg", ".png", ".gif"]
        .iter()
        .find_map(|ext| tail.strip_suffix(ext))?;
    let digits = ["-250", "-500", "-1200"]
        .iter()
        .find_map(|s| tail.strip_suffix(s))
        .unwrap_or(tail);
    (is_uuid(uuid) && all_digits(digits)).then_some(uuid)
}

/// Last.fm image file name: 32 lowercase hex digits and `.jpg|png|gif|webp`, never the
/// placeholder star.
pub fn lastfm_file_ok(file: &str) -> bool {
    let Some((stem, ext)) = file.rsplit_once('.') else {
        return false;
    };
    stem.len() == 32
        && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && matches!(ext, "jpg" | "png" | "gif" | "webp")
        && stem != LASTFM_PLACEHOLDER
}

/// Size directories of Last.fm's image CDN (`/i/u/<size>/<file>`).
fn lastfm_size_ok(size: &str) -> bool {
    matches!(size, "34s" | "64s" | "174s" | "300x300" | "ar0")
}

/// The image file name inside a Last.fm image URL taken from an `album.getInfo` answer. The
/// URL itself is never kept or fetched: only a validated file name survives (https, a known
/// CDN host, no userinfo/port/query/fragment, exact `/i/u/[<size>/]<file>` path).
pub fn lastfm_image_file(url: &str) -> Option<String> {
    // `Url::parse` would quietly resolve `/../` and decode `%2e`: refuse such text outright.
    if url.chars().count() > 512
        || !url.starts_with("https://")
        || url.contains(['@', '?', '#', '%', '\\'])
        || url
            .split('/')
            .any(|segment| segment == "." || segment == "..")
    {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || !LASTFM_CDN_HOSTS.contains(&parsed.host_str()?)
    {
        return None;
    }
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    let file = match segments.as_slice() {
        ["i", "u", size, file] if lastfm_size_ok(size) => *file,
        ["i", "u", file] => *file,
        _ => return None,
    };
    lastfm_file_ok(file).then(|| file.to_owned())
}

/// Internet Archive data node the Cover Art Archive chain ends on: exactly
/// `^(ia|dn)[0-9]{1,8}\.(us|ca)\.archive\.org$` (no sub-domain, port or userinfo).
pub(crate) fn data_node_host(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("ia").or_else(|| host.strip_prefix("dn")) else {
        return false;
    };
    let Some((digits, tail)) = rest.split_once('.') else {
        return false;
    };
    all_digits(digits) && digits.len() <= 8 && matches!(tail, "us.archive.org" | "ca.archive.org")
}

fn shard_ok(shard: &str) -> bool {
    all_digits(shard) && shard.len() <= 6
}

/// The release a Cover Art Archive redirect target belongs to: `Some(uuid)` only for the three
/// shapes the chain uses (`archive.org/download/mbid-<uuid>/<cover>`,
/// `s3.us.archive.org/mbid-<uuid>/<cover>`, `<node>/<digits>/items/mbid-<uuid>/<cover>`) when
/// directory and file name carry the same uuid. Callers compare it with the release asked for.
pub fn redirect_release<'a>(host: &str, path: &'a str) -> Option<&'a str> {
    let parts: Vec<&str> = path.split('/').collect();
    let (dir, file) = match (host, parts.as_slice()) {
        ("archive.org", ["", "download", dir, file]) => (*dir, *file),
        ("s3.us.archive.org", ["", dir, file]) => (*dir, *file),
        (node, ["", shard, "items", dir, file]) if data_node_host(node) && shard_ok(shard) => {
            (*dir, *file)
        }
        _ => return None,
    };
    let id = cover_file(file)?;
    (dir.strip_prefix("mbid-") == Some(id)).then_some(id)
}

/// Host name of a URL text for diagnostics only: lowercase letters, digits, `.`, `-`, `_`;
/// never userinfo, port, path or query. Anything else is reported as `invalid`.
fn host_label(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    let clean = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if clean {
        host
    } else {
        "invalid".into()
    }
}

fn mbid_dir(dir: &str) -> bool {
    dir.strip_prefix("mbid-").is_some_and(is_uuid)
}

fn path_allowed(host: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.first() != Some(&"") {
        return false;
    }
    match (host, &parts[1..]) {
        ("api.themoviedb.org", ["3", "authentication" | "configuration"]) => true,
        ("api.themoviedb.org", ["3", "movie" | "tv", id]) => positive(id),
        ("api.themoviedb.org", ["3", "tv", id, "season", n]) => positive(id) && all_digits(n),
        ("api.themoviedb.org", ["3", "tv", id, "season", n, "episode", e]) => {
            positive(id) && all_digits(n) && all_digits(e)
        }
        ("image.tmdb.org", ["t", "p", "w500", file]) => file
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| alnum(stem) && matches!(ext, "jpg" | "png")),
        ("ws.audioscrobbler.com", ["2.0", ""]) => true,
        ("musicbrainz.org", ["ws", "2", "recording" | "release"]) => true,
        ("musicbrainz.org", ["ws", "2", "release" | "artist", id]) => is_uuid(id),
        ("coverartarchive.org", ["release", id, "front"]) => is_uuid(id),
        ("archive.org", ["download", dir, file]) => mbid_dir(dir) && cover_file(file).is_some(),
        ("s3.us.archive.org", [dir, file]) => mbid_dir(dir) && cover_file(file).is_some(),
        (node, [shard, "items", dir, file]) if data_node_host(node) => {
            shard_ok(shard) && mbid_dir(dir) && cover_file(file).is_some()
        }
        _ => false,
    }
}

const HOSTS: [&str; 7] = [
    "api.themoviedb.org",
    LASTFM_API_HOST,
    "image.tmdb.org",
    "musicbrainz.org",
    "coverartarchive.org",
    "archive.org",
    "s3.us.archive.org",
];

struct Parts {
    host: String,
    path: String,
}

/// The reference `validate_url`: exact https host, exact path pattern, no userinfo/port/query/fragment.
fn validate_url(url: &str, redirected: bool) -> Res<Parts> {
    if url.chars().count() > 2048 || url.chars().any(|c| (c as u32) < 33 || c as u32 == 127) {
        return fail("unsafe_url");
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return fail("unsafe_url");
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return fail("unsafe_url");
    }
    let (before_fragment, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (before_query, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    if !fragment.is_empty() || !query.is_empty() {
        return fail("unsafe_url");
    }
    let (host, path) = match before_query.find('/') {
        Some(at) => (&before_query[..at], &before_query[at..]),
        None => (before_query, ""),
    };
    let node = redirected && data_node_host(host);
    if !(HOSTS.contains(&host) || node) || !path_allowed(host, path) {
        return fail("unsafe_url");
    }
    if redirected
        && !node
        && !matches!(
            host,
            "coverartarchive.org" | "archive.org" | "s3.us.archive.org"
        )
    {
        return fail("unsafe_url");
    }
    Ok(Parts {
        host: host.to_owned(),
        path: path.to_owned(),
    })
}

/// Whether `url` passes the exact host/path allowlist (`redirected`: the stricter redirect rule).
pub fn url_allowed(url: &str, redirected: bool) -> bool {
    validate_url(url, redirected).is_ok()
}

/// `urllib.parse.urljoin` for the shapes a Location header can take; the result is validated.
fn join(base: &str, location: &str) -> String {
    if location.is_empty() {
        return base.to_owned();
    }
    if location.contains("://") {
        return location.to_owned();
    }
    let origin_end = base.find("://").map_or(0, |at| {
        base[at + 3..]
            .find('/')
            .map_or(base.len(), |slash| at + 3 + slash)
    });
    let origin = &base[..origin_end];
    if let Some(rest) = location.strip_prefix("//") {
        let scheme = base.split("://").next().unwrap_or("https");
        return format!("{scheme}://{rest}");
    }
    if location.starts_with('/') {
        return format!("{origin}{location}");
    }
    let path = base[origin_end..].split(['?', '#']).next().unwrap_or("");
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    format!("{origin}{dir}/{location}")
}

/// Length of the reference's `str(dict)` for a flat `str -> str` mapping (only used for the 1600 cap).
fn repr_len(params: &[(&str, &str)]) -> usize {
    fn one(s: &str) -> usize {
        let quote = if s.contains('\'') && !s.contains('"') {
            '"'
        } else {
            '\''
        };
        let inner: usize = s
            .chars()
            .map(|c| if c == '\\' || c == quote { 2 } else { 1 })
            .sum();
        inner + 2
    }
    let body: usize = params.iter().map(|(k, v)| one(k) + 2 + one(v)).sum();
    body + 2 * params.len().saturating_sub(1) + 2
}

// ---- production transport ----------------------------------------------------------------------

/// The reference `ipaddress.is_global` (and not multicast).
pub fn is_global(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(a) => v4_global(a),
        IpAddr::V6(a) => v6_global(a),
    }
}
fn v4_global(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_private()
        || a.is_broadcast()
        || a.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (64..128).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0 && o[3] != 9 && o[3] != 10)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 240)
}
fn v6_global(a: Ipv6Addr) -> bool {
    if let Some(mapped) = a.to_ipv4_mapped() {
        return v4_global(mapped);
    }
    let s = a.segments();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x2001 && s[1] < 0x200 && !matches!(s[1], 1..=3))
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 1)
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0))
}

type DnsError = Box<dyn std::error::Error + Send + Sync>;

struct GlobalOnly;
impl reqwest::dns::Resolve for GlobalOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let lookup = tokio::net::lookup_host((host.as_str(), 443));
            let found: Vec<std::net::SocketAddr> = tokio::time::timeout(IO_TIMEOUT, lookup)
                .await
                .map_err(|_| -> DnsError { "dns_timeout".into() })?
                .map_err(|_| -> DnsError { "dns".into() })?
                .collect();
            if found.is_empty() || found.len() > 16 || found.iter().any(|a| !is_global(a.ip())) {
                return Err::<reqwest::dns::Addrs, DnsError>("unsafe_dns".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// reqwest/rustls transport whose resolver only ever yields global addresses (no private-range
/// pivots, one resolution per connection); otherwise identical to [`crate::ReqwestTransport`]
/// (no proxy, no redirects, no decompression).
pub struct PinnedTransport(crate::ReqwestTransport);
impl PinnedTransport {
    pub fn shared() -> Result<Arc<dyn Transport>, crate::http::TransportError> {
        let client = crate::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(IO_TIMEOUT)
            .read_timeout(IO_TIMEOUT)
            .pool_max_idle_per_host(0)
            .dns_resolver(Arc::new(GlobalOnly))
            .build()
            .map_err(|_| crate::http::TransportError("client"))?;
        Ok(Arc::new(Self(crate::ReqwestTransport::with_client(client))))
    }
}
impl Transport for PinnedTransport {
    fn send(
        &self,
        request: Request,
    ) -> BoxFuture<'_, Result<crate::http::Response, crate::http::TransportError>> {
        self.0.send(request)
    }
}

// ---- images ------------------------------------------------------------------------------------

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
fn sanitize(codec: &dyn ImageSanitizer, data: &[u8], mime: &str) -> Res<Option<Sanitized>> {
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

// ---- network -----------------------------------------------------------------------------------

/// Time and pacing seams.
#[derive(Clone)]
pub struct Clocks {
    pub unix: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub monotonic: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub sleep: Arc<dyn Fn(f64) -> BoxFuture<'static, ()> + Send + Sync>,
}
impl Clocks {
    pub fn real() -> Self {
        let origin = std::time::Instant::now();
        Self {
            unix: Arc::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64())
            }),
            monotonic: Arc::new(move || origin.elapsed().as_secs_f64()),
            sleep: Arc::new(|seconds| {
                Box::pin(tokio::time::sleep(Duration::from_secs_f64(seconds)))
            }),
        }
    }
}

/// One open back-off window of a host family: what limited it, and until when (monotonic).
#[derive(Clone)]
struct Limit {
    /// Host name only (`host_label`), never a path or content.
    host: String,
    /// `429`, `503` or `lastfm_29`.
    status: &'static str,
    until: f64,
}

#[derive(Default)]
struct Pace {
    next_music: f64,
    /// One window per host family: a limit on one family never blocks the others.
    windows: std::collections::HashMap<&'static str, Limit>,
}

/// The back-off family of a host: MusicBrainz, the Cover Art Archive with the Internet
/// Archive nodes it redirects to, Last.fm (API and image CDN), TMDB (API and images).
fn family(host: &str) -> &'static str {
    match host {
        "musicbrainz.org" => "musicbrainz",
        "coverartarchive.org" | "archive.org" | "s3.us.archive.org" => "archive",
        h if data_node_host(h) => "archive",
        LASTFM_API_HOST => "lastfm",
        h if LASTFM_CDN_HOSTS.contains(&h) => "lastfm",
        "api.themoviedb.org" | "image.tmdb.org" => "tmdb",
        _ => "other",
    }
}

/// Min/max wait of a rate-limit window (seconds).
const MIN_WAIT: f64 = 60.0;
const MAX_WAIT: f64 = 3600.0;

/// The rate limit that ended a fetch, for the `unavailable` record (seconds are the time left).
struct Seen {
    host: String,
    status: &'static str,
    remaining: f64,
}

struct Network<'a> {
    service: &'a MediaService,
    user_agent: String,
    token: Option<String>,
    lastfm_key: Option<String>,
    started: f64,
    requests: u32,
    /// Host (name only) of the redirect target that failed the allowlist, for the diagnosis.
    rejected_host: Option<String>,
    /// The rate limit (429/503, Last.fm 29, or an open window) this fetch ran into.
    limited: Option<Seen>,
}

enum Got {
    Json(Map<String, Value>),
    Image(Vec<u8>, String),
}

enum Step {
    Redirect(String),
    Done(Option<Got>),
}

impl Network<'_> {
    /// Whether the host's family window is open; then it is also what this fetch reports.
    fn blocked(&mut self, host: &str) -> bool {
        match self.service.open_window(family(host)) {
            Some(seen) => {
                self.limited = Some(seen);
                true
            }
            None => false,
        }
    }

    /// Open (or extend) the host family's window for `wait` seconds and remember it.
    fn limit(&mut self, host: &str, status: &'static str, wait: f64) {
        self.limited = Some(self.service.open(host, status, wait));
    }

    fn remaining(&self) -> f64 {
        BUDGET_SECONDS - ((self.service.clocks.monotonic)() - self.started)
    }

    async fn json(
        &mut self,
        url: &str,
        params: &[(&str, &str)],
    ) -> Res<Option<Map<String, Value>>> {
        Ok(match self.get(url, params, false, None).await? {
            Some(Got::Json(map)) => Some(map),
            _ => None,
        })
    }

    async fn image(
        &mut self,
        url: &str,
        release_id: Option<&str>,
    ) -> Res<Option<(Vec<u8>, String)>> {
        Ok(match self.get(url, &[], true, release_id).await? {
            Some(Got::Image(data, mime)) => Some((data, mime)),
            _ => None,
        })
    }

    async fn get(
        &mut self,
        first: &str,
        params: &[(&str, &str)],
        image: bool,
        release_id: Option<&str>,
    ) -> Res<Option<Got>> {
        let origin = validate_url(first, false)?;
        let allowed: &[&str] = match origin.host.as_str() {
            "musicbrainz.org" => &["query", "fmt", "limit", "inc"],
            LASTFM_API_HOST => &[
                "method",
                "api_key",
                "artist",
                "album",
                "track",
                "autocorrect",
                "format",
            ],
            _ => &[],
        };
        if params.iter().any(|(k, _)| !allowed.contains(k)) || repr_len(params) > 1600 {
            return fail("unsafe_url");
        }
        // The Cover Art Archive chain only proves a valid cover exists: first bytes only.
        let probe = image && release_id.is_some() && origin.host == "coverartarchive.org";
        let mut url = first.to_owned();
        for hop in 0..4 {
            self.requests += 1;
            if self.requests > MAX_REQUESTS || self.remaining() <= 0.0 {
                return fail("fetch_budget");
            }
            let parts = match validate_url(&url, hop > 0) {
                Ok(parts) => parts,
                Err(refused) => {
                    if hop > 0 {
                        self.rejected_host = Some(host_label(&url));
                    }
                    return Err(refused);
                }
            };
            if hop > 0 {
                let id = release_id.filter(|_| origin.host == "coverartarchive.org");
                let same = redirect_release(&parts.host, &parts.path)
                    .is_some_and(|found| Some(found) == id);
                if !same {
                    self.rejected_host = Some(host_label(&url));
                    return fail("unsafe_url");
                }
            }
            if self.blocked(&parts.host) {
                return fail("rate_limited");
            }
            if matches!(
                parts.host.as_str(),
                "musicbrainz.org"
                    | "coverartarchive.org"
                    | "archive.org"
                    | "s3.us.archive.org"
                    | LASTFM_API_HOST
            ) && self.service.pace().await.is_err()
            {
                return fail("rate_limited");
            }
            let remaining = self.remaining();
            if remaining <= 0.0 {
                return fail("fetch_budget");
            }
            let mut target = url::Url::parse(&url).map_err(|_| MediaError("unsafe_url"))?;
            if hop == 0 && !params.is_empty() {
                target.query_pairs_mut().extend_pairs(params);
            }
            let mut headers = Headers::new();
            headers.insert("User-Agent", &self.user_agent);
            headers.insert("Accept-Encoding", "identity");
            headers.insert(
                "Accept",
                if image {
                    "image/jpeg, image/png, image/webp, image/gif"
                } else {
                    "application/json"
                },
            );
            if probe {
                headers.insert("Range", &format!("bytes=0-{}", PROBE_BYTES - 1));
            }
            if parts.host == "api.themoviedb.org" {
                if let Some(token) = &self.token {
                    headers.insert("Authorization", &format!("Bearer {token}"));
                }
            }
            let request = Request {
                method: Method::Get,
                url: target,
                headers,
                json: None,
            };
            let slice = Duration::from_secs_f64(remaining.min(5.0));
            let sent = tokio::time::timeout(slice, self.service.transport.send(request)).await;
            let Ok(Ok(mut response)) = sent else {
                return fail("upstream_error");
            };
            let outcome = self
                .handle(&mut response, image, probe, &origin.host, &parts.host, &url)
                .await;
            response.body.close().await;
            match outcome? {
                Step::Redirect(next) => {
                    if hop == 3 {
                        self.rejected_host = Some(host_label(&next));
                        return fail("unsafe_url");
                    }
                    url = next
                }
                Step::Done(done) => return Ok(done),
            }
        }
        fail("fetch_budget")
    }

    async fn handle(
        &mut self,
        response: &mut crate::http::Response,
        image: bool,
        probe: bool,
        origin: &str,
        host: &str,
        url: &str,
    ) -> Res<Step> {
        let status = response.status;
        if status == 429 || status == 503 {
            let retry = response
                .headers
                .get("retry-after")
                .unwrap_or_else(|| "60".into());
            let delay = if !retry.is_empty() && retry.len() < 8 && all_digits(&retry) {
                retry
                    .parse::<f64>()
                    .unwrap_or(MIN_WAIT)
                    .clamp(MIN_WAIT, MAX_WAIT)
            } else {
                MIN_WAIT
            };
            self.limit(host, if status == 429 { "429" } else { "503" }, delay);
            return fail("rate_limited");
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            // Only the Cover Art Archive chain redirects, and its last stop (a data node) never.
            if !image || origin != "coverartarchive.org" || data_node_host(&host_label(url)) {
                return fail("unsafe_url");
            }
            let location = response.headers.get("location").unwrap_or_default();
            return Ok(Step::Redirect(join(url, &location)));
        }
        if status == 404 {
            return Ok(Step::Done(None));
        }
        if probe && status == 206 {
            // Range honored (or the 200 below): either way only the leading bytes are read.
        } else if status != 200 {
            return fail("upstream_error");
        }
        if probe {
            return self.probe_body(response).await;
        }
        if response
            .headers
            .get("content-encoding")
            .is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"))
        {
            return fail("response_limit");
        }
        let limit = if image { DOWNLOAD_BYTES } else { JSON_BYTES };
        if let Some(size) = response.headers.get("content-length") {
            if !all_digits(&size) || size.parse::<usize>().map_or(true, |n| n > limit) {
                return fail("response_limit");
            }
        }
        let remaining = self.remaining();
        if remaining <= 0.0 {
            return fail("response_limit");
        }
        let read = tokio::time::timeout(
            Duration::from_secs_f64(remaining),
            read_bounded(response, limit),
        )
        .await;
        let data = match read {
            Ok(Ok(data)) => data,
            Ok(Err(crate::http::ReadError::Transport)) => return fail("upstream_error"),
            _ => return fail("response_limit"),
        };
        let mime = response
            .headers
            .get("content-type")
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if image {
            return Ok(Step::Done(Some(Got::Image(data, mime))));
        }
        if mime != "application/json" {
            return fail("invalid_response");
        }
        match serde_json::from_slice::<Value>(&data) {
            Ok(Value::Object(map)) => Ok(Step::Done(Some(Got::Json(map)))),
            Ok(_) => fail("invalid_response"),
            Err(_) => fail("upstream_error"),
        }
    }
}

impl Network<'_> {
    /// Read at most [`PROBE_BYTES`] of a cover body and drop the rest (the caller closes the
    /// connection); a server that ignores `Range` and answers 200 costs no more than this.
    async fn probe_body(&mut self, response: &mut crate::http::Response) -> Res<Step> {
        if response
            .headers
            .get("content-encoding")
            .is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"))
        {
            return fail("response_limit");
        }
        let remaining = self.remaining();
        if remaining <= 0.0 {
            return fail("response_limit");
        }
        let read = async {
            let mut head = Vec::new();
            while head.len() < PROBE_BYTES {
                match response.body.next_chunk().await {
                    Ok(Some(chunk)) => head.extend_from_slice(&chunk),
                    Ok(None) => break,
                    Err(_) => return Err(MediaError("upstream_error")),
                }
            }
            head.truncate(PROBE_BYTES);
            Ok(head)
        };
        let head = match tokio::time::timeout(Duration::from_secs_f64(remaining), read).await {
            Ok(head) => head?,
            Err(_) => return fail("response_limit"),
        };
        let mime = response
            .headers
            .get("content-type")
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        Ok(Step::Done(Some(Got::Image(head, mime))))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- providers ---------------------------------------------------------------------------------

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

fn duration(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_i64) {
        Some(minutes) if minutes > 0 && minutes <= 14400 => json!(minutes * 60),
        _ => Value::Null,
    }
}

type Outcome = (Value, Option<Sanitized>);

async fn tmdb(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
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
    let path = poster.as_str().filter(|p| {
        p.strip_prefix('/')
            .and_then(|f| f.rsplit_once('.'))
            .is_some_and(|(stem, ext)| alnum(stem) && matches!(ext, "jpg" | "png"))
    });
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
async fn lookup_track_length(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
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
async fn music(net: &mut Network<'_>, target: &Target) -> Res<Outcome> {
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
    if !probe_magic_ok(&mime, &raw) {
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

/// Declared type and leading bytes must agree (same rules as the image proxy's sniffing).
fn probe_magic_ok(mime: &str, head: &[u8]) -> bool {
    match mime {
        "image/jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "image/png" => head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "image/gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "image/webp" => head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP",
        _ => false,
    }
}

// ---- service -----------------------------------------------------------------------------------

/// Why an owner job failed at the HTTP layer (`429` vs `409`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobError {
    RateLimited,
    Other(&'static str),
}

pub struct MediaService {
    transport: Arc<dyn Transport>,
    sanitizer: Arc<dyn ImageSanitizer>,
    clocks: Clocks,
    pace: Mutex<Pace>,
    /// K52: artist MBID -> genres already asked of MusicBrainz (bounded, in memory only).
    artist_genres: Mutex<std::collections::HashMap<String, Vec<Value>>>,
    /// Where the one-line rate-limit notice goes (stderr by default; a seam for tests).
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

struct Config {
    tmdb: bool,
    music: bool,
    agent: String,
}

fn config(db: &Database) -> Res<Config> {
    let stored = db
        .read(|c| c.setting_json("media.config"))
        .map_err(|_| MediaError("internal"))?;
    let flag = |key: &str| {
        stored
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_bool)
            == Some(true)
    };
    Ok(Config {
        tmdb: flag("tmdb_enabled"),
        music: flag("music_enabled"),
        agent: stored
            .as_ref()
            .and_then(|v| v.get("user_agent"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

impl MediaService {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self::with(transport, Arc::new(NoCodec), Clocks::real())
    }

    pub fn with(
        transport: Arc<dyn Transport>,
        sanitizer: Arc<dyn ImageSanitizer>,
        clocks: Clocks,
    ) -> Self {
        Self {
            transport,
            sanitizer,
            clocks,
            pace: Mutex::new(Pace::default()),
            artist_genres: Mutex::default(),
            log: Arc::new(|line| eprintln!("{line}")),
        }
    }

    /// Replace the rate-limit notice sink (default: stderr).
    pub fn with_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.log = log;
        self
    }

    /// The reference `_pace`: MusicBrainz-style 1 request/second (the counter is shared by every paced
    /// host); refuse rather than wait over 2 s. Back-off windows are checked per host family
    /// by the caller (`Network::blocked`).
    async fn pace(&self) -> Res<()> {
        let delay = {
            let pace = lock(&self.pace);
            pace.next_music - (self.clocks.monotonic)()
        };
        if delay > 2.0 {
            return fail("rate_limited");
        }
        if delay > 0.0 {
            (self.clocks.sleep)(delay).await;
        }
        lock(&self.pace).next_music = (self.clocks.monotonic)() + 1.0;
        Ok(())
    }

    /// The open window of a family, with the seconds left.
    fn open_window(&self, family: &'static str) -> Option<Seen> {
        let now = (self.clocks.monotonic)();
        let pace = lock(&self.pace);
        let window = pace.windows.get(family).filter(|w| w.until > now)?;
        Some(Seen {
            host: window.host.clone(),
            status: window.status,
            remaining: window.until - now,
        })
    }

    /// Open or extend the family window of `host`. One stderr line per newly opened window
    /// (never content, only host, status and wait).
    fn open(&self, host: &str, status: &'static str, wait: f64) -> Seen {
        let host = host_label(host);
        let now = (self.clocks.monotonic)();
        let fresh = {
            let mut pace = lock(&self.pace);
            let slot = pace.windows.entry(family(&host)).or_insert(Limit {
                host: host.clone(),
                status,
                until: 0.0,
            });
            let fresh = slot.until <= now;
            if fresh || now + wait > slot.until {
                *slot = Limit {
                    host: host.clone(),
                    status,
                    until: now + wait,
                };
            }
            (fresh, slot.clone())
        };
        if fresh.0 {
            (self.log)(&format!(
                "kapi: medya: hız sınırı: {host} ({status}), {} sn bekleme",
                wait.round() as u64
            ));
        }
        Seen {
            host: fresh.1.host,
            status: fresh.1.status,
            remaining: fresh.1.until - now,
        }
    }

    /// Open the shared-backoff-aware client from already-read inputs (no database access).
    fn network_with(
        &self,
        agent: String,
        token: Option<String>,
        lastfm_key: Option<String>,
    ) -> Res<Network<'_>> {
        let now = (self.clocks.monotonic)();
        Ok(Network {
            service: self,
            user_agent: if agent.is_empty() {
                DEFAULT_AGENT.into()
            } else {
                agent
            },
            token,
            lastfm_key,
            started: now,
            requests: 0,
            rejected_host: None,
            limited: None,
        })
    }

    /// The agent and token as stored (read under the caller's lock).
    fn credentials(db: &Database) -> Res<(String, Option<String>)> {
        let agent = config(db)?.agent;
        let token = db
            .read(|c| c.secret(SECRET_NAME))
            .map_err(|_| MediaError("internal"))?
            .map(|secret| (*secret).clone());
        Ok((agent, token))
    }

    fn rate_error(e: MediaError) -> JobError {
        match e.0 {
            "rate_limited" => JobError::RateLimited,
            other => JobError::Other(other),
        }
    }

    /// Phase 1 of `POST /v1/media/tmdb/test` (under the caller's lock): read the inputs.
    /// `Err(RateLimited)` only when the shared backoff window is open.
    pub fn plan_test(&self, db: &Database) -> Result<TestTask, JobError> {
        let (agent, token) = Self::credentials(db).map_err(Self::rate_error)?;
        if self.open_window("tmdb").is_some() {
            return Err(JobError::RateLimited);
        }
        Ok(TestTask { agent, token })
    }

    /// Phase 2 (no database, no caller lock): the single network round trip.
    pub async fn fetch_test(&self, task: TestTask) -> Result<Value, JobError> {
        if self.open_window("tmdb").is_some() {
            return Err(JobError::RateLimited);
        }
        let mut network = self
            .network_with(task.agent, task.token, None)
            .map_err(Self::rate_error)?;
        let url = "https://api.themoviedb.org/3/authentication";
        Ok(match network.json(url, &[]).await {
            Ok(result) => {
                json!({"ok": result.is_some_and(|r| r.get("success") == Some(&Value::Bool(true)))})
            }
            Err(MediaError(reason)) => json!({"ok": false, "reason": reason}),
        })
    }

    /// `POST /v1/media/tmdb/test`: `{"ok": bool, "reason"?: code}`. `Err` only when the
    /// shared backoff window is open (the caller answers `429`).
    pub async fn test_tmdb(&self, db: &Database) -> Result<Value, JobError> {
        let task = self.plan_test(db)?;
        self.fetch_test(task).await
    }

    /// Phase 1 of `POST /v1/media/events/{id}/enrich` (under the caller's lock): a live cache
    /// hit answers at once, otherwise the provider must be enabled and the inputs are read.
    pub fn plan_enrich(
        &self,
        db: &Database,
        key: &str,
        target: &Value,
    ) -> Result<EnrichPlan, JobError> {
        let target = Target::parse(target).ok_or(JobError::Other("unsupported_content"))?;
        let internal = |_| JobError::Other("internal");
        // The cover fallback only: the Last.fm key is read for music targets and goes nowhere
        // but `ws.audioscrobbler.com`.
        let lastfm_key = if target.provider == "musicbrainz" {
            db.read(|c| c.secret(LASTFM_SECRET_NAME))
                .map_err(internal)?
                .map(|secret| (*secret).clone())
        } else {
            None
        };
        if target.kind == "track_length" {
            // K33: answered from the track length cache, never from the media cache.
            if let Some(entry) = track_length::get(db, key).map_err(internal)? {
                let now = (self.clocks.unix)();
                if entry.is_live(now) {
                    return Ok(EnrichPlan::Ready(match entry.length_s {
                        Some(s) => {
                            json!({"status": "ready", "kind": "track_length", "length_s": s})
                        }
                        None => json!({"status": "not_found", "kind": "track_length"}),
                    }));
                }
            }
        } else if let Some(entry) = cache::cached(db, key).map_err(internal)? {
            let now = (self.clocks.unix)();
            if entry.is_live(now, lastfm_key.is_some()) {
                let mut metadata = entry.metadata;
                // A held failure is shown again without any request: say so and when it may
                // be retried (the stored `retry_in` was the value at storing time).
                if metadata.get("status").and_then(Value::as_str) == Some("unavailable") {
                    metadata["cached"] = json!(true);
                    if entry.retry_at > now {
                        metadata["retry_in"] = json!((entry.retry_at - now).ceil() as u64);
                    }
                }
                return Ok(EnrichPlan::Ready(metadata));
            }
        }
        let settings = config(db).map_err(|e| JobError::Other(e.0))?;
        let enabled = if target.provider == "tmdb" {
            settings.tmdb
        } else {
            settings.music
        };
        if !enabled {
            return Err(JobError::Other("disabled"));
        }
        let (agent, token) = Self::credentials(db).map_err(|e| JobError::Other(e.0))?;
        Ok(EnrichPlan::Fetch(Box::new(EnrichTask {
            key: key.to_owned(),
            target,
            agent,
            token,
            lastfm_key,
        })))
    }

    /// Phase 2 (no database, no caller lock). A failed fetch becomes an `unavailable`
    /// record retried after 15 minutes.
    pub async fn fetch_enrich(&self, task: EnrichTask) -> Fetched {
        let target = task.target;
        let mut rejected = None;
        let mut limited = None;
        let fetched = match self.network_with(task.agent, task.token, task.lastfm_key) {
            Ok(mut network) => {
                let done = if target.provider == "tmdb" {
                    tmdb(&mut network, &target).await
                } else if target.kind == "track_length" {
                    lookup_track_length(&mut network, &target).await
                } else {
                    music(&mut network, &target).await
                };
                rejected = network.rejected_host.take();
                limited = network.limited.take();
                done
            }
            Err(e) => Err(e),
        };
        let (metadata, image, retry_at) = match fetched {
            Ok((metadata, image)) => {
                let missing = metadata.get("status").and_then(Value::as_str) == Some("not_found");
                let retry = if missing {
                    (self.clocks.unix)() + NOT_FOUND_RETRY_SECONDS
                } else {
                    0.0
                };
                (metadata, image, retry)
            }
            Err(MediaError(reason)) => {
                let mut metadata =
                    json!({"status": "unavailable", "provider": target.provider, "reason": reason});
                if let (Some(host), "unsafe_url") = (rejected, reason) {
                    metadata["rejected_host"] = json!(host);
                }
                let mut hold = 900.0;
                if let (Some(seen), "rate_limited") = (limited, reason) {
                    let wait = seen.remaining.ceil().max(0.0);
                    metadata["limited_host"] = json!(seen.host);
                    metadata["limited_status"] = json!(seen.status);
                    metadata["retry_in"] = json!(wait as u64);
                    // Do not ask again while the provider's own window is still open.
                    hold = f64::max(hold, wait);
                }
                (metadata, None, (self.clocks.unix)() + hold)
            }
        };
        Fetched {
            key: task.key,
            length: target.kind == "track_length",
            metadata,
            image,
            retry_at,
        }
    }

    /// Phase 3 (under the caller's lock, after it re-verified the exact event): store it for
    /// an event at `event_at` (the cache keeps the newest events' titles).
    pub fn commit_enrich(
        &self,
        db: &Database,
        fetched: Fetched,
        event_at: Utc,
    ) -> Result<Value, JobError> {
        if fetched.length {
            let length = fetched
                .metadata
                .get("length_s")
                .and_then(Value::as_i64)
                .filter(|_| {
                    fetched.metadata.get("status").and_then(Value::as_str) == Some("ready")
                });
            let source = match fetched
                .metadata
                .get("length_source")
                .and_then(Value::as_str)
            {
                Some("lastfm") => "lastfm",
                Some("musicbrainz") => "musicbrainz",
                _ => "none",
            };
            track_length::put(
                db,
                &fetched.key,
                length,
                source,
                fetched.retry_at,
                (self.clocks.unix)(),
            )
            .map_err(|_| JobError::Other("internal"))?;
            return Ok(fetched.metadata);
        }
        let stored = fetched
            .image
            .as_ref()
            .map(|(b, w, h)| (b.as_slice(), *w, *h));
        cache::put(
            db,
            &fetched.key,
            &fetched.metadata,
            stored,
            fetched.retry_at,
            event_at,
        )
        .map_err(|e| match e {
            kapi_store::Error::Value(_) => JobError::Other("cache"),
            _ => JobError::Other("internal"),
        })?;
        Ok(fetched.metadata)
    }

    /// `POST /v1/media/events/{id}/enrich` in one go (no lock hand-off): the cached or
    /// freshly fetched metadata.
    pub async fn enrich(
        &self,
        db: &Database,
        key: &str,
        target: &Value,
    ) -> Result<Value, JobError> {
        match self.plan_enrich(db, key, target)? {
            EnrichPlan::Ready(value) => Ok(value),
            EnrichPlan::Fetch(task) => {
                let fetched = self.fetch_enrich(*task).await;
                self.commit_enrich(db, fetched, ANY_TIME)
            }
        }
    }
}

/// Inputs of the tmdb connection test, read under the caller's lock.
pub struct TestTask {
    agent: String,
    token: Option<String>,
}

/// Inputs of one enrichment fetch, read under the caller's lock.
pub struct EnrichTask {
    key: String,
    target: Target,
    agent: String,
    token: Option<String>,
    lastfm_key: Option<String>,
}

pub enum EnrichPlan {
    Ready(Value),
    Fetch(Box<EnrichTask>),
}

/// A finished fetch waiting for the caller to re-verify and commit it.
pub struct Fetched {
    key: String,
    /// A track length answer (K33): stored in `track_lengths`, not in the media cache.
    length: bool,
    metadata: Value,
    image: Option<Sanitized>,
    retry_at: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Body, Response, TransportError};

    struct NoopTransport;
    impl Transport for NoopTransport {
        fn send(&self, _: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            Box::pin(async { Err(TransportError("unused")) })
        }
    }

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

    #[tokio::test]
    async fn handle_accepts_case_insensitive_trimmed_identity_encoding() {
        let service = MediaService::new(Arc::new(NoopTransport));
        let mut net = service
            .network_with("kapi/test".into(), None, None)
            .unwrap();
        for encoding in ["identity", "Identity", " identity "] {
            let mut response = Response {
                status: 200,
                headers: Headers::from_pairs([
                    ("content-encoding", encoding),
                    ("content-type", "application/json"),
                ]),
                body: Box::new(MemBody(Some(br#"{"ok":true}"#.to_vec()))),
            };
            let step = net
                .handle(
                    &mut response,
                    false,
                    false,
                    "api.themoviedb.org",
                    "api.themoviedb.org",
                    "https://api.themoviedb.org/3/authentication",
                )
                .await;
            assert!(
                matches!(step, Ok(Step::Done(Some(Got::Json(ref map)))) if map.get("ok") == Some(&Value::Bool(true))),
                "{encoding:?}"
            );
        }
        let mut encoded = Response {
            status: 200,
            headers: Headers::from_pairs([
                ("content-encoding", "gzip"),
                ("content-type", "application/json"),
            ]),
            body: Box::new(MemBody(Some(br#"{"ok":true}"#.to_vec()))),
        };
        let step = net
            .handle(
                &mut encoded,
                false,
                false,
                "api.themoviedb.org",
                "api.themoviedb.org",
                "https://api.themoviedb.org/3/authentication",
            )
            .await;
        assert!(matches!(step, Err(MediaError("response_limit"))));
    }
}
