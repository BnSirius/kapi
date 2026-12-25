//! Strict DTOs for the packet header and every record type of SENKRON-PROTOKOL §3–§4.
//!
//! Rules shared by all of them:
//! * a DTO is built only from an already strictly parsed `serde_json::Value`
//!   (see [`crate::canonical::parse_strict`]); numbers are never coerced, a bool is
//!   never an integer, a float is never an integer;
//! * header: unknown field, unknown protocol version → [`Error::UpgradeRequired`];
//!   record: unknown `type` or `version` → [`Error::UpgradeRequired`], checked before
//!   any other field so a future shape cannot be misreported as malformed;
//! * everything else that is wrong is [`Error::Schema`] / [`Error::Limit`]. Errors
//!   carry no data, so a rejected value (for example a token smuggled into a
//!   handoff) can never reach a log line.
//!
//! [`Error::UpgradeRequired`]: crate::error::Error::UpgradeRequired
//! [`Error::Schema`]: crate::error::Error::Schema
//! [`Error::Limit`]: crate::error::Error::Limit
pub(crate) mod field;
mod handoff;
mod header;
mod misc;
mod record;
mod snapshot;
mod source_snapshot;
mod usage_event;

pub use handoff::{
    assemble_cursor, validate_cursor, CursorRef, HandoffChunk, SourceHandoff, TRANSFERABLE_SOURCES,
};
pub use header::{Header, COMPRESSION_NONE, PROTOCOL_MAJOR, PROTOCOL_MINOR};
pub use misc::{
    cutoff_to_value, parse_cutoff, Authorization, DeviceLeave, DeviceRename, FollowSet, Purge,
    PurgeScope, Redacted, ReviewSet, Target, Tombstone, VectorEntry, FOLLOW_TITLE_CHARS,
    REVIEW_BODY_CHARS, REVIEW_ITEM_KEY_CHARS, REVIEW_TITLE_CHARS,
};
pub use record::{
    record_type_meta, Body, Record, RecordTypeMeta, SourceScope, RECORD_TYPES, RECORD_TYPE_META,
};
pub use snapshot::{
    verify_snapshot, AbortReason, SnapshotAbort, SnapshotBegin, SnapshotChunk, SnapshotCommit,
    SnapshotItem, SnapshotItemKind,
};
pub use source_snapshot::{
    SourceSnapshotDelete, SourceSnapshotFinish, SourceSnapshotPut, SNAPSHOT_KINDS,
};
pub use usage_event::{EventPut, UsageReplace, UsageRow, EVENT_SOURCES};

/// Wire framing limits (§3.1).
pub const MAX_PACKET_BYTES: usize = 4 << 20;
pub const MAX_PLAINTEXT_BYTES: usize = 3 << 20;
pub const MAX_RECORDS: usize = 1024;
pub const MAX_LINE_BYTES: usize = 64 << 10;
pub const MAX_HEADER_BYTES: usize = 4096;
/// Generic event meta / single snapshot payload (§3.1).
pub const MAX_META_BYTES: usize = 16 << 10;
/// §4.2
pub const USAGE_MAX_ROWS: usize = 128;
pub const USAGE_MAX_ROWS_BYTES: usize = 48 << 10;
pub const USAGE_MAX_SECONDS: u64 = 3600;
/// §4.3
pub const SNAPSHOT_CHUNK_ITEMS: usize = 64;
pub const SNAPSHOT_CHUNK_BYTES: usize = 48 << 10;
pub const SNAPSHOT_MAX_TASKS: u64 = 5000;
pub const SNAPSHOT_MAX_DAYS: u64 = 20_000;
pub const SNAPSHOT_MAX_PARTS: u64 = 2048;
pub const SNAPSHOT_MAX_BYTES: u64 = 32 << 20;
/// §4.4
pub const SOURCE_SNAPSHOT_KEY_CHARS: usize = 256;
pub const SOURCE_SNAPSHOT_GENERATION_CHARS: usize = 128;
/// §4.6
pub const HANDOFF_PART_BYTES: usize = 32 << 10;
pub const HANDOFF_MAX_PARTS: u64 = 62;
pub const HANDOFF_MAX_BYTES: u64 = 2_000_000;
