# CLAUDE.md

Project: a Telegram bot that publishes HTML pages to GitHub Pages through PRs. The full specification is in `SPEC.md`; read it before any work. The copy in this repository is the single source of truth: requested changes arrive as text and are applied here.

## How we work

- Work strictly by the stages in `SPEC.md` (the "Stages" section). Do only the current stage. When it is finished, stop and write a report using the template from `SPEC.md`. Do not start the next stage without an explicit go-ahead.
- If the specification is ambiguous or contradicts reality (an API works differently, a crate cannot do something), do not silently make things up: describe the problem and 1–2 options, and ask.
- Simplicity matters more than "proper architecture". No traits, generics or layers for a single implementation. One function is better than three modules. If you doubt whether an abstraction is needed, it is not.
- Dependencies only from the list in `SPEC.md`. A new dependency needs a justification in the report.
- No `unwrap()`/`expect()` outside tests and `main` initialization. Errors: `anyhow` in the application, `thiserror` only if a typed error is really needed.
- Before a report: `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test` — all green.
- Never log or commit secrets (tokens, keys). `.env` is in `.gitignore`, `.env.example` exists.
- Everything in the repository is in English: documents, identifiers, code comments, commits. Exceptions: non-English input in tests, such as transliteration, and translations of the bot's messages once it supports several languages (see the backlog). Until then the bot's messages are in English too.
- One stage = one or several meaningful commits, messages in the Conventional Commits style.
