//! Every user-facing text of the bot, in one place and in every language.
//!
//! Messages are Telegram HTML. Functions take raw values and escape them
//! themselves, so handlers never build markup.
//!
//! How the texts are written:
//! - `tr!` has a sentence in English, Spanish and Russian, side by side. Values are named,
//!   because languages have another order of words. A value that a translation does not
//!   use is a compile error, see also the test.
//! - A sentence is written as a whole. A message may be made of whole paragraphs and
//!   lines, never of pieces of a sentence.
//! - A number with its noun comes from `count`, the only place that knows plural forms.
//! - A message starts with one of these signs, or with none: ⏳ in progress, ✅ done,
//!   ℹ️ good to know, ⚠️ needs attention, ❌ failed, ⛔ not allowed. Buttons and alerts
//!   have no signs.
//! - A failure says what has happened, what has become of the page or the space, and what
//!   to do next.
//! - A question names its object and what will happen. The buttons are “Yes, <verb>” and
//!   “Cancel”.
//! - The last part of a page's link is its “address”.
//! - Spanish says “tú”, Russian says «вы». Nothing says whether a person is a man or a
//!   woman: the bot does not know. Names of buttons on GitHub stay in English.
//! - The administrator's commands are in English only.

use chrono::{DateTime, Utc};
use site::{escape_html as esc, format_date, Lang};

use crate::db::{Membership, Person, PersonalData};
use crate::github::RepoVisibility;
use crate::page::{FileProblem, SlugProblem, Warning};
use crate::sync::Report;
use crate::upload::Target;

/// The sentence in the given language: English, Spanish, Russian, then the named values.
macro_rules! tr {
    ($lang:expr, $en:literal, $es:literal, $ru:literal $(, $name:ident = $value:expr)* $(,)?) => {
        match $lang {
            Lang::En => format!($en $(, $name = $value)*),
            Lang::Es => format!($es $(, $name = $value)*),
            Lang::Ru => format!($ru $(, $name = $value)*),
        }
    };
}

// --- General -------------------------------------------------------------

pub fn access_denied(lang: Lang) -> String {
    tr!(
        lang,
        "⛔ This bot is by invitation only. To get in, open an invite link from the owner of a space.",
        "⛔ Este bot funciona solo por invitación. Para entrar, abre un enlace de invitación del propietario de un espacio.",
        "⛔ Этот бот работает только по приглашениям. Чтобы войти, откройте ссылку-приглашение от владельца пространства."
    )
}

pub fn owner_only(lang: Lang) -> String {
    tr!(
        lang,
        "Only the space owner can do this.",
        "Solo el propietario del espacio puede hacer esto.",
        "Это может только владелец пространства."
    )
}

pub fn something_wrong(lang: Lang) -> String {
    tr!(
        lang,
        "Something went wrong. Please try again a bit later.",
        "Algo ha salido mal. Inténtalo de nuevo un poco más tarde.",
        "Что-то пошло не так. Попробуйте ещё раз чуть позже."
    )
}

pub fn unknown_command(lang: Lang) -> String {
    tr!(
        lang,
        "I don't know this command. /help shows all of them.",
        "No conozco este comando. En /help están todos.",
        "Я не знаю такой команды. Все команды — в /help."
    )
}

pub fn cancel_button(lang: Lang) -> String {
    tr!(lang, "Cancel", "Cancelar", "Отмена")
}

/// Bot menu: command and description. One for everyone, so the administrator's commands
/// are not here. `/start` and `/delete` work too, but there are buttons for them.
pub fn commands(lang: Lang) -> Vec<(&'static str, String)> {
    vec![
        (
            "list",
            tr!(
                lang,
                "Published pages",
                "Páginas publicadas",
                "Опубликованные страницы"
            ),
        ),
        (
            "guide",
            tr!(
                lang,
                "How to make a page",
                "Cómo hacer una página",
                "Как сделать страницу"
            ),
        ),
        (
            "spaces",
            tr!(lang, "Your spaces", "Tus espacios", "Ваши пространства"),
        ),
        (
            "invite",
            tr!(
                lang,
                "Invite a member (owner)",
                "Invitar a un miembro (propietario)",
                "Пригласить участника (владелец)"
            ),
        ),
        (
            "members",
            tr!(
                lang,
                "Space members (owner)",
                "Miembros del espacio (propietario)",
                "Участники пространства (владелец)"
            ),
        ),
        (
            "index",
            tr!(
                lang,
                "Compare the list with the repository (owner)",
                "Comparar la lista con el repositorio (propietario)",
                "Сверить список с репозиторием (владелец)"
            ),
        ),
        (
            "connect",
            tr!(
                lang,
                "Connect your repository",
                "Conectar tu repositorio",
                "Подключить свой репозиторий"
            ),
        ),
        ("language", tr!(lang, "Language", "Idioma", "Язык")),
        (
            "help",
            tr!(
                lang,
                "What the bot can do",
                "Qué puede hacer el bot",
                "Что умеет бот"
            ),
        ),
        (
            "privacy",
            tr!(
                lang,
                "What the bot stores",
                "Qué guarda el bot",
                "Что хранит бот"
            ),
        ),
        (
            "forget_me",
            tr!(
                lang,
                "Delete your data",
                "Borrar tus datos",
                "Удалить свои данные"
            ),
        ),
    ]
}

/// Where to write about data and blocks.
const CONTACT: &str = "clanker.junker@gmail.com";
const PRIVACY_URL: &str = "https://github.com/StanislavTugarev/htmldrop/blob/main/PRIVACY.md";
const TEMPLATE_URL: &str = "https://github.com/StanislavTugarev/htmldrop-template";

/// What the texts count.
#[derive(Clone, Copy)]
enum Noun {
    Attempt,
    File,
    Folder,
    Page,
    Publication,
    /// In Russian only for “remove 1 page”.
    RemovedPage,
    /// In Russian only for “in 5 seconds”.
    Second,
    Space,
    Use,
}

/// A number with its noun: “1 page”, “3 pages”; «1 страница», «3 страницы», «5 страниц».
fn count(lang: Lang, n: impl TryInto<i64>, noun: Noun) -> String {
    let n = n.try_into().unwrap_or(i64::MAX);
    let one_or_many = |one, many| if n == 1 { one } else { many };
    let word = match lang {
        Lang::En => match noun {
            Noun::Attempt => one_or_many("attempt", "attempts"),
            Noun::File => one_or_many("file", "files"),
            Noun::Folder => one_or_many("folder", "folders"),
            Noun::Page | Noun::RemovedPage => one_or_many("page", "pages"),
            Noun::Publication => one_or_many("publication", "publications"),
            Noun::Second => one_or_many("second", "seconds"),
            Noun::Space => one_or_many("space", "spaces"),
            Noun::Use => one_or_many("use", "uses"),
        },
        Lang::Es => match noun {
            Noun::Attempt => one_or_many("intento", "intentos"),
            Noun::File => one_or_many("archivo", "archivos"),
            Noun::Folder => one_or_many("carpeta", "carpetas"),
            Noun::Page | Noun::RemovedPage => one_or_many("página", "páginas"),
            Noun::Publication => one_or_many("publicación", "publicaciones"),
            Noun::Second => one_or_many("segundo", "segundos"),
            Noun::Space => one_or_many("espacio", "espacios"),
            Noun::Use => one_or_many("uso", "usos"),
        },
        Lang::Ru => {
            let (one, few, many) = match noun {
                Noun::Attempt => ("попытка", "попытки", "попыток"),
                Noun::File => ("файл", "файла", "файлов"),
                Noun::Folder => ("папка", "папки", "папок"),
                Noun::Page => ("страница", "страницы", "страниц"),
                Noun::Publication => ("публикация", "публикации", "публикаций"),
                Noun::RemovedPage => ("страницу", "страницы", "страниц"),
                Noun::Second => ("секунду", "секунды", "секунд"),
                Noun::Space => ("пространство", "пространства", "пространств"),
                Noun::Use => ("использование", "использования", "использований"),
            };
            match (n % 10, n % 100) {
                (_, 11..=14) => many,
                (1, _) => one,
                (2..=4, _) => few,
                _ => many,
            }
        }
    };
    format!("{n} {word}")
}

fn megabytes(lang: Lang, bytes: usize) -> String {
    let mb = (bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0;
    match lang {
        Lang::En => format!("{mb} MB"),
        Lang::Es => format!("{mb} MB").replace('.', ","),
        Lang::Ru => format!("{mb} МБ").replace('.', ","),
    }
}

/// Names one per line. The rest is counted: a message has a limit.
fn bullets(lang: Lang, names: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut text = String::new();
    for name in names.iter().take(SHOWN) {
        text.push_str(&format!("\n• <b>{}</b>", esc(name)));
    }
    if names.len() > SHOWN {
        text.push_str(&tr!(
            lang,
            "\n…and {n} more",
            "\n…y {n} más",
            "\n…и ещё {n}",
            n = names.len() - SHOWN
        ));
    }
    text
}

pub fn help(lang: Lang, is_owner: bool, can_connect: bool) -> String {
    let mut text = tr!(
        lang,
        "I publish HTML pages to GitHub Pages.\n\n\
         Send me an .html file as a document. I will show a preview, and after you press “{publish}” \
         I will put the page online and send you a link once it opens.\n\n\
         /guide — how to make a page with an AI\n\
         /list — published pages, with buttons to open, replace and delete them\n\
         /delete address — delete a page by its address\n\
         /spaces — your spaces",
        "Publico páginas HTML en GitHub Pages.\n\n\
         Envíame un archivo .html como documento. Te mostraré una vista previa y, cuando pulses \
         “{publish}”, pondré la página en línea y te enviaré el enlace en cuanto se abra.\n\n\
         /guide — cómo hacer una página con una IA\n\
         /list — páginas publicadas, con botones para abrirlas, reemplazarlas y borrarlas\n\
         /delete dirección — borrar una página por su dirección\n\
         /spaces — tus espacios",
        "Я публикую HTML-страницы на GitHub Pages.\n\n\
         Пришлите мне файл .html как документ. Я покажу предпросмотр, а когда вы нажмёте \
         «{publish}», выложу страницу и пришлю ссылку, как только она откроется.\n\n\
         /guide — как сделать страницу с помощью ИИ\n\
         /list — опубликованные страницы с кнопками «открыть», «заменить» и «удалить»\n\
         /delete адрес — удалить страницу по адресу\n\
         /spaces — ваши пространства",
        publish = publish_new_button(lang)
    );
    if is_owner {
        text.push_str(&tr!(
            lang,
            "\n/invite — invite a member (a one-time link, valid for 7 days)\
             \n/invite 5 — a link for 5 uses\
             \n/members — space members\
             \n/index — compare the list of pages with the repository",
            "\n/invite — invitar a un miembro (enlace de un solo uso, válido 7 días)\
             \n/invite 5 — un enlace para 5 usos\
             \n/members — miembros del espacio\
             \n/index — comparar la lista de páginas con el repositorio",
            "\n/invite — пригласить участника (одноразовая ссылка на 7 дней)\
             \n/invite 5 — ссылка на 5 использований\
             \n/members — участники пространства\
             \n/index — сверить список страниц с репозиторием"
        ));
    }
    if can_connect {
        text.push_str(&tr!(
            lang,
            "\n/connect — connect your own GitHub repository",
            "\n/connect — conectar tu propio repositorio de GitHub",
            "\n/connect — подключить свой репозиторий на GitHub"
        ));
    }
    text.push_str(&tr!(
        lang,
        "\n/language — choose the language\
         \n/privacy — what I store\
         \n/forget_me — delete your data\
         \n/help — this message",
        "\n/language — elegir el idioma\
         \n/privacy — qué guardo\
         \n/forget_me — borrar tus datos\
         \n/help — este mensaje",
        "\n/language — выбрать язык\
         \n/privacy — что я храню\
         \n/forget_me — удалить свои данные\
         \n/help — это сообщение"
    ));
    text
}

fn guide_line(lang: Lang) -> String {
    tr!(
        lang,
        "/guide — how to make a page with an AI",
        "/guide — cómo hacer una página con una IA",
        "/guide — как сделать страницу с помощью ИИ"
    )
}

fn help_line(lang: Lang) -> String {
    tr!(
        lang,
        "/help — everything I can do",
        "/help — todo lo que puedo hacer",
        "/help — всё, что я умею"
    )
}

/// The first screen of somebody who has a space. `has_pages` is whether `/list` has
/// something to show them.
pub fn greeting(lang: Lang, spaces: &[Membership], has_pages: bool) -> String {
    let mut text = tr!(
        lang,
        "Hi! I publish HTML pages to GitHub Pages.\n",
        "¡Hola! Publico páginas HTML en GitHub Pages.\n",
        "Здравствуйте! Я публикую HTML-страницы на GitHub Pages.\n"
    );
    for s in spaces {
        text.push_str(&format!(
            "\n• <b>{}</b>\n{}",
            esc(&s.name()),
            esc(&s.pages_base_url)
        ));
    }
    let next = if has_pages {
        tr!(
            lang,
            "Send me an .html file to publish one more page, or press /list to see what is already \
             there.",
            "Envíame un archivo .html para publicar otra página, o pulsa /list para ver las que ya \
             hay.",
            "Пришлите файл .html, чтобы опубликовать ещё одну страницу, или нажмите /list, чтобы \
             посмотреть, что уже есть."
        )
    } else {
        tr!(
            lang,
            "Send me an .html file to publish the first page. If you have none, /guide shows how to \
             make one with an AI.",
            "Envíame un archivo .html para publicar la primera página. Si no tienes ninguno, /guide \
             explica cómo hacerlo con una IA.",
            "Пришлите файл .html, чтобы опубликовать первую страницу. Если файла нет, /guide \
             подскажет, как сделать его с помощью ИИ."
        )
    };
    text.push_str(&format!("\n\n{next}\n\n{}", help_line(lang)));
    text
}

/// The way to a space of one's own.
fn setup_steps(lang: Lang) -> String {
    tr!(
        lang,
        "1. Create a repository from the <a href=\"{url}\">template</a>.\n\
         2. In its Settings → Pages set Source to “GitHub Actions”.\n\
         3. Send /connect.",
        "1. Crea un repositorio a partir de la <a href=\"{url}\">plantilla</a>.\n\
         2. En Settings → Pages elige “GitHub Actions” en Source.\n\
         3. Envía /connect.",
        "1. Создайте репозиторий из <a href=\"{url}\">шаблона</a>.\n\
         2. В его Settings → Pages выберите в Source «GitHub Actions».\n\
         3. Отправьте /connect.",
        url = TEMPLATE_URL
    )
}

/// To someone who may connect repositories and has no space yet.
pub fn welcome(lang: Lang) -> String {
    let hello = tr!(
        lang,
        "Hi! I publish HTML pages to GitHub Pages, in your own repository. To begin, connect one:",
        "¡Hola! Publico páginas HTML en GitHub Pages, en tu propio repositorio. Para empezar, \
         conecta uno:",
        "Здравствуйте! Я публикую HTML-страницы на GitHub Pages, в вашем собственном репозитории. \
         Для начала подключите его:"
    );
    format!(
        "{hello}\n\n{}\n\n{}\n{}",
        setup_steps(lang),
        guide_line(lang),
        help_line(lang)
    )
}

/// To someone whose spaces are all disconnected.
pub fn all_disconnected(lang: Lang, spaces: &[Membership], can_connect: bool) -> String {
    let names: Vec<_> = spaces.iter().map(Membership::name).collect();
    let nowhere = tr!(
        lang,
        "⚠️ I have nowhere to publish: all your spaces are disconnected from the bot now.",
        "⚠️ No tengo dónde publicar: todos tus espacios están desconectados del bot.",
        "⚠️ Мне некуда публиковать: все ваши пространства сейчас отключены от бота."
    );
    let next = if can_connect {
        tr!(
            lang,
            "If the space is yours, send /connect: its pages and members will be back. Otherwise \
             only its owner can do that.",
            "Si el espacio es tuyo, envía /connect: volverán sus páginas y sus miembros. Si no, solo \
             puede hacerlo su propietario.",
            "Если пространство ваше, отправьте /connect: страницы и участники вернутся. Если нет, \
             это может сделать только его владелец."
        )
    } else {
        tr!(
            lang,
            "Its owner can connect it again with /connect.",
            "Su propietario puede volver a conectarlo con /connect.",
            "Владелец может подключить его снова командой /connect."
        )
    };
    let spaces = tr!(
        lang,
        "/spaces — your spaces",
        "/spaces — tus espacios",
        "/spaces — ваши пространства"
    );
    format!("{nowhere}{}\n\n{next}\n\n{spaces}", bullets(lang, &names))
}

/// The answer to a text or a picture that nobody has asked for.
pub fn send_a_file(lang: Lang) -> String {
    let answer = tr!(
        lang,
        "I publish pages from .html files. Send me the file as a document: I cannot make a page from \
         a text or a picture.",
        "Publico páginas a partir de archivos .html. Envíame el archivo como documento: no puedo \
         hacer una página con un texto o una imagen.",
        "Я публикую страницы из файлов .html. Пришлите файл как документ: сделать страницу из \
         текста или картинки я не могу."
    );
    format!("{answer}\n\n{}\n{}", guide_line(lang), help_line(lang))
}

pub fn choose_space(lang: Lang) -> String {
    tr!(lang, "Which space?", "¿Qué espacio?", "Какое пространство?")
}

/// For a button of a space that is disconnected or that the user has left.
pub fn space_unavailable(lang: Lang) -> String {
    tr!(
        lang,
        "This space is not available to you anymore.",
        "Este espacio ya no está disponible para ti.",
        "Это пространство вам больше недоступно."
    )
}

/// How a member is shown: "Name (@username)" or "id123" without a name.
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

// --- Language ------------------------------------------------------------

/// Every language is named in itself. Button text: plain text, not HTML.
pub fn language_name(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "English",
        Lang::Es => "Español",
        Lang::Ru => "Русский",
    }
}

pub fn choose_language(lang: Lang) -> String {
    tr!(
        lang,
        "Which language should I speak with you?",
        "¿En qué idioma quieres que te hable?",
        "На каком языке мне с вами говорить?"
    )
}

pub fn language_chosen(lang: Lang) -> String {
    let done = tr!(
        lang,
        "✅ I speak English with you now.",
        "✅ Ahora te hablo en español.",
        "✅ Теперь я говорю с вами по-русски."
    );
    format!("{done}\n\n{}", help_line(lang))
}

/// Button text: plain text, not HTML.
pub fn site_language_button(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "Site language: {repo}",
        "Idioma del sitio: {repo}",
        "Язык сайта: {repo}",
        repo = repo
    )
}

pub fn choose_site_language(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "In which language should the navigator of <b>{repo}</b> be?\n\n\
         This changes its dates and labels. The title and the description of the site and the pages \
         themselves stay as they are. I will write the language to site.json with a pull request.",
        "¿En qué idioma quieres la página principal de <b>{repo}</b>?\n\n\
         Cambiarán las fechas y los rótulos. El título y la descripción del sitio y las propias \
         páginas se quedan como están. Escribiré el idioma en site.json con un pull request.",
        "На каком языке сделать главную страницу <b>{repo}</b>?\n\n\
         Изменятся даты и надписи. Заголовок и описание сайта и сами страницы останутся как есть. \
         Я запишу язык в site.json через pull request.",
        repo = esc(repo)
    )
}

pub fn changing_site_language(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "⏳ Changing the language of the site <b>{repo}</b>…",
        "⏳ Cambiando el idioma del sitio <b>{repo}</b>…",
        "⏳ Меняю язык сайта <b>{repo}</b>…",
        repo = esc(repo)
    )
}

/// `chosen` is the language of the site.
pub fn site_language_changed(lang: Lang, repo: &str, chosen: Lang, site_url: &str) -> String {
    tr!(
        lang,
        "✅ The language of the site <b>{repo}</b> is {chosen} now. The site is being rebuilt, usually this \
         takes a minute or two.\n{url}",
        "✅ El idioma del sitio <b>{repo}</b> ahora es: {chosen}. El sitio se está reconstruyendo, suele \
         tardar uno o dos minutos.\n{url}",
        "✅ Теперь язык сайта <b>{repo}</b> — {chosen}. Сайт пересобирается, обычно это занимает \
         минуту-две.\n{url}",
        repo = esc(repo),
        chosen = language_name(chosen),
        url = esc(site_url)
    )
}

