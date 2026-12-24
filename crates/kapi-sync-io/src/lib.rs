//! Sync packet production (roadmap step 5.5, SENKRON-PROTOKOL §3.1, §3.2, §5, §10.4/3).
//!
//! * [`exporter`]: seals the next outbox batch into one exact, persisted packet.
//! * [`publisher`]: atomic, durable, single-writer file publication of stored packets.
//! * [`probe`]: deterministic failure points for the crash matrix.
//!
//! * [`importer`]: the common importer state machine (5.6) over [`StoredTrust`].
//!
//! No keyring, no network, no folder scanning (5.7): keys and trusted control state are
//! passed in.
pub mod clock;
pub mod copy;
pub mod error;
pub mod exporter;
pub mod folder;
pub mod https;
pub mod importer;
pub mod panel_auth;
mod pinned_dir;
pub mod probe;
pub mod publisher;
pub mod pull;
pub mod receipt;
pub mod worker;

pub use clock::{Clock, SystemClock};
pub use copy::{copy_round, CopyLimits, CopyReport, CopyStatus};
pub use error::{Error, Result};
pub use exporter::{ExportConfig, Exporter, Keys, PacketInfo, Produced, RemoteHead};
pub use folder::{ControlFile, DeviceKeys, FolderConfig, FolderSync, ScanReport};
pub use https::{
    deliver_packets, push_controls, receive_control, receive_control_from, receive_packet,
    receive_packet_from, retry_delay, Ack, ControlAck, DeliverReport, Halt, PushFail, PushGate,
    PushKind, PushLimits, PushMethod, PushReply, PushRequest, PushTransport, Reject,
};
pub use importer::{
    ImportLimits, ImportPoint, ImportProbe, Importer, Outcome, Receipt, Wait, HANDOFF_WAIT_SECS,
};
pub use kapi_store::stored_trust;
pub use panel_auth::{authenticate_panel, sign_panel_request, PanelCaller, PANEL_AUTH_HEADER};
pub use probe::{Fault, NoProbe, Point, Probe};
pub use publisher::{PublishOutcome, Publisher};
pub use pull::{
    authenticate_read, precheck_pull, pull_round, read_request_path, receive_capsule,
    receive_capsule_from, serve_pull, serve_pull_from, sign_read_request, sign_request, PullBody,
    PullReport, ReadPermit,
};
pub use receipt::ReceiptDoc;
pub use stored_trust::{
    Check, DeviceRole, DeviceStatus, DeviceTrust, GenerationOwner, SourceTrust, StoredTrust,
};
pub use worker::{SyncWorker, TickReport, WorkerConfig};

/// Compatibility exports for callers of the original trust module.
pub mod trust {
    pub use crate::{Check, DeviceRole, DeviceStatus, DeviceTrust, GenerationOwner, SourceTrust};
    pub use kapi_sync::control::MAX_CONTROL_BYTES;
}
