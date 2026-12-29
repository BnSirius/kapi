//! Single source of truth for MCP tool definitions, typed arguments, shared validation
//! constraints, and endpoint construction.
use super::client::{call_api, McpClient};
use kapi_model::timeline::{parse_event_types_csv, validate_time_interval};
use kapi_model::{valid_day, EventType, Utc, Zone};
use kapi_sources::http::quote;
use kapi_store::catalog::{MediaKind, MAX_HISTORY_LIMIT, MAX_ITEM_ID_CHARS, MAX_SEARCH_LIMIT};
use kapi_store::reviews::{
    validate_item_key, Kind as ReviewKind, Sort as ReviewSort, Visibility as ReviewVisibility,
    MAX_LIMIT as MAX_REVIEW_LIMIT,
};
use kapi_store::stats::{top_kind, Period};
use kapi_store::summaries::ALL_RANKS;
use serde_json::{json, Map, Value};
use url::form_urlencoded;

/// Maximum length of an opaque pagination cursor.
const MAX_CURSOR_LEN: usize = 8192;
/// Maximum length of a catalog search query (Unicode scalar values).
const MAX_SEARCH_QUERY_CHARS: usize = 200;
/// Maximum season number filter for `kapi_media` children queries.
const MAX_SEASON: i64 = 10_000;

const MEDIA_KINDS: &[&str] = &[
    "show", "season", "episode", "movie", "game", "book", "artist", "album", "track",
];
const MEDIA_SECTIONS: &[&str] = &["detail", "children", "history"];
const REVIEW_KINDS: &[&str] = &["show", "movie", "game", "book"];
const REVIEW_VISIBILITIES: &[&str] = &["private", "public"];
const REVIEW_SORTS: &[&str] = &["updated", "rating"];

#[derive(Clone, Copy)]
enum ParamKind {
    String(&'static [&'static str]),
    Integer(i64, i64),
}

#[derive(Clone, Copy)]
struct ParamSpec {
    name: &'static str,
    required: bool,
    kind: ParamKind,
    description: &'static str,
}

impl ParamSpec {
    const fn opt_str(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            required: false,
            kind: ParamKind::String(&[]),
            description,
        }
    }
    const fn req_str(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            required: true,
            kind: ParamKind::String(&[]),
            description,
        }
    }
    const fn opt_enum(
        name: &'static str,
        values: &'static [&'static str],
        description: &'static str,
    ) -> Self {
        Self {
            name,
            required: false,
            kind: ParamKind::String(values),
            description,
        }
    }
    const fn req_enum(
        name: &'static str,
        values: &'static [&'static str],
        description: &'static str,
    ) -> Self {
        Self {
            name,
            required: true,
            kind: ParamKind::String(values),
            description,
        }
    }
    const fn int(
        name: &'static str,
        required: bool,
        min: i64,
        max: i64,
        description: &'static str,
    ) -> Self {
        Self {
            name,
            required,
            kind: ParamKind::Integer(min, max),
            description,
        }
    }
}

#[derive(Clone, Copy)]
struct ToolSpec {
    name: &'static str,
    description: &'static str,
    params: &'static [ParamSpec],
}

const TIMELINE_PARAMS: &[ParamSpec] = &[
    ParamSpec::opt_str(
        "start",
        "Başlangıç zamanı (RFC3339 / ISO-8601, saat dilimli, örn. 2026-01-01T00:00:00Z).",
    ),
    ParamSpec::opt_str(
        "end",
        "Bitiş zamanı, hariç (RFC3339 / ISO-8601, saat dilimli).",
    ),
    ParamSpec::opt_str("type", "Virgülle ayrılmış olay türü filtresi."),
    ParamSpec::int(
        "limit",
        false,
        1,
        500,
        "Döndürülecek en fazla olay sayısı (1-500).",
    ),
    ParamSpec::opt_str("cursor", "Önceki sayfadan gelen sonraki sayfa imleci."),
];

