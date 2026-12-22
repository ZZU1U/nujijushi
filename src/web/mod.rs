//! Embedded React admin/mobile apps and HTTP endpoints over the same services as the CLI.

mod access;
mod admin;
mod app_auth;
mod app_me;
pub mod auth;
mod browse;
mod channel_delete;
mod config;
mod curation;
mod data;
mod embeddings;
pub mod forms;
mod media_merges;
mod queue_status;
mod rating_suggestions;
mod recurring;
pub mod routes;
mod setup;
mod tag_suggestions;

use std::sync::Arc;

use crate::error::{Error, Result};
use crate::state::AppState;

pub struct WebState {
    pub app: AppState,
    /// Expected session cookie value (derived from the ui token).
    pub session: String,
    /// CSRF token embedded in every form.
    pub csrf: String,
    /// HMAC key for mobile-app bearer sessions.
    pub(super) app_session_key: [u8; 32],
    /// HMAC key for short-lived media URLs used by the mobile app.
    pub(super) app_media_key: [u8; 32],
    /// Mark session cookies `Secure` (set when a TLS proxy serves the UI).
    pub secure_cookies: bool,
    /// Expected `X-Telegram-Bot-Api-Secret-Token`; `None` unless webhook mode is on.
    pub webhook_secret: Option<String>,
    /// Memoized storage snapshot. The scan walks the blob store, and the
    /// settings card may be refreshed often; holding this mutex across the
    /// scan makes concurrent cache misses share one walk instead of
    /// stampeding the disk.
    pub(super) storage_stats: tokio::sync::Mutex<Option<CachedStorageStats>>,
}

/// Ages out the storage card's snapshot without re-walking the archive.
pub(super) const STORAGE_STATS_TTL: std::time::Duration = std::time::Duration::from_secs(15);

pub(super) struct CachedStorageStats {
    pub(super) fetched_at: std::time::Instant,
    pub(super) stats: crate::storage::stats::StorageStats,
}

impl WebState {
    pub fn new(app: AppState) -> Result<Arc<Self>> {
        let token = app
            .cfg
            .ui_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| {
                Error::config("no UI token: set [web] token in config.toml or NUJIJUSHI_UI_TOKEN")
            })?;
        let session = auth::derive_at(token, "session", &app.cfg.web_base_path);
        let csrf = auth::derive_at(token, "csrf", &app.cfg.web_base_path);
        let app_session_key = auth::key_at(token, "app-session", &app.cfg.web_base_path);
        let app_media_key = auth::key_at(token, "app-media", &app.cfg.web_base_path);
        let webhook_secret = if app.cfg.bot_mode == crate::config::BotMode::Webhook {
            Some(crate::bot::webhook_secret(&app)?)
        } else {
            None
        };
        let secure_cookies = app.cfg.secure_cookies;
        Ok(Arc::new(Self {
            app,
            session,
            csrf,
            app_session_key,
            app_media_key,
            secure_cookies,
            webhook_secret,
            storage_stats: tokio::sync::Mutex::new(None),
        }))
    }

    pub(super) fn base_path(&self) -> &str {
        &self.app.cfg.web_base_path
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_path())
    }
}

pub async fn serve(state: AppState, bind: Option<String>) -> Result<()> {
    let ws = WebState::new(state)?;
    let addr = bind.unwrap_or_else(|| ws.app.cfg.bind.clone());
    let socket: std::net::SocketAddr = addr
        .parse()
        .map_err(|_| Error::invalid(format!("invalid bind address: {addr}")))?;
    if !socket.ip().is_loopback() {
        tracing::warn!(
            "admin UI binds to {} - you are exposing it beyond this machine",
            socket.ip()
        );
    }
    let listener = tokio::net::TcpListener::bind(socket)
        .await
        .map_err(|e| Error::other(format!("cannot bind {socket}: {e}")))?;
    if admin::assets_available() {
        println!("admin UI   http://{socket}{}", ws.url("/"));
    } else {
        tracing::info!("admin UI assets missing; HTTP service listening on {socket}");
    }
    if admin::app_available() {
        println!("web app    http://{socket}{}", ws.url("/app"));
    }
    if ws.webhook_secret.is_some() {
        let app = ws.app.clone();
        tokio::spawn(async move { crate::bot::menus::initialize(&app).await });
        match crate::bot::webhook_target(&ws.app.cfg) {
            Ok(url) => println!("webhook    {url}  (Telegram posts updates here)"),
            Err(err) => println!("webhook    misconfigured: {err}"),
        }
    }
    if admin::assets_available() {
        println!(
            "log in with the ui token from {}",
            ws.app.cfg.home.join("config.toml").display()
        );
    }

    // the UI can queue imports, so it also runs the import worker
    let worker = crate::jobs::worker::JobWorker::new(ws.app.clone());
    tokio::spawn(async move {
        if let Err(err) = worker.run(std::future::pending::<()>()).await {
            tracing::error!("import worker stopped: {err}");
        }
    });
    axum::serve(listener, routes::router(ws))
        .await
        .map_err(|e| Error::other(format!("web server stopped: {e}")))?;
    Ok(())
}
