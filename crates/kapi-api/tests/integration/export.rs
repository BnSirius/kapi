//! P.5 data export (`GET /v1/export`): formats, filters, authorization, the one-at-a-time and
//! rate gates, streaming behaviour and, above all, that no secret ever leaves the vault.
//! Synthetic vault and in-process transport only; every "secret" below is an invented marker.
use crate::common;
use axum::body::Body;
use axum::http::{header, Method, Request};
use base64::Engine;
use common::*;
use http_body_util::BodyExt;
use kapi_model::Event;
use kapi_store::export::Kind;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const API_KEY: &str = "SYNTH-API-KEY-7f3a91c2e5b84d06";
const OAUTH_ACCESS: &str = "SYNTH-OAUTH-ACCESS-b1d4e8a0c97f";
const OAUTH_REFRESH: &str = "SYNTH-OAUTH-REFRESH-5e2c8a71d3f9";
const CLIENT_SECRET: &str = "SYNTH-CLIENT-SECRET-0d6b3f91aa42";
const TMDB_TOKEN: &str = "SYNTH-TMDB-READ-TOKEN-c48e1b27f05d";
const STATE_TOKEN: &str = "SYNTH-STATE-TOKEN-93ac0e55b1d8";
const META_SECRET: &str = "SYNTH-META-SECRET-61f2d9c7e0a4";
const URL_PASSWORD: &str = "SYNTH-URL-PASSWORD-91abc3de77";
const URL_QUERY: &str = "SYNTH-URL-QUERY-77cd02ef11";
const IMAGE_MARK: &str = "SYNTH-IMAGE-BYTES-0123456789abcdef";

fn open_world(burst: f64) -> World {
    World::with(Options {
        configure: Some(Box::new(move |config| {
            config.export.burst = burst;
            config.export.rate = burst;
        })),
        ..Options::default()
    })
}

fn bearer(token: &str) -> [(&str, &str); 1] {
    [("authorization", token)]
}

fn plain(token: &str) -> String {
    token.strip_prefix("Bearer ").unwrap().to_owned()
}

struct Streamed {
    status: u16,
    headers: axum::http::HeaderMap,
    body: Body,
}

async fn open(world: &World, path: &str, headers: &[(&str, &str)]) -> Streamed {
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, "127.0.0.1:8765");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = world
        .app
        .handle(
            builder.body(Body::empty()).unwrap(),
            Some("127.0.0.1".parse().unwrap()),
        )
        .await
        .expect("connection aborted");
    let (parts, body) = response.into_parts();
    Streamed {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body,
    }
}

struct Download {
    status: u16,
    headers: axum::http::HeaderMap,
    bytes: Vec<u8>,
    aborted: bool,
    frames: Vec<usize>,
}

impl Download {
    fn text(&self) -> String {
        String::from_utf8(self.bytes.clone()).expect("UTF-8 export")
    }
    fn lines(&self) -> Vec<Value> {
        self.text()
            .lines()
            .map(|line| serde_json::from_str(line).expect("each line is JSON"))
            .collect()
    }
    fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    }
}

/// Reads a body to its end; an `Err` frame (the producer's abort) sets `aborted`.
async fn drain(mut streamed: Streamed) -> Download {
    let mut out = Download {
        status: streamed.status,
        headers: streamed.headers.clone(),
        bytes: Vec::new(),
        aborted: false,
        frames: Vec::new(),
    };
    loop {
        match tokio::time::timeout(Duration::from_secs(30), streamed.body.frame()).await {
            Err(_) => panic!("export stalled"),
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                out.aborted = true;
                break;
            }
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    out.frames.push(data.len());
                    out.bytes.extend_from_slice(&data);
                }
            }
        }
    }
    out
}

async fn download(world: &World, path: &str, headers: &[(&str, &str)]) -> Download {
    drain(open(world, path, headers).await).await
}

// ---- fixtures -------------------------------------------------------------------------------

fn hex_blob(byte: u8, len: usize) -> String {
    format!("X'{}'", format!("{byte:02X}").repeat(len))
}

struct Fixture {
    world: World,
    tokens: Tokens,
    /// Every invented secret, as text (checked raw, hex, base64 and base64url).
    text_secrets: Vec<String>,
    /// Invented binary secrets (checked raw, hex, base64 and base64url).
    byte_secrets: Vec<Vec<u8>>,
    cookie: String,
}