pub fn site_language_same(lang: Lang, repo: &str, chosen: Lang) -> String {
    tr!(
        lang,
        "ℹ️ The language of the site <b>{repo}</b> is {chosen} already. Nothing was changed.",
        "ℹ️ El idioma del sitio <b>{repo}</b> ya es: {chosen}. No se ha cambiado nada.",
        "ℹ️ Язык сайта <b>{repo}</b> уже {chosen}. Ничего не изменилось.",
        repo = esc(repo),
        chosen = language_name(chosen)
    )
}

/// What the owner has to do if the site is built by an older generator. `found` is its
/// version, if the bot could read it, `since` the first one with languages. `wanted` are
/// the version and the checksum to write.
pub fn upgrade_generator(
    lang: Lang,
    found: Option<&str>,
    since: &str,
    wanted: (&str, &str),
    edit_url: &str,
) -> String {
    let why = match found {
        Some(found) => tr!(
            lang,
            "⚠️ The site will stay in the old language for now: it is built with build-index \
             {found}, and languages came with {since}.",
            "⚠️ De momento el sitio seguirá en el idioma anterior: se construye con build-index \
             {found}, y los idiomas llegaron con {since}.",
            "⚠️ Пока сайт останется на прежнем языке: его собирает build-index {found}, а языки \
             появились в {since}.",
            found = esc(found),
            since = esc(since)
        ),
        None => tr!(
            lang,
            "⚠️ I could not find out which version of build-index builds the site. Languages came \
             with {since}. If yours is older, the site will stay in the old language.",
            "⚠️ No he podido averiguar qué versión de build-index construye el sitio. Los idiomas \
             llegaron con {since}. Si la tuya es anterior, el sitio seguirá en el idioma anterior.",
            "⚠️ Я не смог узнать, какая версия build-index собирает сайт. Языки появились в \
             {since}. Если у вас версия старше, сайт останется на прежнем языке.",
            since = esc(since)
        ),
    };
    let how = tr!(
        lang,
        "I have no right to change workflows, so please do it yourself: open <a \
         href=\"{url}\">pages.yml</a>, replace these two lines and save the file.",
        "No tengo permiso para cambiar workflows, así que hazlo tú: abre <a \
         href=\"{url}\">pages.yml</a>, sustituye estas dos líneas y guarda el archivo.",
        "Менять workflow у меня нет права, поэтому сделайте это сами: откройте <a \
         href=\"{url}\">pages.yml</a>, замените эти две строки и сохраните файл.",
        url = esc(edit_url)
    );
    format!(
        "{why}\n\n{how}\n\n<pre>  BUILD_INDEX_VERSION: {}\n  BUILD_INDEX_SHA256: {}</pre>",
        esc(wanted.0),
        esc(wanted.1)
    )
}

pub fn site_json_broken(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ I could not change the language of the site <b>{repo}</b>: I cannot read its site.json. Nothing \
         was changed. Correct the file or delete it, then try again.",
        "❌ No he podido cambiar el idioma del sitio <b>{repo}</b>: no puedo leer su site.json. No se ha \
         cambiado nada. Corrige el archivo o bórralo e inténtalo de nuevo.",
        "❌ Не удалось сменить язык сайта <b>{repo}</b>: я не могу прочитать site.json. Ничего не \
         изменилось. Исправьте файл или удалите его и попробуйте ещё раз.",
        repo = esc(repo)
    )
}

pub fn site_language_failed(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ Could not change the language of the site <b>{repo}</b>: GitHub returned an error. Please try \
         again a bit later: /spaces.",
        "❌ No se ha podido cambiar el idioma del sitio <b>{repo}</b>: GitHub ha devuelto un error. \
         Inténtalo de nuevo un poco más tarde: /spaces.",
        "❌ Не удалось сменить язык сайта <b>{repo}</b>: GitHub вернул ошибку. Попробуйте ещё раз чуть \
         позже: /spaces.",
        repo = esc(repo)
    )
}

// --- Guide ---------------------------------------------------------------

/// What to ask an AI for. The template's README has the English text, see the test.
/// Plain text, not HTML.
pub fn prompt(lang: Lang, max_html_bytes: usize) -> String {
    tr!(
        lang,
        "\
Make a web page: [describe the page here]

Requirements:
- One self-contained .html file. Put all CSS, JavaScript and images inside it. Load nothing from other sites: no CDN, web fonts or trackers.
- Start with <!doctype html>. Set the language, UTF-8, a viewport, a short <title> and a <meta name=\"description\">: both are shown in the list of pages.
- Write the page in the same language as my description.
- It must work on a phone, in light and dark themes.
- It is static hosting: there is no server and no shared storage. The page is public, so put no passwords, API keys or private data in it.
- Anything a visitor changes on the page (checkboxes, notes, votes) can be saved only in that visitor's browser, on that device. Other people and other devices do not see it. If the page has such controls, say so next to them, for example \"Saved on this device only\".
- If my description needs changes that everyone can see, do not fake it: tell me before you start that this hosting cannot do it, and ask what to do instead.
- Keep the file under {size}.
- Other pages share the same localStorage. Start every key with a short name of this page, for example \"trip-budget:\".
- Other pages on the same site can read localStorage and cookies, so store no passwords, keys or private data there.
- Do not depend on window.claude or other chat features. If you use them, check that they exist, and make the page work without them.
- Give me the result as a file to download.",
        "\
Haz una página web: [describe aquí la página]

Requisitos:
- Un solo archivo .html autónomo. Pon dentro todo el CSS, el JavaScript y las imágenes. No cargues nada de otros sitios: ni CDN, ni fuentes web, ni rastreadores.
- Empieza con <!doctype html>. Indica el idioma, UTF-8, el viewport, un <title> corto y un <meta name=\"description\">: ambos se muestran en la lista de páginas.
- Escribe la página en el mismo idioma que mi descripción.
- Debe funcionar en el móvil, con tema claro y oscuro.
- Es un alojamiento estático: no hay servidor ni almacenamiento compartido. La página es pública, así que no pongas en ella contraseñas, claves de API ni datos privados.
- Todo lo que un visitante cambie en la página (casillas, notas, votos) solo se puede guardar en su navegador, en ese dispositivo. Otras personas y otros dispositivos no lo ven. Si la página tiene esos controles, dilo junto a ellos, por ejemplo: \"Se guarda solo en este dispositivo\".
- Si mi descripción necesita cambios que vean todos, no lo simules: antes de empezar, dime que este alojamiento no puede hacerlo y pregúntame qué hacer en su lugar.
- El archivo debe pesar menos de {size}.
- Otras páginas comparten el mismo localStorage. Empieza cada clave con un nombre corto de esta página, por ejemplo \"trip-budget:\".
- Otras páginas del mismo sitio pueden leer localStorage y las cookies, así que no guardes ahí contraseñas, claves ni datos privados.
- No dependas de window.claude ni de otras funciones del chat. Si las usas, comprueba que existen y haz que la página funcione sin ellas.
- Dame el resultado como archivo para descargar.",
        "\
Сделай веб-страницу: [опишите здесь свою страницу]

Требования:
- Один самостоятельный файл .html. Весь CSS, JavaScript и картинки — внутри него. Ничего не загружай с других сайтов: никаких CDN, веб-шрифтов и трекеров.
- Начни с <!doctype html>. Укажи язык, UTF-8, viewport, короткий <title> и <meta name=\"description\">: и то и другое видно в списке страниц.
- Пиши страницу на том же языке, что и моё описание.
- Страница должна работать на телефоне, в светлой и тёмной теме.
- Это статический хостинг: нет ни сервера, ни общего хранилища. Страница публичная, поэтому не помещай в неё пароли, ключи API и личные данные.
- Всё, что посетитель меняет на странице (галочки, заметки, голоса), можно сохранить только в его браузере, на этом устройстве. Другие люди и другие устройства этого не увидят. Если на странице есть такие элементы, напиши об этом рядом с ними, например: \"Сохраняется только на этом устройстве\".
- Если моё описание требует изменений, которые видны всем, не имитируй их: до начала работы скажи, что этот хостинг так не умеет, и спроси, что сделать вместо этого.
- Файл должен быть меньше {size}.
- У других страниц тот же localStorage. Начинай каждый ключ с короткого имени этой страницы, например \"trip-budget:\".
- Другие страницы этого же сайта могут читать localStorage и cookie, поэтому не храни там пароли, ключи и личные данные.
- Не завись от window.claude и других возможностей чата. Если используешь их, проверяй, что они есть, и сделай так, чтобы страница работала и без них.
- Отдай результат файлом для скачивания.",
        size = megabytes(lang, max_html_bytes)
    )
}

/// The template's README says the same in English.
fn prompt_note(lang: Lang) -> String {
    tr!(
        lang,
        "Replace the text in square brackets with a description of your page, and keep in mind that \
         whatever a visitor changes on the page is saved only on that visitor's device.",
        "Sustituye el texto entre corchetes por la descripción de tu página y ten en cuenta que lo \
         que un visitante cambie en ella se guarda solo en su dispositivo.",
        "Замените текст в квадратных скобках описанием своей страницы и учтите: всё, что посетитель \
         меняет на странице, сохраняется только на его устройстве."
    )
}

pub fn guide(lang: Lang, max_html_bytes: usize, can_connect: bool) -> String {
    let mut text = tr!(
        lang,
        "<b>How to make a page with an AI</b>\n\n\
         1. Copy this prompt and send it to Claude or another AI. {note}\n\n\
         <pre>{prompt}</pre>\n\n\
         2. Download the .html file and send it to me as a document.\n\
         3. Look at the preview and press “{publish}”.\n\n\
         To change the page later, press /list, then “{replace}”, and send the new file. The address \
         stays the same.\n\n\
         ⚠️ Pages are public: anyone who has the link can open them.",
        "<b>Cómo hacer una página con una IA</b>\n\n\
         1. Copia este texto y envíaselo a Claude o a otra IA. {note}\n\n\
         <pre>{prompt}</pre>\n\n\
         2. Descarga el archivo .html y envíamelo como documento.\n\
         3. Mira la vista previa y pulsa “{publish}”.\n\n\
         Para cambiar la página más adelante, pulsa /list, luego “{replace}”, y envía el archivo \
         nuevo. La dirección no cambia.\n\n\
         ⚠️ Las páginas son públicas: cualquiera que tenga el enlace puede abrirlas.",
        "<b>Как сделать страницу с помощью ИИ</b>\n\n\
         1. Скопируйте этот текст и отправьте его Claude или другому ИИ. {note}\n\n\
         <pre>{prompt}</pre>\n\n\
         2. Скачайте файл .html и пришлите его мне как документ.\n\
         3. Посмотрите предпросмотр и нажмите «{publish}».\n\n\
         Чтобы потом изменить страницу, нажмите /list, затем «{replace}» и пришлите новый файл. \
         Адрес останется прежним.\n\n\
         ⚠️ Страницы публичные: их может открыть любой, у кого есть ссылка.",
        note = prompt_note(lang),
        prompt = esc(&prompt(lang, max_html_bytes)),
        publish = publish_new_button(lang),
        replace = replace_button(lang)
    );
    if can_connect {
        text.push_str(&tr!(
            lang,
            "\n\n<b>How to connect your own repository</b>\n\n{steps}",
            "\n\n<b>Cómo conectar tu propio repositorio</b>\n\n{steps}",
            "\n\n<b>Как подключить свой репозиторий</b>\n\n{steps}",
            steps = setup_steps(lang)
        ));
    }
    text.push_str(&tr!(
        lang,
        "\n\n<a href=\"{url}#readme\">The full guide</a>",
        "\n\n<a href=\"{url}#readme\">La guía completa</a> (en inglés)",
        "\n\n<a href=\"{url}#readme\">Полное руководство</a> (на английском)",
        url = TEMPLATE_URL
    ));
    text
}

// --- Invites -------------------------------------------------------------

pub fn invite_invalid(lang: Lang) -> String {
    tr!(
        lang,
        "❌ This invite is not valid: it has expired or has no uses left. Ask the space owner for a \
         new one.",
        "❌ Esta invitación no es válida: ha caducado o ya no le quedan usos. Pide otra al \
         propietario del espacio.",
        "❌ Это приглашение не действует: срок истёк или использования закончились. Попросите \
         у владельца пространства новое."
    )
}

pub fn space_full(lang: Lang) -> String {
    tr!(
        lang,
        "❌ This space has no room for more members. Ask its owner to remove somebody, then open the \
         link again: it still works.",
        "❌ En este espacio no caben más miembros. Pide a su propietario que quite a alguien y vuelve \
         a abrir el enlace: sigue funcionando.",
        "❌ В этом пространстве больше нет места для участников. Попросите владельца кого-нибудь \
         исключить и откройте ссылку ещё раз: она продолжает работать."
    )
}

pub fn invite_failed(lang: Lang) -> String {
    tr!(
        lang,
        "❌ Could not create an invite: GitHub returned an error. There is no new link. Please try \
         again a bit later.",
        "❌ No se ha podido crear la invitación: GitHub ha devuelto un error. No hay ningún enlace \
         nuevo. Inténtalo de nuevo un poco más tarde.",
        "❌ Не удалось создать приглашение: GitHub вернул ошибку. Новой ссылки нет. Попробуйте ещё \
         раз чуть позже."
    )
}

pub fn invite_already_member(lang: Lang, space: &str) -> String {
    tr!(
        lang,
        "ℹ️ You are already a member of <b>{space}</b>. See /help.",
        "ℹ️ Ya formas parte de <b>{space}</b>. Mira /help.",
        "ℹ️ Вы уже участник <b>{space}</b>. Смотрите /help.",
        space = esc(space)
    )
}

pub fn invite_joined(lang: Lang, space: &str, site_url: &str) -> String {
    let joined = tr!(
        lang,
        "✅ You were added to the space <b>{space}</b>.\nSite: {url}\n\n\
         Send me an .html file as a document. I will show a preview before anything is published.",
        "✅ Ahora formas parte del espacio <b>{space}</b>.\nSitio: {url}\n\n\
         Envíame un archivo .html como documento. Te mostraré una vista previa antes de publicar \
         nada.",
        "✅ Вы добавлены в пространство <b>{space}</b>.\nСайт: {url}\n\n\
         Пришлите мне файл .html как документ. Прежде чем что-то публиковать, я покажу \
         предпросмотр.",
        space = esc(space),
        url = esc(site_url)
    );
    let privacy = tr!(
        lang,
        "/privacy — what I store",
        "/privacy — qué guardo",
        "/privacy — что я храню"
    );
    format!(
        "{joined}\n\n{}\n{privacy}\n{}",
        guide_line(lang),
        help_line(lang)
    )
}

/// To the owner when someone accepts an invite.
pub fn member_joined(lang: Lang, name: &str, space: &str) -> String {
    tr!(
        lang,
        "ℹ️ {name} joined <b>{space}</b>.",
        "ℹ️ {name} se ha unido a <b>{space}</b>.",
        "ℹ️ {name} теперь в пространстве <b>{space}</b>.",
        name = esc(name),
        space = esc(space)
    )
}

pub fn invite_usage(lang: Lang, max_uses_limit: u32) -> String {
    tr!(
        lang,
        "Send /invite, or /invite N for a link that several people can use. N is a number from 1 to \
         {max}.",
        "Envía /invite, o /invite N para un enlace que puedan usar varias personas. N es un número \
         del 1 al {max}.",
        "Отправьте /invite или /invite N, если ссылка нужна для нескольких человек. N — число от 1 \
         до {max}.",
        max = max_uses_limit
    )
}

pub fn invite_created(
    lang: Lang,
    space: &str,
    max_uses: i32,
    expires_at: DateTime<Utc>,
    link: &str,
) -> String {
    tr!(
        lang,
        "✅ Here is an invite to <b>{space}</b>. Whoever opens the link becomes a member and can \
         publish pages.\n\nValid for: {uses}\nValid until: {day}, {time} UTC\n\n{link}",
        "✅ Aquí tienes una invitación a <b>{space}</b>. Quien abra el enlace pasa a ser miembro y \
         puede publicar páginas.\n\nVálida para: {uses}\nVálida hasta: {day}, {time} UTC\n\n{link}",
        "✅ Вот приглашение в <b>{space}</b>. Кто откроет ссылку, станет участником и сможет \
         публиковать страницы.\n\nДействует: {uses}\nСрок: {day}, {time} UTC\n\n{link}",
        space = esc(space),
        uses = count(lang, max_uses, Noun::Use),
        day = format_date(lang, expires_at),
        time = expires_at.format("%H:%M"),
        link = esc(link)
    )
}

// --- Members -------------------------------------------------------------

pub fn member_removed(lang: Lang) -> String {
    tr!(
        lang,
        "Member removed.",
        "Miembro eliminado.",
        "Участник исключён."
    )
}

pub fn not_a_member_anymore(lang: Lang) -> String {
    tr!(
        lang,
        "This user is no longer a member.",
        "Esta persona ya no es miembro.",
        "Этого человека уже нет среди участников."
    )
}

pub fn remove_confirm_button(lang: Lang) -> String {
    tr!(lang, "Yes, remove", "Sí, quitar", "Да, исключить")
}

pub fn members_header(lang: Lang, space: &str) -> String {
    tr!(
        lang,
        "Members of <b>{space}</b>:\n",
        "Miembros de <b>{space}</b>:\n",
        "Участники <b>{space}</b>:\n",
        space = esc(space)
    )
}

pub fn members_line(lang: Lang, name: &str, is_owner: bool) -> String {
    // The list of a full space has to fit into one message.
    let name: String = name.chars().take(70).collect();
    if is_owner {
        tr!(
            lang,
            "\n• {name} — owner",
            "\n• {name} — propietario",
            "\n• {name} — владелец",
            name = esc(&name)
        )
    } else {
        format!("\n• {}", esc(&name))
    }
}

/// Under the list if the owner is alone in it.
pub fn no_members(lang: Lang) -> String {
    tr!(
        lang,
        "\n\nNobody else is here yet. Send /invite, and I will make a link for the person you want \
         to add.",
        "\n\nTodavía no hay nadie más. Envía /invite y crearé un enlace para la persona que quieras \
         añadir.",
        "\n\nБольше здесь пока никого нет. Отправьте /invite, и я сделаю ссылку для того, кого вы \
         хотите добавить."
    )
}

/// Button text: plain text, not HTML.
pub fn remove_member_button(lang: Lang, name: &str) -> String {
    tr!(
        lang,
        "Remove {name}",
        "Quitar a {name}",
        "Исключить: {name}",
        name = name
    )
}

pub fn remove_member_confirm(lang: Lang, name: &str, space: &str) -> String {
    tr!(
        lang,
        "Remove {name} from <b>{space}</b>? They will no longer be able to publish. Their pages stay \
         online.",
        "¿Quitar a {name} de <b>{space}</b>? Ya no podrá publicar. Sus páginas siguen en línea.",
        "Исключить {name} из <b>{space}</b>? Публиковать этот человек больше не сможет. Его страницы \
         останутся на сайте.",
        name = esc(name),
        space = esc(space)
    )
}

// --- Upload and preview --------------------------------------------------

pub fn choose_space_for(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "Which space should “{title}” go to?",
        "¿En qué espacio publico “{title}”?",
        "В какое пространство отправить «{title}»?",
        title = esc(title)
    )
}

pub fn not_html_file(lang: Lang) -> String {
    tr!(
        lang,
        "❌ I only publish HTML files (.html or .htm). Send the page as a document.",
        "❌ Solo publico archivos HTML (.html o .htm). Envía la página como documento.",
        "❌ Я публикую только файлы HTML (.html или .htm). Пришлите страницу как документ."
    )
}

/// Title for a page with neither `<title>` nor a usable file name.
pub fn untitled(lang: Lang) -> String {
    tr!(lang, "Untitled", "Sin título", "Без названия")
}

