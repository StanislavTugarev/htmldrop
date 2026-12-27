//! Shared types of a htmldrop space and the navigator generator.
//!
//! Used by the bot (writing `meta.json`, building URLs, escaping) and by the
//! `build-index` CLI that runs in the space repository's Pages workflow.

use std::fs;
use std::io;
use std::path::Path;

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Deserializer, Serialize};

/// Slugs that listed pages cannot use because they clash with site paths.
pub const RESERVED_SLUGS: &[&str] = &["p"];

/// Contents of `pages/<slug>/meta.json` and `p/<id>/meta.json`.
/// No author data here: the repository may be public.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub listed: bool,
    pub published_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A language of the navigator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    Es,
    Ru,
}

impl Lang {
    pub const ALL: [Lang; 3] = [Lang::En, Lang::Es, Lang::Ru];

    /// As in `site.json` and in the `lang` attribute of HTML.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Es => "es",
            Lang::Ru => "ru",
        }
    }

    /// Only the exact codes, nothing similar to them.
    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|lang| lang.code() == code)
    }
}

/// “3 Jan 2027”, “3 de enero de 2027”, “3 января 2027”.
pub fn format_date(lang: Lang, date: DateTime<Utc>) -> String {
    const ES: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    const RU: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let (day, month, year) = (date.day(), date.month0() as usize, date.year());
    match lang {
        Lang::En => date.format("%-d %b %Y").to_string(),
        Lang::Es => format!("{day} de {} de {year}", ES[month]),
        Lang::Ru => format!("{day} {} {year}", RU[month]),
    }
}

/// Contents of `site.json`: the navigator heading and its language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SiteConfig {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "known_lang")]
    pub lang: Lang,
}

/// Whatever is written there, the site has to be built: anything but a known code
/// means English.
fn known_lang<'de, D: Deserializer<'de>>(value: D) -> Result<Lang, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    let lang = value.as_str().and_then(Lang::from_code);
    Ok(lang.unwrap_or_else(|| {
        warn(format!("site.json: unknown lang {value}, using English"));
        Lang::default()
    }))
}

impl Default for SiteConfig {
    fn default() -> Self {
        SiteConfig {
            title: "Pages".to_string(),
            description: String::new(),
            lang: Lang::default(),
        }
    }
}

/// Maps a page's repository path to its directory inside the built site:
/// `pages/<slug>` → `<slug>`, `p/<id>` → `p/<id>`.
/// Returns `None` for anything else, including reserved slugs.
///
/// This and [`public_url`] are the only places that know the layout.
pub fn site_dir(repo_path: &str) -> Option<String> {
    let (kind, name) = repo_path.trim_end_matches('/').split_once('/')?;
    let name_ok = !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\']);
    if !name_ok {
        return None;
    }
    match kind {
        "pages" if !RESERVED_SLUGS.contains(&name) => Some(name.to_string()),
        "p" => Some(format!("p/{name}")),
        _ => None,
    }
}

/// Public URL of a page, e.g. `public_url("https://o.github.io/r", "pages/x")`
/// → `https://o.github.io/r/x/`. A relative base such as `.` gives `./x/`.
pub fn public_url(base: &str, repo_path: &str) -> Option<String> {
    Some(format!(
        "{}/{}/",
        base.trim_end_matches('/'),
        site_dir(repo_path)?
    ))
}

/// Escapes `&`, `<`, `>`, `"` and `'` for safe use in HTML text and attributes.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// A listed page shown in the navigator.
pub struct Entry {
    pub repo_path: String,
    pub meta: Meta,
}

const INDEX_TEMPLATE: &str = include_str!("index.html");

