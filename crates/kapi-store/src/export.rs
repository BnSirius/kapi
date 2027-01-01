//! Data export (P.5 / 8.2): readable, portable owner data, never secrets.
//!
//! **Allow list, not block list.** [`POLICY`] names, per table, exactly which columns may leave
//! the vault ([`Excluded`] states why the others do not). A query selects only the columns of
//! its table's `exported` list, so a column added by a later migration is *not* exported until
//! somebody lists it here; `tests/export.rs` fails for any table or column the policy does not
//! classify. Values that are JSON documents (`meta_json`, snapshot payloads, source settings)
//! are additionally scrubbed of keys that look like credentials (defense in depth).
//!
//! **Streaming.** [`Export::next_chunk`] pulls one short keyset page at a time (a separate
//! [`Database::read`] per page, so no read lock is held between chunks) and returns about
//! [`CHUNK_TARGET`] bytes; the full result is never collected. The pages are not one snapshot:
//! rows written while an export runs may or may not appear, and the `counts` of the meta line
//! are taken when the export starts.
use crate::{Conn, Database, Error, Result};
use kapi_model::Utc;
use rusqlite::types::Value as Sql;
use serde_json::{json, Map, Value};

/// Rows per keyset page.
pub const PAGE_ROWS: i64 = 500;
/// Bytes a chunk grows to before it is handed to the caller.
pub const CHUNK_TARGET: usize = 64 * 1024;
/// Version of the export document layout (`meta.format_version`).
pub const FORMAT_VERSION: i64 = 1;

