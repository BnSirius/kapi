//! 7.5a: the signed update check, package hints, `kapi update ...` and the argument-less launch.
//! Synthetic keys and manifests only; the fetcher is injected (no live network). The one real
//! transport test talks to a loopback server inside the isolated runner.
use kapi_crypto::Key;
use kapi_server::update::{
    self, ApplyError, ApplyOutcome, FetchError, Fetcher, PackageKind, UpdateError, Updater,
};
use kapi_server::{run_with_extras, Desktop, Env, Extras};
use kapi_store::KdfParams;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SEED: [u8; 32] = [7; 32];

fn key() -> Key {
    Key::from_slice(&SEED).unwrap()
}

fn public() -> [u8; 32] {
    kapi_crypto::signing_public_key(&key())
}

fn sign_hex(seed: &Key, message: &[u8]) -> String {
    hex::encode(kapi_crypto::sign(seed, message))
}

fn sign_manifest_hex(seed: &Key, manifest: &[u8]) -> String {
    let mut message = Vec::with_capacity(update::SIGNATURE_DOMAIN.len() + manifest.len());
    message.extend_from_slice(update::SIGNATURE_DOMAIN);
    message.extend_from_slice(manifest);
    sign_hex(seed, &message)
}

/// Far in the future so `apply` (which reads the real clock) always sees a fresh manifest.
const ISSUED: i64 = 4_000_000_000;
const EXPIRES: &str = "2097-01-01T00:00:00Z";

fn manifest_value(version: &str, security: bool, artifacts: Value) -> Value {
    json!({
        "schema": 2,
        "version": version,
        "released": "2026-12-01",
        "security": security,
        "issued": ISSUED,
        "expires": EXPIRES,
        "min_version": "0.0.0",
        "notes_url": format!("https://github.com/BnSirius/kapi/releases/tag/v{version}"),
        "artifacts": artifacts,
    })
}

fn manifest_json(version: &str, security: bool, artifacts: Value) -> Vec<u8> {
    serde_json::to_vec(&manifest_value(version, security, artifacts)).unwrap()
}

fn manifest_with(version: &str, changes: Value) -> Vec<u8> {
    let mut value = manifest_value(version, false, json!([]));
    for (key, new) in changes.as_object().unwrap() {
        if new.is_null() {
            value.as_object_mut().unwrap().remove(key);
        } else {
            value[key] = new.clone();
        }
    }
    serde_json::to_vec(&value).unwrap()
}

/// Serves fixed bodies by URL and counts every request.
#[derive(Default)]
struct Fake {
    files: Mutex<HashMap<String, Vec<u8>>>,
    calls: AtomicUsize,
}

impl Fake {
    fn serve(&self, url: &str, body: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(url.to_owned(), body.to_vec());
    }

    fn publish(&self, manifest: &[u8], signature: &str) {
        self.serve(&format!("{}/latest.json", update::LATEST_BASE), manifest);
        self.serve(
            &format!("{}/latest.json.sig", update::LATEST_BASE),
            signature.as_bytes(),
        );
    }

