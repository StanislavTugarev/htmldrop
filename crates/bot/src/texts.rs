//! Every user-facing text of the bot, in one place. Translating the bot means
//! replacing this module.
//!
//! Messages are Telegram HTML. Functions take raw values and escape them
//! themselves, so handlers never build markup.
//!
//! How the texts are written:
//! - A sentence is written as a whole, with values put into it. A message may be made of
//!   whole paragraphs and lines, never of pieces of a sentence: other languages have
//!   another order of words.
//! - A number with its noun comes from `count`, the only place that knows plural forms.
//! - A message starts with one of these signs, or with none: ⏳ in progress, ✅ done,
//!   ℹ️ good to know, ⚠️ needs attention, ❌ failed, ⛔ not allowed. Buttons and alerts
//!   have no signs.
//! - A failure says what has happened, what has become of the page or the space, and what
//!   to do next.
//! - A question names its object and what will happen. The buttons are “Yes, <verb>” and
//!   “Cancel”.
//! - The last part of a page's link is its “address”.

use chrono::{DateTime, Utc};
use site::escape_html as esc;

use crate::db::{Membership, Person, PersonalData};
use crate::github::RepoVisibility;
use crate::page::{FileProblem, SlugProblem, Warning};
use crate::sync::Report;
use crate::upload::Target;

// --- General -------------------------------------------------------------

pub const ACCESS_DENIED: &str =
    "⛔ This bot is by invitation only. To get in, open an invite link from the owner of a space.";
pub const OWNER_ONLY: &str = "Only the space owner can do this.";
pub const SOMETHING_WRONG: &str = "Something went wrong. Please try again a bit later.";
pub const UNKNOWN_COMMAND: &str = "I don't know this command. /help shows all of them.";
pub const CANCEL_BUTTON: &str = "Cancel";

/// Bot menu: command and description. One for everyone, so the administrator's commands
/// are not here. `/start` and `/delete` work too, but there are buttons for them.
pub const COMMANDS: &[(&str, &str)] = &[
    ("list", "Published pages"),
    ("guide", "How to make a page"),
    ("spaces", "Your spaces"),
    ("invite", "Invite a member (owner)"),
    ("members", "Space members (owner)"),
    ("index", "Compare the list with the repository (owner)"),
    ("connect", "Connect your repository"),
    ("help", "What the bot can do"),
    ("privacy", "What the bot stores"),
    ("forget_me", "Delete your data"),
];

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
    Second,
    Space,
    Use,
}

/// A number with its noun: “1 page”, “3 pages”. Other languages have more forms.
fn count(n: impl TryInto<i64>, noun: Noun) -> String {
    let n = n.try_into().unwrap_or(i64::MAX);
    let (one, many) = match noun {
        Noun::Attempt => ("attempt", "attempts"),
        Noun::File => ("file", "files"),
        Noun::Folder => ("folder", "folders"),
        Noun::Page => ("page", "pages"),
        Noun::Publication => ("publication", "publications"),
        Noun::Second => ("second", "seconds"),
        Noun::Space => ("space", "spaces"),
        Noun::Use => ("use", "uses"),
    };
    format!("{n} {}", if n == 1 { one } else { many })
}

