//! Network transport for update manifests, signatures, and release archives.
use std::sync::Arc;
use std::time::Duration;

/// Where the signed files live (the repository is public; "latest" redirects to the newest release).
pub const LATEST_BASE: &str = "https://github.com/BnSirius/kapi/releases/latest/download";
/// Release assets by tag (used by `apply`, which pins the version it verified).
pub const TAG_BASE: &str = "https://github.com/BnSirius/kapi/releases/download";
pub const MANIFEST_FILE: &str = "latest.json";
pub const SIGNATURE_FILE: &str = "latest.json.sig";

/// Hosts allowed for HTTPS redirects in production update fetches.
const ALLOWED_REDIRECT_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const MAX_REDIRECTS: usize = 5;

/// Upper bound of a release tarball (the real one is a few MiB).
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(300);

fn is_allowed_redirect(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| ALLOWED_REDIRECT_HOSTS.contains(&host))
}

fn redirect_policy(https_only: bool) -> reqwest::redirect::Policy {
    if !https_only {
        return reqwest::redirect::Policy::limited(MAX_REDIRECTS);
    }
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if is_allowed_redirect(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("redirect target not allowed")
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    Network,
    TooLarge,
}

pub trait Fetcher: Send + Sync {
    /// GET `url`; the body must not exceed `max_bytes` (otherwise `TooLarge`).
    fn get(&self, url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, FetchError>;
}

/// The real transport: reqwest with rustls, no proxy, HTTPS only, at most 5 allowlisted redirects,
/// bounded body. Runs on a short-lived thread with its own runtime, so it is safe to call from
/// anywhere.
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
                let mut builder = kapi_sources::tls::client_builder()
                    .no_proxy()
                    .https_only(https_only)
                    .redirect(redirect_policy(https_only))
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(timeout)
                    .user_agent(concat!("kapi/", env!("CARGO_PKG_VERSION")));
                if https_only {
                    builder = builder.dns_resolver(Arc::new(kapi_sources::http::NoBlockedTargets));
                }
                let client = builder.build().map_err(|_| FetchError::Network)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_redirects_allow_only_github_https_hosts() {
        for ok in [
            "https://github.com/BnSirius/kapi/releases/download/v0.2.0/latest.json",
            "https://objects.githubusercontent.com/github-production-release-asset/1",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1",
            "https://GITHUB.COM/BnSirius/kapi",
        ] {
            let url = reqwest::Url::parse(ok).unwrap();
            assert!(is_allowed_redirect(&url), "{ok}");
        }
        for bad in [
            "http://github.com/BnSirius/kapi",
            "https://evil.example/latest.json",
            "https://github.com.evil.example/latest.json",
            "https://raw.githubusercontent.com/BnSirius/kapi/main/latest.json",
            "https://169.254.169.254/latest/meta-data/",
            "https://127.0.0.1:8765/",
            "https://user@github.com/BnSirius/kapi",
            "https://github.com:8443/BnSirius/kapi",
        ] {
            let url = reqwest::Url::parse(bad).unwrap();
            assert!(!is_allowed_redirect(&url), "{bad}");
        }
    }
}
