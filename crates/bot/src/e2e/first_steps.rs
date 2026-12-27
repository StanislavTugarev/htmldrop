//! What people see before they have published anything.

use super::connect::with_creators;
use super::*;
use crate::config::SpaceCreators;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everyone_is_told_what_to_do_next() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    let mut max = Person::new("Max", &world);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id, anna.id]));
    let bot = Process::start(&db.url, &cfg, false).await;

    // Strangers learn nothing about the bot but how to get in.
    for text in ["/start", "/guide", "/help", "/list", "hello"] {
        max.say(text);
        max.expect("open an invite link from the owner").await;
    }

    // Anna may connect a repository and has none.
    for text in ["/start", "/list", "hello"] {
        anna.say(text);
        let text = anna.expect("To begin, connect one").await;
        assert!(text.contains("3. Send /connect."), "{text}");
    }
    anna.say("/guide");
    let guide = anna
        .expect("Make a web page: [describe the page here]")
        .await;
    assert!(guide.contains("connect your own repository"), "{guide}");
    assert!(guide.contains("Pages are public"), "{guide}");
    anna.say("/help");
    let help = anna.expect("/connect — ").await;
    assert!(!help.contains("/invite"), "{help}");
    anna.say("/spaces");
    anna.expect("You have no spaces yet. Send /connect").await;

    // Olga has a space, and nothing in it.
    olga.say("/start");
    let text = olga.expect("to publish the first page").await;
    assert!(text.contains("/guide") && text.contains("/site"), "{text}");
    assert!(!text.contains("/invite 5"), "not the whole help: {text}");
    olga.say("/list");
    let text = olga.expect("There are no pages in <b>test-owner/").await;
    assert!(text.contains("/guide"), "{text}");
    olga.say("/members");
    olga.expect("Nobody else is here yet").await;
    olga.say("/help");
    let help = olga.expect("/invite 5").await;
    assert!(!help.contains("block"), "{help}");
    olga.say("How do I publish?");
    olga.expect("Send me the file as a document").await;
    olga.send(json!({ "photo": [
        { "file_id": "x", "file_unique_id": "x", "file_size": 1, "width": 1, "height": 1 },
    ]}));
    olga.expect("Send me the file as a document").await;

    // Max comes by an invite.
    olga.say("/invite");
    let invite = olga.expect("Valid for: 1 use\n").await;
    let code = invite.rsplit("start=").next().unwrap();
    max.say(&format!("/start {code}"));
    let text = max.expect("You were added").await;
    assert!(
        text.contains("/guide") && text.contains("/privacy"),
        "{text}"
    );
    olga.expect("Max joined").await;
    olga.say("/members");
    let text = olga.expect("Members of").await;
    assert!(!text.contains("Nobody else"), "{text}");
    max.say("/guide");
    let guide = max.expect("Make a web page").await;
    assert!(!guide.contains("/connect"), "{guide}");

    // Olga's page is not a page of his.
    olga.publish("Rules").await;
    max.say("/start");
    max.expect("to publish the first page").await;
    max.say("/list");
    max.expect("You have no pages in <b>").await;
    olga.say("/start");
    olga.expect("to publish one more page").await;
    max.publish("Plan").await;
    max.say("/start");
    max.expect("to publish one more page").await;

    // Out again, by himself.
    max.say("/spaces");
    max.expect("— member").await;
    let name = {
        let w = world.lock();
        let repo = w.repos.values().next().unwrap();
        format!("{}/{}", repo.owner, repo.name)
    };
    max.press(&format!("Leave {name}"));
    max.expect("You have 1 page there").await;
    max.press("Yes, leave");
    max.expect("You have no spaces yet. To get into one, open an invite link")
        .await;
    bot.stop().await;
    db.drop().await;
}
