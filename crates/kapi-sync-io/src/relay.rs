//! K37 packet relay (`docs/ILK-ACILIS.md` §12.6): a VDS keeps the exact sealed bytes of every
//! member packet it applied, so a computer in full-copy mode can download the other
//! computers' packets from it (see [`crate::copy`]).
//!
//! Persistence and `Origin::Remote` invariants live in [`kapi_store::sync_ledger`].
use kapi_store::Conn;

pub use kapi_store::sync_ledger::RelayStats;

/// Counts the relay.
pub fn stats(c: &Conn<'_>) -> kapi_store::Result<RelayStats> {
    kapi_store::sync_ledger::relay_stats(c)
}
