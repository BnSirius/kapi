//! Secret Service keyring access and device-slot unlock.
//!
//! Compatibility with vaults enrolled by earlier versions: the service name is the vault's
//! `kapi:<identity>` (already provided by `Vault::keyring_service`), the account is the device
//! id, and the Secret Service item carries the attributes the `keyring` library writes and
//! queries — `service` and `username` (plus `application`) — with the base64 key as the secret.
//!
//! Design decision: the real backend drives `secret-tool` (libsecret-tools) instead of linking a
//! D-Bus stack. zbus/`secret-service` are not in `vendor/` and `cargo vendor` needs network.
//! Secrets travel over a pipe (`store` reads stdin), never on a command line. Nothing is ever
//! discovered: no `secret-tool` on `PATH` means the fixed "kullanılamıyor" error, no fallback.
use crate::DesktopError;
use kapi_crypto::Secret;
use kapi_store::{Error, KeyringBackend, Result, Vault};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub const UNAVAILABLE: DesktopError = DesktopError(
    "Secret Service anahtar zinciri kullanılamıyor. Kurulu ve açık bir anahtar zinciri (örneğin gnome-keyring ya da KWallet) ve masaüstü oturumu gerekir.",
);
const APPLICATION: &str = "python-keyring";

/// Runs `secret-tool <args>` with optional stdin; returns (exit code, stdout).
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        arguments: &[&str],
        stdin: Option<&str>,
    ) -> std::result::Result<(i32, Vec<u8>), ()>;
}

/// Runs the real `secret-tool`. With a `timeout` a call that does not finish in time (a locked
/// keyring waiting for a prompt nobody answers) is killed and reported as a failure, so no
/// thread (and no vault lock held by it) hangs forever (7.4a, S10).
pub struct SecretToolRunner {
    program: std::ffi::OsString,
    timeout: Option<Duration>,
}

impl SecretToolRunner {
    /// Unbounded, like the CLI always did.
    pub fn new() -> Self {
        Self {
            program: "secret-tool".into(),
            timeout: None,
        }
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            program: "secret-tool".into(),
            timeout: Some(timeout),
        }
    }

    /// Another program under the same rules (tests drive `sleep` through it).
    #[doc(hidden)]
    pub fn for_program(program: &str, timeout: Option<Duration>) -> Self {
        Self {
            program: program.into(),
            timeout,
        }
    }
}

impl Default for SecretToolRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner for SecretToolRunner {
    fn run(
        &self,
        arguments: &[&str],
        stdin: Option<&str>,
    ) -> std::result::Result<(i32, Vec<u8>), ()> {
        let mut child = Command::new(&self.program)
            .args(arguments)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            if pipe.write_all(text.as_bytes()).is_err() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
        let Some(limit) = self.timeout else {
            let output = child.wait_with_output().map_err(|_| ())?;
            return Ok((output.status.code().ok_or(())?, output.stdout));
        };
        let mut pipe = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(pipe) = pipe.as_mut() {
                let _ = pipe.read_to_end(&mut out);
            }
            out
        });
        let deadline = Instant::now() + limit;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Err(());
                }
            }
        };
        let out = reader.join().map_err(|_| ())?;
        Ok((status.code().ok_or(())?, out))
    }
}

pub struct SecretToolBackend<R: CommandRunner> {
    runner: R,
}

impl SecretToolBackend<SecretToolRunner> {
    /// The only constructor of the real backend: `secret-tool` must be on `PATH`.
    pub fn system() -> std::result::Result<Self, DesktopError> {
        Self::on_path(SecretToolRunner::new())
    }

    /// [`SecretToolBackend::system`] whose every `secret-tool` call is killed after `timeout`
    /// (the wizard's and the repair's device-key enrollment, S10).
    pub fn system_with_timeout(timeout: Duration) -> std::result::Result<Self, DesktopError> {
        Self::on_path(SecretToolRunner::with_timeout(timeout))
    }

    fn on_path(runner: SecretToolRunner) -> std::result::Result<Self, DesktopError> {
        let found = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path)
                .any(|dir| crate::startup::is_executable(&dir.join("secret-tool")))
        });
        found.then_some(Self { runner }).ok_or(UNAVAILABLE)
    }
}

impl<R: CommandRunner> SecretToolBackend<R> {
    pub fn with_runner(runner: R) -> Self {
        Self { runner }
    }
}

