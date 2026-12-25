//! Comparing the list of pages with the repository: when it is connected, and when the
//! owner of the space sends `/index`. The repository is only read, the bot changes its
//! own list.
//!
//! What the repository says is not trusted. Anyone who can write there chooses the
//! names of folders and the contents of `meta.json`.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::connect;
use crate::db::{self, FoundPage, Membership, Sync, SyncClaim, Synced};
use crate::github::{self, MetaFile};
use crate::manage;
use crate::page;
use crate::telegram::{tg_id, App, Tg};
use crate::texts;

// Callback data.
const CB_INDEX: &str = "syi:"; // syi:<space>: `/index` for this space
const CB_REMOVE: &str = "syr:"; // syr:<space>:<n>: remove up to n pages from the list
const CB_KEEP: &str = "syk:";

/// `meta.json` files read at once, and at most in one comparison.
const PARALLEL: usize = 8;
const READ_LIMIT: usize = 100;
/// A larger `meta.json` counts as broken and is not read.
const META_MAX_BYTES: u64 = 16 * 1024;
/// The space is marked for two minutes, and that includes one or two messages to Telegram
/// before the comparison, 17 seconds each at most. So two comparisons do not overlap.
const TIME_LIMIT: Duration = Duration::from_secs(50);
/// So many pages may disappear from the list without a question.
const REMOVE_FREELY: usize = 3;

pub fn is_sync_callback(data: &str) -> bool {
    [CB_INDEX, CB_REMOVE, CB_KEEP]
        .iter()
        .any(|p| data.starts_with(p))
}

/// Callback data that starts `/index` for a space.
pub fn index_callback(space: &Membership) -> String {
    format!("{CB_INDEX}{}", space.space_id)
}

/// `/index`: says that the comparison goes on, then turns that message into the result.
/// `question` is the message that asked for the space, if there was one.
pub async fn on_index(
    bot: &Tg,
    chat_id: ChatId,
    space: &Membership,
    question: Option<MessageId>,
    app: &App,
) -> Result<()> {
    let claim = db::claim_sync(&app.db, space.space_id, false).await?;
    let (text, mark) = match claim {
        SyncClaim::Claimed(mark) => (texts::SYNCING.to_string(), Some(mark)),
        SyncClaim::Running(seconds) => (texts::sync_running(seconds), None),
        SyncClaim::TooSoon(seconds) => (texts::sync_too_soon(seconds), None),
    };
    let message_id = match question {
        Some(id) => {
            bot.edit_message_text(chat_id, id, text).await.ok();
            id
        }
        None => bot.send_message(chat_id, text).await?.id,
    };
    if let Some(mark) = mark {
        spawn(bot, app, space, mark, 0, chat_id, message_id);
    }
    Ok(())
}

/// Compares in the background and shows the result in the given message.
fn spawn(
    bot: &Tg,
    app: &App,
    space: &Membership,
    mark: DateTime<Utc>,
    confirmed: usize,
    chat_id: ChatId,
    message_id: MessageId,
) {
    let (bot, app, space) = (bot.clone(), app.clone(), space.clone());
    tokio::spawn(async move {
        let (text, keyboard) = match run(&bot, &app, &space, mark, confirmed).await {
            Outcome::Compared(report) => report_view(&space, &report),
            Outcome::Failed => (texts::SYNC_FAILED.to_string(), Default::default()),
            Outcome::Lost => (texts::space_lost(&space.name()), Default::default()),
        };
        let edited = bot
            .edit_message_text(chat_id, message_id, &text)
            .reply_markup(keyboard.clone());
        if let Err(e) = edited.await {
            // The person may have deleted the message; the result comes anyway.
            tracing::warn!(error = ?e, "failed to show the result of a comparison");
            let sent = bot.send_message(chat_id, text).reply_markup(keyboard);
            sent.await.ok();
        }
    });
}

/// The same comparison right after a repository was connected. It is silent if there
/// are no pages. The space is connected whatever happens here.
pub async fn after_connect(bot: &Tg, chat_id: ChatId, space: Membership, app: &App) -> Result<()> {
    let SyncClaim::Claimed(mark) = db::claim_sync(&app.db, space.space_id, false).await? else {
        tracing::info!(space_id = %space.space_id, "compared less than a minute ago");
        return Ok(());
    };
    let (bot, app) = (bot.clone(), app.clone());
    tokio::spawn(async move {
        let (text, keyboard) = match run(&bot, &app, &space, mark, 0).await {
            Outcome::Compared(report) if report == Report::default() => return,
            Outcome::Compared(report) => report_view(&space, &report),
            Outcome::Failed => (
                texts::SYNC_FAILED_AFTER_CONNECT.to_string(),
                Default::default(),
            ),
            // The owner has been told.
            Outcome::Lost => return,
        };
        let sent = bot.send_message(chat_id, text).reply_markup(keyboard);
        if let Err(e) = sent.await {
            tracing::warn!(error = ?e, "failed to show the result of a comparison");
        }
    });
    Ok(())
}

