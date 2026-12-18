//! `kapi sync` through the CLI between two synthetic vaults, then the worker over a shared
//! synthetic folder. No real data, keyring, service or network.
use kapi_server::{run, Env};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::{SyncWorker, SystemClock, WorkerConfig};
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

const PASSWORD: &str = "synthetic-password-1";

fn cli(args: &[&str], inputs: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        inputs.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>(),
    ));
    let line_queue = Rc::clone(&queue);
    let pop = |q: &Rc<RefCell<Vec<String>>>| {
        let mut q = q.borrow_mut();
        if q.is_empty() {
            String::new()
        } else {
            q.remove(0)
        }
    };
    let (out, err) = (Sink::default(), Sink::default());
    let mut env = Env {
        prompt: Box::new(move |_| pop(&queue)),
        line: Box::new(move |_| pop(&line_queue)),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    (code, out.text(), err.text())
}

/// A fresh vault; returns `(data dir, recovery key)`.
fn init(root: &std::path::Path, name: &str) -> (String, String) {
    let data = root.join(name).to_str().unwrap().to_owned();
    let (code, out, _) = cli(&["init", "--data-dir", &data], &[PASSWORD, PASSWORD]);
    assert_eq!(code, 0);
    (data, out.lines().nth(1).unwrap().to_owned())
}
fn line_with(out: &str, prefix: &str) -> String {
    out.lines()
        .find(|l| l.trim_start().starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix} in {out}"))
        .trim()
        .to_owned()
}
fn after(out: &str, prefix: &str) -> String {
    line_with(out, prefix)[prefix.len()..].trim().to_owned()
}
fn open_db(data: &str) -> Arc<Database> {
    let vault = Vault::open(data).unwrap();
    vault.unlock(PASSWORD).unwrap();
    Arc::new(Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap())
}
fn worker(db: &Arc<Database>) -> SyncWorker {
    SyncWorker::new(
        db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            scan_every: Duration::ZERO,
            full_every: Duration::ZERO,
            export_wait: Duration::ZERO,
            ..WorkerConfig::default()
        },
    )
}

#[test]
fn enable_status_disable_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let (a, recovery) = init(dir.path(), "a");
    let folder = dir.path().join("senkron");
    let f = folder.to_str().unwrap();
    let (code, out, _) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Senkron: kapalı"), "{out}");
    assert!(!folder.exists(), "nothing is created unless asked");
    // wrong recovery key: nothing happens
    let (code, _, err) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD, "yanlis"],
    );
    assert_eq!((code, err.as_str()), (2, "Kurtarma anahtarı yanlış.\n"));
    let (code, out, _) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD, &recovery],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Grup parmak izi:") && folder.is_dir());
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert!(
        out.starts_with("Senkron: açık.") && out.contains("(owner)"),
        "{out}"
    );
    assert!(out.contains("Baseline sürüyor:"), "{out}");
    assert!(!out.contains(&recovery));
    let (code, _, err) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD],
    );
    assert_eq!((code, err.as_str()), (2, "Senkron bu kasada zaten açık.\n"));
    let (code, out, _) = cli(&["sync", "disable", "--data-dir", &a], &[PASSWORD]);
    assert_eq!(code, 0);
    assert!(out.contains("Yapmaz:"));
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert!(out.contains("durduruldu"), "{out}");
    let (code, _, _) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "resume needs no recovery key");
    // usage errors
    assert_eq!(cli(&["sync", "enable", "--data-dir", &a], &[PASSWORD]).0, 2);
    assert_eq!(cli(&["sync", "bogus", "--data-dir", &a], &[PASSWORD]).0, 2);
}

