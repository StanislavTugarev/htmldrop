//! Every user-facing text of the bot, in one place. Translating the bot means
//! replacing this module.
//!
//! Messages are Telegram HTML. Functions take raw values and escape them
//! themselves, so handlers never build markup.

use chrono::{DateTime, Utc};
use site::escape_html as esc;

use crate::db::{Membership, Person, PersonalData};
use crate::github::RepoVisibility;
use crate::page::{FileProblem, SlugProblem, Warning};
use crate::sync::Report;
use crate::upload::Target;

// --- General -------------------------------------------------------------

pub const ACCESS_DENIED: &str = "This bot is by invitation only.";
pub const OWNER_ONLY: &str = "Only the space owner can do this.";
pub const SOMETHING_WRONG: &str = "Something went wrong. Please try again a bit later.";
pub const UNKNOWN_COMMAND: &str = "I don't know this command. See /help for the list.";
pub const CANCEL_BUTTON: &str = "Cancel";

/// Bot menu: command and description.
pub const COMMANDS: &[(&str, &str)] = &[
    ("start", "Start"),
    ("help", "What the bot can do"),
    ("list", "Published pages"),
    ("delete", "Delete a page"),
    ("invite", "Invite a member (owner)"),
    ("members", "Space members (owner)"),
    ("index", "Compare the list with the repository (owner)"),
    ("spaces", "Your spaces"),
    ("connect", "Connect your repository"),
    ("privacy", "What the bot stores"),
    ("forget_me", "Delete your data"),
];

/// Where to write about data and blocks.
const CONTACT: &str = "clanker.junker@gmail.com";
const PRIVACY_URL: &str = "https://github.com/StanislavTugarev/htmldrop/blob/main/PRIVACY.md";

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
         Send an .html file as a document. I will show a preview, and after you press “Publish” \
         I will put the page online and send you a link once it opens.\n\n\
         /list — published pages\n\
         /delete slug — delete a page\n\
         /spaces — your spaces\n\
         /privacy — what I store\n\
         /forget_me — delete your data\n\
         /help — this message",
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
    text
}

pub fn greeting(spaces: &[Membership], is_owner: bool, can_connect: bool) -> String {
    let mut text = match spaces {
        [_] => String::from("Hi! You are in the space"),
        _ => String::from("Hi! Your spaces:"),
    };
    for s in spaces {
        let separator = if spaces.len() == 1 { " " } else { "\n• " };
        text.push_str(&format!(
            "{separator}<b>{}</b>\nSite: {}",
            esc(&s.name()),
            esc(&s.pages_base_url)
        ));
    }
    format!("{text}\n\n{}", help(is_owner, can_connect))
}

pub const CHOOSE_SPACE: &str = "Which space?";
/// For a button of a space that is disconnected or that the user has left.
pub const SPACE_UNAVAILABLE: &str = "This space is not available to you anymore.";

