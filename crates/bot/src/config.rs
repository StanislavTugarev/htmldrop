//! Configuration from environment variables.
//!
//! `Config` deliberately does not implement `Debug`: it holds secrets.

use anyhow::{bail, Context, Result};
use octocrab::auth::EncodingKey;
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

/// 5 MB. The template's README names it too.
pub const DEFAULT_MAX_HTML_BYTES: usize = 5 * 1024 * 1024;

pub struct Config {
    pub bot_mode: BotMode,
    pub telegram_bot_token: String,
    pub database_url: String,
    pub port: u16,
    pub max_html_bytes: usize,
    pub rate_limit_per_hour: u32,
    pub max_spaces_per_person: u32,
    pub max_members_per_space: u32,
    pub max_pages_per_space: u32,
    pub connects_per_hour: u32,
    /// For the drafts of all people together.
    pub max_drafts_bytes: u64,
    /// Always the public API; tests point it at a fake server.
    pub github_api_url: String,
    /// Always https://github.com; tests point it at a fake server.
    pub github_web_url: String,
    pub github_app: GithubApp,
    pub space_creators: SpaceCreators,
    /// Telegram id of the person who can block people and spaces.
    pub bot_admin: Option<i64>,
}

/// The member list has to fit into one message.
const MEMBERS_LIMIT: u32 = 50;

pub struct GithubApp {
    pub id: u64,
    /// The app's name in URLs: `https://github.com/apps/<slug>`.
    pub slug: String,
    /// Never logged.
    pub private_key: EncodingKey,
    pub client_id: String,
    /// Never logged.
    pub client_secret: String,
    /// `PUBLIC_BASE_URL` without the trailing slash: GitHub sends browsers back here.
    pub base_url: String,
}

/// Who may connect repositories. Forgetting the variable must not open the bot,
/// so an empty value means nobody.
#[derive(Debug, PartialEq)]
pub enum SpaceCreators {
    Everyone,
    Only(Vec<i64>),
}

impl Config {
    pub fn can_connect(&self, tg_id: i64) -> bool {
        match &self.space_creators {
            SpaceCreators::Everyone => true,
            SpaceCreators::Only(ids) => ids.contains(&tg_id),
        }
    }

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
        // The App's name, not a URL: it goes into paths.
        let github_app_slug = || -> Result<String> {
            let key = "GITHUB_APP_SLUG";
            let value = required(key)?;
            let ok = value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !ok {
                bail!("{key} must be a bare name like 'my-app', not a URL or path (got '{value}')");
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
        let max_html_bytes = parsed("MAX_HTML_BYTES", &DEFAULT_MAX_HTML_BYTES.to_string())
            .parse()
            .context("MAX_HTML_BYTES must be a positive integer")?;
        let rate_limit_per_hour = parsed("RATE_LIMIT_PER_HOUR", "20")
            .parse()
            .context("RATE_LIMIT_PER_HOUR must be a positive integer")?;
        let limit = |key: &str, default: &str| -> Result<u32> {
            match parsed(key, default).parse() {
                Ok(n) if n > 0 => Ok(n),
                _ => bail!("{key} must be a positive integer"),
            }
        };
        let max_members_per_space = limit("MAX_MEMBERS_PER_SPACE", "50")?;
        if max_members_per_space > MEMBERS_LIMIT {
            bail!("MAX_MEMBERS_PER_SPACE must be at most {MEMBERS_LIMIT}");
        }
        let max_drafts_bytes = parsed("MAX_DRAFTS_BYTES", "104857600")
            .parse()
            .context("MAX_DRAFTS_BYTES must be a positive integer")?;
        if max_drafts_bytes < max_html_bytes as u64 {
            bail!("MAX_DRAFTS_BYTES must not be less than MAX_HTML_BYTES");
        }
        let bot_admin = get("BOT_ADMIN")
            .map(|id| id.parse())
            .transpose()
            .context("BOT_ADMIN must be one Telegram user id")?;

        let github_app = GithubApp {
            id: required("GITHUB_APP_ID")?
                .parse()
                .context("GITHUB_APP_ID must be a number")?,
            slug: github_app_slug()?,
            private_key: EncodingKey::from_rsa_pem(required("GITHUB_APP_PRIVATE_KEY")?.as_bytes())
                .context("GITHUB_APP_PRIVATE_KEY must be the RSA key in PEM format")?,
            client_id: required("GITHUB_APP_CLIENT_ID")?,
            client_secret: required("GITHUB_APP_CLIENT_SECRET")?,
            base_url: public_base_url(&required("PUBLIC_BASE_URL")?)?,
        };
        let space_creators = match parsed("SPACE_CREATORS", "").as_str() {
            "*" => SpaceCreators::Everyone,
            list => SpaceCreators::Only(
                list.split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .context(
                        "SPACE_CREATORS must be '*' or Telegram user ids separated by commas",
                    )?,
            ),
        };

        Ok(Config {
            bot_mode,
            telegram_bot_token: required("TELEGRAM_BOT_TOKEN")?,
            database_url: required("DATABASE_URL")?,
            port,
            max_html_bytes,
            rate_limit_per_hour,
            max_spaces_per_person: limit("MAX_SPACES_PER_PERSON", "5")?,
            max_members_per_space,
            max_pages_per_space: limit("MAX_PAGES_PER_SPACE", "500")?,
            connects_per_hour: limit("CONNECTS_PER_HOUR", "5")?,
            max_drafts_bytes,
            github_api_url: "https://api.github.com".to_string(),
            github_web_url: "https://github.com".to_string(),
            github_app,
            space_creators,
            bot_admin,
        })
    }
}

/// Checks the bot's own address and removes the trailing slash.
fn public_base_url(base: &str) -> Result<String> {
    let url = Url::parse(base).context("PUBLIC_BASE_URL must be a URL")?;
    if url.scheme() != "https" {
        bail!("PUBLIC_BASE_URL must start with https://");
    }
    Ok(base.trim_end_matches('/').to_string())
}

fn webhook_url(base: &str) -> Result<Url> {
    let url = format!("{}/telegram", public_base_url(base)?);
    Url::parse(&url).context("PUBLIC_BASE_URL must be a URL")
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

    /// Defaults for tests that need an `App`. GitHub does not answer: a test that
    /// needs it starts a fake one.
    pub fn test_config() -> Config {
        let mut cfg = cfg(&base()).unwrap();
        cfg.github_api_url = "http://127.0.0.1:1".into();
        cfg.github_web_url = cfg.github_api_url.clone();
        cfg
    }

    /// Everything that is required.
    fn base() -> Vec<(&'static str, &'static str)> {
        vec![
            ("TELEGRAM_BOT_TOKEN", "t"),
            ("DATABASE_URL", "postgres://x"),
            ("PUBLIC_BASE_URL", "https://bot.example/"),
            ("GITHUB_APP_ID", "7"),
            ("GITHUB_APP_SLUG", "htmldrop"),
            ("GITHUB_APP_PRIVATE_KEY", test_key()),
            ("GITHUB_APP_CLIENT_ID", "Iv1.test"),
            ("GITHUB_APP_CLIENT_SECRET", "app-secret"),
        ]
    }

    /// `base` with one variable changed.
    fn with(key: &'static str, value: &'static str) -> Result<Config> {
        let mut pairs = base();
        pairs.push((key, value));
        cfg(&pairs)
    }

    #[test]
    fn defaults() {
        let c = cfg(&base()).unwrap();
        assert!(matches!(c.bot_mode, BotMode::Polling));
        assert_eq!(c.port, 8080);
        assert_eq!(c.max_html_bytes, 5 * 1024 * 1024);
        assert_eq!(c.rate_limit_per_hour, 20);
        assert_eq!((c.max_spaces_per_person, c.connects_per_hour), (5, 5));
        assert_eq!(c.max_members_per_space, 50);
        assert_eq!(c.max_pages_per_space, 500);
        assert_eq!(c.max_drafts_bytes, 100 * 1024 * 1024);
        assert_eq!(c.bot_admin, None);
        assert_eq!(c.github_app.base_url, "https://bot.example");
    }

    /// GitHub makes RSA keys for its Apps. This one is made on the fly, so that no
    /// key, even a useless one, is stored in the repository.
    pub fn test_key() -> &'static str {
        static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        KEY.get_or_init(|| {
            let key = std::process::Command::new("openssl")
                .args(["genrsa", "2048"])
                .output()
                .unwrap();
            String::from_utf8(key.stdout).unwrap()
        })
    }