async fn fixture() -> Fixture {
    let world = open_world(1000.0);
    world.unlock().await;
    let tokens = world.tokens();
    let live = world.live();
    let db = &live.db;
    let mut text_secrets: Vec<String> = [
        API_KEY,
        OAUTH_ACCESS,
        OAUTH_REFRESH,
        CLIENT_SECRET,
        TMDB_TOKEN,
        STATE_TOKEN,
        META_SECRET,
        URL_PASSWORD,
        URL_QUERY,
        IMAGE_MARK,
        PASSWORD,
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();

    // ---- the recovery key (rotated before the invented sync owner row exists)
    let recovery =
        kapi_store::sync_control::rotate_recovery_key(db, &world.app.state.vault, PASSWORD)
            .unwrap();
    text_secrets.push((*recovery).clone());

    // ---- events of every type, with secret-looking keys inside meta
    let event = |n: u32, kind: &str, ty: &str, source: &str, title: &str, at: &str| {
        Event::from_value(&json!({
            "id": format!("event-{n:06}"), "kind": kind, "type": ty, "source": source,
            "device_id": DEVICE, "dedup_key": format!("{source}:dedup-{n}"),
            "title": title, "subtitle": "Örnek Alt Başlık", "started_at": at,
            "duration_s": if kind == "span" { json!(30) } else { Value::Null },
            "meta": {"artist": "Örnek Grup", "api_key": META_SECRET, "nested": {"refresh_token": META_SECRET, "ok": 1}},
        }))
        .unwrap()
    };
    live.ingest
        .submit_events(&[
            event(
                1,
                "span",
                "listen",
                "lastfm",
                "=HYPERLINK(\"http://x.invalid\")",
                "2026-11-15T12:30:00Z",
            ),
            event(
                2,
                "instant",
                "watch",
                "trakt",
                "a,b \"quoted\"",
                "2026-11-15T13:30:00Z",
            ),
            event(
                3,
                "instant",
                "read",
                "hardcover",
                "+1 başlık",
                "2026-11-16T09:00:00Z",
            ),
            event(
                4,
                "span",
                "game",
                "steam",
                "-2 oyun",
                "2026-11-16T10:00:00Z",
            ),
            event(
                5,
                "instant",
                "achievement",
                "steam",
                "@başarı",
                "2026-11-16T11:00:00Z",
            ),
            event(
                6,
                "instant",
                "rating",
                "trakt",
                "Puan",
                "2026-11-16T12:00:00Z",
            ),
        ])
        .unwrap();
    live.ingest
        .upsert_usage(&[
            kapi_model::UsageHour::from_value(&json!({"hour": "2026-11-15T12:00:00Z", "kind": "app", "name": "Örnek Uygulama", "seconds": 300, "device_id": DEVICE, "source": "activitywatch"})).unwrap(),
            kapi_model::UsageHour::from_value(&json!({"hour": "2026-11-16T12:00:00Z", "kind": "domain", "name": "example.invalid", "seconds": 120, "device_id": DEVICE, "source": "activitywatch"})).unwrap(),
        ])
        .unwrap();

    // ---- secrets, source settings (even with credentials wrongly inside), source state
    db.set_secret("source:lastfm:api_key", API_KEY).unwrap();
    db.set_secret("source:trakt:oauth", OAUTH_ACCESS).unwrap();
    db.set_secret("source:trakt:refresh", OAUTH_REFRESH)
        .unwrap();
    db.set_secret("source:trakt:client_secret", CLIENT_SECRET)
        .unwrap();
    db.set_secret("media.tmdb.read_access_token", TMDB_TOKEN)
        .unwrap();
    db.transaction(|c| {
        c.put_setting_json(
            "source:lastfm",
            &json!({"enabled": true, "username": "ornek", "poll_seconds": 60,
                    "api_key": API_KEY, "backfill_on_first_enable": "days", "backfill_days": 7}),
        )?;
        c.put_setting_json(
            "source:activitywatch",
            &json!({"enabled": true, "poll_seconds": 5,
                    "base_url": format!("https://user:{URL_PASSWORD}@aw.example.invalid:5600/api?apikey={URL_QUERY}#frag")}),
        )?;
        c.put_setting_json(
            "source:trakt:state",
            &json!({"access_token": STATE_TOKEN, "cursor": "abc"}),
        )?;
        c.put_setting_json("media.config", &json!({"tmdb_enabled": true, "user_agent": "kapi/1"}))?;
        c.put_setting_json("timezone", &json!("Europe/Istanbul"))?;
        Ok(())
    })
    .unwrap();

    // ---- media cache with image bytes, snapshots, rules, pauses
    kapi_store::media::put(
        db,
        "tmdb:movie:1",
        &json!({"poster_url": "https://img.example.invalid/p.jpg"}),
        Some((IMAGE_MARK.as_bytes(), 100, 100)),
        0.0,
        kapi_model::Utc::MIN,
    )
    .unwrap();
    for sql in [
        "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation) VALUES ('superproductivity', 'task', 't1', '{\"title\":\"Görev\",\"done\":false}', 'g1')".to_owned(),
        "INSERT INTO store_rules (field, value_key, created_at) VALUES ('artist', 'gizli', '2026-11-15T12:00:00.000000Z')".to_owned(),
        "INSERT INTO pause_intervals (started_at, ended_at) VALUES ('2026-11-15T10:00:00.000000Z', '2026-11-15T11:00:00.000000Z')".to_owned(),
    ] {
        db.execute(&sql, []).unwrap();
    }

    // ---- sync material: keys, owner key, devices, outbox and packet bytes (all binary)
    let (sign, kx, cipher, nonce, owner, packet, payload) =
        (0xA1u8, 0xB2u8, 0xC3u8, 0xD4u8, 0xE5u8, 0xF6u8, 0x97u8);
    for sql in [
        format!("INSERT INTO sync_devices (device_id, sign_pk, kx_pk, role, status, admitted_revision) VALUES ('{DEVICE}-peer', {}, {}, 'desktop', 'active', 1)", hex_blob(sign, 32), hex_blob(kx, 32)),
        format!("INSERT INTO sync_keys (name, nonce, ciphertext, updated_at) VALUES ('epoch-1', {}, {}, '2026-11-15T12:00:00.000000Z')", hex_blob(nonce, 24), hex_blob(cipher, 48)),
        format!("INSERT INTO sync_owner (id, group_id, owner_pk, nonce, ciphertext, created_at) VALUES (1, 'g', {}, {}, {}, '2026-11-15T12:00:00.000000Z')", hex_blob(owner, 32), hex_blob(nonce, 24), hex_blob(owner, 48)),
        format!("INSERT INTO sync_trust_anchor (id, group_id, owner_pk, pinned_at) VALUES (1, 'g', {}, '2026-11-15T12:00:00.000000Z')", hex_blob(owner, 32)),
        format!("INSERT INTO sync_outbox (seq, op_id, type, version, class, payload, bytes, created_at) VALUES (1, 'op-1', 'event', 1, 'normal', {}, 64, '2026-11-15T12:00:00.000000Z')", hex_blob(payload, 64)),
        format!("INSERT INTO sync_packets (author, first_seq, last_seq, hash, prev_hash, header, packet, created_at) VALUES ('a', 1, 1, 'h1', 'h0', {}, {}, '2026-11-15T12:00:00.000000Z')", hex_blob(packet, 16), hex_blob(packet, 64)),
    ] {
        db.execute(&sql, []).unwrap();
    }
    let byte_secrets = vec![
        vec![sign; 32],
        vec![kx; 32],
        vec![cipher; 48],
        vec![nonce; 24],
        vec![owner; 32],
        vec![owner; 48],
        vec![packet; 16],
        vec![packet; 64],
        vec![payload; 64],
    ];

    // ---- recovery key, token plaintexts and their stored digests
    for token in [
        &tokens.read,
        &tokens.control,
        &tokens.admin,
        &tokens.private,
    ] {
        let plaintext = plain(token);
        text_secrets.push(format!("{:x}", Sha256::digest(plaintext.as_bytes())));
        text_secrets.push(plaintext);
    }
    let stored: Vec<String> = db
        .read(|c| c.all("SELECT hash FROM tokens", [], |r| r.get::<_, String>(0)))
        .unwrap();
    assert!(stored.len() >= 4);
    text_secrets.extend(stored);

    // ---- a panel session: its cookie and CSRF values must never be exported either
    let login = world
        .send(
            "POST",
            "/v1/panel/login",
            &[],
            Some(json!({"password": PASSWORD})),
        )
        .await;
    assert_eq!(login.status, 204);
    let cookies: Vec<String> = login
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let value = |name: &str| {
        cookies
            .iter()
            .find(|c| c.starts_with(&format!("{name}=")))
            .and_then(|c| c.split(';').next())
            .and_then(|c| c.split_once('='))
            .map(|(_, v)| v.to_owned())
            .unwrap()
    };
    let (session, csrf) = (value("kapi_session"), value("kapi_csrf"));
    let cookie = format!("kapi_session={session}; kapi_csrf={csrf}");
    text_secrets.push(session);
    text_secrets.push(csrf);
    Fixture {
        world,
        tokens,
        text_secrets,
        byte_secrets,
        cookie,
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The forms a leaked secret could take in an export: raw, hex, base64 (both alphabets).
fn forms(secret: &[u8]) -> Vec<(String, Vec<u8>)> {
    let std = base64::engine::general_purpose::STANDARD;
    let url = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    vec![
        ("raw".into(), secret.to_vec()),
        ("hex".into(), hex::encode(secret).into_bytes()),
        ("HEX".into(), hex::encode_upper(secret).into_bytes()),
        ("base64".into(), std.encode(secret).into_bytes()),
        ("base64url".into(), url.encode(secret).into_bytes()),
    ]
}

impl Fixture {
    fn assert_no_secret(&self, label: &str, output: &[u8]) {
        for secret in &self.text_secrets {
            for (form, needle) in forms(secret.as_bytes()) {
                assert!(
                    !find(output, &needle),
                    "{label}: secret `{}…` leaked as {form}",
                    &secret[..secret.len().min(12)]
                );
            }
        }
        for secret in &self.byte_secrets {
            for (form, needle) in forms(secret) {
                assert!(
                    !find(output, &needle),
                    "{label}: binary secret {:02x}… leaked as {form}",
                    secret[0]
                );
            }
        }
    }
}

// ---- the tests ------------------------------------------------------------------------------

#[tokio::test]
async fn ndjson_has_meta_counts_every_kind_and_an_end_line() {
    let f = fixture().await;
    let all = download(&f.world, "/v1/export", &bearer(&f.tokens.admin)).await;
    assert_eq!(all.status, 200);
    assert!(!all.aborted);
    assert_eq!(
        all.header("content-type"),
        "application/x-ndjson; charset=utf-8"
    );
    assert_eq!(all.header("cache-control"), "no-store");
    assert_eq!(
        all.header("content-disposition"),
        "attachment; filename=\"kapi-export-2026-11-15.ndjson\""
    );
    assert_eq!(all.header("x-content-type-options"), "nosniff");
    let lines = all.lines();
    let meta = &lines[0];
    assert_eq!(meta["type"], "meta");
    assert_eq!(meta["format"], "kapi-export");
    assert_eq!(meta["format_version"], 1);
    assert_eq!(meta["exported_at"], "2026-11-15T12:30:00.000000Z");
    assert_eq!(meta["timezone"], "Europe/Istanbul");
    assert!(meta["schema_version"].as_i64().unwrap() >= 17);
    assert!(meta["kapi_version"].as_str().is_some());
    let last = lines.last().unwrap();
    assert_eq!(last["type"], "end");

    let mut seen: BTreeMap<String, i64> = BTreeMap::new();
    for line in &lines[1..lines.len() - 1] {
        *seen
            .entry(line["type"].as_str().unwrap().to_owned())
            .or_default() += 1;
    }
    let counts = meta["counts"].as_object().unwrap();
    for kind in Kind::ALL {
        let expected = counts[kind.name()].as_i64().unwrap();
        assert_eq!(
            seen.get(kind.name()).copied().unwrap_or(0),
            expected,
            "{}",
            kind.name()
        );
    }
    assert_eq!(
        last["records"].as_i64().unwrap(),
        seen.values().sum::<i64>()
    );
    // the synthetic vault holds every kind
    for kind in [
        "event",
        "usage",
        "source",
        "setting",
        "view",
        "view_rule",
        "store_rule",
        "token",
        "pause",
        "media",
        "snapshot",
        "device",
        "sync_device",
    ] {
        assert!(seen.get(kind).copied().unwrap_or(0) > 0, "no {kind} record");
    }
    assert_eq!(seen["event"], 6);
    // events: all types, UTC timestamps, the secret-looking meta keys scrubbed
    let events: Vec<&Value> = lines.iter().filter(|l| l["type"] == "event").collect();
    let types: Vec<&str> = events
        .iter()
        .map(|e| e["event_type"].as_str().unwrap())
        .collect();
    for ty in ["listen", "watch", "read", "game", "achievement", "rating"] {
        assert!(types.contains(&ty), "{ty}");
    }
    for event in &events {
        for field in ["started_at", "created_at", "updated_at"] {
            let text = event[field].as_str().unwrap();
            assert!(text.ends_with('Z') && text.len() == 27, "{field}: {text}");
        }
        assert_eq!(event["meta"]["artist"], "Örnek Grup");
        assert!(event["meta"].get("api_key").is_none());
        assert!(event["meta"]["nested"].get("refresh_token").is_none());
        assert_eq!(event["meta"]["nested"]["ok"], 1);
        assert!(event.get("dedup_key").is_none());
    }
    // sources: the allow-listed settings only, the URL without credentials
    let source = |name: &str| {
        lines
            .iter()
            .find(|l| l["type"] == "source" && l["source"] == name)
            .unwrap_or_else(|| panic!("no source {name}"))
    };
    assert_eq!(
        source("lastfm")["settings"],
        json!({"enabled": true, "username": "ornek", "poll_seconds": 60, "backfill_on_first_enable": "days", "backfill_days": 7})
    );
    assert_eq!(
        source("activitywatch")["settings"]["base_url"],
        "https://aw.example.invalid:5600/api"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l["type"] == "source" && l["source"] == "trakt"),
        "`source:trakt:state` bookkeeping is not a source record"
    );
    // tokens: metadata only
    for token in lines.iter().filter(|l| l["type"] == "token") {
        assert!(token.get("hash").is_none());
        assert!(token["scopes"].is_array());
        assert!(token["name"].as_str().unwrap().starts_with("golden-"));
    }
    // devices: identity and role, no keys
    let peer = lines.iter().find(|l| l["type"] == "sync_device").unwrap();
    assert_eq!(peer["role"], "desktop");
    assert!(peer.get("sign_pk").is_none() && peer.get("kx_pk").is_none());
    // media: id and metadata, no image
    let media = lines.iter().find(|l| l["type"] == "media").unwrap();
    assert_eq!(
        media["metadata"]["poster_url"],
        "https://img.example.invalid/p.jpg"
    );
    assert!(media.get("image").is_none());
}

#[tokio::test]
async fn no_secret_appears_anywhere_in_any_format_kind_or_range() {
    let f = fixture().await;
    let auth = bearer(&f.tokens.admin);
    let cookie = [("cookie", f.cookie.as_str())];
    let mut outputs: Vec<(String, Vec<u8>)> = Vec::new();
    for (who, headers) in [("admin token", &auth[..]), ("panel session", &cookie[..])] {
        let ndjson = download(&f.world, "/v1/export", headers).await;
        assert_eq!(ndjson.status, 200, "{who}");
        // sanity: the export is not empty, so a clean search means something
        assert!(ndjson.text().contains("Örnek Alt Başlık"));
        outputs.push((format!("{who} ndjson"), ndjson.bytes));
        for kind in Kind::ALL {
            let csv = download(
                &f.world,
                &format!("/v1/export?format=csv&kind={}", kind.name()),
                headers,
            )
            .await;
            assert_eq!(csv.status, 200, "{who} {}", kind.name());
            outputs.push((format!("{who} csv {}", kind.name()), csv.bytes));
            let one = download(
                &f.world,
                &format!("/v1/export?kind={}", kind.name()),
                headers,
            )
            .await;
            assert_eq!(one.status, 200);
            outputs.push((format!("{who} ndjson {}", kind.name()), one.bytes));
        }
    }
    let ranged = download(
        &f.world,
        "/v1/export?start=2026-11-15T00:00:00Z&end=2026-11-30T00:00:00Z",
        &auth,
    )
    .await;
    outputs.push(("ranged".into(), ranged.bytes));
    assert!(outputs.len() > 40);
    for (label, bytes) in &outputs {
        f.assert_no_secret(label, bytes);
    }
    // the search itself works: a planted marker is found in every form
    let mut planted = b"x".to_vec();
    planted.extend_from_slice(API_KEY.as_bytes());
    assert!(find(&planted, API_KEY.as_bytes()));
    for (_, needle) in forms(b"abc") {
        let mut hay = b"zz".to_vec();
        hay.extend_from_slice(&needle);
        assert!(find(&hay, &needle));
    }
}

/// RFC 4180 reader for the tests (CRLF or LF rows, quoted cells with `""`).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            (true, '"') => quoted = false,
            (true, other) => cell.push(other),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut cell)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            (false, other) => cell.push(other),
        }
    }
    assert!(!quoted, "unterminated quote");
    assert!(cell.is_empty() && row.is_empty(), "missing final newline");
    rows
}

