//! Postgres access: pool, migrations and queries.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use site::Lang;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub async fn connect(database_url: &str) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        // Neon wakes up from suspend in a few hundred ms; leave plenty of headroom.
        .acquire_timeout(Duration::from_secs(10))
        .connect(database_url)
        .await
        .context("connecting to Postgres")?;
    let mut migrator = sqlx::migrate!();
    // Migrations only add things, so this version also works on a newer schema.
    // Without this it would refuse to start there, and a rollback would fail.
    migrator.set_ignore_missing(true);
    migrator.run(&pool).await.context("running migrations")?;
    Ok(pool)
}

/// The language to speak with somebody who has just written. It is remembered at their
/// first message, `telegram` is what Telegram says. Nothing is stored about people the bot
/// does not know.
pub async fn language(pool: &PgPool, tg_id: i64, telegram: Lang) -> Result<Lang> {
    let known = sqlx::query_scalar!("SELECT language FROM users WHERE tg_id = $1", tg_id)
        .fetch_optional(pool)
        .await?;
    match known {
        None => Ok(telegram),
        Some(Some(code)) => Ok(Lang::from_code(&code).unwrap_or_default()),
        Some(None) => {
            sqlx::query!(
                "UPDATE users SET language = $2 WHERE tg_id = $1 AND language IS NULL",
                tg_id,
                telegram.code()
            )
            .execute(pool)
            .await?;
            Ok(telegram)
        }
    }
}

/// The language of somebody else, who gets a message because of what another person did.
pub async fn language_of(pool: &PgPool, tg_id: i64) -> Lang {
    let code = sqlx::query_scalar!("SELECT language FROM users WHERE tg_id = $1", tg_id)
        .fetch_optional(pool)
        .await;
    match code {
        Ok(code) => code
            .flatten()
            .and_then(|c| Lang::from_code(&c))
            .unwrap_or_default(),
        // The message matters more than its language.
        Err(e) => {
            tracing::warn!(error = ?e, "failed to read a language");
            Lang::default()
        }
    }
}

