//! Expectations frozen from the retired Python implementation.
//!
//! The Python store was run once (isolated, synthetic input) and its answers were
//! written to `tests/fixtures/python/expected.json`; the three directories next to
//! it (`vault`, `v10`, `round1`) are the vaults Python wrote. Nothing here starts
//! Python. Frozen vault directories are read-only: `fixture_copy` hands out a
//! private copy for tests that unlock, migrate or rewrite them.
use serde_json::Value;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python")
}

/// One frozen Python answer, by name.
pub fn expected(name: &str) -> Value {
    let text = std::fs::read_to_string(root().join("expected.json")).expect("frozen expectations");
    let mut all: Value = serde_json::from_str(&text).expect("expectations are JSON");
    all.get_mut(name)
        .unwrap_or_else(|| panic!("no frozen expectation named {name}"))
        .take()
}

/// Copy a frozen Python-written vault directory to `to`.
pub fn fixture_copy(name: &str, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(root().join(name)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}
