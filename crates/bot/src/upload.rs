//! Publishing flow: receive an HTML file, show a preview with buttons, commit it
//! through a pull request and wait until GitHub Pages serves it.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use site::escape_html;
use teloxide::net::Download;
use teloxide::prelude::*;
use teloxide::types::{Document, InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use tokio::time::Instant;
use uuid::Uuid;

use crate::db::{self, Membership, NewPending, Pending};
use crate::github::{self, Change, FileChange};
use crate::page;
use crate::telegram::{tg_id, App, Tg, ACCESS_DENIED};

// Callback data: prefix + draft id. Every handler re-reads the draft and the
// sender's membership, so a stale or forwarded button cannot do harm.
const CB_PUBLISH: &str = "pub:";
const CB_SLUG: &str = "slg:";
const CB_VISIBILITY: &str = "vis:";
const CB_CANCEL: &str = "cnl:";

const DEPLOY_POLL_INTERVAL: Duration = Duration::from_secs(10);
const DEPLOY_TIMEOUT: Duration = Duration::from_secs(10 * 60);

const STALE_DRAFT: &str = "Черновик устарел или уже опубликован. Пришлите файл заново.";
const PUBLISH_FAILED: &str =
    "❌ Не удалось опубликовать: GitHub ответил ошибкой. Попробуйте ещё раз чуть позже.";

pub fn is_upload_callback(data: &str) -> bool {
    [CB_PUBLISH, CB_SLUG, CB_VISIBILITY, CB_CANCEL]
        .iter()
        .any(|p| data.starts_with(p))
}

/// What publishing the draft at its current path would do.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    New,
    /// The sender's own page is already there.
    Update,
    /// Someone else's page is there and the sender is the space owner.
    Overwrite,
    /// Someone else's page is there; the sender must pick another slug.
    Blocked,
}

impl Target {
    fn is_update(self) -> bool {
        matches!(self, Target::Update | Target::Overwrite)
    }
}

async fn target(app: &App, p: &Pending, space: &Membership) -> Result<Target> {
    Ok(match db::page(&app.db, p.space_id, &p.repo_path()).await? {
        None => Target::New,
        Some(page) if page.author_tg_id == p.tg_id => Target::Update,
        Some(_) if space.is_owner() => Target::Overwrite,
        Some(_) => Target::Blocked,
    })
}

/// Handles a document from a member: validates it, stores a draft and sends the preview.
pub async fn on_document(
    bot: &Tg,
    msg: &Message,
    doc: &Document,
    tg_id: i64,
    space: &Membership,
    app: &App,
) -> Result<()> {
    let file_name = doc.file_name.as_deref();
    let mime = doc.mime_type.as_ref().map(|m| m.essence_str());
    if !page::is_html_file(file_name, mime) {
        bot.send_message(
            msg.chat.id,
            "Я публикую только HTML-файлы (.html или .htm). Пришлите страницу документом.",
        )
        .await?;
        return Ok(());
    }
    let max = app.cfg.max_html_bytes;
    if doc.file.size as usize > max {
        bot.send_message(msg.chat.id, page::too_large_message(max))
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
        Err(reason) => {
            bot.send_message(msg.chat.id, escape_html(&reason)).await?;
            return Ok(());
        }
    };

    let file_name = file_name.unwrap_or("page.html");
    let title = page::extract_title(&html).unwrap_or_else(|| page::file_stem(file_name));
    let description = page::extract_description(&html);
    let slug = page::suggest_slug(&title);
    let unlisted_id = page::random_id(page::UNLISTED_ID_LEN);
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
        },
    )
    .await?;
    tracing::info!(%id, tg_id, bytes = html.len(), "upload draft created");

    let pending = db::pending(&app.db, id, tg_id)
        .await?
        .context("draft vanished right after insert")?;
    send_preview(bot, msg.chat.id, &pending, space, app).await
}

/// Handles plain text while a draft waits for a new slug. Returns false if no
/// draft is waiting, so the caller can treat the text as something else.
pub async fn on_text(bot: &Tg, msg: &Message, tg_id: i64, text: &str, app: &App) -> Result<bool> {
    let Some(pending) = db::pending_awaiting_slug(&app.db, tg_id).await? else {
        return Ok(false);
    };
    let Some(space) = db::membership(&app.db, pending.space_id, tg_id).await? else {
        db::delete_pending(&app.db, pending.id).await?;
        bot.send_message(msg.chat.id, ACCESS_DENIED).await?;
        return Ok(true);
    };
    let slug = match page::normalize_manual_slug(text) {
        Ok(slug) => slug,
        Err(reason) => {
            bot.send_message(msg.chat.id, escape_html(&reason)).await?;
            return Ok(true);
        }
    };
    db::set_pending_slug(&app.db, pending.id, &slug).await?;

    // The old preview is far up the chat by now: replace it with a fresh one.
    if let (Some(chat_id), Some(message_id)) = (pending.chat_id, pending.message_id) {
        bot.delete_message(ChatId(chat_id), MessageId(message_id))
            .await
            .ok();
    }
    let pending = db::pending(&app.db, pending.id, tg_id)
        .await?
        .context("draft vanished after slug change")?;
    send_preview(bot, msg.chat.id, &pending, &space, app).await?;
    Ok(true)
}

