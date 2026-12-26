//! `kapi export` (P.5): file output with mode 0600, stdout output, input validation and that
//! no secret reaches the output. Synthetic vault only; no socket, no keyring.
use kapi_model::Event;
use kapi_server::{run, Env};
use kapi_store::ingest::Ingest;
use kapi_store::tokens::TokenStore;
use kapi_store::{Database, KdfParams, Vault};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "synthetic-password-1";
const API_KEY: &str = "SYNTH-CLI-API-KEY-2f81c6d0a9e3";
const OAUTH: &str = "SYNTH-CLI-OAUTH-8b17e4c2d6f0";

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

/// A vault with events, secrets and a token; returns the token's plaintext.
fn vault(data: &Path) -> String {
    let (code, _, _) = cli(
        &["init", "--data-dir", data.to_str().unwrap()],
        &[PASSWORD, PASSWORD],
    );
    assert_eq!(code, 0);
    let vault = Vault::open(data).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Arc::new(Database::open(Arc::clone(&vault), data.join("kapi.db")).unwrap());
    let ingest = Ingest::new(Arc::clone(&db));
    let events: Vec<Event> = (1..=3)
        .map(|n| {
            Event::from_value(&json!({
                "id": format!("cli-{n}"), "kind": "instant", "type": "listen", "source": "lastfm",
                "device_id": "00000000-0000-4000-8000-000000000001",
                "dedup_key": format!("lastfm:cli-{n}"),
                "title": if n == 1 { "=cmd|' /C calc'!A0".to_owned() } else { format!("Parça {n}") },
                "subtitle": "Örnek Grup", "started_at": format!("2026-01-0{n}T10:00:00Z"),
                "duration_s": null, "meta": {"artist": "Örnek Grup", "api_key": API_KEY},
            }))
            .unwrap()
        })
        .collect();
    ingest.submit_events(&events).unwrap();
    db.set_secret("source:lastfm:api_key", API_KEY).unwrap();
    db.set_secret("source:trakt:oauth", OAUTH).unwrap();
    let token = TokenStore::new(&db)
        .create_token("cli-admin", &["admin"], "owner")
        .unwrap();
    vault.lock();
    token
}

fn leaks(output: &str, secrets: &[&str]) -> Vec<String> {
    secrets
        .iter()
        .filter(|s| output.contains(**s))
        .map(|s| (*s).to_owned())
        .collect()
}

#[test]
fn writes_a_0600_file_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let token = vault(&data);
    let d = data.to_str().unwrap();
    let target = dir.path().join("cikti.ndjson");
    let o = target.to_str().unwrap();
    let (code, out, err) = cli(&["export", "--data-dir", d, "--out", o], &[PASSWORD]);
    assert_eq!((code, err.as_str()), (0, ""), "{err}");
    assert!(
        out.contains("kayıt dışa aktarıldı") && out.contains(o),
        "{out}"
    );
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "{mode:o}");
    let text = std::fs::read_to_string(&target).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["type"], "meta");
    assert_eq!(lines[0]["counts"]["event"], 3);
    assert_eq!(lines.last().unwrap()["type"], "end");
    assert_eq!(lines.iter().filter(|l| l["type"] == "event").count(), 3);
    assert!(text.contains("Parça 2"));
    assert_eq!(
        leaks(&text, &[API_KEY, OAUTH, PASSWORD, &token]),
        Vec::<String>::new()
    );
    assert!(!out.contains(PASSWORD));
}

