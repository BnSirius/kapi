//! R5a/R5b: source runner and every collector (Python `src/kapi/sources`): ActivityWatch,
//! Last.fm, ListenBrainz, Super Productivity (R5a), Trakt, Steam and Hardcover (R5b).
//!
//! Sources never write to the store directly: collected data goes through
//! [`kapi_store::ingest::Ingest`]. Every outbound request goes through a
//! [`http::Transport`]; tests inject scripted ones, production uses
//! [`http::ReqwestTransport`].
pub mod activitywatch;
pub mod backfill;
pub mod common;
pub mod desktop_names;
pub mod discover;
pub mod error;
pub mod hardcover;
pub mod http;
pub mod image_proxy;
pub mod json;
pub mod lastfm;
pub mod listenbrainz;
pub mod media;
pub mod runner;
pub mod scrobble;
pub mod selfhosted;
pub mod settings;
pub mod source;
pub mod steam;
pub mod superproductivity;
pub mod sync_push;
pub mod trakt;

pub use desktop_names::DesktopNames;
pub use error::{PollError, PollResult, RunnerError, RunnerResult, SourceError};
pub use http::{ReqwestTransport, Transport};
pub use runner::{default_sources, SourceRunner};
pub use settings::Settings;
pub use source::{
    ConfigureEffects, ConnectionContext, Source, SourceContext, SourceStatus, State, WatcherStatus,
};

/// `kapi/<version>` User-Agent product token (Python `kapi.__version__`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
