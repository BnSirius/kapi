//! P.2: the one place that names every machine code of an API error body
//! `{"detail": <text>, "code": <CODE>}` (ListenBrainz-compatible intake routes excepted).
//!
//! * Generic codes follow the HTTP status ([`for_status`]).
//! * Specific codes are `pub const`s here; no handler spells a code as a string literal.
//! * Codes that the store/sync crates own (`PAIR_*`, `SYNC_*` outbox codes, the receiver's
//!   `Reject` codes) are listed in `spec/openapi/error-codes.json`; the passthrough subset the
//!   panel routes may forward is [`STORE_PASSTHROUGH`].
//!
//! `tests/errors.rs` keeps `spec/openapi/error-codes.json` and this file in step.

// ---- generic (by status) --------------------------------------------------------------------
pub const BAD_REQUEST: &str = "BAD_REQUEST";
pub const UNAUTHORIZED: &str = "UNAUTHORIZED";
pub const FORBIDDEN: &str = "FORBIDDEN";
pub const NOT_FOUND: &str = "NOT_FOUND";
pub const METHOD_NOT_ALLOWED: &str = "METHOD_NOT_ALLOWED";
pub const CONFLICT: &str = "CONFLICT";
pub const PAYLOAD_TOO_LARGE: &str = "PAYLOAD_TOO_LARGE";
pub const VALIDATION: &str = "VALIDATION";
pub const RATE_LIMITED: &str = "RATE_LIMITED";
pub const INTERNAL: &str = "INTERNAL";
pub const UPSTREAM: &str = "UPSTREAM";
pub const LOCKED: &str = "LOCKED";
pub const UPSTREAM_TIMEOUT: &str = "UPSTREAM_TIMEOUT";

/// The default code of a status without a more specific one.
pub fn for_status(status: u16) -> &'static str {
    match status {
        400 => BAD_REQUEST,
        401 => UNAUTHORIZED,
        403 => FORBIDDEN,
        404 => NOT_FOUND,
        405 => METHOD_NOT_ALLOWED,
        409 => CONFLICT,
        413 => PAYLOAD_TOO_LARGE,
        422 => VALIDATION,
        429 => RATE_LIMITED,
        502 => UPSTREAM,
        503 => LOCKED,
        504 => UPSTREAM_TIMEOUT,
        _ => INTERNAL,
    }
}

