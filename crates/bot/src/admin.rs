//! Commands of the bot's administrator (`BOT_ADMIN`): blocking people and spaces.
//! For everyone else these commands do not exist.

use anyhow::{Context, Result};
use site::Lang;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::db::{self, BlockTarget, SpaceInfo};
use crate::github::{self, AnyRepo};
use crate::telegram::{log_unsent, tg_id, App, Tg};
use crate::texts;

// Callback data. <target> is p:<Telegram id>, r:<repository id>[:<owner's account id>]
// or g:<account id>; the last three are GitHub's.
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

/// What a command is about.
struct Found {
    target: BlockTarget,
    /// Plain text.
    name: String,
    /// Asks to confirm a block.
    question: String,
    /// The owner of the repository, if GitHub was asked.
    github_owner: Option<i64>,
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
            let found = match find(app, arg).await? {
                Ok(found) => found,
                Err(problem) => {
                    bot.send_message(chat_id, problem).await?;
                    return Ok(true);
                }
            };
            if name == "unblock" {
                let text = unblock(app, found.target, &found.name).await?;
                bot.send_message(chat_id, text).await?;
            } else {
                ask_to_confirm(bot, chat_id, &found, app).await?;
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

/// Finds whom or what a command is about: a Telegram id, `@username`, `owner/repo`, a
/// link to a page or a repository, or an id on GitHub. The error is a text for the
/// administrator.
async fn find(app: &App, arg: &str) -> Result<Result<Found, String>> {
    if arg.is_empty() {
        return Ok(Err(texts::BLOCK_USAGE.to_string()));
    }
    let mut from_github = None;
    let target = if let Ok(id) = arg.parse() {
        BlockTarget::Person(id)
    } else if let Some(username) = arg.strip_prefix('@') {
        let people = db::people_by_username(&app.db, username).await?;
        match &people[..] {
            [] => return Ok(Err(texts::block_not_found(arg))),
            [person] => BlockTarget::Person(person.tg_id),
            _ => return Ok(Err(texts::several_people(&people))),
        }
    } else if let Some(id) = arg.strip_prefix("repo:") {
        match id.trim().parse() {
            Ok(id) => BlockTarget::Repo(id),
            Err(_) => return Ok(Err(texts::BLOCK_USAGE.to_string())),
        }
    } else if let Some(id) = arg.strip_prefix("github:") {
        match id.trim().parse() {
            Ok(id) => BlockTarget::Github(id),
            Err(_) => return Ok(Err(texts::BLOCK_USAGE.to_string())),
        }
    } else {
        let address = address(arg);
        let known = db::space_by_address(&app.db, &address).await?;
        from_github = match &known {
            // The space of the owner's main site matches every address on their domain,
            // also those of repositories that the database does not know.
            Some(space) if is_inside_main_site(space, &address) => {
                find_on_github(app, arg, &address).await.ok()
            }
            Some(_) => None,
            // For example, the owner has deleted their data, and the space with it.
            None => match find_on_github(app, arg, &address).await {
                Ok(repo) => Some(repo),
                Err(problem) => return Ok(Err(problem)),
            },
        };
        match (&from_github, &known) {
            (Some(repo), _) => BlockTarget::Repo(repo.repo.id),
            (None, Some(space)) => BlockTarget::Repo(space.repo_id),
            (None, None) => return Ok(Err(texts::block_not_found(arg))),
        }
    };
    let mut name = target_name(app, target).await?;
    let question = match target {
        BlockTarget::Person(id) => {
            let spaces = db::spaces_owned_by(&app.db, id).await?;
            let spaces: Vec<_> = spaces.iter().map(SpaceInfo::name).collect();
            texts::block_person_confirm(&name, &spaces)
        }
        BlockTarget::Repo(id) => match db::space_by_repo(&app.db, id).await? {
            Some(space) => {
                let owner = target_name(app, BlockTarget::Person(space.owner_tg_id)).await?;
                texts::block_space_confirm(&name, &owner)
            }
            None => match &from_github {
                Some(found) => {
                    name = found.repo.full_name();
                    texts::block_unknown_repo_confirm(
                        &name,
                        &found.repo.owner,
                        found.owner_id,
                        found.owner_is_organization,
                    )
                }
                None => texts::block_repo_id_confirm(&name),
            },
        },
        BlockTarget::Github(_) => texts::block_github_confirm(&name),
    };
    Ok(Ok(Found {
        target,
        name,
        question,
        github_owner: from_github.map(|repo| repo.owner_id),
    }))
}

/// Whether the space is `owner/owner.github.io` and the address is deeper in its site.
fn is_inside_main_site(space: &SpaceInfo, address: &str) -> bool {
    match &repositories(address)[..] {
        [_, (_, main)] => space.github_repo.eq_ignore_ascii_case(main),
        _ => false,
    }
}

/// The repository behind an address, or a text for the administrator.
async fn find_on_github(app: &App, arg: &str, address: &str) -> Result<AnyRepo, String> {
    let candidates = repositories(address);
    let Some((owner, name)) = candidates.first() else {
        return Err(texts::block_not_found(arg));
    };
    let mut found = None;
    for (owner, name) in &candidates {
        match github::look_up_repo(&app.cfg, owner, name).await {
            Ok(Some(repo)) => {
                let has_pages = repo.has_pages;
                // Pages may be switched off by now, so keep it unless there is a better one.
                if has_pages || found.is_none() {
                    found = Some(repo);
                }
                if has_pages {
                    break;
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = ?e, "failed to look for a repository to block");
                return Err(texts::github_silent(arg, owner, name));
            }
        }
    }
    found.ok_or_else(|| texts::repo_not_found(arg, owner, name))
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

/// Repositories that an `address` may lead to, as (owner, name): the likely one first.
fn repositories(address: &str) -> Vec<(String, String)> {
    let mut parts = address.split('/').filter(|p| !p.is_empty());
    let (host, first) = (parts.next().unwrap_or_default(), parts.next());
    let mut found = Vec::new();
    if let Some(owner) = host.to_lowercase().strip_suffix(".github.io") {
        // The site of a repository, or a page of the owner's main site.
        found.extend(first.map(|name| (owner.to_string(), name.to_string())));
        found.push((owner.to_string(), format!("{owner}.github.io")));
    } else if let (Some(name), None) = (first, parts.next()) {
        let name = name.strip_suffix(".git").unwrap_or(name);
        found.push((host.to_string(), name.to_string()));
    }
    // They go into the path of a request.
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let valid = |s: &str| s.chars().all(allowed) && !s.trim_matches('.').is_empty();
    found.retain(|(owner, name)| valid(owner) && !owner.contains('.') && valid(name));
    found
}

/// `github_owner` is the account to block together with the target.
fn callback_data(prefix: &str, target: BlockTarget, github_owner: Option<i64>) -> String {
    let (kind, id) = match target {
        BlockTarget::Person(id) => ("p", id),
        BlockTarget::Repo(id) => ("r", id),
        BlockTarget::Github(id) => ("g", id),
    };
    match github_owner {
        Some(owner) => format!("{prefix}{kind}:{id}:{owner}"),
        None => format!("{prefix}{kind}:{id}"),
    }
}

fn parse_target(payload: &str) -> Result<(BlockTarget, Option<i64>)> {
    let mut parts = payload.split(':');
    let kind = parts.next().unwrap_or_default();
    let id = parts.next().context("malformed callback data")?.parse()?;
    let github_owner = parts.next().map(str::parse).transpose()?;
    let target = match kind {
        "p" => BlockTarget::Person(id),
        "r" => BlockTarget::Repo(id),
        "g" => BlockTarget::Github(id),
        _ => anyhow::bail!("malformed callback data"),
    };
    Ok((target, github_owner))
}

/// How messages name the target. It may be unknown to the bot: an id typed by hand,
/// or somebody who has deleted their data.
async fn target_name(app: &App, target: BlockTarget) -> Result<String> {
    Ok(match target {
        BlockTarget::Person(id) => match db::person(&app.db, id).await? {
            Some(p) => texts::person_with_id(&p.first_name, p.username.as_deref(), id),
            None => texts::person_with_id("", None, id),
        },
        BlockTarget::Repo(id) => match db::space_by_repo(&app.db, id).await? {
            Some(space) => space.name(),
            None => texts::unknown_repo(id),
        },
        BlockTarget::Github(id) => texts::github_account(id),
    })
}

async fn ask_to_confirm(bot: &Tg, chat_id: ChatId, found: &Found, app: &App) -> Result<()> {
    if found.target == BlockTarget::Person(app.cfg.bot_admin.unwrap_or_default()) {
        bot.send_message(chat_id, texts::BLOCK_YOURSELF).await?;
        return Ok(());
    }
    let keyboard = InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(
            texts::BLOCK_CONFIRM_BUTTON,
            callback_data(CB_BLOCK, found.target, found.github_owner),
        ),
        InlineKeyboardButton::callback(texts::cancel_button(Lang::En), CB_CANCEL),
    ]]);
    bot.send_message(chat_id, &found.question)
        .reply_markup(keyboard)
        .await?;
    Ok(())
}