/// What may not be exported from a table (or from the columns it does not list).
pub enum Excluded {
    /// Every column of the table stays in the vault (the reason is documentation).
    Table(&'static str),
    /// Exactly these columns stay in the vault; with `exported` they cover the whole table.
    Columns(&'static [(&'static str, &'static str)]),
}

pub struct Policy {
    pub table: &'static str,
    pub exported: &'static [&'static str],
    pub excluded: Excluded,
}

/// The allow list. Every table of the schema appears exactly once.
pub const POLICY: &[Policy] = &[
    Policy {
        table: "schema_version",
        exported: &[],
        excluded: Excluded::Table("schema version is reported in the meta line only"),
    },
    Policy {
        table: "settings",
        // rows are further limited to `timezone` and `source:<name>` (see the kinds below)
        exported: &["key", "value_json"],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "secrets",
        exported: &[],
        excluded: Excluded::Table("API keys, OAuth tokens, client secrets, passwords"),
    },
    Policy {
        table: "events",
        exported: &[
            "id",
            "kind",
            "type",
            "source",
            "device_id",
            "content_key",
            "title",
            "subtitle",
            "started_at",
            "duration_s",
            "ended_at",
            "meta_json",
            "created_at",
            "updated_at",
        ],
        excluded: Excluded::Columns(&[
            ("dedup_key", "internal de-duplication key"),
            ("media_item_id", "derived local catalog pointer"),
        ]),
    },
    Policy {
        table: "usage_hours",
        exported: &[
            "hour",
            "kind",
            "name_key",
            "name",
            "device_id",
            "seconds",
            "updated_at",
        ],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "now_state",
        exported: &[],
        excluded: Excluded::Table("transient live state"),
    },
    Policy {
        table: "store_rules",
        exported: &["id", "field", "value_key", "created_at"],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "tokens",
        exported: &[
            "id",
            "name",
            "scopes_json",
            "view",
            "created_at",
            "last_used_at",
            "revoked_at",
        ],
        excluded: Excluded::Columns(&[("hash", "credential digest")]),
    },
    Policy {
        table: "pause_intervals",
        exported: &["id", "started_at", "ended_at"],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "source_snapshots",
        exported: &["source", "kind", "item_key", "payload_json", "device_id"],
        excluded: Excluded::Columns(&[("generation", "internal replacement bookkeeping")]),
    },
    Policy {
        table: "views",
        exported: &[
            "id",
            "name",
            "event_types_json",
            "now_slots_json",
            "usage_kinds_json",
            "enabled",
            "builtin",
            "revision",
            "show_device_names",
        ],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "view_rules",
        exported: &["view_id", "field", "value_key"],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "media_cache",
        exported: &["content_id", "metadata_json", "width", "height"],
        excluded: Excluded::Columns(&[
            ("image", "image bytes"),
            ("retry_at", "internal retry clock"),
            ("event_at", "internal eviction order"),
        ]),
    },
    Policy {
        table: "track_lengths",
        exported: &[],
        excluded: Excluded::Table("derived track length cache"),
    },
    Policy {
        table: "summary_revision",
        exported: &[],
        excluded: Excluded::Table("derived summary cache"),
    },
    Policy {
        table: "summary_work",
        exported: &[],
        excluded: Excluded::Table("derived summary cache"),
    },
    Policy {
        table: "summary_groups",
        exported: &[],
        excluded: Excluded::Table("derived summary cache"),
    },
    Policy {
        table: "devices",
        exported: &["id", "name"],
        excluded: Excluded::Columns(&[]),
    },
    Policy {
        table: "source_owners",
        exported: &[],
        excluded: Excluded::Table("sync ownership bookkeeping"),
    },
    Policy {
        table: "source_handoffs",
        exported: &[],
        excluded: Excluded::Table("sync hand-off payloads"),
    },
    Policy {
        table: "sync_group",
        exported: &[],
        excluded: Excluded::Table("sync group state"),
    },
    Policy {
        table: "sync_source_versions",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_outbox",
        exported: &[],
        excluded: Excluded::Table("outbox payload bytes"),
    },
    Policy {
        table: "sync_packets",
        exported: &[],
        excluded: Excluded::Table("sealed packet bytes"),
    },
    Policy {
        table: "sync_relay",
        exported: &[],
        excluded: Excluded::Table("relayed sealed packet bytes"),
    },
    Policy {
        table: "panel_grants",
        exported: &[],
        excluded: Excluded::Table("one-click panel login grants (digest of a secret)"),
    },
    Policy {
        table: "reviews",
        exported: &[],
        excluded: Excluded::Table(
            "show/movie/game reviews (not in export format v1; accessible via /v1/reviews)",
        ),
    },
    Policy {
        table: "sync_baseline",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_peer_state",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_packet_ledger",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_operations",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_entity_versions",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "media_items",
        exported: &[],
        excluded: Excluded::Table("derived local media catalog index"),
    },
    Policy {
        table: "media_identifiers",
        exported: &[],
        excluded: Excluded::Table("derived local media catalog identifiers"),
    },
    Policy {
        table: "media_relations",
        exported: &[],
        excluded: Excluded::Table("derived local media catalog hierarchy"),
    },
    Policy {
        table: "change_log",
        exported: &[],
        excluded: Excluded::Table("transient change feed log"),
    },
    Policy {
        table: "webhooks",
        exported: &[],
        excluded: Excluded::Table("local webhook endpoints and signing secrets"),
    },
    Policy {
        table: "webhook_delivery_state",
        exported: &[],
        excluded: Excluded::Table("internal webhook delivery cursor and retry state"),
    },
    Policy {
        table: "sync_event_aliases",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_tombstones",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_purge_fences",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_snapshot_stage",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_snapshot_parts",
        exported: &[],
        excluded: Excluded::Table("sync payload chunks"),
    },
    Policy {
        table: "sync_snapshot_heads",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_pending",
        exported: &[],
        excluded: Excluded::Table("packet bytes"),
    },
    Policy {
        table: "sync_receipts",
        exported: &[],
        excluded: Excluded::Table("signed receipts"),
    },
    Policy {
        table: "sync_handoffs",
        exported: &[],
        excluded: Excluded::Table("sync hand-off cursors"),
    },
    Policy {
        table: "sync_handoff_parts",
        exported: &[],
        excluded: Excluded::Table("sync payload bytes"),
    },
    Policy {
        table: "sync_trust_anchor",
        exported: &[],
        excluded: Excluded::Table("key material"),
    },
    Policy {
        table: "sync_controls",
        exported: &[],
        excluded: Excluded::Table("signed control documents"),
    },
    Policy {
        table: "sync_control_forks",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
    Policy {
        table: "sync_devices",
        exported: &["device_id", "role", "status", "admitted_revision"],
        excluded: Excluded::Columns(&[
            ("sign_pk", "key material"),
            ("kx_pk", "key material"),
            ("kx_pq_pk", "key material"),
        ]),
    },
    Policy {
        table: "sync_keys",
        exported: &[],
        excluded: Excluded::Table("sealed sync keys"),
    },
    Policy {
        table: "sync_owner",
        exported: &[],
        excluded: Excluded::Table("sealed owner key"),
    },
    Policy {
        table: "sync_pair_owner",
        exported: &[],
        excluded: Excluded::Table("pairing messages and code hashes"),
    },
    Policy {
        table: "sync_pair_join",
        exported: &[],
        excluded: Excluded::Table("pairing messages and code hashes"),
    },
    Policy {
        table: "sync_left",
        exported: &[],
        excluded: Excluded::Table("sync state"),
    },
];

/// The columns of `table` that may be exported (empty for an unknown table).
pub fn exported_columns(table: &str) -> &'static [&'static str] {
    POLICY
        .iter()
        .find(|p| p.table == table)
        .map_or(&[], |p| p.exported)
}

/// One kind of record in the export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Setting,
    Device,
    SyncDevice,
    Source,
    View,
    ViewRule,
    StoreRule,
    Token,
    Pause,
    Media,
    Snapshot,
    Usage,
    Event,
}

