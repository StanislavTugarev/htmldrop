mod admin;
mod config;
mod connect;
mod db;
mod deploy;
#[cfg(test)]
mod e2e;
mod github;
mod language;
mod manage;
mod page;
mod privacy;
mod sync;
mod telegram;
mod texts;
mod upload;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use teloxide::prelude::*;
use teloxide::types::ParseMode;
use tokio::signal::unix::{signal, SignalKind};
use tracing_subscriber::EnvFilter;

use crate::config::{BotMode, Config, SpaceCreators};
use crate::telegram::App;

#[tokio::main]
async fn main() -> Result<()> {
    // Local development convenience. Production has no .env file, and a missing
    // one is not an error; variables already set in the environment win.
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(e) if e.not_found() => {}
        Err(e) => return Err(e).context("reading .env"),
    }
    let cfg = Config::from_env()?;
    init_logging(&cfg.bot_mode);

    let db = db::connect(&cfg.database_url).await?;
    tracing::info!("database ready, migrations applied");

    match &cfg.space_creators {
        SpaceCreators::Everyone => tracing::info!("anyone can connect repositories"),
        SpaceCreators::Only(ids) => {
            tracing::info!(
                people = ids.len(),
                "only SPACE_CREATORS can connect repositories"
            );
        }
    }

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", cfg.port))
        .await
        .with_context(|| format!("binding 0.0.0.0:{}", cfg.port))?;
    tracing::info!(port = cfg.port, "http port bound");

    let bot = Bot::new(&cfg.telegram_bot_token).parse_mode(ParseMode::Html);
    let me = bot.get_me().await.context("calling Telegram getMe")?;
    let bot_username = me.username().to_string();
    tracing::info!(bot = %bot_username, "connected to Telegram");
    if let Err(e) = telegram::set_commands(&bot).await {
        tracing::warn!(error = ?e, "failed to set bot command list");
    }

    tokio::spawn(cleanup(db.clone()));
    let http = deploy::http_client()?;
    let app = App {
        db,
        bot_username,
        cfg: Arc::new(cfg),
        http,
        busy: Arc::default(),
        followed: Arc::default(),
    };

    // Ctrl-C locally, SIGTERM from Cloud Run.
    let mut interrupt = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut terminate = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
    let shutdown = async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    };
    tokio::spawn(deploy::resume(bot.clone(), app.clone()));
    telegram::run(bot, app, listener, shutdown).await?;
    tracing::info!("stopped");
    Ok(())
}

/// JSON logs in webhook (production) mode, human-readable text locally.
fn init_logging(mode: &BotMode) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match mode {
        BotMode::Webhook(_) => builder.json().init(),
        BotMode::Polling => builder.init(),
    }
}

/// Deletes upload drafts older than an hour and what is left of old `/connect`
/// attempts: at startup and every 10 minutes.
async fn cleanup(db: sqlx::PgPool) {
    let mut tick = tokio::time::interval(Duration::from_secs(10 * 60));
    loop {
        tick.tick().await;
        match db::cleanup_pending(&db).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(n, "stale upload drafts deleted"),
            Err(e) => tracing::warn!(error = ?e, "failed to delete stale drafts"),
        }
        if let Err(e) = db::cleanup_connects(&db).await {
            tracing::warn!(error = ?e, "failed to delete old attempts to connect");
        }
    }
}
