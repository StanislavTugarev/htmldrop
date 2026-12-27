//! What has to work before the bot is open to everyone: limits, blocks, and
//! deleting one's data.

use super::connect::{repo, with_creators, Browser};
use super::*;
use crate::config::SpaceCreators;

/// Anna's space `corp/team` with Max in it, and the bot's administrator Adam.
struct Team {
    db: OwnDb,
    world: World,
    bot: Process,
    adam: Person,
    anna: Person,
    max: Person,
    olga: Person,
}

async fn team(change: impl Fn(&mut Config)) -> Option<Team> {
    let db = OwnDb::create().await?;
    let (world, olga, mut cfg) = start_world(&db.pool).await;
    let adam = Person::new("Adam", &world);
    let mut anna = Person::new("Anna", &world);
    let mut max = Person::new("Max", &world);
    anna.username = Some("Anna_Real");
    {
        let mut w = world.lock();
        w.repos.insert(1, repo("corp", "team", &["anna", "boss"]));
        w.repos.insert(2, repo("anna", "blog", &["anna"]));
        w.installations.insert(1, vec![1]);
    }
    cfg.bot_admin = Some(adam.id);
    change(&mut cfg);
    let cfg = with_creators(cfg, SpaceCreators::Everyone);
    let bot = Process::start(&db.url, &cfg, false).await;
    anna.connect(&mut Browser::new(&world, &bot, "anna")).await;
    anna.expect("You are the owner of this space").await;
    compared(&db.pool, &anna).await;
    let invite = anna.invite("/invite").await;
    max.say(&invite);
    max.expect("You were added").await;
    anna.expect("Max joined").await;
    Some(Team {
        db,
        world,
        bot,
        adam,
        anna,
        max,
        olga,
    })
}

impl Person {
    /// Sends the command and returns what a guest has to send.
    async fn invite(&mut self, command: &str) -> String {
        self.say(command);
        let text = self.expect("start=inv_").await;
        format!("/start {}", text.rsplit("start=").next().unwrap())
    }

    async fn delete(&mut self, slug: &str) {
        self.say(&format!("/delete {slug}"));
        self.expect("git history").await;
        self.press("Yes, delete");
        self.expect("no longer opens on the site").await;
    }

    async fn disconnect(&mut self, space: &str) {
        self.say("/spaces");
        self.expect("Your spaces").await;
        self.press(&format!("Disconnect {space}"));
        self.expect("Disconnect <b>").await;
        self.press("Yes, disconnect");
        self.expect("disconnected").await;
    }