fn megabytes(bytes: usize) -> String {
    let mb = (bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0;
    format!("{mb} MB")
}

/// Names one per line. The rest is counted: a message has a limit.
fn bullets(names: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut text = String::new();
    for name in names.iter().take(SHOWN) {
        text.push_str(&format!("\n• <b>{}</b>", esc(name)));
    }
    if names.len() > SHOWN {
        text.push_str(&format!("\n…and {} more", names.len() - SHOWN));
    }
    text
}

pub fn help(is_owner: bool, can_connect: bool) -> String {
    let mut text = String::from(
        "I publish HTML pages to GitHub Pages.\n\n\
         Send me an .html file as a document. I will show a preview, and after you press “Publish” \
         I will put the page online and send you a link once it opens.\n\n\
         /guide — how to make a page with an AI\n\
         /list — published pages, with buttons to open, replace and delete them\n\
         /delete address — delete a page by its address\n\
         /spaces — your spaces",
    );
    if is_owner {
        text.push_str(
            "\n/invite — invite a member (a one-time link, valid for 7 days)\
             \n/invite 5 — a link for 5 uses\
             \n/members — space members\
             \n/index — compare the list of pages with the repository",
        );
    }
    if can_connect {
        text.push_str("\n/connect — connect your own GitHub repository");
    }
    text.push_str(
        "\n/privacy — what I store\
         \n/forget_me — delete your data\
         \n/help — this message",
    );
    text
}

/// The first screen of somebody who has a space. `has_pages` is whether `/list` has
/// something to show them.
pub fn greeting(spaces: &[Membership], has_pages: bool) -> String {
    let mut text = String::from("Hi! I publish HTML pages to GitHub Pages.\n");
    for s in spaces {
        text.push_str(&format!(
            "\n• <b>{}</b>\n{}",
            esc(&s.name()),
            esc(&s.pages_base_url)
        ));
    }
    text.push_str(if has_pages {
        "\n\nSend me an .html file to publish one more page, or press /list to see what is \
         already there."
    } else {
        "\n\nSend me an .html file to publish the first page. If you have none, /guide shows how to \
         make one with an AI."
    });
    text.push_str("\n\n/help — everything I can do");
    text
}

/// The way to a space of one's own.
fn setup_steps() -> String {
    format!(
        "1. Create a repository from the <a href=\"{TEMPLATE_URL}\">template</a>.\n\
         2. In its Settings → Pages set Source to “GitHub Actions”.\n\
         3. Send /connect."
    )
}

/// To someone who may connect repositories and has no space yet.
pub fn welcome() -> String {
    format!(
        "Hi! I publish HTML pages to GitHub Pages, in your own repository. To begin, connect \
         one:\n\n{}\n\n\
         /guide — how to make a page with an AI\n\
         /help — everything I can do",
        setup_steps()
    )
}

/// To someone whose spaces are all disconnected.
pub fn all_disconnected(spaces: &[Membership], can_connect: bool) -> String {
    let names: Vec<_> = spaces.iter().map(Membership::name).collect();
    let next = if can_connect {
        "If the space is yours, send /connect: its pages and members will be back. Otherwise only \
         its owner can do that."
    } else {
        "Its owner can connect it again with /connect."
    };
    format!(
        "⚠️ I have nowhere to publish: all your spaces are disconnected from the bot now.{}\n\n{next}\n\n\
         /spaces — your spaces",
        bullets(&names)
    )
}

/// The answer to a text or a picture that nobody has asked for.
pub const SEND_A_FILE: &str = "I publish pages from .html files. Send me the file as a document: \
     I cannot make a page from a text or a picture.\n\n\
     /guide — how to make a page with an AI\n\
     /help — everything I can do";

pub const CHOOSE_SPACE: &str = "Which space?";
/// For a button of a space that is disconnected or that the user has left.
pub const SPACE_UNAVAILABLE: &str = "This space is not available to you anymore.";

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

// --- Guide ---------------------------------------------------------------

/// What to ask an AI for. The template's README has the same text, see the test.
/// Plain text, not HTML.
pub fn prompt(max_html_bytes: usize) -> String {
    format!(
        "\
Make a web page: [describe the page here]

Requirements:
- One self-contained .html file. Put all CSS, JavaScript and images inside it. Load nothing from other sites: no CDN, web fonts or trackers.
- Start with <!doctype html>. Set the language, UTF-8, a viewport, a short <title> and a <meta name=\"description\">: both are shown in the list of pages.
- It must work on a phone, in light and dark themes.
- It is static hosting: there is no server and no shared storage. The page is public, so put no passwords, API keys or private data in it.
- Anything a visitor changes on the page (checkboxes, notes, votes) can be saved only in that visitor's browser, on that device. Other people and other devices do not see it. If the page has such controls, say so next to them, for example \"Saved on this device only\".
- If my description needs changes that everyone can see, do not fake it: tell me before you start that this hosting cannot do it, and ask what to do instead.
- Keep the file under {}.
- Other pages share the same localStorage. Start every key with a short name of this page, for example \"trip-budget:\".
- Other pages on the same site can read localStorage and cookies, so store no passwords, keys or private data there.
- Do not depend on window.claude or other chat features. If you use them, check that they exist, and make the page work without them.
- Give me the result as a file to download.",
        megabytes(max_html_bytes)
    )
}

/// The template's README says the same.
const PROMPT_NOTE: &str =
    "Replace the text in square brackets with a description of your page, and \
     keep in mind that whatever a visitor changes on the page is saved only on that visitor's \
     device.";

pub fn guide(max_html_bytes: usize, can_connect: bool) -> String {
    let mut text = format!(
        "<b>How to make a page with an AI</b>\n\n\
         1. Copy this prompt and send it to Claude or another AI. {PROMPT_NOTE}\n\n\
         <pre>{}</pre>\n\n\
         2. Download the .html file and send it to me as a document.\n\
         3. Look at the preview and press “Publish”.\n\n\
         To change the page later, press /list, then “Replace”, and send the new file. The address \
         stays the same.\n\n\
         ⚠️ Pages are public: anyone who has the link can open them.",
        esc(&prompt(max_html_bytes))
    );
    if can_connect {
        text.push_str(&format!(
            "\n\n<b>How to connect your own repository</b>\n\n{}",
            setup_steps()
        ));
    }
    text.push_str(&format!(
        "\n\n<a href=\"{TEMPLATE_URL}#readme\">The full guide</a>"
    ));
    text
}

// --- Invites -------------------------------------------------------------

pub const INVITE_INVALID: &str =
    "❌ This invite is not valid: it has expired or has no uses left. \
     Ask the space owner for a new one.";

pub const SPACE_FULL: &str = "❌ This space has no room for more members. Ask its owner to remove \
     somebody, then open the link again: it still works.";

pub const INVITE_FAILED: &str =
    "❌ Could not create an invite: GitHub returned an error. There is \
     no new link. Please try again a bit later.";

pub fn invite_already_member(space: &str) -> String {
    format!(
        "ℹ️ You are already a member of <b>{}</b>. See /help.",
        esc(space)
    )
}

pub fn invite_joined(space: &str, site_url: &str) -> String {
    format!(
        "✅ You were added to the space <b>{}</b>.\nSite: {}\n\n\
         Send me an .html file as a document. I will show a preview before anything is published.\n\n\
         /guide — how to make a page with an AI\n\
         /privacy — what I store\n\
         /help — everything I can do",
        esc(space),
        esc(site_url)
    )
}

/// To the owner when someone accepts an invite.
pub fn member_joined(name: &str, space: &str) -> String {
    format!("ℹ️ {} joined <b>{}</b>.", esc(name), esc(space))
}

pub fn invite_usage(max_uses_limit: u32) -> String {
    format!(
        "Send /invite, or /invite N for a link that several people can use. N is a number from 1 \
         to {max_uses_limit}."
    )
}

pub fn invite_created(space: &str, max_uses: i32, expires_at: DateTime<Utc>, link: &str) -> String {
    format!(
        "✅ Here is an invite to <b>{}</b>. Whoever opens the link becomes a member and can publish \
         pages.\n\nValid for: {}\nValid until: {}\n\n{}",
        esc(space),
        count(max_uses, Noun::Use),
        expires_at.format("%-d %b %Y, %H:%M UTC"),
        esc(link)
    )
}

// --- Members -------------------------------------------------------------

pub const MEMBER_REMOVED: &str = "Member removed.";
pub const NOT_A_MEMBER_ANYMORE: &str = "This user is no longer a member.";
pub const REMOVE_CONFIRM_BUTTON: &str = "Yes, remove";

pub fn members_header(space: &str) -> String {
    format!("Members of <b>{}</b>:\n", esc(space))
}

pub fn members_line(name: &str, is_owner: bool) -> String {
    // The list of a full space has to fit into one message.
    let name: String = name.chars().take(70).collect();
    if is_owner {
        format!("\n• {} — owner", esc(&name))
    } else {
        format!("\n• {}", esc(&name))
    }
}

/// Under the list if the owner is alone in it.
pub const NO_MEMBERS: &str =
    "\n\nNobody else is here yet. Send /invite, and I will make a link for the person you want to \
     add.";

/// Button text: plain text, not HTML.
pub fn remove_member_button(name: &str) -> String {
    format!("Remove {name}")
}

pub fn remove_member_confirm(name: &str, space: &str) -> String {
    format!(
        "Remove {} from <b>{}</b>? They will no longer be able to publish. Their pages stay online.",
        esc(name),
        esc(space)
    )
}

// --- Upload and preview --------------------------------------------------

pub fn choose_space_for(title: &str) -> String {
    format!("Which space should “{}” go to?", esc(title))
}

pub const NOT_HTML_FILE: &str =
    "❌ I only publish HTML files (.html or .htm). Send the page as a document.";
/// Title for a page with neither `<title>` nor a usable file name.
pub const UNTITLED: &str = "Untitled";

pub fn file_problem(p: &FileProblem) -> String {
    match p {
        FileProblem::TooLarge { max_bytes } => format!(
            "❌ The file is too large: the maximum is {}. Make it smaller and send it again.",
            megabytes(*max_bytes)
        ),
        FileProblem::NotUtf8 => {
            "❌ The file is not in UTF-8. Save it as UTF-8 and send it again.".to_string()
        }
        FileProblem::NotHtml => {
            "❌ This does not look like an HTML page: there is neither &lt;!doctype html&gt; nor \
             &lt;html&gt;. Check the file and send it again."
                .to_string()
        }
    }
}

pub fn warning(w: &Warning) -> &'static str {
    match w {
        Warning::WindowClaude => {
            "⚠️ The page calls window.claude, an API that exists only inside Claude. \
             This part of the page may not work on GitHub Pages."
        }
    }
}

