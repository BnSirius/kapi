//! `kapi query --data-dir D [--view V] --kind timeline|usage|now [--type T] [--start S] [--end E] [--limit N]`:
//! HPI-style programmable, view-scoped read-only JSONL output for daily notes and local scripts.
//!
//! Opens the encrypted vault with the hidden password prompt (`open`), resolves the requested
//! view strictly (`ViewStore::resolve`; unknown or disabled views fail cleanly and never fall
//! back to `owner`), and filters every record through `kapi_store::queries` + `Policy` + `KView`
//! before writing one compact JSON object per line to `env.out`.
use crate::cli_parse::QueryArgs;
use crate::{open, CliError, Env, Outcome, GENERIC};
use kapi_api::bridge::{device_name, kview, Policy};
use kapi_model::{EventType, Utc, Zone};
use kapi_store::queries::{self, Timeline, UsageRange};
use kapi_store::views::ViewStore;
use kapi_store::{Database, Error as StoreError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
const TIMELINE_PAGE_MAX: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryKind {
    Timeline,
    Usage,
    Now,
}

impl QueryKind {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "timeline" => Some(Self::Timeline),
            "usage" => Some(Self::Usage),
            "now" => Some(Self::Now),
            _ => None,
        }
    }
}

fn parse_instant(text: Option<&str>, flag: &str) -> Result<Option<Utc>, CliError> {
    text.map(|t| {
        Utc::parse(t).map_err(|_| {
            CliError(format!(
                "{flag} saat dilimli bir ISO-8601 zamanı olmalı (örn. 2026-01-31T00:00:00Z)."
            ))
        })
    })
    .transpose()
}

fn parse_limit(text: Option<&str>) -> Result<usize, CliError> {
    match text {
        None => Ok(DEFAULT_LIMIT),
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(CliError::new(
                    "--limit 1 ile 1000 arasında bir tam sayı olmalı.",
                ));
            }
            let n: usize = raw
                .parse()
                .map_err(|_| CliError::new("--limit 1 ile 1000 arasında bir tam sayı olmalı."))?;
            if !(1..=MAX_LIMIT).contains(&n) {
                return Err(CliError::new(
                    "--limit 1 ile 1000 arasında bir tam sayı olmalı.",
                ));
            }
            Ok(n)
        }
    }
}

fn parse_event_types(
    raw: Option<&str>,
    kind: QueryKind,
) -> Result<Option<Vec<&'static str>>, CliError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    if kind != QueryKind::Timeline {
        return Err(CliError::new(
            "--type yalnız --kind timeline ile kullanılabilir.",
        ));
    }
    if text.is_empty() {
        return Err(CliError::new(
            "--type geçerli olay türleri içermeli (listen, watch, read, game, achievement, rating, work).",
        ));
    }
    let mut parsed = Vec::new();
    for part in text.split(',') {
        let event_type = EventType::parse(part).ok_or_else(|| {
            CliError::new(
                "--type geçerli olay türleri içermeli (listen, watch, read, game, achievement, rating, work).",
            )
        })?;
        parsed.push(event_type.as_str());
    }
    Ok(Some(parsed))
}

fn vault_zone(db: &Database) -> Result<Zone, CliError> {
    let stored = db
        .read(|c| c.setting_json("timezone"))
        .map_err(|_| CliError::new(GENERIC))?;
    match stored.as_ref().and_then(Value::as_str) {
        None => Ok(Zone::utc()),
        Some(name) => Zone::parse(name).ok_or_else(|| CliError::new(GENERIC)),
    }
}

fn today_range(zone: &Zone, now: Utc) -> (Utc, Utc) {
    let today = zone.local_days(now);
    let start = zone.day_start_days(today).unwrap_or(now);
    let end = zone
        .day_start_days(today + 1)
        .or_else(|| start.checked_add_seconds(86_400))
        .unwrap_or(start);
    (start, end)
}

fn map_store_error(err: StoreError) -> CliError {
    match err {
        StoreError::ViewMissing => CliError::new("Görünüm bulunamadı veya devre dışı."),
        StoreError::QueryBudget => CliError::new("Sorgu bütçesi aşıldı; tarih aralığını daralt."),
        _ => CliError::new(GENERIC),
    }
}

fn write_jsonl(out: &mut dyn Write, value: &Value) -> Outcome {
    let line = serde_json::to_string(value).map_err(|_| CliError::new(GENERIC))?;
    writeln!(out, "{line}").map_err(|_| CliError::new("Sorgu çıktısı yazılamadı."))
}

