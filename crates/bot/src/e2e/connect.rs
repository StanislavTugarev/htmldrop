//! `/connect` and `/spaces` with a fake GitHub App and people's browsers.

use axum::http::header;
use reqwest::redirect::Policy;
use reqwest::Url;

use super::*;
use crate::config::SpaceCreators;
use crate::github;

const BOT_URL: &str = "https://bot.example";

/// A browser signed in to GitHub as `github_user`. It keeps the bot's cookie.
pub struct Browser {
    world: World,
    /// Where `BOT_URL` really is.
    bot: String,
    github_user: &'static str,
    cookie: Option<String>,
    /// `Accept-Language`.
    pub language: &'static str,
}

impl Browser {
    pub fn new(world: &World, bot: &Process, github_user: &'static str) -> Browser {
        Browser {
            world: world.clone(),
            bot: bot.address.clone(),
            github_user,
            cookie: None,
            language: "en-US,en;q=0.9",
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
        request = request.header(header::ACCEPT_LANGUAGE, self.language);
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
    pub async fn open(&mut self, url: &str) -> Reply {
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
    pub async fn confirm(&mut self, link: &str) -> String {
        let reply = self.request(Method::POST, link, Some(BOT_URL)).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
        reply.location.unwrap()
    }

    /// The whole way from the link in Telegram.
    pub async fn connect(&mut self, link: &str) -> Reply {
        let sign_in = self.confirm(link).await;
        self.open(&sign_in).await
    }

    async fn back_from_installation(&mut self) -> Reply {
        // The id is a lie: the bot must not care.
        let url = format!("{BOT_URL}/github/setup?installation_id=666&setup_action=install");
        self.open(&url).await
    }
}

pub struct Reply {
    pub status: StatusCode,
    location: Option<String>,
    pub body: String,
}

impl Reply {
    /// The code on the page, which has to be the same in the button.
    pub fn code(&self) -> String {
        let part = |from: &str| {
            let rest = self.body.split_once(from);
            let rest = rest.unwrap_or_else(|| panic!("no code: {}", self.body));
            rest.1[..6].to_string()
        };
        let code = part("<p class=\"account code\">");
        assert_eq!(code, part("https://t.me/htmldrop_bot?start="));
        code
    }

    /// Any other code.
    fn wrong_code(&self) -> String {
        let code: u32 = self.code().parse().unwrap();
        format!("{:06}", (code + 1) % 1_000_000)
    }
}

pub fn repo(owner: &str, name: &str, admins: &[&'static str]) -> FakeRepo {
    FakeRepo {
        owner: owner.into(),
        name: name.into(),
        admins: admins.to_vec(),
        pages: Some("workflow"),
        workflow: true,
    }
}

pub fn with_creators(mut cfg: Config, creators: SpaceCreators) -> Arc<Config> {
    cfg.space_creators = creators;
    Arc::new(cfg)
}

impl Person {
    /// Sends `/connect` and returns the personal link.
    pub async fn connect_link(&mut self) -> String {
        self.say("/connect");
        self.expect("connect your GitHub repository").await;
        self.button("Continue in the browser").unwrap().1
    }

    /// Goes all the way in the browser and types the code from it into the chat.
    pub async fn connect(&mut self, browser: &mut Browser) {
        let link = self.connect_link().await;
        let reply = browser.connect(&link).await;
        self.say(&reply.code());
    }

    pub async fn publish(&mut self, title: &str) {
        self.send_page(title, title);
        self.expect("Address:").await;
        self.press("Publish");
        self.expect("is online").await;
    }
}

/// Spaces besides the one from `start_world`.
async fn spaces(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM spaces WHERE installation_id <> $1")
        .bind(FIRST_INSTALLATION as i64)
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
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![anna.id]));
    let bot = Process::start(&db.url, &cfg, false).await;

    // Only SPACE_CREATORS get further than strangers.
    boris.say("/connect");
    boris.expect("by invitation only").await;
    anna.say("/start");
    anna.expect("Create a repository from the").await;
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
    assert!(reply.body.contains("@anna_real"), "{}", reply.body);
    assert_eq!(spaces(&db.pool).await, 0, "not without the code");
    // The button in the browser.
    anna.say(&format!("/start {}", reply.code()));
    let text = anna.expect("<b>anna/pages</b> is connected").await;
    compared(&db.pool, &anna).await;
    let install = "/apps/htmldrop/installations/new\">on GitHub</a>";
    assert!(text.contains(install), "{text}");
    assert_eq!(spaces(&db.pool).await, 1);

    // The attempt is over: neither the code, nor the link, nor the cookie work.
    anna.say(&reply.code());
    anna.expect("This code does not work").await;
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
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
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
    anna.say(&reply.code());
    anna.expect("<b>anna/pages</b> is connected").await;
    compared(&db.pool, &anna).await;
    let reply = hers.request(Method::GET, &answer, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "replayed");
    let reply = his.open(&sign_in).await;
    mallory.say(&reply.code());
    mallory.expect("<b>mallory/pages</b> is connected").await;
    compared(&db.pool, &mallory).await;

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
    // Olga already owns a space.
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
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut browser = Browser::new(&world, &bot, "olga");

    // With a single space nothing asks for it.
    olga.publish("First").await;
    // The fake repositories share their files, but this page is not in the next one.
    (world.lock().main_mut()).retain(|path, _| !path.starts_with("pages/first/"));

    olga.connect(&mut browser).await;
    let text = olga.expect("Which repository").await;
    assert!(text.contains("Another repository?"), "{text}");
    olga.press("olga/no-pages");
    olga.expect("<b>olga/no-pages</b> is not connected").await;
    olga.press("olga/branch");
    olga.expect("Pages is not set up").await;
    olga.press("olga/empty");
    olga.expect("no .github/workflows/pages.yml").await;
    assert_eq!(spaces(&db.pool).await, 0);
    olga.press("olga/blog");
    olga.expect("<b>olga/blog</b> is connected").await;
    compared(&db.pool, &olga).await;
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
    olga.expect("is online").await;
    assert_eq!(world.lock().pull_repos.last().unwrap(), "olga/blog");

    // So do the commands.
    olga.say("/list");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    let list = olga.expect("<b>olga/blog</b>: 1 page").await;
    assert!(list.contains("Second") && !list.contains("First"), "{list}");
    olga.say("/invite 3");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    let invite = olga.expect("invite to <b>olga/blog</b>").await;
    assert!(invite.contains("Valid for: 3 uses"), "{invite}");
    olga.say("/members");
    olga.expect("Which space?").await;
    olga.press("olga/blog");
    olga.expect("Members of <b>olga/blog</b>").await;
    // A page that exists in one space only needs no question.
    olga.say("/delete second");
    olga.expect("Delete “Second”?").await;
    olga.press("Yes, delete");
    olga.expect("no longer opens on the site").await;

    olga.say("/spaces");
    let text = olga.expect("Your spaces").await;
    assert!(
        text.contains("olga/blog") && text.contains("test-owner/"),
        "{text}"
    );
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
    let bot = Process::start(&db.url, &with_creators(cfg, creators), false).await;
    let mut annas = Browser::new(&world, &bot, "anna");
    let mut bosses = Browser::new(&world, &bot, "boss");

    anna.connect(&mut annas).await;
    anna.expect("You are the owner of this space").await;
    compared(&db.pool, &anna).await;
    anna.say("/invite 5");
    let invite = anna.expect("start=inv_").await;
    let invite = format!("/start {}", invite.rsplit("start=").next().unwrap());
    max.say(&invite);
    max.expect("You were added").await;
    max.publish("Plan").await;
    anna.expect("Max published a page").await;

    // Another administrator cannot take a space that works.
    boss.connect(&mut bosses).await;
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
    max.expect("all your spaces are disconnected").await;
    boss.say(&invite);
    boss.expect("invite is not valid").await;

    // Meanwhile the repository was renamed. Anna is back, and so is everything.
    world.lock().repos.get_mut(&1).unwrap().name = "team-new".into();
    anna.connect(&mut annas).await;
    anna.expect("Its pages and members are back").await;
    compared(&db.pool, &anna).await;
    max.say("/list");
    max.expect("<b>corp/team-new</b>, published by you: 1 page")
        .await;

    // Renamed under a working space: the bot notices and goes on.
    world.lock().repos.get_mut(&1).unwrap().name = "team-newer".into();
    max.send_page("Notes", "notes");
    max.expect("GitHub did not answer").await;
    max.press("Check again");
    max.expect("Address:").await;
    max.press("Publish");
    max.expect("is online").await;
    assert_eq!(world.lock().pull_repos.last().unwrap(), "corp/team-newer");
    anna.expect("Max published a page").await;

    // The App is uninstalled: the bot finds out when it is needed.
    let installations = std::mem::take(&mut world.lock().installations);
    max.send_page("Lost", "lost");
    max.expect("<b>corp/team-newer</b> is disconnected").await;
    anna.expect("I have lost access to <b>corp/team-newer</b>")
        .await;
    max.say("/list");
    max.expect("all your spaces are disconnected").await;

    // Now another administrator connects it. The members are gone, the pages in the
    // repository are hers.
    world.lock().installations = installations;
    boss.connect(&mut bosses).await;
    boss.expect("You are the owner of this space").await;
    compared(&db.pool, &boss).await;
    anna.expect("Another administrator of <b>corp/team-newer</b>")
        .await;
    boss.say("/list");
    let list = boss.expect(": 2 pages").await;
    assert!(!list.contains("Max"), "the pages are hers now: {list}");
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
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    anna.connect(&mut Browser::new(&world, &bot, "anna")).await;
    anna.expect("is connected").await;
    compared(&db.pool, &anna).await;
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
        let cfg = with_creators(cfg, SpaceCreators::Everyone);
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

/// Earlier versions could serve one repository with a token from the settings. Its
/// space has no installation of the App.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_with_a_token_goes_on_with_the_app() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut max = Person::new("Max", &world);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    olga.publish("Trip").await;
    olga.say("/invite");
    let invite = olga.expect("start=inv_").await;
    let code = invite.rsplit("start=").next().unwrap();
    max.say(&format!("/start {code}"));
    max.expect("You were added").await;
    sqlx::query("UPDATE spaces SET installation_id = NULL")
        .execute(&db.pool)
        .await
        .unwrap();
    let space = db::memberships(&db.pool, olga.id).await.unwrap().remove(0);
    assert!(space.disconnected);
    // Buttons of old messages do not work either.
    let by_button = db::membership(&db.pool, space.space_id, olga.id).await;
    assert!(by_button.unwrap().is_none());

    // Until it is connected, nobody can work with it.
    max.send_page("Page", "x");
    max.expect("disconnected from the bot").await;
    olga.say("/spaces");
    olga.expect("disconnected").await;
    let button = format!("Disconnect {}", space.name());
    assert!(olga.button(&button).is_none());

    olga.connect(&mut Browser::new(&world, &bot, "olga")).await;
    olga.expect("Its pages and members are back").await;
    compared(&db.pool, &olga).await;
    let now = db::memberships(&db.pool, olga.id).await.unwrap();
    assert_eq!((now.len(), now[0].space_id), (1, space.space_id));
    olga.publish("Second").await;
    olga.say("/list");
    olga.expect(": 2 pages").await;
    max.publish("By Max").await;
    bot.stop().await;
    db.drop().await;
}

/// Mallory sends Anna his own `/connect` link. She confirms it and signs in, so the
/// cookie and the state are right, and only the code is left between him and her
/// repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_from_another_telegram_account_cancels_the_attempt() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut mallory = Person::new("Mallory", &world);
    let mut anna = Person::new("Anna", &world);
    {
        let mut w = world.lock();
        w.repos.insert(100, repo("anna", "pages", &["anna"]));
        w.installations.insert(1, vec![100]);
    }
    // Anna is a stranger to the bot, as victims usually are.
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![mallory.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut hers = Browser::new(&world, &bot, "anna");

    // By the button, and by typing it the way people write numbers down.
    for button in [true, false] {
        let link = mallory.connect_link().await;
        let reply = hers.connect(&link).await;
        let code = reply.code();
        assert!(reply.body.contains("Mallory (Telegram ID"));
        assert!(reply.body.contains("Do not forward this code"));
        anna.say(&match button {
            true => format!("/start {code}"),
            false => format!("{} {}", &code[..3], &code[3..]),
        });
        let text = anna.expect("belongs to another Telegram account").await;
        assert!(text.contains("trying to deceive you"), "{text}");
        // Even if she sends him the code now.
        mallory.say(&code);
        mallory.expect("This code does not work").await;
        let reply = hers.back_from_installation().await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    // Digits that have nothing to do with anybody tell her nothing.
    anna.say("123456");
    anna.expect("by invitation only").await;
    anna.say("/start 123456");
    anna.expect("by invitation only").await;

    // Mallory guesses. A new sign-in does not give him more tries.
    let link = mallory.connect_link().await;
    let reply = hers.connect(&link).await;
    for left in ["4 attempts left", "3 attempts left"] {
        mallory.say(&reply.wrong_code());
        mallory.expect(left).await;
    }
    let reply = hers.back_from_installation().await;
    for left in ["2 attempts left", "1 attempt left", "attempt is cancelled"] {
        mallory.say(&reply.wrong_code());
        mallory.expect(left).await;
    }
    mallory.say(&reply.code());
    mallory.expect("This code does not work").await;
    let options: i64 = sqlx::query_scalar("SELECT count(*) FROM connect_options")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!((options, spaces(&db.pool).await), (0, 0));
    bot.stop().await;
    db.drop().await;
}

/// What the database keeps between the sign-in and the code, and for how long.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repositories_wait_for_the_code() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("olga", "blog", &["olga"]));
        w.repos.insert(2, repo("olga", "docs", &["olga"]));
        w.installations.insert(1, vec![1, 2]);
    }
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut browser = Browser::new(&world, &bot, "olga");

    let link = olga.connect_link().await;
    let sign_in = browser.confirm(&link).await;
    let old = "UPDATE connect_requests SET created_at = created_at - interval '14 minutes'";
    sqlx::raw_sql(old).execute(&db.pool).await.unwrap();
    let reply = browser.open(&sign_in).await;
    let code = reply.code();
    // Neither the code nor GitHub's token can be read in the database.
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT r::text FROM connect_requests r UNION ALL SELECT o::text FROM connect_options o",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    let plain_hash = |s: &str| {
        let hash = <sha2::Sha256 as sha2::Digest>::digest(s.as_bytes());
        hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    for row in &rows {
        assert!(!row.contains("user-olga"), "{row}");
        assert!(!row.contains(&plain_hash(&code)), "{row}");
    }
    assert!(rows[0].contains("\\x") && !rows[0].contains(&code));

    // An option is useless before the code, even to someone who knows its id.
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM connect_options")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    for id in &ids {
        let option = db::connect_option(&db.pool, *id, olga.id).await.unwrap();
        assert_eq!(option, None);
    }

