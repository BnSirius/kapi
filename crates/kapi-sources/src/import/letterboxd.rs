//! Letterboxd CSV importer (`diary.csv`, `watched.csv`, `ratings.csv`).
use crate::import::csv::{CsvReader, HeaderMap};
use crate::import::{
    clamp_text, date_ymd, parse_date_utc, parse_rating, sha256_prefix, utf8_text, ImportError,
    ParseOutput, MAX_TEXT_CHARS,
};
use kapi_model::Event;
use serde_json::{json, Map, Value};

pub fn parse_with_limit(
    bytes: &[u8],
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    let text = utf8_text(bytes)?;
    let mut reader = CsvReader::new(text);
    let Some(header_res) = reader.next_row() else {
        return Ok(ParseOutput::default());
    };
    let header_row =
        header_res.map_err(|_| ImportError::InvalidFormat("geçersiz Letterboxd CSV başlığı"))?;
    let headers = HeaderMap::from_row(&header_row);
    if !headers.has_any(&["name"]) || !headers.has_any(&["date", "watched date"]) {
        return Err(ImportError::InvalidFormat(
            "Letterboxd CSV dosyasında Name veya Date sütunu eksik",
        ));
    }

    let is_diary = headers.has_any(&["watched date", "rewatch"]);
    let is_ratings_only = !is_diary && headers.has_any(&["rating"]);

    let mut out = ParseOutput::default();
    let mut records = 0usize;
    while let Some(row_res) = reader.next_row() {
        records += 1;
        if records > max_records {
            return Err(ImportError::TooManyRecords { max_records });
        }
        let Ok(row) = row_res else {
            out.skipped += 1;
            continue;
        };

        let Some(name) = headers
            .get(&row, &["name"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS))
        else {
            out.skipped += 1;
            continue;
        };
        let year = headers
            .get(&row, &["year"])
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|y| (1870..=2100).contains(y));
        let year_str = year.map(|y| y.to_string());
        let uri = headers
            .get(&row, &["letterboxd uri"])
            .and_then(|s| clamp_text(s, 256));
        let date = headers.get(&row, &["date"]).and_then(parse_date_utc);
        let watched_date = headers
            .get(&row, &["watched date"])
            .and_then(parse_date_utc);
        let rating = headers
            .get(&row, &["rating"])
            .and_then(|s| parse_rating(s, 5.0));
        let rewatch = headers
            .get(&row, &["rewatch"])
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "1"));

        let identity = sha256_prefix(&[
            uri.as_deref().unwrap_or(""),
            &name,
            year_str.as_deref().unwrap_or(""),
        ]);

        if is_ratings_only {
            let (Some(at), Some(score)) = (date, rating) else {
                out.skipped += 1;
                continue;
            };
            let mut meta = base_meta(year, uri.as_deref());
            meta.insert("rating".into(), json!(score));
            meta.insert("scale".into(), json!(5));
            let dedup_key = format!("import_letterboxd:rating:{identity}:{}", date_ymd(at));
            match Event::from_value(&json!({
                "kind": "instant",
                "type": "rating",
                "source": "import_letterboxd",
                "device_id": device_id,
                "dedup_key": dedup_key,
                "title": name,
                "subtitle": year_str,
                "started_at": at.json(),
                "meta": Value::Object(meta),
            })) {
                Ok(event) => out.events.push(event),
                Err(_) => out.skipped += 1,
            }
            continue;
        }

        let Some(watch_at) = watched_date.or(date) else {
            out.skipped += 1;
            continue;
        };

        let mut emitted = false;
        let mut watch_meta = base_meta(year, uri.as_deref());
        if rewatch {
            watch_meta.insert("rewatch".into(), Value::Bool(true));
        }
        if let Some(score) = rating {
            watch_meta.insert("rating".into(), json!(score));
        }
        let rewatch_tag = if rewatch { ":rewatch" } else { "" };
        let watch_key = format!(
            "import_letterboxd:watch:{identity}:{}{rewatch_tag}",
            date_ymd(watch_at)
        );
        if let Ok(event) = Event::from_value(&json!({
            "kind": "instant",
            "type": "watch",
            "source": "import_letterboxd",
            "device_id": device_id,
            "dedup_key": watch_key,
            "title": name,
            "subtitle": year_str,
            "started_at": watch_at.json(),
            "meta": Value::Object(watch_meta),
        })) {
            out.events.push(event);
            emitted = true;
        }

        if let Some(score) = rating {
            let rate_at = date.unwrap_or(watch_at);
            let mut rate_meta = base_meta(year, uri.as_deref());
            rate_meta.insert("rating".into(), json!(score));
            rate_meta.insert("scale".into(), json!(5));
            let rate_key = format!("import_letterboxd:rating:{identity}:{}", date_ymd(rate_at));
            if let Ok(event) = Event::from_value(&json!({
                "kind": "instant",
                "type": "rating",
                "source": "import_letterboxd",
                "device_id": device_id,
                "dedup_key": rate_key,
                "title": name,
                "subtitle": year_str,
                "started_at": rate_at.json(),
                "meta": Value::Object(rate_meta),
            })) {
                out.events.push(event);
                emitted = true;
            }
        }

        if !emitted {
            out.skipped += 1;
        }
    }

    Ok(out)
}

