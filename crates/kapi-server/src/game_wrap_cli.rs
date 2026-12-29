//! `kapi game-wrap` CLI wrapper for external game launchers (Lutris, Heroic, Steam custom
//! launch options, shell scripts): announces `playing_now`, runs the game command while
//! measuring wall-clock time, then announces `stopped` and (when `elapsed_s >= min_seconds`)
//! records an exact `session` event.
//!
//! Security:
//! * Tokens are NEVER accepted as CLI flags (avoiding process-list / `ps` exposure): only
//!   `--token-env` (default `KAPI_GAME_TOKEN`) or `--token-file <path>`.
//! * Plain `http://` is permitted for loopback hosts only; any non-loopback URL must use
//!   `https://` (via `sync_push::validate_target(_, true)`).
//! * Scrobble requests are strictly best-effort with short timeouts and never block or alter
//!   the wrapped command's exit code.
use crate::sync_push::validate_target;
use crate::Env;
use kapi_model::{py_len, py_strip, Utc};
use kapi_sources::http::NoBlockedTargets;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const DEFAULT_URL: &str = "http://127.0.0.1:8765";
pub const DEFAULT_TOKEN_ENV: &str = "KAPI_GAME_TOKEN";
pub const DEFAULT_MIN_SECONDS: u64 = 30;
pub const CLIENT_NAME: &str = "kapi-game-wrap";

const MAX_TOKEN_FILE_BYTES: u64 = 4096;
const MAX_DURATION_SECONDS: u64 = 86_400 * 7;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

/// Parsed options for `kapi game-wrap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameWrapArgs {
    pub game: String,
    pub platform: Option<String>,
    pub external_id: Option<String>,
    pub url: String,
    pub token_env: String,
    pub token_file: Option<PathBuf>,
    pub min_seconds: u64,
    pub dry_run: bool,
    pub command: Vec<String>,
}

/// Opaque best-effort transport error for game scrobble HTTP calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrobbleError;

/// Injectable child-process runner returning `(exit_code, elapsed)` on spawn success.
pub type ChildRunner<'a> = dyn Fn(&[String]) -> Option<(i32, Duration)> + 'a;

/// Abstract HTTP sender for game scrobble payloads (injectable in tests without real network).
pub trait ScrobbleSender {
    fn send(&self, endpoint: &str, token: &str, payload: &Value) -> Result<(), ScrobbleError>;
}

/// Real best-effort HTTP sender using rustls, no proxy, no redirects and short timeouts.
pub struct HttpScrobbleSender {
    client: reqwest::Client,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for HttpScrobbleSender {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl HttpScrobbleSender {
    pub fn new() -> Result<Self, ScrobbleError> {
        let client = kapi_sources::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .dns_resolver(Arc::new(NoBlockedTargets))
            .build()
            .map_err(|_| ScrobbleError)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ScrobbleError)?;
        Ok(Self {
            client,
            runtime: Some(runtime),
        })
    }
}

impl ScrobbleSender for HttpScrobbleSender {
    fn send(&self, endpoint: &str, token: &str, payload: &Value) -> Result<(), ScrobbleError> {
        let body = serde_json::to_vec(payload).map_err(|_| ScrobbleError)?;
        let runtime = self.runtime.as_ref().ok_or(ScrobbleError)?;
        let client = &self.client;
        runtime.block_on(async {
            let auth_header = Zeroizing::new(format!("Bearer {token}"));
            let response = client
                .post(endpoint)
                .header("content-type", "application/json")
                .header("accept", "application/json")
                .header("accept-encoding", "identity")
                .header("authorization", auth_header.as_str())
                .body(body)
                .send()
                .await
                .map_err(|_| ScrobbleError)?;
            if response.status().is_success() {
                Ok(())
            } else {
                Err(ScrobbleError)
            }
        })
    }
}

/// Validates and builds the `POST /v1/games/scrobble` endpoint URL.
/// Accepts loopback `http://` or remote `https://`; rejects non-loopback `http://`,
/// credentials, queries, fragments, and metadata/blocked hosts.
pub fn scrobble_endpoint(base_url: &str) -> Result<String, &'static str> {
    let valid = validate_target(base_url, true).ok_or(
        "Geçersiz sunucu adresi: yerel loopback http:// veya uzak https:// adresi kullan.",
    )?;
    let mut parsed = url::Url::parse(&valid).map_err(|_| "Geçersiz sunucu adresi.")?;
    let path = format!("{}/v1/games/scrobble", parsed.path().trim_end_matches('/'));
    parsed.set_path(&path);
    Ok(parsed.to_string())
}