/// `/language`. The person may be new to the database: whoever may connect a repository
/// is not there before they do.
pub async fn set_language(pool: &PgPool, who: &Account) -> Result<()> {
    sqlx::query!(
        r#"INSERT INTO users (tg_id, username, first_name, language) VALUES ($1, $2, $3, $4)
           ON CONFLICT (tg_id) DO UPDATE SET language = EXCLUDED.language"#,
        who.tg_id,
        who.username,
        who.first_name,
        who.lang.code()
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Refreshes the display name of a user who already exists (members only).
pub async fn refresh_user(
    pool: &PgPool,
    tg_id: i64,
    username: Option<&str>,
    first_name: &str,
) -> Result<()> {
    sqlx::query!(
        r#"UPDATE users SET username = $2, first_name = $3
           WHERE tg_id = $1 AND (username IS DISTINCT FROM $2 OR first_name <> $3)"#,
        tg_id,
        username,
        first_name
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// A space as seen by one of its members.
#[derive(Clone)]
pub struct Membership {
    pub space_id: Uuid,
    pub role: String,
    pub owner_tg_id: i64,
    pub github_owner: String,
    pub github_repo: String,
    /// GitHub's id of the repository.
    pub repo_id: Option<i64>,
    pub installation_id: Option<i64>,
    pub pages_base_url: String,
    /// The bot does not work with the repository until the owner connects it again.
    /// This includes spaces of earlier versions, without an installation of the App
    /// or without the owner's GitHub account.
    pub disconnected: bool,
    /// The owner's account on GitHub.
    pub owner_github_id: Option<i64>,
    /// GitHub has said lately that the owner is an administrator.
    pub admin_checked: bool,
    /// The bot's administrator has blocked it: no publishing and no invites.
    pub blocked: bool,
}

impl Membership {
    pub fn is_owner(&self) -> bool {
        self.role == "owner"
    }

    /// Where to look when a deploy does not finish.
    pub fn actions_url(&self) -> String {
        format!(
            "https://github.com/{}/{}/actions",
            self.github_owner, self.github_repo
        )
    }

    pub fn name(&self) -> String {
        space_name(&self.github_owner, &self.github_repo)
    }
}

fn space_name(github_owner: &str, github_repo: &str) -> String {
    // See `free_name` for what follows '~'; GitHub does not allow it in names.
    let repo = github_repo.split('~').next().unwrap_or_default();
    format!("{github_owner}/{repo}")
}

/// All spaces of a user, including disconnected ones.
pub async fn memberships(pool: &PgPool, tg_id: i64) -> Result<Vec<Membership>> {
    let rows = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo,
                  s.repo_id, s.installation_id, s.pages_base_url,
                  (s.disconnected_at IS NOT NULL OR s.installation_id IS NULL
                   OR s.owner_github_id IS NULL) AS "disconnected!",
                  s.owner_github_id,
                  (s.admin_checked_at > now() - interval '24 hours') IS TRUE AS "admin_checked!",
                  EXISTS (SELECT 1 FROM blocks b
                          WHERE b.kind = 'repo' AND b.id = s.repo_id) AS "blocked!"
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE m.tg_id = $1
           ORDER BY m.created_at"#,
        tg_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// A connected space as `tg_id` sees it; `None` if it is disconnected or theirs no more.
pub async fn membership(pool: &PgPool, space_id: Uuid, tg_id: i64) -> Result<Option<Membership>> {
    let row = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo,
                  s.repo_id, s.installation_id, s.pages_base_url,
                  (s.disconnected_at IS NOT NULL OR s.installation_id IS NULL
                   OR s.owner_github_id IS NULL) AS "disconnected!",
                  s.owner_github_id,
                  (s.admin_checked_at > now() - interval '24 hours') IS TRUE AS "admin_checked!",
                  EXISTS (SELECT 1 FROM blocks b
                          WHERE b.kind = 'repo' AND b.id = s.repo_id) AS "blocked!"
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE m.space_id = $1 AND m.tg_id = $2
             AND s.disconnected_at IS NULL AND s.installation_id IS NOT NULL
             AND s.owner_github_id IS NOT NULL"#,
        space_id,
        tg_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// The space as `tg_id` sees it, even if they have left it since: whoever started
/// a publication still gets its result.
pub async fn space_of(pool: &PgPool, space_id: Uuid, tg_id: i64) -> Result<Membership> {
    let row = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, COALESCE(m.role, 'member') AS "role!", s.owner_tg_id,
                  s.github_owner, s.github_repo,
                  s.repo_id, s.installation_id, s.pages_base_url,
                  (s.disconnected_at IS NOT NULL OR s.installation_id IS NULL
                   OR s.owner_github_id IS NULL) AS "disconnected!",
                  s.owner_github_id,
                  (s.admin_checked_at > now() - interval '24 hours') IS TRUE AS "admin_checked!",
                  EXISTS (SELECT 1 FROM blocks b
                          WHERE b.kind = 'repo' AND b.id = s.repo_id) AS "blocked!"
           FROM spaces s LEFT JOIN memberships m ON m.space_id = s.id AND m.tg_id = $2
           WHERE s.id = $1"#,
        space_id,
        tg_id
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn create_invite(
    pool: &PgPool,
    code: &str,
    space_id: Uuid,
    created_by: i64,
    expires_at: DateTime<Utc>,
    max_uses: i32,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO invites (code, space_id, created_by, expires_at, max_uses) VALUES ($1, $2, $3, $4, $5)",
        code,
        space_id,
        created_by,
        expires_at,
        max_uses
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub enum InviteOutcome {
    Joined(Membership),
    AlreadyMember(Membership),
    /// Unknown code, expired, or out of uses. The same for a blocked space.
    Invalid,
    /// The space has no room for one more member. The use is not counted.
    Full,
}

/// Accepts an invite atomically: the use is only counted when a new member is added.
pub async fn accept_invite(
    pool: &PgPool,
    code: &str,
    who: &Account,
    max_members: u32,
) -> Result<InviteOutcome> {
    let tg_id = who.tg_id;
    let mut tx = pool.begin().await?;
    // The space goes first, as in `forget`: another order could end in a deadlock.
    // Its lock also makes people who join at once count one by one.
    sqlx::query!(
        "SELECT id FROM spaces WHERE id = (SELECT space_id FROM invites WHERE code = $1) FOR UPDATE",
        code
    )
    .fetch_optional(&mut *tx)
    .await?;
    let invite = sqlx::query!(
        r#"SELECT i.space_id,
                  (i.expires_at > now() AND i.uses < i.max_uses
                   AND s.disconnected_at IS NULL AND s.installation_id IS NOT NULL
                   AND s.owner_github_id IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM blocks b
                                   WHERE b.kind = 'repo' AND b.id = s.repo_id)) AS "usable!",
                  (SELECT count(*) FROM memberships m WHERE m.space_id = s.id) AS "members!"
           FROM invites i JOIN spaces s ON s.id = i.space_id
           WHERE i.code = $1 FOR UPDATE OF i"#,
        code
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(invite) = invite else {
        return Ok(InviteOutcome::Invalid);
    };
    // An existing member re-opening a spent link should hear "already a member",
    // so membership is checked before the invite's validity.
    if let Some(m) = membership(pool, invite.space_id, tg_id).await? {
        return Ok(InviteOutcome::AlreadyMember(m));
    }
    if !invite.usable {
        return Ok(InviteOutcome::Invalid);
    }
    if invite.members >= i64::from(max_members) {
        return Ok(InviteOutcome::Full);
    }

    sqlx::query!(
        r#"INSERT INTO users (tg_id, username, first_name, language) VALUES ($1, $2, $3, $4)
           ON CONFLICT (tg_id) DO UPDATE
           SET username = EXCLUDED.username, first_name = EXCLUDED.first_name,
               language = COALESCE(users.language, EXCLUDED.language)"#,
        who.tg_id,
        who.username,
        who.first_name,
        who.lang.code()
    )
    .execute(&mut *tx)
    .await?;
    let inserted = sqlx::query!(
        r#"INSERT INTO memberships (space_id, tg_id, role) VALUES ($1, $2, 'member')
           ON CONFLICT (space_id, tg_id) DO NOTHING"#,
        invite.space_id,
        tg_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if inserted {
        sqlx::query!("UPDATE invites SET uses = uses + 1 WHERE code = $1", code)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    let m = membership(pool, invite.space_id, tg_id)
        .await?
        .context("membership vanished right after insert")?;
    Ok(if inserted {
        InviteOutcome::Joined(m)
    } else {
        InviteOutcome::AlreadyMember(m)
    })
}

pub struct Member {
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: String,
    pub role: String,
}

pub async fn members(pool: &PgPool, space_id: Uuid) -> Result<Vec<Member>> {
    let rows = sqlx::query_as!(
        Member,
        r#"SELECT u.tg_id, u.username, u.first_name, m.role
           FROM memberships m JOIN users u ON u.tg_id = m.tg_id
           WHERE m.space_id = $1
           ORDER BY m.role = 'owner' DESC, m.created_at"#,
        space_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Removes a plain member; owners cannot be removed. Returns whether a row was deleted.
pub async fn remove_member(pool: &PgPool, space_id: Uuid, tg_id: i64) -> Result<bool> {
    let res = sqlx::query!(
        "DELETE FROM memberships WHERE space_id = $1 AND tg_id = $2 AND role = 'member'",
        space_id,
        tg_id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// A member leaves the space, with their drafts and the page they were going to
/// replace. A publication that has started goes on. Returns false if they are not a
/// member; owners cannot leave.
pub async fn leave_space(pool: &PgPool, space_id: Uuid, tg_id: i64) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let left = sqlx::query!(
        "DELETE FROM memberships WHERE space_id = $1 AND tg_id = $2 AND role = 'member'",
        space_id,
        tg_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if left {
        sqlx::query!(
            "DELETE FROM pending_uploads WHERE space_id = $1 AND tg_id = $2 AND NOT publishing",
            space_id,
            tg_id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r#"DELETE FROM replacements r USING pages p
               WHERE p.id = r.page_id AND p.space_id = $1 AND r.tg_id = $2"#,
            space_id,
            tg_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(left)
}

/// Interval after which an upload draft is considered stale.
const PENDING_TTL: &str = "1 hour";

/// Upload draft: the dialog state between receiving a file and publishing it.
pub struct Pending {
    pub id: Uuid,
    pub tg_id: i64,
    pub space_id: Uuid,
    pub html: Vec<u8>,
    pub file_name: String,
    pub title: String,
    pub description: Option<String>,
    pub slug: String,
    pub unlisted_id: String,
    pub listed: bool,
    pub chat_id: Option<i64>,
    pub message_id: Option<i32>,
    /// The page to replace. The address is that of the page and cannot be changed.
    pub page_id: Option<Uuid>,
}

impl Pending {
    /// Repository path the page would be published at.
    pub fn repo_path(&self) -> String {
        if self.listed {
            format!("pages/{}", self.slug)
        } else {
            format!("p/{}", self.unlisted_id)
        }
    }
}

pub struct NewPending<'a> {
    pub tg_id: i64,
    pub space_id: Uuid,
    pub html: &'a [u8],
    pub file_name: &'a str,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub slug: &'a str,
    pub unlisted_id: &'a str,
    pub listed: bool,
    pub page_id: Option<Uuid>,
}

/// Drafts one person can have. A new one pushes out the oldest.
const MAX_DRAFTS: i64 = 5;

/// Stores a draft. Returns `None` if all drafts together would take more than
/// `max_total_bytes`: the database is small, and files come from anyone.
pub async fn insert_pending(
    pool: &PgPool,
    p: &NewPending<'_>,
    max_total_bytes: u64,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    // One at a time, otherwise parallel uploads would not see each other.
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtext('pending_uploads'))")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r#"DELETE FROM pending_uploads WHERE id IN (
             SELECT id FROM pending_uploads WHERE tg_id = $1 AND NOT publishing
             ORDER BY created_at DESC OFFSET $2)"#,
        p.tg_id,
        MAX_DRAFTS - 1
    )
    .execute(&mut *tx)
    .await?;
    let stored = sqlx::query_scalar!(
        r#"SELECT COALESCE(sum(octet_length(html)), 0) AS "bytes!" FROM pending_uploads"#
    )
    .fetch_one(&mut *tx)
    .await?;
    if u64::try_from(stored)?.saturating_add(p.html.len() as u64) > max_total_bytes {
        return Ok(None);
    }
    let id = Uuid::new_v4();
    sqlx::query!(
        r#"INSERT INTO pending_uploads
             (id, tg_id, space_id, html, file_name, title, description, slug, unlisted_id,
              listed, page_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
        id,
        p.tg_id,
        p.space_id,
        p.html,
        p.file_name,
        p.title,
        p.description,
        p.slug,
        p.unlisted_id,
        p.listed,
        p.page_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(id))
}

pub async fn set_pending_message(
    pool: &PgPool,
    id: Uuid,
    chat_id: i64,
    message_id: i32,
) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET chat_id = $2, message_id = $3 WHERE id = $1",
        id,
        chat_id,
        message_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// A fresh draft owned by `tg_id`. Stale and foreign drafts are `None`.
pub async fn pending(pool: &PgPool, id: Uuid, tg_id: i64) -> Result<Option<Pending>> {
    let row = sqlx::query_as!(
        Pending,
        r#"SELECT id, tg_id, space_id, html, file_name, title, description, slug, unlisted_id,
                  listed, chat_id, message_id, page_id
           FROM pending_uploads
           WHERE id = $1 AND tg_id = $2 AND created_at > now() - $3::text::interval"#,
        id,
        tg_id,
        PENDING_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// The draft waiting for a typed slug, if any.
pub async fn pending_awaiting_slug(pool: &PgPool, tg_id: i64) -> Result<Option<Pending>> {
    let row = sqlx::query_as!(
        Pending,
        r#"SELECT id, tg_id, space_id, html, file_name, title, description, slug, unlisted_id,
                  listed, chat_id, message_id, page_id
           FROM pending_uploads
           WHERE tg_id = $1 AND awaiting_slug AND NOT publishing
             AND created_at > now() - $2::text::interval
           ORDER BY created_at DESC
           LIMIT 1"#,
        tg_id,
        PENDING_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Marks one draft as waiting for a slug; any other draft of the user stops waiting.
pub async fn set_awaiting_slug(pool: &PgPool, id: Uuid, tg_id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET awaiting_slug = (id = $1) WHERE tg_id = $2",
        id,
        tg_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets the space chosen for a draft, before its preview is shown.
pub async fn set_pending_space(pool: &PgPool, id: Uuid, space_id: Uuid) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET space_id = $2 WHERE id = $1 AND NOT publishing",
        id,
        space_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_pending_slug(pool: &PgPool, id: Uuid, slug: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET slug = $2, listed = true, awaiting_slug = false WHERE id = $1",
        id,
        slug
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_pending_listed(pool: &PgPool, id: Uuid, listed: bool) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET listed = $2, awaiting_slug = false WHERE id = $1",
        id,
        listed
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Takes the draft for publishing; false if it is already being published or gone.
pub async fn claim_pending(pool: &PgPool, id: Uuid, tg_id: i64) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE pending_uploads SET publishing = true, awaiting_slug = false
           WHERE id = $1 AND tg_id = $2 AND NOT publishing
             AND created_at > now() - $3::text::interval"#,
        id,
        tg_id,
        PENDING_TTL
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Returns a draft to the editable state after a failed publish.
pub async fn release_pending(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!(
        "UPDATE pending_uploads SET publishing = false WHERE id = $1",
        id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_pending(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!("DELETE FROM pending_uploads WHERE id = $1", id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes stale drafts; returns how many.
pub async fn cleanup_pending(pool: &PgPool) -> Result<u64> {
    let res = sqlx::query!(
        "DELETE FROM pending_uploads WHERE created_at <= now() - $1::text::interval",
        PENDING_TTL
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        "DELETE FROM replacements WHERE created_at <= now() - $1::text::interval",
        REPLACEMENT_TTL
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

// --- Replacing a page -------------------------------------------------------

/// How long the bot waits for the file after "Replace".
const REPLACEMENT_TTL: &str = "15 minutes";

/// The next file from this person replaces the page. One page at a time.
pub async fn expect_replacement(pool: &PgPool, tg_id: i64, page_id: Uuid) -> Result<()> {
    sqlx::query!(
        r#"INSERT INTO replacements (tg_id, page_id) VALUES ($1, $2)
           ON CONFLICT (tg_id) DO UPDATE SET page_id = EXCLUDED.page_id, created_at = now()"#,
        tg_id,
        page_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn expected_replacement(pool: &PgPool, tg_id: i64) -> Result<Option<Uuid>> {
    let page_id = sqlx::query_scalar!(
        r#"SELECT page_id FROM replacements
           WHERE tg_id = $1 AND created_at > now() - $2::text::interval"#,
        tg_id,
        REPLACEMENT_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(page_id)
}

/// The person may be replacing another page by now; that one is left alone.
pub async fn forget_replacement(pool: &PgPool, tg_id: i64, page_id: Uuid) -> Result<()> {
    sqlx::query!(
        "DELETE FROM replacements WHERE tg_id = $1 AND page_id = $2",
        tg_id,
        page_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn is_being_deleted(pool: &PgPool, page_id: Uuid) -> Result<bool> {
    let deleting = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM pages WHERE id = $1
                          AND deleting_since > now() - interval '5 minutes') AS "deleting!""#,
        page_id
    )
    .fetch_one(pool)
    .await?;
    Ok(deleting)
}

/// A published page with its author's display data.
pub struct Page {
    pub id: Uuid,
    pub space_id: Uuid,
    pub path: String,
    pub listed: bool,
    pub title: String,
    pub author_tg_id: i64,
    pub author_username: Option<String>,
    pub author_first_name: String,
    pub created_at: DateTime<Utc>,
}

pub async fn page(pool: &PgPool, space_id: Uuid, path: &str) -> Result<Option<Page>> {
    let row = sqlx::query_as!(
        Page,
        r#"SELECT p.id, p.space_id, p.path, p.listed, p.title, p.author_tg_id,
                  u.username AS author_username, u.first_name AS author_first_name, p.created_at
           FROM pages p JOIN users u ON u.tg_id = p.author_tg_id
           WHERE p.space_id = $1 AND p.path = $2"#,
        space_id,
        path
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn page_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Page>> {
    let row = sqlx::query_as!(
        Page,
        r#"SELECT p.id, p.space_id, p.path, p.listed, p.title, p.author_tg_id,
                  u.username AS author_username, u.first_name AS author_first_name, p.created_at
           FROM pages p JOIN users u ON u.tg_id = p.author_tg_id
           WHERE p.id = $1"#,
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Pages of a space, most recently updated first; only `author`'s if given.
pub async fn list_pages(
    pool: &PgPool,
    space_id: Uuid,
    author: Option<i64>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Page>> {
    let rows = sqlx::query_as!(
        Page,
        r#"SELECT p.id, p.space_id, p.path, p.listed, p.title, p.author_tg_id,
                  u.username AS author_username, u.first_name AS author_first_name, p.created_at
           FROM pages p JOIN users u ON u.tg_id = p.author_tg_id
           WHERE p.space_id = $1 AND ($2::bigint IS NULL OR p.author_tg_id = $2)
           ORDER BY p.updated_at DESC, p.path
           LIMIT $3 OFFSET $4"#,
        space_id,
        author,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn count_pages(pool: &PgPool, space_id: Uuid, author: Option<i64>) -> Result<i64> {
    let n = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM pages
           WHERE space_id = $1 AND ($2::bigint IS NULL OR author_tg_id = $2)"#,
        space_id,
        author
    )
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// Takes the page for deletion; false if it is gone or already being deleted.
/// A claim left by a crashed process expires after five minutes.
pub async fn claim_page_deletion(pool: &PgPool, id: Uuid) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE pages SET deleting_since = now()
           WHERE id = $1
             AND (deleting_since IS NULL OR deleting_since < now() - interval '5 minutes')"#,
        id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub async fn release_page_deletion(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!("UPDATE pages SET deleting_since = NULL WHERE id = $1", id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_page(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!("DELETE FROM pages WHERE id = $1", id)
        .execute(pool)
        .await?;
    Ok(())
}

/// A page that has just been published.
pub struct Published<'a> {
    pub path: &'a str,
    pub listed: bool,
    pub title: &'a str,
    /// Only for a new page: the author never changes, so an owner's overwrite keeps the
    /// author's access.
    pub author_tg_id: i64,
    /// The git hash of its `meta.json`.
    pub meta_sha: Option<&'a str>,
    pub at: DateTime<Utc>,
}

/// Records a published page and returns its id.
pub async fn upsert_page(pool: &PgPool, space_id: Uuid, page: &Published<'_>) -> Result<Uuid> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO pages
             (space_id, path, listed, title, author_tg_id, meta_sha, created_at, updated_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $7)
           ON CONFLICT (space_id, path) DO UPDATE
           SET listed = EXCLUDED.listed, title = EXCLUDED.title, meta_sha = EXCLUDED.meta_sha,
               updated_at = EXCLUDED.updated_at
           RETURNING id"#,
        space_id,
        page.path,
        page.listed,
        page.title,
        page.author_tg_id,
        page.meta_sha,
        page.at
    )
    .fetch_one(pool)
    .await?;
    Ok(id)
}

pub async fn publications_last_hour(pool: &PgPool, tg_id: i64) -> Result<i64> {
    let n = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM publications
           WHERE tg_id = $1 AND created_at > now() - interval '1 hour'"#,
        tg_id
    )
    .fetch_one(pool)
    .await?;
    Ok(n)
}

pub struct NewPublication<'a> {
    pub space_id: Uuid,
    pub path: &'a str,
    pub tg_id: i64,
    /// `publish`, `update` or `delete`.
    pub action: &'a str,
    pub title: &'a str,
    /// The status message, edited when the deploy ends.
    pub chat_id: i64,
    pub message_id: i32,
}

pub async fn insert_publication(pool: &PgPool, p: &NewPublication<'_>) -> Result<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query!(
        r#"INSERT INTO publications
             (id, space_id, path, tg_id, action, title, chat_id, message_id, status)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'started')"#,
        id,
        p.space_id,
        p.path,
        p.tg_id,
        p.action,
        p.title,
        p.chat_id,
        p.message_id
    )
    .execute(pool)
    .await?;
    Ok(id)
}

/// Marks a publication as failed. A database error here is only logged: the
/// caller is already handling the original error.
pub async fn fail_publication(pool: &PgPool, id: Uuid, error: &anyhow::Error) {
    let text: String = format!("{error:#}").chars().take(2000).collect();
    let result = sqlx::query!(
        "UPDATE publications SET status = 'failed', error = $2 WHERE id = $1",
        id,
        text
    )
    .execute(pool)
    .await;
    if let Err(e) = result {
        tracing::error!(error = ?e, publication = %id, "failed to record a failed publication");
    }
}

/// A merged publication whose deploy is not confirmed yet. It holds everything
/// needed to wait for the deploy, so another process can take over.
pub struct Deploy {
    pub id: Uuid,
    pub space_id: Uuid,
    pub path: String,
    pub tg_id: i64,
    pub action: String,
    pub title: String,
    pub pr_number: Option<i32>,
    pub merge_sha: Option<String>,
    /// What the page should serve; `None` if it should be gone.
    pub content_sha256: Option<Vec<u8>>,
    pub chat_id: i64,
    pub message_id: i32,
    pub created_at: DateTime<Utc>,
}

/// Records a merge. There is no PR if a deleted page had no files left.
pub async fn mark_merged(
    pool: &PgPool,
    id: Uuid,
    pr_number: Option<i32>,
    merge_sha: Option<&str>,
    content_sha256: Option<&[u8]>,
) -> Result<Deploy> {
    let row = sqlx::query_as!(
        Deploy,
        r#"UPDATE publications
           SET status = 'merged', pr_number = $2, merge_sha = $3, content_sha256 = $4
           WHERE id = $1
           RETURNING id, space_id, path, tg_id, action, title AS "title!", pr_number, merge_sha,
                     content_sha256, chat_id AS "chat_id!", message_id AS "message_id!", created_at"#,
        id,
        pr_number,
        merge_sha,
        content_sha256
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Deploys still being waited for, or abandoned by a stopped process.
pub async fn unfinished_deploys(pool: &PgPool, since: DateTime<Utc>) -> Result<Vec<Deploy>> {
    let rows = sqlx::query_as!(
        Deploy,
        r#"SELECT id, space_id, path, tg_id, action, title AS "title!", pr_number, merge_sha,
                  content_sha256, chat_id AS "chat_id!", message_id AS "message_id!", created_at
           FROM publications
           WHERE status = 'merged' AND created_at > $1
             AND title IS NOT NULL AND chat_id IS NOT NULL AND message_id IS NOT NULL"#,
        since
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Records how a deploy ended. Returns true to exactly one caller: during a
/// rollout two processes may wait for the same deploy, and only one may report it.
/// `status` is `deployed`, `deploy_timeout` or `superseded`.
pub async fn finish_deploy(pool: &PgPool, id: Uuid, status: &str) -> Result<bool> {
    let res = sqlx::query!(
        "UPDATE publications SET status = $2 WHERE id = $1 AND status = 'merged'",
        id,
        status
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Whether a later publication or deletion of the same page has been merged.
pub async fn is_superseded(pool: &PgPool, d: &Deploy) -> Result<bool> {
    let newer = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM publications
             WHERE space_id = $1 AND path = $2 AND created_at > $3
               AND status NOT IN ('started', 'failed')
           ) AS "newer!""#,
        d.space_id,
        d.path,
        d.created_at
    )
    .fetch_one(pool)
    .await?;
    Ok(newer)
}

// --- Account repositories through the GitHub App ------------------------

/// How long a `/connect` attempt lives.
const CONNECT_TTL: &str = "15 minutes";

/// Links, cookies and OAuth states are stored only as hashes.
fn secret_hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

/// A Telegram user, as the bot stores them.
#[derive(Clone)]
pub struct Account {
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: String,
    pub lang: Lang,
}

/// Starts an attempt; the user's previous one stops working. Returns false if there
/// were `per_hour` attempts in the last hour already.
pub async fn start_connect(
    pool: &PgPool,
    link: &str,
    who: &Account,
    per_hour: u32,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let attempts = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM connect_attempts
           WHERE tg_id = $1 AND created_at > now() - interval '1 hour'"#,
        who.tg_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if attempts >= i64::from(per_hour) {
        return Ok(false);
    }
    sqlx::query!(
        "INSERT INTO connect_attempts (tg_id) VALUES ($1)",
        who.tg_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"DELETE FROM connect_requests
           WHERE tg_id = $1 OR created_at <= now() - $2::text::interval"#,
        who.tg_id,
        CONNECT_TTL
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO connect_requests (link_hash, tg_id, username, first_name, language)
           VALUES ($1, $2, $3, $4, $5)"#,
        secret_hash(link),
        who.tg_id,
        who.username,
        who.first_name,
        who.lang.code()
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes what is left of old `/connect` attempts; returns how many rows.
pub async fn cleanup_connects(pool: &PgPool) -> Result<u64> {
    let requests = sqlx::query!(
        "DELETE FROM connect_requests WHERE created_at <= now() - $1::text::interval",
        CONNECT_TTL
    )
    .execute(pool)
    .await?;
    let options = sqlx::query!(
        "DELETE FROM connect_options WHERE created_at <= now() - $1::text::interval",
        CONNECT_TTL
    )
    .execute(pool)
    .await?;
    let attempts =
        sqlx::query!("DELETE FROM connect_attempts WHERE created_at <= now() - interval '1 hour'")
            .execute(pool)
            .await?;
    Ok(requests.rows_affected() + options.rows_affected() + attempts.rows_affected())
}

pub async fn connect_request(pool: &PgPool, link: &str) -> Result<Option<Account>> {
    let row = sqlx::query!(
        r#"SELECT tg_id, username, first_name, language FROM connect_requests
           WHERE link_hash = $1 AND created_at > now() - $2::text::interval"#,
        secret_hash(link),
        CONNECT_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| Account {
        tg_id: r.tg_id,
        username: r.username,
        first_name: r.first_name,
        lang: known_lang(r.language),
    }))
}

fn known_lang(code: Option<String>) -> Lang {
    code.and_then(|c| Lang::from_code(&c)).unwrap_or_default()
}

/// The language of the attempt that goes on in this browser. An old one will do too: only
/// the language of a page depends on it.
pub async fn connect_language(pool: &PgPool, browser: &str) -> Result<Option<Lang>> {
    let row = sqlx::query_scalar!(
        "SELECT language FROM connect_requests WHERE browser_hash = $1",
        secret_hash(browser)
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(known_lang))
}

/// Binds the attempt to the browser in which the user confirmed it. Returns false
/// if the link has expired.
pub async fn confirm_connect(
    pool: &PgPool,
    link: &str,
    browser: &str,
    state: &str,
) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE connect_requests SET browser_hash = $2, state_hash = $3
           WHERE link_hash = $1 AND created_at > now() - $4::text::interval"#,
        secret_hash(link),
        secret_hash(browser),
        secret_hash(state),
        CONNECT_TTL
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Sets the state for another trip to GitHub from the same browser.
pub async fn renew_connect_state(pool: &PgPool, browser: &str, state: &str) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE connect_requests SET state_hash = $2
           WHERE browser_hash = $1 AND created_at > now() - $3::text::interval"#,
        secret_hash(browser),
        secret_hash(state),
        CONNECT_TTL
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Uses up the state. `None` if it is unknown, used, expired, or belongs to
/// another browser: then the authorization must not be accepted.
pub async fn take_connect_state(
    pool: &PgPool,
    browser: &str,
    state: &str,
) -> Result<Option<Account>> {
    let row = sqlx::query!(
        r#"UPDATE connect_requests SET state_hash = NULL
           WHERE browser_hash = $1 AND state_hash = $2
             AND created_at > now() - $3::text::interval
           RETURNING tg_id, username, first_name, language"#,
        secret_hash(browser),
        secret_hash(state),
        CONNECT_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| Account {
        tg_id: r.tg_id,
        username: r.username,
        first_name: r.first_name,
        lang: known_lang(r.language),
    }))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub id: i64,
    pub owner: String,
    pub name: String,
}

impl Repo {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// A repository the user administers on GitHub, as checked at the sign-in.
#[derive(Debug, PartialEq)]
pub struct ConnectOption {
    pub id: Uuid,
    pub repo: Repo,
    pub installation_id: i64,
    /// The account that signed in to GitHub.
    pub github_user_id: i64,
}

/// Wrong codes allowed in one attempt.
const CODE_TRIES: i32 = 5;

/// Remembers what GitHub said at the sign-in until the user sends the code to the
/// bot. The code gets the full time from now on. Returns false if the attempt is
/// over, for example because the user has started another one.
pub async fn expect_code(
    pool: &PgPool,
    browser: &str,
    code_hash: &[u8],
    options: &[ConnectOption],
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    // `code_tries` stays: a new sign-in does not give more tries.
    let tg_id = sqlx::query_scalar!(
        r#"UPDATE connect_requests SET code_hash = $2, created_at = now()
           WHERE browser_hash = $1 AND created_at > now() - $3::text::interval
           RETURNING tg_id"#,
        secret_hash(browser),
        code_hash,
        CONNECT_TTL
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(tg_id) = tg_id else {
        return Ok(false);
    };
    sqlx::query!(
        r#"DELETE FROM connect_options
           WHERE tg_id = $1 OR created_at <= now() - $2::text::interval"#,
        tg_id,
        CONNECT_TTL
    )
    .execute(&mut *tx)
    .await?;
    for (o, position) in options.iter().zip(0..) {
        sqlx::query!(
            r#"INSERT INTO connect_options
                 (id, tg_id, installation_id, repo_id, github_owner, github_repo,
                  github_user_id, position)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
            o.id,
            tg_id,
            o.installation_id,
            o.repo.id,
            o.repo.owner,
            o.repo.name,
            o.github_user_id,
            position
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(Debug, PartialEq)]
pub enum CodeOutcome {
    /// The attempt is finished; its repositories can be connected now.
    Accepted(Vec<ConnectOption>),
    /// With no tries left the attempt is cancelled.
    Wrong { tries_left: i32 },
    /// The code of somebody else's attempt, which is cancelled now.
    Foreign,
    /// Nobody has an attempt with this code, and the sender is not asked for one.
    NotExpected,
}

/// Checks a code that `tg_id` has sent to the bot.
pub async fn take_code(pool: &PgPool, tg_id: i64, code_hash: &[u8]) -> Result<CodeOutcome> {
    let mut tx = pool.begin().await?;
    // The lock makes parallel tries count one by one.
    let own = sqlx::query!(
        r#"SELECT code_hash = $2 AS "matches!", code_tries FROM connect_requests
           WHERE tg_id = $1 AND code_hash IS NOT NULL
             AND created_at > now() - $3::text::interval
           FOR UPDATE"#,
        tg_id,
        code_hash,
        CONNECT_TTL
    )
    .fetch_optional(&mut *tx)
    .await?;
    let outcome = match own {
        Some(own) if own.matches => {
            sqlx::query!("DELETE FROM connect_requests WHERE tg_id = $1", tg_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query!(
                r#"UPDATE connect_options SET confirmed = true, created_at = now()
                   WHERE tg_id = $1"#,
                tg_id
            )
            .execute(&mut *tx)
            .await?;
            let rows = sqlx::query!(
                r#"SELECT id, installation_id, repo_id, github_owner, github_repo,
                          github_user_id AS "github_user_id!"
                   FROM connect_options WHERE tg_id = $1 ORDER BY position"#,
                tg_id
            )
            .fetch_all(&mut *tx)
            .await?;
            let options = rows.into_iter().map(|r| ConnectOption {
                id: r.id,
                repo: Repo {
                    id: r.repo_id,
                    owner: r.github_owner,
                    name: r.github_repo,
                },
                installation_id: r.installation_id,
                github_user_id: r.github_user_id,
            });
            CodeOutcome::Accepted(options.collect())
        }
        own => {
            let foreign = sqlx::query_scalar!(
                r#"DELETE FROM connect_requests
                   WHERE code_hash = $2 AND tg_id <> $1
                     AND created_at > now() - $3::text::interval
                   RETURNING tg_id"#,
                tg_id,
                code_hash,
                CONNECT_TTL
            )
            .fetch_all(&mut *tx)
            .await?;
            match own {
                _ if !foreign.is_empty() => {
                    forget_options(&mut tx, &foreign).await?;
                    CodeOutcome::Foreign
                }
                Some(own) => {
                    let tries_left = CODE_TRIES - own.code_tries - 1;
                    if tries_left > 0 {
                        sqlx::query!(
                            "UPDATE connect_requests SET code_tries = code_tries + 1 WHERE tg_id = $1",
                            tg_id
                        )
                        .execute(&mut *tx)
                        .await?;
                    } else {
                        sqlx::query!("DELETE FROM connect_requests WHERE tg_id = $1", tg_id)
                            .execute(&mut *tx)
                            .await?;
                        forget_options(&mut tx, &[tg_id]).await?;
                    }
                    CodeOutcome::Wrong { tries_left }
                }
                None => CodeOutcome::NotExpected,
            }
        }
    };
    tx.commit().await?;
    Ok(outcome)
}

async fn forget_options(tx: &mut Transaction<'_, Postgres>, tg_ids: &[i64]) -> Result<()> {
    sqlx::query!("DELETE FROM connect_options WHERE tg_id = ANY($1)", tg_ids)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// A repository that the user may connect: they have sent the code.
pub async fn connect_option(pool: &PgPool, id: Uuid, tg_id: i64) -> Result<Option<ConnectOption>> {
    let row = sqlx::query!(
        r#"SELECT installation_id, repo_id, github_owner, github_repo,
                  github_user_id AS "github_user_id!"
           FROM connect_options
           WHERE id = $1 AND tg_id = $2 AND confirmed
             AND created_at > now() - $3::text::interval"#,
        id,
        tg_id,
        CONNECT_TTL
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| ConnectOption {
        id,
        repo: Repo {
            id: r.repo_id,
            owner: r.github_owner,
            name: r.github_repo,
        },
        installation_id: r.installation_id,
        github_user_id: r.github_user_id,
    }))
}

#[derive(Debug, PartialEq)]
pub enum ConnectOutcome {
    Connected {
        space_id: Uuid,
        /// The same owner is back, with the pages and members they had.
        restored: bool,
        /// Somebody else had this repository before; their space is closed.
        previous_owner: Option<i64>,
    },
    /// Another user's space works with this repository right now.
    TakenByOther,
    /// The person, their GitHub account or the repository is blocked.
    Blocked,
    /// The person owns as many connected spaces as allowed.
    TooMany,
}

/// Creates or restores the space of a repository. The caller has checked that
/// `who` administers it on GitHub as `github_user_id`.
///
/// The space is found by GitHub's id, never by name: after a repository is deleted
/// anyone may take its name. Pages and members come back only to the previous
/// owner, another administrator starts with an empty space.
pub async fn connect_space(
    pool: &PgPool,
    who: &Account,
    github_user_id: i64,
    repo: &Repo,
    installation_id: i64,
    pages_base_url: &str,
    max_spaces: u32,
) -> Result<ConnectOutcome> {
    let mut tx = pool.begin().await?;
    let existing = sqlx::query!(
        r#"SELECT id, owner_tg_id,
                  (disconnected_at IS NULL AND installation_id = $2
                   AND owner_github_id IS NOT NULL) IS TRUE AS "in_use!"
           FROM spaces WHERE repo_id = $1 FOR UPDATE"#,
        repo.id,
        installation_id
    )
    .fetch_optional(&mut *tx)
    .await?;

    sqlx::query!(
        r#"INSERT INTO users (tg_id, username, first_name, language) VALUES ($1, $2, $3, $4)
           ON CONFLICT (tg_id) DO UPDATE
           SET username = EXCLUDED.username, first_name = EXCLUDED.first_name,
               language = COALESCE(users.language, EXCLUDED.language)"#,
        who.tg_id,
        who.username,
        who.first_name,
        who.lang.code()
    )
    .execute(&mut *tx)
    .await?;

    // From here on the row in `users` is locked, so a block and other repositories of
    // the same person wait for this one or are seen here.
    let blocked = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM blocks
             WHERE (kind = 'person' AND id = $1) OR (kind = 'github' AND id = $2)
                OR (kind = 'repo' AND id = $3)
           ) AS "blocked!""#,
        who.tg_id,
        github_user_id,
        repo.id
    )
    .fetch_one(&mut *tx)
    .await?;
    if blocked {
        return Ok(ConnectOutcome::Blocked);
    }
    if matches!(&existing, Some(s) if s.in_use && s.owner_tg_id != who.tg_id) {
        return Ok(ConnectOutcome::TakenByOther);
    }
    // Disconnected spaces do not count, but this one does if it comes back.
    let others = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM spaces
           WHERE owner_tg_id = $1 AND repo_id IS DISTINCT FROM $2
             AND disconnected_at IS NULL AND installation_id IS NOT NULL
             AND owner_github_id IS NOT NULL"#,
        who.tg_id,
        repo.id
    )
    .fetch_one(&mut *tx)
    .await?;
    if others >= i64::from(max_spaces) {
        return Ok(ConnectOutcome::TooMany);
    }

    let mut previous_owner = None;
    if let Some(space) = existing {
        if space.owner_tg_id == who.tg_id {
            free_name(&mut tx, repo, space.id).await?;
            sqlx::query!(
                r#"UPDATE spaces
                   SET github_owner = $2, github_repo = $3,
                       installation_id = $4, pages_base_url = $5, disconnected_at = NULL,
                       owner_github_id = $6, admin_checked_at = now()
                   WHERE id = $1"#,
                space.id,
                repo.owner,
                repo.name,
                installation_id,
                pages_base_url,
                github_user_id
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(ConnectOutcome::Connected {
                space_id: space.id,
                restored: true,
                previous_owner: None,
            });
        }
        // The old space lets go of the repository and of its members. Its pages
        // stay in the database, but nobody can reach them.
        sqlx::query!(
            r#"UPDATE spaces
               SET repo_id = NULL, disconnected_at = COALESCE(disconnected_at, now())
               WHERE id = $1"#,
            space.id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM memberships WHERE space_id = $1", space.id)
            .execute(&mut *tx)
            .await?;
        previous_owner = Some(space.owner_tg_id);
    }

    let space_id = Uuid::new_v4();
    free_name(&mut tx, repo, space_id).await?;
    sqlx::query!(
        r#"INSERT INTO spaces (id, owner_tg_id, github_owner, github_repo,
                               installation_id, repo_id, pages_base_url,
                               owner_github_id, admin_checked_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())"#,
        space_id,
        who.tg_id,
        repo.owner,
        repo.name,
        installation_id,
        repo.id,
        pages_base_url,
        github_user_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO memberships (space_id, tg_id, role) VALUES ($1, $2, 'owner')",
        space_id,
        who.tg_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ConnectOutcome::Connected {
        space_id,
        restored: false,
        previous_owner,
    })
}

/// Takes the name of `repo` away from any other space: on GitHub it now belongs
/// to this repository. The other space keeps its id and is disconnected.
async fn free_name(tx: &mut Transaction<'_, Postgres>, repo: &Repo, keep: Uuid) -> Result<()> {
    sqlx::query!(
        r#"UPDATE spaces
           SET github_repo = github_repo || '~' || left(id::text, 8),
               disconnected_at = COALESCE(disconnected_at, now())
           WHERE lower(github_owner) = lower($1) AND lower(github_repo) = lower($2) AND id <> $3"#,
        repo.owner,
        repo.name,
        keep
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The repository was renamed or moved on GitHub.
pub async fn rename_space(
    pool: &PgPool,
    space_id: Uuid,
    repo: &Repo,
    pages_base_url: &str,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    free_name(&mut tx, repo, space_id).await?;
    sqlx::query!(
        "UPDATE spaces SET github_owner = $2, github_repo = $3, pages_base_url = $4 WHERE id = $1",
        space_id,
        repo.owner,
        repo.name,
        pages_base_url
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Returns true to exactly one caller, who reports it. Does nothing if the space has
/// been connected again through another installation.
pub async fn disconnect_space(
    pool: &PgPool,
    space_id: Uuid,
    installation_id: Option<i64>,
) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE spaces SET disconnected_at = now()
           WHERE id = $1 AND installation_id = $2 AND disconnected_at IS NULL"#,
        space_id,
        installation_id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// GitHub has just said that the owner is an administrator.
pub async fn admin_confirmed(pool: &PgPool, space: &Membership) -> Result<()> {
    sqlx::query!(
        "UPDATE spaces SET admin_checked_at = now() WHERE id = $1 AND owner_github_id = $2",
        space.space_id,
        space.owner_github_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The owner is not an administrator anymore. Returns true to exactly one caller,
/// who reports it. Does nothing if the space has been connected again meanwhile.
pub async fn disconnect_former_admin(pool: &PgPool, space: &Membership) -> Result<bool> {
    let res = sqlx::query!(
        r#"UPDATE spaces SET disconnected_at = now()
           WHERE id = $1 AND owner_github_id = $2 AND disconnected_at IS NULL
             AND (admin_checked_at > now() - interval '24 hours') IS NOT TRUE"#,
        space.space_id,
        space.owner_github_id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

// --- Comparing the list of pages with the repository -------------------------

/// How long a space counts as being compared. Longer than a comparison may take
/// together with the messages to Telegram around it, see `sync::TIME_LIMIT`.
const SYNC_LEASE: &str = "2 minutes";

pub enum SyncClaim {
    /// The caller compares the pages now and then calls `end_sync` with this mark.
    Claimed(DateTime<Utc>),
    /// A comparison is running. Seconds until its mark runs out.
    Running(i64),
    /// The last one was less than a minute ago. Seconds left.
    TooSoon(i64),
}

/// Whether the pages of the space may be compared with the repository now: one
/// comparison at a time, and one a minute. A removal of many pages that the owner has
/// `confirmed` has a minute of its own: it follows the question at once.
pub async fn claim_sync(pool: &PgPool, space_id: Uuid, confirmed: bool) -> Result<SyncClaim> {
    let mut tx = pool.begin().await?;
    let wait = sqlx::query!(
        r#"SELECT ceil(extract(epoch FROM syncing_until - now()))::bigint AS running,
                  ceil(extract(epoch FROM
                    CASE WHEN $2 THEN next_sync_confirm_at ELSE next_sync_at END - now()
                  ))::bigint AS early
           FROM spaces WHERE id = $1 FOR UPDATE"#,
        space_id,
        confirmed
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(seconds) = wait.running.filter(|s| *s > 0) {
        return Ok(SyncClaim::Running(seconds));
    }
    if let Some(seconds) = wait.early.filter(|s| *s > 0) {
        return Ok(SyncClaim::TooSoon(seconds));
    }
    let mark = sqlx::query_scalar!(
        r#"UPDATE spaces
           SET syncing_until = now() + $3::text::interval,
               next_sync_at =
                 CASE WHEN $2 THEN next_sync_at ELSE now() + interval '1 minute' END,
               next_sync_confirm_at =
                 CASE WHEN $2 THEN now() + interval '1 minute' ELSE next_sync_confirm_at END
           WHERE id = $1
           RETURNING syncing_until AS "mark!""#,
        space_id,
        confirmed,
        SYNC_LEASE
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(SyncClaim::Claimed(mark))
}

/// Ends the comparison that got this mark. If it was so slow that its mark ran out and
/// another one has started, the mark of that one stays.
pub async fn end_sync(pool: &PgPool, space_id: Uuid, mark: DateTime<Utc>) -> Result<()> {
    sqlx::query!(
        "UPDATE spaces SET syncing_until = NULL WHERE id = $1 AND syncing_until = $2",
        space_id,
        mark
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub struct KnownPage {
    pub path: String,
    pub meta_sha: Option<String>,
}

pub async fn known_pages(pool: &PgPool, space_id: Uuid) -> Result<Vec<KnownPage>> {
    let rows = sqlx::query_as!(
        KnownPage,
        "SELECT path, meta_sha FROM pages WHERE space_id = $1 ORDER BY path",
        space_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Addresses where something is being published or deleted, or was in the last 15
/// minutes: what GitHub says about them may be older than what the database says.
/// Rows older than a day are left by a crash, nobody finishes them.
pub async fn busy_paths(
    db: impl sqlx::PgExecutor<'_>,
    space_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"SELECT path AS "path!" FROM publications
           WHERE space_id = $1
             AND (created_at > now() - interval '15 minutes'
                  OR (status IN ('started', 'merged')
                      AND created_at > now() - interval '24 hours'))
           UNION
           SELECT path FROM pages
           WHERE space_id = $1 AND deleting_since > now() - interval '5 minutes'
           UNION
           SELECT CASE WHEN listed THEN 'pages/' || slug ELSE 'p/' || unlisted_id END
           FROM pending_uploads WHERE space_id = $1 AND publishing"#,
        space_id
    )
    .fetch_all(db)
    .await
}

/// A page found in the repository.
pub struct FoundPage {
    pub path: String,
    pub title: String,
    pub meta_sha: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What to change in the list of pages after reading the repository.
pub struct Sync {
    /// Before the repository was read.
    pub started: DateTime<Utc>,
    pub add: Vec<FoundPage>,
    /// Paths of pages that are not in the repository.
    pub remove: Vec<String>,
    /// Pages with another `meta.json`: path, title if it could be read, hash.
    pub update: Vec<(String, Option<String>, Option<String>)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Synced {
    pub added: usize,
    pub removed: usize,
    pub renamed: usize,
}

/// Changes the list of pages. The author of a page is who published it, as far as the
/// log of publications goes back; otherwise the owner of the space.
pub async fn apply_sync(pool: &PgPool, space: &Membership, sync: &Sync) -> Result<Synced> {
    let mut tx = pool.begin().await?;
    let owner = sqlx::query_scalar!(
        "SELECT owner_tg_id FROM spaces WHERE id = $1 AND repo_id = $2 FOR UPDATE",
        space.space_id,
        space.repo_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .context("the space is gone")?;
    // Again: something may have started while GitHub was answering.
    let busy = busy_paths(&mut *tx, space.space_id).await?;
    let mut done = Synced::default();

    let removed = sqlx::query!(
        r#"DELETE FROM pages
           WHERE space_id = $1 AND path = ANY($2) AND path <> ALL($3) AND updated_at < $4"#,
        space.space_id,
        &sync.remove,
        &busy,
        sync.started
    )
    .execute(&mut *tx)
    .await?;
    done.removed = removed.rows_affected() as usize;

    // One query for all pages: there may be hundreds of them.
    let (mut paths, mut titles, mut shas) = (Vec::new(), Vec::new(), Vec::new());
    for (path, title, meta_sha) in &sync.update {
        paths.push(path.clone());
        titles.push(title.clone());
        shas.push(meta_sha.clone());
    }
    let renamed = sqlx::query_scalar!(
        r#"UPDATE pages p SET title = COALESCE(found.title, prev.title), meta_sha = found.meta_sha
           FROM unnest($2::text[], $3::text[], $4::text[]) AS found(path, title, meta_sha)
           JOIN pages prev ON prev.space_id = $1 AND prev.path = found.path
           WHERE prev.id = p.id AND p.path <> ALL($5) AND p.updated_at < $6
           RETURNING p.title <> prev.title AS "renamed!""#,
        space.space_id,
        &paths,
        &titles as &[Option<String>],
        &shas as &[Option<String>],
        &busy,
        sync.started
    )
    .fetch_all(&mut *tx)
    .await?;
    done.renamed = renamed.into_iter().filter(|renamed| *renamed).count();

    let (mut paths, mut titles, mut shas) = (Vec::new(), Vec::new(), Vec::new());
    let (mut created, mut updated) = (Vec::new(), Vec::new());
    for page in &sync.add {
        paths.push(page.path.clone());
        titles.push(page.title.clone());
        shas.push(page.meta_sha.clone());
        created.push(page.created_at);
        updated.push(page.updated_at);
    }
    // The author is looked for since the last deletion: before it, that was another page.
    let added = sqlx::query!(
        r#"INSERT INTO pages
             (space_id, path, listed, title, meta_sha, author_tg_id, created_at, updated_at)
           SELECT $1, n.path, n.path LIKE 'pages/%', n.title, n.meta_sha,
                  COALESCE(
                    (SELECT p.tg_id FROM publications p
                     WHERE p.space_id = $1 AND p.path = n.path AND p.action <> 'delete'
                       AND p.status NOT IN ('started', 'failed')
                       AND NOT EXISTS (
                         SELECT 1 FROM publications d
                         WHERE d.space_id = $1 AND d.path = n.path AND d.action = 'delete'
                           AND d.status NOT IN ('started', 'failed')
                           AND d.created_at > p.created_at)
                     ORDER BY p.created_at LIMIT 1),
                    $2),
                  n.created_at, n.updated_at
           FROM unnest($3::text[], $4::text[], $5::text[], $6::timestamptz[], $7::timestamptz[])
             AS n(path, title, meta_sha, created_at, updated_at)
           WHERE n.path <> ALL($8)
           ON CONFLICT (space_id, path) DO NOTHING"#,
        space.space_id,
        owner,
        &paths,
        &titles,
        &shas as &[Option<String>],
        &created,
        &updated,
        &busy
    )
    .execute(&mut *tx)
    .await?;
    done.added = added.rows_affected() as usize;

    tx.commit().await?;
    Ok(done)
}

// --- Blocks -----------------------------------------------------------------

/// What the bot's administrator blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BlockTarget {
    /// A Telegram id. Blocks the person's spaces and the GitHub accounts of those too.
    Person(i64),
    /// GitHub's id of a repository. If it has a space, blocks the GitHub account of
    /// its owner too.
    Repo(i64),
    /// GitHub's id of an account.
    Github(i64),
}

impl BlockTarget {
    /// `kind` and `id` in `blocks`.
    fn key(self) -> (&'static str, i64) {
        match self {
            BlockTarget::Person(id) => ("person", id),
            BlockTarget::Repo(id) => ("repo", id),
            BlockTarget::Github(id) => ("github", id),
        }
    }
}

/// Blocks the target and everything that goes with it. The person's unfinished
/// `/connect` is cancelled. `github_owner` is an account to block with the target, if
/// the database does not know the owner of a repository.
pub async fn block(pool: &PgPool, target: BlockTarget, github_owner: Option<i64>) -> Result<()> {
    let (kind, id) = target.key();
    let mut tx = pool.begin().await?;
    if let BlockTarget::Person(tg_id) = target {
        // Waits for a repository that is being connected, see `connect_space`.
        sqlx::query!("SELECT tg_id FROM users WHERE tg_id = $1 FOR UPDATE", tg_id)
            .fetch_optional(&mut *tx)
            .await?;
        sqlx::query!("DELETE FROM connect_requests WHERE tg_id = $1", tg_id)
            .execute(&mut *tx)
            .await?;
        forget_options(&mut tx, &[tg_id]).await?;
    }
    sqlx::query!(
        r#"WITH hit AS (
             SELECT repo_id, owner_github_id FROM spaces
             WHERE ($1 = 'person' AND owner_tg_id = $2) OR ($1 = 'repo' AND repo_id = $2)
           )
           INSERT INTO blocks (target_kind, target_id, kind, id)
           SELECT $1, $2, $1, $2
           UNION SELECT $1, $2, 'repo', repo_id FROM hit WHERE repo_id IS NOT NULL
           UNION SELECT $1, $2, 'github', owner_github_id FROM hit
                 WHERE owner_github_id IS NOT NULL
           UNION SELECT $1, $2, 'github', $3 WHERE $3::bigint IS NOT NULL
           ON CONFLICT DO NOTHING"#,
        kind,
        id,
        github_owner
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Removes the block of this target; false if there was none. Something blocked
/// together with another target stays blocked, see `is_blocked`.
pub async fn unblock(pool: &PgPool, target: BlockTarget) -> Result<bool> {
    let (kind, id) = target.key();
    let res = sqlx::query!(
        "DELETE FROM blocks WHERE target_kind = $1 AND target_id = $2",
        kind,
        id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn is_blocked(pool: &PgPool, target: BlockTarget) -> Result<bool> {
    let (kind, id) = target.key();
    let blocked = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM blocks WHERE kind = $1 AND id = $2) AS "blocked!""#,
        kind,
        id
    )
    .fetch_one(pool)
    .await?;
    Ok(blocked)
}

/// The latest blocked targets, newest first. At most `limit`.
pub async fn blocked_targets(pool: &PgPool, limit: i64) -> Result<Vec<BlockTarget>> {
    let rows = sqlx::query!(
        r#"SELECT target_kind, target_id FROM blocks
           WHERE kind = target_kind AND id = target_id
           ORDER BY created_at DESC LIMIT $1"#,
        limit
    )
    .fetch_all(pool)
    .await?;
    let target = |kind: &str, id| match kind {
        "person" => BlockTarget::Person(id),
        "github" => BlockTarget::Github(id),
        _ => BlockTarget::Repo(id),
    };
    Ok(rows
        .iter()
        .map(|r| target(&r.target_kind, r.target_id))
        .collect())
}

/// Someone the bot knows, for its administrator.
pub struct Person {
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: String,
}

pub async fn person(pool: &PgPool, tg_id: i64) -> Result<Option<Person>> {
    let row = sqlx::query_as!(
        Person,
        "SELECT tg_id, username, first_name FROM users WHERE tg_id = $1",
        tg_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Several people may have had the same username, one after another: the bot learns
/// about a change only when the person writes to it.
pub async fn people_by_username(pool: &PgPool, username: &str) -> Result<Vec<Person>> {
    let rows = sqlx::query_as!(
        Person,
        r#"SELECT tg_id, username, first_name FROM users
           WHERE lower(username) = lower($1) ORDER BY tg_id"#,
        username
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// A space, for the bot's administrator.
pub struct SpaceInfo {
    pub repo_id: i64,
    pub github_owner: String,
    pub github_repo: String,
    pub owner_tg_id: i64,
}

impl SpaceInfo {
    pub fn name(&self) -> String {
        space_name(&self.github_owner, &self.github_repo)
    }
}

pub async fn space_by_repo(pool: &PgPool, repo_id: i64) -> Result<Option<SpaceInfo>> {
    let row = sqlx::query_as!(
        SpaceInfo,
        r#"SELECT repo_id AS "repo_id!", github_owner, github_repo, owner_tg_id
           FROM spaces WHERE repo_id = $1"#,
        repo_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Finds a space by `owner/repo` or by an address on its site. `address` has no
/// scheme. A site may be inside another one, `owner.github.io/repo` in
/// `owner.github.io`, so the longest match wins.
pub async fn space_by_address(pool: &PgPool, address: &str) -> Result<Option<SpaceInfo>> {
    let row = sqlx::query_as!(
        SpaceInfo,
        r#"SELECT repo_id AS "repo_id!", github_owner, github_repo, owner_tg_id
           FROM spaces,
                rtrim(lower(regexp_replace(pages_base_url, '^https?://', '')), '/') AS site
           WHERE repo_id IS NOT NULL
             AND (lower(github_owner || '/' || github_repo) = lower($1)
                  OR starts_with(lower($1) || '/', site || '/'))
           ORDER BY lower(github_owner || '/' || github_repo) = lower($1) DESC, length(site) DESC
           LIMIT 1"#,
        address
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn spaces_owned_by(pool: &PgPool, tg_id: i64) -> Result<Vec<SpaceInfo>> {
    let rows = sqlx::query_as!(
        SpaceInfo,
        r#"SELECT repo_id AS "repo_id!", github_owner, github_repo, owner_tg_id
           FROM spaces WHERE owner_tg_id = $1 AND repo_id IS NOT NULL ORDER BY created_at"#,
        tg_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

// --- Deleting a person's data ----------------------------------------------

/// What `/forget_me` would delete.
pub struct PersonalData {
    pub spaces: Vec<String>,
    /// Pages in other people's spaces. They stay online.
    pub pages_elsewhere: i64,
}

/// `None` if the bot knows nothing about the person.
pub async fn personal_data(pool: &PgPool, tg_id: i64) -> Result<Option<PersonalData>> {
    let row = sqlx::query!(
        r#"SELECT (EXISTS (SELECT 1 FROM users WHERE tg_id = $1)
                   OR EXISTS (SELECT 1 FROM connect_requests WHERE tg_id = $1)
                   OR EXISTS (SELECT 1 FROM connect_options WHERE tg_id = $1)) AS "known!",
                  (SELECT count(*) FROM pages p JOIN spaces s ON s.id = p.space_id
                   WHERE p.author_tg_id = $1 AND s.owner_tg_id <> $1
                     AND s.repo_id IS NOT NULL) AS "pages!""#,
        tg_id
    )
    .fetch_one(pool)
    .await?;
    if !row.known {
        return Ok(None);
    }
    let spaces = spaces_owned_by(pool, tg_id).await?;
    Ok(Some(PersonalData {
        spaces: spaces.iter().map(SpaceInfo::name).collect(),
        pages_elsewhere: row.pages,
    }))
}

pub enum ForgetOutcome {
    /// Something of the person, or in their spaces, is being published or deleted.
    Busy,
    Done {
        /// People who were in the deleted spaces: (Telegram id, space).
        members: Vec<(i64, String)>,
        /// Owners who have got the person's pages: (Telegram id, space, pages).
        new_authors: Vec<(i64, String, i64)>,
    },
}

/// Deletes everything about a person, and the spaces they own. What stays: blocks,
/// and `connect_attempts` for an hour.
pub async fn forget(pool: &PgPool, tg_id: i64) -> Result<ForgetOutcome> {
    let mut tx = pool.begin().await?;
    // Nobody can start a publication while these rows are locked: it refers to them.
    let own = sqlx::query_scalar!(
        "SELECT id FROM spaces WHERE owner_tg_id = $1 ORDER BY id FOR UPDATE",
        tg_id
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!("SELECT tg_id FROM users WHERE tg_id = $1 FOR UPDATE", tg_id)
        .fetch_optional(&mut *tx)
        .await?;
    // The bot waits for a deploy for 10 minutes. Older rows are left by a crash.
    let busy = sqlx::query_scalar!(
        r#"SELECT (EXISTS (SELECT 1 FROM publications
                           WHERE (tg_id = $1 OR space_id = ANY($2))
                             AND status IN ('started', 'merged')
                             AND created_at > now() - interval '15 minutes')
                   OR EXISTS (SELECT 1 FROM pending_uploads
                              WHERE publishing AND (tg_id = $1 OR space_id = ANY($2)))
                   OR EXISTS (SELECT 1 FROM pages
                              WHERE deleting_since > now() - interval '5 minutes'
                                AND (author_tg_id = $1 OR space_id = ANY($2)))) AS "busy!""#,
        tg_id,
        &own
    )
    .fetch_one(&mut *tx)
    .await?;
    if busy {
        return Ok(ForgetOutcome::Busy);
    }

    let members = sqlx::query!(
        r#"SELECT m.tg_id, s.github_owner, s.github_repo
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE s.id = ANY($1) AND m.tg_id <> $2"#,
        &own,
        tg_id
    )
    .fetch_all(&mut *tx)
    .await?;
    // Members, invites, pages, publications and drafts of the spaces go with them.
    sqlx::query!("DELETE FROM spaces WHERE id = ANY($1)", &own)
        .execute(&mut *tx)
        .await?;
    // The files stay in the repository, so somebody has to be able to delete them.
    let new_authors = sqlx::query!(
        r#"WITH moved AS (
             UPDATE pages p SET author_tg_id = s.owner_tg_id
             FROM spaces s WHERE s.id = p.space_id AND p.author_tg_id = $1
             RETURNING p.space_id
           )
           SELECT s.owner_tg_id, s.github_owner, s.github_repo, count(*) AS "pages!"
           FROM moved JOIN spaces s ON s.id = moved.space_id
           WHERE s.repo_id IS NOT NULL
           GROUP BY s.id"#,
        tg_id
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM publications WHERE tg_id = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM pending_uploads WHERE tg_id = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM invites WHERE created_by = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM memberships WHERE tg_id = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM connect_requests WHERE tg_id = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    forget_options(&mut tx, &[tg_id]).await?;
    sqlx::query!("DELETE FROM users WHERE tg_id = $1", tg_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ForgetOutcome::Done {
        members: members
            .into_iter()
            .map(|m| (m.tg_id, space_name(&m.github_owner, &m.github_repo)))
            .collect(),
        new_authors: new_authors
            .into_iter()
            .map(|a| {
                let name = space_name(&a.github_owner, &a.github_repo);
                (a.owner_tg_id, name, a.pages)
            })
            .collect(),
    })
}

/// Database tests. They run only when `TEST_DATABASE_URL` points at a disposable
/// Postgres (migrations are applied); otherwise they pass without doing anything.
#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn published<'a>(
        path: &'a str,
        title: &'a str,
        author_tg_id: i64,
        at: DateTime<Utc>,
    ) -> Published<'a> {
        Published {
            path,
            listed: path.starts_with("pages/"),
            title,
            author_tg_id,
            meta_sha: None,
            at,
        }
    }

    pub async fn test_pool() -> Option<PgPool> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        Some(connect(&url).await.unwrap())
    }

    pub fn unique_id() -> i64 {
        // Random positive ids so tests do not collide on a shared database.
        i64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().unwrap()).abs() / 2 + 1
    }

    /// A new space of `owner` with a repository of its own.
    pub async fn test_space(pool: &PgPool, owner: i64) -> Uuid {
        new_space(connect_repo(pool, owner, &some_repo("repo"), 1).await)
    }

    #[tokio::test]
    async fn invite_lifecycle() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = unique_id();
        let space = test_space(&pool, owner).await;
        let code = format!("c{}", Uuid::new_v4().simple());
        create_invite(
            &pool,
            &code,
            space,
            owner,
            Utc::now() + chrono::Duration::days(7),
            1,
        )
        .await
        .unwrap();

        let (alice, bob) = (unique_id(), unique_id());
        let joined = accept_invite(&pool, &code, &named(alice, Some("alice"), "Alice"), 50)
            .await
            .unwrap();
        assert!(
            matches!(joined, InviteOutcome::Joined(ref m) if m.space_id == space && !m.is_owner())
        );

        // Re-using as an existing member does not burn a use and reports membership.
        let again = accept_invite(&pool, &code, &named(alice, None, "Alice"), 50)
            .await
            .unwrap();
        assert!(matches!(again, InviteOutcome::AlreadyMember(_)));

        // Single-use invite is exhausted for anyone else.
        let used_up = accept_invite(&pool, &code, &named(bob, None, "Bob"), 50)
            .await
            .unwrap();
        assert!(matches!(used_up, InviteOutcome::Invalid));
        assert!(memberships(&pool, bob).await.unwrap().is_empty());

        let list = members(&pool, space).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].role, "owner");

        assert!(
            !remove_member(&pool, space, owner).await.unwrap(),
            "owner is never removed"
        );
        assert!(remove_member(&pool, space, alice).await.unwrap());
        assert!(memberships(&pool, alice).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn expired_and_unknown_invites_are_invalid() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = unique_id();
        let space = test_space(&pool, owner).await;
        let code = format!("c{}", Uuid::new_v4().simple());
        create_invite(
            &pool,
            &code,
            space,
            owner,
            Utc::now() - chrono::Duration::minutes(1),
            5,
        )
        .await
        .unwrap();
        let user = unique_id();
        assert!(matches!(
            accept_invite(&pool, &code, &named(user, None, "U"), 50)
                .await
                .unwrap(),
            InviteOutcome::Invalid
        ));
        assert!(matches!(
            accept_invite(&pool, "no-such-code", &named(user, None, "U"), 50)
                .await
                .unwrap(),
            InviteOutcome::Invalid
        ));
    }

    #[tokio::test]
    async fn draft_lifecycle_and_publication_records() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = unique_id();
        let space = test_space(&pool, owner).await;
        let new = |slug: &'static str| NewPending {
            tg_id: owner,
            space_id: space,
            html: b"<!doctype html>",
            file_name: "a.html",
            title: "A",
            description: None,
            slug,
            unlisted_id: "abcdefghij",
            listed: true,
            page_id: None,
        };
        let id = insert_pending(&pool, &new("first"), u64::MAX)
            .await
            .unwrap()
            .unwrap();
        let other = insert_pending(&pool, &new("second"), u64::MAX)
            .await
            .unwrap()
            .unwrap();
        let p = pending(&pool, id, owner).await.unwrap().unwrap();
        assert_eq!(p.repo_path(), "pages/first");
        assert!(
            pending(&pool, id, owner + 1).await.unwrap().is_none(),
            "foreign draft"
        );

        // Only one draft at a time waits for a typed slug.
        set_awaiting_slug(&pool, id, owner).await.unwrap();
        set_awaiting_slug(&pool, other, owner).await.unwrap();
        assert_eq!(
            pending_awaiting_slug(&pool, owner)
                .await
                .unwrap()
                .unwrap()
                .id,
            other
        );
        set_pending_slug(&pool, other, "renamed").await.unwrap();
        assert!(pending_awaiting_slug(&pool, owner).await.unwrap().is_none());

        set_pending_listed(&pool, id, false).await.unwrap();
        let p = pending(&pool, id, owner).await.unwrap().unwrap();
        assert_eq!(p.repo_path(), "p/abcdefghij");

        // A draft can be claimed once until released.
        assert!(claim_pending(&pool, id, owner).await.unwrap());
        assert!(!claim_pending(&pool, id, owner).await.unwrap());
        release_pending(&pool, id).await.unwrap();
        assert!(claim_pending(&pool, id, owner).await.unwrap());

        // Stale drafts are invisible and get cleaned up.
        sqlx::query!(
            "UPDATE pending_uploads SET created_at = now() - interval '2 hours' WHERE id = $1",
            other
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(pending(&pool, other, owner).await.unwrap().is_none());
        assert!(cleanup_pending(&pool).await.unwrap() >= 1);
        delete_pending(&pool, id).await.unwrap();

        let before = publications_last_hour(&pool, owner).await.unwrap();
        let new = NewPublication {
            space_id: space,
            path: "pages/first",
            tg_id: owner,
            action: "publish",
            title: "A",
            chat_id: owner,
            message_id: 5,
        };
        let id = insert_publication(&pool, &new).await.unwrap();
        assert_eq!(
            publications_last_hour(&pool, owner).await.unwrap(),
            before + 1
        );
        let hour_ago = Utc::now() - chrono::Duration::hours(1);
        let unfinished = |since| {
            let pool = pool.clone();
            async move {
                let all = unfinished_deploys(&pool, since).await.unwrap();
                all.into_iter().find(|d| d.id == id)
            }
        };
        assert!(unfinished(hour_ago).await.is_none(), "not merged yet");
        mark_merged(&pool, id, Some(7), Some("abc"), Some(b"hash"))
            .await
            .unwrap();
        let d = unfinished(hour_ago).await.unwrap();
        assert_eq!((d.title.as_str(), d.pr_number), ("A", Some(7)));
        assert_eq!((d.chat_id, d.message_id), (owner, 5));
        assert_eq!(d.merge_sha.as_deref(), Some("abc"));
        assert_eq!(d.content_sha256.as_deref(), Some(&b"hash"[..]));
        let later = d.created_at + chrono::Duration::seconds(1);
        assert!(unfinished(later).await.is_none(), "too old");

        assert!(finish_deploy(&pool, id, "deployed").await.unwrap());
        assert!(
            !finish_deploy(&pool, id, "deploy_timeout").await.unwrap(),
            "only one process reports the result"
        );
        assert!(unfinished(hour_ago).await.is_none());

        let t1 = Utc::now() - chrono::Duration::days(1);
        upsert_page(&pool, space, &published("pages/first", "A", owner, t1))
            .await
            .unwrap();
        // An overwrite by someone else (the owner) keeps the original author.
        let author = unique_id();
        sqlx::query!("INSERT INTO users (tg_id) VALUES ($1)", author)
            .execute(&pool)
            .await
            .unwrap();
        upsert_page(&pool, space, &published("pages/theirs", "A", author, t1))
            .await
            .unwrap();
        upsert_page(
            &pool,
            space,
            &published("pages/theirs", "B", owner, Utc::now()),
        )
        .await
        .unwrap();
        let theirs = page(&pool, space, "pages/theirs").await.unwrap().unwrap();
        assert_eq!(theirs.author_tg_id, author, "overwrite keeps the author");

        upsert_page(
            &pool,
            space,
            &published("pages/first", "B", owner, Utc::now()),
        )
        .await
        .unwrap();
        let page = page(&pool, space, "pages/first").await.unwrap().unwrap();
        assert_eq!(page.author_tg_id, owner);
        assert_eq!(
            page.created_at.timestamp(),
            t1.timestamp(),
            "created_at survives updates"
        );
    }

    pub fn named(tg_id: i64, username: Option<&str>, first_name: &str) -> Account {
        Account {
            username: username.map(String::from),
            first_name: first_name.into(),
            ..person(tg_id)
        }
    }

    pub fn person(tg_id: i64) -> Account {
        Account {
            tg_id,
            username: None,
            first_name: "P".into(),
            lang: Lang::En,
        }
    }

    /// Connects a repository whose site is always the same.
    async fn connect_repo(
        pool: &PgPool,
        who: i64,
        repo: &Repo,
        installation: i64,
    ) -> ConnectOutcome {
        connect_space(pool, &person(who), who, repo, installation, "https://s", 5)
            .await
            .unwrap()
    }

    fn new_space(outcome: ConnectOutcome) -> Uuid {
        match outcome {
            ConnectOutcome::Connected {
                space_id,
                restored: false,
                ..
            } => space_id,
            other => panic!("{other:?}"),
        }
    }

    fn some_repo(name: &str) -> Repo {
        Repo {
            id: unique_id(),
            owner: "Owner".into(),
            name: format!("{name}-{}", unique_id()),
        }
    }

    #[tokio::test]
    async fn a_space_belongs_to_a_repository_id_not_to_its_name() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (anna, member, boris) = (unique_id(), unique_id(), unique_id());
        let first = some_repo("site");
        let old = new_space(connect_repo(&pool, anna, &first, 1).await);
        let expires = Utc::now() + chrono::Duration::hours(1);
        let code = format!("c{}", Uuid::new_v4().simple());
        create_invite(&pool, &code, old, anna, expires, 1)
            .await
            .unwrap();
        accept_invite(&pool, &code, &named(member, None, "M"), 50)
            .await
            .unwrap();
        upsert_page(&pool, old, &published("pages/x", "X", member, Utc::now()))
            .await
            .unwrap();

        // The repository is deleted and Boris takes the name, in another case.
        let second = Repo {
            id: unique_id(),
            owner: "owner".into(),
            name: first.name.to_uppercase(),
        };
        let new = new_space(connect_repo(&pool, boris, &second, 2).await);
        assert_ne!(new, old);
        assert_eq!(count_pages(&pool, new, None).await.unwrap(), 0);
        assert_eq!(members(&pool, new).await.unwrap().len(), 1);
        let theirs = memberships(&pool, member).await.unwrap();
        assert_eq!(theirs.len(), 1);
        assert!(theirs[0].disconnected);
        assert_eq!(theirs[0].name(), first.full_name(), "no suffix is shown");

        // It was only renamed: Anna connects it under the new name.
        let renamed = Repo {
            name: format!("{}-renamed", first.name),
            ..first
        };
        let back = connect_repo(&pool, anna, &renamed, 1).await;
        let expected = ConnectOutcome::Connected {
            space_id: old,
            restored: true,
            previous_owner: None,
        };
        assert_eq!(back, expected);
        let space = membership(&pool, old, member).await.unwrap().unwrap();
        assert_eq!(space.name(), renamed.full_name());
        assert_eq!(count_pages(&pool, old, None).await.unwrap(), 1);
        assert!(membership(&pool, new, boris).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn another_administrator_starts_from_scratch() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (anna, boris) = (unique_id(), unique_id());
        let repo = some_repo("site");
        let old = new_space(connect_repo(&pool, anna, &repo, 1).await);
        upsert_page(&pool, old, &published("pages/x", "X", anna, Utc::now()))
            .await
            .unwrap();
        let taken = connect_repo(&pool, boris, &repo, 1).await;
        assert_eq!(taken, ConnectOutcome::TakenByOther);
        assert!(memberships(&pool, boris).await.unwrap().is_empty());

        // News about an installation that is not in use anymore.
        assert!(!disconnect_space(&pool, old, Some(7)).await.unwrap());
        assert!(membership(&pool, old, anna).await.unwrap().is_some());
        assert!(disconnect_space(&pool, old, Some(1)).await.unwrap());
        assert!(
            !disconnect_space(&pool, old, Some(1)).await.unwrap(),
            "reported once"
        );
        let outcome = connect_repo(&pool, boris, &repo, 1).await;
        let ConnectOutcome::Connected {
            space_id: new,
            restored: false,
            previous_owner: Some(previous),
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(previous, anna);
        assert_eq!(count_pages(&pool, new, None).await.unwrap(), 0);
        assert!(memberships(&pool, anna).await.unwrap().is_empty());

        // Now Boris is the owner. Anna gets it back only as a new space, and only
        // because the App was reinstalled, which takes an administrator.
        let taken = connect_repo(&pool, anna, &repo, 1).await;
        assert_eq!(taken, ConnectOutcome::TakenByOther);
        let again = new_space(connect_repo(&pool, anna, &repo, 2).await);
        assert!(again != old && again != new);
        assert_eq!(count_pages(&pool, again, None).await.unwrap(), 0);
    }

    /// Such a space counts as disconnected, for its owner and for other administrators.
    #[tokio::test]
    async fn a_space_without_a_github_owner_is_not_in_use() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (anna, boris) = (unique_id(), unique_id());
        let repo = some_repo("site");
        let old = new_space(connect_repo(&pool, anna, &repo, 1).await);
        sqlx::query("UPDATE spaces SET owner_github_id = NULL WHERE id = $1")
            .bind(old)
            .execute(&pool)
            .await
            .unwrap();
        assert!(memberships(&pool, anna).await.unwrap()[0].disconnected);
        assert!(membership(&pool, old, anna).await.unwrap().is_none());
        let outcome = connect_repo(&pool, boris, &repo, 1).await;
        assert!(
            matches!(outcome, ConnectOutcome::Connected { previous_owner: Some(p), .. } if p == anna)
        );
    }

    /// Two processes start an attempt of the same person at once, as in a rollout.
    #[tokio::test]
    async fn a_person_has_one_attempt_at_a_time() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let anna = person(unique_id());
        let start = |link: &str| {
            let (pool, anna, link) = (pool.clone(), anna.clone(), format!("{}-{link}", anna.tg_id));
            async move { start_connect(&pool, &link, &anna, 9).await.is_ok() }
        };
        let results = tokio::join!(start("a"), start("b"), start("c"), start("d"));
        assert!(results.0 || results.1 || results.2 || results.3);
        let attempts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM connect_requests WHERE tg_id = $1")
                .bind(anna.tg_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(attempts, 1);
    }

    /// GitHub's answer may be older than what has happened meanwhile.
    #[tokio::test]
    async fn an_old_answer_about_rights_does_not_disconnect() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let anna = unique_id();
        let repo = some_repo("site");
        let id = new_space(connect_repo(&pool, anna, &repo, 1).await);
        let space = || async { membership(&pool, id, anna).await.unwrap().unwrap() };
        let make_old = || async {
            sqlx::query("UPDATE spaces SET admin_checked_at = NULL WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        };
        assert!(space().await.admin_checked);
        make_old().await;
        let old = space().await;
        assert!(!old.admin_checked);

        // Connected again: with the same account, then with another one.
        connect_repo(&pool, anna, &repo, 1).await;
        assert!(!disconnect_former_admin(&pool, &old).await.unwrap());
        connect_space(&pool, &person(anna), 77, &repo, 1, "https://s", 5)
            .await
            .unwrap();
        make_old().await;
        assert!(!disconnect_former_admin(&pool, &old).await.unwrap());
        admin_confirmed(&pool, &old).await.unwrap();
        let new = space().await;
        assert!(!new.admin_checked, "it was about another account");

        admin_confirmed(&pool, &new).await.unwrap();
        assert!(space().await.admin_checked);
        make_old().await;
        assert!(disconnect_former_admin(&pool, &new).await.unwrap());
        let again = disconnect_former_admin(&pool, &new).await.unwrap();
        assert!(!again, "reported once");
        assert!(membership(&pool, id, anna).await.unwrap().is_none());
    }

    /// Two decisions may block the same thing; each is lifted on its own.
    #[tokio::test]
    async fn blocks_are_lifted_one_by_one() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let anna = unique_id();
        let repo = some_repo("site");
        new_space(connect_repo(&pool, anna, &repo, 1).await);
        let (person, space) = (BlockTarget::Person(anna), BlockTarget::Repo(repo.id));
        block(&pool, space, None).await.unwrap();
        block(&pool, person, None).await.unwrap();
        block(&pool, person, None).await.unwrap();
        assert!(unblock(&pool, person).await.unwrap());
        assert!(!unblock(&pool, person).await.unwrap());
        assert!(!is_blocked(&pool, person).await.unwrap());
        assert!(is_blocked(&pool, space).await.unwrap());
        assert!(is_blocked(&pool, BlockTarget::Github(anna)).await.unwrap());
        assert!(memberships(&pool, anna).await.unwrap()[0].blocked);
        let again = connect_repo(&pool, anna, &repo, 1).await;
        assert_eq!(again, ConnectOutcome::Blocked);
        assert!(unblock(&pool, space).await.unwrap());
        assert!(!is_blocked(&pool, BlockTarget::Github(anna)).await.unwrap());

        // Blocked while a repository was being connected.
        block(&pool, person, None).await.unwrap();
        let other = connect_repo(&pool, anna, &some_repo("other"), 1).await;
        assert_eq!(other, ConnectOutcome::Blocked);
    }

    #[tokio::test]
    async fn a_space_is_found_by_an_address() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = format!("u{}", unique_id());
        let connect = |name: &str, site: String| {
            let repo = Repo {
                id: unique_id(),
                owner: owner.clone(),
                name: name.into(),
            };
            let pool = pool.clone();
            async move {
                connect_space(&pool, &person(repo.id), 1, &repo, 1, &site, 5)
                    .await
                    .unwrap();
                repo.id
            }
        };
        let root = connect("Root", format!("https://{owner}.github.io/")).await;
        let inner = connect("in_ner", format!("https://{owner}.github.io/in_ner")).await;
        for (address, expected) in [
            (format!("{owner}/ROOT"), Some(root)),
            (format!("{owner}.github.io"), Some(root)),
            (format!("{owner}.github.io/trip"), Some(root)),
            (format!("{owner}.github.io/In_Ner"), Some(inner)),
            (format!("{owner}.github.io/in_ner/p/x"), Some(inner)),
            (format!("{owner}.github.io/in_nery"), Some(root)),
            (format!("{owner}.github.io/inxner/trip"), Some(root)),
            (format!("{owner}/other"), None),
            (format!("x{owner}.github.io"), None),
        ] {
            let found = space_by_address(&pool, &address).await.unwrap();
            assert_eq!(found.map(|s| s.repo_id), expected, "{address}");
        }
    }

    #[tokio::test]
    async fn old_attempts_to_connect_are_deleted() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (old, new) = (person(unique_id()), person(unique_id()));
        for who in [&old, &new] {
            let link = who.tg_id.to_string();
            assert!(start_connect(&pool, &link, who, 1).await.unwrap());
            assert!(!start_connect(&pool, &link, who, 1).await.unwrap());
            sqlx::query(
                "INSERT INTO connect_options
                   (id, tg_id, installation_id, repo_id, github_owner, github_repo)
                 VALUES (gen_random_uuid(), $1, 1, 1, 'o', 'r')",
            )
            .bind(who.tg_id)
            .execute(&pool)
            .await
            .unwrap();
        }
        let tables = ["connect_requests", "connect_options", "connect_attempts"];
        for table in tables {
            let sql = format!(
                "UPDATE {table} SET created_at = created_at - interval '61 minutes' WHERE tg_id = $1"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(old.tg_id)
                .execute(&pool)
                .await
                .unwrap();
        }
        cleanup_connects(&pool).await.unwrap();
        for table in tables {
            let sql = format!("SELECT tg_id FROM {table} WHERE tg_id = $1 OR tg_id = $2");
            let left: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(old.tg_id)
                .bind(new.tg_id)
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(left, [new.tg_id], "{table}");
        }
    }

    /// Something has started or finished while GitHub was answering.
    #[tokio::test]
    async fn a_late_answer_does_not_undo_a_publication() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = unique_id();
        let id = test_space(&pool, owner).await;
        let space = membership(&pool, id, owner).await.unwrap().unwrap();
        let started = Utc::now();
        let old = started - chrono::Duration::hours(2);
        for (path, updated) in [
            ("pages/busy", old),
            ("pages/old", old),
            ("pages/new", started),
            ("pages/renamed", old),
            ("pages/kept", old),
        ] {
            upsert_page(&pool, id, &published(path, "T", owner, updated))
                .await
                .unwrap();
        }
        for path in ["pages/busy", "pages/deleted"] {
            let publication = NewPublication {
                space_id: id,
                path,
                tg_id: owner,
                action: "delete",
                title: "T",
                chat_id: owner,
                message_id: 1,
            };
            insert_publication(&pool, &publication).await.unwrap();
        }
        let found = |path: &str| FoundPage {
            path: path.into(),
            title: "Found".into(),
            meta_sha: None,
            created_at: old,
            updated_at: old,
        };
        let sync = Sync {
            started,
            add: vec![found("pages/deleted"), found("p/x")],
            remove: ["pages/busy", "pages/old", "pages/new"]
                .map(String::from)
                .into(),
            update: ["pages/busy", "pages/new", "pages/renamed", "pages/kept"]
                .map(|path| {
                    let title = (path != "pages/kept").then(|| "Other".to_string());
                    (path.to_string(), title, Some("hash".to_string()))
                })
                .into(),
        };
        let done = apply_sync(&pool, &space, &sync).await.unwrap();
        let expected = Synced {
            added: 1,
            removed: 1,
            renamed: 1,
        };
        assert_eq!(done, expected);
        let left: Vec<String> = sqlx::query_scalar(
            "SELECT path || ' ' || title || ' ' || COALESCE(meta_sha, '-') FROM pages
             WHERE space_id = $1 ORDER BY path COLLATE \"C\"",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .unwrap();
        let expected = [
            "p/x Found -",
            "pages/busy T -",
            "pages/kept T hash",
            "pages/new T -",
            "pages/renamed Other hash",
        ];
        assert_eq!(left, expected);
        let page = page(&pool, id, "p/x").await.unwrap().unwrap();
        assert!(!page.listed, "the place decides, not meta.json");
    }

    /// The first message decides, then only `/language`.
    #[tokio::test]
    async fn a_language_is_remembered_once() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let id = unique_id();
        // Nothing is stored about strangers.
        assert_eq!(language(&pool, id, Lang::Ru).await.unwrap(), Lang::Ru);
        assert_eq!(language_of(&pool, id).await, Lang::En);
        assert!(super::person(&pool, id).await.unwrap().is_none());

        // Somebody from the time before languages.
        sqlx::query!("INSERT INTO users (tg_id) VALUES ($1)", id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(language_of(&pool, id).await, Lang::En);
        assert_eq!(language(&pool, id, Lang::Es).await.unwrap(), Lang::Es);
        for telegram in Lang::ALL {
            assert_eq!(language(&pool, id, telegram).await.unwrap(), Lang::Es);
        }
        let russian = Account {
            lang: Lang::Ru,
            ..person(id)
        };
        set_language(&pool, &russian).await.unwrap();
        assert_eq!(language(&pool, id, Lang::En).await.unwrap(), Lang::Ru);
        assert_eq!(language_of(&pool, id).await, Lang::Ru);

        // The database takes nothing else.
        let unknown = sqlx::query!("UPDATE users SET language = 'de' WHERE tg_id = $1", id);
        assert!(unknown.execute(&pool).await.is_err());
    }

    /// A comparison whose mark has run out must not end the next one.
    #[tokio::test]
    async fn a_slow_comparison_does_not_end_the_next_one() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let id = test_space(&pool, unique_id()).await;
        let claim = |confirmed| {
            let pool = pool.clone();
            async move { claim_sync(&pool, id, confirmed).await.unwrap() }
        };
        let make_old = |what: &'static str| {
            let pool = pool.clone();
            async move {
                let sql = format!("UPDATE spaces SET {what} = now() WHERE id = $1");
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        let SyncClaim::Claimed(first) = claim(false).await else {
            panic!("nothing is running");
        };
        // Nothing else starts for two minutes, not even a confirmed removal.
        for confirmed in [false, true] {
            let running = claim(confirmed).await;
            assert!(matches!(running, SyncClaim::Running(110..=120)));
        }
        make_old("syncing_until").await;
        assert!(matches!(claim(false).await, SyncClaim::TooSoon(50..=60)));
        make_old("next_sync_at").await;
        let SyncClaim::Claimed(second) = claim(false).await else {
            panic!("the first one is over");
        };

        end_sync(&pool, id, first).await.unwrap();
        assert!(matches!(claim(true).await, SyncClaim::Running(_)));
        end_sync(&pool, id, second).await.unwrap();
        // The minute after `/index` is not for a confirmed removal, which has its own.
        assert!(matches!(claim(false).await, SyncClaim::TooSoon(_)));
        let SyncClaim::Claimed(third) = claim(true).await else {
            panic!("a confirmed removal does not wait");
        };
        end_sync(&pool, id, third).await.unwrap();
        assert!(matches!(claim(true).await, SyncClaim::TooSoon(50..=60)));
    }
}
