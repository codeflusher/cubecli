//! Download engine tests against a local mock server.

use std::path::Path;

use cubecli_core::model::Checksum;
use cubecli_core::traits::progress::ProgressReporter;
use cubecli_providers::download::download_to;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Noop;

impl ProgressReporter for Noop {}

const CONTENT: &[u8] = b"hello server jar bytes";
const SHA1: &str = "0e6c3db2d7670ae6cbec9b3d8b66d6e39e4f6e2f";

fn sha1_of(bytes: &[u8]) -> String {
    use sha1::Digest as _;
    let mut h = sha1::Sha1::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn downloads_verify_and_rename_atomically() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CONTENT))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("server.jar");
    let url: url::Url = format!("{}/server.jar", server.uri()).parse().unwrap();

    download_to(
        &reqwest::Client::new(),
        &url,
        &dest,
        Some(&Checksum::Sha1(sha1_of(CONTENT))),
        &Noop,
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&dest).unwrap(), CONTENT);
    // no leftover .part files
    let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".part"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn checksum_mismatch_is_retried_then_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"corrupted".to_vec()))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("server.jar");
    let url: url::Url = format!("{}/f", server.uri()).parse().unwrap();

    let err = download_to(
        &reqwest::Client::new(),
        &url,
        &dest,
        Some(&Checksum::Sha1(SHA1.into())),
        &Noop,
    )
    .await
    .unwrap_err();

    assert!(matches!(
        err,
        cubecli_providers::ProviderError::ChecksumMismatch { .. }
    ));
    // a truncated body is worth retrying: all 3 attempts must have run
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    assert!(!dest.exists(), "no truncated file at dest");
    assert!(
        !any_part_files(tmp.path()),
        ".part file must be cleaned up after mismatch"
    );
}

#[tokio::test]
async fn transient_5xx_is_retried_then_succeeds() {
    let server = MockServer::start().await;
    // the first request fails with 503; afterwards the mock stops matching
    // and the healthy response takes over
    Mock::given(method("GET"))
        .and(path("/server.jar"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CONTENT))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("server.jar");
    let url: url::Url = format!("{}/server.jar", server.uri()).parse().unwrap();

    download_to(
        &cubecli_providers::http::client(),
        &url,
        &dest,
        Some(&Checksum::Sha1(sha1_of(CONTENT))),
        &Noop,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), CONTENT);
    assert!(!any_part_files(tmp.path()));
}

/// The production flake: a mid-body decode failure ("error decoding
/// response body") must be retried, not fatal.
#[tokio::test]
async fn mid_body_decode_error_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/server.jar"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(b"this is not really gzip".to_vec())
                // the header makes reqwest's auto-decompress fail mid-stream
                .insert_header("content-encoding", "gzip"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CONTENT))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("server.jar");
    let url: url::Url = format!("{}/server.jar", server.uri()).parse().unwrap();

    download_to(&cubecli_providers::http::client(), &url, &dest, None, &Noop)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), CONTENT);
}

#[tokio::test]
async fn retry_after_is_honored_on_429() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/f"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "1"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CONTENT))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let url: url::Url = format!("{}/f", server.uri()).parse().unwrap();
    let started = std::time::Instant::now();
    download_to(
        &reqwest::Client::new(),
        &url,
        &tmp.path().join("f"),
        None,
        &Noop,
    )
    .await
    .unwrap();
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(1),
        "must wait out the server-provided Retry-After"
    );
}

#[tokio::test]
async fn auth_and_404_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let url: url::Url = format!("{}/missing", server.uri()).parse().unwrap();
    let err = download_to(
        &reqwest::Client::new(),
        &url,
        &tmp.path().join("x"),
        None,
        &Noop,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, cubecli_providers::ProviderError::Http(_)));
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "permanent errors must not be retried"
    );
}

#[tokio::test]
async fn exhausted_retries_leave_no_part_file() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let url: url::Url = format!("{}/f", server.uri()).parse().unwrap();
    let err = download_to(
        &reqwest::Client::new(),
        &url,
        &tmp.path().join("f"),
        None,
        &Noop,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, cubecli_providers::ProviderError::Http(_)));
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    assert!(!any_part_files(tmp.path()));
}

fn any_part_files(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().contains(".part"))
}