    // The code has its own 15 minutes: the sign-in was at the very end of the link's.
    sqlx::raw_sql(old).execute(&db.pool).await.unwrap();
    olga.say(&code);
    olga.expect("Which repository").await;
    for id in &ids {
        let option = db::connect_option(&db.pool, *id, olga.id).await.unwrap();
        assert_eq!(option.unwrap().github_user_id, github_id("olga"));
    }
    olga.press("olga/docs");
    olga.expect("<b>olga/docs</b> is connected").await;
    compared(&db.pool, &olga).await;

    // Too late.
    let link = olga.connect_link().await;
    let code = browser.connect(&link).await.code();
    let old = "UPDATE connect_requests SET created_at = now() - interval '16 minutes'";
    sqlx::raw_sql(old).execute(&db.pool).await.unwrap();
    olga.say(&code);
    olga.expect("This code does not work").await;
    assert_eq!(spaces(&db.pool).await, 1);
    bot.stop().await;
    db.drop().await;
}

/// Six digits may be both. An expected code goes first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_goes_before_a_slug() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut mallory = Person::new("Mallory", &world);
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("olga", "blog", &["olga"]));
        w.installations.insert(1, vec![1]);
    }
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut browser = Browser::new(&world, &bot, "olga");
    let slug = |slug: &str| format!("/{slug}/");

    // Nothing expects a code: digits are a slug.
    olga.send_page("Report", "text");
    olga.expect("Address:").await;
    olga.press("Change address");
    olga.expect("Send a new address").await;
    olga.say("202612");
    let text = olga.expect("Address:").await;
    assert!(text.contains(&slug("202612")), "{text}");

    // Now both are expected. A wrong code does not become a slug.
    olga.press("Change address");
    olga.expect("Send a new address").await;
    let link = olga.connect_link().await;
    let reply = browser.connect(&link).await;
    olga.say(&reply.wrong_code());
    olga.expect("4 attempts left").await;
    // Anything else is a slug all the time.
    olga.say("report 2026");
    let text = olga.expect("Address:").await;
    assert!(text.contains(&slug("report-2026")), "{text}");
    olga.press("Change address");
    olga.expect("Send a new address").await;
    olga.say(&reply.code());
    olga.expect("<b>olga/blog</b> is connected").await;
    compared(&db.pool, &olga).await;

    // The code is used up, and the draft still waits.
    olga.say(&format!("/start {}", reply.code()));
    olga.expect("This code does not work").await;
    // Somebody else's code is a warning, not a slug.
    world.lock().repos.insert(2, repo("olga", "two", &["olga"]));
    world.lock().installations.insert(1, vec![1, 2]);
    let link = mallory.connect_link().await;
    let foreign = browser.connect(&link).await.code();
    olga.say(&foreign);
    olga.expect("belongs to another Telegram account").await;
    olga.say(&foreign);
    let text = olga.expect("Address:").await;
    assert!(text.contains(&slug(&foreign)), "{text}");
    bot.stop().await;
    db.drop().await;
}

