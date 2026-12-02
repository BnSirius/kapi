//! `device`, `autostart` and `serve --unlock-with-device` with fake desktop backends only:
//! no Secret Service, no systemd, no tray, no real directories (R7).
use kapi_crypto::Secret;
use kapi_desktop::keyring::{device_unlock, Shared};
use kapi_server::{run_server_with, run_with, Desktop, Env, ServeOptions};
use kapi_store::{Error, KdfParams, KeyringBackend, Vault};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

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

#[derive(Default)]
struct Memory {
    items: Mutex<HashMap<(String, String), String>>,
    broken: std::sync::atomic::AtomicBool,
}

impl KeyringBackend for Memory {
    fn get_password(&self, s: &str, u: &str) -> kapi_store::Result<Option<Secret<String>>> {
        Ok(self
            .items
            .lock()
            .unwrap()
            .get(&(s.into(), u.into()))
            .cloned()
            .map(Secret::new))
    }
    fn set_password(&self, s: &str, u: &str, p: &str) -> kapi_store::Result<()> {
        self.items
            .lock()
            .unwrap()
            .insert((s.into(), u.into()), p.into());
        Ok(())
    }
    fn delete_password(&self, s: &str, u: &str) -> kapi_store::Result<()> {
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Backend);
        }
        self.items.lock().unwrap().remove(&(s.into(), u.into()));
        Ok(())
    }
}

const PASSWORD: &str = "synthetic-password-1";

fn desktop(
    memory: Option<Arc<Memory>>,
    calls: Arc<Mutex<Vec<String>>>,
    config: Option<&std::path::Path>,
    exe: Option<&std::path::Path>,
) -> Desktop {
    let enroll = memory.clone();
    Desktop {
        keyring: Arc::new(move || match &memory {
            Some(m) => Ok(Shared(m.clone())),
            None => Err(kapi_desktop::keyring::UNAVAILABLE),
        }),
        enroll_keyring: Arc::new(move || match &enroll {
            Some(m) => Ok(Shared(m.clone())),
            None => Err(kapi_desktop::keyring::UNAVAILABLE),
        }),
        systemctl: Arc::new(move |args| {
            calls.lock().unwrap().push(args.join(" "));
            Ok(0)
        }),
        config_home: config.map(Into::into),
        executable: exe.map(Into::into),
    }
}

fn cli(desktop: &Desktop, args: &[&str], passwords: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let line_queue = Rc::clone(&queue);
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
            let mut q = line_queue.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        kdf: KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run_with(&args, &mut env, desktop);
    (code, out.text(), err.text())
}

fn vault_dir() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("kasa").to_str().unwrap().to_owned();
    let (code, ..) = cli(
        &desktop(None, Arc::default(), None, None),
        &["init", "--data-dir", &data],
        &[PASSWORD, PASSWORD],
    );
    assert_eq!(code, 0);
    (dir, data)
}

#[test]
fn device_enroll_status_revoke_roundtrip() {
    let (_dir, data) = vault_dir();
    let memory = Arc::new(Memory::default());
    let d = desktop(Some(memory.clone()), Arc::default(), None, None);
    let run = |action: &str| cli(&d, &["device", action, "--data-dir", &data], &[PASSWORD]);
    assert_eq!(
        run("status"),
        (0, "Bu cihaz: kayıtlı değil.\n".into(), String::new())
    );
    let (code, out, _) = run("enroll");
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "Bu cihaz kaydedildi; cihaz anahtarı Secret Service anahtar zincirinde saklandı.\n"
        )
    );
    {
        let items = memory.items.lock().unwrap();
        assert_eq!(items.len(), 1);
        let ((service, user), key) = items.iter().next().unwrap();
        assert!(service.starts_with("kapi:") && !user.is_empty());
        assert_eq!(
            key.len(),
            44,
            "base64 of a 32-byte key, like the reference's keyring item"
        );
    }
    assert_eq!(run("status").1, "Bu cihaz: kayıtlı.\n");
    let (code, _, err) = run("enroll");
    assert_eq!((code, err.contains("zaten kayıtlı")), (2, true));
    assert_eq!(
        run("revoke"),
        (0, "Bu cihazın yuvası iptal edildi.\n".into(), String::new())
    );
    assert!(memory.items.lock().unwrap().is_empty());
    assert_eq!(run("status").1, "Bu cihaz: kayıtlı değil.\n");
    assert_eq!(run("revoke").0, 0, "revoking twice is harmless");
}

