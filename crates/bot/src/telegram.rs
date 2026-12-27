//! Telegram update handling.

use std::collections::HashSet;
use std::fmt::Debug;
use std::future::Future;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use axum::routing::get;
use axum::Router;
use chrono::{Duration, Utc};
use rand::distr::Alphanumeric;
use rand::RngExt;
use site::Lang;
use sqlx::PgPool;
use teloxide::adaptors::DefaultParseMode;
use teloxide::error_handlers::LoggingErrorHandler;
use teloxide::prelude::*;
use teloxide::stop::mk_stop_token;
use teloxide::types::{
    AllowedUpdate, BotCommand, BotCommandScope, InlineKeyboardButton, InlineKeyboardMarkup,
    MessageId, User,
};
use teloxide::update_listeners::{polling_default, webhooks, UpdateListener};
use teloxide::{ApiError, RequestError};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

use crate::admin;
use crate::config::{BotMode, Config};
use crate::connect;
use crate::db::{self, Account, BlockTarget, InviteOutcome, Membership};
use crate::language;
use crate::manage;
use crate::privacy;
use crate::sync;
use crate::texts;
use crate::upload;

pub type Tg = DefaultParseMode<Bot>;

#[derive(Clone)]
pub struct App {
    pub db: PgPool,
    pub bot_username: String,
    pub cfg: Arc<Config>,
    /// For polling published pages only.
    pub http: reqwest::Client,
    /// Held for reading by work that a shutdown must not cut in half, such as
    /// committing a page. Shutdown waits for the write lock.
    pub busy: Arc<RwLock<()>>,
    /// Publications whose deploy this process waits for, or has waited for.
    pub followed: Arc<Mutex<HashSet<Uuid>>>,
}

const INVITE_TTL_DAYS: i64 = 7;

fn menu(lang: Lang) -> Vec<BotCommand> {
    let commands = texts::commands(lang).into_iter();
    let command = |(command, description)| BotCommand::new(command, description);
    commands.map(command).collect()
}

/// The common menus: Telegram chooses between them by its own language.
pub async fn set_commands(bot: &Tg) -> Result<()> {
    for lang in Lang::ALL {
        let request = bot.set_my_commands(menu(lang));
        // Without a language code: for everyone whose language has no list.
        match lang {
            Lang::En => request.await?,
            _ => request.language_code(lang.code()).await?,
        };
    }
    Ok(())
}

fn only_chat(chat_id: ChatId) -> BotCommandScope {
    BotCommandScope::Chat {
        chat_id: chat_id.into(),
    }
}

/// Somebody who has chosen another language than their Telegram has gets a menu of their
/// own, everybody else has the common one. Not for strangers. The menu is not worth
/// failing or delaying an answer, so this comes after it.
pub async fn update_chat_menu(bot: &Tg, lang: Lang, chat_id: ChatId, user: &User) {
    if lang == telegram_language(user) {
        return remove_chat_menu(bot, chat_id).await;
    }
    let request = bot.set_my_commands(menu(lang)).scope(only_chat(chat_id));
    log_unsent("set the menu of a chat", request.await);
}

pub async fn remove_chat_menu(bot: &Tg, chat_id: ChatId) {
    let request = bot.delete_my_commands().scope(only_chat(chat_id));
    log_unsent("remove the menu of a chat", request.await);
}

/// How long a shutdown may take. Cloud Run kills the process 10 seconds after SIGTERM.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(9);

