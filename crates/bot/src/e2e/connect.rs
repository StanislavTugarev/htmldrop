//! `/connect` and `/spaces` with a fake GitHub App and people's browsers.

use axum::http::header;
use reqwest::redirect::Policy;
use reqwest::Url;

use super::*;
use crate::config::{tests::test_key, GithubApp, SpaceCreators};
use crate::github;

const BOT_URL: &str = "https://bot.example";

/// A browser signed in to GitHub as `github_user`. It keeps the bot's cookie.
struct Browser {
    world: World,
    /// Where `BOT_URL` really is.
    bot: String,
    github_user: &'static str,
    cookie: Option<String>,
}

impl Browser {
    fn new(world: &World, bot: &Process, github_user: &'static str) -> Browser {
        Browser {
            world: world.clone(),
            bot: bot.address.clone(),
            github_user,
            cookie: None,
        }
    }

    /// Opens a page of the bot without following redirects.
    async fn request(&mut self, method: Method, url: &str, origin: Option<&str>) -> Reply {
        let client = reqwest::Client::builder().redirect(Policy::none());
        let path = url.strip_prefix(BOT_URL).unwrap();
        let mut request = client
            .build()
            .unwrap()
            .request(method.clone(), format!("{}{path}", self.bot));
        if method == Method::POST {
            request = request
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(url.split_once('?').unwrap().1.to_string());
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, format!("other=1; {cookie}"));
        }
        let response = request.send().await.unwrap();
        let header = |name| {
            let value = response.headers().get(name)?;
            Some(value.to_str().unwrap().to_string())
        };
        if let Some(cookie) = header(header::SET_COOKIE) {
            for part in ["; Path=/;", "; Secure", "; HttpOnly", "; SameSite=Lax"] {
                assert!(cookie.contains(part), "{cookie}");
            }
            self.cookie = Some(cookie.split(';').next().unwrap().to_string());
        }
        Reply {
            status: response.status(),
            location: header(header::LOCATION),
            body: response.text().await.unwrap(),
        }
    }

    /// Opens a link and goes where the bot and GitHub send the browser. Ends at a
    /// page of the bot or at GitHub's page for installing the App.
    async fn open(&mut self, url: &str) -> Reply {
        let mut url = url.to_string();
        loop {
            if url.contains("/apps/htmldrop/installations/new") {
                return Reply {
                    status: StatusCode::OK,
                    location: None,
                    body: "GitHub: install the App".into(),
                };
            }
            if url.contains("/login/oauth/authorize") {
                url = self.sign_in(&url);
            }
            let reply = self.request(Method::GET, &url, None).await;
            match reply.location {
                Some(next) => url = next,
                None => return reply,
            }
        }
    }

    /// GitHub asks for no clicks if the user has authorized the App before.
    fn sign_in(&self, url: &str) -> String {
        let url = Url::parse(url).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], "Iv1.test");
        let code = uuid::Uuid::new_v4().simple().to_string();
        let user = self.github_user.to_string();
        self.world.lock().codes.insert(code.clone(), user);
        format!(
            "{}?code={code}&state={}",
            query["redirect_uri"], query["state"]
        )
    }

    /// Presses the button on the confirmation page; returns the sign-in link.
    async fn confirm(&mut self, link: &str) -> String {
        let reply = self.request(Method::POST, link, Some(BOT_URL)).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
        reply.location.unwrap()
    }

    /// The whole way from the link in Telegram.
    async fn connect(&mut self, link: &str) -> Reply {
        let sign_in = self.confirm(link).await;
        self.open(&sign_in).await
    }

    async fn back_from_installation(&mut self) -> Reply {
        // The id is a lie: the bot must not care.
        let url = format!("{BOT_URL}/github/setup?installation_id=666&setup_action=install");
        self.open(&url).await
    }
}