/// Replaces `{{key}}` placeholders in one pass, so values are never re-scanned.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let value = after.find("}}").and_then(|end| {
            let key = &after[..end];
            values
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v, end + 2))
        });
        match value {
            Some((v, consumed)) => {
                out.push_str(v);
                rest = &after[consumed..];
            }
            None => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Renders the navigator page. Entries are sorted by `updated_at`, newest first.
pub fn render_index(site: &SiteConfig, entries: &[Entry]) -> String {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        b.meta
            .updated_at
            .cmp(&a.meta.updated_at)
            .then_with(|| a.repo_path.cmp(&b.repo_path))
    });

    let mut content = String::new();
    if sorted.is_empty() {
        let text = match site.lang {
            Lang::En => "There are no pages here yet.",
            Lang::Es => "Aquí todavía no hay páginas.",
            Lang::Ru => "Здесь пока нет страниц.",
        };
        content.push_str(&format!("<p class=\"empty\">{text}</p>\n"));
    } else {
        content.push_str("<ul class=\"cards\">\n");
        for e in sorted {
            let Some(href) = public_url(".", &e.repo_path) else {
                continue;
            };
            content.push_str(&format!(
                "<li><a class=\"card\" href=\"{}\"><h2>{}</h2>",
                escape_html(&href),
                escape_html(&e.meta.title)
            ));
            if !e.meta.description.is_empty() {
                content.push_str(&format!("<p>{}</p>", escape_html(&e.meta.description)));
            }
            content.push_str(&format!(
                "<time datetime=\"{}\">{}</time></a></li>\n",
                e.meta.updated_at.to_rfc3339(),
                format_date(site.lang, e.meta.updated_at)
            ));
        }
        content.push_str("</ul>\n");
    }

    let description = if site.description.is_empty() {
        String::new()
    } else {
        format!("<p class=\"lead\">{}</p>", escape_html(&site.description))
    };
    fill(
        INDEX_TEMPLATE,
        &[
            ("lang", site.lang.code()),
            ("title", &escape_html(&site.title)),
            ("description", &description),
            ("content", &content),
        ],
    )
}

fn warn(msg: impl AsRef<str>) {
    eprintln!("warning: {}", msg.as_ref());
}

/// Builds the site: copies `pages/<slug>/` to `<out>/<slug>/` and `p/<id>/` to
/// `<out>/p/<id>/` (without `meta.json`), and writes the navigator to
/// `<out>/index.html`. Bad or missing metadata only produces warnings.
pub fn build(root: &Path, out: &Path) -> io::Result<()> {
    let site = read_site_config(&root.join("site.json"));
    fs::create_dir_all(out)?;

    let mut entries = Vec::new();
    for kind in ["pages", "p"] {
        for name in page_dirs(&root.join(kind))? {
            let repo_path = format!("{kind}/{name}");
            let Some(dir) = site_dir(&repo_path) else {
                warn(format!("{repo_path}: reserved or invalid name, skipped"));
                continue;
            };
            let src = root.join(&repo_path);
            copy_dir(&src, &out.join(dir), true)?;

            if kind != "pages" {
                continue;
            }
            match read_meta(&src.join("meta.json")) {
                Ok(meta) if meta.listed => entries.push(Entry { repo_path, meta }),
                Ok(_) => warn(format!(
                    "{repo_path}: meta.json says listed=false, not shown in the navigator"
                )),
                Err(e) => warn(format!(
                    "{repo_path}: {e}; page copied but not shown in the navigator"
                )),
            }
        }
    }

    fs::write(out.join("index.html"), render_index(&site, &entries))?;
    Ok(())
}

fn read_site_config(path: &Path) -> SiteConfig {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            warn(format!("site.json is invalid ({e}), using defaults"));
            SiteConfig::default()
        }),
        Err(e) => {
            warn(format!("cannot read site.json ({e}), using defaults"));
            SiteConfig::default()
        }
    }
}

fn read_meta(path: &Path) -> Result<Meta, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read meta.json ({e})"))?;
    serde_json::from_str(&text).map_err(|e| format!("invalid meta.json ({e})"))
}

