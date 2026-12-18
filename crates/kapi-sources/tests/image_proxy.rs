//! 7.0.3 image proxy: allowlist, bounded and verified responses, redirects, RAM LRU and the
//! fetch gate. Fully synthetic: a scripted transport answers by URL; no socket, no real CDN.
use kapi_sources::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
use kapi_sources::image_proxy::{ImageError, ImageProxy, ImageRef, Limits, MAX_IMAGE_BYTES};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

const REL: &str = "11111111-2222-3333-4444-555555555555";
const OTHER: &str = "99999999-2222-3333-4444-555555555555";
const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 9];

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}
fn image(mime: &str, body: &[u8]) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type", mime.into())],
        body: body.to_vec(),
    }
}
fn redirect(status: u16, to: &str) -> Reply {
    Reply {
        status,
        headers: vec![("location", to.into())],
        body: Vec::new(),
    }
}
fn status(status: u16) -> Reply {
    Reply {
        status,
        headers: vec![],
        body: Vec::new(),
    }
}

struct One(Option<Vec<u8>>);
impl Body for One {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move { Ok(self.0.take()) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Default)]
struct Net {
    routes: Mutex<HashMap<String, VecDeque<Reply>>>,
    seen: Mutex<Vec<(String, Headers)>>,
    /// When set, every request waits here before answering (slow upstream).
    hold: Mutex<Option<Arc<Notify>>>,
    entered: Notify,
}
impl Net {
    fn on(&self, url: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .entry(url.to_owned())
            .or_default()
            .push_back(reply);
    }
    fn urls(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }
}
impl Transport for Net {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let url = request.url.as_str().to_owned();
            self.seen
                .lock()
                .unwrap()
                .push((url.clone(), request.headers.clone()));
            let hold = self.hold.lock().unwrap().clone();
            if let Some(hold) = hold {
                self.entered.notify_one();
                hold.notified().await;
            }
            let reply = {
                let mut routes = self.routes.lock().unwrap();
                let queue = routes
                    .get_mut(&url)
                    .unwrap_or_else(|| panic!("unrouted {url}"));
                if queue.len() > 1 {
                    queue.pop_front().unwrap()
                } else {
                    queue.front().unwrap().clone()
                }
            };
            Ok(Response {
                status: reply.status,
                headers: Headers::from_pairs(reply.headers.iter().map(|(k, v)| (*k, v.as_str()))),
                body: Box::new(One(Some(reply.body))),
            })
        })
    }
}

fn rig(limits: Limits) -> (Arc<Net>, ImageProxy) {
    let net = Arc::new(Net::default());
    (net.clone(), ImageProxy::new(net, limits))
}

const TMDB: &str = "https://image.tmdb.org/t/p/w500/abc123.jpg";
fn tmdb() -> ImageRef {
    ImageRef::Tmdb("/abc123.jpg".into())
}
fn cover_url() -> String {
    format!("https://coverartarchive.org/release/{REL}/front")
}
fn archive_url(release: &str) -> String {
    format!("https://archive.org/download/mbid-{release}/mbid-{release}-123.jpg")
}

#[tokio::test]
async fn allowed_image_is_fetched_with_a_fixed_url_and_no_credentials() {
    let (net, proxy) = rig(Limits::default());
    net.on(TMDB, image("image/jpeg; charset=binary", JPEG));
    let got = proxy.get(&tmdb()).await.unwrap();
    assert_eq!(got.content_type, "image/jpeg");
    assert_eq!(got.bytes.as_slice(), JPEG);
    assert_eq!(net.urls(), [TMDB]);
    let seen = net.seen.lock().unwrap();
    let headers = &seen[0].1;
    for secret in ["authorization", "cookie", "referer"] {
        assert!(headers.get(secret).is_none(), "{secret}");
    }
    assert_eq!(headers.get("accept-encoding").as_deref(), Some("identity"));
}

