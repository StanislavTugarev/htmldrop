# htmldrop space

This repository was made from [htmldrop-template](https://github.com/StanislavTugarev/htmldrop-template). It stores the pages published by the htmldrop Telegram bot and serves them on GitHub Pages. The site root is a navigator with the list of published pages.

> **Warning: GitHub Pages is public.** Anyone who has the link can open a page, even if the repository itself is private. Do not publish anything you are not ready to show to strangers.

## What unlisted and deleted pages do not protect from

- **Unlisted is not private.** An unlisted page is not shown in the navigator and has a hard-to-guess address. But if this repository is public, the page is visible in its file list, in the `p/` folder, and in the pull requests.
- **Deleted is not erased.** Deleting a page removes it from the site and from the current files. It stays in the git history and in the merged pull requests, in a public and in a private repository alike. If something sensitive was published, treat it as leaked: change the password or key, and rewrite the history or delete the repository.

## How to set up your own space

1. Press **Use this template → Create a new repository**. Pick a name, for example `pages`. The repository can be public or private, but on GitHub's free plan Pages works only for public repositories.
2. In the new repository open **Settings → Pages** and set **Source** to **GitHub Actions**.
3. Open **Actions** and run the **Deploy Pages** workflow by hand (**Run workflow**). When it finishes, an empty navigator opens at `https://<owner>.github.io/<repo>/`. The run that GitHub started for the initial commit is marked as skipped: Pages was still off at that moment.
4. Send `/connect` to the bot, for example [@htmldrop_bot](https://t.me/htmldrop_bot). It opens a page that names your Telegram account, then GitHub asks you to sign in and to install the bot's GitHub App. Choose **Only select repositories** and this repository. Then the page shows a code: press the button under it, or type the code into the chat with the bot. **Do not send this code to anyone else.** You have to be an administrator of the repository and stay one: if you lose this right, the bot stops working with the repository until an administrator connects it. Whoever runs the bot has to allow you to connect repositories.
5. The navigator's title and subtitle are set in `site.json`. Its language too: press **Site language** in `/spaces`, or write `"lang": "en"`, `"es"` or `"ru"` there. It changes dates and labels, your texts stay as they are.

## How to make a page with an AI

The bot takes any self-contained `.html` file. If you make pages with Claude or another AI, start with this prompt (`/guide` in the bot sends it too). Replace the text in square brackets with a description of your page, and keep in mind that whatever a visitor changes on the page is saved only on that visitor's device.

```text
Make a web page: [describe the page here]

Requirements:
- One self-contained .html file. Put all CSS, JavaScript and images inside it. Load nothing from other sites: no CDN, web fonts or trackers.
- Start with <!doctype html>. Set the language, UTF-8, a viewport, a short <title> and a <meta name="description">: both are shown in the list of pages.
- Write the page in the same language as my description.
- It must work on a phone, in light and dark themes.
- It is static hosting: there is no server and no shared storage. The page is public, so put no passwords, API keys or private data in it.
- Anything a visitor changes on the page (checkboxes, notes, votes) can be saved only in that visitor's browser, on that device. Other people and other devices do not see it. If the page has such controls, say so next to them, for example "Saved on this device only".
- If my description needs changes that everyone can see, do not fake it: tell me before you start that this hosting cannot do it, and ask what to do instead.
- Keep the file under 5 MB.
- Other pages share the same localStorage. Start every key with a short name of this page, for example "trip-budget:".
- Other pages on the same site can read localStorage and cookies, so store no passwords, keys or private data there.
- Do not depend on window.claude or other chat features. If you use them, check that they exist, and make the page work without them.
- Give me the result as a file to download.
```

Why the prompt asks for this:

- **One file.** The bot publishes exactly the file that you send. Pictures or scripts next to it are not published, and what is loaded from other sites can disappear or watch your readers.
- **The title and the description** become the name of the page and the text under it in the navigator. The address is made from the title; you can change it in the preview.
- **What visitors change.** GitHub Pages only shows files, so checkboxes, notes and votes stay in the browser of the person who made them. An AI can easily make a "shared" list that is not shared; the prompt asks it to warn you first, and to say on the page where the data is.
- **Names in `localStorage`.** All your pages, also those from other repositories of the same owner, are on one site, `https://<owner>.github.io`. Without a name of its own a page can overwrite what another page has saved.
- **`window.claude`** exists only inside Claude. The bot warns you if a page calls it without checking.

Then:

1. Download the file and send it to the bot as a document.
2. Look at the preview: the title, the address, the warnings. Here you can change the address or make the page unlisted.
3. Press **Publish**. The bot sends the link when the page really opens, usually within a minute or two.

To change a page later, press **Replace** in `/list` and send the new file: the address stays the same, and the previous version stays in the git history. To take a page down, press **Delete** there.

## How the repository is organized

| In the repository | Address on the site |
|---|---|
| `pages/<address>/index.html` | `https://<owner>.github.io/<repo>/<address>/` — shown in the navigator |
| `p/<id>/index.html` | `https://<owner>.github.io/<repo>/p/<id>/` — unlisted, not in the navigator |
| `site.json` | navigator heading and language |

Next to every page there is a `meta.json` (title, description, dates). The bot writes it and the navigator generator reads it. It is not copied to the site. The name `p` is reserved and cannot be used for a listed page.

You can also change pages here by hand. The bot reads the repository when you connect it; after later changes send `/index` to the bot, as the owner of the space. A new folder with an `index.html` appears in the list if its name is a valid address (`a-z`, `0-9` and single hyphens, up to 60 characters), its title comes from `meta.json`. The bot never changes the repository to match its list.

Publishing goes through a pull request: the bot commits the page to a separate branch, opens a PR and merges it right away. Deleting works the same way. Every push to `main` runs the `Deploy Pages` workflow, which downloads the `build-index` generator from the htmldrop releases, builds the site and deploys it.

## Upgrading the generator

The version and checksum of `build-index` are pinned in `.github/workflows/pages.yml`:

```yaml
BUILD_INDEX_VERSION: v0.1.2
BUILD_INDEX_SHA256: …
```

The generator runs with this repository's token, so we do not use `latest`. To upgrade it, replace both lines with the values from the notes of the [htmldrop release](https://github.com/StanislavTugarev/htmldrop/releases) you want.

## License

[`LICENSE`](LICENSE) (MIT) covers the files that came with the template, not your pages. The rights to your pages stay with you: if you want to say so, or to choose a license for them, add it here.
