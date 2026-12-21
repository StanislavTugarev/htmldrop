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
    sqlx::migrate!()
        .run(&pool)
        .await
        .context("running migrations")?;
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
    pub pages_base_url: String,
}

impl Membership {
    pub fn is_owner(&self) -> bool {
        self.role == "owner"
    }

    pub fn name(&self) -> String {
        format!("{}/{}", self.github_owner, self.github_repo)
    }
}

pub async fn memberships(pool: &PgPool, tg_id: i64) -> Result<Vec<Membership>> {
    let rows = sqlx::query_as!(
        Membership,
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo, s.pages_base_url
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
        r#"SELECT s.id AS space_id, m.role, s.owner_tg_id, s.github_owner, s.github_repo, s.pages_base_url
           FROM memberships m JOIN spaces s ON s.id = m.space_id
           WHERE m.space_id = $1 AND m.tg_id = $2"#,
        space_id,
        tg_id
    )
    .fetch_optional(pool)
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

/// Database tests. They run only when `TEST_DATABASE_URL` points at a disposable
/// Postgres (migrations are applied); otherwise they pass without doing anything.
#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> Option<PgPool> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        Some(connect(&url).await.unwrap())
    }

    fn unique_id() -> i64 {
        // Random positive ids so tests do not collide on a shared database.
        i64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().unwrap()).abs() / 2 + 1
    }

    fn bootstrap_cfg(owner: i64) -> Bootstrap {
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
}