#[tokio::test]
async fn steam_and_cover_art_urls_are_built_by_the_proxy() {
    let (net, proxy) = rig(Limits::default());
    net.on(
        "https://cdn.cloudflare.steamstatic.com/steam/apps/620/header.jpg",
        image("image/jpeg", JPEG),
    );
    net.on(&cover_url(), image("image/png", PNG));
    assert_eq!(
        proxy.get(&ImageRef::Steam(620)).await.unwrap().content_type,
        "image/jpeg"
    );
    assert_eq!(
        proxy
            .get(&ImageRef::CoverArt(REL.into()))
            .await
            .unwrap()
            .content_type,
        "image/png"
    );
}

const HASH: &str = "0123456789abcdef0123456789abcdef";
const PLACEHOLDER: &str = "2a96cbd8b46e442fc41c2b86b821562f";

#[tokio::test]
async fn lastfm_covers_are_built_by_the_proxy_from_a_validated_file_name() {
    let (net, proxy) = rig(Limits::default());
    let url = format!("https://lastfm.freetls.fastly.net/i/u/300x300/{HASH}.png");
    net.on(&url, image("image/png", PNG));
    let got = proxy
        .get(&ImageRef::LastFm(format!("{HASH}.png")))
        .await
        .unwrap();
    assert_eq!(got.content_type, "image/png");
    assert_eq!(net.urls(), [url.as_str()]);
    let seen = net.seen.lock().unwrap();
    for secret in ["authorization", "cookie", "referer"] {
        assert!(seen[0].1.get(secret).is_none(), "{secret}");
    }
}

#[tokio::test]
async fn lastfm_references_outside_the_allowlist_never_send_anything() {
    let (net, proxy) = rig(Limits::default());
    for bad in [
        format!("{PLACEHOLDER}.png"),
        format!("{PLACEHOLDER}.jpg"),
        format!("{HASH}.svg"),
        HASH.to_string(),
        format!("{HASH}.png?x=1"),
        format!("{HASH}.png#f"),
        format!("../{HASH}.png"),
        format!("a/{HASH}.png"),
        format!("{}.png", HASH.to_uppercase()),
        format!("{}.png", &HASH[1..]),
        format!("@evil.example/{HASH}.png"),
        format!("https://evil.example/{HASH}.png"),
        String::new(),
    ] {
        assert_eq!(
            proxy.get(&ImageRef::LastFm(bad.clone())).await.unwrap_err(),
            ImageError::Invalid,
            "{bad}"
        );
    }
    assert!(net.urls().is_empty());
}

#[tokio::test]
async fn a_lastfm_redirect_is_refused_and_a_missing_cover_is_not_found() {
    let (net, proxy) = rig(Limits::default());
    let file = format!("{HASH}.png");
    let url = format!("https://lastfm.freetls.fastly.net/i/u/300x300/{file}");
    net.on(&url, redirect(302, "https://evil.example/x.png"));
    assert_eq!(
        proxy.get(&ImageRef::LastFm(file)).await.unwrap_err(),
        ImageError::Upstream
    );
    assert_eq!(
        net.urls().len(),
        1,
        "the redirect target was never contacted"
    );
    let other = format!("{}0.jpg", &HASH[..31]);
    net.on(
        &format!("https://lastfm.freetls.fastly.net/i/u/300x300/{other}"),
        status(404),
    );
    assert_eq!(
        proxy.get(&ImageRef::LastFm(other)).await.unwrap_err(),
        ImageError::NotFound
    );
    // HTML or SVG pretending to be a cover never passes
    let third = format!("{}1.png", &HASH[..31]);
    net.on(
        &format!("https://lastfm.freetls.fastly.net/i/u/300x300/{third}"),
        image("image/svg+xml", b"<svg/>"),
    );
    assert_eq!(
        proxy.get(&ImageRef::LastFm(third)).await.unwrap_err(),
        ImageError::NotFound
    );
}