/// Serves HTTP on `tcp` and handles updates until `shutdown` resolves, then
/// finishes the work in progress. Waiting for a deploy is not finished here: the
/// next process resumes it, see `deploy::resume`.
pub async fn run(
    bot: Tg,
    app: App,
    tcp: TcpListener,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    match &app.cfg.bot_mode {
        BotMode::Polling => {
            let updates = polling_default(bot.clone()).await;
            serve(bot, app, updates, Router::new(), tcp, shutdown).await
        }
        BotMode::Webhook(webhook) => {
            // Not `axum_to_router`: it deletes the webhook when it stops. On Cloud
            // Run the bot would then never wake up after scaling to zero, and in a
            // rollout the old instance would delete the webhook of the new one.
            let options = webhooks::Options::new(tcp.local_addr()?, webhook.url.clone())
                .secret_token(webhook.secret.clone());
            let (updates, _, router) = webhooks::axum_no_setup(options);
            bot.set_webhook(webhook.url.clone())
                .secret_token(webhook.secret.clone())
                .allowed_updates([AllowedUpdate::Message, AllowedUpdate::CallbackQuery])
                .await
                .context("calling Telegram setWebhook")?;
            tracing::info!(url = %webhook.url, "webhook registered");
            serve(bot, app, updates, router, tcp, shutdown).await
        }
    }
}

async fn serve<L>(
    bot: Tg,
    app: App,
    mut updates: L,
    router: Router,
    tcp: TcpListener,
    shutdown: impl Future<Output = ()>,
) -> Result<()>
where
    L: UpdateListener + Send,
    L::Err: Debug + Send,
{
    let stop_updates = updates.stop_token();
    let (stop_http, http_stopped) = mk_stop_token();
    let router = router
        .route("/health", get(|| async { "ok" }))
        .merge(connect::router(app.clone()));
    let http = async {
        axum::serve(tcp, router)
            .with_graceful_shutdown(http_stopped)
            .await
            .context("http server failed")
    };

    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(on_message))
        .branch(Update::filter_callback_query().endpoint(on_callback));
    let mut dispatcher = Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![app.clone()])
        .build();
    let updates = async {
        let on_error = LoggingErrorHandler::with_custom_text("update listener failed");
        dispatcher.dispatch_with_listener(updates, on_error).await;
        Ok(())
    };

    let work = async { tokio::try_join!(http, updates) };
    tokio::pin!(work);
    tokio::select! {
        result = &mut work => {
            result?;
            bail!("stopped without a shutdown signal");
        }
        () = shutdown => tracing::info!("shutting down"),
    }
    stop_updates.stop();
    stop_http.stop();
    let finish = async {
        work.await?;
        drop(app.busy.write().await);
        Ok(())
    };
    match tokio::time::timeout(SHUTDOWN_GRACE, finish).await {
        Ok(result) => result,
        Err(_) => bail!("shutdown took too long, some work may be unfinished"),
    }
}

async fn on_message(bot: Tg, msg: Message, app: App) -> Result<()> {
    // Only private chats; the bot has nothing to do in groups.
    if !msg.chat.is_private() {
        return Ok(());
    }
    let Some(user) = msg.from.clone() else {
        return Ok(());
    };
    let lang = language(&user, &app).await;
    if let Err(e) = handle_message(&bot, lang, &msg, &user, &app).await {
        tracing::error!(error = ?e, tg_id = user.id.0, "message handler failed");
        let result = bot
            .send_message(msg.chat.id, texts::something_wrong(lang))
            .await;
        log_unsent("report a failed message handler", result);
    }
    Ok(())
}

async fn on_callback(bot: Tg, q: CallbackQuery, app: App) -> Result<()> {
    let lang = language(&q.from, &app).await;
    if let Err(e) = handle_callback(&bot, lang, &q, &app).await {
        tracing::error!(error = ?e, tg_id = q.from.id.0, "callback handler failed");
        let result = bot
            .answer_callback_query(q.id.clone())
            .text(texts::something_wrong(lang))
            .await;
        log_unsent("report a failed button handler", result);
    }
    Ok(())
}

/// For a message whose failure must not stop the work. The log gets what the message was
/// for and the kind of the failure.
pub fn log_unsent<T>(what: &'static str, result: Result<T, RequestError>) {
    match result {
        // The message already says that.
        Ok(_) | Err(RequestError::Api(ApiError::MessageNotModified)) => {}
        Err(e) => tracing::warn!(
            what,
            reason = failure_kind(&e),
            "Telegram did not take a message"
        ),
    }
}

