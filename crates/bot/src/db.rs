//! Postgres access: pool, migrations, bootstrap space and queries.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Bootstrap;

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

/// Upserts the phase 1 space from env and makes its owner a member with role `owner`.
pub async fn bootstrap(pool: &PgPool, b: &Bootstrap) -> Result<Uuid> {
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "INSERT INTO users (tg_id) VALUES ($1) ON CONFLICT (tg_id) DO NOTHING",
        b.owner_tg_id
    )
    .execute(&mut *tx)
    .await?;
    let space_id = sqlx::query_scalar!(
        r#"INSERT INTO spaces (id, owner_tg_id, github_owner, github_repo, auth_kind, pages_base_url)
           VALUES ($1, $2, $3, $4, 'pat', $5)
           ON CONFLICT (github_owner, github_repo) DO UPDATE
           SET owner_tg_id = EXCLUDED.owner_tg_id,
               auth_kind = 'pat',
               installation_id = NULL,
               pages_base_url = EXCLUDED.pages_base_url
           RETURNING id"#,
        Uuid::new_v4(),
        b.owner_tg_id,
        b.github_owner,
        b.github_repo,
        b.pages_base_url,
    )
    .fetch_one(&mut *tx)
    .await?;
    // If the owner changed in env, the previous owner stays in as a plain member.
    sqlx::query!(
        "UPDATE memberships SET role = 'member' WHERE space_id = $1 AND role = 'owner' AND tg_id <> $2",
        space_id,
        b.owner_tg_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO memberships (space_id, tg_id, role) VALUES ($1, $2, 'owner')
           ON CONFLICT (space_id, tg_id) DO UPDATE SET role = 'owner'"#,
        space_id,
        b.owner_tg_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(space_id)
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
pub struct Membership {
    pub space_id: Uuid,
    pub role: String,
    pub owner_tg_id: i64,
    pub github_owner: String,
    pub github_repo: String,
    pub auth_kind: String,
    pub pages_base_url: String,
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
        format!("{}/{}", self.github_owner, self.github_repo)
    }
}