#[tokio::test]
async fn references_that_do_not_map_to_the_allowlist_never_send_anything() {
    let (net, proxy) = rig(Limits::default());
    for bad in [
        ImageRef::Tmdb("/../etc.jpg".into()),
        ImageRef::Tmdb("/a/b.jpg".into()),
        ImageRef::Tmdb("/x.svg".into()),
        ImageRef::Tmdb("/x.jpg?evil=1".into()),
        ImageRef::Tmdb("/x.jpg#f".into()),
        ImageRef::Tmdb("@evil.example/x.jpg".into()),
        ImageRef::Tmdb("https://evil.example/x.jpg".into()),
        ImageRef::Tmdb(String::new()),
        ImageRef::CoverArt("not-a-uuid".into()),
        ImageRef::CoverArt(format!("{REL}/../..")),
        ImageRef::CoverArt("AAAAAAAA-2222-3333-4444-555555555555".into()),
        ImageRef::Steam(0),
    ] {
        assert_eq!(
            proxy.get(&bad).await.unwrap_err(),
            ImageError::Invalid,
            "{bad:?}"
        );
    }
    assert!(net.urls().is_empty());
}

#[tokio::test]
async fn oversize_bodies_are_refused_by_header_and_by_stream() {
    let (net, proxy) = rig(Limits::default());
    net.on(
        TMDB,
        Reply {
            status: 200,
            headers: vec![
                ("content-type", "image/jpeg".into()),
                ("content-length", (MAX_IMAGE_BYTES + 1).to_string()),
            ],
            body: vec![],
        },
    );
    assert_eq!(proxy.get(&tmdb()).await.unwrap_err(), ImageError::Upstream);
    let (net, proxy) = rig(Limits::default());
    let mut big = JPEG.to_vec();
    big.resize(MAX_IMAGE_BYTES + 1, 0);
    net.on(TMDB, image("image/jpeg", &big));
    assert_eq!(proxy.get(&tmdb()).await.unwrap_err(), ImageError::Upstream);
    assert_eq!(proxy.cached_bytes(), 0);
    // exactly at the limit is fine
    let (net, proxy) = rig(Limits::default());
    let mut exact = JPEG.to_vec();
    exact.resize(MAX_IMAGE_BYTES, 0);
    net.on(TMDB, image("image/jpeg", &exact));
    assert_eq!(
        proxy.get(&tmdb()).await.unwrap().bytes.len(),
        MAX_IMAGE_BYTES
    );
}

#[tokio::test]
async fn images_up_to_twenty_mib_are_served_and_big_ones_are_not_cached() {
    assert_eq!(MAX_IMAGE_BYTES, 20 * 1024 * 1024);
    let (net, proxy) = rig(Limits::default());
    let mut big = JPEG.to_vec();
    big.resize(MAX_IMAGE_BYTES, 0);
    net.on(&cover_url(), redirect(307, &archive_url(REL)));
    net.on(&archive_url(REL), image("image/jpeg", &big));
    let got = proxy.get(&ImageRef::CoverArt(REL.into())).await.unwrap();
    assert_eq!(got.bytes.len(), MAX_IMAGE_BYTES);
    // 20 MiB is below a quarter of the 256 MiB default cache: kept.
    assert_eq!(proxy.cached_bytes(), MAX_IMAGE_BYTES);
    // above a quarter of a small cache: served, not kept
    let (net, proxy) = rig(Limits {
        cache_bytes: 40 * 1024 * 1024,
        ..Limits::default()
    });
    net.on(&cover_url(), redirect(307, &archive_url(REL)));
    net.on(&archive_url(REL), image("image/jpeg", &big));
    assert!(proxy.get(&ImageRef::CoverArt(REL.into())).await.is_ok());
    assert_eq!(proxy.cached_bytes(), 0);
}

#[tokio::test]
async fn only_verified_raster_types_pass_and_svg_never_does() {
    for (mime, body) in [
        ("text/html", &b"<html>"[..]),
        (
            "image/svg+xml",
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        ),
        ("image/svg+xml", JPEG),
        ("application/octet-stream", JPEG),
        ("", JPEG),
        // declared type and magic bytes must agree
        ("image/jpeg", PNG),
        ("image/png", JPEG),
        ("image/gif", b"<svg/>"),
        ("image/webp", b"RIFF....AVI "),
    ] {
        let (net, proxy) = rig(Limits::default());
        net.on(TMDB, image(mime, body));
        assert_eq!(
            proxy.get(&tmdb()).await.unwrap_err(),
            ImageError::NotFound,
            "{mime}"
        );
        assert_eq!(proxy.cached_bytes(), 0);
    }
    for (mime, body) in [
        ("image/webp", &b"RIFF\x04\0\0\0WEBPVP8 "[..]),
        ("image/gif", b"GIF89a\x01"),
        ("IMAGE/JPEG", JPEG),
    ] {
        let (net, proxy) = rig(Limits::default());
        net.on(TMDB, image(mime, body));
        assert!(proxy.get(&tmdb()).await.is_ok(), "{mime}");
    }
}