pub fn file_problem(lang: Lang, p: &FileProblem) -> String {
    match p {
        FileProblem::TooLarge { max_bytes } => tr!(
            lang,
            "❌ The file is too large: the maximum is {size}. Make it smaller and send it again.",
            "❌ El archivo es demasiado grande: el máximo es {size}. Hazlo más pequeño y envíalo de \
             nuevo.",
            "❌ Файл слишком большой: максимум {size}. Уменьшите его и пришлите снова.",
            size = megabytes(lang, *max_bytes)
        ),
        FileProblem::NotUtf8 => tr!(
            lang,
            "❌ The file is not in UTF-8. Save it as UTF-8 and send it again.",
            "❌ El archivo no está en UTF-8. Guárdalo en UTF-8 y envíalo de nuevo.",
            "❌ Файл не в кодировке UTF-8. Сохраните его в UTF-8 и пришлите снова."
        ),
        FileProblem::NotHtml => tr!(
            lang,
            "❌ This does not look like an HTML page: there is neither &lt;!doctype html&gt; nor \
             &lt;html&gt;. Check the file and send it again.",
            "❌ Esto no parece una página HTML: no hay ni &lt;!doctype html&gt; ni &lt;html&gt;. \
             Revisa el archivo y envíalo de nuevo.",
            "❌ Это не похоже на HTML-страницу: нет ни &lt;!doctype html&gt;, ни &lt;html&gt;. \
             Проверьте файл и пришлите его снова."
        ),
    }
}

pub fn warning(lang: Lang, w: &Warning) -> String {
    match w {
        Warning::WindowClaude => tr!(
            lang,
            "⚠️ The page calls window.claude, an API that exists only inside Claude. This part of the \
             page may not work on GitHub Pages.",
            "⚠️ La página usa window.claude, una API que solo existe dentro de Claude. Es posible que \
             esa parte no funcione en GitHub Pages.",
            "⚠️ Страница обращается к window.claude, а этот API есть только внутри Claude. На GitHub \
             Pages эта часть страницы может не работать."
        ),
    }
}

pub fn slug_problem(lang: Lang, p: &SlugProblem) -> String {
    match p {
        SlugProblem::Empty => tr!(
            lang,
            "❌ The address must contain letters or digits. Send another one.",
            "❌ La dirección debe contener letras o cifras. Envía otra.",
            "❌ В адресе должны быть буквы или цифры. Пришлите другой."
        ),
        SlugProblem::Reserved(slug) => tr!(
            lang,
            "❌ The address “{address}” is reserved: unlisted pages live under it. Send another one.",
            "❌ La dirección “{address}” está reservada: ahí están las páginas que se abren solo por \
             enlace. Envía otra.",
            "❌ Адрес «{address}» занят: под ним живут страницы «только по ссылке». Пришлите другой.",
            address = esc(slug)
        ),
    }
}

/// Everything the preview message shows about a draft.
pub struct Preview<'a> {
    pub notice: Option<&'a str>,
    /// Title of the page that the draft replaces.
    pub replaces: Option<&'a str>,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub url: &'a str,
    pub listed: bool,
    pub file_name: &'a str,
    pub size_bytes: usize,
    pub warnings: &'a [Warning],
    pub target: Target,
    /// Checked only for unlisted drafts.
    pub repo_visibility: Option<RepoVisibility>,
}

pub fn preview(lang: Lang, p: &Preview) -> String {
    let mut text = String::new();
    if let Some(notice) = p.notice {
        text.push_str(&format!("{notice}\n\n"));
    }
    if let Some(old) = p.replaces {
        text.push_str(&tr!(
            lang,
            "⚠️ <b>This replaces the page “{title}”</b>\n{url}\n\nThe previous version stays in the \
             repository's git history.\n\nNew version:\n",
            "⚠️ <b>Esto reemplaza la página “{title}”</b>\n{url}\n\nLa versión anterior se queda en \
             el historial de git del repositorio.\n\nVersión nueva:\n",
            "⚠️ <b>Это заменит страницу «{title}»</b>\n{url}\n\nПрежняя версия останется в истории \
             git репозитория.\n\nНовая версия:\n",
            title = esc(old),
            url = esc(p.url)
        ));
    }
    let description = match p.description {
        Some(d) => esc(d),
        None => tr!(
            lang,
            "<i>No description</i>",
            "<i>Sin descripción</i>",
            "<i>Без описания</i>"
        ),
    };
    text.push_str(&format!("<b>{}</b>\n{description}\n\n", esc(p.title)));
    text.push_str(&tr!(
        lang,
        "Address: {url}\n",
        "Dirección: {url}\n",
        "Адрес: {url}\n",
        url = esc(p.url)
    ));
    text.push_str(&if p.listed {
        tr!(
            lang,
            "Visibility: listed, shown in the navigator\n",
            "Visibilidad: en la página principal\n",
            "Видимость: на главной\n"
        )
    } else {
        tr!(
            lang,
            "Visibility: unlisted, by link only, not in the navigator\n",
            "Visibilidad: solo por enlace, no está en la página principal\n",
            "Видимость: только по ссылке, на главной её нет\n"
        )
    });
    text.push_str(&tr!(
        lang,
        "File: {name}, {size} KB\n",
        "Archivo: {name}, {size} KB\n",
        "Файл: {name}, {size} КБ\n",
        name = esc(p.file_name),
        size = p.size_bytes.div_ceil(1024)
    ));
    for w in p.warnings {
        text.push_str(&format!("\n{}", warning(lang, w)));
    }
    match p.repo_visibility {
        None | Some(RepoVisibility::Private) => {}
        Some(RepoVisibility::Public) => text.push_str(&tr!(
            lang,
            "\n⚠️ The space's repository is public, so anyone can find this page in its file list. \
             Unlisted only hides it from the navigator.",
            "\n⚠️ El repositorio del espacio es público, así que cualquiera puede encontrar esta \
             página en su lista de archivos. “Solo por enlace” únicamente la oculta de la página \
             principal.",
            "\n⚠️ Репозиторий пространства публичный, поэтому любой может найти эту страницу в его \
             списке файлов. «Только по ссылке» лишь убирает её с главной."
        )),
        Some(RepoVisibility::Unknown) => text.push_str(&tr!(
            lang,
            "\n⚠️ I could not check whether the space's repository is private. If it is public, \
             anyone can find this page in its file list.",
            "\n⚠️ No he podido comprobar si el repositorio del espacio es privado. Si es público, \
             cualquiera puede encontrar esta página en su lista de archivos.",
            "\n⚠️ Я не смог проверить, приватный ли репозиторий пространства. Если он публичный, \
             любой может найти эту страницу в его списке файлов."
        )),
    }
    match p.target {
        Target::New | Target::Replace => {}
        Target::Update => text.push_str(&tr!(
            lang,
            "\nℹ️ You already have a page at this address. It will be updated.",
            "\nℹ️ Ya tienes una página en esta dirección. Se actualizará.",
            "\nℹ️ По этому адресу уже есть ваша страница. Она обновится."
        )),
        Target::Overwrite => text.push_str(&tr!(
            lang,
            "\n⚠️ Someone else's page is published at this address. As the space owner you can \
             overwrite it.",
            "\n⚠️ En esta dirección está publicada la página de otra persona. Como propietario del \
             espacio, puedes sobrescribirla.",
            "\n⚠️ По этому адресу опубликована чужая страница. Как владелец пространства вы можете её \
             перезаписать."
        )),
        Target::OverwriteUnknown => text.push_str(&tr!(
            lang,
            "\n⚠️ The repository already has a page at this address that was not published through \
             me. As the space owner you can overwrite it; the old version stays in the git history.",
            "\n⚠️ En el repositorio ya hay una página en esta dirección que no se publicó a través de \
             mí. Como propietario del espacio, puedes sobrescribirla; la versión anterior se queda \
             en el historial de git.",
            "\n⚠️ В репозитории по этому адресу уже есть страница, опубликованная не через меня. Как \
             владелец пространства вы можете её перезаписать; прежняя версия останется в истории \
             git."
        )),
        Target::Blocked => text.push_str(&tr!(
            lang,
            "\n⛔ This address is taken by someone else's page. Press “{change}” and pick another \
             one.",
            "\n⛔ Esta dirección la ocupa la página de otra persona. Pulsa “{change}” y elige otra.",
            "\n⛔ Этот адрес занят чужой страницей. Нажмите «{change}» и выберите другой.",
            change = change_slug_button(lang)
        )),
        Target::Unchecked => text.push_str(&tr!(
            lang,
            "\n❌ GitHub did not answer, so I do not know whether this address is free. I publish \
             only after checking it.",
            "\n❌ GitHub no ha respondido, así que no sé si esta dirección está libre. Solo publico \
             después de comprobarlo.",
            "\n❌ GitHub не ответил, поэтому я не знаю, свободен ли этот адрес. Я публикую только \
             после проверки."
        )),
    }
    text
}

fn publish_new_button(lang: Lang) -> String {
    tr!(lang, "Publish", "Publicar", "Опубликовать")
}

/// Main button of the preview; `None` when another address is needed.
pub fn publish_button(lang: Lang, target: Target) -> Option<String> {
    match target {
        Target::New => Some(publish_new_button(lang)),
        Target::Update => Some(tr!(
            lang,
            "Update the page",
            "Actualizar la página",
            "Обновить страницу"
        )),
        Target::Overwrite | Target::OverwriteUnknown => Some(tr!(
            lang,
            "Overwrite the page",
            "Sobrescribir la página",
            "Перезаписать страницу"
        )),
        Target::Unchecked => Some(tr!(
            lang,
            "Check again",
            "Comprobar otra vez",
            "Проверить ещё раз"
        )),
        Target::Replace => Some(tr!(
            lang,
            "Replace the page",
            "Reemplazar la página",
            "Заменить страницу"
        )),
        Target::Blocked => None,
    }
}

pub fn change_slug_button(lang: Lang) -> String {
    tr!(
        lang,
        "Change address",
        "Cambiar la dirección",
        "Изменить адрес"
    )
}

pub fn visibility_button(lang: Lang, listed: bool) -> String {
    if listed {
        tr!(lang, "Make unlisted", "Solo por enlace", "Только по ссылке")
    } else {
        tr!(
            lang,
            "Make listed",
            "En la página principal",
            "Показывать на главной"
        )
    }
}

pub fn ask_slug(lang: Lang, max_len: usize, current: &str) -> String {
    tr!(
        lang,
        "Send a new address for the page, the last part of its link: Latin letters, digits and \
         hyphens, up to {max} characters. Other alphabets are transliterated.\n\n\
         Current: <code>{current}</code>",
        "Envía una dirección nueva para la página, la última parte de su enlace: letras latinas, \
         cifras y guiones, hasta {max} caracteres. Los demás alfabetos se transliteran.\n\n\
         Ahora: <code>{current}</code>",
        "Пришлите новый адрес страницы, последнюю часть ссылки: латинские буквы, цифры и дефисы, до \
         {max} символов. Другие алфавиты я запишу латиницей.\n\n\
         Сейчас: <code>{current}</code>",
        max = max_len,
        current = esc(current)
    )
}

pub fn publish_cancelled(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "“{title}” was not published.",
        "“{title}” no se ha publicado.",
        "Страница «{title}» не опубликована.",
        title = esc(title)
    )
}

// --- Publishing ----------------------------------------------------------

pub fn stale_draft(lang: Lang) -> String {
    tr!(
        lang,
        "This draft has expired, is already published or gave way to newer ones. Send the file again.",
        "Este borrador ha caducado, ya está publicado o ha dejado sitio a otros más nuevos. Envía el \
         archivo otra vez.",
        "Этот черновик устарел, уже опубликован или уступил место новым. Пришлите файл ещё раз."
    )
}

pub fn no_room_for_drafts(lang: Lang) -> String {
    tr!(
        lang,
        "❌ I have too many files waiting to be published right now. Please try again later.",
        "❌ Ahora mismo tengo demasiados archivos pendientes de publicar. Inténtalo más tarde.",
        "❌ Сейчас публикации ждёт слишком много файлов. Попробуйте позже."
    )
}

pub fn publish_failed(lang: Lang) -> String {
    tr!(
        lang,
        "❌ Could not publish: GitHub returned an error. I still have your file, so please try again \
         a bit later.",
        "❌ No se ha podido publicar: GitHub ha devuelto un error. Sigo teniendo tu archivo, así que \
         inténtalo de nuevo un poco más tarde.",
        "❌ Не удалось опубликовать: GitHub вернул ошибку. Файл остался у меня, попробуйте ещё раз \
         чуть позже."
    )
}

pub fn already_publishing(lang: Lang) -> String {
    tr!(
        lang,
        "Already publishing.",
        "Ya se está publicando.",
        "Уже публикую."
    )
}

pub fn slug_taken(lang: Lang) -> String {
    tr!(
        lang,
        "This address is taken by someone else's page. Change the address.",
        "Esta dirección la ocupa la página de otra persona. Cambia la dirección.",
        "Этот адрес занят чужой страницей. Измените адрес."
    )
}

pub fn address_taken_now(lang: Lang) -> String {
    tr!(
        lang,
        "There is already a page at this address. Nothing was published.",
        "Ya hay una página en esta dirección. No se ha publicado nada.",
        "По этому адресу уже есть страница. Ничего не опубликовано."
    )
}

pub fn address_unchecked(lang: Lang) -> String {
    tr!(
        lang,
        "GitHub did not answer, so I could not check the address. Nothing was published.",
        "GitHub no ha respondido, así que no he podido comprobar la dirección. No se ha publicado \
         nada.",
        "GitHub не ответил, поэтому проверить адрес не удалось. Ничего не опубликовано."
    )
}

/// An alert.
pub fn rate_limited(lang: Lang, limit: u32) -> String {
    tr!(
        lang,
        "The limit is {n} per hour. Nothing was published. Please try again later.",
        "El límite es de {n} por hora. No se ha publicado nada. Inténtalo más tarde.",
        "Лимит — {n} в час. Ничего не опубликовано. Попробуйте позже.",
        n = count(lang, limit, Noun::Publication)
    )
}

/// An alert.
pub fn too_many_pages(lang: Lang, limit: u32) -> String {
    tr!(
        lang,
        "The space has reached its limit of {n}. Nothing was published. Delete a page first: /list.",
        "El espacio ha llegado a su límite: {n}. No se ha publicado nada. Borra antes una página: \
         /list.",
        "Лимит пространства исчерпан: {n}. Ничего не опубликовано. Сначала удалите какую-нибудь \
         страницу: /list.",
        n = count(lang, limit, Noun::Page)
    )
}

pub fn publishing(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "⏳ Publishing “{title}”…",
        "⏳ Publicando “{title}”…",
        "⏳ Публикую «{title}»…",
        title = esc(title)
    )
}

pub fn waiting_for_deploy(lang: Lang, title: &str, url: &str) -> String {
    tr!(
        lang,
        "⏳ “{title}” is in the repository, waiting for GitHub Pages to put it online…\n{url}",
        "⏳ “{title}” ya está en el repositorio, espero a que GitHub Pages la ponga en línea…\n{url}",
        "⏳ Страница «{title}» уже в репозитории, жду, когда GitHub Pages её покажет…\n{url}",
        title = esc(title),
        url = esc(url)
    )
}

/// `navigator_url` is `None` for unlisted pages.
pub fn deployed(lang: Lang, title: &str, url: &str, navigator_url: Option<&str>) -> String {
    let online = tr!(
        lang,
        "✅ <a href=\"{url}\">{title}</a> is online.\n{url}",
        "✅ <a href=\"{url}\">{title}</a> está en línea.\n{url}",
        "✅ Страница <a href=\"{url}\">{title}</a> открывается.\n{url}",
        title = esc(title),
        url = esc(url)
    );
    let navigator = match navigator_url {
        Some(n) => tr!(
            lang,
            "All pages of the space: {navigator}",
            "Todas las páginas del espacio: {navigator}",
            "Все страницы пространства: {navigator}",
            navigator = esc(n)
        ),
        None => tr!(
            lang,
            "The page is not shown in the navigator: it is available by link only.",
            "La página no se muestra en la página principal: solo se abre por enlace.",
            "На главной этой страницы нет: она открывается только по ссылке."
        ),
    };
    format!("{online}\n\n{navigator}")
}

pub fn deploy_timeout(lang: Lang, pr_number: Option<i32>, actions_url: &str, url: &str) -> String {
    let what = match pr_number {
        Some(n) => tr!(
            lang,
            "⚠️ The page is in the repository (PR #{pr}), but after 10 minutes the site still does \
             not show it.",
            "⚠️ La página está en el repositorio (PR #{pr}), pero después de 10 minutos el sitio \
             sigue sin mostrarla.",
            "⚠️ Страница в репозитории (PR #{pr}), но спустя 10 минут сайт её всё ещё не показывает.",
            pr = n
        ),
        None => tr!(
            lang,
            "⚠️ The page is in the repository, but after 10 minutes the site still does not show it.",
            "⚠️ La página está en el repositorio, pero después de 10 minutos el sitio sigue sin \
             mostrarla.",
            "⚠️ Страница в репозитории, но спустя 10 минут сайт её всё ещё не показывает."
        ),
    };
    let next = tr!(
        lang,
        "The deploy has probably failed. Open the Actions tab and re-run the last “Deploy Pages” \
         run: {actions}\n\nPage address: {url}",
        "Es probable que el despliegue haya fallado. Abre la pestaña Actions y vuelve a ejecutar el \
         último “Deploy Pages”: {actions}\n\nDirección de la página: {url}",
        "Вероятно, деплой не удался. Откройте вкладку Actions и перезапустите последний «Deploy \
         Pages»: {actions}\n\nАдрес страницы: {url}",
        actions = esc(actions_url),
        url = esc(url)
    );
    format!("{what} {next}")
}

/// The deploy of this change was not confirmed, but a newer one has been merged.
pub fn superseded(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "ℹ️ “{title}”: this change got into the repository and was then replaced by a newer one.",
        "ℹ️ “{title}”: este cambio llegó al repositorio y después lo reemplazó otro más nuevo.",
        "ℹ️ «{title}»: это изменение попало в репозиторий, а потом его сменило более новое.",
        title = esc(title)
    )
}

// --- Managing pages ------------------------------------------------------

pub fn open_button(lang: Lang) -> String {
    tr!(lang, "Open", "Abrir", "Открыть")
}

pub fn take_down_button(lang: Lang) -> String {
    tr!(lang, "Take down", "Retirar", "Снять с сайта")
}

pub fn previous_button(lang: Lang) -> String {
    tr!(lang, "← Previous", "← Anteriores", "← Назад")
}

pub fn next_button(lang: Lang) -> String {
    tr!(lang, "Next →", "Siguientes →", "Дальше →")
}

fn replace_button(lang: Lang) -> String {
    tr!(lang, "Replace", "Reemplazar", "Заменить")
}

fn delete_button(lang: Lang) -> String {
    tr!(lang, "Delete", "Borrar", "Удалить")
}

pub fn delete_confirm_button(lang: Lang) -> String {
    tr!(lang, "Yes, delete", "Sí, borrar", "Да, удалить")
}

pub fn delete_usage(lang: Lang) -> String {
    tr!(
        lang,
        "Send /delete with the address of a page, the last part of its link. Or press /list: every \
         page has a “{delete}” button there.",
        "Envía /delete con la dirección de una página, la última parte de su enlace. O pulsa /list: \
         allí cada página tiene un botón “{delete}”.",
        "Отправьте /delete и адрес страницы, последнюю часть ссылки. Или нажмите /list: там у каждой \
         страницы есть кнопка «{delete}».",
        delete = delete_button(lang)
    )
}

pub fn delete_failed(lang: Lang) -> String {
    tr!(
        lang,
        "❌ Could not delete: GitHub returned an error. The page stays in the list. Please try again \
         a bit later.",
        "❌ No se ha podido borrar: GitHub ha devuelto un error. La página sigue en la lista. \
         Inténtalo de nuevo un poco más tarde.",
        "❌ Не удалось удалить: GitHub вернул ошибку. Страница осталась в списке. Попробуйте ещё раз \
         чуть позже."
    )
}

