//! Push-only music source: scrobbles that clients send to kapi's ListenBrainz-compatible
//! intake (`/apis/listenbrainz/1/*`, S.3). Nothing is polled and no request leaves the
//! process; this type only owns the *settings* of the intake (enabled flag, display name),
//! so that it is switched on through the ordinary source API and takes part in the single
//! music source rule (`runner::MUSIC_SOURCES`).
use crate::error::{PollResult, RunnerResult};
use crate::http::BoxFuture;
use crate::settings::{err, Fields, Settings};
use crate::source::{Source, SourceContext, SourceStatus, State};
use kapi_model::py_strip;
use kapi_store::ingest::Ingest;
use kapi_store::Database;
use serde_json::{Map, Value};

pub const NAME: &str = "scrobble";
/// Default user name reported by `validate-token` (a fixed label, never a real identity).
pub const DEFAULT_USERNAME: &str = "kapi";
/// The loop only republishes the status; it does no work.
const IDLE_SECONDS: i64 = 300;

#[derive(Default)]
pub struct Scrobble;

impl Scrobble {
    pub fn new() -> Self {
        Self
    }
}

fn is_cc(c: char) -> bool {
    c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c)
}

impl Source for Scrobble {
    fn name(&self) -> &'static str {
        NAME
    }
    fn failure_reason(&self) -> &'static str {
        "scrobble_error"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "username", "poll_seconds"])?;
        let enabled = f.boolean("enabled", false)?;
        let raw = f.string("username", DEFAULT_USERNAME, 64)?;
        let username = py_strip(&raw).to_owned();
        if username.is_empty()
            || username == "."
            || username == ".."
            || username.chars().any(|c| is_cc(c) || "/\\?#%".contains(c))
        {
            return Err(err("Geçersiz kullanıcı adı"));
        }
        // Accepted so a stored value round-trips; the idle period is not configurable.
        f.integer("poll_seconds", IDLE_SECONDS, 15, 3600)?;
        let mut settings = Settings::default();
        for (k, v) in [
            ("enabled", Value::from(enabled)),
            ("username", username.into()),
            ("poll_seconds", IDLE_SECONDS.into()),
        ] {
            settings.values.insert(k.into(), v);
        }
        Ok(settings)
    }

    fn public_settings(&self, _db: &Database, settings: &Settings) -> RunnerResult<Value> {
        Ok(serde_json::json!({
            "enabled": settings.enabled(),
            "username": settings.str("username"),
        }))
    }

    fn clear_now(&self, ingest: &Ingest) {
        let _ = ingest.clear_now_if_source("listening", NAME);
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
