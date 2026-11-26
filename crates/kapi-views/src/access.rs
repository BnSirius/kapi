//! Which view a read gets, and when a public read must answer 404.
//!
//! There is no fallback to `owner`: a missing, disabled, mismatching or
//! unreadable view means *nothing is served*.

use crate::view::{View, PUBLIC_ID};

/// Public (token-less) read paths. Every path under `/public/` fails as 404.
pub const PUBLIC_ENDPOINTS: [&str; 3] = ["/public/now", "/public/timeline", "/public/usage"];

pub fn is_public_path(path: &str) -> bool {
    path.starts_with("/public/")
}

/// Result of looking a view row up in the (encrypted) store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    Found(View),
    Missing,
    /// Storage failed or the row could not be parsed (`View::from_value` error).
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessError {
    /// Unknown / disabled / mismatching view for a token read → HTTP 403.
    Forbidden,
    /// Storage failure on a token read → HTTP 500 (still no data).
    Unavailable,
}

/// `ViewStore.resolve` + `state.view_for`: the view bound to a token/session.
pub fn resolve_view(identity: &str, lookup: Lookup) -> Result<View, AccessError> {
    match lookup {
        Lookup::Found(view) if view.id == identity && view.enabled => Ok(view),
        Lookup::Found(_) | Lookup::Missing => Err(AccessError::Forbidden),
        Lookup::Failed => Err(AccessError::Unavailable),
    }
}

/// Public read gate: token-less, cannot name another view. A locked vault, a
/// missing/disabled/closed public view, a storage failure or a wrong-id row
/// are all the same 404 — nothing distinguishes "closed" from "unreadable".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotFound;

pub fn public_view(locked: bool, lookup: Lookup) -> Result<View, NotFound> {
    if locked {
        return Err(NotFound);
    }
    match lookup {
        Lookup::Found(view) if view.id == PUBLIC_ID && view.enabled => Ok(view),
        _ => Err(NotFound),
    }
}