/// Not the error itself: it may repeat the text that was sent.
fn failure_kind(e: &RequestError) -> String {
    match e {
        RequestError::Api(ApiError::CantParseEntities(_)) => "CantParseEntities".into(),
        RequestError::Api(ApiError::Unknown(_)) => "unknown refusal".into(),
        RequestError::Api(e) => format!("{e:?}"),
        RequestError::RetryAfter(wait) => format!("retry after {} seconds", wait.seconds()),
        RequestError::Network(e) if e.is_timeout() => "timeout".into(),
        RequestError::Network(_) => "network".into(),
        RequestError::InvalidJson { .. } => "invalid answer".into(),
        RequestError::MigrateToChatId(_) | RequestError::Io(_) => "other".into(),
    }
}

/// What Telegram says about the language of a person: “ru”, “es-419”. English if there is
/// no translation.
fn telegram_language(user: &User) -> Lang {
    let code = user.language_code.as_deref().unwrap_or_default();
    let code = code.split('-').next().unwrap_or_default();
    Lang::from_code(&code.to_lowercase()).unwrap_or_default()
}

async fn language(user: &User, app: &App) -> Lang {
    let telegram = telegram_language(user);
    let known = async { db::language(&app.db, tg_id(user)?, telegram).await };
    known.await.unwrap_or_else(|e| {
        tracing::warn!(error = ?e, "failed to read a language");
        telegram
    })
}

/// `lang` is only for people who are new to the database.
pub fn account_of(user: &User, lang: Lang) -> Result<Account> {
    Ok(Account {
        tg_id: tg_id(user)?,
        username: user.username.clone(),
        first_name: user.first_name.clone(),
        lang,
    })
}

pub fn tg_id(user: &User) -> Result<i64> {
    i64::try_from(user.id.0).context("Telegram user id does not fit into i64")
}

/// A bot command: lowercased name without `/` and the trimmed rest of the text.
#[derive(Debug, PartialEq)]
struct Command<'a> {
    name: String,
    arg: &'a str,
}

/// Parses `/cmd[@bot] [arg]`. Commands addressed to another bot are ignored.
fn parse_command<'a>(text: &'a str, bot_username: &str) -> Option<Command<'a>> {
    let rest = text.strip_prefix('/')?;
    let (head, arg) = match rest.split_once(char::is_whitespace) {
        Some((head, arg)) => (head, arg.trim()),
        None => (rest, ""),
    };
    let name = match head.split_once('@') {
        Some((name, target)) if target.eq_ignore_ascii_case(bot_username) => name,
        Some(_) => return None,
        None => head,
    };
    if name.is_empty() {
        return None;
    }
    Some(Command {
        name: name.to_lowercase(),
        arg,
    })
}