pub(crate) fn run(args: &QueryArgs, data_dir: &Path, env: &mut Env) -> Outcome {
    let kind = args
        .kind
        .as_deref()
        .and_then(QueryKind::parse)
        .ok_or_else(|| CliError::new("--kind timeline, usage ya da now olmalı."))?;
    let view_id = args.view.as_deref().unwrap_or("owner");
    if view_id.is_empty() {
        return Err(CliError::new("--view boş olamaz."));
    }
    let event_types = parse_event_types(args.event_type.as_deref(), kind)?;
    let start = parse_instant(args.start.as_deref(), "--start")?;
    let end = parse_instant(args.end.as_deref(), "--end")?;
    if kind == QueryKind::Now && (start.is_some() || end.is_some()) {
        return Err(CliError::new(
            "--start ve --end --kind now ile kullanılamaz.",
        ));
    }
    if let (Some(first), Some(last)) = (start, end) {
        if first >= last {
            return Err(CliError::new("--start, --end değerinden önce olmalı."));
        }
    }
    let limit = parse_limit(args.limit.as_deref())?;

    let opened = open(data_dir, env)?;
    let store_view = ViewStore::new(&opened.db)
        .resolve(view_id)
        .map_err(map_store_error)?;
    let view = kview(&store_view).map_err(|_| CliError::new(GENERIC))?;
    let policy = Policy(view.clone());

    match kind {
        QueryKind::Timeline => {
            let mut cursor: Option<String> = None;
            let mut remaining = limit;
            let mut devices: HashMap<String, Option<String>> = HashMap::new();
            while remaining > 0 {
                let page_limit = remaining.min(TIMELINE_PAGE_MAX) as i64;
                let query = Timeline {
                    start,
                    end,
                    types: event_types.clone(),
                    limit: Some(page_limit),
                    cursor: cursor.as_deref(),
                    view: Some(&store_view),
                };
                let (events, next) = queries::timeline(&opened.db, &query, Some(&policy))
                    .map_err(map_store_error)?;
                for event in &events {
                    let dev_name = if view.show_device_names {
                        devices
                            .entry(event.device_id.clone())
                            .or_insert_with(|| device_name(&opened.db, &event.device_id))
                            .clone()
                    } else {
                        None
                    };
                    if let Some(payload) =
                        view.event_payload(&event.to_value(), dev_name.as_deref())
                    {
                        write_jsonl(env.out.as_mut(), &payload)?;
                        remaining = remaining.saturating_sub(1);
                        if remaining == 0 {
                            break;
                        }
                    }
                }
                match next {
                    Some(next_cursor) if remaining > 0 => cursor = Some(next_cursor),
                    _ => break,
                }
            }
        }
        QueryKind::Usage => {
            let now = Utc::now();
            let (first, last) = match (start, end) {
                (Some(s), Some(e)) => (s, e),
                (Some(s), None) => {
                    if s >= now {
                        return Err(CliError::new("--start şimdiki zamandan önce olmalı."));
                    }
                    (s, now)
                }
                (None, Some(e)) => {
                    let s = e
                        .checked_add_seconds(-86_400)
                        .ok_or_else(|| CliError::new("Geçersiz --end zamanı."))?;
                    (s, e)
                }
                (None, None) => {
                    let zone = vault_zone(&opened.db)?;
                    today_range(&zone, now)
                }
            };
            let range = UsageRange {
                start: first,
                end: last,
                kind: None,
                device_id: None,
                view: Some(&store_view),
            };
            let rows =
                queries::usage(&opened.db, &range, Some(&policy)).map_err(map_store_error)?;
            for (hour, row_kind, name, seconds) in rows.into_iter().take(limit) {
                let record = json!({
                    "hour": hour.timestamp(),
                    "kind": row_kind,
                    "name": name,
                    "seconds": seconds,
                });
                write_jsonl(env.out.as_mut(), &record)?;
            }
        }
        QueryKind::Now => {
            let current = queries::now(&opened.db, Utc::now).map_err(map_store_error)?;
            let value = serde_json::to_value(&current).map_err(|_| CliError::new(GENERIC))?;
            let shown = view.filter_now(&value);
            write_jsonl(env.out.as_mut(), &shown)?;
        }
    }

    env.out
        .flush()
        .map_err(|_| CliError::new("Sorgu çıktısı yazılamadı."))?;
    Ok(())
}
