//! Publishing flow: receive an HTML file, show a preview with buttons, commit it
//! through a pull request and wait until GitHub Pages serves it.

use anyhow::{Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use site::Lang;
use teloxide::net::Download;
use teloxide::prelude::*;
use teloxide::types::{Document, InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use uuid::Uuid;

use crate::connect;
use crate::db::{self, Deploy, Membership, NewPending, NewPublication, Page, Pending, Published};
use crate::deploy;
use crate::github::{self, AddressTaken, Change, FileChange, PageGone, RepoVisibility};
use crate::manage;
use crate::page;
use crate::telegram::{log_unsent, space_buttons, tg_id, App, Tg};
use crate::texts;

// Callback data: prefix + draft id. Every handler re-reads the draft and the
// sender's membership, so a stale or forwarded button cannot do harm.
const CB_PUBLISH: &str = "pub:";
const CB_OVERWRITE: &str = "ovr:"; // publish over a page the sender was warned about
const CB_CHECK: &str = "chk:"; // look at the address again
const CB_SLUG: &str = "slg:";
const CB_VISIBILITY: &str = "vis:";
const CB_CANCEL: &str = "cnl:";
const CB_REPLACE: &str = "rpy:"; // publish instead of the page chosen in `/list`
const CB_SPACE: &str = "sps:"; // sps:<draft>:<start of the space id>

pub fn is_upload_callback(data: &str) -> bool {
    [
        CB_PUBLISH,
        CB_OVERWRITE,
        CB_CHECK,
        CB_SLUG,
        CB_VISIBILITY,
        CB_CANCEL,
        CB_REPLACE,
        CB_SPACE,
    ]
    .iter()
    .any(|p| data.starts_with(p))
}

/// What publishing the draft at its current path would do.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    New,
    /// The sender's own page is already there.
    Update,
    /// Someone else's page is there and the sender is the space owner.
    Overwrite,
    /// The repository has files there that the bot knows nothing about, for example
    /// from another bot or added by hand. The sender is the space owner.
    OverwriteUnknown,
    /// Someone else's page or unknown files are there; the sender must pick another slug.
    Blocked,
    /// GitHub did not say whether the address is free, so nothing may be published.
    Unchecked,
    /// The draft replaces a page that was chosen in `/list`, see `replaceable`.
    Replace,
}

impl Target {
    fn is_update(self) -> bool {
        matches!(self, Target::Update | Target::Replace) || self.is_overwrite()
    }

    /// Needs a warning first.
    fn is_overwrite(self) -> bool {
        matches!(self, Target::Overwrite | Target::OverwriteUnknown)
    }
}

async fn target(app: &App, p: &Pending, space: &Membership) -> Result<Target> {
    if p.page_id.is_some() {
        return Ok(Target::Replace);
    }
    let path = p.repo_path();
    if let Some(page) = db::page(&app.db, p.space_id, &path).await? {
        return Ok(if page.author_tg_id == p.tg_id {
            Target::Update
        } else if space.is_owner() {
            Target::Overwrite
        } else {
            Target::Blocked
        });
    }
    // The bot may not know every page: ask the repository itself.
    let files = async {
        let gh = github::client(&app.cfg, space)?;
        github::files_under(&gh, space, &path).await
    };
    Ok(match files.await {
        Ok(files) if files.is_empty() => Target::New,
        Ok(_) if space.is_owner() => Target::OverwriteUnknown,
        Ok(_) => Target::Blocked,
        Err(e) => {
            tracing::warn!(error = ?e, path, "failed to check whether an address is free");
            Target::Unchecked
        }
    })
}

/// The page and its space if this person may replace the page right now, otherwise
/// the reason why not. The page is found by its id: another one may have taken the
/// address since.
pub async fn replaceable(
    lang: Lang,
    app: &App,
    page_id: Uuid,
    tg_id: i64,
) -> Result<std::result::Result<(Page, Membership), String>> {
    let Some(page) = db::page_by_id(&app.db, page_id).await? else {
        return Ok(Err(texts::page_gone(lang)));
    };
    let Some(space) = db::membership(&app.db, page.space_id, tg_id).await? else {
        return Ok(Err(texts::space_unavailable(lang)));
    };
    Ok(if !manage::can_manage(&page, &space, tg_id) {
        Err(texts::cannot_replace(lang))
    } else if space.blocked {
        Err(texts::space_blocked_button(lang))
    } else if db::is_being_deleted(&app.db, page_id).await? {
        Err(texts::already_deleting(lang))
    } else {
        Ok((page, space))
    })
}

/// Two full ids do not fit into callback data, so a space is referred to by the
/// start of its id, which is only looked up among the sender's own spaces.
fn space_key(space: &Membership) -> String {
    space.space_id.simple().to_string()[..12].to_string()
}

/// Handles a document from a member: validates it, stores a draft and sends the
/// preview, after asking for the space if the member has several.
pub async fn on_document(
    bot: &Tg,
    lang: Lang,
    msg: &Message,
    doc: &Document,
    tg_id: i64,
    spaces: &[Membership],
    app: &App,
) -> Result<()> {
    let replaced = match db::expected_replacement(&app.db, tg_id).await? {
        None => None,
        Some(page_id) => match replaceable(lang, app, page_id, tg_id).await? {
            Ok(replaced) => Some(replaced),
            // Not a new page instead: the file was meant for that one.
            Err(refusal) => {
                db::forget_replacement(&app.db, tg_id, page_id).await?;
                bot.send_message(msg.chat.id, refusal).await?;
                return Ok(());
            }
        },
    };
    let space = match &replaced {
        Some((_, space)) => space,
        None => spaces.first().context("no space to publish to")?,
    };
    let file_name = doc.file_name.as_deref();
    let mime = doc.mime_type.as_ref().map(|m| m.essence_str());
    if !page::is_html_file(file_name, mime) {
        bot.send_message(msg.chat.id, texts::not_html_file(lang))
            .await?;
        return Ok(());
    }
    let max = app.cfg.max_html_bytes;
    if doc.file.size as usize > max {
        bot.send_message(
            msg.chat.id,
            texts::file_problem(lang, &page::FileProblem::TooLarge { max_bytes: max }),
        )
        .await?;
        return Ok(());
    }

    let file = bot.get_file(doc.file.id.clone()).await?;
    let mut bytes = Vec::with_capacity(file.size as usize);
    bot.download_file(&file.path, &mut bytes)
        .await
        .context("downloading file from Telegram")?;
    let html = match page::validate(bytes, max) {
        Ok(html) => html,
        Err(problem) => {
            bot.send_message(msg.chat.id, texts::file_problem(lang, &problem))
                .await?;
            return Ok(());
        }
    };

    let file_name = file_name.unwrap_or("page.html");
    let title = page::extract_title(&html)
        .or_else(|| page::file_stem(file_name))
        .unwrap_or_else(|| texts::untitled(lang));
    let description = page::extract_description(&html);
    let mut slug = page::suggest_slug(&title);
    let mut unlisted_id = page::random_id(page::UNLISTED_ID_LEN);
    if let Some((page, _)) = &replaced {
        let name = page.path.rsplit('/').next().unwrap_or_default();
        let place = if page.listed {
            &mut slug
        } else {
            &mut unlisted_id
        };
        *place = name.to_string();
    }
    let id = db::insert_pending(
        &app.db,
        &NewPending {
            tg_id,
            space_id: space.space_id,
            html: html.as_bytes(),
            file_name,
            title: &title,
            description: description.as_deref(),
            slug: &slug,
            unlisted_id: &unlisted_id,
            listed: replaced.as_ref().is_none_or(|(page, _)| page.listed),
            page_id: replaced.as_ref().map(|(page, _)| page.id),
        },
        app.cfg.max_drafts_bytes,
    )
    .await?;
    let Some(id) = id else {
        tracing::warn!("no room for another draft");
        bot.send_message(msg.chat.id, texts::no_room_for_drafts(lang))
            .await?;
        return Ok(());
    };
    tracing::info!(%id, tg_id, bytes = html.len(), "upload draft created");

    if let Some((page, _)) = &replaced {
        db::forget_replacement(&app.db, tg_id, page.id).await?;
    } else if spaces.len() > 1 {
        let data = |s: &Membership| format!("{CB_SPACE}{id}:{}", space_key(s));
        bot.send_message(msg.chat.id, texts::choose_space_for(lang, &title))
            .reply_markup(space_buttons(spaces, data))
            .await?;
        return Ok(());
    }
    let pending = db::pending(&app.db, id, tg_id)
        .await?
        .context("draft vanished right after insert")?;
    send_preview(bot, lang, msg.chat.id, &pending, space, app).await
}

/// Handles plain text while a draft waits for a new slug. Returns false if no
/// draft is waiting, so the caller can treat the text as something else.
pub async fn on_text(
    bot: &Tg,
    lang: Lang,
    msg: &Message,
    tg_id: i64,
    text: &str,
    app: &App,
) -> Result<bool> {
    let Some(pending) = db::pending_awaiting_slug(&app.db, tg_id).await? else {
        return Ok(false);
    };
    let Some(space) = db::membership(&app.db, pending.space_id, tg_id).await? else {
        db::delete_pending(&app.db, pending.id).await?;
        bot.send_message(msg.chat.id, texts::space_unavailable(lang))
            .await?;
        return Ok(true);
    };
    let slug = match page::normalize_manual_slug(text) {
        Ok(slug) => slug,
        Err(problem) => {
            bot.send_message(msg.chat.id, texts::slug_problem(lang, &problem))
                .await?;
            return Ok(true);
        }
    };
    db::set_pending_slug(&app.db, pending.id, &slug).await?;

    // The old preview is far up the chat by now: replace it with a fresh one.
    if let (Some(chat_id), Some(message_id)) = (pending.chat_id, pending.message_id) {
        let result = bot
            .delete_message(ChatId(chat_id), MessageId(message_id))
            .await;
        log_unsent("delete an old preview", result);
    }
    let pending = db::pending(&app.db, pending.id, tg_id)
        .await?
        .context("draft vanished after slug change")?;
    send_preview(bot, lang, msg.chat.id, &pending, &space, app).await?;
    Ok(true)
}

async fn send_preview(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    pending: &Pending,
    space: &Membership,
    app: &App,
) -> Result<()> {
    let (text, keyboard) = preview(bot, lang, pending, space, app, None).await?;
    let sent = bot
        .send_message(chat_id, text)
        .reply_markup(keyboard)
        .await?;
    db::set_pending_message(&app.db, pending.id, chat_id.0, sent.id.0).await?;
    Ok(())
}

/// Preview text and buttons for a draft, optionally prefixed with a notice.
async fn preview(
    bot: &Tg,
    lang: Lang,
    p: &Pending,
    space: &Membership,
    app: &App,
    notice: Option<&str>,
) -> Result<(String, InlineKeyboardMarkup)> {
    let replaced = match p.page_id {
        None => None,
        Some(page_id) => match replaceable(lang, app, page_id, p.tg_id).await? {
            Ok((page, _)) => Some(page.title),
            Err(refusal) => return Ok((refusal, InlineKeyboardMarkup::default())),
        },
    };
    let path = p.repo_path();
    let url = site::public_url(&space.pages_base_url, &path)
        .with_context(|| format!("no public URL for {path}"))?;
    let target = target(app, p, space).await?;
    if target == Target::Unchecked && connect::lost_access(bot, app, space).await {
        let text = texts::space_lost(lang, &space.name());
        return Ok((text, InlineKeyboardMarkup::default()));
    }
    // Unlisted pages are only hidden if nobody can browse the repository.
    let repo_visibility = if p.listed {
        None
    } else {
        Some(match github::client(&app.cfg, space) {
            Ok(gh) => github::repo_visibility(&gh, space).await,
            Err(e) => {
                tracing::warn!(error = ?e, "no GitHub client to check repository visibility");
                RepoVisibility::Unknown
            }
        })
    };
    let text = texts::preview(
        lang,
        &texts::Preview {
            notice,
            replaces: replaced.as_deref(),
            title: &p.title,
            description: p.description.as_deref(),
            url: &url,
            listed: p.listed,
            file_name: &p.file_name,
            size_bytes: p.html.len(),
            warnings: &page::warnings(&String::from_utf8_lossy(&p.html)),
            target,
            repo_visibility,
        },
    );

    let id = p.id;
    let mut rows = Vec::new();
    let publish_label = texts::publish_button(lang, target);
    if let Some(label) = publish_label {
        let action = match target {
            Target::Unchecked => CB_CHECK,
            Target::Replace => CB_REPLACE,
            t if t.is_overwrite() => CB_OVERWRITE,
            _ => CB_PUBLISH,
        };
        rows.push(vec![InlineKeyboardButton::callback(
            label,
            format!("{action}{id}"),
        )]);
    }
    // A replacement stays at the address of the page.
    if target != Target::Replace {
        let mut second = Vec::new();
        if p.listed {
            second.push(InlineKeyboardButton::callback(
                texts::change_slug_button(lang),
                format!("{CB_SLUG}{id}"),
            ));
        }
        second.push(InlineKeyboardButton::callback(
            texts::visibility_button(lang, p.listed),
            format!("{CB_VISIBILITY}{id}"),
        ));
        rows.push(second);
    }
    rows.push(vec![InlineKeyboardButton::callback(
        texts::cancel_button(lang),
        format!("{CB_CANCEL}{id}"),
    )]);
    Ok((text, InlineKeyboardMarkup::new(rows)))
}

pub async fn on_callback(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    data: &str,
    app: &App,
) -> Result<()> {
    let tg_id = tg_id(&q.from)?;
    let (prefix, payload) = data.split_at(CB_PUBLISH.len());
    let (id, space_key) = payload.split_once(':').unwrap_or((payload, ""));
    let id: Uuid = id.parse().context("malformed draft id in callback")?;
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());

    let Some(pending) = db::pending(&app.db, id, tg_id).await? else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::stale_draft(lang))
            .show_alert(true)
            .await?;
        let result = bot.edit_message_reply_markup(chat_id, message_id).await;
        log_unsent("remove buttons of an old draft", result);
        return Ok(());
    };
    // The draft and the page belong together: these are the only two ways to go on.
    if let (Some(page_id), true) = (pending.page_id, prefix != CB_CANCEL) {
        if prefix != CB_REPLACE {
            bot.answer_callback_query(q.id.clone()).await?;
            return Ok(());
        }
        return match replaceable(lang, app, page_id, tg_id).await? {
            Ok((_, space)) => {
                start_publish(bot, lang, q, pending, space, true, chat_id, message_id, app).await
            }
            Err(refusal) => {
                db::delete_pending(&app.db, id).await?;
                bot.answer_callback_query(q.id.clone())
                    .text(&refusal)
                    .show_alert(true)
                    .await?;
                bot.edit_message_text(chat_id, message_id, texts::not_replaced(lang, &refusal))
                    .await?;
                Ok(())
            }
        };
    }
    if prefix == CB_SPACE {
        return choose_space(bot, lang, q, &pending, space_key, chat_id, message_id, app).await;
    }
    let Some(space) = db::membership(&app.db, pending.space_id, tg_id).await? else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::space_unavailable(lang))
            .await?;
        return Ok(());
    };

    match prefix {
        CB_CANCEL => {
            db::delete_pending(&app.db, id).await?;
            bot.answer_callback_query(q.id.clone()).await?;
            bot.edit_message_text(
                chat_id,
                message_id,
                texts::publish_cancelled(lang, &pending.title),
            )
            .await?;
        }
        CB_VISIBILITY => {
            db::set_pending_listed(&app.db, id, !pending.listed).await?;
            bot.answer_callback_query(q.id.clone()).await?;
            let pending = db::pending(&app.db, id, tg_id)
                .await?
                .context("draft vanished")?;
            let (text, keyboard) = preview(bot, lang, &pending, &space, app, None).await?;
            bot.edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await?;
        }
        CB_CHECK => {
            bot.answer_callback_query(q.id.clone()).await?;
            let (text, keyboard) = preview(bot, lang, &pending, &space, app, None).await?;
            // Telegram refuses an edit that changes nothing: GitHub is still silent.
            let result = bot
                .edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await;
            log_unsent("refresh a preview", result);
        }
        CB_SLUG => {
            db::set_awaiting_slug(&app.db, id, tg_id).await?;
            bot.answer_callback_query(q.id.clone()).await?;
            bot.send_message(
                chat_id,
                texts::ask_slug(lang, page::SLUG_MAX_LEN, &pending.slug),
            )
            .await?;
        }
        CB_PUBLISH | CB_OVERWRITE => {
            let warned = prefix == CB_OVERWRITE;
            start_publish(
                bot, lang, q, pending, space, warned, chat_id, message_id, app,
            )
            .await?
        }
        _ => {
            bot.answer_callback_query(q.id.clone()).await?;
        }
    }
    Ok(())
}

