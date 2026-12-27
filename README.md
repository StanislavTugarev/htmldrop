# htmldrop

[![CI](https://github.com/StanislavTugarev/htmldrop/actions/workflows/ci.yml/badge.svg)](https://github.com/StanislavTugarev/htmldrop/actions/workflows/ci.yml)

A Telegram bot that publishes HTML pages to GitHub Pages. Send it an `.html` file, for example one made by Claude or another AI, press **Publish**, and get a link as soon as the page opens. The people you invite can publish too, without a GitHub account.

> **GitHub Pages is public.** Anyone who has the link can open a page, even if the repository is private. Do not publish anything you are not ready to show to strangers.

## How it works

1. You send an `.html` file to the bot (up to 5 MB by default).
2. The bot shows a preview: title, description, future address, warnings. You can change the address or make the page unlisted.
3. After **Publish** the bot commits the page to a separate branch of your GitHub repository, opens a pull request and merges it.
4. GitHub Actions deploys the site. The bot waits until the new version of the page really opens, then sends the link.

The root of the site is a navigator: a list of the published pages, newest first.

Your pages live in your own repository, called a **space**. The bot only adds commits to it, so every page has a history and the site does not depend on the bot.

## Commands

| Command | What it does | Who can use it |
|---|---|---|
| `/guide` | a prompt that makes an AI write a page for the bot, and how to connect a repository | members |
| `/list` | published pages, with buttons to open, replace and delete | members see their own pages, the owner sees all |
| `/delete <address>` | delete a page | the page's author and the owner |
| `/spaces` | your spaces; the owner can disconnect one here or choose the language of its site, a member can leave | members |
| `/invite`, `/invite 5` | an invite link for one person or for five, valid for 7 days | the owner |
| `/members` | list and remove members | the owner |
| `/index` | compare the list of pages with the repository | the owner |
| `/language` | English, Spanish or Russian. At first the bot speaks the language of your Telegram | members |
| `/connect` | connect your GitHub repository | people listed in `SPACE_CREATORS` |
| `/privacy` | what the bot stores | everyone |
| `/forget_me` | delete your data from the bot, with your spaces | everyone |
| `/help` | what the bot can do | members |

To replace a page, press **Replace** in `/list` and send the new file. The address stays the same.

## Good to know

- **Unlisted is not private.** An unlisted page has a hard-to-guess address and is not in the navigator, but in a public repository it is visible in the file list and in the pull requests.
- **Deleted is not erased.** A deleted page disappears from the site and stays in the git history.
- **Pages can be changed by hand too.** The bot finds the pages that a repository already has when you connect it. After changing something there yourself, send `/index`: pages that you added, renamed or removed are added, renamed or removed in the list. The bot only reads the repository for this. If most of the list would disappear, it asks first.
- **Search engines** are asked not to index the pages: the bot adds a `noindex` tag if a page has no `robots` tag of its own. Nothing else in the file is changed.
- **Authors are not published.** Telegram ids and names are kept in the bot's database, never in the repository. [`PRIVACY.md`](PRIVACY.md) says what the hosted bot stores and how to delete it.
- **There are limits**, by default: 20 publications and 5 `/connect` per hour for a person, 5 connected spaces, 50 members and 500 pages in a space, 5 files waiting to be published.

## Getting started

### Use the hosted bot

[@htmldrop_bot](https://t.me/htmldrop_bot) is by invitation only: open an invite link from the owner of a space and send a file.

### Run your own

1. **Make a space.** Create a repository from [htmldrop-template](https://github.com/StanislavTugarev/htmldrop-template) and follow its README.
2. **Deploy the bot.** [`deploy/README.md`](deploy/README.md) describes Google Cloud Run with a Postgres database on Neon, from an empty project to updates and rollbacks.

The bot gets access to repositories through a GitHub App of yours. People listed in `SPACE_CREATORS` connect their own repositories with `/connect`. Before you let other people in, read [Other people's data](deploy/README.md#other-peoples-data).

## Contact

Bugs and complaints about published pages: [GitHub Issues](https://github.com/StanislavTugarev/htmldrop/issues). They are public, please do not write anything personal there. Questions about your data or a block: [clanker.junker@gmail.com](mailto:clanker.junker@gmail.com).

## Development

You need stable Rust, a Postgres database, a space, a separate bot from [@BotFather](https://t.me/BotFather) and a separate GitHub App. Do not use the token of a deployed bot: starting it locally switches the deployed one off.

```bash
cp .env.example .env
```

Fill in `TELEGRAM_BOT_TOKEN`, `DATABASE_URL`, `PUBLIC_BASE_URL`, the five `GITHUB_APP_*` variables and your Telegram id in `SPACE_CREATORS`, then start the bot. It creates its tables itself. `/connect` needs an address that a browser can open, see [Local development](deploy/README.md#local-development).

```bash
cargo run -p bot
```

The navigator generator needs no settings:

```bash
cargo run -p site --bin build-index -- --root template --out /tmp/htmldrop-site
```

### Checks

CI runs the same three commands. The database tests, including the end-to-end ones with fake Telegram and GitHub servers, run only when `TEST_DATABASE_URL` points to a **disposable** Postgres database: the tests write to it.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

SQL queries are checked at compile time against the cache in `.sqlx/`. After changing a query or a migration, refresh it with a migrated database in `DATABASE_URL`:

```bash
SQLX_OFFLINE=false cargo sqlx prepare --workspace -- --all-targets
```

### Repository layout

| Path | Contents |
|---|---|
| [`crates/bot`](crates/bot) | the bot: Telegram, GitHub, Postgres |
| [`crates/site`](crates/site) | the navigator generator `build-index` and the types it shares with the bot |
| [`template`](template) | source of the space template |
| [`deploy`](deploy) | deployment guide |
| [`SPEC.md`](SPEC.md) | the specification: behavior, decisions, stages |

Pushing a `v*` tag builds `build-index` and attaches it to a GitHub release. Spaces download it from there, pinned by version and checksum.

## License

[MIT](LICENSE). It covers the code and the space template, not the pages that people publish.