pub fn already_deleting(lang: Lang) -> String {
    tr!(
        lang,
        "This page is already being deleted.",
        "Esta página ya se está borrando.",
        "Эта страница уже удаляется."
    )
}

pub fn page_gone(lang: Lang) -> String {
    tr!(
        lang,
        "This page is already deleted.",
        "Esta página ya está borrada.",
        "Эта страница уже удалена."
    )
}

pub fn cannot_delete(lang: Lang) -> String {
    tr!(
        lang,
        "Only the page's author or the space owner can delete it.",
        "Solo pueden borrarla su autor o el propietario del espacio.",
        "Удалить страницу может только её автор или владелец пространства."
    )
}

pub fn no_pages(lang: Lang, space: &str, is_owner: bool) -> String {
    let none = if is_owner {
        tr!(
            lang,
            "There are no pages in <b>{space}</b> yet.",
            "En <b>{space}</b> todavía no hay páginas.",
            "В <b>{space}</b> пока нет страниц.",
            space = esc(space)
        )
    } else {
        tr!(
            lang,
            "You have no pages in <b>{space}</b> yet.",
            "Todavía no tienes páginas en <b>{space}</b>.",
            "У вас пока нет страниц в <b>{space}</b>.",
            space = esc(space)
        )
    };
    let next = tr!(
        lang,
        "Send me an .html file to publish the first one. If you have none, /guide shows how to make \
         one with an AI.",
        "Envíame un archivo .html para publicar la primera. Si no tienes ninguno, /guide explica cómo \
         hacerlo con una IA.",
        "Пришлите файл .html, чтобы опубликовать первую. Если файла нет, /guide подскажет, как \
         сделать его с помощью ИИ."
    );
    format!("{none}\n\n{next}")
}

pub fn pages_header(lang: Lang, space: &str, is_owner: bool, total: i64) -> String {
    let pages = count(lang, total, Noun::Page);
    if is_owner {
        format!("<b>{}</b>: {pages}\n", esc(space))
    } else {
        tr!(
            lang,
            "<b>{space}</b>, published by you: {pages}\n",
            "<b>{space}</b>, publicado por ti: {pages}\n",
            "<b>{space}</b>, опубликовано вами: {pages}\n",
            space = esc(space),
            pages = pages
        )
    }
}

/// `author` is given only for someone else's page.
pub fn pages_line(
    lang: Lang,
    number: i64,
    title: &str,
    url: &str,
    listed: bool,
    author: Option<&str>,
) -> String {
    let mut line = format!("\n{number}. <a href=\"{}\">{}</a>", esc(url), esc(title));
    if !listed {
        line.push_str(&tr!(
            lang,
            " (unlisted)",
            " (solo por enlace)",
            " (только по ссылке)"
        ));
    }
    if let Some(author) = author {
        line.push_str(&format!(" — {}", esc(author)));
    }
    line
}

pub fn open_numbered_button(lang: Lang, number: i64) -> String {
    format!("{} {number}", open_button(lang))
}

pub fn replace_numbered_button(lang: Lang, number: i64) -> String {
    format!("{} {number}", replace_button(lang))
}

pub fn delete_numbered_button(lang: Lang, number: i64) -> String {
    format!("{} {number}", delete_button(lang))
}

pub fn ask_for_replacement(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "Send me the new .html file for “{title}” within 15 minutes. The address stays the same. I \
         will show a preview before anything changes.",
        "Envíame el archivo .html nuevo para “{title}” en los próximos 15 minutos. La dirección no \
         cambia. Te mostraré una vista previa antes de cambiar nada.",
        "Пришлите новый файл .html для «{title}» в течение 15 минут. Адрес останется прежним. Прежде \
         чем что-то менять, я покажу предпросмотр.",
        title = esc(title)
    )
}

pub fn replace_cancelled(lang: Lang) -> String {
    tr!(
        lang,
        "The page stays as it is.",
        "La página se queda como está.",
        "Страница остаётся как есть."
    )
}

pub fn cannot_replace(lang: Lang) -> String {
    tr!(
        lang,
        "Only the page's author or the space owner can replace it.",
        "Solo pueden reemplazarla su autor o el propietario del espacio.",
        "Заменить страницу может только её автор или владелец пространства."
    )
}

pub fn page_not_in_repo(lang: Lang) -> String {
    tr!(
        lang,
        "This page is not in the repository anymore.",
        "Esta página ya no está en el repositorio.",
        "Этой страницы больше нет в репозитории."
    )
}

/// `reason` is one of the texts above, without HTML.
pub fn not_replaced(lang: Lang, reason: &str) -> String {
    tr!(
        lang,
        "❌ {reason} Nothing was published.",
        "❌ {reason} No se ha publicado nada.",
        "❌ {reason} Ничего не опубликовано.",
        reason = reason
    )
}

// --- Comparing the list with the repository ------------------------------

pub fn syncing(lang: Lang) -> String {
    tr!(
        lang,
        "⏳ Comparing the list of pages with the repository…",
        "⏳ Comparando la lista de páginas con el repositorio…",
        "⏳ Сверяю список страниц с репозиторием…"
    )
}

pub fn sync_failed(lang: Lang) -> String {
    tr!(
        lang,
        "❌ Could not compare the list with the repository: GitHub did not answer. Nothing was \
         changed. Send /index again in a minute.",
        "❌ No se ha podido comparar la lista con el repositorio: GitHub no ha respondido. No se ha \
         cambiado nada. Envía /index otra vez dentro de un minuto.",
        "❌ Не удалось сверить список с репозиторием: GitHub не ответил. Ничего не изменилось. \
         Отправьте /index ещё раз через минуту."
    )
}

pub fn sync_failed_after_connect(lang: Lang) -> String {
    tr!(
        lang,
        "⚠️ The repository is connected, but I could not read which pages it already has: GitHub did \
         not answer. Send /index later.",
        "⚠️ El repositorio está conectado, pero no he podido leer qué páginas tiene ya: GitHub no ha \
         respondido. Envía /index más tarde.",
        "⚠️ Репозиторий подключён, но прочитать, какие страницы в нём уже есть, не удалось: GitHub не \
         ответил. Отправьте /index позже."
    )
}

pub fn sync_kept(lang: Lang) -> String {
    tr!(
        lang,
        "The list stays as it is.",
        "La lista se queda como está.",
        "Список остаётся как есть."
    )
}

pub fn show_list_button(lang: Lang) -> String {
    tr!(lang, "Show the list", "Mostrar la lista", "Показать список")
}

pub fn sync_running(lang: Lang, seconds: i64) -> String {
    tr!(
        lang,
        "⏳ I am already comparing the list with the repository. If there is no result in {time}, \
         send /index again.",
        "⏳ Ya estoy comparando la lista con el repositorio. Si dentro de {time} no hay resultado, \
         envía /index otra vez.",
        "⏳ Я уже сверяю список с репозиторием. Если через {time} итога не будет, отправьте /index \
         ещё раз.",
        time = count(lang, seconds, Noun::Second)
    )
}

/// Also an alert: plain text.
pub fn sync_too_soon(lang: Lang, seconds: i64) -> String {
    tr!(
        lang,
        "I compare the list at most once a minute. Try again in {time}.",
        "Comparo la lista como máximo una vez por minuto. Inténtalo dentro de {time}.",
        "Я сверяю список не чаще раза в минуту. Попробуйте через {time}.",
        time = count(lang, seconds, Noun::Second)
    )
}

pub fn sync_remove_button(lang: Lang, pages: usize) -> String {
    tr!(
        lang,
        "Yes, remove {pages}",
        "Sí, quitar {pages}",
        "Да, убрать {pages}",
        pages = count(lang, pages, Noun::RemovedPage)
    )
}

pub fn synced(lang: Lang, space: &str, r: &Report) -> String {
    let pages = |n: usize| count(lang, n, Noun::Page);
    let mut text = tr!(
        lang,
        "✅ The list of <b>{space}</b> is compared with the repository.\n\nIn the repository: {pages}",
        "✅ La lista de <b>{space}</b> está comparada con el repositorio.\n\nEn el repositorio: \
         {pages}",
        "✅ Список <b>{space}</b> сверен с репозиторием.\n\nВ репозитории: {pages}",
        space = esc(space),
        pages = pages(r.found)
    );
    if r.done.added > 0 {
        text.push_str(&tr!(
            lang,
            "\nAdded to the list: {pages}",
            "\nAñadido a la lista: {pages}",
            "\nДобавлено в список: {pages}",
            pages = pages(r.done.added)
        ));
    }
    if r.done.removed > 0 {
        text.push_str(&tr!(
            lang,
            "\nRemoved from the list: {pages}",
            "\nQuitado de la lista: {pages}",
            "\nУбрано из списка: {pages}",
            pages = pages(r.done.removed)
        ));
    }
    if r.done.renamed > 0 {
        text.push_str(&tr!(
            lang,
            "\nGot a new title: {pages}",
            "\nCon título nuevo: {pages}",
            "\nС новым названием: {pages}",
            pages = pages(r.done.renamed)
        ));
    }
    if r.skipped > 0 {
        text.push_str(&tr!(
            lang,
            "\nSkipped: {folders}, because the name cannot be an address",
            "\nOmitido: {folders}, porque el nombre no puede ser una dirección",
            "\nПропущено: {folders}, потому что имя не может быть адресом",
            folders = count(lang, r.skipped, Noun::Folder)
        ));
    }
    if r.recent > 0 {
        text.push_str(&tr!(
            lang,
            "\nNot checked: {pages}, published or deleted in the last 15 minutes",
            "\nSin comprobar: {pages}, con cambios en los últimos 15 minutos",
            "\nНе проверено: {pages}, с изменениями за последние 15 минут",
            pages = pages(r.recent)
        ));
    }
    if r.unread > 0 {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ Not read: {files}. I have left these pages as they are. Send /index again in a \
             minute.",
            "\n\n⚠️ Sin leer: {files}. He dejado esas páginas como están. Envía /index otra vez \
             dentro de un minuto.",
            "\n\n⚠️ Не прочитано: {files}. Эти страницы я оставил как есть. Отправьте /index ещё раз \
             через минуту.",
            files = count(lang, r.unread, Noun::File)
        ));
    }
    if r.incomplete {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ GitHub has not listed all files, so I have not removed anything from the list.",
            "\n\n⚠️ GitHub no ha enumerado todos los archivos, así que no he quitado nada de la \
             lista.",
            "\n\n⚠️ GitHub перечислил не все файлы, поэтому из списка я ничего не убрал."
        ));
    }
    if r.over_limit > 0 {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ Not added: {pages}. The space has reached its limit of pages.",
            "\n\n⚠️ Sin añadir: {pages}. El espacio ha llegado a su límite de páginas.",
            "\n\n⚠️ Не добавлено: {pages}. Лимит страниц в пространстве исчерпан.",
            pages = pages(r.over_limit)
        ));
    }
    if r.ask_to_remove > 0 {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ Not in the repository anymore: {pages}. That is most of the list, so I have not \
             removed them. Remove them from the list? Files in the repository are not touched either \
             way.",
            "\n\n⚠️ Ya no están en el repositorio: {pages}. Es la mayor parte de la lista, así que no \
             las he quitado. ¿Quitarlas de la lista? Los archivos del repositorio no se tocan en \
             ningún caso.",
            "\n\n⚠️ Больше нет в репозитории: {pages}. Это большая часть списка, поэтому я их не \
             убрал. Убрать их из списка? Файлы в репозитории в любом случае не изменятся.",
            pages = pages(r.ask_to_remove)
        ));
    }
    let found = Report {
        found: r.found,
        ..Report::default()
    };
    if *r == found {
        text.push_str(&tr!(
            lang,
            "\n\nThe list matches the repository.",
            "\n\nLa lista coincide con el repositorio.",
            "\n\nСписок совпадает с репозиторием."
        ));
    }
    text
}

/// When a page of the list turns out to be missing in the repository.
pub fn index_hint(lang: Lang, is_owner: bool) -> String {
    if is_owner {
        tr!(
            lang,
            "The list is out of date: send /index to update it.",
            "La lista está desactualizada: envía /index para actualizarla.",
            "Список устарел: отправьте /index, чтобы обновить его."
        )
    } else {
        tr!(
            lang,
            "The list is out of date: the space's owner can update it with /index.",
            "La lista está desactualizada: el propietario del espacio puede actualizarla con /index.",
            "Список устарел: владелец пространства может обновить его командой /index."
        )
    }
}

pub fn was_not_in_repo(lang: Lang, title: &str, is_owner: bool) -> String {
    let removed = tr!(
        lang,
        "ℹ️ “{title}” was not in the repository anymore, so I have only removed it from the list.",
        "ℹ️ “{title}” ya no estaba en el repositorio, así que solo la he quitado de la lista.",
        "ℹ️ Страницы «{title}» в репозитории уже не было, поэтому я только убрал её из списка.",
        title = esc(title)
    );
    format!("{removed} {}", index_hint(lang, is_owner))
}

pub fn page_not_found(lang: Lang, name: &str) -> String {
    // A message is limited to 4096 characters, a command argument is not.
    let name: String = name.chars().take(100).collect();
    tr!(
        lang,
        "❌ There is no page “{name}” that you can delete. See /list.",
        "❌ No hay ninguna página “{name}” que puedas borrar. Mira /list.",
        "❌ Нет страницы «{name}», которую вы можете удалить. Смотрите /list.",
        name = esc(&name)
    )
}

pub fn delete_confirm(lang: Lang, notice: Option<&str>, title: &str, url: &str) -> String {
    let question = tr!(
        lang,
        "Delete “{title}”?\n{url}\n\n\
         It will disappear from the site, but it stays in the repository's git history.",
        "¿Borrar “{title}”?\n{url}\n\n\
         Desaparecerá del sitio, pero se queda en el historial de git del repositorio.",
        "Удалить «{title}»?\n{url}\n\n\
         Страница исчезнет с сайта, но останется в истории git репозитория.",
        title = esc(title),
        url = esc(url)
    );
    match notice {
        Some(notice) => format!("{notice}\n\n{question}"),
        None => question,
    }
}

pub fn delete_cancelled(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "“{title}” was not deleted.",
        "“{title}” no se ha borrado.",
        "Страница «{title}» не удалена.",
        title = esc(title)
    )
}

pub fn deleting(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "⏳ Deleting “{title}”…",
        "⏳ Borrando “{title}”…",
        "⏳ Удаляю «{title}»…",
        title = esc(title)
    )
}

pub fn waiting_for_removal(lang: Lang, title: &str, url: &str) -> String {
    tr!(
        lang,
        "⏳ “{title}” is removed from the repository, waiting for it to disappear from the site…\n{url}",
        "⏳ “{title}” ya no está en el repositorio, espero a que desaparezca del sitio…\n{url}",
        "⏳ Страница «{title}» убрана из репозитория, жду, когда она исчезнет с сайта…\n{url}",
        title = esc(title),
        url = esc(url)
    )
}

pub fn deleted(lang: Lang, title: &str) -> String {
    tr!(
        lang,
        "✅ “{title}” is deleted and no longer opens on the site.\n\n\
         The page stays in the repository's git history.",
        "✅ “{title}” está borrada y ya no se abre en el sitio.\n\n\
         La página se queda en el historial de git del repositorio.",
        "✅ Страница «{title}» удалена и больше не открывается на сайте.\n\n\
         Она остаётся в истории git репозитория.",
        title = esc(title)
    )
}

pub fn removal_timeout(lang: Lang, title: &str, actions_url: &str, url: &str) -> String {
    tr!(
        lang,
        "⚠️ “{title}” is removed from the repository, but after 10 minutes the site still shows it: \
         {url}\n\n\
         The deploy has probably failed. Open the Actions tab and re-run the last “Deploy Pages” \
         run: {actions}",
        "⚠️ “{title}” ya no está en el repositorio, pero después de 10 minutos el sitio la sigue \
         mostrando: {url}\n\n\
         Es probable que el despliegue haya fallado. Abre la pestaña Actions y vuelve a ejecutar el \
         último “Deploy Pages”: {actions}",
        "⚠️ Страница «{title}» убрана из репозитория, но спустя 10 минут сайт её всё ещё показывает: \
         {url}\n\n\
         Вероятно, деплой не удался. Откройте вкладку Actions и перезапустите последний «Deploy \
         Pages»: {actions}",
        title = esc(title),
        url = esc(url),
        actions = esc(actions_url)
    )
}

/// To the owner when a member publishes or updates a page.
pub fn member_published(
    lang: Lang,
    name: &str,
    updated: bool,
    title: &str,
    url: &str,
    listed: bool,
) -> String {
    let (name, title, url) = (esc(name), esc(title), esc(url));
    match (updated, listed) {
        (false, true) => tr!(
            lang,
            "ℹ️ {name} published a page: <b>{title}</b>\n{url}",
            "ℹ️ {name} ha publicado una página: <b>{title}</b>\n{url}",
            "ℹ️ Новая страница от {name}: <b>{title}</b>\n{url}",
            name = name,
            title = title,
            url = url
        ),
        (true, true) => tr!(
            lang,
            "ℹ️ {name} updated a page: <b>{title}</b>\n{url}",
            "ℹ️ {name} ha actualizado una página: <b>{title}</b>\n{url}",
            "ℹ️ Новая версия страницы от {name}: <b>{title}</b>\n{url}",
            name = name,
            title = title,
            url = url
        ),
        (false, false) => tr!(
            lang,
            "ℹ️ {name} published an unlisted page: <b>{title}</b>\n{url}",
            "ℹ️ {name} ha publicado una página que se abre solo por enlace: <b>{title}</b>\n{url}",
            "ℹ️ Новая страница «только по ссылке» от {name}: <b>{title}</b>\n{url}",
            name = name,
            title = title,
            url = url
        ),
        (true, false) => tr!(
            lang,
            "ℹ️ {name} updated an unlisted page: <b>{title}</b>\n{url}",
            "ℹ️ {name} ha actualizado una página que se abre solo por enlace: <b>{title}</b>\n{url}",
            "ℹ️ Новая версия страницы «только по ссылке» от {name}: <b>{title}</b>\n{url}",
            name = name,
            title = title,
            url = url
        ),
    }
}

// --- Connecting repositories ---------------------------------------------

pub fn connect_unavailable(lang: Lang) -> String {
    tr!(
        lang,
        "⛔ Connecting repositories is not open to you yet.",
        "⛔ Conectar repositorios todavía no está disponible para ti.",
        "⛔ Подключение репозиториев вам пока недоступно."
    )
}

pub fn connect_button(lang: Lang) -> String {
    tr!(
        lang,
        "Continue in the browser",
        "Continuar en el navegador",
        "Продолжить в браузере"
    )
}

pub fn option_expired(lang: Lang) -> String {
    tr!(
        lang,
        "This choice has expired. Send /connect again.",
        "Esta elección ha caducado. Envía /connect otra vez.",
        "Этот выбор устарел. Отправьте /connect ещё раз."
    )
}

pub fn disconnected(lang: Lang) -> String {
    tr!(lang, "Disconnected.", "Desconectado.", "Отключено.")
}

pub fn disconnect_confirm_button(lang: Lang) -> String {
    tr!(lang, "Yes, disconnect", "Sí, desconectar", "Да, отключить")
}

pub fn code_expired(lang: Lang) -> String {
    tr!(
        lang,
        "❌ This code does not work: it has expired or was already used. Send /connect to start again.",
        "❌ Este código no funciona: ha caducado o ya se ha usado. Envía /connect para empezar de \
         nuevo.",
        "❌ Этот код не действует: он устарел или уже использован. Отправьте /connect, чтобы начать \
         заново."
    )
}