    fn publish_signed(&self, manifest: &[u8]) {
        self.publish(manifest, &sign_manifest_hex(&key(), manifest));
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

struct Net(Arc<Fake>);

impl Fetcher for Net {
    fn get(&self, url: &str, max: usize, _timeout: Duration) -> Result<Vec<u8>, FetchError> {
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        let body = self
            .0
            .files
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or(FetchError::Network)?;
        if body.len() > max {
            return Err(FetchError::TooLarge);
        }
        Ok(body)
    }
}

fn updater(dir: &Path, fake: &Arc<Fake>, key: [u8; 32], package: PackageKind) -> Updater {
    Updater::new(
        Some(dir),
        Arc::new(Net(Arc::clone(fake))),
        key,
        "0.1.0",
        package,
    )
    .with_log(Arc::new(|_| {}))
}

#[test]
fn a_valid_signature_yields_the_manifest() {
    let manifest = manifest_json("0.2.0", true, json!([]));
    let signature = sign_manifest_hex(&key(), &manifest);
    let parsed = update::verify_and_parse(&manifest, signature.as_bytes(), &public()).unwrap();
    assert_eq!(parsed.version, "0.2.0");
    assert!(parsed.security);
    assert_eq!(parsed.released, "2026-12-01");
    // a trailing newline of the .sig file is fine
    let with_newline = format!("{signature}\n");
    assert!(update::verify_and_parse(&manifest, with_newline.as_bytes(), &public()).is_ok());
}

#[test]
fn a_raw_signature_without_domain_prefix_is_rejected() {
    let manifest = manifest_json("0.2.0", false, json!([]));
    let raw_sig = sign_hex(&key(), &manifest);
    assert_eq!(
        update::verify_and_parse(&manifest, raw_sig.as_bytes(), &public()),
        Err(UpdateError::BadSignature)
    );
}

#[test]
fn bad_signatures_are_refused_before_the_manifest_is_looked_at() {
    let manifest = manifest_json("0.2.0", false, json!([]));
    let signature = sign_manifest_hex(&key(), &manifest);
    // tampered manifest
    let mut tampered = manifest.clone();
    let at = tampered.iter().position(|b| *b == b'0').unwrap();
    tampered[at] = b'1';
    assert_eq!(
        update::verify_and_parse(&tampered, signature.as_bytes(), &public()),
        Err(UpdateError::BadSignature)
    );
    // tampered signature
    let mut flipped = signature.clone().into_bytes();
    flipped[0] = if flipped[0] == b'0' { b'1' } else { b'0' };
    assert_eq!(
        update::verify_and_parse(&manifest, &flipped, &public()),
        Err(UpdateError::BadSignature)
    );
    // wrong key
    let other = Key::from_slice(&[9; 32]).unwrap();
    assert_eq!(
        update::verify_and_parse(
            &manifest,
            signature.as_bytes(),
            &kapi_crypto::signing_public_key(&other)
        ),
        Err(UpdateError::BadSignature)
    );
    // garbage: not hex, wrong length, empty
    for junk in [&b"zz"[..], b"", &signature.as_bytes()[..100], &[0xff, 0xfe]] {
        assert_eq!(
            update::verify_and_parse(&manifest, junk, &public()),
            Err(UpdateError::BadSignature)
        );
    }
    // a valid signature over something that is not a manifest: signed, but not understood
    let rubbish = b"{\"schema\": 3}".to_vec();
    assert_eq!(
        update::verify_and_parse(
            &rubbish,
            sign_manifest_hex(&key(), &rubbish).as_bytes(),
            &public()
        ),
        Err(UpdateError::BadManifest)
    );
}

#[test]
fn oversized_input_is_refused_even_with_a_valid_signature() {
    let big = vec![b' '; update::MAX_MANIFEST_BYTES + 1];
    assert_eq!(
        update::verify_and_parse(&big, sign_manifest_hex(&key(), &big).as_bytes(), &public()),
        Err(UpdateError::TooLarge)
    );
    let manifest = manifest_json("0.2.0", false, json!([]));
    let long = vec![b'a'; update::MAX_SIGNATURE_BYTES + 1];
    assert_eq!(
        update::verify_and_parse(&manifest, &long, &public()),
        Err(UpdateError::TooLarge)
    );
    // the transport enforces the same bound: the updater maps it
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&big);
    let updater = updater(dir.path(), &fake, public(), PackageKind::Aur);
    assert_eq!(updater.check(100).unwrap_err(), UpdateError::TooLarge);
}

#[test]
fn manifest_fields_are_validated() {
    let ok =
        json!({"name": "kapi-0.2.0-x86_64-linux.tar.gz", "sha256": "a".repeat(64), "size": 10});
    let cases = [
        json!([{"name": "../evil", "sha256": "a".repeat(64), "size": 1}]),
        json!([{"name": "x", "sha256": "A".repeat(64), "size": 1}]),
        json!([{"name": "x", "sha256": "a".repeat(63), "size": 1}]),
        json!([{"name": "x", "sha256": "a".repeat(64), "size": -1}]),
    ];
    for artifacts in cases {
        let manifest = manifest_json("0.2.0", false, artifacts);
        assert_eq!(
            update::verify_and_parse(
                &manifest,
                sign_manifest_hex(&key(), &manifest).as_bytes(),
                &public()
            ),
            Err(UpdateError::BadManifest)
        );
    }
    let manifest = manifest_json("0.2.0", false, json!([ok]));
    assert!(update::verify_and_parse(
        &manifest,
        sign_manifest_hex(&key(), &manifest).as_bytes(),
        &public()
    )
    .is_ok());
    for version in ["v0.2.0", "0.2", "0.2.0.1", "01.2.3", "x"] {
        let manifest = manifest_json(version, false, json!([]));
        assert_eq!(
            update::verify_and_parse(
                &manifest,
                sign_manifest_hex(&key(), &manifest).as_bytes(),
                &public()
            ),
            Err(UpdateError::BadManifest),
            "{version}"
        );
    }
}

#[test]
fn expiry_and_minimum_fields_are_required_and_validated() {
    let fine = manifest_with("0.2.0", json!({}));
    assert!(update::verify_and_parse(
        &fine,
        sign_manifest_hex(&key(), &fine).as_bytes(),
        &public()
    )
    .is_ok());
    let cases = [
        json!({"expires": null}),
        json!({"issued": null}),
        json!({"min_version": null}),
        json!({"schema": 1}),
        json!({"expires": "2097-01-01"}),
        json!({"expires": "2097-01-01T00:00:00+02:00"}),
        json!({"expires": "2097-13-01T00:00:00Z"}),
        json!({"issued": "4000000000"}),
        json!({"issued": 0}),
        // expires before issued, and a validity longer than 400 days
        json!({"expires": "2090-01-01T00:00:00Z"}),
        json!({"expires": "2099-01-01T00:00:00Z"}),
        // minimum above the version itself, or not a version
        json!({"min_version": "0.3.0"}),
        json!({"min_version": "latest"}),
    ];
    for changes in cases {
        let manifest = manifest_with("0.2.0", changes.clone());
        assert_eq!(
            update::verify_and_parse(
                &manifest,
                sign_manifest_hex(&key(), &manifest).as_bytes(),
                &public()
            ),
            Err(UpdateError::BadManifest),
            "{changes}"
        );
    }
    let parsed = update::verify_and_parse(
        &fine,
        sign_manifest_hex(&key(), &fine).as_bytes(),
        &public(),
    )
    .unwrap();
    assert_eq!(parsed.issued, ISSUED);
    assert_eq!(parsed.min_version, "0.0.0");
}

#[test]
fn an_expired_manifest_is_refused_with_a_fixed_code_and_a_little_skew_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", false, json!([])));
    let updater = updater(dir.path(), &fake, public(), PackageKind::Deb);
    let expires = 4_007_836_800; // 2097-01-01T00:00:00Z
    assert!(updater.check(expires + update::EXPIRY_SKEW_SECONDS).is_ok());
    assert_eq!(
        updater
            .check(expires + update::EXPIRY_SKEW_SECONDS + 1)
            .unwrap_err(),
        UpdateError::Expired
    );
    let status = updater.status_json();
    assert_eq!(status["error"], "expired");
    assert_eq!(
        status["update_available"], true,
        "the earlier good answer stays cached"
    );
}

