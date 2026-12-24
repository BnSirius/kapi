//! Panel static entry points.
//!
//! **The panel is embedded; `--panel-dir` overrides it from disk.**
//! `panel/` stays the single source of truth (inventory and MIME rules in
//! `spec/openapi/asset-catalog.json`, hashes in `spec/openapi/panel-assets.json`);
//! `build.rs` turns it into an `include_bytes!` table so
//! the binary needs no files next to it. With `Config::panel_dir` set (CLI `--panel-dir`)
//! the directory is served from disk at request time instead (development override).
//! Both modes send the same bytes, content types and headers (no ETag/Last-Modified, like
//! The reference after the general `Cache-Control: no-store`).
use crate::http::{Ctx, Fail, R};
use crate::state::AppState;
use crate::util::{set_header, Resp};
use axum::body::Body;
use axum::http::Response;
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub const PANEL_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

mod embedded {
    // rustdoc's doctest pass has no `OUT_DIR`; it never runs this table.
    #[cfg(not(doctest))]
    include!(concat!(env!("OUT_DIR"), "/panel_assets.rs"));
    #[cfg(doctest)]
    pub static EMBEDDED: &[(&str, &[u8])] = &[];
}

const FALLBACK: &str = "<!doctype html><html lang='tr'><meta charset='utf-8'><title>kapi</title><body><p>kapi paneli hazırlanıyor.</p></body></html>";

/// Panel responses (200, 404, 400-Host) carry these on top of the general three.
pub fn panel_headers(response: &mut Resp) {
    set_header(response, "content-security-policy", PANEL_CSP);
    set_header(response, "x-frame-options", "DENY");
}

fn file_response(bytes: Vec<u8>, content_type: Option<&str>) -> Resp {
    let mut response = Response::new(Body::from(bytes));
    if let Some(content_type) = content_type {
        set_header(&mut response, "content-type", content_type);
    }
    response
}

/// Names of every embedded panel file (sorted), for the manifest test.
pub fn embedded_names() -> Vec<&'static str> {
    embedded::EMBEDDED.iter().map(|(name, _)| *name).collect()
}

/// The embedded file with this exact panel-relative name.
fn embedded(name: &str) -> Option<&'static [u8]> {
    embedded::EMBEDDED
        .binary_search_by(|(key, _)| (*key).cmp(name))
        .ok()
        .map(|at| embedded::EMBEDDED[at].1)
}

pub fn index(state: &Arc<AppState>, _ctx: &Ctx) -> R {
    let page = match state.cfg.panel_dir.as_ref() {
        Some(dir) => Some(dir.join("index.html"))
            .filter(|path| path.is_file())
            .and_then(|path| fs::read(path).ok()),
        None => embedded("index.html").map(<[u8]>::to_vec),
    };
    Ok(file_response(
        page.unwrap_or_else(|| FALLBACK.as_bytes().to_vec()),
        Some("text/html; charset=utf-8"),
    ))
}

/// MIME types served for the panel assets (from `spec/openapi/asset-catalog.json`).
fn content_type(path: &Path) -> Option<&'static str> {
    crate::asset_catalog::panel_content_type(path)
}

/// Disk mode: the resolved path must stay inside `assets/` and be a regular file (no
/// escape, no directory, no symlink out). Embedded mode: the normalized name must be a
/// table entry under `assets/` (a `..` that leaves `assets/` is no entry). Anything else
/// is `404` with the panel headers.
pub fn asset(state: &Arc<AppState>, ctx: &Ctx) -> R {
    let not_found = || Fail::new(404);
    let requested = ctx.param(0);
    if requested.contains('\0') {
        return Err(not_found());
    }
    let Some(dir) = state.cfg.panel_dir.as_ref() else {
        let mut parts: Vec<&str> = Vec::new();
        for part in requested.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop().ok_or_else(not_found)?;
                }
                other => parts.push(other),
            }
        }
        let name = format!("assets/{}", parts.join("/"));
        let bytes = embedded(&name).ok_or_else(not_found)?;
        return Ok(file_response(
            bytes.to_vec(),
            content_type(Path::new(&name)),
        ));
    };
    let root = fs::canonicalize(dir.join("assets")).map_err(|_| not_found())?;
    let candidate = fs::canonicalize(root.join(requested)).map_err(|_| not_found())?;
    if !candidate.starts_with(&root) || !candidate.is_file() {
        return Err(not_found());
    }
    let rel = candidate.strip_prefix(&root).map_err(|_| not_found())?;
    let rel_str = rel
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(not_found)?
        .join("/");
    if crate::asset_catalog::is_ignored_rel(&format!("assets/{rel_str}")) {
        return Err(not_found());
    }
    let bytes = fs::read(&candidate).map_err(|_| not_found())?;
    Ok(file_response(bytes, content_type(&candidate)))
}