const SUMMARY_PARAMS: &[ParamSpec] = &[
    ParamSpec::int("year", true, 1970, 9998, "Özet yılı (1970-9998)."),
    ParamSpec::int("month", false, 1, 12, "İsteğe bağlı ay (1-12)."),
    ParamSpec::int(
        "limit",
        false,
        1,
        20,
        "Her sıralamadaki en fazla öğe sayısı (1-20).",
    ),
];

const STATS_TOP_PARAMS: &[ParamSpec] = &[
    ParamSpec::req_enum(
        "kind",
        &ALL_RANKS,
        "Sıralama türü (artists, tracks, apps, domains, games, vb.).",
    ),
    ParamSpec::opt_str(
        "start",
        "Başlangıç günü (YYYY-AA-GG; end ile birlikte kullanılır).",
    ),
    ParamSpec::opt_str(
        "end",
        "Bitiş günü, hariç (YYYY-AA-GG; start ile birlikte kullanılır).",
    ),
    ParamSpec::opt_str(
        "period",
        "Dönem anahtarı (all, YYYY, YYYY-MM, YYYY-Www, YYYY-MM-DD; start/end ile birlikte kullanılamaz).",
    ),
    ParamSpec::int(
        "limit",
        false,
        1,
        100,
        "Döndürülecek en fazla öğe sayısı (1-100).",
    ),
];

const WRAPPED_PARAMS: &[ParamSpec] = &[ParamSpec::int(
    "year",
    true,
    1970,
    9998,
    "Yıllık özet yılı (1970-9998).",
)];

const SEARCH_PARAMS: &[ParamSpec] = &[
    ParamSpec::req_str(
        "q",
        "Arama metni (boş olamaz, en fazla 200 karakter, kontrol karakteri içeremez).",
    ),
    ParamSpec::opt_enum("kind", MEDIA_KINDS, "İsteğe bağlı medya türü filtresi."),
    ParamSpec::int(
        "limit",
        false,
        1,
        MAX_SEARCH_LIMIT as i64,
        "Döndürülecek en fazla sonuç sayısı (1-50).",
    ),
];

const MEDIA_PARAMS: &[ParamSpec] = &[
    ParamSpec::req_str("id", "Kalıcı katalog öğe kimliği."),
    ParamSpec::opt_enum(
        "section",
        MEDIA_SECTIONS,
        "İstenen bölüm: detail (varsayılan), children veya history.",
    ),
    ParamSpec::int(
        "season",
        false,
        1,
        MAX_SEASON,
        "Yalnız section=children iken sezon numarası filtresi (1-10000).",
    ),
    ParamSpec::int(
        "limit",
        false,
        1,
        MAX_HISTORY_LIMIT as i64,
        "Yalnız section=history iken döndürülecek en fazla geçmiş kaydı (1-100).",
    ),
    ParamSpec::opt_str(
        "cursor",
        "Yalnız section=history iken önceki sayfadan gelen sonraki sayfa imleci.",
    ),
];

const REVIEWS_PARAMS: &[ParamSpec] = &[
    ParamSpec::opt_enum(
        "kind",
        REVIEW_KINDS,
        "İnceleme türü filtresi (item_key verilirse zorunlu).",
    ),
    ParamSpec::opt_str(
        "item_key",
        "Tek inceleme sorgusu için öğe anahtarı (kind ile birlikte kullanılır; liste filtreleriyle birleştirilemez).",
    ),
    ParamSpec::opt_enum(
        "visibility",
        REVIEW_VISIBILITIES,
        "Yalnız liste sorgusu için görünürlük filtresi (kısıtlı görünümlerde private 403 döner).",
    ),
    ParamSpec::int(
        "min_rating",
        false,
        1,
        10,
        "Yalnız liste sorgusu için en düşük puan (1-10).",
    ),
    ParamSpec::opt_enum(
        "sort",
        REVIEW_SORTS,
        "Yalnız liste sorgusu için sıralama (updated veya rating).",
    ),
    ParamSpec::int(
        "limit",
        false,
        1,
        MAX_REVIEW_LIMIT as i64,
        "Yalnız liste sorgusu için döndürülecek en fazla inceleme sayısı (1-200).",
    ),
    ParamSpec::opt_str(
        "cursor",
        "Yalnız liste sorgusu için önceki sayfadan gelen sonraki sayfa imleci.",
    ),
];

const TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        name: "kapi_status",
        description: "kapi sunucusunun ve görünümün izin verdiği durum bilgisini döner (GET /v1/status).",
        params: &[],
    },
    ToolSpec {
        name: "kapi_now",
        description: "Görünümün izin verdiği anlık dinleme, izleme, uygulama ve oyun durumunu döner (GET /v1/now).",
        params: &[],
    },
    ToolSpec {
        name: "kapi_timeline",
        description: "Görünüm filtresiyle olay zaman çizelgesini sorgular (GET /v1/timeline).",
        params: TIMELINE_PARAMS,
    },
    ToolSpec {
        name: "kapi_summary",
        description: "Belirli yıl veya ay için görünüm filtreli kasa özetini döner (GET /v1/summary).",
        params: SUMMARY_PARAMS,
    },
    ToolSpec {
        name: "kapi_stats_top",
        description: "Belirli sıralama türü için en çok listesini döner (GET /v1/stats/top).",
        params: STATS_TOP_PARAMS,
    },
    ToolSpec {
        name: "kapi_wrapped",
        description: "Belirli yıl için yıllık özet belgesini döner (GET /v1/wrapped/{year}).",
        params: WRAPPED_PARAMS,
    },
    ToolSpec {
        name: "kapi_search",
        description: "Görünüm filtresiyle medya kataloğunda ve incelemelerde arama yapar (GET /v1/search).",
        params: SEARCH_PARAMS,
    },
    ToolSpec {
        name: "kapi_media",
        description: "Kalıcı katalog öğesinin detayını, alt öğelerini (sezon/bölüm/albüm/parça) veya kişisel izleme/dinleme geçmişini döner (GET /v1/media/{id}).",
        params: MEDIA_PARAMS,
    },
    ToolSpec {
        name: "kapi_reviews",
        description: "Görünümün izin verdiği medya incelemelerini listeler veya tek bir öğenin incelemesini döner (GET /v1/reviews).",
        params: REVIEWS_PARAMS,
    },
];

fn find_spec(name: &str) -> Option<&'static ToolSpec> {
    TOOL_SPECS.iter().find(|s| s.name == name)
}

pub(crate) fn tools_schema() -> Value {
    let event_types: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
    let read_only = json!({
        "readOnlyHint": true, "destructiveHint": false,
        "idempotentHint": true, "openWorldHint": false,
    });
    let tools: Vec<Value> = TOOL_SPECS
        .iter()
        .map(|spec| {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for param in spec.params {
                if param.required {
                    required.push(Value::String(param.name.to_owned()));
                }
                let description = if spec.name == "kapi_timeline" && param.name == "type" {
                    format!(
                        "Virgülle ayrılmış olay türü filtresi: {}.",
                        event_types.join(", ")
                    )
                } else {
                    param.description.to_owned()
                };
                let mut schema = Map::new();
                match param.kind {
                    ParamKind::String(values) => {
                        schema.insert("type".into(), json!("string"));
                        if !values.is_empty() {
                            schema.insert("enum".into(), json!(values));
                        }
                    }
                    ParamKind::Integer(min, max) => {
                        schema.insert("type".into(), json!("integer"));
                        schema.insert("minimum".into(), json!(min));
                        schema.insert("maximum".into(), json!(max));
                    }
                }
                schema.insert("description".into(), json!(description));
                properties.insert(param.name.to_owned(), Value::Object(schema));
            }
            let mut input_schema = Map::new();
            input_schema.insert("type".into(), json!("object"));
            if !required.is_empty() {
                input_schema.insert("required".into(), Value::Array(required));
            }
            input_schema.insert("properties".into(), Value::Object(properties));
            input_schema.insert("additionalProperties".into(), json!(false));
            json!({
                "name": spec.name,
                "description": spec.description,
                "annotations": read_only,
                "inputSchema": Value::Object(input_schema),
            })
        })
        .collect();
    json!({ "tools": tools })
}