fn base_meta(year: Option<i64>, uri: Option<&str>) -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert("type".into(), Value::String("movie".into()));
    if let Some(y) = year {
        meta.insert("year".into(), json!(y));
    }
    if let Some(u) = uri {
        meta.insert("letterboxd_uri".into(), Value::String(u.to_owned()));
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::{EventKind, EventType, Source};

    const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn parses_diary_watched_and_ratings_csv_variants() {
        let diary = "\u{feff}Date,Name,Year,Letterboxd URI,Rating,Rewatch,Tags,Watched Date\r\n\
            2024-04-10,\"Arrival, Extended\",2016,https://boxd.it/synth1,4.5,Yes,\"sci-fi\nfavorite\",2024-04-09\r\n\
            2024-04-11,Silent Film,1999,https://boxd.it/synth2,,,,\r\n\
            bad-date,Broken Film,2020,https://boxd.it/synth3,3.0,,,\r\n";

        let out = parse_with_limit(diary.as_bytes(), DEVICE, 100).unwrap();
        // Row 1 -> watch + rating (2), Row 2 -> watch (1), Row 3 -> skipped (1).
        assert_eq!(out.events.len(), 3);
        assert_eq!(out.skipped, 1);

        assert_eq!(out.events[0].source, Source::ImportLetterboxd);
        assert_eq!(out.events[0].kind, EventKind::Instant);
        assert_eq!(out.events[0].event_type, EventType::Watch);
        assert_eq!(out.events[0].title, "Arrival, Extended");
        assert_eq!(out.events[0].started_at.json(), "2024-04-09T00:00:00Z");
        assert_eq!(out.events[0].meta["type"], "movie");
        assert_eq!(out.events[0].meta["rewatch"], true);

        assert_eq!(out.events[1].event_type, EventType::Rating);
        assert_eq!(out.events[1].started_at.json(), "2024-04-10T00:00:00Z");
        assert_eq!(out.events[1].meta["rating"], 4.5);

        // watched.csv
        let watched =
            "Date,Name,Year,Letterboxd URI\n2024-01-15,Sample Movie,2022,https://boxd.it/w1\n";
        let w_out = parse_with_limit(watched.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(w_out.events.len(), 1);
        assert_eq!(w_out.events[0].event_type, EventType::Watch);

        // ratings.csv
        let ratings = "Date,Name,Year,Letterboxd URI,Rating\n\
            2024-02-20,Rated Movie,2021,https://boxd.it/r1,5\n\
            2024-02-21,Empty Rating,2021,https://boxd.it/r2,\n";
        let r_out = parse_with_limit(ratings.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(r_out.events.len(), 1);
        assert_eq!(r_out.skipped, 1);
        assert_eq!(r_out.events[0].event_type, EventType::Rating);
        assert_eq!(r_out.events[0].meta["rating"], 5.0);
    }

    #[test]
    fn rejects_missing_headers_and_record_overflow() {
        assert!(matches!(
            parse_with_limit(b"Title,Score\nA,5\n", DEVICE, 10),
            Err(ImportError::InvalidFormat(_))
        ));
        let many = "Date,Name,Year,Letterboxd URI\n\
            2024-01-01,A,2020,u1\n\
            2024-01-02,B,2020,u2\n";
        assert!(matches!(
            parse_with_limit(many.as_bytes(), DEVICE, 1),
            Err(ImportError::TooManyRecords { max_records: 1 })
        ));
    }
}