impl<R: CommandRunner> KeyringBackend for SecretToolBackend<R> {
    fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>> {
        let (code, out) = self
            .runner
            .run(&["lookup", "service", service, "username", username], None)
            .map_err(|()| Error::Backend)?;
        let mut out = Zeroizing::new(out);
        match code {
            0 => {
                let mut text = Zeroizing::new(
                    String::from_utf8(std::mem::take(&mut *out)).map_err(|err| {
                        let mut bytes = err.into_bytes();
                        bytes.zeroize();
                        Error::Backend
                    })?,
                );
                while text.ends_with(['\n', '\r']) {
                    text.pop();
                }
                if text.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Secret::new(std::mem::take(&mut *text))))
                }
            }
            // secret-tool exits 1 for "not found" (and for a locked/unavailable service).
            1 => Ok(None),
            _ => Err(Error::Backend),
        }
    }

    fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()> {
        let label = format!("{service}/{username}");
        let arguments = [
            "store",
            "--label",
            &label,
            "application",
            APPLICATION,
            "service",
            service,
            "username",
            username,
        ];
        match self.runner.run(&arguments, Some(password)) {
            Ok((0, _)) => Ok(()),
            _ => Err(Error::Backend),
        }
    }

    fn delete_password(&self, service: &str, username: &str) -> Result<()> {
        // `clear` of a missing item succeeds quietly; only a real failure is an error.
        match self
            .runner
            .run(&["clear", "service", service, "username", username], None)
        {
            Ok((0 | 1, _)) => Ok(()),
            _ => Err(Error::Backend),
        }
    }
}

/// Shares one backend between the vault calls (`Vault::*_device` take `&impl KeyringBackend`).
#[derive(Clone)]
pub struct Shared(pub Arc<dyn KeyringBackend + Send + Sync>);

impl KeyringBackend for Shared {
    fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>> {
        self.0.get_password(service, username)
    }
    fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()> {
        self.0.set_password(service, username, password)
    }
    fn delete_password(&self, service: &str, username: &str) -> Result<()> {
        self.0.delete_password(service, username)
    }
}

