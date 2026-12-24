//! Loopback HTTP control client.
//!
//! Every poll and command first verifies the server: `/health` has exactly the expected shape,
//! then a fresh nonce is answered with an HMAC proof computed from the per-port secret in the
//! private runtime directory. Only then is the derived control credential sent. No remote text
//! ever leaves this module. Blocking: call from a worker, never a UI thread.
use crate::identity::{decode, encode, local_control_credential, proof, read_secret, same};
use crate::model::{map_status, map_update, validate_base_url, Kind, TrayState, UpdateNotice};
use crate::vds::{map_vds_origin, VdsOrigin};
use kapi_crypto::Secret;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

const MAX_BODY: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
pub enum TransportError {
    /// The server could not be reached or the exchange broke.
    Unreachable,
    /// The response was not something the tray understands.
    Invalid,
}

/// One request; a 200 response carries its parsed JSON, every other status carries `None`.
pub trait Transport {
    fn request(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>), TransportError>;
}

/// Minimal HTTP/1.1 over a plain loopback socket: no proxies, no redirects, no TLS.
pub struct TcpTransport {
    addr: SocketAddr,
    host_header: String,
}

impl TcpTransport {
    pub fn new(base_url: &str) -> Result<Self, &'static str> {
        let base = validate_base_url(base_url)?;
        let authority = base.split_once("://").ok_or("url")?.1;
        if base.starts_with("https") {
            return Err("kapi adresi yalnız loopback olmalı");
        }
        let with_port = if authority
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.bytes().all(|b| b.is_ascii_digit()))
        {
            authority.to_owned()
        } else {
            format!("{authority}:80")
        };
        let addr = with_port
            .to_socket_addrs()
            .map_err(|_| "adres")?
            .next()
            .ok_or("adres")?;
        Ok(Self {
            addr,
            host_header: authority.to_owned(),
        })
    }
}

fn dechunk(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = raw.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&raw[..end])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        raw = &raw[end + 2..];
        if size == 0 {
            return Some(out);
        }
        if raw.len() < size + 2 || out.len() + size > MAX_BODY {
            return None;
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

/// Splits a raw HTTP/1.1 response into (status, body); the body is `None` unless it is complete.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Option<Vec<u8>>), TransportError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(TransportError::Invalid)?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| TransportError::Invalid)?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| {
            l.strip_prefix("HTTP/1.1 ")
                .or_else(|| l.strip_prefix("HTTP/1.0 "))
        })
        .and_then(|l| l.get(..3))
        .and_then(|c| c.parse().ok())
        .ok_or(TransportError::Invalid)?;
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(TransportError::Invalid)?;
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| TransportError::Invalid)?,
                )
            }
            "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
            _ => {}
        }
    }
    let body = &raw[split + 4..];
    let body = if chunked {
        dechunk(body).ok_or(TransportError::Invalid)?
    } else {
        match length {
            Some(n) if body.len() >= n => body[..n].to_vec(),
            Some(_) => return Err(TransportError::Invalid),
            None => body.to_vec(),
        }
    };
    Ok((status, Some(body)))
}

impl Transport for TcpTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>), TransportError> {
        let io = |_| TransportError::Unreachable;
        let mut stream = TcpStream::connect_timeout(&self.addr, TIMEOUT).map_err(io)?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(io)?;
        let payload = body.map(|b| b.to_string());
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: kapi-tray\r\n", self.host_header);
        if let Some(token) = bearer {
            head.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        match &payload {
            Some(p) => head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{p}",
                p.len()
            )),
            None if method == "POST" => head.push_str("Content-Length: 0\r\n\r\n"),
            None => head.push_str("\r\n"),
        }
        stream.write_all(head.as_bytes()).map_err(io)?;
        let mut raw = Vec::new();
        let mut limited = (&stream).take((MAX_BODY + 16 * 1024) as u64 + 1);
        limited.read_to_end(&mut raw).map_err(io)?;
        if raw.len() > MAX_BODY + 16 * 1024 {
            return Err(TransportError::Invalid);
        }
        let (status, body) = parse_response(&raw)?;
        if status != 200 {
            return Ok((status, None));
        }
        let body = body
            .filter(|b| b.len() <= MAX_BODY)
            .ok_or(TransportError::Invalid)?;
        Ok((
            status,
            Some(serde_json::from_slice(&body).map_err(|_| TransportError::Invalid)?),
        ))
    }
}

