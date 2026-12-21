//! Every user-facing text of the bot, in one place. Translating the bot means
//! replacing this module.
//!
//! Messages are Telegram HTML. Functions take raw values and escape them
//! themselves, so handlers never build markup.

use chrono::{DateTime, Utc};
use site::escape_html as esc;

use crate::page::{FileProblem, SlugProblem, Warning};
use crate::upload::Target;

// --- General -------------------------------------------------------------

pub const ACCESS_DENIED: &str = "Доступ к боту — по приглашению.";
pub const OWNER_ONLY: &str = "Эта команда доступна только владельцу пространства.";
pub const SOMETHING_WRONG: &str = "Что-то пошло не так. Попробуйте ещё раз чуть позже.";
pub const UNKNOWN_COMMAND: &str = "Не знаю такую команду. Список команд — /help.";
pub const CANCEL_BUTTON: &str = "Отмена";

/// Bot menu: command and description.
pub const COMMANDS: &[(&str, &str)] = &[
    ("start", "Начать"),
    ("help", "Что умеет бот"),
    ("invite", "Пригласить участника (владелец)"),
    ("members", "Участники пространства (владелец)"),
];

pub fn help(is_owner: bool) -> String {
    let mut text = String::from(
        "Я публикую HTML-страницы на GitHub Pages.\n\n\
         Пришлите .html-файл документом — я покажу превью, а после «Опубликовать» \
         выложу страницу и пришлю ссылку, когда она откроется.\n\n\
         /help — эта справка",
    );
    if is_owner {
        text.push_str(
            "\n/invite — пригласить участника (одноразовая ссылка на 7 дней)\
             \n/invite 5 — ссылка на 5 использований\
             \n/members — участники пространства",
        );
    }
    text
}

pub fn greeting(space: &str, site_url: &str, is_owner: bool) -> String {
    format!(
        "Привет! Вы в пространстве <b>{}</b>.\nСайт: {}\n\n{}",
        esc(space),
        esc(site_url),
        help(is_owner)
    )
}

/// How a member is shown: "Имя (@username)" or "id123" without a name.
pub fn display_name(first_name: &str, username: Option<&str>, tg_id: i64) -> String {
    let base = if first_name.is_empty() {
        format!("id{tg_id}")
    } else {
        first_name.to_string()
    };
    match username {
        Some(u) => format!("{base} (@{u})"),
        None => base,
    }
}

// --- Invites -------------------------------------------------------------

pub const INVITE_INVALID: &str = "Приглашение недействительно: истёк срок или закончились \
     использования. Попросите владельца пространства прислать новое.";

pub fn invite_already_member(space: &str) -> String {
    format!(
        "Вы уже участник пространства <b>{}</b>. Справка — /help.",
        esc(space)
    )
}

pub fn invite_joined(space: &str, site_url: &str, is_owner: bool) -> String {
    format!(
        "Готово! Вы добавлены в пространство <b>{}</b>.\nСайт: {}\n\n{}",
        esc(space),
        esc(site_url),
        help(is_owner)
    )
}

/// To the owner when someone accepts an invite.
pub fn member_joined(name: &str, space: &str) -> String {
    format!(
        "{} присоединился к пространству <b>{}</b>.",
        esc(name),
        esc(space)
    )
}

pub fn invite_usage(max_uses_limit: i32) -> String {
    format!(
        "Использование: /invite или /invite N, где N — число использований от 1 до {max_uses_limit}."
    )
}

pub fn invite_created(space: &str, max_uses: i32, expires_at: DateTime<Utc>, link: &str) -> String {
    format!(
        "Приглашение в <b>{}</b>\nИспользований: {}\nДействует до: {}\n\n{}",
        esc(space),
        max_uses,
        expires_at.format("%d.%m.%Y %H:%M UTC"),
        esc(link)
    )
}

// --- Members -------------------------------------------------------------

pub const MEMBER_REMOVED: &str = "Участник удалён.";
pub const NOT_A_MEMBER_ANYMORE: &str = "Этот пользователь уже не участник.";
pub const REMOVE_CONFIRM_BUTTON: &str = "Да, удалить";

