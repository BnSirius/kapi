//! Credential resolution, hardened HTTP transport, response limits, and async job polling
//! for `kapi mcp`.
use crate::cli_parse::McpArgs;
use crate::sync_push::parse_target;
use crate::CliError;
use kapi_sources::http::{literal_host_blocked, NoBlockedTargets, IO_TIMEOUT};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

pub const DEFAULT_URL: &str = "http://127.0.0.1:8765";
pub const DEFAULT_TOKEN_ENV: &str = "KAPI_MCP_TOKEN";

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

/// Read-only HTTP client abstraction injected into [`crate::mcp::serve_stdio`] for unit and
/// integration tests.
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

fn validate_token_value(raw: &str) -> Result<Zeroizing<String>, CliError> {
    let token = raw.trim();
    if token.is_empty()
        || token.len() > MAX_TOKEN_LEN
        || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(CliError::new(
            "Geçersiz erişim belirteci: boş veya geçersiz karakter içeriyor.",
        ));
    }
    Ok(Zeroizing::new(token.to_owned()))
}

fn read_token_file(path: &Path) -> Result<Zeroizing<String>, CliError> {
    let unsafe_file = || {
        CliError::new(
            "Belirteç dosyası normal ve küçük bir dosya olmalı (sembolik bağ reddedilir).",
        )
    };
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = opts.open(path).map_err(|error| {
        #[cfg(unix)]
        if matches!(
            error.raw_os_error(),
            Some(libc::ELOOP | libc::ENXIO | libc::EISDIR)
        ) {
            return unsafe_file();
        }
        CliError::new("Belirteç dosyası okunamadı.")
    })?;
    let meta = file
        .metadata()
        .map_err(|_| CliError::new("Belirteç dosyası okunamadı."))?;
    if !meta.is_file() || meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err(unsafe_file());
    }
    let mut buf = Zeroizing::new(Vec::new());
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| CliError::new("Belirteç dosyası okunamadı."))?;
    if buf.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err(unsafe_file());
    }
    let content =
        std::str::from_utf8(&buf).map_err(|_| CliError::new("Belirteç dosyası okunamadı."))?;
    validate_token_value(content)
}

pub(crate) fn resolve_token(args: &McpArgs) -> Result<Zeroizing<String>, CliError> {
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
    let value = Zeroizing::new(std::env::var(var_name).map_err(|_| {
        CliError(format!(
            "Erişim belirteci bulunamadı: {var_name} ortam değişkeni tanımlı değil."
        ))
    })?);
    validate_token_value(&value)
}

fn content_encoding_is_identity(headers: &reqwest::header::HeaderMap) -> bool {
    for value in headers.get_all("content-encoding") {
        let Ok(text) = value.to_str() else {
            return false;
        };
        if !text.trim().eq_ignore_ascii_case("identity") {
            return false;
        }
    }
    true
}

/// Hardened HTTP client talking to one kapi API server with a view-scoped bearer token.
pub struct HttpMcpClient {
    base_url: Url,
    token: Zeroizing<String>,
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
    pub fn new(base_url: Url, token: impl Into<Zeroizing<String>>) -> Result<Self, String> {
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
            token: token.into(),
            client,
            runtime: Some(runtime),
        })
    }

    fn endpoint(&self, path_and_query: &str) -> Result<Url, ClientError> {
        let (path_tail, query) = match path_and_query.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path_and_query, None),
        };
        if !path_tail.starts_with('/') || path_tail.split('/').any(|seg| seg == "..") {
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
        let auth_header = Zeroizing::new(format!("Bearer {}", self.token.as_str()));
        let mut response = self
            .client
            .get(url.as_str())
            .header("authorization", auth_header.as_str())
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
        if !content_encoding_is_identity(response.headers()) {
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

fn validated_json_body(body: &str) -> Result<String, &'static str> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|_| "kapi sunucusundan geçersiz JSON yanıtı alındı.")?;
    serde_json::to_string(&parsed).map_err(|_| "kapi yanıtı serileştirilemedi.")
}

fn valid_job_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn call_api<C: McpClient>(
    client: &C,
    path_and_query: &str,
    allow_job_poll: bool,
) -> Result<String, &'static str> {
    let first = client.get(path_and_query).map_err(map_client_error)?;
    if first.status == 200 {
        return validated_json_body(&first.body);
    }
    if !(allow_job_poll && first.status == 202) {
        return Err(map_http_error(first.status));
    }
    let pending: Value = serde_json::from_str(&first.body)
        .map_err(|_| "kapi sunucusundan geçersiz iş yanıtı alındı.")?;
    let job_id = pending
        .get("job_id")
        .and_then(Value::as_str)
        .filter(|id| valid_job_id(id))
        .ok_or("kapi sunucusundan geçersiz iş kimliği alındı.")?
        .to_owned();

    let poll_path = format!("/v1/summary/jobs/{job_id}");
    let mut last_status = 202u16;
    let mut next_delay = first
        .retry_after
        .map(|s| Duration::from_secs(s.clamp(1, 5)))
        .unwrap_or(JOB_POLL_INTERVAL);

    for _ in 0..MAX_JOB_POLLS {
        client.sleep(next_delay);
        let reply = client.get(&poll_path).map_err(map_client_error)?;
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
            status => return Err(map_http_error(status)),
        }
    }
    if last_status == 429 {
        Err(map_http_error(429))
    } else {
        Err("Özet işi zaman aşımına uğradı; daha sonra tekrar dene.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, CONTENT_ENCODING};

    #[test]
    fn content_encoding_check_inspects_all_header_values() {
        let empty = HeaderMap::new();
        assert!(content_encoding_is_identity(&empty));

        let mut single = HeaderMap::new();
        single.append(CONTENT_ENCODING, HeaderValue::from_static(" Identity "));
        assert!(content_encoding_is_identity(&single));

        let mut multi_ok = HeaderMap::new();
        multi_ok.append(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        multi_ok.append(CONTENT_ENCODING, HeaderValue::from_static("IDENTITY"));
        assert!(content_encoding_is_identity(&multi_ok));

        let mut smuggled = HeaderMap::new();
        smuggled.append(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        smuggled.append(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(!content_encoding_is_identity(&smuggled));

        let mut non_utf8 = HeaderMap::new();
        non_utf8.append(CONTENT_ENCODING, HeaderValue::from_bytes(&[0xff]).unwrap());
        assert!(!content_encoding_is_identity(&non_utf8));
    }

    #[cfg(unix)]
    #[test]
    fn read_token_file_rejects_fifo_and_oversized_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("tok.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated path in a private tempdir.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert!(read_token_file(&fifo).is_err());

        let big = dir.path().join("big.tok");
        fs::write(&big, "a".repeat(MAX_TOKEN_FILE_BYTES as usize + 1)).unwrap();
        assert!(read_token_file(&big).is_err());
    }
}
