//! `kapi mcp [--url URL] [--token-env VAR | --token-file FILE]`:
//! view-scoped, read-only stdio JSON-RPC 2.0 MCP server.
//!
//! Security boundary:
//! - Never opens the raw vault directly; every query goes over HTTP to `kapi` using a
//!   view-scoped `read` bearer token, so the AI client sees only what that view allows.
//! - The bearer token is never accepted as a CLI argument (only environment variable or file).
//! - Non-loopback `http://` targets are refused (only loopback `http://` or `https://`).
//! - Fixed, secret-free Turkish error messages; raw HTTP error bodies, URLs, and tokens never
//!   appear in MCP responses or stderr output.
use crate::cli_parse::McpArgs;
use crate::sync_push::parse_target;
use crate::{CliError, Env, Outcome, VERSION};
use kapi_model::{valid_day, EventType, Utc, Zone};
use kapi_sources::http::{literal_host_blocked, NoBlockedTargets, IO_TIMEOUT};
use kapi_store::stats::{top_kind, Period};
use kapi_store::summaries::ALL_RANKS;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use url::{form_urlencoded, Url};

pub const DEFAULT_URL: &str = "http://127.0.0.1:8765";
pub const DEFAULT_TOKEN_ENV: &str = "KAPI_MCP_TOKEN";

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL_VERSION: &str = "2025-03-26";

/// Maximum size of one JSON-RPC request line read from stdin.
const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum size of a token file on disk.
const MAX_TOKEN_FILE_BYTES: u64 = 4096;
/// Maximum length of a bearer token value.
const MAX_TOKEN_LEN: usize = 512;
/// Maximum HTTP response body size accepted from the kapi API (4 MiB).
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
/// Total per-request HTTP timeout.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum number of polls for `202 pending` summary/stats/wrapped jobs.
const MAX_JOB_POLLS: usize = 40;
/// Default delay between `202 pending` job polls.
const JOB_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Maximum length of an opaque pagination cursor.
const MAX_CURSOR_LEN: usize = 8192;

/// Response from the kapi HTTP API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiReply {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<u64>,
}

/// Transport-level failure; never carries URLs, headers, tokens, or bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientError {
    Network,
    Timeout,
    ReplyTooLarge,
    InvalidEncoding,
    InvalidUrl,
}

/// Read-only HTTP client abstraction injected into [`serve_stdio`] for unit and integration tests.
pub trait McpClient {
    /// Performs an authenticated read-only `GET` to a relative API path (with optional query).
    fn get(&self, path_and_query: &str) -> Result<ApiReply, ClientError>;

    /// Waits between `202 pending` polls; tests override this to avoid real wall-clock sleeps.
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Validates `--url`: only loopback `http://` or `https://` without credentials, query,
/// fragment, or blocked metadata/link-local addresses.
pub fn validate_mcp_url(text: &str) -> Result<Url, String> {
    let url = parse_target(text).ok_or_else(|| {
        "Geçersiz --url: yalnız loopback http:// veya https:// adresleri kabul edilir.".to_owned()
    })?;
    if literal_host_blocked(&url) {
        return Err(
            "Geçersiz --url: engellenen ağ adresine (metadata/link-local) bağlanılamaz.".to_owned(),
        );
    }
    Ok(url)
}

fn validate_token_value(raw: &str) -> Result<String, CliError> {
    let token = raw.trim();
    if token.is_empty()
        || token.len() > MAX_TOKEN_LEN
        || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(CliError::new(
            "Geçersiz erişim belirteci: boş veya geçersiz karakter içeriyor.",
        ));
    }
    Ok(token.to_owned())
}

fn read_token_file(path: &Path) -> Result<String, CliError> {
    let meta = path
        .symlink_metadata()
        .map_err(|_| CliError::new("Belirteç dosyası okunamadı."))?;
    if !meta.is_file() || meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err(CliError::new(
            "Belirteç dosyası normal ve küçük bir dosya olmalı (sembolik bağ reddedilir).",
        ));
    }
    let content =
        fs::read_to_string(path).map_err(|_| CliError::new("Belirteç dosyası okunamadı."))?;
    validate_token_value(&content)
}