async fn handle_message(bot: &Tg, lang: Lang, msg: &Message, user: &User, app: &App) -> Result<()> {
    let tg_id = tg_id(user)?;
    let cmd = msg.text().and_then(|t| parse_command(t, &app.bot_username));
    let command = cmd.as_ref().map(|c| (c.name.as_str(), c.arg));

    match command {
        Some(("privacy", _)) => {
            bot.send_message(msg.chat.id, texts::privacy(lang)).await?;
            return Ok(());
        }
        Some(("forget_me", _)) => {
            return privacy::on_forget_me(bot, lang, msg.chat.id, tg_id, app).await
        }
        _ => {}
    }
    let blocked = db::is_blocked(&app.db, BlockTarget::Person(tg_id)).await?;

    // Strangers can do only two things more: accept an invite, and send a code that they
    // were shown in the browser. It may be the code of somebody who deceives them, so
    // the warning is for blocked people too. They have no `/connect` of their own.
    if let (Some(("start", arg)), false) = (command, blocked) {
        if let Some(code) = arg.strip_prefix("inv_") {
            return accept_invite(bot, lang, msg, user, code, app).await;
        }
    }

    let code = match &cmd {
        Some(c) if c.name == "start" => connect::parse_code(c.arg),
        Some(_) => None,
        None => msg.text().and_then(connect::parse_code),
    };
    if let Some(code) = &code {
        if connect::on_code(bot, lang, msg.chat.id, user, code, app).await? {
            return Ok(());
        }
    }

    if blocked {
        bot.send_message(msg.chat.id, texts::blocked_person(lang))
            .await?;
        return Ok(());
    }
    if let (Some((name, arg)), true) = (command, app.cfg.bot_admin == Some(tg_id)) {
        if admin::on_command(bot, msg.chat.id, name, arg, app).await? {
            return Ok(());
        }
    }

    let all = db::memberships(&app.db, tg_id).await?;
    let can_connect = app.cfg.can_connect(tg_id);
    if all.is_empty() && !can_connect {
        bot.send_message(msg.chat.id, texts::access_denied(lang))
            .await?;
        return Ok(());
    }
    db::refresh_user(&app.db, tg_id, user.username.as_deref(), &user.first_name).await?;

    // No attempt expects these digits. Typed into the chat, they may be a slug.
    if code.is_some() && can_connect {
        let is_slug = cmd.is_none() && db::pending_awaiting_slug(&app.db, tg_id).await?.is_some();
        if !is_slug {
            bot.send_message(msg.chat.id, texts::code_expired(lang))
                .await?;
            return Ok(());
        }
    }

    match command {
        Some(("connect", _)) => {
            return connect::on_connect(bot, lang, msg.chat.id, user, app).await
        }
        Some(("spaces", _)) => return connect::on_spaces(bot, lang, msg.chat.id, tg_id, app).await,
        Some(("language", _)) => return language::on_language(bot, lang, msg.chat.id).await,
        Some(("guide", _)) => {
            let text = texts::guide(lang, app.cfg.max_html_bytes, can_connect);
            bot.send_message(msg.chat.id, text).await?;
            return Ok(());
        }
        Some(("help", _)) => {
            let is_owner = all.iter().any(|s| s.is_owner() && !s.disconnected);
            bot.send_message(msg.chat.id, texts::help(lang, is_owner, can_connect))
                .await?;
            update_chat_menu(bot, lang, msg.chat.id, user).await;
            return Ok(());
        }
        _ => {}
    }
    let starts = matches!(command, Some(("start", _)));
    let (disconnected, spaces): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| s.disconnected);
    if spaces.is_empty() {
        let text = if disconnected.is_empty() {
            texts::welcome(lang)
        } else {
            texts::all_disconnected(lang, &disconnected, can_connect)
        };
        bot.send_message(msg.chat.id, text).await?;
        if starts {
            update_chat_menu(bot, lang, msg.chat.id, user).await;
        }
        return Ok(());
    }

    if let Some(doc) = msg.document() {
        let blocked_name = spaces[0].name();
        let spaces: Vec<Membership> = spaces.into_iter().filter(|s| !s.blocked).collect();
        if spaces.is_empty() {
            bot.send_message(msg.chat.id, texts::space_blocked(lang, &blocked_name))
                .await?;
            return Ok(());
        }
        return upload::on_document(bot, lang, msg, doc, tg_id, &spaces, app).await;
    }
    if let (None, Some(text)) = (&cmd, msg.text()) {
        if upload::on_text(bot, lang, msg, tg_id, text, app).await? {
            return Ok(());
        }
    }

    // Commands about one space ask which one if there are several.
    let owned: Vec<&Membership> = spaces.iter().filter(|m| m.is_owner()).collect();
    let reply = match command {
        Some(("start", _)) => {
            let mut has_pages = false;
            for space in &spaces {
                let author = (!space.is_owner()).then_some(tg_id);
                has_pages |= db::count_pages(&app.db, space.space_id, author).await? > 0;
            }
            texts::greeting(lang, &spaces, has_pages)
        }
        Some(("list", _)) => {
            if let [space] = &spaces[..] {
                return manage::on_list(bot, lang, msg.chat.id, space, tg_id, app).await;
            }
            return choose_space(bot, lang, msg.chat.id, &spaces, manage::list_callback).await;
        }
        Some(("delete", arg)) => {
            return manage::on_delete_command(bot, lang, msg.chat.id, &spaces, tg_id, arg, app)
                .await;
        }
        Some(("invite", arg)) => match (&owned[..], parse_max_uses(arg, app)) {
            ([], _) => texts::owner_only(lang),
            (_, None) => texts::invite_usage(lang, app.cfg.max_members_per_space),
            ([space], Some(max_uses)) => {
                create_invite(bot, lang, space, tg_id, max_uses, app).await?
            }
            (_, Some(max_uses)) => {
                let data = |s: &Membership| format!("{CB_INVITE}{}:{max_uses}", s.space_id);
                return choose_space(bot, lang, msg.chat.id, owned, data).await;
            }
        },
        Some(("index", _)) => match &owned[..] {
            [] => texts::owner_only(lang),
            [space] => return sync::on_index(bot, lang, msg.chat.id, space, None, app).await,
            _ => return choose_space(bot, lang, msg.chat.id, owned, sync::index_callback).await,
        },
        Some(("members", _)) => match &owned[..] {
            [] => texts::owner_only(lang),
            [space] => {
                let (text, keyboard) = members_view(lang, space, app).await?;
                bot.send_message(msg.chat.id, text)
                    .reply_markup(keyboard)
                    .await?;
                return Ok(());
            }
            _ => {
                let data = |s: &Membership| format!("{CB_MEMBERS}{}", s.space_id);
                return choose_space(bot, lang, msg.chat.id, owned, data).await;
            }
        },
        Some(_) => texts::unknown_command(lang),
        None => texts::send_a_file(lang),
    };
    bot.send_message(msg.chat.id, reply).await?;
    if starts {
        update_chat_menu(bot, lang, msg.chat.id, user).await;
    }
    Ok(())
}

