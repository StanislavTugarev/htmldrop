# htmldrop — ТЗ

## 1. Что строим

Telegram-бот, которому отправляешь `.html`-файл (обычно сгенерированный AI, например Claude), а он публикует его на GitHub Pages: коммит в отдельную ветку → PR → автоматический merge → деплой Pages → бот присылает ссылку, когда страница реально открывается. На корне сайта — страница-навигатор со списком опубликованных страниц.

Ключевые свойства:

- **Пространство (space)** = один GitHub-репозиторий с Pages. У пространства есть владелец и участники (whitelist). Публиковать могут только участники.
- Смотреть страницы может кто угодно по ссылке, без GitHub-аккаунта. Публиковать через бота тоже можно без GitHub-аккаунта: коммитит бот.
- **Бот и контент разделены.** Код бота — этот репозиторий. Контент — в репозитории пространства, созданном из шаблона (папка `template/` этого репо станет отдельным template-репо).
- **Фаза 1:** одно пространство, авторизация в GitHub через fine-grained PAT из env.
- **Фаза 2:** публичный мультитенантный бот: любой создаёт репо из шаблона, ставит GitHub App, и бот работает с его репо. Код фазы 1 должен переживать переход без переписывания: меняется только источник токена и выбор репо.

## 2. Стек

- Rust (stable, edition 2021), `tokio`
- `teloxide` — Telegram (long polling для локальной разработки, webhook для прода; webhook — через `teloxide::update_listeners::webhooks::axum_to_router`, чтобы смержить с нашими роутами)
- `axum` — HTTP: webhook Telegram, `/healthz`, в фазе 2 callback GitHub App
- `octocrab` — GitHub API (поддерживает и PAT, и GitHub App). Для эндпоинтов, которых в нём нет, — его generic-методы `get`/`post`/`patch`, не отдельный HTTP-клиент
- `reqwest` — только для поллинга опубликованной страницы
- `sqlx` (postgres, runtime tokio, rustls, migrate, uuid, chrono) — Postgres, миграции в `migrations/`, применяются при старте через `sqlx::migrate!`
- `serde`, `serde_json`, `anyhow`, `tracing`, `tracing-subscriber` (JSON-логи в проде), `uuid`, `chrono`, `sha2`, `rand`
- Транслитерация для slug — `deunicode` или своя небольшая таблица ru→lat (на выбор, обоснуй)
- Парсинг HTML для извлечения `<title>`/meta: можно `scraper`, можно аккуратный поиск по строке, если покрыт тестами. Предпочтение — простейшее рабочее

Всё на Rust, включая генератор навигатора (крейт `site`, см. ниже). У `site` минимум зависимостей: `serde`, `serde_json`, `chrono` и стандартная библиотека. Без tokio и HTTP: это синхронная CLI-утилита.

Деплой: Google Cloud Run + Postgres на Neon (бесплатный тариф; бот видит только `DATABASE_URL`).

## 3. Структура репозитория

Cargo workspace из двух крейтов. Разделение нужно, чтобы релизная сборка генератора не тянула tokio, sqlx и teloxide, а схема `meta.json` была одним типом на двоих.

```
/Cargo.toml         workspace
/crates/bot/        бинарник бота; зависит от `site` (тип Meta)
  src/
  migrations/
/crates/site/       lib: типы Meta/SiteConfig + рендер навигатора; bin `build-index`
  src/lib.rs
  src/bin/build-index.rs
/Dockerfile         образ бота
/.env.example
/.github/workflows/
  ci.yml            fmt + clippy + test на push/PR
  release.yml       на тег v*: статический build-index под x86_64-unknown-linux-musl → GitHub Release (+ .sha256)
/deploy/README.md   как деплоить в Cloud Run
/template/          содержимое будущего template-репо для страниц
  .github/workflows/pages.yml
  site.json
  pages/.gitkeep
  p/.gitkeep
  README.md         как поднять своё пространство
```

Репозиторий бота публичный: шаблонные репо скачивают из его релизов бинарник `build-index` без авторизации.

## 4. Репозиторий пространства (`template/`)

### Раскладка контента

- `pages/<slug>/index.html` + `pages/<slug>/meta.json` — **listed**-страницы, попадают в навигатор.
- `p/<random-id>/index.html` + `meta.json` — **unlisted**-страницы, в навигатор не попадают. `random-id` — 10 символов `[a-z0-9]`.
- `site.json` — `{ "title": "...", "description": "..." }`, заголовок навигатора.

