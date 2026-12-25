//! Optional IGDB game metadata & cover enrichment via Twitch OAuth2 `client_credentials`
//! and IGDB v4 Apicalypse queries.
use super::network::Network;
use super::tmdb::sanitize;
use super::{fail, genres, lock, MediaError, Outcome, Res, Target};
use crate::http::quote;
use crate::net_policy::igdb_image_id_ok;
use kapi_model::{normalize, py_strip, Utc, Zone};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const TWITCH_TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const IGDB_GAMES_URL: &str = "https://api.igdb.com/v4/games";
/// Refresh a cached Twitch OAuth token slightly before its advertised expiry.
const TOKEN_MARGIN_SECONDS: f64 = 60.0;

#[derive(Clone)]
pub(super) struct CachedIgdbToken {
    credentials_hash: String,
    access_token: String,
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
) -> Res<(String, bool)> {
    let hash = credentials_hash(client_id, client_secret);
    let now = (net.service.clocks.monotonic)();
    if let Some(cached) = lock(&net.service.igdb_token).as_ref().filter(|entry| {
        entry.credentials_hash == hash && entry.expires_at > now + TOKEN_MARGIN_SECONDS
    }) {
        return Ok((cached.access_token.clone(), true));
    }
    let body = format!(
        "client_id={}&client_secret={}&grant_type=client_credentials",
        quote(client_id),
        quote(client_secret)
    );
    let Some(Value::Object(map)) = net
        .post_json(
            TWITCH_TOKEN_URL,
            "application/x-www-form-urlencoded",
            body.into_bytes(),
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
    *lock(&net.service.igdb_token) = Some(CachedIgdbToken {
        credentials_hash: hash,
        access_token: token.to_owned(),
        expires_at: fetched_at + expires_in as f64,
    });
    Ok((token.to_owned(), false))
}

async fn query_games(
    net: &mut Network<'_>,
    client_id: &str,
    client_secret: &str,
    apicalypse: &str,
) -> Res<Vec<Value>> {
    for attempt in 0..2 {
        let (token, from_cache) = get_token(net, client_id, client_secret).await?;
        let auth = format!("Bearer {token}");
        let result = net
            .post_json(
                IGDB_GAMES_URL,
                "text/plain",
                apicalypse.as_bytes().to_vec(),
                &[("Client-ID", client_id), ("Authorization", &auth)],
            )
            .await;
        match result {
            Ok(Some(Value::Array(items))) if items.len() <= 20 => return Ok(items),
            Ok(None) => return Ok(Vec::new()),
            Ok(_) => return fail("invalid_response"),
            Err(MediaError("unauthorized")) if from_cache && attempt == 0 => {
                *lock(&net.service.igdb_token) = None;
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
        "search \"{escaped}\"; fields name,first_release_date,genres.name,cover.image_id,involved_companies.company.name,involved_companies.developer; limit 5;"
    );
    let items = query_games(net, client_id, client_secret, &query).await?;
    let Some(matched) = best_match(&items, &target.title) else {
        return Ok((not_found(), None));
    };
    let mut result = json!({
        "status": "ready",
        "provider": "igdb",
        "kind": "game",
        "genres": genres(matched)?,
        "release_year": release_year(matched),
        "developer": developer(matched),
        "attribution": "Data provided by IGDB.",
    });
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
