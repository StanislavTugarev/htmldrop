//! End-to-end test: two people use the bot through its real dispatcher, with
//! in-memory Telegram, GitHub and Pages on one local server.
//!
//! Like the database tests, it runs only when `TEST_DATABASE_URL` is set.

mod connect;
mod first_steps;
mod languages;
mod limits;
mod sync;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use sqlx::PgPool;
use teloxide::prelude::*;
use teloxide::types::ParseMode;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::{tests::test_config, BotMode, Config, Webhook};
use crate::db::{self, tests::*};
use crate::deploy;
use crate::telegram::{self, App};

/// Repository files: path → content.
type Files = BTreeMap<String, String>;

#[derive(Default)]
struct Fake {
    // Telegram
    updates: Vec<Value>,
    next_id: i64,
    uploads: HashMap<String, String>,
    /// Per chat: messages currently shown, id → (text, keyboard).
    chats: HashMap<i64, BTreeMap<i64, (String, Value)>>,
    /// Per chat: every text ever sent, edited in, or shown as an alert.
    log: HashMap<i64, Vec<String>>,
    /// Per chat: the first line of its own menu, "/command description".
    menus: HashMap<i64, String>,
    /// Requests about the menu of one chat.
    menu_requests: usize,
    /// Telegram refuses them.
    menus_broken: bool,
    /// (url, secret) of the registered webhook.
    webhook: Option<(String, String)>,
    // GitHub
    /// By hash.
    blobs: HashMap<String, String>,
    trees: Vec<Files>,
    commits: Vec<usize>,
    branches: HashMap<String, usize>,
    pulls: Vec<(String, String)>,
    /// Repositories by id. They share the files above.
    repos: BTreeMap<u64, FakeRepo>,
    /// Where each pull request was opened: "owner/name".
    pull_repos: Vec<String>,
    /// Installations of the App: id → repositories.
    installations: BTreeMap<u64, Vec<u64>>,
    /// OAuth codes that were not used yet → GitHub user.
    codes: HashMap<String, String>,
    /// Users who have changed their login: name → login. Without a login the account
    /// is deleted.
    logins: HashMap<&'static str, Option<&'static str>>,
    /// Requests about somebody's rights in a repository.
    rights_checked: usize,
    /// Requests without a token.
    anonymous: usize,
    // Pages
    site: Files,
    deploys_broken: bool,
    slow_merges: bool,
    /// Asking about somebody's rights takes a while.
    slow_rights: bool,
    /// What GitHub answers to every request about files and installations.
    github_failure: Option<(StatusCode, &'static str)>,
    /// GitHub does not list all files.
    truncated_trees: bool,
    /// GitHub fails to list files.
    trees_broken: bool,
    /// How many times all files of `main` were listed.
    trees_read: usize,
    /// Requests for files, one by one.
    blobs_read: usize,
    /// Somebody else writes this to `site.json` when the bot is about to commit.
    late_site_json: Option<&'static str>,
    /// What GitHub answers instead of a file with this text in it.
    blob_failures: Vec<(&'static str, StatusCode)>,
    /// The App is uninstalled as soon as somebody asks for a file.
    lost_while_reading: Option<StatusCode>,
    /// After so many requests for files GitHub becomes slow, but answers.
    blobs_slow_after: Option<usize>,
    /// GitHub says that there are more repositories than it lists.
    incomplete_lists: bool,
}

struct FakeRepo {
    owner: String,
    name: String,
    admins: Vec<&'static str>,
    /// `build_type` of Pages, if it is on.
    pages: Option<&'static str>,
    workflow: bool,
}

#[derive(Clone)]
struct World(Arc<Mutex<Fake>>);

impl World {
    fn lock(&self) -> MutexGuard<'_, Fake> {
        self.0.lock().unwrap()
    }
}

async fn serve(
    State(w): State<World>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let json_body = serde_json::from_slice(&body)
        .unwrap_or_else(|_| multipart_fields(&String::from_utf8_lossy(&body)));
    if let Some(page) = path.strip_prefix("/site/") {
        return w.lock().serve_page(page.trim_end_matches('/'));
    }
    let token = headers.get("authorization").and_then(|v| v.to_str().ok());
    let token = token.and_then(|v| v.split_once(' ')).map_or("", |(_, t)| t);
    if path == "/user"
        || ["/app/", "/installation/", "/user/", "/login/"]
            .iter()
            .any(|p| path.starts_with(p))
    {
        let mut w = w.lock();
        if let (Some((status, text)), false) = (w.github_failure, path.starts_with("/login/")) {
            return github_error(status, text);
        }
        return w.github_app(&path, token, &json_body);
    }
    if let Some(route) = path.strip_prefix("/repos/") {
        if let Some((status, text)) = w.lock().github_failure {
            return github_error(status, text);
        }
        if route.contains("/collaborators/") && w.lock().slow_rights {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if route.contains("/git/blobs/") {
            let mut w = w.lock();
            if let Some(status) = w.lost_while_reading {
                w.installations.clear();
                return github_error(status, "Gone");
            }
        }
        let host = headers.get("host").unwrap().to_str().unwrap();
        if let Some(answer) = w.lock().app_repo(&method, route, token, host) {
            return answer;
        }
        // Skip owner and repository.
        let route = route.splitn(3, '/').nth(2).unwrap_or("");
        if route.ends_with("/merge") && w.lock().slow_merges {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let slow = {
            let w = w.lock();
            w.blobs_slow_after.is_some_and(|n| w.blobs_read >= n)
        };
        if slow && method == Method::GET && route.starts_with("git/blobs/") {
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        return w.lock().github(&method, route, &json_body);
    }
    if let Some(file) = path.strip_prefix("/file/bot1:TEST/") {
        return w.lock().uploads[file].clone().into_response();
    }
    let api_method = path.rsplit('/').next().unwrap();
    if api_method == "GetUpdates" && w.lock().updates.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if api_method.ends_with("MyCommands") && w.lock().menus_broken {
        w.lock().menu_requests += 1;
        let refusal = "Bad Request: chat not found";
        return Json(json!({ "ok": false, "error_code": 400, "description": refusal }))
            .into_response();
    }
    let result = w.lock().telegram(api_method, &json_body);
    Json(json!({ "ok": true, "result": result })).into_response()
}

/// Fields of a multipart form, which teloxide uses for `setWebhook`.
fn multipart_fields(body: &str) -> Value {
    let fields = body.split("name=\"").skip(1).filter_map(|part| {
        let (name, rest) = part.split_once('"')?;
        let value = rest.split_once("\r\n\r\n")?.1.split("\r\n--").next()?;
        Some((name.to_string(), Value::from(value)))
    });
    Value::Object(fields.collect())
}

impl Fake {
    fn id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    fn telegram(&mut self, method: &str, body: &Value) -> Value {
        let chat = body["chat_id"].as_i64().unwrap_or(0);
        let text = body["text"].as_str().unwrap_or("").to_string();
        match method {
            "GetMe" => json!({
                "id": 1, "is_bot": true, "first_name": "Bot", "username": "htmldrop_bot",
                "can_join_groups": false, "can_read_all_group_messages": false,
                "supports_inline_queries": false, "can_connect_to_business": false,
                "has_main_web_app": false,
            }),
            "GetUpdates" => Value::Array(std::mem::take(&mut self.updates)),
            "GetFile" => {
                let id = body["file_id"].as_str().unwrap();
                let size = self.uploads[id].len();
                json!({ "file_id": id, "file_unique_id": id, "file_size": size, "file_path": id })
            }
            "SendMessage" | "EditMessageText" => {
                let id = match body["message_id"].as_i64() {
                    Some(id) => id,
                    None => self.id(),
                };
                let keyboard = body["reply_markup"]["inline_keyboard"].clone();
                self.log.entry(chat).or_default().push(text.clone());
                let shown = self.chats.entry(chat).or_default();
                shown.insert(id, (text, keyboard));
                message(chat, id)
            }
            "EditMessageReplyMarkup" => {
                let id = body["message_id"].as_i64().unwrap();
                let shown = self.chats.entry(chat).or_default().get_mut(&id).unwrap();
                shown.1 = body["reply_markup"]["inline_keyboard"].clone();
                message(chat, id)
            }
            "DeleteMessage" => {
                let id = body["message_id"].as_i64().unwrap();
                self.chats.entry(chat).or_default().remove(&id);
                json!(true)
            }
            "AnswerCallbackQuery" => {
                // Callback ids are "<chat>:<n>", see `Person::press`.
                let query = body["callback_query_id"].as_str().unwrap();
                let chat = query.split_once(':').unwrap().0.parse().unwrap();
                if !text.is_empty() {
                    self.log.entry(chat).or_default().push(text);
                }
                json!(true)
            }
            "GetWebhookInfo" => {
                json!({ "url": "", "has_custom_certificate": false, "pending_update_count": 0 })
            }
            "SetMyCommands" | "DeleteMyCommands" => {
                // The common menus are set in `main`, which the tests do not run.
                assert_eq!(body["scope"]["type"], "chat", "{body}");
                assert!(body["language_code"].is_null(), "{body}");
                let chat = body["scope"]["chat_id"].as_i64().unwrap();
                self.menu_requests += 1;
                if method == "DeleteMyCommands" {
                    self.menus.remove(&chat);
                } else {
                    let field = |k: &str| body["commands"][0][k].as_str().unwrap().to_string();
                    let first = format!("/{} {}", field("command"), field("description"));
                    self.menus.insert(chat, first);
                }
                json!(true)
            }
            "SetWebhook" => {
                let field = |k: &str| body[k].as_str().unwrap().to_string();
                self.webhook = Some((field("url"), field("secret_token")));
                json!(true)
            }
            "DeleteWebhook" => {
                self.webhook = None;
                json!(true)
            }
            other => panic!("unexpected Telegram method {other}"),
        }
    }

    /// Endpoints about the App itself, its installations and OAuth.
    fn github_app(&mut self, path: &str, token: &str, body: &Value) -> Response {
        let not_found = || github_error(StatusCode::NOT_FOUND, "Not Found");
        let list = |w: &Fake, ids: &[u64], user: Option<&str>| {
            let repos: Vec<_> = ids
                .iter()
                .map(|id| w.repos[id].describe(*id, user))
                .collect();
            let total = repos.len() + usize::from(w.incomplete_lists);
            Json(json!({ "total_count": total, "repositories": repos })).into_response()
        };
        let parts: Vec<_> = path.trim_matches('/').split('/').collect();
        match parts[..] {
            ["login", "oauth", "access_token"] => {
                assert_eq!(body["client_id"], "Iv1.test");
                assert_eq!(body["client_secret"], "app-secret");
                // A code works once, and errors come with status 200.
                match self.codes.remove(body["code"].as_str().unwrap()) {
                    Some(user) => Json(json!({ "access_token": format!("user-{user}") })),
                    None => Json(json!({ "error": "bad_verification_code" })),
                }
                .into_response()
            }
            ["app", "installations", id, "access_tokens"] => {
                assert_eq!(token.split('.').count(), 3, "a JWT is expected");
                let Some(repos) = self.installations.get(&id.parse().unwrap()) else {
                    return not_found();
                };
                let scope = match body["repository_ids"][0].as_u64() {
                    Some(repo) if !repos.contains(&repo) => {
                        return github_error(StatusCode::UNPROCESSABLE_ENTITY, "no such repository")
                    }
                    Some(repo) => repo.to_string(),
                    None => "all".to_string(),
                };
                Json(json!({ "token": format!("inst-{id}-{scope}"), "permissions": {} }))
                    .into_response()
            }
            ["installation", "repositories"] => {
                let id = token.split('-').nth(1).unwrap().parse().unwrap();
                list(self, &self.installations[&id], None)
            }
            ["user"] => {
                let user = token.strip_prefix("user-").unwrap();
                Json(json!({ "id": github_id(user), "login": user })).into_response()
            }
            ["user", id] if id != "installations" => {
                assert!(token.starts_with("inst-"));
                let id: i64 = id.parse().unwrap();
                let names = ["anna", "boss", "olga"];
                let user = names.into_iter().find(|n| github_id(n) == id).unwrap();
                match self.logins.get(user).copied().unwrap_or(Some(user)) {
                    Some(login) => Json(json!({ "id": id, "login": login })).into_response(),
                    None => not_found(),
                }
            }
            ["user", "installations"] => {
                let user = token.strip_prefix("user-").unwrap();
                // GitHub shows installations with something the user can access.
                let visible = self.installations.iter().filter(|(_, repos)| {
                    let mut repos = repos.iter().map(|id| &self.repos[id]);
                    repos.any(|r| r.admins.contains(&user) || r.name.contains("team"))
                });
                let visible: Vec<_> = visible
                    .map(|(id, _)| json!({ "id": id, "app_id": 7, "suspended_at": null }))
                    .collect();
                Json(json!({ "installations": visible })).into_response()
            }
            ["user", "installations", id, "repositories"] => {
                let user = token.strip_prefix("user-").unwrap();
                let first = self.installations[&id.parse().unwrap()][0];
                if self.repos[&first].owner == "sso" {
                    return github_error(StatusCode::FORBIDDEN, "Resource protected by SSO");
                }
                list(self, &self.installations[&id.parse().unwrap()], Some(user))
            }
            _ => panic!("unexpected GitHub request {path}"),
        }
    }

    /// Checks access to a repository of the App tests and answers what is different
    /// for each of them. `None`: go on with the shared files.
    fn app_repo(
        &mut self,
        method: &Method,
        route: &str,
        token: &str,
        host: &str,
    ) -> Option<Response> {
        let mut parts = route.splitn(3, '/');
        let (owner, name) = (parts.next().unwrap(), parts.next().unwrap());
        let route = parts.next().unwrap_or("");
        let repo = self
            .repos
            .iter()
            .find(|(_, r)| r.owner == owner && r.name == name);
        // The App looks for any repository, whether it is installed there or not.
        let known = repo.map(|(id, r)| (*id, r.describe(*id, None)));
        let answer = |found: Option<Value>| match found {
            Some(found) => Some(Json(found).into_response()),
            None => Some(github_error(StatusCode::NOT_FOUND, "Not Found")),
        };
        if route == "installation" {
            assert_eq!(token.split('.').count(), 3, "a JWT is expected");
            let mut all = self.installations.iter();
            let installation = known.and_then(|(id, _)| all.find(|(_, r)| r.contains(&id)));
            return answer(installation.map(|(id, _)| json!({ "id": id })));
        }
        if route.is_empty() && (token.is_empty() || token.ends_with("-all")) {
            self.anonymous += usize::from(token.is_empty());
            return answer(known.map(|(_, repo)| repo));
        }
        let Some((id, repo)) = repo else {
            return Some(github_error(
                StatusCode::MOVED_PERMANENTLY,
                "Moved Permanently",
            ));
        };
        let mut scope = token.strip_prefix("inst-").unwrap().split('-');
        let installation = scope.next().unwrap().parse().unwrap();
        assert_eq!(
            scope.next().unwrap(),
            id.to_string(),
            "token of another repository"
        );
        let installed = self.installations.get(&installation);
        assert!(installed.is_some_and(|repos| repos.contains(id)));
        let missing = || Some(github_error(StatusCode::NOT_FOUND, "Not Found"));
        match (method.as_str(), route) {
            ("GET", "pages") => match repo.pages {
                Some(kind) => {
                    let url = format!("http://{host}/site/");
                    Some(Json(json!({ "html_url": url, "build_type": kind })).into_response())
                }
                None => missing(),
            },
            ("GET", "contents/.github/workflows/pages.yml") => match repo.workflow {
                true => Some(Json(json!({ "type": "file" })).into_response()),
                false => missing(),
            },
            ("GET", r) if r.starts_with("collaborators/") => {
                let login = r.split('/').nth(1).unwrap();
                let renamed = self.logins.iter().find(|(_, l)| **l == Some(login));
                let user = renamed.map_or(login, |(user, _)| user);
                let role = match repo.admins.contains(&user) {
                    true => "admin",
                    false => "read",
                };
                let user = json!({ "id": github_id(user), "login": login });
                self.rights_checked += 1;
                Some(Json(json!({ "permission": role, "user": user })).into_response())
            }
            ("POST", "pulls") => {
                self.pull_repos.push(format!("{owner}/{name}"));
                None
            }
            _ => None,
        }
    }

    /// Someone commits a page by hand, or another bot does.
    fn add_page_behind_the_back(&mut self, slug: &str) {
        let tree = self.commits[self.branches["main"]];
        let path = format!("pages/{slug}/index.html");
        self.trees[tree].insert(path, "not from this bot".into());
    }

    /// Someone changes `main` by hand.
    fn main_mut(&mut self) -> &mut Files {
        let tree = self.commits[self.branches["main"]];
        &mut self.trees[tree]
    }

    fn main(&self) -> &Files {
        &self.trees[self.commits[self.branches["main"]]]
    }

    fn github(&mut self, method: &Method, route: &str, body: &Value) -> Response {
        // Object ids are indexes into the vectors above.
        let index = |v: &Value| v.as_str().unwrap().parse::<usize>().unwrap();
        let sha = |i: usize| json!({ "sha": i.to_string() });
        let answer = match (method.as_str(), route) {
            ("GET", "") => json!({ "private": false }),
            ("GET", "git/ref/heads/main") => {
                if let Some(text) = self.late_site_json.take() {
                    self.main_mut().insert("site.json".into(), text.into());
                }
                json!({ "object": sha(self.branches["main"]) })
            }
            ("GET", "git/trees/main") => {
                self.trees_read += 1;
                if self.trees_broken {
                    return github_error(StatusCode::BAD_GATEWAY, "Bad Gateway");
                }
                let tree: Vec<_> = self.main().iter().map(tree_entry).collect();
                json!({ "truncated": self.truncated_trees, "tree": tree })
            }
            ("GET", r) if r.starts_with("git/blobs/") => {
                self.blobs_read += 1;
                let mut files = self.main().values();
                let file = files.find(|f| blob_sha(f) == r["git/blobs/".len()..]);
                let file = file.unwrap().clone();
                let failure = self.blob_failures.iter().find(|(t, _)| file.contains(t));
                return match failure {
                    Some((_, status)) => github_error(*status, "No file"),
                    None => file.into_response(),
                };
            }
            ("GET", r) if r.starts_with("git/trees/") => {
                // By the commit, as a new page is checked.
                let commit: usize = r["git/trees/".len()..].parse().unwrap();
                let files = &self.trees[self.commits[commit]];
                let tree: Vec<_> = files.iter().map(tree_entry).collect();
                json!({ "truncated": false, "tree": tree })
            }
            ("GET", r) if r.starts_with("git/commits/") => {
                let commit: usize = r["git/commits/".len()..].parse().unwrap();
                json!({ "tree": sha(self.commits[commit]) })
            }
            ("POST", "git/blobs") => {
                let content = body["content"].as_str().unwrap();
                self.blobs.insert(blob_sha(content), content.into());
                json!({ "sha": blob_sha(content) })
            }
            ("POST", "git/trees") => {
                let mut files = self.trees[index(&body["base_tree"])].clone();
                for entry in body["tree"].as_array().unwrap() {
                    let path = entry["path"].as_str().unwrap();
                    if entry["sha"].is_null() {
                        // Like GitHub, refuse to delete what is not there.
                        if files.remove(path).is_none() {
                            return StatusCode::UNPROCESSABLE_ENTITY.into_response();
                        }
                    } else {
                        files.insert(
                            path.into(),
                            self.blobs[entry["sha"].as_str().unwrap()].clone(),
                        );
                    }
                }
                self.trees.push(files);
                sha(self.trees.len() - 1)
            }
            ("POST", "git/commits") => {
                self.commits.push(index(&body["tree"]));
                sha(self.commits.len() - 1)
            }
            ("POST", "git/refs") => {
                let name = body["ref"].as_str().unwrap();
                let name = name.strip_prefix("refs/heads/").unwrap();
                self.branches.insert(name.into(), index(&body["sha"]));
                json!({})
            }
            ("POST", "pulls") => {
                let field = |k: &str| body[k].as_str().unwrap().to_string();
                self.pulls.push((field("title"), field("head")));
                json!({ "number": self.pulls.len() })
            }
            ("PUT", r) if r.ends_with("/merge") => {
                let number: usize = r.split('/').nth(1).unwrap().parse().unwrap();
                let head = self.branches[&self.pulls[number - 1].1];
                self.branches.insert("main".into(), head);
                self.deploy();
                json!({ "merged": true, "sha": head.to_string(), "message": "" })
            }
            ("DELETE", r) => {
                let name = r.strip_prefix("git/refs/heads/").unwrap();
                self.branches.remove(name).unwrap();
                return StatusCode::NO_CONTENT.into_response();
            }
            other => panic!("unexpected GitHub request {other:?}"),
        };
        Json(answer).into_response()
    }

    /// The Pages workflow: puts `main` online unless deploys are broken.
    fn deploy(&mut self) {
        if !self.deploys_broken {
            self.site = self.main().clone();
        }
    }

    /// Someone re-runs the failed deploy.
    fn fix_deploys(&mut self) {
        self.deploys_broken = false;
        self.deploy();
    }

    fn serve_page(&self, dir: &str) -> Response {
        let page = self.site.iter().find(|(path, _)| {
            let repo_dir = path.strip_suffix("/index.html");
            repo_dir.and_then(site::site_dir).as_deref() == Some(dir)
        });
        match page {
            Some((_, html)) => html.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

impl FakeRepo {
    fn describe(&self, id: u64, user: Option<&str>) -> Value {
        json!({
            "id": id, "name": self.name,
            "owner": {
                "login": self.owner, "id": github_id(&self.owner),
                "type": if self.admins.contains(&&*self.owner) { "User" } else { "Organization" },
            },
            "archived": false, "has_pages": self.pages.is_some(),
            "permissions": { "admin": user.is_some_and(|u| self.admins.contains(&u)) },
        })
    }
}

fn blob_sha(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(content.as_bytes());
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn tree_entry((path, content): (&String, &String)) -> Value {
    json!({
        "path": path, "type": "blob", "mode": "100644",
        "sha": blob_sha(content), "size": content.len(),
    })
}

/// A stable id for a GitHub user of the tests.
fn github_id(user: &str) -> i64 {
    user.bytes()
        .fold(1, |id, b| id * 131 % 1_000_003 + i64::from(b))
}

fn github_error(status: StatusCode, message: &str) -> Response {
    let body = json!({ "message": message, "documentation_url": "" });
    (status, Json(body)).into_response()
}

fn message(chat: i64, id: i64) -> Value {
    json!({
        "message_id": id, "date": 0, "text": "x",
        "chat": { "id": chat, "type": "private", "first_name": "U" },
    })
}

/// Someone chatting with the bot; private chats have the user's id.
struct Person {
    id: i64,
    name: &'static str,
    username: Option<&'static str>,
    /// Of their Telegram.
    language: Option<&'static str>,
    world: World,
    /// How much of the chat log `expect` has already consumed.
    read: usize,
}

impl Person {
    fn new(name: &'static str, world: &World) -> Person {
        Person {
            id: unique_id(),
            name,
            username: None,
            language: None,
            world: world.clone(),
            read: 0,
        }
    }

    fn user(&self) -> Value {
        json!({
            "id": self.id, "is_bot": false, "first_name": self.name, "username": self.username,
            "language_code": self.language,
        })
    }

    fn send(&self, extra: Value) {
        let mut w = self.world.lock();
        let (update_id, message_id) = (w.id(), w.id());
        let mut m = message(self.id, message_id);
        let fields = m.as_object_mut().unwrap();
        fields.remove("text");
        fields.insert("from".into(), self.user());
        fields.extend(extra.as_object().unwrap().clone());
        w.updates
            .push(json!({ "update_id": update_id, "message": m }));
    }

    fn say(&self, text: &str) {
        self.send(json!({ "text": text }));
    }

    fn send_page(&self, title: &str, text: &str) {
        let html = format!("<!doctype html><html><head><title>{title}</title></head>{text}</html>");
        let (id, size) = {
            let mut w = self.world.lock();
            let id = format!("file{}", w.id());
            w.uploads.insert(id.clone(), html.clone());
            (id, html.len())
        };
        self.send(json!({ "document": {
            "file_id": id, "file_unique_id": id, "file_size": size,
            "file_name": "page.html", "mime_type": "text/html",
        }}));
    }

    /// The newest button with this label: (message id, callback data or URL).
    fn button(&self, label: &str) -> Option<(i64, String)> {
        let w = self.world.lock();
        let shown = w.chats.get(&self.id)?;
        shown.iter().rev().find_map(|(id, (_, keyboard))| {
            let mut buttons = keyboard
                .as_array()?
                .iter()
                .flat_map(|r| r.as_array().unwrap());
            let button = buttons.find(|b| b["text"] == label)?;
            let value = button.get("callback_data").or(button.get("url"))?;
            Some((*id, value.as_str()?.to_string()))
        })
    }

    fn press(&self, label: &str) {
        let (message_id, data) = self
            .button(label)
            .unwrap_or_else(|| panic!("{} has no button {label:?}", self.name));
        let mut w = self.world.lock();
        let (update_id, n) = (w.id(), w.id());
        w.updates
            .push(json!({ "update_id": update_id, "callback_query": {
                "id": format!("{}:{n}", self.id), "chat_instance": "1", "from": self.user(),
                "message": message(self.id, message_id), "data": data,
            }}));
    }

    /// Presses a button that this chat does not show, or that the bot never made.
    fn press_data(&self, data: &str) {
        let mut w = self.world.lock();
        let (update_id, n) = (w.id(), w.id());
        w.updates
            .push(json!({ "update_id": update_id, "callback_query": {
                "id": format!("{}:{n}", self.id), "chat_instance": "1", "from": self.user(),
                "message": message(self.id, 1), "data": data,
            }}));
    }

    /// Waits for the next text containing `part` in this chat and returns it.
    async fn expect(&mut self, part: &str) -> String {
        // 20 seconds: some answers take several requests to a silent GitHub, and the
        // machine may be busy.
        for _ in 0..2000 {
            let found = self.unread().iter().position(|t| t.contains(part));
            if let Some(i) = found {
                let text = self.unread()[i].clone();
                self.read += i + 1;
                return text;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "{} did not get {part:?}, only {:#?}",
            self.name,
            self.unread()
        );
    }

    fn unread(&self) -> Vec<String> {
        let w = self.world.lock();
        let log = w.log.get(&self.id).map_or(&[][..], |l| &l[..]);
        log[self.read..].to_vec()
    }
}

/// Connecting a repository starts a comparison in the background. Waits until it is
/// over, so that it does not meet what the test does next.
async fn compared(pool: &PgPool, owner: &Person) {
    for _ in 0..500 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM spaces
                            WHERE owner_tg_id = $1 AND installation_id <> $2
                              AND disconnected_at IS NULL
                              AND (next_sync_at IS NULL OR syncing_until IS NOT NULL))",
        )
        .bind(owner.id)
        .bind(FIRST_INSTALLATION as i64)
        .fetch_one(pool)
        .await
        .unwrap();
        if !waiting {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the comparison after connecting is not over");
}

fn database_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap()
}

/// A database for one test. Resuming needs it: it picks up the unfinished deploys
/// of every space, including those of other tests.
struct OwnDb {
    admin: PgPool,
    name: String,
    url: String,
    pool: PgPool,
}

impl OwnDb {
    async fn create() -> Option<OwnDb> {
        let admin = test_pool().await?;
        let name = format!("htmldrop_e2e_{}", uuid::Uuid::new_v4().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await
            .unwrap();
        let mut url: reqwest::Url = database_url().parse().unwrap();
        url.set_path(&name);
        let url = url.to_string();
        let pool = db::connect(&url).await.unwrap();
        Some(OwnDb {
            admin,
            name,
            url,
            pool,
        })
    }

    async fn drop(self) {
        self.pool.close().await;
        let sql = format!("DROP DATABASE {} WITH (FORCE)", self.name);
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.admin)
            .await
            .unwrap();
    }
}

fn webhook_mode(mut cfg: Config) -> Arc<Config> {
    cfg.bot_mode = BotMode::Webhook(Webhook {
        url: "https://bot.example/telegram".parse().unwrap(),
        secret: "s3cret".into(),
    });
    Arc::new(cfg)
}

/// The App's installation with the repository that `start_world` connects.
const FIRST_INSTALLATION: u64 = 900;

/// Starts the fake services and creates a space owned by Olga.
async fn start_world(pool: &PgPool) -> (World, Person, Config) {
    let world = World(Arc::default());
    {
        let mut w = world.lock();
        w.trees.push(Files::new());
        w.commits.push(0);
        w.branches.insert("main".into(), 0);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let router = axum::Router::new()
        .fallback(serve)
        .with_state(world.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let olga = Person::new("Olga", &world);
    let repo = db::Repo {
        id: unique_id(),
        owner: "test-owner".into(),
        name: format!("repo-{}", uuid::Uuid::new_v4()),
    };
    {
        let mut w = world.lock();
        let id = repo.id as u64;
        w.installations.insert(FIRST_INSTALLATION, vec![id]);
        let fake = connect::repo(&repo.owner, &repo.name, &["olga"]);
        w.repos.insert(id, fake);
    }
    let (who, site) = (person(olga.id), format!("{address}/site"));
    let installation = FIRST_INSTALLATION as i64;
    db::connect_space(pool, &who, github_id("olga"), &repo, installation, &site, 5)
        .await
        .unwrap();
    let mut cfg = test_config();
    cfg.github_web_url = address.clone();
    cfg.github_api_url = address;
    cfg.connects_per_hour = 100;
    (world, olga, cfg)
}

/// A running bot process. It has its own runtime, so that stopping it also kills
/// its background tasks, like the end of a real process.
struct Process {
    address: String,
    stop: Option<oneshot::Sender<()>>,
    running: JoinHandle<anyhow::Result<()>>,
    runtime: Option<Runtime>,
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Process {
    async fn start(database_url: &str, cfg: &Arc<Config>, resume: bool) -> Process {
        let runtime = Runtime::new().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let (bound, address) = oneshot::channel();
        let (database_url, cfg) = (database_url.to_string(), cfg.clone());
        let running = runtime.spawn(async move {
            let tcp = TcpListener::bind("127.0.0.1:0").await?;
            let address = format!("http://{}", tcp.local_addr()?);
            let bot = Bot::new("1:TEST")
                .set_api_url(cfg.github_api_url.parse()?)
                .parse_mode(ParseMode::Html);
            let app = App {
                db: db::connect(&database_url).await?,
                bot_username: "htmldrop_bot".into(),
                cfg,
                http: reqwest::Client::new(),
                busy: Arc::default(),
                followed: Arc::default(),
            };
            if resume {
                tokio::spawn(deploy::resume(bot.clone(), app.clone()));
            }
            bound.send(address).unwrap();
            let shutdown = async {
                stopped.await.ok();
            };
            telegram::run(bot, app, tcp, shutdown).await
        });
        let address = address.await.unwrap();
        // The port is open already, so this waits until requests are served.
        let health = reqwest::get(format!("{address}/health")).await.unwrap();
        assert_eq!(health.text().await.unwrap(), "ok");
        Process {
            address,
            stop: Some(stop),
            running,
            runtime: Some(runtime),
        }
    }

    async fn post(&self, update: &Value, secret: &str) -> StatusCode {
        reqwest::Client::new()
            .post(format!("{}/telegram", self.address))
            .header("X-Telegram-Bot-Api-Secret-Token", secret)
            .body(update.to_string())
            .send()
            .await
            .unwrap()
            .status()
    }

    /// Webhook mode: sends the queued updates the way Telegram does.
    async fn deliver(&self, world: &World) {
        let (updates, secret) = {
            let mut w = world.lock();
            let secret = w.webhook.clone().expect("webhook is registered").1;
            (std::mem::take(&mut w.updates), secret)
        };
        for update in updates {
            assert_eq!(self.post(&update, &secret).await, StatusCode::OK);
        }
    }

    /// Sends the shutdown signal and waits for a clean exit.
    async fn stop(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        (&mut self.running).await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_people_share_a_space() {
    let Some(pool) = test_pool().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&pool).await;
    let mut max = Person::new("Max", &world);
    // No resuming: the test database is shared with other tests.
    let bot = Process::start(&database_url(), &Arc::new(cfg), false).await;

    // Max is a stranger until he opens Olga's invite; the link works once.
    max.say("/list");
    max.expect("by invitation only").await;
    olga.say("/invite");
    let invite = olga.expect("start=inv_").await;
    let code = invite.rsplit("start=").next().unwrap();
    max.say(&format!("/start {code}"));
    max.expect("You were added").await;
    olga.expect("Max joined").await;
    max.say("/invite");
    max.expect("Only the space owner").await;

    // He uploads a page, fixes the slug and looks at both visibilities.
    max.send_page("Trip", "by Max");
    max.expect("/site/trip/").await;
    max.press("Change address");
    max.expect("Send a new address").await;
    max.say("p");
    max.expect("reserved").await;
    max.say("Shared Plan");
    max.expect("/site/shared-plan/").await;
    max.press("Make unlisted");
    max.expect("repository is public").await;
    max.press("Make listed");
    max.expect("/site/shared-plan/").await;
    max.press("Publish");
    max.expect("is online").await;
    olga.expect("Max published a page").await;
    let (_, url) = olga.button("Open").unwrap();
    let online = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(
        online.contains("by Max") && online.contains("noindex"),
        "{online}"
    );

    // Olga overwrites it, and it is still Max's page to update.
    olga.send_page("Shared Plan", "by Olga");
    olga.expect("Someone else's page").await;
    olga.press("Overwrite the page");
    olga.expect("is online").await;
    max.send_page("Shared Plan", "by Max again");
    max.expect("You already have a page").await;
    max.press("Update the page");
    max.expect("is online").await;
    olga.expect("Max updated a page").await;

    // Max can neither take Olga's address nor delete her page.
    olga.send_page("Rules", "by Olga");
    olga.expect("/site/rules/").await;
    olga.press("Publish");
    olga.expect("is online").await;
    max.send_page("Rules", "by Max");
    max.expect("taken by someone else's page").await;
    assert!(max.button("Publish").is_none() && max.button("Overwrite the page").is_none());
    max.press("Cancel");
    max.expect("was not published").await;
    max.say("/delete rules");
    max.expect("There is no page “rules”").await;
    max.say("/list");
    let list = max.expect("published by you").await;
    assert!(
        list.contains(": 1 page") && !list.contains("Rules"),
        "{list}"
    );

    // Olga takes Max's page down while deploys are broken: the bot must not
    // claim success until the page is really offline.
    world.lock().deploys_broken = true;
    olga.press("Take down");
    olga.expect("stays in the repository's git history").await;
    olga.press("Yes, delete");
    olga.expect("waiting for it to disappear").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(olga.unread(), Vec::<String>::new(), "claimed too early");
    assert_eq!(reqwest::get(&url).await.unwrap().status(), StatusCode::OK);
    world.lock().fix_deploys();
    olga.expect("no longer opens on the site").await;
    assert_eq!(
        reqwest::get(&url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    max.say("/list");
    max.expect("You have no pages").await;

    // Removed from the space, Max is a stranger again and the invite is spent.
    olga.say("/members");
    olga.expect("Max").await;
    olga.press("Remove Max");
    olga.expect("Remove Max from").await;
    olga.press("Yes, remove");
    olga.expect("Member removed").await;
    max.say("/list");
    max.expect("by invitation only").await;
    max.say(&format!("/start {code}"));
    max.expect("invite is not valid").await;

    assert!(!bot.running.is_finished(), "the bot keeps running");
    bot.stop().await;

    let w = world.lock();
    let titles: Vec<_> = w.pulls.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Publish: Trip",
            "Update: Shared Plan",
            "Update: Shared Plan",
            "Publish: Rules",
            "Delete: Shared Plan",
        ]
    );
    assert_eq!(w.branches.len(), 1, "merged branches are deleted");
    let files: Vec<_> = w.main().keys().collect();
    assert_eq!(files, ["pages/rules/index.html", "pages/rules/meta.json"]);
}

/// Webhook mode as on Cloud Run: instances come and go, and a new one finishes
/// what the previous one was waiting for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_bot_survives_restarts() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut max = Person::new("Max", &world);
    let cfg = webhook_mode(cfg);
    let first = Process::start(&db.url, &cfg, true).await;

    // Only Telegram knows the secret.
    for secret in ["wrong", "s3cre"] {
        let status = first.post(&json!({ "update_id": 1 }), secret).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{secret:?}");
    }
    olga.say("/invite");
    first.deliver(&world).await;
    let invite = olga.expect("start=inv_").await;
    max.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    first.deliver(&world).await;
    max.expect("You were added").await;
    olga.expect("Max joined").await;
    max.send_page("Trip", "by Max");
    first.deliver(&world).await;
    max.expect("/site/trip/").await;

    // Stopped in the middle of a merge, the bot finishes it. Nobody waits for
    // the deploy now, but Telegram still knows where to send updates.
    {
        let mut w = world.lock();
        w.slow_merges = true;
        w.deploys_broken = true;
    }
    max.press("Publish");
    first.deliver(&world).await;
    max.expect("Publishing").await;
    first.stop().await;
    assert!(world.lock().main().contains_key("pages/trip/index.html"));
    max.expect("waiting for GitHub Pages").await;
    let webhook = world.lock().webhook.clone();
    let expected = ("https://bot.example/telegram".into(), "s3cret".into());
    assert_eq!(webhook, Some(expected));

    // Two instances take over at once, as in a rollout; only one reports.
    let second = Process::start(&db.url, &cfg, true).await;
    let third = Process::start(&db.url, &cfg, true).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(max.unread(), Vec::<String>::new(), "claimed too early");
    world.lock().fix_deploys();
    max.expect("is online").await;
    olga.expect("Max published a page").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(max.unread(), Vec::<String>::new());
    assert_eq!(olga.unread(), Vec::<String>::new());
    second.stop().await;

    // A deletion is resumed too.
    world.lock().deploys_broken = true;
    olga.press("Take down");
    third.deliver(&world).await;
    olga.expect("stays in the repository's git history").await;
    olga.press("Yes, delete");
    third.deliver(&world).await;
    olga.expect("waiting for it to disappear").await;
    third.stop().await;
    let fourth = Process::start(&db.url, &cfg, true).await;
    world.lock().fix_deploys();
    olga.expect("no longer opens on the site").await;

    // The old instance merges a page when the new one is already running.
    world.lock().deploys_broken = true;
    olga.send_page("Rules", "by Olga");
    fourth.deliver(&world).await;
    olga.expect("/site/rules/").await;
    let fifth = Process::start(&db.url, &cfg, true).await;
    olga.press("Publish");
    fourth.deliver(&world).await;
    olga.expect("waiting for GitHub Pages").await;
    fourth.stop().await;
    world.lock().fix_deploys();
    olga.expect("is online").await;
    fifth.stop().await;

    db.drop().await;
}

/// The bot was asleep for longer than it waits for a deploy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_deploys_are_settled_at_startup() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let cfg = webhook_mode(cfg);
    let bot = Process::start(&db.url, &cfg, true).await;

    // Nothing gets deployed, and nothing is reported before the bot stops.
    world.lock().deploys_broken = true;
    let pages = [
        ("Online", "1", "Publish"),
        ("Twice", "1", "Publish"),
        ("Twice", "2", "Update the page"),
        ("Removed", "1", "Publish"),
        ("Forgotten", "1", "Publish"),
        ("Stuck", "1", "Publish"),
    ];
    for (title, text, button) in pages {
        olga.send_page(title, text);
        bot.deliver(&world).await;
        olga.expect("Address:").await;
        olga.press(button);
        bot.deliver(&world).await;
        olga.expect("waiting for GitHub Pages").await;
    }
    olga.say("/delete removed");
    bot.deliver(&world).await;
    olga.expect("git history").await;
    olga.press("Yes, delete");
    bot.deliver(&world).await;
    olga.expect("waiting for it to disappear").await;
    bot.stop().await;

    // Meanwhile everything is deployed except "Stuck".
    {
        let mut w = world.lock();
        w.fix_deploys();
        w.site.retain(|path, _| !path.contains("stuck"));
    }
    for (age, condition) in [
        ("3 hours", "path <> 'pages/forgotten'"),
        ("25 hours", "path = 'pages/forgotten'"),
    ] {
        let sql = format!(
            "UPDATE publications SET created_at = created_at - interval '{age}' WHERE {condition}"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let bot = Process::start(&db.url, &cfg, true).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    bot.stop().await;

    let mut texts = olga.unread();
    texts.sort();
    let expected = [
        "ℹ️ “Removed”: this change got into the repository and was then replaced",
        "ℹ️ “Twice”: this change got into the repository and was then replaced",
        "⚠️ The page is in the repository (PR #6), but after 10 minutes",
        "✅ <a href=",
        "✅ <a href=",
        "✅ “Removed” is deleted",
    ];
    assert_eq!(texts.len(), expected.len(), "{texts:#?}");
    for (text, start) in texts.iter().zip(expected) {
        assert!(text.starts_with(start), "{start:?} expected in {texts:#?}");
    }
    let statuses: Vec<(String, String)> =
        sqlx::query_as("SELECT path, status FROM publications ORDER BY created_at, path")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    let mut statuses: Vec<_> = statuses.iter().map(|(p, s)| format!("{p} {s}")).collect();
    statuses.sort();
    assert_eq!(
        statuses,
        [
            "pages/forgotten merged",
            "pages/online deployed",
            "pages/removed deployed",
            "pages/removed superseded",
            "pages/stuck deploy_timeout",
            "pages/twice deployed",
            "pages/twice superseded",
        ]
    );
    db.drop().await;
}

/// A rollback starts the previous version on a schema with migrations that it
/// does not know.
#[tokio::test]
async fn starts_on_a_newer_schema() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (9999, 'from the future', true, '', 0)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    db::connect(&db.url).await.unwrap().close().await;
    db.drop().await;
}

/// The repository has pages that are not in the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_pages_are_not_replaced_silently() {
    let Some(pool) = test_pool().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&pool).await;
    let mut max = Person::new("Max", &world);
    let bot = Process::start(&database_url(), &Arc::new(cfg), false).await;
    olga.say("/invite");
    let invite = olga.expect("start=inv_").await;
    max.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    max.expect("You were added").await;
    let content = |slug: &str| {
        let path = format!("pages/{slug}/index.html");
        world.lock().main()[&path].clone()
    };

    // A member has to choose another address.
    world.lock().add_page_behind_the_back("old");
    max.send_page("Old", "by Max");
    max.expect("taken by someone else's page").await;
    assert!(max.button("Publish").is_none() && max.button("Overwrite the page").is_none());
    // The owner is warned and may overwrite.
    olga.send_page("Old", "by Olga");
    olga.expect("was not published through me").await;
    assert!(olga.button("Publish").is_none());
    assert_eq!(content("old"), "not from this bot");
    olga.press("Overwrite the page");
    olga.expect("is online").await;
    assert!(content("old").contains("by Olga"));

    // The page appears between the preview and the press.
    max.send_page("Fresh", "by Max");
    max.expect("Address:").await;
    olga.send_page("Fresh", "by Olga");
    olga.expect("Address:").await;
    world.lock().add_page_behind_the_back("fresh");
    max.press("Publish");
    max.expect("This address is taken").await;
    max.expect("taken by someone else's page").await;
    olga.press("Publish");
    olga.expect("already a page at this address. Nothing was published")
        .await;
    olga.expect("was not published through me").await;
    assert_eq!(content("fresh"), "not from this bot");
    assert_eq!(world.lock().pulls.len(), 1, "only the first overwrite");
    olga.press("Overwrite the page");
    olga.expect("is online").await;

    // GitHub is silent: at the preview, and later at the press.
    let down = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    world.lock().github_failure = down;
    max.send_page("Later", "by Max");
    max.expect("GitHub did not answer").await;
    assert!(max.button("Publish").is_none());
    world.lock().github_failure = None;
    max.press("Check again");
    max.expect("Address:").await;
    world.lock().github_failure = down;
    max.press("Publish");
    max.expect("could not check the address. Nothing was published")
        .await;
    max.expect("GitHub did not answer").await;
    world.lock().github_failure = None;
    assert_eq!(world.lock().pulls.len(), 2);
    max.press("Check again");
    max.expect("Address:").await;
    max.press("Publish");
    max.expect("is online").await;
    bot.stop().await;
}
