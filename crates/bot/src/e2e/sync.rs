//! Leaving a space, replacing a page, and comparing the list with the repository.

use super::connect::with_creators;
use super::*;
use crate::config::SpaceCreators;

/// Olga's space with Max in it.
struct Shared {
    db: OwnDb,
    world: World,
    bot: Process,
    olga: Person,
    max: Person,
}

async fn shared(change: impl Fn(&mut Config)) -> Option<Shared> {
    let db = OwnDb::create().await?;
    let (world, mut olga, mut cfg) = start_world(&db.pool).await;
    change(&mut cfg);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    let mut max = Person::new("Max", &world);
    olga.say("/invite");
    let invite = olga.expect("start=inv_").await;
    max.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    max.expect("You were added").await;
    olga.expect("Max joined").await;
    Some(Shared {
        db,
        world,
        bot,
        olga,
        max,
    })
}

impl Shared {
    async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.db.pool).await.unwrap();
    }

    /// Everything published so far was an hour ago, and so was the last comparison.
    async fn hour_later(&self) {
        self.sql(
            "UPDATE publications SET created_at = created_at - interval '1 hour';
             UPDATE pages SET updated_at = updated_at - interval '1 hour';
             UPDATE spaces SET next_sync_at = NULL, next_sync_confirm_at = NULL",
        )
        .await;
    }

    /// "path|title|author's first name" of all pages, sorted.
    async fn pages(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT path || '|' || title || '|' || u.first_name
             FROM pages JOIN users u ON u.tg_id = author_tg_id ORDER BY path COLLATE \"C\"",
        )
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    /// Someone adds a page to the repository without the bot.
    fn add(&self, path: &str, meta: Option<&str>) {
        let mut w = self.world.lock();
        let files = w.main_mut();
        files.insert(format!("{path}/index.html"), format!("page {path}"));
        if let Some(meta) = meta {
            files.insert(format!("{path}/meta.json"), meta.to_string());
        }
    }

    fn remove(&self, path: &str) {
        let prefix = format!("{path}/");
        let mut w = self.world.lock();
        w.main_mut().retain(|p, _| !p.starts_with(&prefix));
    }

    /// The bot has compared the list and has nothing to say.
    async fn quiet_list(&mut self) {
        self.olga.say("/list");
        self.olga.expect("total").await;
        for _ in 0..500 {
            let next: Option<bool> = sqlx::query_scalar(
                "SELECT next_sync_at > now() + interval '2 minutes' FROM spaces",
            )
            .fetch_one(&self.db.pool)
            .await
            .unwrap();
            if next == Some(true) {
                assert_eq!(self.olga.unread(), Vec::<String>::new());
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("not compared");
    }

    async fn stop(self) {
        self.bot.stop().await;
        self.db.drop().await;
    }
}

impl Person {
    /// Presses a button that was meant for somebody else.
    fn press_forwarded(&self, data: &str) {
        let mut w = self.world.lock();
        let id = w.id();
        w.updates.push(json!({ "update_id": id, "callback_query": {
            "id": format!("{}:1", self.id), "chat_instance": "1", "from": self.user(),
            "message": message(self.id, 1), "data": data,
        }}));
    }
}

fn meta(title: &str) -> String {
    json!({
        "title": title, "description": "", "listed": true,
        "published_at": "2026-01-01T00:00:00Z", "updated_at": "2099-01-01T00:00:00Z",
    })
    .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_leaves_a_space() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    t.max.publish("Plan").await;
    t.olga.expect("Max published a page").await;
    t.olga.publish("Rules").await;
    t.max.send_page("Draft", "draft");
    t.max.expect("Address:").await;
    t.max.say("/list");
    t.max.expect("1 total").await;
    t.max.press("Replace 1");
    t.max.expect("Send me the new .html file for “Plan”").await;

    // The owner can only disconnect.
    t.olga.say("/spaces");
    let name = t.olga.expect("Your spaces").await;
    let name = name.split("<b>").nth(1).unwrap().split("</b>").next();
    let name = name.unwrap().to_string();
    assert!(t.olga.button(&format!("Leave {name}")).is_none());

    t.max.say("/spaces");
    t.max.expect("Your spaces").await;
    assert!(t.max.button(&format!("Disconnect {name}")).is_none());
    t.max.press(&format!("Leave {name}"));
    t.max.expect("Your pages there: 1.").await;
    t.max.press("Cancel");
    t.max.expect("Your spaces").await;
    t.max.press(&format!("Leave {name}"));
    t.max.expect("Your pages there: 1.").await;
    t.max.press("Yes, leave");
    t.max.expect("You have left the space").await;
    t.max.expect("You have no spaces yet").await;
    t.olga.expect("Max has left").await;

    let left: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM pending_uploads), (SELECT count(*) FROM replacements)",
    )
    .fetch_one(&t.db.pool)
    .await
    .unwrap();
    assert_eq!(left, (0, 0));
    assert_eq!(
        t.pages().await,
        ["pages/plan|Plan|Max", "pages/rules|Rules|Olga"]
    );
    t.max.say("/list");
    t.max.expect("by invitation only").await;

    // Back again, the page is his again.
    t.olga.say("/invite");
    let invite = t.olga.expect("start=inv_").await;
    let code = invite.rsplit("start=").next().unwrap();
    t.max.say(&format!("/start {code}"));
    t.max.expect("You were added").await;
    t.max.say("/list");
    t.max.expect("Your pages").await;
    t.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_is_replaced_at_the_same_address() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    // An unlisted page: a new file would get another address.
    t.max.send_page("Secret", "first");
    t.max.expect("Address:").await;
    t.max.press("Make unlisted");
    t.max.expect("/site/p/").await;
    t.max.press("Publish");
    t.max.expect("Done").await;
    t.olga.expect("Max published an unlisted page").await;
    let path = t.pages().await[0].split('|').next().unwrap().to_string();

    t.max.say("/list");
    t.max.expect("1 total").await;
    t.max.press("Replace 1");
    t.max.expect("for “Secret”").await;
    t.max.press("Cancel");
    t.max.expect("the page stays as it is").await;
    t.max.press("Replace 1");
    t.max.expect("for “Secret”").await;
    t.max.send(json!({ "document": {
        "file_id": "x", "file_unique_id": "x", "file_size": 1, "file_name": "a.pdf",
    }}));
    t.max.expect(".html").await;
    t.max.send_page("Better", "second");
    let text = t.max.expect("This replaces the page “Secret”").await;
    let url = path.trim_start_matches("pages/");
    assert!(text.contains(&format!("/site/{url}/")), "{text}");
    assert!(text.contains("stays in the repository's git history"));
    assert!(text.contains("<b>Better</b>"));
    for label in ["Change slug", "Make listed", "Publish"] {
        let (newest, _) = t.max.button("Replace the page").unwrap();
        assert!(t.max.button(label).is_none_or(|(id, _)| id != newest));
    }
    t.max.press("Replace the page");
    t.max.expect("Done").await;
    t.olga.expect("Max updated an unlisted page").await;
    assert_eq!(t.pages().await, [format!("{path}|Better|Max")]);
    let index = format!("{path}/index.html");
    assert!(t.world.lock().main()[&index].contains("second"));

    // The owner replaces a member's page; it stays the member's.
    t.olga.say("/list");
    t.olga.expect("1 total").await;
    t.olga.press("Replace 1");
    t.olga.expect("for “Better”").await;
    t.olga.send_page("Best", "third");
    t.olga.expect("This replaces the page “Better”").await;
    t.olga.press("Replace the page");
    t.olga.expect("Done").await;
    assert_eq!(t.pages().await, [format!("{path}|Best|Max")]);

    // One page at a time: the last button counts. Later files are ordinary again.
    t.max.publish("Other").await;
    t.olga.expect("Max published a page").await;
    t.max.say("/list");
    t.max.expect("2 total").await;
    t.max.press("Replace 1");
    t.max.expect("for “Other”").await;
    t.max.press("Replace 2");
    t.max.expect("for “Best”").await;
    t.max.send_page("X", "x");
    t.max.expect("This replaces the page “Best”").await;
    t.max.send_page("Y", "y");
    let text = t.max.expect("Address:").await;
    assert!(!text.contains("This replaces"), "{text}");

    // The bot does not wait forever.
    t.max.press("Replace 1");
    t.max.expect("for “Other”").await;
    t.sql("UPDATE replacements SET created_at = now() - interval '16 minutes'")
        .await;
    t.max.send_page("Z", "z");
    let text = t.max.expect("Address:").await;
    assert!(!text.contains("This replaces"), "{text}");
    t.stop().await;
}