### Соответствие путей в репо и URL

| В репо | В `_site/` | Публичный URL |
|---|---|---|
| `pages/<slug>/index.html` | `<slug>/index.html` | `<base>/<slug>/` |
| `p/<id>/index.html` | `p/<id>/index.html` | `<base>/p/<id>/` |
| — (генерируется) | `index.html` | `<base>/` |

`<base>` — `pages_base_url` пространства, например `https://owner.github.io/repo`. Listed-страницы «поднимаются» на уровень выше, чтобы ссылки были короткими. Unlisted остаются под `p/`, поэтому **slug `p` зарезервирован**.

Отображение «путь в репо → URL» реализуется **одной функцией в крейте `site`** (например, `public_url(base, repo_path)`). Её используют и генератор (ссылки в навигаторе), и бот (превью, ссылка после публикации, поллинг деплоя). Своих склеек URL ни в одном месте больше нет: именно из-за двух независимых мест и появилось это противоречие.
- `meta.json` пишет бот: `{ "title", "description", "listed", "published_at", "updated_at" }` (время в RFC 3339). **Никаких Telegram ID и имён авторов в репо**: репо может быть публичным, авторство хранится только в БД бота.

### Workflow `pages.yml`

- Триггер: push в `main`, плюс `workflow_dispatch`.
- Деплой через официальные `actions/configure-pages`, `actions/upload-pages-artifact`, `actions/deploy-pages` (Pages source = «GitHub Actions»).
- `concurrency: { group: pages, cancel-in-progress: false }`.
- Шаги: checkout → скачать `build-index` из релиза репо бота → проверить SHA-256 → `./build-index --root . --out _site` → upload → deploy.
- Версия и контрольная сумма бинарника зашиты в workflow (`env: BUILD_INDEX_VERSION`, `BUILD_INDEX_SHA256`). Не `latest`: бинарник исполняется в чужих репо с их `GITHUB_TOKEN`, поэтому версия фиксируется и проверяется. Обновление — осознанная правка двух строк.
- Rust-тулчейн в Action не ставим и ничего не компилируем: скачанный бинарник стартует за секунду, а сборка из исходников добавила бы 1–2 минуты к каждой публикации.

### Генератор `build-index` (крейт `site`)

- Синхронная CLI: `build-index --root <repo> --out <dir>`. Аргументы разбирать вручную или через `std::env::args`, без `clap`.
- Копирует `pages/<slug>/` в `_site/<slug>/` и `p/` в `_site/p/` (таблица выше). `meta.json` в `_site/` не копирует: он нужен только генератору.
- Если в `pages/` всё же оказалась папка `p` (руками, в обход бота), она пропускается с предупреждением в stderr.
- Генерирует `_site/index.html`: читает `site.json` и все `pages/*/meta.json`, сортирует по `updated_at` (новые сверху), рисует карточки: заголовок (ссылка на `<slug>/`), описание, дата обновления.
- Навигатор: один самодостаточный HTML-файл, inline CSS, светлая/тёмная тема через `prefers-color-scheme`, адаптивный, без JS (или минимум). Аккуратно, но без излишеств. Содержит `<meta name="robots" content="noindex, nofollow">`.
- Шаблон навигатора — строковая константа в `site` (`include_str!` из `.html`-файла в крейте), подстановка руками. Без шаблонизаторов.
- Все строки из `meta.json` экранировать (`&`, `<`, `>`, `"`, `'`). Функция экранирования — в `site`, бот использует её же.
- Битый `meta.json` или его отсутствие — страница пропускается с предупреждением в stderr, процесс завершается с кодом 0.
- Тип `Meta` (serde) определён в `site` и используется ботом при записи `meta.json`, поэтому схема не может разойтись.

### `template/README.md`

Пошагово: «Use this template» → Settings → Pages → Source: GitHub Actions → (фаза 1) создать fine-grained PAT с `Contents: RW` и `Pull requests: RW` только на этот репо / (фаза 2) установить GitHub App. Отдельно предупредить: **Pages публичен, страница доступна любому, у кого есть ссылка; не публикуйте то, что не готовы показать посторонним.**

## 5. Модель данных (Postgres)

Ориентир; правки по делу — в отчёте.

