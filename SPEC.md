# htmldrop — specification

## 1. What we are building

A Telegram bot that takes an `.html` file (usually AI-generated, for example by Claude) and publishes it to GitHub Pages: a commit in a separate branch → PR → automatic merge → Pages deploy → the bot sends a link once the page actually opens. The site root is a navigator page listing the published pages.

Key properties:

- **A space** is one GitHub repository with Pages. A space has an owner and members (a whitelist). Only members can publish.
- Anyone with the link can view pages, no GitHub account needed. Publishing through the bot does not need a GitHub account either: the bot makes the commits.
- **The bot and the content are separate.** The bot's code is this repository. The content lives in the space repository, created from a template (`template/` in this repo is the source, the public `htmldrop-template` repository is its copy).
- **Multi-tenant:** a person creates a repo from the template and installs the GitHub App on it, and the bot works with their repo. There is no other way to give the bot access: the personal token (PAT) that served a single repository in phase 1 was removed after M5.

## 2. Stack

- Rust (stable, edition 2021), `tokio`
- `teloxide` — Telegram (long polling for local development, webhook for production; the webhook goes through `teloxide::update_listeners::webhooks::axum_no_setup` so that it can be merged with our routes, and the bot calls `setWebhook` itself. Not `axum_to_router`: it calls `deleteWebhook` on shutdown, and a bot scaled to zero would never wake up)
- `axum` — HTTP: Telegram webhook, `/health`, the GitHub App callback
- `octocrab` — GitHub API, authorized as the GitHub App. For endpoints it lacks, use its generic `get`/`post`/`patch` methods, not a separate HTTP client
- `reqwest` — only for polling the published page. With `/connect` its address may be a custom domain of a stranger. So at most `MAX_HTML_BYTES` (plus the robots tag) of the answer is read and it is not kept in memory; a whole request takes at most 20 s; there are at most 3 redirects; and connections to internal addresses are refused, both for names (checked at every DNS lookup) and for addresses in redirects
- `sqlx` (postgres, runtime tokio, rustls, migrate, uuid, chrono) — Postgres, migrations in `migrations/`, applied at startup with `sqlx::migrate!`
- `serde`, `serde_json`, `anyhow`, `tracing`, `tracing-subscriber` (JSON logs in production), `uuid`, `chrono`, `sha2`, `rand`
- `dotenvy` — loads an optional `.env` for local development
- Slug transliteration — `deunicode` or a small custom ru→lat table (your choice, justify it)
- HTML parsing to extract `<title>`/meta: `scraper` is fine, careful string search is fine if covered by tests. Prefer the simplest thing that works

Everything is in Rust, including the navigator generator (the `site` crate, see below). `site` has minimal dependencies: `serde`, `serde_json`, `chrono` and the standard library. No tokio and no HTTP: it is a synchronous CLI tool.

Deployment: Google Cloud Run + Postgres on Neon (free tier; the bot only sees `DATABASE_URL`).

## 3. Repository layout

A Cargo workspace with two crates. The split keeps tokio, sqlx and teloxide out of the generator's release build, and makes the `meta.json` schema a single type shared by both.

```
/Cargo.toml         workspace
/crates/bot/        the bot binary; depends on `site` (the Meta type)
  src/
  migrations/
/crates/site/       lib: Meta/SiteConfig types + navigator rendering; bin `build-index`
  src/lib.rs
  src/bin/build-index.rs
/Dockerfile         bot image
/.dockerignore      keeps everything the build does not need, including .env, out of it
/.env.example
/.github/workflows/
  ci.yml            fmt + clippy + test on push/PR
  release.yml       on tag v*: static build-index for x86_64-unknown-linux-musl → GitHub Release (+ .sha256)
/deploy/README.md   how to deploy to Cloud Run
/template/          source of the public template repo (htmldrop-template is a copy)
  .github/workflows/pages.yml
  site.json
  pages/.gitkeep
  p/.gitkeep
  README.md         how to set up your own space
  LICENSE           a copy of the one in the root
/LICENSE            MIT, for everything in this repository
/PRIVACY.md         data policy of the hosted bot
```

The bot repository is public: template repos download the `build-index` binary from its releases without authorization.

## 4. Space repository (`template/`)

### Content layout

- `pages/<slug>/index.html` + `pages/<slug>/meta.json` — **listed** pages, shown in the navigator.
- `p/<random-id>/index.html` + `meta.json` — **unlisted** pages, not shown in the navigator. `random-id` is 10 characters of `[a-z0-9]`.
- `site.json` — `{ "title": "...", "description": "...", "lang": "en" }`, the navigator heading and its language: `en`, `es` or `ru`. Without `lang`, or with anything else in it, the language is English.
- `meta.json` is written by the bot: `{ "title", "description", "listed", "published_at", "updated_at" }` (times in RFC 3339). **No Telegram IDs or author names in the repo**: the repo may be public, so authorship is stored only in the bot's database.

### Mapping repo paths to URLs

| In the repo | In `_site/` | Public URL |
|---|---|---|
| `pages/<slug>/index.html` | `<slug>/index.html` | `<base>/<slug>/` |
| `p/<id>/index.html` | `p/<id>/index.html` | `<base>/p/<id>/` |
| — (generated) | `index.html` | `<base>/` |

`<base>` is the space's `pages_base_url`, for example `https://owner.github.io/repo`. Listed pages are lifted one level up to keep links short. Unlisted pages stay under `p/`, so **the slug `p` is reserved**.