enum Outcome {
    Compared(Report),
    Failed,
    /// The space is disconnected now, and its owner has been told why.
    Lost,
}

/// Runs a comparison that has been claimed. `confirmed` is how many pages the owner has
/// agreed to remove from the list.
async fn run(
    bot: &Tg,
    app: &App,
    space: &Membership,
    mark: DateTime<Utc>,
    confirmed: usize,
) -> Outcome {
    let result = async {
        connect::ensure_admin(bot, app, space).await?;
        compare(app, space, confirmed).await
    };
    let result = tokio::time::timeout(TIME_LIMIT, result).await;
    if let Err(e) = db::end_sync(&app.db, space.space_id, mark).await {
        // The mark runs out by itself.
        tracing::warn!(error = ?e, "failed to record the end of a comparison");
    }
    match result.unwrap_or_else(|_| Err(anyhow::anyhow!("took too long"))) {
        Ok(report) => {
            tracing::info!(space_id = %space.space_id, ?report, "pages compared with the repository");
            Outcome::Compared(report)
        }
        Err(e) => {
            tracing::warn!(error = ?e, space_id = %space.space_id, "pages not compared with the repository");
            if connect::lost_access(bot, app, space).await {
                Outcome::Lost
            } else {
                Outcome::Failed
            }
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub done: Synced,
    /// Pages in the repository, without the skipped ones.
    pub found: usize,
    /// Folders whose names cannot be addresses.
    pub skipped: usize,
    /// Pages that do not fit into the limit.
    pub over_limit: usize,
    /// Pages to remove, if there are too many of them to do it without asking.
    pub ask_to_remove: usize,
    /// Some `meta.json` files were left for the next time.
    pub unread: bool,
    /// GitHub has not listed all files, so nothing was removed.
    pub incomplete: bool,
    /// Differences that were left alone: something was published or deleted there in the
    /// last 15 minutes.
    pub recent: usize,
}

async fn compare(app: &App, space: &Membership, confirmed: usize) -> Result<Report> {
    let started = Utc::now();
    let known = db::known_pages(&app.db, space.space_id).await?;
    let busy = db::busy_paths(&app.db, space.space_id).await?;
    let gh = github::client(&app.cfg, space)?;
    let repo = github::repo_pages(&gh, space).await?;
    let mut report = Report {
        incomplete: !repo.complete,
        ..Report::default()
    };
    let sha = |meta: &Option<MetaFile>| meta.as_ref().map(|m| m.sha.clone());

    // Only a complete answer says that something is not there.
    let mut remove: Vec<String> = Vec::new();
    if repo.complete {
        let gone = known.iter().map(|p| &p.path);
        let gone = gone.filter(|p| !repo.pages.contains_key(*p) && !busy.contains(*p));
        remove.extend(gone.cloned());
    }
    let most = remove.len() > REMOVE_FREELY && remove.len() * 2 > known.len();
    if most && remove.len() > confirmed {
        report.ask_to_remove = remove.len();
        remove.clear();
    }

    let is_valid = |path: &str| {
        let name = path.split_once('/').map_or("", |(_, name)| name);
        page::is_valid_address(name)
    };
    report.found = repo.pages.keys().filter(|p| is_valid(p)).count();
    let same = |path: &String| {
        let listed = known.iter().find(|p| p.path == *path);
        match (listed, repo.pages.get(path)) {
            (Some(page), Some(meta)) => page.meta_sha == sha(meta),
            (None, None) => true,
            _ => false,
        }
    };
    report.recent = busy.iter().filter(|p| !same(p)).count();

    let known_paths: HashSet<_> = known.iter().map(|p| p.path.as_str()).collect();
    let mut new: Vec<(&String, &Option<MetaFile>)> = Vec::new();
    for (path, meta) in &repo.pages {
        if known_paths.contains(path.as_str()) || busy.contains(path) {
            continue;
        }
        if is_valid(path) {
            new.push((path, meta));
        } else {
            report.skipped += 1;
        }
    }
    let limit = app.cfg.max_pages_per_space as usize;
    let room = limit.saturating_sub(known.len() - remove.len());
    report.over_limit = new.len().saturating_sub(room);
    new.truncate(room);

    let changed = known.iter().filter_map(|p| {
        let meta = repo.pages.get(&p.path)?;
        (sha(meta) != p.meta_sha && !busy.contains(&p.path)).then_some((&p.path, meta))
    });
    let mut wanted: Vec<_> = changed.chain(new).collect();
    let readable = |meta: &Option<MetaFile>| match meta {
        Some(m) if m.size <= META_MAX_BYTES => Some(m.sha.clone()),
        _ => None,
    };
    let mut reads = 0;
    let before = wanted.len();
    wanted.retain(|(_, meta)| {
        reads += usize::from(readable(meta).is_some());
        reads <= READ_LIMIT || readable(meta).is_none()
    });
    report.unread = wanted.len() < before;

    let mut metas = Vec::new();
    for part in wanted.chunks(PARALLEL) {
        let mut tasks = JoinSet::new();
        for (path, meta) in part {
            let (gh, space, path) = (gh.clone(), space.clone(), path.to_string());
            let (sha, readable) = (sha(meta), readable(meta));
            tasks.spawn(async move {
                let meta = match readable {
                    Some(sha) => github::read_meta(&gh, &space, &sha).await?,
                    None => None,
                };
                Ok::<_, anyhow::Error>((path, sha, meta))
            });
        }
        while let Some(read) = tasks.join_next().await {
            metas.push(read.context("reading a meta.json panicked")??);
        }
    }

    let (mut add, mut update) = (Vec::new(), Vec::new());
    for (path, meta_sha, meta) in metas {
        let title = meta.as_ref().and_then(|m| page::clean_title(&m.title));
        if known_paths.contains(path.as_str()) {
            update.push((path, title, meta_sha));
            continue;
        }
        // Dates in the future would keep a page on top of the list.
        let date = |pick: fn(&site::Meta) -> chrono::DateTime<Utc>| {
            meta.as_ref().map_or(started, pick).min(started)
        };
        add.push(FoundPage {
            title: title.unwrap_or_else(|| path.clone()),
            meta_sha,
            created_at: date(|m| m.published_at),
            updated_at: date(|m| m.updated_at),
            path,
        });
    }
    let sync = Sync {
        started,
        add,
        remove,
        update,
    };
    report.done = db::apply_sync(&app.db, space, &sync).await?;
    Ok(report)
}

fn report_view(space: &Membership, report: &Report) -> (String, InlineKeyboardMarkup) {
    let mut rows = Vec::new();
    if report.ask_to_remove > 0 {
        rows.push(vec![
            InlineKeyboardButton::callback(
                texts::sync_remove_button(report.ask_to_remove),
                format!("{CB_REMOVE}{}:{}", space.space_id, report.ask_to_remove),
            ),
            InlineKeyboardButton::callback(texts::SYNC_KEEP_BUTTON, CB_KEEP),
        ]);
    } else if report.done != Synced::default() {
        let data = manage::list_callback(space);
        rows.push(vec![InlineKeyboardButton::callback(
            texts::SHOW_LIST_BUTTON,
            data,
        )]);
    }
    let text = texts::synced(&space.name(), report);
    (text, InlineKeyboardMarkup::new(rows))
}

pub async fn on_callback(bot: &Tg, q: &CallbackQuery, data: &str, app: &App) -> Result<()> {
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    let (prefix, payload) = data.split_at(CB_INDEX.len());
    if prefix == CB_KEEP {
        bot.answer_callback_query(q.id.clone()).await?;
        bot.edit_message_text(chat_id, message_id, texts::SYNC_KEPT)
            .await?;
        return Ok(());
    }
    let (space_id, confirmed) = payload.split_once(':').unwrap_or((payload, "0"));
    let (space_id, confirmed): (Uuid, usize) = (space_id.parse()?, confirmed.parse()?);
    let space = db::membership(&app.db, space_id, tg_id(&q.from)?).await?;
    let Some(space) = space.filter(Membership::is_owner) else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::OWNER_ONLY)
            .await?;
        return Ok(());
    };
    if prefix == CB_INDEX {
        bot.answer_callback_query(q.id.clone()).await?;
        return on_index(bot, chat_id, &space, Some(message_id), app).await;
    }
    // The button can be pressed many times before it disappears.
    let mark = match db::claim_sync(&app.db, space_id, true).await? {
        SyncClaim::Claimed(mark) => mark,
        SyncClaim::Running(seconds) | SyncClaim::TooSoon(seconds) => {
            bot.answer_callback_query(q.id.clone())
                .text(texts::sync_too_soon(seconds))
                .show_alert(true)
                .await?;
            return Ok(());
        }
    };
    bot.answer_callback_query(q.id.clone()).await.ok();
    // Without the button, so that it is not pressed twice.
    bot.edit_message_text(chat_id, message_id, texts::SYNCING)
        .await
        .ok();
    // The repository is read again: it may have changed since the question.
    spawn(bot, app, &space, mark, confirmed, chat_id, message_id);
    Ok(())
}
