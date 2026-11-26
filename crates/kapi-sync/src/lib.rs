//! Sync packet contract (roadmap step 5.3, SENKRON-PROTOKOL §3, §4, §10).
//!
//! Pure library: no database, filesystem or network. The outbox (5.4), exporter (5.5)
//! and importer (5.6) are built on top of it.
//!
//! * [`canonical`]: `CJ(x)` (Python `json.dumps` byte for byte) and the strict parser
//! * [`model`]: header and record DTOs with their limits and allowlists
//! * [`packet`]: framing, sealing, Ed25519 signature, hash, open/verify
//! * [`path`]: the file name `<device-id>/<yyyy-mm>/<first>-<last>.packet`
//! * [`control`]: owner-signed control chain (step 5.8 core)
//! * [`pairing`]: device pairing messages and epoch-key capsules (step 5.8 part C)
//! * [`error`]: fixed, bounded error codes (never echo input)
pub mod canonical;
pub mod control;
pub mod error;
pub mod model;
pub mod packet;
pub mod pairing;
pub mod path;

#[cfg(test)]
mod golden;

pub use error::{Error, JsonError, Result};
