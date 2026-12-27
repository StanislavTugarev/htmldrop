//! `/language`, and the language of a space's site: a button in `/spaces` that writes
//! `lang` to `site.json` through a pull request.

use anyhow::{Context, Result};
use serde_json::{Map, Value};
use site::{Lang, SiteConfig};
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use uuid::Uuid;

use crate::connect;
use crate::db::{self, Membership};
use crate::github::{self, Change, FileChange, Unchanged};
use crate::page::random_id;
use crate::telegram::{account_of, log_unsent, tg_id, update_chat_menu, App, Tg};
use crate::texts;

// Callback data. <code> is one of the three known ones, everything else is ignored.
const CB_LANGUAGE: &str = "lng:"; // lng:<code>: speak this language
const CB_SITE_ASK: &str = "sta:"; // sta:<space>: ask for the language of the site
const CB_SITE: &str = "sts:"; // sts:<space>:<code>: change it

/// The first `build-index` that knows languages.
const WITH_LANGUAGES: &str = "v0.1.2";
/// What an older one should be replaced with, and its checksum: the same as in
/// `template/.github/workflows/pages.yml`, see the test.
const BUILD_INDEX: (&str, &str) = (
    "v0.1.2",
    "a2e9fb5a1369905636e5c2da298688f349d8ab0d15af905c7319647bc19a4055",
);

pub fn is_language_callback(data: &str) -> bool {
    [CB_LANGUAGE, CB_SITE_ASK, CB_SITE]
        .iter()
        .any(|p| data.starts_with(p))
}

/// Callback data that asks for the language of the space's site.
pub fn site_callback(space: &Membership) -> String {
    format!("{CB_SITE_ASK}{}", space.space_id)
}

fn buttons(data: impl Fn(Lang) -> String) -> Vec<Vec<InlineKeyboardButton>> {
    let button = |lang| InlineKeyboardButton::callback(texts::language_name(lang), data(lang));
    Lang::ALL.map(|lang| vec![button(lang)]).into()
}

pub async fn on_language(bot: &Tg, lang: Lang, chat_id: ChatId) -> Result<()> {
    let rows = buttons(|lang| format!("{CB_LANGUAGE}{}", lang.code()));
    bot.send_message(chat_id, texts::choose_language(lang))
        .reply_markup(InlineKeyboardMarkup::new(rows))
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
    let tg_id = tg_id(&q.from)?;
    let Some(message) = &q.message else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat().id, message.id());
    let (prefix, payload) = data.split_at(CB_LANGUAGE.len());

    if prefix == CB_LANGUAGE {
        // Strangers are not stored, not even with an old button.
        let known =
            app.cfg.can_connect(tg_id) || !db::memberships(&app.db, tg_id).await?.is_empty();
        let chosen = Lang::from_code(payload).filter(|_| known);
        bot.answer_callback_query(q.id.clone()).await?;
        if let Some(chosen) = chosen {
            db::set_language(&app.db, &account_of(&q.from, chosen)?).await?;
            bot.edit_message_text(chat_id, message_id, texts::language_chosen(chosen))
                .await?;
            update_chat_menu(bot, chosen, chat_id, &q.from).await;
        }
        return Ok(());
    }

    let (space_id, code) = payload.split_once(':').unwrap_or((payload, ""));
    let space_id: Uuid = space_id.parse().context("malformed callback data")?;
    let space = db::membership(&app.db, space_id, tg_id).await?;
    let refusal = match &space {
        Some(space) if !space.is_owner() => Some(texts::owner_only(lang)),
        Some(space) if space.blocked => Some(texts::space_blocked_button(lang)),
        Some(_) => None,
        None => Some(texts::space_unavailable(lang)),
    };
    let (Some(space), None) = (space, &refusal) else {
        bot.answer_callback_query(q.id.clone())
            .text(refusal.unwrap_or_default())
            .show_alert(true)
            .await?;
        return Ok(());
    };
    bot.answer_callback_query(q.id.clone()).await?;
    if prefix == CB_SITE_ASK {
        let mut rows = buttons(|lang| format!("{CB_SITE}{space_id}:{}", lang.code()));
        rows.push(vec![InlineKeyboardButton::callback(
            texts::cancel_button(lang),
            connect::CB_SPACES,
        )]);
        bot.edit_message_text(
            chat_id,
            message_id,
            texts::choose_site_language(lang, &space.name()),
        )
        .reply_markup(InlineKeyboardMarkup::new(rows))
        .await?;
        return Ok(());
    }
    let Some(chosen) = Lang::from_code(code) else {
        return Ok(());
    };
    // Without the buttons, so that they are not pressed twice.
    let text = texts::changing_site_language(lang, &space.name());
    bot.edit_message_text(chat_id, message_id, text).await?;
    let busy = app.busy.clone().read_owned().await;
    let (bot, app) = (bot.clone(), app.clone());
    tokio::spawn(async move {
        change_and_report(&bot, lang, &app, &space, chosen, chat_id, message_id).await;
        drop(busy);
    });
    Ok(())
}

