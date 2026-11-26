//! Embeds the panel (`panel/` at the workspace root, the single source of truth) and the web app
//! (`app/dist`, 7.0.4) as an
//! `include_bytes!` table, without any build dependency. `panel/tests` (Node tests) is skipped.
//! A checkout without that directory (e.g. a packaged crate) yields an empty table: the panel
//! then needs `--panel-dir`.
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    // dot files (`.gitkeep`, Vite's `.vite/`) are never served

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(kind) = fs::symlink_metadata(&path).map(|m| m.file_type()) else {
            continue;
        };
        let key = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if kind.is_dir() {
            // `panel/tests` holds the Node tests of the panel; they are never served.
            if prefix.is_empty() && key == "tests" {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            walk(&path, &key, out);
        } else if kind.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            out.push((key, path));
        }
    }
}

/// Writes `<out_name>`: a sorted `(relative name, include_bytes!)` table of `dir`.
fn embed(dir: &Path, out_name: &str) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = Vec::new();
    walk(dir, "", &mut files);
    files.sort();
    let mut table = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    for (key, path) in &files {
        let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        let _ = writeln!(
            table,
            "    ({key:?}, include_bytes!({:?})),",
            absolute.display().to_string()
        );
    }
    table.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join(out_name);
    fs::write(out, table).expect("write embedded table");
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    println!("cargo:rerun-if-changed=build.rs");
    embed(&manifest.join("../../panel"), "panel_assets.rs");
    // 7.0.4: the built web app (`app/dist`); a missing directory yields an empty table.
    embed(&manifest.join("../../app/dist"), "app_assets.rs");
}