impl Kind {
    /// Document order: small configuration first, the big time series last.
    pub const ALL: [Kind; 13] = [
        Kind::Setting,
        Kind::Device,
        Kind::SyncDevice,
        Kind::Source,
        Kind::View,
        Kind::ViewRule,
        Kind::StoreRule,
        Kind::Token,
        Kind::Pause,
        Kind::Media,
        Kind::Snapshot,
        Kind::Usage,
        Kind::Event,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Kind::Setting => "setting",
            Kind::Device => "device",
            Kind::SyncDevice => "sync_device",
            Kind::Source => "source",
            Kind::View => "view",
            Kind::ViewRule => "view_rule",
            Kind::StoreRule => "store_rule",
            Kind::Token => "token",
            Kind::Pause => "pause",
            Kind::Media => "media",
            Kind::Snapshot => "snapshot",
            Kind::Usage => "usage",
            Kind::Event => "event",
        }
    }
    pub fn parse(text: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == text)
    }
    fn spec(self) -> Spec {
        fn plain(
            table: &'static str,
            order: &'static [&'static str],
            range: Option<&'static str>,
        ) -> Spec {
            Spec {
                table,
                order,
                range,
                filter: None,
                out: &[],
            }
        }
        match self {
            Kind::Event => plain("events", &["started_at", "id"], Some("started_at")),
            Kind::Usage => plain(
                "usage_hours",
                &["hour", "kind", "name_key", "device_id"],
                Some("hour"),
            ),
            Kind::Source => Spec {
                table: "settings",
                order: &["key"],
                range: None,
                // exactly `source:<name>`; `source:<name>:state|resume|…` bookkeeping is not exported
                filter: Some("key GLOB 'source:*' AND key NOT GLOB 'source:*:*'"),
                out: &["source", "settings"],
            },
            Kind::Setting => Spec {
                table: "settings",
                order: &["key"],
                range: None,
                filter: Some("key IN ('timezone')"),
                out: &["key", "value"],
            },
            Kind::View => plain("views", &["id"], None),
            Kind::ViewRule => plain("view_rules", &["view_id", "field", "value_key"], None),
            Kind::StoreRule => plain("store_rules", &["id"], None),
            Kind::Token => plain("tokens", &["id"], None),
            Kind::Device => plain("devices", &["id"], None),
            Kind::SyncDevice => plain("sync_devices", &["device_id"], None),
            Kind::Pause => plain("pause_intervals", &["id"], Some("started_at")),
            Kind::Snapshot => plain("source_snapshots", &["source", "kind", "item_key"], None),
            Kind::Media => plain("media_cache", &["content_id"], None),
        }
    }
    /// Output field names of this kind's records, in order.
    pub fn columns(self) -> Vec<String> {
        let spec = self.spec();
        if !spec.out.is_empty() {
            return spec.out.iter().map(|s| (*s).to_owned()).collect();
        }
        exported_columns(spec.table)
            .iter()
            .map(|c| out_name(spec.table, c))
            .collect()
    }
}

