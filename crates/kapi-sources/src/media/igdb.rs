//! Optional IGDB game metadata & cover enrichment via Twitch OAuth2 `client_credentials`
//! and IGDB v4 Apicalypse queries.
use super::network::Network;
use super::tmdb::sanitize;
use super::{
    clean_display_text, fail, genres, lock, trim_metadata_to_budget, MediaError, Outcome, Res,
    Target,
};
use crate::http::quote;
use crate::net_policy::igdb_image_id_ok;
use kapi_model::{normalize, py_strip, Utc, Zone};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const TWITCH_TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const IGDB_GAMES_URL: &str = "https://api.igdb.com/v4/games";
/// Refresh a cached Twitch OAuth token slightly before its advertised expiry.
const TOKEN_MARGIN_SECONDS: f64 = 60.0;

#[derive(Clone)]
pub(super) struct CachedIgdbToken {
    credentials_hash: String,
    access_token: Zeroizing<String>,
    expires_at: f64,
}

fn credentials_hash(client_id: &str, client_secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(client_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(client_secret.as_bytes());
    hex::encode(hasher.finalize())
}

async fn get_token(
    net: &mut Network<'_>,
    client_id: &str,
    client_secret: &str,
) -> Res<(Zeroizing<String>, bool)> {
    let hash = credentials_hash(client_id, client_secret);
    let now = (net.service.clocks.monotonic)();
    if let Some(cached) = lock(&net.service.igdb_token).as_ref().filter(|entry| {
        entry.credentials_hash == hash && entry.expires_at > now + TOKEN_MARGIN_SECONDS
    }) {
        return Ok((cached.access_token.clone(), true));
    }
    let body = Zeroizing::new(format!(
        "client_id={}&client_secret={}&grant_type=client_credentials",
        quote(client_id),
        quote(client_secret)
    ));
    let Some(Value::Object(map)) = net
        .post_json(
            TWITCH_TOKEN_URL,
            "application/x-www-form-urlencoded",
            body.as_bytes().to_vec(),
            &[],
        )
        .await?
    else {
        return fail("invalid_response");
    };
    let Some(token) = map.get("access_token").and_then(Value::as_str) else {
        return fail("invalid_response");
    };
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return fail("invalid_response");
    }
    let Some(expires_in) = map.get("expires_in").and_then(Value::as_i64) else {
        return fail("invalid_response");
    };
    if !(1..=31_536_000).contains(&expires_in) {
        return fail("invalid_response");
    }
    let fetched_at = (net.service.clocks.monotonic)();
    let token = Zeroizing::new(token.to_owned());
    *lock(&net.service.igdb_token) = Some(CachedIgdbToken {
        credentials_hash: hash,
        access_token: token.clone(),
        expires_at: fetched_at + expires_in as f64,
    });
    Ok((token, false))
}

async fn query_games(
    net: &mut Network<'_>,
    client_id: &str,
    client_secret: &str,
    apicalypse: &str,
) -> Res<Vec<Value>> {
    for attempt in 0..2 {
        let (token, from_cache) = get_token(net, client_id, client_secret).await?;
        let auth = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let result = net
            .post_json(
                IGDB_GAMES_URL,
                "text/plain",
                apicalypse.as_bytes().to_vec(),
                &[("Client-ID", client_id), ("Authorization", auth.as_str())],
            )
            .await;
        match result {
            Ok(Some(Value::Array(items))) if items.len() <= 20 => return Ok(items),
            Ok(None) => return Ok(Vec::new()),
            Ok(_) => return fail("invalid_response"),
            Err(MediaError("unauthorized")) if from_cache && attempt == 0 => {
                let mut cached = lock(&net.service.igdb_token);
                if cached
                    .as_ref()
                    .is_some_and(|entry| entry.access_token.as_str() == token.as_str())
                {
                    *cached = None;
                }
                continue;
            }
            Err(other) => return Err(other),
        }
    }
    fail("unauthorized")
}

/// Escape a title for an Apicalypse double-quoted `search "..."` literal.
fn escape_apicalypse(title: &str) -> String {
    let mut out = String::new();
    for ch in py_strip(title).chars().take(200) {
        if ch.is_control() {
            continue;
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            ';' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// Select the best matching game from IGDB's search results.
fn best_match<'a>(items: &'a [Value], want_title: &str) -> Option<&'a Map<String, Value>> {
    let want = normalize(want_title);
    if want.is_empty() {
        return None;
    }
    let mut exact: Option<&Map<String, Value>> = None;
    let mut partial: Option<(&Map<String, Value>, usize)> = None;
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let norm = normalize(name);
        if norm.is_empty() {
            continue;
        }
        if norm == want {
            exact = Some(obj);
            break;
        }
        let prefix_match = norm
            .strip_prefix(&want)
            .is_some_and(|rest| rest.starts_with([' ', ':', '-', '–', '—', '(']))
            || want
                .strip_prefix(&norm)
                .is_some_and(|rest| rest.starts_with([' ', ':', '-', '–', '—', '(']));
        if prefix_match {
            let diff = norm.len().abs_diff(want.len());
            if partial.is_none_or(|(_, best)| diff < best) {
                partial = Some((obj, diff));
            }
        }
    }
    exact.or_else(|| partial.map(|(obj, _)| obj))
}

