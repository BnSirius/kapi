//! Push-only game source: game sessions and playing-now updates that external launchers,
//! plugins or `kapi game-wrap` send to `POST /v1/games/scrobble`. Nothing is polled and no
//! outbound request leaves the process; this type owns the intake's settings (`enabled`,
//! `now_ttl_seconds`), status publication, `now_state` cleanup and data purge. Unlike the
//! music intake (`scrobble`), `game_scrobble` does not take part in `MUSIC_SOURCES` and can
//! stay enabled alongside Steam or any other game source.
use crate::error::{PollResult, RunnerResult};
use crate::http::BoxFuture;
use crate::settings::{Fields, Settings};
use crate::source::{Source, SourceContext, SourceStatus, State};
use kapi_store::ingest::Ingest;
use kapi_store::Database;
use serde_json::{Map, Value};

pub const NAME: &str = "game_scrobble";
/// Default lifetime of a `playing_now` game slot (2 hours).
pub const DEFAULT_NOW_TTL_SECONDS: i64 = 7200;
/// Bounds of `now_ttl_seconds`: 1 minute to 12 hours.
pub const MIN_NOW_TTL_SECONDS: i64 = 60;
pub const MAX_NOW_TTL_SECONDS: i64 = 43_200;
/// The loop only republishes the status; it does no work.
const IDLE_SECONDS: i64 = 300;

#[derive(Default)]
pub struct GameScrobble;

impl GameScrobble {
    pub fn new() -> Self {
        Self
    }
}

impl Source for GameScrobble {
    fn name(&self) -> &'static str {
        NAME
    }
    fn failure_reason(&self) -> &'static str {
        "game_scrobble_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "now_ttl_seconds", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let now_ttl_seconds = f.integer(
            "now_ttl_seconds",
            DEFAULT_NOW_TTL_SECONDS,
            MIN_NOW_TTL_SECONDS,
            MAX_NOW_TTL_SECONDS,
        )?;
        // Accepted so a stored value round-trips; the idle period is not configurable.
        f.integer("poll_seconds", IDLE_SECONDS, 15, 3600)?;
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("now_ttl_seconds", Value::from(now_ttl_seconds)),
            ("poll_seconds", IDLE_SECONDS.into()),
        ] {
            settings.values.insert(k.into(), v);
        }
        Ok(settings)
    }

    fn public_settings(&self, _db: &Database, settings: &Settings) -> RunnerResult<Value> {
        Ok(serde_json::json!({
            "enabled": settings.enabled(),
            "now_ttl_seconds": settings.int("now_ttl_seconds"),
        }))
    }

    fn clear_now(&self, ingest: &Ingest) {
        let _ = ingest.clear_now_if_source("game", NAME);
    }

    fn purge(&self, _db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        let count = ingest.delete_source_data(NAME)?;
        self.clear_now(ingest);
        Ok(count)
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            if ctx.is_active() && ctx.settings.enabled() {
                ctx.publish(SourceStatus::new(NAME, true, State::Ok));
            }
            Ok(())
        })
    }
}
