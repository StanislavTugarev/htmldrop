//! Pure functions over an uploaded HTML page: validation, metadata, slugs and
//! the robots meta tag. No I/O here, so everything is unit-tested.
//! Problems are returned as enums; their wording lives in `texts`.

use rand::RngExt;

pub const DESCRIPTION_MAX_CHARS: usize = 300;
pub const TITLE_MAX_CHARS: usize = 200;
pub const SLUG_MAX_LEN: usize = 60;
pub const UNLISTED_ID_LEN: usize = 10;

const ROBOTS_META: &str = r#"<meta name="robots" content="noindex, nofollow">"#;

/// Whether a Telegram document looks like an HTML file by name or MIME type.
pub fn is_html_file(file_name: Option<&str>, mime: Option<&str>) -> bool {
    let by_name = file_name.is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".html") || n.ends_with(".htm")
    });
    by_name || mime.is_some_and(|m| m.eq_ignore_ascii_case("text/html"))
}

/// Why an uploaded file cannot be published.
#[derive(Debug, PartialEq)]
pub enum FileProblem {
    TooLarge { max_bytes: usize },
    NotUtf8,
    NotHtml,
}

/// Non-blocking problems worth telling the user about.
#[derive(Debug, PartialEq)]
pub enum Warning {
    /// Unguarded `window.claude.` usage: depends on the Claude runtime.
    WindowClaude,
}

/// Why a typed slug is rejected.
#[derive(Debug, PartialEq)]
pub enum SlugProblem {
    Empty,
    Reserved(String),
}

/// Checks size, encoding and that the content looks like HTML.
pub fn validate(bytes: Vec<u8>, max_bytes: usize) -> Result<String, FileProblem> {
    if bytes.len() > max_bytes {
        return Err(FileProblem::TooLarge { max_bytes });
    }
    let text = String::from_utf8(bytes).map_err(|_| FileProblem::NotUtf8)?;
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<!doctype html") && !lower.contains("<html") {
        return Err(FileProblem::NotHtml);
    }
    Ok(text)
}

pub fn warnings(html: &str) -> Vec<Warning> {
    let mut out = Vec::new();
    // `window.claude?.x` is a guarded call and works without the Claude runtime.
    if html.contains("window.claude.") {
        out.push(Warning::WindowClaude);
    }
    out
}
/// Text of the first `<title>`, entity-decoded and with whitespace collapsed.
pub fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let (_, open_end) = find_tag(&lower, "title", 0)?;
    let close = lower[open_end..].find("</title")? + open_end;
    let title = clean_text(&html[open_end..close]);
    (!title.is_empty()).then(|| truncate_words(&title, TITLE_MAX_CHARS))
}

/// `<meta name="description">`, else `<meta name="claude:search">`, truncated.
pub fn extract_description(html: &str) -> Option<String> {
    let metas = meta_tags(html, 0, html.len());
    let pick = |wanted: &str| {
        metas.iter().find_map(|attrs| {
            let name = attr(attrs, "name")?;
            if !name.eq_ignore_ascii_case(wanted) {
                return None;
            }
            let text = clean_text(attr(attrs, "content")?);
            (!text.is_empty()).then_some(text)
        })
    };
    let text = pick("description").or_else(|| pick("claude:search"))?;
    Some(truncate_words(&text, DESCRIPTION_MAX_CHARS))
}

/// A title from a `meta.json`, which anybody may have written: the same rules as for a
/// title from HTML, except that it has no entities.
pub fn clean_title(title: &str) -> Option<String> {
    let title = collapse(title);
    (!title.is_empty()).then(|| truncate_words(&title, TITLE_MAX_CHARS))
}

/// Whether a folder in the repository has a name that could be published to.
pub fn is_valid_address(name: &str) -> bool {
    normalize_manual_slug(name).is_ok_and(|slug| slug == name)
}

/// File name without its extension, for pages without a `<title>`.
pub fn file_stem(file_name: &str) -> Option<String> {
    let stem = match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file_name,
    };
    let stem = clean_text(stem);
    (!stem.is_empty()).then(|| truncate_words(&stem, TITLE_MAX_CHARS))
}

/// Transliterates to lowercase `[a-z0-9-]`, collapsing separators and capping
/// the length. May return an empty string.
///
/// Only letters and digits are transliterated: emoji and symbols are separators
/// (deunicode would otherwise turn 🙂 into "slight smile"), and apostrophes that
/// deunicode produces for Cyrillic hard and soft signs are dropped.
pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    let push = |out: &mut String, c: char, dash: &mut bool| {
        if *dash && !out.is_empty() {
            out.push('-');
        }
        *dash = false;
        out.push(c);
    };
    for c in input.chars() {
        if !c.is_alphanumeric() {
            dash = true;
            continue;
        }
        let latin = if c.is_ascii() {
            c.to_string()
        } else {
            deunicode::deunicode_char(c).unwrap_or("").to_string()
        };
        for t in latin.chars() {
            if t.is_ascii_alphanumeric() {
                push(&mut out, t.to_ascii_lowercase(), &mut dash);
            } else if t.is_whitespace() {
                dash = true;
            }
        }
    }
    if out.len() > SLUG_MAX_LEN {
        out.truncate(SLUG_MAX_LEN);
    }
    out.trim_end_matches('-').to_string()
}