/// To someone who has sent the code of another person's `/connect`.
pub fn code_foreign(lang: Lang) -> String {
    tr!(
        lang,
        "⚠️ This code belongs to another Telegram account, so I have cancelled that attempt. Nothing \
         was connected.\n\n\
         If you came here by a link that somebody sent you, they may be trying to deceive you: with \
         this code they would get access to your GitHub repository. Do not send it to anyone.\n\n\
         If you started it yourself, send /connect from the account that you want to use.",
        "⚠️ Este código es de otra cuenta de Telegram, así que he cancelado ese intento. No se ha \
         conectado nada.\n\n\
         Si has llegado aquí por un enlace que te envió alguien, puede que intente engañarte: con \
         este código tendría acceso a tu repositorio de GitHub. No se lo envíes a nadie.\n\n\
         Si lo empezaste tú, envía /connect desde la cuenta que quieras usar.",
        "⚠️ Этот код принадлежит другому аккаунту Telegram, поэтому я отменил ту попытку. Ничего не \
         подключено.\n\n\
         Если вы пришли сюда по ссылке, которую вам кто-то прислал, возможно, вас пытаются обмануть: \
         с этим кодом обманщик получил бы доступ к вашему репозиторию на GitHub. Никому его не \
         отправляйте.\n\n\
         Если вы начали подключение сами, отправьте /connect с того аккаунта, которым хотите \
         пользоваться."
    )
}

pub fn code_wrong(lang: Lang, tries_left: i32) -> String {
    match tries_left {
        0 => tr!(
            lang,
            "❌ This is not the right code again, so the attempt is cancelled. Nothing was connected. \
             Send /connect to start again.",
            "❌ El código tampoco es correcto esta vez, así que el intento queda cancelado. No se ha \
             conectado nada. Envía /connect para empezar de nuevo.",
            "❌ Код снова неверный, поэтому попытка отменена. Ничего не подключено. Отправьте \
             /connect, чтобы начать заново."
        ),
        n => tr!(
            lang,
            "❌ This is not the code from the browser. Look at the page and send the code again. You \
             have {attempts} left.",
            "❌ Este no es el código del navegador. Mira la página y envía el código otra vez. Te \
             quedan: {attempts}.",
            "❌ Это не тот код, что в браузере. Посмотрите на страницу и пришлите код ещё раз. \
             Осталось: {attempts}.",
            attempts = count(lang, n, Noun::Attempt)
        ),
    }
}

pub fn connect_intro(lang: Lang) -> String {
    tr!(
        lang,
        "Let's connect your GitHub repository.\n\n\
         You need a repository made from the <a href=\"{url}\">template</a>, with Settings → Pages → \
         Source set to “GitHub Actions”. You have to be its administrator.\n\n\
         Sign in to GitHub in the browser, then send me the code that you see there. The button \
         works for 15 minutes and only for you: do not forward it.",
        "Vamos a conectar tu repositorio de GitHub.\n\n\
         Necesitas un repositorio creado a partir de la <a href=\"{url}\">plantilla</a>, con “GitHub \
         Actions” elegido en Settings → Pages → Source. Tienes que ser su administrador.\n\n\
         Inicia sesión en GitHub en el navegador y envíame el código que veas allí. El botón \
         funciona 15 minutos y solo para ti: no lo reenvíes.",
        "Давайте подключим ваш репозиторий на GitHub.\n\n\
         Нужен репозиторий, созданный из <a href=\"{url}\">шаблона</a>, у которого в Settings → Pages \
         → Source выбрано «GitHub Actions». Вы должны быть его администратором.\n\n\
         Войдите в GitHub в браузере и пришлите мне код, который там появится. Кнопка действует 15 \
         минут и только для вас: не пересылайте её.",
        url = TEMPLATE_URL
    )
}

/// GitHub shows the bot only the repositories chosen for the App.
fn another_repo(lang: Lang, install_url: &str) -> String {
    tr!(
        lang,
        "Another repository? Give me access to it <a href=\"{url}\">on GitHub</a>, then send \
         /connect.",
        "¿Otro repositorio? Dame acceso a él <a href=\"{url}\">en GitHub</a> y envía /connect.",
        "Нужен другой репозиторий? Дайте мне доступ к нему <a href=\"{url}\">на GitHub</a> и \
         отправьте /connect.",
        url = esc(install_url)
    )
}

pub fn choose_repo(lang: Lang, more: bool, install_url: &str) -> String {
    let question = tr!(
        lang,
        "Which repository should I connect?",
        "¿Qué repositorio conecto?",
        "Какой репозиторий подключить?"
    );
    let hint = if more {
        tr!(
            lang,
            "Not all repositories fit here, those with GitHub Pages go first. If yours is missing, \
             give the GitHub App access only to the repositories you need and send /connect again.",
            "Aquí no caben todos los repositorios, primero van los que tienen GitHub Pages. Si falta \
             el tuyo, da acceso a la GitHub App solo a los repositorios que necesites y envía \
             /connect otra vez.",
            "Здесь помещаются не все репозитории, первыми идут те, где есть GitHub Pages. Если вашего \
             нет, дайте GitHub App доступ только к нужным репозиториям и отправьте /connect ещё раз."
        )
    } else {
        another_repo(lang, install_url)
    };
    format!("{question}\n\n{hint}")
}

pub fn connected(
    lang: Lang,
    repo: &str,
    site_url: &str,
    restored: bool,
    install_url: &str,
) -> String {
    let done = tr!(
        lang,
        "✅ <b>{repo}</b> is connected.\nSite: {url}",
        "✅ <b>{repo}</b> está conectado.\nSitio: {url}",
        "✅ <b>{repo}</b> подключён.\nСайт: {url}",
        repo = esc(repo),
        url = esc(site_url)
    );
    let details = if restored {
        tr!(
            lang,
            "Its pages and members are back.",
            "Han vuelto sus páginas y sus miembros.",
            "Страницы и участники вернулись."
        )
    } else {
        tr!(
            lang,
            "You are the owner of this space. Send me an .html file to publish the first page, or \
             /invite to add people. /guide shows how to make a page with an AI.",
            "Este espacio es tuyo. Envíame un archivo .html para publicar la primera página, o \
             /invite para añadir a otras personas. /guide explica cómo hacer una página con una IA.",
            "Вы владелец этого пространства. Пришлите файл .html, чтобы опубликовать первую страницу, \
             или /invite, чтобы добавить людей. /guide подскажет, как сделать страницу с помощью ИИ."
        )
    };
    format!("{done}\n\n{details}\n\n{}", another_repo(lang, install_url))
}

pub fn connect_no_pages(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is not connected: GitHub Pages is not set up. Open its Settings → Pages, \
         set Source to “GitHub Actions”, then send /connect again.",
        "❌ <b>{repo}</b> no está conectado: GitHub Pages no está configurado. Abre su Settings → \
         Pages, elige “GitHub Actions” en Source y envía /connect otra vez.",
        "❌ <b>{repo}</b> не подключён: GitHub Pages не настроен. Откройте Settings → Pages, выберите \
         в Source «GitHub Actions» и отправьте /connect ещё раз.",
        repo = esc(repo)
    )
}

pub fn connect_no_workflow(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is not connected: there is no .github/workflows/pages.yml in its main \
         branch, so nothing would put pages online. Create a repository from the <a \
         href=\"{url}\">template</a>, then send /connect again.",
        "❌ <b>{repo}</b> no está conectado: en su rama main no está .github/workflows/pages.yml, así \
         que nada pondría las páginas en línea. Crea un repositorio a partir de la <a \
         href=\"{url}\">plantilla</a> y envía /connect otra vez.",
        "❌ <b>{repo}</b> не подключён: в ветке main нет .github/workflows/pages.yml, поэтому \
         выкладывать страницы было бы нечем. Создайте репозиторий из <a href=\"{url}\">шаблона</a> и \
         отправьте /connect ещё раз.",
        repo = esc(repo),
        url = TEMPLATE_URL
    )
}

pub fn connect_failed(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is not connected: GitHub returned an error. Send /connect to try again.",
        "❌ <b>{repo}</b> no está conectado: GitHub ha devuelto un error. Envía /connect para \
         intentarlo de nuevo.",
        "❌ <b>{repo}</b> не подключён: GitHub вернул ошибку. Отправьте /connect, чтобы попробовать \
         ещё раз.",
        repo = esc(repo)
    )
}

pub fn connect_taken(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is already connected by another user. Ask them for an invite, or ask them \
         to disconnect it in /spaces.\n\n\
         If you cannot reach them: uninstall the bot's GitHub App in the settings of the \
         repository's owner on GitHub, then send /connect and install it again. That starts a new, \
         empty space.",
        "❌ <b>{repo}</b> ya lo ha conectado otra persona. Pídele una invitación o que lo desconecte \
         en /spaces.\n\n\
         Si no puedes contactar con ella: desinstala la GitHub App del bot en los ajustes del \
         propietario del repositorio en GitHub, envía /connect e instálala de nuevo. Así empieza un \
         espacio nuevo y vacío.",
        "❌ <b>{repo}</b> уже подключён другим человеком. Попросите у него приглашение или попросите \
         отключить репозиторий в /spaces.\n\n\
         Если связаться с ним не получается: удалите GitHub App бота в настройках владельца \
         репозитория на GitHub, отправьте /connect и установите её снова. Так появится новое, пустое \
         пространство.",
        repo = esc(repo)
    )
}

pub fn connect_limited(lang: Lang, limit: u32) -> String {
    tr!(
        lang,
        "❌ The limit is {attempts} to connect per hour. Please try again later.",
        "❌ El límite es de {attempts} de conexión por hora. Inténtalo más tarde.",
        "❌ Лимит подключений — {attempts} в час. Попробуйте позже.",
        attempts = count(lang, limit, Noun::Attempt)
    )
}

pub fn too_many_spaces(lang: Lang, repo: &str, limit: u32) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is not connected: you have reached the limit of {spaces}. Disconnect one in \
         /spaces, then send /connect again.",
        "❌ <b>{repo}</b> no está conectado: has llegado al límite, {spaces}. Desconecta uno en \
         /spaces y envía /connect otra vez.",
        "❌ <b>{repo}</b> не подключён: ваш лимит исчерпан, {spaces}. Отключите какое-нибудь в \
         /spaces и отправьте /connect ещё раз.",
        repo = esc(repo),
        spaces = count(lang, limit, Noun::Space)
    )
}

pub fn connect_blocked(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "⛔ <b>{repo}</b> cannot be connected: the repository or your account is blocked in this bot. \
         Questions: {contact}",
        "⛔ <b>{repo}</b> no se puede conectar: el repositorio o tu cuenta están bloqueados en este \
         bot. Preguntas: {contact}",
        "⛔ <b>{repo}</b> нельзя подключить: репозиторий или ваш аккаунт заблокирован в этом боте. \
         Вопросы: {contact}",
        repo = esc(repo),
        contact = CONTACT
    )
}

/// To the previous owner when another administrator connects the repository.
pub fn space_taken_over(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "ℹ️ Another administrator of <b>{repo}</b> has connected it to their Telegram account. Your \
         disconnected space for it is closed.",
        "ℹ️ Otro administrador de <b>{repo}</b> lo ha conectado a su cuenta de Telegram. Tu espacio \
         desconectado de ese repositorio queda cerrado.",
        "ℹ️ Другой администратор <b>{repo}</b> подключил его к своему аккаунту Telegram. Ваше \
         отключённое пространство для этого репозитория закрыто.",
        repo = esc(repo)
    )
}

/// To the person whose action has failed.
pub fn space_lost(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "❌ <b>{repo}</b> is disconnected from the bot now, so nothing was changed. Its owner can \
         connect it again with /connect.",
        "❌ <b>{repo}</b> ahora está desconectado del bot, así que no se ha cambiado nada. Su \
         propietario puede volver a conectarlo con /connect.",
        "❌ <b>{repo}</b> теперь отключён от бота, поэтому ничего не изменилось. Владелец может \
         подключить его снова командой /connect.",
        repo = esc(repo)
    )
}

pub fn space_lost_owner(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "⚠️ I have lost access to <b>{repo}</b>: the GitHub App was removed from it, or the \
         repository was deleted. The space is disconnected. Its pages and members are remembered: \
         /connect brings them back.",
        "⚠️ He perdido el acceso a <b>{repo}</b>: le han quitado la GitHub App o han borrado el \
         repositorio. El espacio está desconectado. Recuerdo sus páginas y sus miembros: /connect \
         los recupera.",
        "⚠️ У меня пропал доступ к <b>{repo}</b>: из репозитория убрали GitHub App или он удалён. \
         Пространство отключено. Страницы и участников я помню: /connect их вернёт.",
        repo = esc(repo)
    )
}

/// To the owner who does not administer the repository on GitHub anymore.
pub fn space_lost_admin(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "⚠️ <b>{repo}</b> is disconnected: the GitHub account that you connected it with is not its \
         administrator anymore. Its pages and members are remembered: when you are an administrator \
         again, /connect brings them back.",
        "⚠️ <b>{repo}</b> está desconectado: la cuenta de GitHub con la que lo conectaste ya no es su \
         administradora. Recuerdo sus páginas y sus miembros: cuando vuelvas a ser administrador, \
         /connect los recupera.",
        "⚠️ <b>{repo}</b> отключён: аккаунт GitHub, с которым вы его подключили, больше не \
         администратор. Страницы и участников я помню: когда вы снова станете администратором, \
         /connect их вернёт.",
        repo = esc(repo)
    )
}

pub fn spaces(lang: Lang, spaces: &[Membership], can_connect: bool) -> String {
    if spaces.is_empty() {
        return if can_connect {
            tr!(
                lang,
                "You have no spaces yet. Send /connect to connect your GitHub repository.\n\n\
                 /guide — what you need for that",
                "Todavía no tienes espacios. Envía /connect para conectar tu repositorio de \
                 GitHub.\n\n\
                 /guide — qué necesitas para eso",
                "У вас пока нет пространств. Отправьте /connect, чтобы подключить свой репозиторий на \
                 GitHub.\n\n\
                 /guide — что для этого нужно"
            )
        } else {
            tr!(
                lang,
                "You have no spaces yet. To get into one, open an invite link from its owner.",
                "Todavía no tienes espacios. Para entrar en uno, abre un enlace de invitación de su \
                 propietario.",
                "У вас пока нет пространств. Чтобы попасть в пространство, откройте \
                 ссылку-приглашение от его владельца."
            )
        };
    }
    let mut text = tr!(
        lang,
        "Your spaces:\n",
        "Tus espacios:\n",
        "Ваши пространства:\n"
    );
    for s in spaces {
        text.push_str(&if s.is_owner() {
            tr!(
                lang,
                "\n• <b>{space}</b> — owner",
                "\n• <b>{space}</b> — propietario",
                "\n• <b>{space}</b> — владелец",
                space = esc(&s.name())
            )
        } else {
            tr!(
                lang,
                "\n• <b>{space}</b> — member",
                "\n• <b>{space}</b> — miembro",
                "\n• <b>{space}</b> — участник",
                space = esc(&s.name())
            )
        });
        if s.disconnected {
            text.push_str(&tr!(
                lang,
                "\ndisconnected",
                "\ndesconectado",
                "\nотключено"
            ));
            continue;
        }
        text.push_str(&format!("\n{}", esc(&s.pages_base_url)));
        if s.blocked {
            text.push_str(&tr!(
                lang,
                "\n⛔ blocked",
                "\n⛔ bloqueado",
                "\n⛔ заблокировано"
            ));
        }
    }
    if can_connect {
        text.push_str(&tr!(
            lang,
            "\n\n/connect — connect a repository",
            "\n\n/connect — conectar un repositorio",
            "\n\n/connect — подключить репозиторий"
        ));
    }
    text
}

/// Button text: plain text, not HTML.
pub fn leave_button(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "Leave {repo}",
        "Salir de {repo}",
        "Выйти из {repo}",
        repo = repo
    )
}

pub fn leave_confirm_button(lang: Lang) -> String {
    tr!(lang, "Yes, leave", "Sí, salir", "Да, выйти")
}

pub fn left(lang: Lang) -> String {
    tr!(
        lang,
        "You have left the space.",
        "Has salido del espacio.",
        "Вы вышли из пространства."
    )
}

pub fn leave_confirm(lang: Lang, repo: &str, pages: i64) -> String {
    let mut text = tr!(
        lang,
        "Leave <b>{repo}</b>? You will not be able to publish there until the owner invites you \
         again. Your drafts for this space will be deleted.",
        "¿Salir de <b>{repo}</b>? No podrás publicar allí hasta que el propietario te invite de \
         nuevo. Se borrarán tus borradores para este espacio.",
        "Выйти из <b>{repo}</b>? Публиковать там вы сможете, только когда владелец пригласит вас \
         снова. Ваши черновики для этого пространства будут удалены.",
        repo = esc(repo)
    );
    if pages > 0 {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ You have {pages} there. They stay online, and only the owner will be able to \
             change them. To take them down, delete them first: /list.",
            "\n\n⚠️ Allí tienes {pages}. Se quedan en línea y solo el propietario podrá cambiarlas. \
             Si quieres retirarlas, bórralas antes: /list.",
            "\n\n⚠️ Там у вас {pages}. Они останутся на сайте, и менять их сможет только владелец. \
             Если хотите их убрать, сначала удалите: /list.",
            pages = count(lang, pages, Noun::Page)
        ));
    }
    text
}

/// To the owner.
pub fn member_left(lang: Lang, name: &str, space: &str) -> String {
    tr!(
        lang,
        "ℹ️ {name} has left <b>{space}</b>. Their pages stay online.",
        "ℹ️ {name} ha salido de <b>{space}</b>. Sus páginas siguen en línea.",
        "ℹ️ {name} больше не в пространстве <b>{space}</b>. Страницы остаются на сайте.",
        name = esc(name),
        space = esc(space)
    )
}

/// Button text: plain text, not HTML.
pub fn disconnect_button(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "Disconnect {repo}",
        "Desconectar {repo}",
        "Отключить {repo}",
        repo = repo
    )
}

pub fn disconnect_confirm(lang: Lang, repo: &str) -> String {
    tr!(
        lang,
        "Disconnect <b>{repo}</b>? Nobody will be able to publish or delete pages through the bot. \
         The site stays online, and I will remember pages and members in case you connect it \
         again.\n\n\
         To take away my access completely, also remove the GitHub App in the repository's settings.",
        "¿Desconectar <b>{repo}</b>? Nadie podrá publicar ni borrar páginas a través del bot. El \
         sitio sigue en línea, y recordaré las páginas y los miembros por si lo conectas de \
         nuevo.\n\n\
         Para quitarme el acceso por completo, elimina también la GitHub App en los ajustes del \
         repositorio.",
        "Отключить <b>{repo}</b>? Публиковать и удалять страницы через бота никто не сможет. Сайт \
         останется, а страницы и участников я запомню на случай, если вы подключите его снова.\n\n\
         Чтобы полностью закрыть мне доступ, уберите ещё и GitHub App в настройках репозитория.",
        repo = esc(repo)
    )
}

// --- Blocks --------------------------------------------------------------

pub fn blocked_person(lang: Lang) -> String {
    tr!(
        lang,
        "⛔ Your access to this bot is closed.\n\nQuestions: {contact}\n/forget_me — delete your data",
        "⛔ Tu acceso a este bot está cerrado.\n\nPreguntas: {contact}\n/forget_me — borrar tus datos",
        "⛔ Ваш доступ к этому боту закрыт.\n\nВопросы: {contact}\n/forget_me — удалить свои данные",
        contact = CONTACT
    )
}

pub fn blocked_button(lang: Lang) -> String {
    tr!(
        lang,
        "Your access to this bot is closed.",
        "Tu acceso a este bot está cerrado.",
        "Ваш доступ к этому боту закрыт."
    )
}

pub fn space_blocked_button(lang: Lang) -> String {
    tr!(
        lang,
        "This space is blocked: nothing can be published there.",
        "Este espacio está bloqueado: no se puede publicar nada en él.",
        "Это пространство заблокировано: публиковать в нём нельзя."
    )
}

pub fn space_blocked(lang: Lang, space: &str) -> String {
    tr!(
        lang,
        "⛔ <b>{space}</b> is blocked: publishing and invites are stopped. You can still delete \
         pages, see /list.\n\nQuestions: {contact}",
        "⛔ <b>{space}</b> está bloqueado: las publicaciones y las invitaciones están paradas. Aún \
         puedes borrar páginas, mira /list.\n\nPreguntas: {contact}",
        "⛔ <b>{space}</b> — пространство заблокировано: публикации и приглашения остановлены. \
         Удалять страницы по-прежнему можно, смотрите /list.\n\nВопросы: {contact}",
        space = esc(space),
        contact = CONTACT
    )
}

