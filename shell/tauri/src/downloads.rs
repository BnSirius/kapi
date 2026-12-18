//! Download handling: which downloads are allowed and the desktop notification when one ends.
//!
//! The pure parts (url policy, texts, file name, folder) are unit tested; the D-Bus part is a thin
//! blocking `org.freedesktop.Notifications` client that runs on its own thread, never on the event
//! loop, and only ever reports failure with one stderr line.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use kapi_desktop::tray::xdg_open;
use tauri::Url;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

/// Longest file name shown in a notification (characters).
const MAX_NAME_CHARS: usize = 60;
/// How long we wait for a click / close of one notification before giving up.
const WAIT_LIMIT: Duration = Duration::from_secs(10 * 60);

const NOTIFY_DEST: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";

/// Only downloads that the page itself produces are allowed: `blob:` URLs minted by the core's
/// origin (the Wrapped PNG) or direct requests to the core's origin. Everything else (other
/// hosts, `data:`, `file:` ...) is refused so a navigated-to or injected page cannot drop files
/// into the user's downloads folder.
pub fn allow_download(core: &Url, url: &Url) -> bool {
    if url.scheme() == "blob" {
        // `blob:http://127.0.0.1:8765/<uuid>`: the part after `blob:` is the creating origin.
        return Url::parse(url.path()).is_ok_and(|inner| inner.origin() == core.origin());
    }
    url.origin() == core.origin()
}

/// Last path component, shortened with an ellipsis when long. Never the full path.
pub fn display_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    // Control characters would otherwise reach the notification daemon.
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() {
        return None;
    }
    if name.chars().count() <= MAX_NAME_CHARS {
        return Some(name);
    }
    let keep: String = name.chars().take(MAX_NAME_CHARS - 1).collect();
    Some(format!("{keep}…"))
}

/// Notification body for a finished download.
pub fn body_text(path: Option<&Path>, success: bool) -> String {
    let name = path.and_then(display_name);
    match (success, name) {
        (true, Some(name)) => format!("Kaydedildi: {name}"),
        (true, None) => "Dosya kaydedildi".into(),
        (false, Some(name)) => format!("İndirilemedi: {name}"),
        (false, None) => "İndirilemedi".into(),
    }
}

/// Folder to open when the notification is clicked (only for successful downloads with a path).
pub fn folder_of(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    (parent.is_absolute() && !parent.as_os_str().is_empty()).then(|| parent.to_path_buf())
}

/// Entry point for `DownloadEvent::Finished`; returns immediately.
pub fn notify_finished(path: Option<PathBuf>, success: bool) {
    let body = body_text(path.as_deref(), success);
    let folder = if success {
        path.as_deref().and_then(folder_of)
    } else {
        None
    };
    std::thread::spawn(move || {
        if let Err(error) = notify(&body, folder.as_deref()) {
            eprintln!("kapi: indirme bildirimi gönderilemedi: {error}");
        }
    });
}

/// A plain desktop notification (no action), for failures the user would otherwise never see
/// (the window or the VDS panel could not be opened). Returns immediately; a missing
/// notification service only costs one stderr line.
pub fn notify_text(body: &'static str) {
    std::thread::spawn(move || {
        if let Err(error) = notify(body, None) {
            eprintln!("kapi: bildirim gönderilemedi: {error}");
        }
    });
}