fn resolve_token(args: &McpArgs) -> Result<String, CliError> {
    if args.token_env.is_some() && args.token_file.is_some() {
        return Err(CliError::new(
            "--token-env ve --token-file birlikte kullanılamaz.",
        ));
    }
    if let Some(path) = &args.token_file {
        return read_token_file(path);
    }
    let var_name = args.token_env.as_deref().unwrap_or(DEFAULT_TOKEN_ENV);
    if var_name.is_empty() || var_name.contains('=') || var_name.contains('\0') {
        return Err(CliError::new("Geçersiz --token-env ortam değişkeni adı."));
    }
    let value = std::env::var(var_name).map_err(|_| {
        CliError(format!(
            "Erişim belirteci bulunamadı: {var_name} ortam değişkeni tanımlı değil."
        ))
    })?;
    validate_token_value(&value)
}

/// Hardened HTTP client talking to one kapi API server with a view-scoped bearer token.
pub struct HttpMcpClient {
    base_url: Url,
    token: String,
    client: reqwest::Client,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for HttpMcpClient {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl HttpMcpClient {
    pub fn new(base_url: Url, token: String) -> Result<Self, String> {
        let client = kapi_sources::tls::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(IO_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .dns_resolver(Arc::new(NoBlockedTargets))
            .build()
            .map_err(|_| "HTTP istemcisi başlatılamadı.".to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Çalışma zamanı başlatılamadı.".to_string())?;
        Ok(Self {
            base_url,
            token,
            client,
            runtime: Some(runtime),
        })
    }

    fn endpoint(&self, path_and_query: &str) -> Result<Url, ClientError> {
        let (path_tail, query) = match path_and_query.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path_and_query, None),
        };
        if !path_tail.starts_with('/') || path_tail.contains("..") {
            return Err(ClientError::InvalidUrl);
        }
        let mut url = self.base_url.clone();
        let joined = format!("{}{}", url.path().trim_end_matches('/'), path_tail);
        url.set_path(&joined);
        url.set_query(query);
        if literal_host_blocked(&url) {
            return Err(ClientError::InvalidUrl);
        }
        Ok(url)
    }

    async fn fetch(&self, url: Url) -> Result<ApiReply, ClientError> {
        let mut response = self
            .client
            .get(url.as_str())
            .header("authorization", format!("Bearer {}", self.token))
            .header("accept", "application/json")
            .header("accept-encoding", "identity")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    ClientError::Timeout
                } else {
                    ClientError::Network
                }
            })?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        if header("content-encoding").is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity")) {
            return Err(ClientError::InvalidEncoding);
        }
        if header("content-length")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .is_some_and(|n| n > MAX_REPLY_BYTES)
        {
            return Err(ClientError::ReplyTooLarge);
        }
        let retry_after = header("retry-after").and_then(|v| v.trim().parse::<u64>().ok());
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ClientError::Network)? {
            if data.len() + chunk.len() > MAX_REPLY_BYTES {
                return Err(ClientError::ReplyTooLarge);
            }
            data.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(data).map_err(|_| ClientError::InvalidEncoding)?;
        Ok(ApiReply {
            status,
            body,
            retry_after,
        })
    }
}

impl McpClient for HttpMcpClient {
    fn get(&self, path_and_query: &str) -> Result<ApiReply, ClientError> {
        let url = self.endpoint(path_and_query)?;
        let runtime = self.runtime.as_ref().ok_or(ClientError::Network)?;
        runtime.block_on(self.fetch(url))
    }
}

/// Entry point for `kapi mcp ...`.
pub(crate) fn run(args: &McpArgs, env: &mut Env) -> Outcome {
    let raw_url = args.url.as_deref().unwrap_or(DEFAULT_URL);
    let url = validate_mcp_url(raw_url).map_err(CliError)?;
    let token = resolve_token(args)?;
    let client = HttpMcpClient::new(url, token).map_err(CliError)?;
    let stdin = io::stdin();
    serve_stdio(stdin.lock(), env.out.as_mut(), &client)
        .map_err(|_| CliError::new("MCP akışı okunamadı veya yazılamadı."))
}

enum LineRead {
    Eof,
    Line(String),
    TooLong,
}

fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(LineRead::Eof);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !too_long {
                if buf.len() + pos <= MAX_LINE_BYTES {
                    buf.extend_from_slice(&available[..pos]);
                } else {
                    too_long = true;
                }
            }
            reader.consume(pos + 1);
            break;
        }
        let len = available.len();
        if !too_long {
            if buf.len() + len <= MAX_LINE_BYTES {
                buf.extend_from_slice(available);
            } else {
                too_long = true;
                buf.clear();
            }
        }
        reader.consume(len);
    }
    if too_long {
        return Ok(LineRead::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(LineRead::Line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8"))
}

fn write_json_line<W: Write + ?Sized>(writer: &mut W, value: &Value) -> io::Result<()> {
    let encoded =
        serde_json::to_string(value).map_err(|_| io::Error::other("json serialization failed"))?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_ok(json_body: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": json_body,
            }
        ],
        "isError": false,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message,
            }
        ],
        "isError": true,
    })
}

fn tools_schema() -> Value {
    let event_types: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
    let read_only = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false,
    });
    json!({
        "tools": [
            {
                "name": "kapi_status",
                "description": "kapi sunucusunun ve görünümün izin verdiği durum bilgisini döner (GET /v1/status).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            },
            {
                "name": "kapi_now",
                "description": "Görünümün izin verdiği anlık dinleme, izleme, uygulama ve oyun durumunu döner (GET /v1/now).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            },
            {
                "name": "kapi_timeline",
                "description": "Görünüm filtresiyle olay zaman çizelgesini sorgular (GET /v1/timeline).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "start": {
                            "type": "string",
                            "description": "Başlangıç zamanı (RFC3339 / ISO-8601, saat dilimli, örn. 2026-01-01T00:00:00Z)."
                        },
                        "end": {
                            "type": "string",
                            "description": "Bitiş zamanı, hariç (RFC3339 / ISO-8601, saat dilimli)."
                        },
                        "type": {
                            "type": "string",
                            "description": format!("Virgülle ayrılmış olay türü filtresi: {}.", event_types.join(", "))
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 500,
                            "description": "Döndürülecek en fazla olay sayısı (1-500)."
                        },
                        "cursor": {
                            "type": "string",
                            "description": "Önceki sayfadan gelen sonraki sayfa imleci."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "kapi_summary",
                "description": "Belirli yıl veya ay için görünüm filtreli kasa özetini döner (GET /v1/summary).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "required": ["year"],
                    "properties": {
                        "year": {
                            "type": "integer",
                            "minimum": 1970,
                            "maximum": 9998,
                            "description": "Özet yılı (1970-9998)."
                        },
                        "month": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 12,
                            "description": "İsteğe bağlı ay (1-12)."
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 20,
                            "description": "Her sıralamadaki en fazla öğe sayısı (1-20)."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "kapi_stats_top",
                "description": "Belirli sıralama türü için en çok listesini döner (GET /v1/stats/top).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "required": ["kind"],
                    "properties": {
                        "kind": {
                            "type": "string",
                            "enum": ALL_RANKS,
                            "description": "Sıralama türü (artists, tracks, apps, domains, games, vb.)."
                        },
                        "start": {
                            "type": "string",
                            "description": "Başlangıç günü (YYYY-AA-GG; end ile birlikte kullanılır)."
                        },
                        "end": {
                            "type": "string",
                            "description": "Bitiş günü, hariç (YYYY-AA-GG; start ile birlikte kullanılır)."
                        },
                        "period": {
                            "type": "string",
                            "description": "Dönem anahtarı (all, YYYY, YYYY-MM, YYYY-Www, YYYY-MM-DD; start/end ile birlikte kullanılamaz)."
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 100,
                            "description": "Döndürülecek en fazla öğe sayısı (1-100)."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "kapi_wrapped",
                "description": "Belirli yıl için yıllık özet belgesini döner (GET /v1/wrapped/{year}).",
                "annotations": read_only,
                "inputSchema": {
                    "type": "object",
                    "required": ["year"],
                    "properties": {
                        "year": {
                            "type": "integer",
                            "minimum": 1970,
                            "maximum": 9998,
                            "description": "Yıllık özet yılı (1970-9998)."
                        }
                    },
                    "additionalProperties": false
                }
            }
        ]
    })
}

enum ToolDispatchError {
    Rpc(i64, &'static str),
    Tool(&'static str),
}

fn reject_unknown_keys(
    args: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), ToolDispatchError> {
    if args.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(ToolDispatchError::Rpc(-32602, "Bilinmeyen araç argümanı."));
    }
    Ok(())
}

fn opt_str<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ToolDispatchError::Rpc(
            -32602,
            "Argüman metin türünde olmalı.",
        )),
    }
}

fn opt_int(
    args: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
) -> Result<Option<i64>, ToolDispatchError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_i64()
                .ok_or(ToolDispatchError::Rpc(-32602, "Argüman tam sayı olmalı."))?;
            if !(min..=max).contains(&n) {
                return Err(ToolDispatchError::Rpc(
                    -32602,
                    "Sayısal argüman izin verilen aralık dışında.",
                ));
            }
            Ok(Some(n))
        }
    }
}

