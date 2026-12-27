//! Managing published pages: `/list`, `/delete`, deletion through a pull
//! request and owner notifications about members' publications.

use anyhow::{Context, Result};
use octocrab::Octocrab;
use site::Lang;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use uuid::Uuid;

use crate::connect;
use crate::db::{self, Deploy, Membership, NewPublication, Page};
use crate::deploy;
use crate::github::{self, Change, FileChange};
use crate::page::random_id;
use crate::telegram::{log_unsent, tg_id, App, Tg};
use crate::texts;
use crate::upload;

// Callback data. Payloads are ids only; every press re-reads the page and the
// sender's role.
const CB_LIST: &str = "lst:"; // lst:<space>:<offset>: show a part of the list
const CB_ASK: &str = "dla:"; // dla:<page>: ask to confirm deletion
const CB_CONFIRM: &str = "dly:"; // dly:<page>: confirmed deletion
const CB_CANCEL: &str = "dlc:"; // dlc:<page>: keep the page
const CB_REPLACE: &str = "rpl:"; // rpl:<page>: the next file replaces the page
const CB_REPLACE_CANCEL: &str = "rpc:"; // rpc:<page>: do not wait for the file

const LIST_PAGE_SIZE: i64 = 10;

pub fn is_manage_callback(data: &str) -> bool {
    [
        CB_LIST,
        CB_ASK,
        CB_CONFIRM,
        CB_CANCEL,
        CB_REPLACE,
        CB_REPLACE_CANCEL,
    ]
    .iter()
    .any(|p| data.starts_with(p))
}

/// The author can delete and replace their own page, the space owner any page.
pub fn can_manage(page: &Page, space: &Membership, tg_id: i64) -> bool {
    space.is_owner() || page.author_tg_id == tg_id
}

fn page_url(page: &Page, space: &Membership) -> Result<String> {
    site::public_url(&space.pages_base_url, &page.path)
        .with_context(|| format!("no public URL for {}", page.path))
}

fn url_button(label: String, url: &str) -> Result<InlineKeyboardButton> {
    let url = reqwest::Url::parse(url).with_context(|| format!("invalid page URL {url}"))?;
    Ok(InlineKeyboardButton::url(label, url))
}

/// Callback data that shows the space's list from the start.
pub fn list_callback(space: &Membership) -> String {
    format!("{CB_LIST}{}:0", space.space_id)
}

