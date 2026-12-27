//! `/privacy` and `/forget_me`. They work for everyone, also for people without
//! access and for blocked ones.

use anyhow::Result;
use site::Lang;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::db::{self, ForgetOutcome};
use crate::telegram::{log_unsent, remove_chat_menu, tg_id, App, Tg};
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
pub async fn on_forget_me(
    bot: &Tg,
    lang: Lang,
    chat_id: ChatId,
    tg_id: i64,
    app: &App,
) -> Result<()> {
    let Some(data) = db::personal_data(&app.db, tg_id).await? else {
        bot.send_message(chat_id, texts::nothing_to_forget(lang))
            .await?;
        return Ok(());
    };
    let keyboard = InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(texts::forget_confirm_button(lang), CB_FORGET),
        InlineKeyboardButton::callback(texts::cancel_button(lang), CB_KEEP),
    ]]);
    bot.send_message(
        chat_id,
        texts::forget_confirm(lang, &data, &installations_url(app)),
    )
    .reply_markup(keyboard)
    .await?;
    Ok(())
}

pub async fn on_callback(
    bot: &Tg,
    lang: Lang,
    q: &CallbackQuery,
    data: &str,
    app: &App,
) -> Result<()> {
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    if data == CB_KEEP {
        bot.answer_callback_query(q.id.clone()).await?;
        bot.edit_message_text(chat_id, message_id, texts::forget_cancelled(lang))
            .await?;
        return Ok(());
    }
    let ForgetOutcome::Done {
        members,
        new_authors,
    } = db::forget(&app.db, tg_id(&q.from)?).await?
    else {
        bot.answer_callback_query(q.id.clone())
            .text(texts::forget_busy(lang))
            .show_alert(true)
            .await?;
        return Ok(());
    };
    // No id here: the logs are kept longer than the data.
    tracing::info!("a person has deleted their data");
    let result = bot.answer_callback_query(q.id.clone()).await;
    log_unsent("answer a button", result);
    let text = texts::forgotten(lang, &installations_url(app));
    let result = bot.edit_message_text(chat_id, message_id, text).await;
    log_unsent("confirm that data is deleted", result);
    remove_chat_menu(bot, chat_id).await;

    // The messages do not say who it was. Somebody may have blocked the bot.
    for (member, space) in members {
        let member_lang = db::language_of(&app.db, member).await;
        let result = bot
            .send_message(ChatId(member), texts::space_closed(member_lang, &space))
            .await;
        log_unsent("tell members about a closed space", result);
    }
    for (owner, space, pages) in new_authors {
        let owner_lang = db::language_of(&app.db, owner).await;
        let result = bot
            .send_message(
                ChatId(owner),
                texts::pages_are_yours(owner_lang, &space, pages),
            )
            .await;
        log_unsent("tell an owner about pages", result);
    }
    Ok(())
}