pub fn members_header(space: &str) -> String {
    format!("Участники <b>{}</b>:\n", esc(space))
}

pub fn members_line(name: &str, is_owner: bool) -> String {
    let role = if is_owner {
        " — владелец"
    } else {
        ""
    };
    format!("\n• {}{}", esc(name), role)
}

/// Button text: plain text, not HTML.
pub fn remove_member_button(name: &str) -> String {
    format!("Удалить {name}")
}

pub fn remove_member_confirm(name: &str, space: &str) -> String {
    format!(
        "Удалить {} из пространства <b>{}</b>? Публиковать он больше не сможет.",
        esc(name),
        esc(space)
    )
}

// --- Upload and preview --------------------------------------------------

pub const NOT_HTML_FILE: &str =
    "Я публикую только HTML-файлы (.html или .htm). Пришлите страницу документом.";
/// Title for a page with neither `<title>` nor a usable file name.
pub const UNTITLED: &str = "Без названия";

pub fn file_problem(p: &FileProblem) -> String {
    match p {
        FileProblem::TooLarge { max_bytes } => format!(
            "Файл слишком большой: максимум {} МБ.",
            (*max_bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0
        ),
        FileProblem::NotUtf8 => {
            "Файл не в кодировке UTF-8. Сохраните его в UTF-8 и пришлите снова.".to_string()
        }
        FileProblem::NotHtml => {
            "Это не похоже на HTML-страницу: нет ни &lt;!doctype html&gt;, ни &lt;html&gt;."
                .to_string()
        }
    }
}

pub fn warning(w: &Warning) -> &'static str {
    match w {
        Warning::WindowClaude => {
            "Страница обращается к window.claude — это API есть только внутри Claude. \
             На GitHub Pages эта часть страницы может не работать."
        }
    }
}

pub fn slug_problem(p: &SlugProblem) -> String {
    match p {
        SlugProblem::Empty => {
            "В адресе должны быть буквы или цифры. Пришлите другой вариант.".to_string()
        }
        SlugProblem::Reserved(slug) => format!(
            "Адрес «{}» зарезервирован: под ним лежат страницы без навигатора. Пришлите другой вариант.",
            esc(slug)
        ),
    }
}

/// Everything the preview message shows about a draft.
pub struct Preview<'a> {
    pub notice: Option<&'a str>,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub url: &'a str,
    pub listed: bool,
    pub file_name: &'a str,
    pub size_bytes: usize,
    pub warnings: &'a [Warning],
    pub target: Target,
}

pub fn preview(p: &Preview) -> String {
    let mut text = String::new();
    if let Some(notice) = p.notice {
        text.push_str(notice);
        text.push_str("\n\n");
    }
    text.push_str(&format!("📄 <b>{}</b>\n", esc(p.title)));
    match p.description {
        Some(d) => text.push_str(&format!("{}\n", esc(d))),
        None => text.push_str("<i>Без описания</i>\n"),
    }
    text.push_str(&format!(
        "\nАдрес: {}\nВидимость: {}\nФайл: {}, {} КБ\n",
        esc(p.url),
        if p.listed {
            "в навигаторе"
        } else {
            "только по ссылке (в навигаторе не показывается)"
        },
        esc(p.file_name),
        p.size_bytes.div_ceil(1024)
    ));
    for w in p.warnings {
        text.push_str(&format!("\n⚠️ {}", warning(w)));
    }
    match p.target {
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
    text
}

/// Main button of the preview; `None` when publishing is not allowed.
pub fn publish_button(target: Target) -> Option<&'static str> {
    match target {
        Target::New => Some("Опубликовать"),
        Target::Update => Some("Обновить существующую"),
        Target::Overwrite => Some("Перезаписать"),
        Target::Blocked => None,
    }
}

pub const CHANGE_SLUG_BUTTON: &str = "Изменить slug";

pub fn visibility_button(listed: bool) -> &'static str {
    if listed {
        "Сделать unlisted"
    } else {
        "Сделать listed"
    }
}