    /// The administrator blocks something and gets this answer.
    async fn block(&mut self, arg: &str, details: &str) {
        self.say(&format!("/block {arg}"));
        self.expect(details).await;
        self.press("Yes, block");
        self.expect("✅ Blocked").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_space_only_loses_pages() {
    let Some(mut t) = team(|_| ()).await else {
        return;
    };
    t.max.publish("Plan").await;
    t.anna.expect("Max published a page").await;
    let invite = t.anna.invite("/invite 5").await;
    let mut boss = Person::new("Boss", &t.world);

    // Nobody else learns that these commands exist.
    for command in ["/block corp/team", "/unblock corp/team", "/blocked"] {
        t.anna.say(command);
        t.anna.expect("I don't know this command").await;
    }
    t.adam.say("/block");
    t.adam.expect("Send /block or /unblock with").await;
    t.adam.say("/block corp/other");
    t.adam.expect("I have no space for corp/other").await;
    t.adam.say("/blocked");
    t.adam.expect("Nobody and nothing is blocked").await;

    // Nothing happens without the confirmation.
    t.adam.say("/block corp/team");
    let text = t.adam.expect("Block the space <b>corp/team</b>?").await;
    assert!(text.contains("Anna (@Anna_Real), Telegram ID"), "{text}");
    t.adam.press("Cancel");
    t.adam.expect("Nobody was blocked").await;
    t.max.send_page("Old draft", "draft");
    t.max.expect("Address:").await;

    let site = "https://github.com/Corp/Team/pull/1";
    t.adam
        .block(site, "Block the space <b>corp/team</b>?")
        .await;

    // No publishing, not even with an old button, and no invites, not even an old one.
    t.max.press("Publish");
    t.max.expect("This space is blocked").await;
    t.max.send_page("New", "new");
    let text = t.max.expect("<b>corp/team</b> is blocked").await;
    assert!(text.contains("clanker.junker@gmail.com"), "{text}");
    t.anna.say("/invite");
    t.anna.expect("<b>corp/team</b> is blocked").await;
    boss.say(&invite);
    boss.expect("invite is not valid").await;
    t.anna.say("/spaces");
    t.anna.expect("⛔ blocked").await;
    assert_eq!(t.world.lock().pulls.len(), 1);

    // Pages can be deleted.
    t.max.delete("plan").await;

    // Neither the owner's GitHub account nor another administrator gets around it.
    t.world.lock().installations.insert(1, vec![1, 2]);
    let link = t.anna.connect_link().await;
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    let reply = browser.connect(&link).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.body.contains("This GitHub account is blocked"));
    let link = boss.connect_link().await;
    let reply = browser.connect(&link).await;
    assert_eq!(
        reply.status,
        StatusCode::FORBIDDEN,
        "another Telegram account"
    );
    let mut browser = Browser::new(&t.world, &t.bot, "boss");
    boss.connect(&mut browser).await;
    boss.expect("<b>corp/team</b> cannot be connected").await;

    t.adam.say("/blocked");
    t.adam.expect("Press to unblock").await;
    t.adam.press("Unblock corp/team");
    t.adam.expect("Not blocked anymore: <b>corp/team</b>").await;
    t.adam.expect("Nobody and nothing is blocked").await;
    t.max.publish("New").await;
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    t.anna.connect(&mut browser).await;
    t.anna.expect("<b>anna/blog</b> is connected").await;
    compared(&t.db.pool, &t.anna).await;
    t.bot.stop().await;
    t.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_person_can_only_delete_their_data() {
    let Some(mut t) = team(|_| ()).await else {
        return;
    };
    t.max.publish("Plan").await;
    t.anna.expect("Max published a page").await;
    let invite = t.olga.invite("/invite").await;
    let pending = t.anna.connect_link().await;

    let own_id = t.adam.id;
    t.adam.say(&format!("/block {own_id}"));
    t.adam.expect("I will not block you").await;
    t.adam.say("/block @nobody");
    t.adam.expect("I don't know @nobody").await;
    let details = "Their spaces will be blocked too";
    t.adam.block("@anna_real", details).await;

    for text in ["/list", "/start", "/connect", &invite, "hello"] {
        t.anna.say(text);
        t.anna.expect("Your access to this bot is closed").await;
    }
    t.anna.press("Take down");
    t.anna.expect("Your access to this bot is closed").await;
    t.anna.say("/privacy");
    t.anna.expect("What I store").await;
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    let reply = browser.open(&pending).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "cancelled");

    // She cannot publish through a friend either, who can still delete.
    t.max.send_page("New", "new");
    t.max.expect("<b>corp/team</b> is blocked").await;
    t.max.delete("plan").await;
    // The space is not blocked on its own.
    t.adam.say("/unblock corp/team");
    t.adam
        .expect("is still blocked, together with something else")
        .await;

    // Deleting the data does not lift the block, nor does another Telegram account.
    t.anna.say("/forget_me");
    let text = t.anna.expect("Delete your data from the bot?").await;
    assert!(text.contains("• <b>corp/team</b>"), "{text}");
    t.anna.press("Yes, delete my data");
    t.anna.expect("Your data is deleted").await;
    t.max.expect("The space <b>corp/team</b> is closed").await;
    t.anna.say("/start");
    t.anna.expect("Your access to this bot is closed").await;
    let mut second = Person::new("Anna2", &t.world);
    let link = second.connect_link().await;
    let reply = browser.connect(&link).await;
    assert!(reply.body.contains("This GitHub account is blocked"));
    second
        .connect(&mut Browser::new(&t.world, &t.bot, "boss"))
        .await;
    second.expect("<b>corp/team</b> cannot be connected").await;

    // The administrator sees only the ids now.
    let name = format!("Telegram ID {}", t.anna.id);
    t.adam.say("/blocked");
    t.adam.expect("Press to unblock").await;
    t.adam.press(&format!("Unblock {name}"));
    t.adam.expect("Not blocked anymore").await;
    t.anna.connect(&mut browser).await;
    t.anna.expect("You are the owner of this space").await;
    compared(&t.db.pool, &t.anna).await;
    t.bot.stop().await;
    t.db.drop().await;
}

/// The database knows nothing about a repository after its owner has deleted their
/// data, but its pages are still online.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_is_blocked_after_its_owner_has_left() {
    let Some(mut t) = team(|_| ()).await else {
        return;
    };
    t.world.lock().installations.insert(1, vec![1, 2]);
    // Another administrator, who may connect it in his turn.
    let blog = repo("anna", "blog", &["anna", "boss"]);
    t.world.lock().repos.insert(2, blog);
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    t.anna.connect(&mut browser).await;
    t.anna.expect("<b>anna/blog</b> is connected").await;
    compared(&t.db.pool, &t.anna).await;
    t.anna.send_page("Trip", "bad page");
    t.anna.expect("Which space should").await;
    t.anna.press("anna/blog");
    t.anna.expect("Address:").await;
    t.anna.press("Publish");
    t.anna.expect("is online").await;
    t.anna.say("/forget_me");
    t.anna.expect("Delete your data from the bot?").await;
    t.anna.press("Yes, delete my data");
    t.anna.expect("Your data is deleted").await;

