//! Waiting until GitHub Pages reflects a merged change.

use std::time::Duration;

use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

const POLL_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(10)
};
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What the page address should answer once the deploy is done.
pub enum Expected {
    /// Exactly the committed bytes, given by their SHA-256.
    Content(Vec<u8>),
    /// Nothing: the page was deleted.
    Gone,
}

/// Polls the page until it matches `expected`; false after ten minutes.
/// `cache_buster` goes into the query string to bypass the Pages CDN cache.
pub async fn wait(http: &Client, page_url: &str, cache_buster: &str, expected: &Expected) -> bool {
    let url = format!("{page_url}?v={cache_buster}");
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(POLL_INTERVAL).await;
        match matches(http, &url, expected).await {
            Ok(true) => return true,
            Ok(false) => tracing::debug!(url, "page is not in the expected state yet"),
            Err(e) => tracing::debug!(error = ?e, "deploy poll request failed"),
        }
    }
    false
}

async fn matches(http: &Client, url: &str, expected: &Expected) -> reqwest::Result<bool> {
    let response = http.get(url).send().await?;
    let status = response.status();
    Ok(match expected {
        Expected::Gone => status == StatusCode::NOT_FOUND,
        Expected::Content(sha256) => {
            status == StatusCode::OK
                && Sha256::digest(response.bytes().await?).as_slice() == sha256.as_slice()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recognizes_new_old_and_deleted_pages() {
        let router = axum::Router::new()
            .route("/x/", axum::routing::get(|| async { "new" }))
            .route(
                "/down/",
                axum::routing::get(|| async { StatusCode::BAD_GATEWAY }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let http = Client::new();
        let content = |text: &str| Expected::Content(Sha256::digest(text).to_vec());
        for (path, expected, result) in [
            ("x", content("new"), true),
            ("x", content("old"), false),
            ("x", Expected::Gone, false),
            ("deleted", Expected::Gone, true),
            ("deleted", content("new"), false),
            // An outage must not look like a finished deletion.
            ("down", Expected::Gone, false),
        ] {
            let url = format!("{base}/{path}/?v=1");
            assert_eq!(
                matches(&http, &url, &expected).await.unwrap(),
                result,
                "{path}"
            );
        }
    }
}