// ---- specific ---------------------------------------------------------------------------------
pub const SERVER_ROLE_LOCAL_SOURCE: &str = "SERVER_ROLE_LOCAL_SOURCE";
pub const SOURCE_SUSPENDED: &str = "SOURCE_SUSPENDED";
pub const TRAKT_AUTH_REQUIRED: &str = "TRAKT_AUTH_REQUIRED";
pub const TRAKT_AUTH_DENIED: &str = "TRAKT_AUTH_DENIED";
pub const TRAKT_TOKEN_EXPIRED: &str = "TRAKT_TOKEN_EXPIRED";
pub const TRAKT_RATE_LIMITED: &str = "TRAKT_RATE_LIMITED";
pub const TRAKT_UNAVAILABLE: &str = "TRAKT_UNAVAILABLE";
pub const TRAKT_INVALID_CLIENT: &str = "TRAKT_INVALID_CLIENT";
pub const TMDB_NOT_CONFIGURED: &str = "TMDB_NOT_CONFIGURED";
pub const DISCOVER_BUSY: &str = "DISCOVER_BUSY";
pub const DISCOVER_BUDGET: &str = "DISCOVER_BUDGET";
pub const DISCOVER_UPSTREAM: &str = "DISCOVER_UPSTREAM";
pub const SYNC_FAILED: &str = "SYNC_FAILED";
pub const SYNC_OFF: &str = "SYNC_OFF";
pub const SYNC_INPUT: &str = "SYNC_INPUT";
pub const SYNC_FOLDER: &str = "SYNC_FOLDER";
pub const SYNC_FOLDER_MISSING: &str = "SYNC_FOLDER_MISSING";
pub const SYNC_PUSH_URL: &str = "SYNC_PUSH_URL";
pub const SYNC_PUSH_SERVER: &str = "SYNC_PUSH_SERVER";
// 7.6 (K31 cache mode): the VDS did not answer and no local copy exists
pub const VDS_UNAVAILABLE: &str = "VDS_UNAVAILABLE";
// K37: deleting the downloaded copy is refused while the read mode is `full` / a sync folder is set
pub const COPY_ACTIVE: &str = "COPY_ACTIVE";
pub const COPY_FOLDER: &str = "COPY_FOLDER";
pub const COPY_SERVER: &str = "COPY_SERVER";
pub const CURSOR_EXPIRED: &str = "CURSOR_EXPIRED";
pub const RECOVERY_WRONG: &str = "RECOVERY_WRONG";
pub const PAIR_UNKNOWN: &str = "PAIR_UNKNOWN";
// K59: the VDS owner refused the automatic pairing (`join-step` answers `state: failed`)
pub const PAIR_REJECTED: &str = "PAIR_REJECTED";
pub const PAIR_NOT_OWNER: &str = "PAIR_NOT_OWNER";
pub const ACCOUNT_INPUT: &str = "ACCOUNT_INPUT";
pub const ACCOUNT_PASSWORD_SHORT: &str = "ACCOUNT_PASSWORD_SHORT";
pub const ACCOUNT_PASSWORD_WRONG: &str = "ACCOUNT_PASSWORD_WRONG";
pub const TIMEZONE_INVALID: &str = "TIMEZONE_INVALID";
pub const TIMEZONE_UNAVAILABLE: &str = "TIMEZONE_UNAVAILABLE";
// P.3 input rules (all `400`; `VALIDATION`/422 stays the query budget only).
pub const BAD_JSON: &str = "BAD_JSON";
pub const FIELD_TYPE: &str = "FIELD_TYPE";
pub const FIELD_MISSING: &str = "FIELD_MISSING";
pub const FIELD_UNKNOWN: &str = "FIELD_UNKNOWN";
pub const FIELD_INVALID: &str = "FIELD_INVALID";
pub const QUERY_INVALID: &str = "QUERY_INVALID";
pub const BAD_CONTENT_TYPE: &str = "BAD_CONTENT_TYPE";
pub const EXPORT_FORMAT: &str = "EXPORT_FORMAT";
pub const EXPORT_KIND: &str = "EXPORT_KIND";
pub const EXPORT_RANGE: &str = "EXPORT_RANGE";
pub const EXPORT_BUSY: &str = "EXPORT_BUSY";
// 6.9 first-run setup (`kapi serve --setup`)
pub const SETUP_REQUIRED: &str = "SETUP_REQUIRED";
pub const SETUP_CODE_WRONG: &str = "SETUP_CODE_WRONG";
pub const SETUP_CODE_VOID: &str = "SETUP_CODE_VOID";
pub const SETUP_INSECURE_TRANSPORT: &str = "SETUP_INSECURE_TRANSPORT";
pub const SETUP_FAILED: &str = "SETUP_FAILED";
// Unlock/login: the vault could not be opened for a reason other than the password
pub const VAULT_KEYFILE_OLD: &str = "VAULT_KEYFILE_OLD";
pub const VAULT_OPEN_FAILED: &str = "VAULT_OPEN_FAILED";
// 7.4a desktop first-run wizard (`kapi serve --setup-app`) and device-key enrollment
pub const SETUP_STAGE: &str = "SETUP_STAGE";
pub const SETUP_NEEDS_DEVICE_KEY_ACK: &str = "SETUP_NEEDS_DEVICE_KEY_ACK";
pub const SETUP_KEYRING_UNAVAILABLE: &str = "SETUP_KEYRING_UNAVAILABLE";
pub const SETUP_KEYRING_TIMEOUT: &str = "SETUP_KEYRING_TIMEOUT";
pub const DEVICE_KEYRING_UNAVAILABLE: &str = "DEVICE_KEYRING_UNAVAILABLE";
pub const DEVICE_KEYRING_TIMEOUT: &str = "DEVICE_KEYRING_TIMEOUT";
// 7.3 passwordless read-only desktop session: management needs the password
pub const PASSWORD_REQUIRED: &str = "PASSWORD_REQUIRED";
// K36 one-click VDS panel login: the grant secret was refused / is gone; this computer holds no
// grant; no keyring; the computer is not bound to a VDS; the VDS has no grant routes (old build)
pub const PANEL_GRANT_INVALID: &str = "PANEL_GRANT_INVALID";
pub const NO_PANEL_GRANT: &str = "NO_PANEL_GRANT";
pub const PANEL_GRANT_KEYRING_UNAVAILABLE: &str = "PANEL_GRANT_KEYRING_UNAVAILABLE";
pub const PANEL_GRANT_NO_VDS: &str = "PANEL_GRANT_NO_VDS";
pub const PANEL_GRANT_UNSUPPORTED: &str = "PANEL_GRANT_UNSUPPORTED";
// 7.5c "Şimdi denetle": the automatic update check is switched off
pub const UPDATE_DISABLED: &str = "UPDATE_DISABLED";

