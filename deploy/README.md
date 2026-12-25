# Deploying the bot

The bot runs on Google Cloud Run and keeps its data in Postgres on Neon. You need a Google Cloud project with billing enabled, the [gcloud CLI](https://cloud.google.com/sdk/docs/install), a [Neon](https://neon.com) account, a bot token from @BotFather, and a space repository set up as described in [`template/README.md`](../template/README.md).

> **One token, one running bot.** Telegram delivers updates either to a webhook or to polling, never to both. Starting the bot locally in polling mode with the production token removes the production webhook, and the deployed bot goes silent until its next start. Create a second bot in @BotFather for local development.

## 1. Database (Neon)

1. Create a project in a region close to the Cloud Run region you are going to use.
2. Copy the **direct** connection string: turn "Connection pooling" off, so that the host name does not contain `-pooler`. The pooler is PgBouncer in transaction mode, while sqlx keeps its own pool and relies on prepared statements.
3. Make sure it ends with `?sslmode=require`. Neon may also add `&channel_binding=require`; remove it, sqlx does not know this parameter and logs a warning.

The bot creates and migrates its tables when it starts.

## 2. Google Cloud project

Run all commands below in the same terminal, from the root of this repository.

```bash
export PROJECT=my-project REGION=europe-west1 SERVICE=htmldrop
```

```bash
gcloud config set project "$PROJECT"
gcloud services enable run.googleapis.com artifactregistry.googleapis.com cloudbuild.googleapis.com secretmanager.googleapis.com billingbudgets.googleapis.com
gcloud artifacts repositories create bots --repository-format=docker --location="$REGION"
gcloud iam service-accounts create "$SERVICE"
```

The new service account is what the bot runs as. It gets access to its five secrets and to nothing else.

### Budget alert

The bot should fit into the free tier. A budget tells you by email if it does not. The amount is in the currency of your billing account:

```bash
gcloud billing budgets create --display-name="$SERVICE" --budget-amount=5 \
  --billing-account="$(gcloud billing projects describe "$PROJECT" --format='value(billingAccountName.basename())')" \
  --filter-projects="projects/$PROJECT" \
  --threshold-rule=percent=0.5 --threshold-rule=percent=1.0
```

Emails go to the administrators and users of the billing account. **A budget only warns, it does not stop the spending.** If the command is refused, you lack the "Billing Account Costs Manager" role; the same can be done in the console under Billing → Budgets & alerts.

## 3. Secrets

`read -rs` keeps the values off the screen and out of the shell history. The webhook secret is random; you never need to see it.

```bash
add_secret() {
  gcloud secrets create "$1" --data-file=- \
    && gcloud secrets add-iam-policy-binding "$1" --role=roles/secretmanager.secretAccessor \
         --member="serviceAccount:$SERVICE@$PROJECT.iam.gserviceaccount.com" >/dev/null
}
```

```bash
openssl rand -hex 32 | add_secret telegram-webhook-secret
```

```bash
echo "Bot token:"; read -rs V; printf %s "$V" | add_secret telegram-bot-token; unset V
```

```bash
echo "Neon connection string:"; read -rs V; printf %s "$V" | add_secret database-url; unset V
```

### GitHub App

The App is how the bot gets access to repositories.

1. Open [github.com/settings/apps/new](https://github.com/settings/apps/new) and fill in, with the address from [Settings](#4-settings) instead of `<PUBLIC_BASE_URL>`:
   - **GitHub App name:** what people see when they give access, for example `htmldrop`. It has to be unique on GitHub and becomes the slug.
   - **Homepage URL:** the address of this repository.
   - **Redirect URI** (GitHub used to call it Callback URL): `<PUBLIC_BASE_URL>/github/callback`. Leave "Allow wildcard matching" off.
   - **Request user authorization (OAuth) during installation:** off. With it GitHub does not allow a Setup URL.
   - **Setup URL:** `<PUBLIC_BASE_URL>/github/setup`, and tick **Redirect on update**.
   - **Webhook → Active:** off.
   - **Repository permissions:** Contents — Read and write, Pull requests — Read and write, Pages — Read-only. Nothing else.
   - **Where can this GitHub App be installed:** "Any account" if other people will connect their repositories.
2. On the App's page note the **App ID**, the **Client ID** and the slug (the end of the public link `https://github.com/apps/<slug>`). They are not secret.
3. Press **Generate a new client secret** and store it:

   ```bash
   echo "Client secret:"; read -rs V; printf %s "$V" | add_secret github-app-client-secret; unset V
   ```

4. Press **Generate a private key**. The browser downloads a `.pem` file. Store it, then delete the file: anyone who has it can act as the App in every connected repository.

   ```bash
   add_secret github-app-private-key < ~/Downloads/<file>.pem
   ```

## 4. Settings

The bot has to know its own address before the first deploy. Cloud Run makes it predictable: `https://<service>-<project number>.<region>.run.app`.

```bash
export PUBLIC_BASE_URL="https://$SERVICE-$(gcloud projects describe "$PROJECT" --format='value(projectNumber)').$REGION.run.app"
```

Put your own values here (they are not secret) and save them outside the repository:

```bash
cat > ~/htmldrop-env.yaml <<EOF
BOT_MODE: webhook
PUBLIC_BASE_URL: "$PUBLIC_BASE_URL"
GITHUB_APP_ID: "123456"
GITHUB_APP_SLUG: htmldrop
GITHUB_APP_CLIENT_ID: Iv23...
SPACE_CREATORS: "123456789"
BOT_ADMIN: "123456789"
EOF
```

`SPACE_CREATORS` says who can use `/connect`: a comma-separated list of Telegram ids, starting with yours. **Empty or missing means nobody.** `"*"` means everyone; before you use it, set `BOT_ADMIN` and read [Other people's data](#other-peoples-data).

`BOT_ADMIN` is one Telegram id, yours. Only this person can block people and spaces, see [Blocking](#blocking). Without it nobody can.

The limits have defaults, add them only to change something:

| Variable | Default | Limit |
|---|---|---|
| `RATE_LIMIT_PER_HOUR` | 20 | publications by one person per hour |
| `CONNECTS_PER_HOUR` | 5 | `/connect` by one person per hour |
| `MAX_SPACES_PER_PERSON` | 5 | connected spaces of one person |
| `MAX_MEMBERS_PER_SPACE` | 50 | members of a space with its owner, 50 at most |
| `MAX_PAGES_PER_SPACE` | 500 | pages in a space; also when they are found in the repository |
| `MAX_HTML_BYTES` | 5242880 | size of one file |
| `MAX_DRAFTS_BYTES` | 104857600 | size of all files that wait to be published; keep it well below the size of your database |

## 5. Build

```bash
export IMAGE="$REGION-docker.pkg.dev/$PROJECT/bots/htmldrop:$(git rev-parse --short HEAD)"
```

Cloud Run needs a linux/amd64 image. Cloud Build machines are x86-64, so they produce exactly that whatever computer you have, and you do not need Docker. It uploads this directory without the files listed in `.gitignore`, so `.env` stays on your machine:

```bash
gcloud builds submit --tag "$IMAGE"
```

If it fails with a permission error, the project's build service account lacks a role: grant it `roles/cloudbuild.builds.builder`.

The alternative is local Docker. Do not drop `--platform`: without it a Mac with Apple silicon builds an arm64 image, which Cloud Run refuses to start. The emulated build is slower.

```bash
gcloud auth configure-docker "$REGION-docker.pkg.dev"
docker build --platform linux/amd64 -t "$IMAGE" .
docker push "$IMAGE"
```

## 6. Deploy

```bash
gcloud run deploy "$SERVICE" --image "$IMAGE" --region "$REGION" \
  --service-account "$SERVICE@$PROJECT.iam.gserviceaccount.com" \
  --allow-unauthenticated \
  --no-cpu-throttling --min-instances 0 --max-instances 1 \
  --env-vars-file ~/htmldrop-env.yaml \
  --set-secrets TELEGRAM_BOT_TOKEN=telegram-bot-token:latest,TELEGRAM_WEBHOOK_SECRET=telegram-webhook-secret:latest,DATABASE_URL=database-url:latest,GITHUB_APP_PRIVATE_KEY=github-app-private-key:latest,GITHUB_APP_CLIENT_SECRET=github-app-client-secret:latest
```

- `--no-cpu-throttling` is required. The bot answers Telegram at once and then commits the page and waits for the deploy in the background. By default Cloud Run takes the CPU away as soon as the response is sent, and that work would freeze.
- `--min-instances 0` lets the bot sleep when nobody uses it. The next message wakes it up; the first answer takes a few seconds longer.
- `--max-instances 1` is enough for the load and keeps the order of messages simple.
- `--allow-unauthenticated` lets Telegram in. The bot rejects webhook requests without the secret header.

The webhook is registered by the bot itself at every start, there is no separate step. It is deliberately not removed at shutdown: a sleeping bot is woken up by that very webhook.

## 7. Check

The log should contain `webhook registered`:

```bash
gcloud logging read "resource.type=cloud_run_revision AND resource.labels.service_name=$SERVICE" \
  --project "$PROJECT" --freshness 1h --limit 20 --order desc \
  --format 'value(timestamp, jsonPayload.level, jsonPayload.fields.message, textPayload)'
```

(`gcloud run services logs read` crashes on some of the bot's log entries in gcloud 548.)

Then send `/connect` to the bot, connect your space and publish a page. The first request must answer `ok`; the second one has no webhook secret and must get `401`:

```bash
curl "$PUBLIC_BASE_URL/health"
```

```bash
curl -s -o /dev/null -w '%{http_code}\n' -X POST "$PUBLIC_BASE_URL/telegram"
```

If the bot is silent, ask Telegram what it sees (`last_error_message`):

```bash
echo "Bot token:"; read -rs V; curl -s "https://api.telegram.org/bot$V/getWebhookInfo"; unset V
```

## Blocking

These commands work only for `BOT_ADMIN`. They are not in the menu, and for everyone else the bot does not know them.

- `/block` and `/unblock` take a Telegram id, `@username`, `owner/repository`, or a link to a page, a site or a repository. The bot shows who or what it is and asks to confirm a block.
- A repository that has no space in the bot, for example because its owner has sent `/forget_me`, is looked up on GitHub and blocked together with the GitHub account of its owner. If the owner is an organization, the people behind it are not blocked: use `github:<id>` for them.
- `/block repo:<id>` and `/block github:<id>` work without GitHub. Both ids are on `https://api.github.com/repos/<owner>/<repository>`: `id`, and `id` inside `owner`. For the id of any account open `https://api.github.com/users/<login>`.
- `/blocked` lists the blocks, with buttons to lift them.

| | Blocked person | Blocked space |
|---|---|---|
| What stops | everything except `/forget_me` and `/privacy`; publishing and invites in all their spaces | publishing and invites, for everyone |
| What still works | spaces of other people, where they were a member | deleting pages, the list of members |
| Cannot connect repositories | the person and the GitHub accounts of their spaces | the GitHub account of its owner; nobody can connect this repository |

Published pages stay online: the bot does not change other people's repositories on its own. A harmful page can be [reported to GitHub](https://docs.github.com/en/communities/maintaining-your-safety-on-github/reporting-abuse-or-spam). A block is stored by ids, so renaming, a new `/connect` or `/forget_me` does not lift it.

## Other people's data

The bot stores data of the people who use it, and you answer for it. `/privacy` and [`PRIVACY.md`](../PRIVACY.md) describe the hosted bot. If you run your own, write your own policy (operator, contact, services, regions) and change `CONTACT`, `PRIVACY_URL` and the terms in `privacy` and `forget_confirm` in [`texts.rs`](../crates/bot/src/texts.rs).

How long the logs and the database's history are kept is set in Google Cloud and Neon, not in the bot:

```bash
gcloud logging buckets list --location=global
```

```bash
neon projects get <project id> -o json
```

## Updating

Repeat step 5 and step 6. The new instance takes over deploys that the old one was still waiting for.

### Rolling back

Every deploy keeps the previous revision. This sends all traffic back to it:

```bash
gcloud run revisions list --service "$SERVICE" --region "$REGION"
```

```bash
gcloud run services update-traffic "$SERVICE" --region "$REGION" --to-revisions <revision>=100
```

Then deploy again when the problem is fixed, and return to the newest revision with `--to-latest`.

A rollback does not touch the database: migrations that have been applied stay, and the bot starts on a schema newer than itself. Most migrations only add things. For those that remove something, first run the SQL [below](#sql-before-a-rollback). **Versions before `7e9f23b` do not:** they stop with "migration 6 was previously applied but is missing". Before the first deploy of a version with migration 6, deploy `7e9f23b` (or the merge commit of pull request 1, which has the same code), so that there is something to return to.

### Secrets

To change a secret, add a version and deploy again; running instances keep the old value:

```bash
echo "New client secret:"; read -rs V; printf %s "$V" | gcloud secrets versions add github-app-client-secret --data-file=-; unset V
```

The App's private key and client secret do not expire. If one of them leaks, make a new one on the App's page, store it as above, deploy, and then delete the old one on GitHub.

### Updating from versions before M6

Those versions did not remember which GitHub account connected a repository. After the update such spaces are shown as disconnected, and nobody can publish there. The owner of each space sends `/connect` once, and its pages and members are back. After a rollback the previous version works with all of them as before.

### SQL before a rollback

Run it in the Neon console before the traffic goes to the old version.

| To a version before | Without it | SQL |
|---|---|---|
| migration 12 (`/index`) | `/connect` fails, everything else works | below |

```sql
ALTER TABLE spaces ADD COLUMN auth_kind TEXT NOT NULL DEFAULT 'app' CHECK (auth_kind IN ('pat', 'app'));
```

The same migration also removed `users.created_at` and `invites.created_at`. No version reads them. To have them back anyway:

```sql
ALTER TABLE users ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();
ALTER TABLE invites ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();
```

The columns may stay when you return to the newer version.

### Rolling back to versions before M6b

They do not know about blocks and limits: until you return to the newer version, blocked people can use the bot again. Nothing is lost, the blocks are in force again after that.

### Moving from a personal token

Versions up to `1393d58` could serve one repository with a personal access token (`BOOTSTRAP_*`). The token is not supported anymore. To move such a space:

1. Deploy the version you already have without the `BOOTSTRAP_*` variables, but with the GitHub App settings.
2. Send `/connect` as the owner of the space and give the App access to the same repository. The bot answers that the pages and members are back.
3. Deploy the new version, then delete the token on GitHub and the `github-token` secret.

If you deploy the new version first, the space is shown as disconnected until step 2 is done. Nothing is lost.

## Costs and limits

- Cloud Run bills an instance for as long as it exists, up to 15 minutes after the last message. The free tier is 240,000 vCPU-seconds a month, or about 65 hours. Check the [current prices](https://cloud.google.com/run/pricing).
- Neon's free plan suspends the database after 5 idle minutes; the bot allows for the wake-up time.
- Cloud Run may stop an idle instance at any time, even while the bot waits for a deploy. The status message then says "waiting for the deploy" until the bot wakes up: at startup it settles everything it left unfinished in the last 24 hours.

## Local development

Set `BOT_MODE=polling`, use a separate bot token, and point `DATABASE_URL` in `.env` at one of:

- a separate Neon branch of the same project: `neon branches create --name dev`, or the Neon console;
- a local Postgres: `docker run -d --name htmldrop-pg -e POSTGRES_PASSWORD=dev -e POSTGRES_DB=htmldrop -p 5432:5432 postgres:17`, then `DATABASE_URL=postgres://postgres:dev@localhost:5432/htmldrop`.

Create a separate GitHub App too: the production one sends browsers to the production bot. `/connect` needs an `https` address that your browser can open, so start a tunnel, for example `cloudflared tunnel --url http://localhost:8080`, and put its address into `PUBLIC_BASE_URL` and into the App's Redirect URI and Setup URL. The tunnel is needed only for connecting; afterwards the bot works without it.