/// Everything is checked again when the button is pressed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_is_refused_when_things_have_changed() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    t.max.publish("Plan").await;
    t.olga.expect("Max published a page").await;
    let merged = |t: &Shared| t.world.lock().pulls.len();
    let started = merged(&t);

    // A member cannot replace somebody else's page, not even with a forwarded button.
    t.olga.say("/list");
    t.olga.expect("1 total").await;
    let (_, replace) = t.olga.button("Replace 1").unwrap();
    t.sql("UPDATE pages SET author_tg_id = (SELECT owner_tg_id FROM spaces)")
        .await;
    t.max.press_forwarded(&replace);
    t.max
        .expect("Only the page's author or the space owner")
        .await;
    t.sql(
        "UPDATE pages SET author_tg_id =
           (SELECT tg_id FROM memberships WHERE role = 'member')",
    )
    .await;
    async fn prepare(t: &mut Shared) {
        t.max.say("/list");
        t.max.expect("1 total").await;
        t.max.press("Replace 1");
        t.max.expect("Send me the new").await;
        t.max.send_page("New plan", "new");
        t.max.expect("This replaces").await;
    }

    // Blocked, then being deleted.
    prepare(&mut t).await;
    t.sql(
        "INSERT INTO blocks (target_kind, target_id, kind, id)
         SELECT 'repo', repo_id, 'repo', repo_id FROM spaces",
    )
    .await;
    t.max.press("Replace the page");
    t.max.expect("This space is blocked").await;
    t.max.expect("Nothing was published").await;
    t.max.press("Replace 1");
    t.max.expect("This space is blocked").await;
    t.sql("DELETE FROM blocks").await;
    prepare(&mut t).await;
    t.sql("UPDATE pages SET deleting_since = now()").await;
    t.max.press("Replace the page");
    t.max.expect("already being deleted").await;
    t.sql("UPDATE pages SET deleting_since = NULL").await;

    // The owner is not an administrator anymore; checked as before a publication.
    prepare(&mut t).await;
    t.sql("UPDATE spaces SET admin_checked_at = NULL").await;
    t.world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    t.max.press("Replace the page");
    t.max.expect("Could not publish").await;
    t.world.lock().github_failure = None;

    // The file is gone from the repository, although the list still has the page.
    let files = t.world.lock().main().clone();
    t.remove("pages/plan");
    t.max.press("Replace the page");
    t.max.expect("not in the repository anymore").await;
    *t.world.lock().main_mut() = files;

    // Another page at the same address is not that page.
    prepare(&mut t).await;
    t.sql("UPDATE pages SET id = gen_random_uuid()").await;
    t.max.press("Replace the page");
    t.max.expect("already deleted").await;

    // The same, but while GitHub is being asked about the owner's rights.
    prepare(&mut t).await;
    t.sql("UPDATE spaces SET admin_checked_at = NULL").await;
    t.world.lock().slow_rights = true;
    t.max.press("Replace the page");
    t.max.expect("Publishing").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    t.sql("UPDATE pages SET id = gen_random_uuid()").await;
    t.max.expect("not in the repository anymore").await;
    t.world.lock().slow_rights = false;

    // The page is deleted, with the file on its way and with the draft ready.
    prepare(&mut t).await;
    t.olga.say("/delete plan");
    t.olga.expect("git history").await;
    t.olga.press("Yes, delete");
    t.olga.expect("no longer opens on the site").await;
    t.max.press("Replace the page");
    t.max.expect("already deleted").await;
    t.max.expect("Nothing was published").await;
    assert!(!t.world.lock().main().contains_key("pages/plan/index.html"));

    // He is removed from the space. He has another one, or he would be a stranger.
    t.max.publish("Plan").await;
    t.olga.expect("Max published a page").await;
    prepare(&mut t).await;
    t.max.press("Replace 1");
    t.max.expect("Send me the new").await;
    t.sql(
        "INSERT INTO spaces (id, owner_tg_id, github_owner, github_repo, auth_kind, repo_id,
                             installation_id, owner_github_id, pages_base_url)
         SELECT gen_random_uuid(), tg_id, 'max', 'own', 'app', 77, 1, 1, 'https://s'
         FROM memberships WHERE role = 'member';
         INSERT INTO memberships (space_id, tg_id, role)
         SELECT id, owner_tg_id, 'owner' FROM spaces WHERE repo_id = 77;
         DELETE FROM memberships WHERE role = 'member'",
    )
    .await;
    t.max.press("Replace the page");
    t.max.expect("not available to you anymore").await;
    t.max.send_page("New plan", "new");
    t.max.expect("not available to you anymore").await;
    let drafts: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_uploads")
        .fetch_one(&t.db.pool)
        .await
        .unwrap();
    assert_eq!(drafts, 0);
    assert_eq!(merged(&t), started + 2, "one deletion and one publication");
    t.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_follows_the_repository() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    for title in ["Plan", "Trip"] {
        t.max.publish(title).await;
        t.olga.expect("Max published a page").await;
    }
    t.olga.publish("Rules").await;

    // Just published: left alone, whatever the repository says. Members start nothing.
    let files = t.world.lock().main().clone();
    t.remove("pages/plan");
    t.max.say("/list");
    t.max.expect("2 total").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let untouched: bool = sqlx::query_scalar("SELECT next_sync_at IS NULL FROM spaces")
        .fetch_one(&t.db.pool)
        .await
        .unwrap();
    assert!(untouched);
    t.quiet_list().await;
    t.sql(
        "UPDATE publications SET created_at = created_at - interval '14 minutes';
         UPDATE pages SET updated_at = updated_at - interval '14 minutes';
         UPDATE spaces SET next_sync_at = NULL",
    )
    .await;
    t.quiet_list().await;
    assert_eq!(t.pages().await.len(), 3);

    // Unfinished for longer than 15 minutes: also left alone.
    t.hour_later().await;
    t.sql("UPDATE publications SET status = 'merged' WHERE path = 'pages/plan'")
        .await;
    t.quiet_list().await;
    assert_eq!(t.pages().await.len(), 3);
    t.sql("UPDATE publications SET status = 'deployed'").await;

    // Changed by hand: one page is gone, one has a new title, some are new.
    t.hour_later().await;
    t.add("pages/trip", Some(&meta("Trip <b>2</b> & more")));
    t.add(
        "pages/notes",
        Some(&meta(&format!("  Long\n{}", "word ".repeat(100)))),
    );
    t.add("p/abc123", None);
    t.add("pages/broken", Some("{ not json"));
    t.add("pages/huge", Some(&meta(&"x".repeat(17 * 1024))));
    // None of these is a page with a proper address.
    for path in ["pages/Bad Name", "pages/<script>", "pages/p", "p/..x"] {
        t.add(path, Some(&meta("Bad")));
    }
    t.add("pages/trip/old", Some(&meta("Not a page")));
    t.add("docs/x", Some(&meta("Not a page")));
    {
        let mut w = t.world.lock();
        w.main_mut()
            .insert("pages/empty/meta.json".into(), meta("No page"));
        w.blobs_read = 0;
    }
    t.olga.say("/list");
    // First the list as it was.
    t.olga.expect("3 total").await;
    let text = t.olga.expect("compared with the repository").await;
    assert!(
        text.contains(
            "added: 4, removed: 1, renamed: 1, skipped (the folder's name cannot be an address): 4"
        ),
        "{text}"
    );
    // trip, notes and broken. Not the huge one, and not rules, which has not changed.
    assert_eq!(t.world.lock().blobs_read, 3);
    let pages = t.pages().await;
    assert_eq!(pages.len(), 6, "{pages:?}");
    assert_eq!(pages[0], "p/abc123|p/abc123|Olga");
    assert_eq!(pages[1], "pages/broken|pages/broken|Olga");
    assert_eq!(pages[2], "pages/huge|pages/huge|Olga");
    assert!(pages[3].starts_with("pages/notes|Long word word") && pages[3].contains("…|Olga"));
    assert_eq!(pages[4], "pages/rules|Rules|Olga");
    assert_eq!(pages[5], "pages/trip|Trip <b>2</b> & more|Max");
    t.olga.press("Show the list");
    let list = t.olga.expect("6 total").await;
    assert!(
        list.contains("Trip &lt;b&gt;2&lt;/b&gt; &amp; more"),
        "{list}"
    );
    assert!(list.contains("p/abc123</a> (unlisted)"), "{list}");
    let future: i64 = sqlx::query_scalar("SELECT count(*) FROM pages WHERE updated_at > now()")
        .fetch_one(&t.db.pool)
        .await
        .unwrap();
    assert_eq!(future, 0, "dates in the file are not trusted");

    // Nothing changes on GitHub, and nothing is read twice within the hour.
    assert!(t.world.lock().main().contains_key("pages/huge/index.html"));
    t.remove("pages/rules");
    t.olga.say("/list");
    t.olga.expect("6 total").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.olga.unread(), Vec::<String>::new());

    // The page comes back with the author that the bot remembers. A page deleted
    // through the bot and added by hand is another page.
    *t.world.lock().main_mut() = files;
    t.sql("UPDATE spaces SET next_sync_at = NULL").await;
    t.sql(
        "INSERT INTO publications (id, space_id, path, tg_id, action, status, created_at)
         SELECT gen_random_uuid(), id, 'pages/trip', owner_tg_id, 'delete', 'deployed',
                now() - interval '20 minutes' FROM spaces;
         DELETE FROM pages WHERE path = 'pages/trip'",
    )
    .await;
    t.olga.say("/list");
    t.olga.expect("5 total").await;
    t.olga.expect("are not in the repository anymore").await;
    t.olga.press("Remove 4 from the list");
    t.olga.expect("removed: 4").await;
    assert_eq!(
        t.pages().await,
        [
            "pages/plan|Plan|Max",
            "pages/rules|Rules|Olga",
            "pages/trip|Trip|Olga"
        ]
    );
    t.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_pages_are_not_removed_without_a_question() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    let names = ["a1", "a2", "a3", "a4", "a5", "a6", "a7"];
    for name in names {
        t.add(&format!("pages/{name}"), Some(&meta(name)));
    }
    for name in ["d1", "d2", "d3", "d4"] {
        t.add(&format!("pages/{name}"), Some(&meta(name)));
    }
    t.olga.say("/list");
    t.olga.expect("There are no pages").await;
    t.olga.expect("added: 11").await;

    // Four pages, but not most of the list.
    t.hour_later().await;
    for name in ["d1", "d2", "d3", "d4"] {
        t.remove(&format!("pages/{name}"));
    }
    t.olga.say("/list");
    t.olga.expect("removed: 4").await;

    // GitHub does not list everything: nothing is missing, but new pages count.
    t.hour_later().await;
    t.world.lock().truncated_trees = true;
    t.remove("pages/a1");
    t.add("pages/b1", Some(&meta("b1")));
    t.olga.say("/list");
    let text = t.olga.expect("compared with the repository").await;
    assert!(
        text.contains("added: 1.") && !text.contains("removed"),
        "{text}"
    );
    t.world.lock().truncated_trees = false;

    // Three pages at most without a question.
    t.hour_later().await;
    t.remove("pages/a2");
    t.remove("pages/a3");
    t.olga.say("/list");
    t.olga.expect("removed: 3").await;
    assert_eq!(t.pages().await.len(), 5);

    // Four of five is most of the list. New pages are added all the same.
    t.hour_later().await;
    for name in ["a4", "a5", "a6", "a7"] {
        t.remove(&format!("pages/{name}"));
    }
    t.add("pages/c1", Some(&meta("c1")));
    t.olga.say("/list");
    let text = t
        .olga
        .expect("4 pages of the list are not in the repository")
        .await;
    assert!(text.contains("added: 1"), "{text}");
    assert_eq!(t.pages().await.len(), 6);
    t.olga.press("Keep them");
    t.olga.expect("the list stays as it is").await;
    assert_eq!(t.pages().await.len(), 6);

    // The answer is about four pages, not about more.
    t.hour_later().await;
    t.olga.say("/list");
    t.olga
        .expect("4 pages of the list are not in the repository")
        .await;
    t.remove("pages/b1");
    // Nobody else can press it.
    let (_, data) = t.olga.button("Remove 4 from the list").unwrap();
    t.max.press_forwarded(&data);
    t.max.expect("Only the space owner").await;
    t.olga.press("Remove 4 from the list");
    t.olga
        .expect("5 pages of the list are not in the repository")
        .await;
    assert_eq!(t.pages().await.len(), 6);
    // The next answer in a minute; the button stays.
    t.olga.press("Remove 5 from the list");
    t.olga.expect("Try again in a minute").await;
    t.sql("UPDATE spaces SET next_sync_confirm_at = next_sync_confirm_at - interval '1 minute'")
        .await;
    t.olga.press("Remove 5 from the list");
    t.olga.expect("removed: 5").await;
    assert_eq!(t.pages().await, ["pages/c1|c1|Olga"]);

    // The whole list, but only one page.
    t.hour_later().await;
    t.remove("pages/c1");
    t.olga.say("/list");
    t.olga.expect("removed: 1").await;
    assert_eq!(t.pages().await, Vec::<String>::new());
    t.stop().await;
}

