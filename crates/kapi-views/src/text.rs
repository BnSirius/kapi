//! `normalize()` — the single privacy-matching text normalisation (G17).
//!
//! Byte-for-byte the Python reference `kapi.core.text.normalize`:
//!
//! ```text
//! text = unicodedata.normalize("NFKC", s).casefold().replace("ı", "i")
//! text = text.replace("i̇", "i")        # casefold("İ") == "i̇"
//! return " ".join(text.split())
//! ```
//!
//! NFKC and full case folding come from tables generated out of Python's own
//! `unicodedata` (see `unicode_tables.rs`), so the result matches the reference
//! for the same Unicode version instead of whatever a third-party crate ships.
//! Every consumer (hide rules, never-store rules, content keys) must call this
//! function; do not re-implement it elsewhere.

use crate::unicode_tables::{CASEFOLD, CCC, COMPOSE, NFKD};

pub use crate::unicode_tables::UNICODE_VERSION;

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

/// `str.isspace()` for one character (what Python's `str.split()` splits on).
///
/// Differs from `char::is_whitespace`: Python also counts U+001C..U+001F.
pub fn is_py_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{0B}'
            | '\u{0C}'
            | '\r'
            | '\u{1C}'..='\u{1F}'
            | ' '
            | '\u{85}'
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// `" ".join(text.split())`
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split(is_py_space).filter(|word| !word.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// `str.strip()` (no arguments).
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

fn combining_class(c: char) -> u8 {
    let cp = c as u32;
    match CCC.binary_search_by(|&(start, end, _)| {
        if cp < start {
            std::cmp::Ordering::Greater
        } else if cp > end {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(index) => CCC[index].2,
        Err(_) => 0,
    }
}

fn lookup(table: &'static [(u32, &'static str)], c: char) -> Option<&'static str> {
    table
        .binary_search_by_key(&(c as u32), |&(cp, _)| cp)
        .ok()
        .map(|index| table[index].1)
}

fn decompose_into(c: char, out: &mut Vec<char>) {
    let cp = c as u32;
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s = cp - S_BASE;
        out.push(char::from_u32(L_BASE + s / N_COUNT).expect("Hangul L"));
        out.push(char::from_u32(V_BASE + (s % N_COUNT) / T_COUNT).expect("Hangul V"));
        if !s.is_multiple_of(T_COUNT) {
            out.push(char::from_u32(T_BASE + s % T_COUNT).expect("Hangul T"));
        }
    } else if let Some(full) = lookup(NFKD, c) {
        out.extend(full.chars());
    } else {
        out.push(c);
    }
}

fn compose_pair(first: char, second: char) -> Option<char> {
    let (a, b) = (first as u32, second as u32);
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + (b - T_BASE));
    }
    COMPOSE
        .binary_search_by_key(&(a, b), |&(x, y, _)| (x, y))
        .ok()
        .and_then(|index| char::from_u32(COMPOSE[index].2))
}

/// Unicode NFKC, identical to `unicodedata.normalize("NFKC", s)`.
pub fn nfkc(text: &str) -> String {
    // Fast path: ASCII is NFKC-stable.
    if text.is_ascii() {
        return text.to_owned();
    }
    let mut chars: Vec<char> = Vec::with_capacity(text.len());
    for c in text.chars() {
        decompose_into(c, &mut chars);
    }
    // Canonical ordering: stable sort of each run of non-starters by class.
    let mut start = 0;
    while start < chars.len() {
        if combining_class(chars[start]) == 0 {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < chars.len() && combining_class(chars[end]) != 0 {
            end += 1;
        }
        chars[start..end].sort_by_key(|&c| combining_class(c));
        start = end;
    }
    // Canonical composition.
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut starter: Option<usize> = None;
    for c in chars {
        let class = combining_class(c);
        if let Some(index) = starter {
            let blocked = index + 1 != out.len() && combining_class(out[out.len() - 1]) >= class;
            if !blocked {
                if let Some(composed) = compose_pair(out[index], c) {
                    out[index] = composed;
                    continue;
                }
            }
        }
        if class == 0 {
            starter = Some(out.len());
        }
        out.push(c);
    }
    out.into_iter().collect()
}

/// `str.casefold()` (full case folding, context-free).
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match lookup(CASEFOLD, c) {
            Some(folded) => out.push_str(folded),
            None => out.push(c),
        }
    }
    out
}

/// NFKC + casefold + Turkish `ı→i`, `i̇→i` + whitespace collapse.
pub fn normalize(text: &str) -> String {
    let folded = casefold(&nfkc(text)).replace('ı', "i");
    collapse_whitespace(&folded.replace("i\u{307}", "i"))
}