async fn send_preview(
    bot: &Tg,
    chat_id: ChatId,
    pending: &Pending,
    space: &Membership,
    app: &App,
) -> Result<()> {
    let (text, keyboard) = preview(pending, space, app, None).await?;
    let sent = bot
        .send_message(chat_id, text)
        .reply_markup(keyboard)
        .await?;
    db::set_pending_message(&app.db, pending.id, chat_id.0, sent.id.0).await?;
    Ok(())
}

/// Preview text and buttons for a draft, optionally prefixed with a notice.
async fn preview(
    p: &Pending,
    space: &Membership,
    app: &App,
    notice: Option<&str>,
) -> Result<(String, InlineKeyboardMarkup)> {
    let path = p.repo_path();
    let url = site::public_url(&space.pages_base_url, &path)
        .with_context(|| format!("no public URL for {path}"))?;
    let target = target(app, p, space).await?;

    let mut text = String::new();
    if let Some(notice) = notice {
        text.push_str(notice);
        text.push_str("\n\n");
    }
    text.push_str(&format!("📄 <b>{}</b>\n", escape_html(&p.title)));
    match &p.description {
        Some(d) => text.push_str(&format!("{}\n", escape_html(d))),
        None => text.push_str("<i>Без описания</i>\n"),
    }
    text.push_str(&format!(
        "\nАдрес: {}\nВидимость: {}\nФайл: {}, {} КБ\n",
        escape_html(&url),
        if p.listed {
            "в навигаторе"
        } else {
            "только по ссылке (в навигаторе не показывается)"
        },
        escape_html(&p.file_name),
        p.html.len().div_ceil(1024)
    ));
    for w in page::warnings(&String::from_utf8_lossy(&p.html)) {
        text.push_str(&format!("\n⚠️ {}", escape_html(w)));
    }
    match target {
        Target::New => {}
        Target::Update => {
            text.push_str("\nℹ️ По этому адресу уже есть ваша страница — она будет обновлена.")
        }
        Target::Overwrite => text.push_str(
            "\n⚠️ По этому адресу опубликована чужая страница. Как владелец пространства вы можете её перезаписать.",
        ),
        Target::Blocked => text.push_str(
            "\n⛔ Этот адрес занят чужой страницей. Нажмите «Изменить slug» и выберите другой.",
        ),
    }

    let id = p.id;
    let mut rows = Vec::new();
    let publish_label = match target {
        Target::New => Some("Опубликовать"),
        Target::Update => Some("Обновить существующую"),
        Target::Overwrite => Some("Перезаписать"),
        Target::Blocked => None,
    };
    if let Some(label) = publish_label {
        rows.push(vec![InlineKeyboardButton::callback(
            label,
            format!("{CB_PUBLISH}{id}"),
        )]);
    }
    let mut second = Vec::new();
    if p.listed {
        second.push(InlineKeyboardButton::callback(
            "Изменить slug",
            format!("{CB_SLUG}{id}"),
        ));
    }
    second.push(InlineKeyboardButton::callback(
        if p.listed {
            "Сделать unlisted"
        } else {
            "Сделать listed"
        },
        format!("{CB_VISIBILITY}{id}"),
    ));
    rows.push(second);
    rows.push(vec![InlineKeyboardButton::callback(
        "Отмена",
        format!("{CB_CANCEL}{id}"),
    )]);
    Ok((text, InlineKeyboardMarkup::new(rows)))
}

