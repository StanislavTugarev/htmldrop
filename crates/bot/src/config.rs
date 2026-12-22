//! Configuration from environment variables.
//!
//! `Config` deliberately does not implement `Debug`: it holds secrets.

use anyhow::{bail, Context, Result};
use reqwest::Url;

pub enum BotMode {
    Polling,
    Webhook(Webhook),
}

pub struct Webhook {
    /// Where Telegram sends updates: `<PUBLIC_BASE_URL>/telegram`.
    pub url: Url,
    /// Telegram repeats it in a header of every request. Never logged.
    pub secret: String,
}

pub struct Config {
    pub bot_mode: BotMode,
    pub telegram_bot_token: String,
    pub database_url: String,
    pub port: u16,
    pub max_html_bytes: usize,
    pub rate_limit_per_hour: u32,
    /// Always the public API; tests point it at a fake server.
    pub github_api_url: String,
    pub bootstrap: Option<Bootstrap>,
}

/// Phase 1 space configured from `BOOTSTRAP_*` variables.
pub struct Bootstrap {
    pub owner_tg_id: i64,
    pub github_owner: String,
    pub github_repo: String,
    /// Never logged.
    pub github_token: String,
    pub pages_base_url: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Reads config through `get`, so tests do not have to touch the process env.
    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |key: &str| {
            get(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let required = |key: &str| get(key).with_context(|| format!("{key} is not set"));
        // A GitHub login or repository name, not a URL: it goes into API paths.
        let github_name = |key: &str, example: &str| -> Result<String> {
            let value = required(key)?;
            let ok = value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !ok {
                bail!(
                    "{key} must be a bare name like '{example}', not a URL or path (got '{value}')"
                );
            }
            Ok(value)
        };
        let parsed = |key: &str, default: &str| get(key).unwrap_or_else(|| default.to_string());

        let bot_mode = match parsed("BOT_MODE", "polling").as_str() {
            "polling" => BotMode::Polling,
            "webhook" => BotMode::Webhook(Webhook {
                url: webhook_url(&required("PUBLIC_BASE_URL")?)?,
                secret: webhook_secret(required("TELEGRAM_WEBHOOK_SECRET")?)?,
            }),
            other => bail!("BOT_MODE must be 'polling' or 'webhook', got '{other}'"),
        };

        let port = parsed("PORT", "8080")
            .parse()
            .context("PORT must be a port number")?;
        let max_html_bytes = parsed("MAX_HTML_BYTES", "5242880")
            .parse()
            .context("MAX_HTML_BYTES must be a positive integer")?;
        let rate_limit_per_hour = parsed("RATE_LIMIT_PER_HOUR", "20")
            .parse()
            .context("RATE_LIMIT_PER_HOUR must be a positive integer")?;

        let bootstrap_keys = [
            "BOOTSTRAP_OWNER_TG_ID",
            "BOOTSTRAP_GITHUB_OWNER",
            "BOOTSTRAP_GITHUB_REPO",
            "BOOTSTRAP_GITHUB_TOKEN",
            "BOOTSTRAP_PAGES_BASE_URL",
        ];
        let set_count = bootstrap_keys.iter().filter(|k| get(k).is_some()).count();
        let bootstrap = match set_count {
            0 => None,
            n if n == bootstrap_keys.len() => Some(Bootstrap {
                owner_tg_id: required("BOOTSTRAP_OWNER_TG_ID")?
                    .parse()
                    .context("BOOTSTRAP_OWNER_TG_ID must be a Telegram user id")?,
                github_owner: github_name("BOOTSTRAP_GITHUB_OWNER", "octocat")?,
                github_repo: github_name("BOOTSTRAP_GITHUB_REPO", "my-pages")?,
                github_token: required("BOOTSTRAP_GITHUB_TOKEN")?,
                pages_base_url: required("BOOTSTRAP_PAGES_BASE_URL")?
                    .trim_end_matches('/')
                    .to_string(),
            }),
            _ => bail!("set either all BOOTSTRAP_* variables or none of them"),
        };

        Ok(Config {
            bot_mode,
            telegram_bot_token: required("TELEGRAM_BOT_TOKEN")?,
            database_url: required("DATABASE_URL")?,
            port,
            max_html_bytes,
            rate_limit_per_hour,
            github_api_url: "https://api.github.com".to_string(),
            bootstrap,
        })
    }
}

fn webhook_url(base: &str) -> Result<Url> {
    let url = format!("{}/telegram", base.trim_end_matches('/'));
    let url = Url::parse(&url).context("PUBLIC_BASE_URL must be a URL")?;
    if url.scheme() != "https" {
        bail!("PUBLIC_BASE_URL must start with https://, Telegram requires it");
    }
    Ok(url)
}

/// Checks Telegram's rules for `secret_token`. The value stays out of the error.
fn webhook_secret(secret: String) -> Result<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if secret.len() > 256 || !secret.chars().all(allowed) {
        bail!("TELEGRAM_WEBHOOK_SECRET must be 1-256 characters of A-Z, a-z, 0-9, '_' and '-'");
    }
    Ok(secret)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    /// Defaults for tests that need an `App`.
    pub fn test_config() -> Config {
        cfg(&BASE).unwrap()
    }

