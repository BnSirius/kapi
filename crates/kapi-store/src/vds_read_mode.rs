//! 7.6 / K31: how a computer paired to a VDS (B) reads its data.
//!
//! * `cache` (default): the app asks the VDS and keeps the last answers encrypted
//!   ([`crate::vds_cache`]); offline it shows them marked stale.
//! * `full`: every record is downloaded to this computer and read locally.
//!
//! The choice is one encrypted vault setting ([`KEY`]); an absent or unknown value means
//! `cache`. Like the follow list and the time zone it is per device and never synchronized or
//! exported. Both agents of K31 (cache and full copy) read it through [`get`].
use crate::{Conn, Result};
use serde_json::{json, Value};

/// `settings.key` of the choice.
pub const KEY: &str = "vds.read_mode";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadMode {
    /// Ask the VDS, keep the last result encrypted, show it stale when offline.
    #[default]
    Cache,
    /// All data is downloaded to this computer.
    Full,
}

impl ReadMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Full => "full",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "cache" => Some(Self::Cache),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// The stored choice; `cache` when absent or malformed.
pub fn get(c: &Conn<'_>) -> Result<ReadMode> {
    Ok(c.setting_json(KEY)?
        .as_ref()
        .and_then(Value::as_str)
        .and_then(ReadMode::parse)
        .unwrap_or_default())
}

/// Stores the choice. Leaving `cache` (or switching into `cache` from `full`) drops the
/// cached answers so stale answers are never shown next to or instead of the current source.
pub fn set(c: &Conn<'_>, mode: ReadMode) -> Result<()> {
    let previous = get(c)?;
    c.put_setting_json(KEY, &json!(mode.name()))?;
    if mode != ReadMode::Cache || previous != mode {
        crate::vds_cache::clear(c)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_unknown_text_is_refused() {
        for mode in [ReadMode::Cache, ReadMode::Full] {
            assert_eq!(ReadMode::parse(mode.name()), Some(mode));
        }
        assert_eq!(ReadMode::parse("Cache"), None);
        assert_eq!(ReadMode::parse(""), None);
        assert_eq!(ReadMode::default(), ReadMode::Cache);
    }
}
