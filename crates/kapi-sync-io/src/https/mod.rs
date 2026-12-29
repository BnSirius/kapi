//! HTTPS push (roadmap step 6.4, SENKRON-PROTOKOL §8): the receiver and the sender driver.
//!
//! The wire carries nothing new. A push is **one existing sync packet** (or one owner-signed
//! control document); the signature of the packet from a known, active device is the only
//! authentication, and the same [`Importer`](crate::importer::Importer) as the folder transport verifies, decrypts and
//! applies it. This module only adds the framing around that:
//!
//! * [`receive_packet`] / [`receive_control`]: admission (size, rate), identity (fixed
//!   `401`/`403`), the importer, and an ACK that is the receiver's **signed [`ReceiptDoc`](crate::receipt::ReceiptDoc)**
//!   (the folder transport's receipt), produced only after the importer committed (SQLCipher
//!   `synchronous = FULL`), so a lost response is answered by a `duplicate` ACK on retry.
//! * [`PushGate`]: in-memory limits (per device and server wide); nothing is persisted.
//! * [`PushTransport`] + [`deliver_packets`] / [`push_controls`]: the sender. A packet counts
//!   as delivered only when the answer is `200` with a receipt signed by the pinned server
//!   key that covers it; only then are the outbox records released (same
//!   `store_receipt` + `release` as the folder path).
//!
//! Every failure is a fixed code; no content, key, path or URL is ever put into an error.
mod gate;
mod receiver;
mod sender;
#[cfg(test)]
mod tests;

pub use gate::{DevicePermit, GlobalPermit, PushGate, PushLimits};
pub(crate) use receiver::reject_of;
pub use receiver::{
    receive_control, receive_control_from, receive_packet, receive_packet_from, Ack, ControlAck,
    Reject,
};
pub(crate) use sender::{classify, status_code};
pub use sender::{
    deliver_packets, push_controls, retry_delay, DeliverReport, Halt, PushFail, PushKind,
    PushMethod, PushReply, PushRequest, PushTransport,
};

pub const PACKET_PATH: &str = "/v1/sync/packets";
pub const CONTROL_PATH: &str = "/v1/sync/control";
pub const PACKET_CONTENT_TYPE: &str = "application/vnd.kapi.sync-packet";
pub const CONTROL_CONTENT_TYPE: &str = "application/vnd.kapi.sync-control";
/// A receipt, an ACK body and every error body are far smaller than this.
pub const MAX_REPLY_BYTES: usize = 16 * 1024;

/// The single code of every pre-authentication refusal (see [`Reject::auth`]).
pub const AUTH_CODE: &str = "SYNC_AUTH";

/// Client label of in-process callers (tests, tools) that have no network peer.
pub const IN_PROCESS_CLIENT: &str = "in-process";