#[tokio::test]
async fn csv_per_kind_quotes_and_neutralizes_formulas() {
    let f = fixture().await;
    let auth = bearer(&f.tokens.admin);
    let nd = download(&f.world, "/v1/export", &auth).await.lines();
    for kind in Kind::ALL {
        let csv = download(
            &f.world,
            &format!("/v1/export?format=csv&kind={}", kind.name()),
            &auth,
        )
        .await;
        assert_eq!(csv.status, 200, "{}", kind.name());
        assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
        assert_eq!(
            csv.header("content-disposition"),
            format!(
                "attachment; filename=\"kapi-export-2026-11-15-{}.csv\"",
                kind.name()
            )
        );
        let text = csv.text();
        assert!(text.ends_with("\r\n"));
        let rows = parse_csv(&text);
        assert_eq!(rows[0], kind.columns(), "{} header", kind.name());
        let expected = nd.iter().filter(|l| l["type"] == kind.name()).count();
        assert_eq!(rows.len() - 1, expected, "{} rows", kind.name());
        assert!(
            rows.iter().all(|r| r.len() == rows[0].len()),
            "{} ragged",
            kind.name()
        );
    }
    let csv = download(&f.world, "/v1/export?format=csv&kind=event", &auth).await;
    let rows = parse_csv(&csv.text());
    let title = rows[0].iter().position(|c| c == "title").unwrap();
    let titles: Vec<&str> = rows[1..].iter().map(|r| r[title].as_str()).collect();
    assert!(
        titles.contains(&"'=HYPERLINK(\"http://x.invalid\")"),
        "{titles:?}"
    );
    assert!(titles.contains(&"a,b \"quoted\""));
    assert!(titles.contains(&"'+1 başlık"));
    assert!(titles.contains(&"'-2 oyun"));
    assert!(titles.contains(&"'@başarı"));
    // JSON cells are plain JSON text; numbers are not escaped
    let meta = rows[0].iter().position(|c| c == "meta").unwrap();
    assert!(
        rows[1][meta].starts_with('{') && serde_json::from_str::<Value>(&rows[1][meta]).is_ok()
    );
    let seconds = download(&f.world, "/v1/export?format=csv&kind=usage", &auth).await;
    let rows = parse_csv(&seconds.text());
    assert!(rows[1].contains(&"300".to_owned()) || rows[1].contains(&"120".to_owned()));
}

