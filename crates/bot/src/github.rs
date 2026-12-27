//! GitHub access: picking a client for a space and committing files through a
//! pull request that is merged right away.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::http::{header::ACCEPT, HeaderMap, HeaderValue, StatusCode};
use octocrab::{
    DefaultOctocrabBuilderConfig, NoAuth, NoSvc, NotLayerReady, Octocrab, OctocrabBuilder,
};
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::db::{Membership, Repo};

const BASE_BRANCH: &str = "main";

const READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(30)
};

type Builder = OctocrabBuilder<NoSvc, DefaultOctocrabBuilderConfig, NoAuth, NotLayerReady>;

fn builder(url: &str) -> Result<Builder> {
    Ok(Octocrab::builder()
        .base_uri(url)
        .context("invalid GitHub URL")?
        .set_connect_timeout(Some(Duration::from_secs(10)))
        .set_read_timeout(Some(READ_TIMEOUT)))
}

/// Returns a ready client for the space. It gets a token for this one repository
/// when it is first used.
pub fn client(cfg: &Config, space: &Membership) -> Result<Octocrab> {
    let installation = space.installation_id.context("space has no installation")?;
    let repo = space.repo_id.context("space has no repository id")?;
    installation_client(cfg, installation, Some(repo))
}

/// A client for an installation of the GitHub App, limited to one repository if given.
pub fn installation_client(
    cfg: &Config,
    installation_id: i64,
    repo_id: Option<i64>,
) -> Result<Octocrab> {
    let app = &cfg.github_app;
    let github = builder(&cfg.github_api_url)?
        .app(app.id.into(), app.private_key.clone())
        .build()
        .context("building GitHub App client")?;
    let mut installation = github.installation_builder(u64::try_from(installation_id)?.into());
    if let Some(id) = repo_id {
        installation = installation.repository_ids(vec![u64::try_from(id)?.into()]);
    }
    installation
        .build()
        .context("building GitHub installation client")
}

fn status(e: &octocrab::Error) -> Option<(StatusCode, &str)> {
    match e {
        octocrab::Error::GitHub { source, .. } => Some((source.status_code, &source.message)),
        _ => None,
    }
}

/// The HTTP status of GitHub's answer, if there was one.
pub fn status_code(e: &anyhow::Error) -> Option<u16> {
    let error = e.chain().find_map(|cause| cause.downcast_ref());
    Some(status(error?)?.0.as_u16())
}

const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 10;

#[derive(Deserialize)]
struct RepoPage {
    total_count: usize,
    repositories: Vec<RepoResponse>,
}

#[derive(Deserialize)]
struct RepoResponse {
    id: i64,
    name: String,
    owner: OwnerResponse,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    has_pages: bool,
    #[serde(default)]
    permissions: PermissionsResponse,
}

#[derive(Deserialize)]
struct OwnerResponse {
    id: i64,
    login: String,
    /// `User` or `Organization`.
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize, Default)]
struct PermissionsResponse {
    #[serde(default)]
    admin: bool,
}

impl RepoResponse {
    fn repo(&self) -> Repo {
        Repo {
            id: self.id,
            owner: self.owner.login.clone(),
            name: self.name.clone(),
        }
    }
}

async fn repo_page(gh: &Octocrab, route: &str, page: usize) -> octocrab::Result<RepoPage> {
    let query = [("per_page", PER_PAGE), ("page", page)];
    gh.get(route, Some(&query)).await
}

#[derive(Deserialize)]
struct Account {
    id: i64,
    login: String,
}

/// A repository that both the user and the GitHub App can access.
pub struct UserRepo {
    pub repo: Repo,
    pub installation_id: i64,
    /// The user's own right on GitHub, not the App's.
    pub admin: bool,
    pub has_pages: bool,
}

pub struct UserAccess {
    /// GitHub's id of the user.
    pub user_id: i64,
    /// Whether the user can see any installation of the App.
    pub installed: bool,
    pub repos: Vec<UserRepo>,
}