fn read_token_file(path: &Path) -> Result<Zeroizing<String>, &'static str> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = opts.open(path).map_err(|error| {
        #[cfg(unix)]
        if matches!(
            error.raw_os_error(),
            Some(libc::ELOOP | libc::ENXIO | libc::EISDIR)
        ) {
            return "Token dosyası geçersiz veya çok büyük.";
        }
        "Token dosyası okunamadı."
    })?;
    let meta = file.metadata().map_err(|_| "Token dosyası okunamadı.")?;
    if !meta.is_file() || meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err("Token dosyası geçersiz veya çok büyük.");
    }
    let mut buf = Zeroizing::new(Vec::new());
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "Token dosyası okunamadı.")?;
    if buf.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err("Token dosyası geçersiz veya çok büyük.");
    }
    let raw = std::str::from_utf8(&buf).map_err(|_| "Token dosyası okunamadı.")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
        return Err("Token dosyası boş veya geçersiz.");
    }
    Ok(Zeroizing::new(trimmed.to_owned()))
}

fn resolve_token(
    args: &GameWrapArgs,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Zeroizing<String>>, &'static str> {
    if let Some(path) = &args.token_file {
        return read_token_file(path).map(Some);
    }
    Ok(get_env(&args.token_env)
        .map(Zeroizing::new)
        .and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| Zeroizing::new(trimmed.to_owned()))
        }))
}

#[cfg(unix)]
static SIGNAL_GUARD_LOCK: Mutex<()> = Mutex::new(());
/// Positive: published child PID to forward signals to.
/// Negative: `-sig` received before the child PID was published.
/// Zero: idle.
#[cfg(unix)]
static CHILD_SIGNAL_STATE: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn forward_signal(sig: libc::c_int) {
    let mut current = CHILD_SIGNAL_STATE.load(Ordering::SeqCst);
    loop {
        if current > 0 {
            unsafe {
                libc::kill(current, sig);
            }
            break;
        }
        match CHILD_SIGNAL_STATE.compare_exchange_weak(
            current,
            -sig,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => break,
            Err(next) => current = next,
        }
    }
}

#[cfg(unix)]
struct SignalGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_int: libc::sigaction,
    prev_term: libc::sigaction,
}

