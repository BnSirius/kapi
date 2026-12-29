//! Request boundary checks, bounded body reading and response security headers.
use super::dispatch::dispatch;
use super::policy::Admission;
use super::table::MatchedPolicy;
use crate::first_run;
use crate::game_scrobble;
use crate::http::{Client, Ctx, Fail};
use crate::ingest_routes;
use crate::panel;
use crate::scrobble;
use crate::sessions::host_ok;
use crate::state::AppState;
use crate::stream::BarrierTimeout;
use crate::util::{ascii_int, latin1, parse_cookies, set_header, Query, Resp};
use crate::webapp;
use axum::body::Body;
use axum::http::{header, HeaderMap, Request};
use http_body_util::BodyExt;
use std::sync::Arc;

const BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Routes whose body is read BEFORE the caller is authenticated (the signature or password is
/// checked in the handler): no data for this long aborts the read ...
const ANON_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
/// ... the whole body must arrive within this long ...
const ANON_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// ... and after the idle window the average rate must stay above this (bytes/s). Small
/// bodies (logins) finish well before it matters; a 4 MiB packet needs ~70 s at the floor, so
/// the total cap above is what bounds slow-but-moving uploads.
const ANON_MIN_RATE: u64 = 16 * 1024;

/// The connection must be dropped without a (further) response.
#[derive(Debug, PartialEq, Eq)]
pub enum Abort {
    /// The client went away while its body was being read.
    Disconnected,
    /// The ACK barrier timed out: never acknowledge while an old write may live (F10).
    Barrier(BarrierTimeout),
}

fn last_header(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get_all(name)
        .iter()
        .next_back()
        .map(|v| latin1(v.as_bytes()))
}

pub(super) fn reject(status: u16, extra: &[(&'static str, &str)]) -> Resp {
    let mut fail = Fail::new(status);
    for (name, value) in extra {
        fail.headers.push((*name, (*value).to_owned()));
    }
    fail.into_response(false)
}

fn reject_coded(status: u16, code: &'static str) -> Resp {
    Fail::coded(status, code).into_response(false)
}

fn public_enabled(db: &kapi_store::Database) -> bool {
    kapi_store::views::is_enabled(db, "public").unwrap_or(false)
}

/// General headers on every response; panel paths add the CSP pair.
pub(super) fn secure(response: &mut Resp, panel: bool) {
    // Only the image proxy sets its own (private) cache policy; everything else is no-store.
    if !response.headers().contains_key("cache-control") {
        set_header(response, "cache-control", "no-store");
    }
    set_header(response, "x-content-type-options", "nosniff");
    set_header(response, "referrer-policy", "no-referrer");
    if panel {
        panel::panel_headers(response);
    }
}

pub(super) async fn run(
    state: &Arc<AppState>,
    request: Request<Body>,
    client: &Client,
    method: &str,
    path: &str,
    panel: bool,
    matched: MatchedPolicy,
) -> Result<Resp, Abort> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let public =
        path.starts_with("/public/") || path == "/reviews" || path.starts_with("/reviews/");
    // First-run setup gate (6.9 server coded setup, 7.4a desktop wizard): single owner in `first_run`.
    let stage = state.first_run();
    match stage.access(matched.stage()) {
        first_run::Access::Allow => {}
        first_run::Access::NotFound => return Ok(reject(404, &[])),
        first_run::Access::SetupRequired => {
            return Ok(first_run::required().into_response(false));
        }
    }
    let cookie_header = headers.get(header::COOKIE).map(|v| latin1(v.as_bytes()));
    let has_session = parse_cookies(cookie_header.as_deref())
        .iter()
        .any(|(n, _)| {
            n == "kapi_session"
                || n == "__Host-kapi_session"
                || n == webapp::COOKIE
                || n == webapp::HOST_COOKIE
        });
    let cookie_auth = has_session && !headers.contains_key(header::AUTHORIZATION);
    let shell = panel || path == "/app" || path.starts_with("/app/");
    if shell || public || cookie_auth || matched.host_always() {
        let hosts: Vec<String> = headers
            .get_all(header::HOST)
            .iter()
            .map(|v| latin1(v.as_bytes()))
            .collect();
        if !host_ok(&hosts, &state.cfg.network.allowed_hosts) {
            return Ok(reject(400, &[]));
        }
    }
    // A wrong method on a public path is the same fixed `405` whatever the vault or the
    // public view is doing: decided before any lock/enabled check, so it reveals neither.
    if public {
        if let MatchedPolicy::Method(allowed, _) = matched {
            return Ok(reject(405, &[("allow", allowed)]));
        }
    }
    // Anonymous aggregate reads take a slot from their own process-wide budget before any
    // lock or database work (one at a time, 4 burst, 1/s refill). A disabled/locked public
    // keeps its 404 when that can be checked immediately; a busy vault answers 429.
    let mut _public_slot = None;
    if matches!(
        matched.admission(),
        Admission::PublicTimeline | Admission::PublicUsage | Admission::PublicReviews
    ) {
        let budget = match matched.admission() {
            Admission::PublicTimeline => &state.public.timeline,
            Admission::PublicUsage => &state.public.usage,
            Admission::PublicReviews => &state.public.reviews,
            _ => unreachable!(),
        };
        _public_slot = budget.acquire();
        if _public_slot.is_none() {
            let unavailable = state
                .try_with_state(|| state.live().is_none_or(|live| !public_enabled(&live.db)))
                .unwrap_or(false);
            return Ok(if unavailable {
                reject(404, &[])
            } else {
                reject(429, &[("retry-after", "1")])
            });
        }
    }
    if !shell
        && !matched.open_while_locked()
        && !stage.open_while_locked(matched.stage())
        && state.locked()
    {
        return Ok(reject(if public { 404 } else { 503 }, &[]));
    }
    let mut _media = None;
    // `/v1` reads take their slot after authentication (see `dispatch`); only the anonymous
    // `/public` surface is admitted here, from its own budget.
    if matched.admission() == Admission::PublicMedia {
        _media = state.media.reads_public.acquire();
        if _media.is_none() {
            let unavailable = state
                .try_with_state(|| state.live().is_none_or(|live| !public_enabled(&live.db)))
                .unwrap_or(false);
            if unavailable {
                return Ok(reject(404, &[]));
            }
            return Ok(reject(429, &[("retry-after", "1")]));
        }
    }
    // Scrobble and generic ingest submissions: authenticate from the headers and take a slot
    // BEFORE the body is read; the slot is held until the response is built.
    let mut _scrobble_slot = None;
    if matches!(
        matched.admission(),
        Admission::ScrobbleSubmit | Admission::GameScrobbleSubmit | Admission::Ingest
    ) {
        let early = Arc::new(Ctx {
            method: method.to_owned(),
            path: path.to_owned(),
            query: Query::parse(parts.uri.query().unwrap_or("")),
            headers: headers.clone(),
            body: bytes::Bytes::new(),
            peer: client.ip.clone(),
            scheme: client.scheme,
            params: Vec::new(),
            owner_read: false,
            policy: matched.row(),
        });
        let admitted = match matched.admission() {
            Admission::ScrobbleSubmit => scrobble::preauth(state, &early).await,
            Admission::GameScrobbleSubmit => game_scrobble::preauth(state, &early).await,
            Admission::Ingest => ingest_routes::preauth(state, &early).await,
            _ => unreachable!(),
        };
        match admitted {
            Ok(slot) => _scrobble_slot = Some(slot),
            Err(fail) => return Ok(fail.into_response(false)),
        }
    }
    let mut payload = bytes::Bytes::new();
    if let MatchedPolicy::Handler(row, _) = &matched {
        if let Some(limit) = row.body.limit() {
            let length = last_header(&headers, header::CONTENT_LENGTH);
            if let Some(text) = &length {
                match ascii_int(text.trim_matches(|c: char| c.is_ascii_whitespace())) {
                    None => return Ok(reject(400, &[])),
                    Some(value) if value as usize > limit => return Ok(reject(413, &[])),
                    Some(_) => {}
                }
            }
            let empty_action = row.body.allows_empty()
                && length.as_deref().unwrap_or("0").as_bytes() == b"0"
                && !headers.contains_key(header::TRANSFER_ENCODING);
            let expected = row.body.content_type();
            let json = last_header(&headers, header::CONTENT_TYPE)
                .is_some_and(|ct| ct.split(';').next().unwrap_or("").trim() == expected);
            if !empty_action && !json {
                return Ok(reject_coded(400, crate::codes::BAD_CONTENT_TYPE));
            }
            // A client that stalls mid-body must not hold the connection forever.
            let anonymous = row.body.before_auth();
            let _body_slot = if anonymous {
                match state
                    .body_reads
                    .acquire(&crate::sessions::client_key(&client.ip))
                {
                    Some(slot) => Some(slot),
                    None => return Ok(reject(429, &[("retry-after", "1")])),
                }
            } else {
                None
            };
            let read = async {
                let started = std::time::Instant::now();
                let mut collected = Vec::new();
                let mut body = body;
                loop {
                    let next = if anonymous {
                        match tokio::time::timeout(ANON_IDLE_TIMEOUT, body.frame()).await {
                            Ok(next) => next,
                            Err(_) => return Err(Abort::Disconnected),
                        }
                    } else {
                        body.frame().await
                    };
                    let Some(frame) = next else { break };
                    let Ok(frame) = frame else {
                        return Err(Abort::Disconnected);
                    };
                    if let Ok(data) = frame.into_data() {
                        collected.extend_from_slice(&data);
                        if collected.len() > limit {
                            return Ok(None);
                        }
                    }
                    if anonymous {
                        let elapsed = started.elapsed();
                        if elapsed > ANON_IDLE_TIMEOUT
                            && (collected.len() as u64) < elapsed.as_secs() * ANON_MIN_RATE
                        {
                            return Err(Abort::Disconnected);
                        }
                    }
                }
                Ok(Some(collected))
            };
            let total = if anonymous {
                ANON_BODY_TIMEOUT
            } else {
                BODY_TIMEOUT
            };
            let collected = match tokio::time::timeout(total, read).await {
                Err(_) => return Err(Abort::Disconnected),
                Ok(Err(abort)) => return Err(abort),
                Ok(Ok(None)) => return Ok(reject(413, &[])),
                Ok(Ok(Some(collected))) => collected,
            };
            if !collected.is_empty() && !json {
                return Ok(reject_coded(400, crate::codes::BAD_CONTENT_TYPE));
            }
            payload = collected.into();
        }
    }
    let (route, params) = match matched {
        MatchedPolicy::Handler(row, params) => (row, params),
        MatchedPolicy::Method(allowed, _) => return Ok(reject(405, &[("allow", allowed)])),
        MatchedPolicy::None => return Ok(reject(404, &[])),
    };
    let ctx = Arc::new(Ctx {
        method: method.to_owned(),
        path: path.to_owned(),
        query: Query::parse(parts.uri.query().unwrap_or("")),
        headers,
        body: payload,
        peer: client.ip.clone(),
        scheme: client.scheme,
        params,
        owner_read: false,
        policy: Some(route),
    });
    // A panic (or any unexpected failure) must never reach the client or the log.
    let task = {
        let state = Arc::clone(state);
        tokio::spawn(async move { dispatch(&state, ctx, route).await })
    };
    let outcome = match task.await {
        Ok(outcome) => outcome,
        Err(_) => Err(Fail::new(500)),
    };
    Ok(match outcome {
        Ok(response) => response,
        Err(fail) => {
            let fail = if public && fail.status >= 500 && fail.status != 503 {
                Fail::new(404)
            } else {
                fail
            };
            fail.into_response(path == "/v1/unlock")
        }
    })
}