    #[test]
    fn required_variables() {
        for skipped in 0..base().len() {
            let mut some = base();
            let (key, _) = some.remove(skipped);
            let err = format!("{:#}", cfg(&some).err().unwrap());
            assert!(err.contains(key), "{key}: {err}");
        }
        let err = format!(
            "{:#}",
            with("GITHUB_APP_PRIVATE_KEY", "not a key").err().unwrap()
        );
        assert!(err.contains("GITHUB_APP_PRIVATE_KEY") && !err.contains("not a key"));
        assert!(with("GITHUB_APP_SLUG", "https://github.com/apps/x").is_err());
        assert!(with("GITHUB_APP_SLUG", "my-app").is_ok());
    }

    #[test]
    fn forgotten_space_creators_mean_nobody() {
        let creators = |value: Option<&'static str>| {
            let mut pairs = base();
            pairs.extend(value.map(|v| ("SPACE_CREATORS", v)));
            cfg(&pairs).map(|c| c.space_creators)
        };
        let nobody = || SpaceCreators::Only(vec![]);
        assert_eq!(creators(None).unwrap(), nobody());
        assert_eq!(creators(Some("")).unwrap(), nobody());
        assert_eq!(creators(Some(" , ")).unwrap(), nobody());
        assert_eq!(creators(Some("*")).unwrap(), SpaceCreators::Everyone);
        assert_eq!(
            creators(Some("1, 22")).unwrap(),
            SpaceCreators::Only(vec![1, 22])
        );
        for wrong in ["all", "*,1", "1;2", "@name"] {
            assert!(creators(Some(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn limits_and_the_administrator() {
        assert_eq!(with("BOT_ADMIN", "77").unwrap().bot_admin, Some(77));
        for (key, wrong) in [
            ("BOT_ADMIN", "1,2"),
            ("BOT_ADMIN", "*"),
            ("MAX_SPACES_PER_PERSON", "0"),
            ("MAX_MEMBERS_PER_SPACE", "51"),
            ("CONNECTS_PER_HOUR", "-1"),
            ("MAX_PAGES_PER_SPACE", "0"),
            ("MAX_DRAFTS_BYTES", "1000"),
        ] {
            let err = format!("{:#}", with(key, wrong).err().unwrap());
            assert!(err.contains(key), "{key}={wrong}: {err}");
        }
    }

    #[test]
    fn webhook_mode_needs_an_https_url_and_a_valid_secret() {
        let with = |url: &str, secret: &str| {
            let mut pairs: Vec<(&str, &str)> = base();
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
        assert!(with("BOT_MODE", "carrier-pigeon").is_err());
    }
}