#[test]
fn an_older_signed_manifest_is_a_rollback_and_the_mark_survives_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let first = updater(dir.path(), &fake, public(), PackageKind::Deb);
    fake.publish_signed(&manifest_with("0.3.0", json!({"issued": ISSUED})));
    assert!(first.check(100).is_ok());
    // an older (but genuinely signed, still unexpired) manifest of an older release
    fake.publish_signed(&manifest_with("0.2.0", json!({"issued": ISSUED + 5})));
    assert_eq!(first.check(200).unwrap_err(), UpdateError::Rollback);
    // same version but an earlier signing time
    fake.publish_signed(&manifest_with("0.3.0", json!({"issued": ISSUED - 5})));
    assert_eq!(first.check(300).unwrap_err(), UpdateError::Rollback);
    let status = first.status_json();
    assert_eq!(status["error"], "rollback");
    assert_eq!(
        status["latest"], "0.3.0",
        "the rejected one never becomes latest"
    );
    // a new process (fresh Updater, same data dir) still knows the mark
    let again = updater(dir.path(), &fake, public(), PackageKind::Deb);
    assert_eq!(again.check(400).unwrap_err(), UpdateError::Rollback);
    // re-signing the same release later (same or newer issued) is fine, and so is a newer release
    fake.publish_signed(&manifest_with("0.3.0", json!({"issued": ISSUED})));
    assert!(again.check(500).is_ok());
    fake.publish_signed(&manifest_with("0.4.0", json!({"issued": ISSUED + 9})));
    assert!(again.check(600).is_ok());
}

#[test]
fn below_the_signed_minimum_the_update_is_shown_as_urgent() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let updater = updater(dir.path(), &fake, public(), PackageKind::Deb); // installed 0.1.0
    fake.publish_signed(&manifest_with("0.3.0", json!({})));
    updater.check(100).unwrap();
    assert_eq!(updater.status_json()["security"], false);
    fake.publish_signed(&manifest_with("0.3.0", json!({"min_version": "0.2.0"})));
    updater.check(200).unwrap();
    let status = updater.status_json();
    assert_eq!(status["update_available"], true);
    assert_eq!(status["security"], true);
    // the fields survive the cache round trip
    let again = updater_for_read(dir.path());
    assert_eq!(again.status_json()["security"], true);
}

#[test]
fn versions_compare_like_semver() {
    let newer = [
        ("0.2.0", "0.1.9"),
        ("1.0.0", "0.99.99"),
        ("0.10.0", "0.9.0"),
        ("1.0.0", "1.0.0-rc.1"),
        ("1.0.0-rc.2", "1.0.0-rc.1"),
        ("1.0.0-rc.10", "1.0.0-rc.2"),
        ("1.0.0-rc.1", "1.0.0-beta.9"),
        ("1.0.0-rc.1.1", "1.0.0-rc.1"),
        ("1.0.0-alpha.1", "1.0.0-1"),
    ];
    for (a, b) in newer {
        assert_eq!(update::is_newer(a, b), Some(true), "{a} > {b}");
        assert_eq!(update::is_newer(b, a), Some(false), "{b} < {a}");
    }
    assert_eq!(update::is_newer("0.1.0", "0.1.0"), Some(false));
    assert_eq!(update::is_newer("0.1.0+build5", "0.1.0"), Some(false));
    assert_eq!(update::is_newer("nonsense", "0.1.0"), None);
}

#[test]
fn build_metadata_must_be_plain_because_the_version_reaches_urls_and_commands() {
    for bad in [
        "0.2.0+;rm -rf ~",
        "0.2.0+$(x)",
        "0.2.0+a/../b",
        "0.2.0+",
        "0.2.0+a..b",
        "0.2.0+a b",
        "0.2.0+`x`",
        "0.2.0+\n",
    ] {
        assert_eq!(update::is_newer(bad, "0.1.0"), None, "{bad:?}");
    }
    assert_eq!(update::is_newer("0.2.0+build.5-x", "0.1.0"), Some(true));
}

#[test]
fn the_placeholder_key_never_reports_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("9.9.9", true, json!([])));
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    let updater =
        updater(dir.path(), &fake, [0; 32], PackageKind::Aur).with_log(Arc::new(move |line| {
            sink.lock().unwrap().push(line.to_owned())
        }));
    assert_eq!(updater.check(100).unwrap_err(), UpdateError::NoKey);
    assert_eq!(updater.check(200).unwrap_err(), UpdateError::NoKey);
    assert_eq!(fake.calls(), 0, "no request without a real key");
    let status = updater.status_json();
    assert_eq!(status["update_available"], false);
    assert_eq!(status["error"], "no_key");
    assert_eq!(
        lines.lock().unwrap().len(),
        1,
        "one warning, not one per check"
    );
    // the constant shipped in the source is the placeholder until the owner generates the key
    assert_eq!(
        update::embedded_key() == [0; 32],
        update::PUBLIC_KEY_HEX.bytes().all(|b| b == b'0')
    );
}

#[test]
fn a_check_records_the_status_and_the_setting_gates_the_automatic_one() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", true, json!([])));
    let updater = updater(dir.path(), &fake, public(), PackageKind::Deb);

    // default: on; first call is due and fetches both files
    assert!(updater.enabled());
    let first = updater.check_if_due(1_000).unwrap().unwrap();
    assert_eq!(first.version, "0.2.0");
    assert_eq!(fake.calls(), 2);
    // not due again for about a day: no request
    assert_eq!(updater.check_if_due(1_000 + 3600).unwrap(), None);
    assert_eq!(fake.calls(), 2);
    // due after interval + jitter
    let later = 1_000 + update::INTERVAL_SECONDS + update::JITTER_SECONDS as i64 + 1;
    assert!(updater.check_if_due(later).unwrap().is_some());
    assert_eq!(fake.calls(), 4);

    let status = updater.status_json();
    assert_eq!(status["current"], "0.1.0");
    assert_eq!(status["latest"], "0.2.0");
    assert_eq!(status["update_available"], true);
    assert_eq!(status["security"], true);
    assert_eq!(status["package"], "deb");
    assert_eq!(
        status["hint"]["command"],
        "sudo apt install ./kapi-0.2.0-amd64.deb"
    );
    assert_eq!(status["error"], Value::Null);

    // the cache is a private, non-secret file that a fresh process reads back
    let path = dir.path().join(update::STATE_FILE);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let again = updater_for_read(dir.path());
    assert_eq!(again.status_json()["latest"], "0.2.0");

    // off: no fetch at all, and the answer says why
    updater.set_enabled(false).unwrap();
    assert!(!updater.enabled());
    let before = fake.calls();
    assert_eq!(
        updater.check_if_due(later * 10).unwrap_err(),
        UpdateError::Disabled
    );
    assert_eq!(fake.calls(), before);
    assert_eq!(updater.status_json()["enabled"], false);
    // an explicit check still works while the setting is off
    assert!(updater.check(later * 10).is_ok());
    assert_eq!(fake.calls(), before + 2);
}