pub async fn memberships(pool: &PgPool, tg_id: i64) -> Result<Vec<Membership>> {
    let rows = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo, s.auth_kind, s.pages_base_url
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE m.tg_id = $1
           ORDER BY m.created_at"#,
        tg_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn membership(pool: &PgPool, space_id: Uuid, tg_id: i64) -> Result<Option<Membership>> {
    let row = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo, s.auth_kind, s.pages_base_url
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE m.space_id = $1 AND m.tg_id = $2"#,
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
                  s.github_owner, s.github_repo, s.auth_kind, s.pages_base_url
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
    /// Unknown code, expired, or out of uses.
    Invalid,
}

/// Accepts an invite atomically: the use is only counted when a new member is added.
pub async fn accept_invite(
    pool: &PgPool,
    code: &str,
    tg_id: i64,
    username: Option<&str>,
    first_name: &str,
) -> Result<InviteOutcome> {
    let mut tx = pool.begin().await?;
    let invite = sqlx::query!(
        r#"SELECT space_id, (expires_at > now() AND uses < max_uses) AS "usable!"
           FROM invites WHERE code = $1 FOR UPDATE"#,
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

    sqlx::query!(
        r#"INSERT INTO users (tg_id, username, first_name) VALUES ($1, $2, $3)
           ON CONFLICT (tg_id) DO UPDATE SET username = EXCLUDED.username, first_name = EXCLUDED.first_name"#,
        tg_id,
        username,
        first_name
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
}

pub async fn insert_pending(pool: &PgPool, p: &NewPending<'_>) -> Result<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query!(
        r#"INSERT INTO pending_uploads
             (id, tg_id, space_id, html, file_name, title, description, slug, unlisted_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        id,
        p.tg_id,
        p.space_id,
        p.html,
        p.file_name,
        p.title,
        p.description,
        p.slug,
        p.unlisted_id
    )
    .execute(pool)
    .await?;
    Ok(id)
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
                  listed, chat_id, message_id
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
                  listed, chat_id, message_id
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
    Ok(res.rows_affected())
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

/// Records a published page and returns its id. `author_tg_id` only applies to a new page: the
/// author never changes, so an owner's overwrite keeps the author's access.
pub async fn upsert_page(
    pool: &PgPool,
    space_id: Uuid,
    path: &str,
    listed: bool,
    title: &str,
    author_tg_id: i64,
    at: DateTime<Utc>,
) -> Result<Uuid> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO pages (space_id, path, listed, title, author_tg_id, created_at, updated_at)
           VALUES ($1, $2, $3, $4, $5, $6, $6)
           ON CONFLICT (space_id, path) DO UPDATE
           SET listed = EXCLUDED.listed, title = EXCLUDED.title, updated_at = EXCLUDED.updated_at
           RETURNING id"#,
        space_id,
        path,
        listed,
        title,
        author_tg_id,
        at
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

/// Database tests. They run only when `TEST_DATABASE_URL` points at a disposable
/// Postgres (migrations are applied); otherwise they pass without doing anything.
#[cfg(test)]
pub mod tests {
    use super::*;

    pub async fn test_pool() -> Option<PgPool> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        Some(connect(&url).await.unwrap())
    }

    pub fn unique_id() -> i64 {
        // Random positive ids so tests do not collide on a shared database.
        i64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().unwrap()).abs() / 2 + 1
    }

    pub fn bootstrap_cfg(owner: i64) -> Bootstrap {
        Bootstrap {
            owner_tg_id: owner,
            github_owner: "test-owner".into(),
            github_repo: format!("repo-{}", Uuid::new_v4()),
            github_token: "unused".into(),
            pages_base_url: "https://test-owner.github.io/repo".into(),
        }
    }

    #[tokio::test]
    async fn bootstrap_is_idempotent_and_moves_ownership() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (old_owner, new_owner) = (unique_id(), unique_id());
        let mut b = bootstrap_cfg(old_owner);
        let id1 = bootstrap(&pool, &b).await.unwrap();
        let id2 = bootstrap(&pool, &b).await.unwrap();
        assert_eq!(id1, id2);

        b.owner_tg_id = new_owner;
        bootstrap(&pool, &b).await.unwrap();
        let old = membership(&pool, id1, old_owner).await.unwrap().unwrap();
        let new = membership(&pool, id1, new_owner).await.unwrap().unwrap();
        assert_eq!(old.role, "member");
        assert!(new.is_owner());
        assert_eq!(new.owner_tg_id, new_owner);
    }

    #[tokio::test]
    async fn invite_lifecycle() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let owner = unique_id();
        let space = bootstrap(&pool, &bootstrap_cfg(owner)).await.unwrap();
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
        let joined = accept_invite(&pool, &code, alice, Some("alice"), "Alice")
            .await
            .unwrap();
        assert!(
            matches!(joined, InviteOutcome::Joined(ref m) if m.space_id == space && !m.is_owner())
        );

        // Re-using as an existing member does not burn a use and reports membership.
        let again = accept_invite(&pool, &code, alice, None, "Alice")
            .await
            .unwrap();
        assert!(matches!(again, InviteOutcome::AlreadyMember(_)));

        // Single-use invite is exhausted for anyone else.
        let used_up = accept_invite(&pool, &code, bob, None, "Bob").await.unwrap();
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
        let space = bootstrap(&pool, &bootstrap_cfg(owner)).await.unwrap();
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
            accept_invite(&pool, &code, user, None, "U").await.unwrap(),
            InviteOutcome::Invalid
        ));
        assert!(matches!(
            accept_invite(&pool, "no-such-code", user, None, "U")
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
        let space = bootstrap(&pool, &bootstrap_cfg(owner)).await.unwrap();
        let new = |slug: &'static str| NewPending {
            tg_id: owner,
            space_id: space,
            html: b"<!doctype html>",
            file_name: "a.html",
            title: "A",
            description: None,
            slug,
            unlisted_id: "abcdefghij",
        };
        let id = insert_pending(&pool, &new("first")).await.unwrap();
        let other = insert_pending(&pool, &new("second")).await.unwrap();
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
        upsert_page(&pool, space, "pages/first", true, "A", owner, t1)
            .await
            .unwrap();
        // An overwrite by someone else (the owner) keeps the original author.
        let author = unique_id();
        sqlx::query!("INSERT INTO users (tg_id) VALUES ($1)", author)
            .execute(&pool)
            .await
            .unwrap();
        upsert_page(&pool, space, "pages/theirs", true, "A", author, t1)
            .await
            .unwrap();
        upsert_page(&pool, space, "pages/theirs", true, "B", owner, Utc::now())
            .await
            .unwrap();
        let theirs = page(&pool, space, "pages/theirs").await.unwrap().unwrap();
        assert_eq!(theirs.author_tg_id, author, "overwrite keeps the author");

        upsert_page(&pool, space, "pages/first", true, "B", owner, Utc::now())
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
}