/// Slug proposed from a page title: never empty and never reserved.
pub fn suggest_slug(title: &str) -> String {
    let slug = slugify(title);
    if slug.is_empty() {
        format!("page-{}", random_id(6))
    } else if site::RESERVED_SLUGS.contains(&slug.as_str()) {
        format!("{slug}-1")
    } else {
        slug
    }
}

/// Normalizes a slug typed by the user with the same rule as [`slugify`].
pub fn normalize_manual_slug(input: &str) -> Result<String, SlugProblem> {
    let slug = slugify(input);
    if slug.is_empty() {
        return Err(SlugProblem::Empty);
    }
    if site::RESERVED_SLUGS.contains(&slug.as_str()) {
        return Err(SlugProblem::Reserved(slug));
    }
    Ok(slug)
}

/// Random `[a-z0-9]` string: unlisted page ids and branch suffixes.
pub fn random_id(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..len)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Adds `<meta name="robots" content="noindex, nofollow">` unless the head
/// already has a robots meta. Goes right after `<head…>`; without a head, after
/// `<html…>`; without that, after `<!doctype…>` (so the page stays in standards
/// mode); otherwise at the very start. Nothing else in the HTML changes.
pub fn insert_robots_meta(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let head = find_tag(&lower, "head", 0);
    let (region_start, region_end) = match head {
        Some((_, open_end)) => (
            open_end,
            lower[open_end..]
                .find("</head")
                .map_or(lower.len(), |i| i + open_end),
        ),
        None => (0, lower.len()),
    };
    let has_robots = meta_tags(html, region_start, region_end)
        .iter()
        .any(|attrs| attr(attrs, "name").is_some_and(|n| n.eq_ignore_ascii_case("robots")));
    if has_robots {
        return html.to_string();
    }

    let at = head
        .or_else(|| find_tag(&lower, "html", 0))
        .map(|(_, open_end)| open_end)
        .or_else(|| doctype_end(&lower))
        .unwrap_or(0);
    let mut out = String::with_capacity(html.len() + ROBOTS_META.len());
    out.push_str(&html[..at]);
    out.push_str(ROBOTS_META);
    out.push_str(&html[at..]);
    out
}

/// End of a leading `<!doctype …>` (only BOM and whitespace may precede it).
fn doctype_end(lower: &str) -> Option<usize> {
    let skipped = lower.len()
        - lower
            .trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n'])
            .len();
    if !lower[skipped..].starts_with("<!doctype") {
        return None;
    }
    lower[skipped..].find('>').map(|i| skipped + i + 1)
}

/// Finds an opening tag `<name` (not `<name…` of a longer name, so `<header>`
/// is not `<head>`) at or after `from` in lowercased HTML. Returns the tag start
/// and the index just past its closing `>`.
fn find_tag(lower: &str, name: &str, from: usize) -> Option<(usize, usize)> {
    let needle = format!("<{name}");
    let mut pos = from;
    while let Some(i) = lower[pos..].find(&needle) {
        let start = pos + i;
        let after = start + needle.len();
        match lower[after..].chars().next() {
            Some(c) if c == '>' || c == '/' || c.is_ascii_whitespace() => {
                return tag_end(lower, after).map(|end| (start, end));
            }
            None => return None,
            _ => pos = after,
        }
    }
    None
}

/// Index just past the `>` that closes a tag, skipping quoted attribute values.
fn tag_end(s: &str, from: usize) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s[from..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(from + i + 1),
            _ => {}
        }
    }
    None
}

type Attrs = Vec<(String, String)>;

/// Attributes of every `<meta>` tag between `from` and `to`.
fn meta_tags(html: &str, from: usize, to: usize) -> Vec<Attrs> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut pos = from;
    while let Some((start, end)) = find_tag(&lower, "meta", pos) {
        if start >= to {
            break;
        }
        out.push(parse_attrs(&html[start + "<meta".len()..end - 1]));
        pos = end;
    }
    out
}