pub fn ask_slug(max_len: usize, current: &str) -> String {
    format!(
        "Пришлите новый адрес страницы (slug): латиница, цифры и дефисы, до {max_len} символов. \
         Русский текст я транслитерирую сам.\nСейчас: <code>{}</code>",
        esc(current)
    )
}

pub fn publish_cancelled(title: &str) -> String {
    format!("Публикация «{}» отменена.", esc(title))
}

// --- Publishing ----------------------------------------------------------

pub const STALE_DRAFT: &str = "Черновик устарел или уже опубликован. Пришлите файл заново.";
pub const PUBLISH_FAILED: &str =
    "❌ Не удалось опубликовать: GitHub ответил ошибкой. Попробуйте ещё раз чуть позже.";
pub const ALREADY_PUBLISHING: &str = "Уже публикую.";
pub const SLUG_TAKEN: &str = "Этот адрес занят чужой страницей. Смените slug.";

pub fn rate_limited(limit: u32) -> String {
    format!("Не больше {limit} публикаций в час. Попробуйте чуть позже.")
}

pub fn publishing(title: &str) -> String {
    format!("⏳ Публикую «{}»…", esc(title))
}

pub fn waiting_for_deploy(title: &str, url: &str) -> String {
    format!(
        "✅ «{}» опубликована, жду деплой GitHub Pages…\n{}",
        esc(title),
        esc(url)
    )
}

/// `navigator_url` is `None` for unlisted pages.
pub fn deployed(title: &str, url: &str, navigator_url: Option<&str>) -> String {
    let navigator = match navigator_url {
        Some(n) => format!("Навигатор: {}", esc(n)),
        None => "Страница не показывается в навигаторе: она доступна только по ссылке.".to_string(),
    };
    format!(
        "🎉 Готово: <a href=\"{url}\">{}</a>\n{url}\n\n{navigator}",
        esc(title),
        url = esc(url)
    )
}

pub fn deploy_timeout(pr_number: u64, actions_url: &str, url: &str) -> String {
    format!(
        "⚠️ PR #{pr_number} смержен, но деплой не подтвердился за 10 минут. \
         Проверьте вкладку Actions: {}\n\nАдрес страницы: {}",
        esc(actions_url),
        esc(url)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_escaped() {
        let evil = "<b>&</b>";
        for text in [
            greeting(evil, evil, true),
            member_joined(evil, evil),
            remove_member_confirm(evil, evil),
            members_line(evil, false),
            publish_cancelled(evil),
            deployed(evil, evil, Some(evil)),
            slug_problem(&SlugProblem::Reserved(evil.into())),
        ] {
            assert!(!text.contains("<b>&</b>"), "{text}");
            assert!(text.contains("&lt;b&gt;&amp;&lt;/b&gt;"), "{text}");
        }
    }

    #[test]
    fn file_problem_texts() {
        assert_eq!(
            file_problem(&FileProblem::TooLarge {
                max_bytes: 5 * 1024 * 1024
            }),
            "Файл слишком большой: максимум 5 МБ."
        );
        // Telegram HTML must not see raw angle brackets.
        assert!(!file_problem(&FileProblem::NotHtml).contains('<'));
    }

    #[test]
    fn display_name_variants() {
        assert_eq!(display_name("Аня", Some("anya"), 1), "Аня (@anya)");
        assert_eq!(display_name("", None, 7), "id7");
    }

    #[test]
    fn preview_mentions_target_and_warnings() {
        let p = Preview {
            notice: Some(PUBLISH_FAILED),
            title: "T",
            description: None,
            url: "https://o.github.io/r/t/",
            listed: true,
            file_name: "t.html",
            size_bytes: 1500,
            warnings: &[Warning::WindowClaude],
            target: Target::Blocked,
        };
        let text = preview(&p);
        assert!(text.starts_with(PUBLISH_FAILED));
        assert!(text.contains("2 КБ"));
        assert!(text.contains("window.claude"));
        assert!(text.contains("⛔"));
        assert_eq!(publish_button(Target::Blocked), None);
    }
}