pub fn slug_problem(p: &SlugProblem) -> String {
    match p {
        SlugProblem::Empty => {
            "❌ The address must contain letters or digits. Send another one.".to_string()
        }
        SlugProblem::Reserved(slug) => format!(
            "❌ The address “{}” is reserved: unlisted pages live under it. Send another one.",
            esc(slug)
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

pub fn preview(p: &Preview) -> String {
    let mut text = String::new();
    if let Some(notice) = p.notice {
        text.push_str(notice);
        text.push_str("\n\n");
    }
    if let Some(old) = p.replaces {
        text.push_str(&format!(
            "⚠️ <b>This replaces the page “{}”</b>\n{}\n\nThe previous version stays in the \
             repository's git history.\n\nNew version:\n",
            esc(old),
            esc(p.url)
        ));
    }
    text.push_str(&format!("<b>{}</b>\n", esc(p.title)));
    match p.description {
        Some(d) => text.push_str(&format!("{}\n", esc(d))),
        None => text.push_str("<i>No description</i>\n"),
    }
    text.push_str(&format!("\nAddress: {}\n", esc(p.url)));
    text.push_str(if p.listed {
        "Visibility: listed, shown in the navigator\n"
    } else {
        "Visibility: unlisted, by link only, not in the navigator\n"
    });
    text.push_str(&format!(
        "File: {}, {} KB\n",
        esc(p.file_name),
        p.size_bytes.div_ceil(1024)
    ));
    for w in p.warnings {
        text.push_str(&format!("\n{}", warning(w)));
    }
    match p.repo_visibility {
        None | Some(RepoVisibility::Private) => {}
        Some(RepoVisibility::Public) => text.push_str(
            "\n⚠️ The space's repository is public, so anyone can find this page in its file list. \
             Unlisted only hides it from the navigator.",
        ),
        Some(RepoVisibility::Unknown) => text.push_str(
            "\n⚠️ I could not check whether the space's repository is private. If it is public, \
             anyone can find this page in its file list.",
        ),
    }
    match p.target {
        Target::New | Target::Replace => {}
        Target::Update => {
            text.push_str("\nℹ️ You already have a page at this address. It will be updated.")
        }
        Target::Overwrite => text.push_str(
            "\n⚠️ Someone else's page is published at this address. As the space owner you can overwrite it.",
        ),
        Target::OverwriteUnknown => text.push_str(
            "\n⚠️ The repository already has a page at this address that was not published through \
             me. As the space owner you can overwrite it; the old version stays in the git history.",
        ),
        Target::Blocked => text.push_str(
            "\n⛔ This address is taken by someone else's page. Press “Change address” and pick \
             another one.",
        ),
        Target::Unchecked => text.push_str(
            "\n❌ GitHub did not answer, so I do not know whether this address is free. I publish \
             only after checking it.",
        ),
    }
    text
}

/// Main button of the preview; `None` when another address is needed.
pub fn publish_button(target: Target) -> Option<&'static str> {
    match target {
        Target::New => Some("Publish"),
        Target::Update => Some("Update the page"),
        Target::Overwrite | Target::OverwriteUnknown => Some("Overwrite the page"),
        Target::Unchecked => Some("Check again"),
        Target::Replace => Some("Replace the page"),
        Target::Blocked => None,
    }
}

pub const CHANGE_SLUG_BUTTON: &str = "Change address";

pub fn visibility_button(listed: bool) -> &'static str {
    if listed {
        "Make unlisted"
    } else {
        "Make listed"
    }
}

pub fn ask_slug(max_len: usize, current: &str) -> String {
    format!(
        "Send a new address for the page, the last part of its link: Latin letters, digits and \
         hyphens, up to {max_len} characters. Other alphabets are transliterated.\n\n\
         Current: <code>{}</code>",
        esc(current)
    )
}

pub fn publish_cancelled(title: &str) -> String {
    format!("“{}” was not published.", esc(title))
}

// --- Publishing ----------------------------------------------------------

pub const STALE_DRAFT: &str =
    "This draft has expired, is already published or gave way to newer ones. Send the file again.";
pub const NO_ROOM_FOR_DRAFTS: &str =
    "❌ I have too many files waiting to be published right now. Please try again later.";
pub const PUBLISH_FAILED: &str = "❌ Could not publish: GitHub returned an error. I still have \
     your file, so please try again a bit later.";
pub const ALREADY_PUBLISHING: &str = "Already publishing.";
pub const SLUG_TAKEN: &str = "This address is taken by someone else's page. Change the address.";

pub const ADDRESS_TAKEN_NOW: &str =
    "There is already a page at this address. Nothing was published.";
pub const ADDRESS_UNCHECKED: &str =
    "GitHub did not answer, so I could not check the address. Nothing was published.";

/// An alert.
pub fn rate_limited(limit: u32) -> String {
    format!(
        "The limit is {} per hour. Nothing was published. Please try again later.",
        count(limit, Noun::Publication)
    )
}

/// An alert.
pub fn too_many_pages(limit: u32) -> String {
    format!(
        "The space has reached its limit of {}. Nothing was published. Delete a page first: /list.",
        count(limit, Noun::Page)
    )
}

pub fn publishing(title: &str) -> String {
    format!("⏳ Publishing “{}”…", esc(title))
}

pub fn waiting_for_deploy(title: &str, url: &str) -> String {
    format!(
        "⏳ “{}” is in the repository, waiting for GitHub Pages to put it online…\n{}",
        esc(title),
        esc(url)
    )
}

/// `navigator_url` is `None` for unlisted pages.
pub fn deployed(title: &str, url: &str, navigator_url: Option<&str>) -> String {
    let navigator = match navigator_url {
        Some(n) => format!("All pages of the space: {}", esc(n)),
        None => "The page is not shown in the navigator: it is available by link only.".to_string(),
    };
    format!(
        "✅ <a href=\"{url}\">{}</a> is online.\n{url}\n\n{navigator}",
        esc(title),
        url = esc(url)
    )
}

pub fn deploy_timeout(pr_number: Option<i32>, actions_url: &str, url: &str) -> String {
    let what = match pr_number {
        Some(n) => format!(
            "⚠️ The page is in the repository (PR #{n}), but after 10 minutes the site still does not \
             show it."
        ),
        None => "⚠️ The page is in the repository, but after 10 minutes the site still does not show \
                 it."
        .to_string(),
    };
    format!(
        "{what} The deploy has probably failed. Open the Actions tab and re-run the last “Deploy \
         Pages” run: {}\n\nPage address: {}",
        esc(actions_url),
        esc(url)
    )
}

/// The deploy of this change was not confirmed, but a newer one has been merged.
pub fn superseded(title: &str) -> String {
    format!(
        "ℹ️ “{}”: this change got into the repository and was then replaced by a newer one.",
        esc(title)
    )
}

// --- Managing pages ------------------------------------------------------

pub const OPEN_BUTTON: &str = "Open";
pub const TAKE_DOWN_BUTTON: &str = "Take down";
pub const PREVIOUS_BUTTON: &str = "← Previous";
pub const NEXT_BUTTON: &str = "Next →";
pub const DELETE_CONFIRM_BUTTON: &str = "Yes, delete";
pub const DELETE_USAGE: &str = "Send /delete with the address of a page, the last part of its \
     link. Or press /list: every page has a “Delete” button there.";
pub const DELETE_FAILED: &str = "❌ Could not delete: GitHub returned an error. The page stays in \
     the list. Please try again a bit later.";
pub const ALREADY_DELETING: &str = "This page is already being deleted.";
pub const PAGE_GONE: &str = "This page is already deleted.";
pub const CANNOT_DELETE: &str = "Only the page's author or the space owner can delete it.";

pub fn no_pages(space: &str, is_owner: bool) -> String {
    let whose = if is_owner {
        format!("There are no pages in <b>{}</b> yet.", esc(space))
    } else {
        format!("You have no pages in <b>{}</b> yet.", esc(space))
    };
    format!(
        "{whose}\n\nSend me an .html file to publish the first one. If you have none, /guide shows \
         how to make one with an AI."
    )
}

pub fn pages_header(space: &str, is_owner: bool, total: i64) -> String {
    let (space, total) = (esc(space), count(total, Noun::Page));
    if is_owner {
        format!("<b>{space}</b>: {total}\n")
    } else {
        format!("<b>{space}</b>, published by you: {total}\n")
    }
}

/// `author` is given only for someone else's page.
pub fn pages_line(
    number: i64,
    title: &str,
    url: &str,
    listed: bool,
    author: Option<&str>,
) -> String {
    let mut line = format!("\n{number}. <a href=\"{}\">{}</a>", esc(url), esc(title));
    if !listed {
        line.push_str(" (unlisted)");
    }
    if let Some(author) = author {
        line.push_str(&format!(" — {}", esc(author)));
    }
    line
}

pub fn open_numbered_button(number: i64) -> String {
    format!("Open {number}")
}

pub fn replace_numbered_button(number: i64) -> String {
    format!("Replace {number}")
}

pub fn ask_for_replacement(title: &str) -> String {
    format!(
        "Send me the new .html file for “{}” within 15 minutes. The address stays the same. I will \
         show a preview before anything changes.",
        esc(title)
    )
}

pub const REPLACE_CANCELLED: &str = "The page stays as it is.";
pub const CANNOT_REPLACE: &str = "Only the page's author or the space owner can replace it.";
pub const PAGE_NOT_IN_REPO: &str = "This page is not in the repository anymore.";

/// `reason` is one of the texts above, without HTML.
pub fn not_replaced(reason: &str) -> String {
    format!("❌ {reason} Nothing was published.")
}

// --- Comparing the list with the repository ------------------------------

pub const SYNCING: &str = "⏳ Comparing the list of pages with the repository…";
pub const SYNC_FAILED: &str = "❌ Could not compare the list with the repository: GitHub did not \
     answer. Nothing was changed. Send /index again in a minute.";
pub const SYNC_FAILED_AFTER_CONNECT: &str = "⚠️ The repository is connected, but I could not read \
     which pages it already has: GitHub did not answer. Send /index later.";
pub const SYNC_KEPT: &str = "The list stays as it is.";
pub const SHOW_LIST_BUTTON: &str = "Show the list";

pub fn sync_running(seconds: i64) -> String {
    format!(
        "⏳ I am already comparing the list with the repository. If there is no result in {}, send \
         /index again.",
        count(seconds, Noun::Second)
    )
}

/// Also an alert: plain text.
pub fn sync_too_soon(seconds: i64) -> String {
    format!(
        "I compare the list at most once a minute. Try again in {}.",
        count(seconds, Noun::Second)
    )
}

pub fn sync_remove_button(pages: usize) -> String {
    format!("Yes, remove {}", count(pages, Noun::Page))
}

pub fn synced(space: &str, r: &Report) -> String {
    let mut text = format!(
        "✅ The list of <b>{}</b> is compared with the repository.\n\nIn the repository: {}",
        esc(space),
        count(r.found, Noun::Page)
    );
    for (n, what) in [
        (r.done.added, "Added to the list"),
        (r.done.removed, "Removed from the list"),
        (r.done.renamed, "Got a new title"),
    ] {
        if n > 0 {
            text.push_str(&format!("\n{what}: {}", count(n, Noun::Page)));
        }
    }
    if r.skipped > 0 {
        text.push_str(&format!(
            "\nSkipped: {}, because the name cannot be an address",
            count(r.skipped, Noun::Folder)
        ));
    }
    if r.recent > 0 {
        text.push_str(&format!(
            "\nNot checked: {}, published or deleted in the last 15 minutes",
            count(r.recent, Noun::Page)
        ));
    }
    if r.unread > 0 {
        text.push_str(&format!(
            "\n\n⚠️ Not read: {}. I have left these pages as they are. Send /index again in a \
             minute.",
            count(r.unread, Noun::File)
        ));
    }
    if r.incomplete {
        text.push_str(
            "\n\n⚠️ GitHub has not listed all files, so I have not removed anything from the list.",
        );
    }
    if r.over_limit > 0 {
        text.push_str(&format!(
            "\n\n⚠️ Not added: {}. The space has reached its limit of pages.",
            count(r.over_limit, Noun::Page)
        ));
    }
    if r.ask_to_remove > 0 {
        text.push_str(&format!(
            "\n\n⚠️ Not in the repository anymore: {}. That is most of the list, so I have not removed \
             them. Remove them from the list? Files in the repository are not touched either way.",
            count(r.ask_to_remove, Noun::Page)
        ));
    }
    let found = Report {
        found: r.found,
        ..Report::default()
    };
    if *r == found {
        text.push_str("\n\nThe list matches the repository.");
    }
    text
}

/// When a page of the list turns out to be missing in the repository.
pub fn index_hint(is_owner: bool) -> &'static str {
    if is_owner {
        "The list is out of date: send /index to update it."
    } else {
        "The list is out of date: the space's owner can update it with /index."
    }
}