The "repo path → URL" mapping is implemented by **one function in the `site` crate** (for example `public_url(base, repo_path)`). Both the generator (navigator links) and the bot (preview, link after publishing, deploy polling) use it. URLs are not assembled anywhere else.

### The `pages.yml` workflow

- Trigger: push to `main`, plus `workflow_dispatch`. The push that creates `main` is skipped: in a repository just made from the template Pages is still off, and the deploy would fail.
- Deploys with the official `actions/configure-pages`, `actions/upload-pages-artifact`, `actions/deploy-pages` (Pages source = "GitHub Actions").
- `concurrency: { group: pages, cancel-in-progress: false }`.
- A failed deploy step is repeated once after 10 seconds: GitHub sometimes does not see the artifact uploaded a moment earlier.
- Steps: checkout → download `build-index` from the bot repo's release → verify SHA-256 → `./build-index --root . --out _site` → upload → deploy.
- The binary's version and checksum are pinned in the workflow (`env: BUILD_INDEX_VERSION`, `BUILD_INDEX_SHA256`). Not `latest`: the binary runs in other people's repos with their `GITHUB_TOKEN`, so the version is pinned and verified. Upgrading is a deliberate two-line change.
- A checksum that is not set or does not match fails the step with a clear message.
- The Action installs no Rust toolchain and compiles nothing: the downloaded binary starts in a second, while building from source would add 1–2 minutes to every publication.

### The `build-index` generator (`site` crate)

- Synchronous CLI: `build-index --root <repo> --out <dir>`. Parse arguments by hand or with `std::env::args`, without `clap`.
- Copies `pages/<slug>/` to `_site/<slug>/` and `p/` to `_site/p/` (table above). `meta.json` is not copied to `_site/`: only the generator needs it.
- If a `p` folder does end up in `pages/` (by hand, bypassing the bot), it is skipped with a warning on stderr.
- Generates `_site/index.html`: reads `site.json` and every `pages/*/meta.json`, sorts by `updated_at` (newest first), renders cards: title (a link to `<slug>/`), description, update date.
- Navigator: one self-contained HTML file, inline CSS, light/dark theme via `prefers-color-scheme`, responsive, no JS (or a minimum). Neat, without excess. Contains `<meta name="robots" content="noindex, nofollow">`.
- The navigator template is a string constant in `site` (`include_str!` from an `.html` file in the crate), filled in by hand. No template engines.
- The language from `site.json` sets the `lang` attribute, the format of dates and the text of an empty navigator (since v0.1.2; older versions ignore the field). Titles and descriptions are shown as they are.
- Every string from `meta.json` is escaped (`&`, `<`, `>`, `"`, `'`). The escaping function lives in `site`, and the bot uses the same one.
- A broken or missing `meta.json` means the page is skipped with a warning on stderr, and the process exits with code 0.
- The `Meta` type (serde) is defined in `site` and used by the bot to write `meta.json`, so the schema cannot diverge.

### `template/README.md`

Step by step: "Use this template" → Settings → Pages → Source: GitHub Actions → run the workflow once → `/connect` and install the GitHub App. Separate warnings:

- **Pages is public, a page is available to anyone who has the link; do not publish anything you are not ready to show to strangers.**
- In a public repo, unlisted pages are visible in the repo's file list.
- A deleted page stays in the git history, in any repo.

And the full version of `/guide`: the prompt for an AI, why it asks for what it asks, and how to publish and change a page. The prompt is the same as in the bot, with the default `MAX_HTML_BYTES`; a test compares them.

## 5. Data model (Postgres)

A guideline; justified changes go in the report.

- `users(tg_id BIGINT PK, username TEXT NULL, first_name TEXT, language TEXT NULL CHECK IN ('en','es','ru'))`
- `spaces(id UUID PK, owner_tg_id BIGINT → users, github_owner TEXT, github_repo TEXT, installation_id BIGINT NULL, repo_id BIGINT NULL UNIQUE, pages_base_url TEXT, disconnected_at NULL, owner_github_id BIGINT NULL, admin_checked_at NULL, next_sync_at NULL, next_sync_confirm_at NULL, syncing_until NULL, created_at, UNIQUE(github_owner, github_repo))`
- `memberships(space_id → spaces, tg_id → users, role TEXT CHECK IN ('owner','member'), created_at, PK(space_id, tg_id))`
- `invites(code TEXT PK, space_id, created_by, expires_at, max_uses INT, uses INT DEFAULT 0)`
- `pages(space_id, path TEXT, id UUID UNIQUE, listed BOOL, title TEXT, meta_sha TEXT NULL, author_tg_id BIGINT, deleting_since NULL, created_at, updated_at, PK(space_id, path))`, where `path` is `pages/<slug>` or `p/<id>`. `id` is what buttons refer to: a path does not fit into `callback_data`
- `publications(id UUID PK, space_id, path, tg_id, action TEXT CHECK IN ('publish','update','delete'), pr_number INT NULL, merge_sha TEXT NULL, status TEXT, error TEXT NULL, title, content_sha256 NULL, chat_id, message_id, created_at)` — audit log + basis for the rate limit + everything needed to resume waiting for a deploy after a restart
- `pending_uploads(id UUID PK, tg_id, space_id, html BYTEA, title TEXT, description TEXT NULL, slug TEXT, listed BOOL, page_id UUID NULL, created_at)` — dialog state between "sent a file" and "pressed Publish". Expires after 1 hour (clean up at startup and every N minutes). **Dialog state lives only in the database**, not in memory: Cloud Run may restart or replace the instance.
- `replacements(tg_id PK → users, page_id → pages, created_at)`, both `ON DELETE CASCADE` — who has pressed "Replace" and is going to send a file, 15 minutes
- `connect_requests(link_hash PK, browser_hash NULL UNIQUE, state_hash NULL UNIQUE, tg_id UNIQUE, username NULL, first_name, language NULL, code_hash NULL, code_tries INT, created_at)` — one `/connect` attempt, 15 minutes
- `connect_options(id UUID PK, tg_id, installation_id, repo_id, github_owner, github_repo, github_user_id, position INT, confirmed BOOL, created_at)` — repositories that the user administers, as GitHub said at the sign-in, 15 minutes. They can be connected only after the code from the browser (`confirmed`)
- `blocks(target_kind CHECK IN ('person','repo','github'), target_id BIGINT, kind CHECK IN ('person','repo','github'), id BIGINT, created_at, PK(target_kind, target_id, kind, id))` — one decision of the administrator (the target) is one or several rows. Ids only, no foreign keys: a block outlives the person's data
- `connect_attempts(tg_id, created_at)` — for the limit on `/connect`, 1 hour

