//! Shared types and the navigator renderer for pagebot spaces.
//!
//! M0 only contains the HTML escaping helper the bot needs for Telegram
//! messages; `Meta`, `SiteConfig` and the renderer arrive in M1.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_all_special_chars() {
        assert_eq!(
            escape_html(r#"<a href="x">Tom & 'Jerry'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn leaves_plain_text_and_unicode_alone() {
        assert_eq!(escape_html("Привет, мир 🙂"), "Привет, мир 🙂");
        assert_eq!(escape_html(""), "");
    }

    #[test]
    fn does_not_double_escape_semantics() {
        // An existing entity is treated as text, so its ampersand is escaped.
        assert_eq!(escape_html("&amp;"), "&amp;amp;");
    }
}