#[tokio::test]
async fn kind_and_range_filters() {
    let f = fixture().await;
    let auth = bearer(&f.tokens.admin);
    let events = download(&f.world, "/v1/export?kind=event", &auth)
        .await
        .lines();
    assert_eq!(events[0]["counts"], json!({"event": 6}));
    assert_eq!(events.len(), 6 + 2);
    assert!(events[1..7].iter().all(|l| l["type"] == "event"));
    // ordered by time, ascending
    let times: Vec<&str> = events[1..7]
        .iter()
        .map(|l| l["started_at"].as_str().unwrap())
        .collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]));
    // [start, end): the 16th is in, the 17th (end bound) is out
    let ranged = download(
        &f.world,
        "/v1/export?kind=event&start=2026-11-16T00:00:00Z&end=2026-11-16T11:00:00Z",
        &auth,
    )
    .await
    .lines();
    assert_eq!(ranged[0]["counts"], json!({"event": 2}));
    assert_eq!(ranged[0]["range"]["start"], "2026-11-16T00:00:00.000000Z");
    assert_eq!(ranged.len(), 4);
    // an offset instant means the same moment
    let offset = download(
        &f.world,
        "/v1/export?kind=event&start=2026-11-16T03:00:00%2B03:00&end=2026-11-16T11:00:00Z",
        &auth,
    )
    .await
    .lines();
    assert_eq!(offset[0]["counts"], json!({"event": 2}));
    // usage and pause obey the range too; configuration kinds ignore it
    let usage = download(
        &f.world,
        "/v1/export?kind=usage&start=2026-11-16T00:00:00Z",
        &auth,
    )
    .await
    .lines();
    assert_eq!(usage[0]["counts"], json!({"usage": 1}));
    let views = download(
        &f.world,
        "/v1/export?kind=view&start=2030-01-01T00:00:00Z",
        &auth,
    )
    .await
    .lines();
    assert!(views[0]["counts"]["view"].as_i64().unwrap() >= 2);
    // an empty range is a valid, empty export
    let none = download(
        &f.world,
        "/v1/export?kind=event&start=2030-01-01T00:00:00Z",
        &auth,
    )
    .await;
    assert_eq!(none.status, 200);
    assert_eq!(none.lines().len(), 2);
    let csv = download(
        &f.world,
        "/v1/export?format=csv&kind=event&start=2030-01-01T00:00:00Z",
        &auth,
    )
    .await;
    assert_eq!(parse_csv(&csv.text()).len(), 1, "header only");
}