pub(crate) enum ToolDispatchError {
    Rpc(i64, &'static str),
    Tool(&'static str),
}

enum StatsRange {
    Period(String),
    Days { start: String, end: String },
}

enum MediaSection {
    Detail,
    Children {
        season: Option<i64>,
    },
    History {
        limit: Option<i64>,
        cursor: Option<String>,
    },
}

enum ToolCall {
    Status,
    Now,
    Timeline {
        start: Option<Utc>,
        end: Option<Utc>,
        event_type: Option<String>,
        limit: Option<i64>,
        cursor: Option<String>,
    },
    Summary {
        year: i64,
        month: Option<i64>,
        limit: Option<i64>,
    },
    StatsTop {
        kind: String,
        range: StatsRange,
        limit: Option<i64>,
    },
    Wrapped {
        year: i64,
    },
    Search {
        query: String,
        kind: Option<MediaKind>,
        limit: Option<i64>,
    },
    Media {
        id: String,
        section: MediaSection,
    },
    ReviewGet {
        kind: ReviewKind,
        item_key: String,
    },
    ReviewList {
        kind: Option<ReviewKind>,
        visibility: Option<ReviewVisibility>,
        min_rating: Option<i64>,
        sort: Option<ReviewSort>,
        limit: Option<i64>,
        cursor: Option<String>,
    },
}

fn bad_args(msg: &'static str) -> ToolDispatchError {
    ToolDispatchError::Rpc(-32602, msg)
}

fn reject_unknown_keys(
    args: &Map<String, Value>,
    spec: &ToolSpec,
) -> Result<(), ToolDispatchError> {
    if args
        .keys()
        .any(|k| !spec.params.iter().any(|p| p.name == k.as_str()))
    {
        return Err(bad_args("Bilinmeyen araç argümanı."));
    }
    Ok(())
}

fn int_bounds(spec: &ToolSpec, key: &str) -> (i64, i64) {
    match spec.params.iter().find(|p| p.name == key).map(|p| p.kind) {
        Some(ParamKind::Integer(min, max)) => (min, max),
        _ => unreachable!("integer parameter missing from tool spec"),
    }
}

fn opt_str<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(bad_args("Argüman metin türünde olmalı.")),
    }
}

fn opt_int(
    args: &Map<String, Value>,
    spec: &ToolSpec,
    key: &str,
) -> Result<Option<i64>, ToolDispatchError> {
    let (min, max) = int_bounds(spec, key);
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v.as_i64().ok_or(bad_args("Argüman tam sayı olmalı."))?;
            if !(min..=max).contains(&n) {
                return Err(bad_args("Sayısal argüman izin verilen aralık dışında."));
            }
            Ok(Some(n))
        }
    }
}

fn req_int(
    args: &Map<String, Value>,
    spec: &ToolSpec,
    key: &str,
) -> Result<i64, ToolDispatchError> {
    opt_int(args, spec, key)?.ok_or(bad_args("Zorunlu sayısal argüman eksik."))
}

fn opt_cursor(args: &Map<String, Value>) -> Result<Option<String>, ToolDispatchError> {
    match opt_str(args, "cursor")? {
        None => Ok(None),
        Some(c) if !c.is_empty() && c.chars().count() <= MAX_CURSOR_LEN => Ok(Some(c.to_owned())),
        Some(_) => Err(bad_args("Geçersiz cursor.")),
    }
}

fn validate_media_id(raw: &str) -> Result<String, ToolDispatchError> {
    if raw.is_empty()
        || raw.chars().count() > MAX_ITEM_ID_CHARS
        || raw == "."
        || raw == ".."
        || matches!(raw, "config" | "events" | "tmdb" | "igdb")
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#'))
    {
        return Err(bad_args("Geçersiz medya kimliği."));
    }
    Ok(raw.to_owned())
}

