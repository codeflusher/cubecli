//! Streaming downloads: `dest.part` → verify → atomic rename, with bounded
//! retries for transient failures (5xx, connection drops, mid-body decode
//! errors, truncated bodies surfacing as checksum mismatches).

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use url::Url;

use crate::error::{ProviderError, Result};

const MAX_ATTEMPTS: u32 = 3;

/// Download `url` to `dest`, verifying `checksum` when present. Writes to
/// `dest.part` first so a failed download never leaves a truncated file
/// where the server expects a complete one. Transient failures (network
/// drops, 5xx, decode errors) are retried; auth and 404s are not.
pub async fn download_to(
    client: &reqwest::Client,
    url: &Url,
    dest: &Path,
    checksum: Option<&cubecli_core::model::Checksum>,
    progress: &dyn cubecli_core::traits::ProgressReporter,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ProviderError::io(parent, e))?;
    }
    let part = dest.with_extension(format!("part{}", std::process::id()));

    for attempt in 1..=MAX_ATTEMPTS {
        let _ = tokio::fs::remove_file(&part).await; // stale partial from a prior attempt
        match download_attempt(client, url, dest, &part, checksum, progress).await {
            Ok(()) => return Ok(()),
            Err(e) if attempt < MAX_ATTEMPTS && retryable(&e) => {
                let wait = delay_for(&e, attempt);
                progress.message(&format!(
                    "download failed ({}), retrying in {wait:?} (attempt {}/{})",
                    e,
                    attempt + 1,
                    MAX_ATTEMPTS
                ));
                tokio::time::sleep(wait).await;
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        }
    }
    unreachable!("retry loop always returns or retries")
}

/// One full download pass: request → stream to `part` → verify → rename.
async fn download_attempt(
    client: &reqwest::Client,
    url: &Url,
    dest: &Path,
    part: &Path,
    checksum: Option<&cubecli_core::model::Checksum>,
    progress: &dyn cubecli_core::traits::ProgressReporter,
) -> Result<()> {
    let response = client
        .get(url.clone())
        .timeout(std::time::Duration::from_secs(30 * 60))
        .send()
        .await
        .map_err(|e| ProviderError::Http(e.to_string()))?;
    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_secs);
        return Err(ProviderError::RateLimited {
            service: crate::http::service_of(url.as_str()),
            retry_after,
        });
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(ProviderError::Auth {
            service: crate::http::service_of(url.as_str()),
        });
    }
    if !status.is_success() {
        return Err(ProviderError::Http(format!("GET {url} returned {status}")));
    }

    let total = response.content_length();
    progress.started(&dest.display().to_string(), total);

    let mut file = tokio::fs::File::create(part)
        .await
        .map_err(|e| ProviderError::io(part, e))?;
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| ProviderError::Http(e.to_string()))?;
        tokio::io::AsyncWriteExt::write_all(&mut file, &bytes)
            .await
            .map_err(|e| ProviderError::io(part, e))?;
        progress.progressed(bytes.len() as u64);
    }
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| ProviderError::io(part, e))?;
    drop(file);
    progress.finished(&dest.display().to_string());

    if let Some(expected) = checksum {
        let actual = tokio::task::spawn_blocking({
            let part = part.to_path_buf();
            let algorithm = expected.algorithm().to_string();
            move || crate::checksum::digest_file(&algorithm, &part)
        })
        .await
        .map_err(|e| ProviderError::Other(e.to_string()))??;
        if !expected.matches(&actual) {
            return Err(ProviderError::ChecksumMismatch {
                file: dest.display().to_string(),
                algorithm: expected.algorithm(),
                expected: expected.expected_hex().to_string(),
                actual,
            });
        }
    }

    tokio::fs::rename(part, dest)
        .await
        .map_err(|e| ProviderError::io(dest, e))?;
    Ok(())
}

/// Whether a failed download is worth retrying: rate limits, transient
/// HTTP/network trouble (including mid-body decode errors), and checksum
/// mismatches (a truncated body usually surfaces as one). Auth errors,
/// 404s, and local IO errors are permanent.
fn retryable(e: &ProviderError) -> bool {
    match e {
        ProviderError::RateLimited { .. } | ProviderError::ChecksumMismatch { .. } => true,
        ProviderError::Http(message) => is_transient_http(message),
        _ => false,
    }
}

fn is_transient_http(message: &str) -> bool {
    // Http error messages format as `GET {url} returned 503 Service Unavailable`
    message.contains(" returned 5")
        || message.contains("connection")
        || message.contains("timed out")
        || message.contains("error decoding response body")
}

/// How long to wait before the next attempt: a server-provided Retry-After
/// (capped), otherwise exponential backoff starting at one second.
fn delay_for(e: &ProviderError, attempt: u32) -> Duration {
    if let ProviderError::RateLimited {
        retry_after: Some(wait),
        ..
    } = e
    {
        return (*wait).min(Duration::from_secs(30));
    }
    Duration::from_secs(1u64 << (attempt - 1).min(4))
}

/// The [`cubecli_core::pipeline::FileFetcher`] implementation backed by the
/// shared reqwest client.
pub struct HttpFetcher {
    client: reqwest::Client,
}

impl HttpFetcher {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl cubecli_core::pipeline::FileFetcher for HttpFetcher {
    async fn fetch(
        &self,
        url: &Url,
        checksum: Option<&cubecli_core::model::Checksum>,
        dest: &Path,
        progress: &dyn cubecli_core::traits::ProgressReporter,
    ) -> cubecli_core::Result<()> {
        download_to(&self.client, url, dest, checksum, progress)
            .await
            .map_err(Into::into)
    }

    /// Bounded-parallel downloads (modpack imports batch dozens of jars).
    /// Distinct destinations are safe concurrently — each writes its own
    /// `.part<pid>` sibling before the atomic rename.
    async fn fetch_many(
        &self,
        jobs: &[cubecli_core::pipeline::FetchJob],
        limit: usize,
        progress: &dyn cubecli_core::traits::ProgressReporter,
    ) -> Vec<(usize, cubecli_core::Result<()>)> {
        use futures_util::StreamExt;
        // Owned job items: a closure over `&FetchJob` cannot generalize its
        // input lifetime for the buffered stream (HRTB), while owned values can.
        let mut results = futures_util::stream::iter(jobs.iter().cloned().enumerate().map(
            |(index, job)| async move {
                let result = self
                    .fetch(&job.url, job.checksum.as_ref(), &job.dest, progress)
                    .await;
                (index, result)
            },
        ))
        .buffer_unordered(limit.max(1))
        .collect::<Vec<_>>()
        .await;
        // buffered stream completes in completion order — restore input order
        results.sort_by_key(|(index, _)| *index);
        results
    }
}