/// Asks which space a command is about. The answer replaces the question.
async fn choose_space<'a>(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    spaces: impl IntoIterator<Item = &'a Membership>,
    data: impl Fn(&Membership) -> String,
) -> Result<()> {
    bot.send_message(chat_id, texts::choose_space(lang))
        .reply_markup(space_buttons(spaces, data))
        .await?;
    Ok(())
}

pub fn space_buttons<'a>(
    spaces: impl IntoIterator<Item = &'a Membership>,
    data: impl Fn(&Membership) -> String,
) -> InlineKeyboardMarkup {
    let button = |s| vec![InlineKeyboardButton::callback(Membership::name(s), data(s))];
    InlineKeyboardMarkup::new(spaces.into_iter().map(button))
}

async fn accept_invite(
    bot: &Tg,
    lang: Lang,
    msg: &Message,
    user: &User,
    code: &str,
    app: &App,
) -> Result<()> {
    let who = account_of(user, lang)?;
    let outcome = db::accept_invite(&app.db, code, &who, app.cfg.max_members_per_space).await?;
    let reply = match &outcome {
        InviteOutcome::Invalid => texts::invite_invalid(lang),
        InviteOutcome::Full => texts::space_full(lang),
        InviteOutcome::AlreadyMember(m) => texts::invite_already_member(lang, &m.name()),
        InviteOutcome::Joined(m) => texts::invite_joined(lang, &m.name(), &m.pages_base_url),
    };
    bot.send_message(msg.chat.id, reply).await?;
    // Whoever comes back may have chosen a language before.
    if matches!(
        outcome,
        InviteOutcome::Joined(_) | InviteOutcome::AlreadyMember(_)
    ) {
        update_chat_menu(bot, lang, msg.chat.id, user).await;
    }

    if let InviteOutcome::Joined(m) = outcome {
        tracing::info!(tg_id = who.tg_id, space_id = %m.space_id, "user joined space via invite");
        let name = texts::display_name(&who.first_name, who.username.as_deref(), who.tg_id);
        let owner_lang = db::language_of(&app.db, m.owner_tg_id).await;
        let note = texts::member_joined(owner_lang, &name, &m.name());
        // The owner may have never started the bot; that is not the joiner's problem.
        if let Err(e) = bot.send_message(ChatId(m.owner_tg_id), note).await {
            tracing::warn!(error = ?e, "failed to notify space owner about a new member");
        }
    }
    Ok(())
}

