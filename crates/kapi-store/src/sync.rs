//! Cohesive sync and VDS store facade.
//!
//! Groups the `sync_*`, `ownership`, and `vds_*` submodules under one namespace so callers can
//! depend on `kapi_store::sync::*` without importing flat module names.

pub use crate::ownership;
pub use crate::sync_apply as apply;
pub use crate::sync_control as control;
pub use crate::sync_history as history;
pub use crate::sync_hooks as hooks;
pub use crate::sync_leave as leave;
pub use crate::sync_ledger as ledger;
pub use crate::sync_migration as migration;
pub use crate::sync_outbox as outbox;
pub use crate::sync_pairing as pairing;
pub use crate::sync_state as state;

/// VDS read-mode, encrypted response cache, and local copy management.
pub mod vds {
    pub use crate::vds_cache as cache;
    pub use crate::vds_copy as copy;
    pub use crate::vds_read_mode as read_mode;
}
