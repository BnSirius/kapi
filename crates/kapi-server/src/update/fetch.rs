//! Network transport for update manifests, signatures, and release archives.
use std::time::Duration;

/// Where the signed files live (the repository is public; "latest" redirects to the newest release).
pub const LATEST_BASE: &str = "https://github.com/BnSirius/kapi/releases/latest/download";
/// Release assets by tag (used by `apply`, which pins the version it verified).
pub const TAG_BASE: &str = "https://github.com/BnSirius/kapi/releases/download";
pub const MANIFEST_FILE: &str = "latest.json";
pub const SIGNATURE_FILE: &str = "latest.json.sig";

/// Upper bound of a release tarball (the real one is a few MiB).
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    Network,
    TooLarge,
}

pub trait Fetcher: Send + Sync {
    /// GET `url`; the body must not exceed `max_bytes` (otherwise `TooLarge`).
    fn get(&self, url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, FetchError>;
}

/// The real transport: reqwest with rustls, HTTPS only, at most 5 redirects, bounded body.
/// Runs on a short-lived thread with its own runtime, so it is safe to call from anywhere.
pub struct HttpsFetcher {
    https_only: bool,
}

impl HttpsFetcher {
    pub fn new() -> Self {
        Self { https_only: true }
    }

    /// Plain HTTP too: only for tests against a local server.
    pub fn insecure_for_tests() -> Self {
        Self { https_only: false }
    }
}

impl Default for HttpsFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher for HttpsFetcher {
    fn get(&self, url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, FetchError> {
        let url = url.to_owned();
        let https_only = self.https_only;
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| FetchError::Network)?;
            runtime.block_on(async move {
                let client = kapi_sources::tls::client_builder()
                    .https_only(https_only)
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(timeout)
                    .user_agent(concat!("kapi/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .map_err(|_| FetchError::Network)?;
                let mut response = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|_| FetchError::Network)?;
                if !response.status().is_success() {
                    return Err(FetchError::Network);
                }
                if response
                    .content_length()
                    .is_some_and(|len| len > max_bytes as u64)
                {
                    return Err(FetchError::TooLarge);
                }
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
                    if body.len() + chunk.len() > max_bytes {
                        return Err(FetchError::TooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(body)
            })
        })
        .join()
        .map_err(|_| FetchError::Network)?
    }
}