pub fn random_code(len: usize) -> String {
    rand::rng()
        .sample_iter(Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

/// More uses than a space may have members make no sense.
fn parse_max_uses(arg: &str, app: &App) -> Option<i32> {
    if arg.is_empty() {
        return Some(1);
    }
    let n = arg.parse().ok()?;
    let limit = i32::try_from(app.cfg.max_members_per_space).ok()?;
    (1..=limit).contains(&n).then_some(n)
}

/// Returns the text for the owner: the invite or why there is none.
async fn create_invite(
    bot: &Tg,
    lang: Lang,
    space: &Membership,
    tg_id: i64,
    max_uses: i32,
    app: &App,
) -> Result<String> {
    if space.blocked {
        return Ok(texts::space_blocked(lang, &space.name()));
    }
    if let Err(e) = connect::ensure_admin(bot, app, space).await {
        tracing::warn!(error = ?e, space_id = %space.space_id, "no invite created");
        return Ok(if connect::lost_access(bot, app, space).await {
            texts::space_lost(lang, &space.name())
        } else {
            texts::invite_failed(lang)
        });
    }
    let code = random_code(20);
    let expires_at = Utc::now() + Duration::days(INVITE_TTL_DAYS);
    db::create_invite(&app.db, &code, space.space_id, tg_id, expires_at, max_uses).await?;
    tracing::info!(space_id = %space.space_id, max_uses, "invite created");

    let link = format!("https://t.me/{}?start=inv_{}", app.bot_username, code);
    Ok(texts::invite_created(
        lang,
        &space.name(),
        max_uses,
        expires_at,
        &link,
    ))
}

// Callback data prefixes. Payloads are ids only, never user data.
const CB_INVITE: &str = "inv:"; // inv:<space>:<uses>: create an invite
const CB_MEMBERS: &str = "mls:"; // mls:<space>: show the member list
const CB_REMOVE_ASK: &str = "mra:"; // mra:<space>:<tg_id>: ask to confirm removal
const CB_REMOVE_MEMBER: &str = "mrm:"; // mrm:<space>:<tg_id>: confirmed removal

async fn members_view(
    lang: Lang,
    space: &Membership,
    app: &App,
) -> Result<(String, InlineKeyboardMarkup)> {
    let members = db::members(&app.db, space.space_id).await?;
    let mut text = texts::members_header(lang, &space.name());
    let mut rows = Vec::new();
    for m in &members {
        let name = texts::display_name(&m.first_name, m.username.as_deref(), m.tg_id);
        text.push_str(&texts::members_line(lang, &name, m.role == "owner"));
        if m.role == "member" {
            rows.push(vec![InlineKeyboardButton::callback(
                texts::remove_member_button(lang, &name),
                format!("{CB_REMOVE_ASK}{}:{}", space.space_id, m.tg_id),
            )]);
        }
    }
    if rows.is_empty() {
        text.push_str(&texts::no_members(lang));
    }
    Ok((text, InlineKeyboardMarkup::new(rows)))
}

/// Parses `<space uuid>:<tg_id>`.
fn parse_space_member(payload: &str) -> Result<(Uuid, i64)> {
    let (space_id, target) = payload.split_once(':').context("malformed callback data")?;
    Ok((space_id.parse()?, target.parse()?))
}

async fn handle_callback(bot: &Tg, lang: Lang, q: &CallbackQuery, app: &App) -> Result<()> {
    let data = q.data.as_deref().unwrap_or_default();
    if privacy::is_privacy_callback(data) {
        return privacy::on_callback(bot, lang, q, data, app).await;
    }
    if db::is_blocked(&app.db, BlockTarget::Person(tg_id(&q.from)?)).await? {
        bot.answer_callback_query(q.id.clone())
            .text(texts::blocked_button(lang))
            .show_alert(true)
            .await?;
        return Ok(());
    }
    if admin::is_admin_callback(data) {
        return admin::on_callback(bot, q, data, app).await;
    }
    if upload::is_upload_callback(data) {
        return upload::on_callback(bot, lang, q, data, app).await;
    }
    if language::is_language_callback(data) {
        return language::on_callback(bot, lang, q, data, app).await;
    }
    if sync::is_sync_callback(data) {
        return sync::on_callback(bot, lang, q, data, app).await;
    }
    if manage::is_manage_callback(data) {
        return manage::on_callback(bot, lang, q, data, app).await;
    }
    if connect::is_connect_callback(data) {
        return connect::on_callback(bot, lang, q, data, app).await;
    }
    if let Some(payload) = data.strip_prefix(CB_INVITE) {
        let (space_id, max_uses) = payload.split_once(':').context("malformed callback data")?;
        return invite_callback(bot, lang, q, app, space_id.parse()?, max_uses).await;
    }
    if let Some(payload) = data.strip_prefix(CB_MEMBERS) {
        return member_callback(bot, lang, q, app, payload.parse()?, None, false).await;
    }
    if let Some(payload) = data.strip_prefix(CB_REMOVE_ASK) {
        let (space_id, target) = parse_space_member(payload)?;
        return member_callback(bot, lang, q, app, space_id, Some(target), false).await;
    }
    if let Some(payload) = data.strip_prefix(CB_REMOVE_MEMBER) {
        let (space_id, target) = parse_space_member(payload)?;
        return member_callback(bot, lang, q, app, space_id, Some(target), true).await;
    }
    bot.answer_callback_query(q.id.clone()).await?;
    Ok(())
}

async fn invite_callback(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    app: &App,
    space_id: Uuid,
    max_uses: &str,
) -> Result<()> {
    let tg_id = tg_id(&q.from)?;
    let max_uses = parse_max_uses(max_uses, app).context("malformed number of uses")?;
    let space = db::membership(&app.db, space_id, tg_id).await?;
    let (Some(space), Some(message)) = (space.filter(|s| s.is_owner()), &q.message) else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::owner_only(lang))
            .await?;
        return Ok(());
    };
    bot.answer_callback_query(q.id.clone()).await?;
    let text = create_invite(bot, lang, &space, tg_id, max_uses, app).await?;
    bot.edit_message_text(message.chat().id, message.id(), text)
        .await?;
    Ok(())
}

