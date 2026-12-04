//! kapi-api — R4: the HTTP/SSE server of the kapi core (axum-free hand-rolled router over
//! hyper). `docs/API-SOZLESMESI.md` is the specification.
//!
//! Security-critical pieces: authentication kinds and scopes (`state.rs`), the request
//! boundary and body limits (`app.rs`), Host/CSRF/sessions (`sessions.rs`), SSE with the
//! policy send barrier (`stream.rs`) and the process-local event bus (`bus.rs`).
pub mod app;
pub mod bridge;
pub mod bus;
pub mod codes;
pub mod cors;
pub mod discover_routes;
pub mod export_routes;
pub mod grant_scope;
pub mod handlers;
pub mod handlers2;
pub mod http;
pub mod identity;
pub mod image_routes;
pub mod media_auto;
pub mod panel;
pub mod panel_grant;
pub mod runner;
pub mod scrobble;
pub mod serve;
pub mod sessions;
pub mod setup;
pub mod setup_socket;
pub mod state;
pub mod stats_routes;
pub mod stream;
pub mod summary;
pub mod sync_push;
pub mod sync_routes;
pub mod unlock_socket;
pub mod update_routes;
pub mod util;
pub mod vds_read;
pub mod webapp;
pub mod wizard;
pub mod wrapped_routes;

pub use app::{Abort, App};
pub use state::{AppState, Config, OpenFail};