/// Moves the draft to the chosen space and turns the question into the preview.
#[allow(clippy::too_many_arguments)]
async fn choose_space(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    pending: &Pending,
    key: &str,
    chat_id: ChatId,
    message_id: MessageId,
    app: &App,
) -> Result<()> {
    let spaces = db::memberships(&app.db, pending.tg_id).await?;
    let mut matching = spaces
        .iter()
        .filter(|s| !s.disconnected && space_key(s) == key);
    let (Some(space), None) = (matching.next(), matching.next()) else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::space_unavailable(lang))
            .await?;
        return Ok(());
    };
    db::set_pending_space(&app.db, pending.id, space.space_id).await?;
    let pending = db::pending(&app.db, pending.id, pending.tg_id)
        .await?
        .context("draft vanished")?;
    bot.answer_callback_query(q.id.clone()).await?;
    let (text, keyboard) = preview(bot, lang, &pending, space, app, None).await?;
    bot.edit_message_text(chat_id, message_id, text)
        .reply_markup(keyboard)
        .await?;
    db::set_pending_message(&app.db, pending.id, chat_id.0, message_id.0).await
}

/// `warned` is whether the sender has seen that they are overwriting a page.
#[allow(clippy::too_many_arguments)]
async fn start_publish(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    pending: Pending,
    space: Membership,
    warned: bool,
    chat_id: ChatId,
    message_id: MessageId,
    app: &App,
) -> Result<()> {
    if space.blocked {
        bot.answer_callback_query(q.id.clone())
            .text(texts::space_blocked_button(lang))
            .show_alert(true)
            .await?;
        return Ok(());
    }
    let limit = app.cfg.rate_limit_per_hour;
    if db::publications_last_hour(&app.db, pending.tg_id).await? >= i64::from(limit) {
        bot.answer_callback_query(q.id.clone())
            .text(texts::rate_limited(lang, limit))
            .show_alert(true)
            .await?;
        return Ok(());
    }
    // Re-checked here, not only when the button was drawn: the page may have
    // appeared since, or the sender may have lost the owner role.
    let target = target(app, &pending, &space).await?;
    let refusal = match target {
        Target::Blocked => Some(texts::slug_taken(lang)),
        Target::Unchecked => Some(texts::address_unchecked(lang)),
        t if t.is_overwrite() && !warned => Some(texts::address_taken_now(lang)),
        _ => None,
    };
    let adds_a_page = matches!(target, Target::New | Target::OverwriteUnknown);
    let max_pages = app.cfg.max_pages_per_space;
    if refusal.is_none()
        && adds_a_page
        && db::count_pages(&app.db, space.space_id, None).await? >= i64::from(max_pages)
    {
        bot.answer_callback_query(q.id.clone())
            .text(texts::too_many_pages(lang, max_pages))
            .show_alert(true)
            .await?;
        return Ok(());
    }
    if let Some(refusal) = refusal {
        bot.answer_callback_query(q.id.clone())
            .text(refusal)
            .show_alert(true)
            .await?;
        let (text, keyboard) = preview(bot, lang, &pending, &space, app, None).await?;
        let result = bot
            .edit_message_text(chat_id, message_id, text)
            .reply_markup(keyboard)
            .await;
        log_unsent("refresh a preview", result);
        return Ok(());
    }
    if !db::claim_pending(&app.db, pending.id, pending.tg_id).await? {
        bot.answer_callback_query(q.id.clone())
            .text(texts::already_publishing(lang))
            .await?;
        return Ok(());
    }
    bot.answer_callback_query(q.id.clone()).await?;
    // Editing without reply_markup also removes the buttons.
    bot.edit_message_text(chat_id, message_id, texts::publishing(lang, &pending.title))
        .await?;

    // GitHub calls and deploy polling take minutes: never block the update handler.
    let busy = app.busy.clone().read_owned().await;
    let (bot, app) = (bot.clone(), app.clone());
    tokio::spawn(async move {
        let merged = run_publish(
            &bot, lang, &app, pending, &space, target, chat_id, message_id,
        )
        .await;
        drop(busy);
        if let Some(deploy) = merged {
            deploy::follow(&bot, &app, &space, &deploy).await;
        }
    });
    Ok(())
}