fn updater_for_read(dir: &Path) -> Updater {
    let fake = Arc::new(Fake::default());
    updater(dir, &fake, public(), PackageKind::Aur)
}

#[test]
fn failures_are_cached_with_a_short_retry_and_do_not_report_updates() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let updater = updater(dir.path(), &fake, public(), PackageKind::Aur);
    // nothing published: the fetch fails
    assert_eq!(updater.check_if_due(10).unwrap_err(), UpdateError::Fetch);
    assert_eq!(updater.status_json()["error"], "fetch");
    assert_eq!(updater.status_json()["update_available"], false);
    // retried within the hour-ish window, not the day
    assert!(updater.seconds_until_due(10) <= update::RETRY_SECONDS + 600);
    // a forged manifest is ignored and never becomes "latest"
    fake.publish(&manifest_json("9.9.9", true, json!([])), &"00".repeat(64));
    assert_eq!(updater.check(20).unwrap_err(), UpdateError::BadSignature);
    assert_eq!(updater.status_json()["latest"], Value::Null);
    assert_eq!(updater.status_json()["error"], "signature");
}

#[test]
fn the_status_json_has_exactly_the_documented_fields() {
    let spec = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/openapi/kapi.json"),
    )
    .unwrap();
    let spec: Value = serde_json::from_str(&spec).unwrap();
    let keys = |schema: &Value| -> Vec<String> {
        let mut names: Vec<String> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        names.sort();
        names
    };
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", false, json!([])));
    let updater = updater(dir.path(), &fake, public(), PackageKind::Aur);
    for status in [updater.status_json(), {
        updater.check(10).unwrap();
        updater.status_json()
    }] {
        let mut actual: Vec<String> = status.as_object().unwrap().keys().cloned().collect();
        actual.sort();
        assert_eq!(actual, keys(&spec["components"]["schemas"]["UpdateStatus"]));
        let mut hint: Vec<String> = status["hint"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        hint.sort();
        assert_eq!(hint, keys(&spec["components"]["schemas"]["UpdateHint"]));
    }
}

#[test]
fn the_install_hint_follows_the_package_type() {
    let command = |kind| update::install_hint(kind, "0.3.0")["command"].clone();
    assert_eq!(command(PackageKind::Aur), "yay -Syu kapi-bin");
    assert_eq!(
        command(PackageKind::Deb),
        "sudo apt install ./kapi-0.3.0-amd64.deb"
    );
    assert_eq!(
        command(PackageKind::Rpm),
        "sudo dnf install ./kapi-0.3.0-x86_64.rpm"
    );
    assert_eq!(
        command(PackageKind::Docker),
        "docker compose pull && docker compose up -d"
    );
    assert_eq!(command(PackageKind::Tarball), "kapi update apply");
    assert_eq!(command(PackageKind::AppImage), Value::Null);
    assert_eq!(command(PackageKind::Unknown), Value::Null);
    for kind in [
        PackageKind::Aur,
        PackageKind::Deb,
        PackageKind::Rpm,
        PackageKind::Docker,
    ] {
        assert_eq!(
            update::install_hint(kind, "1.0.0")["apply_supported"],
            false
        );
    }
    assert_eq!(
        update::install_hint(PackageKind::Tarball, "1.0.0")["apply_supported"],
        true
    );
}

#[test]
fn the_package_type_comes_from_the_marker() {
    for (word, kind) in [
        ("aur\n", PackageKind::Aur),
        ("deb", PackageKind::Deb),
        ("rpm", PackageKind::Rpm),
        ("appimage\n", PackageKind::AppImage),
        ("tarball\n", PackageKind::Tarball),
        ("docker\n", PackageKind::Docker),
        ("snap", PackageKind::Unknown),
        ("", PackageKind::Unknown),
    ] {
        assert_eq!(PackageKind::parse(word), kind, "{word:?}");
    }
    let root = tempfile::tempdir().unwrap();
    let lib = root.path().join("usr/lib/kapi");
    let bin = root.path().join("usr/bin");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("kapi");
    // no marker yet
    let candidates = update::marker_candidates(&lib, Some(&exe));
    assert_eq!(update::detect_package(&candidates), PackageKind::Unknown);
    // beside the binary (tarball installs)
    std::fs::write(bin.join("kapi.package-type"), "tarball\n").unwrap();
    assert_eq!(update::detect_package(&candidates), PackageKind::Tarball);
    // the packaged marker wins
    std::fs::write(lib.join("package-type"), "aur\n").unwrap();
    assert_eq!(update::detect_package(&candidates), PackageKind::Aur);
    // `<exe dir>/../lib/kapi` is found without any configuration (also inside an AppImage)
    assert_eq!(
        update::libexec_dir(Some(&exe), None)
            .canonicalize()
            .unwrap(),
        lib.canonicalize().unwrap()
    );
    // the environment override wins; an empty one is ignored
    assert_eq!(
        update::libexec_dir(Some(&exe), Some(std::ffi::OsStr::new("/x/y"))),
        PathBuf::from("/x/y")
    );
    assert_eq!(
        update::libexec_dir(None, Some(std::ffi::OsStr::new(""))),
        PathBuf::from(update::DEFAULT_LIBEXEC)
    );
}