/// Exchanges an OAuth code for a token and lists what its user can access. The
/// token is dropped afterwards. The code must come with a verified state.
pub async fn user_access(cfg: &Config, code: &str) -> Result<UserAccess> {
    #[derive(Deserialize)]
    struct Token {
        access_token: Option<String>,
        error: Option<String>,
    }
    #[derive(Deserialize)]
    struct Installations {
        installations: Vec<Installation>,
    }
    #[derive(Deserialize)]
    struct Installation {
        id: i64,
        app_id: u64,
        suspended_at: Option<String>,
    }

    let app = &cfg.github_app;
    let web = builder(&cfg.github_web_url)?
        .add_header(ACCEPT, "application/json".to_string())
        .build()
        .context("building GitHub web client")?;
    let body = json!({
        "client_id": app.client_id,
        "client_secret": app.client_secret,
        "code": code,
    });
    let token: Token = web
        .post("/login/oauth/access_token", Some(&body))
        .await
        .context("exchanging the OAuth code")?;
    // GitHub answers 200 to a bad code too.
    let Some(access_token) = token.access_token else {
        bail!(
            "GitHub refused the OAuth code: {}",
            token.error.unwrap_or_default()
        );
    };

    let gh = builder(&cfg.github_api_url)?
        .personal_token(access_token)
        .build()
        .context("building GitHub user client")?;
    let user: Account = gh
        .get("/user", None::<&()>)
        .await
        .context("reading the user's account")?;
    let Installations { installations } = gh
        .get("/user/installations", Some(&[("per_page", PER_PAGE)]))
        .await
        .context("listing the user's installations")?;
    let installations: Vec<_> = installations
        .into_iter()
        .filter(|i| i.app_id == app.id && i.suspended_at.is_none())
        .collect();
    let mut access = UserAccess {
        user_id: user.id,
        installed: !installations.is_empty(),
        repos: Vec::new(),
    };
    for installation in installations {
        let route = format!("/user/installations/{}/repositories", installation.id);
        for page in 1..=MAX_PAGES {
            let repos = match repo_page(&gh, &route, page).await {
                Ok(answer) => answer.repositories,
                // An organization may refuse, for example without a fresh SSO sign-in.
                // That must not get in the way of the user's other repositories.
                Err(e)
                    if matches!(
                        status(&e),
                        Some((StatusCode::FORBIDDEN | StatusCode::NOT_FOUND, _))
                    ) =>
                {
                    tracing::warn!(error = ?e, installation = installation.id,
                        "cannot list repositories of an installation");
                    break;
                }
                Err(e) => return Err(e).context("listing the user's repositories"),
            };
            access
                .repos
                .extend(repos.iter().filter(|r| !r.archived).map(|r| UserRepo {
                    repo: r.repo(),
                    installation_id: installation.id,
                    admin: r.permissions.admin,
                    has_pages: r.has_pages,
                }));
            if repos.len() < PER_PAGE {
                break;
            }
        }
    }
    Ok(access)
}

/// Looks for the space's repository among those the GitHub App can access. The
/// name may be new. `None` means that the App has lost access: it was uninstalled
/// or suspended, or the repository was deleted or taken out of the installation.
///
/// `None` disconnects the space, so it takes a definite answer from GitHub. Outages,
/// timeouts, rate limits and incomplete lists are errors.
pub async fn find_repo(cfg: &Config, space: &Membership) -> Result<Option<Repo>> {
    let installation = space.installation_id.context("space has no installation")?;
    let gh = installation_client(cfg, installation, None)?;
    let mut seen = 0;
    for page in 1..=MAX_PAGES {
        match repo_page(&gh, "/installation/repositories", page).await {
            Ok(answer) => {
                let repos = answer.repositories;
                if let Some(r) = repos.iter().find(|r| Some(r.id) == space.repo_id) {
                    return Ok(Some(r.repo()));
                }
                seen += repos.len();
                if seen >= answer.total_count {
                    return Ok(None);
                }
                if repos.is_empty() {
                    bail!("GitHub returned an incomplete list of repositories");
                }
            }
            Err(e) => {
                return match status(&e) {
                    Some((StatusCode::NOT_FOUND, _)) => Ok(None),
                    Some((StatusCode::FORBIDDEN, m)) if m.contains("suspended") => Ok(None),
                    _ => Err(e).context("listing the installation's repositories"),
                };
            }
        }
    }
    bail!("too many repositories in the installation")
}