fn req_int(
    args: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
) -> Result<i64, ToolDispatchError> {
    opt_int(args, key, min, max)?.ok_or(ToolDispatchError::Rpc(
        -32602,
        "Zorunlu sayısal argüman eksik.",
    ))
}

fn map_client_error(err: ClientError) -> &'static str {
    match err {
        ClientError::Timeout => "kapi sunucusu zaman aşımına uğradı.",
        ClientError::Network => "kapi sunucusuna bağlanılamadı.",
        ClientError::ReplyTooLarge => "kapi yanıtı boyut sınırını aştı.",
        ClientError::InvalidEncoding | ClientError::InvalidUrl => {
            "kapi sunucusundan geçersiz yanıt alındı."
        }
    }
}

fn map_http_error(status: u16) -> &'static str {
    match status {
        400 => "kapi sunucusu sorgu parametrelerini geçersiz buldu.",
        401 => "Kimlik doğrulama başarısız: erişim belirteci geçersiz veya iptal edilmiş.",
        403 => "Erişim reddedildi: belirteç görünümü veya kapsamı bu sorguya izin vermiyor.",
        404 => "İstenen kaynak veya iş bulunamadı.",
        409 => "Özet işi geçersiz oldu (kasa kilitlenmiş veya görünüm değişmiş olabilir).",
        422 => "Sorgu bütçesi aşıldı; tarih aralığını veya limiti daralt.",
        429 => "Sunucu şu an meşgul; biraz sonra tekrar dene.",
        503 => "kapi kasası şu an kilitli veya hazır değil.",
        _ => "kapi sunucusu isteği tamamlayamadı.",
    }
}

fn validated_json_body(body: &str) -> Result<String, ToolDispatchError> {
    let parsed: Value = serde_json::from_str(body)
        .map_err(|_| ToolDispatchError::Tool("kapi sunucusundan geçersiz JSON yanıtı alındı."))?;
    serde_json::to_string(&parsed)
        .map_err(|_| ToolDispatchError::Tool("kapi yanıtı serileştirilemedi."))
}

fn valid_job_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn call_api<C: McpClient>(
    client: &C,
    path_and_query: &str,
    allow_job_poll: bool,
) -> Result<String, ToolDispatchError> {
    let first = client
        .get(path_and_query)
        .map_err(|e| ToolDispatchError::Tool(map_client_error(e)))?;
    if first.status == 200 {
        return validated_json_body(&first.body);
    }
    if !(allow_job_poll && first.status == 202) {
        return Err(ToolDispatchError::Tool(map_http_error(first.status)));
    }
    let pending: Value = serde_json::from_str(&first.body)
        .map_err(|_| ToolDispatchError::Tool("kapi sunucusundan geçersiz iş yanıtı alındı."))?;
    let job_id = pending
        .get("job_id")
        .and_then(Value::as_str)
        .filter(|id| valid_job_id(id))
        .ok_or(ToolDispatchError::Tool(
            "kapi sunucusundan geçersiz iş kimliği alındı.",
        ))?
        .to_owned();

    let poll_path = format!("/v1/summary/jobs/{job_id}");
    let mut last_status = 202u16;
    let mut next_delay = first
        .retry_after
        .map(|s| Duration::from_secs(s.clamp(1, 5)))
        .unwrap_or(JOB_POLL_INTERVAL);

    for _ in 0..MAX_JOB_POLLS {
        client.sleep(next_delay);
        let reply = client
            .get(&poll_path)
            .map_err(|e| ToolDispatchError::Tool(map_client_error(e)))?;
        last_status = reply.status;
        match reply.status {
            200 => return validated_json_body(&reply.body),
            202 => {
                next_delay = reply
                    .retry_after
                    .map(|s| Duration::from_secs(s.clamp(1, 5)))
                    .unwrap_or(JOB_POLL_INTERVAL);
            }
            429 => {
                next_delay = Duration::from_secs(reply.retry_after.unwrap_or(1).clamp(1, 5));
            }
            status => return Err(ToolDispatchError::Tool(map_http_error(status))),
        }
    }
    if last_status == 429 {
        Err(ToolDispatchError::Tool(map_http_error(429)))
    } else {
        Err(ToolDispatchError::Tool(
            "Özet işi zaman aşımına uğradı; daha sonra tekrar dene.",
        ))
    }
}