/// Member management buttons: back to the list (`target` is None), ask to
/// confirm removal (`confirmed` false) or remove (`confirmed` true).
async fn member_callback(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    app: &App,
    space_id: Uuid,
    target: Option<i64>,
    confirmed: bool,
) -> Result<()> {
    // Re-check the role on every press: the button may be stale.
    let space = db::membership(&app.db, space_id, tg_id(&q.from)?).await?;
    let Some(space) = space.filter(|s| s.is_owner()) else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::owner_only(lang))
            .await?;
        return Ok(());
    };
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());

    match (target, confirmed) {
        (Some(target), false) => {
            let members = db::members(&app.db, space_id).await?;
            let Some(m) = members
                .iter()
                .find(|m| m.tg_id == target && m.role == "member")
            else {
                bot.answer_callback_query(q.id.clone())
                    .text(texts::not_a_member_anymore(lang))
                    .await?;
                return refresh_members_message(bot, lang, chat_id, message_id, &space, app).await;
            };
            let name = texts::display_name(&m.first_name, m.username.as_deref(), m.tg_id);
            let keyboard = InlineKeyboardMarkup::new(vec![vec![
                InlineKeyboardButton::callback(
                    texts::remove_confirm_button(lang),
                    format!("{CB_REMOVE_MEMBER}{space_id}:{target}"),
                ),
                InlineKeyboardButton::callback(
                    texts::cancel_button(lang),
                    format!("{CB_MEMBERS}{space_id}"),
                ),
            ]]);
            bot.answer_callback_query(q.id.clone()).await?;
            bot.edit_message_text(
                chat_id,
                message_id,
                texts::remove_member_confirm(lang, &name, &space.name()),
            )
            .reply_markup(keyboard)
            .await?;
            Ok(())
        }
        (Some(target), true) => {
            let removed = db::remove_member(&app.db, space_id, target).await?;
            if removed {
                tracing::info!(%space_id, target, "member removed");
            }
            bot.answer_callback_query(q.id.clone())
                .text(if removed {
                    texts::member_removed(lang)
                } else {
                    texts::not_a_member_anymore(lang)
                })
                .await?;
            refresh_members_message(bot, lang, chat_id, message_id, &space, app).await
        }
        (None, _) => {
            bot.answer_callback_query(q.id.clone()).await?;
            refresh_members_message(bot, lang, chat_id, message_id, &space, app).await
        }
    }
}

