//! Goodreads and StoryGraph CSV book history importers.
use crate::import::csv::{CsvReader, HeaderMap};
use crate::import::{
    clamp_text, date_ymd, parse_date_utc, parse_rating, sha256_prefix, utf8_text, ImportError,
    ParseOutput, MAX_TEXT_CHARS,
};
use kapi_model::{Event, Utc};
use serde_json::{json, Map, Value};

/// Parses a Goodreads library export CSV (`Book Id`, `Title`, `Author`, `My Rating`,
/// `Date Read`, `Date Added`, `Exclusive Shelf`) into `read` and optional `rating` events.
pub fn parse_goodreads_with_limit(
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
        header_res.map_err(|_| ImportError::InvalidFormat("geçersiz Goodreads CSV başlığı"))?;
    let headers = HeaderMap::from_row(&header_row);
    if !headers.has_any(&["title"]) {
        return Err(ImportError::InvalidFormat(
            "Goodreads CSV dosyasında Title sütunu eksik",
        ));
    }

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

        let Some(title) = headers
            .get(&row, &["title"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS))
        else {
            out.skipped += 1;
            continue;
        };
        let author = headers
            .get(&row, &["author"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS));
        let book_id = headers
            .get(&row, &["book id"])
            .and_then(|s| clamp_text(s, 64));
        let shelf = headers
            .get(&row, &["exclusive shelf"])
            .map(|s| s.to_ascii_lowercase());
        let date_read = headers.get(&row, &["date read"]).and_then(parse_date_utc);
        let date_added = headers.get(&row, &["date added"]).and_then(parse_date_utc);
        let rating = headers
            .get(&row, &["my rating"])
            .and_then(|s| parse_rating(s, 5.0));

        let is_read_shelf = match shelf.as_deref() {
            Some("read") => true,
            Some(_) => date_read.is_some(),
            None => date_read.is_some(),
        };
        let read_at = if is_read_shelf {
            date_read.or_else(|| {
                (shelf.as_deref() == Some("read"))
                    .then_some(date_added)
                    .flatten()
            })
        } else {
            None
        };
        let rating_at = rating.and_then(|_| date_read.or(date_added));

        if read_at.is_none() && rating_at.is_none() {
            out.skipped += 1;
            continue;
        }

        let ident = match &book_id {
            Some(id) => format!("id:{id}"),
            None => sha256_prefix(&[&title, author.as_deref().unwrap_or("")]),
        };

        let mut emitted = false;
        if let Some(at) = read_at {
            let mut meta = Map::new();
            if let Some(a) = &author {
                meta.insert("author".into(), Value::String(a.clone()));
            }
            if let Some(id) = &book_id {
                meta.insert("goodreads_book_id".into(), Value::String(id.clone()));
            }
            if let Some(s) = &shelf {
                meta.insert("shelf".into(), Value::String(s.clone()));
            }
            if let Some(r) = rating {
                meta.insert("rating".into(), json!(r));
            }
            let dedup_key = format!("import_goodreads:read:{ident}:{}", date_ymd(at));
            if let Ok(event) = Event::from_value(&json!({
                "kind": "instant",
                "type": "read",
                "source": "import_goodreads",
                "device_id": device_id,
                "dedup_key": dedup_key,
                "title": title,
                "subtitle": author,
                "started_at": at.json(),
                "meta": Value::Object(meta),
            })) {
                out.events.push(event);
                emitted = true;
            }
        }

        if let (Some(r), Some(at)) = (rating, rating_at) {
            let mut meta = Map::new();
            meta.insert("type".into(), Value::String("book".into()));
            meta.insert("rating".into(), json!(r));
            meta.insert("scale".into(), json!(5));
            if let Some(a) = &author {
                meta.insert("author".into(), Value::String(a.clone()));
            }
            if let Some(id) = &book_id {
                meta.insert("goodreads_book_id".into(), Value::String(id.clone()));
            }
            let dedup_key = format!("import_goodreads:rating:{ident}:{}", date_ymd(at));
            if let Ok(event) = Event::from_value(&json!({
                "kind": "instant",
                "type": "rating",
                "source": "import_goodreads",
                "device_id": device_id,
                "dedup_key": dedup_key,
                "title": title,
                "subtitle": author,
                "started_at": at.json(),
                "meta": Value::Object(meta),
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

/// Parses a StoryGraph export CSV (`Title`, `Authors`, `Read Status`, `Last Date Read`,
/// `Star Rating`) into `read` events.
pub fn parse_storygraph_with_limit(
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
        header_res.map_err(|_| ImportError::InvalidFormat("geçersiz StoryGraph CSV başlığı"))?;
    let headers = HeaderMap::from_row(&header_row);
    if !headers.has_any(&["title"]) {
        return Err(ImportError::InvalidFormat(
            "StoryGraph CSV dosyasında Title sütunu eksik",
        ));
    }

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

        let Some(title) = headers
            .get(&row, &["title"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS))
        else {
            out.skipped += 1;
            continue;
        };
        let status = headers
            .get(&row, &["read status"])
            .map(|s| s.to_ascii_lowercase());
        if let Some(ref s) = status {
            if s != "read" {
                out.skipped += 1;
                continue;
            }
        }

        let at = headers
            .get(&row, &["last date read"])
            .and_then(parse_date_utc)
            .or_else(|| {
                headers
                    .get(&row, &["dates read"])
                    .and_then(parse_storygraph_dates_read)
            });
        let Some(at) = at else {
            out.skipped += 1;
            continue;
        };

        let authors = headers
            .get(&row, &["authors", "author"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS));
        let rating = headers
            .get(&row, &["star rating"])
            .and_then(|s| parse_rating(s, 5.0));
        let isbn = headers
            .get(&row, &["isbn/uid", "isbn"])
            .and_then(|s| clamp_text(s, 64));

        let hash = sha256_prefix(&[
            isbn.as_deref().unwrap_or(""),
            &title,
            authors.as_deref().unwrap_or(""),
        ]);
        let dedup_key = format!("import_storygraph:read:{hash}:{}", date_ymd(at));

        let mut meta = Map::new();
        if let Some(a) = &authors {
            meta.insert("author".into(), Value::String(a.clone()));
        }
        if let Some(r) = rating {
            meta.insert("rating".into(), json!(r));
            meta.insert("scale".into(), json!(5));
        }
        if let Some(code) = &isbn {
            meta.insert("isbn_uid".into(), Value::String(code.clone()));
        }

        match Event::from_value(&json!({
            "kind": "instant",
            "type": "read",
            "source": "import_storygraph",
            "device_id": device_id,
            "dedup_key": dedup_key,
            "title": title,
            "subtitle": authors,
            "started_at": at.json(),
            "meta": Value::Object(meta),
        })) {
            Ok(event) => out.events.push(event),
            Err(_) => out.skipped += 1,
        }
    }

    Ok(out)
}

/// Extracts the latest date from StoryGraph's `Dates Read` column
/// (e.g., `"2024/03/01-2024/03/10"`, `"2024/01/05, 2024/06/12"`, or `"2024-03-10"`).
fn parse_storygraph_dates_read(raw: &str) -> Option<Utc> {
    let last_entry = raw.rsplit(',').next()?.trim();
    if let Some(direct) = parse_date_utc(last_entry) {
        return Some(direct);
    }
    if let Some((_, rhs)) = last_entry.rsplit_once(" - ") {
        if let Some(ts) = parse_date_utc(rhs) {
            return Some(ts);
        }
    }
    if last_entry.contains('/') {
        if let Some((_, rhs)) = last_entry.rsplit_once('-') {
            if let Some(ts) = parse_date_utc(rhs) {
                return Some(ts);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::{EventKind, EventType, Source};

    const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn goodreads_emits_read_and_rating_and_handles_quotes_bom_multiline_and_broken_rows() {
        let fixture = "\u{feff}Book Id,Title,Author,My Rating,Date Read,Date Added,Exclusive Shelf,My Review\r\n\
            101,\"The Synthetic, Novel\",\"Author \"\"A\"\"\",5,2024/05/12,2024/05/01,read,\"Great book\nLoved chapter 2\"\r\n\
            102,Unrated Book,Author B,0,2024/06/01,2024/05/20,read,\r\n\
            103,Planned Book,Author C,0,,2024/06/10,to-read,\r\n\
            104,\"Broken\"Quote,Author D,4,2024/07/01,2024/07/01,read,\r\n\
            105,No Date Read On Shelf,Author E,4,,2024/08/15,read,\r\n";

        let out = parse_goodreads_with_limit(fixture.as_bytes(), DEVICE, 100).unwrap();
        // Book 101: read + rating (2), Book 102: read (1), Book 103: skipped, Book 104: malformed skipped,
        // Book 105: read + rating via Date Added fallback (2) -> 5 events, 2 skipped.
        assert_eq!(out.events.len(), 5);
        assert_eq!(out.skipped, 2);

        assert_eq!(out.events[0].source, Source::ImportGoodreads);
        assert_eq!(out.events[0].kind, EventKind::Instant);
        assert_eq!(out.events[0].event_type, EventType::Read);
        assert_eq!(out.events[0].title, "The Synthetic, Novel");
        assert_eq!(out.events[0].subtitle.as_deref(), Some("Author \"A\""));
        assert_eq!(
            out.events[0].dedup_key,
            "import_goodreads:read:id:101:2024-05-12"
        );

        assert_eq!(out.events[1].event_type, EventType::Rating);
        assert_eq!(out.events[1].meta["rating"], 5.0);
        assert_eq!(
            out.events[1].dedup_key,
            "import_goodreads:rating:id:101:2024-05-12"
        );

        assert_eq!(out.events[2].title, "Unrated Book");
        assert_eq!(out.events[2].event_type, EventType::Read);
    }

    #[test]
    fn storygraph_emits_read_events_and_respects_status_and_limits() {
        let fixture = "\u{feff}Title,Authors,ISBN/UID,Read Status,Dates Read,Last Date Read,Star Rating\n\
            \"Orbit, Vol. 1\",\"Writer One\",9780000000001,read,2024/02/01-2024/02/14,2024/02/14,4.5\n\
            Fallback Date Book,Writer Two,,read,2024/03/01-2024/03/20,,3.75\n\
            Still Reading,Writer Three,,currently-reading,,2024/04/01,\n\
            Missing Date,Writer Four,,read,,,\n\
            \"unclosed,Writer Five,,read,,2024/05/01,4.0";

        let out = parse_storygraph_with_limit(fixture.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(out.events.len(), 2);
        assert_eq!(out.skipped, 3);

        assert_eq!(out.events[0].source, Source::ImportStorygraph);
        assert_eq!(out.events[0].event_type, EventType::Read);
        assert_eq!(out.events[0].title, "Orbit, Vol. 1");
        assert_eq!(out.events[0].meta["rating"], 4.5);
        assert_eq!(out.events[0].started_at.json(), "2024-02-14T00:00:00Z");

        assert_eq!(out.events[1].title, "Fallback Date Book");
        assert_eq!(out.events[1].started_at.json(), "2024-03-20T00:00:00Z");

        assert!(matches!(
            parse_storygraph_with_limit(fixture.as_bytes(), DEVICE, 2),
            Err(ImportError::TooManyRecords { max_records: 2 })
        ));
    }
}
