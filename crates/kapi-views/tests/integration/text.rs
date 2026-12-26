//! `normalize()` (G17): unit tests plus a
//! sweep against the frozen answers of the reference function.
use crate::common;
use common::{reference, Rng};
use kapi_views::text::{casefold, collapse_whitespace, is_py_space, nfkc, py_strip};
use kapi_views::{normalize, UNICODE_VERSION};
use serde_json::{json, Value};

fn expect(value: &str, expected: &str) {
    assert_eq!(normalize(value), expected, "normalize({value:?})");
    assert_eq!(normalize(expected), expected, "idempotent for {expected:?}");
}

#[test]
fn all_turkish_i_forms_match() {
    for value in ["I", "İ", "ı", "i", "i\u{307}", "I\u{307}"] {
        assert_eq!(normalize(value), "i", "{value:?}");
    }
}

#[test]
fn istanbul_and_igdir_preserve_other_accents() {
    for value in [
        "İSTANBUL",
        "istanbul",
        "ıstanbul",
        "Istanbul",
        "i\u{307}stanbul",
    ] {
        assert_eq!(normalize(value), "istanbul");
    }
    for value in ["Iğdır", "IĞDIR", "ığdır", "İĞDİR", "i\u{307}ğdi\u{307}r"] {
        assert_eq!(normalize(value), "iğdir");
    }
}

#[test]
fn unicode_and_whitespace_cases_from_reference_suite() {
    for (value, expected) in [
        ("", ""),
        (" \n\t ", ""),
        ("  Örnek\t Grup\n ", "örnek grup"),
        ("Bakır\u{a0}\u{2003}Rüzgâr", "bakir rüzgâr"),
        ("ＦＵＬＬ ＷＩＤＴＨ", "full width"),
        ("ＩＳＴＡＮＢＵＬ", "istanbul"),
        ("Straße", "strasse"),
        ("O\u{308}rnek", "örnek"),
        ("ﬃ ①", "ffi 1"),
        ("a\u{307}", "ȧ"),
    ] {
        expect(value, expected);
    }
}

#[test]
fn golden_unicode_vector() {
    let texts = [
        "I",
        "İ",
        "ı",
        "i",
        "i\u{307}",
        "  ＩＮＣＩ\t",
        "K",
        "e\u{301}",
        "É",
        "Straße",
    ];
    let expected = ["i", "i", "i", "i", "i", "inci", "k", "é", "é", "strasse"];
    for (text, want) in texts.iter().zip(expected) {
        assert_eq!(normalize(text), want);
    }
}

#[test]
fn documented_example_in_gorunumler() {
    assert_eq!(normalize("  ＩŞIK İıI  "), normalize("IŞIK iii"));
    assert_eq!(normalize("  ＩŞIK İıI  "), "işik iii");
    assert_ne!(normalize("  ＩŞIK İıI  "), normalize("IŞIK iii suffix"));
}

#[test]
fn zero_width_and_format_characters_are_not_whitespace() {
    // The reference's str.split() does not split on these; they must survive, so a
    // rule can never be bypassed *or* spuriously matched by them.
    for c in [
        '\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}', '\u{2060}', '\u{180E}',
    ] {
        assert!(!is_py_space(c), "{c:?}");
        let text = format!("a{c}b");
        assert_eq!(normalize(&text), text.to_lowercase());
    }
    assert_ne!(normalize("a\u{200B}b"), normalize("ab"));
}

#[test]
fn reference_whitespace_set_differs_from_rust_and_is_exact() {
    for c in [
        '\u{1C}', '\u{1D}', '\u{1E}', '\u{1F}', '\u{85}', '\u{A0}', '\u{3000}',
    ] {
        assert!(is_py_space(c), "{c:?}");
    }
    assert_eq!(collapse_whitespace("a\u{1C}\u{1F} b"), "a b");
    assert_eq!(py_strip("\u{1C} x \u{2029}"), "x");
    // Rust's own definition would not have treated U+001C as a separator.
    assert!(!'\u{1C}'.is_whitespace());
}