// To the bot's administrator only.

pub const BLOCK_CONFIRM_BUTTON: &str = "Yes, block";
pub const BLOCK_CANCELLED: &str = "Nobody was blocked.";
pub const BLOCK_YOURSELF: &str = "This is you. I will not block you.";
pub const BLOCK_USAGE: &str = "Send /block or /unblock with one of these:\n\
     • a Telegram ID — a person\n\
     • @username — a person known to the bot\n\
     • owner/repository — a space\n\
     • a link to a page, a site or a repository — a space\n\
     • repo:ID, github:ID — a repository or an account by its ID on GitHub\n\n\
     /blocked — who and what is blocked";

pub fn block_not_found(arg: &str) -> String {
    format!(
        "❌ I don't know {}. A person can also be given by the Telegram ID.",
        esc(arg)
    )
}

/// Plain text, not HTML.
pub fn person_with_id(first_name: &str, username: Option<&str>, tg_id: i64) -> String {
    if first_name.is_empty() && username.is_none() {
        return format!("Telegram ID {tg_id}");
    }
    let name = display_name(first_name, username, tg_id);
    format!("{name}, Telegram ID {tg_id}")
}

/// Plain text, not HTML.
pub fn unknown_repo(repo_id: i64) -> String {
    format!("repository {repo_id}")
}

pub fn several_people(people: &[Person]) -> String {
    let mut text = String::from("Several people have used this name. Send the ID:");
    for p in people.iter().take(20) {
        let name = person_with_id(&p.first_name, p.username.as_deref(), p.tg_id);
        text.push_str(&format!("\n• {}", esc(&name)));
    }
    text
}

pub fn block_person_confirm(name: &str, spaces: &[String]) -> String {
    let spaces = if spaces.is_empty() {
        "They own no spaces.".to_string()
    } else {
        format!(
            "Their spaces will be blocked too, for all members, and their GitHub accounts will not \
             be able to connect repositories:{}",
            bullets(Lang::En, spaces)
        )
    };
    format!(
        "Block <b>{}</b>?\n\nOnly deleting their own data will work for them. {spaces}\n\nPublished \
         pages stay online.",
        esc(name)
    )
}

/// Plain text, not HTML.
pub fn github_account(id: i64) -> String {
    format!("GitHub account {id}")
}

/// Where the administrator finds the ids without the bot.
fn how_to_find_ids(owner: &str, name: &str) -> String {
    format!(
        "Open https://api.github.com/repos/{owner}/{name} in a browser: there are “id” of the \
         repository and “id” of its “owner”. Then send both:\n/block repo:ID\n/block github:ID"
    )
}

pub fn github_silent(arg: &str, owner: &str, name: &str) -> String {
    format!(
        "❌ I have no space for {}, and GitHub did not answer. Try again later, or do it by hand.\n\n{}",
        esc(arg),
        how_to_find_ids(owner, name)
    )
}

pub fn repo_not_found(arg: &str, owner: &str, name: &str) -> String {
    format!(
        "❌ I have no space for {}, and GitHub does not show such a repository: it is renamed, \
         deleted or private.\n\n{}",
        esc(arg),
        how_to_find_ids(owner, name)
    )
}

/// The repository is on GitHub, but has no space in the bot.
pub fn block_unknown_repo_confirm(
    name: &str,
    owner: &str,
    owner_id: i64,
    organization: bool,
) -> String {
    let warning = if organization {
        "\n\n⚠️ The owner is an organization, and people sign in with their own accounts. Its other \
         repositories can still be connected. To block a person, send /block github:ID."
    } else {
        ""
    };
    format!(
        "Block the repository <b>{}</b>? It has no space in the bot now.\n\nNobody will be able to \
         connect it. Its owner on GitHub is blocked too: {}, {}.{warning}\n\nPublished pages stay \
         online.",
        esc(name),
        esc(owner),
        github_account(owner_id)
    )
}

pub fn block_repo_id_confirm(name: &str) -> String {
    format!(
        "Block the {}? It has no space in the bot now.\n\nNobody will be able to connect it. Its \
         owner is not blocked: for that, send /block github:ID.",
        esc(name)
    )
}

pub fn block_github_confirm(name: &str) -> String {
    format!(
        "Block the {}?\n\nNobody will be able to connect repositories with it. The spaces that it \
         has already connected keep working.",
        esc(name)
    )
}

pub fn block_space_confirm(name: &str, owner: &str) -> String {
    format!(
        "Block the space <b>{}</b>?\n\nOwner: {}\n\nPublishing and invites will stop for everyone, deleting \
         pages keeps working. The owner's GitHub account will not be able to connect \
         repositories, their other spaces keep working. Published pages stay online.",
        esc(name),
        esc(owner)
    )
}

pub fn blocked(name: &str) -> String {
    format!(
        "✅ Blocked: <b>{}</b>\n\n/blocked — the whole list",
        esc(name)
    )
}

pub fn unblocked(name: &str) -> String {
    format!("✅ Not blocked anymore: <b>{}</b>", esc(name))
}

pub fn not_blocked(name: &str) -> String {
    format!("<b>{}</b> is not blocked.", esc(name))
}

pub fn still_blocked(name: &str) -> String {
    format!(
        "<b>{}</b> is still blocked, together with something else: its owner, or a repository of \
         this account. See /blocked",
        esc(name)
    )
}

pub fn blocked_list(empty: bool) -> &'static str {
    if empty {
        "Nobody and nothing is blocked."
    } else {
        "Blocked, newest first. Press to unblock:"
    }
}

/// Button text: plain text, not HTML.
pub fn unblock_button(name: &str) -> String {
    format!("Unblock {name}")
}

// --- Personal data -------------------------------------------------------

/// A short version of PRIVACY.md. Keep them in step.
pub fn privacy(lang: Lang) -> String {
    tr!(
        lang,
        "<b>What I store</b>\n\
         • your Telegram ID, name, username and language\n\
         • your spaces and their members, pages (title, address, author) and a log of publications. When a repository is connected and on /index I also read which pages it has\n\
         • the ID of the GitHub account that you connected\n\
         • a file that you sent, until you publish it or for about an hour\n\n\
         I do not store other messages, GitHub passwords or tokens. Published pages are in the \
         space's GitHub repository, without your Telegram ID and name.\n\n\
         /forget_me — delete your data\n\
         <a href=\"{url}\">Full text</a>\n\
         Questions about data and blocks: {contact}",
        "<b>Qué guardo</b>\n\
         • tu ID de Telegram, tu nombre, tu nombre de usuario y tu idioma\n\
         • tus espacios y sus miembros, las páginas (título, dirección, autor) y un registro de publicaciones. Cuando se conecta un repositorio y con /index también leo qué páginas tiene\n\
         • el ID de la cuenta de GitHub que has conectado\n\
         • el archivo que has enviado, hasta que lo publiques o durante una hora, más o menos\n\n\
         No guardo los demás mensajes, ni contraseñas ni tokens de GitHub. Las páginas publicadas \
         están en el repositorio de GitHub del espacio, sin tu ID de Telegram ni tu nombre.\n\n\
         /forget_me — borrar tus datos\n\
         <a href=\"{url}\">Texto completo</a> (en inglés)\n\
         Preguntas sobre datos y bloqueos: {contact}",
        "<b>Что я храню</b>\n\
         • ваш Telegram ID, имя, имя пользователя и язык\n\
         • ваши пространства и их участников, страницы (название, адрес, автор) и журнал публикаций. Когда репозиторий подключают и по /index я ещё читаю, какие в нём страницы\n\
         • ID аккаунта GitHub, который вы подключили\n\
         • присланный файл, пока вы его не опубликуете, или около часа\n\n\
         Другие сообщения, пароли и токены GitHub я не храню. Опубликованные страницы лежат в \
         репозитории пространства на GitHub, без вашего Telegram ID и имени.\n\n\
         /forget_me — удалить свои данные\n\
         <a href=\"{url}\">Полный текст</a> (на английском)\n\
         Вопросы о данных и блокировках: {contact}",
        url = PRIVACY_URL,
        contact = CONTACT
    )
}

pub fn forget_confirm_button(lang: Lang) -> String {
    tr!(
        lang,
        "Yes, delete my data",
        "Sí, borrar mis datos",
        "Да, удалить мои данные"
    )
}

pub fn forget_cancelled(lang: Lang) -> String {
    tr!(
        lang,
        "Nothing was deleted.",
        "No se ha borrado nada.",
        "Ничего не удалено."
    )
}

pub fn nothing_to_forget(lang: Lang) -> String {
    tr!(
        lang,
        "I have no data about you. See /privacy.",
        "No tengo datos tuyos. Mira /privacy.",
        "У меня нет данных о вас. Смотрите /privacy."
    )
}

/// An alert, at most 200 characters.
pub fn forget_busy(lang: Lang) -> String {
    tr!(
        lang,
        "A page of yours or in your space is being published or deleted right now. Try again in about \
         10 minutes. Nothing was deleted.",
        "Ahora mismo se está publicando o borrando una página tuya o de tu espacio. Inténtalo dentro \
         de unos 10 minutos. No se ha borrado nada.",
        "Прямо сейчас публикуется или удаляется ваша страница или страница в вашем пространстве. \
         Попробуйте минут через 10. Ничего не удалено."
    )
}

pub fn forget_confirm(lang: Lang, data: &PersonalData, installations_url: &str) -> String {
    let mut text = tr!(
        lang,
        "<b>Delete your data from the bot?</b> This cannot be undone.\n\n\
         I will delete your name, username, language and Telegram ID, your place in all spaces, \
         drafts and the log of your publications.",
        "<b>¿Borrar tus datos del bot?</b> Esto no se puede deshacer.\n\n\
         Borraré tu nombre, tu nombre de usuario, tu idioma y tu ID de Telegram, tu lugar en todos \
         los espacios, los borradores y el registro de tus publicaciones.",
        "<b>Удалить ваши данные из бота?</b> Отменить это нельзя.\n\n\
         Я удалю ваше имя, имя пользователя, язык и Telegram ID, ваше место во всех пространствах, \
         черновики и журнал ваших публикаций."
    );
    if !data.spaces.is_empty() {
        text.push_str(&tr!(
            lang,
            "\n\nYour spaces will be deleted from the bot for everyone, with their members, invites \
             and lists of pages:{spaces}",
            "\n\nTus espacios se borrarán del bot para todos, con sus miembros, invitaciones y listas \
             de páginas:{spaces}",
            "\n\nВаши пространства будут удалены из бота для всех, вместе с участниками, \
             приглашениями и списками страниц:{spaces}",
            spaces = bullets(lang, &data.spaces)
        ));
    }
    if data.pages_elsewhere > 0 {
        text.push_str(&tr!(
            lang,
            "\n\n⚠️ You have {pages} in other people's spaces. They stay online and will belong to \
             the space's owner. To take them down, delete them first: /list.",
            "\n\n⚠️ Tienes {pages} en espacios de otras personas. Se quedan en línea y pasarán a ser \
             del propietario del espacio. Si quieres retirarlas, bórralas antes: /list.",
            "\n\n⚠️ В чужих пространствах у вас {pages}. Они останутся на сайте и перейдут владельцу \
             пространства. Если хотите их убрать, сначала удалите: /list.",
            pages = count(lang, data.pages_elsewhere, Noun::Page)
        ));
    }
    text.push_str(&tr!(
        lang,
        "\n\n<b>What stays:</b>\n\
         • repositories, sites, pull requests and git history on GitHub. Your Telegram ID and name \
         are not there\n",
        "\n\n<b>Qué se queda:</b>\n\
         • los repositorios, los sitios, los pull requests y el historial de git en GitHub. Allí no \
         están tu ID de Telegram ni tu nombre\n",
        "\n\n<b>Что останется:</b>\n\
         • репозитории, сайты, pull requests и история git на GitHub. Вашего Telegram ID и имени там \
         нет\n"
    ));
    if !data.spaces.is_empty() {
        text.push_str(&tr!(
            lang,
            "• my access to your repositories: take it away <a href=\"{url}\">on GitHub</a>\n",
            "• mi acceso a tus repositorios: quítalo <a href=\"{url}\">en GitHub</a>\n",
            "• мой доступ к вашим репозиториям: закройте его <a href=\"{url}\">на GitHub</a>\n",
            url = esc(installations_url)
        ));
    }
    text.push_str(&tr!(
        lang,
        "• messages in Telegram, also those that others have received\n\
         • your Telegram ID in the server's logs, for 30 days\n\
         • the database's history, for 6 hours\n\
         • if you are blocked: the IDs of what is blocked\n\
         • when you sent /connect, for an hour",
        "• los mensajes de Telegram, también los que han recibido otras personas\n\
         • tu ID de Telegram en los registros del servidor, durante 30 días\n\
         • el historial de la base de datos, durante 6 horas\n\
         • si hay un bloqueo: los ID de lo que está bloqueado\n\
         • cuándo enviaste /connect, durante una hora",
        "• сообщения в Telegram, в том числе полученные другими людьми\n\
         • ваш Telegram ID в логах сервера, 30 дней\n\
         • история базы данных, 6 часов\n\
         • если есть блокировка: ID того, что заблокировано\n\
         • когда вы отправляли /connect, один час"
    ));
    text
}

pub fn forgotten(lang: Lang, installations_url: &str) -> String {
    tr!(
        lang,
        "✅ Your data is deleted.\n\nIf you have connected repositories, take my access to them away \
         <a href=\"{url}\">on GitHub</a>.",
        "✅ Tus datos están borrados.\n\nSi has conectado repositorios, quítame el acceso a ellos <a \
         href=\"{url}\">en GitHub</a>.",
        "✅ Ваши данные удалены.\n\nЕсли вы подключали репозитории, закройте мне доступ к ним <a \
         href=\"{url}\">на GitHub</a>.",
        url = esc(installations_url)
    )
}

/// To the members of a space whose owner has deleted their data. Does not say so.
pub fn space_closed(lang: Lang, space: &str) -> String {
    tr!(
        lang,
        "ℹ️ The space <b>{space}</b> is closed. You cannot publish or delete pages there through the \
         bot anymore. The published pages stay online.",
        "ℹ️ El espacio <b>{space}</b> está cerrado. Ya no puedes publicar ni borrar páginas en él a \
         través del bot. Las páginas publicadas siguen en línea.",
        "ℹ️ Пространство <b>{space}</b> закрыто. Публиковать и удалять в нём страницы через бота \
         больше нельзя. Опубликованные страницы остаются на сайте.",
        space = esc(space)
    )
}

/// To the owner of a space with pages of somebody who has deleted their data.
pub fn pages_are_yours(lang: Lang, space: &str, pages: i64) -> String {
    tr!(
        lang,
        "ℹ️ An author in <b>{space}</b> has deleted their data from the bot. What they published is \
         yours now: {pages}. See /list.",
        "ℹ️ Alguien que publicaba en <b>{space}</b> ha borrado sus datos del bot. Lo que publicó \
         ahora es tuyo: {pages}. Mira /list.",
        "ℹ️ Один из авторов в <b>{space}</b> удалил свои данные из бота. Страницы этого автора \
         теперь ваши: {pages}. Смотрите /list.",
        space = esc(space),
        pages = count(lang, pages, Noun::Page)
    )
}

// --- Web pages of /connect: (title, HTML body) ---------------------------

/// The GitHub account that has signed in is blocked.
pub fn web_github_blocked(lang: Lang) -> (String, String) {
    (
        tr!(
            lang,
            "This GitHub account is blocked",
            "Esta cuenta de GitHub está bloqueada",
            "Этот аккаунт GitHub заблокирован"
        ),
        tr!(
            lang,
            "<p>Repositories cannot be connected with this GitHub account. Nothing was \
             connected.</p><p>Questions: {contact}</p>",
            "<p>Con esta cuenta de GitHub no se pueden conectar repositorios. No se ha conectado \
             nada.</p><p>Preguntas: {contact}</p>",
            "<p>С этим аккаунтом GitHub нельзя подключать репозитории. Ничего не \
             подключено.</p><p>Вопросы: {contact}</p>",
            contact = CONTACT
        ),
    )
}

pub fn web_expired(lang: Lang) -> (String, String) {
    (
        tr!(
            lang,
            "This link does not work",
            "Este enlace no funciona",
            "Эта ссылка не работает"
        ),
        tr!(
            lang,
            "<p>It has expired, was already used, or was opened in another browser.</p><p>Go back to \
             Telegram and send /connect to the bot. Nothing was connected.</p>",
            "<p>Ha caducado, ya se ha usado o se ha abierto en otro navegador.</p><p>Vuelve a \
             Telegram y envía /connect al bot. No se ha conectado nada.</p>",
            "<p>Она устарела, уже использована или открыта в другом браузере.</p><p>Вернитесь в \
             Telegram и отправьте боту /connect. Ничего не подключено.</p>"
        ),
    )
}

pub fn web_cancelled(lang: Lang) -> (String, String) {
    (
        tr!(lang, "Cancelled", "Cancelado", "Отменено"),
        tr!(
            lang,
            "<p>You did not sign in to GitHub, so nothing was connected. To try again, send /connect \
             to the bot.</p>",
            "<p>No has iniciado sesión en GitHub, así que no se ha conectado nada. Para intentarlo de \
             nuevo, envía /connect al bot.</p>",
            "<p>Вы не вошли в GitHub, поэтому ничего не подключено. Чтобы попробовать ещё раз, \
             отправьте боту /connect.</p>"
        ),
    )
}

pub fn web_failed(lang: Lang) -> (String, String) {
    (
        tr!(
            lang,
            "Something went wrong",
            "Algo ha salido mal",
            "Что-то пошло не так"
        ),
        tr!(
            lang,
            "<p>The repository was not connected. Go back to Telegram and send /connect to the bot \
             again.</p>",
            "<p>El repositorio no se ha conectado. Vuelve a Telegram y envía /connect al bot otra \
             vez.</p>",
            "<p>Репозиторий не подключён. Вернитесь в Telegram и отправьте боту /connect ещё раз.</p>"
        ),
    )
}

/// How the pages name a Telegram account. A username is unique, a display name can be
/// anything, so it is shown together with the id. Plain text, not HTML.
pub fn account(username: Option<&str>, first_name: &str, tg_id: i64) -> String {
    match username {
        Some(u) => format!("@{u}"),
        None => format!("{first_name} (Telegram ID {tg_id})"),
    }
}

/// The code to send to the bot after the sign-in.
pub fn web_code(lang: Lang, account: &str, code: &str, bot_username: &str) -> (String, String) {
    (
        tr!(
            lang,
            "One more step: the code",
            "Un paso más: el código",
            "Ещё один шаг: код"
        ),
        tr!(
            lang,
            "<p>Send this code to the bot from the Telegram account <b>{account}</b>:</p>\
             <p class=\"account code\">{code}</p>\
             <p><a class=\"button\" href=\"https://t.me/{bot}?start={code}\">Send it in Telegram</a></p>\
             <p>Or type it into the chat with @{bot}. It works for 15 minutes.</p>\
             <p><b>Do not forward this code to anyone.</b> Whoever asks for it wants access to your \
             repository. If this is not your Telegram account, close the page.</p>",
            "<p>Envía este código al bot desde la cuenta de Telegram <b>{account}</b>:</p>\
             <p class=\"account code\">{code}</p>\
             <p><a class=\"button\" href=\"https://t.me/{bot}?start={code}\">Enviarlo en Telegram</a></p>\
             <p>O escríbelo en el chat con @{bot}. Funciona durante 15 minutos.</p>\
             <p><b>No reenvíes este código a nadie.</b> Quien te lo pida quiere acceso a tu \
             repositorio. Si esta no es tu cuenta de Telegram, cierra la página.</p>",
            "<p>Отправьте этот код боту с аккаунта Telegram <b>{account}</b>:</p>\
             <p class=\"account code\">{code}</p>\
             <p><a class=\"button\" href=\"https://t.me/{bot}?start={code}\">Отправить в Telegram</a></p>\
             <p>Или введите его в чате с @{bot}. Он действует 15 минут.</p>\
             <p><b>Никому не пересылайте этот код.</b> Тот, кто его просит, хочет получить доступ к \
             вашему репозиторию. Если это не ваш аккаунт Telegram, закройте страницу.</p>",
            account = esc(account),
            code = code,
            bot = esc(bot_username)
        ),
    )
}

