//! Spotify Extended Streaming History JSON (`Streaming_History_Audio_*.json`) importer.
use crate::import::{
    clamp_text, parse_date_utc, sha256_prefix, utf8_text, ImportError, ParseOutput, MAX_TEXT_CHARS,
};
use kapi_model::Event;
use serde_json::{json, Map, Value};

/// Streams shorter than 30 seconds are skipped by default (matches Spotify scrobble semantics).
pub const MIN_PLAYED_MS: i64 = 30_000;
/// Upper sanity bound on a single stream duration (7 days in ms) to avoid overflow.
const MAX_PLAYED_MS: i64 = 7 * 86_400 * 1_000;

pub fn parse_with_limit(
    bytes: &[u8],
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    let text = utf8_text(bytes)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root: Value = serde_json::from_str(trimmed)
        .map_err(|_| ImportError::InvalidFormat("geçersiz Spotify JSON dosyası"))?;
    let Some(items) = root.as_array() else {
        return Err(ImportError::InvalidFormat(
            "Spotify geçmişi bir JSON dizisi olmalı",
        ));
    };
    if items.len() > max_records {
        return Err(ImportError::TooManyRecords { max_records });
    }

    let mut out = ParseOutput::default();
    for item in items {
        let Some(obj) = item.as_object() else {
            out.skipped += 1;
            continue;
        };
        let Some(event) = parse_entry(obj, device_id) else {
            out.skipped += 1;
            continue;
        };
        out.events.push(event);
    }
    Ok(out)
}

fn parse_entry(obj: &Map<String, Value>, device_id: &str) -> Option<Event> {
    let ts_raw = obj.get("ts")?.as_str()?;
    let started_at = parse_date_utc(ts_raw)?;

    let ms_played = obj.get("ms_played")?.as_i64()?;
    if !(MIN_PLAYED_MS..=MAX_PLAYED_MS).contains(&ms_played) {
        return None;
    }

    let track = clamp_text(
        obj.get("master_metadata_track_name")?.as_str()?,
        MAX_TEXT_CHARS,
    )?;
    let artist = clamp_text(
        obj.get("master_metadata_album_artist_name")?.as_str()?,
        MAX_TEXT_CHARS,
    )?;
    let album = obj
        .get("master_metadata_album_album_name")
        .and_then(Value::as_str)
        .and_then(|s| clamp_text(s, MAX_TEXT_CHARS));
    let uri = obj
        .get("spotify_track_uri")
        .and_then(Value::as_str)
        .and_then(|s| clamp_text(s, 256));

    let duration_s = ms_played / 1_000;
    let ts_canonical = started_at.json();
    let ms_str = ms_played.to_string();
    let hash = sha256_prefix(&[
        &artist,
        &track,
        album.as_deref().unwrap_or(""),
        uri.as_deref().unwrap_or(""),
        &ms_str,
    ]);
    let dedup_key = format!("import_spotify:{ts_canonical}:{hash}");

    let mut meta = Map::new();
    meta.insert("artist".into(), Value::String(artist.clone()));
    meta.insert("album".into(), album.map_or(Value::Null, Value::String));
    if let Some(uri) = uri {
        meta.insert("spotify_track_uri".into(), Value::String(uri));
    }

    Event::from_value(&json!({
        "kind": "span",
        "type": "listen",
        "source": "import_spotify",
        "device_id": device_id,
        "dedup_key": dedup_key,
        "title": track,
        "subtitle": artist,
        "started_at": ts_canonical,
        "duration_s": duration_s,
        "meta": Value::Object(meta),
    }))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::{EventKind, EventType, Source};

    const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn parses_valid_entries_and_skips_short_or_incomplete_rows() {
        let fixture = "\u{feff}[\
            {\
                \"ts\": \"2024-06-15T14:32:10Z\",\
                \"ms_played\": 215400,\
                \"master_metadata_track_name\": \"Synthetic Echoes\",\
                \"master_metadata_album_artist_name\": \"Test Ensemble\",\
                \"master_metadata_album_album_name\": \"Fixture Tape\",\
                \"spotify_track_uri\": \"spotify:track:0000000000000000000001\"\
            },\
            {\
                \"ts\": \"2024-06-15T14:40:00Z\",\
                \"ms_played\": 15000,\
                \"master_metadata_track_name\": \"Too Short\",\
                \"master_metadata_album_artist_name\": \"Test Ensemble\"\
            },\
            {\
                \"ts\": \"2024-06-15T14:45:00Z\",\
                \"ms_played\": 180000,\
                \"master_metadata_track_name\": null,\
                \"master_metadata_album_artist_name\": \"Podcast Host\"\
            },\
            {\
                \"ts\": \"not-a-timestamp\",\
                \"ms_played\": 180000,\
                \"master_metadata_track_name\": \"Bad Time\",\
                \"master_metadata_album_artist_name\": \"Test Ensemble\"\
            },\
            \"not-an-object\"\
        ]";

        let out = parse_with_limit(fixture.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(out.events.len(), 1);
        assert_eq!(out.skipped, 4);

        let ev = &out.events[0];
        assert_eq!(ev.kind, EventKind::Span);
        assert_eq!(ev.event_type, EventType::Listen);
        assert_eq!(ev.source, Source::ImportSpotify);
        assert_eq!(ev.title, "Synthetic Echoes");
        assert_eq!(ev.subtitle.as_deref(), Some("Test Ensemble"));
        assert_eq!(ev.duration_s, Some(215));
        assert!(ev
            .dedup_key
            .starts_with("import_spotify:2024-06-15T14:32:10Z:"));
        assert_eq!(ev.meta["artist"], "Test Ensemble");
        assert_eq!(ev.meta["album"], "Fixture Tape");
        assert_eq!(
            ev.meta["spotify_track_uri"],
            "spotify:track:0000000000000000000001"
        );
    }

    #[test]
    fn enforces_record_limit_and_rejects_non_array() {
        let non_array = br#"{"ts": "2024-01-01T00:00:00Z"}"#;
        assert!(matches!(
            parse_with_limit(non_array, DEVICE, 10),
            Err(ImportError::InvalidFormat(_))
        ));

        let too_many = br#"[{}, {}, {}]"#;
        assert!(matches!(
            parse_with_limit(too_many, DEVICE, 2),
            Err(ImportError::TooManyRecords { max_records: 2 })
        ));
    }
}