#[tokio::test]
async fn invalid_input_is_400_with_its_code() {
    let f = fixture().await;
    let auth = bearer(&f.tokens.admin);
    for (query, code) in [
        ("format=xml", "EXPORT_FORMAT"),
        ("format=", "EXPORT_FORMAT"),
        ("format=CSV&kind=event", "EXPORT_FORMAT"),
        ("kind=nope", "EXPORT_KIND"),
        ("kind=", "EXPORT_KIND"),
        ("kind=events", "EXPORT_KIND"),
        ("format=csv", "EXPORT_KIND"),
        ("start=yesterday", "EXPORT_RANGE"),
        ("end=2026-11-15", "EXPORT_RANGE"),
        ("start=2026-11-15T00:00:00", "EXPORT_RANGE"),
        (
            "start=2026-11-16T00:00:00Z&end=2026-11-15T00:00:00Z",
            "EXPORT_RANGE",
        ),
        (
            "start=2026-11-16T00:00:00Z&end=2026-11-16T00:00:00Z",
            "EXPORT_RANGE",
        ),
    ] {
        let reply = f
            .world
            .send("GET", &format!("/v1/export?{query}"), &auth, None)
            .await;
        assert_eq!(reply.status, 400, "{query}");
        assert_eq!(reply.json()["code"], code, "{query}");
        assert!(reply.json()["detail"].is_string());
    }
    let long = "x".repeat(65);
    let reply = f
        .world
        .send("GET", &format!("/v1/export?kind={long}"), &auth, None)
        .await;
    assert_eq!(reply.status, 400);
    // the failed requests did not start (or leak) an export: the next one is accepted
    assert_eq!(
        download(&f.world, "/v1/export?kind=view", &auth)
            .await
            .status,
        200
    );
    let post = f.world.send("POST", "/v1/export", &auth, None).await;
    assert_eq!(post.status, 405);
    assert_eq!(post.header("allow").as_deref(), Some("GET"));
}