fn notify(body: &str, folder: Option<&Path>) -> zbus::Result<()> {
    let conn = Connection::session()?;
    let proxy = Proxy::new(&conn, NOTIFY_DEST, NOTIFY_PATH, NOTIFY_DEST)?;
    // Subscribe before sending so a fast click cannot be missed.
    let signals = match folder {
        Some(_) => Some(proxy.receive_all_signals()?),
        None => None,
    };
    let actions: Vec<&str> = match folder {
        Some(_) => vec!["default", "Klasörü aç"],
        None => vec![],
    };
    let hints: std::collections::HashMap<&str, Value<'_>> = std::collections::HashMap::new();
    let id: u32 = proxy.call(
        "Notify",
        &("kapi", 0u32, "kapi", "kapi", body, actions, hints, -1i32),
    )?;
    let (Some(folder), Some(signals)) = (folder, signals) else {
        return Ok(());
    };

    // Bounded wait: a timer closes the connection, which ends the signal iterator.
    let (done, timer) = mpsc::channel::<()>();
    let closer = conn.clone();
    std::thread::spawn(move || {
        if let Err(mpsc::RecvTimeoutError::Timeout) = timer.recv_timeout(WAIT_LIMIT) {
            let _ = closer.close();
        }
    });
    for message in signals {
        let header = message.header();
        let Some(member) = header.member() else {
            continue;
        };
        match member.as_str() {
            "ActionInvoked" => {
                if let Ok((got, _key)) = message.body().deserialize::<(u32, String)>() {
                    if got == id {
                        if let Some(text) = folder.to_str() {
                            xdg_open(text);
                        }
                        break;
                    }
                }
            }
            "NotificationClosed" => {
                if let Ok((got, _reason)) = message.body().deserialize::<(u32, u32)>() {
                    if got == id {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    drop(done);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn only_own_origin_and_own_blobs_may_download() {
        let core = u("http://127.0.0.1:8765");
        for ok in [
            "blob:http://127.0.0.1:8765/3f2a-uuid",
            "http://127.0.0.1:8765/api/export.png",
        ] {
            assert!(allow_download(&core, &u(ok)), "{ok}");
        }
        for denied in [
            "blob:http://evil.example/3f2a",
            "blob:http://127.0.0.1:9999/3f2a",
            "blob:null/3f2a",
            "blob:nonsense",
            "http://127.0.0.1:9999/x",
            "https://127.0.0.1:8765/x",
            "https://example.com/a.png",
            "data:image/png;base64,AAAA",
            "file:///etc/passwd",
        ] {
            assert!(!allow_download(&core, &u(denied)), "{denied}");
        }
    }

    #[test]
    fn name_is_last_component_only() {
        assert_eq!(
            display_name(Path::new("/home/u/İndirilenler/wrapped-2026.png")).as_deref(),
            Some("wrapped-2026.png")
        );
        assert_eq!(display_name(Path::new("/")), None);
        assert_eq!(display_name(Path::new("")), None);
    }

    #[test]
    fn long_names_are_shortened_and_controls_removed() {
        let long = format!("/tmp/{}.png", "a".repeat(200));
        let shown = display_name(Path::new(&long)).unwrap();
        assert_eq!(shown.chars().count(), MAX_NAME_CHARS);
        assert!(shown.ends_with('…'));
        let tricky = display_name(Path::new("/tmp/a\nb\u{7}.png")).unwrap();
        assert_eq!(tricky, "ab.png");
        let wide = format!("/tmp/{}", "ş".repeat(100));
        assert_eq!(
            display_name(Path::new(&wide)).unwrap().chars().count(),
            MAX_NAME_CHARS
        );
    }

    #[test]
    fn texts() {
        let p = Path::new("/home/u/İndirilenler/a.png");
        assert_eq!(body_text(Some(p), true), "Kaydedildi: a.png");
        assert_eq!(body_text(Some(p), false), "İndirilemedi: a.png");
        assert_eq!(body_text(None, true), "Dosya kaydedildi");
        assert_eq!(body_text(None, false), "İndirilemedi");
        assert!(!body_text(Some(p), true).contains("home"));
    }

    #[test]
    fn folder_is_the_parent_directory() {
        assert_eq!(
            folder_of(Path::new("/home/u/İndirilenler/a.png")),
            Some(PathBuf::from("/home/u/İndirilenler"))
        );
        assert_eq!(folder_of(Path::new("a.png")), None);
        assert_eq!(folder_of(Path::new("/a.png")), Some(PathBuf::from("/")));
    }
}