struct Spec {
    table: &'static str,
    /// Keyset columns (a unique key; all of them are exported columns).
    order: &'static [&'static str],
    /// Column the `start`/`end` range applies to.
    range: Option<&'static str>,
    /// Fixed SQL condition (a constant, never user input).
    filter: Option<&'static str>,
    /// Output names for kinds whose rows are reshaped (empty: derived from the columns).
    out: &'static [&'static str],
}

fn out_name(table: &str, column: &str) -> String {
    if table == "events" && column == "type" {
        return "event_type".to_owned();
    }
    column.strip_suffix("_json").unwrap_or(column).to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Ndjson,
    Csv,
}

impl Format {
    pub fn parse(text: &str) -> Option<Format> {
        match text {
            "ndjson" => Some(Format::Ndjson),
            "csv" => Some(Format::Csv),
            _ => None,
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Format::Ndjson => "ndjson",
            Format::Csv => "csv",
        }
    }
    pub fn content_type(self) -> &'static str {
        match self {
            Format::Ndjson => "application/x-ndjson; charset=utf-8",
            Format::Csv => "text/csv; charset=utf-8",
        }
    }
}

pub struct Options {
    pub format: Format,
    /// `None`: every kind (NDJSON only; CSV needs exactly one).
    pub kind: Option<Kind>,
    /// Inclusive lower / exclusive upper bound for the time-based kinds (`event`, `usage`,
    /// `pause`).
    pub start: Option<Utc>,
    pub end: Option<Utc>,
    pub now: Utc,
}

// ---- JSON scrubbing ------------------------------------------------------------------------

/// Key fragments (compared case-insensitively on the key with every non-alphanumeric character
/// removed, so `accessToken`, `access_token`, `Access-Token` and `x-api-key` are all caught)
/// whose values are dropped from any exported JSON object.
const SECRET_KEY_PARTS: [&str; 14] = [
    "secret",
    "password",
    "passwd",
    "passphrase",
    "apikey",
    "authorization",
    "credential",
    "accesstoken",
    "refreshtoken",
    "privatekey",
    "bearer",
    "cookie",
    "sessionid",
    "signingkey",
];

fn secret_key(key: &str) -> bool {
    let compact: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    compact == "token"
        || compact == "auth"
        || compact == "jwt"
        || compact.ends_with("token")
        || SECRET_KEY_PARTS.iter().any(|p| compact.contains(p))
}

/// Drops credential-looking keys at every depth.
pub fn scrub(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(key, _)| !secret_key(key))
                .map(|(key, item)| (key, scrub(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub).collect()),
        other => other,
    }
}

/// `scheme://host[:port]/path` without credentials, query, fragment or path parameters; `None`
/// (the key is then left out of the export) when the text is not an absolute `http(s)` URL or
/// cannot be shown safely. Fails closed: a raw slash, question mark, hash or backslash inside a password makes a
/// URL parser cut the authority early, so an `@` after the authority, a backslash, control
/// characters or a host that is not `host[:port]` mean the credential boundary is unclear.
fn clean_url(text: &str) -> Option<String> {
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    if text
        .chars()
        .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if tail.contains('@') {
        return None;
    }
    let host = authority.rsplit('@').next().unwrap_or("");
    if !plain_host(host) {
        return None;
    }
    let path = if tail.starts_with('/') {
        tail.split(['?', '#', ';']).next().unwrap_or("")
    } else {
        ""
    };
    Some(format!("{}://{host}{path}", scheme.to_ascii_lowercase()))
}

