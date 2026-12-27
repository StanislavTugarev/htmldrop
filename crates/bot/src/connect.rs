//! Connecting repositories through the GitHub App: `/connect` with its web pages,
//! `/spaces`, and noticing that access is gone.
//!
//! The way of a user: link in Telegram → our page asks to confirm the Telegram
//! account → GitHub sign-in → (install the App, if needed, and sign in again) →
//! a code to send to the bot → a repository. Three things protect it:
//!
//! - The confirmation sets a cookie, and GitHub's answer is accepted only from the
//!   browser that has it. Otherwise somebody could confirm in their own browser,
//!   send the sign-in link to a victim and get the victim's repository.
//! - The code goes to the bot from the Telegram account that started `/connect`.
//!   Otherwise somebody could send their own `/connect` link to a victim, who would
//!   confirm it, sign in and give away the repository.
//! - Repositories come from GitHub with the user's own token, and only those where
//!   the user is an administrator. `installation_id` in the URL is never used.

use anyhow::{bail, Result};
use axum::extract::{Form, Query, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rand::RngExt;
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, User};
use uuid::Uuid;

use crate::config::Config;
use crate::db::{
    self, BlockTarget, CodeOutcome, ConnectOption, ConnectOutcome, Connecting, Membership,
};
use crate::github::{self, PagesCheck, UserAccess};
use crate::sync;
use crate::telegram::{log_unsent, random_code, tg_id, App, Tg};
use crate::texts;

// Callback data. Payloads are ids only.
const CB_OPTION: &str = "cno:"; // cno:<option>: connect this repository
const CB_SPACES: &str = "spl:"; // spl: back to the list of spaces
const CB_DISCONNECT_ASK: &str = "spd:"; // spd:<space>: ask to confirm
const CB_DISCONNECT: &str = "spy:"; // spy:<space>: confirmed
const CB_LEAVE_ASK: &str = "sla:"; // sla:<space>: ask to confirm
const CB_LEAVE: &str = "sly:"; // sly:<space>: confirmed

/// `__Host-` makes browsers insist on HTTPS and on this exact host.
const COOKIE: &str = "__Host-htmldrop";
const SECRET_LEN: usize = 43;
const CODE_LEN: usize = 6;
/// Telegram allows 100 buttons, nobody reads that many.
const MAX_OPTIONS: usize = 30;

pub fn is_connect_callback(data: &str) -> bool {
    [
        CB_OPTION,
        CB_SPACES,
        CB_DISCONNECT_ASK,
        CB_DISCONNECT,
        CB_LEAVE_ASK,
        CB_LEAVE,
    ]
    .iter()
    .any(|p| data.starts_with(p))
}

fn connecting(user: &User) -> Result<Connecting> {
    Ok(Connecting {
        tg_id: tg_id(user)?,
        username: user.username.clone(),
        first_name: user.first_name.clone(),
    })
}

/// `/connect`: sends a personal link.
pub async fn on_connect(bot: &Tg, chat_id: ChatId, user: &User, app: &App) -> Result<()> {
    let who = connecting(user)?;
    if !app.cfg.can_connect(who.tg_id) {
        bot.send_message(chat_id, texts::CONNECT_UNAVAILABLE)
            .await?;
        return Ok(());
    }
    let link = random_code(SECRET_LEN);
    let limit = app.cfg.connects_per_hour;
    if !db::start_connect(&app.db, &link, &who, limit).await? {
        bot.send_message(chat_id, texts::connect_limited(limit))
            .await?;
        return Ok(());
    }
    let url = format!("{}/github/connect?t={link}", app.cfg.github_app.base_url);
    let button = InlineKeyboardButton::url(texts::CONNECT_BUTTON, Url::parse(&url)?);
    bot.send_message(chat_id, texts::connect_intro())
        .reply_markup(InlineKeyboardMarkup::new([[button]]))
        .await?;
    Ok(())
}

// --- The code from the browser ---------------------------------------------

/// Text that may be a code: six digits, maybe with spaces.
pub fn parse_code(text: &str) -> Option<String> {
    let code: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    (code.len() == CODE_LEN && code.bytes().all(|b| b.is_ascii_digit())).then_some(code)
}