struct Reply {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

fn repo(owner: &str, name: &str, admins: &[&'static str]) -> FakeRepo {
    FakeRepo {
        owner: owner.into(),
        name: name.into(),
        admins: admins.to_vec(),
        pages: Some("workflow"),
        workflow: true,
    }
}

fn with_app(mut cfg: Config, creators: SpaceCreators) -> Arc<Config> {
    cfg.github_web_url = cfg.github_api_url.clone();
    cfg.github_app = Some(GithubApp {
        id: 7,
        slug: "htmldrop".into(),
        private_key: octocrab::auth::EncodingKey::from_rsa_pem(test_key().as_bytes()).unwrap(),
        client_id: "Iv1.test".into(),
        client_secret: "app-secret".into(),
        base_url: BOT_URL.into(),
    });
    cfg.space_creators = creators;
    Arc::new(cfg)
}

impl Person {
    /// Sends `/connect` and returns the personal link.
    async fn connect_link(&mut self) -> String {
        self.say("/connect");
        self.expect("connect your GitHub repository").await;
        self.button("Continue in the browser").unwrap().1
    }

    async fn publish(&mut self, title: &str) {
        self.send_page(title, title);
        self.expect("Address:").await;
        self.press("Publish");
        self.expect("Done").await;
    }
}

async fn spaces(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM spaces WHERE auth_kind = 'app'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connects_a_repository_and_publishes() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    anna.username = Some("anna_real");
    let mut boris = Person::new("Boris", &world);
    let cfg = with_app(cfg, SpaceCreators::Only(vec![anna.id]));
    let bot = Process::start(&db.url, &cfg, false).await;

    // Only SPACE_CREATORS get further than strangers.
    boris.say("/connect");
    boris.expect("by invitation only").await;
    anna.say("/start");
    anna.expect("Create a repository from the template").await;
    let link = anna.connect_link().await;

    // Looking at the page does nothing; it names the Telegram account.
    let mut browser = Browser::new(&world, &bot, "anna");
    let page = browser.request(Method::GET, &link, None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("@anna_real"), "{}", page.body);
    assert_eq!(browser.cookie, None);

    // Another site cannot press the button for her.
    for origin in [None, Some("null"), Some("https://evil.example")] {
        let reply = browser.request(Method::POST, &link, origin).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{origin:?}");
        assert_eq!(browser.cookie, None);
    }

    // The App is not installed yet, so GitHub offers to install it.
    let reply = browser.connect(&link).await;
    assert_eq!(reply.body, "GitHub: install the App");
    {
        let mut w = world.lock();
        w.repos.insert(100, repo("anna", "pages", &["anna"]));
        w.repos.insert(101, repo("corp", "team-site", &["boss"]));
        w.installations.insert(1, vec![101]);
    }
    // She sees the company's repository, but she is not its administrator.
    let reply = browser.back_from_installation().await;
    assert!(
        reply
            .body
            .contains("corp/team-site — you are not its administrator"),
        "{}",
        reply.body
    );
    assert_eq!(spaces(&db.pool).await, 0);

    world.lock().installations.insert(2, vec![100]);
    let reply = browser.back_from_installation().await;
    assert!(reply.body.contains("Go back to Telegram"), "{}", reply.body);
    anna.expect("<b>anna/pages</b> is connected").await;
    assert_eq!(spaces(&db.pool).await, 1);

    // The attempt is over: neither the link nor the cookie work anymore.
    let reply = browser.request(Method::GET, &link, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = browser.back_from_installation().await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    // The space works like any other, with the App's token.
    anna.publish("Trip").await;
    assert_eq!(world.lock().pull_repos, ["anna/pages"]);
    anna.say("/delete trip");
    anna.expect("git history").await;
    anna.press("Yes, delete");
    anna.expect("no longer opens on the site").await;
    anna.say("/invite");
    let invite = anna.expect("start=inv_").await;
    boris.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    boris.expect("You were added").await;
    boris.say("/connect");
    boris.expect("not open to you yet").await;

    // An expired link.
    let link = anna.connect_link().await;
    sqlx::raw_sql("UPDATE connect_requests SET created_at = now() - interval '16 minutes'")
        .execute(&db.pool)
        .await
        .unwrap();
    for method in [Method::GET, Method::POST] {
        let reply = browser.request(method, &link, Some(BOT_URL)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    bot.stop().await;
    db.drop().await;
}

/// Mallory confirms `/connect` himself and sends Anna the sign-in link that he gets.
/// Anna is signed in to GitHub, so one click would be enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_link_from_another_browser_connects_nothing() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut mallory = Person::new("Mallory", &world);
    let mut anna = Person::new("Anna", &world);
    {
        let mut w = world.lock();
        w.repos.insert(100, repo("anna", "pages", &["anna"]));
        w.repos.insert(200, repo("mallory", "pages", &["mallory"]));
        w.installations.insert(1, vec![100]);
        w.installations.insert(2, vec![200]);
    }
    let cfg = with_app(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut his = Browser::new(&world, &bot, "mallory");
    let mut hers = Browser::new(&world, &bot, "anna");

    let link = mallory.connect_link().await;
    let sign_in = his.confirm(&link).await;
    let reply = hers.open(&sign_in).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.body.contains("opened in another browser"));

    // The same while Anna is connecting something herself and has a cookie.
    let her_link = anna.connect_link().await;
    let her_sign_in = hers.confirm(&her_link).await;
    let reply = hers.open(&sign_in).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(spaces(&db.pool).await, 0, "nothing is connected");
    assert_eq!(mallory.unread(), Vec::<String>::new());
    assert_eq!(anna.unread(), Vec::<String>::new());

    // Neither attempt is spoiled, and a state works once.
    let answer = hers.sign_in(&her_sign_in);
    let reply = hers.request(Method::GET, &answer, None).await;
    assert_eq!(reply.status, StatusCode::OK);
    anna.expect("<b>anna/pages</b> is connected").await;
    let reply = hers.request(Method::GET, &answer, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "replayed");
    his.open(&sign_in).await;
    mallory.expect("<b>mallory/pages</b> is connected").await;

    // Within one attempt, too: the state is gone although the attempt goes on.
    world.lock().installations.remove(&2);
    let link = mallory.connect_link().await;
    let sign_in = his.confirm(&link).await;
    let reply = his.open(&sign_in).await;
    assert_eq!(reply.body, "GitHub: install the App");
    let reply = his.open(&sign_in).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "used state");
    bot.stop().await;
    db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_spaces_and_repositories() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    // Olga already owns the space with a token.
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("olga", "blog", &["olga"]));
        w.repos.insert(2, repo("olga", "docs", &["olga"]));
        w.repos.insert(3, repo("olga", "branch", &["olga"]));
        w.repos.insert(4, repo("olga", "empty", &["olga"]));
        w.repos.insert(5, repo("olga", "no-pages", &["olga"]));
        w.repos.get_mut(&3).unwrap().pages = Some("legacy");
        w.repos.get_mut(&4).unwrap().workflow = false;
        w.repos.get_mut(&5).unwrap().pages = None;
        w.installations.insert(1, vec![1, 2, 3, 4, 5]);
        // An organization that does not let her list its repositories.
        w.repos.insert(6, repo("sso", "team", &["olga"]));
        w.installations.insert(2, vec![6]);
    }
    let cfg = with_app(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut browser = Browser::new(&world, &bot, "olga");

    // With a single space nothing asks for it.
    olga.publish("First").await;

    let link = olga.connect_link().await;
    let reply = browser.connect(&link).await;
    assert!(reply.body.contains("Choose a repository in Telegram"));
    olga.expect("Which repository").await;
    olga.press("olga/no-pages");
    olga.expect("<b>olga/no-pages</b> is not connected").await;
    olga.press("olga/branch");
    olga.expect("Pages is not set up").await;
    olga.press("olga/empty");
    olga.expect("no .github/workflows/pages.yml").await;
    assert_eq!(spaces(&db.pool).await, 0);
    olga.press("olga/blog");
    olga.expect("<b>olga/blog</b> is connected").await;
    let (_, blog) = olga.button("olga/blog").unwrap();

    // Somebody else's press on a forwarded button does nothing.
    let mut max = Person::new("Max", &world);
    {
        let mut w = world.lock();
        let id = w.id();
        w.updates.push(json!({ "update_id": id, "callback_query": {
            "id": format!("{}:1", max.id), "chat_instance": "1", "from": max.user(),
            "message": message(max.id, 1), "data": blog,
        }}));
    }
    max.expect("This choice has expired").await;

    // A file asks for the space, and goes to the chosen one.
    olga.send_page("Second", "to the blog");
    olga.expect("Which space should “Second” go to?").await;
    assert!(olga.button("Publish").is_none());
    olga.press("olga/blog");
    olga.expect("Address:").await;
    olga.press("Publish");
    olga.expect("Done").await;
    assert_eq!(world.lock().pull_repos, ["olga/blog"]);

    // So do the commands.
    olga.say("/list");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    let list = olga.expect("Pages in <b>olga/blog</b>").await;
    assert!(list.contains("Second") && !list.contains("First"), "{list}");
    olga.say("/invite 3");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    olga.expect("Invite to <b>olga/blog</b>\nUses: 3").await;
    olga.say("/members");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    olga.expect("Members of <b>olga/blog</b>").await;
    // A page that exists in one space only needs no question.
    olga.say("/delete second");
    olga.expect("Delete “Second”?").await;
    olga.press("Yes, delete");
    olga.expect("no longer opens on the site").await;

    // The space with a token cannot be disconnected, there is no button for it.
    olga.say("/spaces");
    let text = olga.expect("Your spaces").await;
    assert!(
        text.contains("olga/blog") && text.contains("test-owner/"),
        "{text}"
    );
    let shown = world.lock().chats[&olga.id]
        .values()
        .last()
        .unwrap()
        .1
        .clone();
    assert_eq!(shown.as_array().unwrap().len(), 1, "{shown}");
    olga.press("Disconnect olga/blog");
    olga.expect("The site stays online").await;
    olga.press("Cancel");
    olga.expect("Your spaces").await;
    assert_eq!(spaces(&db.pool).await, 1);
    bot.stop().await;
    db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnected_and_lost_repositories() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    let mut boss = Person::new("Boss", &world);
    let mut max = Person::new("Max", &world);
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("corp", "team", &["anna", "boss"]));
        w.installations.insert(1, vec![1]);
    }
    let creators = SpaceCreators::Only(vec![anna.id, boss.id]);
    let bot = Process::start(&db.url, &with_app(cfg, creators), false).await;
    let mut annas = Browser::new(&world, &bot, "anna");
    let mut bosses = Browser::new(&world, &bot, "boss");

