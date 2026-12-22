//! Waiting until GitHub Pages reflects a merged change, and reporting it.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};
use teloxide::prelude::*;
use teloxide::types::MessageId;

use crate::db::{self, Deploy, Membership};
use crate::manage;
use crate::telegram::{App, Tg};
use crate::texts;

const POLL_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(10)
};
/// The bot adds a robots tag to a page, so it can be a bit larger than an upload.
const ROBOTS_META_MARGIN: usize = 1024;
/// Counted from the start of the publication, so a restart does not extend it.
const TIMEOUT: TimeDelta = TimeDelta::minutes(10);

/// Older deploys that were never confirmed get a single check at startup: the bot
/// may have been stopped while waiting and woken up much later.
const LATE_CHECK_AGE: TimeDelta = TimeDelta::hours(24);

const RESUME_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(60)
};
const RESUME_SCANS: u32 = 15;

/// Picks up deploys left behind by a stopped process.
///
/// One look at startup is not enough: during a rollout the previous instance is
/// still running at that moment and may merge something before it stops. So the
/// scan repeats for the first minutes, then ends to let the database sleep.
pub async fn resume(bot: Tg, app: App) {
    let mut max_age = LATE_CHECK_AGE;
    for _ in 0..RESUME_SCANS {
        match resume_unfinished(&bot, &app, max_age).await {
            Ok(()) => max_age = TIMEOUT,
            Err(e) => tracing::warn!(error = ?e, "failed to look for unfinished deploys"),
        }
        tokio::time::sleep(RESUME_INTERVAL).await;
    }
}

async fn resume_unfinished(bot: &Tg, app: &App, max_age: TimeDelta) -> Result<()> {
    for deploy in db::unfinished_deploys(&app.db, Utc::now() - max_age).await? {
        let space = db::space_of(&app.db, deploy.space_id, deploy.tg_id).await?;
        let (bot, app) = (bot.clone(), app.clone());
        tokio::spawn(async move { follow(&bot, &app, &space, &deploy).await });
    }
    Ok(())
}

/// Waits until the site reflects a merged publication or deletion, records the
/// result and shows it in the status message. Does nothing if this process
/// already follows the deploy.
pub async fn follow(bot: &Tg, app: &App, space: &Membership, d: &Deploy) {
    if !app.followed.lock().await.insert(d.id) {
        return;
    }
    if let Err(e) = try_follow(bot, app, space, d).await {
        tracing::error!(error = ?e, publication = %d.id, "failed to report a deploy");
    }
}

async fn try_follow(bot: &Tg, app: &App, space: &Membership, d: &Deploy) -> Result<()> {
    let url = site::public_url(&space.pages_base_url, &d.path)
        .with_context(|| format!("no public URL for {}", d.path))?;
    let expected = match &d.content_sha256 {
        Some(sha256) => Expected::Content(sha256.clone()),
        None => Expected::Gone,
    };
    let id = d.id.to_string();
    let cache_buster = d.merge_sha.as_deref().unwrap_or(&id);
    let done = wait(
        &app.http,
        &url,
        cache_buster,
        &expected,
        app.cfg.max_html_bytes + ROBOTS_META_MARGIN,
        d.created_at + TIMEOUT,
    )
    .await;

    // Recording the result and showing it belong together.
    let _busy = app.busy.read().await;
    let status = if done {
        "deployed"
    } else if db::is_superseded(&app.db, d).await? {
        "superseded"
    } else {
        "deploy_timeout"
    };
    if !db::finish_deploy(&app.db, d.id, status).await? {
        return Ok(()); // another instance has reported it
    }
    tracing::info!(publication = %d.id, action = d.action, status, "deploy finished");
    if status == "superseded" {
        // Not a failure: the site shows, or will show, the newer change.
        edit_status(bot, d, texts::superseded(&d.title)).await;
        return Ok(());
    }

    let listed = d.path.starts_with("pages/");
    let text = match (&expected, done) {
        (Expected::Content(_), true) => {
            let navigator = format!("{}/", space.pages_base_url.trim_end_matches('/'));
            texts::deployed(&d.title, &url, listed.then_some(navigator.as_str()))
        }
        (Expected::Content(_), false) => {
            texts::deploy_timeout(d.pr_number, &space.actions_url(), &url)
        }
        (Expected::Gone, true) => texts::deleted(&d.title),
        (Expected::Gone, false) => texts::removal_timeout(&d.title, &space.actions_url(), &url),
    };
    edit_status(bot, d, text).await;

    // Sent only now, so that the link in the notification already works.
    if matches!(expected, Expected::Content(_)) && !space.is_owner() {
        manage::notify_owner(bot, app, space, &d.path, d.action == "update").await;
    }
    Ok(())
}