pub fn was_not_in_repo(title: &str, is_owner: bool) -> String {
    format!(
        "ℹ️ “{}” was not in the repository anymore, so I have only removed it from the list. {}",
        esc(title),
        index_hint(is_owner)
    )
}

pub fn delete_numbered_button(number: i64) -> String {
    format!("Delete {number}")
}

pub fn page_not_found(name: &str) -> String {
    // A message is limited to 4096 characters, a command argument is not.
    let name: String = name.chars().take(100).collect();
    format!(
        "❌ There is no page “{}” that you can delete. See /list.",
        esc(&name)
    )
}

pub fn delete_confirm(notice: Option<&str>, title: &str, url: &str) -> String {
    let notice = notice.map(|n| format!("{n}\n\n")).unwrap_or_default();
    format!(
        "{notice}Delete “{}”?\n{}\n\n\
         It will disappear from the site, but it stays in the repository's git history.",
        esc(title),
        esc(url)
    )
}

pub fn delete_cancelled(title: &str) -> String {
    format!("“{}” was not deleted.", esc(title))
}

pub fn deleting(title: &str) -> String {
    format!("⏳ Deleting “{}”…", esc(title))
}

pub fn waiting_for_removal(title: &str, url: &str) -> String {
    format!(
        "⏳ “{}” is removed from the repository, waiting for it to disappear from the site…\n{}",
        esc(title),
        esc(url)
    )
}

pub fn deleted(title: &str) -> String {
    format!(
        "✅ “{}” is deleted and no longer opens on the site.\n\n\
         The page stays in the repository's git history.",
        esc(title)
    )
}