#[test]
fn an_existing_file_is_truncated_and_tightened_a_symlink_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    vault(&data);
    let d = data.to_str().unwrap();
    let target = dir.path().join("eski.csv");
    std::fs::write(&target, "x".repeat(100_000)).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let o = target.to_str().unwrap();
    let (code, _, err) = cli(
        &[
            "export",
            "--data-dir",
            d,
            "--format",
            "csv",
            "--kind",
            "event",
            "--out",
            o,
        ],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(
        text.starts_with("id,kind,event_type,source,"),
        "{}",
        &text[..60]
    );
    assert!(
        text.contains("'=cmd|' /C calc'!A0"),
        "formula neutralized: {text}"
    );
    assert!(
        !text.contains('x') || !text.starts_with('x'),
        "old content gone"
    );
    assert_eq!(text.lines().count(), 4);
    // a symlink is never followed
    let secret_target = dir.path().join("hedef");
    std::fs::write(&secret_target, "dokunma").unwrap();
    let link = dir.path().join("bag");
    std::os::unix::fs::symlink(&secret_target, &link).unwrap();
    let (code, _, err) = cli(
        &["export", "--data-dir", d, "--out", link.to_str().unwrap()],
        &[PASSWORD],
    );
    assert_eq!(code, 2);
    assert!(err.contains("açılamadı"), "{err}");
    assert_eq!(std::fs::read_to_string(&secret_target).unwrap(), "dokunma");
}

#[test]
fn without_out_the_data_goes_to_stdout_and_the_summary_to_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    let token = vault(&data);
    let d = data.to_str().unwrap();
    let (code, out, err) = cli(&["export", "--data-dir", d], &[PASSWORD]);
    assert_eq!(code, 0);
    assert!(out.starts_with("{\"type\":\"meta\""), "{}", &out[..40]);
    assert!(out
        .lines()
        .all(|l| serde_json::from_str::<Value>(l).is_ok()));
    assert!(
        err.contains("3 kayıt") || err.contains("kayıt dışa aktarıldı"),
        "{err}"
    );
    assert_eq!(
        leaks(&out, &[API_KEY, OAUTH, PASSWORD, &token]),
        Vec::<String>::new()
    );
    // one kind, with the time range
    let (code, out, _) = cli(
        &[
            "export",
            "--data-dir",
            d,
            "--kind",
            "event",
            "--start",
            "2026-01-02T00:00:00Z",
            "--end",
            "2026-01-03T00:00:00Z",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0);
    assert_eq!(out.lines().count(), 3, "meta, one event, end: {out}");
    assert!(out.contains("Parça 2") && !out.contains("Parça 3"));
}

#[test]
fn bad_input_and_a_wrong_password_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa");
    vault(&data);
    let d = data.to_str().unwrap();
    let target = dir.path().join("olmamali");
    let o = target.to_str().unwrap();
    for (args, needle) in [
        (vec!["--format", "xml"], "--format"),
        (vec!["--kind", "nope"], "--kind"),
        (vec!["--format", "csv"], "--kind"),
        (vec!["--start", "dün"], "--start"),
        (vec!["--end", "2026-01-01"], "--end"),
        (
            vec![
                "--start",
                "2026-02-01T00:00:00Z",
                "--end",
                "2026-01-01T00:00:00Z",
            ],
            "--start",
        ),
    ] {
        let mut all = vec!["export", "--data-dir", d, "--out", o];
        all.extend(args.iter());
        let (code, out, err) = cli(&all, &[PASSWORD]);
        assert_eq!(code, 2, "{args:?}");
        assert!(err.contains(needle), "{args:?}: {err}");
        assert!(out.is_empty());
    }
    let (code, _, err) = cli(
        &["export", "--data-dir", d, "--out", o],
        &["yanlis-parola-12"],
    );
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    assert!(!target.exists(), "no file is created for a failed unlock");
    // unknown flags of other commands are not accepted here
    let (code, _, _) = cli(&["export", "--data-dir", d, "--scope", "read"], &[PASSWORD]);
    assert_eq!(code, 2);
    // a missing vault
    let missing = dir.path().join("yok");
    let (code, _, err) = cli(
        &["export", "--data-dir", missing.to_str().unwrap()],
        &[PASSWORD],
    );
    assert_eq!(code, 2);
    assert!(err.contains("kasa bulunamadı"), "{err}");
}