/// The key makes the hash useless without the bot's secrets: there are only a
/// million codes to try.
fn code_hash(cfg: &Config, code: &str) -> Vec<u8> {
    let key = &cfg.github_app.client_secret;
    Sha256::digest(format!("/connect code:{key}:{code}")).to_vec()
}

/// Handles six digits from anyone, including people without access to the bot.
/// Returns false if nobody's attempt has to do with them, so the caller can treat
/// the text as something else.
pub async fn on_code(
    bot: &Tg,
    chat_id: ChatId,
    user: &User,
    code: &str,
    app: &App,
) -> Result<bool> {
    let who = connecting(user)?;
    let options = match db::take_code(&app.db, who.tg_id, &code_hash(&app.cfg, code)).await? {
        CodeOutcome::NotExpected => return Ok(false),
        CodeOutcome::Foreign => {
            tracing::warn!(
                tg_id = who.tg_id,
                "code of another person's /connect, attempt cancelled"
            );
            bot.send_message(chat_id, texts::CODE_FOREIGN).await?;
            return Ok(true);
        }
        CodeOutcome::Wrong { tries_left } => {
            bot.send_message(chat_id, texts::code_wrong(tries_left))
                .await?;
            return Ok(true);
        }
        CodeOutcome::Accepted(options) => options,
    };
    if !app.cfg.can_connect(who.tg_id) {
        bot.send_message(chat_id, texts::CONNECT_UNAVAILABLE)
            .await?;
        return Ok(true);
    }
    if let [only] = &options[..] {
        connect_and_report(bot, chat_id, app, &who, only).await?;
        return Ok(true);
    }
    let rows = options.iter().take(MAX_OPTIONS).map(|o| {
        let data = format!("{CB_OPTION}{}", o.id);
        vec![InlineKeyboardButton::callback(o.repo.full_name(), data)]
    });
    let more = options.len() > MAX_OPTIONS;
    bot.send_message(chat_id, texts::choose_repo(more, &install_url(&app.cfg)))
        .reply_markup(InlineKeyboardMarkup::new(rows))
        .await?;
    Ok(true)
}

// --- Web pages -------------------------------------------------------------

pub fn router(app: App) -> Router {
    Router::new()
        .route("/github/connect", get(show_confirmation).post(confirm))
        .route("/github/callback", get(callback))
        .route("/github/setup", get(setup))
        .with_state(app)
}

const PAGE: &str = include_str!("connect.html");

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = PAGE.replace("{title}", title).replace("{body}", body);
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        // With `no-referrer` browsers would send `Origin: null` from our form.
        (header::REFERRER_POLICY, "same-origin"),
        // `form-action` also covers the redirect that follows the form.
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
             frame-ancestors 'none'; form-action 'self' https://github.com",
        ),
        (HeaderName::from_static("x-frame-options"), "DENY"),
    ];
    (status, headers, html).into_response()
}

fn failed(e: anyhow::Error) -> Response {
    tracing::error!(error = ?e, "connecting a repository failed");
    let (title, body) = texts::WEB_FAILED;
    page(StatusCode::INTERNAL_SERVER_ERROR, title, body)
}

fn expired() -> Response {
    let (title, body) = texts::WEB_EXPIRED;
    page(StatusCode::FORBIDDEN, title, body)
}

fn redirect(url: &str) -> Response {
    let headers = [(header::LOCATION, url), (header::CACHE_CONTROL, "no-store")];
    (StatusCode::SEE_OTHER, headers).into_response()
}

fn sign_in_url(cfg: &Config, state: &str) -> Result<String> {
    let app = &cfg.github_app;
    let url = Url::parse_with_params(
        &format!("{}/login/oauth/authorize", cfg.github_web_url),
        [
            ("client_id", app.client_id.as_str()),
            ("redirect_uri", &format!("{}/github/callback", app.base_url)),
            ("state", state),
        ],
    )?;
    Ok(url.into())
}

fn install_url(cfg: &Config) -> String {
    let slug = &cfg.github_app.slug;
    format!("{}/apps/{slug}/installations/new", cfg.github_web_url)
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
}

#[derive(Deserialize)]
struct Link {
    #[serde(default)]
    t: String,
}