**Migrations only add things** (tables, nullable columns, wider checks). The previous version of the bot has to work on the new schema, otherwise a deploy cannot be rolled back. For the same reason the bot starts even if the database has migrations that it does not know.

**This rule is lifted until the bot is open to everyone** (`SPACE_CREATORS=*`): for now it has one user. What nothing uses anymore is removed in the same change, columns and tables included. For everything removed, `deploy/README.md` has the SQL that puts it back before a rollback. When the bot opens, the rule is in force again.


## 6. Bot behavior

### Access

- Any update from a user who is not in any space and may not connect repositories (section 8) gets a short "by invitation only" reply and nothing else. GitHub is not contacted.
- `/start` greets and names one next step: connect a repository, publish the first page, or send one more file. It does not repeat `/help`. Somebody whose spaces are all disconnected is told which ones and who can connect them again.
- Empty lists say what to do next: `/list` without pages, `/members` with only the owner, `/spaces` without spaces. A text or a picture that nobody has asked for gets a short answer that a file is needed.
- Three things work for everyone, also without access: `/privacy`, `/forget_me` (section 6.1), and the code from the browser (section 8).
- `/start inv_<code>` — accept an invite: check the expiry, `uses < max_uses` and that the space has room, add to `memberships` as `member`, increment `uses`, say which space the user was added to. The owner is notified: "X joined".

### Publishing (main flow)

1. The user sends a document. Accept `.html`/`.htm` or mime `text/html`. Politely refuse anything else.
2. If the user is in several spaces — inline buttons to choose one (with a single space the step is skipped).
3. Download the file (`getFile`) and validate it:
   - size ≤ `MAX_HTML_BYTES` (5 MB by default);
   - valid UTF-8;
   - looks like HTML (`<!doctype html` or `<html`, case-insensitive);
   - **a warning, not a block**: `window.claude.` used without `?.` — such a page depends on the Claude runtime and may not work on Pages.
4. Extract metadata:
   - `title` — `<title>`, otherwise the file name without its extension;
   - `description` — `<meta name="description">`, otherwise `<meta name="claude:search">`, otherwise empty (cut to ~300 characters at a word boundary).
5. Suggest a slug: transliterate `title` → lowercase → `[a-z0-9-]`, collapse hyphens, at most 60 characters, non-empty (fallback — `page-<6 random>`). Reserved slugs (`p`) are rejected: an auto-generated one gets the suffix `-1`, a typed one gets an error with an explanation. The list of reserved slugs is a constant in `site`, next to `public_url`.
6. Save to `pending_uploads` (at most 5 drafts per person, a new one pushes out the oldest; if all drafts together would exceed `MAX_DRAFTS_BYTES`, the file is refused with "try again later") and show a preview: title, description, future URL, warnings. Buttons:
   - **[Publish]**
   - **[Change address]** → the bot treats the next text message as the slug (state in `pending_uploads`, validated by the same rule)
   - **[Make unlisted] / [Make listed]** — a toggle. When a page is made unlisted, the bot asks the GitHub API whether the repo is private; if it is public, the preview warns that the page is visible in the repo's file list
   - **[Cancel]**