pub fn removal_timeout(title: &str, actions_url: &str, url: &str) -> String {
    format!(
        "⚠️ “{}” is removed from the repository, but after 10 minutes the site still shows it: {}\n\n\
         The deploy has probably failed. Open the Actions tab and re-run the last “Deploy Pages” run: {}",
        esc(title),
        esc(url),
        esc(actions_url)
    )
}

/// To the owner when a member publishes or updates a page.
pub fn member_published(name: &str, updated: bool, title: &str, url: &str, listed: bool) -> String {
    let (name, title, url) = (esc(name), esc(title), esc(url));
    match (updated, listed) {
        (false, true) => format!("ℹ️ {name} published a page: <b>{title}</b>\n{url}"),
        (true, true) => format!("ℹ️ {name} updated a page: <b>{title}</b>\n{url}"),
        (false, false) => format!("ℹ️ {name} published an unlisted page: <b>{title}</b>\n{url}"),
        (true, false) => format!("ℹ️ {name} updated an unlisted page: <b>{title}</b>\n{url}"),
    }
}

// --- Connecting repositories ---------------------------------------------

pub const CONNECT_UNAVAILABLE: &str = "⛔ Connecting repositories is not open to you yet.";
pub const CONNECT_BUTTON: &str = "Continue in the browser";
pub const OPTION_EXPIRED: &str = "This choice has expired. Send /connect again.";
pub const DISCONNECTED: &str = "Disconnected.";
pub const DISCONNECT_CONFIRM_BUTTON: &str = "Yes, disconnect";

pub const CODE_EXPIRED: &str = "❌ This code does not work: it has expired or was already used. \
     Send /connect to start again.";
/// To someone who has sent the code of another person's `/connect`.
pub const CODE_FOREIGN: &str = "⚠️ This code belongs to another Telegram account, so I have \
     cancelled that attempt. Nothing was connected.\n\n\
     If you came here by a link that somebody sent you, they may be trying to deceive you: with \
     this code they would get access to your GitHub repository. Do not send it to anyone.\n\n\
     If you started it yourself, send /connect from the account that you want to use.";

pub fn code_wrong(tries_left: i32) -> String {
    match tries_left {
        0 => "❌ This is not the right code again, so the attempt is cancelled. Nothing was \
              connected. Send /connect to start again."
            .to_string(),
        n => format!(
            "❌ This is not the code from the browser. Look at the page and send the code again. You \
             have {} left.",
            count(n, Noun::Attempt)
        ),
    }
}

pub fn connect_intro() -> String {
    format!(
        "Let's connect your GitHub repository.\n\n\
         You need a repository made from the <a href=\"{TEMPLATE_URL}\">template</a>, with Settings → \
         Pages → Source set to “GitHub Actions”. You have to be its administrator.\n\n\
         Sign in to GitHub in the browser, then send me the code that you see there. The button \
         works for 15 minutes and only for you: do not forward it."
    )
}

/// GitHub shows the bot only the repositories chosen for the App.
fn another_repo(install_url: &str) -> String {
    format!(
        "Another repository? Give me access to it <a href=\"{}\">on GitHub</a>, then send /connect.",
        esc(install_url)
    )
}

pub fn choose_repo(more: bool, install_url: &str) -> String {
    let hint = if more {
        "Not all repositories fit here, those with GitHub Pages go first. If yours is missing, give the GitHub App access only \
         to the repositories you need and send /connect again."
            .to_string()
    } else {
        another_repo(install_url)
    };
    format!("Which repository should I connect?\n\n{hint}")
}

pub fn connected(repo: &str, site_url: &str, restored: bool, install_url: &str) -> String {
    let details = if restored {
        "Its pages and members are back."
    } else {
        "You are the owner of this space. Send me an .html file to publish the first page, \
         or /invite to add people. /guide shows how to make a page with an AI."
    };
    format!(
        "✅ <b>{}</b> is connected.\nSite: {}\n\n{details}\n\n{}",
        esc(repo),
        esc(site_url),
        another_repo(install_url)
    )
}

pub fn connect_no_pages(repo: &str) -> String {
    format!(
        "❌ <b>{}</b> is not connected: GitHub Pages is not set up. Open its Settings → Pages, set \
         Source to “GitHub Actions”, then send /connect again.",
        esc(repo)
    )
}

pub fn connect_no_workflow(repo: &str) -> String {
    format!(
        "❌ <b>{}</b> is not connected: there is no .github/workflows/pages.yml in its main branch, \
         so nothing would put pages online. Create a repository from the \
         <a href=\"{TEMPLATE_URL}\">template</a>, then send /connect again.",
        esc(repo)
    )
}

pub fn connect_failed(repo: &str) -> String {
    format!(
        "❌ <b>{}</b> is not connected: GitHub returned an error. Send /connect to try again.",
        esc(repo)
    )
}

pub fn connect_taken(repo: &str) -> String {
    format!(
        "❌ <b>{}</b> is already connected by another user. Ask them for an invite, or ask them to \
         disconnect it in /spaces.\n\n\
         If you cannot reach them: uninstall the bot's GitHub App in the settings of the \
         repository's owner on GitHub, then send /connect and install it again. That starts a new, \
         empty space.",
        esc(repo)
    )
}

pub fn connect_limited(limit: u32) -> String {
    format!(
        "❌ The limit is {} to connect per hour. Please try again later.",
        count(limit, Noun::Attempt)
    )
}

pub fn too_many_spaces(repo: &str, limit: u32) -> String {
    format!(
        "❌ <b>{}</b> is not connected: you have reached the limit of {}. Disconnect one in /spaces, \
         then send /connect again.",
        esc(repo),
        count(limit, Noun::Space)
    )
}

pub fn connect_blocked(repo: &str) -> String {
    format!(
        "⛔ <b>{}</b> cannot be connected: the repository or your account is blocked in this bot. \
         Questions: {CONTACT}",
        esc(repo)
    )
}

/// To the previous owner when another administrator connects the repository.
pub fn space_taken_over(repo: &str) -> String {
    format!(
        "ℹ️ Another administrator of <b>{}</b> has connected it to their Telegram account. Your \
         disconnected space for it is closed.",
        esc(repo)
    )
}

/// To the person whose action has failed.
pub fn space_lost(repo: &str) -> String {
    format!(
        "❌ <b>{}</b> is disconnected from the bot now, so nothing was changed. Its owner can \
         connect it again with /connect.",
        esc(repo)
    )
}

pub fn space_lost_owner(repo: &str) -> String {
    format!(
        "⚠️ I have lost access to <b>{}</b>: the GitHub App was removed from it, or the repository \
         was deleted. The space is disconnected. Its pages and members are remembered: /connect \
         brings them back.",
        esc(repo)
    )
}

/// To the owner who does not administer the repository on GitHub anymore.
pub fn space_lost_admin(repo: &str) -> String {
    format!(
        "⚠️ <b>{}</b> is disconnected: the GitHub account that you connected it with is not its \
         administrator anymore. Its pages and members are remembered: when you are an \
         administrator again, /connect brings them back.",
        esc(repo)
    )
}

