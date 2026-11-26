//! kapi-views — R3: output views, hide rules and privacy filtering.
//!
//! Pure logic, no database and no HTTP. Port of the Python reference
//! (`src/kapi/views/filtering.py`, `store/views.py`, the matching half of
//! `ingest.py`, `core/text.py`). Records are `serde_json::Value` projections;
//! `kapi-model` types are bound in at R4.
//!
//! Safe by default: unknown record types, unknown rule fields, odd shapes and
//! unreadable views are *hidden*, never shown.

#![forbid(unsafe_code)]

pub mod access;
pub mod fields;
pub mod filter;
pub mod never_store;
pub mod public;
pub mod text;
pub mod timeline;
mod unicode_tables;
pub mod view;

pub use access::{
    is_public_path, public_view, resolve_view, AccessError, Lookup, NotFound, PUBLIC_ENDPOINTS,
};
pub use fields::{field_paths, fields_for, hidden, Fields, HideField, Rule, Shape};
pub use filter::EVENT_PAYLOAD_KEYS;
pub use never_store::{StoreFields, StoreRules};
pub use text::{normalize, UNICODE_VERSION};
pub use timeline::{types_scope, visible_page, ScanError, TypeScope, VisiblePage};
pub use view::{EventType, NowSlot, UsageKind, View, ViewError, ViewSpec, OWNER_ID, PUBLIC_ID};