/// Makes the last check of the owner's rights older than a day.
async fn day_later(pool: &PgPool) {
    sqlx::raw_sql("UPDATE spaces SET admin_checked_at = now() - interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_has_to_stay_an_administrator() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    let mut max = Person::new("Max", &world);
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("corp", "team", &["anna", "boss"]));
        w.installations.insert(1, vec![1]);
    }
    let creators = SpaceCreators::Only(vec![anna.id]);
    let bot = Process::start(&db.url, &with_creators(cfg, creators), false).await;
    let mut browser = Browser::new(&world, &bot, "anna");
    anna.connect(&mut browser).await;
    anna.expect("is connected").await;
    compared(&db.pool, &anna).await;
    anna.say("/invite");
    let invite = anna.expect("start=inv_").await;
    max.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    max.expect("You were added").await;
    max.publish("Plan").await;
    anna.expect("Max published a page").await;
    let checks = || world.lock().rights_checked;
    assert_eq!(checks(), 0, "connecting is a check, too");

    // Once a day, whoever acts, and under the owner's new login.
    day_later(&db.pool).await;
    world.lock().logins.insert("anna", Some("anna-new"));
    max.publish("Notes").await;
    anna.expect("Max published a page").await;
    anna.say("/invite");
    anna.expect("start=inv_").await;
    assert_eq!(checks(), 1);

    // GitHub is silent: nothing is done, and nothing is disconnected.
    day_later(&db.pool).await;
    let pulls = world.lock().pulls.len();
    max.send_page("Silent", "x");
    max.expect("Address:").await;
    max.say("/delete notes");
    max.expect("Delete “Notes”?").await;
    world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    max.press("Yes, delete");
    max.expect("Could not delete").await;
    anna.say("/invite");
    anna.expect("Could not create an invite").await;
    world.lock().github_failure = None;
    let space = db::memberships(&db.pool, anna.id).await.unwrap().remove(0);
    assert!(!space.disconnected && !space.admin_checked);
    assert_eq!(world.lock().pulls.len(), pulls);

    // Each of the three actions notices that she is not an administrator.
    for action in ["publish", "delete", "invite"] {
        world.lock().repos.get_mut(&1).unwrap().admins = vec!["boss"];
        match action {
            "publish" => max.press("Publish"),
            "delete" => {
                max.say("/delete notes");
                max.expect("Delete “Notes”?").await;
                max.press("Yes, delete");
            }
            _ => anna.say("/invite 2"),
        }
        let refused = "<b>corp/team</b> is disconnected from the bot now";
        match action {
            "invite" => anna.expect("not its administrator anymore").await,
            _ => max.expect(refused).await,
        };
        match action {
            "invite" => anna.expect(refused).await,
            _ => anna.expect("not its administrator anymore").await,
        };
        assert_eq!(world.lock().pulls.len(), pulls, "{action}");
        max.say("/list");
        max.expect("all your spaces are disconnected").await;

        // She gets the rights back, and with them everything else.
        world.lock().repos.get_mut(&1).unwrap().admins = vec!["anna", "boss"];
        anna.connect(&mut browser).await;
        anna.expect("Its pages and members are back").await;
        compared(&db.pool, &anna).await;
        max.say("/list");
        max.expect(": 2 pages").await;
        day_later(&db.pool).await;
    }

    // A deleted account is a definite answer.
    world.lock().logins.insert("anna", None);
    anna.say("/invite");
    anna.expect("not its administrator anymore").await;
    bot.stop().await;
    db.drop().await;
}

/// Before M6 the bot did not remember who the owner is on GitHub.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_without_a_github_account_waits_for_connect() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut max = Person::new("Max", &world);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    olga.publish("Trip").await;
    olga.say("/invite 2");
    let invite = olga.expect("start=inv_").await;
    let invite = format!("/start {}", invite.rsplit("start=").next().unwrap());
    sqlx::raw_sql("UPDATE spaces SET owner_github_id = NULL, admin_checked_at = NULL")
        .execute(&db.pool)
        .await
        .unwrap();

    max.say(&invite);
    max.expect("invite is not valid").await;
    olga.say("/spaces");
    olga.expect("disconnected").await;
    olga.say("/list");
    olga.expect("all your spaces are disconnected").await;
    olga.connect(&mut Browser::new(&world, &bot, "olga")).await;
    olga.expect("Its pages and members are back").await;
    compared(&db.pool, &olga).await;
    let space = db::memberships(&db.pool, olga.id).await.unwrap().remove(0);
    assert_eq!(space.owner_github_id, Some(github_id("olga")));
    max.say(&invite);
    max.expect("You were added").await;
    olga.say("/list");
    olga.expect(": 1 page").await;
    bot.stop().await;
    db.drop().await;
}