pub fn spaces(spaces: &[Membership], can_connect: bool) -> String {
    if spaces.is_empty() {
        return if can_connect {
            "You have no spaces yet. Send /connect to connect your GitHub repository.\n\n\
             /guide — what you need for that"
        } else {
            "You have no spaces yet. To get into one, open an invite link from its owner."
        }
        .to_string();
    }
    let mut text = String::from("Your spaces:\n");
    for s in spaces {
        let name = esc(&s.name());
        text.push_str(&if s.is_owner() {
            format!("\n• <b>{name}</b> — owner")
        } else {
            format!("\n• <b>{name}</b> — member")
        });
        if s.disconnected {
            text.push_str("\ndisconnected");
            continue;
        }
        text.push_str(&format!("\n{}", esc(&s.pages_base_url)));
        if s.blocked {
            text.push_str("\n⛔ blocked");
        }
    }
    if can_connect {
        text.push_str("\n\n/connect — connect a repository");
    }
    text
}

/// Button text: plain text, not HTML.
pub fn leave_button(repo: &str) -> String {
    format!("Leave {repo}")
}

pub const LEAVE_CONFIRM_BUTTON: &str = "Yes, leave";
pub const LEFT: &str = "You have left the space.";

pub fn leave_confirm(repo: &str, pages: i64) -> String {
    let mut text = format!(
        "Leave <b>{}</b>? You will not be able to publish there until the owner invites you again. \
         Your drafts for this space will be deleted.",
        esc(repo)
    );
    if pages > 0 {
        text.push_str(&format!(
            "\n\n⚠️ You have {} there. They stay online, and only the owner will be able to change \
             them. To take them down, delete them first: /list.",
            count(pages, Noun::Page)
        ));
    }
    text
}

/// To the owner.
pub fn member_left(name: &str, space: &str) -> String {
    format!(
        "ℹ️ {} has left <b>{}</b>. Their pages stay online.",
        esc(name),
        esc(space)
    )
}

/// Button text: plain text, not HTML.
pub fn disconnect_button(repo: &str) -> String {
    format!("Disconnect {repo}")
}

pub fn disconnect_confirm(repo: &str) -> String {
    format!(
        "Disconnect <b>{}</b>? Nobody will be able to publish or delete pages through the bot. The \
         site stays online, and I will remember pages and members in case you connect it again.\n\n\
         To take away my access completely, also remove the GitHub App in the repository's settings.",
        esc(repo)
    )
}

// --- Blocks --------------------------------------------------------------

pub fn blocked_person() -> String {
    format!(
        "⛔ Your access to this bot is closed.\n\nQuestions: {CONTACT}\n/forget_me — delete your data"
    )
}

pub const BLOCKED_BUTTON: &str = "Your access to this bot is closed.";
pub const SPACE_BLOCKED_BUTTON: &str = "This space is blocked: nothing can be published there.";

