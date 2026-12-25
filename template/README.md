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
5. The navigator's title and subtitle are set in `site.json`.

## How the repository is organized

| In the repository | Address on the site |
|---|---|
| `pages/<slug>/index.html` | `https://<owner>.github.io/<repo>/<slug>/` — shown in the navigator |
| `p/<id>/index.html` | `https://<owner>.github.io/<repo>/p/<id>/` — unlisted, not in the navigator |
| `site.json` | navigator heading |

Next to every page there is a `meta.json` (title, description, dates). The bot writes it and the navigator generator reads it. It is not copied to the site. The name `p` is reserved and cannot be used for a listed page.

You can also change pages here by hand. The bot reads the repository when you connect it; after later changes send `/index` to the bot, as the owner of the space. A new folder with an `index.html` appears in the list if its name is a valid address (`a-z`, `0-9` and single hyphens, up to 60 characters), its title comes from `meta.json`. The bot never changes the repository to match its list.

Publishing goes through a pull request: the bot commits the page to a separate branch, opens a PR and merges it right away. Deleting works the same way. Every push to `main` runs the `Deploy Pages` workflow, which downloads the `build-index` generator from the htmldrop releases, builds the site and deploys it.

## Upgrading the generator

The version and checksum of `build-index` are pinned in `.github/workflows/pages.yml`:

```yaml
BUILD_INDEX_VERSION: v0.1.1
BUILD_INDEX_SHA256: …
```

The generator runs with this repository's token, so we do not use `latest`. To upgrade it, replace both lines with the values from the notes of the [htmldrop release](https://github.com/StanislavTugarev/htmldrop/releases) you want.

## License

[`LICENSE`](LICENSE) (MIT) covers the files that came with the template, not your pages. The rights to your pages stay with you: if you want to say so, or to choose a license for them, add it here.