/// Names of page directories under `dir`, sorted. A missing `dir` means no pages.
/// Hidden entries (`.gitkeep`) are ignored; symlinks and stray files are skipped.
fn page_dirs(dir: &Path) -> io::Result<Vec<String>> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in read {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            names.push(name);
        } else {
            warn(format!(
                "{}: not a page directory, skipped",
                entry.path().display()
            ));
        }
    }
    names.sort();
    Ok(names)
}

/// Recursively copies `src` into `dst`. Symlinks are skipped: on a CI runner
/// they could point at files that must not end up on a public site.
fn copy_dir(src: &Path, dst: &Path, skip_meta: bool) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if skip_meta && name == "meta.json" {
            continue;
        }
        if kind.is_symlink() {
            warn(format!("{}: symlink, skipped", entry.path().display()));
        } else if kind.is_dir() {
            copy_dir(&entry.path(), &dst.join(&name), false)?;
        } else {
            fs::copy(entry.path(), dst.join(&name))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn date(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn meta(title: &str, updated: &str) -> Meta {
        Meta {
            title: title.into(),
            description: String::new(),
            listed: true,
            published_at: date("2026-01-01T00:00:00Z"),
            updated_at: date(updated),
        }
    }

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "site-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        fn write(&self, rel: &str, contents: &str) {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn escapes_all_special_chars() {
        assert_eq!(
            escape_html(r#"<a href="x">Tom & 'Jerry'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
        );
        assert_eq!(escape_html("Café 🙂"), "Café 🙂");
        assert_eq!(escape_html("&amp;"), "&amp;amp;");
    }

    #[test]
    fn maps_repo_paths_to_site_dirs() {
        assert_eq!(site_dir("pages/hello").as_deref(), Some("hello"));
        assert_eq!(site_dir("pages/hello/").as_deref(), Some("hello"));
        assert_eq!(site_dir("p/abc123xyz0").as_deref(), Some("p/abc123xyz0"));
        assert_eq!(site_dir("pages/p"), None, "reserved slug");
        assert_eq!(site_dir("pages/"), None);
        assert_eq!(site_dir("pages/.."), None);
        assert_eq!(site_dir("pages/a/b"), None);
        assert_eq!(site_dir("other/x"), None);
        assert_eq!(site_dir("hello"), None);
    }

    #[test]
    fn builds_public_urls() {
        assert_eq!(
            public_url("https://o.github.io/r", "pages/x").as_deref(),
            Some("https://o.github.io/r/x/")
        );
        assert_eq!(
            public_url("https://o.github.io/r/", "p/abc").as_deref(),
            Some("https://o.github.io/r/p/abc/")
        );
        assert_eq!(public_url(".", "pages/x").as_deref(), Some("./x/"));
        assert_eq!(public_url("https://o.github.io/r", "pages/p"), None);
    }

    #[test]
    fn meta_round_trips_as_rfc3339() {
        let m = meta("T", "2026-12-21T10:00:00Z");
        let json = serde_json::to_string(&m).unwrap();
        assert!(
            json.contains("\"updated_at\":\"2026-12-21T10:00:00Z\""),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Meta>(&json).unwrap(), m);
    }

    #[test]
    fn fill_is_single_pass() {
        let out = fill(
            "<h1>{{title}}</h1>{{content}}{{unknown}}{{",
            &[("title", "{{content}}"), ("content", "C")],
        );
        assert_eq!(out, "<h1>{{content}}</h1>C{{unknown}}{{");
    }

    #[test]
    fn render_sorts_newest_first_and_escapes() {
        let site = SiteConfig {
            title: "My <site>".into(),
            description: "a & b".into(),
            lang: Lang::En,
        };
        let mut evil = meta("<script>alert('x')</script>", "2026-03-01T00:00:00Z");
        evil.description = "\"quoted\"".into();
        let entries = vec![
            Entry {
                repo_path: "pages/old".into(),
                meta: meta("Old", "2026-01-01T00:00:00Z"),
            },
            Entry {
                repo_path: "pages/new".into(),
                meta: meta("New", "2026-05-01T00:00:00Z"),
            },
            Entry {
                repo_path: "pages/evil".into(),
                meta: evil,
            },
        ];
        let html = render_index(&site, &entries);
        let new = html.find("./new/").unwrap();
        let evil = html.find("./evil/").unwrap();
        let old = html.find("./old/").unwrap();
        assert!(new < evil && evil < old);
        assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
        assert!(html.contains("&quot;quoted&quot;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("<title>My &lt;site&gt;</title>"));
        assert!(html.contains("a &amp; b"));
        assert!(html.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"));
        assert!(html.contains("<html lang=\"en\">"));
        assert!(html.contains("1 May 2026"));
        assert!(!html.contains("{{"));
    }

    #[test]
    fn render_empty_state() {
        let html = render_index(&SiteConfig::default(), &[]);
        assert!(html.contains("There are no pages here yet."));
        assert!(!html.contains("class=\"lead\""));
    }

    #[test]
    fn dates_in_all_languages() {
        let day = |s: &str| date(&format!("{s}T23:59:59Z"));
        for (lang, expected) in [
            (Lang::En, ["3 Jan 2027", "31 Dec 2026"]),
            (Lang::Es, ["3 de enero de 2027", "31 de diciembre de 2026"]),
            (Lang::Ru, ["3 января 2027", "31 декабря 2026"]),
        ] {
            assert_eq!(format_date(lang, day("2027-01-03")), expected[0]);
            assert_eq!(format_date(lang, day("2026-12-31")), expected[1]);
        }
    }

    /// The whole way from `site.json` to the page, for what people may write there.
    #[test]
    fn the_language_comes_from_site_json() {
        let page = serde_json::to_string(&meta("Good", "2026-08-02T00:00:00Z")).unwrap();
        for (field, lang, day, empty) in [
            ("", "en", "2 Aug 2026", "There are no pages here yet."),
            (
                r#", "lang": "en""#,
                "en",
                "2 Aug 2026",
                "There are no pages here yet.",
            ),
            (
                r#", "lang": "es""#,
                "es",
                "2 de agosto de 2026",
                "Aquí todavía no hay páginas.",
            ),
            (
                r#", "lang": "ru""#,
                "ru",
                "2 августа 2026",
                "Здесь пока нет страниц.",
            ),
            (r#", "lang": "de""#, "en", "2 Aug 2026", "no pages here"),
            (r#", "lang": "RU""#, "en", "2 Aug 2026", "no pages here"),
            (r#", "lang": """#, "en", "2 Aug 2026", "no pages here"),
            (r#", "lang": null"#, "en", "2 Aug 2026", "no pages here"),
            (r#", "lang": 7"#, "en", "2 Aug 2026", "no pages here"),
            (r#", "lang": ["ru"]"#, "en", "2 Aug 2026", "no pages here"),
            (
                r#", "lang": "\"><script>""#,
                "en",
                "2 Aug 2026",
                "no pages here",
            ),
        ] {
            let root = TempDir::new();
            let out = root.0.join("_site");
            let index = || fs::read_to_string(out.join("index.html")).unwrap();
            root.write("site.json", &format!(r#"{{"title": "Команда"{field}}}"#));
            build(&root.0, &out).unwrap();
            let html = index();
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{field}");
            assert!(html.contains(empty), "{field}");
            assert!(html.contains("<title>Команда</title>"), "{field}");

            root.write("pages/good/index.html", "good");
            root.write("pages/good/meta.json", &page);
            build(&root.0, &out).unwrap();
            let html = index();
            assert!(html.contains(&format!(">{day}</time>")), "{field}");
            assert!(html.contains("datetime=\"2026-08-02T00:00:00+00:00\""));
            assert!(!html.contains("{{") && !html.contains("<script>"));
        }
    }

    #[test]
    fn languages_have_their_codes() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_code(lang.code()), Some(lang));
            let json = serde_json::to_string(&lang).unwrap();
            assert_eq!(json, format!("\"{}\"", lang.code()));
        }
        for unknown in ["", "EN", "ru-RU", "de", " es"] {
            assert_eq!(Lang::from_code(unknown), None);
        }
    }

    #[test]
    fn build_end_to_end() {
        let root = TempDir::new();
        let out = root.0.join("_site");
        let good = serde_json::to_string(&meta("Good", "2026-02-01T00:00:00Z")).unwrap();
        let newer = serde_json::to_string(&meta("Newer", "2026-04-01T00:00:00Z")).unwrap();
        let mut hidden = meta("Hidden", "2026-03-01T00:00:00Z");
        hidden.listed = false;

        root.write("site.json", r#"{"title": "Team pages"}"#);
        root.write("pages/.gitkeep", "");
        root.write("pages/good/index.html", "<!doctype html>good");
        root.write("pages/good/meta.json", &good);
        root.write("pages/good/assets/a.css", "body{}");
        root.write("pages/newer/index.html", "newer");
        root.write("pages/newer/meta.json", &newer);
        root.write("pages/broken/index.html", "broken");
        root.write("pages/broken/meta.json", "{not json");
        root.write("pages/nometa/index.html", "nometa");
        root.write("pages/p/index.html", "sneaky");
        root.write("p/.gitkeep", "");
        root.write("p/abcdef1234/index.html", "secret");
        root.write(
            "p/abcdef1234/meta.json",
            &serde_json::to_string(&hidden).unwrap(),
        );

        build(&root.0, &out).unwrap();

        let read = |rel: &str| fs::read_to_string(out.join(rel)).unwrap();
        assert_eq!(read("good/index.html"), "<!doctype html>good");
        assert_eq!(read("good/assets/a.css"), "body{}");
        assert_eq!(read("broken/index.html"), "broken");
        assert_eq!(read("nometa/index.html"), "nometa");
        assert_eq!(read("p/abcdef1234/index.html"), "secret");
        assert!(!out.join("good/meta.json").exists());
        assert!(!out.join("p/abcdef1234/meta.json").exists());
        assert!(!out.join("pages").exists());
        // pages/p must not overwrite the unlisted area.
        assert!(!out.join("p/index.html").exists());

        let index = read("index.html");
        assert!(index.contains("<title>Team pages</title>"));
        assert!(index.find("./newer/").unwrap() < index.find("./good/").unwrap());
        assert!(!index.contains("./broken/"));
        assert!(!index.contains("./nometa/"));
        assert!(!index.contains("abcdef1234"));
        assert!(!index.contains("Hidden"));
    }

    #[test]
    fn build_without_site_json_or_pages() {
        let root = TempDir::new();
        let out = root.0.join("_site");
        build(&root.0, &out).unwrap();
        let index = fs::read_to_string(out.join("index.html")).unwrap();
        assert!(index.contains("<title>Pages</title>"));
        assert!(index.contains("There are no pages here yet."));
    }

    #[test]
    fn build_with_invalid_site_json_uses_defaults() {
        let root = TempDir::new();
        root.write("site.json", "[]");
        let out = root.0.join("_site");
        build(&root.0, &out).unwrap();
        let index = fs::read_to_string(out.join("index.html")).unwrap();
        assert!(index.contains("<title>Pages</title>"));
    }

    #[cfg(unix)]
    #[test]
    fn build_skips_symlinks() {
        let root = TempDir::new();
        root.write("outside.txt", "runner secret");
        root.write("pages/x/index.html", "x");
        std::os::unix::fs::symlink(root.0.join("outside.txt"), root.0.join("pages/x/leak.txt"))
            .unwrap();
        let out = root.0.join("_site");
        build(&root.0, &out).unwrap();
        assert!(out.join("x/index.html").exists());
        assert!(!out.join("x/leak.txt").exists());
    }
}