/// Whether the space's owner still administers its repository. Needs no permission
/// of the App besides Metadata, which every App has.
///
/// `false` disconnects the space, so it takes a definite answer from GitHub:
/// another role, or no such account. Everything else is an error.
pub async fn owner_is_admin(gh: &Octocrab, space: &Membership) -> Result<bool> {
    #[derive(Deserialize)]
    struct Answer {
        /// `admin`, `write`, `read` or `none`; other roles are mapped to these.
        permission: String,
        user: Option<Account>,
    }
    let id = space.owner_github_id.context("space has no GitHub owner")?;
    // The next request wants a login, and logins change.
    let owner: Result<Account, _> = gh.get(format!("/user/{id}"), None::<&()>).await;
    let login = match owner {
        Ok(owner) => owner.login,
        Err(e) if matches!(status(&e), Some((StatusCode::NOT_FOUND, _))) => return Ok(false),
        Err(e) => return Err(e).context("looking for the owner's GitHub account"),
    };
    let (owner, repo) = (&space.github_owner, &space.github_repo);
    let route = format!("/repos/{owner}/{repo}/collaborators/{login}/permission");
    let answer: Answer = gh
        .get(route, None::<&()>)
        .await
        .context("checking the owner's rights")?;
    if answer.user.map(|u| u.id) != Some(id) {
        bail!("GitHub answered about another account");
    }
    Ok(answer.permission == "admin")
}

/// A repository that may have nothing to do with the bot.
pub struct AnyRepo {
    pub repo: Repo,
    pub owner_id: i64,
    pub owner_is_organization: bool,
    pub has_pages: bool,
}

/// Asks GitHub about a repository by its name. `None`: there is no such repository, or
/// it is private and the App is not installed there.
pub async fn look_up_repo(cfg: &Config, owner: &str, name: &str) -> Result<Option<AnyRepo>> {
    #[derive(Deserialize)]
    struct Installation {
        id: i64,
    }
    async fn get(gh: &Octocrab, route: &str) -> octocrab::Result<AnyRepo> {
        let r: RepoResponse = gh.get(route, None::<&()>).await?;
        Ok(AnyRepo {
            repo: r.repo(),
            owner_id: r.owner.id,
            owner_is_organization: r.owner.kind == "Organization",
            has_pages: r.has_pages,
        })
    }
    let route = format!("/repos/{owner}/{name}");

    // As the App, which also sees private repositories. It stays installed after the
    // owner has deleted their data from the bot.
    let as_app = async {
        let app = &cfg.github_app;
        let gh = builder(&cfg.github_api_url)?
            .app(app.id.into(), app.private_key.clone())
            .build()?;
        let installation: Installation =
            gh.get(format!("{route}/installation"), None::<&()>).await?;
        let gh = installation_client(cfg, installation.id, None)?;
        Ok::<_, anyhow::Error>(get(&gh, &route).await?)
    };
    let refusal = match as_app.await {
        Ok(repo) => return Ok(Some(repo)),
        Err(e) => e,
    };
    // Not installed, or suspended: a public repository can be read without a token.
    // GitHub allows few such requests.
    let gh = builder(&cfg.github_api_url)?.build()?;
    match get(&gh, &route).await {
        Ok(repo) => Ok(Some(repo)),
        Err(e) if matches!(status(&e), Some((StatusCode::NOT_FOUND, _))) => {
            let refusal_status = refusal.downcast_ref().and_then(status);
            match refusal_status {
                Some((StatusCode::NOT_FOUND, _)) => Ok(None),
                // The App may know more, but could not ask.
                _ => Err(refusal).context("looking for a repository as the App"),
            }
        }
        Err(e) => Err(e).context("looking for a repository"),
    }
}

/// Whether the bot could publish to a repository.
#[derive(Debug, PartialEq)]
pub enum PagesCheck {
    /// The address of the site, without a trailing slash.
    Ready(String),
    /// Pages is off, or deploys from a branch instead of GitHub Actions.
    NoPages,
    /// The deploy workflow from the template is missing on `main`.
    NoWorkflow,
}

pub async fn check_pages(gh: &Octocrab, repo: &Repo) -> Result<PagesCheck> {
    #[derive(Deserialize)]
    struct Pages {
        html_url: Option<String>,
        build_type: Option<String>,
    }
    let base = format!("/repos/{}/{}", repo.owner, repo.name);
    let pages: Result<Pages, _> = gh.get(format!("{base}/pages"), None::<&()>).await;
    let url = match pages {
        Ok(Pages {
            html_url: Some(url),
            build_type: Some(kind),
        }) if kind == "workflow" => url,
        Ok(_) => return Ok(PagesCheck::NoPages),
        Err(e) if matches!(status(&e), Some((StatusCode::NOT_FOUND, _))) => {
            return Ok(PagesCheck::NoPages)
        }
        Err(e) => return Err(e).context("reading Pages settings"),
    };
    let workflow: Result<serde_json::Value, _> = gh
        .get(
            format!("{base}/contents/{WORKFLOW}"),
            Some(&[("ref", BASE_BRANCH)]),
        )
        .await;
    match workflow {
        Ok(_) => Ok(PagesCheck::Ready(url.trim_end_matches('/').to_string())),
        Err(e) if matches!(status(&e), Some((StatusCode::NOT_FOUND, _))) => {
            Ok(PagesCheck::NoWorkflow)
        }
        Err(e) => Err(e).context("looking for the Pages workflow"),
    }
}