#[tokio::test]
async fn upstream_statuses_map_and_are_not_cached() {
    let (net, proxy) = rig(Limits::default());
    net.on(TMDB, status(404));
    assert_eq!(proxy.get(&tmdb()).await.unwrap_err(), ImageError::NotFound);
    let (net2, proxy2) = rig(Limits::default());
    net2.on(TMDB, status(500));
    assert_eq!(proxy2.get(&tmdb()).await.unwrap_err(), ImageError::Upstream);
    let _ = net;
}

#[tokio::test]
async fn redirects_are_refused_except_cover_art_to_its_own_archive_file() {
    // TMDB and Steam never follow
    for status_code in [301, 302, 303, 307, 308] {
        let (net, proxy) = rig(Limits::default());
        net.on(TMDB, redirect(status_code, "https://evil.example/x.jpg"));
        assert_eq!(proxy.get(&tmdb()).await.unwrap_err(), ImageError::Upstream);
        assert_eq!(net.urls().len(), 1, "no second request");
    }
    let (net, proxy) = rig(Limits::default());
    net.on(
        TMDB,
        redirect(302, "https://archive.org/download/mbid-x/y.jpg"),
    );
    assert!(proxy.get(&tmdb()).await.is_err());
    assert_eq!(net.urls().len(), 1);

    // Cover Art Archive -> its own archive.org file: followed
    let (net, proxy) = rig(Limits::default());
    net.on(&cover_url(), redirect(307, &archive_url(REL)));
    net.on(&archive_url(REL), image("image/jpeg", JPEG));
    assert!(proxy.get(&ImageRef::CoverArt(REL.into())).await.is_ok());
    assert_eq!(net.urls(), [cover_url(), archive_url(REL)]);

    // everything else is refused after exactly one request
    for target in [
        "https://evil.example/x.jpg".to_owned(),
        "http://archive.org/download/mbid-x/y.jpg".to_owned(),
        archive_url(OTHER),                                 // another release's file
        "https://archive.org/download/mbid-11111111-2222-3333-4444-555555555555/mbid-11111111-2222-3333-4444-555555555555-1.jpg?x=1".to_owned(),
        "https://image.tmdb.org/t/p/w500/abc123.jpg".to_owned(), // allowed host, wrong origin rule
        "https://127.0.0.1/x.jpg".to_owned(),
        "https://archive.org@evil.example/download/a/b".to_owned(),
        "//evil.example/x.jpg".to_owned(),
    ] {
        let (net, proxy) = rig(Limits::default());
        net.on(&cover_url(), redirect(302, &target));
        assert_eq!(
            proxy.get(&ImageRef::CoverArt(REL.into())).await.unwrap_err(),
            ImageError::Upstream,
            "{target}"
        );
        assert_eq!(net.urls().len(), 1, "{target}");
    }

    // a redirect loop ends at the hop limit
    let (net, proxy) = rig(Limits::default());
    net.on(&cover_url(), redirect(302, &archive_url(REL)));
    net.on(&archive_url(REL), redirect(302, &archive_url(REL)));
    assert_eq!(
        proxy
            .get(&ImageRef::CoverArt(REL.into()))
            .await
            .unwrap_err(),
        ImageError::Upstream
    );
    assert!(net.urls().len() <= 4);
}

#[tokio::test]
async fn cache_hits_skip_the_network() {
    let (net, proxy) = rig(Limits::default());
    net.on(TMDB, image("image/jpeg", JPEG));
    for _ in 0..3 {
        assert_eq!(proxy.get(&tmdb()).await.unwrap().bytes.as_slice(), JPEG);
    }
    assert_eq!(net.urls().len(), 1);
    assert_eq!(proxy.cached_bytes(), JPEG.len());
}