- `users(tg_id BIGINT PK, username TEXT NULL, first_name TEXT, created_at)`
- `spaces(id UUID PK, owner_tg_id BIGINT → users, github_owner TEXT, github_repo TEXT, auth_kind TEXT CHECK IN ('pat','app'), installation_id BIGINT NULL, pages_base_url TEXT, created_at, UNIQUE(github_owner, github_repo))`
- `memberships(space_id → spaces, tg_id → users, role TEXT CHECK IN ('owner','member'), created_at, PK(space_id, tg_id))`
- `invites(code TEXT PK, space_id, created_by, expires_at, max_uses INT, uses INT DEFAULT 0)`
- `pages(space_id, path TEXT, listed BOOL, title TEXT, author_tg_id BIGINT, created_at, updated_at, PK(space_id, path))`, где `path` — `pages/<slug>` или `p/<id>`
- `publications(id UUID PK, space_id, path, tg_id, action TEXT CHECK IN ('publish','update','delete'), pr_number INT NULL, merge_sha TEXT NULL, status TEXT, error TEXT NULL, created_at)` — аудит + основа для rate limit
- `pending_uploads(id UUID PK, tg_id, space_id, html BYTEA, title TEXT, description TEXT NULL, slug TEXT, listed BOOL, created_at)` — состояние диалога между «прислал файл» и «нажал Опубликовать». Протухает через 1 час (чистить при старте и раз в N минут). **Состояние диалога только в БД**, не в памяти: Cloud Run может перезапустить или сменить инстанс.

Фаза 1: при старте bootstrap-пространство из env (`BOOTSTRAP_*`) upsert'ится в `spaces`, владелец — в `users`/`memberships`. PAT хранится только в env, не в БД.

## 6. Поведение бота

### Доступ

- Любое обновление от пользователя, который не состоит ни в одном пространстве, получает короткий ответ «доступ по приглашению» и больше ничего. В GitHub не ходим.
- `/start inv_<code>` — принять инвайт: проверить срок и `uses < max_uses`, добавить в `memberships` как `member`, инкрементировать `uses`, сообщить, в какое пространство добавлен. Владельцу — уведомление «X присоединился».

### Публикация (основной поток)

1. Пользователь присылает документ. Принимаем `.html`/`.htm` или mime `text/html`. Остальное — вежливый отказ.
2. Если пользователь в нескольких пространствах — inline-кнопки выбора пространства (фаза 1: одно пространство, шаг пропускается).
3. Скачать файл (`getFile`) и провалидировать:
   - размер ≤ `MAX_HTML_BYTES` (по умолчанию 5 МБ);
   - валидный UTF-8;
   - похоже на HTML (`<!doctype html` или `<html`, без учёта регистра);
   - **предупреждение, не блок**: использование `window.claude.` без `?.` — такая страница зависит от рантайма Claude и на Pages может не работать.
4. Извлечь метаданные:
   - `title` — `<title>`, иначе имя файла без расширения;
   - `description` — `<meta name="description">`, иначе `<meta name="claude:search">`, иначе пусто (обрезать до ~300 символов по границе слова).
5. Предложить slug: транслитерация `title` → lowercase → `[a-z0-9-]`, схлопнуть дефисы, максимум 60 символов, непустой (fallback — `page-<6 random>`). Зарезервированные slug (`p`) отклоняются: при автогенерации добавляется суффикс `-1`, при ручном вводе — ошибка с объяснением. Список зарезервированных — константа в `site`, рядом с `public_url`.
6. Сохранить `pending_uploads`, показать превью: заголовок, описание, будущий URL, предупреждения. Кнопки:
   - **[Опубликовать]**
   - **[Изменить slug]** → бот ждёт следующее текстовое сообщение как slug (состояние в `pending_uploads`, валидация тем же правилом)
   - **[Сделать unlisted] / [Сделать listed]** — переключатель
   - **[Отмена]**
7. Конфликты slug (проверка по таблице `pages`):
   - страница с этим path уже есть и автор — этот пользователь → текст кнопки «Обновить существующую»;
   - автор другой → публикация недоступна, нужно сменить slug (владелец пространства может перезаписать чужую — кнопка «Перезаписать» только для `owner`). Автор страницы при перезаписи не меняется: права владельца от авторства не зависят, а автор не должен терять доступ к своей странице.