/// What the controller needs from the client (also implemented by test fakes).
pub trait Control {
    fn poll(&self) -> TrayState;
    fn command(&self, action: &str, minutes: Option<u32>) -> Result<TrayState, &'static str>;
    fn panel_url(&self) -> String;
    /// `Ok(None)`: the core answered and there is no update; `Err`: unknown (locked, unreachable,
    /// refused, no update service). Callers keep what they knew. Never leaves loopback.
    fn update_notice(&self) -> Result<Option<UpdateNotice>, &'static str> {
        Err("yok")
    }
    /// 7.6: the paired VDS's origin from the local core. `Ok(None)`: no VDS paired; `Err`:
    /// unknown (locked, unreachable, refused, no such endpoint). Never leaves loopback.
    fn vds_origin(&self) -> Result<Option<VdsOrigin>, &'static str> {
        Err("yok")
    }
    /// K36: asks the local core for a one-click login URL of the VDS panel
    /// (`POST /v1/vds/panel-login`, control credential). `Err` for every refusal (no grant,
    /// expired, no keyring, VDS unreachable, locked, old core): the caller opens the plain panel.
    /// The URL carries a single-use code: never log or print it.
    fn vds_panel_login(&self) -> Result<String, &'static str> {
        Err("yok")
    }
}

/// K36: the local core's endpoint that mints the one-click VDS panel URL.
pub const VDS_PANEL_LOGIN_PATH: &str = "/v1/vds/panel-login";

/// PLACEHOLDER (7.6, to be fixed by the core side): the one place that names the local core's
/// endpoint for the paired VDS. Expected: `GET` with the control credential, 200 and
/// `{"origin": "https://<vds-host>[:port]" | null}`.
pub const VDS_ORIGIN_PATH: &str = "/v1/vds";

/// Why no one-time login code could be obtained (see [`TrayClient::local_login_code`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginError {
    /// Nothing answered on the port.
    Unreachable,
    /// Something answered but did not prove to be this user's kapi (or answered oddly).
    Unverified,
    /// The vault is locked; no read-only session can be issued.
    Locked,
    /// The core refused the local control credential (401/403).
    Rejected,
    /// Any other answer.
    Invalid,
}

/// 7.4a: where the core's first-run wizard stands (`GET /v1/setup`, no secrets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStage {
    /// No vault yet.
    Fresh,
    /// A vault of an unfinished wizard exists and is locked (the password is asked again).
    Resume,
    /// The vault is open and the wizard is running.
    Wizard,
}

/// Why no setup answer or code could be obtained (see [`TrayClient::setup_stage`],
/// [`TrayClient::setup_login_code`]). Separate from [`LoginError`] so the 7.3 login mapping of
/// the shell stays exhaustive as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupLoginError {
    /// Nothing answered on the port.
    Unreachable,
    /// Something answered but did not prove to be this user's kapi (or answered oddly).
    Unverified,
    /// The core is not running the wizard (`404`): it is a normal core, or the wizard finished.
    NotInSetup,
    /// The core refused the local control credential (401/403).
    Rejected,
    /// Any other answer.
    Invalid,
}

pub struct TrayClient<T: Transport> {
    base_url: String,
    port: u16,
    transport: T,
    runtime_dir: Option<PathBuf>,
}

impl TrayClient<TcpTransport> {
    pub fn connect(base_url: &str) -> Result<Self, &'static str> {
        Self::new(base_url, TcpTransport::new(base_url)?, None)
    }
}

enum Fail {
    Unverified,
    Transport,
}

impl<T: Transport> TrayClient<T> {
    pub fn new(
        base_url: &str,
        transport: T,
        runtime_dir: Option<PathBuf>,
    ) -> Result<Self, &'static str> {
        let base_url = validate_base_url(base_url)?;
        let port = base_url
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse().ok())
            .unwrap_or(if base_url.starts_with("https") {
                443
            } else {
                80
            });
        Ok(Self {
            base_url,
            port,
            transport,
            runtime_dir,
        })
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>), Fail> {
        self.transport
            .request(method, path, bearer, body)
            .map_err(|e| match e {
                TransportError::Unreachable => Fail::Transport,
                TransportError::Invalid => Fail::Unverified,
            })
    }

    /// Returns (locked, control credential) once the server proved its identity.
    fn verify(&self) -> Result<(bool, Secret<String>), Fail> {
        let (code, health) = self.call("GET", "/health", None, None)?;
        let health = health.filter(|_| code == 200).ok_or(Fail::Unverified)?;
        let object = health.as_object().ok_or(Fail::Unverified)?;
        // V5: the server answers anonymous callers with just `{"status":"ok"}`; the older
        // three-key shape is still accepted. The lock state then comes from `/v1/status` (503).
        let minimal = object.len() == 1;
        let version_ok = object
            .get("version")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
        let locked = if minimal {
            Some(false)
        } else {
            object.get("locked").and_then(Value::as_bool)
        };
        if (!minimal && (object.len() != 3 || !version_ok))
            || object.get("status").and_then(Value::as_str) != Some("ok")
        {
            return Err(Fail::Unverified);
        }
        let locked = locked.ok_or(Fail::Unverified)?;
        let secret =
            read_secret(self.port, self.runtime_dir.as_deref()).map_err(|_| Fail::Unverified)?;
        let mut nonce = [0u8; 32];
        getrandom::getrandom(&mut nonce).map_err(|_| Fail::Unverified)?;
        let (code, identity) = self.call(
            "POST",
            "/v1/identity",
            None,
            Some(&json!({"nonce": encode(&nonce)})),
        )?;
        let identity = identity.filter(|_| code == 200).ok_or(Fail::Unverified)?;
        let object = identity
            .as_object()
            .filter(|o| o.len() == 1)
            .ok_or(Fail::Unverified)?;
        let presented = object
            .get("proof")
            .and_then(Value::as_str)
            .and_then(decode)
            .ok_or(Fail::Unverified)?;
        if !same(&presented, &proof(secret.bytes(), &nonce, self.port)) {
            return Err(Fail::Unverified);
        }
        Ok((locked, local_control_credential(secret.bytes(), self.port)))
    }

    fn poll_inner(&self) -> Result<TrayState, Fail> {
        let (locked, credential) = self.verify()?;
        if locked {
            return Ok(TrayState::new(Kind::Locked));
        }
        let (code, status) = self.call("GET", "/v1/status", Some(&credential), None)?;
        Ok(match code {
            503 => TrayState::new(Kind::Locked),
            401 | 403 => TrayState::new(Kind::AuthError),
            200 => status
                .as_ref()
                .and_then(map_status)
                .unwrap_or_else(|| TrayState::new(Kind::Degraded)),
            _ => TrayState::new(Kind::Degraded),
        })
    }
}