#[tokio::test]
async fn cache_is_bounded_in_bytes_and_evicts_the_least_recently_used() {
    let body = |n: u8| {
        let mut b = JPEG.to_vec();
        b.resize(40, n);
        b
    };
    let url = |n: u32| format!("https://image.tmdb.org/t/p/w500/p{n}.jpg");
    let reference = |n: u32| ImageRef::Tmdb(format!("/p{n}.jpg"));
    let (net, proxy) = rig(Limits {
        cache_bytes: 160,
        ..Limits::default()
    });
    for n in 1..=5 {
        net.on(&url(n), image("image/jpeg", &body(n as u8)));
    }
    for n in 1..=4 {
        proxy.get(&reference(n)).await.unwrap();
    }
    proxy.get(&reference(1)).await.unwrap(); // 1 is now the most recent
    assert_eq!(net.urls().len(), 4);
    proxy.get(&reference(5)).await.unwrap(); // evicts 2
    assert!(proxy.cached_bytes() <= 160);
    proxy.get(&reference(1)).await.unwrap(); // still cached
    assert_eq!(net.urls().len(), 5);
    proxy.get(&reference(2)).await.unwrap(); // refetched
    assert_eq!(net.urls().len(), 6);
    assert!(proxy.cached_bytes() <= 160);
    // an image above a quarter of the cache is served but never kept
    let (net, proxy) = rig(Limits {
        cache_bytes: 159,
        ..Limits::default()
    });
    net.on(&url(1), image("image/jpeg", &body(1)));
    assert_eq!(proxy.get(&reference(1)).await.unwrap().bytes.len(), 40);
    assert_eq!(proxy.cached_bytes(), 0);
    // an image bigger than the whole cache is served but never kept
    let (net, proxy) = rig(Limits {
        cache_bytes: 5,
        ..Limits::default()
    });
    net.on(TMDB, image("image/jpeg", JPEG));
    proxy.get(&tmdb()).await.unwrap();
    assert_eq!(proxy.cached_bytes(), 0);
}

#[tokio::test]
async fn concurrent_upstream_fetches_are_limited() {
    let (net, proxy) = rig(Limits {
        max_fetches: 1,
        ..Limits::default()
    });
    let proxy = Arc::new(proxy);
    net.on(TMDB, image("image/jpeg", JPEG));
    net.on(
        "https://image.tmdb.org/t/p/w500/other.jpg",
        image("image/jpeg", JPEG),
    );
    let release = Arc::new(Notify::new());
    *net.hold.lock().unwrap() = Some(release.clone());
    let first = tokio::spawn({
        let proxy = proxy.clone();
        async move { proxy.get(&tmdb()).await }
    });
    net.entered.notified().await;
    let second = proxy.get(&ImageRef::Tmdb("/other.jpg".into())).await;
    assert_eq!(second.unwrap_err(), ImageError::Busy);
    release.notify_one();
    assert!(first.await.unwrap().is_ok());
    // a cache hit needs no permit even while the gate is busy
    assert!(proxy.get(&tmdb()).await.is_ok());
}

fn node_url(host: &str, release: &str) -> String {
    format!("https://{host}/12/items/mbid-{release}/mbid-{release}-123.jpg")
}

#[tokio::test]
async fn the_full_cover_chain_ends_on_an_internet_archive_data_node() {
    for host in ["ia800204.us.archive.org", "dn721601.ca.archive.org"] {
        let (net, proxy) = rig(Limits::default());
        net.on(&cover_url(), redirect(307, &archive_url(REL)));
        net.on(&archive_url(REL), redirect(302, &node_url(host, REL)));
        net.on(&node_url(host, REL), image("image/jpeg", JPEG));
        let got = proxy.get(&ImageRef::CoverArt(REL.into())).await.unwrap();
        assert_eq!(got.bytes.as_slice(), JPEG, "{host}");
        assert_eq!(net.urls().len(), 3);
    }
}