/// Who can see the files of a space's repository.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RepoVisibility {
    Public,
    Private,
    /// GitHub did not answer.
    Unknown,
}

/// Asks GitHub whether the space's repository is private. Never fails: this is
/// only used for a warning, so errors are logged and reported as `Unknown`.
pub async fn repo_visibility(gh: &Octocrab, space: &Membership) -> RepoVisibility {
    #[derive(Deserialize)]
    struct Repo {
        private: bool,
    }
    let route = format!("/repos/{}/{}", space.github_owner, space.github_repo);
    match gh.get::<Repo, _, _>(route, None::<&()>).await {
        Ok(Repo { private: true }) => RepoVisibility::Private,
        Ok(Repo { private: false }) => RepoVisibility::Public,
        Err(e) => {
            tracing::warn!(error = ?e, "failed to check repository visibility");
            RepoVisibility::Unknown
        }
    }
}

/// Paths of all files under `dir` on `main`; empty if there is no such directory.
pub async fn files_under(gh: &Octocrab, space: &Membership, dir: &str) -> Result<Vec<String>> {
    let repo = format!("/repos/{}/{}", space.github_owner, space.github_repo);
    files_at(gh, &repo, BASE_BRANCH, dir).await
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<TreeEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct TreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    sha: String,
    #[serde(default)]
    size: u64,
}

async fn tree(gh: &Octocrab, repo: &str, git_ref: &str) -> Result<Tree> {
    gh.get(
        format!("{repo}/git/trees/{git_ref}"),
        Some(&[("recursive", "1")]),
    )
    .await
    .context("listing repository files")
}

/// A `meta.json` in the repository.
#[derive(Clone, Debug, PartialEq)]
pub struct MetaFile {
    pub sha: String,
    pub size: u64,
}

/// Folders with an `index.html` right inside `pages/` and `p/`: repository path →
/// its `meta.json`.
pub struct RepoPages {
    pub pages: BTreeMap<String, Option<MetaFile>>,
    /// False if GitHub has not listed all files: something may be missing.
    pub complete: bool,
}

/// Reads which pages `main` has. The names of the folders can be anything.
pub async fn repo_pages(gh: &Octocrab, space: &Membership) -> Result<RepoPages> {
    let repo = format!("/repos/{}/{}", space.github_owner, space.github_repo);
    let tree = tree(gh, &repo, BASE_BRANCH).await?;
    let (mut pages, mut metas) = (BTreeMap::new(), BTreeMap::new());
    for e in tree.tree {
        // The site generator skips symlinks.
        if e.kind != "blob" || e.mode == "120000" {
            continue;
        }
        let parts: Vec<_> = e.path.split('/').collect();
        let &[kind @ ("pages" | "p"), name, file] = &parts[..] else {
            continue;
        };
        let path = format!("{kind}/{name}");
        match file {
            "index.html" => {
                pages.insert(path, None);
            }
            "meta.json" => {
                let (sha, size) = (e.sha, e.size);
                metas.insert(path, MetaFile { sha, size });
            }
            _ => {}
        }
    }
    for (path, meta) in &mut pages {
        *meta = metas.remove(path);
    }
    Ok(RepoPages {
        pages,
        complete: !tree.truncated,
    })
}