/// `name`, `1.2.3.4` or `[v6]`, optionally followed by `:port` (ASCII only).
fn plain_host(host: &str) -> bool {
    let (name, port) = if let Some(inner) = host.strip_prefix('[') {
        let Some((v6, after)) = inner.split_once(']') else {
            return false;
        };
        let v6_ok = !v6.is_empty()
            && v6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
        let port = match after {
            "" => None,
            _ => match after.strip_prefix(':') {
                Some(port) => Some(port),
                None => return false,
            },
        };
        if !v6_ok {
            return false;
        }
        ("x", port)
    } else {
        match host.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        }
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    let port_ok =
        port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    name_ok && port_ok
}

/// Source settings keys that are configuration, not credentials (allow list).
const SOURCE_SETTING_KEYS: [&str; 12] = [
    "enabled",
    "poll_seconds",
    "backfill_on_first_enable",
    "backfill_days",
    "username",
    "hostname",
    "hyprland_listener",
    "browser_apps",
    "user_agent",
    "timezone",
    "day_start_hour",
    "steamid64",
];

fn source_settings(value: Value) -> Value {
    let Value::Object(map) = value else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    for (key, item) in map {
        if SOURCE_SETTING_KEYS.contains(&key.as_str()) {
            out.insert(key, scrub(item));
        } else if key == "base_url" {
            if let Some(url) = item.as_str().and_then(clean_url) {
                out.insert(key, Value::String(url));
            }
        }
    }
    Value::Object(out)
}

// ---- reading -------------------------------------------------------------------------------