    let link = anna.connect_link().await;
    annas.connect(&link).await;
    anna.expect("You are the owner of this space").await;
    anna.say("/invite 5");
    let invite = anna.expect("start=inv_").await;
    let invite = format!("/start {}", invite.rsplit("start=").next().unwrap());
    max.say(&invite);
    max.expect("You were added").await;
    max.publish("Plan").await;
    anna.expect("Max published a page").await;

    // Another administrator cannot take a space that works.
    let link = boss.connect_link().await;
    bosses.connect(&link).await;
    boss.expect("already connected by another user").await;

    // Disconnected: nobody can do anything, not even with old buttons and invites.
    max.send_page("Draft", "draft");
    max.expect("Address:").await;
    anna.say("/spaces");
    anna.expect("Your spaces").await;
    anna.press("Disconnect corp/team");
    anna.expect("Disconnect <b>corp/team</b>?").await;
    anna.press("Yes, disconnect");
    anna.expect("disconnected").await;
    max.press("Publish");
    max.expect("not available to you anymore").await;
    max.say("/list");
    max.expect("Your space is disconnected").await;
    boss.say(&invite);
    boss.expect("invite is not valid").await;

    // Meanwhile the repository was renamed. Anna is back, and so is everything.
    world.lock().repos.get_mut(&1).unwrap().name = "team-new".into();
    let link = anna.connect_link().await;
    annas.connect(&link).await;
    anna.expect("Its pages and members are back").await;
    max.say("/list");
    max.expect("in <b>corp/team-new</b>, 1 total").await;

