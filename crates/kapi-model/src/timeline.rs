//! Shared timeline query parameter parsing and interval validation.
use crate::{EventType, ModelError, Result, Utc};

/// Parse a comma-separated list of event types (e.g. `"listen,watch"`).
///
/// Rejects empty input and any empty or unknown segment.
pub fn parse_event_types_csv(raw: &str) -> Result<Vec<EventType>> {
    if raw.is_empty() {
        return Err(ModelError::new("Geçersiz olay türü"));
    }
    raw.split(',')
        .map(|part| EventType::parse(part).ok_or_else(|| ModelError::new("Geçersiz olay türü")))
        .collect()
}

/// Validate that when both interval bounds are present, `from` is strictly before `to`.
pub fn validate_time_interval(from: Option<Utc>, to: Option<Utc>) -> Result<()> {
    if let (Some(start), Some(end)) = (from, to) {
        if start >= end {
            return Err(ModelError::new("Başlangıç bitişten önce olmalı"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_event_types_csv_and_rejects_invalid_segments() {
        assert_eq!(
            parse_event_types_csv("listen,watch").unwrap(),
            vec![EventType::Listen, EventType::Watch]
        );
        assert!(parse_event_types_csv("").is_err());
        assert!(parse_event_types_csv("listen,").is_err());
        assert!(parse_event_types_csv("listen,unknown").is_err());
    }

    #[test]
    fn validates_time_interval_bounds() {
        let t0 = Utc::parse("2026-01-01T00:00:00Z").unwrap();
        let t1 = Utc::parse("2026-01-02T00:00:00Z").unwrap();
        assert!(validate_time_interval(None, None).is_ok());
        assert!(validate_time_interval(Some(t0), None).is_ok());
        assert!(validate_time_interval(None, Some(t1)).is_ok());
        assert!(validate_time_interval(Some(t0), Some(t1)).is_ok());
        assert!(validate_time_interval(Some(t0), Some(t0)).is_err());
        assert!(validate_time_interval(Some(t1), Some(t0)).is_err());
    }
}