/// Reads and parses a `meta.json`. `None` if it is broken.
pub async fn read_meta(gh: &Octocrab, space: &Membership, sha: &str) -> Result<Option<site::Meta>> {
    let text = read_blob(gh, space, sha).await;
    let text = text.context("reading meta.json")?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The workflow that builds the site of a space.
pub const WORKFLOW: &str = ".github/workflows/pages.yml";
/// Neither of these files has a reason to be longer.
const SITE_FILE_MAX_BYTES: u64 = 64 * 1024;

pub struct SiteFile {
    pub sha: String,
    /// `None` if it is too long or not UTF-8.
    pub text: Option<String>,
}

/// `site.json`, if there is one, and the text of the workflow, if it can be read.
pub async fn site_files(
    gh: &Octocrab,
    space: &Membership,
) -> Result<(Option<SiteFile>, Option<String>)> {
    let repo = format!("/repos/{}/{}", space.github_owner, space.github_repo);
    let tree = tree(gh, &repo, BASE_BRANCH).await?;
    let find = |path: &str| {
        tree.tree
            .iter()
            .find(|e| e.path == path && e.kind == "blob")
    };
    let site = match find("site.json") {
        Some(e) if e.size <= SITE_FILE_MAX_BYTES => Some(SiteFile {
            sha: e.sha.clone(),
            text: read_blob(gh, space, &e.sha)
                .await
                .context("reading site.json")?,
        }),
        Some(e) => Some(SiteFile {
            sha: e.sha.clone(),
            text: None,
        }),
        None if tree.truncated => bail!("repository file list is truncated by GitHub"),
        None => None,
    };
    let workflow = match find(WORKFLOW) {
        Some(e) if e.size <= SITE_FILE_MAX_BYTES => read_blob(gh, space, &e.sha)
            .await
            .context("reading the workflow")?,
        _ => None,
    };
    Ok((site, workflow))
}

/// The text of a file by its git hash; `None` if it is not UTF-8.
async fn read_blob(gh: &Octocrab, space: &Membership, sha: &str) -> Result<Option<String>> {
    let (owner, repo) = (&space.github_owner, &space.github_repo);
    let raw = HeaderValue::from_static("application/vnd.github.raw+json");
    let headers = HeaderMap::from_iter([(ACCEPT, raw)]);
    let route = format!("/repos/{owner}/{repo}/git/blobs/{sha}");
    let response = gh._get_with_headers(route, Some(headers)).await;
    let response = octocrab::map_github_error(response?).await?;
    match gh.body_to_string(response).await {
        Ok(text) => Ok(Some(text)),
        Err(octocrab::Error::InvalidUtf8 { .. }) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The same as `files_under` for any branch or commit. An error never looks like an empty answer.
async fn files_at(gh: &Octocrab, repo: &str, git_ref: &str, dir: &str) -> Result<Vec<String>> {
    let tree = tree(gh, repo, git_ref).await?;
    if tree.truncated {
        bail!("repository file list is truncated by GitHub");
    }
    let prefix = format!("{dir}/");
    Ok(tree
        .tree
        .into_iter()
        .filter(|e| e.kind == "blob" && e.path.starts_with(&prefix))
        .map(|e| e.path)
        .collect())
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
    /// A directory that must not exist yet; otherwise the error is `AddressTaken`.
    pub new_dir: Option<&'a str>,
    /// A page that must still be there; otherwise the error is `PageGone`.
    pub existing_dir: Option<&'a str>,
    /// A file that must still be as it was when it was read.
    pub unchanged: Option<Unchanged<'a>>,
}

pub struct Unchanged<'a> {
    pub path: &'a str,
    /// `None` if there was no such file.
    pub sha: Option<&'a str>,
}

/// The page to replace is not in the repository anymore.
#[derive(Debug)]
pub struct PageGone;

impl std::fmt::Display for PageGone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the page to replace is gone")
    }
}

impl std::error::Error for PageGone {}

/// The repository already has files where a new page was going to be.
#[derive(Debug)]
pub struct AddressTaken;

impl std::fmt::Display for AddressTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the repository already has files at this address")
    }
}

impl std::error::Error for AddressTaken {}

pub struct Merged {
    pub pr_number: u64,
    pub merge_sha: String,
    /// Written files: path → git hash.
    pub blobs: HashMap<String, String>,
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
    // Checked on the very commit that ours is based on. If somebody adds the same
    // files after it, the merge is a conflict and fails.
    if let Some(dir) = c.new_dir {
        if !files_at(gh, &repo, &head.object.sha, dir).await?.is_empty() {
            return Err(AddressTaken.into());
        }
    }
    if let Some(dir) = c.existing_dir {
        let index = format!("{dir}/index.html");
        if !files_at(gh, &repo, &head.object.sha, dir)
            .await?
            .contains(&index)
        {
            return Err(PageGone.into());
        }
    }
    if let Some(file) = &c.unchanged {
        let tree = tree(gh, &repo, &head.object.sha).await?;
        let now = tree.tree.iter().find(|e| e.path == file.path);
        if now.map(|e| e.sha.as_str()) != file.sha {
            bail!("{} has changed since it was read", file.path);
        }
    }
    let head_commit: CommitResponse = gh
        .get(
            format!("{repo}/git/commits/{}", head.object.sha),
            None::<&()>,
        )
        .await
        .context("reading main commit")?;