#[tokio::test]
async fn only_the_owner_may_export() {
    let f = fixture().await;
    let live = f.world.live();
    // an admin token bound to another view reads 404 like every owner-only route
    let private_admin = format!(
        "Bearer {}",
        f.world
            .app
            .state
            .tokens(&live)
            .create_token("golden-private-admin", &["admin"], &f.tokens.private_view)
            .unwrap()
    );
    for (who, headers, status) in [
        ("anonymous", vec![], 401),
        (
            "bogus token",
            vec![("authorization", "Bearer kapi_nope")],
            401,
        ),
        (
            "read token",
            vec![("authorization", f.tokens.read.as_str())],
            403,
        ),
        (
            "control token",
            vec![("authorization", f.tokens.control.as_str())],
            403,
        ),
        (
            "view token",
            vec![("authorization", f.tokens.private.as_str())],
            403,
        ),
        (
            "admin on a restricted view",
            vec![("authorization", private_admin.as_str())],
            404,
        ),
    ] {
        let reply = f.world.send("GET", "/v1/export", &headers, None).await;
        assert_eq!(reply.status, status, "{who}");
        assert!(reply.json()["code"].is_string(), "{who}");
        assert!(reply.header("content-disposition").is_none(), "{who}");
        assert!(reply.body.len() < 200, "{who}: only an error body");
    }
    // the public routes do not expose it
    assert_eq!(
        f.world
            .send("GET", "/public/export", &[], None)
            .await
            .status,
        404
    );
    // the owner session (panel cookie) and the admin token do
    assert_eq!(
        download(
            &f.world,
            "/v1/export?kind=view",
            &[("cookie", f.cookie.as_str())]
        )
        .await
        .status,
        200
    );
    assert_eq!(
        download(&f.world, "/v1/export?kind=view", &bearer(&f.tokens.admin))
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn a_locked_vault_is_503() {
    let world = open_world(1000.0);
    // never unlocked
    let reply = world.send("GET", "/v1/export", &[], None).await;
    assert_eq!(reply.status, 503);
    assert_eq!(reply.json()["code"], "LOCKED");
    world.unlock().await;
    let tokens = world.tokens();
    let lock = world
        .send("POST", "/v1/lock", &bearer(&tokens.control), None)
        .await;
    assert_eq!(lock.status, 204);
    let reply = world
        .send("GET", "/v1/export", &bearer(&tokens.admin), None)
        .await;
    assert_eq!(reply.status, 503);
}

/// `n` synthetic events through one SQL statement (fast; no ingest hooks).
fn fill_events(world: &World, n: u32) {
    let sql = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n}) \
         INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, title, subtitle, \
                             started_at, duration_s, ended_at, meta_json, created_at, updated_at) \
         SELECT printf('bulk-%07d', i), 'span', 'listen', 'lastfm', '{DEVICE}', 'lastfm:bulk-' || i, \
                'ck-' || i, 'Parça ' || i || ' — Örnek Şarkı Adı', 'Örnek Grup ' || (i % 97), \
                strftime('%Y-%m-%dT%H:%M:%S', 1600000000 + i * 40, 'unixepoch') || '.000000Z', 30, \
                strftime('%Y-%m-%dT%H:%M:%S', 1600000000 + i * 40 + 30, 'unixepoch') || '.000000Z', \
                '{{\"artist\":\"Örnek Grup ' || (i % 97) || '\",\"album\":\"Örnek Albüm\",\"track\":' || (i % 15) || '}}', \
                '2026-11-15T12:30:00.000000Z', '2026-11-15T12:30:00.000000Z' FROM n"
    );
    world.live().db.execute(&sql, []).unwrap();
}

