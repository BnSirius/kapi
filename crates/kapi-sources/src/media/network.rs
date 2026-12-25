use super::service::MediaService;
use super::{fail, lock, MediaError, Res, DEFAULT_AGENT, DOWNLOAD_BYTES, JSON_BYTES, PROBE_BYTES};
use crate::http::{read_bounded, BoxFuture, Headers, Method, Request};
use crate::net_policy::{
    all_digits, data_node_host, host_label, redirect_release, validate_post_url, validate_url,
    LASTFM_API_HOST, LASTFM_CDN_HOSTS,
};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

const BUDGET_SECONDS: f64 = 25.0;
const MAX_REQUESTS: u32 = 8;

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
pub(super) struct Pace {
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
        "id.twitch.tv" | "api.igdb.com" | "images.igdb.com" => "igdb",
        _ => "other",
    }
}

/// Min/max wait of a rate-limit window (seconds).
pub(super) const MIN_WAIT: f64 = 60.0;
const MAX_WAIT: f64 = 3600.0;

/// The rate limit that ended a fetch, for the `unavailable` record (seconds are the time left).
pub(super) struct Seen {
    pub(super) host: String,
    pub(super) status: &'static str,
    pub(super) remaining: f64,
}

pub(super) struct Network<'a> {
    pub(super) service: &'a MediaService,
    user_agent: String,
    token: Option<String>,
    pub(super) lastfm_key: Option<String>,
    started: f64,
    requests: u32,
    /// Host (name only) of the redirect target that failed the allowlist, for the diagnosis.
    pub(super) rejected_host: Option<String>,
    /// The rate limit (429/503, Last.fm 29, or an open window) this fetch ran into.
    pub(super) limited: Option<Seen>,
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
    pub(super) fn limit(&mut self, host: &str, status: &'static str, wait: f64) {
        self.limited = Some(self.service.open(host, status, wait));
    }

    fn remaining(&self) -> f64 {
        BUDGET_SECONDS - ((self.service.clocks.monotonic)() - self.started)
    }

    pub(super) async fn json(
        &mut self,
        url: &str,
        params: &[(&str, &str)],
    ) -> Res<Option<Map<String, Value>>> {
        Ok(match self.get(url, params, false, None).await? {
            Some(Got::Json(map)) => Some(map),
            _ => None,
        })
    }

    pub(super) async fn image(
        &mut self,
        url: &str,
        release_id: Option<&str>,
    ) -> Res<Option<(Vec<u8>, String)>> {
        Ok(match self.get(url, &[], true, release_id).await? {
            Some(Got::Image(data, mime)) => Some((data, mime)),
            _ => None,
        })
    }

    /// Bounded POST returning a JSON value (Object or Array), strictly gated by `validate_post_url`
    /// (Twitch OAuth token exchange + IGDB `/v4/games` only; never follows redirects).
    pub(super) async fn post_json(
        &mut self,
        url: &str,
        content_type: &str,
        body: Vec<u8>,
        extra_headers: &[(&str, &str)],
    ) -> Res<Option<Value>> {
        self.requests += 1;
        if self.requests > MAX_REQUESTS || self.remaining() <= 0.0 {
            return fail("fetch_budget");
        }
        let parts = validate_post_url(url).ok_or(MediaError("unsafe_url"))?;
        if self.blocked(&parts.host) {
            return fail("rate_limited");
        }
        let remaining = self.remaining();
        if remaining <= 0.0 {
            return fail("fetch_budget");
        }
        let target = url::Url::parse(url).map_err(|_| MediaError("unsafe_url"))?;
        let mut headers = Headers::new();
        headers.insert("User-Agent", &self.user_agent);
        headers.insert("Accept-Encoding", "identity");
        headers.insert("Accept", "application/json");
        headers.insert("Content-Type", content_type);
        for (name, value) in extra_headers {
            headers.insert(name, value);
        }
        let request = Request {
            method: Method::Post,
            url: target,
            headers,
            json: None,
            body: Some(body),
        };
        let slice = Duration::from_secs_f64(remaining.min(5.0));
        let sent = tokio::time::timeout(slice, self.service.transport.send(request)).await;
        let Ok(Ok(mut response)) = sent else {
            return fail("upstream_error");
        };
        let outcome = self.handle_post_json(&mut response, &parts.host).await;
        response.body.close().await;
        outcome
    }

    async fn handle_post_json(
        &mut self,
        response: &mut crate::http::Response,
        host: &str,
    ) -> Res<Option<Value>> {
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
            return fail("unsafe_url");
        }
        if status == 401 || status == 403 {
            return fail("unauthorized");
        }
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return fail("upstream_error");
        }
        if !crate::http::is_identity_encoding(&response.headers) {
            return fail("response_limit");
        }
        if let Some(size) = response.headers.get("content-length") {
            if !all_digits(&size) || size.parse::<usize>().map_or(true, |n| n > JSON_BYTES) {
                return fail("response_limit");
            }
        }
        let remaining = self.remaining();
        if remaining <= 0.0 {
            return fail("response_limit");
        }
        let read = tokio::time::timeout(
            Duration::from_secs_f64(remaining),
            read_bounded(response, JSON_BYTES),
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
        if mime != "application/json" {
            return fail("invalid_response");
        }
        match serde_json::from_slice::<Value>(&data) {
            Ok(value @ (Value::Object(_) | Value::Array(_))) => Ok(Some(value)),
            Ok(_) => fail("invalid_response"),
            Err(_) => fail("upstream_error"),
        }
    }

    async fn get(
        &mut self,
        first: &str,
        params: &[(&str, &str)],
        image: bool,
        release_id: Option<&str>,
    ) -> Res<Option<Got>> {
        let origin = validate_url(first, false).ok_or(MediaError("unsafe_url"))?;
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
                Some(parts) => parts,
                None => {
                    if hop > 0 {
                        self.rejected_host = Some(host_label(&url));
                    }
                    return fail("unsafe_url");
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
                body: None,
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
        if !crate::http::is_identity_encoding(&response.headers) {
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
        if !crate::http::is_identity_encoding(&response.headers) {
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

impl MediaService {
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
    pub(super) fn open_window(&self, family: &'static str) -> Option<Seen> {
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
    pub(super) fn network_with(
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Body, Response, Transport, TransportError};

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