#[test]
fn ordering_matters_i_dot_after_dotless() {
    // `ı` is replaced before `i + U+0307`; the pair is collapsed once.
    assert_eq!(normalize("ı\u{307}"), "i");
    assert_eq!(normalize("i\u{307}\u{307}"), "i\u{307}");
    // Other combining marks on i are preserved.
    assert_eq!(normalize("i\u{308}"), "ï");
}

#[test]
fn hangul_and_compat_forms() {
    assert_eq!(nfkc("\u{1112}\u{1161}\u{11AB}"), "\u{D55C}"); // jamo → 한
    assert_eq!(normalize("\u{D55C}"), "\u{D55C}");
    assert_eq!(nfkc("\u{FDFA}").chars().count(), 18);
    assert_eq!(casefold("ẞ"), "ss");
    assert_eq!(casefold("ς"), "σ");
}

// --------------------------------------------------- frozen reference answers

#[test]
fn unicode_versions_match() {
    let info = reference(json!({"action": "info"}));
    assert_eq!(
        info["unidata_version"].as_str(),
        Some(UNICODE_VERSION),
        "tables are stale: regenerate with tools/gen_unicode_tables.py"
    );
}

/// Digest of a list of outputs: SHA-256 over (u32 LE length, UTF-8 bytes) per item.
/// Large sweeps are frozen as `{count, sha256}` instead of a million strings.
fn digest(outputs: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for output in outputs {
        hash.update((output.len() as u32).to_le_bytes());
        hash.update(output.as_bytes());
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn parity(inputs: &[String]) {
    let reply = reference(json!({"action": "normalize", "texts": inputs}));
    if reply.is_object() {
        let ours: Vec<String> = inputs.iter().map(|input| normalize(input)).collect();
        assert_eq!(reply["count"], inputs.len(), "frozen sweep size");
        assert_eq!(
            reply["sha256"].as_str(),
            Some(digest(&ours).as_str()),
            "normalize differs from the frozen reference answers (sweep of {})",
            inputs.len()
        );
        return;
    }
    let outputs = reply.as_array().expect("array");
    assert_eq!(outputs.len(), inputs.len());
    let mut bad = Vec::new();
    for (input, output) in inputs.iter().zip(outputs) {
        let want = output.as_str().unwrap();
        let got = normalize(input);
        if got != want {
            bad.push(format!(
                "{:X?} → rust {:X?} / reference {:X?}",
                input.chars().map(|c| c as u32).collect::<Vec<_>>(),
                got.chars().map(|c| c as u32).collect::<Vec<_>>(),
                want.chars().map(|c| c as u32).collect::<Vec<_>>()
            ));
            if bad.len() >= 8 {
                break;
            }
        }
    }
    assert!(
        bad.is_empty(),
        "normalize differs from the reference:\n{}",
        bad.join("\n")
    );
}

#[test]
fn every_code_point_matches_reference() {
    let all: Vec<String> = (0..=0x10FFFFu32)
        .filter_map(char::from_u32)
        .map(String::from)
        .collect();
    for chunk in all.chunks(150_000) {
        parity(chunk);
    }
}

#[test]
fn edge_case_list_matches_reference() {
    let edge: Vec<String> = [
        "",
        " ",
        "I",
        "İ",
        "ı",
        "i",
        "i\u{307}",
        "I\u{307}",
        "İ\u{307}",
        "ı\u{307}\u{307}",
        "  ＩＮＣＩ\t",
        "ＦＵＬＬ ＷＩＤＴＨ",
        "ﬃ",
        "①②③",
        "㎏",
        "ﷺ",
        "ǆ ǅ Ǆ",
        "ß ẞ ſ ς Σ",
        "K",
        "Å",
        "Ω",
        "e\u{301}",
        "E\u{301}",
        "\u{E9}",
        "a\u{323}\u{307}",
        "a\u{307}\u{323}",
        "q\u{307}\u{323}",
        "\u{1E0B}\u{323}",
        "\u{1100}\u{1161}\u{11A8}",
        "\u{AC00}\u{11A8}",
        "\u{AC01}\u{11A8}",
        "한글",
        "\u{200B}",
        "a\u{200B}b",
        "a\u{FEFF}b",
        "\u{1C}x\u{1F}",
        "x\u{85}y",
        "x\u{2028}y\u{2029}z",
        "\u{3000}x\u{3000}",
        "\u{1680}x",
        "\u{180E}x",
        "𝐀𝐁𝐂",
        "𝔄",
        "😀",
        "𐐀",
        "\u{1C90}",
        "\u{13A0}\u{AB70}",
        "\u{1F88}",
        "\u{0345}",
        "\u{0130}\u{0307}",
        "I\u{0307}\u{0323}",
        "A\u{030A}",
        "\u{212B}",
        "\u{2126}",
        "\u{FB03}",
        "ﾊﾟ",
        "ｱｲｳ",
        "㈱",
        "№",
        "ℌ",
        "ⅷ",
        "Ⅷ",
        "ǰ",
        "ΐ",
        "ΰ",
        "ŉ",
        "ẚ",
        "ᾈ",
        "ῼ",
        "\u{0F73}",
        "\u{0F75}",
        "\u{0F81}",
        "\u{2ADC}",
        "\u{1D15E}",
        "\u{1D1BB}",
        "tr\u{131}stanbul İZMİR ıspanak",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    parity(&edge);
}

const COMBINING: [u32; 24] = [
    0x0300, 0x0301, 0x0307, 0x0308, 0x0315, 0x031B, 0x0323, 0x0327, 0x0328, 0x0345, 0x05B0, 0x05C1,
    0x064B, 0x0654, 0x093C, 0x0F71, 0x0F72, 0x1DC0, 0x302A, 0x3099, 0x20D0, 0x1D165, 0x1D16D,
    0xFE20,
];

#[test]
fn random_sequences_match_reference() {
    let pool: Vec<char> = "abcAZ09 İıIiĞğŞşÖöÜüÇçßẞſςΣKÅΩǆǅǄﬃ①㎏ｱﾊﾟ㈱ⅷ\u{200B}\u{FEFF}\u{A0}\u{2003}\u{3000}\u{1C}\
\u{85}한글\u{1100}\u{1161}\u{11A8}\u{AC00}\u{D7A3}\u{1C90}\u{13A0}\u{AB70}𝐀😀𐐀豈\u{FDFA}\u{1F88}\u{0390}\u{0149}"
        .chars()
        .collect();
    let mut rng = Rng(0x5EED_0003);
    let mut inputs = Vec::new();
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..1 + rng.below(10) {
            match rng.below(10) {
                0..=5 => text.push(*rng.pick(&pool)),
                6 | 7 => text.push(char::from_u32(COMBINING[rng.below(COMBINING.len())]).unwrap()),
                8 => text.push(rng.pick(&pool).to_uppercase().next().unwrap()),
                _ => loop {
                    if let Some(c) = char::from_u32((rng.next_u64() % 0x11_0000) as u32) {
                        text.push(c);
                        break;
                    }
                },
            }
        }
        inputs.push(text);
    }
    // Long runs of stacked marks stress canonical reordering and blocking.
    for _ in 0..4_000 {
        let mut text = String::new();
        text.push(*rng.pick(&['a', 'e', 'o', 'q', 'İ', '\u{1100}', '\u{AC00}']));
        for _ in 0..2 + rng.below(8) {
            text.push(char::from_u32(COMBINING[rng.below(COMBINING.len())]).unwrap());
        }
        inputs.push(text);
    }
    parity(&inputs);
}

#[test]
fn normalize_is_total_on_arbitrary_json_strings() {
    let weird: Value = json!(["\u{0}", "\u{10FFFF}", "a\u{0}b", "\r\n", "\u{FFFE}"]);
    for item in weird.as_array().unwrap() {
        let _ = normalize(item.as_str().unwrap());
    }
}