/// To someone who has no connected space.
pub fn no_spaces(can_connect: bool) -> String {
    if can_connect {
        format!(
            "Hi! I publish HTML pages to GitHub Pages, in your own repository.\n\n\
             1. Create a repository from the template: {TEMPLATE_URL}\n\
             2. In its Settings → Pages set Source to “GitHub Actions”.\n\
             3. Send /connect.\n\n\
             /spaces — your spaces"
        )
    } else {
        "Your space is disconnected from the bot. Its owner can connect it again with /connect. \
         See /spaces."
            .to_string()
    }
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

// --- Invites -------------------------------------------------------------

pub const INVITE_INVALID: &str = "This invite is not valid: it has expired or has no uses left. \
     Ask the space owner for a new one.";

pub const SPACE_FULL: &str = "This space has no room for more members. Ask its owner to remove \
     somebody, then open the link again: it still works.";

pub const INVITE_FAILED: &str =
    "❌ Could not create an invite: GitHub returned an error. Please try again a bit later.";

pub fn invite_already_member(space: &str) -> String {
    format!(
        "You are already a member of <b>{}</b>. See /help.",
        esc(space)
    )
}

pub fn invite_joined(space: &str, site_url: &str) -> String {
    format!(
        "Done! You were added to the space <b>{}</b>.\nSite: {}\n\n{}",
        esc(space),
        esc(site_url),
        help(false, false)
    )
}

/// To the owner when someone accepts an invite.
pub fn member_joined(name: &str, space: &str) -> String {
    format!("{} joined <b>{}</b>.", esc(name), esc(space))
}

pub fn invite_usage(max_uses_limit: u32) -> String {
    format!(
        "Usage: /invite or /invite N, where N is the number of uses from 1 to {max_uses_limit}."
    )
}

pub fn invite_created(space: &str, max_uses: i32, expires_at: DateTime<Utc>, link: &str) -> String {
    format!(
        "Invite to <b>{}</b>\nUses: {}\nValid until: {}\n\n{}",
        esc(space),
        max_uses,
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
    let role = if is_owner { " — owner" } else { "" };
    // The list of a full space has to fit into one message.
    let name: String = name.chars().take(70).collect();
    format!("\n• {}{}", esc(&name), role)
}

/// Button text: plain text, not HTML.
pub fn remove_member_button(name: &str) -> String {
    format!("Remove {name}")
}

pub fn remove_member_confirm(name: &str, space: &str) -> String {
    format!(
        "Remove {} from <b>{}</b>? They will no longer be able to publish.",
        esc(name),
        esc(space)
    )
}

// --- Upload and preview --------------------------------------------------

pub fn choose_space_for(title: &str) -> String {
    format!("Which space should “{}” go to?", esc(title))
}

pub const NOT_HTML_FILE: &str =
    "I only publish HTML files (.html or .htm). Send the page as a document.";
/// Title for a page with neither `<title>` nor a usable file name.
pub const UNTITLED: &str = "Untitled";

pub fn file_problem(p: &FileProblem) -> String {
    match p {
        FileProblem::TooLarge { max_bytes } => format!(
            "The file is too large: the maximum is {} MB.",
            (*max_bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0
        ),
        FileProblem::NotUtf8 => {
            "The file is not in UTF-8. Save it as UTF-8 and send it again.".to_string()
        }
        FileProblem::NotHtml => {
            "This does not look like an HTML page: there is neither &lt;!doctype html&gt; nor &lt;html&gt;."
                .to_string()
        }
    }
}

pub fn warning(w: &Warning) -> &'static str {
    match w {
        Warning::WindowClaude => {
            "The page calls window.claude, an API that exists only inside Claude. \
             This part of the page may not work on GitHub Pages."
        }
    }
}

pub fn slug_problem(p: &SlugProblem) -> String {
    match p {
        SlugProblem::Empty => {
            "The slug must contain letters or digits. Send another one.".to_string()
        }
        SlugProblem::Reserved(slug) => format!(
            "The slug “{}” is reserved: unlisted pages live under it. Send another one.",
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
            "🔁 <b>This replaces the page “{}”</b>\n{}\n\nThe previous version stays in the \
             repository's git history.\n\nNew version:\n",
            esc(old),
            esc(p.url)
        ));
    }
    text.push_str(&format!("📄 <b>{}</b>\n", esc(p.title)));
    match p.description {
        Some(d) => text.push_str(&format!("{}\n", esc(d))),
        None => text.push_str("<i>No description</i>\n"),
    }
    text.push_str(&format!(
        "\nAddress: {}\nVisibility: {}\nFile: {}, {} KB\n",
        esc(p.url),
        if p.listed {
            "shown in the navigator"
        } else {
            "unlisted (by link only, not in the navigator)"
        },
        esc(p.file_name),
        p.size_bytes.div_ceil(1024)
    ));
    for w in p.warnings {
        text.push_str(&format!("\n⚠️ {}", warning(w)));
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
            "\n⛔ This address is taken by someone else's page. Press “Change slug” and pick another one.",
        ),
        Target::Unchecked => text.push_str(
            "\n⛔ GitHub did not answer, so I do not know whether this address is free. I publish \
             only after checking it.",
        ),
    }
    text
}