pub async fn on_callback(bot: &Tg, q: &CallbackQuery, data: &str, app: &App) -> Result<()> {
    let tg_id = tg_id(&q.from)?;
    let (prefix, id) = data.split_at(CB_PUBLISH.len());
    let id: Uuid = id.parse().context("malformed draft id in callback")?;
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());

    let Some(pending) = db::pending(&app.db, id, tg_id).await? else {
        bot.answer_callback_query(q.id.clone())
            .text(STALE_DRAFT)
            .show_alert(true)
            .await?;
        bot.edit_message_reply_markup(chat_id, message_id)
            .await
            .ok();
        return Ok(());
    };
    let Some(space) = db::membership(&app.db, pending.space_id, tg_id).await? else {
        bot.answer_callback_query(q.id.clone())
            .text(ACCESS_DENIED)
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
                format!("Публикация «{}» отменена.", escape_html(&pending.title)),
            )
            .await?;
        }
        CB_VISIBILITY => {
            db::set_pending_listed(&app.db, id, !pending.listed).await?;
            bot.answer_callback_query(q.id.clone()).await?;
            let pending = db::pending(&app.db, id, tg_id)
                .await?
                .context("draft vanished")?;
            let (text, keyboard) = preview(&pending, &space, app, None).await?;
            bot.edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await?;
        }
        CB_SLUG => {
            db::set_awaiting_slug(&app.db, id, tg_id).await?;
            bot.answer_callback_query(q.id.clone()).await?;
            bot.send_message(
                chat_id,
                format!(
                    "Пришлите новый адрес страницы (slug): латиница, цифры и дефисы, до {} символов. \
                     Русский текст я транслитерирую сам.\nСейчас: <code>{}</code>",
                    page::SLUG_MAX_LEN,
                    escape_html(&pending.slug)
                ),
            )
            .await?;
        }
        CB_PUBLISH => start_publish(bot, q, pending, space, chat_id, message_id, app).await?,
        _ => {
            bot.answer_callback_query(q.id.clone()).await?;
        }
    }
    Ok(())
}

async fn start_publish(
    bot: &Tg,
    q: &CallbackQuery,
    pending: Pending,
    space: Membership,
    chat_id: ChatId,
    message_id: MessageId,
    app: &App,
) -> Result<()> {
    let limit = app.cfg.rate_limit_per_hour;
    if db::publications_last_hour(&app.db, pending.tg_id).await? >= i64::from(limit) {
        bot.answer_callback_query(q.id.clone())
            .text(format!(
                "Не больше {limit} публикаций в час. Попробуйте чуть позже."
            ))
            .show_alert(true)
            .await?;
        return Ok(());
    }
    // Re-checked here, not only when the button was drawn: the page may have
    // appeared since, or the sender may have lost the owner role.
    let target = target(app, &pending, &space).await?;
    if target == Target::Blocked {
        bot.answer_callback_query(q.id.clone())
            .text("Этот адрес занят чужой страницей. Смените slug.")
            .show_alert(true)
            .await?;
        let (text, keyboard) = preview(&pending, &space, app, None).await?;
        bot.edit_message_text(chat_id, message_id, text)
            .reply_markup(keyboard)
            .await
            .ok();
        return Ok(());
    }
    if !db::claim_pending(&app.db, pending.id, pending.tg_id).await? {
        bot.answer_callback_query(q.id.clone())
            .text("Уже публикую.")
            .await?;
        return Ok(());
    }
    bot.answer_callback_query(q.id.clone()).await?;
    // Editing without reply_markup also removes the buttons.
    bot.edit_message_text(
        chat_id,
        message_id,
        format!("⏳ Публикую «{}»…", escape_html(&pending.title)),
    )
    .await?;

    // GitHub calls and deploy polling take minutes: never block the update handler.
    let (bot, app) = (bot.clone(), app.clone());
    tokio::spawn(async move {
        run_publish(&bot, &app, pending, space, target, chat_id, message_id).await;
    });
    Ok(())
}

struct Published {
    publication_id: Uuid,
    pr_number: u64,
    url: String,
    merge_sha: String,
    sha256: Vec<u8>,
}