8. Rate limit: не больше `RATE_LIMIT_PER_HOUR` (по умолчанию 20) записей в `publications` от пользователя за час.
9. Перед коммитом: если в `<head>` нет `<meta name="robots"`, вставить `<meta name="robots" content="noindex, nofollow">` сразу после открывающего `<head>` (если `<head>` нет — после `<html…>`; если нет и его — в начало). Больше HTML не трогаем никак. Зачем: `robots.txt` у project pages (`user.github.io/repo/`) не работает, поисковик ищет его только в корне домена, так что запрет индексации возможен только через meta в каждой странице.
10. Git (один атомарный коммит через Git Data API):
    - взять sha `main` → создать blobs (`index.html`, `meta.json`) → tree с `base_tree` → commit → ref `refs/heads/publish/<slug>-<6 random>`;
    - открыть PR «Publish: <title>» (для обновления — «Update: <title>»), в теле — «Published via htmldrop» и path;
    - сразу смержить (squash), удалить ветку;
    - записать `publications` (pr_number, merge_sha, status) и upsert в `pages`.
11. Ответить «Опубликовано, жду деплой…», затем в фоне поллить URL страницы (GET с cache-busting query `?v=<merge_sha>`, каждые 10 с, таймаут 10 мин), пока не придёт 200 и SHA-256 тела не совпадёт с SHA-256 того, что мы закоммитили (Pages отдаёт файл как есть). Тогда отредактировать сообщение: ссылка на страницу + ссылка на навигатор. Таймаут — сообщение «PR смержен, но деплой не подтвердился за 10 минут» + ссылка на Actions репо.
12. Если публиковал не владелец — владельцу уведомление: кто, что, ссылка, кнопки **[Открыть]** (URL) и **[Снести]**.

Ошибки GitHub на любом шаге: пользователю — понятное сообщение без технических деталей и токенов, в лог — подробности, в `publications` — `status='failed'` + `error`. Если ветка уже создана, а merge упал — попытаться закрыть PR и удалить ветку.

### Удаление

- Такой же PR-поток: tree с `base_tree`, в котором файлы страницы удаляются (`sha: null`), PR «Delete: <title>», merge, удалить строку из `pages`, записать `publications`.
- Удалять может автор страницы или владелец пространства. Кнопка «Снести» из уведомления — только владелец (проверять роль при обработке callback, а не только при показе кнопки).

### Команды

- `/start [inv_<code>]`, `/help`
- `/list` — мои страницы в пространстве (владелец видит все), с кнопками «Открыть» / «Удалить»
- `/delete <slug|id>` — удалить (с подтверждением)
- `/invite` (owner) — создать инвайт: срок 7 дней, `max_uses` 1 по умолчанию, `/invite 5` — на 5 использований; ответ — ссылка `https://t.me/<bot_username>?start=inv_<code>`
- `/members` (owner) — список участников с кнопкой «Удалить из пространства»
- `/connect` и `/spaces` — фаза 2

### Telegram-детали

- Сообщения в `ParseMode::Html`, весь пользовательский и файловый текст экранировать.
- `callback_data` ≤ 64 байт: кладём короткий префикс действия + UUID (`pub:<uuid>`), не данные.
- Каждый callback перепроверяет права и актуальность (pending не протух, пользователь — его автор).

## 7. Режимы запуска и деплой

- `BOT_MODE=polling` — для локальной разработки, без HTTP-входа от Telegram (axum всё равно поднимает `/healthz`).
- `BOT_MODE=webhook` — прод: при старте `setWebhook` на `${PUBLIC_BASE_URL}/telegram` с `secret_token`; входящие запросы без верного заголовка `X-Telegram-Bot-Api-Secret-Token` отклоняются.
- Слушать `0.0.0.0:$PORT` (Cloud Run задаёт `PORT`).
- Обработчик webhook отвечает быстро, долгая работа (GitHub, поллинг деплоя) идёт в `tokio::spawn`. **Важно для Cloud Run:** по умолчанию CPU выделяется только пока обрабатывается запрос, и фоновые задачи после ответа замораживаются. Деплой с `--no-cpu-throttling` (CPU always allocated). Объяснить это в `deploy/README.md`.
- Graceful shutdown по SIGTERM.
- `Dockerfile`: multi-stage, сборка `-p bot` в `rust:<версия>-slim` (или с `cargo-chef` для кеша зависимостей), рантайм — `gcr.io/distroless/cc-debian12` или `debian:bookworm-slim` + ca-certificates. sqlx — с offline-режимом (`.sqlx/` в репо, `SQLX_OFFLINE=true` при сборке), чтобы образ собирался без БД.
- `deploy/README.md`: Artifact Registry, сборка (Cloud Build или локальный docker), секреты в Secret Manager → `--set-secrets`, `gcloud run deploy` с `--no-cpu-throttling --min-instances 0 --max-instances 1`, настройка Neon (ниже), регистрация webhook.