/// Every code spelled in this crate (for the registry test).
pub const OWN: &[&str] = &[
    BAD_REQUEST,
    UNAUTHORIZED,
    FORBIDDEN,
    NOT_FOUND,
    METHOD_NOT_ALLOWED,
    CONFLICT,
    PAYLOAD_TOO_LARGE,
    VALIDATION,
    RATE_LIMITED,
    INTERNAL,
    UPSTREAM,
    LOCKED,
    UPSTREAM_TIMEOUT,
    SERVER_ROLE_LOCAL_SOURCE,
    SOURCE_SUSPENDED,
    TRAKT_AUTH_REQUIRED,
    TRAKT_AUTH_DENIED,
    TRAKT_TOKEN_EXPIRED,
    TRAKT_RATE_LIMITED,
    TRAKT_UNAVAILABLE,
    TRAKT_INVALID_CLIENT,
    TMDB_NOT_CONFIGURED,
    DISCOVER_BUSY,
    DISCOVER_BUDGET,
    DISCOVER_UPSTREAM,
    SYNC_FAILED,
    SYNC_OFF,
    SYNC_INPUT,
    SYNC_FOLDER,
    SYNC_FOLDER_MISSING,
    SYNC_PUSH_URL,
    SYNC_PUSH_SERVER,
    VDS_UNAVAILABLE,
    PANEL_GRANT_INVALID,
    NO_PANEL_GRANT,
    PANEL_GRANT_KEYRING_UNAVAILABLE,
    PANEL_GRANT_NO_VDS,
    PANEL_GRANT_UNSUPPORTED,
    COPY_ACTIVE,
    COPY_FOLDER,
    COPY_SERVER,
    CURSOR_EXPIRED,
    RECOVERY_WRONG,
    PAIR_UNKNOWN,
    PAIR_REJECTED,
    PAIR_NOT_OWNER,
    ACCOUNT_INPUT,
    ACCOUNT_PASSWORD_SHORT,
    ACCOUNT_PASSWORD_WRONG,
    TIMEZONE_INVALID,
    TIMEZONE_UNAVAILABLE,
    BAD_JSON,
    FIELD_TYPE,
    FIELD_MISSING,
    FIELD_UNKNOWN,
    FIELD_INVALID,
    QUERY_INVALID,
    BAD_CONTENT_TYPE,
    EXPORT_FORMAT,
    EXPORT_KIND,
    EXPORT_RANGE,
    EXPORT_BUSY,
    UPDATE_DISABLED,
    SETUP_REQUIRED,
    SETUP_CODE_WRONG,
    SETUP_CODE_VOID,
    SETUP_INSECURE_TRANSPORT,
    SETUP_FAILED,
    VAULT_KEYFILE_OLD,
    VAULT_OPEN_FAILED,
    SETUP_STAGE,
    SETUP_NEEDS_DEVICE_KEY_ACK,
    SETUP_KEYRING_UNAVAILABLE,
    SETUP_KEYRING_TIMEOUT,
    DEVICE_KEYRING_UNAVAILABLE,
    DEVICE_KEYRING_TIMEOUT,
    PASSWORD_REQUIRED,
];

