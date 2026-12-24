use super::{date, is_steam, HOUR_MICROS, STATE_KEY, TYPES};
use crate::common::{save_state_in, Check, Invalid, Need};
use crate::desktop_names::DesktopNames;
use crate::error::{PollError, PollResult};
use kapi_model::{normalize, UsageHour, UsageKind, Utc};
use kapi_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// `json.dumps(str)` (ASCII-only output, as the reference's default `ensure_ascii=True`).
fn py_dumps(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e && c as u32 != 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The reference `json.dumps(list_of_str)` (`", "` separators, ASCII output).
fn py_dumps_list(items: &[String]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|i| py_dumps(i))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `urlsplit("//" + name).hostname`, lower-cased; `None` for malformed brackets.
fn netloc_hostname(name: &str) -> Option<String> {
    let host_port = name.rsplit_once('@').map_or(name, |(_, h)| h);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']')?.0
    } else if host_port.contains(['[', ']']) {
        return None;
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    Some(host.to_lowercase()).filter(|h| !h.is_empty())
}

/// Registrable domain (PSL with private suffixes) or `None` for IPs, localhost, single
/// labels and unknown suffixes.
pub fn registrable_domain(name: &str) -> Option<String> {
    if name.chars().any(|c| "/\\?#\r\n\t ".contains(c)) {
        return None;
    }
    let host = netloc_hostname(name)?;
    let host = host.trim_end_matches('.');
    let host = match url::Host::parse(host).ok()? {
        url::Host::Domain(domain) => domain.to_lowercase(),
        _ => return None,
    };
    if host == "localhost" || host.ends_with(".localhost") || !host.contains('.') {
        return None;
    }
    let suffix = psl::suffix(host.as_bytes())?;
    if !suffix.is_known() {
        return None;
    }
    psl::domain_str(&host).map(str::to_owned)
}

// ---- parsing ---------------------------------------------------------------------------

#[derive(Default, Debug)]
pub(super) struct Minimal {
    pub(super) apps: Vec<(String, f64)>,
    /// `$domain` pairs for hourly queries, `status` pairs for the live query.
    pub(super) other: Vec<(String, f64)>,
}

pub(super) fn minimal(value: &Value, count: usize, now_at: Option<Utc>) -> Check<Vec<Minimal>> {
    let periods = value.as_array().filter(|p| p.len() == count).need()?;
    let fields: [(&str, &str); 2] = if now_at.is_some() {
        [("apps", "app"), ("afk", "status")]
    } else {
        [("apps", "app"), ("domains", "$domain")]
    };
    let mut result = Vec::new();
    for period in periods {
        let period = period.as_object().need()?;
        let mut out = Minimal::default();
        for (index, (field, key)) in fields.iter().enumerate() {
            let mut pairs = Vec::new();
            for event in period.get(*field).need()?.as_array().need()? {
                let event = event.as_object().need()?;
                let name = event.get("data").need()?.as_object().need()?.get(*key);
                let seconds = event.get("duration").need()?;
                let name = match name {
                    None | Some(Value::Null) => continue,
                    Some(n) => n,
                };
                let name = name.as_str().filter(|n| n.chars().count() <= 1024).need()?;
                let seconds = match seconds {
                    Value::Number(n) => n.as_f64().filter(|s| s.is_finite() && *s >= 0.0).need()?,
                    _ => return Err(Invalid),
                };
                let mut name = name.to_owned();
                if let Some(at) = now_at {
                    let end = date(event.get("timestamp").need()?.as_str().need()?)?
                        .checked_add_micros((seconds * 1e6).round() as i64)
                        .need()?;
                    if end.micros_since(at) < -15_000_000 || end.micros_since(at) > 15_000_000 {
                        continue;
                    }
                } else if *key == "$domain" {
                    match registrable_domain(&name) {
                        Some(domain) => name = domain,
                        None => continue,
                    }
                }
                pairs.push((name, seconds));
            }
            if index == 0 {
                out.apps = pairs;
            } else {
                out.other = pairs;
            }
        }
        result.push(out);
    }
    Ok(result)
}