/// Shows which Telegram account the link belongs to. Changes nothing: links are
/// also opened by previews and scanners.
async fn show_confirmation(State(app): State<App>, Query(link): Query<Link>) -> Response {
    match db::connect_request(&app.db, &link.t).await {
        Ok(Some(who)) => {
            let account = texts::account(who.username.as_deref(), &who.first_name, who.tg_id);
            let (title, body) = texts::web_confirm(&account, &link.t);
            page(StatusCode::OK, title, &body)
        }
        Ok(None) => expired(),
        Err(e) => failed(e),
    }
}

async fn confirm(State(app): State<App>, headers: HeaderMap, Form(link): Form<Link>) -> Response {
    try_confirm(&app, &headers, &link.t)
        .await
        .unwrap_or_else(failed)
}

async fn try_confirm(app: &App, headers: &HeaderMap, link: &str) -> Result<Response> {
    // A form on somebody else's site must not confirm on the user's behalf.
    let own = Url::parse(&app.cfg.github_app.base_url)?.origin();
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if origin != Some(own.ascii_serialization().as_str()) {
        tracing::warn!(?origin, "confirmation from another site rejected");
        return Ok(expired());
    }
    let (browser, state) = (random_code(SECRET_LEN), random_code(SECRET_LEN));
    if !db::confirm_connect(&app.db, link, &browser, &state).await? {
        return Ok(expired());
    }
    let mut response = redirect(&sign_in_url(&app.cfg, &state)?);
    let cookie = format!("{COOKIE}={browser}; Path=/; Max-Age=900; Secure; HttpOnly; SameSite=Lax");
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie.parse()?);
    Ok(response)
}

/// GitHub returns here after the App was installed or its repositories changed.
/// Nothing in the URL is trusted: the user signs in again, which takes no clicks,
/// and GitHub tells us what they can access now.
async fn setup(State(app): State<App>, headers: HeaderMap) -> Response {
    let result = async {
        let state = random_code(SECRET_LEN);
        match cookie(&headers) {
            Some(browser) if db::renew_connect_state(&app.db, browser, &state).await? => {
                Ok(redirect(&sign_in_url(&app.cfg, &state)?))
            }
            _ => Ok(expired()),
        }
    };
    result.await.unwrap_or_else(failed)
}

#[derive(Deserialize)]
struct Answer {
    code: Option<String>,
    #[serde(default)]
    state: String,
}

/// GitHub returns here after the sign-in.
async fn callback(
    State(app): State<App>,
    headers: HeaderMap,
    Query(answer): Query<Answer>,
) -> Response {
    try_callback(&app, cookie(&headers), answer)
        .await
        .unwrap_or_else(failed)
}

async fn try_callback(app: &App, browser: Option<&str>, answer: Answer) -> Result<Response> {
    let browser = browser.unwrap_or_default();
    let Some(who) = db::take_connect_state(&app.db, browser, &answer.state).await? else {
        tracing::warn!("GitHub sign-in without a matching cookie and state rejected");
        return Ok(expired());
    };
    if !app.cfg.can_connect(who.tg_id) {
        return Ok(expired());
    }
    let Some(code) = answer.code else {
        let (title, body) = texts::WEB_CANCELLED;
        return Ok(page(StatusCode::OK, title, body));
    };
    let access = github::user_access(&app.cfg, &code).await?;
    if !access.installed {
        return Ok(redirect(&install_url(&app.cfg)));
    }
    offer(app, &who, browser, access).await
}