fn sql_json(value: &Sql) -> Result<Value> {
    Ok(match value {
        Sql::Null => Value::Null,
        Sql::Integer(n) => json!(n),
        Sql::Real(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Sql::Text(t) => Value::String(t.clone()),
        // an allow-listed column never holds bytes: fail closed rather than guess
        Sql::Blob(_) => return Err(Error::Invalid),
    })
}

const BOOLEAN_COLUMNS: [&str; 3] = ["enabled", "builtin", "show_device_names"];

/// One raw row (the `exported` columns in order) as output values.
fn shape(kind: Kind, columns: &[&str], row: &[Sql]) -> Result<Vec<Value>> {
    match kind {
        Kind::Source => {
            let key = sql_json(&row[0])?;
            let name = key
                .as_str()
                .and_then(|k| k.strip_prefix("source:"))
                .unwrap_or_default();
            let settings = match &row[1] {
                Sql::Text(t) => serde_json::from_str(t).map_err(|_| Error::Invalid)?,
                _ => Value::Null,
            };
            Ok(vec![json!(name), source_settings(settings)])
        }
        Kind::Setting => {
            let value = match &row[1] {
                Sql::Text(t) => serde_json::from_str(t).map_err(|_| Error::Invalid)?,
                _ => Value::Null,
            };
            Ok(vec![sql_json(&row[0])?, scrub(value)])
        }
        _ => columns
            .iter()
            .zip(row)
            .map(|(column, cell)| {
                if column.ends_with("_json") {
                    return Ok(match cell {
                        Sql::Text(t) => scrub(serde_json::from_str(t).map_err(|_| Error::Invalid)?),
                        _ => Value::Null,
                    });
                }
                if BOOLEAN_COLUMNS.contains(column) {
                    return Ok(Value::Bool(matches!(cell, Sql::Integer(n) if *n != 0)));
                }
                sql_json(cell)
            })
            .collect(),
    }
}

fn conditions(spec: &Spec, options: &Options) -> (Vec<String>, Vec<Sql>) {
    let mut clauses = Vec::new();
    let mut parameters = Vec::new();
    if let Some(filter) = spec.filter {
        clauses.push(format!("({filter})"));
    }
    if let Some(column) = spec.range {
        if let Some(start) = options.start {
            clauses.push(format!("{column} >= ?"));
            parameters.push(Sql::Text(start.timestamp()));
        }
        if let Some(end) = options.end {
            clauses.push(format!("{column} < ?"));
            parameters.push(Sql::Text(end.timestamp()));
        }
    }
    (clauses, parameters)
}

fn count(c: &Conn<'_>, spec: &Spec, options: &Options) -> Result<i64> {
    let (clauses, parameters) = conditions(spec, options);
    let where_clause = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    Ok(c.one(
        &format!("SELECT COUNT(*) FROM {}{where_clause}", spec.table),
        rusqlite::params_from_iter(&parameters),
        |r| r.get::<_, i64>(0),
    )?
    .unwrap_or(0))
}

/// One keyset page of raw rows (only allow-listed columns are selected).
fn page(
    c: &Conn<'_>,
    spec: &Spec,
    options: &Options,
    after: Option<&[Sql]>,
) -> Result<Vec<Vec<Sql>>> {
    let columns = exported_columns(spec.table);
    let (mut clauses, mut parameters) = conditions(spec, options);
    let keys = spec.order.join(", ");
    if let Some(after) = after {
        let marks = vec!["?"; spec.order.len()].join(", ");
        clauses.push(format!("({keys}) > ({marks})"));
        parameters.extend(after.iter().cloned());
    }
    let where_clause = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    parameters.push(Sql::Integer(PAGE_ROWS));
    let sql = format!(
        "SELECT {} FROM {}{where_clause} ORDER BY {keys} LIMIT ?",
        columns.join(", "),
        spec.table
    );
    let width = columns.len();
    c.all(&sql, rusqlite::params_from_iter(&parameters), |r| {
        (0..width).map(|i| r.get::<_, Sql>(i)).collect()
    })
}

// ---- formatting ----------------------------------------------------------------------------

fn ndjson_line(kind: &str, names: &[String], values: &[Value], out: &mut Vec<u8>) -> Result<()> {
    out.extend_from_slice(b"{\"type\":");
    out.extend_from_slice(&serde_json::to_vec(kind)?);
    for (name, value) in names.iter().zip(values) {
        out.push(b',');
        out.extend_from_slice(&serde_json::to_vec(name)?);
        out.push(b':');
        out.extend_from_slice(&serde_json::to_vec(value)?);
    }
    out.extend_from_slice(b"}\n");
    Ok(())
}

/// A CSV cell: RFC 4180 quoting, and a leading `'` on text a spreadsheet would run as a formula.
pub fn csv_cell(value: &Value) -> String {
    let text = match value {
        Value::Null => return String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
                format!("'{s}")
            } else {
                s.clone()
            }
        }
        other => other.to_string(),
    };
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn csv_row(cells: impl Iterator<Item = String>, out: &mut Vec<u8>) {
    let mut first = true;
    for cell in cells {
        if !first {
            out.push(b',');
        }
        first = false;
        out.extend_from_slice(cell.as_bytes());
    }
    out.extend_from_slice(b"\r\n");
}

// ---- the export ----------------------------------------------------------------------------

enum Stage {
    Start,
    Kind(usize),
    End,
    Done,
}

pub struct Export {
    options: Options,
    kinds: Vec<Kind>,
    counts: Vec<(Kind, i64)>,
    stage: Stage,
    cursor: Option<Vec<Sql>>,
    header_done: bool,
    records: u64,
}

impl Export {
    /// Validates the combination and takes the counts. `Err(Error::Value)` for a CSV request
    /// without exactly one kind.
    pub fn new(db: &Database, options: Options) -> Result<Self> {
        let kinds: Vec<Kind> = match options.kind {
            Some(kind) => vec![kind],
            None => Kind::ALL.to_vec(),
        };
        if options.format == Format::Csv && options.kind.is_none() {
            return Err(Error::Value("csv needs a kind".into()));
        }
        let counts = db.read(|c| {
            kinds
                .iter()
                .map(|kind| Ok((*kind, count(c, &kind.spec(), &options)?)))
                .collect::<Result<Vec<_>>>()
        })?;
        Ok(Self {
            stage: match options.format {
                Format::Ndjson => Stage::Start,
                Format::Csv => Stage::Kind(0),
            },
            options,
            kinds,
            counts,
            cursor: None,
            header_done: false,
            records: 0,
        })
    }

