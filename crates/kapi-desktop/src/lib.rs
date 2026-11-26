//! Desktop integration (Python `kapi/tray/*` and `kapi/desktop/*`).
//!
//! Everything here is free of GUI/D-Bus libraries and is driven through small traits so the
//! state machine, the HTTP control client, the autostart writers and the keyring adapter are
//! unit tested with fakes. Nothing contacts a desktop service at import or construction time.
//!
//! The StatusNotifierItem surface is [`tray`]: a thin `ksni` adapter implementing
//! [`controller::Ui`] (see `audit/2026-11-18/r7/REPORT-A.md`, section R7-C).
// Failures are deliberately content-free (`Result<_, ()>` for command runners).
#![allow(clippy::result_unit_err)]
#![cfg_attr(test, allow(clippy::type_complexity))]
pub mod autostart;
pub mod cli;
pub mod client;
pub mod controller;
pub mod icons;
pub mod identity;
pub mod keyring;
pub mod lifecycle;
pub mod model;
pub mod runtime;
pub mod startup;
pub mod tray;

/// A fixed Turkish message safe for CLI output (Python `DesktopError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopError(pub &'static str);

impl std::fmt::Display for DesktopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for DesktopError {}