/// Store codes (`PAIR_*`, `WAIT_*`, `CONTROL_*`) that may reach the client verbatim; anything
/// else becomes [`SYNC_FAILED`].
pub const STORE_PASSTHROUGH: &[&str] = &[
    "PAIR_FORMAT",
    "PAIR_CHECKSUM",
    "PAIR_EXPIRED",
    "PAIR_MISMATCH",
    "PAIR_FINGERPRINT",
    PAIR_NOT_OWNER,
    "PAIR_LIVE_EXISTS",
    "PAIR_CONTROL_FORK",
    "PAIR_STATE",
    "PAIR_PHASE",
    PAIR_UNKNOWN,
    "PAIR_NO_JOIN",
    "PAIR_ALREADY_GROUPED",
    "PAIR_DEVICE_EXISTS",
    "PAIR_STALE",
    "PAIR_REPLAY",
    "PAIR_SIGNATURE",
    "PAIR_KEY",
    "PAIR_NO_KEY",
    "PAIR_KEY_CONFLICT",
    "PAIR_NOT_ACTIVE",
    "CONTROL_DEVICE_NOT_ACTIVE",
    "WAIT_CONTROL",
    "PAIR_LIMIT",
    // K48: the other side speaks the pre-hybrid (v1) invite/request/capsule format.
    "PAIR_UPGRADE_REQUIRED",
    // K6b (P.6): leaving the sync group; the first two are request mistakes (400), the rest
    // state conflicts (409), see `sync_routes::leave_fail`.
    "LEAVE_SOURCE_PLAN",
    "LEAVE_TARGET",
    "LEAVE_ACTIVE",
    "LEAVE_OWNER",
    "LEAVE_BASELINE",
    "LEAVE_HANDOFF_PENDING",
    "LEAVE_NOT_REQUESTED",
];

/// Maps a store error string to its static [`STORE_PASSTHROUGH`] code, or [`SYNC_FAILED`] when
/// it is not on the allowlist (raw internal store strings never reach clients).
pub fn passthrough(code: &str) -> &'static str {
    STORE_PASSTHROUGH
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or(SYNC_FAILED)
}

/// Keeps a fixed machine error code (`^[A-Z0-9_]{1,64}$`, e.g. `PUSH_403`) and drops free text.
pub fn fixed_code(code: &str) -> Option<&str> {
    (!code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    .then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_keeps_only_allowlisted_store_codes() {
        assert_eq!(passthrough("PAIR_FINGERPRINT"), "PAIR_FINGERPRINT");
        assert_eq!(passthrough("LEAVE_ACTIVE"), "LEAVE_ACTIVE");
        assert_eq!(passthrough("WAIT_CONTROL"), "WAIT_CONTROL");
        assert_eq!(passthrough("UNEXPECTED_INTERNAL"), SYNC_FAILED);
        assert_eq!(passthrough("sqlite error: path /secret"), SYNC_FAILED);
        assert_eq!(passthrough(""), SYNC_FAILED);
    }

    #[test]
    fn fixed_code_keeps_only_short_uppercase_machine_codes() {
        assert_eq!(fixed_code("PUSH_403"), Some("PUSH_403"));
        assert_eq!(fixed_code("SYNC_AUTH"), Some("SYNC_AUTH"));
        assert_eq!(fixed_code(&"A".repeat(64)), Some("A".repeat(64).as_str()));
        assert_eq!(fixed_code(&"A".repeat(65)), None);
        assert_eq!(fixed_code(""), None);
        assert_eq!(fixed_code("push failed at 10.0.0.1"), None);
        assert_eq!(fixed_code("PUSH-403"), None);
        assert_eq!(fixed_code("push_403"), None);
    }

    #[test]
    fn for_status_maps_known_statuses_and_falls_back_to_internal() {
        assert_eq!(for_status(400), BAD_REQUEST);
        assert_eq!(for_status(404), NOT_FOUND);
        assert_eq!(for_status(503), LOCKED);
        assert_eq!(for_status(504), UPSTREAM_TIMEOUT);
        assert_eq!(for_status(500), INTERNAL);
        assert_eq!(for_status(418), INTERNAL);
    }
}