#[test]
fn pairing_through_the_cli_then_data_flows_both_ways_and_revoke_works() {
    let dir = tempfile::tempdir().unwrap();
    let (a, recovery) = init(dir.path(), "a");
    let (b, _) = init(dir.path(), "b");
    let folder = dir.path().join("ortak");
    let f = folder.to_str().unwrap();
    let ok = |args: &[&str], inputs: &[&str]| {
        let (code, out, err) = cli(args, inputs);
        assert_eq!(code, 0, "{args:?}: {err}");
        out
    };
    ok(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD, &recovery],
    );
    let out = ok(&["sync", "invite", "--data-dir", &a], &[PASSWORD]);
    let invite = line_with(&out, "kapi-pair1.invite.");
    let owner_fp = out.lines().last().unwrap().to_owned();
    // a wrong owner fingerprint is refused and nothing is stored
    let (code, _, err) = cli(
        &["sync", "join", "--folder", f, "--data-dir", &b],
        &[PASSWORD, &invite, "00000000"],
    );
    assert_eq!(code, 2);
    assert!(err.contains("Parmak izi eşleşmedi"), "{err}");
    let out = ok(
        &[
            "sync",
            "join",
            "--folder",
            f,
            "--name",
            "Dizüstü",
            "--data-dir",
            &b,
        ],
        &[PASSWORD, &invite, &owner_fp],
    );
    let request = line_with(&out, "kapi-pair1.request.");
    let sign_fp = after(&out, "imza:");
    // the owner types the wrong fingerprint first: refused
    let (code, _, err) = cli(
        &["sync", "approve", "--data-dir", &a],
        &[PASSWORD, &request, "ffff"],
    );
    assert_eq!(code, 2, "{err}");
    let out = ok(
        &["sync", "approve", "--data-dir", &a],
        &[PASSWORD, &request, &sign_fp],
    );
    assert!(out.contains("Dizüstü") && out.contains(&sign_fp), "{out}");
    let offer = line_with(&out, "kapi-pair1.offer.");
    let out = ok(
        &["sync", "join-confirm", "--data-dir", &b],
        &[PASSWORD, &offer],
    );
    let confirm = line_with(&out, "kapi-pair1.confirm.");
    let out = ok(
        &["sync", "finalize", "--data-dir", &a],
        &[PASSWORD, &confirm],
    );
    let complete = line_with(&out, "kapi-pair1.complete.");
    let out = ok(
        &["sync", "join-finish", "--data-dir", &b],
        &[PASSWORD, &complete],
    );
    assert!(out.contains("Senkron grubuna katıldın"), "{out}");
    assert!(out.contains("lastfm"), "owners aligned: {out}");
    // the same invite cannot be used twice
    assert_eq!(cli(&["sync", "reject", "--data-dir", &a], &[PASSWORD]).0, 2);
    let out_a = ok(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    let out_b = ok(&["sync", "status", "--data-dir", &b], &[PASSWORD]);
    assert!(
        out_a.contains("Dizüstü") && out_a.contains("(owner)"),
        "{out_a}"
    );
    assert!(out_b.contains("(üye)"), "{out_b}");

    // the worker over the shared folder (what `kapi serve` runs)
    let (da, db_b) = (open_db(&a), open_db(&b));
    let (mut wa, mut wb) = (worker(&da), worker(&db_b));
    let (id_a, id_b) = (
        kapi_store::device::device_id(&da).unwrap(),
        kapi_store::device::device_id(&db_b).unwrap(),
    );
    kapi_store::device::rename_device(&da, "A adı").unwrap();
    kapi_store::device::rename_device(&db_b, "B adı").unwrap();
    for _ in 0..5 {
        for w in [&mut wa, &mut wb] {
            let report = w.tick();
            assert_eq!(report.error, None, "{report:?}");
        }
    }
    let name = |db: &Database, id: &str| -> String {
        db.query_row("SELECT name FROM devices WHERE id = ?", [id], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(name(&db_b, &id_a), "A adı", "A to B");
    assert_eq!(name(&da, &id_b), "B adı", "B to A");
    drop((wa, wb, da, db_b));

    // revoke: the revoked device is listed as such, the owner cannot revoke itself
    let out = ok(&["sync", "revoke", &id_b, "--data-dir", &a], &[PASSWORD]);
    assert!(
        out.contains("Cihaz iptal edildi") && out.contains("yeni anahtar dönemi 2"),
        "{out}"
    );
    let out = ok(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert!(out.contains("revoked"), "{out}");
    assert_eq!(
        cli(&["sync", "revoke", &id_a, "--data-dir", &a], &[PASSWORD]).0,
        2
    );
}

#[test]
fn password_and_recovery_key_commands_keep_sync_working() {
    let dir = tempfile::tempdir().unwrap();
    let (a, recovery) = init(dir.path(), "a");
    let folder = dir.path().join("senkron");
    let f = folder.to_str().unwrap();
    let (code, _, _) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD, &recovery],
    );
    assert_eq!(code, 0);
    // password: wrong current, short new, mismatch, then success
    let new = "yeni-sentetik-parola-1";
    let (code, _, err) = cli(&["password", "--data-dir", &a], &["yanlis-parola-1234"]);
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    let (code, _, err) = cli(&["password", "--data-dir", &a], &[PASSWORD, "kisa"]);
    assert_eq!(code, 2);
    assert!(err.contains("en az 12"), "{err}");
    let (code, _, err) = cli(
        &["password", "--data-dir", &a],
        &[PASSWORD, new, "baska-parola-12345"],
    );
    assert_eq!((code, err.as_str()), (2, "Parolalar eşleşmiyor.\n"));
    let (code, out, err) = cli(&["password", "--data-dir", &a], &[PASSWORD, new, new]);
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains(new) && !out.contains(PASSWORD));
    let (code, _, err) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    let (code, out, _) = cli(&["sync", "status", "--data-dir", &a], &[new]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Senkron: açık"), "{out}");
    // recovery key rotation: wrong password, then success; old key is dead, sync still opens
    let (code, _, err) = cli(
        &["recovery-key", "rotate", "--data-dir", &a],
        &["yanlis-parola-1234"],
    );
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    let (code, out, err) = cli(&["recovery-key", "rotate", "--data-dir", &a], &[new]);
    assert_eq!(code, 0, "{err}");
    let fresh = out.lines().nth(1).unwrap().to_owned();
    assert_ne!(fresh, recovery);
    assert!(out.contains("Eski kurtarma anahtarı artık çalışmaz"));
    let vault = Vault::open(&a).unwrap();
    assert!(vault.verified_recovery_key(&recovery).is_err());
    assert!(vault.verified_recovery_key(&fresh).is_ok());
    vault.unlock(new).unwrap();
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    assert!(kapi_store::sync_control::owner_root_from_recovery(&db, &vault, &fresh).is_ok());
    assert!(kapi_store::sync_control::owner_root_from_recovery(&db, &vault, &recovery).is_err());
    // unknown actions stay usage errors
    let (code, _, _) = cli(&["recovery-key", "show", "--data-dir", &a], &[]);
    assert_eq!(code, 2);
}

/// The six-message pairing of `kapi sync` between two CLI vaults (owner `a`, member `b`).
fn pair_by_cli(a: &str, b: &str, folder: &str) {
    let ok = |args: &[&str], inputs: &[&str]| {
        let (code, out, err) = cli(args, inputs);
        assert_eq!(code, 0, "{args:?}: {err}");
        out
    };
    let out = ok(&["sync", "invite", "--data-dir", a], &[PASSWORD]);
    let invite = line_with(&out, "kapi-pair1.invite.");
    let owner_fp = out.lines().last().unwrap().to_owned();
    let out = ok(
        &[
            "sync",
            "join",
            "--folder",
            folder,
            "--name",
            "Dizüstü",
            "--data-dir",
            b,
        ],
        &[PASSWORD, &invite, &owner_fp],
    );
    let request = line_with(&out, "kapi-pair1.request.");
    let sign_fp = after(&out, "imza:");
    let out = ok(
        &["sync", "approve", "--data-dir", a],
        &[PASSWORD, &request, &sign_fp],
    );
    let offer = line_with(&out, "kapi-pair1.offer.");
    let out = ok(
        &["sync", "join-confirm", "--data-dir", b],
        &[PASSWORD, &offer],
    );
    let confirm = line_with(&out, "kapi-pair1.confirm.");
    let out = ok(
        &["sync", "finalize", "--data-dir", a],
        &[PASSWORD, &confirm],
    );
    let complete = line_with(&out, "kapi-pair1.complete.");
    ok(
        &["sync", "join-finish", "--data-dir", b],
        &[PASSWORD, &complete],
    );
}

#[test]
fn a_member_leaves_through_the_cli_and_the_owner_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (a, recovery) = init(dir.path(), "a");
    let (b, _) = init(dir.path(), "b");
    let folder = dir.path().join("ortak");
    let f = folder.to_str().unwrap();
    let (code, ..) = cli(
        &["sync", "enable", "--folder", f, "--data-dir", &a],
        &[PASSWORD, &recovery],
    );
    assert_eq!(code, 0);
    pair_by_cli(&a, &b, f);
    let id_b = kapi_store::device::device_id(&open_db(&b)).unwrap();

    // Refusals: the owner cannot leave; a plan with an unknown flag shape is a usage error;
    // without the typed confirmation nothing changes.
    let (code, _, err) = cli(&["sync", "leave", "--data-dir", &a], &[PASSWORD, "ayrıl"]);
    assert_eq!(code, 2);
    assert!(err.contains("Grup sahibi cihaz ayrılamaz"), "{err}");
    assert_eq!(
        cli(
            &["sync", "leave", "--handoff", "lastfm", "--data-dir", &b],
            &[PASSWORD]
        )
        .0,
        2,
        "--handoff needs KAYNAK=CİHAZ"
    );
    assert_eq!(
        cli(&["sync", "leave-approve", "--data-dir", &a], &[PASSWORD]).0,
        2
    );
    let (code, _, err) = cli(&["sync", "leave", "--data-dir", &b], &[PASSWORD, "hayır"]);
    assert_eq!(code, 2);
    assert!(err.contains("Onay verilmedi"), "{err}");
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &b], &[PASSWORD]);
    assert!(!out.contains("Gruptan ayrılma"), "{out}");

    // The member leaves; it owns no source here, so it only has to be heard.
    let (code, out, err) = cli(&["sync", "leave", "--data-dir", &b], &[PASSWORD, "ayrıl"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Ayrılma başladı"), "{out}");
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &b], &[PASSWORD]);
    // Nothing is queued, so the announcement is queued at once.
    assert!(out.contains("Gruptan ayrılma: duyuru kaydı"), "{out}");
    let (da, db_b) = (open_db(&a), open_db(&b));
    let (mut wa, mut wb) = (worker(&da), worker(&db_b));
    for _ in 0..8 {
        for w in [&mut wa, &mut wb] {
            let report = w.tick();
            assert_eq!(report.error, None, "{report:?}");
        }
    }
    drop((wa, wb, da, db_b));
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &b], &[PASSWORD]);
    assert!(out.starts_with("Senkron: kapalı"), "{out}");
    assert!(out.contains("bir gruptan ayrıldı"), "{out}");
    // The owner sees the request and removes the device.
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert!(out.contains("ayrıldığını duyurdu"), "{out}");
    assert!(
        out.contains(&format!("kapi sync leave-approve {id_b}")),
        "{out}"
    );
    let (code, out, err) = cli(
        &["sync", "leave-approve", &id_b, "--data-dir", &a],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("Cihaz gruptan çıkarıldı") && out.contains("yeni anahtar dönemi 2"),
        "{out}"
    );
    let (_, out, _) = cli(&["sync", "status", "--data-dir", &a], &[PASSWORD]);
    assert!(
        out.contains("revoked") && !out.contains("Ayrılma isteği"),
        "{out}"
    );
    // A second approval has nothing left to do.
    assert_eq!(
        cli(
            &["sync", "leave-approve", &id_b, "--data-dir", &a],
            &[PASSWORD]
        )
        .0,
        2
    );
}