#[tokio::test]
async fn only_original_front_is_asked_and_thumbnail_and_odd_names_are_refused() {
    assert_eq!(
        cover_url(),
        format!("https://coverartarchive.org/release/{REL}/front")
    );
    for file in [
        format!("mbid-{REL}-123_thumb300.jpg"),
        format!("mbid-{REL}-123_thumb500.png"),
        format!("mbid-{REL}-123_thumb.jpg"),
        format!("mbid-{OTHER}-123.jpg"),
    ] {
        let (net, proxy) = rig(Limits::default());
        let target = format!("https://ia1.us.archive.org/12/items/mbid-{REL}/{file}");
        net.on(&cover_url(), redirect(307, &archive_url(REL)));
        net.on(&archive_url(REL), redirect(302, &target));
        net.on(&target, image("image/jpeg", JPEG));
        assert!(
            proxy.get(&ImageRef::CoverArt(REL.into())).await.is_err(),
            "{file}"
        );
        assert!(!net.urls().contains(&target), "{file}");
    }
}

#[tokio::test]
async fn bad_data_nodes_paths_and_long_chains_are_refused() {
    let file = format!("mbid-{REL}-123.jpg");
    let mut bad = vec![
        node_url("ia1.evil.org", REL),
        node_url("ia1.us.archive.org.evil", REL),
        node_url("x.ia1.us.archive.org", REL),
        node_url("ia123456789.us.archive.org", REL),
        node_url("ia1.eu.archive.org", REL),
        node_url("ia1.us.archive.org:8443", REL),
        node_url("user@ia1.us.archive.org", REL),
        node_url("ia1.us.archive.org", OTHER),
        format!("https://ia1.us.archive.org/12/items/mbid-{REL}/mbid-{OTHER}-123.jpg"),
        format!("https://ia1.us.archive.org/12/items/mbid-{REL}/other.jpg"),
        format!("https://ia1.us.archive.org/12/items/mbid-{REL}/../{file}"),
        format!("https://ia1.us.archive.org/12/items/mbid-{REL}/%2e%2e/{file}"),
        format!("https://ia1.us.archive.org/12/files/mbid-{REL}/{file}"),
        format!("https://ia1.us.archive.org/1234567/items/mbid-{REL}/{file}"),
        format!("https://ia1.us.archive.org/12/items/mbid-{REL}/{file}?x=1"),
        format!("http://ia1.us.archive.org/12/items/mbid-{REL}/{file}"),
    ];
    bad.push(node_url("ia1.us.archive.org", REL).replace("/12/items", "//items"));
    for target in bad {
        let (net, proxy) = rig(Limits::default());
        net.on(&cover_url(), redirect(307, &archive_url(REL)));
        net.on(&archive_url(REL), redirect(302, &target));
        assert_eq!(
            proxy
                .get(&ImageRef::CoverArt(REL.into()))
                .await
                .unwrap_err(),
            ImageError::Upstream,
            "{target}"
        );
        assert_eq!(net.urls().len(), 2, "{target}: refused before any request");
    }
    // a data node is never reached directly and never redirects on
    let (net, proxy) = rig(Limits::default());
    let node = node_url("ia1.us.archive.org", REL);
    net.on(&cover_url(), redirect(307, &archive_url(REL)));
    net.on(&archive_url(REL), redirect(302, &node));
    net.on(&node, redirect(302, &node));
    assert_eq!(
        proxy
            .get(&ImageRef::CoverArt(REL.into()))
            .await
            .unwrap_err(),
        ImageError::Upstream
    );
    assert_eq!(net.urls().len(), 3);
    // four redirects are one too many (CAA, archive, s3, archive, then the fourth Location)
    let s3 = format!("https://s3.us.archive.org/mbid-{REL}/mbid-{REL}-123.jpg");
    let (net, proxy) = rig(Limits::default());
    net.on(&cover_url(), redirect(307, &archive_url(REL)));
    net.on(&archive_url(REL), redirect(302, &s3));
    net.on(&s3, redirect(302, &archive_url(REL)));
    assert_eq!(
        proxy
            .get(&ImageRef::CoverArt(REL.into()))
            .await
            .unwrap_err(),
        ImageError::Upstream
    );
    assert_eq!(net.urls().len(), 4);
}