// ---- apply (tarball) ----------------------------------------------------------------------

struct Release {
    tarball: Vec<u8>,
    name: String,
}

/// A fake release archive built with the system `tar`: `kapi-<v>-<arch>-linux/{kapi,kapi-tray}`.
fn release(version: &str, kapi_body: &[u8], tray_body: &[u8]) -> Release {
    let name = format!("kapi-{version}-{}-linux", std::env::consts::ARCH);
    let work = tempfile::tempdir().unwrap();
    let folder = work.path().join(&name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("kapi"), kapi_body).unwrap();
    std::fs::write(folder.join("kapi-tray"), tray_body).unwrap();
    std::fs::write(folder.join("LICENSE"), b"x").unwrap();
    let out = std::process::Command::new("tar")
        .arg("-czf")
        .arg("-")
        .arg("-C")
        .arg(work.path())
        .arg(&name)
        .output()
        .expect("tar");
    assert!(out.status.success());
    Release {
        tarball: out.stdout,
        name: format!("{name}.tar.gz"),
    }
}

fn publish_release(
    fake: &Arc<Fake>,
    version: &str,
    release: &Release,
    claimed_sha: Option<String>,
) {
    let sha = claimed_sha.unwrap_or_else(|| hex::encode(Sha256::digest(&release.tarball)));
    fake.publish_signed(&manifest_json(
        version,
        false,
        json!([{"name": release.name, "sha256": sha, "size": release.tarball.len()}]),
    ));
    fake.serve(
        &format!("{}/v{version}/{}", update::TAG_BASE, release.name),
        &release.tarball,
    );
}

fn install_dir(dir: &Path) -> (PathBuf, PathBuf) {
    let exe = dir.join("kapi");
    let tray = dir.join("kapi-tray");
    std::fs::write(&exe, b"\x7fELF old core").unwrap();
    std::fs::write(&tray, b"\x7fELF old tray").unwrap();
    (exe, tray)
}

#[test]
fn apply_replaces_the_binaries_after_the_checksum_matches() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, None);
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);

    assert_eq!(
        updater.apply(&exe),
        Ok(ApplyOutcome::Updated("0.2.0".to_owned()))
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF new core");
    assert_eq!(std::fs::read(&tray).unwrap(), b"\x7fELF new tray");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
        0o755
    );
    // no staging leftovers
    let names: Vec<String> = std::fs::read_dir(bin.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn apply_without_an_installed_tray_leaves_it_out() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let exe = bin.path().join("kapi");
    std::fs::write(&exe, b"\x7fELF old core").unwrap();
    let fake = Arc::new(Fake::default());
    publish_release(
        &fake,
        "0.2.0",
        &release("0.2.0", b"\x7fELF new", b"\x7fELF t"),
        None,
    );
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert!(updater.apply(&exe).is_ok());
    assert!(!bin.path().join("kapi-tray").exists());
}

#[test]
fn apply_refuses_a_wrong_checksum_and_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, Some("b".repeat(64)));
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert_eq!(updater.apply(&exe), Err(ApplyError::Checksum));
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF old core");
    assert_eq!(std::fs::read(&tray).unwrap(), b"\x7fELF old tray");
}

#[test]
fn apply_refuses_what_is_not_an_executable_or_not_there() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, _tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    // a signed, checksum-correct archive whose "kapi" is not an ELF file
    publish_release(
        &fake,
        "0.2.0",
        &release("0.2.0", b"#!/bin/sh\n", b"\x7fELF t"),
        None,
    );
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert_eq!(updater.apply(&exe), Err(ApplyError::Extract));
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF old core");
    // the manifest lists no archive for this machine
    fake.publish_signed(&manifest_json("0.3.0", false, json!([])));
    assert_eq!(updater.apply(&exe), Err(ApplyError::NoArtifact));
}

#[test]
fn apply_is_refused_for_every_other_package_type_and_when_current() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, _) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    publish_release(
        &fake,
        "0.2.0",
        &release("0.2.0", b"\x7fELF n", b"\x7fELF t"),
        None,
    );
    for kind in [
        PackageKind::Aur,
        PackageKind::Deb,
        PackageKind::Rpm,
        PackageKind::AppImage,
        PackageKind::Docker,
        PackageKind::Unknown,
    ] {
        let updater = updater(data.path(), &fake, public(), kind);
        assert_eq!(updater.apply(&exe), Err(ApplyError::NotTarball), "{kind:?}");
    }
    assert_eq!(fake.calls(), 0, "refused before any request");
    // same version as installed: nothing to do
    fake.publish_signed(&manifest_json("0.1.0", false, json!([])));
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert_eq!(updater.apply(&exe), Ok(ApplyOutcome::UpToDate));
    // a signature problem stops it before the archive is touched
    fake.publish(&manifest_json("0.2.0", false, json!([])), &"00".repeat(64));
    assert_eq!(
        updater.apply(&exe),
        Err(ApplyError::Check(UpdateError::BadSignature))
    );
}

// ---- CLI -----------------------------------------------------------------------------------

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

fn desktop() -> Desktop {
    Desktop {
        keyring: Arc::new(|| Err(kapi_desktop::keyring::UNAVAILABLE)),
        enroll_keyring: Arc::new(|| Err(kapi_desktop::keyring::UNAVAILABLE)),
        systemctl: Arc::new(|_| Ok(0)),
        config_home: None,
        executable: None,
    }
}