    pub fn format(&self) -> Format {
        self.options.format
    }

    /// Per-kind record counts taken at the start.
    pub fn counts(&self) -> &[(Kind, i64)] {
        &self.counts
    }

    pub fn filename(&self) -> String {
        let date = self.options.now.timestamp();
        format!(
            "kapi-export-{}.{}",
            &date[..10],
            self.options.format.extension()
        )
    }

    fn meta_line(&self, db: &Database) -> Result<Vec<u8>> {
        let (schema, zone) = db.read(|c| {
            let schema = c.one("SELECT MAX(version) FROM schema_version", [], |r| {
                r.get::<_, Option<i64>>(0)
            })?;
            Ok((schema.flatten(), c.setting_json("timezone")?))
        })?;
        let counts: Map<String, Value> = self
            .counts
            .iter()
            .map(|(kind, n)| (kind.name().to_owned(), json!(n)))
            .collect();
        let range = if self.options.start.is_some() || self.options.end.is_some() {
            json!({
                "start": self.options.start.map(Utc::timestamp),
                "end": self.options.end.map(Utc::timestamp),
                "applies_to": ["event", "usage", "pause"],
            })
        } else {
            Value::Null
        };
        let names: Vec<String> = [
            "format",
            "format_version",
            "kapi_version",
            "schema_version",
            "exported_at",
            "timezone",
            "range",
            "counts",
            "excluded",
        ]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
        let values = [
            json!("kapi-export"),
            json!(FORMAT_VERSION),
            json!(env!("CARGO_PKG_VERSION")),
            json!(schema),
            json!(self.options.now.timestamp()),
            json!(zone.as_ref().and_then(Value::as_str).unwrap_or("UTC")),
            range,
            Value::Object(counts),
            json!([
                "api_keys",
                "oauth_tokens",
                "client_secrets",
                "passwords",
                "recovery_key",
                "sync_keys",
                "sessions",
                "token_hashes",
                "media_image_bytes",
                "sync_outbox"
            ]),
        ];
        let mut line = Vec::new();
        ndjson_line("meta", &names, &values, &mut line)?;
        Ok(line)
    }

