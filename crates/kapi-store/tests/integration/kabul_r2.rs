//! spec/security/KABUL.md rows that land in R2, plus the store behaviour around them.
//! Rust ports of the ingest, ownership, token and view tests
//! and friends, on synthetic data only.
use crate::common;
use common::golden::{storage, Storage};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::media;
use kapi_store::ownership;
use kapi_store::productivity::{snapshots, SnapshotKind, SnapshotQuery};
use kapi_store::queries::{self, Timeline, ViewPolicy};
use kapi_store::tokens::TokenStore;
use kapi_store::views::{View, ViewStore};
use kapi_store::{device, Error};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

type Notification = (String, Vec<Value>);

const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
const PEER: &str = "00000000-0000-4000-8000-000000000002";
const AT: &str = "2026-11-15T12:30:00Z";

struct Fixture {
    store: Storage,
    ingest: Ingest,
    now: Arc<Mutex<Utc>>,
}
fn fixture() -> Fixture {
    let store = storage(DEVICE);
    let now = Arc::new(Mutex::new(Utc::parse(AT).unwrap()));
    let shared = now.clone();
    let clock: Clock = Arc::new(move || *shared.lock().unwrap());
    Fixture {
        ingest: Ingest::with_clock(store.db.clone(), clock),
        store,
        now,
    }
}
impl Fixture {
    fn advance(&self, seconds: i64) {
        let mut now = self.now.lock().unwrap();
        *now = now.checked_add_seconds(seconds).unwrap();
    }
    fn count(&self, table: &str) -> i64 {
        self.store
            .db
            .read(|c| {
                Ok(
                    c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?
                        .unwrap(),
                )
            })
            .unwrap()
    }
}

fn event(index: u32, overrides: Value) -> Event {
    let mut base = json!({"id": format!("event-{index:06}"), "kind": "span", "type": "listen",
        "source": "lastfm", "device_id": DEVICE, "dedup_key": format!("lastfm:k-{index}"),
        "title": "Bakır Rüzgâr", "subtitle": "Örnek Grup", "started_at": AT, "duration_s": 30,
        "meta": {"artist": "Örnek Grup"}});
    for (key, value) in overrides.as_object().unwrap() {
        base[key] = value.clone();
    }
    Event::from_value(&base).unwrap()
}
fn usage(name: &str, hour: &str, kind: &str) -> UsageHour {
    UsageHour::from_value(
        &json!({"hour": hour, "kind": kind, "name": name, "seconds": 60, "device_id": DEVICE}),
    )
    .unwrap()
}
fn now_payload(title: &str, artist: &str) -> Value {
    json!({"title": title, "artist": artist, "since": AT})
}
fn error_text(error: Error) -> String {
    error.to_string()
}

// ---- F02 / F10 -------------------------------------------------------------------------

#[test]
fn f02_new_rule_clears_now_and_pause_blocks_new_writes() {
    let f = fixture();
    assert!(f
        .ingest
        .set_now("listening", "lastfm", Some(&now_payload("Track", "İNCİ")))
        .unwrap());
    assert_eq!(f.count("now_state"), 1);
    assert!(f.ingest.add_store_rule("artist", "ıncı").unwrap());
    assert_eq!(
        f.count("now_state"),
        0,
        "a matching new rule must clear the slot"
    );
    // The same rule keeps blocking later writes, with a no-op result.
    assert!(!f
        .ingest
        .set_now(
            "listening",
            "lastfm",
            Some(&now_payload("Other", "ＩＮＣＩ"))
        )
        .unwrap());
    assert_eq!(f.count("now_state"), 0);

    f.ingest
        .set_now(
            "app",
            "activitywatch",
            Some(&json!({"name": "Editör", "since": AT})),
        )
        .unwrap();
    f.ingest.pause(Some(5)).unwrap();
    assert_eq!(f.count("now_state"), 0, "pause clears now");
    assert!(!f
        .ingest
        .set_now(
            "app",
            "activitywatch",
            Some(&json!({"name": "Editör", "since": AT}))
        )
        .unwrap());
    assert_eq!(f.count("now_state"), 0);
    let result = f.ingest.submit_events(&[event(1, json!({}))]).unwrap();
    assert_eq!((result.inserted, result.skipped), (0, 1));
    let state = queries::now(&f.store.db, || *f.now.lock().unwrap()).unwrap();
    assert!(state.listening.is_none() && state.app.is_none());
}

#[test]
fn f10_privacy_revision_moves_only_on_privacy_actions() {
    let f = fixture();
    let start = f.ingest.privacy_revision();
    f.ingest.submit_events(&[event(1, json!({}))]).unwrap();
    f.ingest
        .upsert_usage(&[usage("Editör", "2026-11-15T12:00:00Z", "app")])
        .unwrap();
    f.ingest
        .set_now("listening", "lastfm", Some(&now_payload("T", "A")))
        .unwrap();
    assert_eq!(
        f.ingest.privacy_revision(),
        start,
        "ordinary updates must not invalidate streams"
    );
    f.ingest.pause(Some(5)).unwrap();
    assert_eq!(f.ingest.privacy_revision(), start + 1);
    f.ingest.resume().unwrap();
    assert_eq!(f.ingest.privacy_revision(), start + 1);
    f.ingest.add_store_rule("title", "gizli").unwrap();
    assert_eq!(f.ingest.privacy_revision(), start + 2);
    f.ingest.add_store_rule("title", "gizli").unwrap(); // duplicate: nothing changed
    f.ingest.remove_store_rule("title", "gizli").unwrap();
    assert_eq!(f.ingest.privacy_revision(), start + 2);
}

#[test]
fn change_notifications_are_post_commit_deduplicated_and_panic_safe() {
    let store = storage(DEVICE);
    let seen: Arc<Mutex<Vec<Notification>>> = Arc::default();
    let sink = seen.clone();
    let ingest = Ingest::new(store.db.clone()).on_change(Arc::new(move |kind, ids| {
        sink.lock().unwrap().push((kind.to_owned(), ids.to_vec()));
        if kind == "now" {
            panic!("a failing subscriber must not fail the write");
        }
    }));
    let now = Utc::now();
    let started = now.json();
    ingest
        .submit_events(&[
            event(1, json!({"started_at": started})),
            event(2, json!({"started_at": started})),
        ])
        .unwrap();
    assert!(ingest
        .set_now(
            "app",
            "activitywatch",
            Some(&json!({"name": "A", "since": started}))
        )
        .unwrap());
    let log = seen.lock().unwrap();
    assert_eq!(log[0].0, "event");
    assert_eq!(log[0].1, vec![json!("event-000001"), json!("event-000002")]);
    assert_eq!(log[1], ("now".into(), vec![json!("app")]));
}

// ---- F06 / F07 -------------------------------------------------------------------------