    let (mut tree, mut blobs) = (Vec::new(), HashMap::new());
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
                blobs.insert(file.path.clone(), blob.sha.clone());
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
        blobs,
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
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use axum::extract::{Request, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::Json;
    use serde_json::Value;

    pub type Log = Arc<Mutex<Vec<(String, String, Value)>>>;

    /// Fake GitHub API: records every request and answers like GitHub does.
    /// `merge_fails` makes the merge endpoint answer 405 every time.
    pub async fn fake_github(merge_fails: bool) -> (Octocrab, Log) {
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
                ("GET", "/repos/o/r") => ok(json!({ "private": false })),
                ("GET", "/repos/o/private") => ok(json!({ "private": true })),
                ("GET", "/repos/o/r/git/trees/main" | "/repos/o/r/git/trees/head") => ok(json!({
                    "truncated": false,
                    "tree": [
                        { "path": "pages/x", "type": "tree" },
                        { "path": "pages/x/index.html", "type": "blob" },
                        { "path": "pages/x/meta.json", "type": "blob" },
                        { "path": "pages/x/img/a.svg", "type": "blob" },
                        { "path": "pages/xy/index.html", "type": "blob" },
                        { "path": "p/x/index.html", "type": "blob" },
                        { "path": "pages/link/index.html", "type": "blob", "mode": "120000" },
                    ]
                })),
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
            new_dir: None,
            existing_dir: None,
            unchanged: None,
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

    pub fn calls(log: &Log) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect()
    }

    pub fn body_of(log: &Log, call: &str) -> Value {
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
    async fn a_new_page_never_replaces_files() {
        for (dir, taken) in [("pages/x", true), ("pages/new", false)] {
            let (gh, log) = fake_github(false).await;
            let mut change = change();
            change.new_dir = Some(dir);
            let result = commit_via_pr(&gh, &change).await;
            let error = result.err();
            assert_eq!(
                error.is_some_and(|e| e.downcast_ref::<AddressTaken>().is_some()),
                taken
            );
            let written = calls(&log).iter().any(|c| !c.starts_with("GET"));
            assert_eq!(written, !taken, "{dir}");
        }
        // Without an answer nothing is written either.
        let (gh, log) = fake_github(false).await;
        let mut change = change();
        change.repo = "missing";
        change.new_dir = Some("pages/new");
        assert!(commit_via_pr(&gh, &change).await.is_err());
        assert!(calls(&log).iter().all(|c| c.starts_with("GET")));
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

    pub fn space(owner: &str, repo: &str) -> Membership {
        Membership {
            space_id: uuid::Uuid::nil(),
            role: "owner".into(),
            owner_tg_id: 1,
            github_owner: owner.into(),
            github_repo: repo.into(),
            repo_id: None,
            installation_id: None,
            disconnected: false,
            owner_github_id: None,
            blocked: false,
            admin_checked: true,
            pages_base_url: "https://o.github.io/r".into(),
        }
    }

    #[tokio::test]
    async fn pages_of_a_repository() {
        let (gh, _) = fake_github(false).await;
        let repo = repo_pages(&gh, &space("o", "r")).await.unwrap();
        assert!(repo.complete);
        let paths: Vec<_> = repo.pages.keys().map(String::as_str).collect();
        // Neither a symlink, nor a folder inside a page.
        assert_eq!(paths, ["p/x", "pages/x", "pages/xy"]);
        assert!(repo.pages["pages/x"].is_some() && repo.pages["pages/xy"].is_none());
    }

    #[tokio::test]
    async fn repository_visibility() {
        let (gh, _) = fake_github(false).await;
        for (repo, expected) in [
            ("r", RepoVisibility::Public),
            ("private", RepoVisibility::Private),
            ("missing", RepoVisibility::Unknown),
        ] {
            assert_eq!(repo_visibility(&gh, &space("o", repo)).await, expected);
        }
    }

    #[tokio::test]
    async fn lists_only_files_of_the_page() {
        let (gh, _) = fake_github(false).await;
        let space = space("o", "r");
        assert_eq!(
            files_under(&gh, &space, "pages/x").await.unwrap(),
            [
                "pages/x/index.html",
                "pages/x/meta.json",
                "pages/x/img/a.svg"
            ]
        );
        assert!(files_under(&gh, &space, "pages/gone")
            .await
            .unwrap()
            .is_empty());
        assert!(files_under(&gh, &self::space("o", "missing"), "pages/x")
            .await
            .is_err());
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
            new_dir: None,
            existing_dir: None,
            unchanged: None,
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