    // Renamed under a working space: the bot notices and goes on.
    world.lock().repos.get_mut(&1).unwrap().name = "team-newer".into();
    max.send_page("Notes", "notes");
    max.expect("GitHub did not answer").await;
    max.press("Check again");
    max.expect("Address:").await;
    max.press("Publish");
    max.expect("Done").await;
    assert_eq!(world.lock().pull_repos.last().unwrap(), "corp/team-newer");
    anna.expect("Max published a page").await;

    // The App is uninstalled: the bot finds out when it is needed.
    let installations = std::mem::take(&mut world.lock().installations);
    max.send_page("Lost", "lost");
    max.expect("I have no access to <b>corp/team-newer</b>")
        .await;
    anna.expect("I have lost access to <b>corp/team-newer</b>")
        .await;
    max.say("/list");
    max.expect("Your space is disconnected").await;

    // Now another administrator connects it and gets an empty space.
    world.lock().installations = installations;
    let link = boss.connect_link().await;
    bosses.connect(&link).await;
    boss.expect("You are the owner of this space").await;
    anna.expect("Another administrator of <b>corp/team-newer</b>")
        .await;
    boss.say("/list");
    boss.expect("There are no pages").await;
    max.say("/list");
    max.expect("by invitation only").await;
    anna.say("/spaces");
    anna.expect("You have no spaces yet").await;
    bot.stop().await;
    db.drop().await;
}