async fn refresh_members_message(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    message_id: MessageId,
    space: &Membership,
    app: &App,
) -> Result<()> {
    let (text, keyboard) = members_view(lang, space, app).await?;
    bot.edit_message_text(chat_id, message_id, text)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd<'a>(name: &str, arg: &'a str) -> Option<Command<'a>> {
        Some(Command {
            name: name.to_string(),
            arg,
        })
    }

    #[test]
    fn parses_plain_command() {
        assert_eq!(parse_command("/help", "htmldrop_bot"), cmd("help", ""));
    }

    #[test]
    fn languages_of_telegram() {
        for (code, expected) in [
            (Some("ru"), Lang::Ru),
            (Some("ru-RU"), Lang::Ru),
            (Some("es-419"), Lang::Es),
            (Some("ES"), Lang::Es),
            (Some("en-GB"), Lang::En),
            (Some("uk"), Lang::En),
            (Some("est"), Lang::En),
            (Some(""), Lang::En),
            (None, Lang::En),
        ] {
            let user = serde_json::json!({
                "id": 1, "is_bot": false, "first_name": "A", "language_code": code,
            });
            let user: User = serde_json::from_value(user).unwrap();
            assert_eq!(telegram_language(&user), expected, "{code:?}");
        }
    }

    #[test]
    fn parses_argument_and_trims() {
        assert_eq!(
            parse_command("/invite   5 ", "htmldrop_bot"),
            cmd("invite", "5")
        );
        assert_eq!(
            parse_command("/start inv_AbC123", "htmldrop_bot"),
            cmd("start", "inv_AbC123")
        );
    }

    #[test]
    fn handles_bot_mention() {
        assert_eq!(
            parse_command("/Help@HtmlDrop_Bot", "htmldrop_bot"),
            cmd("help", "")
        );
        assert_eq!(parse_command("/help@otherbot", "htmldrop_bot"), None);
    }

    #[test]
    fn ignores_non_commands() {
        assert_eq!(parse_command("hello", "htmldrop_bot"), None);
        assert_eq!(parse_command("/", "htmldrop_bot"), None);
        assert_eq!(parse_command("", "htmldrop_bot"), None);
    }

    #[test]
    fn a_failure_does_not_repeat_the_message() {
        let text = || "Unsupported start tag \"secret\"".to_string();
        let unclear = std::io::Error::other(text());
        for (e, expected) in [
            (
                ApiError::CantParseEntities(text()).into(),
                "CantParseEntities",
            ),
            (ApiError::Unknown(text()).into(), "unknown refusal"),
            (ApiError::BotBlocked.into(), "BotBlocked"),
            (RequestError::Io(Arc::new(unclear)), "other"),
            (
                RequestError::InvalidJson {
                    source: Arc::new(serde_json::from_str::<i64>("x").unwrap_err()),
                    raw: text().into(),
                },
                "invalid answer",
            ),
        ] {
            assert_eq!(failure_kind(&e), expected);
        }
    }

    #[test]
    fn random_code_shape() {
        let code = random_code(20);
        assert_eq!(code.len(), 20);
        assert!(code.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn member_callbacks_fit_telegram_limit() {
        for prefix in [CB_REMOVE_ASK, CB_REMOVE_MEMBER] {
            let data = format!("{prefix}{}:{}", Uuid::new_v4(), i64::MAX);
            assert!(data.len() <= 64, "{} bytes", data.len());
            assert_eq!(
                parse_space_member(&data[prefix.len()..]).unwrap().1,
                i64::MAX
            );
        }
    }
}