/// Remembers the repositories that can be connected and shows the code for it.
async fn offer(app: &App, who: &Connecting, browser: &str, access: UserAccess) -> Result<Response> {
    if db::is_blocked(&app.db, BlockTarget::Github(access.user_id)).await? {
        let (title, body) = texts::web_github_blocked();
        return Ok(page(StatusCode::FORBIDDEN, title, &body));
    }
    let spaces = db::memberships(&app.db, who.tg_id).await?;
    let connected: Vec<_> = spaces
        .iter()
        .filter(|s| s.is_owner() && !s.disconnected)
        // A repository of a reinstalled App has to be connected again.
        .filter_map(|s| s.repo_id.zip(s.installation_id))
        .collect();
    let (mut new, skipped): (Vec<_>, Vec<_>) = access
        .repos
        .into_iter()
        .partition(|r| r.admin && !connected.contains(&(r.repo.id, r.installation_id)));
    if new.is_empty() {
        let skipped: Vec<_> = skipped
            .iter()
            .map(|r| (r.repo.full_name(), r.admin))
            .collect();
        let (title, body) = texts::web_nothing_to_connect(&skipped, &install_url(&app.cfg));
        // The attempt goes on: GitHub sends the user back to `setup`.
        return Ok(page(StatusCode::OK, title, &body));
    }
    // Someone may let the App into every repository they have: likely ones go first.
    new.sort_by_key(|r| !r.has_pages);
    // One more than fits into the chat, to know that something is missing there.
    new.truncate(MAX_OPTIONS + 1);
    let options: Vec<ConnectOption> = new
        .into_iter()
        .map(|r| ConnectOption {
            id: Uuid::new_v4(),
            repo: r.repo,
            installation_id: r.installation_id,
            github_user_id: access.user_id,
        })
        .collect();

    let code = format!("{:06}", rand::rng().random_range(0..1_000_000));
    if !db::expect_code(&app.db, browser, &code_hash(&app.cfg, &code), &options).await? {
        return Ok(expired());
    }
    let account = texts::account(who.username.as_deref(), &who.first_name, who.tg_id);
    let (title, body) = texts::web_code(&account, &code, &app.bot_username);
    Ok(page(StatusCode::OK, title, &body))
}

/// Connects a repository and tells the user how it went.
async fn connect_and_report(
    bot: &Tg,
    chat_id: ChatId,
    app: &App,
    who: &Connecting,
    option: &ConnectOption,
) -> Result<()> {
    let (text, space_id) = match connect_repo(bot, app, who, option).await {
        Ok(result) => result,
        Err(e) => {
            tracing::error!(error = ?e, "connecting a repository failed");
            (texts::connect_failed(&option.repo.full_name()), None)
        }
    };
    bot.send_message(chat_id, text).await?;
    let Some(space_id) = space_id else {
        return Ok(());
    };
    // The repository is connected already, so a failure here is not a failure of
    // `/connect`.
    let started = async {
        match db::membership(&app.db, space_id, who.tg_id).await? {
            Some(space) => sync::after_connect(bot, chat_id, space, app).await,
            None => Ok(()),
        }
    };
    if let Err(e) = started.await {
        tracing::error!(error = ?e, %space_id, "pages of a connected repository not read");
        bot.send_message(chat_id, texts::SYNC_FAILED_AFTER_CONNECT)
            .await?;
    }
    Ok(())
}

/// Checks the repository and creates or restores its space. Returns what to tell the
/// user, and the space if it is connected: a repository that is not ready is not an
/// error.
async fn connect_repo(
    bot: &Tg,
    app: &App,
    who: &Connecting,
    option: &ConnectOption,
) -> Result<(String, Option<Uuid>)> {
    let repo = &option.repo;
    let name = repo.full_name();
    let gh = github::installation_client(&app.cfg, option.installation_id, Some(repo.id))?;
    let site = match github::check_pages(&gh, repo).await? {
        PagesCheck::Ready(url) => url,
        PagesCheck::NoPages => return Ok((texts::connect_no_pages(&name), None)),
        PagesCheck::NoWorkflow => return Ok((texts::connect_no_workflow(&name), None)),
    };
    let outcome = db::connect_space(
        &app.db,
        who,
        option.github_user_id,
        repo,
        option.installation_id,
        &site,
        app.cfg.max_spaces_per_person,
    )
    .await?;
    let refusal = match outcome {
        ConnectOutcome::Connected {
            space_id,
            restored,
            previous_owner,
        } => {
            tracing::info!(%space_id, tg_id = who.tg_id, repo = name, restored,
                taken_over = previous_owner.is_some(), "repository connected");
            if let Some(owner) = previous_owner {
                let result = bot
                    .send_message(ChatId(owner), texts::space_taken_over(&name))
                    .await;
                log_unsent("tell the previous owner about a takeover", result);
            }
            let text = texts::connected(&name, &site, restored, &install_url(&app.cfg));
            return Ok((text, Some(space_id)));
        }
        ConnectOutcome::TakenByOther => texts::connect_taken(&name),
        ConnectOutcome::Blocked => texts::connect_blocked(&name),
        ConnectOutcome::TooMany => texts::too_many_spaces(&name, app.cfg.max_spaces_per_person),
    };
    Ok((refusal, None))
}

// --- /spaces ---------------------------------------------------------------

