//! People who speak different languages, and the language of a site.

use super::connect::{repo, with_creators, Browser};
use super::*;
use crate::config::SpaceCreators;

const OLD_WORKFLOW: &str = "env:\n  BUILD_INDEX_VERSION: v0.1.1\n  BUILD_INDEX_SHA256: abc\n";
const WORKFLOW: &str = ".github/workflows/pages.yml";

async fn stored(pool: &PgPool, person: &Person) -> Option<String> {
    let row: Option<Option<String>> =
        sqlx::query_scalar("SELECT language FROM users WHERE tg_id = $1")
            .bind(person.id)
            .fetch_optional(pool)
            .await
            .unwrap();
    row.flatten()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everybody_reads_their_own_language() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    // Olga was here before the bot knew languages.
    sqlx::query("UPDATE users SET language = NULL")
        .execute(&db.pool)
        .await
        .unwrap();
    olga.language = Some("ru");
    let mut max = Person::new("Max", &world);
    max.language = Some("es-419");
    let mut kurt = Person::new("Kurt", &world);
    kurt.language = Some("de");
    let cfg = webhook_mode(
        Arc::try_unwrap(with_creators(cfg, SpaceCreators::Only(vec![olga.id])))
            .unwrap_or_else(|_| panic!("somebody else has the settings")),
    );
    let bot = Process::start(&db.url, &cfg, true).await;

    // Strangers get it from Telegram, and nothing is stored about them.
    max.say("/start");
    kurt.say("/start");
    bot.deliver(&world).await;
    max.expect("solo por invitación").await;
    kurt.expect("by invitation only").await;
    assert_eq!(stored(&db.pool, &max).await, None);

    // The first message decides; what Telegram says later changes nothing.
    olga.say("/invite");
    bot.deliver(&world).await;
    let invite = olga.expect("Вот приглашение в").await;
    assert!(invite.contains("Действует: 1 использование\n"), "{invite}");
    assert_eq!(stored(&db.pool, &olga).await.as_deref(), Some("ru"));
    olga.language = Some("es");
    olga.say("/help");
    bot.deliver(&world).await;
    olga.expect("Я публикую HTML-страницы").await;

    let code = invite.rsplit("start=").next().unwrap();
    max.say(&format!("/start {code}"));
    bot.deliver(&world).await;
    max.expect("Ahora formas parte del espacio").await;
    olga.expect("Max теперь в пространстве").await;
    assert_eq!(stored(&db.pool, &max).await.as_deref(), Some("es"));

    // A deploy that another process reports: each in their own language.
    world.lock().deploys_broken = true;
    max.send_page("Plan", "by Max");
    bot.deliver(&world).await;
    max.expect("Dirección: ").await;
    max.press("Publicar");
    bot.deliver(&world).await;
    max.expect("ya está en el repositorio").await;
    bot.stop().await;
    let bot = Process::start(&db.url, &cfg, true).await;
    world.lock().fix_deploys();
    max.expect("está en línea").await;
    olga.expect("Новая страница от Max").await;
    // Pull requests are in English for everyone.
    assert_eq!(world.lock().pulls[0].0, "Publish: Plan");

    // `/language`, with a button that the bot has not made.
    max.say("/language");
    bot.deliver(&world).await;
    max.expect("¿En qué idioma").await;
    for data in ["lng:de", "lng:", "lng:RU", "lng:ru'--"] {
        max.press_data(data);
        bot.deliver(&world).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(max.unread(), Vec::<String>::new());
    assert_eq!(stored(&db.pool, &max).await.as_deref(), Some("es"));
    max.press("English");
    bot.deliver(&world).await;
    max.expect("I speak English with you now").await;
    max.say("/list");
    bot.deliver(&world).await;
    max.expect("published by you: 1 page").await;
    assert_eq!(stored(&db.pool, &max).await.as_deref(), Some("en"));
    // A stranger with an old button is still a stranger.
    kurt.press_data("lng:ru");
    bot.deliver(&world).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE tg_id = $1)")
        .bind(kurt.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(!known);

    // Olga leaves; Max reads about it in the language that he has chosen.
    olga.say("/forget_me");
    bot.deliver(&world).await;
    olga.expect("Удалить ваши данные из бота?").await;
    olga.press("Да, удалить мои данные");
    bot.deliver(&world).await;
    olga.expect("Ваши данные удалены").await;
    max.expect("The space <b>").await;
    assert_eq!(stored(&db.pool, &olga).await, None);
    bot.stop().await;
    db.drop().await;
}

/// The common menus follow Telegram. Whoever has chosen another language has their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_menu_follows_the_chosen_language() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    let mut max = Person::new("Max", &world);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    let menu = |person: &Person| world.lock().menus.get(&person.id).cloned();
    // The menu comes after the answer.
    async fn requested(world: &World, times: usize) {
        for _ in 0..500 {
            if world.lock().menu_requests >= times {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(std::mem::take(&mut world.lock().menu_requests), times);
    }
    const RUSSIAN: &str = "/list Опубликованные страницы";
    const SPANISH: &str = "/list Páginas publicadas";

    // Her Telegram is in English, and so is she.
    olga.say("/start");
    olga.expect("I publish HTML pages").await;
    requested(&world, 1).await;
    assert_eq!(menu(&olga), None);
    for (button, answer, expected) in [
        ("Русский", "Теперь я говорю", Some(RUSSIAN)),
        ("Español", "Ahora te hablo", Some(SPANISH)),
        ("English", "I speak English", None),
        ("Русский", "Теперь я говорю", Some(RUSSIAN)),
    ] {
        olga.say("/language");
        olga.expect("").await;
        olga.press(button);
        olga.expect(answer).await;
        requested(&world, 1).await;
        assert_eq!(menu(&olga).as_deref(), expected);
    }

    // `/start` and `/help` bring it up to date, other commands leave it alone.
    for (command, answer) in [("/start", "Здравствуйте!"), ("/help", "Я публикую")]
    {
        world.lock().menus.insert(olga.id, "/old menu".into());
        olga.say(command);
        olga.expect(answer).await;
        requested(&world, 1).await;
        assert_eq!(menu(&olga).as_deref(), Some(RUSSIAN));
    }
    olga.say("/spaces");
    olga.expect("Ваши пространства").await;
    requested(&world, 0).await;
    // Her Telegram becomes Russian too: the common menu will do.
    olga.language = Some("ru");
    olga.say("/start");
    olga.expect("Здравствуйте!").await;
    requested(&world, 1).await;
    assert_eq!(menu(&olga), None);
    olga.language = None;

    // Telegram refuses: the commands work all the same.
    world.lock().menus_broken = true;
    olga.say("/start");
    olga.expect("Здравствуйте!").await;
    olga.say("/language");
    olga.expect("На каком языке").await;
    olga.press("Español");
    olga.expect("Ahora te hablo").await;
    olga.say("/help");
    olga.expect("Publico páginas").await;
    requested(&world, 3).await;
    assert_eq!(olga.unread(), Vec::<String>::new());
    world.lock().menus_broken = false;

    // Strangers have no menu of their own, not even with an old button.
    for text in ["/start", "/help", "/language"] {
        max.say(text);
        max.expect("by invitation only").await;
    }
    max.press_data("lng:ru");
    requested(&world, 0).await;

    // He joins, chooses, leaves, and is back with the language that he has chosen.
    async fn invite(olga: &mut Person) -> String {
        olga.say("/invite");
        let invite = olga.expect("start=inv_").await;
        format!("/start {}", invite.rsplit("start=").next().unwrap())
    }
    max.say(&invite(&mut olga).await);
    max.expect("You were added").await;
    requested(&world, 1).await;
    assert_eq!(menu(&max), None);
    max.say("/language");
    max.expect("Which language").await;
    max.press("Русский");
    max.expect("Теперь я говорю").await;
    requested(&world, 1).await;
    sqlx::query("DELETE FROM memberships WHERE tg_id = $1")
        .bind(max.id)
        .execute(&db.pool)
        .await
        .unwrap();
    world.lock().menus.clear();
    max.say(&invite(&mut olga).await);
    max.expect("Вы добавлены в пространство").await;
    requested(&world, 1).await;
    assert_eq!(menu(&max).as_deref(), Some(RUSSIAN));

    // Nothing is left after `/forget_me`; nothing happens if he changes his mind.
    max.say("/forget_me");
    max.expect("Удалить ваши данные").await;
    max.press("Отмена");
    max.expect("Ничего не удалено").await;
    requested(&world, 0).await;
    max.say("/forget_me");
    max.expect("Удалить ваши данные").await;
    max.press("Да, удалить мои данные");
    max.expect("Ваши данные удалены").await;
    requested(&world, 1).await;
    assert_eq!(menu(&max), None);
    bot.stop().await;
    db.drop().await;
}

/// Pages of `/connect` are in the language of whoever started, not of the browser.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_browser_speaks_like_the_chat() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, _, cfg) = start_world(&db.pool).await;
    let mut anna = Person::new("Anna", &world);
    anna.language = Some("ru");
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![anna.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    world
        .lock()
        .repos
        .insert(1, repo("anna", "blog", &["anna"]));
    world.lock().installations.insert(1, vec![1]);

    // Anna is not in the database yet, and may choose a language.
    anna.say("/start");
    anna.expect("Для начала подключите его").await;
    anna.say("/language");
    anna.expect("На каком языке").await;
    anna.press("Español");
    anna.expect("Ahora te hablo en español").await;
    assert_eq!(stored(&db.pool, &anna).await.as_deref(), Some("es"));

    anna.say("/connect");
    anna.expect("Vamos a conectar").await;
    let link = anna.button("Continuar en el navegador").unwrap().1;
    let mut browser = Browser::new(&world, &bot, "anna");
    let page = browser.open(&link).await.body;
    assert!(page.contains("<html lang=\"es\">"), "{page}");
    assert!(page.contains("Soy yo, continuar a GitHub"), "{page}");
    let sign_in = browser.confirm(&link).await;

    // GitHub fails in the middle: the browser still has the attempt.
    world.lock().github_failure = Some((StatusCode::BAD_GATEWAY, "Bad Gateway"));
    let page = browser.open(&sign_in).await;
    assert_eq!(page.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(page.body.contains("Algo ha salido mal"), "{}", page.body);
    world.lock().github_failure = None;
    // The state is used up now.
    let page = browser.open(&sign_in).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    assert!(
        page.body.contains("Este enlace no funciona"),
        "{}",
        page.body
    );

    let sign_in = browser.confirm(&link).await;
    let page = browser.open(&sign_in).await;
    assert!(
        page.body.contains("Un paso más: el código"),
        "{}",
        page.body
    );
    // Connecting stores her again, and does not change the language that she has chosen.
    sqlx::query("UPDATE connect_requests SET language = 'ru'")
        .execute(&db.pool)
        .await
        .unwrap();
    anna.say(&page.code());
    anna.expect("<b>anna/blog</b> está conectado").await;
    compared(&db.pool, &anna).await;
    assert_eq!(stored(&db.pool, &anna).await.as_deref(), Some("es"));

    // Nobody knows who opens this one, except the browser.
    for (wanted, lang, text) in [
        ("ru-RU,ru;q=0.9,en;q=0.8", "ru", "Эта ссылка не работает"),
        ("es", "es", "Este enlace no funciona"),
        ("de-DE,ru;q=0.5", "en", "This link does not work"),
        ("*", "en", "This link does not work"),
    ] {
        let mut other = Browser::new(&world, &bot, "olga");
        other.language = wanted;
        let page = other.open("https://bot.example/github/connect?t=x").await;
        assert_eq!(page.status, StatusCode::FORBIDDEN);
        assert!(page.body.contains(text), "{}", page.body);
        assert!(page.body.contains(&format!("<html lang=\"{lang}\">")));
    }
    bot.stop().await;
    db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_chooses_the_language_of_the_site() {
    let Some(db) = OwnDb::create().await else {
        return;
    };
    let (world, mut olga, cfg) = start_world(&db.pool).await;
    sqlx::query("UPDATE users SET language = 'ru'")
        .execute(&db.pool)
        .await
        .unwrap();
    let mut max = Person::new("Max", &world);
    let cfg = with_creators(cfg, SpaceCreators::Only(vec![olga.id]));
    let bot = Process::start(&db.url, &cfg, false).await;
    olga.say("/invite");
    let invite = olga.expect("start=inv_").await;
    max.say(&format!(
        "/start {}",
        invite.rsplit("start=").next().unwrap()
    ));
    max.expect("You were added").await;
    let name = {
        let w = world.lock();
        let repo = w.repos.values().next().unwrap();
        format!("{}/{}", repo.owner, repo.name)
    };
    let template = include_str!("../../../../template/.github/workflows/pages.yml");
    let put = |path: &str, text: &str| {
        world.lock().main_mut().insert(path.into(), text.into());
    };
    let site = || world.lock().main().get("site.json").cloned();
    put("site.json", "{\"title\": \"Команда\", \"extra\": [3, 1]}");
    put(WORKFLOW, template);

    let ask = format!("Язык сайта: {name}");
    olga.say("/spaces");
    olga.expect("Ваши пространства").await;
    olga.press(&ask);
    olga.expect("На каком языке сделать главную страницу").await;
    olga.press("Отмена");
    olga.expect("Ваши пространства").await;
    olga.press(&ask);
    olga.expect("На каком языке сделать главную страницу").await;
    let (_, button) = olga.button("Español").unwrap();
    olga.press("Español");
    olga.expect("Меняю язык").await;
    let text = olga.expect("— Español. Сайт пересобирается").await;
    assert!(!text.contains("build-index"), "{text}");
    assert_eq!(
        site().unwrap(),
        "{\n  \"title\": \"Команда\",\n  \"extra\": [\n    3,\n    1\n  ],\n  \"lang\": \"es\"\n}\n"
    );
    assert_eq!(world.lock().pulls[0].0, "Site language: es");
    assert_eq!(world.lock().branches.len(), 1, "the branch is deleted");

    // The same again: nothing to do.
    olga.press_data(&button);
    olga.expect("уже Español. Ничего не изменилось").await;
    assert_eq!(world.lock().pulls.len(), 1);

    // Only the three languages, only the owner, only their space.
    let space = button.split(':').nth(1).unwrap().to_string();
    for code in ["de", "", "RU", "en\"}", "ru:x"] {
        olga.press_data(&format!("sts:{space}:{code}"));
    }
    for data in [format!("sts:{space}:ru"), format!("sta:{space}")] {
        max.press_data(&data);
        max.expect("Only the space owner").await;
    }
    max.press_data(&format!("sts:{}:ru", uuid::Uuid::new_v4()));
    max.expect("not available to you anymore").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(olga.unread(), Vec::<String>::new());
    assert_eq!(world.lock().pulls.len(), 1);

    // An older generator: written at once, and the owner gets the two lines.
    let russian = format!("sts:{space}:ru");
    put(WORKFLOW, OLD_WORKFLOW);
    olga.press_data(&russian);
    let text = olga.expect("Сайт пересобирается").await;
    assert!(text.contains("его собирает build-index v0.1.1"), "{text}");
    let lines: Vec<_> = template
        .lines()
        .filter(|l| l.contains("BUILD_INDEX_"))
        .collect();
    for line in lines
        .iter()
        .filter(|l| l.starts_with("  BUILD_INDEX_") && !l.contains("REPO"))
    {
        assert!(text.contains(line), "{line:?} is not in {text}");
    }
    let edit = format!("https://github.com/{name}/edit/main/{WORKFLOW}");
    assert!(text.contains(&edit), "{text}");
    assert!(site().unwrap().contains("\"lang\": \"ru\""));
    // Asked again before the upgrade: the lines are still there.
    olga.press_data(&russian);
    let text = olga.expect("Ничего не изменилось").await;
    assert!(text.contains("v0.1.1"), "{text}");
    world.lock().main_mut().remove(WORKFLOW);
    olga.press_data(&russian);
    olga.expect("не смог узнать, какая версия").await;
    put(WORKFLOW, template);

    // Somebody edits the file at the same moment: their change is not lost.
    let theirs = "{\"title\": \"Theirs\"}";
    world.lock().late_site_json = Some(theirs);
    let pulls = world.lock().pulls.len();
    olga.press_data(&button);
    olga.expect("Не удалось сменить язык").await;
    assert_eq!(site().unwrap(), theirs);
    assert_eq!(world.lock().pulls.len(), pulls);

    // A file that the generator cannot read either.
    for broken in ["{", "[]", "{\"lang\": \"en\"}"] {
        put("site.json", broken);
        olga.press_data(&button);
        olga.expect("не могу прочитать site.json").await;
        assert_eq!(site().unwrap(), broken);
    }
    world.lock().main_mut().remove("site.json");
    olga.press_data(&button);
    olga.expect("Сайт пересобирается").await;
    assert!(site().unwrap().contains("\"title\": \"Pages\""));

    // A blocked space, and one that the App has lost.
    sqlx::raw_sql(
        "INSERT INTO blocks (target_kind, target_id, kind, id)
         SELECT 'repo', repo_id, 'repo', repo_id FROM spaces",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    olga.press_data(&russian);
    olga.expect("Это пространство заблокировано").await;
    sqlx::raw_sql("DELETE FROM blocks")
        .execute(&db.pool)
        .await
        .unwrap();
    world.lock().installations.clear();
    olga.press_data(&russian);
    olga.expect("пропал доступ").await;
    olga.expect("теперь отключён от бота").await;
    olga.press_data(&russian);
    olga.expect("вам больше недоступно").await;
    bot.stop().await;
    db.drop().await;
}
