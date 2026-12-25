//! URL, DNS and image format checks for upstream media requests.
use crate::http::{BoxFuture, Request, Transport, IO_TIMEOUT};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

/// Last.fm's grey "no image" star: the same hash for every album Last.fm has no art for.
pub const LASTFM_PLACEHOLDER: &str = "2a96cbd8b46e442fc41c2b86b821562f";
pub(crate) const LASTFM_API_HOST: &str = "ws.audioscrobbler.com";
/// Hosts Last.fm names in `album.getInfo` image URLs (the current CDN and the legacy one).
pub(crate) const LASTFM_CDN_HOSTS: [&str; 2] =
    ["lastfm.freetls.fastly.net", "lastfm-img2.akamaized.net"];

pub(crate) const STEAM_HOST: &str = "cdn.cloudflare.steamstatic.com";
pub(crate) const IGDB_IMAGE_HOST: &str = "images.igdb.com";
/// Last.fm's image CDN and the one size directory the proxy builds (`/i/u/300x300/<file>`).
pub(crate) const LASTFM_HOST: &str = LASTFM_CDN_HOSTS[0];
pub(crate) const LASTFM_SIZE: &str = "300x300";

// ---- URL allowlist -----------------------------------------------------------------------------

pub(crate) fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
fn positive(s: &str) -> bool {
    all_digits(s) && !s.starts_with('0')
}
pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}
pub(crate) fn tmdb_poster_file_ok(file: &str) -> bool {
    file.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && stem.bytes().all(|b| b.is_ascii_alphanumeric())
            && matches!(ext, "jpg" | "png")
    })
}
pub(crate) fn igdb_image_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}
pub(crate) fn igdb_cover_file_ok(file: &str) -> bool {
    file.rsplit_once('.')
        .is_some_and(|(stem, ext)| igdb_image_id_ok(stem) && matches!(ext, "jpg" | "png" | "webp"))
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
pub(crate) fn host_label(url: &str) -> String {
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
        ("image.tmdb.org", ["t", "p", "w500", file]) => tmdb_poster_file_ok(file),
        ("images.igdb.com", ["igdb", "image", "upload", "t_cover_big", file]) => {
            igdb_cover_file_ok(file)
        }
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

const HOSTS: [&str; 8] = [
    "api.themoviedb.org",
    LASTFM_API_HOST,
    "image.tmdb.org",
    IGDB_IMAGE_HOST,
    "musicbrainz.org",
    "coverartarchive.org",
    "archive.org",
    "s3.us.archive.org",
];

pub(crate) struct Parts {
    pub(crate) host: String,
    pub(crate) path: String,
}

/// The reference `validate_url`: exact https host, exact path pattern, no userinfo/port/query/fragment.
pub(crate) fn validate_url(url: &str, redirected: bool) -> Option<Parts> {
    if url.chars().count() > 2048 || url.chars().any(|c| (c as u32) < 33 || c as u32 == 127) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (before_fragment, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (before_query, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    if !fragment.is_empty() || !query.is_empty() {
        return None;
    }
    let (host, path) = match before_query.find('/') {
        Some(at) => (&before_query[..at], &before_query[at..]),
        None => (before_query, ""),
    };
    let node = redirected && data_node_host(host);
    if !(HOSTS.contains(&host) || node) || !path_allowed(host, path) {
        return None;
    }
    if redirected
        && !node
        && !matches!(
            host,
            "coverartarchive.org" | "archive.org" | "s3.us.archive.org"
        )
    {
        return None;
    }
    Some(Parts {
        host: host.to_owned(),
        path: path.to_owned(),
    })
}

/// Whether `url` passes the exact host/path allowlist (`redirected`: the stricter redirect rule).
pub fn url_allowed(url: &str, redirected: bool) -> bool {
    validate_url(url, redirected).is_some()
}

/// Exact POST-only allowlist (Twitch OAuth token exchange + IGDB Apicalypse query): https only,
/// exact host and path, no userinfo/port/query/fragment, never redirected.
pub(crate) fn validate_post_url(url: &str) -> Option<Parts> {
    if url.chars().count() > 2048 || url.chars().any(|c| (c as u32) < 33 || c as u32 == 127) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    if rest.contains(['?', '#', '@', '\\']) {
        return None;
    }
    let (host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    let ok = matches!(
        (host, path),
        ("id.twitch.tv", "/oauth2/token") | ("api.igdb.com", "/v4/games")
    );
    ok.then(|| Parts {
        host: host.to_owned(),
        path: path.to_owned(),
    })
}

/// Whether `url` passes the POST-only allowlist (Twitch OAuth / IGDB).
pub fn post_url_allowed(url: &str) -> bool {
    validate_post_url(url).is_some()
}

/// Exact host/path allowlist for image fetches (image hosts only: the API hosts of the
/// enrichment module are *not* reachable through the proxy).
pub(crate) fn image_url_allowed(url: &str, redirected: bool) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host == STEAM_HOST {
        let parts: Vec<&str> = rest[host.len()..].split('/').collect();
        return !redirected
            && url.chars().count() <= 2048
            && !url.contains(['?', '#', '@'])
            && matches!(parts.as_slice(), ["", "steam", "apps", id, "header.jpg"] if positive(id));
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
        "image.tmdb.org"
            | "images.igdb.com"
            | "coverartarchive.org"
            | "archive.org"
            | "s3.us.archive.org"
    ) || (redirected && data_node_host(host));
    known && url_allowed(url, redirected)
}

/// A redirect target must be this very release's cover (same uuid in directory and file name)
/// on `archive.org`, `s3.us.archive.org` or an Internet Archive data node.
pub(crate) fn redirect_matches_release(url: &str, release: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    redirect_release(host, &rest[host.len()..]) == Some(release)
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

/// Canonical content type from the declared one and the leading bytes (both must agree).
pub(crate) fn sniff_image_magic(declared: &str, data: &[u8]) -> Option<&'static str> {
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
