//! Isolated process test for Hyprland socket environment variable validation.
//!
//! Kept in its own single-test integration binary because it mutates process-global
//! `XDG_RUNTIME_DIR` and `HYPRLAND_INSTANCE_SIGNATURE`.
use kapi_sources::activitywatch::ActivityWatch;
use kapi_sources::desktop_names::DesktopNames;
use std::path::PathBuf;

#[test]
fn absent_or_malformed_socket_is_silently_disabled() {
    let directory = tempfile::tempdir().unwrap();
    let names = || DesktopNames::new(Some(vec![PathBuf::from("/nonexistent-kapi-golden")]), None);
    assert!(
        ActivityWatch::with_options(names(), Some(directory.path().join("absent.sock")))
            .hyprland_socket()
            .is_none()
    );
    // a regular file is not a socket
    let file = directory.path().join("file.sock");
    std::fs::write(&file, b"").unwrap();
    assert!(ActivityWatch::with_options(names(), Some(file))
        .hyprland_socket()
        .is_none());
    // environment lookup: signature must be a plain name; the runtime dir is a fake one
    let fake = directory.path().join("hypr");
    std::fs::create_dir_all(fake.join("sig")).unwrap();
    let source = ActivityWatch::with_options(names(), None);
    std::env::set_var("XDG_RUNTIME_DIR", directory.path());
    for bad in ["../bad", "a/b", ".", "..", ""] {
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", bad);
        assert!(source.hyprland_socket().is_none(), "{bad:?}");
    }
    std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "sig");
    assert!(source.hyprland_socket().is_none(), "no socket file there");
    std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE");
    assert!(source.hyprland_socket().is_none());
}