/// Publishes the draft and shows the outcome. Returns the deploy to wait for.
#[allow(clippy::too_many_arguments)]
async fn run_publish(
    bot: &Tg,
    lang: Lang,
    app: &App,
    pending: Pending,
    space: &Membership,
    target: Target,
    chat_id: ChatId,
    message_id: MessageId,
) -> Option<Deploy> {
    let result = match connect::ensure_admin(bot, app, space).await {
        Ok(()) => publish(app, &pending, space, target, chat_id, message_id).await,
        Err(e) => Err(e),
    };
    let e = match result {
        Ok((deploy, url)) => {
            let text = texts::waiting_for_deploy(lang, &pending.title, &url);
            deploy::edit_status(bot, &deploy, text).await;
            return Some(deploy);
        }
        Err(e) => e,
    };
    tracing::error!(error = ?e, draft = %pending.id, "publish failed");
    if let Err(e) = db::release_pending(&app.db, pending.id).await {
        tracing::error!(error = ?e, "failed to release draft");
    }
    if connect::lost_access(bot, app, space).await {
        let result = bot
            .edit_message_text(chat_id, message_id, texts::space_lost(lang, &space.name()))
            .await;
        log_unsent("say that a space is lost", result);
        return None;
    }
    if e.is::<PageGone>() {
        let text = format!(
            "{} {}",
            texts::not_replaced(lang, &texts::page_not_in_repo(lang)),
            texts::index_hint(lang, space.is_owner())
        );
        let result = bot.edit_message_text(chat_id, message_id, text).await;
        log_unsent("say that a page is gone", result);
        db::delete_pending(&app.db, pending.id).await.ok();
        return None;
    }
    // Give the buttons back so the user can retry.
    let notice = match e.downcast_ref::<AddressTaken>() {
        Some(_) => texts::address_taken_now(lang),
        None => texts::publish_failed(lang),
    };
    let edited = match preview(bot, lang, &pending, space, app, Some(&notice)).await {
        Ok((text, keyboard)) => bot
            .edit_message_text(chat_id, message_id, text)
            .reply_markup(keyboard)
            .await
            .map(drop),
        Err(e) => {
            tracing::error!(error = ?e, "failed to render preview after error");
            bot.edit_message_text(chat_id, message_id, notice)
                .await
                .map(drop)
        }
    };
    if let Err(e) = edited {
        tracing::warn!(error = ?e, "failed to report publish error");
    }
    None
}