#[cfg(unix)]
impl SignalGuard {
    fn install() -> Self {
        let lock = SIGNAL_GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        CHILD_SIGNAL_STATE.store(0, Ordering::SeqCst);
        let mut prev_int: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_term: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = forward_signal as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = 0;
            libc::sigaction(libc::SIGINT, &action, &mut prev_int);
            libc::sigaction(libc::SIGTERM, &action, &mut prev_term);
        }
        Self {
            _lock: lock,
            prev_int,
            prev_term,
        }
    }

    fn attach(&self, child_pid: u32) {
        if let Ok(pid) = i32::try_from(child_pid) {
            if pid > 0 {
                let prev = CHILD_SIGNAL_STATE.swap(pid, Ordering::SeqCst);
                if prev < 0 {
                    unsafe {
                        libc::kill(pid, -prev);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for SignalGuard {
    fn drop(&mut self) {
        CHILD_SIGNAL_STATE.store(0, Ordering::SeqCst);
        unsafe {
            libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
            libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
        }
    }
}

fn exit_code_from_status(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            status.signal().map_or(1, |sig| 128 + sig)
        }
        #[cfg(not(unix))]
        {
            1
        }
    })
}

const SCRUBBED_TOKEN_ENVS: &[&str] = &[DEFAULT_TOKEN_ENV, "KAPI_MCP_TOKEN", "KAPI_TOKEN"];

fn scrub_child_env(cmd: &mut ProcessCommand, token_env: &str) {
    if !token_env.is_empty() {
        cmd.env_remove(token_env);
    }
    for var in SCRUBBED_TOKEN_ENVS {
        cmd.env_remove(var);
    }
    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str() {
            if name.starts_with("KAPI_") && name.ends_with("_TOKEN") {
                cmd.env_remove(name);
            }
        }
    }
}

fn run_child_process(command: &[String], token_env: &str) -> Option<(i32, Duration)> {
    let (program, rest) = command.split_first()?;
    let mut cmd = ProcessCommand::new(program);
    cmd.args(rest);
    scrub_child_env(&mut cmd, token_env);
    let started = Instant::now();
    #[cfg(unix)]
    let status = {
        let guard = SignalGuard::install();
        let mut child = cmd.spawn().ok()?;
        guard.attach(child.id());
        child.wait().ok()?
    };
    #[cfg(not(unix))]
    let status = cmd.status().ok()?;
    let elapsed = started.elapsed();
    Some((exit_code_from_status(status), elapsed))
}

fn playing_now_payload(args: &GameWrapArgs) -> Value {
    let mut payload = json!({
        "kind": "playing_now",
        "game": args.game,
    });
    if let Some(platform) = &args.platform {
        payload["platform"] = json!(platform);
    }
    if let Some(external_id) = &args.external_id {
        payload["external_id"] = json!(external_id);
    }
    payload
}

fn session_payload(
    args: &GameWrapArgs,
    started_at: Utc,
    duration_s: u64,
    session_id: Option<String>,
) -> Value {
    let mut payload = json!({
        "kind": "session",
        "game": args.game,
        "started_at": started_at.json(),
        "duration_s": duration_s,
        "client": CLIENT_NAME,
        "estimated": false,
    });
    if let Some(platform) = &args.platform {
        payload["platform"] = json!(platform);
    }
    if let Some(external_id) = &args.external_id {
        payload["external_id"] = json!(external_id);
    }
    if let Some(sid) = session_id {
        payload["session_id"] = json!(sid);
    }
    payload
}

/// Validates `--game`, `--platform`, `--external-id` lengths during CLI parsing.
pub(crate) fn clean_flag_text(raw: &str, max_chars: usize) -> Result<String, ()> {
    let trimmed = py_strip(raw);
    if trimmed.is_empty() || py_len(trimmed) > max_chars {
        return Err(());
    }
    Ok(trimmed.to_owned())
}

/// Runs `kapi game-wrap` with injectable sender, env lookup, clock, and child runner.
pub fn run_with_hooks(
    args: &GameWrapArgs,
    env: &mut Env,
    sender: &dyn ScrobbleSender,
    get_env: &dyn Fn(&str) -> Option<String>,
    clock: &dyn Fn() -> Utc,
    child_runner: &ChildRunner<'_>,
) -> i32 {
    if args.command.is_empty() {
        let _ = writeln!(env.err, "Çalıştırılacak komut belirtilmedi.");
        return 2;
    }
    let endpoint = match scrobble_endpoint(&args.url) {
        Ok(url) => url,
        Err(message) => {
            let _ = writeln!(env.err, "{message}");
            return 2;
        }
    };
    let token = match resolve_token(args, get_env) {
        Ok(token) => token,
        Err(message) => {
            let _ = writeln!(env.err, "{message}");
            return 2;
        }
    };
    let should_send = !args.dry_run && token.is_some();
    if should_send {
        if let Some(tok) = token.as_deref() {
            let _ = sender.send(&endpoint, tok.as_str(), &playing_now_payload(args));
        }
    }
    let started_at = clock();
    let (exit_code, elapsed) = match child_runner(&args.command) {
        Some(outcome) => outcome,
        None => {
            if should_send {
                if let Some(tok) = token.as_deref() {
                    let _ = sender.send(&endpoint, tok.as_str(), &json!({"kind": "stopped"}));
                }
            }
            let _ = writeln!(env.err, "Komut başlatılamadı.");
            return 127;
        }
    };
    if should_send {
        if let Some(tok) = token.as_deref() {
            let _ = sender.send(&endpoint, tok.as_str(), &json!({"kind": "stopped"}));
            let elapsed_s = elapsed.as_secs();
            if elapsed_s >= args.min_seconds {
                let duration_s = elapsed_s.clamp(1, MAX_DURATION_SECONDS);
                let sid = kapi_crypto::ids::new_id().ok();
                let payload = session_payload(args, started_at, duration_s, sid);
                let _ = sender.send(&endpoint, tok.as_str(), &payload);
            }
        }
    }
    exit_code
}

/// Entry point used by the `kapi` binary.
pub(crate) fn run(args: &GameWrapArgs, env: &mut Env) -> i32 {
    struct NoopSender;
    impl ScrobbleSender for NoopSender {
        fn send(&self, _: &str, _: &str, _: &Value) -> Result<(), ScrobbleError> {
            Err(ScrobbleError)
        }
    }
    let real_sender = HttpScrobbleSender::new().ok();
    let noop = NoopSender;
    let sender: &dyn ScrobbleSender = match real_sender.as_ref() {
        Some(s) => s,
        None => &noop,
    };
    let get_env = |name: &str| std::env::var(name).ok();
    let runner = |cmd: &[String]| run_child_process(cmd, &args.token_env);
    run_with_hooks(args, env, sender, &get_env, &Utc::now, &runner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct RecordingSender {
        calls: RefCell<Vec<(String, String, Value)>>,
        fail: bool,
    }

    impl RecordingSender {
        fn new(fail: bool) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                fail,
            }
        }
    }

    impl ScrobbleSender for RecordingSender {
        fn send(&self, endpoint: &str, token: &str, payload: &Value) -> Result<(), ScrobbleError> {
            self.calls
                .borrow_mut()
                .push((endpoint.to_owned(), token.to_owned(), payload.clone()));
            if self.fail {
                Err(ScrobbleError)
            } else {
                Ok(())
            }
        }
    }

    fn test_env() -> Env {
        Env {
            prompt: Box::new(|_| String::new()),
            line: Box::new(|_| String::new()),
            kdf: kapi_store::KdfParams::default(),
            out: Box::new(Vec::new()),
            err: Box::new(Vec::new()),
        }
    }

    fn base_args() -> GameWrapArgs {
        GameWrapArgs {
            game: "Hades II".into(),
            platform: Some("Lutris".into()),
            external_id: Some("lutris-7".into()),
            url: DEFAULT_URL.into(),
            token_env: DEFAULT_TOKEN_ENV.into(),
            token_file: None,
            min_seconds: DEFAULT_MIN_SECONDS,
            dry_run: false,
            command: vec!["/bin/true".into()],
        }
    }

    fn fixed_clock() -> Utc {
        Utc::parse("2026-11-15T12:00:00Z").unwrap()
    }

    #[test]
    fn url_validation_rejects_non_loopback_http_and_accepts_loopback_or_https() {
        assert_eq!(
            scrobble_endpoint("http://127.0.0.1:8765").unwrap(),
            "http://127.0.0.1:8765/v1/games/scrobble"
        );
        assert_eq!(
            scrobble_endpoint("http://localhost:8765/").unwrap(),
            "http://localhost:8765/v1/games/scrobble"
        );
        assert_eq!(
            scrobble_endpoint("http://[::1]:8765").unwrap(),
            "http://[::1]:8765/v1/games/scrobble"
        );
        assert_eq!(
            scrobble_endpoint("https://kapi.example.com/sub").unwrap(),
            "https://kapi.example.com/sub/v1/games/scrobble"
        );
        for bad in [
            "http://192.168.1.5:8765",
            "http://10.0.0.2:8765",
            "http://kapi.example.com",
            "http://user:pass@127.0.0.1:8765",
            "http://127.0.0.1:8765?token=secret",
            "http://127.0.0.1:8765#frag",
            "ftp://127.0.0.1:8765",
            "http://169.254.169.254",
        ] {
            assert!(scrobble_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sends_playing_now_stopped_and_session_when_elapsed_meets_min_seconds() {
        let sender = RecordingSender::new(false);
        let args = base_args();
        let mut env = test_env();
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|name| (name == "KAPI_GAME_TOKEN").then(|| " kapi_tok123 \n".into()),
            &fixed_clock,
            &|_| Some((42, Duration::from_secs(95))),
        );
        assert_eq!(code, 42);
        let calls = sender.calls.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].0, "http://127.0.0.1:8765/v1/games/scrobble");
        assert_eq!(calls[0].1, "kapi_tok123");
        assert_eq!(
            calls[0].2,
            json!({
                "kind": "playing_now",
                "game": "Hades II",
                "platform": "Lutris",
                "external_id": "lutris-7",
            })
        );
        assert_eq!(calls[1].2, json!({"kind": "stopped"}));
        assert_eq!(calls[2].2["kind"], "session");
        assert_eq!(calls[2].2["game"], "Hades II");
        assert_eq!(calls[2].2["started_at"], "2026-11-15T12:00:00Z");
        assert_eq!(calls[2].2["duration_s"], 95);
        assert_eq!(calls[2].2["platform"], "Lutris");
        assert_eq!(calls[2].2["external_id"], "lutris-7");
        assert_eq!(calls[2].2["client"], "kapi-game-wrap");
        assert_eq!(calls[2].2["estimated"], false);
        assert!(calls[2].2["session_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn skips_session_below_min_seconds_but_still_sends_playing_now_and_stopped() {
        let sender = RecordingSender::new(false);
        let args = base_args();
        let mut env = test_env();
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_tok".into()),
            &fixed_clock,
            &|_| Some((0, Duration::from_secs(29))),
        );
        assert_eq!(code, 0);
        let calls = sender.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].2["kind"], "playing_now");
        assert_eq!(calls[1].2["kind"], "stopped");
    }

    #[test]
    fn dry_run_and_missing_env_token_run_child_without_sending() {
        let sender = RecordingSender::new(false);
        let mut args = base_args();
        args.dry_run = true;
        let mut env = test_env();
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_tok".into()),
            &fixed_clock,
            &|_| Some((7, Duration::from_secs(120))),
        );
        assert_eq!(code, 7);
        assert!(sender.calls.borrow().is_empty());

        args.dry_run = false;
        let code = run_with_hooks(&args, &mut env, &sender, &|_| None, &fixed_clock, &|_| {
            Some((3, Duration::from_secs(120)))
        });
        assert_eq!(code, 3);
        assert!(sender.calls.borrow().is_empty());
    }

    #[test]
    fn reads_token_from_file_and_rejects_bad_token_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tok.txt");
        std::fs::write(&path, "kapi_from_file\n").unwrap();

        let sender = RecordingSender::new(false);
        let mut args = base_args();
        args.token_file = Some(path.clone());
        let mut env = test_env();
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_ignored_env".into()),
            &fixed_clock,
            &|_| Some((0, Duration::from_secs(60))),
        );
        assert_eq!(code, 0);
        assert_eq!(sender.calls.borrow()[0].1, "kapi_from_file");

        // missing token file fails with exit 2 before running child
        args.token_file = Some(dir.path().join("missing.txt"));
        let ran = RefCell::new(false);
        let code = run_with_hooks(&args, &mut env, &sender, &|_| None, &fixed_clock, &|_| {
            *ran.borrow_mut() = true;
            Some((0, Duration::from_secs(60)))
        });
        assert_eq!(code, 2);
        assert!(!*ran.borrow());
    }

    #[test]
    fn server_failure_never_blocks_child_or_changes_exit_code() {
        let sender = RecordingSender::new(true);
        let args = base_args();
        let mut env = test_env();
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_tok".into()),
            &fixed_clock,
            &|_| Some((13, Duration::from_secs(45))),
        );
        assert_eq!(code, 13);
        assert_eq!(sender.calls.borrow().len(), 3);
    }

    #[test]
    fn real_child_process_propagates_exit_code_and_measures_wall_time() {
        let sender = RecordingSender::new(false);
        let mut args = base_args();
        args.min_seconds = 0;
        args.command = vec!["/bin/sh".into(), "-c".into(), "exit 17".into()];
        let mut env = test_env();
        let runner = |cmd: &[String]| run_child_process(cmd, &args.token_env);
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_real_child".into()),
            &fixed_clock,
            &runner,
        );
        assert_eq!(code, 17);
        let calls = sender.calls.borrow();
        assert_eq!(calls.len(), 3);
        assert!(calls[2].2["duration_s"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn non_loopback_http_is_rejected_before_running_child() {
        let sender = RecordingSender::new(false);
        let mut args = base_args();
        args.url = "http://192.168.1.99:8765".into();
        let mut env = test_env();
        let ran = RefCell::new(false);
        let code = run_with_hooks(
            &args,
            &mut env,
            &sender,
            &|_| Some("kapi_tok".into()),
            &fixed_clock,
            &|_| {
                *ran.borrow_mut() = true;
                Some((0, Duration::from_secs(60)))
            },
        );
        assert_eq!(code, 2);
        assert!(!*ran.borrow());
        assert!(sender.calls.borrow().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn token_file_rejects_symlink_fifo_and_oversized_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real_tok.txt");
        std::fs::write(&real, "kapi_secret_tok\n").unwrap();

        let link = dir.path().join("link_tok.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_token_file(&link).is_err());

        let fifo = dir.path().join("fifo_tok.txt");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated path in a private tempdir.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert!(read_token_file(&fifo).is_err());

        let big = dir.path().join("big_tok.txt");
        std::fs::write(&big, "x".repeat(MAX_TOKEN_FILE_BYTES as usize + 1)).unwrap();
        assert!(read_token_file(&big).is_err());
    }

    #[test]
    fn scrub_child_env_removes_all_kapi_token_variables() {
        let mut cmd = ProcessCommand::new("/bin/true");
        scrub_child_env(&mut cmd, "CUSTOM_GAME_TOKEN");
        let removed: Vec<&str> = cmd
            .get_envs()
            .filter_map(|(k, v)| if v.is_none() { k.to_str() } else { None })
            .collect();
        for expected in [
            "CUSTOM_GAME_TOKEN",
            "KAPI_GAME_TOKEN",
            "KAPI_MCP_TOKEN",
            "KAPI_TOKEN",
        ] {
            assert!(
                removed.contains(&expected),
                "expected {expected} to be scrubbed, got {removed:?}"
            );
        }
    }
}