async fn run_publish(
    bot: &Tg,
    app: &App,
    pending: Pending,
    space: Membership,
    target: Target,
    chat_id: ChatId,
    message_id: MessageId,
) {
    let published = match publish(app, &pending, &space, target).await {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(error = ?e, draft = %pending.id, "publish failed");
            if let Err(e) = db::release_pending(&app.db, pending.id).await {
                tracing::error!(error = ?e, "failed to release draft");
            }
            // Give the buttons back so the user can retry.
            let edited = match preview(&pending, &space, app, Some(PUBLISH_FAILED)).await {
                Ok((text, keyboard)) => bot
                    .edit_message_text(chat_id, message_id, text)
                    .reply_markup(keyboard)
                    .await
                    .map(drop),
                Err(e) => {
                    tracing::error!(error = ?e, "failed to render preview after error");
                    bot.edit_message_text(chat_id, message_id, PUBLISH_FAILED)
                        .await
                        .map(drop)
                }
            };
            if let Err(e) = edited {
                tracing::warn!(error = ?e, "failed to report publish error");
            }
            return;
        }
    };

    let title = escape_html(&pending.title);
    let url = escape_html(&published.url);
    edit_text(
        bot,
        chat_id,
        message_id,
        format!("✅ «{title}» опубликована, жду деплой GitHub Pages…\n{url}"),
    )
    .await;

    let deployed = wait_for_deploy(app, &published).await;
    let status = if deployed {
        "deployed"
    } else {
        "deploy_timeout"
    };
    if let Err(e) =
        db::update_publication(&app.db, published.publication_id, status, None, None, None).await
    {
        tracing::error!(error = ?e, "failed to record deploy status");
    }
    tracing::info!(publication = %published.publication_id, status, "deploy finished");

    let text = if deployed {
        let navigator = if pending.listed {
            format!(
                "Навигатор: {}/",
                escape_html(space.pages_base_url.trim_end_matches('/'))
            )
        } else {
            "Страница не показывается в навигаторе: она доступна только по ссылке.".to_string()
        };
        format!("🎉 Готово: <a href=\"{url}\">{title}</a>\n{url}\n\n{navigator}")
    } else {
        format!(
            "⚠️ PR #{} смержен, но деплой не подтвердился за 10 минут. \
             Проверьте вкладку Actions: https://github.com/{}/{}/actions\n\nАдрес страницы: {url}",
            published.pr_number,
            escape_html(&space.github_owner),
            escape_html(&space.github_repo),
        )
    };
    edit_text(bot, chat_id, message_id, text).await;
}

async fn edit_text(bot: &Tg, chat_id: ChatId, message_id: MessageId, text: String) {
    if let Err(e) = bot.edit_message_text(chat_id, message_id, text).await {
        tracing::warn!(error = ?e, "failed to edit publish status message");
    }
}

/// Commits the page through a merged PR and records it. Errors are logged by
/// the caller; the publication row gets `failed` with the error text.
async fn publish(app: &App, p: &Pending, space: &Membership, target: Target) -> Result<Published> {
    let path = p.repo_path();
    let url = site::public_url(&space.pages_base_url, &path)
        .with_context(|| format!("no public URL for {path}"))?;
    let existing = db::page(&app.db, p.space_id, &path).await?;
    let action = if target.is_update() {
        "update"
    } else {
        "publish"
    };
    let publication_id =
        db::insert_publication(&app.db, p.space_id, &path, p.tg_id, action).await?;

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
                files: vec![
                    FileChange {
                        path: format!("{path}/index.html"),
                        content: Some(html),
                    },
                    FileChange {
                        path: format!("{path}/meta.json"),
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
            let error = format!("{e:#}");
            let error: String = error.chars().take(2000).collect();
            if let Err(db_err) =
                db::update_publication(&app.db, publication_id, "failed", None, None, Some(&error))
                    .await
            {
                tracing::error!(error = ?db_err, "failed to record publish failure");
            }
            return Err(e);
        }
    };

    let pr_number = i32::try_from(merged.pr_number).ok();
    db::update_publication(
        &app.db,
        publication_id,
        "merged",
        pr_number,
        Some(&merged.merge_sha),
        None,
    )
    .await?;
    db::upsert_page(&app.db, p.space_id, &path, p.listed, &p.title, p.tg_id, now).await?;
    db::delete_pending(&app.db, p.id).await?;
    tracing::info!(%publication_id, path, pr = merged.pr_number, action, "page merged");

    Ok(Published {
        publication_id,
        pr_number: merged.pr_number,
        url,
        merge_sha: merged.merge_sha,
        sha256,
    })
}

/// Polls the page until Pages serves exactly the committed bytes. The query
/// string bypasses the Pages CDN cache.
async fn wait_for_deploy(app: &App, p: &Published) -> bool {
    let url = format!("{}?v={}", p.url, p.merge_sha);
    let deadline = Instant::now() + DEPLOY_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(DEPLOY_POLL_INTERVAL).await;
        match app.http.get(&url).send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(body) if Sha256::digest(&body).as_slice() == p.sha256.as_slice() => return true,
                Ok(_) => tracing::debug!(url, "page served but content is not new yet"),
                Err(e) => tracing::debug!(error = ?e, "failed to read page body"),
            },
            Ok(r) => tracing::debug!(url, status = %r.status(), "page not deployed yet"),
            Err(e) => tracing::debug!(error = ?e, "deploy poll request failed"),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_fit_telegram_limit_and_are_recognized() {
        for prefix in [CB_PUBLISH, CB_SLUG, CB_VISIBILITY, CB_CANCEL] {
            assert_eq!(prefix.len(), CB_PUBLISH.len());
            let data = format!("{prefix}{}", Uuid::new_v4());
            assert!(data.len() <= 64);
            assert!(is_upload_callback(&data));
        }
        assert!(!is_upload_callback("mrm:x"));
    }
}