/// The data of a button can be sent again and again, whatever the chat shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_presses_make_one_comparison() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    for n in 0..5 {
        t.add(&format!("pages/a{n}"), Some(&meta("A")));
    }
    t.olga.say("/list");
    t.olga.expect("added: 5").await;
    t.hour_later().await;
    for n in 0..5 {
        t.remove(&format!("pages/a{n}"));
    }
    t.olga.say("/list");
    t.olga
        .expect("5 pages of the list are not in the repository")
        .await;
    let (_, data) = t.olga.button("Remove 5 from the list").unwrap();
    let refused = |t: &Shared| {
        let unread = t.olga.unread();
        unread
            .iter()
            .filter(|s| s.contains("Try again in a minute"))
            .count()
    };

    // Another comparison is running, by this or another process.
    t.world.lock().trees_read = 0;
    t.sql("UPDATE spaces SET syncing_until = now() + interval '1 minute', next_sync_at = NULL")
        .await;
    t.olga.press_forwarded(&data);
    t.olga.expect("Try again in a minute").await;
    t.olga.say("/list");
    t.olga.expect("5 total").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.world.lock().trees_read, 0);
    // It has crashed: its minute is over.
    t.sql("UPDATE spaces SET syncing_until = now(), next_sync_at = now() + interval '1 hour'")
        .await;

    for _ in 0..10 {
        t.olga.press_forwarded(&data);
    }
    for _ in 0..500 {
        if refused(&t) == 9 && t.pages().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(refused(&t), 9);
    assert_eq!(t.world.lock().trees_read, 1);
    let running: bool = sqlx::query_scalar("SELECT syncing_until IS NOT NULL FROM spaces")
        .fetch_one(&t.db.pool)
        .await
        .unwrap();
    assert!(!running);
    t.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_former_administrator_compares_nothing() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    t.olga.publish("Rules").await;
    t.hour_later().await;
    t.add("pages/new", Some(&meta("New")));
    t.remove("pages/rules");
    t.sql("UPDATE spaces SET admin_checked_at = now() - interval '25 hours'")
        .await;

    // GitHub is silent: the old list, and a word about it.
    t.world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    t.olga.say("/list");
    t.olga.expect("1 total").await;
    t.olga.expect("The list may be out of date").await;
    t.world.lock().github_failure = None;
    // Not again within a minute.
    t.olga.say("/list");
    t.olga.expect("1 total").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.olga.unread(), Vec::<String>::new());
    assert_eq!(t.pages().await, ["pages/rules|Rules|Olga"]);

    for repo in t.world.lock().repos.values_mut() {
        repo.admins.clear();
    }
    t.world.lock().blobs_read = 0;
    t.sql("UPDATE spaces SET next_sync_at = NULL").await;
    t.olga.say("/list");
    t.olga.expect("1 total").await;
    t.olga.expect("is not its administrator anymore").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.olga.unread(), Vec::<String>::new());
    assert_eq!(t.pages().await, ["pages/rules|Rules|Olga"]);
    assert_eq!(t.world.lock().blobs_read, 0);
    t.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_space_has_a_limit_of_pages() {
    let Some(mut t) = shared(|cfg| cfg.max_pages_per_space = 3).await else {
        return;
    };
    t.max.publish("Plan").await;
    t.olga.expect("Max published a page").await;
    t.hour_later().await;
    for name in ["a1", "a2", "a3", "a4"] {
        t.add(&format!("pages/{name}"), Some(&meta(name)));
    }
    t.olga.say("/list");
    let text = t.olga.expect("compared with the repository").await;
    assert!(
        text.contains("added: 2.") && text.contains("Not added: 2."),
        "{text}"
    );
    assert_eq!(t.pages().await.len(), 3);

    // Publishing has the same limit; what is there can be changed.
    t.max.send_page("Fourth", "4");
    t.max.expect("Address:").await;
    t.max.press("Publish");
    t.max
        .expect("The space has 3 pages, which is the limit")
        .await;
    t.max.send_page("Plan", "again");
    t.max.expect("You already have a page").await;
    t.max.press("Update existing");
    t.max.expect("Done").await;
    t.olga.expect("Max updated a page").await;
    t.max.say("/list");
    t.max.expect("1 total").await;
    t.max.press("Replace 1");
    t.max.expect("Send me the new").await;
    t.max.send_page("Plan B", "b");
    t.max.expect("This replaces").await;
    t.max.press("Replace the page");
    t.max.expect("Done").await;
    t.stop().await;
}

/// A large repository is read in parts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_repository_takes_several_lists() {
    let Some(mut t) = shared(|_| ()).await else {
        return;
    };
    for n in 0..130 {
        t.add(&format!("pages/n{n}"), Some(&meta(&format!("Page {n}"))));
    }
    t.olga.say("/list");
    t.olga.expect("There are no pages").await;
    let text = t.olga.expect("added: 100.").await;
    assert!(text.contains("Open /list again in a minute"), "{text}");
    assert_eq!(t.world.lock().blobs_read, 100);
    t.olga.say("/list");
    t.olga.expect("100 total").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.olga.unread(), Vec::<String>::new(), "not within a minute");
    t.sql("UPDATE spaces SET next_sync_at = next_sync_at - interval '1 minute'")
        .await;
    // The button does the same as the command.
    t.olga.press("Show the list");
    t.olga.expect("100 total").await;
    let text = t.olga.expect("added: 30.").await;
    assert!(!text.contains("again in a minute"), "{text}");
    assert_eq!(t.world.lock().blobs_read, 130);
    t.stop().await;
}