### Neon

- Использовать **прямую** (direct) строку подключения, не `-pooler`. Пулер Neon — это PgBouncer в transaction mode, а sqlx активно использует prepared statements и держит свой пул. Плюс миграции надёжнее гонять по прямому соединению. Нагрузка крошечная, так что лимит прямых соединений не проблема.
- `sslmode=require` в `DATABASE_URL`; sqlx с rustls.
- Пул sqlx маленький: `max_connections` 5, `acquire_timeout` ~10 с. Neon засыпает после ~5 минут простоя и просыпается за сотни миллисекунд. Первый запрос после сна чуть медленнее, на это и нужен таймаут с запасом.
- Для локальной разработки — отдельная ветка (branch) Neon в том же проекте (`DATABASE_URL` в `.env`), прод-база не трогается. Альтернатива — локальный Postgres в docker, описать оба варианта в `deploy/README.md` в двух строках.

### Переменные окружения

```
BOT_MODE=polling|webhook
TELEGRAM_BOT_TOKEN=
TELEGRAM_WEBHOOK_SECRET=        # webhook mode
PUBLIC_BASE_URL=                # https://<cloud-run-url>, webhook mode и фаза 2
DATABASE_URL=
PORT=8080
MAX_HTML_BYTES=5242880
RATE_LIMIT_PER_HOUR=20
RUST_LOG=info

# фаза 1
BOOTSTRAP_OWNER_TG_ID=
BOOTSTRAP_GITHUB_OWNER=
BOOTSTRAP_GITHUB_REPO=
BOOTSTRAP_GITHUB_TOKEN=         # fine-grained PAT: Contents RW, Pull requests RW, один репо
BOOTSTRAP_PAGES_BASE_URL=       # https://<owner>.github.io/<repo>

# фаза 2
GITHUB_APP_ID=
GITHUB_APP_SLUG=
GITHUB_APP_PRIVATE_KEY=         # PEM
GITHUB_APP_CLIENT_ID=
GITHUB_APP_CLIENT_SECRET=
SPACE_CREATORS=                 # пусто = создавать пространства может любой; иначе список tg_id через запятую
```

## 8. Фаза 2: GitHub App (мультитенантность)

- **Права App:** Contents RW, Pull requests RW, Pages Read (чтобы получить `html_url` через `GET /repos/{o}/{r}/pages` и проверить, что Pages включён). Больше ничего. Webhook App не обязателен.
- Включить «Request user authorization (OAuth) during installation». Setup URL: `${PUBLIC_BASE_URL}/github/setup`.
- **Подключение:**
  1. `/connect` → бот создаёт одноразовый `state` (в БД, TTL 15 мин, привязан к tg_id) и даёт ссылку `https://github.com/apps/<slug>/installations/new?state=<state>`.
  2. GitHub редиректит на `/github/setup?installation_id=…&setup_action=…&code=…&state=…`.
  3. Сервер: проверить и погасить `state`; обменять `code` на user token; через `GET /user/installations` убедиться, что `installation_id` действительно доступен этому GitHub-пользователю (иначе подменённый `installation_id` подключил бы чужой репо); получить репозитории установки.
  4. Один репо → проверить Pages, создать `space` (`auth_kind='app'`), пользователь — owner. Несколько репо → бот в Telegram спрашивает, какой подключить.
  5. Браузеру — простая HTML-страница «Готово, вернитесь в Telegram».
- **Токены:** installation token получать через octocrab по `installation_id` при каждой операции (или кешировать в памяти до истечения). User token после проверки не хранить.
- Если GitHub отвечает 401/404 по установке (App удалён) — пометить пространство отключённым, уведомить владельца.
- `/spaces` — список моих пространств, роль, кнопки «отключить» (owner).
- Bootstrap-пространство с PAT продолжает работать как раньше.
- Выбор клиента — простая функция «по `space` вернуть готовый `Octocrab`», `match` по `auth_kind`. Без трейтов.