async fn change_and_report(
    bot: &Tg,
    lang: Lang,
    app: &App,
    space: &Membership,
    chosen: Lang,
    chat_id: ChatId,
    message_id: MessageId,
) {
    let changed = async {
        connect::ensure_admin(bot, app, space).await?;
        change_site(lang, app, space, chosen).await
    };
    let text = match changed.await {
        Ok(text) => text,
        Err(e) => {
            tracing::error!(error = ?e, space_id = %space.space_id, "language of the site not changed");
            if connect::lost_access(bot, app, space).await {
                texts::space_lost(lang, &space.name())
            } else {
                texts::site_language_failed(lang, &space.name())
            }
        }
    };
    let result = bot.edit_message_text(chat_id, message_id, text).await;
    log_unsent("show the language of the site", result);
}

/// Returns what to tell the owner.
async fn change_site(lang: Lang, app: &App, space: &Membership, chosen: Lang) -> Result<String> {
    const SITE_JSON: &str = "site.json";
    let gh = github::client(&app.cfg, space)?;
    let (site, workflow) = github::site_files(&gh, space).await?;
    let old = site
        .as_ref()
        .map(|file| file.text.as_deref().unwrap_or_default());
    let mut text = match with_lang(old, chosen) {
        Err(_) => return Ok(texts::site_json_broken(lang, &space.name())),
        Ok(None) => texts::site_language_same(lang, &space.name(), chosen),
        Ok(Some(new)) => {
            let change = Change {
                owner: &space.github_owner,
                repo: &space.github_repo,
                branch: &format!("site/lang-{}-{}", chosen.code(), random_id(6)),
                title: &format!("Site language: {}", chosen.code()),
                body: "Changed via htmldrop",
                files: vec![FileChange {
                    path: SITE_JSON.to_string(),
                    content: Some(new),
                }],
                new_dir: None,
                existing_dir: None,
                unchanged: Some(Unchanged {
                    path: SITE_JSON,
                    sha: site.as_ref().map(|file| file.sha.as_str()),
                }),
            };
            let merged = github::commit_via_pr(&gh, &change).await?;
            tracing::info!(space_id = %space.space_id, pr = merged.pr_number, lang = chosen.code(),
                "language of the site changed");
            let url = format!("{}/", space.pages_base_url.trim_end_matches('/'));
            texts::site_language_changed(lang, &space.name(), chosen, &url)
        }
    };
    let found = workflow.as_deref().and_then(generator_version);
    if found.is_none_or(|v| parse_version(v) < parse_version(WITH_LANGUAGES)) {
        let edit_url = format!(
            "https://github.com/{}/edit/main/{}",
            space.name(),
            github::WORKFLOW
        );
        text.push_str("\n\n");
        text.push_str(&texts::upgrade_generator(
            lang,
            found,
            WITH_LANGUAGES,
            BUILD_INDEX,
            &edit_url,
        ));
    }
    Ok(text)
}

/// `site.json` with this language and everything else as it was; `None` if it says that
/// already. An error means that the generator cannot read the file either.
fn with_lang(old: Option<&str>, lang: Lang) -> Result<Option<String>> {
    let mut fields = match old {
        Some(old) => serde_json::from_str::<Map<String, Value>>(old)?,
        None => match serde_json::to_value(SiteConfig::default())? {
            Value::Object(fields) => fields,
            _ => Map::new(),
        },
    };
    let said = fields.get("lang").and_then(Value::as_str);
    // Without the field the site is in English.
    if said == Some(lang.code()) || (!fields.contains_key("lang") && lang == Lang::default()) {
        serde_json::from_value::<SiteConfig>(Value::Object(fields))?;
        return Ok(None);
    }
    fields.insert("lang".to_string(), lang.code().into());
    let fields = Value::Object(fields);
    serde_json::from_value::<SiteConfig>(fields.clone())?;
    Ok(Some(serde_json::to_string_pretty(&fields)? + "\n"))
}