fn run(extras: &Extras, args: &[&str]) -> (i32, String, String) {
    let (out, err) = (Sink::default(), Sink::default());
    let mut env = Env {
        prompt: Box::new(|_| String::new()),
        line: Box::new(|_| String::new()),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run_with_extras(&args, &mut env, &desktop(), extras);
    (code, out.text(), err.text())
}

type Launched = Arc<Mutex<Vec<Vec<PathBuf>>>>;

fn extras(fake: &Arc<Fake>, package: PackageKind, libexec: &Path, launched: Launched) -> Extras {
    let fake = Arc::clone(fake);
    Extras {
        updater: Box::new(move |dir| {
            Updater::new(
                dir,
                Arc::new(Net(Arc::clone(&fake))),
                public(),
                "0.1.0",
                package,
            )
            .with_log(Arc::new(|_| {}))
        }),
        exe: Some(PathBuf::from("/nonexistent/bin/kapi")),
        libexec: libexec.to_owned(),
        launch: Box::new(move |app, arguments| {
            let mut line = vec![app.to_owned()];
            line.extend(arguments.iter().map(PathBuf::from));
            launched.lock().unwrap().push(line);
            0
        }),
    }
}

#[test]
fn kapi_update_check_prints_the_result_and_the_hint() {
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", true, json!([])));
    let none = tempfile::tempdir().unwrap();
    let launched = Launched::default();
    let e = extras(&fake, PackageKind::Aur, none.path(), launched);
    let (code, out, err) = run(&e, &["update", "check"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("En yeni sürüm: 0.2.0 (2026-12-01)"), "{out}");
    assert!(out.contains("GÜVENLİK"), "{out}");
    assert!(out.contains("yay -Syu kapi-bin"), "{out}");
    // without --data-dir nothing is written anywhere
    // with it, the result is cached for the API
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().to_str().unwrap();
    let (code, _, _) = run(&e, &["update", "check", "--data-dir", dir]);
    assert_eq!(code, 0);
    assert!(data.path().join(update::STATE_FILE).is_file());
    // current version
    fake.publish_signed(&manifest_json("0.1.0", false, json!([])));
    let (code, out, _) = run(&e, &["update", "check"]);
    assert_eq!(code, 0);
    assert!(out.contains("kapi güncel."), "{out}");
}

#[test]
fn kapi_update_check_fails_closed_on_a_bad_signature_and_apply_is_tarball_only() {
    let fake = Arc::new(Fake::default());
    fake.publish(&manifest_json("0.2.0", false, json!([])), &"11".repeat(64));
    let none = tempfile::tempdir().unwrap();
    let launched = Launched::default();
    let e = extras(&fake, PackageKind::Rpm, none.path(), Arc::clone(&launched));
    let (code, out, err) = run(&e, &["update", "check"]);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(err.contains("imzası doğrulanamadı"), "{err}");
    let (code, _, err) = run(&e, &["update", "apply"]);
    assert_eq!(code, 2);
    assert!(err.contains("yalnız tar.gz"), "{err}");
    // unknown actions are plain usage errors
    let (code, _, _) = run(&e, &["update", "now"]);
    assert_eq!(code, 2);
    let (code, _, _) = run(&e, &["update"]);
    assert_eq!(code, 2);
    assert!(launched.lock().unwrap().is_empty());
}

#[test]
fn kapi_without_arguments_launches_the_app_only_when_it_is_installed() {
    use std::os::unix::fs::PermissionsExt;
    let fake = Arc::new(Fake::default());
    let libexec = tempfile::tempdir().unwrap();
    let launched = Launched::default();
    let e = extras(
        &fake,
        PackageKind::Aur,
        libexec.path(),
        Arc::clone(&launched),
    );
    // server / Docker builds: no kapi-app, the usual usage error (exit 2, fixed message)
    let (code, out, err) = run(&e, &[]);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(err.contains("İşlem tamamlanamadı"), "{err}");
    assert!(launched.lock().unwrap().is_empty());
    // a file that is not executable does not count
    let app = libexec.path().join("kapi-app");
    std::fs::write(&app, b"x").unwrap();
    assert_eq!(run(&e, &[]).0, 2);
    // installed: launched, with the program path only
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, _) = run(&e, &[]);
    assert_eq!(code, 0);
    assert_eq!(*launched.lock().unwrap(), vec![vec![app.clone()]]);
    // the autostart entry's `--background` is the one argument that is passed on
    let (code, _, _) = run(&e, &["--background"]);
    assert_eq!(code, 0);
    assert_eq!(
        launched.lock().unwrap()[1],
        vec![app.clone(), PathBuf::from("--background")]
    );
    // anything else keeps the old behaviour: no launch
    for args in [&["bogus"][..], &["--background", "x"], &["serve"]] {
        let (code, _, _) = run(&e, args);
        assert_eq!(code, 2, "{args:?}");
    }
    assert_eq!(launched.lock().unwrap().len(), 2);
    // beside the binary (Tauri .deb/.rpm: /usr/bin/kapi-app) counts too
    let bin = tempfile::tempdir().unwrap();
    let sibling = bin.path().join("kapi-app");
    std::fs::write(&sibling, b"x").unwrap();
    std::fs::set_permissions(&sibling, std::fs::Permissions::from_mode(0o755)).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let mut other = extras(&fake, PackageKind::Deb, empty.path(), Arc::clone(&launched));
    other.exe = Some(bin.path().join("kapi"));
    assert_eq!(run(&other, &[]).0, 0);
    assert_eq!(launched.lock().unwrap()[2], vec![sibling]);
    // `--version` is unchanged
    let (code, out, _) = run(&e, &["--version"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("kapi "));
}

#[test]
fn what_scripts_update_key_py_signs_the_core_verifies() {
    // The same pair is asserted in scripts/tests/test_update_key.py (pure-Python Ed25519 signer).
    assert_eq!(
        hex::encode(public()),
        "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
    );
    let signature = hex::decode(
        "b835d5921c6417b2340e82d6e88c2188890ee6965d8f370a46182e58ad4f379e5101a4d40a7a276fc4ceb61b07396c1a5967e5f697ca2d1ab67900644fc31804",
    )
    .unwrap();
    let signature: [u8; 64] = signature.try_into().unwrap();
    assert!(kapi_crypto::verify(&public(), b"kapi update vector", &signature).is_ok());
    assert_eq!(
        sign_hex(&key(), b"kapi update vector"),
        hex::encode(signature)
    );
}

// ---- real transport ------------------------------------------------------------------------

/// A one-shot-per-connection HTTP/1.1 server on loopback: `(status line, body)` per request path.
fn local_server(routes: Vec<(&'static str, &'static str, Vec<u8>)>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 2048];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
            let (status, body) = routes
                .iter()
                .find(|(p, _, _)| *p == path)
                .map_or(("404 Not Found", Vec::new()), |(_, s, b)| (*s, b.clone()));
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    port
}

#[test]
fn the_real_transport_bounds_the_body_and_rejects_errors() {
    let port = local_server(vec![
        ("/ok", "200 OK", b"hello".to_vec()),
        ("/big", "200 OK", vec![b'x'; 5000]),
        ("/err", "500 Internal Server Error", b"oops".to_vec()),
    ]);
    let fetcher = update::HttpsFetcher::insecure_for_tests();
    let url = |p: &str| format!("http://127.0.0.1:{port}{p}");
    let wait = Duration::from_secs(5);
    assert_eq!(fetcher.get(&url("/ok"), 100, wait).unwrap(), b"hello");
    assert_eq!(
        fetcher.get(&url("/big"), 100, wait),
        Err(FetchError::TooLarge)
    );
    assert_eq!(
        fetcher.get(&url("/err"), 100, wait),
        Err(FetchError::Network)
    );
    assert_eq!(
        fetcher.get(&url("/missing"), 100, wait),
        Err(FetchError::Network)
    );
    // the production transport refuses plain HTTP outright
    assert_eq!(
        update::HttpsFetcher::new().get(&url("/ok"), 100, wait),
        Err(FetchError::Network)
    );
}

#[test]
fn apply_without_a_state_dir_is_refused_and_installs_nothing() {
    let bin = tempfile::tempdir().unwrap();
    let (exe, tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, None);
    let updater = Updater::new(
        None,
        Arc::new(Net(Arc::clone(&fake))),
        public(),
        "0.1.0",
        PackageKind::Tarball,
    )
    .with_log(Arc::new(|_| {}));
    let before = fake.calls.load(Ordering::SeqCst);
    assert_eq!(updater.apply(&exe), Err(ApplyError::NoState));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        before,
        "nothing is even fetched"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF old core");
    assert_eq!(std::fs::read(&tray).unwrap(), b"\x7fELF old tray");
}

#[test]
fn apply_enforces_the_rollback_mark_across_updaters_on_one_dir() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, _tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("1.5.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "1.5.0", &archive, None);
    let first = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert_eq!(
        first.apply(&exe),
        Ok(ApplyOutcome::Updated("1.5.0".to_owned()))
    );
    // an older, genuinely signed manifest is replayed; a new process on the same dir refuses it
    fake.publish_signed(&manifest_with("1.2.0", json!({"issued": ISSUED - 50})));
    let second = updater(data.path(), &fake, public(), PackageKind::Tarball);
    assert_eq!(
        second.apply(&exe),
        Err(ApplyError::Check(UpdateError::Rollback))
    );
}

type Dirs = Arc<Mutex<Vec<Option<PathBuf>>>>;

fn recording_extras(fake: &Arc<Fake>, seen: &Dirs) -> Extras {
    let fake = Arc::clone(fake);
    let seen = Arc::clone(seen);
    let none = tempfile::tempdir().unwrap();
    let mut e = extras(
        &fake,
        PackageKind::Tarball,
        none.path(),
        Launched::default(),
    );
    let base = std::mem::replace(&mut e.updater, Box::new(|_| unreachable!()));
    e.updater = Box::new(move |dir| {
        seen.lock().unwrap().push(dir.map(Path::to_owned));
        base(dir)
    });
    e
}

#[test]
fn kapi_update_uses_the_service_data_dir_when_no_flag_is_given() {
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.1.0", false, json!([])));
    let data = tempfile::tempdir().unwrap();
    let conf = tempfile::tempdir().unwrap();
    let file = conf.path().join("kapi.toml");
    std::fs::write(&file, format!("data_dir = {:?}\n", data.path())).unwrap();
    let seen = Dirs::default();
    let e = recording_extras(&fake, &seen);
    for action in ["check", "apply"] {
        let (code, _, err) = run(&e, &["update", action, "--config", file.to_str().unwrap()]);
        assert_eq!(code, 0, "{action}: {err}");
    }
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Some(data.path().to_owned()), Some(data.path().to_owned())]
    );
    assert!(data.path().join(update::STATE_FILE).is_file());
    // an explicit --data-dir still wins
    let other = tempfile::tempdir().unwrap();
    let (code, _, _) = run(
        &e,
        &[
            "update",
            "check",
            "--config",
            file.to_str().unwrap(),
            "--data-dir",
            other.path().to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(
        seen.lock().unwrap().last().unwrap().as_deref(),
        Some(other.path())
    );
}

#[test]
fn kapi_update_apply_without_any_data_dir_is_refused_with_a_clear_message() {
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", false, json!([])));
    let seen = Dirs::default();
    let e = recording_extras(&fake, &seen);
    let (code, out, err) = run(&e, &["update", "apply"]);
    assert_eq!(code, 2, "{out}");
    assert!(err.contains("--data-dir"), "{err}");
}

// ---- K43: the rollback mark must be on disk before anything is installed -----------------------

/// Makes `update.json` unwritable (a non-empty directory where the file belongs): the atomic
/// rename of the state file onto it fails, while reading it just yields a fresh state.
fn block_state_file(dir: &Path) {
    let path = dir.join("update.json");
    let _ = std::fs::remove_file(&path);
    std::fs::create_dir_all(path.join("blocker")).unwrap();
}

#[test]
fn apply_installs_nothing_when_the_rollback_mark_cannot_be_saved() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, None);
    block_state_file(data.path());
    let updater = updater(data.path(), &fake, public(), PackageKind::Tarball);

    assert_eq!(updater.apply(&exe), Err(ApplyError::StateWrite));
    // the manifest and its signature were fetched, the archive was not
    assert_eq!(fake.calls(), 2);
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF old core");
    assert_eq!(std::fs::read(&tray).unwrap(), b"\x7fELF old tray");
    let names = std::fs::read_dir(bin.path()).unwrap().count();
    assert_eq!(names, 2, "no staging leftovers");
}

