//! kapi-api — R4: the HTTP/SSE server of the kapi core (axum-free hand-rolled router over
//! hyper). `docs/API-SOZLESMESI.md` is the specification.
//!
//! Security-critical pieces: authentication kinds and scopes (`state.rs`), the request
//! boundary and body limits (`app.rs`), Host/CSRF/sessions (`sessions.rs`), SSE with the
//! policy send barrier (`stream.rs`) and the process-local event bus (`bus.rs`).
pub mod account_routes;
pub mod app;
pub mod asset_catalog;
pub mod auth_routes;
pub mod bridge;
pub mod bus;
pub mod catalog_routes;
pub mod changes_routes;
pub mod codes;
pub mod cors;
pub mod device_key;
pub mod discover_routes;
pub(crate) mod disk_space;
pub mod export_routes;
pub mod first_run;
pub mod game_scrobble;
pub mod grant_scope;
pub mod handlers;
pub mod http;
pub mod identity;
pub mod image_routes;
pub mod ingest_routes;
pub mod media_auto;
pub mod media_detail;
pub mod media_routes;
pub mod onboarding;
pub(crate) mod owner_gate;
pub mod owner_socket;
pub mod pair_auto;
pub mod pair_relay;
pub mod panel;
pub mod panel_grant;
pub mod review_routes;
pub mod role;
pub mod runner;
pub mod scrobble;
pub(crate) mod scrobble_common;
pub mod serve;
pub mod sessions;
pub mod settings_routes;
pub mod setup;
pub mod setup_socket;
pub mod sources_routes;
pub mod state;
pub mod stats_routes;
pub mod stream;
pub mod summary;
pub mod summary_routes;
pub(crate) mod sync_helpers;
pub mod sync_push;
pub mod sync_routes;
pub(crate) mod sync_runtime;
pub mod system_routes;
pub mod unlock_socket;
pub mod update_routes;
pub mod util;
pub mod vault_access;
pub mod vault_session;
pub mod vds_read;
pub mod webapp;
pub mod webhook_worker;
pub mod wizard;
pub mod wrapped_routes;

/// Minimum vault password length in characters (single source of truth across API and CLI).
pub use kapi_store::MIN_PASSWORD;

pub use app::{Abort, App};
pub use state::{AppState, Config, OpenFail};
