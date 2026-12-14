//! Shared runtime state handed to the CLI, scheduler and web UI.

use std::fs::{File, OpenOptions, TryLockError};
use std::sync::Arc;

use crate::blob::BlobStore;
use crate::config::Config;
use crate::db::Db;
use crate::error::Result;
use crate::render::Renderer;
use crate::tg::Transport;

const STORAGE_LOCK: &str = "blob-storage.lock";

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: Db,
    pub blobs: Arc<BlobStore>,
    pub renderer: Arc<Renderer>,
    pub transport: Option<Arc<dyn Transport>>,
    pub(crate) media_jobs: Arc<tokio::sync::Notify>,
    /// `[telegram] artist_gallery_url` with `{bot_username}` filled from the
    /// token's getMe identity. Only a configured placeholder uses this cache.
    pub(crate) artist_gallery: Arc<tokio::sync::OnceCell<String>>,
}

impl AppState {
    /// The artist caption link as it can be rendered right now. A literal URL
    /// needs no network; a placeholder contributes nothing until it resolves.
    pub(crate) fn artist_gallery_base(&self) -> Option<&str> {
        let raw = self.cfg.artist_gallery_url.as_deref()?;
        if crate::config::artist_gallery_base(raw).is_some() {
            return Some(raw);
        }
        self.artist_gallery.get().map(String::as_str)
    }

    /// Resolve the configured `{bot_username}` placeholder once from getMe.
    /// Captions stay plain when resolution fails, and the next render retries.
    pub(crate) async fn resolve_artist_gallery_base(&self) {
        let Some(raw) = self.cfg.artist_gallery_url.as_deref() else {
            return;
        };
        if crate::config::artist_gallery_base(raw).is_some() || self.artist_gallery.get().is_some()
        {
            return;
        }
        let Some(transport) = self.transport.as_deref() else {
            return;
        };
        let resolved = self
            .artist_gallery
            .get_or_try_init(|| async {
                let me = transport.me().await.map_err(|err| {
                    crate::error::Error::other(format!(
                        "could not resolve the bot username for artist gallery links: {err}"
                    ))
                })?;
                crate::config::artist_gallery_for_bot(raw, &me).ok_or_else(|| {
                    crate::error::Error::other(format!(
                        "Telegram returned an unusable bot identity for artist gallery links: {me}"
                    ))
                })
            })
            .await;
        if let Err(err) = resolved {
            tracing::warn!(
                %err,
                "artist gallery links are unavailable for this caption"
            );
        }
    }

    pub(crate) async fn storage_read(&self) -> Result<File> {
        loop {
            if let Some(lock) = self.try_staging_shared_lock(STORAGE_LOCK).await? {
                return Ok(lock);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub(crate) async fn storage_cleanup(&self) -> Result<File> {
        self.try_staging_lock(STORAGE_LOCK).await?.ok_or_else(|| {
            crate::error::Error::invalid(
                "Archive storage is busy. Try again when active imports, uploads or other storage operations finish.",
            )
        })
    }

    /// The exclusive storage lock without waiting, for the background prune
    /// pass: a busy archive simply skips that pass.
    pub(crate) async fn try_storage_exclusive(&self) -> Result<Option<File>> {
        self.try_staging_lock(STORAGE_LOCK).await
    }
    pub fn open(cfg: Config, transport: Option<Arc<dyn Transport>>) -> Result<Self> {
        cfg.ensure_layout()?;
        let db = Db::connect(&cfg.database)?;
        let blobs = Arc::new(BlobStore::new(cfg.blobs_dir(), cfg.thumbs_dir())?);
        let renderer = Arc::new(Renderer::new()?);
        Ok(Self {
            cfg: Arc::new(cfg),
            db,
            blobs,
            renderer,
            transport,
            media_jobs: Arc::new(tokio::sync::Notify::new()),
            artist_gallery: Arc::new(tokio::sync::OnceCell::new()),
        })
    }

    pub fn require_transport(&self) -> Result<Arc<dyn Transport>> {
        self.transport.clone().ok_or_else(|| {
            crate::error::Error::config("telegram transport unavailable (set TG_BOT_TOKEN)")
        })
    }

    /// Keep lock files in place so worker processes always share the same inode.
    pub(crate) async fn try_staging_lock(&self, name: &str) -> Result<Option<File>> {
        self.try_staging_lock_mode(name, false).await
    }

    pub(crate) async fn try_staging_shared_lock(&self, name: &str) -> Result<Option<File>> {
        self.try_staging_lock_mode(name, true).await
    }

    async fn try_staging_lock_mode(&self, name: &str, shared: bool) -> Result<Option<File>> {
        let path = self.cfg.staging_dir().join(name);
        tokio::task::spawn_blocking(move || {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            let locked = if shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            };
            match locked {
                Ok(()) => Ok(Some(file)),
                Err(TryLockError::WouldBlock) => Ok(None),
                Err(TryLockError::Error(err)) => Err(err.into()),
            }
        })
        .await?
    }
}
