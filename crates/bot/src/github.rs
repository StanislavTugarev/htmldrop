//! GitHub access: picking a client for a space and committing files through a
//! pull request that is merged right away.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use octocrab::Octocrab;
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::db::Membership;

const BASE_BRANCH: &str = "main";

/// Returns a ready client for the space: PAT from env (phase 1) or the GitHub
/// App installation (phase 2).
pub fn client(cfg: &Config, space: &Membership) -> Result<Octocrab> {
    match space.auth_kind.as_str() {
        "pat" => {
            let b = cfg
                .bootstrap
                .as_ref()
                .filter(|b| {
                    b.github_owner == space.github_owner && b.github_repo == space.github_repo
                })
                .context("no PAT configured for this space")?;
            Octocrab::builder()
                .personal_token(b.github_token.clone())
                .set_connect_timeout(Some(Duration::from_secs(10)))
                .set_read_timeout(Some(Duration::from_secs(30)))
                .build()
                .context("building GitHub client")
        }
        "app" => bail!("GitHub App spaces are not supported yet (stage M5)"),
        other => bail!("unknown auth_kind '{other}'"),
    }
}

/// A file to write (`Some` content) or delete (`None`) in one commit.
pub struct FileChange {
    pub path: String,
    pub content: Option<String>,
}

pub struct Change<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    /// Branch name without `refs/heads/`.
    pub branch: &'a str,
    /// Used as the commit message and the PR title.
    pub title: &'a str,
    pub body: &'a str,
    pub files: Vec<FileChange>,
}

pub struct Merged {
    pub pr_number: u64,
    pub merge_sha: String,
}

/// What exists on GitHub so far, for cleanup after a failure.
#[derive(Default)]
struct Progress {
    branch_created: bool,
    pr_number: Option<u64>,
}

/// One atomic commit on top of `main` in a new branch, a PR, a squash merge,
/// and branch deletion. On failure, closes the PR and deletes the branch.
pub async fn commit_via_pr(gh: &Octocrab, change: &Change<'_>) -> Result<Merged> {
    let mut progress = Progress::default();
    match try_commit_via_pr(gh, change, &mut progress).await {
        Ok(merged) => {
            // The merge already happened; a leftover branch is only clutter.
            if let Err(e) = delete_branch(gh, change).await {
                tracing::warn!(error = ?e, branch = change.branch, "failed to delete merged branch");
            }
            Ok(merged)
        }
        Err(e) => {
            cleanup(gh, change, &progress).await;
            Err(e)
        }
    }
}

#[derive(Deserialize)]
struct ShaOnly {
    sha: String,
}

#[derive(Deserialize)]
struct RefResponse {
    object: ShaOnly,
}

#[derive(Deserialize)]
struct CommitResponse {
    tree: ShaOnly,
}

#[derive(Deserialize)]
struct PullResponse {
    number: u64,
}

#[derive(Deserialize)]
struct MergeResponse {
    merged: bool,
    sha: Option<String>,
    message: Option<String>,
}

async fn try_commit_via_pr(
    gh: &Octocrab,
    c: &Change<'_>,
    progress: &mut Progress,
) -> Result<Merged> {
    let repo = format!("/repos/{}/{}", c.owner, c.repo);

    let head: RefResponse = gh
        .get(format!("{repo}/git/ref/heads/{BASE_BRANCH}"), None::<&()>)
        .await
        .context("reading main branch")?;
    let head_commit: CommitResponse = gh
        .get(
            format!("{repo}/git/commits/{}", head.object.sha),
            None::<&()>,
        )
        .await
        .context("reading main commit")?;

    let mut tree = Vec::new();
    for file in &c.files {
        let sha = match &file.content {
            Some(content) => {
                let blob: ShaOnly = gh
                    .post(
                        format!("{repo}/git/blobs"),
                        Some(&json!({ "content": content, "encoding": "utf-8" })),
                    )
                    .await
                    .with_context(|| format!("creating blob for {}", file.path))?;
                Some(blob.sha)
            }
            // `sha: null` removes the path from the tree.
            None => None,
        };
        tree.push(json!({ "path": file.path, "mode": "100644", "type": "blob", "sha": sha }));
    }
    let new_tree: ShaOnly = gh
        .post(
            format!("{repo}/git/trees"),
            Some(&json!({ "base_tree": head_commit.tree.sha, "tree": tree })),
        )
        .await
        .context("creating tree")?;
    let commit: ShaOnly = gh
        .post(
            format!("{repo}/git/commits"),
            Some(&json!({
                "message": c.title,
                "tree": new_tree.sha,
                "parents": [head.object.sha],
            })),
        )
        .await
        .context("creating commit")?;

    let _: serde_json::Value = gh
        .post(
            format!("{repo}/git/refs"),
            Some(&json!({ "ref": format!("refs/heads/{}", c.branch), "sha": commit.sha })),
        )
        .await
        .context("creating branch")?;
    progress.branch_created = true;

    let pr: PullResponse = gh
        .post(
            format!("{repo}/pulls"),
            Some(&json!({
                "title": c.title,
                "head": c.branch,
                "base": BASE_BRANCH,
                "body": c.body,
            })),
        )
        .await
        .context("opening pull request")?;
    progress.pr_number = Some(pr.number);

    let merge_sha = merge(gh, &repo, pr.number, c.title).await?;
    Ok(Merged {
        pr_number: pr.number,
        merge_sha,
    })
}