/// Main button of the preview; `None` when another address is needed.
pub fn publish_button(target: Target) -> Option<&'static str> {
    match target {
        Target::New => Some("Publish"),
        Target::Update => Some("Update existing"),
        Target::Overwrite | Target::OverwriteUnknown => Some("Overwrite"),
        Target::Unchecked => Some("Check again"),
        Target::Replace => Some("Replace the page"),
        Target::Blocked => None,
    }
}

pub const CHANGE_SLUG_BUTTON: &str = "Change slug";

pub fn visibility_button(listed: bool) -> &'static str {
    if listed {
        "Make unlisted"
    } else {
        "Make listed"
    }
}

pub fn ask_slug(max_len: usize, current: &str) -> String {
    format!(
        "Send a new slug for the page: Latin letters, digits and hyphens, up to {max_len} characters. \
         Other alphabets are transliterated.\nCurrent: <code>{}</code>",
        esc(current)
    )
}

pub fn publish_cancelled(title: &str) -> String {
    format!("Publishing “{}” was cancelled.", esc(title))
}

// --- Publishing ----------------------------------------------------------

pub const STALE_DRAFT: &str =
    "This draft has expired, is already published or gave way to newer ones. Send the file again.";
pub const NO_ROOM_FOR_DRAFTS: &str =
    "I have too many files waiting to be published right now. Please try again later.";
pub const PUBLISH_FAILED: &str =
    "❌ Could not publish: GitHub returned an error. Please try again a bit later.";
pub const ALREADY_PUBLISHING: &str = "Already publishing.";
pub const SLUG_TAKEN: &str = "This address is taken by someone else's page. Change the slug.";

pub const ADDRESS_TAKEN_NOW: &str =
    "There is already a page at this address. Nothing was published.";
pub const ADDRESS_UNCHECKED: &str =
    "GitHub did not answer, so I could not check the address. Nothing was published.";

pub fn rate_limited(limit: u32) -> String {
    format!("At most {limit} publications per hour. Please try again later.")
}

pub fn too_many_pages(limit: u32) -> String {
    format!("The space has {limit} pages, which is the limit. Delete one first: /list.")
}

pub fn publishing(title: &str) -> String {
    format!("⏳ Publishing “{}”…", esc(title))
}

pub fn waiting_for_deploy(title: &str, url: &str) -> String {
    format!(
        "✅ “{}” is published, waiting for the GitHub Pages deploy…\n{}",
        esc(title),
        esc(url)
    )
}

/// `navigator_url` is `None` for unlisted pages.
pub fn deployed(title: &str, url: &str, navigator_url: Option<&str>) -> String {
    let navigator = match navigator_url {
        Some(n) => format!("Navigator: {}", esc(n)),
        None => "The page is not shown in the navigator: it is available by link only.".to_string(),
    };
    format!(
        "🎉 Done: <a href=\"{url}\">{}</a>\n{url}\n\n{navigator}",
        esc(title),
        url = esc(url)
    )
}

pub fn deploy_timeout(pr_number: Option<i32>, actions_url: &str, url: &str) -> String {
    let pr = pr_number.map_or("The PR".to_string(), |n| format!("PR #{n}"));
    format!(
        "⚠️ {pr} is merged, but the deploy was not confirmed within 10 minutes. \
         Check the Actions tab: {}\n\nPage address: {}",
        esc(actions_url),
        esc(url)
    )
}

// --- Managing pages ------------------------------------------------------

pub const OPEN_BUTTON: &str = "Open";
pub const TAKE_DOWN_BUTTON: &str = "Take down";
pub const PREVIOUS_BUTTON: &str = "← Previous";
pub const NEXT_BUTTON: &str = "Next →";
pub const DELETE_CONFIRM_BUTTON: &str = "Yes, delete";
pub const DELETE_USAGE: &str =
    "Usage: /delete slug, or the id of an unlisted page. See /list for your pages.";
/// The deploy of this change was not confirmed, but a newer one has been merged.
pub fn superseded(title: &str) -> String {
    format!(
        "☑️ “{}”: this change was merged and then replaced by a newer one.",
        esc(title)
    )
}

pub const DELETE_FAILED: &str =
    "❌ Could not delete: GitHub returned an error. Please try again a bit later.";