/// `(identity, last_updated, created)` of the best bucket per watcher type.
pub(super) type Buckets = BTreeMap<&'static str, (String, Option<Utc>, Option<Utc>)>;
/// `(rank, identity, last_updated, created)` of the best bucket per watcher type.
type Ranked = ((Option<Utc>, String), String, Option<Utc>, Option<Utc>);
/// `((kind, normalized name), (display name, seconds))`.
type Total = ((&'static str, String), (String, f64));

pub(super) fn parse_info(value: &Value) -> Check<String> {
    Ok(value
        .as_object()
        .need()?
        .get("hostname")
        .need()?
        .as_str()
        .need()?
        .to_owned())
}

pub(super) fn parse_buckets(value: &Value, host: &str) -> Check<Buckets> {
    let mut found: BTreeMap<&'static str, Ranked> = BTreeMap::new();
    for (identity, metadata) in value.as_object().need()? {
        let Some(metadata) = metadata.as_object() else {
            continue;
        };
        if metadata.get("hostname").and_then(Value::as_str) != Some(host) {
            continue;
        }
        for (key, kind) in TYPES {
            if metadata.get("type").and_then(Value::as_str) != Some(kind) {
                continue;
            }
            let seen = metadata
                .get("last_updated")
                .and_then(Value::as_str)
                .and_then(|s| date(s).ok());
            // Multiple watchers of a type: most recently updated, id tie break. Never sum.
            let rank = (seen, identity.clone());
            let created = metadata
                .get("created")
                .and_then(Value::as_str)
                .and_then(|s| date(s).ok());
            if found.get(key).is_none_or(|(best, ..)| rank > *best) {
                found.insert(key, (rank, identity.clone(), seen, created));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(k, (_, id, seen, created))| (k, (id, seen, created)))
        .collect())
}

pub(super) fn live_query(buckets: &Buckets) -> Vec<String> {
    let window = py_dumps(&buckets["window"].0);
    let afk = py_dumps(&buckets["afk"].0);
    // Limit before merging so A → B → A yields the latest A event.
    vec![
        format!("w = limit_events(query_bucket({window}), 1);"),
        format!("a = limit_events(query_bucket({afk}), 1);"),
        r#"RETURN = {"apps": merge_events_by_keys(w, ["app"]), "afk": merge_events_by_keys(a, ["status"])};"#.to_owned(),
    ]
}

pub(super) enum HourScope {
    FullHour,
    PartialHour,
}

pub(super) struct HourQueryPlan {
    pub(super) hour: Utc,
    pub(super) period: String,
    pub(super) scope: HourScope,
    pub(super) kinds: &'static [&'static str],
    include_web: bool,
}

impl HourQueryPlan {
    pub(super) fn new(hour: Utc, since: Utc, now: Utc, include_web: bool) -> Option<Self> {
        let from = hour.max(since);
        let to = hour.checked_add_micros(HOUR_MICROS)?.min(now);
        // At an exact hour boundary the live period is empty.
        (from < to).then(|| Self {
            hour,
            period: period(from, to),
            scope: if from == hour {
                HourScope::FullHour
            } else {
                HourScope::PartialHour
            },
            kinds: if include_web {
                &["app", "domain"]
            } else {
                &["app"]
            },
            include_web,
        })
    }

    pub(super) fn query(&self, buckets: &Buckets, browsers: &[String]) -> Vec<String> {
        let window = py_dumps(&buckets["window"].0);
        let afk = py_dumps(&buckets["afk"].0);
        let mut lines = vec![
            format!("w = flood(query_bucket({window}));"),
            format!("a = flood(query_bucket({afk}));"),
            "active = filter_keyvals(a, \"status\", [\"not-afk\"]);".to_owned(),
            "apps = merge_events_by_keys(filter_period_intersect(w, active), [\"app\"]);"
                .to_owned(),
        ];
        if self.include_web {
            let web = &buckets["web"].0;
            lines.push(format!("web = query_bucket({});", py_dumps(web)));
            lines.push(format!(
                "focused = filter_keyvals(w, \"app\", {});",
                py_dumps_list(browsers)
            ));
            lines.push(
                "web = filter_period_intersect(filter_period_intersect(web, focused), active);"
                    .into(),
            );
            lines.push(
                "domains = merge_events_by_keys(split_url_events(web), [\"$domain\"]);".into(),
            );
            lines.push(
            "RETURN = {\"apps\": sort_by_duration(apps), \"domains\": sort_by_duration(domains)};"
                .into(),
        );
        } else {
            lines.push("RETURN = {\"apps\": sort_by_duration(apps), \"domains\": []};".into());
        }
        lines
    }
}

pub(super) fn period(from: Utc, to: Utc) -> String {
    format!("{}/{}", from.timestamp(), to.timestamp())
}

impl HourQueryPlan {
    pub(super) fn rows(
        &self,
        names: &DesktopNames,
        minimal: &Minimal,
        identity: &str,
    ) -> PollResult<Vec<UsageHour>> {
        let mut totals: Vec<Total> = Vec::new();
        for &kind in self.kinds {
            let pairs = if kind == "app" {
                &minimal.apps
            } else {
                &minimal.other
            };
            for (raw, seconds) in pairs {
                let name = if kind == "app" {
                    if is_steam(raw) {
                        continue;
                    }
                    names.resolve(raw)
                } else {
                    match registrable_domain(raw) {
                        Some(d) => d,
                        None => continue,
                    }
                };
                let key = normalize(&name);
                if name.is_empty() || name.chars().count() > 255 || key.is_empty() {
                    continue;
                }
                match totals.iter_mut().find(|(k, _)| k.0 == kind && k.1 == key) {
                    Some((_, (_, total))) => *total += seconds,
                    None => totals.push(((kind, key), (name, *seconds))),
                }
            }
        }
        totals
            .into_iter()
            .map(|((kind, _), (name, seconds))| {
                Ok(UsageHour::from_value(&json!({
                    "hour": self.hour.json(), "kind": kind, "name": name, "device_id": identity,
                    "seconds": seconds.clamp(0.0, 3600.0) as i64,
                }))?)
            })
            .collect()
    }
}

/// Fixed usage totals from before the first write for the clipped hour.
#[derive(Deserialize, Serialize)]
pub(super) struct PartialBase {
    hour: Utc,
    apps: BTreeMap<String, i64>,
    domains: BTreeMap<String, i64>,
}

impl PartialBase {
    pub(super) fn load_or_freeze(
        db: &Database,
        state: &mut Map<String, Value>,
        hour: Utc,
        identity: &str,
    ) -> PollResult<Self> {
        if let Some(value) = state.get("partial_base") {
            let base: Self = serde_json::from_value(value.clone())
                .map_err(|_| PollError::Other("state.partial_base".into()))?;
            if base.hour == hour {
                return Ok(base);
            }
        }
        // Commit the base before writing any clipped totals so a retry after a failed
        // poll or restart can never take the already-merged totals as its base.
        Ok(db.transaction(|c| {
            let mut base = Self {
                hour,
                apps: BTreeMap::new(),
                domains: BTreeMap::new(),
            };
            let rows = c.all(
                "SELECT kind, name_key, seconds FROM usage_hours WHERE hour = ? AND device_id = ?",
                [hour.timestamp().as_str(), identity],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )?;
            for (kind, key, seconds) in rows {
                match kind.as_str() {
                    "app" => base.apps.insert(key, seconds),
                    "domain" => base.domains.insert(key, seconds),
                    _ => continue,
                };
            }
            state.insert("partial_base".into(), serde_json::to_value(&base)?);
            save_state_in(c, STATE_KEY, &Value::Object(state.clone()))?;
            Ok(base)
        })?)
    }

    pub(super) fn add_to(&self, rows: &mut [UsageHour]) {
        for row in rows {
            let base = match row.kind {
                UsageKind::App => &self.apps,
                UsageKind::Domain => &self.domains,
            };
            if let Some(seconds) = base.get(&normalize(&row.name)) {
                row.seconds = row.seconds.saturating_add(*seconds).clamp(0, 3600);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_or_invalid_domains_are_dropped() {
        for domain in [
            "",
            "127.0.0.1",
            "[::1]:5600",
            "localhost",
            "x.localhost",
            "file:///etc/passwd",
            "secret.invalid",
            "com",
            "one.internal",
            "a..b",
            "example.com:80 x",
        ] {
            assert_eq!(registrable_domain(domain), None, "{domain:?}");
        }
    }

    #[test]
    fn port_credentials_idn_and_psl() {
        for (input, want) in [
            ("user:fake@music.youtube.com:443", "youtube.com"),
            ("ders.example.com.tr", "example.com.tr"),
            ("foo.blogspot.com", "foo.blogspot.com"),
            ("Music.YouTube.COM.", "youtube.com"),
            ("bücher.example.com", "example.com"),
            ("www.bücher.de", "xn--bcher-kva.de"),
        ] {
            assert_eq!(registrable_domain(input).as_deref(), Some(want), "{input}");
        }
    }

    #[test]
    fn json_dumps_matches_reference_ensure_ascii() {
        assert_eq!(
            py_dumps("a\"b\\c\n\u{7f}é😀"),
            "\"a\\\"b\\\\c\\n\u{7f}\\u00e9\\ud83d\\ude00\""
        );
        assert_eq!(
            py_dumps_list(&["x".into(), "ç".into()]),
            "[\"x\", \"\\u00e7\"]"
        );
    }

    #[test]
    fn steam_pseudo_apps_are_recognised() {
        assert!(is_steam("steam_app_12345"));
        for other in ["steam_app_", "steam_app_1a", "Steam_app_1", "steam_app_1\n"] {
            assert!(!is_steam(other), "{other:?}");
        }
    }
}