async fn busy_then_free(world: &World, auth: &str) {
    // the producer of an abandoned export ends at its next send and frees the slot
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = world
            .send("GET", "/v1/export?kind=view", &bearer(auth), None)
            .await;
        if reply.status == 200 {
            return;
        }
        assert_eq!(reply.status, 409);
        assert!(Instant::now() < deadline, "the slot was never released");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn only_one_export_runs_at_a_time_and_a_disconnect_frees_the_slot() {
    let world = open_world(1000.0);
    world.unlock().await;
    let tokens = world.tokens();
    fill_events(&world, 4000);
    let auth = bearer(&tokens.admin);
    let mut first = open(&world, "/v1/export", &auth).await;
    assert_eq!(first.status, 200);
    // read one frame only; the bounded queue keeps the producer from finishing
    let frame = first
        .body
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert!(!frame.is_empty());
    tokio::time::sleep(Duration::from_millis(150)).await;
    let second = world.send("GET", "/v1/export?kind=view", &auth, None).await;
    assert_eq!(second.status, 409);
    assert_eq!(second.json()["code"], "EXPORT_BUSY");
    assert!(second.header("content-disposition").is_none());
    // the client goes away: the producer stops and the slot is free again
    drop(first);
    busy_then_free(&world, &tokens.admin).await;
}

#[tokio::test]
async fn the_per_minute_budget_answers_429_with_retry_after() {
    // no refill, so the bucket cannot recover during the test
    let world = World::with(Options {
        configure: Some(Box::new(|config| {
            config.export.burst = 2.0;
            config.export.rate = 0.0;
        })),
        ..Options::default()
    });
    world.unlock().await;
    let tokens = world.tokens();
    let auth = bearer(&tokens.admin);
    for _ in 0..2 {
        assert_eq!(
            download(&world, "/v1/export?kind=view", &auth).await.status,
            200
        );
    }
    let third = world.send("GET", "/v1/export?kind=view", &auth, None).await;
    assert_eq!(third.status, 429);
    assert_eq!(third.json()["code"], "RATE_LIMITED");
    assert!(third.header("retry-after").is_some());
    // rejected requests (auth, validation) never spend the budget
    let bad = world
        .send("GET", "/v1/export?format=xml", &auth, None)
        .await;
    assert_eq!(bad.status, 400);
    let anonymous = world.send("GET", "/v1/export", &[], None).await;
    assert_eq!(anonymous.status, 401);
}

#[tokio::test]
async fn revoking_the_token_aborts_a_running_export() {
    let world = open_world(1000.0);
    world.unlock().await;
    let tokens = world.tokens();
    fill_events(&world, 6000);
    let mut running = open(&world, "/v1/export", &bearer(&tokens.admin)).await;
    assert_eq!(running.status, 200);
    let first = running
        .body
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let live = world.live();
    assert!(world
        .app
        .state
        .tokens(&live)
        .revoke_token("golden-admin")
        .unwrap());
    // at most the chunks already queued arrive; then the body fails instead of finishing
    let mut total = first.len();
    let mut aborted = false;
    loop {
        match tokio::time::timeout(Duration::from_secs(10), running.body.frame()).await {
            Err(_) => panic!("stalled"),
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                aborted = true;
                break;
            }
            Ok(Some(Ok(frame))) => total += frame.into_data().map_or(0, |d| d.len()),
        }
    }
    assert!(
        aborted,
        "a revoked credential must not receive the rest of the data"
    );
    assert!(total < 600_000, "got {total} bytes of a ~1.2 MB export");
}