    // GitHub is silent: the ids can be given by hand.
    let page = "https://anna.github.io/blog/trip/";
    t.world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    t.adam.say(&format!("/block {page}"));
    let text = t.adam.expect("GitHub did not answer").await;
    assert!(text.contains("https://api.github.com/repos/anna/blog"));
    t.world.lock().github_failure = None;
    t.adam.say("/block https://anna.github.io/other/");
    let text = t
        .adam
        .expect("GitHub does not show such a repository")
        .await;
    assert!(text.contains("/repos/anna/other"), "{text}");
    for wrong in ["repo:x", "github:"] {
        t.adam.say(&format!("/block {wrong}"));
        t.adam.expect("Send /block or /unblock with").await;
    }

    let owner = format!("GitHub account {}", github_id("anna"));
    t.adam
        .block(page, "Block the repository <b>anna/blog</b>?")
        .await;
    // Two repositories may be behind the wrong link; this one needed no such request.
    assert_eq!(t.world.lock().anonymous, 2);
    let mut second = Person::new("Anna2", &t.world);
    let link = second.connect_link().await;
    let reply = browser.connect(&link).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(reply.body.contains("This GitHub account is blocked"));
    let mut boss = Browser::new(&t.world, &t.bot, "boss");
    second.connect(&mut boss).await;
    second.expect("Which repository").await;
    second.press("anna/blog");
    second.expect("<b>anna/blog</b> cannot be connected").await;

    // Unblocking finds it in the same way, now without the App.
    let installations = std::mem::take(&mut t.world.lock().installations);
    t.adam.say("/unblock anna/blog");
    t.adam.expect("Not blocked anymore: <b>anna/blog</b>").await;
    assert_eq!(t.world.lock().anonymous, 3);
    t.adam.say("/block https://github.com/corp/team");
    let text = t
        .adam
        .expect("Block the repository <b>corp/team</b>?")
        .await;
    assert!(text.contains("The owner is an organization"), "{text}");
    t.adam.press("Cancel");
    t.adam.expect("Nobody was blocked").await;