pub async fn on_spaces(bot: &Tg, chat_id: ChatId, tg_id: i64, app: &App) -> Result<()> {
    let (text, keyboard) = spaces_view(app, tg_id).await?;
    bot.send_message(chat_id, text)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

fn can_disconnect(space: &Membership) -> bool {
    space.is_owner() && !space.disconnected
}

async fn spaces_view(app: &App, tg_id: i64) -> Result<(String, InlineKeyboardMarkup)> {
    let spaces = db::memberships(&app.db, tg_id).await?;
    let text = texts::spaces(&spaces, app.cfg.can_connect(tg_id));
    let rows = spaces.iter().filter_map(|s| {
        let (label, data) = if can_disconnect(s) {
            (texts::disconnect_button(&s.name()), CB_DISCONNECT_ASK)
        } else if !s.is_owner() {
            (texts::leave_button(&s.name()), CB_LEAVE_ASK)
        } else {
            return None;
        };
        let data = format!("{data}{}", s.space_id);
        Some(vec![InlineKeyboardButton::callback(label, data)])
    });
    Ok((text, InlineKeyboardMarkup::new(rows)))
}

pub async fn on_callback(bot: &Tg, q: &CallbackQuery, data: &str, app: &App) -> Result<()> {
    let tg_id = tg_id(&q.from)?;
    let (prefix, payload) = data.split_at(CB_OPTION.len());
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());

    if prefix == CB_OPTION {
        let option = db::connect_option(&app.db, payload.parse()?, tg_id).await?;
        let Some(option) = option.filter(|_| app.cfg.can_connect(tg_id)) else {
            bot.answer_callback_query(q.id.clone())
                .text(texts::OPTION_EXPIRED)
                .show_alert(true)
                .await?;
            return Ok(());
        };
        bot.answer_callback_query(q.id.clone()).await?;
        // A new message: the other repositories can be connected too.
        return connect_and_report(bot, chat_id, app, &connecting(&q.from)?, &option).await;
    }

    let (text, keyboard) = if prefix == CB_SPACES {
        bot.answer_callback_query(q.id.clone()).await?;
        spaces_view(app, tg_id).await?
    } else if [CB_LEAVE_ASK, CB_LEAVE].contains(&prefix) {
        // A disconnected space can be left too.
        let space_id: Uuid = payload.parse()?;
        let spaces = db::memberships(&app.db, tg_id).await?;
        let space = spaces.into_iter().find(|s| s.space_id == space_id);
        let Some(space) = space.filter(|s| !s.is_owner()) else {
            bot.answer_callback_query(q.id.clone())
                .text(texts::SPACE_UNAVAILABLE)
                .await?;
            return Ok(());
        };
        if prefix == CB_LEAVE {
            if db::leave_space(&app.db, space_id, tg_id).await? {
                tracing::info!(%space_id, tg_id, "member left the space");
                let name =
                    texts::display_name(&q.from.first_name, q.from.username.as_deref(), tg_id);
                let note = texts::member_left(&name, &space.name());
                let result = bot.send_message(ChatId(space.owner_tg_id), note).await;
                log_unsent("tell the owner that a member has left", result);
            }
            bot.answer_callback_query(q.id.clone())
                .text(texts::LEFT)
                .await?;
            spaces_view(app, tg_id).await?
        } else {
            bot.answer_callback_query(q.id.clone()).await?;
            let pages = db::count_pages(&app.db, space_id, Some(tg_id)).await?;
            let keyboard = InlineKeyboardMarkup::new([[
                InlineKeyboardButton::callback(
                    texts::LEAVE_CONFIRM_BUTTON,
                    format!("{CB_LEAVE}{space_id}"),
                ),
                InlineKeyboardButton::callback(texts::CANCEL_BUTTON, CB_SPACES),
            ]]);
            (texts::leave_confirm(&space.name(), pages), keyboard)
        }
    } else {
        let space = db::membership(&app.db, payload.parse()?, tg_id).await?;
        let Some(space) = space.filter(can_disconnect) else {
            bot.answer_callback_query(q.id.clone())
                .text(texts::SPACE_UNAVAILABLE)
                .await?;
            return Ok(());
        };
        if prefix == CB_DISCONNECT {
            if db::disconnect_space(&app.db, space.space_id, space.installation_id).await? {
                tracing::info!(space_id = %space.space_id, tg_id, "space disconnected by its owner");
            }
            bot.answer_callback_query(q.id.clone())
                .text(texts::DISCONNECTED)
                .await?;
            spaces_view(app, tg_id).await?
        } else {
            bot.answer_callback_query(q.id.clone()).await?;
            let keyboard = InlineKeyboardMarkup::new([[
                InlineKeyboardButton::callback(
                    texts::DISCONNECT_CONFIRM_BUTTON,
                    format!("{CB_DISCONNECT}{}", space.space_id),
                ),
                InlineKeyboardButton::callback(texts::CANCEL_BUTTON, CB_SPACES),
            ]]);
            (texts::disconnect_confirm(&space.name()), keyboard)
        }
    };
    bot.edit_message_text(chat_id, message_id, text)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

/// Called before anything that changes the space, whoever of its members asked for
/// it: its owner has to be an administrator of the repository. GitHub is asked at
/// most once a day. If the owner is not one anymore, disconnects the space and tells
/// them. Any error means that nothing may be changed; `lost_access` tells then
/// whether the space is still connected.
pub async fn ensure_admin(bot: &Tg, app: &App, space: &Membership) -> Result<()> {
    if space.admin_checked {
        return Ok(());
    }
    let gh = github::client(&app.cfg, space)?;
    if github::owner_is_admin(&gh, space).await? {
        return db::admin_confirmed(&app.db, space).await;
    }
    if db::disconnect_former_admin(&app.db, space).await? {
        tracing::warn!(space_id = %space.space_id, "the owner is not an administrator, space disconnected");
        let text = texts::space_lost_admin(&space.name());
        let result = bot.send_message(ChatId(space.owner_tg_id), text).await;
        log_unsent("tell the owner about lost rights", result);
    }
    bail!("the space's owner is not an administrator of the repository");
}

/// Called after an error. Returns true if the space is disconnected. If the App has
/// lost access to the repository, disconnects it and tells its owner. If the repository
/// was renamed, remembers the new name, so that the next attempt works.
pub async fn lost_access(bot: &Tg, app: &App, space: &Membership) -> bool {
    match try_lost_access(bot, app, space).await {
        Ok(lost) => lost,
        Err(e) => {
            tracing::warn!(error = ?e, space_id = %space.space_id, "failed to check access to a repository");
            false
        }
    }
}

async fn try_lost_access(bot: &Tg, app: &App, space: &Membership) -> Result<bool> {
    let connected = || db::membership(&app.db, space.space_id, space.owner_tg_id);
    if connected().await?.is_none() {
        return Ok(true);
    }
    let Some(repo) = github::find_repo(&app.cfg, space).await? else {
        if db::disconnect_space(&app.db, space.space_id, space.installation_id).await? {
            tracing::warn!(space_id = %space.space_id, "access to the repository is lost, space disconnected");
            let result = bot
                .send_message(
                    ChatId(space.owner_tg_id),
                    texts::space_lost_owner(&space.name()),
                )
                .await;
            log_unsent("tell the owner about lost access", result);
        }
        // Not lost if the owner has connected it again in the meantime.
        return Ok(connected().await?.is_none());
    };
    if (&repo.owner, &repo.name) != (&space.github_owner, &space.github_repo) {
        let gh = github::client(&app.cfg, space)?;
        let site = match github::check_pages(&gh, &repo).await? {
            PagesCheck::Ready(url) => url,
            _ => space.pages_base_url.clone(),
        };
        db::rename_space(&app.db, space.space_id, &repo, &site).await?;
        tracing::info!(space_id = %space.space_id, repo = repo.full_name(), "repository was renamed");
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::test_config;

    #[test]
    fn recognizes_codes() {
        for text in ["012345", " 012 345\n"] {
            assert_eq!(parse_code(text).as_deref(), Some("012345"));
        }
        for text in ["", "12345", "1234567", "12345a", "١٢٣٤٥٦", "٣٤٥", "inv_12"] {
            assert_eq!(parse_code(text), None, "{text}");
        }
    }

    #[test]
    fn code_hash_depends_on_the_bots_secret() {
        let mut cfg = test_config();
        let hash = code_hash(&cfg, "012345");
        assert_ne!(hash, code_hash(&cfg, "012346"));
        cfg.github_app.client_secret.push('x');
        assert_ne!(hash, code_hash(&cfg, "012345"));
    }
}