pub fn web_confirm(lang: Lang, account: &str, link: &str) -> (String, String) {
    (
        tr!(
            lang,
            "Connect GitHub to Telegram",
            "Conectar GitHub con Telegram",
            "Подключение GitHub к Telegram"
        ),
        tr!(
            lang,
            "<p>Pages from this Telegram account will be published to your GitHub repository:</p>\
             <p class=\"account\">{account}</p>\
             <p>Continue only if this is you and you have just sent /connect to the bot. If someone \
             sent you this link, close the page.</p>\
             <form method=\"post\" action=\"/github/connect\">\
             <input type=\"hidden\" name=\"t\" value=\"{link}\">\
             <button class=\"button\">It's me, continue to GitHub</button></form>\
             <p class=\"note\">Next, GitHub asks you to sign in and to choose repositories for the \
             bot. Then you will see a code to send to the bot. \
             <a href=\"{privacy}\">What the bot stores</a></p>",
            "<p>Las páginas de esta cuenta de Telegram se publicarán en tu repositorio de GitHub:</p>\
             <p class=\"account\">{account}</p>\
             <p>Continúa solo si eres tú y acabas de enviar /connect al bot. Si este enlace te lo ha \
             enviado alguien, cierra la página.</p>\
             <form method=\"post\" action=\"/github/connect\">\
             <input type=\"hidden\" name=\"t\" value=\"{link}\">\
             <button class=\"button\">Soy yo, continuar a GitHub</button></form>\
             <p class=\"note\">Después GitHub te pedirá que inicies sesión y elijas repositorios para \
             el bot. Luego verás un código que tienes que enviar al bot. \
             <a href=\"{privacy}\">Qué guarda el bot</a> (en inglés)</p>",
            "<p>Страницы с этого аккаунта Telegram будут публиковаться в вашем репозитории на \
             GitHub:</p>\
             <p class=\"account\">{account}</p>\
             <p>Продолжайте, только если это вы и вы только что отправили боту /connect. Если ссылку \
             вам кто-то прислал, закройте страницу.</p>\
             <form method=\"post\" action=\"/github/connect\">\
             <input type=\"hidden\" name=\"t\" value=\"{link}\">\
             <button class=\"button\">Это я, продолжить на GitHub</button></form>\
             <p class=\"note\">Дальше GitHub попросит войти и выбрать репозитории для бота. Потом вы \
             увидите код, который нужно отправить боту. \
             <a href=\"{privacy}\">Что хранит бот</a> (на английском)</p>",
            account = esc(account),
            link = esc(link),
            privacy = PRIVACY_URL
        ),
    )
}