#[tokio::test]
async fn large_vault_streams_in_bounded_chunks() {
    let world = open_world(1000.0);
    world.unlock().await;
    let tokens = world.tokens();
    let rows: u32 = 150_000;
    let filled = Instant::now();
    fill_events(&world, rows);
    eprintln!("fixture: {rows} events in {:?}", filled.elapsed());
    let auth = bearer(&tokens.admin);

    // time to the first byte, while the export is still running
    let started = Instant::now();
    let mut streamed = open(&world, "/v1/export", &auth).await;
    assert_eq!(streamed.status, 200);
    let headers_after = started.elapsed();
    let first = streamed
        .body
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let first_byte = started.elapsed();
    assert!(String::from_utf8_lossy(&first).starts_with("{\"type\":\"meta\""));
    // generation is far from done: the slot is held and a second export is refused ...
    let second = world.send("GET", "/v1/export?kind=view", &auth, None).await;
    assert_eq!(
        second.status, 409,
        "the first byte must arrive before the export is finished"
    );
    // ... and a slow consumer does not make the producer run ahead: it is parked on a queue of
    // two chunks, so nothing close to the whole result is ever buffered
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut frames = vec![first.len()];
    let mut total = first.len();
    let mut lines = bytes_newlines(&first);
    loop {
        match streamed.body.frame().await {
            None => break,
            Some(Err(_)) => panic!("aborted"),
            Some(Ok(frame)) => {
                let data = frame.into_data().unwrap();
                frames.push(data.len());
                total += data.len();
                lines += bytes_newlines(&data);
            }
        }
    }
    let done = started.elapsed();
    let biggest = *frames.iter().max().unwrap();
    eprintln!(
        "export of {rows} events: headers {headers_after:?}, first byte {first_byte:?}, total {done:?}, \
         {total} bytes in {} frames (largest {biggest} bytes, mean {})",
        frames.len(),
        total / frames.len()
    );
    // meta + one line per event + the other (few) records + end
    assert!(lines >= rows as usize + 2);
    assert!(total > 30_000_000, "{total}");
    // a frame is whole pages (500 rows, about 250 KB here) up to ~64 KiB, never the result
    assert!(biggest < 1_500_000, "largest frame {biggest}");
    assert!(frames.len() > 200, "{} frames", frames.len());
    assert!(biggest * 20 < total);
    // and the finished export released its slot
    assert_eq!(
        download(&world, "/v1/export?kind=view", &auth).await.status,
        200
    );
}

fn bytes_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|b| **b == b'\n').count()
}