impl<T: Transport> TrayClient<T> {
    /// Asks the verified core for a one-time, read-only app login code
    /// (`POST /v1/app/local-login`, answered `{"code": "<base64url>", "expires_in": 30}`).
    /// The code is a secret: callers must neither log nor print it.
    pub fn local_login_code(&self) -> Result<String, LoginError> {
        let (locked, credential) = self.verify().map_err(|e| match e {
            Fail::Unverified => LoginError::Unverified,
            Fail::Transport => LoginError::Unreachable,
        })?;
        if locked {
            return Err(LoginError::Locked);
        }
        let (code, body) = self
            .call("POST", "/v1/app/local-login", Some(&credential), None)
            .map_err(|e| match e {
                Fail::Unverified => LoginError::Invalid,
                Fail::Transport => LoginError::Unreachable,
            })?;
        match code {
            503 => Err(LoginError::Locked),
            401 | 403 => Err(LoginError::Rejected),
            200 => body
                .as_ref()
                .and_then(|b| b.get("code"))
                .and_then(Value::as_str)
                .filter(|c| valid_login_code(c))
                .map(str::to_owned)
                .ok_or(LoginError::Invalid),
            _ => Err(LoginError::Invalid),
        }
    }
}

impl<T: Transport> TrayClient<T> {
    fn setup_fail(error: Fail) -> SetupLoginError {
        match error {
            Fail::Unverified => SetupLoginError::Unverified,
            Fail::Transport => SetupLoginError::Unreachable,
        }
    }

    /// Whether the verified core runs the first-run wizard, and its stage (`GET /v1/setup`;
    /// `Ok(None)` is the core's `404`: no wizard). Nothing is sent before the identity proof.
    pub fn setup_stage(&self) -> Result<Option<SetupStage>, SetupLoginError> {
        self.verify().map_err(Self::setup_fail)?;
        let (code, body) = self
            .call("GET", "/v1/setup", None, None)
            .map_err(|e| match e {
                Fail::Unverified => SetupLoginError::Invalid,
                Fail::Transport => SetupLoginError::Unreachable,
            })?;
        match code {
            404 => Ok(None),
            200 => {
                let body = body.ok_or(SetupLoginError::Invalid)?;
                let ok = body.get("setup_required") == Some(&json!(true))
                    && body.get("mode") == Some(&json!("app"));
                match (ok, body.get("stage").and_then(Value::as_str)) {
                    (true, Some("fresh")) => Ok(Some(SetupStage::Fresh)),
                    (true, Some("resume")) => Ok(Some(SetupStage::Resume)),
                    (true, Some("wizard")) => Ok(Some(SetupStage::Wizard)),
                    _ => Err(SetupLoginError::Invalid),
                }
            }
            _ => Err(SetupLoginError::Invalid),
        }
    }

