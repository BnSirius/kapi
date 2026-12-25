//! Backloggd CSV and HowLongToBeat (CSV or JSON) game history importers.
use crate::import::csv::{CsvReader, HeaderMap};
use crate::import::{
    clamp_text, date_ymd, parse_date_or_year_utc, parse_rating, sha256_prefix, utf8_text,
    ImportError, ParseOutput, MAX_TEXT_CHARS,
};
use kapi_model::{Event, Utc};
use serde_json::{json, Map, Value};

/// Upper sanity bound on single game playtime (100,000 hours in seconds).
const MAX_PLAYTIME_SECONDS: i64 = 100_000 * 3_600;

/// Parses a Backloggd export CSV (`Name`/`Title`, `Rating`, `Status`/`Played`, `Playtime`,
/// `Date`/`Updated`, optional `Platform`) into `game` span events.
pub fn parse_backloggd_with_limit(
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
        header_res.map_err(|_| ImportError::InvalidFormat("geçersiz Backloggd CSV başlığı"))?;
    let headers = HeaderMap::from_row(&header_row);
    if !headers.has_any(&["name", "title", "game"]) {
        return Err(ImportError::InvalidFormat(
            "Backloggd CSV dosyasında Name/Title sütunu eksik",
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
            .get(&row, &["name", "title", "game"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS))
        else {
            out.skipped += 1;
            continue;
        };
        let status = headers
            .get(&row, &["status", "played"])
            .map(|s| s.to_ascii_lowercase());
        let playtime_s = headers
            .get(&row, &["playtime", "hours", "time played"])
            .and_then(|s| parse_playtime_seconds(s, false));

        if let Some(ref st) = status {
            if matches!(
                st.as_str(),
                "wishlist" | "backlog" | "want to play" | "unplayed" | "false" | "no"
            ) && playtime_s.unwrap_or(0) == 0
            {
                out.skipped += 1;
                continue;
            }
        }

        let Some(at) = headers
            .get(
                &row,
                &["date", "updated", "date played", "finished", "created"],
            )
            .and_then(parse_date_or_year_utc)
        else {
            out.skipped += 1;
            continue;
        };

        let rating = headers
            .get(&row, &["rating"])
            .and_then(|s| parse_rating(s, 10.0));
        let platform = headers
            .get(&row, &["platform", "platforms"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS));

        let duration_s = playtime_s.unwrap_or(0);
        let hash = sha256_prefix(&[&title, platform.as_deref().unwrap_or("")]);
        let dedup_key = format!("import_backloggd:game:{hash}:{}", date_ymd(at));

        let mut meta = Map::new();
        meta.insert("game".into(), Value::String(title.clone()));
        meta.insert("estimated".into(), Value::Bool(true));
        if let Some(st) = status {
            meta.insert("status".into(), Value::String(st));
        }
        if let Some(r) = rating {
            meta.insert("rating".into(), json!(r));
        }
        if let Some(p) = &platform {
            meta.insert("platform".into(), Value::String(p.clone()));
        }

        match Event::from_value(&json!({
            "kind": "span",
            "type": "game",
            "source": "import_backloggd",
            "device_id": device_id,
            "dedup_key": dedup_key,
            "title": title,
            "subtitle": platform,
            "started_at": at.json(),
            "duration_s": duration_s,
            "meta": Value::Object(meta),
        })) {
            Ok(event) => out.events.push(event),
            Err(_) => out.skipped += 1,
        }
    }

    Ok(out)
}

/// Parses HowLongToBeat exports in either CSV or JSON format into `game` span events.
pub fn parse_hltb_with_limit(
    bytes: &[u8],
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    let text = utf8_text(bytes)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    if trimmed.is_empty() {
        return Ok(ParseOutput::default());
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        parse_hltb_json(trimmed, device_id, max_records)
    } else {
        parse_hltb_csv(text, device_id, max_records)
    }
}

fn parse_hltb_csv(
    text: &str,
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    let mut reader = CsvReader::new(text);
    let Some(header_res) = reader.next_row() else {
        return Ok(ParseOutput::default());
    };
    let header_row =
        header_res.map_err(|_| ImportError::InvalidFormat("geçersiz HLTB CSV başlığı"))?;
    let headers = HeaderMap::from_row(&header_row);
    if !headers.has_any(&["title", "game_name", "custom_title", "name"]) {
        return Err(ImportError::InvalidFormat(
            "HLTB CSV dosyasında Title/game_name sütunu eksik",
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
            .get(&row, &["title", "game_name", "custom_title", "name"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS))
        else {
            out.skipped += 1;
            continue;
        };
        let Some(at) = headers
            .get(
                &row,
                &[
                    "date",
                    "comp_date",
                    "date_complete",
                    "date_updated",
                    "updated",
                ],
            )
            .and_then(parse_date_or_year_utc)
        else {
            out.skipped += 1;
            continue;
        };
        let platform = headers
            .get(&row, &["platform"])
            .and_then(|s| clamp_text(s, MAX_TEXT_CHARS));
        let hltb_id = headers
            .get(&row, &["game_id", "id"])
            .and_then(|s| clamp_text(s, 64));

        // HLTB CSV playtime columns: `comp_main` / `play_time` may carry seconds or unit strings,
        // while `Playtime` / `Main Story` / `Completion` carry hours or unit strings.
        let duration_s = headers
            .get(&row, &["playtime", "main story", "completion", "hours"])
            .and_then(|s| parse_playtime_seconds(s, false))
            .or_else(|| {
                headers
                    .get(
                        &row,
                        &[
                            "comp_main",
                            "comp_plus",
                            "comp_100",
                            "play_time",
                            "invested_pro",
                        ],
                    )
                    .and_then(|s| parse_playtime_seconds(s, true))
            })
            .unwrap_or(0);

        match build_hltb_event(device_id, title, platform, hltb_id, at, duration_s) {
            Some(event) => out.events.push(event),
            None => out.skipped += 1,
        }
    }
    Ok(out)
}

fn parse_hltb_json(
    trimmed: &str,
    device_id: &str,
    max_records: usize,
) -> Result<ParseOutput, ImportError> {
    let root: Value = serde_json::from_str(trimmed)
        .map_err(|_| ImportError::InvalidFormat("geçersiz HLTB JSON dosyası"))?;
    let items: &[Value] = if let Some(arr) = root.as_array() {
        arr
    } else if let Some(arr) = root.get("data").and_then(|d| {
        d.get("gamesList")
            .and_then(Value::as_array)
            .or_else(|| d.as_array())
    }) {
        arr
    } else if let Some(arr) = root.get("games").and_then(Value::as_array) {
        arr
    } else {
        return Err(ImportError::InvalidFormat(
            "HLTB JSON dosyasında oyun listesi bulunamadı",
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
        let Some(title) = json_str(
            obj,
            &["custom_title", "game_name", "title", "Title", "name"],
        )
        .and_then(|s| clamp_text(s, MAX_TEXT_CHARS)) else {
            out.skipped += 1;
            continue;
        };
        let Some(at) = json_date(
            obj,
            &[
                "comp_date",
                "date_complete",
                "date",
                "Date",
                "date_updated",
                "updated",
            ],
        ) else {
            out.skipped += 1;
            continue;
        };
        let platform =
            json_str(obj, &["platform", "Platform"]).and_then(|s| clamp_text(s, MAX_TEXT_CHARS));
        let hltb_id = json_id(obj, &["game_id", "id"]);

        let duration_s = json_playtime(
            obj,
            &[
                "comp_main",
                "comp_plus",
                "comp_100",
                "play_time",
                "invested_pro",
            ],
            true,
        )
        .or_else(|| json_playtime(obj, &["playtime", "Playtime", "hours"], false))
        .unwrap_or(0);

        match build_hltb_event(device_id, title, platform, hltb_id, at, duration_s) {
            Some(event) => out.events.push(event),
            None => out.skipped += 1,
        }
    }
    Ok(out)
}

fn build_hltb_event(
    device_id: &str,
    title: String,
    platform: Option<String>,
    hltb_id: Option<String>,
    at: Utc,
    duration_s: i64,
) -> Option<Event> {
    let ident = match &hltb_id {
        Some(id) => format!("id:{id}"),
        None => sha256_prefix(&[&title, platform.as_deref().unwrap_or("")]),
    };
    let dedup_key = format!("import_hltb:game:{ident}:{}", date_ymd(at));

    let mut meta = Map::new();
    meta.insert("game".into(), Value::String(title.clone()));
    meta.insert("estimated".into(), Value::Bool(true));
    if let Some(p) = &platform {
        meta.insert("platform".into(), Value::String(p.clone()));
    }
    if let Some(id) = &hltb_id {
        meta.insert("hltb_id".into(), Value::String(id.clone()));
    }

    Event::from_value(&json!({
        "kind": "span",
        "type": "game",
        "source": "import_hltb",
        "device_id": device_id,
        "dedup_key": dedup_key,
        "title": title,
        "subtitle": platform,
        "started_at": at.json(),
        "duration_s": duration_s,
        "meta": Value::Object(meta),
    }))
    .ok()
}

fn json_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn json_id(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        match obj.get(*key) {
            Some(Value::String(s)) => {
                if let Some(clean) = clamp_text(s, 64) {
                    return Some(clean);
                }
            }
            Some(Value::Number(n)) => {
                if let Some(i) = n.as_i64().filter(|i| *i > 0) {
                    return Some(i.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn json_date(obj: &Map<String, Value>, keys: &[&str]) -> Option<Utc> {
    for key in keys {
        match obj.get(*key) {
            Some(Value::String(s)) => {
                if let Some(ts) = parse_date_or_year_utc(s) {
                    return Some(ts);
                }
            }
            Some(Value::Number(n)) => {
                if let Some(raw) = n.as_i64().filter(|v| *v > 0) {
                    let secs = if raw > 10_000_000_000 {
                        raw / 1_000
                    } else {
                        raw
                    };
                    if let Some(ts) = Utc::from_unix_seconds(secs) {
                        return Some(ts);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn json_playtime(
    obj: &Map<String, Value>,
    keys: &[&str],
    bare_number_is_seconds: bool,
) -> Option<i64> {
    for key in keys {
        match obj.get(*key) {
            Some(Value::Number(n)) => {
                let raw = n.as_f64()?;
                if !raw.is_finite() || raw <= 0.0 {
                    continue;
                }
                let secs = if bare_number_is_seconds {
                    raw.round() as i64
                } else {
                    (raw * 3_600.0).round() as i64
                };
                if (1..=MAX_PLAYTIME_SECONDS).contains(&secs) {
                    return Some(secs);
                }
            }
            Some(Value::String(s)) => {
                if let Some(secs) = parse_playtime_seconds(s, bare_number_is_seconds) {
                    if secs > 0 {
                        return Some(secs);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Parses playtime strings like `"12h 30m"`, `"45m"`, `"12:30"`, `"12:30:15"`, `"12.5"`,
/// `"12.5 hours"`, or `"3600s"` into non-negative seconds bounded by [`MAX_PLAYTIME_SECONDS`].
pub(crate) fn parse_playtime_seconds(raw: &str, bare_number_is_seconds: bool) -> Option<i64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "-" || s == "--" || s == "n/a" {
        return None;
    }

    // `HH:MM` or `HH:MM:SS`
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').collect();
        let secs = match parts.as_slice() {
            [h, m] => {
                let h: i64 = h.trim().parse().ok()?;
                let m: i64 = m.trim().parse().ok()?;
                if h < 0 || !(0..60).contains(&m) {
                    return None;
                }
                h.checked_mul(3_600)?.checked_add(m.checked_mul(60)?)?
            }
            [h, m, sec] => {
                let h: i64 = h.trim().parse().ok()?;
                let m: i64 = m.trim().parse().ok()?;
                let sec: i64 = sec.trim().parse().ok()?;
                if h < 0 || !(0..60).contains(&m) || !(0..60).contains(&sec) {
                    return None;
                }
                h.checked_mul(3_600)?
                    .checked_add(m.checked_mul(60)?)?
                    .checked_add(sec)?
            }
            _ => return None,
        };
        return (0..=MAX_PLAYTIME_SECONDS).contains(&secs).then_some(secs);
    }

    // Unit-suffixed tokens like `12h 30m`, `12h30m`, `45m`, `90s`, `12.5 hours`, `30 mins`.
    if s.chars().any(|c| c.is_ascii_alphabetic()) {
        let mut total = 0.0_f64;
        let mut matched_any = false;
        let mut num_buf = String::new();
        let mut unit_buf = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_ascii_digit() || c == '.' {
                num_buf.push(c);
            } else if c.is_ascii_alphabetic() {
                unit_buf.push(c);
                while chars.peek().is_some_and(|ch| ch.is_ascii_alphabetic()) {
                    unit_buf.push(chars.next().unwrap());
                }
                if num_buf.is_empty() {
                    return None;
                }
                let val: f64 = num_buf.parse().ok()?;
                if !val.is_finite() || val < 0.0 {
                    return None;
                }
                let mult = match unit_buf.as_str() {
                    "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
                    "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
                    "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
                    _ => return None,
                };
                total += val * mult;
                matched_any = true;
                num_buf.clear();
                unit_buf.clear();
            } else if c.is_ascii_whitespace() || c == ',' {
                continue;
            } else {
                return None;
            }
        }
        if !matched_any || !num_buf.is_empty() || !total.is_finite() {
            return None;
        }
        let secs = total.round() as i64;
        return (0..=MAX_PLAYTIME_SECONDS).contains(&secs).then_some(secs);
    }

    // Bare number.
    let val: f64 = s.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let secs = if bare_number_is_seconds {
        val.round() as i64
    } else {
        (val * 3_600.0).round() as i64
    };
    (0..=MAX_PLAYTIME_SECONDS).contains(&secs).then_some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::{EventKind, EventType, Source};

    const DEVICE: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn backloggd_parses_games_playtimes_and_skips_unplayed_or_broken_rows() {
        let fixture = "\u{feff}Name,Rating,Status,Playtime,Platform,Date,Review\r\n\
            \"Hollow, Synthetic\",4.5,Completed,18h 30m,PC,2024-07-12,\"Great\nBosses\"\r\n\
            Pixel Quest,4.0,Played,12.5,Linux,2024/08/01,\r\n\
            Future Wishlist,,Wishlist,,PC,2024-09-01,\r\n\
            Missing Date,3.0,Completed,5h,PC,,\r\n\
            \"Bad\"Quote,4.0,Completed,3h,PC,2024-09-02,\r\n";

        let out = parse_backloggd_with_limit(fixture.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(out.events.len(), 2);
        assert_eq!(out.skipped, 3);

        assert_eq!(out.events[0].source, Source::ImportBackloggd);
        assert_eq!(out.events[0].kind, EventKind::Span);
        assert_eq!(out.events[0].event_type, EventType::Game);
        assert_eq!(out.events[0].title, "Hollow, Synthetic");
        assert_eq!(out.events[0].duration_s, Some(18 * 3600 + 30 * 60));
        assert_eq!(out.events[0].subtitle.as_deref(), Some("PC"));
        assert_eq!(out.events[0].meta["rating"], 4.5);

        assert_eq!(out.events[1].title, "Pixel Quest");
        assert_eq!(out.events[1].duration_s, Some(12 * 3600 + 30 * 60));
    }

    #[test]
    fn hltb_parses_both_csv_and_json_formats() {
        let csv_fixture = "\u{feff}Title,Playtime,Platform,Date\n\
            Synth Odyssey,14:30,PC,2024-05-03\n\
            Short Indie,45m,Steam Deck,2024-06\n\
            Unfinished,10h,PC,0000-00-00\n";

        let csv_out = parse_hltb_with_limit(csv_fixture.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(csv_out.events.len(), 2);
        assert_eq!(csv_out.skipped, 1);
        assert_eq!(csv_out.events[0].source, Source::ImportHltb);
        assert_eq!(csv_out.events[0].kind, EventKind::Span);
        assert_eq!(csv_out.events[0].event_type, EventType::Game);
        assert_eq!(csv_out.events[0].duration_s, Some(14 * 3600 + 30 * 60));
        assert_eq!(csv_out.events[1].duration_s, Some(45 * 60));
        assert_eq!(csv_out.events[1].started_at.json(), "2024-06-01T00:00:00Z");

        let json_fixture = r#"{
            "data": {
                "gamesList": [
                    {
                        "game_id": 9991,
                        "game_name": "Synthetic Horizon",
                        "comp_main": 36000,
                        "platform": "PC",
                        "comp_date": "2024-11-20"
                    },
                    {
                        "game_id": 9992,
                        "game_name": "No Date Entry",
                        "comp_main": 7200,
                        "platform": "PC",
                        "comp_date": "0000-00-00"
                    }
                ]
            }
        }"#;

        let json_out = parse_hltb_with_limit(json_fixture.as_bytes(), DEVICE, 100).unwrap();
        assert_eq!(json_out.events.len(), 1);
        assert_eq!(json_out.skipped, 1);
        assert_eq!(json_out.events[0].title, "Synthetic Horizon");
        assert_eq!(json_out.events[0].duration_s, Some(36_000));
        assert_eq!(
            json_out.events[0].dedup_key,
            "import_hltb:game:id:9991:2024-11-20"
        );

        assert!(matches!(
            parse_hltb_with_limit(json_fixture.as_bytes(), DEVICE, 1),
            Err(ImportError::TooManyRecords { max_records: 1 })
        ));
    }

    #[test]
    fn playtime_parser_handles_variants() {
        assert_eq!(parse_playtime_seconds("12h 30m", false), Some(45_000));
        assert_eq!(parse_playtime_seconds("12h30m", false), Some(45_000));
        assert_eq!(parse_playtime_seconds("1:15:30", false), Some(4_530));
        assert_eq!(parse_playtime_seconds("2.5 hours", false), Some(9_000));
        assert_eq!(parse_playtime_seconds("3600", true), Some(3_600));
        assert_eq!(parse_playtime_seconds("1.5", false), Some(5_400));
        assert_eq!(parse_playtime_seconds("--", false), None);
        assert_eq!(parse_playtime_seconds("-5", false), None);
    }
}