#[test]
fn device_commands_report_an_unavailable_or_failing_keyring_with_fixed_text() {
    let (_dir, data) = vault_dir();
    let none = desktop(None, Arc::default(), None, None);
    let (code, _, err) = cli(
        &none,
        &["device", "enroll", "--data-dir", &data],
        &[PASSWORD],
    );
    assert_eq!(code, 2);
    assert!(
        err.starts_with("Secret Service anahtar zinciri kullanılamıyor."),
        "{err}"
    );
    let (code, _, err) = cli(
        &none,
        &["device", "status", "--data-dir", &data],
        &["wrong-password-1"],
    );
    assert_eq!((code, err.as_str()), (2, "Parola yanlış.\n"));
    // Enrolled, then the keyring item cannot be deleted: the slot is gone anyway.
    let memory = Arc::new(Memory::default());
    let d = desktop(Some(memory.clone()), Arc::default(), None, None);
    assert_eq!(
        cli(&d, &["device", "enroll", "--data-dir", &data], &[PASSWORD]).0,
        0
    );
    memory
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (code, _, err) = cli(&d, &["device", "revoke", "--data-dir", &data], &[PASSWORD]);
    assert_eq!(code, 2);
    assert!(err.starts_with("Cihaz yuvası iptal edildi; anahtar zinciri girdisi silinemedi."));
    assert_eq!(
        cli(&d, &["device", "status", "--data-dir", &data], &[PASSWORD]).1,
        "Bu cihaz: kayıtlı değil.\n"
    );
    assert_eq!(
        cli(&d, &["device", "bogus", "--data-dir", &data], &[PASSWORD]).0,
        2
    );
}

#[test]
fn autostart_enable_disable_status_use_the_runner_and_a_temporary_config_home() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("kapi");
    std::fs::write(&exe, "").unwrap();
    let config = dir.path().join("config");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let d = desktop(None, calls.clone(), Some(&config), Some(&exe));
    let run = |args: &[&str]| cli(&d, args, &[]);
    let (code, out, _) = run(&[
        "autostart",
        "enable",
        "--data-dir",
        "/srv/kasa",
        "--port",
        "8877",
    ]);
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "Otomatik başlatma etkinleştirildi; kapi kullanıcı servisi başlatıldı.\n"
        )
    );
    let unit = std::fs::read_to_string(config.join("systemd/user/kapi.service")).unwrap();
    assert!(unit.contains("\"--port\" \"8877\" \"--unlock-with-device\""));
    assert!(unit.contains("ReadWritePaths=\"/srv/kasa\""));
    let (code, out, _) = run(&["autostart", "status", "--data-dir", "/srv/kasa"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "Servis dosyası: var.\nServis: çalışıyor.\n")
    );
    assert_eq!(
        run(&["autostart", "disable", "--data-dir", "/srv/kasa"]).1,
        "Otomatik başlatma kapatıldı; kapi kullanıcı servisi durduruldu.\n"
    );
    assert!(!config.join("systemd/user/kapi.service").exists());
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0], "daemon-reload");
    assert_eq!(calls[1], "enable --now kapi.service");
    assert!(calls.iter().any(|c| c == "disable --now kapi.service"));
    let missing = desktop(None, Arc::default(), Some(&config), None);
    let (code, _, err) = cli(
        &missing,
        &["autostart", "enable", "--data-dir", "/srv/kasa"],
        &[],
    );
    assert_eq!((code, err.contains("bulunamadı")), (2, true));
    assert_eq!(
        run(&[
            "autostart",
            "enable",
            "--data-dir",
            "/srv/kasa",
            "--port",
            "0"
        ])
        .0,
        2
    );
}

fn options(data: &str, port: u16) -> ServeOptions {
    ServeOptions {
        data_dir: data.into(),
        host: "127.0.0.1".into(),
        port,
        panel_dir: None,
        role: Default::default(),
        allowed_hosts: Vec::new(),
        trusted_proxies: Vec::new(),
        public_cors_origins: Vec::new(),
        max_connections: None,
        runner_factory: None,
        media: None,
        setup: None,
        setup_app: None,
        desktop_host: None,
    }
}

async fn locked(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream
        .write_all(
            format!(
                "GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    // /health no longer reveals the lock state (6.9 V5); a locked vault answers 503.
    text.starts_with("HTTP/1.1 503")
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_opens_the_vault_with_the_enrolled_device_key_and_stays_locked_without_it() {
    let (_dir, data) = vault_dir();
    let memory = Arc::new(Memory::default());
    let d = desktop(Some(memory.clone()), Arc::default(), None, None);
    assert_eq!(
        cli(&d, &["device", "enroll", "--data-dir", &data], &[PASSWORD]).0,
        0
    );
    // With the key: unlocked once the startup attempt ran.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let shared = Shared(memory.clone());
    let unlock: kapi_api::state::DeviceUnlock =
        Arc::new(move |vault: &Vault| device_unlock(shared.clone())(vault));
    let server = tokio::spawn(run_server_with(
        options(&data, port),
        listener,
        async {
            let _ = stopped.await;
        },
        Some(unlock),
    ));
    let mut open = false;
    for _ in 0..100 {
        if !locked(port).await {
            open = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(open, "device key unlocked the vault");
    let _ = stop.send(());
    server.await.unwrap().unwrap();
    // Without the key the server runs, locked.
    memory.items.lock().unwrap().clear();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let shared = Shared(memory);
    // No retries configured here: one failed attempt leaves it locked and serving.
    let unlock: kapi_api::state::DeviceUnlock =
        Arc::new(move |vault: &Vault| device_unlock(shared.clone())(vault));
    let server = tokio::spawn(run_server_with(
        options(&data, port),
        listener,
        async {
            let _ = stopped.await;
        },
        Some(unlock),
    ));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(locked(port).await);
    let _ = stop.send(());
    server.await.unwrap().unwrap();
}