    /// A single-use *setup* login code (`POST /v1/app/setup-login`) for the wizard window. The
    /// code is a secret: callers must neither log nor print it.
    pub fn setup_login_code(&self) -> Result<String, SetupLoginError> {
        self.verify()
            .map_err(Self::setup_fail)
            .and_then(|(_, credential)| {
                let (code, body) = self
                    .call("POST", "/v1/app/setup-login", Some(&credential), None)
                    .map_err(|e| match e {
                        Fail::Unverified => SetupLoginError::Invalid,
                        Fail::Transport => SetupLoginError::Unreachable,
                    })?;
                match code {
                    404 => Err(SetupLoginError::NotInSetup),
                    401 | 403 => Err(SetupLoginError::Rejected),
                    200 => body
                        .as_ref()
                        .and_then(|b| b.get("code"))
                        .and_then(Value::as_str)
                        .filter(|c| valid_login_code(c))
                        .map(str::to_owned)
                        .ok_or(SetupLoginError::Invalid),
                    _ => Err(SetupLoginError::Invalid),
                }
            })
    }
}

/// A login code goes into a URL query: only unpadded base64url characters, bounded length.
fn valid_login_code(code: &str) -> bool {
    (16..=256).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl<T: Transport> Control for TrayClient<T> {
    fn panel_url(&self) -> String {
        format!("{}/panel", self.base_url)
    }

    fn update_notice(&self) -> Result<Option<UpdateNotice>, &'static str> {
        let (locked, credential) = self.verify().map_err(|_| "ulaşılamıyor")?;
        if locked {
            return Err("kilitli");
        }
        match self.call("GET", "/v1/update", Some(&credential), None) {
            Ok((200, Some(payload))) => match payload.get("update_available") {
                Some(Value::Bool(_)) => Ok(map_update(&payload)),
                _ => Err("anlaşılmadı"),
            },
            _ => Err("yanıt yok"),
        }
    }

    fn vds_origin(&self) -> Result<Option<VdsOrigin>, &'static str> {
        let (locked, credential) = self.verify().map_err(|_| "ulaşılamıyor")?;
        if locked {
            return Err("kilitli");
        }
        match self.call("GET", VDS_ORIGIN_PATH, Some(&credential), None) {
            Ok((200, Some(payload))) => map_vds_origin(&payload),
            _ => Err("yanıt yok"),
        }
    }

    fn vds_panel_login(&self) -> Result<String, &'static str> {
        let (locked, credential) = self.verify().map_err(|_| "ulaşılamıyor")?;
        if locked {
            return Err("kilitli");
        }
        match self.call("POST", VDS_PANEL_LOGIN_PATH, Some(&credential), None) {
            Ok((200, Some(payload))) => payload
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or("anlaşılmadı"),
            _ => Err("yanıt yok"),
        }
    }

    fn poll(&self) -> TrayState {
        match self.poll_inner() {
            Ok(state) => state,
            Err(Fail::Unverified) => TrayState::new(Kind::Unverified),
            Err(Fail::Transport) => TrayState::new(Kind::Unreachable),
        }
    }

    fn command(&self, action: &str, minutes: Option<u32>) -> Result<TrayState, &'static str> {
        if !["pause", "resume", "lock"].contains(&action) {
            return Err("Bilinmeyen tray işlemi");
        }
        if action == "pause" && minutes.is_some_and(|m| !(1..=1440).contains(&m)) {
            return Err("Geçersiz duraklatma süresi");
        }
        let sent = (|| {
            let (locked, credential) = self.verify()?;
            if locked {
                return Ok(Err(TrayState::new(Kind::Locked)));
            }
            let body = (action == "pause").then(|| json!({"minutes": minutes}));
            let (code, _) = self.call(
                "POST",
                &format!("/v1/{action}"),
                Some(&credential),
                body.as_ref(),
            )?;
            Ok(match code {
                401 | 403 => Err(TrayState::new(Kind::AuthError)),
                503 => Err(TrayState::new(Kind::Locked)),
                204 if action == "lock" => Err(TrayState::new(Kind::Locked)),
                204 => Ok(()),
                _ => Err(TrayState::failed(Kind::Degraded)),
            })
        })();
        match sent {
            Ok(Ok(())) => Ok(self.poll()),
            Ok(Err(state)) => Ok(state),
            Err(Fail::Unverified) => Ok(TrayState::failed(Kind::Unverified)),
            Err(Fail::Transport) => Ok(TrayState::failed(Kind::Unreachable)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::os::unix::fs::PermissionsExt;

    /// Answers from a script and records `(method, path, bearer, body)`. `/v1/identity` is
    /// answered like a genuine server (proof over the request nonce) unless `forged` is set.
    #[derive(Default)]
    struct Script {
        answers: RefCell<VecDeque<Result<(u16, Option<Value>), TransportError>>>,
        seen: RefCell<Vec<(String, String, Option<String>, Option<Value>)>>,
        forged: std::cell::Cell<bool>,
    }

    impl Transport for &Script {
        fn request(
            &self,
            m: &str,
            p: &str,
            b: Option<&str>,
            body: Option<&Value>,
        ) -> Result<(u16, Option<Value>), TransportError> {
            self.seen
                .borrow_mut()
                .push((m.into(), p.into(), b.map(Into::into), body.cloned()));
            if p == "/v1/identity" && !self.forged.get() {
                let nonce = decode(body.unwrap()["nonce"].as_str().unwrap()).unwrap();
                return Ok((
                    200,
                    Some(json!({"proof": encode(&proof(&SECRET, &nonce, 8765))})),
                ));
            }
            self.answers
                .borrow_mut()
                .pop_front()
                .expect("unexpected request")
        }
    }

    const SECRET: [u8; 32] = [5; 32];

    fn runtime() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let kapi = root.path().join("kapi");
        std::fs::create_dir(&kapi).unwrap();
        std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(0o700)).unwrap();
        let key = kapi.join("server-8765.key");
        std::fs::write(&key, SECRET).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        root
    }

    fn health(locked: bool) -> Result<(u16, Option<Value>), TransportError> {
        Ok((
            200,
            Some(json!({"status": "ok", "version": "0.1.0", "locked": locked})),
        ))
    }

    /// Scripts /health, then `rest` (after the automatic proof), and runs `f` against a client.
    fn run<R>(
        script: &Script,
        locked: bool,
        rest: Vec<Result<(u16, Option<Value>), TransportError>>,
        f: impl FnOnce(&TrayClient<&Script>) -> R,
    ) -> R {
        let dir = runtime();
        let client = TrayClient::new(
            "http://127.0.0.1:8765",
            script,
            Some(dir.path().to_path_buf()),
        )
        .unwrap();
        script.answers.borrow_mut().push_back(health(locked));
        script.answers.borrow_mut().extend(rest);
        f(&client)
    }

    #[test]
    fn poll_maps_status_after_identity_and_sends_the_derived_credential() {
        let script = Script::default();
        let status = json!({"kapi": {"locked": false, "paused": false}, "sources": {"activitywatch": {"enabled": true, "state": "ok"}}});
        let state = run(&script, false, vec![Ok((200, Some(status)))], |c| c.poll());
        assert_eq!(state.kind, Kind::Active);
        let seen = script.seen.borrow();
        assert_eq!(seen[2].1, "/v1/status");
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        assert!(
            seen[0].2.is_none() && seen[1].2.is_none(),
            "no bearer before the proof"
        );
    }

    #[test]
    fn update_notice_reads_the_local_core_with_the_control_credential_and_fails_quietly() {
        let script = Script::default();
        let payload = json!({"update_available": true, "latest": "0.2.0", "security": true});
        let got = run(&script, false, vec![Ok((200, Some(payload)))], |c| {
            c.update_notice()
        });
        let notice = got.unwrap().unwrap();
        assert_eq!((notice.version.as_str(), notice.security), ("0.2.0", true));
        let seen = script.seen.borrow();
        assert_eq!(
            (seen[2].0.as_str(), seen[2].1.as_str()),
            ("GET", "/v1/update")
        );
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        drop(seen);
        // no update: a clean `Ok(None)`
        let script = Script::default();
        let none = json!({"update_available": false, "latest": null});
        let got = run(&script, false, vec![Ok((200, Some(none)))], |c| {
            c.update_notice()
        });
        assert_eq!(got, Ok(None));
        // locked (no request), refusal, no update service, odd body: all unknown, never a panic
        let script = Script::default();
        assert!(run(&script, true, vec![], |c| c.update_notice()).is_err());
        assert_eq!(
            script.seen.borrow().len(),
            2,
            "no update request while locked"
        );
        for answer in [
            Ok((403, None)),
            Ok((404, None)),
            Ok((200, Some(json!({"x": 1})))),
            Err(TransportError::Unreachable),
        ] {
            let script = Script::default();
            assert!(run(&script, false, vec![answer], |c| c.update_notice()).is_err());
        }
    }

    #[test]
    fn vds_origin_is_read_from_the_local_core_and_fails_quietly() {
        let script = Script::default();
        let payload = json!({"origin": "https://vds.example.com"});
        let got = run(&script, false, vec![Ok((200, Some(payload)))], |c| {
            c.vds_origin()
        });
        assert_eq!(got.unwrap().unwrap().as_origin(), "https://vds.example.com");
        let seen = script.seen.borrow();
        assert_eq!(
            (seen[2].0.as_str(), seen[2].1.as_str()),
            ("GET", VDS_ORIGIN_PATH)
        );
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        drop(seen);
        let script = Script::default();
        let none = json!({"origin": null});
        assert_eq!(
            run(&script, false, vec![Ok((200, Some(none)))], |c| c
                .vds_origin()),
            Ok(None)
        );
        let script = Script::default();
        assert!(run(&script, true, vec![], |c| c.vds_origin()).is_err());
        assert_eq!(script.seen.borrow().len(), 2, "no request while locked");
        for answer in [
            Ok((403, None)),
            Ok((404, None)),
            Ok((200, Some(json!({"x": 1})))),
            Err(TransportError::Unreachable),
        ] {
            let script = Script::default();
            assert!(run(&script, false, vec![answer], |c| c.vds_origin()).is_err());
        }
    }

    #[test]
    fn the_one_click_url_comes_from_the_local_core_with_the_control_credential_only() {
        let script = Script::default();
        let url = "https://vds.example.com/panel/grant-login?code=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let got = run(
            &script,
            false,
            vec![Ok((200, Some(json!({"url": url}))))],
            |c| c.vds_panel_login(),
        );
        assert_eq!(got.as_deref(), Ok(url));
        let seen = script.seen.borrow();
        assert_eq!(
            (seen[2].0.as_str(), seen[2].1.as_str()),
            ("POST", VDS_PANEL_LOGIN_PATH)
        );
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        drop(seen);
        // locked: no request; every refusal is a quiet error (the tray opens the plain panel)
        let script = Script::default();
        assert!(run(&script, true, vec![], |c| c.vds_panel_login()).is_err());
        assert_eq!(script.seen.borrow().len(), 2);
        for answer in [
            Ok((409, Some(json!({"code": "NO_PANEL_GRANT"})))),
            Ok((503, None)),
            Ok((404, None)),
            Ok((200, Some(json!({"x": 1})))),
            Err(TransportError::Unreachable),
        ] {
            let script = Script::default();
            assert!(run(&script, false, vec![answer], |c| c.vds_panel_login()).is_err());
        }
    }

    #[test]
    fn locked_health_short_circuits_and_status_codes_map() {
        let script = Script::default();
        assert_eq!(run(&script, true, vec![], |c| c.poll()).kind, Kind::Locked);
        assert_eq!(
            script.seen.borrow().len(),
            2,
            "no status request while locked"
        );
        for (code, kind) in [
            (503, Kind::Locked),
            (401, Kind::AuthError),
            (403, Kind::AuthError),
            (500, Kind::Degraded),
            (404, Kind::Degraded),
        ] {
            let script = Script::default();
            assert_eq!(
                run(&script, false, vec![Ok((code, None))], |c| c.poll()).kind,
                kind
            );
        }
        let script = Script::default();
        assert_eq!(
            run(
                &script,
                false,
                vec![Ok((200, Some(json!({"x": 1}))))],
                |c| c.poll()
            )
            .kind,
            Kind::Degraded
        );
    }

    #[test]
    fn minimal_health_shape_is_accepted_and_status_503_means_locked() {
        let script = Script::default();
        let dir = runtime();
        let client = TrayClient::new(
            "http://127.0.0.1:8765",
            &script,
            Some(dir.path().to_path_buf()),
        )
        .unwrap();
        script
            .answers
            .borrow_mut()
            .push_back(Ok((200, Some(json!({"status": "ok"})))));
        script.answers.borrow_mut().push_back(Ok((503, None)));
        assert_eq!(client.poll().kind, Kind::Locked);
        script
            .answers
            .borrow_mut()
            .push_back(Ok((200, Some(json!({"status": "no"})))));
        assert_eq!(client.poll().kind, Kind::Unverified);
    }

    #[test]
    fn unreachable_and_unverified_servers() {
        let script = Script::default();
        let dir = runtime();
        let client = TrayClient::new(
            "http://127.0.0.1:8765",
            &script,
            Some(dir.path().to_path_buf()),
        )
        .unwrap();
        script
            .answers
            .borrow_mut()
            .push_back(Err(TransportError::Unreachable));
        assert_eq!(client.poll().kind, Kind::Unreachable);
        // Wrong /health shape, extra key, wrong status, empty version.
        for bad in [
            json!({"status": "ok", "version": "1", "locked": false, "x": 1}),
            json!({"status": "no", "version": "1", "locked": false}),
            json!({"status": "ok", "version": "", "locked": false}),
            json!({"status": "ok", "version": "1", "locked": 0}),
            json!([]),
        ] {
            script.answers.borrow_mut().push_back(Ok((200, Some(bad))));
            assert_eq!(client.poll().kind, Kind::Unverified);
        }
        // Wrong proof.
        script.forged.set(true);
        script.answers.borrow_mut().push_back(health(false));
        script
            .answers
            .borrow_mut()
            .push_back(Ok((200, Some(json!({"proof": encode(&[0u8; 32])})))));
        assert_eq!(client.poll().kind, Kind::Unverified);
        script.forged.set(false);
        // No secret file (runtime dir without a key).
        let empty = tempfile::tempdir().unwrap();
        std::fs::set_permissions(empty.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let other = TrayClient::new(
            "http://127.0.0.1:8765",
            &script,
            Some(empty.path().to_path_buf()),
        )
        .unwrap();
        script.answers.borrow_mut().push_back(health(false));
        assert_eq!(other.poll().kind, Kind::Unverified);
        assert!(
            script
                .seen
                .borrow()
                .iter()
                .all(|(_, _, bearer, _)| bearer.is_none()),
            "never a bearer to an unverified server"
        );
    }

    #[test]
    fn commands_validate_post_and_report_failures() {
        let script = Script::default();
        let dir = runtime();
        let client = TrayClient::new(
            "http://127.0.0.1:8765",
            &script,
            Some(dir.path().to_path_buf()),
        )
        .unwrap();
        assert!(client.command("nope", None).is_err());
        assert!(client.command("pause", Some(0)).is_err());
        assert!(client.command("pause", Some(1441)).is_err());
        assert!(script.seen.borrow().is_empty());
        let status = json!({"kapi": {"locked": false, "paused": true}, "sources": {}});
        let state = run(
            &Script::default(),
            false,
            vec![Ok((204, None)), health(false), Ok((200, Some(status)))],
            |c| c.command("pause", Some(15)).unwrap(),
        );
        assert_eq!(state.kind, Kind::Paused);
        let script = Script::default();
        let state = run(&script, false, vec![Ok((204, None))], |c| {
            c.command("lock", None).unwrap()
        });
        assert_eq!((state.kind, state.action_failed), (Kind::Locked, false));
        let seen = script.seen.borrow();
        assert_eq!(
            (seen[2].0.as_str(), seen[2].1.as_str()),
            ("POST", "/v1/lock")
        );
        let script = Script::default();
        let state = run(&script, false, vec![Ok((500, None))], |c| {
            c.command("resume", None).unwrap()
        });
        assert_eq!((state.kind, state.action_failed), (Kind::Degraded, true));
        let script = Script::default();
        assert_eq!(
            run(&script, false, vec![Ok((401, None))], |c| c
                .command("resume", None)
                .unwrap())
            .kind,
            Kind::AuthError
        );
        let script = Script::default();
        assert_eq!(
            run(&script, true, vec![], |c| c
                .command("resume", None)
                .unwrap())
            .kind,
            Kind::Locked
        );
        let script = Script::default();
        script
            .answers
            .borrow_mut()
            .push_back(Err(TransportError::Unreachable));
        let state = client_with(&script).command("pause", None).unwrap();
        assert_eq!((state.kind, state.action_failed), (Kind::Unreachable, true));
        let body = |s: &Script| {
            s.seen
                .borrow()
                .iter()
                .find(|r| r.1 == "/v1/pause")
                .map(|r| r.3.clone())
        };
        let script = Script::default();
        let _ = run(&script, false, vec![Ok((500, None))], |c| {
            c.command("pause", Some(60))
        });
        assert_eq!(body(&script), Some(Some(json!({"minutes": 60}))));
        let script = Script::default();
        let _ = run(&script, false, vec![Ok((500, None))], |c| {
            c.command("pause", None)
        });
        assert_eq!(body(&script), Some(Some(json!({"minutes": null}))));
    }

    fn client_with(script: &Script) -> TrayClient<&Script> {
        TrayClient::new("http://127.0.0.1:8765", script, None).unwrap()
    }

    #[test]
    fn panel_url_and_http_parsing() {
        assert_eq!(
            client_with(&Script::default()).panel_url(),
            "http://127.0.0.1:8765/panel"
        );
        assert!(TrayClient::new("http://example.org", &Script::default(), None).is_err());
        let (code, body) =
            parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!((code, body.unwrap()), (200, b"{}".to_vec()));
        let (_, body) = parse_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(body.unwrap(), b"{}");
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}").is_err());
        assert!(parse_response(b"garbage").is_err());
        assert!(parse_response(b"SMTP 200\r\n\r\n").is_err());
    }

    #[test]
    fn local_login_code_is_requested_with_the_derived_credential() {
        let script = Script::default();
        let code = "A".repeat(43);
        let got = run(
            &script,
            false,
            vec![Ok((
                200,
                Some(json!({"code": code.clone(), "expires_in": 30})),
            ))],
            |c| c.local_login_code(),
        );
        assert_eq!(got, Ok(code));
        let seen = script.seen.borrow();
        assert_eq!(seen[2].0, "POST");
        assert_eq!(seen[2].1, "/v1/app/local-login");
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        assert!(seen[2].3.is_none());
    }

    #[test]
    fn local_login_errors_map() {
        let script = Script::default();
        assert_eq!(
            run(&script, true, vec![], |c| c.local_login_code()),
            Err(LoginError::Locked)
        );
        assert_eq!(
            script.seen.borrow().len(),
            2,
            "no login request while locked"
        );
        for (code, error) in [
            (503, LoginError::Locked),
            (401, LoginError::Rejected),
            (403, LoginError::Rejected),
            (500, LoginError::Invalid),
            (404, LoginError::Invalid),
        ] {
            let script = Script::default();
            assert_eq!(
                run(&script, false, vec![Ok((code, None))], |c| c
                    .local_login_code()),
                Err(error)
            );
        }
        for bad in [
            json!({"code": "short"}),
            json!({"code": format!("{}+/", "A".repeat(20))}),
            json!({"code": 5}),
            json!({}),
        ] {
            let script = Script::default();
            assert_eq!(
                run(&script, false, vec![Ok((200, Some(bad)))], |c| c
                    .local_login_code()),
                Err(LoginError::Invalid)
            );
        }
        let script = Script::default();
        assert_eq!(
            run(
                &script,
                false,
                vec![Err(TransportError::Unreachable)],
                |c| c.local_login_code()
            ),
            Err(LoginError::Unreachable)
        );
        let script = Script::default();
        script.forged.set(true);
        assert_eq!(
            run(
                &script,
                false,
                vec![Ok((200, Some(json!({"proof": "x"}))))],
                |c| c.local_login_code()
            ),
            Err(LoginError::Unverified)
        );
    }

    #[test]
    fn setup_stage_and_setup_login_follow_the_identity_proof() {
        let script = Script::default();
        let code = "B".repeat(43);
        let got = run(
            &script,
            false,
            vec![Ok((
                200,
                Some(json!({"code": code.clone(), "expires_in": 30})),
            ))],
            |c| c.setup_login_code(),
        );
        assert_eq!(got, Ok(code));
        let seen = script.seen.borrow();
        assert_eq!(seen[2].1, "/v1/app/setup-login");
        assert_eq!(
            seen[2].2.as_deref(),
            Some(local_control_credential(&SECRET, 8765).as_str())
        );
        assert!(
            seen[0].2.is_none() && seen[1].2.is_none(),
            "no bearer before the proof"
        );
        drop(seen);
        for (code, error) in [
            (404, SetupLoginError::NotInSetup),
            (401, SetupLoginError::Rejected),
            (403, SetupLoginError::Rejected),
            (503, SetupLoginError::Invalid),
        ] {
            let script = Script::default();
            assert_eq!(
                run(&script, false, vec![Ok((code, None))], |c| c
                    .setup_login_code()),
                Err(error)
            );
        }
        for bad in [json!({"code": "short"}), json!({"code": 5}), json!({})] {
            let script = Script::default();
            assert_eq!(
                run(&script, false, vec![Ok((200, Some(bad)))], |c| c
                    .setup_login_code()),
                Err(SetupLoginError::Invalid)
            );
        }
        let script = Script::default();
        script.forged.set(true);
        assert_eq!(
            run(
                &script,
                false,
                vec![Ok((200, Some(json!({"proof": "x"}))))],
                |c| c.setup_login_code()
            ),
            Err(SetupLoginError::Unverified),
            "a forged server never receives the credential"
        );
        assert_eq!(script.seen.borrow().len(), 2);
        let script = Script::default();
        assert_eq!(
            run(
                &script,
                false,
                vec![Err(TransportError::Unreachable)],
                |c| c.setup_login_code()
            ),
            Err(SetupLoginError::Unreachable)
        );
    }

    #[test]
    fn setup_stage_maps_the_public_status_strictly() {
        let stage = |answer: Result<(u16, Option<Value>), TransportError>| {
            let script = Script::default();
            run(&script, false, vec![answer], |c| c.setup_stage())
        };
        let body = |stage: &str| json!({"setup_required": true, "code_active": false, "mode": "app", "stage": stage});
        assert_eq!(
            stage(Ok((200, Some(body("fresh"))))),
            Ok(Some(SetupStage::Fresh))
        );
        assert_eq!(
            stage(Ok((200, Some(body("resume"))))),
            Ok(Some(SetupStage::Resume))
        );
        assert_eq!(
            stage(Ok((200, Some(body("wizard"))))),
            Ok(Some(SetupStage::Wizard))
        );
        assert_eq!(
            stage(Ok((404, None))),
            Ok(None),
            "a normal core has no wizard"
        );
        // the server role's coded setup is not the desktop wizard
        let coded = json!({"setup_required": true, "code_active": true});
        assert_eq!(stage(Ok((200, Some(coded)))), Err(SetupLoginError::Invalid));
        assert_eq!(
            stage(Ok((200, Some(body("other"))))),
            Err(SetupLoginError::Invalid)
        );
        assert_eq!(stage(Ok((500, None))), Err(SetupLoginError::Invalid));
        let script = Script::default();
        script.forged.set(true);
        assert_eq!(
            run(
                &script,
                false,
                vec![Ok((200, Some(json!({"proof": "x"}))))],
                |c| c.setup_stage()
            ),
            Err(SetupLoginError::Unverified)
        );
        assert_eq!(
            script.seen.borrow().len(),
            2,
            "nothing asked of an unverified server"
        );
    }
}