/// Squash-merges a PR. GitHub may still be computing mergeability right after
/// the PR is opened (405), so a few short retries are made.
async fn merge(gh: &Octocrab, repo: &str, number: u64, title: &str) -> Result<String> {
    let body = json!({ "merge_method": "squash", "commit_title": format!("{title} (#{number})") });
    let mut attempt = 0;
    loop {
        attempt += 1;
        let result: Result<MergeResponse, _> = gh
            .put(format!("{repo}/pulls/{number}/merge"), Some(&body))
            .await;
        match result {
            Ok(MergeResponse {
                merged: true,
                sha: Some(sha),
                ..
            }) => return Ok(sha),
            Ok(r) => bail!(
                "pull request #{number} was not merged: {}",
                r.message.unwrap_or_default()
            ),
            Err(e) if attempt < 3 => {
                tracing::warn!(error = ?e, number, attempt, "merge failed, retrying");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e).context(format!("merging pull request #{number}")),
        }
    }
}

async fn delete_branch(gh: &Octocrab, c: &Change<'_>) -> Result<()> {
    let route = format!("/repos/{}/{}/git/refs/heads/{}", c.owner, c.repo, c.branch);
    // DELETE answers 204 with no body, so use the raw call and check the status.
    let response = gh._delete(route, None::<&()>).await?;
    octocrab::map_github_error(response).await?;
    Ok(())
}