pub fn space_blocked(space: &str) -> String {
    format!(
        "⛔ <b>{}</b> is blocked: publishing and invites are stopped. You can still delete pages, \
         see /list.\n\nQuestions: {CONTACT}",
        esc(space)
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
            bullets(spaces)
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
pub fn privacy() -> String {
    format!(
        "<b>What I store</b>\n\
         • your Telegram ID, name and username\n\
         • your spaces and their members, pages (title, address, author) and a log of publications. When a repository is connected and on /index I also read which pages it has\n\
         • the ID of the GitHub account that you connected\n\
         • a file that you sent, until you publish it or for about an hour\n\n\
         I do not store other messages, GitHub passwords or tokens. Published pages are in the \
         space's GitHub repository, without your Telegram ID and name.\n\n\
         /forget_me — delete your data\n\
         <a href=\"{PRIVACY_URL}\">Full text</a>\n\
         Questions about data and blocks: {CONTACT}"
    )
}

pub const FORGET_CONFIRM_BUTTON: &str = "Yes, delete my data";
pub const FORGET_CANCELLED: &str = "Nothing was deleted.";
pub const NOTHING_TO_FORGET: &str = "I have no data about you. See /privacy.";
/// An alert, at most 200 characters.
pub const FORGET_BUSY: &str =
    "A page of yours or in your space is being published or deleted right \
     now. Try again in about 10 minutes. Nothing was deleted.";

pub fn forget_confirm(data: &PersonalData, installations_url: &str) -> String {
    let mut text = String::from(
        "<b>Delete your data from the bot?</b> This cannot be undone.\n\n\
         I will delete your name, username and Telegram ID, your place in all spaces, drafts and \
         the log of your publications.",
    );
    if !data.spaces.is_empty() {
        text.push_str(&format!(
            "\n\nYour spaces will be deleted from the bot for everyone, with their members, invites \
             and lists of pages:{}",
            bullets(&data.spaces)
        ));
    }
    if data.pages_elsewhere > 0 {
        text.push_str(&format!(
            "\n\n⚠️ You have {} in other people's spaces. They stay online and will belong to the \
             space's owner. To take them down, delete them first: /list.",
            count(data.pages_elsewhere, Noun::Page)
        ));
    }
    text.push_str(
        "\n\n<b>What stays:</b>\n\
         • repositories, sites, pull requests and git history on GitHub. Your Telegram ID and name \
         are not there\n",
    );
    if !data.spaces.is_empty() {
        text.push_str(&format!(
            "• my access to your repositories: take it away <a href=\"{}\">on GitHub</a>\n",
            esc(installations_url)
        ));
    }
    text.push_str(
        "• messages in Telegram, also those that others have received\n\
         • your Telegram ID in the server's logs, for 30 days\n\
         • the database's history, for 6 hours\n\
         • if you are blocked: the IDs of what is blocked\n\
         • when you sent /connect, for an hour",
    );
    text
}

pub fn forgotten(installations_url: &str) -> String {
    format!(
        "✅ Your data is deleted.\n\nIf you have connected repositories, take my access to them away \
         <a href=\"{}\">on GitHub</a>.",
        esc(installations_url)
    )
}

/// To the members of a space whose owner has deleted their data. Does not say so.
pub fn space_closed(space: &str) -> String {
    format!(
        "ℹ️ The space <b>{}</b> is closed. You cannot publish or delete pages there through the bot \
         anymore. The published pages stay online.",
        esc(space)
    )
}

/// To the owner of a space with pages of somebody who has deleted their data.
pub fn pages_are_yours(space: &str, pages: i64) -> String {
    format!(
        "ℹ️ An author in <b>{}</b> has deleted their data from the bot. What they published is \
         yours now: {}. See /list.",
        esc(space),
        count(pages, Noun::Page)
    )
}

// --- Web pages of /connect: (title, HTML body) ---------------------------

/// The GitHub account that has signed in is blocked.
pub fn web_github_blocked() -> (&'static str, String) {
    let body = format!(
        "<p>Repositories cannot be connected with this GitHub account. Nothing was connected.</p>\
         <p>Questions: {CONTACT}</p>"
    );
    ("This GitHub account is blocked", body)
}

pub const WEB_EXPIRED: (&str, &str) = (
    "This link does not work",
    "<p>It has expired, was already used, or was opened in another browser.</p>\
     <p>Go back to Telegram and send /connect to the bot. Nothing was connected.</p>",
);
pub const WEB_CANCELLED: (&str, &str) = (
    "Cancelled",
    "<p>You did not sign in to GitHub, so nothing was connected. To try again, send /connect to \
     the bot.</p>",
);
pub const WEB_FAILED: (&str, &str) = (
    "Something went wrong",
    "<p>The repository was not connected. Go back to Telegram and send /connect to the bot \
     again.</p>",
);

/// How the pages name a Telegram account. A username is unique, a display name can be
/// anything, so it is shown together with the id. Plain text, not HTML.
pub fn account(username: Option<&str>, first_name: &str, tg_id: i64) -> String {
    match username {
        Some(u) => format!("@{u}"),
        None => format!("{first_name} (Telegram ID {tg_id})"),
    }
}

/// The code to send to the bot after the sign-in.
pub fn web_code(account: &str, code: &str, bot_username: &str) -> (&'static str, String) {
    let body = format!(
        "<p>Send this code to the bot from the Telegram account <b>{}</b>:</p>\
         <p class=\"account code\">{code}</p>\
         <p><a class=\"button\" href=\"https://t.me/{bot}?start={code}\">Send it in Telegram</a></p>\
         <p>Or type it into the chat with @{bot}. It works for 15 minutes.</p>\
         <p><b>Do not forward this code to anyone.</b> Whoever asks for it wants access to your \
         repository. If this is not your Telegram account, close the page.</p>",
        esc(account),
        bot = esc(bot_username),
    );
    ("One more step: the code", body)
}

pub fn web_confirm(account: &str, link: &str) -> (&'static str, String) {
    let body = format!(
        "<p>Pages from this Telegram account will be published to your GitHub repository:</p>\
         <p class=\"account\">{}</p>\
         <p>Continue only if this is you and you have just sent /connect to the bot. If someone \
         sent you this link, close the page.</p>\
         <form method=\"post\" action=\"/github/connect\">\
         <input type=\"hidden\" name=\"t\" value=\"{}\">\
         <button class=\"button\">It's me, continue to GitHub</button></form>\
         <p class=\"note\">Next, GitHub asks you to sign in and to choose repositories for the \
         bot. Then you will see a code to send to the bot. \
         <a href=\"{PRIVACY_URL}\">What the bot stores</a></p>",
        esc(account),
        esc(link)
    );
    ("Connect GitHub to Telegram", body)
}

/// `skipped` has the repositories the App can access: name, whether the user
/// administers it.
pub fn web_nothing_to_connect(
    skipped: &[(String, bool)],
    install_url: &str,
) -> (&'static str, String) {
    let mut body = String::from(
        "<p>The bot sees no new repository of yours. Give it access to one made from the \
         template.</p>",
    );
    if !skipped.is_empty() {
        body.push_str("<ul>");
        for (name, admin) in skipped.iter().take(10) {
            body.push_str(&if *admin {
                format!("<li>{} — already connected</li>", esc(name))
            } else {
                format!("<li>{} — you are not its administrator</li>", esc(name))
            });
        }
        body.push_str("</ul>");
    }
    body.push_str(&format!(
        "<p><a class=\"button\" href=\"{}\">Choose repositories on GitHub</a></p>",
        esc(install_url)
    ));
    ("No repository to connect", body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_MAX_HTML_BYTES;

    #[test]
    fn values_are_escaped() {
        let evil = "<b>&</b>";
        for text in [
            invite_joined(evil, evil),
            choose_space_for(evil),
            connected(evil, evil, false, evil),
            choose_repo(false, evil),
            connect_no_pages(evil),
            connect_no_workflow(evil),
            connect_taken(evil),
            connect_failed(evil),
            space_taken_over(evil),
            space_lost(evil),
            space_lost_owner(evil),
            too_many_spaces(evil, 5),
            connect_blocked(evil),
            space_blocked(evil),
            block_not_found(evil),
            several_people(&[Person {
                tg_id: 1,
                username: None,
                first_name: evil.into(),
            }]),
            block_person_confirm(evil, &[]),
            block_person_confirm("x", &[evil.into()]),
            block_space_confirm(evil, "x"),
            block_unknown_repo_confirm(evil, "x", 1, true),
            block_unknown_repo_confirm("x", evil, 1, false),
            block_repo_id_confirm(evil),
            block_github_confirm(evil),
            github_silent(evil, "o", "r"),
            repo_not_found(evil, "o", "r"),
            block_space_confirm("x", evil),
            blocked(evil),
            unblocked(evil),
            not_blocked(evil),
            still_blocked(evil),
            space_closed(evil),
            pages_are_yours(evil, 1),
            disconnect_confirm(evil),
            web_confirm(&account(Some(evil), "", 1), "t").1,
            web_confirm(&account(None, evil, 1), "t").1,
            web_code(evil, "123456", "bot").1,
            space_lost_admin(evil),
            web_nothing_to_connect(&[(evil.into(), true)], "https://x").1,
            member_joined(evil, evil),
            member_left(evil, evil),
            leave_confirm(evil, 1),
            ask_for_replacement(evil),
            synced(evil, &Report::default()),
            was_not_in_repo(evil, true),
            remove_member_confirm(evil, evil),
            members_line(evil, false),
            publish_cancelled(evil),
            deployed(evil, evil, Some(evil)),
            pages_header(evil, true, 1),
            pages_header(evil, false, 1),
            no_pages(evil, true),
            no_pages(evil, false),
            pages_line(1, evil, evil, false, Some(evil)),
            page_not_found(evil),
            delete_confirm(None, evil, evil),
            delete_cancelled(evil),
            deleting(evil),
            deleted(evil),
            superseded(evil),
            waiting_for_removal(evil, evil),
            removal_timeout(evil, evil, evil),
            pages_line(1, evil, evil, true, None),
            member_published(evil, true, evil, evil, false),
            slug_problem(&SlugProblem::Reserved(evil.into())),
        ] {
            assert!(!text.contains("<b>&</b>"), "{text}");
            assert!(text.contains("&lt;b&gt;&amp;&lt;/b&gt;"), "{text}");
        }
    }

    #[test]
    fn numbers_have_their_nouns() {
        assert_eq!(count(1, Noun::Page), "1 page");
        for n in [0, 2, 11, 21] {
            assert_eq!(count(n, Noun::Page), format!("{n} pages"));
        }
        assert_eq!(
            sync_too_soon(1),
            "I compare the list at most once a minute. Try again in 1 second."
        );
        assert!(synced("s", &Report::default()).contains("In the repository: 0 pages"));
    }

    /// Telegram cuts nothing, it refuses.
    #[test]
    fn long_texts_fit() {
        let text = guide(DEFAULT_MAX_HTML_BYTES, true);
        assert!(text.chars().count() < 4096);
        for alert in [
            rate_limited(1000),
            too_many_pages(100_000),
            sync_too_soon(60),
            sync_running(120),
            FORGET_BUSY.into(),
            STALE_DRAFT.into(),
            ADDRESS_UNCHECKED.into(),
            ADDRESS_TAKEN_NOW.into(),
            SLUG_TAKEN.into(),
            SPACE_BLOCKED_BUTTON.into(),
            CANNOT_REPLACE.into(),
        ] {
            assert!(alert.chars().count() <= 200, "{alert}");
        }
    }

    /// One menu for everyone, so nothing in it tells about the administrator.
    #[test]
    fn the_menu_has_only_what_people_need() {
        let menu: Vec<_> = COMMANDS.iter().map(|(name, _)| *name).collect();
        for hidden in ["start", "delete", "block", "unblock", "blocked"] {
            assert!(!menu.contains(&hidden), "{hidden}");
        }
        let all = help(true, true);
        for name in &menu {
            assert!(all.contains(&format!("\n/{name}")), "{name}");
        }
        assert!(all.contains("\n/delete address"));
        assert!(!all.contains("block"), "{all}");
        for (command, owner, creator) in [
            ("/invite", true, false),
            ("/members", true, false),
            ("/index", true, false),
            ("/connect", false, true),
        ] {
            assert!(!help(false, false).contains(command), "{command}");
            assert!(help(owner, creator).contains(command), "{command}");
        }
    }

    /// The template's README has the same prompt, with the default size.
    #[test]
    fn the_prompt_is_the_same_everywhere() {
        let prompt = prompt(DEFAULT_MAX_HTML_BYTES);
        assert!(prompt.contains("- Keep the file under 5 MB.\n"));
        let readme = include_str!("../../../template/README.md");
        assert!(readme.contains(&format!("```text\n{prompt}\n```")));
        assert!(readme.contains(PROMPT_NOTE));
        let guide_text = guide(DEFAULT_MAX_HTML_BYTES, false);
        assert!(guide_text.contains(&esc(&prompt)) && guide_text.contains(PROMPT_NOTE));
        // The bot names the size that it really takes.
        assert!(guide(1024 * 1024, false).contains("under 1 MB."));
    }

    /// Whatever the style is, these have to be said.
    #[test]
    fn warnings_and_questions_stay() {
        let draft = |replaces, target, repo_visibility| {
            preview(&Preview {
                notice: None,
                replaces,
                title: "T",
                description: None,
                url: "https://o.github.io/r/x/",
                listed: true,
                file_name: "t.html",
                size_bytes: 1,
                warnings: &[],
                target,
                repo_visibility,
            })
        };
        let data = PersonalData {
            spaces: vec!["o/r".into()],
            pages_elsewhere: 2,
        };
        for (text, part) in [
            (
                draft(None, Target::New, Some(RepoVisibility::Public)),
                "anyone can find this page in its file list",
            ),
            (
                draft(Some("Old"), Target::Replace, None),
                "previous version stays in the repository's git history",
            ),
            (
                draft(None, Target::Overwrite, None),
                "Someone else's page is published",
            ),
            (
                draft(None, Target::OverwriteUnknown, None),
                "stays in the git history",
            ),
            (
                delete_confirm(None, "T", "u"),
                "it stays in the repository's git history",
            ),
            (deleted("T"), "stays in the repository's git history"),
            (CODE_FOREIGN.into(), "they may be trying to deceive you"),
            (CODE_FOREIGN.into(), "Do not send it to anyone"),
            (connect_intro(), "do not forward it"),
            (web_code("a", "1", "b").1, "Do not forward this code"),
            (web_confirm("a", "l").1, "close the page"),
            (disconnect_confirm("o/r"), "also remove the GitHub App"),
            (remove_member_confirm("M", "o/r"), "Remove M from"),
            (leave_confirm("o/r", 2), "You have 2 pages there"),
            (block_person_confirm("M", &[]), "Block <b>M</b>?"),
            (
                block_space_confirm("o/r", "M"),
                "Published pages stay online",
            ),
            (forget_confirm(&data, "u"), "This cannot be undone"),
            (forget_confirm(&data, "u"), "You have 2 pages in other"),
            (
                forget_confirm(&data, "u"),
                "deleted from the bot for everyone",
            ),
            (guide(1, false), "Pages are public"),
        ] {
            assert!(text.contains(part), "{part:?} is not in {text}");
        }
        for button in [
            DELETE_CONFIRM_BUTTON,
            DISCONNECT_CONFIRM_BUTTON,
            REMOVE_CONFIRM_BUTTON,
            LEAVE_CONFIRM_BUTTON,
            BLOCK_CONFIRM_BUTTON,
            FORGET_CONFIRM_BUTTON,
            &sync_remove_button(4),
        ] {
            assert!(button.starts_with("Yes, "), "{button}");
        }
    }

    /// People see one word for it.
    #[test]
    fn people_do_not_see_slugs() {
        let texts = [
            help(true, true),
            guide(1, true),
            ask_slug(60, "x"),
            slug_problem(&SlugProblem::Empty),
            slug_problem(&SlugProblem::Reserved("p".into())),
            CHANGE_SLUG_BUTTON.into(),
            SLUG_TAKEN.into(),
            DELETE_USAGE.into(),
        ];
        for text in texts {
            assert!(!text.to_lowercase().contains("slug"), "{text}");
        }
    }

    #[test]
    fn file_problem_texts() {
        assert_eq!(
            file_problem(&FileProblem::TooLarge {
                max_bytes: 5 * 1024 * 1024
            }),
            "❌ The file is too large: the maximum is 5 MB. Make it smaller and send it again."
        );
        // Telegram HTML must not see raw angle brackets.
        assert!(!file_problem(&FileProblem::NotHtml).contains('<'));
    }

    #[test]
    fn display_name_variants() {
        assert_eq!(display_name("Anna", Some("anna"), 1), "Anna (@anna)");
        assert_eq!(display_name("", None, 7), "id7");
    }

    #[test]
    fn preview_warns_about_a_public_repository() {
        let text = |repo_visibility| {
            preview(&Preview {
                notice: None,
                replaces: None,
                title: "T",
                description: None,
                url: "https://o.github.io/r/p/x/",
                listed: false,
                file_name: "t.html",
                size_bytes: 1,
                warnings: &[],
                target: Target::New,
                repo_visibility,
            })
        };
        assert!(text(Some(RepoVisibility::Public)).contains("repository is public"));
        assert!(text(Some(RepoVisibility::Unknown)).contains("could not check"));
        assert!(!text(Some(RepoVisibility::Private)).contains("⚠️"));
        assert!(!text(None).contains("⚠️"));
    }

    #[test]
    fn preview_mentions_target_and_warnings() {
        let p = Preview {
            notice: Some(PUBLISH_FAILED),
            replaces: None,
            title: "T",
            description: None,
            url: "https://o.github.io/r/t/",
            listed: true,
            file_name: "t.html",
            size_bytes: 1500,
            warnings: &[Warning::WindowClaude],
            target: Target::Blocked,
            repo_visibility: None,
        };
        let text = preview(&p);
        assert!(text.starts_with(PUBLISH_FAILED));
        assert!(text.contains("2 KB"));
        assert!(text.contains("window.claude"));
        assert!(text.contains("⛔"));
        assert_eq!(publish_button(Target::Blocked), None);
    }
}