fn build_query(pairs: &[(&str, String)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn dispatch_tool<C: McpClient>(
    name: &str,
    args: &Map<String, Value>,
    client: &C,
) -> Result<String, ToolDispatchError> {
    match name {
        "kapi_status" => {
            reject_unknown_keys(args, &[])?;
            call_api(client, "/v1/status", false)
        }
        "kapi_now" => {
            reject_unknown_keys(args, &[])?;
            call_api(client, "/v1/now", false)
        }
        "kapi_timeline" => {
            reject_unknown_keys(args, &["start", "end", "type", "limit", "cursor"])?;
            let start = opt_str(args, "start")?
                .map(|s| {
                    Utc::parse(s).map_err(|_| {
                        ToolDispatchError::Rpc(-32602, "start saat dilimli ISO-8601 zamanı olmalı.")
                    })
                })
                .transpose()?;
            let end = opt_str(args, "end")?
                .map(|s| {
                    Utc::parse(s).map_err(|_| {
                        ToolDispatchError::Rpc(-32602, "end saat dilimli ISO-8601 zamanı olmalı.")
                    })
                })
                .transpose()?;
            if let (Some(a), Some(b)) = (start, end) {
                if a >= b {
                    return Err(ToolDispatchError::Rpc(
                        -32602,
                        "start değeri end değerinden önce olmalı.",
                    ));
                }
            }
            let event_type = match opt_str(args, "type")? {
                None => None,
                Some(raw) => {
                    if raw.is_empty() {
                        return Err(ToolDispatchError::Rpc(-32602, "Geçersiz olay türü."));
                    }
                    let mut validated = Vec::new();
                    for part in raw.split(',') {
                        let parsed = EventType::parse(part)
                            .ok_or(ToolDispatchError::Rpc(-32602, "Geçersiz olay türü."))?;
                        validated.push(parsed.as_str());
                    }
                    Some(validated.join(","))
                }
            };
            let limit = opt_int(args, "limit", 1, 500)?;
            let cursor = match opt_str(args, "cursor")? {
                None => None,
                Some(c) if !c.is_empty() && c.chars().count() <= MAX_CURSOR_LEN => {
                    Some(c.to_owned())
                }
                Some(_) => return Err(ToolDispatchError::Rpc(-32602, "Geçersiz cursor.")),
            };

            let mut pairs = Vec::new();
            if let Some(s) = start {
                pairs.push(("start", s.timestamp()));
            }
            if let Some(e) = end {
                pairs.push(("end", e.timestamp()));
            }
            if let Some(t) = event_type {
                pairs.push(("type", t));
            }
            if let Some(l) = limit {
                pairs.push(("limit", l.to_string()));
            }
            if let Some(c) = cursor {
                pairs.push(("cursor", c));
            }
            let path = if pairs.is_empty() {
                "/v1/timeline".to_owned()
            } else {
                format!("/v1/timeline?{}", build_query(&pairs))
            };
            call_api(client, &path, false)
        }
        "kapi_summary" => {
            reject_unknown_keys(args, &["year", "month", "limit"])?;
            let year = req_int(args, "year", 1970, 9998)?;
            let month = opt_int(args, "month", 1, 12)?;
            let limit = opt_int(args, "limit", 1, 20)?;
            let mut pairs = vec![("year", year.to_string())];
            if let Some(m) = month {
                pairs.push(("month", m.to_string()));
            }
            if let Some(l) = limit {
                pairs.push(("limit", l.to_string()));
            }
            let path = format!("/v1/summary?{}", build_query(&pairs));
            call_api(client, &path, true)
        }
        "kapi_stats_top" => {
            reject_unknown_keys(args, &["kind", "start", "end", "period", "limit"])?;
            let kind = opt_str(args, "kind")?
                .filter(|k| top_kind(k).is_some())
                .ok_or(ToolDispatchError::Rpc(
                    -32602,
                    "kind geçerli bir sıralama türü olmalı.",
                ))?;
            let start = opt_str(args, "start")?;
            let end = opt_str(args, "end")?;
            let period = opt_str(args, "period")?;
            let limit = opt_int(args, "limit", 1, 100)?;

            let mut pairs = vec![("kind", kind.to_owned())];
            match (period, start, end) {
                (Some(p), None, None) => {
                    if p != "all" && Period::parse(p, &Zone::utc()).is_err() {
                        return Err(ToolDispatchError::Rpc(-32602, "Geçersiz period değeri."));
                    }
                    pairs.push(("period", p.to_owned()));
                }
                (None, Some(s), Some(e)) => {
                    let s_day = valid_day(s).map_err(|_| {
                        ToolDispatchError::Rpc(-32602, "start YYYY-AA-GG biçiminde olmalı.")
                    })?;
                    let e_day = valid_day(e).map_err(|_| {
                        ToolDispatchError::Rpc(-32602, "end YYYY-AA-GG biçiminde olmalı.")
                    })?;
                    if s_day >= e_day {
                        return Err(ToolDispatchError::Rpc(
                            -32602,
                            "start günü end gününden önce olmalı.",
                        ));
                    }
                    pairs.push(("start", s.to_owned()));
                    pairs.push(("end", e.to_owned()));
                }
                (None, None, None) => {
                    pairs.push(("period", "all".to_owned()));
                }
                _ => {
                    return Err(ToolDispatchError::Rpc(
                        -32602,
                        "start ve end birlikte verilmeli ve period ile birleştirilemez.",
                    ));
                }
            }
            if let Some(l) = limit {
                pairs.push(("limit", l.to_string()));
            }
            let path = format!("/v1/stats/top?{}", build_query(&pairs));
            call_api(client, &path, true)
        }
        "kapi_wrapped" => {
            reject_unknown_keys(args, &["year"])?;
            let year = req_int(args, "year", 1970, 9998)?;
            let path = format!("/v1/wrapped/{year:04}");
            call_api(client, &path, true)
        }
        _ => Err(ToolDispatchError::Rpc(-32601, "Bilinmeyen araç.")),
    }
}

fn handle_initialize(params: Option<&Value>) -> Result<Value, (i64, &'static str)> {
    let requested = match params {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => match map.get("protocolVersion") {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) => Some(v.as_str()),
            Some(_) => return Err((-32602, "protocolVersion metin olmalı.")),
        },
        Some(_) => return Err((-32602, "Geçersiz initialize parametreleri.")),
    };
    let version = requested
        .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(LATEST_PROTOCOL_VERSION);
    Ok(json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "kapi-mcp",
            "version": VERSION,
        }
    }))
}