/// Edits the status message; a failure is only logged.
pub async fn edit_status(bot: &Tg, d: &Deploy, text: String) {
    let (chat_id, message_id) = (ChatId(d.chat_id), MessageId(d.message_id));
    if let Err(e) = bot.edit_message_text(chat_id, message_id, text).await {
        tracing::warn!(error = ?e, publication = %d.id, "failed to edit a status message");
    }
}

/// What the page address should answer once the deploy is done.
enum Expected {
    /// Exactly the committed bytes, given by their SHA-256.
    Content(Vec<u8>),
    /// Nothing: the page was deleted.
    Gone,
}

/// Polls the page until it matches `expected`; false if it does not by the
/// deadline. Checks at least once, however late it starts.
/// `cache_buster` goes into the query string to bypass the Pages CDN cache.
async fn wait(
    http: &Client,
    page_url: &str,
    cache_buster: &str,
    expected: &Expected,
    max_bytes: usize,
    deadline: DateTime<Utc>,
) -> bool {
    let url = format!("{page_url}?v={cache_buster}");
    loop {
        tokio::time::sleep(POLL_INTERVAL).await;
        match matches(http, &url, expected, max_bytes).await {
            Ok(true) => return true,
            Ok(false) => tracing::debug!(url, "page is not in the expected state yet"),
            Err(e) => tracing::debug!(error = ?e, "deploy poll request failed"),
        }
        if Utc::now() >= deadline {
            return false;
        }
    }
}

/// The address may be a custom domain of somebody else's repository, so its answer
/// can be anything: it is never kept in memory, and reading stops at `max_bytes`.
async fn matches(
    http: &Client,
    url: &str,
    expected: &Expected,
    max_bytes: usize,
) -> reqwest::Result<bool> {
    let mut response = http.get(url).send().await?;
    let status = response.status();
    let sha256 = match expected {
        Expected::Gone => return Ok(status == StatusCode::NOT_FOUND),
        Expected::Content(_) if status != StatusCode::OK => return Ok(false),
        Expected::Content(sha256) => sha256,
    };
    let (mut hasher, mut size) = (Sha256::new(), 0);
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len();
        if size > max_bytes {
            return Ok(false);
        }
        hasher.update(&chunk);
    }
    Ok(hasher.finalize().as_slice() == sha256.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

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
                matches(&http, &url, &expected, 100).await.unwrap(),
                result,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn stops_reading_an_endless_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let start = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
            socket.write_all(start.as_bytes()).await.unwrap();
            let (chunk, mut sent) = ([b'x'; 1 << 16], 0);
            // Ends only when the bot hangs up.
            while socket.write_all(&chunk).await.is_ok() {
                sent += chunk.len();
            }
            sent
        });
        let expected = Expected::Content(vec![0; 32]);
        let result = matches(&Client::new(), &url, &expected, 1 << 20).await;
        assert!(!result.unwrap());
        // Something is always on the way in socket buffers.
        assert!(server.await.unwrap() < 50 << 20);
    }
}