/// `skipped` has the repositories the App can access: name, whether the user
/// administers it.
pub fn web_nothing_to_connect(
    lang: Lang,
    skipped: &[(String, bool)],
    install_url: &str,
) -> (String, String) {
    let mut body = tr!(
        lang,
        "<p>The bot sees no new repository of yours. Give it access to one made from the \
         template.</p>",
        "<p>El bot no ve ningún repositorio tuyo nuevo. Dale acceso a uno creado a partir de la \
         plantilla.</p>",
        "<p>Бот не видит ваших новых репозиториев. Дайте ему доступ к репозиторию, созданному из \
         шаблона.</p>"
    );
    if !skipped.is_empty() {
        body.push_str("<ul>");
        for (name, admin) in skipped.iter().take(10) {
            body.push_str(&if *admin {
                tr!(
                    lang,
                    "<li>{repo} — already connected</li>",
                    "<li>{repo} — ya está conectado</li>",
                    "<li>{repo} — уже подключён</li>",
                    repo = esc(name)
                )
            } else {
                tr!(
                    lang,
                    "<li>{repo} — you are not its administrator</li>",
                    "<li>{repo} — no eres su administrador</li>",
                    "<li>{repo} — вы не его администратор</li>",
                    repo = esc(name)
                )
            });
        }
        body.push_str("</ul>");
    }
    body.push_str(&tr!(
        lang,
        "<p><a class=\"button\" href=\"{url}\">Choose repositories on GitHub</a></p>",
        "<p><a class=\"button\" href=\"{url}\">Elegir repositorios en GitHub</a></p>",
        "<p><a class=\"button\" href=\"{url}\">Выбрать репозитории на GitHub</a></p>",
        url = esc(install_url)
    ));
    let title = tr!(
        lang,
        "No repository to connect",
        "No hay repositorios que conectar",
        "Нечего подключать"
    );
    (title, body)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::config::DEFAULT_MAX_HTML_BYTES;

    fn space() -> Membership {
        crate::github::tests::space("o", "r")
    }

    fn draft<'a>(v: &'a str, target: Target, visibility: Option<RepoVisibility>) -> Preview<'a> {
        Preview {
            notice: None,
            replaces: None,
            title: v,
            description: Some(v),
            url: v,
            listed: visibility.is_none(),
            file_name: v,
            size_bytes: 1500,
            warnings: &[Warning::WindowClaude],
            target,
            repo_visibility: visibility,
        }
    }

    /// Texts for messages: every function at least once, with `v` for every value.
    fn messages(lang: Lang, v: &str) -> Vec<(&'static str, String)> {
        let data = |spaces: usize, pages_elsewhere| PersonalData {
            spaces: vec![v.to_string(); spaces],
            pages_elsewhere,
        };
        let mut blocked = space();
        blocked.blocked = true;
        let mut lost = space();
        (lost.disconnected, lost.role) = (true, "member".into());
        let report = Report {
            done: crate::db::Synced {
                added: 1,
                removed: 2,
                renamed: 5,
            },
            found: 11,
            skipped: 21,
            over_limit: 3,
            ask_to_remove: 101,
            unread: 1,
            incomplete: true,
            recent: 4,
        };
        let mut all = vec![
            ("access_denied", access_denied(lang)),
            ("owner_only", owner_only(lang)),
            ("something_wrong", something_wrong(lang)),
            ("unknown_command", unknown_command(lang)),
            ("help", help(lang, true, true)),
            ("greeting", greeting(lang, &[space()], true)),
            ("greeting", greeting(lang, &[space()], false)),
            ("welcome", welcome(lang)),
            ("all_disconnected", all_disconnected(lang, &[space()], true)),
            (
                "all_disconnected",
                all_disconnected(lang, &[space()], false),
            ),
            ("send_a_file", send_a_file(lang)),
            ("choose_space", choose_space(lang)),
            ("space_unavailable", space_unavailable(lang)),
            ("choose_language", choose_language(lang)),
            ("language_chosen", language_chosen(lang)),
            ("choose_site_language", choose_site_language(lang, v)),
            ("changing_site_language", changing_site_language(lang, v)),
            (
                "site_language_changed",
                site_language_changed(lang, v, Lang::Es, v),
            ),
            ("site_language_same", site_language_same(lang, v, Lang::Es)),
            (
                "upgrade_generator",
                upgrade_generator(lang, Some(v), v, (v, v), v),
            ),
            (
                "upgrade_generator",
                upgrade_generator(lang, None, v, (v, v), v),
            ),
            ("site_json_broken", site_json_broken(lang, v)),
            ("site_language_failed", site_language_failed(lang, v)),
            ("guide", guide(lang, DEFAULT_MAX_HTML_BYTES, true)),
            ("guide", guide(lang, 1, false)),
            ("invite_invalid", invite_invalid(lang)),
            ("space_full", space_full(lang)),
            ("invite_failed", invite_failed(lang)),
            ("invite_already_member", invite_already_member(lang, v)),
            ("invite_joined", invite_joined(lang, v, v)),
            ("member_joined", member_joined(lang, v, v)),
            ("invite_usage", invite_usage(lang, 50)),
            (
                "invite_created",
                invite_created(lang, v, 5, DateTime::UNIX_EPOCH, v),
            ),
            ("members_header", members_header(lang, v)),
            ("members_line", members_line(lang, v, true)),
            ("members_line", members_line(lang, v, false)),
            ("no_members", no_members(lang)),
            ("remove_member_confirm", remove_member_confirm(lang, v, v)),
            ("choose_space_for", choose_space_for(lang, v)),
            ("not_html_file", not_html_file(lang)),
            (
                "file_problem",
                file_problem(lang, &FileProblem::TooLarge { max_bytes: 1 << 20 }),
            ),
            ("file_problem", file_problem(lang, &FileProblem::NotUtf8)),
            ("file_problem", file_problem(lang, &FileProblem::NotHtml)),
            ("warning", warning(lang, &Warning::WindowClaude)),
            ("slug_problem", slug_problem(lang, &SlugProblem::Empty)),
            (
                "slug_problem",
                slug_problem(lang, &SlugProblem::Reserved(v.into())),
            ),
            ("ask_slug", ask_slug(lang, 60, v)),
            ("publish_cancelled", publish_cancelled(lang, v)),
            ("no_room_for_drafts", no_room_for_drafts(lang)),
            ("publish_failed", publish_failed(lang)),
            ("publishing", publishing(lang, v)),
            ("waiting_for_deploy", waiting_for_deploy(lang, v, v)),
            ("deployed", deployed(lang, v, v, Some(v))),
            ("deployed", deployed(lang, v, v, None)),
            ("deploy_timeout", deploy_timeout(lang, Some(6), v, v)),
            ("deploy_timeout", deploy_timeout(lang, None, v, v)),
            ("superseded", superseded(lang, v)),
            ("delete_usage", delete_usage(lang)),
            ("delete_failed", delete_failed(lang)),
            ("no_pages", no_pages(lang, v, true)),
            ("no_pages", no_pages(lang, v, false)),
            ("pages_header", pages_header(lang, v, true, 3)),
            ("pages_header", pages_header(lang, v, false, 3)),
            ("pages_line", pages_line(lang, 1, v, v, false, Some(v))),
            ("ask_for_replacement", ask_for_replacement(lang, v)),
            ("replace_cancelled", replace_cancelled(lang)),
            ("not_replaced", not_replaced(lang, &page_not_in_repo(lang))),
            ("syncing", syncing(lang)),
            ("sync_failed", sync_failed(lang)),
            ("sync_failed_after_connect", sync_failed_after_connect(lang)),
            ("sync_kept", sync_kept(lang)),
            ("sync_running", sync_running(lang, 120)),
            ("synced", synced(lang, v, &report)),
            ("synced", synced(lang, v, &Report::default())),
            ("index_hint", index_hint(lang, true)),
            ("index_hint", index_hint(lang, false)),
            ("was_not_in_repo", was_not_in_repo(lang, v, true)),
            ("page_not_found", page_not_found(lang, v)),
            ("delete_confirm", delete_confirm(lang, None, v, v)),
            ("delete_cancelled", delete_cancelled(lang, v)),
            ("deleting", deleting(lang, v)),
            ("waiting_for_removal", waiting_for_removal(lang, v, v)),
            ("deleted", deleted(lang, v)),
            ("removal_timeout", removal_timeout(lang, v, v, v)),
            ("connect_unavailable", connect_unavailable(lang)),
            ("code_expired", code_expired(lang)),
            ("code_foreign", code_foreign(lang)),
            ("code_wrong", code_wrong(lang, 0)),
            ("code_wrong", code_wrong(lang, 4)),
            ("connect_intro", connect_intro(lang)),
            ("choose_repo", choose_repo(lang, true, v)),
            ("choose_repo", choose_repo(lang, false, v)),
            ("connected", connected(lang, v, v, true, v)),
            ("connected", connected(lang, v, v, false, v)),
            ("connect_no_pages", connect_no_pages(lang, v)),
            ("connect_no_workflow", connect_no_workflow(lang, v)),
            ("connect_failed", connect_failed(lang, v)),
            ("connect_taken", connect_taken(lang, v)),
            ("connect_limited", connect_limited(lang, 5)),
            ("too_many_spaces", too_many_spaces(lang, v, 5)),
            ("connect_blocked", connect_blocked(lang, v)),
            ("space_taken_over", space_taken_over(lang, v)),
            ("space_lost", space_lost(lang, v)),
            ("space_lost_owner", space_lost_owner(lang, v)),
            ("space_lost_admin", space_lost_admin(lang, v)),
            ("spaces", spaces(lang, &[], true)),
            ("spaces", spaces(lang, &[], false)),
            ("spaces", spaces(lang, &[space(), blocked, lost], true)),
            ("leave_confirm", leave_confirm(lang, v, 2)),
            ("member_left", member_left(lang, v, v)),
            ("disconnect_confirm", disconnect_confirm(lang, v)),
            ("blocked_person", blocked_person(lang)),
            ("space_blocked", space_blocked(lang, v)),
            ("privacy", privacy(lang)),
            ("forget_cancelled", forget_cancelled(lang)),
            ("nothing_to_forget", nothing_to_forget(lang)),
            ("forget_confirm", forget_confirm(lang, &data(30, 2), v)),
            ("forget_confirm", forget_confirm(lang, &data(0, 0), v)),
            ("forgotten", forgotten(lang, v)),
            ("space_closed", space_closed(lang, v)),
            ("pages_are_yours", pages_are_yours(lang, v, 5)),
        ];
        for updated in [true, false] {
            for listed in [true, false] {
                let text = member_published(lang, v, updated, v, v, listed);
                all.push(("member_published", text));
            }
        }
        for target in TARGETS {
            for visibility in [
                None,
                Some(RepoVisibility::Public),
                Some(RepoVisibility::Unknown),
            ] {
                let mut p = draft(v, target, visibility);
                p.replaces = (target == Target::Replace).then_some(v);
                all.push(("preview", preview(lang, &p)));
                p.description = None;
                all.push(("preview", preview(lang, &p)));
            }
        }
        all
    }

    const TARGETS: [Target; 7] = [
        Target::New,
        Target::Update,
        Target::Overwrite,
        Target::OverwriteUnknown,
        Target::Blocked,
        Target::Unchecked,
        Target::Replace,
    ];

    /// Pop-ups. Telegram allows 200 characters.
    fn alerts(lang: Lang) -> Vec<(&'static str, String)> {
        vec![
            ("owner_only", owner_only(lang)),
            ("something_wrong", something_wrong(lang)),
            ("space_unavailable", space_unavailable(lang)),
            ("member_removed", member_removed(lang)),
            ("not_a_member_anymore", not_a_member_anymore(lang)),
            ("stale_draft", stale_draft(lang)),
            ("already_publishing", already_publishing(lang)),
            ("slug_taken", slug_taken(lang)),
            ("address_taken_now", address_taken_now(lang)),
            ("address_unchecked", address_unchecked(lang)),
            ("rate_limited", rate_limited(lang, 1000)),
            ("too_many_pages", too_many_pages(lang, 100_000)),
            ("already_deleting", already_deleting(lang)),
            ("page_gone", page_gone(lang)),
            ("cannot_delete", cannot_delete(lang)),
            ("cannot_replace", cannot_replace(lang)),
            ("page_not_in_repo", page_not_in_repo(lang)),
            ("sync_too_soon", sync_too_soon(lang, 60)),
            ("option_expired", option_expired(lang)),
            ("disconnected", disconnected(lang)),
            ("left", left(lang)),
            ("blocked_button", blocked_button(lang)),
            ("space_blocked_button", space_blocked_button(lang)),
            ("forget_busy", forget_busy(lang)),
        ]
    }

    fn buttons(lang: Lang) -> Vec<(&'static str, String)> {
        let mut all = vec![
            ("cancel_button", cancel_button(lang)),
            ("site_language_button", site_language_button(lang, "o/r")),
            ("remove_confirm_button", remove_confirm_button(lang)),
            ("remove_member_button", remove_member_button(lang, "N")),
            ("change_slug_button", change_slug_button(lang)),
            ("visibility_button", visibility_button(lang, true)),
            ("visibility_button", visibility_button(lang, false)),
            ("open_button", open_button(lang)),
            ("take_down_button", take_down_button(lang)),
            ("previous_button", previous_button(lang)),
            ("next_button", next_button(lang)),
            ("delete_confirm_button", delete_confirm_button(lang)),
            ("open_numbered_button", open_numbered_button(lang, 1)),
            ("replace_numbered_button", replace_numbered_button(lang, 1)),
            ("delete_numbered_button", delete_numbered_button(lang, 1)),
            ("show_list_button", show_list_button(lang)),
            ("sync_remove_button", sync_remove_button(lang, 1)),
            ("connect_button", connect_button(lang)),
            ("disconnect_confirm_button", disconnect_confirm_button(lang)),
            ("leave_button", leave_button(lang, "o/r")),
            ("leave_confirm_button", leave_confirm_button(lang)),
            ("disconnect_button", disconnect_button(lang, "o/r")),
            ("forget_confirm_button", forget_confirm_button(lang)),
            ("untitled", untitled(lang)),
        ];
        let publish = TARGETS.map(|target| publish_button(lang, target));
        all.extend(publish.into_iter().flatten().map(|b| ("publish_button", b)));
        all.extend(
            commands(lang)
                .into_iter()
                .map(|(_, text)| ("commands", text)),
        );
        all
    }

    fn web(lang: Lang, v: &str) -> Vec<(&'static str, String)> {
        let repos = [(v.to_string(), true), (v.to_string(), false)];
        let pages = [
            ("web_github_blocked", web_github_blocked(lang)),
            ("web_expired", web_expired(lang)),
            ("web_cancelled", web_cancelled(lang)),
            ("web_failed", web_failed(lang)),
            ("web_code", web_code(lang, v, "123456", v)),
            ("web_confirm", web_confirm(lang, v, v)),
            (
                "web_nothing_to_connect",
                web_nothing_to_connect(lang, &repos, v),
            ),
        ];
        let texts = pages.into_iter();
        texts.map(|(n, (title, body))| (n, title + &body)).collect()
    }

    /// Everything that the administrator sees, in English.
    fn admin(v: &str) -> Vec<String> {
        vec![
            block_not_found(v),
            several_people(&[Person {
                tg_id: 1,
                username: None,
                first_name: v.into(),
            }]),
            block_person_confirm(v, &[]),
            block_person_confirm("x", &[v.into()]),
            block_space_confirm(v, "x"),
            block_unknown_repo_confirm(v, "x", 1, true),
            block_unknown_repo_confirm("x", v, 1, false),
            block_repo_id_confirm(v),
            block_github_confirm(v),
            github_silent(v, "o", "r"),
            repo_not_found(v, "o", "r"),
            block_space_confirm("x", v),
            blocked(v),
            unblocked(v),
            not_blocked(v),
            still_blocked(v),
        ]
    }

    #[test]
    fn values_are_escaped() {
        const EVIL: &str = "<b>&</b>";
        for lang in Lang::ALL {
            let all = messages(lang, EVIL).into_iter().chain(web(lang, EVIL));
            // The same with a harmless value tells which texts have one.
            let harmless = messages(lang, "§").into_iter().chain(web(lang, "§"));
            for ((name, text), (_, harmless)) in all.zip(harmless) {
                assert!(!text.contains(EVIL), "{name}: {text}");
                let values = text.matches("&lt;b&gt;&amp;&lt;/b&gt;").count();
                assert_eq!(values, harmless.matches('§').count(), "{name}: {text}");
            }
        }
        for text in admin(EVIL) {
            assert!(!text.contains(EVIL), "{text}");
            assert!(text.contains("&lt;b&gt;&amp;&lt;/b&gt;"), "{text}");
        }
    }

    /// Telegram refuses a message with a tag that it does not know or that is not closed.
    fn assert_telegram_html(name: &str, text: &str) {
        let mut open = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find('<') {
            let end = rest[start..]
                .find('>')
                .unwrap_or_else(|| panic!("{name}: {text}"))
                + start;
            let tag = &rest[start + 1..end];
            match tag.strip_prefix('/') {
                Some(closed) => assert_eq!(open.pop(), Some(closed), "{name}: {text}"),
                None => {
                    let known = tag.split(' ').next().unwrap();
                    assert!(
                        ["a", "b", "i", "code", "pre"].contains(&known),
                        "{name}: {text}"
                    );
                    open.push(known);
                }
            }
            rest = &rest[end + 1..];
        }
        assert!(open.is_empty(), "{name}: {text}");
    }

    #[test]
    fn telegram_takes_every_text() {
        for lang in Lang::ALL {
            for (name, text) in messages(lang, &"й".repeat(60)) {
                assert_telegram_html(name, &text);
                // With links and tags, so in fact there is more room.
                assert!(text.encode_utf16().count() < 4096, "{name}");
                assert!(!text.contains(['{', '}']), "{name}: {text}");
            }
            for (name, text) in alerts(lang) {
                assert!(text.chars().count() <= 200, "{name}: {text}");
                assert!(!text.contains(['<', '&']), "{name}: {text}");
            }
            for (name, text) in buttons(lang) {
                assert!(text.chars().count() <= 60, "{name}: {text}");
                assert!(!text.contains(['<', '&']), "{name}: {text}");
            }
            // Telegram's limits for the menu.
            for (command, text) in commands(lang) {
                assert!(command.len() <= 32 && text.chars().count() <= 256);
            }
        }
    }

    /// All functions with a language are in the lists above.
    #[test]
    fn every_text_is_checked() {
        let source = source();
        let functions = source.split("\npub fn ").skip(1).filter_map(|f| {
            let (name, args) = f.split_once('(')?;
            args.trim_start().starts_with("lang: Lang").then_some(name)
        });
        let functions: BTreeSet<_> = functions.collect();
        let lists = [
            messages(Lang::En, "v"),
            alerts(Lang::En),
            buttons(Lang::En),
            web(Lang::En, "v"),
        ];
        let mut checked: BTreeSet<_> = lists.iter().flatten().map(|(name, _)| *name).collect();
        checked.extend(["prompt", "language_name"]);
        let missing: Vec<_> = functions.symmetric_difference(&checked).collect();
        assert!(missing.is_empty(), "{missing:?}");
        assert!(functions.len() > 140);
    }

    fn source() -> &'static str {
        let source = include_str!("texts.rs");
        source.split("#[cfg(test)]").next().unwrap()
    }

    /// The string literal at the start of `s` and what comes after it.
    fn literal(s: &str) -> Option<(String, &str)> {
        let s = s.trim_start().strip_prefix('"')?;
        let (mut text, mut chars) = (String::new(), s.char_indices());
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((text, s[i + 1..].trim_start().trim_start_matches(','))),
                '\\' => match chars.next()?.1 {
                    'n' => text.push('\n'),
                    '\n' => {
                        let rest = chars.as_str().trim_start();
                        chars = s.char_indices();
                        let skipped = s.len() - rest.len();
                        while chars.offset() < skipped {
                            chars.next();
                        }
                    }
                    other => text.push(other),
                },
                c => text.push(c),
            }
        }
        None
    }

    /// The three translations of every `tr!`.
    fn translations() -> Vec<[String; 3]> {
        let calls = source().split("tr!(").skip(1);
        let calls = calls.map(|call| {
            let (_, rest) = call.split_once(',').unwrap();
            let (en, rest) = literal(rest).unwrap_or_else(|| panic!("{call:.80}"));
            let (es, rest) = literal(rest).unwrap_or_else(|| panic!("{call:.80}"));
            let (ru, _) = literal(rest).unwrap_or_else(|| panic!("{call:.80}"));
            [en, es, ru]
        });
        calls.collect()
    }

    /// Whatever has to be the same in all translations: named values, tags, commands,
    /// signs, and lines.
    fn skeleton(text: &str) -> Vec<String> {
        let mut parts = Vec::new();
        let mut plain = String::new();
        let mut rest = text;
        while let Some(start) = rest.find(['<', '{']) {
            plain.push_str(&rest[..start]);
            let close = if rest[start..].starts_with('<') {
                '>'
            } else {
                '}'
            };
            let end = rest[start..].find(close).unwrap() + start;
            // The prompt speaks about tags; their attributes are the same too.
            parts.push(rest[start..=end].to_string());
            plain.push(' ');
            rest = &rest[end + 1..];
        }
        plain.push_str(rest);
        let words = plain.split(|c: char| c.is_whitespace() || "“”«».,:;()".contains(c));
        let commands = words.filter(|w| w.starts_with('/') && w.len() > 1);
        parts.extend(commands.map(String::from));
        let signs = plain.chars().filter(|c| "⏳✅⚠❌⛔ℹ•←→\n".contains(*c));
        parts.extend(signs.map(String::from));
        parts.sort();
        parts
    }

    #[test]
    fn translations_have_the_same_values_tags_and_commands() {
        let all = translations();
        assert!(all.len() > 200, "{}", all.len());
        for [en, es, ru] in &all {
            assert_eq!(skeleton(en), skeleton(es), "{es}");
            assert_eq!(skeleton(en), skeleton(ru), "{ru}");
        }
    }

    #[test]
    fn translations_are_translated() {
        // The same word in both.
        let same = ["\n• {name} — owner"];
        for [en, es, ru] in translations() {
            assert!(same.contains(&en.as_str()) || en != es, "{en}");
            assert!(en != ru && es != ru, "{en}");
            let cyrillic = |s: &str| s.chars().any(|c| ('а'..='я').contains(&c) || c == 'К');
            assert!(cyrillic(&ru) && !cyrillic(&en) && !cyrillic(&es), "{ru}");
        }
    }

    /// Spanish says “tú”, Russian says «вы» without a capital letter.
    #[test]
    fn people_are_addressed_in_one_way() {
        for [_, es, ru] in translations() {
            let es = es.to_lowercase();
            for word in ["usted", " vos ", "haga ", "envíe ", "pulse "] {
                assert!(!es.contains(word), "{es}");
            }
            let mut before = '\n';
            let mut sentence = true;
            for word in ru.split_inclusive([' ', '\n']) {
                let bare = word.trim_matches(|c: char| !c.is_alphabetic());
                let polite = [
                    "Вы", "Вас", "Вам", "Вами", "Ваш", "Ваша", "Ваше", "Ваши", "Вашу",
                ];
                assert!(sentence || !polite.contains(&bare), "{ru}");
                if !word.trim().is_empty() {
                    before = word.trim_end().chars().last().unwrap();
                }
                sentence = ".!?:>…️⚠⛔✅ℹ•".contains(before) || word.ends_with('\n');
            }
            for word in [" ты ", " тебе", " твой", " твоя", " твои"] {
                assert!(!ru.contains(word), "{ru}");
            }
        }
    }

    #[test]
    fn numbers_have_their_nouns() {
        let pages = |lang, n: i64| count(lang, n, Noun::Page);
        for (n, en, es, ru) in [
            (0, "0 pages", "0 páginas", "0 страниц"),
            (1, "1 page", "1 página", "1 страница"),
            (2, "2 pages", "2 páginas", "2 страницы"),
            (4, "4 pages", "4 páginas", "4 страницы"),
            (5, "5 pages", "5 páginas", "5 страниц"),
            (11, "11 pages", "11 páginas", "11 страниц"),
            (12, "12 pages", "12 páginas", "12 страниц"),
            (14, "14 pages", "14 páginas", "14 страниц"),
            (21, "21 pages", "21 páginas", "21 страница"),
            (22, "22 pages", "22 páginas", "22 страницы"),
            (25, "25 pages", "25 páginas", "25 страниц"),
            (100, "100 pages", "100 páginas", "100 страниц"),
            (101, "101 pages", "101 páginas", "101 страница"),
            (111, "111 pages", "111 páginas", "111 страниц"),
            (112, "112 pages", "112 páginas", "112 страниц"),
        ] {
            assert_eq!(pages(Lang::En, n), en);
            assert_eq!(pages(Lang::Es, n), es);
            assert_eq!(pages(Lang::Ru, n), ru);
        }
        // After «через» and «убрать» one thing is in the accusative.
        assert!(sync_too_soon(Lang::Ru, 1).ends_with("через 1 секунду."));
        assert!(sync_too_soon(Lang::Ru, 60).ends_with("через 60 секунд."));
        assert_eq!(sync_remove_button(Lang::Ru, 1), "Да, убрать 1 страницу");
        assert_eq!(sync_remove_button(Lang::Es, 4), "Sí, quitar 4 páginas");
        assert_eq!(megabytes(Lang::Ru, 1_572_864), "1,5 МБ");
        assert_eq!(megabytes(Lang::En, 1_572_864), "1.5 MB");
    }

    /// One menu for everyone, so nothing in it tells about the administrator.
    #[test]
    fn the_menu_has_only_what_people_need() {
        for lang in Lang::ALL {
            let menu: Vec<_> = commands(lang).into_iter().map(|(name, _)| name).collect();
            assert!(menu.contains(&"language"));
            for hidden in ["start", "delete", "block", "unblock", "blocked"] {
                assert!(!menu.contains(&hidden), "{hidden}");
            }
            let all = help(lang, true, true);
            for name in &menu {
                assert!(all.contains(&format!("\n/{name} ")), "{name}");
            }
            assert!(all.contains("\n/delete "));
            assert!(!all.contains("/block"), "{all}");
            for (command, owner, creator) in [
                ("/invite", true, false),
                ("/members", true, false),
                ("/index", true, false),
                ("/connect", false, true),
            ] {
                assert!(!help(lang, false, false).contains(command), "{command}");
                assert!(help(lang, owner, creator).contains(command), "{command}");
            }
        }
    }

    /// The template's README has the English prompt, with the default size.
    #[test]
    fn the_prompt_is_the_same_everywhere() {
        let prompt = |lang| prompt(lang, DEFAULT_MAX_HTML_BYTES);
        let readme = include_str!("../../../template/README.md");
        assert!(readme.contains(&format!("```text\n{}\n```", prompt(Lang::En))));
        assert!(readme.contains(&prompt_note(Lang::En)));
        for lang in Lang::ALL {
            let guide_text = guide(lang, DEFAULT_MAX_HTML_BYTES, false);
            assert!(guide_text.contains(&esc(&prompt(lang))));
            assert!(guide_text.contains(&prompt_note(lang)));
        }
        // The bot names the size that it really takes.
        assert!(guide(Lang::En, 1024 * 1024, false).contains("under 1 MB."));
    }

    /// The same requirements in the same order in every language.
    #[test]
    fn prompts_ask_for_the_same() {
        // What each line has to have: in every language, then in each of them.
        let lines: [(&[&str], [&str; 3]); 13] = [
            (
                &["CDN", ".html"],
                ["other sites", "otros sitios", "других сайтов"],
            ),
            (
                &[
                    "<!doctype html>",
                    "UTF-8",
                    "viewport",
                    "<title>",
                    "<meta name=\"description\">",
                ],
                ["language", "idioma", "язык"],
            ),
            (
                &[],
                [
                    "in the same language as my description",
                    "en el mismo idioma que mi descripción",
                    "на том же языке, что и моё описание",
                ],
            ),
            (&[], ["phone", "móvil", "телефоне"]),
            (&["API"], ["passwords", "contraseñas", "пароли"]),
            (
                &[],
                [
                    "on this device only",
                    "solo en este dispositivo",
                    "только на этом устройстве",
                ],
            ),
            (&[], ["do not fake it", "no lo simules", "не имитируй"]),
            (&["5 "], ["5 MB", "5 MB", "5 МБ"]),
            (
                &["localStorage", "\"trip-budget:\""],
                ["key", "clave", "ключ"],
            ),
            (&["localStorage"], ["passwords", "contraseñas", "пароли"]),
            (&["window.claude"], ["check", "comprueba", "проверяй"]),
            (
                &[],
                [
                    "file to download",
                    "archivo para descargar",
                    "файлом для скачивания",
                ],
            ),
            (&[], ["", "", ""]),
        ];
        for (i, lang) in Lang::ALL.into_iter().enumerate() {
            let prompt = prompt(lang, DEFAULT_MAX_HTML_BYTES);
            let first = prompt.lines().next().unwrap();
            assert!(first.contains(": [") && first.ends_with(']'), "{first}");
            let asked: Vec<_> = prompt.lines().filter(|l| l.starts_with("- ")).collect();
            assert_eq!(asked.len(), lines.len() - 1, "{prompt}");
            for (line, (everywhere, own)) in asked.iter().zip(&lines) {
                assert!(line.contains(own[i]), "{line}");
                assert!(everywhere.iter().all(|part| line.contains(part)), "{line}");
            }
        }
    }

    /// Texts name buttons as they are in the same language.
    #[test]
    fn texts_name_the_real_buttons() {
        for lang in Lang::ALL {
            let publish = publish_button(lang, Target::New).unwrap();
            for text in [help(lang, false, false), guide(lang, 1, false)] {
                assert!(text.contains(&publish), "{text}");
            }
            let replace = replace_numbered_button(lang, 1).replace(" 1", "");
            assert!(guide(lang, 1, false).contains(&replace));
            let delete = delete_numbered_button(lang, 1).replace(" 1", "");
            assert!(delete_usage(lang).contains(&delete));
            let blocked = preview(lang, &draft("v", Target::Blocked, None));
            assert!(blocked.contains(&change_slug_button(lang)));
            assert_eq!(publish_button(lang, Target::Blocked), None);
            // Unlisted pages are called what the button calls them.
            let unlisted = draft("v", Target::New, Some(RepoVisibility::Public));
            let name = match lang {
                Lang::En => "unlisted".to_string(),
                _ => visibility_button(lang, true).to_lowercase(),
            };
            let text = preview(lang, &unlisted).to_lowercase();
            assert!(text.matches(&name).count() >= 2, "{text}");
        }
    }

    /// Whatever the style and the language are, these have to be said.
    #[test]
    fn warnings_and_questions_stay() {
        let data = PersonalData {
            spaces: vec!["o/r".into()],
            pages_elsewhere: 2,
        };
        for (i, lang) in Lang::ALL.into_iter().enumerate() {
            let shown = |target, visibility| preview(lang, &draft("v", target, visibility));
            let mut replacement = draft("v", Target::Replace, None);
            replacement.replaces = Some("Old");
            let checks: [(String, [&str; 3]); 25] = [
                (
                    shown(Target::New, Some(RepoVisibility::Public)),
                    [
                        "anyone can find this page in its file list",
                        "cualquiera puede encontrar esta página",
                        "любой может найти эту страницу",
                    ],
                ),
                (
                    shown(Target::New, Some(RepoVisibility::Unknown)),
                    [
                        "could not check",
                        "No he podido comprobar",
                        "не смог проверить",
                    ],
                ),
                (
                    preview(lang, &replacement),
                    ["git history", "historial de git", "истории git"],
                ),
                (
                    shown(Target::Overwrite, None),
                    [
                        "Someone else's page",
                        "la página de otra persona",
                        "чужая страница",
                    ],
                ),
                (
                    shown(Target::OverwriteUnknown, None),
                    ["git history", "historial de git", "истории git"],
                ),
                (
                    delete_confirm(lang, None, "T", "u"),
                    ["git history", "historial de git", "истории git"],
                ),
                (
                    deleted(lang, "T"),
                    ["git history", "historial de git", "истории git"],
                ),
                (
                    code_foreign(lang),
                    [
                        "trying to deceive you",
                        "intente engañarte",
                        "пытаются обмануть",
                    ],
                ),
                (
                    code_foreign(lang),
                    [
                        "Do not send it to anyone",
                        "No se lo envíes a nadie",
                        "Никому его не отправляйте",
                    ],
                ),
                (
                    connect_intro(lang),
                    ["do not forward it", "no lo reenvíes", "не пересылайте её"],
                ),
                (
                    web_code(lang, "a", "1", "b").1,
                    [
                        "Do not forward this code",
                        "No reenvíes este código",
                        "Никому не пересылайте этот код",
                    ],
                ),
                (
                    web_confirm(lang, "a", "l").1,
                    ["close the page", "cierra la página", "закройте страницу"],
                ),
                (
                    disconnect_confirm(lang, "o/r"),
                    [
                        "remove the GitHub App",
                        "elimina también la GitHub App",
                        "уберите ещё и GitHub App",
                    ],
                ),
                (
                    remove_member_confirm(lang, "M", "o/r"),
                    ["Remove M from", "¿Quitar a M de", "Исключить M из"],
                ),
                (
                    leave_confirm(lang, "o/r", 2),
                    [
                        "You have 2 pages there",
                        "tienes 2 páginas",
                        "у вас 2 страницы",
                    ],
                ),
                (
                    leave_confirm(lang, "o/r", 0),
                    ["drafts", "borradores", "черновики"],
                ),
                (
                    forget_confirm(lang, &data, "u"),
                    [
                        "cannot be undone",
                        "no se puede deshacer",
                        "Отменить это нельзя",
                    ],
                ),
                (
                    forget_confirm(lang, &data, "u"),
                    [
                        "You have 2 pages in other",
                        "Tienes 2 páginas en espacios",
                        "у вас 2 страницы",
                    ],
                ),
                (
                    forget_confirm(lang, &data, "u"),
                    [
                        "from the bot for everyone",
                        "del bot para todos",
                        "из бота для всех",
                    ],
                ),
                (
                    guide(lang, 1, false),
                    [
                        "Pages are public",
                        "Las páginas son públicas",
                        "Страницы публичные",
                    ],
                ),
                (
                    shown(Target::New, None),
                    ["window.claude", "window.claude", "window.claude"],
                ),
                (
                    synced(
                        lang,
                        "s",
                        &Report {
                            ask_to_remove: 9,
                            ..Report::default()
                        },
                    ),
                    [
                        "Remove them from the list?",
                        "¿Quitarlas de la lista?",
                        "Убрать их из списка?",
                    ],
                ),
                (
                    privacy(lang),
                    [
                        "username and language",
                        "tu idioma",
                        "имя пользователя и язык",
                    ],
                ),
                (
                    forget_confirm(lang, &data, "u"),
                    ["language", "idioma", "язык"],
                ),
                (
                    choose_site_language(lang, "o/r"),
                    ["pull request", "pull request", "pull request"],
                ),
            ];
            for (text, parts) in checks {
                assert!(text.contains(parts[i]), "{:?} is not in {text}", parts[i]);
            }
            let yes = ["Yes, ", "Sí, ", "Да, "][i];
            for button in [
                delete_confirm_button(lang),
                disconnect_confirm_button(lang),
                remove_confirm_button(lang),
                leave_confirm_button(lang),
                forget_confirm_button(lang),
                sync_remove_button(lang, 4),
            ] {
                assert!(button.starts_with(yes), "{button}");
            }
        }
        assert!(block_person_confirm("M", &[]).contains("Block <b>M</b>?"));
        assert!(block_space_confirm("o/r", "M").contains("Published pages stay online"));
        assert!(BLOCK_CONFIRM_BUTTON.starts_with("Yes, "));
    }

    /// People see one word for it.
    #[test]
    fn people_do_not_see_slugs() {
        for text in translations().iter().flatten() {
            assert!(!text.to_lowercase().contains("slug"), "{text}");
        }
    }

    #[test]
    fn display_name_variants() {
        assert_eq!(display_name("Anna", Some("anna"), 1), "Anna (@anna)");
        assert_eq!(display_name("", None, 7), "id7");
    }

    #[test]
    fn preview_warns_only_about_what_is_there() {
        let mut quiet = draft("v", Target::New, Some(RepoVisibility::Private));
        quiet.warnings = &[];
        for lang in Lang::ALL {
            assert!(!preview(lang, &quiet).contains('⚠'));
            let mut failed = draft("v", Target::New, None);
            let notice = publish_failed(lang);
            failed.notice = Some(&notice);
            assert!(preview(lang, &failed).starts_with(&notice));
        }
        assert!(preview(Lang::En, &quiet).contains("2 KB"));
        assert!(preview(Lang::Ru, &quiet).contains("2 КБ"));
    }
}