    // By the ids. Each block is on its own.
    t.world.lock().installations = installations;
    t.adam.say("/block repo:77");
    t.adam.expect("Its owner is not blocked").await;
    t.adam.block("repo:2", "Block the repository 2?").await;
    second.press("anna/blog");
    second.expect("<b>anna/blog</b> cannot be connected").await;
    let id = format!("github:{}", github_id("anna"));
    t.adam.block(&id, &format!("Block the {owner}?")).await;
    let link = second.connect_link().await;
    let reply = browser.connect(&link).await;
    assert!(reply.body.contains("This GitHub account is blocked"));
    t.adam.say("/blocked");
    t.adam.expect("Press to unblock").await;
    t.adam.press(&format!("Unblock {owner}"));
    t.adam.expect("Not blocked anymore").await;
    t.adam.press("Unblock repository 2");
    t.adam.expect("Not blocked anymore").await;
    second.press("anna/blog");
    second.expect("<b>anna/blog</b> is connected").await;
    compared(&t.db.pool, &second).await;

    // Renamed since: the old name is in the database, the new one is on GitHub.
    t.world.lock().repos.get_mut(&2).unwrap().name = "diary".into();
    t.adam.say("/block https://anna.github.io/diary/trip/");
    t.adam.expect("Block the space <b>anna/blog</b>?").await;

    // The main site matches every address of the owner, except for other sites.
    let main = repo("anna", "anna.github.io", &["anna", "boss"]);
    t.world.lock().repos.insert(3, main);
    // Named like a page of the main site, but has no site of its own.
    let mut trip = repo("anna", "trip", &["anna"]);
    trip.pages = None;
    t.world.lock().repos.insert(4, trip);
    let site = db::Repo {
        id: 3,
        owner: "anna".into(),
        name: "anna.github.io".into(),
    };
    let (who, url) = (person(second.id), "https://anna.github.io");
    db::connect_space(&t.db.pool, &who, 1, &site, 1, url, 5)
        .await
        .unwrap();
    sqlx::query("DELETE FROM spaces WHERE repo_id = 2")
        .execute(&t.db.pool)
        .await
        .unwrap();
    for (link, question) in [
        (
            "https://anna.github.io/diary/",
            "the repository <b>anna/diary</b>?",
        ),
        (
            "https://anna.github.io/trip/",
            "the space <b>anna/anna.github.io</b>?",
        ),
        (
            "https://anna.github.io",
            "the space <b>anna/anna.github.io</b>?",
        ),
    ] {
        t.adam.say(&format!("/block {link}"));
        t.adam.expect(question).await;
    }
    t.world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    t.adam.say("/block https://anna.github.io/diary/");
    t.adam.expect("the space <b>anna/anna.github.io</b>?").await;
    t.bot.stop().await;
    t.db.drop().await;
}