/// Only a definite answer from GitHub disconnects a space.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn temporary_github_errors_do_not_disconnect() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("anna", "pages", &["anna"]));
        w.installations.insert(1, vec![1]);
    }
    let cfg = with_app(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let link = anna.connect_link().await;
    Browser::new(&world, &bot, "anna").connect(&link).await;
    anna.expect("is connected").await;
    let connected = || async {
        let spaces = db::memberships(&db.pool, anna.id).await.unwrap();
        !spaces[0].disconnected
    };

    for (status, text) in [
        (500, "Server Error"),
        (502, "Bad Gateway"),
        (503, "Service Unavailable"),
        (429, "Too Many Requests"),
        (403, "API rate limit exceeded for installation ID 1."),
        (403, "You have exceeded a secondary rate limit."),
        (401, "Bad credentials"),
    ] {
        let status = StatusCode::from_u16(status).unwrap();
        world.lock().github_failure = Some((status, text));
        let mut anna = Person {
            id: anna.id,
            read: anna.world.lock().log[&anna.id].len(),
            ..Person::new("Anna", &world)
        };
        anna.send_page("Page", "x");
        anna.expect("GitHub did not answer").await;
        assert!(connected().await, "{status} {text}");
    }
    world.lock().github_failure = None;

    // No connection, no answer, and a list without the repository that admits to
    // being incomplete.
    let space = db::memberships(&db.pool, anna.id).await.unwrap().remove(0);
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent = format!("http://{}", silent.local_addr().unwrap());
    for url in ["http://127.0.0.1:1", &silent] {
        let (_, _, mut cfg) = start_world(&db.pool).await;
        cfg.github_api_url = url.into();
        let cfg = with_app(cfg, SpaceCreators::Everyone);
        assert!(github::find_repo(&cfg, &space).await.is_err(), "{url}");
    }
    let all = world.lock().installations.insert(1, vec![]);
    world.lock().incomplete_lists = true;
    assert!(github::find_repo(&cfg, &space).await.is_err());
    // The same list, complete, is a definite answer. So is a suspended App.
    world.lock().incomplete_lists = false;
    assert_eq!(github::find_repo(&cfg, &space).await.unwrap(), None);
    world.lock().installations.insert(1, all.unwrap());
    assert!(github::find_repo(&cfg, &space).await.unwrap().is_some());
    let suspended = "This installation has been suspended";
    world.lock().github_failure = Some((StatusCode::FORBIDDEN, suspended));
    assert_eq!(github::find_repo(&cfg, &space).await.unwrap(), None);
    assert!(connected().await);
    bot.stop().await;
    db.drop().await;
}

/// The owner of the space with a PAT connects the same repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repository_with_a_token_moves_to_the_app() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let space = db::memberships(&db.pool, olga.id).await.unwrap().remove(0);
    assert_eq!(space.repo_id, None);
    crate::remember_repo_id(&db.pool, &cfg, space.space_id, olga.id)
        .await
        .unwrap();
    {
        let mut w = world.lock();
        let name = &space.github_repo;
        w.repos.insert(500, repo("test-owner", name, &["olga"]));
        w.installations.insert(1, vec![500]);
    }
    let cfg = with_app(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    olga.publish("Trip").await;

    // While the token is in the settings, nothing changes.
    let link = olga.connect_link().await;
    Browser::new(&world, &bot, "olga").connect(&link).await;
    olga.expect("already served by this bot with a token").await;
    olga.say("/list");
    olga.expect("1 total").await;
    assert_eq!(world.lock().pull_repos.len(), 0, "published with the token");
    bot.stop().await;

    // Without it the same space goes on with the App.
    let mut cfg = Arc::into_inner(cfg).unwrap();
    cfg.bootstrap = None;
    let bot = Process::start(&db.url, &Arc::new(cfg), false).await;
    let link = olga.connect_link().await;
    Browser::new(&world, &bot, "olga").connect(&link).await;
    olga.expect("Its pages and members are back").await;
    olga.publish("Second").await;
    assert_eq!(world.lock().pull_repos, [space.name()]);
    olga.say("/list");
    olga.expect("2 total").await;
    let now = db::memberships(&db.pool, olga.id).await.unwrap();
    assert_eq!((now.len(), now[0].space_id), (1, space.space_id));
    bot.stop().await;
    db.drop().await;
}