fn validate_review_item_key(raw: &str) -> Result<String, ToolDispatchError> {
    if raw == "." || raw == ".." || raw.contains(['/', '\\', '?', '#']) {
        return Err(bad_args("Geçersiz inceleme anahtarı."));
    }
    validate_item_key(raw).map_err(|_| bad_args("Geçersiz inceleme anahtarı."))
}

fn parse_tool_call(name: &str, args: &Map<String, Value>) -> Result<ToolCall, ToolDispatchError> {
    let spec = find_spec(name).ok_or(ToolDispatchError::Rpc(-32601, "Bilinmeyen araç."))?;
    reject_unknown_keys(args, spec)?;
    match spec.name {
        "kapi_status" => Ok(ToolCall::Status),
        "kapi_now" => Ok(ToolCall::Now),
        "kapi_timeline" => {
            let start = opt_str(args, "start")?
                .map(|s| {
                    Utc::parse(s)
                        .map_err(|_| bad_args("start saat dilimli ISO-8601 zamanı olmalı."))
                })
                .transpose()?;
            let end = opt_str(args, "end")?
                .map(|s| {
                    Utc::parse(s).map_err(|_| bad_args("end saat dilimli ISO-8601 zamanı olmalı."))
                })
                .transpose()?;
            validate_time_interval(start, end)
                .map_err(|_| bad_args("start değeri end değerinden önce olmalı."))?;
            let event_type = opt_str(args, "type")?
                .map(|raw| {
                    parse_event_types_csv(raw)
                        .map(|items| {
                            items
                                .into_iter()
                                .map(EventType::as_str)
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .map_err(|_| bad_args("Geçersiz olay türü."))
                })
                .transpose()?;
            let cursor = opt_cursor(args)?;
            Ok(ToolCall::Timeline {
                start,
                end,
                event_type,
                limit: opt_int(args, spec, "limit")?,
                cursor,
            })
        }
        "kapi_summary" => Ok(ToolCall::Summary {
            year: req_int(args, spec, "year")?,
            month: opt_int(args, spec, "month")?,
            limit: opt_int(args, spec, "limit")?,
        }),
        "kapi_stats_top" => {
            let kind = opt_str(args, "kind")?
                .filter(|k| top_kind(k).is_some())
                .ok_or(bad_args("kind geçerli bir sıralama türü olmalı."))?
                .to_owned();
            let range = match (
                opt_str(args, "period")?,
                opt_str(args, "start")?,
                opt_str(args, "end")?,
            ) {
                (Some(p), None, None) => {
                    if p != "all" && Period::parse(p, &Zone::utc()).is_err() {
                        return Err(bad_args("Geçersiz period değeri."));
                    }
                    StatsRange::Period(p.to_owned())
                }
                (None, Some(s), Some(e)) => {
                    let s_day =
                        valid_day(s).map_err(|_| bad_args("start YYYY-AA-GG biçiminde olmalı."))?;
                    let e_day =
                        valid_day(e).map_err(|_| bad_args("end YYYY-AA-GG biçiminde olmalı."))?;
                    if s_day >= e_day {
                        return Err(bad_args("start günü end gününden önce olmalı."));
                    }
                    StatsRange::Days {
                        start: s.to_owned(),
                        end: e.to_owned(),
                    }
                }
                (None, None, None) => StatsRange::Period("all".to_owned()),
                _ => {
                    return Err(bad_args(
                        "start ve end birlikte verilmeli ve period ile birleştirilemez.",
                    ));
                }
            };
            Ok(ToolCall::StatsTop {
                kind,
                range,
                limit: opt_int(args, spec, "limit")?,
            })
        }
        "kapi_wrapped" => Ok(ToolCall::Wrapped {
            year: req_int(args, spec, "year")?,
        }),
        "kapi_search" => {
            let raw_q = opt_str(args, "q")?.ok_or(bad_args("Zorunlu q argümanı eksik."))?;
            let q = raw_q.trim();
            if q.is_empty()
                || q.chars().count() > MAX_SEARCH_QUERY_CHARS
                || q.chars().any(char::is_control)
            {
                return Err(bad_args(
                    "q boş olmamalı, en fazla 200 karakter olmalı ve kontrol karakteri içermemeli.",
                ));
            }
            let kind = opt_str(args, "kind")?
                .map(|raw| MediaKind::parse(raw).ok_or(bad_args("Geçersiz medya türü.")))
                .transpose()?;
            Ok(ToolCall::Search {
                query: q.to_owned(),
                kind,
                limit: opt_int(args, spec, "limit")?,
            })
        }
        "kapi_media" => {
            let raw_id = opt_str(args, "id")?.ok_or(bad_args("Zorunlu id argümanı eksik."))?;
            let id = validate_media_id(raw_id)?;
            let section_name = opt_str(args, "section")?.unwrap_or("detail");
            let season = opt_int(args, spec, "season")?;
            let limit = opt_int(args, spec, "limit")?;
            let cursor = opt_cursor(args)?;
            let section = match section_name {
                "detail" => {
                    if season.is_some() || limit.is_some() || cursor.is_some() {
                        return Err(bad_args(
                            "season, limit ve cursor yalnız ilgili section ile kullanılabilir.",
                        ));
                    }
                    MediaSection::Detail
                }
                "children" => {
                    if limit.is_some() || cursor.is_some() {
                        return Err(bad_args(
                            "limit ve cursor yalnız section=history ile kullanılabilir.",
                        ));
                    }
                    MediaSection::Children { season }
                }
                "history" => {
                    if season.is_some() {
                        return Err(bad_args(
                            "season yalnız section=children ile kullanılabilir.",
                        ));
                    }
                    MediaSection::History { limit, cursor }
                }
                _ => return Err(bad_args("Geçersiz section değeri.")),
            };
            Ok(ToolCall::Media { id, section })
        }
        "kapi_reviews" => {
            let kind = opt_str(args, "kind")?
                .map(|raw| ReviewKind::parse(raw).ok_or(bad_args("Geçersiz inceleme türü.")))
                .transpose()?;
            let item_key = opt_str(args, "item_key")?
                .map(validate_review_item_key)
                .transpose()?;
            let visibility = opt_str(args, "visibility")?
                .map(|raw| ReviewVisibility::parse(raw).ok_or(bad_args("Geçersiz görünürlük.")))
                .transpose()?;
            let min_rating = opt_int(args, spec, "min_rating")?;
            let sort = opt_str(args, "sort")?
                .map(|raw| ReviewSort::parse(raw).ok_or(bad_args("Geçersiz sıralama.")))
                .transpose()?;
            let limit = opt_int(args, spec, "limit")?;
            let cursor = opt_cursor(args)?;
            match item_key {
                Some(key) => {
                    let kind = kind.ok_or(bad_args("item_key ile birlikte kind zorunludur."))?;
                    if visibility.is_some()
                        || min_rating.is_some()
                        || sort.is_some()
                        || limit.is_some()
                        || cursor.is_some()
                    {
                        return Err(bad_args("item_key ile liste filtreleri birleştirilemez."));
                    }
                    Ok(ToolCall::ReviewGet {
                        kind,
                        item_key: key,
                    })
                }
                None => Ok(ToolCall::ReviewList {
                    kind,
                    visibility,
                    min_rating,
                    sort,
                    limit,
                    cursor,
                }),
            }
        }
        _ => Err(ToolDispatchError::Rpc(-32601, "Bilinmeyen araç.")),
    }
}

fn build_query(pairs: &[(&str, String)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

impl ToolCall {
    fn endpoint(&self) -> (String, bool) {
        match self {
            Self::Status => ("/v1/status".to_owned(), false),
            Self::Now => ("/v1/now".to_owned(), false),
            Self::Timeline {
                start,
                end,
                event_type,
                limit,
                cursor,
            } => {
                let mut pairs = Vec::new();
                if let Some(s) = start {
                    pairs.push(("start", s.timestamp()));
                }
                if let Some(e) = end {
                    pairs.push(("end", e.timestamp()));
                }
                if let Some(t) = event_type {
                    pairs.push(("type", t.clone()));
                }
                if let Some(l) = limit {
                    pairs.push(("limit", l.to_string()));
                }
                if let Some(c) = cursor {
                    pairs.push(("cursor", c.clone()));
                }
                let path = if pairs.is_empty() {
                    "/v1/timeline".to_owned()
                } else {
                    format!("/v1/timeline?{}", build_query(&pairs))
                };
                (path, false)
            }
            Self::Summary { year, month, limit } => {
                let mut pairs = vec![("year", year.to_string())];
                if let Some(m) = month {
                    pairs.push(("month", m.to_string()));
                }
                if let Some(l) = limit {
                    pairs.push(("limit", l.to_string()));
                }
                (format!("/v1/summary?{}", build_query(&pairs)), true)
            }
            Self::StatsTop { kind, range, limit } => {
                let mut pairs = vec![("kind", kind.clone())];
                match range {
                    StatsRange::Period(p) => pairs.push(("period", p.clone())),
                    StatsRange::Days { start, end } => {
                        pairs.push(("start", start.clone()));
                        pairs.push(("end", end.clone()));
                    }
                }
                if let Some(l) = limit {
                    pairs.push(("limit", l.to_string()));
                }
                (format!("/v1/stats/top?{}", build_query(&pairs)), true)
            }
            Self::Wrapped { year } => (format!("/v1/wrapped/{year:04}"), true),
            Self::Search { query, kind, limit } => {
                let mut pairs = vec![("q", query.clone())];
                if let Some(k) = kind {
                    pairs.push(("kind", k.as_str().to_owned()));
                }
                if let Some(l) = limit {
                    pairs.push(("limit", l.to_string()));
                }
                (format!("/v1/search?{}", build_query(&pairs)), false)
            }
            Self::Media { id, section } => {
                let encoded = quote(id);
                let path = match section {
                    MediaSection::Detail => format!("/v1/media/{encoded}"),
                    MediaSection::Children { season: None } => {
                        format!("/v1/media/{encoded}/children")
                    }
                    MediaSection::Children { season: Some(s) } => {
                        format!("/v1/media/{encoded}/children?season={s}")
                    }
                    MediaSection::History { limit, cursor } => {
                        let mut pairs = Vec::new();
                        if let Some(l) = limit {
                            pairs.push(("limit", l.to_string()));
                        }
                        if let Some(c) = cursor {
                            pairs.push(("cursor", c.clone()));
                        }
                        if pairs.is_empty() {
                            format!("/v1/media/{encoded}/history")
                        } else {
                            format!("/v1/media/{encoded}/history?{}", build_query(&pairs))
                        }
                    }
                };
                (path, false)
            }
            Self::ReviewGet { kind, item_key } => (
                format!("/v1/reviews/{}/{}", kind.name(), quote(item_key)),
                false,
            ),
            Self::ReviewList {
                kind,
                visibility,
                min_rating,
                sort,
                limit,
                cursor,
            } => {
                let mut pairs = Vec::new();
                if let Some(k) = kind {
                    pairs.push(("kind", k.name().to_owned()));
                }
                if let Some(v) = visibility {
                    pairs.push(("visibility", v.name().to_owned()));
                }
                if let Some(r) = min_rating {
                    pairs.push(("min_rating", r.to_string()));
                }
                if let Some(s) = sort {
                    pairs.push(("sort", s.name().to_owned()));
                }
                if let Some(l) = limit {
                    pairs.push(("limit", l.to_string()));
                }
                if let Some(c) = cursor {
                    pairs.push(("cursor", c.clone()));
                }
                let path = if pairs.is_empty() {
                    "/v1/reviews".to_owned()
                } else {
                    format!("/v1/reviews?{}", build_query(&pairs))
                };
                (path, false)
            }
        }
    }
}

pub(crate) fn dispatch_tool<C: McpClient>(
    name: &str,
    args: &Map<String, Value>,
    client: &C,
) -> Result<String, ToolDispatchError> {
    let call = parse_tool_call(name, args)?;
    let (path, allow_job_poll) = call.endpoint();
    call_api(client, &path, allow_job_poll).map_err(ToolDispatchError::Tool)
}