    /// The next chunk of about [`CHUNK_TARGET`] bytes, or `None` after the last one.
    /// Errors (a locked vault, a failed read) end the export: the output is then incomplete
    /// (NDJSON without its `end` line).
    pub fn next_chunk(&mut self, db: &Database) -> Result<Option<Vec<u8>>> {
        let mut out = Vec::new();
        while out.len() < CHUNK_TARGET {
            match self.stage {
                Stage::Done => break,
                Stage::Start => {
                    out.extend(self.meta_line(db)?);
                    self.stage = Stage::Kind(0);
                }
                Stage::End => {
                    ndjson_line(
                        "end",
                        &["records".to_owned()],
                        &[json!(self.records)],
                        &mut out,
                    )?;
                    self.stage = Stage::Done;
                }
                Stage::Kind(index) => {
                    let Some(kind) = self.kinds.get(index).copied() else {
                        self.stage = match self.options.format {
                            Format::Ndjson => Stage::End,
                            Format::Csv => Stage::Done,
                        };
                        continue;
                    };
                    let names = kind.columns();
                    if self.options.format == Format::Csv && !self.header_done {
                        csv_row(names.iter().cloned(), &mut out);
                        self.header_done = true;
                    }
                    let spec = kind.spec();
                    let rows =
                        db.read(|c| page(c, &spec, &self.options, self.cursor.as_deref()))?;
                    let columns = exported_columns(spec.table);
                    let keys: Vec<usize> = spec
                        .order
                        .iter()
                        .filter_map(|k| columns.iter().position(|c| c == k))
                        .collect();
                    let last = rows
                        .last()
                        .map(|row| keys.iter().map(|i| row[*i].clone()).collect());
                    let full = rows.len() as i64 == PAGE_ROWS;
                    for row in &rows {
                        let values = shape(kind, columns, row)?;
                        match self.options.format {
                            Format::Ndjson => ndjson_line(kind.name(), &names, &values, &mut out)?,
                            Format::Csv => csv_row(values.iter().map(csv_cell), &mut out),
                        }
                        self.records += 1;
                    }
                    if full {
                        self.cursor = last;
                    } else {
                        self.cursor = None;
                        self.stage = Stage::Kind(index + 1);
                    }
                }
            }
        }
        Ok((!out.is_empty()).then_some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_cells_quote_and_escape_formulas() {
        assert_eq!(csv_cell(&json!("a,b")), "\"a,b\"");
        assert_eq!(csv_cell(&json!("say \"hi\"")), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell(&json!("=1+1")), "'=1+1");
        assert_eq!(csv_cell(&json!("+cmd")), "'+cmd");
        assert_eq!(csv_cell(&json!("-2")), "'-2");
        assert_eq!(csv_cell(&json!("@SUM(A1)")), "'@SUM(A1)");
        assert_eq!(csv_cell(&json!(-5)), "-5");
        assert_eq!(csv_cell(&json!(null)), "");
        assert_eq!(csv_cell(&json!("line\nbreak")), "\"line\nbreak\"");
        assert_eq!(csv_cell(&json!({"a": 1})), "\"{\"\"a\"\":1}\"");
    }

    #[test]
    fn scrub_drops_credential_keys_at_any_depth() {
        let value = json!({"artist": "x", "api_key": "k", "nested": {"refresh_token": "r", "ok": 1},
            "list": [{"password": "p", "fine": true}], "token": "t", "tokens_used": 3,
            "accessToken": "a", "x-api-key": "k", "Set-Cookie": "c", "sessionId": "s"});
        let clean = scrub(value);
        assert_eq!(
            clean,
            json!({"artist": "x", "nested": {"ok": 1}, "list": [{"fine": true}], "tokens_used": 3})
        );
    }

    #[test]
    fn urls_lose_credentials_query_and_fragment() {
        assert_eq!(
            clean_url("https://user:pw@host.example:8443/a/b?apikey=1#x").as_deref(),
            Some("https://host.example:8443/a/b")
        );
        assert_eq!(
            clean_url("http://aw.local:5600").as_deref(),
            Some("http://aw.local:5600")
        );
        assert_eq!(clean_url("not a url"), None);
        assert_eq!(clean_url("http://@/x"), None);
        // P7-01: an ambiguous credential boundary leaves the key out instead of guessing
        for risky in [
            "https://aw:pa/ss@host.example/api",
            "https://aw:pa?ss@host.example/api",
            "https://aw:pa#ss@host.example/api",
            "https://aw:pa\\ss@host.example/api",
            "https://aw:secret/api",
            "ftp://host.example/x",
            "https://host.exa mple/x",
            "https://[::1/x",
            "https://host.example:80x/",
        ] {
            assert_eq!(clean_url(risky), None, "{risky}");
        }
        assert_eq!(
            clean_url("https://host.example/api;jsessionid=abc").as_deref(),
            Some("https://host.example/api")
        );
        assert_eq!(
            clean_url("HTTP://[::1]:5600/").as_deref(),
            Some("http://[::1]:5600/")
        );
    }

    #[test]
    fn every_kind_reads_only_policy_columns() {
        for kind in Kind::ALL {
            let spec = kind.spec();
            let columns = exported_columns(spec.table);
            assert!(!columns.is_empty(), "{}", kind.name());
            for key in spec.order {
                assert!(columns.contains(key), "{}: key {key}", kind.name());
            }
            if let Some(range) = spec.range {
                assert!(
                    spec.order.contains(&range) || columns.contains(&range),
                    "{}: range {range}",
                    kind.name()
                );
            }
        }
    }
}