fn release_year(obj: &Map<String, Value>) -> Value {
    match obj.get("first_release_date").and_then(Value::as_i64) {
        Some(ts) => match Utc::from_unix_seconds(ts) {
            Some(at) => {
                let year = Zone::utc().local(at).0;
                if (1950..=2100).contains(&year) {
                    json!(year)
                } else {
                    Value::Null
                }
            }
            None => Value::Null,
        },
        None => Value::Null,
    }
}

fn developer(obj: &Map<String, Value>) -> Value {
    let Some(Value::Array(companies)) = obj.get("involved_companies") else {
        return Value::Null;
    };
    for entry in companies.iter().take(20) {
        if entry.get("developer").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        if let Some(name) = entry
            .get("company")
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
        {
            let stripped = py_strip(name);
            if !stripped.is_empty() && stripped.chars().count() <= 200 {
                return json!(stripped);
            }
        }
    }
    Value::Null
}

pub(super) async fn test_credentials(
    net: &mut Network<'_>,
    client_id: &str,
    client_secret: &str,
) -> Res<bool> {
    let _ = query_games(net, client_id, client_secret, "fields id; limit 1;").await?;
    Ok(true)
}

pub(super) async fn igdb(
    net: &mut Network<'_>,
    target: &Target,
    client_id: &str,
    client_secret: &str,
) -> Res<Outcome> {
    let not_found = || json!({"status": "not_found", "provider": "igdb"});
    let escaped = escape_apicalypse(&target.title);
    if escaped.is_empty() {
        return Ok((not_found(), None));
    }
    let query = format!(
        "search \"{escaped}\"; fields name,summary,first_release_date,genres.name,cover.image_id,involved_companies.company.name,involved_companies.developer; limit 5;"
    );
    let items = query_games(net, client_id, client_secret, &query).await?;
    let Some(matched) = best_match(&items, &target.title) else {
        return Ok((not_found(), None));
    };
    let overview = clean_display_text(matched.get("summary"), 1500);
    let mut result = json!({
        "status": "ready",
        "provider": "igdb",
        "kind": "game",
        "genres": genres(matched)?,
        "overview": overview,
        "release_year": release_year(matched),
        "developer": developer(matched),
        "attribution": "Data provided by IGDB.",
    });
    trim_metadata_to_budget(&mut result);
    let cover_id = match matched.get("cover").and_then(|c| c.get("image_id")) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) if igdb_image_id_ok(s) => Some(s.as_str()),
        Some(_) => return fail("unsafe_url"),
    };
    let Some(image_id) = cover_id else {
        return Ok((result, None));
    };
    result["cover_image_id"] = json!(image_id);
    let url = format!("https://images.igdb.com/igdb/image/upload/t_cover_big/{image_id}.jpg");
    let Some((raw, mime)) = net.image(&url, None).await? else {
        return Ok((result, None));
    };
    let Some(image) = sanitize(net.service.sanitizer.as_ref(), &raw, &mime)? else {
        return Ok((result, None));
    };
    result["image_kind"] = json!("cover");
    result["image_scope"] = json!("game");
    Ok((result, Some(image)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
    use crate::media::{Clocks, MediaService, NoCodec};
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

    struct SwapOnAuthFail {
        service_slot: Mutex<Option<Arc<MediaService>>>,
        igdb_calls: Mutex<usize>,
        swap_to_new: bool,
        fail_status: u16,
    }

    impl Transport for SwapOnAuthFail {
        fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
            let host = request.url.host_str().unwrap_or("").to_owned();
            let auth = request.headers.get("authorization");
            let mut calls = self.igdb_calls.lock().unwrap();
            let (status, body) = if host == "id.twitch.tv" {
                (
                    200,
                    br#"{"access_token":"tok_refreshed","expires_in":3600}"#.to_vec(),
                )
            } else {
                *calls += 1;
                if *calls == 1 {
                    if self.swap_to_new {
                        if let Some(svc) = self.service_slot.lock().unwrap().as_ref() {
                            *lock(&svc.igdb_token) = Some(CachedIgdbToken {
                                credentials_hash: credentials_hash("cid", "csec"),
                                access_token: Zeroizing::new("tok_new".into()),
                                expires_at: 5000.0,
                            });
                        }
                    }
                    (self.fail_status, Vec::new())
                } else {
                    let expected = if self.swap_to_new {
                        "Bearer tok_new"
                    } else {
                        "Bearer tok_refreshed"
                    };
                    assert_eq!(auth.as_deref(), Some(expected));
                    (200, br#"[{"id":1}]"#.to_vec())
                }
            };
            Box::pin(async move {
                Ok(Response {
                    status,
                    headers: Headers::from_pairs([("content-type", "application/json")]),
                    body: Box::new(MemBody(Some(body))),
                })
            })
        }
    }

    fn test_clocks() -> Clocks {
        Clocks {
            unix: Arc::new(|| 1_700_000_000.0),
            monotonic: Arc::new(|| 1000.0),
            sleep: Arc::new(|_| Box::pin(async {})),
        }
    }

    #[tokio::test]
    async fn unauthorized_retry_only_clears_matching_cached_token() {
        for status in [401u16, 403u16] {
            // Case 1: cache was concurrently updated to tok_new -> keep tok_new, retry with it.
            let tr_swap = Arc::new(SwapOnAuthFail {
                service_slot: Mutex::new(None),
                igdb_calls: Mutex::new(0),
                swap_to_new: true,
                fail_status: status,
            });
            let svc_swap = Arc::new(MediaService::with(
                tr_swap.clone(),
                Arc::new(NoCodec),
                test_clocks(),
            ));
            *tr_swap.service_slot.lock().unwrap() = Some(Arc::clone(&svc_swap));
            *lock(&svc_swap.igdb_token) = Some(CachedIgdbToken {
                credentials_hash: credentials_hash("cid", "csec"),
                access_token: Zeroizing::new("tok_old".into()),
                expires_at: 5000.0,
            });
            let mut net = svc_swap
                .network_with("kapi/test".into(), None, None)
                .unwrap();
            let items = query_games(&mut net, "cid", "csec", "fields id; limit 1;")
                .await
                .unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(
                lock(&svc_swap.igdb_token)
                    .as_ref()
                    .map(|c| c.access_token.as_str()),
                Some("tok_new"),
                "non-matching token must stay cached on {status}"
            );

            // Case 2: cache still holds tok_old -> clear it and fetch tok_refreshed.
            let tr_same = Arc::new(SwapOnAuthFail {
                service_slot: Mutex::new(None),
                igdb_calls: Mutex::new(0),
                swap_to_new: false,
                fail_status: status,
            });
            let svc_same = Arc::new(MediaService::with(
                tr_same,
                Arc::new(NoCodec),
                test_clocks(),
            ));
            *lock(&svc_same.igdb_token) = Some(CachedIgdbToken {
                credentials_hash: credentials_hash("cid", "csec"),
                access_token: Zeroizing::new("tok_old".into()),
                expires_at: 5000.0,
            });
            let mut net = svc_same
                .network_with("kapi/test".into(), None, None)
                .unwrap();
            let items = query_games(&mut net, "cid", "csec", "fields id; limit 1;")
                .await
                .unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(
                lock(&svc_same.igdb_token)
                    .as_ref()
                    .map(|c| c.access_token.as_str()),
                Some("tok_refreshed"),
                "matching token must be cleared and refreshed on {status}"
            );
        }
    }

    #[tokio::test]
    async fn igdb_requests_summary_and_bounds_overview() {
        struct CaptureTransport(Mutex<String>, Value);
        impl Transport for CaptureTransport {
            fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
                let host = request.url.host_str().unwrap_or("").to_owned();
                let body = if host == "id.twitch.tv" {
                    br#"{"access_token":"tok","expires_in":3600}"#.to_vec()
                } else {
                    *self.0.lock().unwrap() =
                        String::from_utf8_lossy(request.body.as_deref().unwrap_or(&[])).into();
                    serde_json::to_vec(&self.1).unwrap()
                };
                Box::pin(async move {
                    Ok(Response {
                        status: 200,
                        headers: Headers::from_pairs([("content-type", "application/json")]),
                        body: Box::new(MemBody(Some(body))),
                    })
                })
            }
        }
        let long_summary = format!("  Action\n\x07RPG {}", "x".repeat(1600));
        let tr = Arc::new(CaptureTransport(
            Mutex::new(String::new()),
            json!([{"name": "Test Game", "summary": long_summary}]),
        ));
        let svc = MediaService::with(tr.clone(), Arc::new(NoCodec), test_clocks());
        let mut net = svc.network_with("kapi/test".into(), None, None).unwrap();
        let target = Target {
            provider: "igdb".into(),
            kind: "game".into(),
            ids: Vec::new(),
            artist: String::new(),
            title: "test game".into(),
            album: String::new(),
        };
        let (meta, _) = igdb(&mut net, &target, "cid", "csec").await.unwrap();
        assert!(tr.0.lock().unwrap().contains("summary"));
        let ov = meta["overview"].as_str().unwrap();
        assert!(ov.starts_with("Action RPG "));
        assert_eq!(ov.chars().count(), 1500);
        assert!(!ov.chars().any(char::is_control));

        // Empty summary becomes null
        let tr_empty = Arc::new(CaptureTransport(
            Mutex::new(String::new()),
            json!([{"name": "Test Game", "summary": "  \n  "}]),
        ));
        let svc_empty = MediaService::with(tr_empty, Arc::new(NoCodec), test_clocks());
        let mut net_empty = svc_empty
            .network_with("kapi/test".into(), None, None)
            .unwrap();
        let (meta_empty, _) = igdb(&mut net_empty, &target, "cid", "csec").await.unwrap();
        assert_eq!(meta_empty["overview"], Value::Null);
    }
}
