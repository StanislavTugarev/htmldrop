//! `/privacy` and `/forget_me`. They work for everyone, also for people without
//! access and for blocked ones.

use anyhow::Result;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::db::{self, ForgetOutcome};
use crate::telegram::{log_unsent, tg_id, App, Tg};
use crate::texts;

const CB_FORGET: &str = "fgt:yes";
const CB_KEEP: &str = "fgt:no";

pub fn is_privacy_callback(data: &str) -> bool {
    [CB_FORGET, CB_KEEP].contains(&data)
}

/// Where a person takes the App's access to repositories away.
fn installations_url(app: &App) -> String {
    format!("{}/settings/installations", app.cfg.github_web_url)
}

/// `/forget_me`: says what will be deleted and asks to confirm.
pub async fn on_forget_me(bot: &Tg, chat_id: ChatId, tg_id: i64, app: &App) -> Result<()> {
    let Some(data) = db::personal_data(&app.db, tg_id).await? else {
        bot.send_message(chat_id, texts::NOTHING_TO_FORGET).await?;
        return Ok(());
    };
    let keyboard = InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(texts::FORGET_CONFIRM_BUTTON, CB_FORGET),
        InlineKeyboardButton::callback(texts::CANCEL_BUTTON, CB_KEEP),
    ]]);
    bot.send_message(
        chat_id,
        texts::forget_confirm(&data, &installations_url(app)),
    )
    .reply_markup(keyboard)
    .await?;
    Ok(())
}

pub async fn on_callback(bot: &Tg, q: &CallbackQuery, data: &str, app: &App) -> Result<()> {
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    if data == CB_KEEP {
        bot.answer_callback_query(q.id.clone()).await?;
        bot.edit_message_text(chat_id, message_id, texts::FORGET_CANCELLED)
            .await?;
        return Ok(());
    }
    let ForgetOutcome::Done {
        members,
        new_authors,
    } = db::forget(&app.db, tg_id(&q.from)?).await?
    else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::FORGET_BUSY)
            .show_alert(true)
            .await?;
        return Ok(());
    };
    // No id here: the logs are kept longer than the data.
    tracing::info!("a person has deleted their data");
    let result = bot.answer_callback_query(q.id.clone()).await;
    log_unsent("answer a button", result);
    let text = texts::forgotten(&installations_url(app));
    let result = bot.edit_message_text(chat_id, message_id, text).await;
    log_unsent("confirm that data is deleted", result);

    // The messages do not say who it was. Somebody may have blocked the bot.
    for (member, space) in members {
        let result = bot
            .send_message(ChatId(member), texts::space_closed(&space))
            .await;
        log_unsent("tell members about a closed space", result);
    }
    for (owner, space, pages) in new_authors {
        let result = bot
            .send_message(ChatId(owner), texts::pages_are_yours(&space, pages))
            .await;
        log_unsent("tell an owner about pages", result);
    }
    Ok(())
}