/// Rows that mention a person, by "table.column". Looks at every column that may have
/// a Telegram id, so a new table cannot be forgotten.
async fn traces(pool: &PgPool, tg_id: i64) -> Vec<String> {
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND data_type = 'bigint' ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut found = Vec::new();
    for (table, column) in columns {
        let sql = format!("SELECT count(*) FROM {table} WHERE {column} = $1");
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(tg_id)
            .fetch_one(pool)
            .await
            .unwrap();
        if rows > 0 {
            found.push(format!("{table}.{column}"));
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_deletes_their_data() {
    let Some(mut t) = team(|_| ()).await else {
        return;
    };
    // Someone unknown has nothing to delete.
    let mut boss = Person::new("Boss", &t.world);
    boss.say("/forget_me");
    boss.expect("I have no data about you").await;

    // Max: pages in two spaces of other people, a draft, an attempt to connect.
    t.max.publish("Plan").await;
    let text = t.anna.expect("Max published a page").await;
    assert!(text.contains("Plan"), "{text}");
    let invite = t.olga.invite("/invite").await;
    t.max.say(&invite);
    t.max.expect("You were added").await;
    t.olga.expect("Max joined").await;
    t.max.send_page("Notes", "draft");
    t.max.expect("Which space should").await;
    t.max.connect_link().await;
    assert!(!traces(&t.db.pool, t.max.id).await.is_empty());

    t.max.say("/forget_me");
    let text = t.max.expect("Delete your data from the bot?").await;
    assert!(
        text.contains("You have 1 page in other people's spaces."),
        "{text}"
    );
    assert!(!text.contains("Your spaces"), "{text}");
    t.max.press("Cancel");
    t.max.expect("Nothing was deleted").await;

    // Not while something is on its way.
    t.max.say("/forget_me");
    t.max.expect("Delete your data from the bot?").await;
    let max = t.max.id;
    let set = |sql: &'static str| {
        let pool = t.db.pool.clone();
        async move {
            let done = sqlx::query(sql).bind(max).execute(&pool).await.unwrap();
            assert!(done.rows_affected() > 0, "{sql}");
        }
    };
    for (busy, idle) in [
        (
            "UPDATE publications SET status = 'merged' WHERE tg_id = $1",
            "UPDATE publications SET status = 'deployed' WHERE tg_id = $1",
        ),
        (
            "UPDATE pending_uploads SET publishing = true WHERE tg_id = $1",
            "UPDATE pending_uploads SET publishing = false WHERE tg_id = $1",
        ),
        (
            "UPDATE pages SET deleting_since = now() WHERE author_tg_id = $1",
            "UPDATE pages SET deleting_since = NULL WHERE author_tg_id = $1",
        ),
    ] {
        set(busy).await;
        t.max.press("Yes, delete my data");
        t.max.expect("Try again in about 10 minutes").await;
        assert!(traces(&t.db.pool, max)
            .await
            .contains(&"users.tg_id".into()));
        set(idle).await;
    }

    t.max.press("Yes, delete my data");
    t.max.expect("Your data is deleted").await;
    // Kept for an hour: otherwise deleting would reset the limit.
    let left = traces(&t.db.pool, t.max.id).await;
    assert_eq!(left, ["connect_attempts.tg_id"]);
    // Anna gets the page, and nobody tells her whose it was. Olga had none of his.
    let text = t.anna.expect("yours now: 1 page.").await;
    assert!(!text.contains("Max"), "{text}");
    assert_eq!(t.olga.unread(), Vec::<String>::new());
    t.anna.say("/members");
    let text = t.anna.expect("Members of").await;
    assert!(!text.contains("Max"), "{text}");
    t.anna.delete("plan").await;

    // Writing to the bot does not bring the data back.
    t.max.say("/spaces");
    t.max.expect("You have no spaces yet").await;
    assert_eq!(traces(&t.db.pool, t.max.id).await, left);

    // Now the owner of a space with a page of a member.
    let invite = t.anna.invite("/invite").await;
    boss.say(&invite);
    boss.expect("You were added").await;
    boss.publish("Boss page").await;
    let link = "• my access to your repositories";
    t.anna.say("/forget_me");
    let text = t.anna.expect("Delete your data from the bot?").await;
    assert!(text.contains(link) && text.contains("• <b>corp/team</b>"));
    t.anna.press("Yes, delete my data");
    t.anna.expect("Your data is deleted").await;
    let text = boss.expect("The space <b>corp/team</b> is closed").await;
    assert!(!text.contains("Anna"), "{text}");
    let left = traces(&t.db.pool, t.anna.id).await;
    assert_eq!(left, ["connect_attempts.tg_id"]);
    let pages: i64 = sqlx::query_scalar("SELECT count(*) FROM pages")
        .fetch_one(&t.db.pool)
        .await
        .unwrap();
    assert_eq!(pages, 0);
    // The site and the repository are not touched.
    assert!(t
        .world
        .lock()
        .main()
        .contains_key("pages/boss-page/index.html"));
    // She may start again, from scratch.
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    t.anna.connect(&mut browser).await;
    t.anna.expect("You are the owner of this space").await;
    compared(&t.db.pool, &t.anna).await;
    t.bot.stop().await;
    t.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits() {
    let Some(mut t) = team(|cfg| {
        cfg.max_spaces_per_person = 1;
        cfg.max_members_per_space = 2;
        cfg.connects_per_hour = 4;
        cfg.max_drafts_bytes = 1500;
    })
    .await
    else {
        return;
    };
    let mut boss = Person::new("Boss", &t.world);

    // Members. A refused guest does not use up the invite.
    t.anna.say("/invite 3");
    t.anna.expect("from 1 to 2").await;
    let invite = t.anna.invite("/invite").await;
    boss.say(&invite);
    boss.expect("no room for more members").await;
    t.max.say(&invite);
    t.max.expect("already a member").await;
    t.anna.say("/members");
    t.anna.expect("Members of").await;
    t.anna.press("Remove Max");
    t.anna.expect("Remove Max").await;
    t.anna.press("Yes, remove");
    t.anna.expect("Member removed").await;
    boss.say(&invite);
    boss.expect("You were added").await;

    // Spaces. Disconnected ones do not count, and one can come back.
    t.world.lock().installations.insert(1, vec![1, 2]);
    let mut browser = Browser::new(&t.world, &t.bot, "anna");
    t.anna.connect(&mut browser).await;
    t.anna.expect("reached the limit of 1 space.").await;
    t.anna.disconnect("corp/team").await;
    t.anna.connect(&mut browser).await;
    t.anna.expect("Which repository").await;
    t.anna.press("anna/blog");
    t.anna.expect("<b>anna/blog</b> is connected").await;
    compared(&t.db.pool, &t.anna).await;
    t.anna.press("corp/team");
    t.anna.expect("reached the limit of 1 space.").await;
    t.anna.disconnect("anna/blog").await;
    t.anna.press("corp/team");
    t.anna.expect("Its pages and members are back").await;
    compared(&t.db.pool, &t.anna).await;

    // Attempts: `team` has made one, and two here.
    t.anna.connect_link().await;
    t.anna.say("/connect");
    t.anna
        .expect("The limit is 4 attempts to connect per hour")
        .await;
    sqlx::query("UPDATE connect_attempts SET created_at = now() - interval '61 minutes'")
        .execute(&t.db.pool)
        .await
        .unwrap();
    t.anna.connect_link().await;

    // Drafts: the size of all of them, then the number for one person.
    let filler = "x".repeat(900);
    t.anna.send_page("Big", &filler);
    t.anna.expect("Address:").await;
    boss.send_page("Big too", &filler);
    boss.expect("Please try again later").await;
    t.anna.press("Cancel");
    t.anna.expect("was not published").await;
    boss.send_page("Big too", &filler);
    boss.expect("Address:").await;
    boss.press("Cancel");
    boss.expect("was not published").await;
    t.anna.send_page("Oldest", "1");
    t.anna.expect("Address:").await;
    let (oldest, _) = t.anna.button("Publish").unwrap();
    for n in ["2", "3", "4", "5", "6"] {
        t.anna.send_page("Newer", n);
        t.anna.expect("Address:").await;
    }
    let drafts: Vec<String> = sqlx::query_scalar("SELECT title FROM pending_uploads")
        .fetch_all(&t.db.pool)
        .await
        .unwrap();
    assert_eq!(drafts, ["Newer"; 5]);
    // Only the first message is left to press.
    let chat = t.anna.id;
    (t.world.lock().chats.get_mut(&chat).unwrap()).retain(|id, _| *id == oldest);
    t.anna.press("Publish");
    t.anna.expect("gave way to newer ones").await;
    t.bot.stop().await;
    t.db.drop().await;
}
