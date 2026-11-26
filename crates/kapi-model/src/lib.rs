//! R2 domain models: the Python `kapi.core` contracts, byte-for-byte in JSON.
//!
//! Python (`src/kapi/core/models.py`, `productivity.py`, `text.py`) is the
//! specification. Models validate on construction (`Deserialize` runs the same
//! checks as Pydantic) and serialize like `model_dump(mode="json")`: every field
//! is present, absent optional values are `null`, datetimes are UTC with a `Z`
//! suffix. Validation messages are the Turkish contract strings where Python has
//! them; Pydantic's own English messages are not reproduced.
mod canonical;
mod event;
mod now;
mod productivity;
mod text;
mod time;
mod zone;

pub use canonical::{json_text, py_float_repr};
pub use event::{Event, EventKind, EventType, Source, UsageHour, UsageKind};
pub use now::{App, Game, Listening, NowPayload, NowSlot, NowState, Watching, WatchingType};
pub use productivity::{local_today, valid_day, valid_timezone, ProductivityDay, ProductivityTask};
pub use text::{casefold, is_py_space, nfkc, normalize, py_len, py_strip};
pub use time::{TimeError, Utc};
pub use zone::Zone;

use std::fmt;

/// Validation failure (Python `ValueError`). The message is a stable contract string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError(pub String);
impl ModelError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}
impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ModelError {}
impl From<TimeError> for ModelError {
    fn from(error: TimeError) -> Self {
        Self(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ModelError>;

/// Shared 16 KiB limit for event `meta` and snapshot payloads (Python `validate_json_object`).
pub const MAX_JSON_OBJECT_BYTES: usize = 16 * 1024;

/// `validate_json_object`: a JSON object whose compact encoding is at most 16 KiB.
pub fn validate_json_object(value: &serde_json::Value) -> Result<()> {
    const MESSAGE: &str = "meta yalnız JSON değerleri içermeli";
    if !value.is_object() {
        return Err(ModelError::new(MESSAGE));
    }
    let encoded = json_text(value).map_err(|_| ModelError::new(MESSAGE))?;
    if encoded.len() > MAX_JSON_OBJECT_BYTES {
        return Err(ModelError::new("meta en fazla 16 KiB olmalı"));
    }
    Ok(())
}
