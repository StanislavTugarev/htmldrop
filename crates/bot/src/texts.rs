//! Every user-facing text of the bot, in one place. Translating the bot means
//! replacing this module.
//!
//! Messages are Telegram HTML. Functions take raw values and escape them
//! themselves, so handlers never build markup.

use chrono::{DateTime, Utc};
use site::escape_html as esc;

use crate::github::RepoVisibility;
use crate::page::{FileProblem, SlugProblem, Warning};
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
];

pub fn help(is_owner: bool) -> String {
    let mut text = String::from(
        "I publish HTML pages to GitHub Pages.\n\n\
         Send an .html file as a document. I will show a preview, and after you press “Publish” \
         I will put the page online and send you a link once it opens.\n\n\
         /list — published pages\n\
         /delete slug — delete a page\n\
         /help — this message",
    );
    if is_owner {
        text.push_str(
            "\n/invite — invite a member (a one-time link, valid for 7 days)\
             \n/invite 5 — a link for 5 uses\
             \n/members — space members",
        );
    }
    text
}

pub fn greeting(space: &str, site_url: &str, is_owner: bool) -> String {
    format!(
        "Hi! You are in the space <b>{}</b>.\nSite: {}\n\n{}",
        esc(space),
        esc(site_url),
        help(is_owner)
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

// --- Invites -------------------------------------------------------------

pub const INVITE_INVALID: &str = "This invite is not valid: it has expired or has no uses left. \
     Ask the space owner for a new one.";

pub fn invite_already_member(space: &str) -> String {
    format!(
        "You are already a member of <b>{}</b>. See /help.",
        esc(space)
    )
}

pub fn invite_joined(space: &str, site_url: &str, is_owner: bool) -> String {
    format!(
        "Done! You were added to the space <b>{}</b>.\nSite: {}\n\n{}",
        esc(space),
        esc(site_url),
        help(is_owner)
    )
}

/// To the owner when someone accepts an invite.
pub fn member_joined(name: &str, space: &str) -> String {
    format!("{} joined <b>{}</b>.", esc(name), esc(space))
}

pub fn invite_usage(max_uses_limit: i32) -> String {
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
    format!("\n• {}{}", esc(name), role)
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
        Target::New => {}
        Target::Update => {
            text.push_str("\nℹ️ You already have a page at this address. It will be updated.")
        }
        Target::Overwrite => text.push_str(
            "\n⚠️ Someone else's page is published at this address. As the space owner you can overwrite it.",
        ),
        Target::Blocked => text.push_str(
            "\n⛔ This address is taken by someone else's page. Press “Change slug” and pick another one.",
        ),
    }
    text
}

/// Main button of the preview; `None` when publishing is not allowed.
pub fn publish_button(target: Target) -> Option<&'static str> {
    match target {
        Target::New => Some("Publish"),
        Target::Update => Some("Update existing"),
        Target::Overwrite => Some("Overwrite"),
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
    "This draft has expired or is already published. Send the file again.";
pub const PUBLISH_FAILED: &str =
    "❌ Could not publish: GitHub returned an error. Please try again a bit later.";
pub const ALREADY_PUBLISHING: &str = "Already publishing.";
pub const SLUG_TAKEN: &str = "This address is taken by someone else's page. Change the slug.";

pub fn rate_limited(limit: u32) -> String {
    format!("At most {limit} publications per hour. Please try again later.")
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
