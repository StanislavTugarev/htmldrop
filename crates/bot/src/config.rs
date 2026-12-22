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

pub struct Config {
    pub bot_mode: BotMode,
    pub telegram_bot_token: String,
    pub database_url: String,
    pub port: u16,
    pub max_html_bytes: usize,
    pub rate_limit_per_hour: u32,
    /// Always the public API; tests point it at a fake server.
    pub github_api_url: String,
    /// Always https://github.com; tests point it at a fake server.
    pub github_web_url: String,
    pub bootstrap: Option<Bootstrap>,
    /// Without it, repositories cannot be connected with `/connect`.
    pub github_app: Option<GithubApp>,
    pub space_creators: SpaceCreators,
}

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
    pub fn can_connect(&self, tg_id: i64) -> bool {
        self.github_app.is_some()
            && match &self.space_creators {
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

        let app_keys = [
            "GITHUB_APP_ID",
            "GITHUB_APP_SLUG",
            "GITHUB_APP_PRIVATE_KEY",
            "GITHUB_APP_CLIENT_ID",
            "GITHUB_APP_CLIENT_SECRET",
        ];
        let github_app = match app_keys.iter().filter(|k| get(k).is_some()).count() {
            0 => None,
            n if n == app_keys.len() => Some(GithubApp {
                id: required("GITHUB_APP_ID")?
                    .parse()
                    .context("GITHUB_APP_ID must be a number")?,
                slug: github_name("GITHUB_APP_SLUG", "my-app")?,
                private_key: EncodingKey::from_rsa_pem(
                    required("GITHUB_APP_PRIVATE_KEY")?.as_bytes(),
                )
                .context("GITHUB_APP_PRIVATE_KEY must be the RSA key in PEM format")?,
                client_id: required("GITHUB_APP_CLIENT_ID")?,
                client_secret: required("GITHUB_APP_CLIENT_SECRET")?,
                base_url: public_base_url(&required("PUBLIC_BASE_URL")?)?,
            }),
            _ => bail!("set either all GITHUB_APP_* variables or none of them"),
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
            github_api_url: "https://api.github.com".to_string(),
            github_web_url: "https://github.com".to_string(),
            bootstrap,
            github_app,
            space_creators,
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
    fn github_app_needs_every_variable() {
        let all = [
            ("GITHUB_APP_ID", "7"),
            ("GITHUB_APP_SLUG", "htmldrop"),
            ("GITHUB_APP_PRIVATE_KEY", test_key()),
            ("GITHUB_APP_CLIENT_ID", "Iv1.x"),
            ("GITHUB_APP_CLIENT_SECRET", "s3cret"),
            ("PUBLIC_BASE_URL", "https://bot.example/"),
        ];
        let app = cfg(&[&BASE[..], &all[..]].concat()).unwrap().github_app;
        assert_eq!(app.unwrap().base_url, "https://bot.example");
        for skipped in 0..all.len() {
            let mut some = [&BASE[..], &all[..]].concat();
            some.remove(BASE.len() + skipped);
            assert!(cfg(&some).is_err(), "without {}", all[skipped].0);
        }
        let mut broken = [&BASE[..], &all[..]].concat();
        broken[BASE.len() + 2].1 = "not a key";
        let err = format!("{:#}", cfg(&broken).err().unwrap());
        assert!(err.contains("GITHUB_APP_PRIVATE_KEY") && !err.contains("not a key"));
    }

    #[test]
    fn forgotten_space_creators_mean_nobody() {
        let creators = |value: Option<&'static str>| {
            let mut pairs = BASE.to_vec();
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
