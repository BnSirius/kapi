#![allow(dead_code)]
//! Shared test helpers: frozen Python reference replies and a deterministic RNG.

pub mod generate;

use serde_json::Value;
use std::path::PathBuf;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// FNV-1a, 64 bit: a stable, dependency-free request fingerprint.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The frozen answer of the (retired) Python reference for this request.
///
/// The reference was run once on synthetic input (the requests below are generated
/// from fixed seeds, so they are reproducible); each reply lives in
/// `tests/fixtures/python/<action>-<fingerprint of the request>.json`. A changed
/// generator or request changes the fingerprint and fails here instead of silently
/// comparing against stale data. Nothing starts Python. Replies to very large
/// `normalize` requests are stored as `{count, sha256}` (see `text.rs`).
pub fn python(request: Value) -> Value {
    let name = format!(
        "{}-{:016x}",
        request["action"].as_str().expect("request has an action"),
        fnv(&request.to_string())
    );
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/python")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("no frozen Python reply {name} (the request changed?): {error}")
    });
    serde_json::from_str(&text).expect("frozen reply is JSON")
}

/// SplitMix64 (the same family `scripts/golden/synth.py` uses): tiny,
/// deterministic, no dependency.
#[derive(Clone, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    /// True with probability `num/den`.
    pub fn chance(&mut self, num: usize, den: usize) -> bool {
        self.below(den) < num
    }
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}