/// Blocks the state file the moment the archive is requested, i.e. after the mark was saved
/// and before the post-install cache write.
struct BlockOnArchive {
    inner: Net,
    dir: PathBuf,
}
impl Fetcher for BlockOnArchive {
    fn get(&self, url: &str, max: usize, timeout: Duration) -> Result<Vec<u8>, FetchError> {
        if url.ends_with(".tar.gz") {
            block_state_file(&self.dir);
        }
        self.inner.get(url, max, timeout)
    }
}

#[test]
fn a_failed_cache_write_after_install_is_reported_not_hidden() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, _tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, None);
    let updater = Updater::new(
        Some(data.path()),
        Arc::new(BlockOnArchive {
            inner: Net(Arc::clone(&fake)),
            dir: data.path().to_owned(),
        }),
        public(),
        "0.1.0",
        PackageKind::Tarball,
    )
    .with_log(Arc::new(|_| {}));

    assert_eq!(
        updater.apply(&exe),
        Ok(ApplyOutcome::UpdatedStateUnsaved("0.2.0".to_owned()))
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF new core");
}

#[test]
fn kapi_update_apply_says_so_when_the_state_file_cannot_be_written() {
    let data = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (exe, _tray) = install_dir(bin.path());
    let fake = Arc::new(Fake::default());
    let archive = release("0.2.0", b"\x7fELF new core", b"\x7fELF new tray");
    publish_release(&fake, "0.2.0", &archive, None);
    block_state_file(data.path());
    let mut e = extras(&fake, PackageKind::Tarball, bin.path(), Launched::default());
    e.exe = Some(exe.clone());
    let dir = data.path().to_str().unwrap();
    let (code, _, err) = run(&e, &["update", "apply", "--data-dir", dir]);
    assert_ne!(code, 0);
    assert!(err.contains("update.json"), "{err}");
    assert!(err.contains("hiçbir şey indirilmedi"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF old core");
}

// ---- 7.5c "Şimdi denetle" (POST /v1/update/check through the host) ---------------------------

fn manual(dir: &Path, fake: &Arc<Fake>, key: [u8; 32]) -> update::ApiHost {
    update::ApiHost::new(Arc::new(updater(dir, fake, key, PackageKind::Aur)))
}

fn done(outcome: kapi_api::update_routes::CheckNow) -> Value {
    match outcome {
        kapi_api::update_routes::CheckNow::Done(status) => status,
        _ => panic!("expected a finished check"),
    }
}

#[test]
fn a_manual_check_runs_the_same_verified_path_and_stores_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", true, json!([])));
    let host = manual(dir.path(), &fake, public());
    let status = done(host.check_now_at(1_000));
    assert_eq!(status["latest"], "0.2.0");
    assert_eq!(status["update_available"], true);
    assert_eq!(status["security"], true);
    assert_eq!(status["error"], Value::Null);
    assert_eq!(fake.calls(), 2);
    // stored: the cached read (GET) shows the same without touching the network
    use kapi_api::update_routes::UpdateHost;
    assert_eq!(host.status()["latest"], "0.2.0");
    assert_eq!(fake.calls(), 2);
}

#[test]
fn a_bad_signature_is_reported_in_the_status_not_as_an_http_error() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish(&manifest_json("0.2.0", false, json!([])), &"00".repeat(64));
    let host = manual(dir.path(), &fake, public());
    let status = done(host.check_now_at(1_000));
    assert_eq!(status["error"], "signature");
    assert_eq!(status["update_available"], false);
}