/// The value of `BUILD_INDEX_VERSION` in the space's workflow, if it looks like a version.
fn generator_version(workflow: &str) -> Option<&str> {
    let line = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("BUILD_INDEX_VERSION:"))?;
    let value = line.split('#').next().unwrap_or_default().trim();
    let value = value.trim_matches(['"', '\'']);
    parse_version(value).map(|_| value)
}

fn parse_version(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.strip_prefix('v')?.split('.').map(str::parse);
    let version = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_language_changes_in_site_json() {
        let old = "{\n  \"title\": \"Команда <b>\",\n  \"zebra\": [1, {\"b\": 2, \"a\": 1}],\n  \
                   \"description\": \"d\",\n  \"apple\": null\n}\n";
        let new = with_lang(Some(old), Lang::Ru).unwrap().unwrap();
        assert_eq!(
            new,
            "{\n  \"title\": \"Команда <b>\",\n  \"zebra\": [\n    1,\n    {\n      \"b\": 2,\n      \
             \"a\": 1\n    }\n  ],\n  \"description\": \"d\",\n  \"apple\": null,\n  \"lang\": \"ru\"\n}\n"
        );
        // In its place, if it is there already.
        let new = with_lang(Some(r#"{"lang": "ru", "title": "T"}"#), Lang::Es).unwrap();
        assert_eq!(
            new.unwrap(),
            "{\n  \"lang\": \"es\",\n  \"title\": \"T\"\n}\n"
        );
    }

    #[test]
    fn nothing_to_change_in_site_json() {
        for (old, lang) in [
            (Some(r#"{"title": "T", "lang": "ru"}"#), Lang::Ru),
            (Some(r#"{"title": "T", "lang": "en"}"#), Lang::En),
            (Some(r#"{"title": "T"}"#), Lang::En),
            (None, Lang::En),
        ] {
            assert_eq!(with_lang(old, lang).unwrap(), None, "{old:?}");
        }
        // Something unknown means English too, but it has to go.
        for lang in [r#""de""#, "null", "7"] {
            let old = format!(r#"{{"title": "T", "lang": {lang}}}"#);
            let new = with_lang(Some(&old), Lang::En).unwrap().unwrap();
            assert!(new.contains("\"lang\": \"en\""), "{new}");
        }
        let new = with_lang(None, Lang::Es).unwrap().unwrap();
        let site: SiteConfig = serde_json::from_str(&new).unwrap();
        assert_eq!((site.title.as_str(), site.lang), ("Pages", Lang::Es));
    }

    #[test]
    fn a_broken_site_json_is_left_alone() {
        for old in ["", "[]", "{", "{}", r#"{"title": 5}"#, "\"x\""] {
            for lang in Lang::ALL {
                assert!(with_lang(Some(old), lang).is_err(), "{old:?}");
            }
        }
    }

    #[test]
    fn versions_of_the_generator() {
        let template = include_str!("../../../template/.github/workflows/pages.yml");
        assert_eq!(generator_version(template), Some(BUILD_INDEX.0));
        assert!(template.contains(&format!("  BUILD_INDEX_SHA256: {}\n", BUILD_INDEX.1)));
        for (line, expected) in [
            ("  BUILD_INDEX_VERSION: v0.1.0", Some("v0.1.0")),
            ("BUILD_INDEX_VERSION: 'v0.10.2' # new", Some("v0.10.2")),
            ("  BUILD_INDEX_VERSION: \"v1.0.0\"", Some("v1.0.0")),
            ("  BUILD_INDEX_VERSION: latest", None),
            ("  BUILD_INDEX_VERSION: v0.1", None),
            ("  BUILD_INDEX_VERSION: v0.1.2.3", None),
            ("  BUILD_INDEX_VERSION: v0.1.2-rc<b>", None),
            ("  # BUILD_INDEX_VERSION is above", None),
            ("", None),
        ] {
            assert_eq!(generator_version(line), expected, "{line}");
        }
        assert!(parse_version(BUILD_INDEX.0) >= parse_version(WITH_LANGUAGES));
        assert!(parse_version("v0.1.1") < parse_version("v0.1.2"));
        assert!(parse_version("v0.1.10") > parse_version("v0.1.2"));
        assert!(parse_version("v0.2.0") > parse_version("v0.1.2"));
    }

    #[test]
    fn callbacks_fit_telegram_limit() {
        let data = format!("{CB_SITE}{}:ru", Uuid::new_v4());
        assert!(data.len() <= 64 && is_language_callback(&data));
    }
}
