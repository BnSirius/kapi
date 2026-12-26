//! Shared review value types, length bounds, and canonical validity predicates.
//!
//! Store/API input validation normalizes whitespace/newlines first and then calls
//! these predicates; wire deserialization in `kapi-sync` calls the same predicates
//! directly without normalizing.

/// Maximum length of a canonical review item key (bytes/ASCII characters).
pub const REVIEW_ITEM_KEY_CHARS: usize = 128;
/// Maximum length of a review display title (Unicode scalar values).
pub const REVIEW_TITLE_CHARS: usize = 200;
/// Maximum length of review prose (Unicode scalar values).
pub const REVIEW_BODY_CHARS: usize = 8000;

/// Media category for a review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReviewKind {
    Show,
    Movie,
    Game,
    Book,
}

impl ReviewKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Movie => "movie",
            Self::Game => "game",
            Self::Book => "book",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "show" => Some(Self::Show),
            "movie" => Some(Self::Movie),
            "game" => Some(Self::Game),
            "book" => Some(Self::Book),
            _ => None,
        }
    }
}

/// Access visibility for a review. Always defaults to [`Self::Private`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReviewVisibility {
    #[default]
    Private,
    Public,
}

impl ReviewVisibility {
    pub fn name(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "private" => Some(Self::Private),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

/// Canonical validity predicate for a review `item_key`.
pub fn is_valid_item_key(key: &str) -> bool {
    (1..=REVIEW_ITEM_KEY_CHARS).contains(&key.len())
        && key != "."
        && key != ".."
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':'))
}

/// Canonical validity predicate for a normalized review `title`.
pub fn is_valid_title(title: &str) -> bool {
    let chars = title.chars().count();
    (1..=REVIEW_TITLE_CHARS).contains(&chars)
        && !title.chars().any(char::is_control)
        && title.split_whitespace().collect::<Vec<_>>().join(" ") == title
}

/// Canonical validity predicate for a normalized, trimmed review `body`.
pub fn is_valid_body(body: &str) -> bool {
    let chars = body.chars().count();
    chars <= REVIEW_BODY_CHARS
        && body.trim() == body
        && !body
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

/// Canonical validity predicate for an optional 1..=10 review rating.
pub fn is_valid_rating(rating: Option<u8>) -> bool {
    rating.is_none_or(|r| (1..=10).contains(&r))
}