## 9. Тесты

- Юнит: slug (кириллица, эмодзи, пустой результат, длина), извлечение title/description, вставка robots-meta (есть `<head>`, нет `<head>`, уже есть robots, `<HEAD>` в верхнем регистре, `<header>` не путать с `<head>`), детектор `window.claude.`, валидация файла, экранирование.
- `site`: тест рендера на фикстурах во временной директории (несколько страниц, битый `meta.json`, отсутствующий `site.json`, экранирование, сортировка).
- Интеграционный тест публикации в реальный тестовый репо — опционально, только при заданных env, по умолчанию пропускается.

## 10. Этапы

После каждого этапа — стоп и отчёт.

- **M0. Каркас.** Крейт, конфиг из env, логи, Postgres + миграции, bootstrap-пространство, axum с `/healthz`, polling-режим, `/start`, `/help`, проверка whitelist. Инвайты (`/invite`, `/start inv_…`, `/members`).
- **M1. Шаблон пространства.** Крейт `site` (типы, рендер, `build-index`), `release.yml`, `ci.yml`, `template/` целиком: workflow, `site.json`, README. Проверяется вручную: тег `v0.1.0` → релиз с бинарником → репо из шаблона с версией и SHA-256 этого релиза → ручной коммит страницы → навигатор и страница открываются.
- **M2. Публикация.** Полный поток из раздела 6 с PAT: приём файла, валидация, метаданные, slug, превью с кнопками, robots-meta, коммит через Git Data API, PR, merge, поллинг деплоя, обновление существующей страницы, конфликты, rate limit.
- **M3. Управление.** `/list`, `/delete`, удаление через PR, уведомления владельцу с «Снести». Плюс видимость репо: бот через API узнаёт, приватный ли репо пространства. Если публичный — при выборе unlisted предупреждает, что страница видна в списке файлов репо. При удалении (в любом репо) сообщает, что страница остаётся в истории git. То же — в README шаблона.
- **M4. Прод.** Webhook-режим, Dockerfile, sqlx offline, `deploy/README.md`, graceful shutdown. Плюс восстановление поллинга деплоя после рестарта: `chat_id`/`message_id` сообщения о статусе хранятся в `publications`, при старте незавершённые записи моложе 10 минут подхватываются и поллинг продолжается.
- **M5. Фаза 2.** GitHub App, `/connect`, `/spaces`, мультитенантность.

## 11. Бэклог (после M5, не делать сейчас)

- **Три языка интерфейса: en, es, ru.** Язык по умолчанию — из `language_code` пользователя в Telegram, с ручным переключением (`/language`); выбор хранится в `users`. Описания команд — через `setMyCommands` с `language_code`.
- **Управление пространствами:** выйти из пространства самому, владелец исключает участника, переключение активного пространства (дополняет `/spaces` из фазы 2).
- **Удаление и замена страниц:** доработать UX потоков из раздела 6 (замена — новая версия файла по тому же slug, явная кнопка в `/list`).
- **Нормальный UI/UX:** меню команд, понятные пустые состояния, единый стиль сообщений и кнопок, онбординг после `/start`.
- **Язык навигатора** — настройка пространства: `lang` в `site.json`, тексты навигатора по нему.
- **Вводный гайд:** как сделать HTML-страницу с помощью AI (включая готовый промпт: самодостаточный HTML, префикс ключей `localStorage` по slug, без жёсткой зависимости от `window.claude`) и как поднять своё пространство. Команда `/guide` + раздел в README шаблона.

### Что закладываем уже сейчас (с M2)

Все пользовательские тексты бота — **в одном модуле** (`texts.rs` или подобный): функции или константы, а не строковые литералы по хендлерам. Пока язык один — русский, и никаких i18n-крейтов не нужно. Смысл в том, что потом перевод — это замена одного модуля, а не поиск строк по всему коду. Это единственное требование из бэклога, которое действует до M5.

### Шаблон отчёта

```
## Этап Mx — готово / частично
Что сделано: …
Как проверить руками: шаги
Решения, принятые мной (и почему): …
Отклонения от SPEC: …
Новые зависимости: …
Открытые вопросы / что смущает: …
```