/// Returns what to tell the administrator.
async fn unblock(app: &App, target: BlockTarget, name: &str) -> Result<String> {
    let removed = db::unblock(&app.db, target).await?;
    if removed {
        tracing::info!(?target, "unblocked");
    }
    // It may be blocked together with something else too: a space with its owner.
    Ok(if db::is_blocked(&app.db, target).await? {
        texts::still_blocked(name)
    } else if removed {
        texts::unblocked(name)
    } else {
        texts::not_blocked(name)
    })
}

async fn list_view(app: &App) -> Result<(String, InlineKeyboardMarkup)> {
    let mut rows = Vec::new();
    for target in db::blocked_targets(&app.db, LIST_LIMIT).await? {
        let name = target_name(app, target).await?;
        rows.push(vec![InlineKeyboardButton::callback(
            texts::unblock_button(&name),
            callback_data(CB_UNBLOCK, target, None),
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
            let (target, github_owner) = parse_target(payload)?;
            db::block(&app.db, target, github_owner).await?;
            tracing::info!(?target, "blocked");
            texts::blocked(&target_name(app, target).await?)
        }
        CB_UNBLOCK => {
            // The list keeps its other buttons.
            let (target, _) = parse_target(payload)?;
            let text = unblock(app, target, &target_name(app, target).await?).await?;
            bot.send_message(chat_id, text).await?;
            let (text, keyboard) = list_view(app).await?;
            let result = bot
                .edit_message_text(chat_id, message_id, text)
                .reply_markup(keyboard)
                .await;
            log_unsent("refresh the list of blocks", result);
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
    fn repositories_behind_an_address() {
        let found = |arg: &str| {
            let found = repositories(&address(arg));
            let names = found.iter().map(|(owner, name)| format!("{owner}/{name}"));
            names.collect::<Vec<_>>().join(" ")
        };
        for (arg, expected) in [
            ("Anna/Blog", "Anna/Blog"),
            ("https://github.com/anna/blog.git", "anna/blog"),
            ("https://github.com/anna/blog/pull/7", "anna/blog"),
            (
                "https://Anna.github.io/blog/trip/",
                "anna/blog anna/anna.github.io",
            ),
            ("anna.github.io", "anna/anna.github.io"),
            // Nothing that GitHub could answer about.
            ("https://pages.example/trip", ""),
            ("https://github.com/anna", ""),
            ("a/b/c", ""),
            ("anna/..", ""),
            ("anna/x%2Fy", ""),
            ("evil.github.io.example/x", ""),
        ] {
            assert_eq!(found(arg), expected, "{arg}");
        }
    }

    #[test]
    fn callback_data_round_trip() {
        for target in [
            BlockTarget::Person(i64::MAX),
            BlockTarget::Repo(i64::MAX),
            BlockTarget::Github(7),
        ] {
            for owner in [None, Some(i64::MAX)] {
                let data = callback_data(CB_BLOCK, target, owner);
                assert!(data.len() <= 64);
                let parsed = parse_target(&data[CB_BLOCK.len()..]).unwrap();
                assert_eq!(parsed, (target, owner));
            }
        }
        assert!(parse_target("x:1").is_err());
    }
}