async fn cleanup(gh: &Octocrab, c: &Change<'_>, progress: &Progress) {
    if let Some(number) = progress.pr_number {
        let closed: Result<serde_json::Value, _> = gh
            .patch(
                format!("/repos/{}/{}/pulls/{number}", c.owner, c.repo),
                Some(&json!({ "state": "closed" })),
            )
            .await;
        if let Err(e) = closed {
            tracing::warn!(error = ?e, number, "failed to close pull request after error");
        }
    }
    if progress.branch_created {
        if let Err(e) = delete_branch(gh, c).await {
            tracing::warn!(error = ?e, branch = c.branch, "failed to delete branch after error");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use axum::extract::{Request, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::Json;
    use serde_json::Value;

    type Log = Arc<Mutex<Vec<(String, String, Value)>>>;

    /// Fake GitHub API: records every request and answers like GitHub does.
    /// `merge_fails` makes the merge endpoint answer 405 every time.
    async fn fake_github(merge_fails: bool) -> (Octocrab, Log) {
        let log: Log = Arc::default();
        let handler = move |State(log): State<Log>, req: Request| async move {
            let method = req.method().to_string();
            let path = req.uri().path().to_string();
            let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            log.lock()
                .unwrap()
                .push((method.clone(), path.clone(), body));
            let ok = |v: Value| (StatusCode::OK, Json(v)).into_response();
            match (method.as_str(), path.as_str()) {
                ("GET", "/repos/o/r/git/ref/heads/main") => {
                    ok(json!({ "object": { "sha": "head" } }))
                }
                ("GET", "/repos/o/r/git/commits/head") => ok(json!({ "tree": { "sha": "tree0" } })),
                ("POST", "/repos/o/r/git/blobs") => ok(json!({ "sha": "blob1" })),
                ("POST", "/repos/o/r/git/trees") => ok(json!({ "sha": "tree1" })),
                ("POST", "/repos/o/r/git/commits") => ok(json!({ "sha": "commit1" })),
                ("POST", "/repos/o/r/git/refs") => ok(json!({ "ref": "x" })),
                ("POST", "/repos/o/r/pulls") => ok(json!({ "number": 42 })),
                ("PUT", "/repos/o/r/pulls/42/merge") if merge_fails => (
                    StatusCode::METHOD_NOT_ALLOWED,
                    Json(json!({ "message": "Pull Request is not mergeable", "documentation_url": "" })),
                )
                    .into_response(),
                ("PUT", "/repos/o/r/pulls/42/merge") => {
                    ok(json!({ "merged": true, "sha": "merged1", "message": "ok" }))
                }
                ("PATCH", "/repos/o/r/pulls/42") => ok(json!({ "number": 42 })),
                ("DELETE", p) if p.starts_with("/repos/o/r/git/refs/heads/") => {
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        };
        let app = axum::Router::new()
            .fallback(handler)
            .with_state(log.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let gh = Octocrab::builder()
            .base_uri(format!("http://{addr}"))
            .unwrap()
            .personal_token("test-token".to_string())
            .build()
            .unwrap();
        (gh, log)
    }

    fn change() -> Change<'static> {
        Change {
            owner: "o",
            repo: "r",
            branch: "publish/x-abc123",
            title: "Publish: X",
            body: "Published via htmldrop",
            files: vec![
                FileChange {
                    path: "pages/x/index.html".into(),
                    content: Some("<html></html>".into()),
                },
                FileChange {
                    path: "pages/old/index.html".into(),
                    content: None,
                },
            ],
        }
    }

    fn calls(log: &Log) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect()
    }

    fn body_of(log: &Log, call: &str) -> Value {
        log.lock()
            .unwrap()
            .iter()
            .find(|(m, p, _)| format!("{m} {p}") == call)
            .map(|(_, _, b)| b.clone())
            .unwrap()
    }

    #[tokio::test]
    async fn commits_through_a_merged_pull_request() {
        let (gh, log) = fake_github(false).await;
        let merged = commit_via_pr(&gh, &change()).await.unwrap();
        assert_eq!(
            (merged.pr_number, merged.merge_sha.as_str()),
            (42, "merged1")
        );
        assert_eq!(
            calls(&log),
            [
                "GET /repos/o/r/git/ref/heads/main",
                "GET /repos/o/r/git/commits/head",
                "POST /repos/o/r/git/blobs",
                "POST /repos/o/r/git/trees",
                "POST /repos/o/r/git/commits",
                "POST /repos/o/r/git/refs",
                "POST /repos/o/r/pulls",
                "PUT /repos/o/r/pulls/42/merge",
                "DELETE /repos/o/r/git/refs/heads/publish/x-abc123",
            ]
        );
        assert_eq!(
            body_of(&log, "POST /repos/o/r/git/blobs"),
            json!({ "content": "<html></html>", "encoding": "utf-8" })
        );
        assert_eq!(
            body_of(&log, "POST /repos/o/r/git/trees"),
            json!({
                "base_tree": "tree0",
                "tree": [
                    { "path": "pages/x/index.html", "mode": "100644", "type": "blob", "sha": "blob1" },
                    { "path": "pages/old/index.html", "mode": "100644", "type": "blob", "sha": null },
                ]
            })
        );
        assert_eq!(
            body_of(&log, "POST /repos/o/r/git/commits"),
            json!({ "message": "Publish: X", "tree": "tree1", "parents": ["head"] })
        );
        assert_eq!(
            body_of(&log, "POST /repos/o/r/git/refs"),
            json!({ "ref": "refs/heads/publish/x-abc123", "sha": "commit1" })
        );
        assert_eq!(
            body_of(&log, "POST /repos/o/r/pulls")["base"],
            json!("main")
        );
        assert_eq!(
            body_of(&log, "PUT /repos/o/r/pulls/42/merge")["merge_method"],
            json!("squash")
        );
    }

    #[tokio::test]
    async fn failed_merge_closes_the_pr_and_deletes_the_branch() {
        let (gh, log) = fake_github(true).await;
        assert!(commit_via_pr(&gh, &change()).await.is_err());
        let calls = calls(&log);
        let merges = calls.iter().filter(|c| c.ends_with("/merge")).count();
        assert_eq!(merges, 3, "merge is retried");
        assert_eq!(
            &calls[calls.len() - 2..],
            [
                "PATCH /repos/o/r/pulls/42",
                "DELETE /repos/o/r/git/refs/heads/publish/x-abc123",
            ]
        );
        assert_eq!(
            body_of(&log, "PATCH /repos/o/r/pulls/42"),
            json!({ "state": "closed" })
        );
    }

    /// Optional: publishes and removes a file in a real repository. Runs only
    /// with HTMLDROP_IT_GITHUB_TOKEN and HTMLDROP_IT_REPO=owner/repo set.
    #[tokio::test]
    async fn real_repository_round_trip() {
        let (Ok(token), Ok(repo)) = (
            std::env::var("HTMLDROP_IT_GITHUB_TOKEN"),
            std::env::var("HTMLDROP_IT_REPO"),
        ) else {
            return;
        };
        let (owner, repo) = repo.split_once('/').expect("HTMLDROP_IT_REPO=owner/repo");
        let gh = Octocrab::builder().personal_token(token).build().unwrap();
        let id = crate::page::random_id(6);
        let path = format!("p/it{id}/index.html");
        let mut c = Change {
            owner,
            repo,
            branch: &format!("publish/it-{id}"),
            title: "Publish: integration test",
            body: "Published via htmldrop integration test",
            files: vec![FileChange {
                path: path.clone(),
                content: Some(format!("<!doctype html><title>{id}</title>")),
            }],
        };
        let merged = commit_via_pr(&gh, &c).await.unwrap();
        assert!(!merged.merge_sha.is_empty());

        let delete_branch = format!("publish/it-{id}-del");
        c.branch = &delete_branch;
        c.title = "Delete: integration test";
        c.files = vec![FileChange {
            path,
            content: None,
        }];
        commit_via_pr(&gh, &c).await.unwrap();
    }
}