#[test]
fn manual_checks_are_limited_to_one_per_minute_and_off_refuses() {
    use kapi_api::update_routes::CheckNow;
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    fake.publish_signed(&manifest_json("0.2.0", false, json!([])));
    let host = manual(dir.path(), &fake, public());
    done(host.check_now_at(1_000));
    match host.check_now_at(1_010) {
        CheckNow::TooSoon { retry_after_s } => assert_eq!(retry_after_s, 50),
        _ => panic!("expected the rate limit"),
    }
    assert_eq!(fake.calls(), 2, "the refused call made no request");
    done(host.check_now_at(1_060));
    assert_eq!(fake.calls(), 4);
    // switched off: refused before anything else
    use kapi_api::update_routes::UpdateHost;
    host.set_enabled(false).unwrap();
    assert!(matches!(host.check_now_at(9_000), CheckNow::Disabled));
    assert_eq!(fake.calls(), 4);
}

#[test]
fn the_placeholder_key_makes_no_request_and_says_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let host = manual(dir.path(), &fake, [0u8; 32]);
    let status = done(host.check_now_at(1_000));
    assert_eq!(status["error"], "no_key");
    assert_eq!(fake.calls(), 0);
    // no budget used: asking again right away is answered the same way
    assert_eq!(done(host.check_now_at(1_001))["error"], "no_key");
}