/// `/list`: the sender's pages, or all pages of the space for its owner.
pub async fn on_list(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    space: &Membership,
    tg_id: i64,
    app: &App,
) -> Result<()> {
    let (text, keyboard) = list_view(lang, space, tg_id, 0, app).await?;
    bot.send_message(chat_id, text)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

async fn list_view(
    lang: Lang,
    space: &Membership,
    tg_id: i64,
    offset: i64,
    app: &App,
) -> Result<(String, InlineKeyboardMarkup)> {
    let author = (!space.is_owner()).then_some(tg_id);
    let total = db::count_pages(&app.db, space.space_id, author).await?;
    if total == 0 {
        return Ok((
            texts::no_pages(lang, &space.name(), space.is_owner()),
            InlineKeyboardMarkup::default(),
        ));
    }
    // The list may have become shorter since the button was drawn.
    let last = (total - 1) / LIST_PAGE_SIZE * LIST_PAGE_SIZE;
    let offset = offset.clamp(0, last);
    let pages = db::list_pages(&app.db, space.space_id, author, LIST_PAGE_SIZE, offset).await?;

    let mut text = texts::pages_header(lang, &space.name(), space.is_owner(), total);
    let mut rows = Vec::new();
    for (page, number) in pages.iter().zip(offset + 1..) {
        let url = page_url(page, space)?;
        let author = texts::display_name(
            &page.author_first_name,
            page.author_username.as_deref(),
            page.author_tg_id,
        );
        text.push_str(&texts::pages_line(
            lang,
            number,
            &page.title,
            &url,
            page.listed,
            (page.author_tg_id != tg_id).then_some(author.as_str()),
        ));
        rows.push(vec![
            url_button(texts::open_numbered_button(lang, number), &url)?,
            InlineKeyboardButton::callback(
                texts::replace_numbered_button(lang, number),
                format!("{CB_REPLACE}{}", page.id),
            ),
            InlineKeyboardButton::callback(
                texts::delete_numbered_button(lang, number),
                format!("{CB_ASK}{}", page.id),
            ),
        ]);
    }
    let mut nav = Vec::new();
    let nav_button = |label: String, offset: i64| {
        InlineKeyboardButton::callback(label, format!("{CB_LIST}{}:{offset}", space.space_id))
    };
    if offset > 0 {
        nav.push(nav_button(
            texts::previous_button(lang),
            offset - LIST_PAGE_SIZE,
        ));
    }
    if offset < last {
        nav.push(nav_button(
            texts::next_button(lang),
            offset + LIST_PAGE_SIZE,
        ));
    }
    if !nav.is_empty() {
        rows.push(nav);
    }
    Ok((text, InlineKeyboardMarkup::new(rows)))
}

/// `/delete <slug|id>`: finds the page in the sender's spaces and asks for
/// confirmation, or for the space if several have such a page.
pub async fn on_delete_command(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    spaces: &[Membership],
    tg_id: i64,
    arg: &str,
    app: &App,
) -> Result<()> {
    if arg.is_empty() {
        bot.send_message(chat_id, texts::delete_usage(lang)).await?;
        return Ok(());
    }
    let name = arg.to_lowercase();
    let mut found = Vec::new();
    for space in spaces {
        let mut page = db::page(&app.db, space.space_id, &format!("pages/{name}")).await?;
        if page.is_none() {
            page = db::page(&app.db, space.space_id, &format!("p/{name}")).await?;
        }
        // Someone else's page gets the same answer as a missing one, so that
        // members cannot probe for unlisted ids.
        if let Some(page) = page.filter(|p| can_manage(p, space, tg_id)) {
            found.push((page, space));
        }
    }
    match &found[..] {
        [] => {
            bot.send_message(chat_id, texts::page_not_found(lang, arg))
                .await?;
            Ok(())
        }
        [(page, space)] => ask_to_confirm(bot, lang, chat_id, page, space, None).await,
        _ => {
            let rows = found.iter().map(|(page, space)| {
                vec![InlineKeyboardButton::callback(
                    space.name(),
                    format!("{CB_ASK}{}", page.id),
                )]
            });
            bot.send_message(chat_id, texts::choose_space(lang))
                .reply_markup(InlineKeyboardMarkup::new(rows))
                .await?;
            Ok(())
        }
    }
}

fn confirm_view(
    lang: Lang,
    page: &Page,
    space: &Membership,
    notice: Option<&str>,
) -> Result<(String, InlineKeyboardMarkup)> {
    let text = texts::delete_confirm(lang, notice, &page.title, &page_url(page, space)?);
    let keyboard = InlineKeyboardMarkup::new(vec![vec![
        InlineKeyboardButton::callback(
            texts::delete_confirm_button(lang),
            format!("{CB_CONFIRM}{}", page.id),
        ),
        InlineKeyboardButton::callback(
            texts::cancel_button(lang),
            format!("{CB_CANCEL}{}", page.id),
        ),
    ]]);
    Ok((text, keyboard))
}

/// Sends a confirmation as a new message, or turns `edit` into one.
async fn ask_to_confirm(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    page: &Page,
    space: &Membership,
    edit: Option<(MessageId, String)>,
) -> Result<()> {
    let notice = edit.as_ref().map(|(_, notice)| notice.as_str());
    let (text, keyboard) = confirm_view(lang, page, space, notice)?;
    match edit {
        Some((message_id, _)) => {
            bot.edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await?
        }
        None => {
            bot.send_message(chat_id, text)
                .reply_markup(keyboard)
                .await?
        }
    };
    Ok(())
}

pub async fn on_callback(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    data: &str,
    app: &App,
) -> Result<()> {
    let tg_id = tg_id(&q.from)?;
    let (prefix, payload) = data.split_at(CB_LIST.len());
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    let alert = |text: String| {
        bot.answer_callback_query(q.id.clone())
            .text(text)
            .show_alert(true)
    };

    if prefix == CB_LIST {
        let (space_id, offset) = payload
            .split_once(':')
            .context("malformed list callback data")?;
        let Some(space) = db::membership(&app.db, space_id.parse()?, tg_id).await? else {
            alert(texts::space_unavailable(lang)).await?;
            return Ok(());
        };
        bot.answer_callback_query(q.id.clone()).await?;
        let (text, keyboard) = list_view(lang, &space, tg_id, offset.parse()?, app).await?;
        bot.edit_message_text(chat_id, message_id, text)
            .reply_markup(keyboard)
            .await?;
        return Ok(());
    }

    let page_id: Uuid = payload.parse().context("malformed page id in callback")?;
    if prefix == CB_REPLACE_CANCEL {
        db::forget_replacement(&app.db, tg_id, page_id).await?;
        bot.answer_callback_query(q.id.clone()).await?;
        bot.edit_message_text(chat_id, message_id, texts::replace_cancelled(lang))
            .await?;
        return Ok(());
    }
    if prefix == CB_REPLACE {
        let page = match upload::replaceable(lang, app, page_id, tg_id).await? {
            Ok((page, _)) => page,
            Err(refusal) => {
                alert(refusal).await?;
                return Ok(());
            }
        };
        db::expect_replacement(&app.db, tg_id, page.id).await?;
        bot.answer_callback_query(q.id.clone()).await?;
        let cancel = InlineKeyboardButton::callback(
            texts::cancel_button(lang),
            format!("{CB_REPLACE_CANCEL}{}", page.id),
        );
        bot.send_message(chat_id, texts::ask_for_replacement(lang, &page.title))
            .reply_markup(InlineKeyboardMarkup::new([[cancel]]))
            .await?;
        return Ok(());
    }
    let Some(page) = db::page_by_id(&app.db, page_id).await? else {
        alert(texts::page_gone(lang)).await?;
        // A list or a notification keeps its other buttons.
        if prefix != CB_ASK {
            let result = bot
                .edit_message_text(chat_id, message_id, texts::page_gone(lang))
                .await;
            log_unsent("say that a page is gone", result);
        }
        return Ok(());
    };
    let space = db::membership(&app.db, page.space_id, tg_id).await?;
    let Some(space) = space.filter(|s| can_manage(&page, s, tg_id)) else {
        alert(texts::cannot_delete(lang)).await?;
        return Ok(());
    };

    match prefix {
        CB_ASK => {
            bot.answer_callback_query(q.id.clone()).await?;
            ask_to_confirm(bot, lang, chat_id, &page, &space, None).await?;
        }
        CB_CANCEL => {
            bot.answer_callback_query(q.id.clone()).await?;
            bot.edit_message_text(
                chat_id,
                message_id,
                texts::delete_cancelled(lang, &page.title),
            )
            .await?;
        }
        CB_CONFIRM => {
            if !db::claim_page_deletion(&app.db, page.id).await? {
                alert(texts::already_deleting(lang)).await?;
                return Ok(());
            }
            // The page is claimed: from here on only `run_delete` may stop, and it
            // releases the claim. Failing to update the chat must not.
            let result = bot.answer_callback_query(q.id.clone()).await;
            log_unsent("answer a button", result);
            let result = bot
                .edit_message_text(chat_id, message_id, texts::deleting(lang, &page.title))
                .await;
            log_unsent("show that a page is being deleted", result);
            let busy = app.busy.clone().read_owned().await;
            let (bot, app) = (bot.clone(), app.clone());
            tokio::spawn(async move {
                let merged =
                    run_delete(&bot, lang, &app, page, &space, tg_id, chat_id, message_id).await;
                drop(busy);
                if let Some(deploy) = merged {
                    deploy::follow(&bot, &app, &space, &deploy).await;
                }
            });
        }
        _ => {
            bot.answer_callback_query(q.id.clone()).await?;
        }
    }
    Ok(())
}

/// Deletes the page and shows the outcome. Returns the deploy to wait for: the
/// files are removed by then, but a failed deploy would keep the page online.
#[allow(clippy::too_many_arguments)]
async fn run_delete(
    bot: &Tg,
    lang: Lang,
    app: &App,
    page: Page,
    space: &Membership,
    tg_id: i64,
    chat_id: ChatId,
    message_id: MessageId,
) -> Option<Deploy> {
    let result = async {
        connect::ensure_admin(bot, app, space).await?;
        let gh = github::client(&app.cfg, space)?;
        let url = page_url(&page, space)?;
        let (deploy, was_there) =
            delete_page(app, &gh, &page, space, tg_id, chat_id, message_id).await?;
        Ok::<_, anyhow::Error>((deploy, was_there, url))
    }
    .await;
    let e = match result {
        Ok((deploy, was_there, url)) => {
            let text = texts::waiting_for_removal(lang, &page.title, &url);
            deploy::edit_status(bot, &deploy, text).await;
            if !was_there {
                // On its own: the status message changes when the deploy ends.
                let text = texts::was_not_in_repo(lang, &page.title, space.is_owner());
                let result = bot.send_message(chat_id, text).await;
                log_unsent("say that a page was not in the repository", result);
            }
            return Some(deploy);
        }
        Err(e) => e,
    };
    tracing::error!(error = ?e, page = %page.id, path = page.path, "deletion failed");
    if let Err(e) = db::release_page_deletion(&app.db, page.id).await {
        tracing::error!(error = ?e, "failed to release page after a failed deletion");
    }
    if connect::lost_access(bot, app, space).await {
        let result = bot
            .edit_message_text(chat_id, message_id, texts::space_lost(lang, &space.name()))
            .await;
        log_unsent("say that a space is lost", result);
        return None;
    }
    // Give the buttons back so the user can retry.
    let edit = Some((message_id, texts::delete_failed(lang)));
    if let Err(e) = ask_to_confirm(bot, lang, chat_id, &page, space, edit).await {
        tracing::warn!(error = ?e, "failed to report a failed deletion");
    }
    None
}

/// Removes the page's files through a merged PR, then its database row. Files
/// already gone from the repository (removed by hand) are not an error.
/// Returns the deploy to wait for and whether there was anything to delete.
async fn delete_page(
    app: &App,
    gh: &Octocrab,
    page: &Page,
    space: &Membership,
    tg_id: i64,
    chat_id: ChatId,
    message_id: MessageId,
) -> Result<(Deploy, bool)> {
    let publication_id = db::insert_publication(
        &app.db,
        &NewPublication {
            space_id: page.space_id,
            path: &page.path,
            tg_id,
            action: "delete",
            title: &page.title,
            chat_id: chat_id.0,
            message_id: message_id.0,
        },
    )
    .await?;
    let result = async {
        let files = github::files_under(gh, space, &page.path).await?;
        if files.is_empty() {
            return Ok(None);
        }
        let tail = page.path.rsplit('/').next().unwrap_or("page");
        let change = Change {
            owner: &space.github_owner,
            repo: &space.github_repo,
            branch: &format!("delete/{tail}-{}", random_id(6)),
            title: &format!("Delete: {}", page.title),
            body: &format!("Deleted via htmldrop\n\nPath: `{}`", page.path),
            new_dir: None,
            existing_dir: None,
            unchanged: None,
            files: files
                .into_iter()
                .map(|path| FileChange {
                    path,
                    content: None,
                })
                .collect(),
        };
        github::commit_via_pr(gh, &change).await.map(Some)
    }
    .await;
    let merged = match result {
        Ok(merged) => merged,
        Err(e) => {
            db::fail_publication(&app.db, publication_id, &e).await;
            return Err(e);
        }
    };

    let pr_number = merged
        .as_ref()
        .and_then(|m| i32::try_from(m.pr_number).ok());
    let merge_sha = merged.as_ref().map(|m| m.merge_sha.as_str());
    let deploy = db::mark_merged(&app.db, publication_id, pr_number, merge_sha, None).await?;
    db::delete_page(&app.db, page.id).await?;
    tracing::info!(%publication_id, path = page.path, ?pr_number, "page removed from the repository");
    Ok((deploy, merged.is_some()))
}

/// Tells the space owner that a member published or updated a page.
pub async fn notify_owner(bot: &Tg, app: &App, space: &Membership, path: &str, updated: bool) {
    if let Err(e) = try_notify_owner(bot, app, space, path, updated).await {
        // For example, the owner has never started the bot.
        tracing::warn!(error = ?e, "failed to notify space owner about a publication");
    }
}

async fn try_notify_owner(
    bot: &Tg,
    app: &App,
    space: &Membership,
    path: &str,
    updated: bool,
) -> Result<()> {
    // Deleted while the deploy was running: nothing to report.
    let Some(page) = db::page(&app.db, space.space_id, path).await? else {
        return Ok(());
    };
    let url = page_url(&page, space)?;
    let lang = db::language_of(&app.db, space.owner_tg_id).await;
    let name = texts::display_name(
        &page.author_first_name,
        page.author_username.as_deref(),
        page.author_tg_id,
    );
    let keyboard = InlineKeyboardMarkup::new(vec![vec![
        url_button(texts::open_button(lang), &url)?,
        InlineKeyboardButton::callback(
            texts::take_down_button(lang),
            format!("{CB_ASK}{}", page.id),
        ),
    ]]);
    bot.send_message(
        ChatId(space.owner_tg_id),
        texts::member_published(lang, &name, updated, &page.title, &url, page.listed),
    )
    .reply_markup(keyboard)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use chrono::Utc;
    use serde_json::{json, Value};
    use teloxide::types::ParseMode;

    use crate::config::tests::test_config;
    use crate::db::tests::{test_pool, test_space, unique_id};
    use crate::github::tests::{body_of, calls, fake_github};

    type Sent = Arc<Mutex<Vec<(String, Value)>>>;

    /// Fake Telegram API: records calls as (method, body) and answers with a message.
    async fn fake_telegram() -> (Tg, Sent) {
        let sent: Sent = Arc::default();
        let log = sent.clone();
        let handler = move |uri: axum::http::Uri, body: String| async move {
            let method = uri.path().rsplit('/').next().unwrap().to_string();
            let result = if method == "AnswerCallbackQuery" {
                json!(true)
            } else {
                message(1)
            };
            let body = serde_json::from_str(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push((method, body));
            axum::Json(json!({ "ok": true, "result": result }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new().fallback(handler);
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let bot = Bot::new("1:TEST")
            .set_api_url(reqwest::Url::parse(&url).unwrap())
            .parse_mode(ParseMode::Html);
        (bot, sent)
    }

    fn message(chat_id: i64) -> Value {
        json!({
            "message_id": 5, "date": 0, "text": "x",
            "chat": { "id": chat_id, "type": "private", "first_name": "U" },
        })
    }

    fn press(tg_id: i64, data: &str) -> CallbackQuery {
        serde_json::from_value(json!({
            "id": "1", "chat_instance": "1", "data": data, "message": message(tg_id),
            "from": { "id": tg_id, "is_bot": false, "first_name": "U" },
        }))
        .unwrap()
    }

    /// Takes everything sent so far.
    fn take(sent: &Sent) -> Vec<(String, Value)> {
        std::mem::take(&mut sent.lock().unwrap())
    }

    fn button_data(body: &Value) -> Vec<String> {
        // teloxide sends reply_markup as an object in JSON requests.
        body["reply_markup"]["inline_keyboard"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row.as_array().unwrap())
            .map(|b| {
                let value = b.get("callback_data").or(b.get("url")).unwrap();
                value.as_str().unwrap().to_string()
            })
            .collect()
    }

    struct World {
        app: App,
        owner: i64,
        author: i64,
        stranger: i64,
        space_id: Uuid,
    }

    impl World {
        /// A space with an owner and two members, or `None` without a test database.
        async fn new() -> Option<World> {
            let db = test_pool().await?;
            let owner = unique_id();
            let space_id = test_space(&db, owner).await;
            let (author, stranger) = (unique_id(), unique_id());
            for (tg_id, name) in [(author, "Author"), (stranger, "Stranger")] {
                let code = random_id(20);
                let expires = Utc::now() + chrono::Duration::hours(1);
                db::create_invite(&db, &code, space_id, owner, expires, 1)
                    .await
                    .unwrap();
                db::accept_invite(&db, &code, &db::tests::named(tg_id, None, name), 50)
                    .await
                    .unwrap();
            }
            let app = App {
                db,
                bot_username: "htmldrop_bot".into(),
                cfg: Arc::new(test_config()),
                http: reqwest::Client::new(),
                busy: Arc::default(),
                followed: Arc::default(),
            };
            Some(World {
                app,
                owner,
                author,
                stranger,
                space_id,
            })
        }

        async fn space(&self, tg_id: i64) -> Membership {
            db::membership(&self.app.db, self.space_id, tg_id)
                .await
                .unwrap()
                .unwrap()
        }

        async fn add_page(&self, path: &str, title: &str) -> Page {
            let page = db::tests::published(path, title, self.author, Utc::now());
            let id = db::upsert_page(&self.app.db, self.space_id, &page)
                .await
                .unwrap();
            db::page_by_id(&self.app.db, id).await.unwrap().unwrap()
        }

        async fn last_publication(&self) -> (String, String, Option<i32>, Option<String>) {
            let r = sqlx::query!(
                r#"SELECT action, status, pr_number, error FROM publications
                   WHERE space_id = $1 ORDER BY created_at DESC LIMIT 1"#,
                self.space_id
            )
            .fetch_one(&self.app.db)
            .await
            .unwrap();
            (r.action, r.status, r.pr_number, r.error)
        }
    }

    #[test]
    fn callbacks_fit_telegram_limit_and_are_recognized() {
        for data in [
            format!("{CB_LIST}{}:{}", Uuid::new_v4(), 1_000_000),
            format!("{CB_ASK}{}", Uuid::new_v4()),
            format!("{CB_CONFIRM}{}", Uuid::new_v4()),
            format!("{CB_CANCEL}{}", Uuid::new_v4()),
        ] {
            assert!(data.len() <= 64, "{} bytes", data.len());
            assert!(is_manage_callback(&data));
        }
        assert!(!is_manage_callback("pub:x"));
    }

    #[tokio::test]
    async fn list_shows_own_pages_to_members_and_all_to_the_owner() {
        let Some(w) = World::new().await else { return };
        let (bot, sent) = fake_telegram().await;
        for i in 0..11 {
            w.add_page(&format!("pages/n{i}"), &format!("Page <{i}>"))
                .await;
        }
        w.add_page("p/abcdefghij", "Hidden").await;

        // A member without pages sees none, not even the count.
        let space = w.space(w.stranger).await;
        on_list(&bot, Lang::En, ChatId(1), &space, w.stranger, &w.app)
            .await
            .unwrap();
        let text = take(&sent)[0].1["text"].as_str().unwrap().to_string();
        assert!(text.starts_with("You have no pages"), "{text}");

        // The owner sees everything with the author's name, ten per message.
        let space = w.space(w.owner).await;
        on_list(&bot, Lang::En, ChatId(1), &space, w.owner, &w.app)
            .await
            .unwrap();
        let (_, body) = take(&sent).remove(0);
        let text = body["text"].as_str().unwrap();
        assert!(text.contains("</b>: 12 pages"), "{text}");
        assert!(text.contains("Hidden</a> (unlisted) — Author"), "{text}");
        assert!(text.contains("Page &lt;10&gt;"), "{text}");
        let buttons = button_data(&body);
        assert_eq!(buttons.len(), 10 * 3 + 1);
        assert!(buttons[0].ends_with("/p/abcdefghij/"), "{}", buttons[0]);

        // "Next" shows the remaining two and offers only the way back.
        on_callback(
            &bot,
            Lang::En,
            &press(w.owner, &buttons[30]),
            &buttons[30],
            &w.app,
        )
        .await
        .unwrap();
        let calls = take(&sent);
        assert_eq!(calls[1].0, "EditMessageText");
        assert!(calls[1].1["text"].as_str().unwrap().contains("\n12. "));
        assert_eq!(button_data(&calls[1].1).len(), 2 * 3 + 1);

        // The author's own list does not repeat their name.
        let space = w.space(w.author).await;
        on_list(&bot, Lang::En, ChatId(1), &space, w.author, &w.app)
            .await
            .unwrap();
        let text = take(&sent)[0].1["text"].as_str().unwrap().to_string();
        assert!(
            text.contains("published by you") && !text.contains("— Author"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn only_the_author_and_the_owner_can_delete() {
        let Some(w) = World::new().await else { return };
        let (bot, sent) = fake_telegram().await;
        let page = w.add_page("p/abcdefghij", "Hidden").await;

        for (tg_id, allowed) in [(w.stranger, false), (w.author, true), (w.owner, true)] {
            let space = w.space(tg_id).await;
            on_delete_command(
                &bot,
                Lang::En,
                ChatId(1),
                &[space],
                tg_id,
                "ABCDEFGHIJ",
                &w.app,
            )
            .await
            .unwrap();
            let text = take(&sent)[0].1["text"].as_str().unwrap().to_string();
            assert_eq!(text.contains("git history"), allowed, "{text}");
            assert_eq!(text.contains("There is no page"), !allowed, "{text}");
        }

        // A forged or forwarded button is refused at every step.
        let outsider = unique_id();
        for tg_id in [w.stranger, outsider] {
            for prefix in [CB_ASK, CB_CONFIRM, CB_CANCEL] {
                let data = format!("{prefix}{}", page.id);
                on_callback(&bot, Lang::En, &press(tg_id, &data), &data, &w.app)
                    .await
                    .unwrap();
                let calls = take(&sent);
                assert_eq!(calls.len(), 1, "only the alert: {calls:?}");
                assert_eq!(calls[0].1["text"], texts::cannot_delete(Lang::En));
            }
        }

        // While a deletion is running, a second press does nothing.
        assert!(db::claim_page_deletion(&w.app.db, page.id).await.unwrap());
        let data = format!("{CB_CONFIRM}{}", page.id);
        on_callback(&bot, Lang::En, &press(w.owner, &data), &data, &w.app)
            .await
            .unwrap();
        let calls = take(&sent);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["text"], texts::already_deleting(Lang::En));
    }

    #[tokio::test]
    async fn failed_deletion_can_be_retried() {
        let Some(w) = World::new().await else { return };
        let (bot, sent) = fake_telegram().await;
        let page = w.add_page("pages/x", "X").await;
        // Nobody answers at the address of GitHub in the test config.
        assert!(db::claim_page_deletion(&w.app.db, page.id).await.unwrap());
        let (id, space) = (page.id, w.space(w.owner).await);
        let (chat, message) = (ChatId(1), MessageId(5));
        let merged = run_delete(&bot, Lang::En, &w.app, page, &space, w.owner, chat, message).await;
        assert!(merged.is_none());
        let (method, body) = take(&sent).remove(0);
        assert_eq!(method, "EditMessageText");
        assert!(body["text"]
            .as_str()
            .unwrap()
            .starts_with(&texts::delete_failed(Lang::En)));
        assert_eq!(button_data(&body)[0], format!("{CB_CONFIRM}{id}"));
        assert!(
            db::claim_page_deletion(&w.app.db, id).await.unwrap(),
            "released"
        );
    }

    #[tokio::test]
    async fn deletes_files_through_a_pull_request() {
        let Some(w) = World::new().await else { return };
        let mut space = w.space(w.owner).await;
        (space.github_owner, space.github_repo) = ("o".into(), "r".into());

        // A failed merge keeps the page and records the error.
        let page = w.add_page("pages/x", "X").await;
        let (gh, _) = fake_github(true).await;
        assert!(
            delete_page(&w.app, &gh, &page, &space, w.owner, ChatId(1), MessageId(5))
                .await
                .is_err()
        );
        let (action, status, _, error) = w.last_publication().await;
        assert_eq!((action.as_str(), status.as_str()), ("delete", "failed"));
        assert!(error.unwrap().contains("merging pull request"));
        assert!(db::page_by_id(&w.app.db, page.id).await.unwrap().is_some());

        let (gh, log) = fake_github(false).await;
        delete_page(&w.app, &gh, &page, &space, w.owner, ChatId(1), MessageId(5))
            .await
            .unwrap();
        let tree = body_of(&log, "POST /repos/o/r/git/trees");
        let deleted: Vec<_> = tree["tree"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["path"].as_str().unwrap(), e["sha"].is_null()))
            .collect();
        assert_eq!(
            deleted,
            [
                ("pages/x/index.html", true),
                ("pages/x/meta.json", true),
                ("pages/x/img/a.svg", true),
            ]
        );
        assert_eq!(body_of(&log, "POST /repos/o/r/pulls")["title"], "Delete: X");
        let (_, status, pr, _) = w.last_publication().await;
        assert_eq!((status.as_str(), pr), ("merged", Some(42)));
        assert!(db::page_by_id(&w.app.db, page.id).await.unwrap().is_none());

        // Files removed from the repository by hand: only the row is left to delete.
        let page = w.add_page("pages/gone", "Gone").await;
        let (gh, log) = fake_github(false).await;
        delete_page(&w.app, &gh, &page, &space, w.owner, ChatId(1), MessageId(5))
            .await
            .unwrap();
        assert_eq!(calls(&log), ["GET /repos/o/r/git/trees/main"]);
        assert!(db::page_by_id(&w.app.db, page.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn owner_is_notified_with_working_buttons() {
        let Some(w) = World::new().await else { return };
        let (bot, sent) = fake_telegram().await;
        let page = w.add_page("pages/x", "X").await;
        let space = w.space(w.author).await;
        notify_owner(&bot, &w.app, &space, &page.path, false).await;
        let (method, body) = take(&sent).remove(0);
        assert_eq!(method, "SendMessage");
        assert_eq!(body["chat_id"], w.owner);
        assert!(body["text"]
            .as_str()
            .unwrap()
            .starts_with("ℹ️ Author published a page"));
        let buttons = button_data(&body);
        assert!(buttons[0].starts_with("https://") && buttons[0].ends_with("/x/"));

        // "Take down" asks first, in a new message.
        on_callback(
            &bot,
            Lang::En,
            &press(w.owner, &buttons[1]),
            &buttons[1],
            &w.app,
        )
        .await
        .unwrap();
        let calls = take(&sent);
        assert_eq!(calls[1].0, "SendMessage");
        assert_eq!(
            button_data(&calls[1].1)[0],
            format!("{CB_CONFIRM}{}", page.id)
        );
    }
}
