//! `kapi query`: view-scoped read-only JSONL output for timeline, usage, and now.
//! Verifies that restricted views strictly hide blocked artists/apps/types/slots and that
//! invalid views, dates, or missing vaults fail cleanly with exit code 2. Synthetic vault only.
use kapi_model::{Event, UsageHour};
use kapi_server::{run, Env};
use kapi_store::ingest::Ingest;
use kapi_store::views::ViewStore;
use kapi_store::{Database, KdfParams, Vault};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "synthetic-password-1";
const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Sink {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn cli(args: &[&str], passwords: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let next = Rc::clone(&queue);
    let mut env = Env {
        prompt: Box::new(move |_| {
            let mut q = queue.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        line: Box::new(move |_| {
            let mut q = next.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        kdf: KDF,
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    (code, out.text(), err.text())
}

fn parse_jsonl(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("each line must be valid JSON"))
        .collect()
}

/// Builds a temporary encrypted vault with events, usage, now state, a restricted view, and
/// a disabled view; returns `(restricted_view_id, disabled_view_id)`.
fn seed_vault(data: &Path) -> (String, String) {
    let (code, _, _) = cli(
        &["init", "--data-dir", data.to_str().unwrap()],
        &[PASSWORD, PASSWORD],
    );
    assert_eq!(code, 0);

    let vault = Vault::open(data).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Arc::new(Database::open(Arc::clone(&vault), data.join("kapi.db")).unwrap());
    let ingest = Ingest::new(Arc::clone(&db));

    let events = vec![
        Event::from_value(&json!({
            "id": "q-listen-ok",
            "kind": "instant",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "lastfm:q-listen-ok",
            "title": "Acik Sarki",
            "subtitle": "Acik Grup",
            "started_at": "2026-01-10T10:00:00Z",
            "duration_s": null,
            "meta": {"artist": "Acik Grup"}
        }))
        .unwrap(),
        Event::from_value(&json!({
            "id": "q-listen-hidden",
            "kind": "instant",
            "type": "listen",
            "source": "lastfm",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "lastfm:q-listen-hidden",
            "title": "Gizli Sarki",
            "subtitle": "Gizli Sanatci",
            "started_at": "2026-01-10T10:05:00Z",
            "duration_s": null,
            "meta": {"artist": "Gizli Sanatci"}
        }))
        .unwrap(),
        Event::from_value(&json!({
            "id": "q-watch-ok",
            "kind": "span",
            "type": "watch",
            "source": "trakt",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "trakt:q-watch-ok",
            "title": "Belgesel",
            "subtitle": null,
            "started_at": "2026-01-10T11:00:00Z",
            "duration_s": 3600,
            "meta": {"type": "movie"}
        }))
        .unwrap(),
        Event::from_value(&json!({
            "id": "q-ach-secret",
            "kind": "instant",
            "type": "achievement",
            "source": "steam",
            "device_id": "00000000-0000-4000-8000-000000000001",
            "dedup_key": "steam:q-ach-secret",
            "title": "Satranc",
            "subtitle": "Gizli Basarim",
            "started_at": "2026-01-10T12:00:00Z",
            "duration_s": null,
            "meta": {}
        }))
        .unwrap(),
    ];
    ingest.submit_events(&events).unwrap();

    let usage = vec![
        UsageHour::from_value(&json!({
            "hour": "2026-01-10T10:00:00Z",
            "kind": "app",
            "name": "Firefox",
            "seconds": 1200,
            "device_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
        UsageHour::from_value(&json!({
            "hour": "2026-01-10T10:00:00Z",
            "kind": "app",
            "name": "GizliUygulama",
            "seconds": 1800,
            "device_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
        UsageHour::from_value(&json!({
            "hour": "2026-01-10T10:00:00Z",
            "kind": "domain",
            "name": "ornek.test",
            "seconds": 300,
            "device_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap(),
    ];
    ingest.upsert_usage(&usage).unwrap();

    ingest
        .set_now(
            "listening",
            "lastfm",
            Some(&json!({
                "title": "Gizli Sarki",
                "artist": "Gizli Sanatci",
                "album": null,
                "since": "2026-01-10T10:05:00Z"
            })),
        )
        .unwrap();
    ingest
        .set_now(
            "app",
            "activitywatch",
            Some(&json!({
                "name": "GizliUygulama",
                "since": "2026-01-10T10:00:00Z"
            })),
        )
        .unwrap();
    ingest
        .set_now(
            "game",
            "steam",
            Some(&json!({
                "name": "Satranc",
                "since": "2026-01-10T11:30:00Z"
            })),
        )
        .unwrap();

    let views = ViewStore::new(&db);
    let restricted = views
        .create(
            "gunluk-not",
            &["listen", "watch"],
            &["listening", "game"],
            &["app"],
            false,
        )
        .unwrap();
    views
        .rule(&restricted.id, "artist", "Gizli Sanatci", false)
        .unwrap();
    views
        .rule(&restricted.id, "app", "GizliUygulama", false)
        .unwrap();

    views
        .update(
            "public",
            "Public",
            &["listen", "watch", "achievement"],
            &["listening", "game"],
            &[],
            Some(true),
            true,
        )
        .unwrap();

    let disabled = views
        .create("kapali", &["listen"], &[], &[], false)
        .unwrap();
    views
        .update(
            &disabled.id,
            "kapali",
            &["listen"],
            &[],
            &[],
            Some(false),
            false,
        )
        .unwrap();

    drop(views);
    drop(db);
    vault.lock();
    (restricted.id, disabled.id)
}

#[test]
fn owner_vs_restricted_view_produces_strict_jsonl_for_timeline_usage_and_now() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let (restricted_id, _) = seed_vault(&data);
    let d = data.to_str().unwrap();

    // 1. Timeline: owner sees all 4 events.
    let (code, out, err) = cli(
        &["query", "--data-dir", d, "--kind", "timeline"],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let owner_timeline = parse_jsonl(&out);
    assert_eq!(owner_timeline.len(), 4);
    assert!(out.contains("Gizli Sanatci") && out.contains("Acik Grup"));

    // 1b. Timeline: restricted view hides Gizli Sanatci and disallowed achievement type.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--view",
            &restricted_id,
            "--kind",
            "timeline",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let restricted_timeline = parse_jsonl(&out);
    assert_eq!(restricted_timeline.len(), 2, "{out}");
    assert!(out.contains("Acik Grup") && out.contains("Belgesel"));
    assert!(
        !out.contains("Gizli Sanatci"),
        "hidden artist leaked: {out}"
    );
    assert!(
        !out.contains("Gizli Basarim"),
        "disallowed type leaked: {out}"
    );

    // 1c. Timeline filters: --type, --start, --end, --limit.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--view",
            &restricted_id,
            "--kind",
            "timeline",
            "--type",
            "listen",
            "--start",
            "2026-01-10T09:00:00Z",
            "--end",
            "2026-01-10T10:30:00Z",
            "--limit",
            "1",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let filtered = parse_jsonl(&out);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["id"], "q-listen-ok");

    // 1d. Public view never emits achievements.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--view",
            "public",
            "--kind",
            "timeline",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    assert!(!out.contains("Gizli Basarim"), "{out}");

    // 2. Usage: owner sees all 3 rows.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--kind",
            "usage",
            "--start",
            "2026-01-10T00:00:00Z",
            "--end",
            "2026-01-11T00:00:00Z",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let owner_usage = parse_jsonl(&out);
    assert_eq!(owner_usage.len(), 3, "{out}");

    // 2b. Usage: restricted view allows only `app` and hides `GizliUygulama`.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--view",
            &restricted_id,
            "--kind",
            "usage",
            "--start",
            "2026-01-10T00:00:00Z",
            "--end",
            "2026-01-11T00:00:00Z",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let restricted_usage = parse_jsonl(&out);
    assert_eq!(restricted_usage.len(), 1, "{out}");
    assert_eq!(restricted_usage[0]["kind"], "app");
    assert_eq!(restricted_usage[0]["name"], "Firefox");
    assert_eq!(restricted_usage[0]["seconds"], 1200);
    assert!(!out.contains("GizliUygulama"), "hidden app leaked: {out}");
    assert!(
        !out.contains("ornek.test"),
        "disallowed domain leaked: {out}"
    );

    // 3. Now: owner sees listening, app, game.
    let (code, out, err) = cli(&["query", "--data-dir", d, "--kind", "now"], &[PASSWORD]);
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let owner_now = parse_jsonl(&out);
    assert_eq!(owner_now.len(), 1);
    assert_eq!(owner_now[0]["listening"]["artist"], "Gizli Sanatci");
    assert_eq!(owner_now[0]["app"]["name"], "GizliUygulama");
    assert_eq!(owner_now[0]["game"]["name"], "Satranc");

    // 3b. Now: restricted view nulls hidden listening artist and disallowed/hidden app, keeps game.
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            d,
            "--view",
            &restricted_id,
            "--kind",
            "now",
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    let restricted_now = parse_jsonl(&out);
    assert_eq!(restricted_now.len(), 1);
    assert!(restricted_now[0]["listening"].is_null(), "{out}");
    assert!(restricted_now[0]["app"].is_null(), "{out}");
    assert_eq!(restricted_now[0]["game"]["name"], "Satranc");
    assert!(!out.contains("Gizli Sanatci"), "{out}");
    assert!(!out.contains("GizliUygulama"), "{out}");
}

#[test]
fn unknown_view_disabled_view_bad_inputs_and_missing_vault_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let (_, disabled_id) = seed_vault(&data);
    let d = data.to_str().unwrap();

    // Unknown view and disabled view both fail cleanly without falling back to owner.
    for view in ["olmayan-gorunum", disabled_id.as_str()] {
        let (code, out, err) = cli(
            &[
                "query",
                "--data-dir",
                d,
                "--view",
                view,
                "--kind",
                "timeline",
            ],
            &[PASSWORD],
        );
        assert_eq!(code, 2, "{view}");
        assert!(out.is_empty());
        assert!(err.contains("Görünüm bulunamadı"), "{view}: {err}");
    }

    // Bad flags / dates / limits / combinations fail before opening vault.
    for (extra, needle) in [
        (vec![], "--kind"),
        (vec!["--kind", "invalid"], "--kind"),
        (vec!["--kind", "usage", "--type", "listen"], "--type"),
        (vec!["--kind", "timeline", "--type", "bogus"], "--type"),
        (vec!["--kind", "timeline", "--start", "dun"], "--start"),
        (vec!["--kind", "timeline", "--end", "2026-01-01"], "--end"),
        (
            vec![
                "--kind",
                "timeline",
                "--start",
                "2026-02-01T00:00:00Z",
                "--end",
                "2026-01-01T00:00:00Z",
            ],
            "--start",
        ),
        (
            vec!["--kind", "now", "--start", "2026-01-01T00:00:00Z"],
            "--start",
        ),
        (vec!["--kind", "timeline", "--limit", "0"], "--limit"),
        (vec!["--kind", "timeline", "--limit", "1001"], "--limit"),
        (vec!["--kind", "timeline", "--limit", "abc"], "--limit"),
    ] {
        let mut args = vec!["query", "--data-dir", d];
        args.extend(extra.iter());
        let (code, out, err) = cli(&args, &[]);
        assert_eq!(code, 2, "{extra:?}");
        assert!(out.is_empty(), "{extra:?}: {out}");
        assert!(err.contains(needle), "{extra:?}: {err}");
    }

    // Wrong password.
    let (code, out, err) = cli(
        &["query", "--data-dir", d, "--kind", "now"],
        &["yanlis-parola-12"],
    );
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (2, "", "Parola yanlış.\n")
    );

    // Missing vault.
    let missing = dir.path().join("yok");
    let (code, out, err) = cli(
        &[
            "query",
            "--data-dir",
            missing.to_str().unwrap(),
            "--kind",
            "now",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(err.contains("kasa bulunamadı"), "{err}");
}
