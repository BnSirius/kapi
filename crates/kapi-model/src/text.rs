//! Python `str` helpers and `kapi.core.text.normalize`.
//!
//! Gözcü kararı (R3 §10-2): there is exactly one normalisation, the
//! Python-derived tables in `kapi-views`. Never-store and view rules must agree.
pub use kapi_views::text::{casefold, is_py_space, nfkc, normalize, py_strip};

/// Number of Unicode code points (`len(str)`).
pub fn py_len(text: &str) -> usize {
    text.chars().count()
}

/// `" ".join(text.split())`.
pub(crate) fn collapse_spaces(text: &str) -> String {
    kapi_views::text::collapse_whitespace(text)
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn turkish_i_variants_collapse() {
        for text in ["I", "İ", "ı", "i", "i\u{307}", "  ＩＮＣＩ\t"] {
            assert!(normalize(text).starts_with('i'), "{text:?}");
        }
        assert_eq!(normalize("  ＩＮＣＩ\t"), "inci");
        assert_eq!(normalize("Straße"), "strasse");
        assert_eq!(normalize("É"), "é");
        assert_eq!(normalize("a\u{1c}b"), "a b");
    }
}