fn handle_tools_call<C: McpClient>(
    params: Option<&Value>,
    client: &C,
) -> Result<Value, (i64, &'static str)> {
    let Some(Value::Object(map)) = params else {
        return Err((-32602, "tools/call parametreleri JSON nesnesi olmalı."));
    };
    let Some(name) = map.get("name").and_then(Value::as_str) else {
        return Err((
            -32602,
            "tools/call için geçerli bir araç adı (name) gerekir.",
        ));
    };
    let empty = Map::new();
    let arguments = match map.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(obj)) => obj,
        Some(_) => return Err((-32602, "arguments bir JSON nesnesi olmalı.")),
    };
    match dispatch_tool(name, arguments, client) {
        Ok(json_body) => Ok(tool_ok(json_body)),
        Err(ToolDispatchError::Tool(msg)) => Ok(tool_error(msg)),
        Err(ToolDispatchError::Rpc(code, msg)) => Err((code, msg)),
    }
}

fn handle_message<C: McpClient>(raw: &str, client: &C) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return Some(rpc_error(Value::Null, -32700, "Geçersiz JSON.")),
    };
    let Some(obj) = parsed.as_object() else {
        return Some(rpc_error(Value::Null, -32600, "Geçersiz JSON-RPC isteği."));
    };

    let has_id = obj.contains_key("id");
    let id = match obj.get("id") {
        None => Value::Null,
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => v.clone(),
        Some(_) => {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Geçersiz JSON-RPC istek kimliği.",
            ));
        }
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return has_id
            .then(|| rpc_error(id, -32600, "jsonrpc alanı \"2.0\" olmalı."))
            .or_else(|| {
                Some(rpc_error(
                    Value::Null,
                    -32600,
                    "jsonrpc alanı \"2.0\" olmalı.",
                ))
            });
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(rpc_error(
            if has_id { id } else { Value::Null },
            -32600,
            "method alanı gerekli.",
        ));
    };

    // Notifications (no `id` field) never receive a JSON-RPC response.
    if !has_id {
        return None;
    }

    let params = obj.get("params");
    let outcome = match method {
        "initialize" => handle_initialize(params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools_schema()),
        "tools/call" => handle_tools_call(params, client),
        _ => Err((-32601, "Bilinmeyen yöntem.")),
    };
    Some(match outcome {
        Ok(result) => rpc_result(id, result),
        Err((code, message)) => rpc_error(id, code, message),
    })
}

