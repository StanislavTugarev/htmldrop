//! Commands of the bot's administrator (`BOT_ADMIN`): blocking people and spaces.
//! For everyone else these commands do not exist.

use anyhow::{Context, Result};
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::db::{self, BlockTarget, Person, SpaceInfo};
use crate::telegram::{tg_id, App, Tg};
use crate::texts;

// Callback data. <target> is p:<Telegram id> or r:<GitHub repository id>.
const CB_BLOCK: &str = "adb:"; // adb:<target>: confirmed block
const CB_UNBLOCK: &str = "adu:"; // adu:<target>: from the list
const CB_CANCEL: &str = "adc:";

/// Buttons under the list of blocks. Telegram allows 100.
const LIST_LIMIT: i64 = 50;

pub fn is_admin_callback(data: &str) -> bool {
    [CB_BLOCK, CB_UNBLOCK, CB_CANCEL]
        .iter()
        .any(|p| data.starts_with(p))
}

/// Returns false for commands that are not the administrator's.
pub async fn on_command(
    bot: &Tg,
    chat_id: ChatId,
    name: &str,
    arg: &str,
    app: &App,
) -> Result<bool> {
    match name {
        "block" | "unblock" => {
            let target = match find(app, arg).await? {
                Ok(target) => target,
                Err(problem) => {
                    bot.send_message(chat_id, problem).await?;
                    return Ok(true);
                }
            };
            if name == "unblock" {
                let text = unblock(app, target).await?;
                bot.send_message(chat_id, text).await?;
            } else {
                ask_to_confirm(bot, chat_id, target, app).await?;
            }
        }
        "blocked" => {
            let (text, keyboard) = list_view(app).await?;
            bot.send_message(chat_id, text)
                .reply_markup(keyboard)
                .await?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Finds whom or what a command is about: a Telegram id, `@username`, `owner/repo`
/// or a link to a page or a repository. The error is a text for the administrator.
async fn find(app: &App, arg: &str) -> Result<Result<BlockTarget, String>> {
    if arg.is_empty() {
        return Ok(Err(texts::BLOCK_USAGE.to_string()));
    }
    if let Ok(id) = arg.parse::<i64>() {
        return Ok(Ok(BlockTarget::Person(id)));
    }
    if let Some(username) = arg.strip_prefix('@') {
        let people = db::people_by_username(&app.db, username).await?;
        return Ok(match &people[..] {
            [] => Err(texts::block_not_found(arg)),
            [person] => Ok(BlockTarget::Person(person.tg_id)),
            _ => Err(texts::several_people(&people)),
        });
    }
    let space = db::space_by_address(&app.db, &address(arg)).await?;
    Ok(match space {
        Some(space) => Ok(BlockTarget::Repo(space.repo_id)),
        None => Err(texts::block_not_found(arg)),
    })
}

/// `owner/repo` or an address without the scheme, the query and the slash at the end.
fn address(arg: &str) -> String {
    let link = arg
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let link = link.split(['?', '#']).next().unwrap_or_default();
    match link.strip_prefix("github.com/") {
        // Also a link to something inside the repository.
        Some(path) => path.split('/').take(2).collect::<Vec<_>>().join("/"),
        None => link.trim_end_matches('/').to_string(),
    }
}

fn callback_data(prefix: &str, target: BlockTarget) -> String {
    match target {
        BlockTarget::Person(id) => format!("{prefix}p:{id}"),
        BlockTarget::Repo(id) => format!("{prefix}r:{id}"),
    }
}

fn parse_target(payload: &str) -> Result<BlockTarget> {
    let (kind, id) = payload.split_once(':').context("malformed callback data")?;
    let id = id.parse()?;
    match kind {
        "p" => Ok(BlockTarget::Person(id)),
        "r" => Ok(BlockTarget::Repo(id)),
        _ => anyhow::bail!("malformed callback data"),
    }
}

fn person_name(id: i64, person: Option<&Person>) -> String {
    match person {
        Some(p) => texts::person_with_id(&p.first_name, p.username.as_deref(), id),
        None => texts::person_with_id("", None, id),
    }
}

/// How messages name the target. It may be unknown to the bot: an id typed by hand,
/// or somebody who has deleted their data.
async fn target_name(app: &App, target: BlockTarget) -> Result<String> {
    Ok(match target {
        BlockTarget::Person(id) => person_name(id, db::person(&app.db, id).await?.as_ref()),
        BlockTarget::Repo(id) => match db::space_by_repo(&app.db, id).await? {
            Some(space) => space.name(),
            None => texts::unknown_repo(id),
        },
    })
}

async fn ask_to_confirm(bot: &Tg, chat_id: ChatId, target: BlockTarget, app: &App) -> Result<()> {
    if target == BlockTarget::Person(app.cfg.bot_admin.unwrap_or_default()) {
        bot.send_message(chat_id, texts::BLOCK_YOURSELF).await?;
        return Ok(());
    }
    let name = target_name(app, target).await?;
    let text = match target {
        BlockTarget::Person(id) => {
            let spaces = db::spaces_owned_by(&app.db, id).await?;
            let spaces: Vec<_> = spaces.iter().map(SpaceInfo::name).collect();
            texts::block_person_confirm(&name, &spaces)
        }
        BlockTarget::Repo(id) => {
            let owner = match db::space_by_repo(&app.db, id).await? {
                Some(space) => target_name(app, BlockTarget::Person(space.owner_tg_id)).await?,
                None => String::new(),
            };
            texts::block_space_confirm(&name, &owner)
        }
    };
    let keyboard = InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(
            texts::BLOCK_CONFIRM_BUTTON,
            callback_data(CB_BLOCK, target),
        ),
        InlineKeyboardButton::callback(texts::CANCEL_BUTTON, CB_CANCEL),
    ]]);
    bot.send_message(chat_id, text)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

/// Returns what to tell the administrator.
async fn unblock(app: &App, target: BlockTarget) -> Result<String> {
    let name = target_name(app, target).await?;
    let removed = db::unblock(&app.db, target).await?;
    if removed {
        tracing::info!(?target, "unblocked");
    }
    // A space may be blocked together with its owner too.
    Ok(if db::is_blocked(&app.db, target).await? {
        texts::still_blocked(&name)
    } else if removed {
        texts::unblocked(&name)
    } else {
        texts::not_blocked(&name)
    })
}

async fn list_view(app: &App) -> Result<(String, InlineKeyboardMarkup)> {
    let mut rows = Vec::new();
    for target in db::blocked_targets(&app.db, LIST_LIMIT).await? {
        let name = target_name(app, target).await?;
        rows.push(vec![InlineKeyboardButton::callback(
            texts::unblock_button(&name),
            callback_data(CB_UNBLOCK, target),
        )]);
    }
    let text = texts::blocked_list(rows.is_empty());
    Ok((text.to_string(), InlineKeyboardMarkup::new(rows)))
}

pub async fn on_callback(bot: &Tg, q: &CallbackQuery, data: &str, app: &App) -> Result<()> {
    bot.answer_callback_query(q.id.clone()).await?;
    let (true, Some(message)) = (app.cfg.bot_admin == Some(tg_id(&q.from)?), &q.message) else {
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    let (prefix, payload) = data.split_at(CB_BLOCK.len());
    let text = match prefix {
        CB_BLOCK => {
            let target = parse_target(payload)?;
            db::block(&app.db, target).await?;
            tracing::info!(?target, "blocked");
            texts::blocked(&target_name(app, target).await?)
        }
        CB_UNBLOCK => {
            // The list keeps its other buttons.
            let text = unblock(app, parse_target(payload)?).await?;
            bot.send_message(chat_id, text).await?;
            let (text, keyboard) = list_view(app).await?;
            bot.edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await
                .ok();
            return Ok(());
        }
        _ => texts::BLOCK_CANCELLED.to_string(),
    };
    bot.edit_message_text(chat_id, message_id, text).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_spaces() {
        for (arg, expected) in [
            ("Anna/pages", "Anna/pages"),
            ("https://github.com/anna/pages", "anna/pages"),
            ("github.com/anna/pages/pull/7", "anna/pages"),
            ("https://anna.github.io/pages/", "anna.github.io/pages"),
            (
                "http://anna.github.io/pages/p/x1/?v=2#top",
                "anna.github.io/pages/p/x1",
            ),
        ] {
            assert_eq!(address(arg), expected, "{arg}");
        }
    }

    #[test]
    fn callback_data_round_trip() {
        for target in [BlockTarget::Person(i64::MAX), BlockTarget::Repo(7)] {
            let data = callback_data(CB_BLOCK, target);
            assert!(data.len() <= 64);
            assert_eq!(parse_target(&data[CB_BLOCK.len()..]).unwrap(), target);
        }
        assert!(parse_target("x:1").is_err());
    }
}