/// Commits the page through a merged PR and records it. Errors are logged by
/// the caller; the publication row gets `failed` with the error text.
/// Returns the deploy to wait for and the page address.
async fn publish(
    app: &App,
    p: &Pending,
    space: &Membership,
    target: Target,
    chat_id: ChatId,
    message_id: MessageId,
) -> Result<(Deploy, String)> {
    let path = p.repo_path();
    let url = site::public_url(&space.pages_base_url, &path)
        .with_context(|| format!("no public URL for {path}"))?;
    let existing = db::page(&app.db, p.space_id, &path).await?;
    // Checking the owner's rights took time. The page may be gone, or be another one.
    if p.page_id.is_some() && p.page_id != existing.as_ref().map(|page| page.id) {
        return Err(PageGone.into());
    }
    let action = if target.is_update() {
        "update"
    } else {
        "publish"
    };
    let publication_id = db::insert_publication(
        &app.db,
        &NewPublication {
            space_id: p.space_id,
            path: &path,
            tg_id: p.tg_id,
            action,
            title: &p.title,
            chat_id: chat_id.0,
            message_id: message_id.0,
        },
    )
    .await?;

    let meta_path = format!("{path}/meta.json");
    let result = async {
        let html = String::from_utf8(p.html.clone()).context("draft is not UTF-8")?;
        let html = page::insert_robots_meta(&html);
        let now = Utc::now();
        let meta = site::Meta {
            title: p.title.clone(),
            description: p.description.clone().unwrap_or_default(),
            listed: p.listed,
            published_at: existing.as_ref().map_or(now, |e| e.created_at),
            updated_at: now,
        };
        let meta_json = serde_json::to_string_pretty(&meta)? + "\n";
        let sha256 = Sha256::digest(html.as_bytes()).to_vec();

        let verb = if target.is_update() {
            "Update"
        } else {
            "Publish"
        };
        let title = format!("{verb}: {}", p.title);
        let body = format!("Published via htmldrop\n\nPath: `{path}`");
        let tail = path.rsplit('/').next().unwrap_or("page");
        let branch = format!("publish/{tail}-{}", page::random_id(6));
        let gh = github::client(&app.cfg, space)?;
        let merged = github::commit_via_pr(
            &gh,
            &Change {
                owner: &space.github_owner,
                repo: &space.github_repo,
                branch: &branch,
                title: &title,
                body: &body,
                // The last look, on the commit that ours goes on top of.
                new_dir: (target == Target::New).then_some(path.as_str()),
                existing_dir: (target == Target::Replace).then_some(path.as_str()),
                unchanged: None,
                files: vec![
                    FileChange {
                        path: format!("{path}/index.html"),
                        content: Some(html),
                    },
                    FileChange {
                        path: meta_path.clone(),
                        content: Some(meta_json),
                    },
                ],
            },
        )
        .await?;
        Ok::<_, anyhow::Error>((merged, sha256, now))
    }
    .await;

    let (merged, sha256, now) = match result {
        Ok(ok) => ok,
        Err(e) => {
            db::fail_publication(&app.db, publication_id, &e).await;
            return Err(e);
        }
    };

    let deploy = db::mark_merged(
        &app.db,
        publication_id,
        i32::try_from(merged.pr_number).ok(),
        Some(&merged.merge_sha),
        Some(&sha256),
    )
    .await?;
    let published = Published {
        path: &path,
        listed: p.listed,
        title: &p.title,
        author_tg_id: p.tg_id,
        meta_sha: merged.blobs.get(&meta_path).map(String::as_str),
        at: now,
    };
    db::upsert_page(&app.db, p.space_id, &published).await?;
    db::delete_pending(&app.db, p.id).await?;
    tracing::info!(%publication_id, path, pr = merged.pr_number, action, "page merged");
    Ok((deploy, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_fit_telegram_limit_and_are_recognized() {
        let key = space_key(&crate::github::tests::space("o", "r"));
        for (prefix, extra) in [
            (CB_PUBLISH, String::new()),
            (CB_OVERWRITE, String::new()),
            (CB_CHECK, String::new()),
            (CB_SLUG, String::new()),
            (CB_VISIBILITY, String::new()),
            (CB_CANCEL, String::new()),
            (CB_SPACE, format!(":{key}")),
        ] {
            assert_eq!(prefix.len(), CB_PUBLISH.len());
            let data = format!("{prefix}{}{extra}", Uuid::new_v4());
            assert!(data.len() <= 64);
            assert!(is_upload_callback(&data));
        }
        assert!(!is_upload_callback("mrm:x"));
    }
}