/// The unlock step of `serve --unlock-with-device`. The device id lives inside the encrypted
/// database, so each public device slot of the key file is tried against this desktop's
/// keyring until one opens the vault.
pub fn device_unlock(backend: Shared) -> impl Fn(&Vault) -> Result<()> + Send + Sync + 'static {
    move |vault| {
        for identity in vault.enrolled_devices()? {
            match vault.unlock_with_device(&identity, &backend) {
                Ok(()) => return Ok(()),
                Err(Error::Unlock) => continue,
                Err(other) => return Err(other),
            }
        }
        Err(Error::Unlock)
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory keyring; the only backend tests ever use.
    #[derive(Default)]
    pub struct Memory {
        pub items: Mutex<HashMap<(String, String), String>>,
        pub fail: std::sync::atomic::AtomicBool,
    }

    impl KeyringBackend for Memory {
        fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Backend);
            }
            Ok(self
                .items
                .lock()
                .unwrap()
                .get(&(service.into(), username.into()))
                .cloned()
                .map(Secret::new))
        }
        fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()> {
            self.items
                .lock()
                .unwrap()
                .insert((service.into(), username.into()), password.into());
            Ok(())
        }
        fn delete_password(&self, service: &str, username: &str) -> Result<()> {
            self.items
                .lock()
                .unwrap()
                .remove(&(service.into(), username.into()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Memory;
    use super::*;
    use kapi_store::KdfParams;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(Vec<String>, Option<String>)>>,
        answer: Mutex<Option<std::result::Result<(i32, Vec<u8>), ()>>>,
    }

    impl CommandRunner for Arc<Recorder> {
        fn run(
            &self,
            arguments: &[&str],
            stdin: Option<&str>,
        ) -> std::result::Result<(i32, Vec<u8>), ()> {
            self.calls.lock().unwrap().push((
                arguments.iter().map(|a| (*a).to_owned()).collect(),
                stdin.map(str::to_owned),
            ));
            self.answer
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Ok((0, vec![])))
        }
    }

    #[test]
    fn a_hanging_keyring_call_is_killed_at_the_timeout_and_a_quick_one_is_unaffected() {
        // `sleep` stands in for a secret-tool that waits for a prompt nobody answers
        let slow = SecretToolRunner::for_program("sleep", Some(Duration::from_millis(300)));
        let started = Instant::now();
        assert_eq!(slow.run(&["30"], None), Err(()));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "killed, not awaited"
        );
        let quick = SecretToolRunner::for_program("sleep", Some(Duration::from_secs(20)));
        assert_eq!(quick.run(&["0"], None), Ok((0, Vec::new())));
        let unbounded = SecretToolRunner::for_program("sleep", None);
        assert_eq!(unbounded.run(&["0"], None), Ok((0, Vec::new())));
        let missing = SecretToolRunner::for_program("kapi-no-such-program", None);
        assert_eq!(missing.run(&[], None), Err(()));
    }

    #[test]
    fn secret_tool_arguments_use_the_reference_keyring_attributes_and_pipe_the_secret() {
        let recorder = Arc::new(Recorder::default());
        let backend = SecretToolBackend::with_runner(Arc::clone(&recorder));
        backend
            .set_password("kapi:abc", "dev-1", "S3CRET==")
            .unwrap();
        backend.delete_password("kapi:abc", "dev-1").unwrap();
        *recorder.answer.lock().unwrap() = Some(Ok((0, b"S3CRET==\n".to_vec())));
        let value = backend.get_password("kapi:abc", "dev-1").unwrap().unwrap();
        assert_eq!(value.as_str(), "S3CRET==");
        let calls = recorder.calls.lock().unwrap();
        assert_eq!(
            calls[0].0,
            [
                "store",
                "--label",
                "kapi:abc/dev-1",
                "application",
                "python-keyring",
                "service",
                "kapi:abc",
                "username",
                "dev-1"
            ]
        );
        assert_eq!(calls[0].1.as_deref(), Some("S3CRET=="));
        assert!(
            calls[0].0.iter().all(|a| !a.contains("S3CRET")),
            "never on a command line"
        );
        assert_eq!(
            calls[1].0,
            ["clear", "service", "kapi:abc", "username", "dev-1"]
        );
        assert_eq!(
            calls[2].0,
            ["lookup", "service", "kapi:abc", "username", "dev-1"]
        );
    }

    #[test]
    fn lookup_outcomes() {
        let recorder = Arc::new(Recorder::default());
        let backend = SecretToolBackend::with_runner(Arc::clone(&recorder));
        *recorder.answer.lock().unwrap() = Some(Ok((1, vec![])));
        assert!(backend.get_password("s", "u").unwrap().is_none());
        *recorder.answer.lock().unwrap() = Some(Ok((0, b"\n".to_vec())));
        assert!(backend.get_password("s", "u").unwrap().is_none());
        *recorder.answer.lock().unwrap() = Some(Ok((0, b"pw\r\n".to_vec())));
        assert_eq!(
            backend.get_password("s", "u").unwrap().unwrap().as_str(),
            "pw"
        );
        *recorder.answer.lock().unwrap() = Some(Ok((0, vec![0xff, 0xfe])));
        assert!(backend.get_password("s", "u").is_err());
        *recorder.answer.lock().unwrap() = Some(Ok((2, vec![])));
        assert!(backend.get_password("s", "u").is_err());
        *recorder.answer.lock().unwrap() = Some(Err(()));
        assert!(backend.get_password("s", "u").is_err());
        *recorder.answer.lock().unwrap() = Some(Ok((5, vec![])));
        assert!(backend.set_password("s", "u", "p").is_err());
        *recorder.answer.lock().unwrap() = Some(Ok((5, vec![])));
        assert!(backend.delete_password("s", "u").is_err());
        *recorder.answer.lock().unwrap() = Some(Ok((1, vec![])));
        assert!(backend.delete_password("s", "u").is_ok());
    }

    const PASSWORD: &str = "correct horse battery staple";

    fn vault() -> (tempfile::TempDir, Arc<Vault>) {
        let dir = tempfile::tempdir().unwrap();
        let kdf = KdfParams {
            opslimit: 1,
            memlimit: 8192,
        };
        let (vault, _recovery) = Vault::create(dir.path(), PASSWORD, kdf).unwrap();
        (dir, vault)
    }

    #[test]
    fn enrolled_device_unlocks_a_locked_vault_through_the_keyring() {
        let (dir, vault) = vault();
        let memory = Arc::new(Memory::default());
        let shared = Shared(memory.clone());
        vault.enroll_device("dev-1", &shared).unwrap();
        let service = vault.keyring_service().to_owned();
        assert!(service.starts_with("kapi:"));
        assert!(memory
            .items
            .lock()
            .unwrap()
            .contains_key(&(service, "dev-1".to_owned())));
        vault.lock();
        let unlock = device_unlock(shared.clone());
        unlock(&vault).unwrap();
        assert!(!vault.is_locked());
        // A fresh handle of the same directory (the server's view after a restart).
        let reopened = Vault::open(dir.path()).unwrap();
        assert!(reopened.is_locked());
        device_unlock(shared)(&reopened).unwrap();
        assert!(!reopened.is_locked());
    }

    #[test]
    fn no_slot_a_missing_key_or_a_failing_backend_leaves_the_vault_locked() {
        let (_dir, vault) = vault();
        vault.lock();
        let memory = Arc::new(Memory::default());
        assert!(
            matches!(
                device_unlock(Shared(memory.clone()))(&vault),
                Err(Error::Unlock)
            ),
            "no slot"
        );
        vault.unlock(PASSWORD).unwrap();
        vault
            .enroll_device("dev-1", &Shared(memory.clone()))
            .unwrap();
        vault.lock();
        memory.items.lock().unwrap().clear();
        assert!(device_unlock(Shared(memory.clone()))(&vault).is_err());
        assert!(vault.is_locked());
        memory.items.lock().unwrap().insert(
            (vault.keyring_service().to_owned(), "dev-1".into()),
            "AAAA".into(),
        );
        assert!(
            device_unlock(Shared(memory.clone()))(&vault).is_err(),
            "wrong key"
        );
        memory.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(device_unlock(Shared(memory))(&vault).is_err());
        assert!(vault.is_locked());
    }

    #[test]
    fn revoke_removes_the_slot_then_the_keyring_item() {
        let (_dir, vault) = vault();
        let memory = Arc::new(Memory::default());
        vault
            .enroll_device("dev-1", &Shared(memory.clone()))
            .unwrap();
        assert!(matches!(
            vault.enroll_device("dev-1", &Shared(memory.clone())),
            Err(Error::DeviceExists)
        ));
        vault
            .revoke_device("dev-1", Some(&Shared(memory.clone())))
            .unwrap();
        assert!(vault.enrolled_devices().unwrap().is_empty());
        assert!(memory.items.lock().unwrap().is_empty());
    }
}
