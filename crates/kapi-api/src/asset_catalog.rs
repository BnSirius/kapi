//! Static asset catalog generated from `spec/openapi/asset-catalog.json` by `build.rs`.
//!
//! Single source of truth for publishable-path ignore rules (`ignore_dotfiles`, `ignore_dirs`)
//! and MIME types shared across `panel`, `webapp`, and the Python manifest/build scripts.

// rustdoc's doctest pass has no `OUT_DIR`; it never runs these helpers.
#[cfg(not(doctest))]
include!(concat!(env!("OUT_DIR"), "/asset_catalog.rs"));

#[cfg(doctest)]
pub const IGNORE_DOTFILES: bool = true;
#[cfg(doctest)]
pub const IGNORE_DIRS: &[&str] = &[];
#[cfg(doctest)]
pub fn is_ignored_dir(_name: &str) -> bool {
    false
}
#[cfg(doctest)]
pub fn is_ignored_file(_name: &str) -> bool {
    false
}
#[cfg(doctest)]
pub fn is_ignored_rel(_rel: &str) -> bool {
    false
}
#[cfg(doctest)]
pub fn mime_for_ext(_ext: &str) -> Option<&'static str> {
    None
}
#[cfg(doctest)]
pub fn panel_content_type(_path: &std::path::Path) -> Option<&'static str> {
    None
}
#[cfg(doctest)]
pub fn app_content_type(_path: &std::path::Path) -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn ignore_rules_cover_dotfiles_and_tests_at_any_depth() {
        const { assert!(IGNORE_DOTFILES) };
        assert!(IGNORE_DIRS.contains(&"tests"));

        for ignored in [
            "tests/smoke.mjs",
            "assets/tests/smoke.mjs",
            "a/b/tests/c.js",
            ".gitkeep",
            "assets/.hidden",
            ".vite/manifest.json",
            "assets/.vite/manifest.json",
        ] {
            assert!(is_ignored_rel(ignored), "expected ignored: {ignored}");
        }
        for allowed in [
            "index.html",
            "assets/app.js",
            "assets/views/ui.js",
            "assets/icon.svg",
            "assets/tests-helper.js",
        ] {
            assert!(!is_ignored_rel(allowed), "expected allowed: {allowed}");
        }
    }

    #[test]
    fn target_mime_lookups_preserve_panel_and_app_maps() {
        assert_eq!(
            panel_content_type(Path::new("assets/app.js")),
            Some("text/javascript; charset=utf-8")
        );
        assert_eq!(
            panel_content_type(Path::new("assets/icon.svg")),
            Some("image/svg+xml")
        );
        assert_eq!(
            panel_content_type(Path::new("assets/font.woff2")),
            Some("font/woff2")
        );
        assert_eq!(panel_content_type(Path::new("assets/app.js.map")), None);
        assert_eq!(panel_content_type(Path::new("assets/pic.webp")), None);

        assert_eq!(
            app_content_type(Path::new("assets/app.js.map")),
            Some("application/json")
        );
        assert_eq!(
            app_content_type(Path::new("assets/pic.webp")),
            Some("image/webp")
        );
        assert_eq!(
            app_content_type(Path::new("manifest.webmanifest")),
            Some("application/manifest+json")
        );
        assert_eq!(app_content_type(Path::new("assets/app.exe")), None);
        assert_eq!(app_content_type(Path::new("assets/app.JS")), None);
    }

    #[test]
    fn embedded_tables_contain_no_ignored_paths() {
        for name in crate::panel::embedded_names() {
            assert!(!is_ignored_rel(name), "panel embedded ignored path: {name}");
        }
        for name in crate::webapp::embedded_names() {
            assert!(!is_ignored_rel(name), "app embedded ignored path: {name}");
        }
    }
}