7. Slug conflicts (checked against the `pages` table, then against the repository):
   - a page with this path exists and this user is its author → the button reads "Update the page";
   - another author → publishing is unavailable, the slug has to be changed (the space owner may overwrite someone else's page — the "Overwrite the page" button is only for `owner`). Overwriting does not change the page's author: the owner's rights do not depend on authorship, and the author must not lose access to their page.
   - there is no such page in the table, but the repository has files at this path in `main` (published by another bot, by hand, or before the space was connected) → the owner gets a warning and "Overwrite the page", a member has to change the slug;
   - GitHub did not answer → nothing is published, the only way on is "Check again".

   The check is repeated when the button is pressed, and once more on the commit that the new one is based on. "Publish" never overwrites: if a page has appeared in the meantime, the sender sees the warning first.
8. A new page is refused if the space already has `MAX_PAGES_PER_SPACE` pages. Rate limit: at most `RATE_LIMIT_PER_HOUR` (20 by default) rows in `publications` per user per hour. Deletions count as rows but are never blocked by the limit.
9. Before the commit: if `<head>` has no `<meta name="robots"`, insert `<meta name="robots" content="noindex, nofollow">` right after the opening `<head>` (without `<head>` — after `<html…>`; without that — after `<!doctype…>`, so the page stays in standards mode; otherwise at the start). The HTML is not changed in any other way. Why: `robots.txt` does not work for project pages (`user.github.io/repo/`), crawlers only look for it at the domain root, so indexing can only be prevented by a meta tag in every page.
10. Git (one atomic commit through the Git Data API):
    - take the sha of `main` → create blobs (`index.html`, `meta.json`) → tree with `base_tree` → commit → ref `refs/heads/publish/<slug>-<6 random>`;
    - open a PR "Publish: <title>" (for an update — "Update: <title>"), with "Published via htmldrop" and the path in the body;
    - merge right away (squash), delete the branch;
    - write `publications` (pr_number, merge_sha, status) and upsert into `pages`.
11. Reply "Published, waiting for the deploy…", then poll the page URL in the background (GET with a cache-busting query `?v=<merge_sha>`, every 10 s, 10 min timeout) until it returns 200 and the SHA-256 of the body matches the SHA-256 of what we committed (Pages serves the file as is). Then edit the message: a link to the page + a link to the navigator. On timeout — "The PR is merged, but the deploy was not confirmed within 10 minutes" + a link to the repo's Actions.
12. If the publisher is not the owner — notify the owner: who, what, the link, buttons **[Open]** (URL) and **[Take down]**. The notification is sent when deploy polling ends, so that the link already works.

GitHub errors at any step: the user gets a clear message without technical details or tokens, the log gets the details, `publications` gets `status='failed'` + `error`. If the branch was created but the merge failed — try to close the PR and delete the branch.

### Deletion

- The same PR flow: a tree with `base_tree` in which the page's files are removed (`sha: null`), PR "Delete: <title>", merge, delete the row from `pages`, write `publications`.
- The page's author or the space owner can delete it. The "Take down" button in the notification is for the owner only (check the role when handling the callback, not only when showing the button).
- After the merge the bot polls the page address (same interval and timeout as for publishing) and says "deleted" only when it returns 404. On timeout it says that the site still shows the page and links to Actions.
- Every deletion asks for confirmation. The bot says that the page stays in the repo's git history, in any repo.

### Replacing a page

- "Replace" in `/list`, for the page's author and the space owner. The bot waits 15 minutes for a file. One page per person: another press replaces the previous one. It is the only way to update an unlisted page: an ordinary file always gets a new unlisted address.
- The waiting and the draft are bound to `pages.id`, not to the address. The preview names the page that will be replaced and its address, and says that the previous version stays in the git history. The address and the visibility cannot be changed; the title and the description come from the new file. The author stays the same.
- When "Replace the page" is pressed, everything is checked again: the page with this id exists and is not being deleted, the person is still in the space and is the author or the owner, neither the person nor the space is blocked, the owner of the space is still an administrator (as before any publication). The commit is made only if the page is in `main`. Otherwise nothing is published.

### Comparing the list with the repository

The bot compares its list with `main` in two cases: when the owner sends `/index`, and by itself right after a repository is connected. **The repository is only read; the bot changes its own list.** `/list` shows the database and asks GitHub nothing.

- **`/index`** is for the owner; with several spaces the bot asks which one. It answers at once that it is comparing, then turns this message into the result. There is always a result, also "The list matches the repository".
- **After `/connect`** the result is a separate message with the number of pages found and added. If the repository has no pages, the bot is silent. If the comparison fails, the repository is connected all the same, and the bot suggests `/index` later. A space that comes back with pages in the database follows the usual rules, with the question before a large removal.
- One comparison at a time in a space, and one a minute; the one after `/connect` counts too. The answer to an earlier `/index` says in how many seconds to try again. An answer to the question about a large removal works at once, and has a minute of its own.
- The database remembers that a comparison is running, so this also holds for two instances of the bot. The comparison takes at most 50 seconds, its mark lasts two minutes, and a comparison ends only its own mark.
- Before it, the owner's rights are checked as before a publication; without them there is no comparison.
- A page is a folder right inside `pages/` or `p/` with an `index.html`. Its visibility is its place, not the `listed` field. The author of a new page is who published it according to `publications` (after its last deletion), otherwise the owner of the space.
- **The repository is not trusted.** A folder whose name does not pass the check of a typed slug is skipped and counted. Titles are cut and escaped like any other. A `meta.json` over 16 KB is not read and counts as broken. Dates in the future are replaced with the current time. With a broken or missing `meta.json` a new page gets its path as the title, a known page keeps its title.
- A changed title is noticed by the git hash of `meta.json`, so only changed files are read, all of them in one comparison.
- **A file that could not be read is not a broken one.** A known page keeps its title and its hash, a new page is not added; the next comparison reads the file. Reading ends after 40 seconds, or after 5 failures in a row; what was read is saved. The result says how many files were not read and asks to send `/index` again. If GitHub answers 401, 403 or 404 for a file, the bot checks whether it still has access to the repository, as after any failure.
- Nothing is removed from the list if GitHub's answer is truncated. If more than three pages and more than half of the list would be removed, the bot removes nothing and asks with a button; the answer covers no more pages than the question.
- No more pages are added than `MAX_PAGES_PER_SPACE`; the owner is told how many were not.
- Addresses with an unfinished publication or deletion, or with any in the last 15 minutes, are left alone; the result says how many of them differ. The hash of `meta.json` is stored when the bot publishes a page, so its own pages do not count.
- The log has the result of every comparison and its duration, and every refusal because of the minute interval.
- When a page of the list turns out to be missing in the repository, on "Replace" or on a deletion, the bot suggests `/index` (to a member: that the owner can send it).

### Commands

- `/start [inv_<code>]`, `/help`
- `/guide` — how to make a page with an AI: a prompt to copy that begins with the place for one's own description, how to send the file, and the steps for one's own space for those who may use `/connect`. Like other commands, it does not answer strangers
- `/list` — my pages in the space (the owner sees all), with "Open" / "Replace" / "Delete" buttons
- `/index` (owner) — compare the list of pages with the repository, see above
- `/delete <slug|id>` — delete (with confirmation)
- `/invite` (owner) — create an invite: valid for 7 days, `max_uses` 1 by default, `/invite 5` — for 5 uses; the reply is a link `https://t.me/<bot_username>?start=inv_<code>`
- `/language` — English, Spanish or Russian, section 6.3
- `/members` (owner) — list of members with a "Remove from the space" button (with confirmation)
- `/connect` — connect a repository, `/spaces` — my spaces (section 8)
- `/privacy` — what the bot stores, in short, with a link to `PRIVACY.md`
- `/forget_me` — delete the sender's data (section 6.1)
- `/block`, `/unblock`, `/blocked` — only for `BOT_ADMIN` (section 6.2)

The command menu is one for everyone. `/start` and `/delete` are not in it: they work, but there are buttons for them. The administrator's commands are not in it either.

### Telegram details

- Messages use `ParseMode::Html`; all text from users and files is escaped.
- `callback_data` ≤ 64 bytes: a short action prefix + a UUID (`pub:<uuid>`), not data.
- Every callback re-checks permissions and freshness (the draft has not expired, the user is its author).
- All user-facing bot texts live **in one module** (`texts.rs`), with the translations of a sentence side by side, not as string literals across handlers. No i18n crates. See section 6.3.

- **One style**, described at the top of `texts.rs`: a fixed set of signs, questions that say what will happen with the buttons "Yes, …" and "Cancel", failures that say what has become of the page and what to do next. The last part of a page's link is called its address, not a slug.
- A sentence is written as a whole, with values put into it. A number with its noun ("3 pages") comes from one function, so that other languages can have their forms.
- If Telegram does not take a message and the work goes on, the log says what the message was for and what kind of failure it was: no text, names or titles.

### 6.1. Personal data

- `PRIVACY.md` names the operator, the contact, the services that get data, the regions and the terms. It describes the hosted bot. `/privacy` is its short version, and the page of `/connect` links to it. They change together with what the bot stores.
- `/forget_me` works for everyone, blocked people included. It shows what will be deleted and what stays, and asks to confirm.

| Data | What happens |
|---|---|
| name, username, Telegram ID, memberships | deleted |
| drafts, an unfinished `/connect` | deleted |
| the person's rows in `publications` | deleted |
| spaces they own | deleted from the database for everyone: members, invites, pages, publications |
| their pages in other people's spaces | stay online, the space's owner becomes the author |

- Members of the deleted spaces and owners who get pages are told, **without naming the person**.
- What stays: repositories, sites, PRs and git history; the App's access to repositories (the bot gives the link to remove it); messages in Telegram; logs (30 days) and the database's history (6 hours); blocks; `connect_attempts` for an hour. The last two would otherwise be reset by deleting the data.
- While something of the person or in their spaces is being published or deleted, nothing is deleted: "try again in about 10 minutes".
- Expired drafts, `/connect` attempts and their counter are deleted at startup and every 10 minutes.

### 6.2. Blocks

- `BOT_ADMIN` is one Telegram id. For everybody else the commands answer like any unknown command, and they are not in the menu.
- `/block` and `/unblock` take a Telegram ID, `@username`, `owner/repo`, a link to a page, a site or a repository, `repo:<id>` or `github:<id>` (ids on GitHub). `/block` shows the target and asks to confirm. `/blocked` lists the blocks with buttons to lift them.
- **A blocked person** can use only `/forget_me` and `/privacy`. The repositories of all their spaces and the GitHub accounts that connected them are blocked with them. Other people's spaces, where they are a member, go on working.
- **A blocked space** is blocked by GitHub's repository id, together with the GitHub account of its owner. Publishing and invites stop for everyone, old invites and buttons included. Deleting pages, `/list` and `/members` work. The owner's other spaces go on working.
- **A repository that is not in the database**, for example after its owner's `/forget_me`: the bot asks GitHub for its id and the id of its owner and blocks both. For `<owner>.github.io/<name>/…` it looks for `<owner>/<name>`, then for `<owner>/<owner>.github.io`. It asks as the App if the App is installed there, otherwise without a token. If the owner is an organization, the bot warns that people sign in with their own accounts, which are not blocked. A site on a custom domain is found only while the space is in the database.
- `repo:<id>` and `github:<id>` need no answer from GitHub. If there is no answer, the bot says where to find both ids.
- `/connect` refuses a blocked person, GitHub account or repository. A blocked GitHub account is told so right after the sign-in, on the page.
- The bot does not tell the blocked person or the owner by itself; they see it when they try. Published pages stay online.
- Unblocking a target removes everything blocked together with it. A space blocked on its own and through its owner stays blocked until both blocks are lifted.

### 6.3. Languages

- English, Spanish and Russian. The language of a person is taken from Telegram's `language_code` at their first message and stored in `users`; after that only `/language` changes it. Any other language of Telegram means English. Nothing is stored about strangers: they get `/privacy`, `/forget_me` and refusals in the language of their Telegram.
- **A message to another person is in that person's language**, also when it is sent after a restart: status messages, notifications to owners and members.
- **The pages of `/connect`** are in the language of whoever started connecting (`connect_requests.language`). If the attempt is not known, the browser's `Accept-Language` decides.
- The common command menus follow Telegram: `setMyCommands` with `language_code`. Somebody whose chosen language differs from that of their Telegram gets a menu for their chat (`setMyCommands` with the scope of the chat); when the two are the same, it is removed. The bot does this on a choice in `/language`, on `/start` and on `/help`, so that the menu does not fall behind new versions. `/forget_me` removes it, strangers do not get one. A failure of this request is only logged.
- `texts.rs`: every sentence has all three translations, so a missing one does not compile. Values in them are named, and a value that one of the translations does not use does not compile either; a test compares values, tags, commands and signs. Numbers with nouns come from one function that knows the plural forms.
- Russian addresses people as «вы», without a capital letter, Spanish as «tú». Texts do not say whether a person is a man or a woman. The administrator's commands, pull requests and documents are in English.
- The prompt of `/guide` is translated and asks for the page in the language of the description. A test checks that all three ask for the same.
- **The language of a site**: the owner chooses it in `/spaces`, the bot writes `lang` to `site.json` through a PR and keeps the other fields. Only the three codes are accepted. A `site.json` that the generator could not read is left alone, and so is one that somebody has changed in the meantime. If the space's `pages.yml` has `BUILD_INDEX_VERSION` older than v0.1.2, or none that can be read, the owner gets the two lines to replace: the App has no permission to change workflows, and must not get it. A blocked space cannot change its language.

## 7. Run modes and deployment

- `BOT_MODE=polling` — for local development, without incoming HTTP from Telegram (axum still serves `/health`).
- `BOT_MODE=webhook` — production: at startup `setWebhook` to `${PUBLIC_BASE_URL}/telegram` with a `secret_token`; incoming requests without the correct `X-Telegram-Bot-Api-Secret-Token` header are rejected. The webhook is not deleted on shutdown: it is what wakes up a bot scaled to zero.
- Listen on `0.0.0.0:$PORT` (Cloud Run sets `PORT`).
- The webhook handler answers quickly; long work (GitHub, deploy polling) goes into `tokio::spawn`. **Important for Cloud Run:** by default CPU is allocated only while a request is being handled, and background tasks freeze after the response. Deploy with `--no-cpu-throttling` (CPU always allocated). Explain this in `deploy/README.md`.
- The health check is `/health`, not `/healthz`: Cloud Run reserves some paths ending in `z`.
- Graceful shutdown on SIGTERM (Cloud Run allows 10 seconds): stop taking updates, finish the handlers and commits in progress. Waiting for a deploy is left to the next instance.
- During a rollout two instances overlap. The new one keeps looking for unfinished deploys for its first 15 minutes, and the result of a deploy is recorded atomically, so that only one instance reports it.
- Cloud Run may stop an idle instance while it waits for a deploy, and the next message may come hours later. So at startup unfinished records between 10 minutes and 24 hours old are checked once: the content matches (for a deletion, the page returns 404) → the usual success message; it does not → "The PR is merged, but the deploy was not confirmed".
- If a deploy is not confirmed but a newer publication or deletion of the same path has been merged, the record is closed as `superseded`, with a neutral message instead of a warning. This applies to regular polling too.
- `Dockerfile`: multi-stage, build `-p bot` in `rust:<version>-slim` (or with `cargo-chef` to cache dependencies), runtime — `gcr.io/distroless/cc-debian12` or `debian:bookworm-slim` + ca-certificates. sqlx in offline mode (`.sqlx/` in the repo, `SQLX_OFFLINE=true` during the build) so that the image builds without a database.
- `deploy/README.md`: Artifact Registry, building (Cloud Build or local docker), secrets in Secret Manager → `--set-secrets`, `gcloud run deploy` with `--no-cpu-throttling --min-instances 0 --max-instances 1`, Neon setup (below), webhook registration.

### Neon

- Use the **direct** connection string, not `-pooler`. Neon's pooler is PgBouncer in transaction mode, while sqlx relies on prepared statements and keeps its own pool. Migrations are also safer over a direct connection. The load is tiny, so the direct connection limit is not a problem.
- `sslmode=require` in `DATABASE_URL`; sqlx with rustls.
- A small sqlx pool: `max_connections` 5, `acquire_timeout` ~10 s. Neon falls asleep after ~5 minutes of inactivity and wakes up in hundreds of milliseconds. The first query after sleep is a little slower, hence the generous timeout.
- For local development — a separate Neon branch in the same project (`DATABASE_URL` in `.env`), the production database is not touched. The alternative is a local Postgres in docker; describe both options in `deploy/README.md` in two lines.

### Environment variables

```
BOT_MODE=polling|webhook
TELEGRAM_BOT_TOKEN=
TELEGRAM_WEBHOOK_SECRET=        # webhook mode
PUBLIC_BASE_URL=                # https://<cloud-run-url>
DATABASE_URL=
PORT=8080
MAX_HTML_BYTES=5242880
RATE_LIMIT_PER_HOUR=20
MAX_SPACES_PER_PERSON=5         # connected ones; disconnected do not count
MAX_PAGES_PER_SPACE=500
MAX_MEMBERS_PER_SPACE=50        # with the owner; not more than 50: the list has to fit into a message
CONNECTS_PER_HOUR=5             # /connect per person
MAX_DRAFTS_BYTES=104857600      # all rows of pending_uploads together
RUST_LOG=info

GITHUB_APP_ID=
GITHUB_APP_SLUG=
GITHUB_APP_PRIVATE_KEY=         # PEM
GITHUB_APP_CLIENT_ID=
GITHUB_APP_CLIENT_SECRET=
SPACE_CREATORS=                 # who can use /connect: empty = nobody, * = anyone, or a comma-separated list of tg_id
BOT_ADMIN=                      # tg_id of the person who can block, empty = nobody
```

## 8. GitHub App (multi-tenancy)

- **App permissions:** Contents RW, Pull requests RW, Pages Read (to get `html_url` from `GET /repos/{o}/{r}/pages` and check that Pages is enabled). Nothing else. The App webhook is not required.
- **App settings:** Callback URL `${PUBLIC_BASE_URL}/github/callback`, Setup URL `${PUBLIC_BASE_URL}/github/setup` with "Redirect on update". "Request user authorization (OAuth) during installation" is **off**: GitHub does not allow a Setup URL together with it, and somebody who already has the App would not get back to the bot.
- **Who can connect** is set by `SPACE_CREATORS`: `*` — anyone, a list of ids — only they, **empty — nobody**. A forgotten variable must not open the bot. People who may connect get past "by invitation only" without being in a space.
- **Connecting:**
  1. `/connect` → a button with a one-time link `${PUBLIC_BASE_URL}/github/connect?t=<secret>`, 15 min TTL, bound to the tg_id.
  2. The page says which Telegram account is being connected: `@username`, or the name and the Telegram ID if there is no username. Opening it changes nothing. Its button is a POST accepted only with our own `Origin`.
  3. The button creates a `state` and sets a cookie (`__Host-`, `Secure`, `HttpOnly`, `SameSite=Lax`), and the browser goes to GitHub's sign-in. The attempt remembers both; the database stores only SHA-256 of the link, the cookie and the state.
  4. `/github/callback`: the `state` works once, within the TTL, and only together with the cookie. **An answer without the cookie of the browser that pressed the button is rejected.** Otherwise an attacker could press it themselves, send the sign-in link to a victim, and get the victim's repository.
  5. The server exchanges `code` for a user token and lists the user's installations and repositories. If the App is not installed, the browser goes to its installation page and comes back through `/github/setup`, which starts the sign-in again with a new `state`. `installation_id` from the URL is never used.
  6. Only repositories where **the user is an administrator** on GitHub are offered; this comes from GitHub with the user's token. Archived ones are skipped.
  7. **The code from the browser** (below). After it, one repository → it is connected; several → the bot asks in Telegram, those with Pages first (the choice lives for 15 minutes).
  8. Before connecting, the bot checks with the App's token that Pages deploys from GitHub Actions and that `.github/workflows/pages.yml` exists in `main`.
- **The code from the browser** proves that the person who signed in to GitHub and the person who started `/connect` are the same. Without it a victim who opens somebody else's link and presses "It's me" would connect their repository to that person's Telegram.
  - After the sign-in the page shows six digits and a button with the deep link `https://t.me/<bot>?start=<code>`. It names the Telegram account that has to send the code, and says not to forward the code to anyone.
  - The code is sent to the bot by the button or typed into the chat. It works once, for 15 minutes after the sign-in, with 5 tries per `/connect`. Signing in again shows a new code, but does not give more tries.
  - **A code from another Telegram account** is refused, the whole attempt is cancelled, and that person is warned that somebody may be trying to deceive them. This works for people who have no access to the bot too: a victim usually has none.
  - Between the sign-in and the code the database keeps the checked list of repositories and the id of the GitHub account. The GitHub token is never stored. The code is stored as a hash keyed with the App's client secret: six digits alone are found from a plain hash at once.
  - **Six digits in the chat: a code or a slug?** In this order: (1) the sender has an attempt that waits for a code → it is the code, right or wrong; (2) it is the code of somebody else's attempt → the warning above; (3) a draft waits for a slug → it is the slug; (4) otherwise → "this code does not work". A slug of six digits can be set when no code is expected.
- **The owner has to stay an administrator.** The space remembers the GitHub account of its owner (the numeric id; a login can change).
  - Before a publication, a deletion and a new invite, **whoever of the members does it**, the bot asks GitHub whether the owner is still an administrator of the repository. At most once in 24 hours per space; connecting counts as a check.
  - Not an administrator anymore, or the account does not exist → the space is disconnected, pages and members are kept, the owner is notified.
  - No clear answer → the action is not performed, the space stays connected.
  - This needs `GET /user/{id}` (no permission) and `GET /repos/{o}/{r}/collaborators/{login}/permission` (Metadata read, which every App has), so the App's permissions stay the same.
  - A space without the id (connected before M6) counts as disconnected until the owner sends `/connect`.
- **A space is identified by GitHub's numeric repository id** (`spaces.repo_id`), never by the name: after a repository is deleted, anyone can take its name.
  - The previous owner connects it again → pages, authors and members are back, under the new name if it was renamed.
  - Another administrator connects a disconnected repository → a new space without the old members; the previous owner gets a message. The pages in the repository are found right after connecting and listed as pages of the new owner. The old rows stay in the database, unreachable.
  - The space is in use by somebody else → refused. If the App was reinstalled since, the space no longer counts as in use: this is how a repository is taken back from someone who is not its administrator anymore.
  - A different repository has taken the name → the old space is disconnected and keeps its id, so it can come back if the repository was only renamed.
- **Tokens:** the installation token is requested through octocrab for each operation and is limited to the space's repository. The user token is not stored.
- After a GitHub error the bot checks whether the App still sees the repository. If not (uninstalled, suspended, repository deleted) — the space is marked as disconnected and the owner is notified. If the repository was renamed — the new name is stored and the next attempt works. Only a definite answer disconnects a space: 404 for the installation, "suspended", or a complete list without the repository. 5xx, timeouts, rate limits and other errors never do.
- `/spaces` — list of my spaces, role, "Disconnect" buttons (owner, with confirmation). Disconnecting stops all work with the repository and keeps pages and members.
- "Leave" in `/spaces`, for members, with confirmation. Their pages stay online and theirs, the owner manages them; coming back by an invite gives them back. Their drafts and a waiting "Replace" in this space are deleted, the owner is told who has left. A disconnected space can be left too.
- With several spaces, `/list`, `/index`, `/invite` and `/members` ask which one with buttons, `/delete` asks only if the page exists in several.
- **Spaces of the versions with a PAT** have no `installation_id` either. They count as disconnected until the owner connects the repository with `/connect`; then pages and members are back.
- The client is a plain function "given a `space`, return a ready `Octocrab`". No traits.

## 9. Tests

- Unit: slug (Cyrillic, emoji, empty result, length), title/description extraction, robots meta insertion (with `<head>`, without `<head>`, robots already present, uppercase `<HEAD>`, `<header>` not mistaken for `<head>`), the `window.claude.` detector, file validation, escaping.
- `site`: a rendering test on fixtures in a temporary directory (several pages, a broken `meta.json`, a missing `site.json`, escaping, sorting).
- An integration test publishing to a real test repo — optional, only when the env variables are set, skipped by default.

## 10. Stages

After each stage — stop and report.

- **M0. Skeleton.** Crate, config from env, logs, Postgres + migrations, bootstrap space, axum with `/health`, polling mode, `/start`, `/help`, whitelist check. Invites (`/invite`, `/start inv_…`, `/members`).
- **M1. Space template.** The `site` crate (types, rendering, `build-index`), `release.yml`, `ci.yml`, the whole `template/`: workflow, `site.json`, README. Verified by hand: tag `v0.1.0` → release with the binary → repo from the template with that release's version and SHA-256 → manual commit of a page → the navigator and the page open.
- **M2. Publishing.** The full flow from section 6 (with a PAT at that time): receiving a file, validation, metadata, slug, preview with buttons, robots meta, commit through the Git Data API, PR, merge, deploy polling, updating an existing page, conflicts, rate limit.
- **M3. Management.** `/list`, `/delete`, deletion through a PR, owner notifications with "Take down". Plus repo visibility: the bot asks the API whether the space's repo is private. If it is public, choosing unlisted warns that the page is visible in the repo's file list. On deletion (in any repo) it says that the page stays in the git history. The same goes into the template README.
- **M4. Production.** Webhook mode, Dockerfile, sqlx offline, `deploy/README.md`, graceful shutdown. Plus resuming deploy polling after a restart: the `chat_id`/`message_id` of the status message are stored in `publications`; at startup, unfinished records younger than 10 minutes, publications and deletions alike, are picked up and polling continues. Unfinished records between 10 minutes and 24 hours old get a single check, see section 7.
- **M5. Phase 2.** GitHub App, `/connect`, `/spaces`, multi-tenancy, a separate template repo.
- **M6. Security of `/connect`.** The code from the browser and the repeated check of the owner's rights, both in section 8. `SPACE_CREATORS` stays a list.
- **M6b. Before opening the bot to everyone.**
  - Limits: spaces per person, members per space, `/connect` per hour, drafts per person and their total size (section 7).
  - Blocking a person and blocking a space (section 6.2).
  - A data policy, and a command that deletes the sender's own data (section 6.1).
  - The MIT license, for the code and for the template.
  - `SPACE_CREATORS=*` is allowed only after this stage, and only by a separate decision.
- **M7. Spaces and pages.**
  - Leaving a space (section 8).
  - A "Replace" button in `/list`: a new version of the file at the same address (section 6).
  - Comparing `pages` with the repository after connecting and with `/index` (section 6), and a limit of pages in a space.
  - No "active space": the bot asks with buttons where to publish.
- **M8. UX and the guide.** First start, a command menu, empty states, a consistent style of messages and buttons. `/guide`: a short version with a ready prompt for an AI (self-contained HTML, `localStorage` keys with a short name of the page in front, no hard dependency on `window.claude`) and the steps for one's own space; the full version is in the template README.
- **M9. Languages: en, es, ru.** The bot (section 6.3) and the navigator (section 4, `build-index` v0.1.2).

M6 and M6b: a PR and a report, then a separate approval for the merge and the deploy. M7–M9: one approval covers the merge and the deploy of the stage.

### Report template

```
## Stage Mx — done / partial
What was done: …
How to check by hand: steps
Decisions I made (and why): …
Deviations from the SPEC: …
New dependencies: …
Open questions / concerns: …
```
