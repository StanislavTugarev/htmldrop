//! Waiting until GitHub Pages reflects a merged change, and reporting it.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode, Url};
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
/// For a whole request, including reading the answer.
const REQUEST_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(20)
};
/// Enough for http → https and a custom domain.
const MAX_REDIRECTS: usize = 3;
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
    let lang = db::language_of(&app.db, d.tg_id).await;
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
        edit_status(bot, d, texts::superseded(lang, &d.title)).await;
        return Ok(());
    }

    let listed = d.path.starts_with("pages/");
    let text = match (&expected, done) {
        (Expected::Content(_), true) => {
            let navigator = format!("{}/", space.pages_base_url.trim_end_matches('/'));
            texts::deployed(lang, &d.title, &url, listed.then_some(navigator.as_str()))
        }
        (Expected::Content(_), false) => {
            texts::deploy_timeout(lang, d.pr_number, &space.actions_url(), &url)
        }
        (Expected::Gone, true) => texts::deleted(lang, &d.title),
        (Expected::Gone, false) => {
            texts::removal_timeout(lang, &d.title, &space.actions_url(), &url)
        }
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

/// The client for polling pages. With `/connect` a page address may be a custom
/// domain of a stranger, so it limits the time of a whole request, does not follow
/// redirects forever, and never connects to an internal address.
pub fn http_client() -> Result<Client> {
    client_for(is_public)
}

fn client_for(allowed: fn(IpAddr) -> bool) -> Result<Client> {
    let redirects = Policy::custom(move |attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if ip_in(attempt.url()).is_some_and(|ip| !allowed(ip)) {
            attempt.error("redirect to an internal address")
        } else {
            attempt.follow()
        }
    });
    Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(redirects)
        .dns_resolver(PublicDns(allowed))
        // A proxy would resolve names itself.
        .no_proxy()
        .build()
        .context("building HTTP client")
}

/// Leaves out addresses that are not allowed. It is asked for every connection,
/// also after a redirect, so a name cannot change its address after a check.
struct PublicDns(fn(IpAddr) -> bool);

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        let allowed = self.0;
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let found: Vec<SocketAddr> = found.filter(|a| allowed(a.ip())).collect();
            if found.is_empty() {
                return Err("the name has no public address".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// The address in a URL that has one instead of a name: such URLs skip DNS.
fn ip_in(url: &Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

fn is_public(ip: IpAddr) -> bool {
    let v4 = match ip {
        IpAddr::V4(ip) => ip,
        // Ordinary addresses are in 2000::/3. In it, 2001::/23 is for protocols,
        // 2001:db8::/32 for documentation, and 2002::/16 wraps IPv4 addresses.
        IpAddr::V6(ip) => match (ip.to_ipv4_mapped(), ip.segments()) {
            (Some(v4), _) => v4,
            (None, [0x2001, second, ..]) => return second >= 0x200 && second != 0xdb8,
            (None, [first, ..]) => return first & 0xe000 == 0x2000 && first != 0x2002,
        },
    };
    let [a, b, c, _] = v4.octets();
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_documentation()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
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

    #[test]
    fn internal_addresses_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254", // cloud metadata
            "100.64.0.1",
            "0.0.0.0",
            "192.0.0.8",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::",
            "2001:0:1::",
            "2001:db8::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["185.199.108.153", "2606:50c0:8000::153", "2001:4860::8888"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    /// A server that redirects `/ip` and `/name` to itself and counts other visits.
    async fn redirecting_server() -> (String, u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use axum::response::Redirect;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
        let counter = hits.clone();
        let router = axum::Router::new()
            .route(
                "/ip",
                axum::routing::get(move || async move {
                    Redirect::temporary(&format!("http://127.0.0.2:{port}/"))
                }),
            )
            .route(
                "/name",
                axum::routing::get(move || async move {
                    Redirect::temporary(&format!("http://localhost:{port}/"))
                }),
            )
            .route(
                "/loop",
                axum::routing::get(|| async { Redirect::temporary("/loop") }),
            )
            .fallback(move || async move {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                StatusCode::NOT_FOUND
            });
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (format!("http://127.0.0.1:{port}"), port, hits)
    }

    #[tokio::test]
    async fn redirects_to_internal_addresses_are_refused() {
        let (base, port, hits) = redirecting_server().await;
        let visits = || hits.load(std::sync::atomic::Ordering::SeqCst);
        let gone = Expected::Gone;

        // Only for this test the first server counts as public, but nothing else does.
        let strict = client_for(|ip| ip == IpAddr::from([127, 0, 0, 1])).unwrap();
        let error = matches(&strict, &format!("{base}/ip"), &gone, 100)
            .await
            .unwrap_err();
        assert!(error.is_redirect(), "{error:?}");
        let error = matches(&strict, &format!("{base}/loop"), &gone, 100)
            .await
            .unwrap_err();
        assert!(error.is_redirect(), "{error:?}");
        assert_eq!(visits(), 0);
        // The same redirects do work when the target is allowed.
        assert!(matches(&strict, &format!("{base}/name"), &gone, 100)
            .await
            .unwrap());
        assert_eq!(visits(), 1);

        // The real client: a name that leads to an internal address.
        let real = http_client().unwrap();
        let error = matches(&real, &format!("http://localhost:{port}/"), &gone, 100)
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("no public address"),
            "{error:?}"
        );
        assert_eq!(visits(), 1);
    }

    /// Bytes keep coming, but too slowly: the limit is for the whole answer.
    #[tokio::test]
    async fn a_slow_answer_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let start = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
            socket.write_all(start.as_bytes()).await.unwrap();
            while socket.write_all(b"x").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        let started = std::time::Instant::now();
        let client = client_for(|_| true).unwrap();
        let result = matches(&client, &url, &Expected::Content(vec![]), 1 << 20).await;
        assert!(result.unwrap_err().is_timeout());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
