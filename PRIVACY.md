# Privacy

This page describes what the Telegram bot [@htmldrop_bot](https://t.me/htmldrop_bot) stores, why, where, and how to delete it. It is about this bot only: other people can run their own copies of the code, and they answer for those themselves.

**Operator:** Stanislav Tugarev. Questions about data and blocks: [clanker.junker@gmail.com](mailto:clanker.junker@gmail.com).

Bugs and complaints about published pages go to [GitHub Issues](https://github.com/StanislavTugarev/htmldrop/issues). Issues are public: do not write anything personal there.

## What is stored

| Data | Why | How long |
|---|---|---|
| Your Telegram ID, name and username | to know who may do what, and to show the owner of a space who its members are | until you delete your data |
| Your language: English, Spanish or Russian. The bot takes it from Telegram at your first message, `/language` changes it | to write to you in it | the same |
| Spaces: the repository's name and ID, the address of the site, members and their roles, invites | the bot's work | until the space's owner deletes their data |
| The ID of the GitHub account that connected a repository | to check that the owner of a space still administers it | the same |
| Pages: title, address, author, dates. The bot reads the list of pages and their titles from the repository when it is connected and when the owner of the space sends `/index`, **including pages that were created there without the bot** | lists of pages, and who may change them | until the page is gone from the repository or the space is deleted |
| Which page you are going to replace, after you press “Replace” | the next file goes to that page | until you send the file, otherwise 15 minutes |
| A log of publications and deletions: who, which page, when, the pull request, the result, a hash of the content, which Telegram message shows the status | the limit per hour, reporting the result, finding problems | until the person or the space's owner deletes their data |
| A file you have sent, with its name, title and description | the preview before publishing | until you publish or cancel it, otherwise 1 hour |
| An attempt to connect a repository: your Telegram ID, name, username and language, hashes of one-time secrets, the repositories that you administer and the App can see | finishing the connection | 15 minutes |
| When you sent `/connect` | the limit per hour | 1 hour |
| Blocks: IDs of Telegram accounts, GitHub accounts and repositories, without names | keeping out those who break the rules | until the block is lifted, also after the data is deleted |

What expires is deleted by a task that runs every 10 minutes while the bot is awake. The bot sleeps when nobody uses it, so sometimes this happens at its next start.

**Not stored:** messages that you write to the bot, GitHub passwords and access tokens. The bot has no analytics and no advertising. The page for connecting a repository sets one cookie, which is needed for the sign-in and lives for 15 minutes.

## What others see

- **Published pages are public.** They are committed to the space's GitHub repository and served by GitHub Pages. Your Telegram ID and name are not written there.
- The owner of a space sees the names and usernames of its members and who has published what, and gets a message when somebody joins or publishes.
- The operator has access to the database and the logs.

## Who gets the data

The bot sends data only to the services it runs on. Each of them has its own privacy policy.

| Service | What it gets | Where |
|---|---|---|
| [Telegram](https://telegram.org/privacy) | everything you and the bot write to each other | as Telegram decides |
| [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) | published pages, their titles, descriptions and addresses; requests about repositories, their lists of files and the rights of their owners | as GitHub decides |
| [Google Cloud](https://cloud.google.com/terms/cloud-privacy-notice) (Cloud Run) | runs the bot; keeps the logs | the bot: `europe-west1`, Belgium. The logs: Google's `global` location, which is not tied to a region |
| [Neon](https://neon.com/privacy-policy) | keeps the database | AWS `eu-central-1`, Frankfurt, Germany |

**Logs** are kept for 30 days. They contain Telegram IDs, addresses of pages, names of repositories and errors. For the pages where a repository is connected they also contain what every web server sees: the IP address and the browser. Names and the content of files are not logged.

**The database's history**, from which it can be restored, is kept by Neon for 6 hours.

## How to delete your data

Send `/forget_me` to the bot. It works for everyone, also if you have no access anymore or are blocked. The bot shows what will be deleted and asks you to confirm.

**Deleted:** your Telegram ID, name, username and language, your place in all spaces, drafts, an unfinished connection, your records in the log of publications. **Your own spaces are deleted from the bot for everyone**, with their members, invites, lists of pages and log. The members get a message that the space is closed; it does not name you.

**What stays:**

- Repositories, sites, pull requests and git history on GitHub. They are in the hands of the repository's owner.
- Your pages in other people's spaces stay online and are listed there as pages of the space's owner. The owner gets a message that does not name you. To take the pages down, delete them with `/delete` first.
- The GitHub App's access to your repositories: take it away in [your GitHub settings](https://github.com/settings/installations).
- Messages in Telegram, also those that others have received.
- The logs and the database's history, until they expire as described above.
- Blocks, and the time of your last `/connect` for an hour. Otherwise deleting the data would be a way around them.

If something is being published or deleted at that moment, the bot asks you to try again in about 10 minutes.

To get a copy of your data or to correct it, or if the command does not work, write to [clanker.junker@gmail.com](mailto:clanker.junker@gmail.com).

## Changes

This file is in a public repository, so [its history](https://github.com/StanislavTugarev/htmldrop/commits/main/PRIVACY.md) shows every change.