/// Runs the line-delimited JSON-RPC 2.0 MCP loop until `reader` hits EOF.
pub fn serve_stdio<R: BufRead, W: Write + ?Sized, C: McpClient>(
    mut reader: R,
    writer: &mut W,
    client: &C,
) -> io::Result<()> {
    loop {
        let line = match read_bounded_line(&mut reader)? {
            LineRead::Eof => return Ok(()),
            LineRead::TooLong => {
                write_json_line(
                    writer,
                    &rpc_error(Value::Null, -32700, "İstek satırı boyut sınırını aştı."),
                )?;
                continue;
            }
            LineRead::Line(line) => line,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reply) = handle_message(trimmed, client) {
            write_json_line(writer, &reply)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Cursor;

    struct FakeClient {
        replies: RefCell<VecDeque<Result<ApiReply, ClientError>>>,
        requests: RefCell<Vec<String>>,
        sleeps: RefCell<Vec<Duration>>,
    }

    impl FakeClient {
        fn new(replies: Vec<Result<ApiReply, ClientError>>) -> Self {
            Self {
                replies: RefCell::new(replies.into()),
                requests: RefCell::new(Vec::new()),
                sleeps: RefCell::new(Vec::new()),
            }
        }
        fn requests(&self) -> Vec<String> {
            self.requests.borrow().clone()
        }
        fn sleep_count(&self) -> usize {
            self.sleeps.borrow().len()
        }
    }

    impl McpClient for FakeClient {
        fn get(&self, path_and_query: &str) -> Result<ApiReply, ClientError> {
            self.requests.borrow_mut().push(path_and_query.to_owned());
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(ClientError::Network))
        }
        fn sleep(&self, duration: Duration) {
            self.sleeps.borrow_mut().push(duration);
        }
    }

    fn ok_reply(value: Value) -> Result<ApiReply, ClientError> {
        Ok(ApiReply {
            status: 200,
            body: value.to_string(),
            retry_after: None,
        })
    }

    fn run_session(lines: &[&str], client: &FakeClient) -> Vec<Value> {
        let input = format!("{}\n", lines.join("\n"));
        let mut out = Vec::new();
        serve_stdio(Cursor::new(input.as_bytes()), &mut out, client).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn url_validation_allows_https_and_loopback_http_only() {
        for good in [
            "http://127.0.0.1:8765",
            "http://localhost:8765",
            "http://[::1]:8765",
            "https://kapi.example.org",
            "https://kapi.example.org:8443/prefix",
        ] {
            assert!(validate_mcp_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://kapi.example.org",
            "http://192.168.1.50:8765",
            "http://0.0.0.0:8765",
            "https://169.254.169.254",
            "https://user:pass@kapi.example.org",
            "https://kapi.example.org?token=abc",
            "ftp://127.0.0.1:8765",
            "",
        ] {
            assert!(validate_mcp_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn initialize_notifications_ping_and_tools_list() {
        let client = FakeClient::new(vec![]);
        let responses = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            ],
            &client,
        );
        assert_eq!(responses.len(), 3, "notification must produce no response");
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(responses[0]["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(responses[0]["result"]["serverInfo"]["name"], "kapi-mcp");
        assert_eq!(responses[0]["result"]["serverInfo"]["version"], VERSION);

        assert_eq!(responses[1]["id"], 2);
        assert_eq!(responses[1]["result"], json!({}));

        let tools = responses[2]["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "kapi_status",
                "kapi_now",
                "kapi_timeline",
                "kapi_summary",
                "kapi_stats_top",
                "kapi_wrapped",
            ]
        );
    }

    #[test]
    fn every_tool_calls_its_expected_endpoint_and_polls_202_jobs() {
        let client = FakeClient::new(vec![
            ok_reply(json!({"kapi": {"locked": false}, "sources": {}})),
            ok_reply(json!({"listening": null, "watching": null, "app": null, "game": null})),
            ok_reply(json!({"items": [], "next_cursor": null})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-summary-1"}).to_string(),
                retry_after: None,
            }),
            ok_reply(json!({"year": 2026, "month": 3, "totals": {}})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-top-2"}).to_string(),
                retry_after: Some(1),
            }),
            ok_reply(json!({"kind": "artists", "items": []})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-wrap-3"}).to_string(),
                retry_after: None,
            }),
            ok_reply(json!({"year": 2025, "partial": false})),
        ]);
        let responses = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_status","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_now"}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"start":"2026-01-01T00:00:00Z","end":"2026-01-02T00:00:00Z","type":"listen,watch","limit":25}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":2026,"month":3,"limit":5}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"artists","start":"2026-01-01","end":"2026-02-01","limit":10}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_wrapped","arguments":{"year":2025}}}"#,
            ],
            &client,
        );
        assert_eq!(responses.len(), 6);
        for r in &responses {
            assert_eq!(r["result"]["isError"], false, "{r}");
            let text = r["result"]["content"][0]["text"].as_str().unwrap();
            assert!(serde_json::from_str::<Value>(text).is_ok(), "{text}");
        }
        assert_eq!(client.sleep_count(), 3);
        assert_eq!(
            client.requests(),
            vec![
                "/v1/status",
                "/v1/now",
                "/v1/timeline?start=2026-01-01T00%3A00%3A00.000000Z&end=2026-01-02T00%3A00%3A00.000000Z&type=listen%2Cwatch&limit=25",
                "/v1/summary?year=2026&month=3&limit=5",
                "/v1/summary/jobs/job-summary-1",
                "/v1/stats/top?kind=artists&start=2026-01-01&end=2026-02-01&limit=10",
                "/v1/summary/jobs/job-top-2",
                "/v1/wrapped/2025",
                "/v1/summary/jobs/job-wrap-3",
            ]
        );
    }

    #[test]
    fn bad_json_unknown_methods_bad_args_and_api_errors_are_safe() {
        let secret_body = "Bearer kapi_SHOULD_NEVER_LEAK_1234567890";
        let client = FakeClient::new(vec![
            Ok(ApiReply {
                status: 401,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 403,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 404,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 503,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
        ]);
        let responses = run_session(
            &[
                "{not-json",
                r#"{"jsonrpc":"2.0","id":1,"method":"unknown/method"}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_delete_all","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":1900}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"limit":999}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_status","arguments":{"extra":1}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"kapi_status"}}"#,
            ],
            &client,
        );
        assert_eq!(responses[0]["error"]["code"], -32700);
        assert_eq!(responses[1]["error"]["code"], -32601);
        assert_eq!(responses[2]["error"]["code"], -32601);
        assert_eq!(responses[3]["error"]["code"], -32602);
        assert_eq!(responses[4]["error"]["code"], -32602);
        assert_eq!(responses[5]["error"]["code"], -32602);

        for response in &responses[6..=9] {
            assert_eq!(response["result"]["isError"], true, "{response}");
            let text = response["result"]["content"][0]["text"].as_str().unwrap();
            assert!(!text.contains("kapi_SHOULD_NEVER_LEAK"), "{text}");
        }
    }
}