pub const ALREADY_DELETING: &str = "This page is already being deleted.";
pub const PAGE_GONE: &str = "This page is already deleted.";
pub const CANNOT_DELETE: &str = "Only the page's author or the space owner can delete it.";

pub fn no_pages(is_owner: bool) -> String {
    let whose = if is_owner {
        "There are no pages in this space yet."
    } else {
        "You have no pages in this space yet."
    };
    format!("{whose} Send an .html file to publish one.")
}

pub fn pages_header(space: &str, is_owner: bool, total: i64) -> String {
    let what = if is_owner { "Pages" } else { "Your pages" };
    format!("{what} in <b>{}</b>, {total} total:\n", esc(space))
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

pub const REPLACE_CANCELLED: &str = "OK, the page stays as it is.";
pub const CANNOT_REPLACE: &str = "Only the page's author or the space owner can replace it.";
pub const PAGE_NOT_IN_REPO: &str = "This page is not in the repository anymore.";

/// `reason` is one of the texts above, without HTML.
pub fn not_replaced(reason: &str) -> String {
    format!("❌ {reason} Nothing was published.")
}

// --- Comparing the list with the repository ------------------------------

pub const SYNCING: &str = "⏳ Comparing the list of pages with the repository…";
pub const SYNC_FAILED: &str =
    "⚠️ I could not compare the list with the repository: GitHub did not \
     answer. Nothing was changed. Send /index again in a minute.";
pub const SYNC_FAILED_AFTER_CONNECT: &str = "⚠️ The repository is connected, but I could not read \
     which pages it already has: GitHub did not answer. Send /index later.";
pub const SYNC_KEPT: &str = "OK, the list stays as it is.";
pub const SYNC_KEEP_BUTTON: &str = "Keep them";
pub const SHOW_LIST_BUTTON: &str = "Show the list";

pub fn sync_running(seconds: i64) -> String {
    format!(
        "I am already comparing the list with the repository. If there is no result in {seconds} \
         seconds, send /index again."
    )
}

/// Also an alert: plain text.
pub fn sync_too_soon(seconds: i64) -> String {
    format!("I compare the list at most once a minute. Try again in {seconds} seconds.")
}

pub fn sync_remove_button(pages: usize) -> String {
    format!("Remove {pages} from the list")
}

pub fn synced(space: &str, r: &Report) -> String {
    let mut text = format!(
        "🔄 <b>{}</b>, pages in the repository: {}.",
        esc(space),
        r.found
    );
    let mut parts = Vec::new();
    for (n, what) in [
        (r.done.added, "added"),
        (r.done.removed, "removed"),
        (r.done.renamed, "renamed"),
        (
            r.skipped,
            "skipped (the folder's name cannot be an address)",
        ),
    ] {
        if n > 0 {
            parts.push(format!("{what}: {n}"));
        }
    }
    if !parts.is_empty() {
        text.push_str(&format!("\n\nThe list — {}.", parts.join(", ")));
    }
    if r.recent > 0 {
        text.push_str(&format!(
            "\n\nNot checked: {}, published or deleted in the last 15 minutes.",
            r.recent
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
            r.over_limit
        ));
    }
    if r.ask_to_remove > 0 {
        text.push_str(&format!(
            "\n\n⚠️ {} pages of the list are not in the repository anymore. That is most of the list, \
             so I have not removed them. Should I? Files in the repository are not touched either way.",
            r.ask_to_remove
        ));
    }
    if r.unread > 0 {
        text.push_str(&format!(
            "\n\n⚠️ Not read: {}. I have left these pages as they are. Send /index again in a \
             minute.",
            r.unread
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
        "There is no page “{}” that you can delete. See /list.",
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
        "🗑 “{}” is deleted and no longer opens on the site.\n\n\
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
    format!(
        "{} {} {}: <b>{}</b>\n{}",
        esc(name),
        if updated { "updated" } else { "published" },
        if listed { "a page" } else { "an unlisted page" },
        esc(title),
        esc(url)
    )
}

// --- Connecting repositories ---------------------------------------------

const TEMPLATE_URL: &str = "https://github.com/StanislavTugarev/htmldrop-template";

pub const CONNECT_UNAVAILABLE: &str = "Connecting repositories is not open to you yet.";
pub const CONNECT_BUTTON: &str = "Continue in the browser";
pub const OPTION_EXPIRED: &str = "This choice has expired. Send /connect again.";
pub const DISCONNECTED: &str = "Disconnected.";
pub const DISCONNECT_CONFIRM_BUTTON: &str = "Yes, disconnect";

pub const CODE_EXPIRED: &str = "This code does not work: it has expired or was already used. Send \
     /connect to start again.";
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
        1 => "❌ This is not the code from the browser. You have one more try.".to_string(),
        n => format!("❌ This is not the code from the browser. You have {n} more tries."),
    }
}

pub fn connect_intro() -> String {
    format!(
        "Let's connect your GitHub repository.\n\n\
         You need a repository made from the template ({TEMPLATE_URL}), with Settings → Pages → \
         Source set to “GitHub Actions”. You have to be its administrator.\n\n\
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
         or /invite to add people."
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
         so nothing would put pages online. Create a repository from the template: {TEMPLATE_URL}",
        esc(repo)
    )
}

pub fn connect_failed(repo: &str) -> String {
    format!(
        "❌ Could not connect <b>{}</b>: GitHub returned an error. Send /connect and try again.",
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
    format!("At most {limit} attempts to connect per hour. Please try again later.")
}

pub fn too_many_spaces(repo: &str, limit: u32) -> String {
    format!(
        "❌ <b>{}</b> is not connected: you can have at most {limit} connected spaces. Disconnect \
         one in /spaces, then send /connect again.",
        esc(repo)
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
    let mut text = String::from(if spaces.is_empty() {
        "You have no spaces yet."
    } else {
        "Your spaces:\n"
    });
    for s in spaces {
        let role = if s.is_owner() { "owner" } else { "member" };
        let site = if s.disconnected {
            "disconnected".to_string()
        } else if s.blocked {
            format!("{}\n⛔ blocked", esc(&s.pages_base_url))
        } else {
            esc(&s.pages_base_url)
        };
        text.push_str(&format!("\n• <b>{}</b> — {role}\n{site}", esc(&s.name())));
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
    let pages = match pages {
        0 => String::new(),
        n => format!(
            "\n\n⚠️ Your pages there: {n}. They stay online, and only the owner will be able to \
             change them. To take them down, delete them first: /list."
        ),
    };
    format!(
        "Leave <b>{}</b>? You will not be able to publish there until the owner invites you again. \
         Your drafts for this space will be deleted.{pages}",
        esc(repo)
    )
}

/// To the owner.
pub fn member_left(name: &str, space: &str) -> String {
    format!(
        "{} has left <b>{}</b>. Their pages stay online.",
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
        "I don't know {}. A person can also be given by the Telegram ID.",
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
        "I have no space for {}, and GitHub did not answer. Try again later, or do it by hand.\n\n{}",
        esc(arg),
        how_to_find_ids(owner, name)
    )
}

pub fn repo_not_found(arg: &str, owner: &str, name: &str) -> String {
    format!(
        "I have no space for {}, and GitHub does not show such a repository: it is renamed, \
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
        "⛔ Blocked: <b>{}</b>\n\n/blocked — the whole list",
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
            "\n\n⚠️ Your pages in other people's spaces: {}. They stay online and will belong to the \
             space's owner. To take them down, delete them first: /list.",
            data.pages_elsewhere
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
        "ℹ️ An author in <b>{}</b> has deleted their data from the bot. Their pages are yours now: \
         {pages}. See /list.",
        esc(space)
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
            let why = if *admin {
                "already connected"
            } else {
                "you are not its administrator"
            };
            body.push_str(&format!("<li>{} — {why}</li>", esc(name)));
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
    fn file_problem_texts() {
        assert_eq!(
            file_problem(&FileProblem::TooLarge {
                max_bytes: 5 * 1024 * 1024
            }),
            "The file is too large: the maximum is 5 MB."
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