/// Parses `name="v" name='v' name=v name` into lowercase names and raw values.
fn parse_attrs(s: &str) -> Attrs {
    let mut out = Vec::new();
    let mut rest = s;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return out;
        }
        let name_end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        let name = rest[..name_end].to_ascii_lowercase();
        rest = rest[name_end..].trim_start();
        let mut value = String::new();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            match after_eq.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let body = &after_eq[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    value = body[..end].to_string();
                    rest = body.get(end + 1..).unwrap_or("");
                }
                _ => {
                    let end = after_eq
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(after_eq.len());
                    value = after_eq[..end].to_string();
                    rest = &after_eq[end..];
                }
            }
        }
        if !name.is_empty() {
            out.push((name, value));
        }
    }
}

fn attr<'a>(attrs: &'a Attrs, name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Decodes common entities and collapses whitespace.
fn clean_text(s: &str) -> String {
    collapse(&decode_entities(s))
}

/// Without control characters, which nobody sees and of which Postgres refuses `\0`.
fn collapse(s: &str) -> String {
    let words = s.split(|c: char| c.is_whitespace() || c.is_control());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.find(';').filter(|&semi| semi <= 10).and_then(|semi| {
            let entity = &rest[1..semi];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, semi))
        });
        match decoded {
            Some((c, semi)) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Cuts to at most `max` characters at a word boundary and adds "…".
fn truncate_words(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max - 1).collect();
    let cut = match cut.rfind(char::is_whitespace) {
        Some(i) if i > cut.len() / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!(
        "{}…",
        cut.trim_end_matches(|c: char| c.is_whitespace() || ",.;:-".contains(c))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_html_files() {
        assert!(is_html_file(Some("Page.HTML"), None));
        assert!(is_html_file(
            Some("a.htm"),
            Some("application/octet-stream")
        ));
        assert!(is_html_file(None, Some("text/html")));
        assert!(!is_html_file(Some("a.txt"), Some("text/plain")));
        assert!(!is_html_file(None, None));
    }

    #[test]
    fn validates_files() {
        let ok = "<!DOCTYPE html><title>x</title>".as_bytes().to_vec();
        assert!(validate(ok.clone(), 1000).is_ok());
        assert!(validate("<HTML lang=ru>".into(), 1000).is_ok());
        assert_eq!(validate(ok, 5), Err(FileProblem::TooLarge { max_bytes: 5 }));
        assert_eq!(
            validate(vec![0xff, 0xfe, b'<'], 1000),
            Err(FileProblem::NotUtf8)
        );
        assert_eq!(
            validate("just text".into(), 1000),
            Err(FileProblem::NotHtml)
        );
    }

    #[test]
    fn detects_unguarded_window_claude() {
        assert_eq!(
            warnings("await window.claude.complete(p)"),
            [Warning::WindowClaude]
        );
        assert!(warnings("await window.claude?.complete(p)").is_empty());
        assert!(warnings("<p>no claude here</p>").is_empty());
    }

    #[test]
    fn extracts_title() {
        assert_eq!(
            extract_title("<html><head><TITLE lang=en>\n  Report &amp; plan\n</title>").as_deref(),
            Some("Report & plan")
        );
        assert_eq!(extract_title("<title></title>"), None);
        assert_eq!(extract_title("<titles>x</titles>"), None);
        assert_eq!(extract_title("<p>none</p>"), None);
    }

    #[test]
    fn extracts_description_with_fallback() {
        let both = r#"<meta name="claude:search" content="search"><meta content='Main &quot;one&quot;' NAME=Description>"#;
        assert_eq!(extract_description(both).as_deref(), Some("Main \"one\""));
        let only_claude = r#"<meta name="claude:search" content="Found by search">"#;
        assert_eq!(
            extract_description(only_claude).as_deref(),
            Some("Found by search")
        );
        assert_eq!(
            extract_description(r#"<meta name="description" content="  ">"#),
            None
        );
        assert_eq!(extract_description("<p>nothing</p>"), None);
    }

    #[test]
    fn truncates_description_at_word_boundary() {
        let long = "word ".repeat(100);
        let html = format!(r#"<meta name="description" content="{long}">"#);
        let d = extract_description(&html).unwrap();
        assert!(d.chars().count() <= DESCRIPTION_MAX_CHARS);
        assert!(d.ends_with("word…"), "{d}");
    }

    #[test]
    fn titles_and_addresses_from_a_repository() {
        assert_eq!(clean_title(" a \n\t b&amp; ").as_deref(), Some("a b&amp;"));
        assert_eq!(clean_title(" \n"), None);
        let long = clean_title(&"word ".repeat(100)).unwrap();
        assert!(long.chars().count() <= TITLE_MAX_CHARS);

        for name in ["trip", "a1-b2", "0123456789"] {
            assert!(is_valid_address(name), "{name}");
        }
        for name in [
            "",
            "p",
            "Trip",
            "a--b",
            "-a",
            "поездка",
            "a b",
            "<b>",
            "a.b",
            "..",
        ] {
            assert!(!is_valid_address(name), "{name}");
        }
        assert!(!is_valid_address(&"a".repeat(SLUG_MAX_LEN + 1)));
    }

    #[test]
    fn file_stem_fallback() {
        assert_eq!(file_stem("my report.html").as_deref(), Some("my report"));
        assert_eq!(
            file_stem("archive.tar.html").as_deref(),
            Some("archive.tar")
        );
        assert_eq!(file_stem(".html").as_deref(), Some(".html"));
        assert_eq!(file_stem("  "), None);
    }

    #[test]
    fn slugify_cyrillic_and_symbols() {
        assert_eq!(slugify("Отчёт за Q4: выручка!"), "otchiot-za-q4-vyruchka");
        assert_eq!(slugify("Объявление о съезде"), "obiavlenie-o-sezde");
        assert_eq!(slugify("Щука и ёж"), "shchuka-i-iozh");
        assert_eq!(slugify("Café naïve"), "cafe-naive");
        assert_eq!(slugify("中文"), "zhong-wen");
    }

    #[test]
    fn slugify_drops_emoji_and_collapses_dashes() {
        assert_eq!(slugify("Привет 🙂 мир"), "privet-mir");
        assert_eq!(slugify("🚀🚀 launch --- plan 🚀"), "launch-plan");
        assert_eq!(slugify("🙂🙂"), "");
        assert_eq!(slugify("  ---  "), "");
    }

    #[test]
    fn slugify_caps_length() {
        let s = slugify(&"a long phrase ".repeat(20));
        assert!(s.len() <= SLUG_MAX_LEN);
        assert!(!s.ends_with('-'));
        assert!(s
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    }

    #[test]
    fn suggest_slug_fallbacks() {
        let s = suggest_slug("🙂");
        assert!(s.starts_with("page-") && s.len() == 11, "{s}");
        assert_eq!(suggest_slug("P"), "p-1");
        assert_eq!(suggest_slug("Hello World"), "hello-world");
    }

    #[test]
    fn manual_slug_rules() {
        assert_eq!(normalize_manual_slug(" My Page ").unwrap(), "my-page");
        assert_eq!(
            normalize_manual_slug("P"),
            Err(SlugProblem::Reserved("p".into()))
        );
        assert_eq!(normalize_manual_slug("!!!"), Err(SlugProblem::Empty));
    }

    #[test]
    fn random_id_shape() {
        let id = random_id(UNLISTED_ID_LEN);
        assert_eq!(id.len(), 10);
        assert!(id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn robots_after_head() {
        let html = "<!doctype html><html><head><title>x</title></head><body></body></html>";
        assert_eq!(
            insert_robots_meta(html),
            format!("<!doctype html><html><head>{ROBOTS_META}<title>x</title></head><body></body></html>")
        );
    }

    #[test]
    fn robots_with_uppercase_head_and_attributes() {
        let html = "<HTML><HEAD data-x=\"a>b\"><TITLE>x</TITLE></HEAD></HTML>";
        assert_eq!(
            insert_robots_meta(html),
            format!("<HTML><HEAD data-x=\"a>b\">{ROBOTS_META}<TITLE>x</TITLE></HEAD></HTML>")
        );
    }

    #[test]
    fn robots_does_not_confuse_header_with_head() {
        let html = "<html lang=ru><body><header>top</header></body></html>";
        assert_eq!(
            insert_robots_meta(html),
            format!("<html lang=ru>{ROBOTS_META}<body><header>top</header></body></html>")
        );
    }

    #[test]
    fn robots_without_head_or_html() {
        assert_eq!(
            insert_robots_meta("<!DOCTYPE html>\n<p>hi</p>"),
            format!("<!DOCTYPE html>{ROBOTS_META}\n<p>hi</p>")
        );
        assert_eq!(
            insert_robots_meta("<p>hi</p>"),
            format!("{ROBOTS_META}<p>hi</p>")
        );
    }

    #[test]
    fn robots_existing_is_kept() {
        let html = r#"<html><head><META NAME="Robots" content="index"></head></html>"#;
        assert_eq!(insert_robots_meta(html), html);
    }

    #[test]
    fn robots_outside_head_does_not_count() {
        let html = r#"<html><head><title>x</title></head><body><meta name="robots" content="index"></body></html>"#;
        assert!(insert_robots_meta(html).starts_with(&format!("<html><head>{ROBOTS_META}")));
    }

    /// Postgres refuses `\0`, and one such title would stop a whole comparison.
    #[test]
    fn titles_have_no_control_characters() {
        assert_eq!(clean_title("a\0b\u{7}  c\n").as_deref(), Some("a b c"));
        assert_eq!(clean_title("\0 \u{1b}"), None);
        let html = "<title>A\0B</title>";
        assert_eq!(extract_title(html).as_deref(), Some("A B"));
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(
            decode_entities("a &amp; b &#80;&#x69; &unknown; & x"),
            "a & b Pi &unknown; & x"
        );
    }
}