    const BASE: [(&str, &str); 2] = [
        ("TELEGRAM_BOT_TOKEN", "t"),
        ("DATABASE_URL", "postgres://x"),
    ];

    #[test]
    fn defaults() {
        let c = cfg(&BASE).unwrap();
        assert!(matches!(c.bot_mode, BotMode::Polling));
        assert_eq!(c.port, 8080);
        assert_eq!(c.max_html_bytes, 5 * 1024 * 1024);
        assert_eq!(c.rate_limit_per_hour, 20);
        assert!(c.bootstrap.is_none());
    }

    #[test]
    fn missing_token_is_an_error() {
        assert!(cfg(&[("DATABASE_URL", "postgres://x")]).is_err());
    }

    #[test]
    fn partial_bootstrap_is_an_error() {
        let mut pairs = BASE.to_vec();
        pairs.push(("BOOTSTRAP_OWNER_TG_ID", "1"));
        assert!(cfg(&pairs).is_err());
    }

    #[test]
    fn full_bootstrap() {
        let mut pairs = BASE.to_vec();
        pairs.extend([
            ("BOOTSTRAP_OWNER_TG_ID", "42"),
            ("BOOTSTRAP_GITHUB_OWNER", "o"),
            ("BOOTSTRAP_GITHUB_REPO", "r"),
            ("BOOTSTRAP_GITHUB_TOKEN", "pat"),
            ("BOOTSTRAP_PAGES_BASE_URL", "https://o.github.io/r/"),
        ]);
        let b = cfg(&pairs).unwrap().bootstrap.unwrap();
        assert_eq!(b.owner_tg_id, 42);
        assert_eq!(b.pages_base_url, "https://o.github.io/r");
    }

    #[test]
    fn bootstrap_names_must_not_be_urls() {
        let mut pairs = BASE.to_vec();
        pairs.extend([
            ("BOOTSTRAP_OWNER_TG_ID", "42"),
            ("BOOTSTRAP_GITHUB_OWNER", "https://github.com/o"),
            ("BOOTSTRAP_GITHUB_REPO", "r"),
            ("BOOTSTRAP_GITHUB_TOKEN", "pat"),
            ("BOOTSTRAP_PAGES_BASE_URL", "https://o.github.io/r"),
        ]);
        let err = cfg(&pairs).err().unwrap().to_string();
        assert!(err.contains("BOOTSTRAP_GITHUB_OWNER"), "{err}");
        pairs[3] = ("BOOTSTRAP_GITHUB_OWNER", "o");
        pairs[4] = ("BOOTSTRAP_GITHUB_REPO", "o/r");
        assert!(cfg(&pairs).is_err());
        pairs[4] = ("BOOTSTRAP_GITHUB_REPO", "my.pages-2_x");
        assert!(cfg(&pairs).is_ok());
    }

    #[test]
    fn webhook_mode_needs_an_https_url_and_a_valid_secret() {
        let with = |url: &str, secret: &str| {
            let mut pairs = BASE.to_vec();
            pairs.push(("BOT_MODE", "webhook"));
            pairs.push(("PUBLIC_BASE_URL", url));
            pairs.push(("TELEGRAM_WEBHOOK_SECRET", secret));
            cfg(&pairs)
        };
        let ok = with("https://bot.example/", "s3cret_-").unwrap();
        let BotMode::Webhook(w) = ok.bot_mode else {
            panic!("expected webhook mode");
        };
        assert_eq!(w.url.as_str(), "https://bot.example/telegram");
        assert_eq!(w.secret, "s3cret_-");

        assert!(with("", "s").is_err());
        assert!(with("https://bot.example", "").is_err());
        assert!(with("http://bot.example", "s").is_err());
        assert!(with("bot.example", "s").is_err());
        let err = with("https://bot.example", "top secret").err().unwrap();
        assert!(!format!("{err:#}").contains("top secret"), "{err:#}");
    }

    #[test]
    fn bad_mode_is_an_error() {
        let mut pairs = BASE.to_vec();
        pairs.push(("BOT_MODE", "carrier-pigeon"));
        assert!(cfg(&pairs).is_err());
    }
}
