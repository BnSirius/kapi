//! 6.2: `serve` settings from `--config` / `KAPI_*`; precedence and strictness unit tests
//! live next to the parser. Here: the CLI surface only (synthetic dirs, nothing is served).
use kapi_server::{run, Env};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn cli(args: &[&str]) -> (i32, String) {
    let err = Sink::default();
    let mut env = Env {
        prompt: Box::new(|_| String::new()),
        line: Box::new(|_| String::new()),
        kdf: kapi_store::KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(Sink::default()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    let text = String::from_utf8(err.0.lock().unwrap().clone()).unwrap();
    (code, text)
}

fn write(dir: &std::path::Path, text: &str) -> String {
    let path = dir.join("kapi.toml");
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn data_dir_comes_from_the_file_and_the_vault_check_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let file = write(
        dir.path(),
        &format!("data_dir = {:?}\nrole = \"server\"\n", empty),
    );
    let (code, err) = cli(&["serve", "--config", &file]);
    assert_eq!(code, 2);
    assert!(
        err.contains("kasa bulunamadı") && err.contains("empty"),
        "{err}"
    );
}

#[test]
fn cli_data_dir_beats_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "data_dir = \"/from-file\"\n");
    let (code, err) = cli(&["serve", "--config", &file, "--data-dir", "/from-cli"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("/from-cli") && !err.contains("/from-file"),
        "{err}"
    );
}

#[test]
fn bad_files_are_refused_without_echoing_values() {
    let dir = tempfile::tempdir().unwrap();
    for (text, needle) in [
        ("password = \"hunter2hunter2\"\n", "gizli"),
        ("colour = \"x\"\n", "bilinmeyen"),
        ("role = \"admin\"\n", "geçersiz"),
    ] {
        let file = write(dir.path(), text);
        let (code, err) = cli(&["serve", "--config", &file, "--data-dir", "/x"]);
        assert_eq!(code, 2);
        assert!(err.contains(needle) && !err.contains("hunter2"), "{err}");
    }
    let (code, _) = cli(&[
        "serve",
        "--config",
        "/nonexistent/kapi.toml",
        "--data-dir",
        "/x",
    ]);
    assert_eq!(code, 2);
}

#[test]
fn serve_without_any_data_dir_is_a_usage_error_and_cidr_flag_is_validated() {
    assert_eq!(cli(&["serve"]).0, 2);
    assert_eq!(
        cli(&["serve", "--data-dir", "/x", "--trusted-proxy", "10.0.0.1/8"]).0,
        2
    );
}

#[test]
fn public_cors_origins_are_validated_at_startup_with_an_explicit_error() {
    for bad in [
        "*",
        "https://*.example",
        "null",
        "site.example",
        "https://site.example/",
        "https://site.example/path",
        "ftp://site.example",
    ] {
        let (code, err) = cli(&["serve", "--data-dir", "/x", "--public-cors-origin", bad]);
        assert_eq!(code, 2, "{bad}");
        assert!(
            err.contains("--public-cors-origin") && err.contains("geçersiz"),
            "{bad}: {err}"
        );
    }
    // the message never repeats the rejected value
    let (code, err) = cli(&[
        "serve",
        "--data-dir",
        "/x",
        "--public-cors-origin",
        "https://secret-host.invalid/path",
    ]);
    assert_eq!(code, 2);
    assert!(!err.contains("secret-host"), "{err}");
    // a well-formed origin passes validation; the run then stops at the missing vault
    let (code, err) = cli(&[
        "serve",
        "--data-dir",
        "/x",
        "--public-cors-origin",
        "https://site.example",
        "--public-cors-origin=http://localhost:8000",
    ]);
    assert_eq!(code, 2);
    assert!(err.contains("kasa bulunamadı"), "{err}");
}

#[test]
fn public_cors_origins_from_the_file_are_validated_too() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "public_cors_origins = [\"*\"]\n");
    let (code, err) = cli(&["serve", "--config", &file, "--data-dir", "/x"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("public_cors_origins") && err.contains("geçersiz"),
        "{err}"
    );
    let file = write(
        dir.path(),
        "public_cors_origins = [\"https://site.example\"]\n",
    );
    let (code, err) = cli(&["serve", "--config", &file, "--data-dir", "/x"]);
    assert_eq!(code, 2);
    assert!(err.contains("kasa bulunamadı"), "{err}");
}