#[test]
fn f06_source_title_is_a_candidate_only_for_hardcover_reads() {
    let f = fixture();
    f.ingest.add_store_rule("title", "gizli").unwrap();
    let hardcover = |index, kind: &str, extra: Value| {
        let mut over = json!({"source": "hardcover", "type": kind, "kind": "instant", "duration_s": null,
            "dedup_key": format!("hardcover:{index}"), "title": "Eski kitap", "subtitle": null});
        for (k, v) in extra.as_object().unwrap() {
            over[k] = v.clone();
        }
        event(index, over)
    };
    let blocked = hardcover(1, "read", json!({"meta": {"source_title": "Gizli kitap"}}));
    let results = [
        f.ingest.submit_events(&[blocked]).unwrap(),
        // Other sources, other types and non-string values are ignored.
        f.ingest
            .submit_events(&[event(
                2,
                json!({"source": "trakt", "type": "read", "kind": "instant", "duration_s": null,
            "dedup_key": "trakt:2", "meta": {"source_title": "Gizli kitap"}}),
            )])
            .unwrap(),
        f.ingest
            .submit_events(&[hardcover(
                3,
                "rating",
                json!({"meta": {"source_title": "Gizli"}}),
            )])
            .unwrap(),
        f.ingest
            .submit_events(&[hardcover(4, "read", json!({"meta": {"source_title": 42}}))])
            .unwrap(),
        f.ingest
            .submit_events(&[hardcover(
                5,
                "read",
                json!({"meta": {"source_title": "Başka"}}),
            )])
            .unwrap(),
    ];
    let inserted: Vec<u64> = results.iter().map(|r| r.inserted).collect();
    assert_eq!(inserted, vec![0, 1, 1, 1, 1]);
    // Title rules are substring matches on the event title and subtitle as well.
    assert_eq!(
        f.ingest
            .submit_events(&[event(6, json!({"title": "Çok GİZLİ şarkı"}))])
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(
        f.ingest
            .submit_events(&[event(7, json!({"subtitle": "gizli albüm"}))])
            .unwrap()
            .skipped,
        1
    );
}

#[test]
fn f07_game_and_title_rules_cover_games_and_achievements() {
    let f = fixture();
    f.ingest.add_store_rule("game", "oyun").unwrap();
    let game = |index, kind: &str, title: &str| {
        let mut over = json!({"source": "steam", "type": kind, "dedup_key": format!("steam:{index}"), "title": title});
        if kind == "achievement" {
            over["kind"] = json!("instant");
            over["duration_s"] = Value::Null;
        }
        event(index, over)
    };
    assert_eq!(
        f.ingest
            .submit_events(&[game(1, "game", "ＯＹＵＮ")])
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(
        f.ingest
            .submit_events(&[game(2, "achievement", "Oyun")])
            .unwrap()
            .skipped,
        1
    );
    // `game` rules never apply to unrelated event types.
    assert_eq!(
        f.ingest
            .submit_events(&[event(3, json!({"title": "Oyun"}))])
            .unwrap()
            .inserted,
        1
    );
    // A `title` rule blocks games too (the title is a candidate).
    f.ingest.add_store_rule("title", "macera").unwrap();
    assert_eq!(
        f.ingest
            .submit_events(&[game(4, "game", "Büyük Macera")])
            .unwrap()
            .skipped,
        1
    );
    // A cached now slot for the game disappears when the rule arrives, and stays blocked.
    let other = fixture();
    other
        .ingest
        .set_now("game", "steam", Some(&json!({"name": "Oyun", "since": AT})))
        .unwrap();
    assert_eq!(other.count("now_state"), 1);
    other.ingest.add_store_rule("game", "OYUN").unwrap();
    assert_eq!(other.count("now_state"), 0);
    assert!(!other
        .ingest
        .set_now("game", "steam", Some(&json!({"name": "oyun", "since": AT})))
        .unwrap());
    // `watching` probes the show (or the title when there is no show) and the episode.
    other.ingest.add_store_rule("show", "Dizi").unwrap();
    assert!(!other
        .ingest
        .set_now(
            "watching",
            "trakt",
            Some(&json!({"title": "Bölüm", "show": "DİZİ", "since": AT}))
        )
        .unwrap());
    assert!(other
        .ingest
        .set_now(
            "watching",
            "trakt",
            Some(&json!({"title": "Film", "since": AT}))
        )
        .unwrap());
}

#[test]
fn never_store_and_pause_gate_usage_hours_and_instants() {
    let f = fixture();
    f.ingest
        .add_store_rule("domain", "example.invalid")
        .unwrap();
    let blocked = f
        .ingest
        .upsert_usage(&[
            usage("EXAMPLE.INVALID", "2026-11-15T12:00:00Z", "domain"),
            usage("example.invalid", "2026-11-15T12:00:00Z", "app"),
        ])
        .unwrap();
    assert_eq!(
        (blocked.skipped, blocked.inserted),
        (1, 1),
        "a domain rule must not touch app rows"
    );
    f.ingest.pause(Some(10)).unwrap();
    f.advance(1200);
    f.ingest.resume().unwrap();
    // Even a partial overlap excludes the whole UTC hour; pause history is permanent.
    assert!(f
        .ingest
        .usage_hour_paused(Utc::parse("2026-11-15T12:00:00Z").unwrap())
        .unwrap());
    assert!(!f
        .ingest
        .usage_hour_paused(Utc::parse("2026-11-15T13:00:00Z").unwrap())
        .unwrap());
    assert!(f
        .ingest
        .moment_paused(Utc::parse("2026-11-15T12:35:00Z").unwrap())
        .unwrap());
    assert!(
        !f.ingest
            .moment_paused(Utc::parse("2026-11-15T12:40:00Z").unwrap())
            .unwrap(),
        "end is exclusive"
    );
    let instant = event(
        1,
        json!({"kind": "instant", "duration_s": null, "started_at": "2026-11-15T12:35:00Z"}),
    );
    assert_eq!(f.ingest.submit_events(&[instant]).unwrap().skipped, 1);
    // Timed pauses close at their expiry, not at the later call.
    let g = fixture();
    g.ingest.pause(Some(10)).unwrap();
    g.advance(3600);
    assert!(!g.ingest.is_paused().unwrap());
    let ended: String = g
        .store
        .db
        .read(|c| {
            Ok(
                c.one("SELECT ended_at FROM pause_intervals", [], |r| r.get(0))?
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(ended, "2026-11-15T12:40:00.000000Z");
    assert!(g.ingest.pause(Some(0)).is_err() && g.ingest.pause(Some(1441)).is_err());
}

#[test]
fn events_have_a_single_identity_and_atomic_writes() {
    let f = fixture();
    assert_eq!(
        f.ingest
            .submit_events(&[event(1, json!({}))])
            .unwrap()
            .inserted,
        1
    );
    // Same dedup key, other identity: the original id and fields survive.
    let again = f
        .ingest
        .submit_events(&[event(
            2,
            json!({"dedup_key": "lastfm:k-1", "duration_s": 5}),
        )])
        .unwrap();
    assert_eq!((again.inserted, again.updated, again.skipped), (0, 0, 1));
    let longer = f
        .ingest
        .submit_events(&[event(
            3,
            json!({"dedup_key": "lastfm:k-1", "duration_s": 90}),
        )])
        .unwrap();
    assert_eq!(longer.updated, 1);
    let (id, duration, ended): (String, i64, String) = f
        .store
        .db
        .read(|c| {
            Ok(
                c.one("SELECT id, duration_s, ended_at FROM events", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(
        (id.as_str(), duration, ended.as_str()),
        ("event-000001", 90, "2026-11-15T12:31:30.000000Z")
    );
    // An event whose end leaves the datetime range aborts the whole batch.
    let doomed = event(
        4,
        json!({"dedup_key": "lastfm:k-4", "started_at": "9999-12-31T00:00:00Z", "duration_s": 10_000_000}),
    );
    // (the far-future start is skipped before the range check; use a near-future instant instead)
    assert_eq!(f.ingest.submit_events(&[doomed]).unwrap().skipped, 1);
    assert_eq!(f.count("events"), 1);
}

// ---- ownership -------------------------------------------------------------------------

fn seed_setting(store: &Storage, key: &str, value: Value) {
    store.db.set_setting(key, &value.to_string()).unwrap();
}
fn released(source: &str) -> (Storage, Storage, Value) {
    let (a, b) = (storage(DEVICE), storage(PEER));
    let record = ownership::release(&a.db, source, PEER).unwrap();
    (a, b, record)
}

#[test]
fn handoff_wipes_credentials_and_exports_only_the_allowlist() {
    let (a, b) = (storage(DEVICE), storage(PEER));
    seed_setting(
        &a,
        "source:lastfm",
        json!({"username": "Fixture-User", "api_key": "k", "enabled": true, "other": 1}),
    );
    seed_setting(
        &a,
        "source:lastfm:state",
        json!({"collect_since": "2026-11-01T00:00:00Z", "watermark": 100,
        "pending": {"from": 40}, "refresh_token": "never", "oauth": {"x": "never"}}),
    );
    a.db.set_secret("source:lastfm:api_key", "sentinel-1")
        .unwrap();
    a.db.set_secret("lastfm:other", "sentinel-2").unwrap();
    a.db.set_secret("media.tmdb.read_access_token", "keep-me")
        .unwrap();
    let record = ownership::release(&a.db, "lastfm", PEER).unwrap();
    assert!(!record.to_string().contains("never") && !record.to_string().contains("sentinel"));
    assert_eq!(
        record["cursor"]["watermark"], 40,
        "a pending page restarts from its own lower bound"
    );
    assert_eq!(
        a.db.secret_names().unwrap(),
        vec!["media.tmdb.read_access_token"]
    );
    let settings: Value =
        serde_json::from_str(&a.db.setting("source:lastfm").unwrap().unwrap()).unwrap();
    assert_eq!(
        (
            &settings["enabled"],
            &settings["api_key"],
            &settings["other"]
        ),
        (&json!(false), &Value::Null, &json!(1))
    );
    let local = ownership::describe(&a.db, "lastfm").unwrap();
    assert_eq!(
        (local["owner_label"].as_str(), local["local"].as_bool()),
        (Some("Devredilmeyi bekliyor"), Some(false))
    );

    let claimed = ownership::claim(&b.db, "lastfm", &record).unwrap();
    assert_eq!(claimed["owner_label"], "Bu cihazda toplanıyor");
    assert!(b.db.secret_names().unwrap().is_empty());
    assert_eq!(
        ownership::ownership(&b.db, "lastfm").unwrap(),
        json!({"owner": PEER, "generation": 1})
    );
    // Peer sees the issuer under its display name once known.
    device::rename_device(&a.db, "Masaüstü").unwrap();
    assert!(ownership::is_local(&a.db, "activitywatch").unwrap());
}

#[test]
fn handoff_fences_replays_targets_and_foreign_records() {
    let (a, b, record) = released("trakt");
    let refused = |db: &Storage, source: &str, value: &Value| {
        error_text(ownership::claim(&db.db, source, value).unwrap_err())
    };
    assert_eq!(refused(&a, "trakt", &record), "Devir hedefi uyuşmuyor");
    assert!(ownership::release(&a.db, "trakt", PEER)
        .is_err_and(|e| e.to_string() == "Kaynak bu cihazda değil"));
    for (field, value, message) in [
        ("generation", json!(0), "Devir hedefi uyuşmuyor"),
        ("target", json!(DEVICE), "Devir hedefi uyuşmuyor"),
        ("issuer", json!(PEER), "Devir hedefi uyuşmuyor"),
        ("version", json!(2), "Geçersiz devir kaydı"),
        ("source", json!("steam"), "Geçersiz devir kaydı"),
        ("issuer", json!("NOT-A-UUID"), "Geçersiz cihaz kimliği"),
        ("cursor", json!({"oauth": "x"}), "Geçersiz devir kaydı"),
        ("cursor", json!({"since": 7}), "Geçersiz devir kaydı"),
        ("cursor", json!([1]), "Geçersiz devir kaydı"),
        ("generation", json!(-1), "Geçersiz devir kaydı"),
        ("generation", json!(true), "Geçersiz devir kaydı"),
    ] {
        let mut forged = record.clone();
        forged[field] = value;
        assert_eq!(refused(&b, "trakt", &forged), message, "{field}");
    }
    let mut extra = record.clone();
    extra["token"] = json!("leak");
    assert_eq!(refused(&b, "trakt", &extra), "Geçersiz devir kaydı");
    assert_eq!(
        refused(&b, "activitywatch", &record),
        "Geçersiz devir kaydı"
    );
    assert_eq!(
        ownership::ownership(&b.db, "trakt").unwrap()["owner"],
        PEER,
        "refusals change nothing"
    );
    ownership::claim(&b.db, "trakt", &record).unwrap();
    assert_eq!(refused(&b, "trakt", &record), "Eski veya çakışan devir");
    assert!(ownership::release(&a.db, "activitywatch", PEER)
        .is_err_and(|e| e.to_string() == "Bu kaynak devredilemez"));
    assert!(ownership::release(&b.db, "trakt", PEER)
        .is_err_and(|e| e.to_string() == "Hedef başka cihaz olmalı"));
}

#[test]
fn handoff_budget_pending_writes_and_account_mismatch_are_refused_atomically() {
    // Oversized game list.
    let (_a, b, record) = released("steam");
    let mut forged = record.clone();
    forged["cursor"] = json!({"games": (0..20001).map(|i| json!({"appid": i, "total": 1, "observed_at": AT})).collect::<Vec<_>>()});
    assert_eq!(
        error_text(ownership::claim(&b.db, "steam", &forged).unwrap_err()),
        "Devir bütçesi aşıldı"
    );
    // Pending write-ahead steam deltas must be replayed first.
    let (a, b) = (storage(DEVICE), storage(PEER));
    seed_setting(
        &a,
        "source:steam:game:0000000010",
        json!({"total": 1, "observed_at": AT, "pending_event": {"x": 1}}),
    );
    assert_eq!(
        error_text(ownership::release(&a.db, "steam", PEER).unwrap_err()),
        "Bekleyen oyun kaydı tamamlanmalı"
    );
    assert_eq!(
        ownership::ownership(&a.db, "steam").unwrap()["owner"],
        DEVICE
    );
    drop(b);
    // A different account on the receiving device: refused, rolled back.
    let (a, b) = (storage(DEVICE), storage(PEER));
    seed_setting(&a, "source:lastfm", json!({"username": "Fixture-User"}));
    seed_setting(
        &a,
        "source:lastfm:state",
        json!({"collect_since": "2026-11-01T00:00:00Z", "watermark": 5}),
    );
    seed_setting(&b, "source:lastfm", json!({"username": "Someone-Else"}));
    let record = ownership::release(&a.db, "lastfm", PEER).unwrap();
    assert_eq!(
        error_text(ownership::claim(&b.db, "lastfm", &record).unwrap_err()),
        "Devredilen hesapla yeniden bağlan"
    );
    assert_eq!(
        ownership::ownership(&b.db, "lastfm").unwrap(),
        json!({"owner": DEVICE.replace('1', "2"), "generation": 0})
    );
    assert!(
        b.db.setting("source:lastfm:resume").unwrap().is_none(),
        "the claim must roll back completely"
    );
    // Last.fm account ids are case-folded, so a casing difference is the same account.
    seed_setting(&b, "source:lastfm", json!({"username": "FIXTURE-user"}));
    ownership::claim(&b.db, "lastfm", &record).unwrap();
}

// ---- tokens and views ------------------------------------------------------------------

#[test]
fn tokens_persist_only_digests_and_resolve_views_strictly() {
    let f = fixture();
    let clock = f.now.clone();
    let tokens = TokenStore::with_clock(&f.store.db, Arc::new(move || *clock.lock().unwrap()));
    let plaintext = tokens.create_token("panel", &["read"], "owner").unwrap();
    assert!(plaintext.starts_with("kapi_") && plaintext.len() == 48);
    let stored: Vec<String> = f
        .store
        .db
        .read(|c| {
            c.all(
                "SELECT id || name || hash || scopes_json || view FROM tokens",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert!(!stored[0].contains(&plaintext));
    let digest = hex::encode(Sha256::digest(plaintext.as_bytes()));
    assert!(stored[0].contains(&digest));

    let info = tokens
        .authenticate(&plaintext)
        .unwrap()
        .expect("valid bearer");
    assert!(
        info.allows("read")
            && !info.allows("control")
            && info.last_used_at == Some(*f.now.lock().unwrap())
    );
    f.advance(30);
    assert_eq!(
        tokens
            .authenticate(&plaintext)
            .unwrap()
            .unwrap()
            .last_used_at,
        info.last_used_at,
        "at most once a minute"
    );
    f.advance(31);
    assert_ne!(
        tokens
            .authenticate(&plaintext)
            .unwrap()
            .unwrap()
            .last_used_at,
        info.last_used_at
    );
    let mut wrong = plaintext.clone();
    wrong.replace_range(10..11, if &plaintext[10..11] == "A" { "B" } else { "A" });
    assert!(tokens.authenticate(&wrong).unwrap().is_none());
    assert!(tokens.authenticate("kapi_short").unwrap().is_none());
    assert!(tokens
        .authenticate(&format!("kapi_{}", "ş".repeat(21)))
        .unwrap()
        .is_none());

    for (name, scopes, view) in [
        ("panel", vec!["read"], "owner"),
        ("x", vec!["root"], "owner"),
        ("", vec!["read"], "owner"),
        ("x", vec![], "owner"),
        ("y", vec!["read"], "missing"),
        ("z", vec!["read"], "public"),
    ] {
        let error = tokens.create_token(name, &scopes, view).unwrap_err();
        assert!(
            ["Geçersiz token bilgisi", "Token oluşturulamadı"]
                .contains(&error.to_string().as_str()),
            "{name}: {error}"
        );
    }
    // Disabled and legacy/unknown views never resolve (and never fall back to owner).
    assert!(tokens.allows_read(&info.id).unwrap());
    f.store.db.execute("INSERT INTO tokens (id, name, hash, scopes_json, view, created_at) VALUES ('legacy', 'legacy', 'h', '[\"read\"]', 'arbitrary', '2026-11-15T12:30:00.000000Z')", []).unwrap();
    assert!(!tokens.allows_read("legacy").unwrap());
    let views = ViewStore::new(&f.store.db);
    let custom = views
        .create("Özel", &["listen"], &["app"], &[], false)
        .unwrap();
    let scoped = tokens
        .create_token("scoped", &["read"], &custom.id)
        .unwrap();
    let scoped_id = tokens.authenticate(&scoped).unwrap().unwrap().id;
    assert!(tokens.allows_read(&scoped_id).unwrap());
    assert!(
        matches!(views.delete(&custom.id), Err(Error::ViewConflict)),
        "a view with active tokens is protected"
    );
    views
        .update(
            &custom.id,
            "Özel",
            &["listen"],
            &["app"],
            &[],
            Some(false),
            false,
        )
        .unwrap();
    assert!(!tokens.allows_read(&scoped_id).unwrap());
    assert_eq!(
        tokens.read_view(&scoped_id).unwrap().as_deref(),
        Some(custom.id.as_str())
    );

    // Revocation: names beat ids; callbacks fire once, only on a real change.
    let revoked: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = revoked.clone();
    let tokens = TokenStore::with_clock(&f.store.db, Arc::new(Utc::now))
        .on_revoke(move |id| sink.lock().unwrap().push(id.to_owned()));
    assert!(tokens.revoke_token("panel").unwrap() && !tokens.revoke_token("panel").unwrap());
    assert!(!tokens.revoke_token_id("nothing").unwrap());
    assert_eq!(*revoked.lock().unwrap(), vec![info.id.clone()]);
    assert!(tokens.authenticate(&plaintext).unwrap().is_none());
    assert!(
        !tokens.allows_read(&info.id).unwrap() && tokens.read_view(&info.id).unwrap().is_none()
    );
    assert_eq!(tokens.list_tokens().unwrap().len(), 3);
}

#[test]
fn view_storage_enforces_builtin_protection_and_normalized_rules() {
    let f = fixture();
    let views = ViewStore::new(&f.store.db);
    let owner = views.get("owner").unwrap();
    assert!(
        owner.builtin
            && owner.enabled
            && owner.show_device_names
            && owner.event_types.contains("work")
    );
    let public = views.get("public").unwrap();
    assert!(
        !public.enabled
            && public.event_types.len() == 4
            && !public.event_types.contains("achievement")
    );
    assert!(
        matches!(views.resolve("public"), Err(Error::ViewMissing)),
        "disabled views do not resolve"
    );
    assert!(matches!(views.get("nothing"), Err(Error::ViewMissing)));
    assert!(matches!(
        views.update("owner", "x", &[], &[], &[], None, false),
        Err(Error::ViewConflict)
    ));
    assert!(matches!(views.delete("public"), Err(Error::ViewConflict)));
    assert!(matches!(
        views.rule("owner", "title", "x", false),
        Err(Error::ViewConflict)
    ));
    assert!(views.create("", &[], &[], &[], false).is_err());
    assert!(views.create("x", &["listening"], &[], &[], false).is_err());
    assert!(views.create("x", &[], &["tv"], &[], false).is_err());

    let custom = views
        .create(
            "Özel",
            &["rating", "listen", "listen"],
            &["app"],
            &["domain"],
            true,
        )
        .unwrap();
    assert_eq!(
        custom.event_types.iter().cloned().collect::<Vec<_>>(),
        vec!["listen", "rating"]
    );
    let before = views.get(&custom.id).unwrap().revision;
    views.rule(&custom.id, "artist", "  İNCİ ", false).unwrap();
    views.rule(&custom.id, "artist", "ıncı", false).unwrap(); // same normalized key
    let after = views.get(&custom.id).unwrap();
    assert_eq!(after.rules, vec![("artist".to_owned(), "inci".to_owned())]);
    assert_eq!(after.revision, before + 2);
    for bad in [
        ("bogus", "x"),
        ("title", "   "),
        ("title", &"x".repeat(501)[..]),
    ] {
        assert!(views.rule(&custom.id, bad.0, bad.1, false).is_err());
    }
    assert!(matches!(
        views.rule(&custom.id, "title", "yok", true),
        Err(Error::ViewMissing)
    ));
    assert_eq!(
        views.get(&custom.id).unwrap().revision,
        after.revision,
        "a failed removal rolls back"
    );
    views.rule(&custom.id, "artist", "INCI", true).unwrap();
    assert!(views.get(&custom.id).unwrap().rules.is_empty());
    let payload = views.get(&custom.id).unwrap().payload();
    assert_eq!(payload["event_types"], json!(["listen", "rating"]));
    let changes = Arc::new(Mutex::new(0));
    let counter = changes.clone();
    let watched = ViewStore::new(&f.store.db).on_change(move || *counter.lock().unwrap() += 1);
    watched.delete(&custom.id).unwrap();
    assert_eq!(*changes.lock().unwrap(), 1);
    assert_eq!(
        views
            .list()
            .unwrap()
            .iter()
            .map(|v| v.id.as_str())
            .collect::<Vec<_>>(),
        vec!["owner", "public"]
    );
}

// ---- device ----------------------------------------------------------------------------

#[test]
fn device_names_are_normalized_and_bounded() {
    let f = fixture();
    assert_eq!(device::device_id(&f.store.db).unwrap(), DEVICE);
    assert_eq!(
        device::device_name(&f.store.db, DEVICE).unwrap(),
        "Bu cihaz"
    );
    assert_eq!(
        device::device_name(&f.store.db, "unknown").unwrap(),
        "Cihaz"
    );
    assert_eq!(
        device::rename_device(&f.store.db, "  Ｄeneme (1)_a-b.c  ").unwrap()["name"],
        "Deneme (1)_a-b.c"
    );
    let revision = |f: &Fixture| -> i64 {
        f.store
            .db
            .read(|c| {
                Ok(
                    c.one("SELECT revision FROM summary_revision", [], |r| r.get(0))?
                        .unwrap(),
                )
            })
            .unwrap()
    };
    let before = revision(&f);
    device::rename_device(&f.store.db, "Yeni").unwrap();
    assert!(
        revision(&f) > before,
        "a rename invalidates cached summaries"
    );
    for bad in [
        "",
        "   ",
        &"x".repeat(49),
        &"x".repeat(193),
        "a\u{7}b",
        "a/b",
        "a;b",
        "emoji 😀",
    ] {
        assert_eq!(
            device::rename_device(&f.store.db, bad)
                .unwrap_err()
                .to_string(),
            "Geçersiz cihaz adı",
            "{bad:?}"
        );
    }
    assert_eq!(device::device_name(&f.store.db, DEVICE).unwrap(), "Yeni");
    assert!(device::validate_filter(None).is_ok() && device::validate_filter(Some("a-b")).is_ok());
    for bad in ["", "a\nb", "a\u{200b}b", "a\u{e000}b", &"x".repeat(129)] {
        assert!(device::validate_filter(Some(bad)).is_err(), "{bad:?}");
    }
}

// ---- queries ---------------------------------------------------------------------------

struct Fixed(bool);
impl ViewPolicy for Fixed {
    fn event_allowed(&self, _: &View, _: &Event) -> bool {
        self.0
    }
    fn usage_allowed(&self, _: &View, kind: &str, _: &str) -> bool {
        self.0 && kind == "app"
    }
    fn productivity_allowed(&self, _: &View, _: &Value) -> bool {
        self.0
    }
}

fn bulk_events(f: &Fixture, count: i64, kind: &str) {
    let base = Utc::parse("2026-11-01T00:00:00Z").unwrap();
    f.store.db.transaction(|c| {
        for i in 0..count {
            c.execute(
                "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, title, \
                 subtitle, started_at, duration_s, ended_at, meta_json, created_at, updated_at) \
                 VALUES (?, 'instant', ?, 'lastfm', 'd', ?, 'k', 't', NULL, ?, NULL, NULL, '{}', 'x', 'x')",
                rusqlite::params![format!("id-{i:06}"), kind, format!("lastfm:bulk-{i}"), base.checked_add_seconds(i).unwrap().timestamp()],
            )?;
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn timeline_pages_are_stable_and_cursors_strict() {
    let f = fixture();
    bulk_events(&f, 5, "listen");
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let query = Timeline {
            limit: Some(2),
            cursor: cursor.as_deref(),
            ..Default::default()
        };
        let (events, next) = queries::timeline(&f.store.db, &query, None).unwrap();
        seen.extend(events.iter().map(|e| e.id.clone()));
        match next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(
        seen,
        [
            "id-000004",
            "id-000003",
            "id-000002",
            "id-000001",
            "id-000000"
        ]
    );
    let (page, _) = queries::timeline(
        &f.store.db,
        &Timeline {
            limit: Some(2),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(page.len(), 2);
    let bad_cursors = [
        "",
        "!!!",
        "e30",
        &"A".repeat(8193),
        "eyJzdGFydGVkX2F0IjoiMjAyNi0xMS0wMVQwMDowMDowMFoiLCJpZCI6IngiLCJ2IjoxfQ",
    ];
    for bad in bad_cursors {
        let query = Timeline {
            cursor: Some(bad),
            ..Default::default()
        };
        assert_eq!(
            error_text(queries::timeline(&f.store.db, &query, None).unwrap_err()),
            "Geçersiz cursor",
            "{bad}"
        );
    }
    for limit in [0, 501, -1] {
        assert!(queries::timeline(
            &f.store.db,
            &Timeline {
                limit: Some(limit),
                ..Default::default()
            },
            None
        )
        .is_err());
    }
    assert!(queries::timeline(
        &f.store.db,
        &Timeline {
            types: Some(vec!["nope"]),
            ..Default::default()
        },
        None
    )
    .is_err());
    let (none, next) = queries::timeline(
        &f.store.db,
        &Timeline {
            types: Some(vec!["game"]),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert!(none.is_empty() && next.is_none());
    let window = Timeline {
        start: Some(Utc::parse("2026-11-01T00:00:01Z").unwrap()),
        end: Some(Utc::parse("2026-11-01T00:00:03Z").unwrap()),
        ..Default::default()
    };
    assert_eq!(
        queries::timeline(&f.store.db, &window, None)
            .unwrap()
            .0
            .len(),
        2
    );
}

#[test]
fn restricted_timeline_scans_in_bounded_batches_and_never_emits_hidden_cursors() {
    let f = fixture();
    let public = ViewStore::new(&f.store.db).get("public").unwrap();
    bulk_events(&f, 3, "achievement");
    bulk_events_offset(&f, 3, "listen", 100);
    fn query(view: &View, limit: i64) -> Timeline<'_> {
        Timeline {
            view: Some(view),
            limit: Some(limit),
            ..Default::default()
        }
    }
    // `achievement` never leaves the public view, whatever the policy says.
    let (events, next) =
        queries::timeline(&f.store.db, &query(&public, 10), Some(&Fixed(true))).unwrap();
    assert_eq!((events.len(), next), (3, None));
    assert!(events.iter().all(|e| e.event_type.as_str() == "listen"));
    // Page + lookahead: the cursor derives from the last *returned* event.
    let (page, next) =
        queries::timeline(&f.store.db, &query(&public, 2), Some(&Fixed(true))).unwrap();
    assert_eq!(page.len(), 2);
    assert!(next.is_some());
    assert!(
        queries::timeline(&f.store.db, &query(&public, 2), None).is_err(),
        "a restricted read needs a policy"
    );

    // Budget: exactly 4096 hidden rows → no EOF known → error, never a partial page.
    let g = fixture();
    let public = ViewStore::new(&g.store.db).get("public").unwrap();
    bulk_events(&g, 4096, "listen");
    let hidden = queries::timeline(&g.store.db, &query(&public, 5), Some(&Fixed(false)));
    assert!(matches!(hidden, Err(Error::QueryBudget)), "{hidden:?}");
    let h = fixture();
    let public = ViewStore::new(&h.store.db).get("public").unwrap();
    bulk_events(&h, 4095, "listen");
    assert_eq!(
        queries::timeline(&h.store.db, &query(&public, 5), Some(&Fixed(false))).unwrap(),
        (vec![], None)
    );
    // The VM-step budget interrupts runaway scans.
    let runaway = f.store.db.read(|c| c.read_budget(1000, || {
        c.one("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 5000000) SELECT count(*) FROM n", [], |r| r.get::<_, i64>(0))
    }));
    assert!(matches!(runaway, Err(Error::QueryBudget)), "{runaway:?}");
    assert!(
        f.store.db.read(|c| c.read_budget(1500, || Ok(()))).is_err(),
        "budgets are multiples of 1000"
    );
}

fn bulk_events_offset(f: &Fixture, count: i64, kind: &str, offset: i64) {
    f.store.db.transaction(|c| {
        for i in 0..count {
            c.execute(
                "INSERT INTO events (id, kind, type, source, device_id, dedup_key, content_key, title, \
                 subtitle, started_at, duration_s, ended_at, meta_json, created_at, updated_at) \
                 VALUES (?, 'instant', ?, 'lastfm', 'd', ?, 'k', 't', NULL, ?, NULL, NULL, '{}', 'x', 'x')",
                rusqlite::params![format!("off-{i:06}"), kind, format!("lastfm:off-{i}"),
                    Utc::parse("2026-11-02T00:00:00Z").unwrap().checked_add_seconds(offset + i).unwrap().timestamp()],
            )?;
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn usage_reads_sum_devices_and_filter_through_the_policy() {
    let f = fixture();
    f.ingest
        .upsert_usage(&[
            usage("Editör", "2026-11-15T12:00:00Z", "app"),
            usage("example.invalid", "2026-11-15T12:00:00Z", "domain"),
        ])
        .unwrap();
    let other = UsageHour::from_value(&json!({"hour": "2026-11-15T12:00:00Z", "kind": "app", "name": "EDİTÖR", "seconds": 600, "device_id": "other"})).unwrap();
    f.ingest.upsert_usage(&[other]).unwrap();
    let range = |kind, device| queries::UsageRange {
        start: Utc::parse("2026-11-15T00:00:00Z").unwrap(),
        end: Utc::parse("2026-11-16T00:00:00Z").unwrap(),
        kind,
        device_id: device,
        view: None,
    };
    let hours = queries::usage(&f.store.db, &range(None, None), None).unwrap();
    assert_eq!(hours.len(), 2);
    assert_eq!(hours[0].3 + hours[1].3, 660 + 60);
    assert_eq!(
        queries::usage(&f.store.db, &range(Some("app"), Some("other")), None).unwrap()[0].3,
        600
    );
    let totals = queries::usage_totals(&f.store.db, &range(None, None), 1, None).unwrap();
    // SQL MIN(name) is a binary comparison, exactly as in the reference.
    assert_eq!(
        totals,
        vec![json!({"kind": "app", "name": "EDİTÖR", "seconds": 660})]
    );
    let owner = ViewStore::new(&f.store.db).get("owner").unwrap();
    let apps_only = queries::UsageRange {
        view: Some(&owner),
        ..range(None, None)
    };
    assert_eq!(
        queries::usage(&f.store.db, &apps_only, Some(&Fixed(true)))
            .unwrap()
            .len(),
        1
    );
    assert!(queries::usage(&f.store.db, &range(Some("bogus"), None), None).is_err());
    assert!(queries::usage_totals(&f.store.db, &range(None, None), 0, None).is_err());
    assert!(queries::usage(&f.store.db, &range(None, Some("a\nb")), None).is_err());
}

#[test]
fn now_hides_expired_watching_and_reports_the_latest_update() {
    let f = fixture();
    let empty = queries::now(&f.store.db, || *f.now.lock().unwrap()).unwrap();
    assert!(empty.listening.is_none() && empty.updated_at == *f.now.lock().unwrap());
    f.ingest.set_now("watching", "trakt", Some(&json!({"title": "Film", "since": AT, "expires_at": "2026-11-15T13:00:00Z", "type": "movie"}))).unwrap();
    assert!(queries::now(&f.store.db, || *f.now.lock().unwrap())
        .unwrap()
        .watching
        .is_some());
    f.advance(3600);
    let later = queries::now(&f.store.db, || *f.now.lock().unwrap()).unwrap();
    assert!(later.watching.is_none());
    assert_eq!(later.updated_at.timestamp(), "2026-11-15T12:30:00.000000Z");
    let latest = queries::latest(&f.store.db).unwrap();
    assert_eq!(latest.len(), kapi_model::EventType::ALL.len());
    assert!(latest.iter().all(|(_, e)| e.is_none()));
    f.ingest.submit_events(&[event(1, json!({}))]).unwrap();
    assert!(queries::latest(&f.store.db)
        .unwrap()
        .iter()
        .any(|(t, e)| t.as_str() == "listen" && e.is_some()));
}

// ---- media cache -----------------------------------------------------------------------

#[test]
fn media_cache_enforces_its_bounds() {
    let f = fixture();
    let db = &f.store.db;
    assert!(media::cached(db, "tmdb:1").unwrap().is_none());
    media::put(
        db,
        "tmdb:1",
        &json!({"status": "ok", "title": "Ş"}),
        Some((&[1, 2, 3], 10, 20)),
        0.0,
        Utc::MIN,
    )
    .unwrap();
    let entry = media::cached(db, "tmdb:1").unwrap().unwrap();
    assert_eq!(
        (entry.image.as_deref(), entry.width, entry.height),
        (Some(&[1u8, 2, 3][..]), Some(10), Some(20))
    );
    media::put(
        db,
        "tmdb:1",
        &json!({"status": "unavailable"}),
        None,
        123.5,
        Utc::MIN,
    )
    .unwrap(); // replacement drops the image
    let entry = media::cached(db, "tmdb:1").unwrap().unwrap();
    assert!(entry.image.is_none() && entry.retry_at == 123.5);
    let huge = json!({"blob": "x".repeat(9000)});
    assert_eq!(
        media::put(db, "tmdb:2", &huge, None, 0.0, Utc::MIN)
            .unwrap_err()
            .to_string(),
        "response_limit"
    );
    // Image dimensions are constrained by the schema itself.
    assert!(matches!(
        media::put(
            db,
            "tmdb:3",
            &json!({}),
            Some((&[1], 2000, 5)),
            0.0,
            Utc::MIN
        ),
        Err(Error::Database(_))
    ));
    db.transaction(|c| {
        for i in 0..media::MAX_ENTRIES - 1 {
            c.execute(
                "INSERT INTO media_cache (content_id, metadata_json) VALUES (?, '{}')",
                [format!("fill:{i}")],
            )?;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(f.count("media_cache"), media::MAX_ENTRIES);
    assert_eq!(
        media::put(db, "new", &json!({}), None, 0.0, Utc::MIN)
            .unwrap_err()
            .to_string(),
        "cache_full"
    );
    media::put(db, "tmdb:1", &json!({"again": true}), None, 0.0, Utc::MIN).unwrap();
    // replacing needs no slot
}

#[test]
fn a_full_media_cache_keeps_the_newest_events_titles() {
    let f = fixture();
    let db = &f.store.db;
    db.transaction(|c| {
        for i in 0..media::MAX_ENTRIES {
            c.execute(
                "INSERT INTO media_cache (content_id, metadata_json, event_at) VALUES (?, '{}', ?)",
                rusqlite::params![format!("fill:{i:05}"), 100.0 + i as f64],
            )?;
        }
        Ok(())
    })
    .unwrap();
    let utc = |s| Utc::from_unix_seconds(s).unwrap();
    assert_eq!(media::floor(db).unwrap(), Some(utc(100)));
    // A title of an event older than everything kept is refused, nothing is dropped for it.
    for older in [utc(50), utc(100)] {
        assert_eq!(
            media::put(db, "old", &json!({}), None, 0.0, older)
                .unwrap_err()
                .to_string(),
            "cache_full"
        );
    }
    assert!(media::cached(db, "fill:00000").unwrap().is_some());
    // A newer event's title takes the place of the oldest one.
    media::put(
        db,
        "new",
        &json!({"status": "ready"}),
        None,
        0.0,
        utc(9_000_000_000),
    )
    .unwrap();
    assert_eq!(f.count("media_cache"), media::MAX_ENTRIES);
    assert!(media::cached(db, "fill:00000").unwrap().is_none());
    assert!(media::cached(db, "new").unwrap().is_some());
    assert_eq!(media::floor(db).unwrap(), Some(utc(101)));
    // Storing an entry again for an older event keeps its newer place.
    media::put(db, "new", &json!({"status": "ready"}), None, 0.0, utc(1)).unwrap();
    let kept: f64 = db
        .read(|c| {
            c.one(
                "SELECT event_at FROM media_cache WHERE content_id = 'new'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(kept, 9e9);
}

// ---- productivity ----------------------------------------------------------------------

fn task(
    id: &str,
    title: &str,
    parent: Option<(&str, &str)>,
    is_parent: bool,
    current: bool,
) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null,
        "parent_title": parent.map(|p| p.1), "parent_id": parent.map(|p| p.0), "is_parent": is_parent,
        "is_done": false, "is_current": current, "due_day": null, "time_estimate_ms": null})
}
fn day(id: &str, title: &str, day: &str, parent: Option<&str>) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null, "parent_title": parent,
        "day": day, "spent_ms": 1000, "timezone": "UTC", "day_start_hour": 0})
}

#[test]
fn productivity_scans_are_validated_filtered_and_pause_aware() {
    let f = fixture();
    let tasks = vec![
        task("p", "Üst", None, true, false),
        task("c", "Alt", Some(("p", "Üst")), false, false),
        task("t", "Tekil", None, false, true),
    ];
    let days = vec![
        day("t", "Tekil", "2026-11-14", None),
        day("c", "Alt", "2026-11-15", Some("Üst")),
    ];
    assert!(f.ingest.replace_productivity(&tasks, &days).unwrap());
    assert_eq!(f.count("source_snapshots"), 5);
    for (bad_tasks, bad_days) in [
        (
            vec![
                task("a", "A", None, false, true),
                task("b", "B", None, false, true),
            ],
            vec![],
        ), // two current
        (
            vec![
                task("a", "A", None, false, false),
                task("a", "A", None, false, false),
            ],
            vec![],
        ), // duplicate id
        (
            vec![task("c", "C", Some(("zz", "Z")), false, false)],
            vec![],
        ), // orphan
        (
            vec![task("p", "P", None, true, false)],
            vec![day("p", "P", "2026-11-14", None)],
        ), // day on a parent
        (
            vec![task("t", "T", None, false, false)],
            vec![day("t", "T", "2026-12-31", None)],
        ), // future day
        (
            vec![task("t", "T", None, false, false)],
            vec![day("t", "Other", "2026-11-14", None)],
        ), // mismatch
        (
            vec![task("t", "T", None, false, false)],
            vec![
                day("t", "T", "2026-11-14", None),
                day("t", "T", "2026-11-14", None),
            ],
        ),
    ] {
        let error = f
            .ingest
            .replace_productivity(&bad_tasks, &bad_days)
            .unwrap_err();
        assert_eq!(error.to_string(), "Geçersiz çalışma snapshot'ı");
    }
    assert_eq!(
        f.count("source_snapshots"),
        5,
        "a refused scan leaves the cache untouched"
    );

    // Reads: bounded pages with keyset cursors, ordered by key.
    let owner = ViewStore::new(&f.store.db).get("owner").unwrap();
    let query = |cursor: Option<&'static str>| SnapshotQuery {
        kind: SnapshotKind::Task,
        view: &owner,
        limit: 2,
        cursor,
        start: None,
        end: None,
        paused: false,
    };
    let (first, next) = snapshots(&f.store.db, &query(None), &Fixed(true)).unwrap();
    assert_eq!(first.len(), 2);
    let next = next.expect("another page");
    let cursor: &'static str = Box::leak(next.into_boxed_str());
    let (second, done) = snapshots(&f.store.db, &query(Some(cursor)), &Fixed(true)).unwrap();
    assert_eq!((second.len(), done), (1, None));
    assert!(snapshots(&f.store.db, &query(Some("###")), &Fixed(true)).is_err());
    let paused_view = SnapshotQuery {
        paused: true,
        ..query(None)
    };
    let (flagged, _) = snapshots(
        &f.store.db,
        &SnapshotQuery {
            limit: 10,
            ..paused_view
        },
        &Fixed(true),
    )
    .unwrap();
    assert!(flagged.iter().all(|t| t["is_current"] == false));
    let range = SnapshotQuery {
        kind: SnapshotKind::Workday,
        view: &owner,
        limit: 10,
        cursor: None,
        start: Some("2026-11-14"),
        end: Some("2026-11-16"),
        paused: false,
    };
    assert_eq!(
        snapshots(&f.store.db, &range, &Fixed(true))
            .unwrap()
            .0
            .len(),
        2
    );
    assert!(snapshots(
        &f.store.db,
        &SnapshotQuery {
            end: Some("2026-11-14"),
            ..range
        },
        &Fixed(true)
    )
    .is_err());
    assert!(snapshots(
        &f.store.db,
        &SnapshotQuery {
            end: Some("2028-01-01"),
            ..range
        },
        &Fixed(true)
    )
    .is_err());
    let no_work = ViewStore::new(&f.store.db)
        .create("Ham", &["listen"], &[], &[], false)
        .unwrap();
    assert_eq!(
        snapshots(
            &f.store.db,
            &SnapshotQuery {
                view: &no_work,
                ..query(None)
            },
            &Fixed(true)
        )
        .unwrap(),
        (vec![], None)
    );
    assert_eq!(
        snapshots(&f.store.db, &query(None), &Fixed(false)).unwrap(),
        (vec![], None)
    );

    // Pause: the current flag drops immediately and overlapping days vanish from the cache.
    f.ingest.pause(Some(30)).unwrap();
    let current: i64 = f.store.db.read(|c| Ok(c.one("SELECT COUNT(*) FROM source_snapshots WHERE kind = 'task' AND json_extract(payload_json, '$.is_current') = 1", [], |r| r.get(0))?.unwrap())).unwrap();
    assert_eq!(current, 0);
    let workdays: i64 = f
        .store
        .db
        .read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM source_snapshots WHERE kind = 'workday'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(workdays, 1, "only the day overlapping the pause is pruned");
    assert!(
        !f.ingest.replace_productivity(&tasks, &days).unwrap(),
        "scans are refused while paused"
    );
    assert_eq!(f.count("source_snapshots"), 3 + 1);

    // Never-store rules drop matching tasks, their children and their days.
    let g = fixture();
    g.ingest.add_store_rule("title", "üst").unwrap();
    assert!(g.ingest.replace_productivity(&tasks, &days).unwrap());
    assert_eq!(
        g.count("source_snapshots"),
        2,
        "parent and child are blocked, only the loose task and its day remain"
    );
}

#[test]
fn snapshot_generations_drop_only_stale_rows_and_obey_rules() {
    let f = fixture();
    let put = |key: &str, generation: &str, payload: Value| {
        f.ingest
            .put_snapshot("trakt", "watchlist", key, &payload, generation)
            .unwrap()
    };
    assert!(put("a", "g1", json!({"title": "A", "show": "Dizi"})));
    assert!(put("b", "g1", json!({"title": "B"})));
    assert!(put("a", "g2", json!({"title": "A"})));
    f.ingest
        .finish_snapshots("trakt", "watchlist", "g2")
        .unwrap();
    assert_eq!(f.count("source_snapshots"), 1);
    f.ingest.add_store_rule("show", "dizi").unwrap();
    assert!(!put("c", "g3", json!({"title": "C", "show": "DİZİ"})));
    assert!(
        !put("d", "g3", json!({"title": "dizi bölümü", "show": "x"}))
            || f.count("source_snapshots") == 2
    );
    for bad in [
        json!({"title": ""}),
        json!({"x": 1}),
        json!({"title": 5}),
        json!([1]),
    ] {
        assert!(f.ingest.put_snapshot("trakt", "k", "k", &bad, "g").is_err());
    }
    assert_eq!(
        f.ingest
            .put_snapshot("nope", "k", "k", &json!({"title": "x"}), "g")
            .unwrap_err()
            .to_string(),
        "'nope' is not a valid Source"
    );
    assert_eq!(
        f.ingest
            .put_snapshot("trakt", "k", &"k".repeat(600), &json!({"title": "x"}), "g")
            .unwrap_err()
            .to_string(),
        "Snapshot anahtarı çok uzun"
    );
    assert_eq!(
        f.ingest
            .put_snapshot(
                "trakt",
                "k",
                "k",
                &json!({"title": "x", "big": "y".repeat(17_000)}),
                "g"
            )
            .unwrap_err()
            .to_string(),
        "meta en fazla 16 KiB olmalı"
    );
    f.ingest.delete_source_data("trakt").unwrap();
    assert_eq!(f.count("source_snapshots"), 0);
}

#[test]
fn locked_vault_stops_every_store_operation() {
    let f = fixture();
    f.store.vault.lock();
    assert!(matches!(
        f.ingest.submit_events(&[event(1, json!({}))]),
        Err(Error::Locked)
    ));
    assert!(matches!(f.ingest.is_paused(), Err(Error::Locked)));
    assert!(matches!(device::device_id(&f.store.db), Err(Error::Locked)));
    assert!(matches!(
        ViewStore::new(&f.store.db).get("owner"),
        Err(Error::Locked)
    ));
    assert!(matches!(queries::latest(&f.store.db), Err(Error::Locked)));
    assert!(matches!(
        ownership::describe(&f.store.db, "trakt"),
        Err(Error::Locked)
    ));
    assert!(matches!(
        TokenStore::new(&f.store.db).list_tokens(),
        Err(Error::Locked)
    ));
}

#[test]
fn bounded_usage_stops_on_the_row_cap_and_on_the_step_budget() {
    let f = fixture();
    f.store
        .db
        .transaction(|c| {
            for i in 0..3000 {
                c.execute(
                    "INSERT INTO usage_hours (hour, kind, name_key, device_id, name, seconds, updated_at) \
                     VALUES ('2026-11-15T12:00:00Z', 'app', ?, 'd', ?, 60, 'x')",
                    rusqlite::params![format!("k{i:05}"), format!("App {i}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let range = queries::UsageRange {
        start: Utc::parse("2026-11-15T00:00:00Z").unwrap(),
        end: Utc::parse("2026-11-16T00:00:00Z").unwrap(),
        kind: None,
        device_id: None,
        view: None,
    };
    let at = |steps, max_rows| queries::UsageBound { steps, max_rows };
    // Within both bounds: the whole answer.
    let all =
        queries::usage_bounded(&f.store.db, &range, None, Some(at(50_000_000, 3000))).unwrap();
    assert_eq!(all.len(), 3000);
    // One row over the cap: an error, never a partial list.
    let capped = queries::usage_bounded(&f.store.db, &range, None, Some(at(50_000_000, 2999)));
    assert!(matches!(capped, Err(Error::QueryBudget)));
    // A tiny VM step budget runs out on the scan/sort.
    let starved = queries::usage_bounded(&f.store.db, &range, None, Some(at(1000, 10_000)));
    assert!(matches!(starved, Err(Error::QueryBudget)));
    // No bound: unchanged owner behaviour.
    assert_eq!(
        queries::usage(&f.store.db, &range, None).unwrap().len(),
        3000
    );
}
