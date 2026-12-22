//! Layered configuration: file at `$NUJIJUSHI_HOME/config.toml`, overridable by env.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};

pub mod edit;

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub bot_token: Option<String>,
    /// Custom Bot API endpoint (a self-hosted server or a proxy in front of one).
    /// `None` means the official cloud API at `https://api.telegram.org`.
    pub telegram_api_url: Option<url::Url>,
    /// Optional Telegram Mini App link for artists without a selected main source.
    pub artist_gallery_url: Option<String>,
    /// Run the Telegram command interface.
    pub bot_enabled: bool,
    /// Notify configured admins about empty queues and unconfirmed sends.
    pub queue_alerts: bool,
    /// Score guest suggestions and require admin approval before guests queue posts.
    pub guest_reputation: bool,
    /// Long polling (default) or a webhook served by the admin web server.
    pub bot_mode: BotMode,
    pub bot_poll_timeout_secs: u32,
    /// Public HTTPS base URL for webhook mode (e.g. `https://bot.example.com`).
    pub webhook_url: Option<String>,
    /// Webhook secret; generated and stored in the database when absent.
    pub webhook_secret: Option<String>,
    pub access: AccessConfig,
    pub public_telegram_fallback: bool,
    pub ui_token: Option<String>,
    pub bind: String,
    /// Web mount path, empty for the root and without a trailing slash otherwise.
    pub web_base_path: String,
    /// Set `Secure` on the session cookies when a TLS proxy serves the UI.
    pub secure_cookies: bool,
    /// Where imported posts are mirrored (local folder, WebDAV, Telegram).
    pub storage: StorageConfig,
    /// Metadata store: SQLite by default, PostgreSQL or MySQL server optionally.
    pub database: DatabaseUrl,
    pub tag_suggestions: TagSuggestionsConfig,
    /// Optional local rating detector sidecar (explicit/questionable suggestions).
    pub rating_suggestions: RatingSuggestionsConfig,
    /// Optional local image embedding sidecar (semantic search and similar posts).
    pub embeddings: EmbeddingsConfig,
    /// Proxy for Telegram, storage uploads and the t.me embed fallback.
    pub proxy_url: Option<String>,
    /// Hosts that must bypass the proxy (comma separated).
    pub proxy_no_proxy: Option<String>,
    pub gallery_dl: String,
    pub pixiv_backend: PixivBackend,
    pub twitter_backend: TwitterBackend,
    pub fanbox_backend: FanboxBackend,
    pub pawchive_backend: PawchiveBackend,
    /// Optional User-Agent for native FANBOX requests (defaults to Firefox).
    pub fanbox_user_agent: Option<String>,
    /// Create a Telegram-safe JPEG derivative when an imported photo exceeds the limits.
    pub auto_fit_telegram: bool,
    /// Create a saved post for each imported source (default on; off archives the
    /// source metadata and media without creating or updating a saved post).
    pub create_saved_post: bool,
    #[cfg(test)]
    pub(crate) pixiv_test_origin: Option<url::Url>,
    #[cfg(test)]
    pub(crate) twitter_test_origin: Option<url::Url>,
    #[cfg(test)]
    pub(crate) rednote_test_origin: Option<url::Url>,
    #[cfg(test)]
    pub(crate) patreon_test_origin: Option<url::Url>,
    #[cfg(test)]
    pub(crate) pawchive_test_origin: Option<url::Url>,
    /// Override the `curl` binary for native FANBOX tests.
    #[cfg(test)]
    pub(crate) fanbox_curl: Option<String>,
    pub ffmpeg: String,
    pub import_timeout_secs: u64,
    pub max_concurrent_imports: usize,
    pub caption_limit: usize,
    pub max_upload_bytes: u64,
}

/// Where the metadata store lives.
///
/// The default is a SQLite file inside `$NUJIJUSHI_HOME`. Setting
/// `NUJIJUSHI_DATABASE_URL` or `[database] url` switches the whole application
/// (CLI, admin UI, bot and jobs) to another backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseUrl {
    Sqlite(PathBuf),
    Postgres(String),
    MySql(String),
}

const DEFAULT_DB_FILE: &str = "nujijushi.sqlite3";

impl DatabaseUrl {
    /// Parse `[database] url`. An empty value means the default SQLite file.
    ///
    /// * `sqlite:<path>` or a bare path → SQLite (relative paths are resolved
    ///   against the nujijushi home, not the process working directory),
    /// * `postgres://…` / `postgresql://…` → PostgreSQL,
    /// * `mysql://…` → MySQL.
    pub fn parse(raw: &str, home: &Path) -> Result<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Ok(Self::Sqlite(home.join(DEFAULT_DB_FILE)));
        }
        if let Some(path) = raw.strip_prefix("sqlite:") {
            // Accept `sqlite:/abs/path`, `sqlite:///abs/path` and
            // `sqlite:relative/path`.
            let path = path.strip_prefix("//").unwrap_or(path);
            if path.trim().is_empty() {
                return Err(Error::config("sqlite database URL needs a file path"));
            }
            return Ok(Self::Sqlite(resolve_sqlite_path(path, home)));
        }
        if raw.starts_with("postgres://")
            || raw.starts_with("postgresql://")
            || raw.starts_with("mysql://")
        {
            let parsed = url::Url::parse(raw)
                .map_err(|err| Error::config(format!("database URL is not a valid URL: {err}")))?;
            if parsed.host_str().is_none() {
                return Err(Error::config(format!(
                    "database URL {} has no host",
                    parsed.scheme()
                )));
            }
            return Ok(if parsed.scheme() == "mysql" {
                Self::MySql(raw.to_string())
            } else {
                Self::Postgres(raw.to_string())
            });
        }
        if !raw.contains("://") && !raw.contains(':') {
            return Ok(Self::Sqlite(resolve_sqlite_path(raw, home)));
        }
        Err(Error::config(format!(
            "[database] url must start with sqlite:, postgres:// or mysql://, got {raw:?}"
        )))
    }

    /// Name for status output, with any password removed.
    pub fn label(&self) -> String {
        match self {
            Self::Sqlite(path) => path.display().to_string(),
            Self::Postgres(url) | Self::MySql(url) => redact_credentials(url),
        }
    }

    pub fn is_sqlite(&self) -> bool {
        matches!(self, Self::Sqlite(_))
    }

    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "sqlite",
            Self::Postgres(_) => "postgres",
            Self::MySql(_) => "mysql",
        }
    }
}

fn resolve_sqlite_path(raw: &str, home: &Path) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        home.join(path)
    }
}

fn redact_credentials(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            if url.password().is_some() {
                let _ = url.set_password(Some("***"));
            }
            url.to_string()
        }
        Err(_) => "<unparseable database URL>".to_string(),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PixivBackend {
    #[default]
    GalleryDl,
    Native,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TwitterBackend {
    #[default]
    GalleryDl,
    Native,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FanboxBackend {
    #[default]
    GalleryDl,
    Native,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PawchiveBackend {
    #[default]
    Native,
    GalleryDl,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TagSuggestionsConfig {
    pub enabled: bool,
    pub tagger_port: std::num::NonZeroU16,
    pub online_fallback: bool,
}

impl Default for TagSuggestionsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tagger_port: std::num::NonZeroU16::new(8790).unwrap(),
            online_fallback: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RatingSuggestionsConfig {
    pub enabled: bool,
    pub port: std::num::NonZeroU16,
}

impl Default for RatingSuggestionsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: std::num::NonZeroU16::new(8791).unwrap(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct EmbeddingsConfig {
    pub enabled: bool,
    pub port: std::num::NonZeroU16,
}

impl Default for EmbeddingsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: std::num::NonZeroU16::new(8792).unwrap(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMode {
    Polling,
    Webhook,
}

impl BotMode {
    pub fn as_str(self) -> &'static str {
        match self {
            BotMode::Polling => "polling",
            BotMode::Webhook => "webhook",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "polling" | "poll" | "getupdates" => Some(BotMode::Polling),
            "webhook" | "push" => Some(BotMode::Webhook),
            _ => None,
        }
    }
}

/// External copy of the archive: which sinks are on, and with what settings.
#[derive(Debug, Clone, Default)]
pub struct StorageConfig {
    /// Mirror posts right after they are imported.
    pub on_import: bool,
    /// Remove the local copy of mirrored media this many days after the
    /// latest confirmed send. 0 keeps local media forever.
    pub prune_sent_after_days: u32,
    /// Optional subfolder inside every sink (e.g. `nujijushi`).
    pub root: String,
    pub local: Option<LocalSinkConfig>,
    pub webdav: Option<WebdavSinkConfig>,
    pub s3: Option<S3SinkConfig>,
    pub telegram: Option<TelegramSinkConfig>,
}

impl StorageConfig {
    pub fn any_enabled(&self) -> bool {
        self.local.is_some()
            || self.webdav.is_some()
            || self.s3.is_some()
            || self.telegram.is_some()
    }
}

#[derive(Debug, Clone)]
pub struct LocalSinkConfig {
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct WebdavSinkConfig {
    pub url: String,
    pub username: String,
    pub password: String,
}

/// An S3-compatible bucket: AWS S3, Cloudflare R2, Backblaze B2, MinIO, …
///
/// `endpoint` is `None` for AWS itself; otherwise it is the provider's
/// base URL, and `path_style` defaults to true there (most S3-compatible
/// gateways do not serve virtual-hosted buckets).
#[derive(Debug, Clone)]
pub struct S3SinkConfig {
    pub endpoint: Option<String>,
    pub region: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub path_style: bool,
}

#[derive(Debug, Clone)]
pub struct TelegramSinkConfig {
    pub chat_id: String,
}

/// Who may talk to the bot and what they may do.
#[derive(Debug, Clone)]
pub struct AccessConfig {
    pub admins: Vec<i64>,
    pub guests: Vec<i64>,
    /// Unknown users are registered as guests on first contact.
    pub public: bool,
    pub allow_import: bool,
    pub allow_browse: bool,
    pub allow_queue: bool,
    pub allow_publish: bool,
    pub allow_curate: bool,
    /// Let guests see NSFW posts in `/ls`.
    pub allow_nsfw_browse: bool,
    pub import_quota_per_day: u32,
    pub queue_quota_per_day: u32,
}

impl Default for AccessConfig {
    fn default() -> Self {
        Self {
            admins: Vec::new(),
            guests: Vec::new(),
            public: false,
            allow_import: true,
            allow_browse: false,
            allow_queue: false,
            allow_publish: false,
            allow_curate: false,
            allow_nsfw_browse: false,
            import_quota_per_day: 20,
            queue_quota_per_day: 20,
        }
    }
}

impl AccessConfig {
    pub fn is_admin(&self, tg_id: i64) -> bool {
        self.admins.contains(&tg_id)
    }

    pub fn is_listed_guest(&self, tg_id: i64) -> bool {
        self.guests.contains(&tg_id)
    }
}

#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    telegram: TelegramSection,
    #[serde(default)]
    web: WebSection,
    #[serde(default)]
    import: ImportSection,
    #[serde(default)]
    limits: LimitsSection,
    #[serde(default)]
    bot: BotSection,
    #[serde(default)]
    proxy: ProxySection,
    #[serde(default)]
    storage: StorageSection,
    #[serde(default)]
    database: DatabaseSection,
    #[serde(default)]
    tag_suggestions: TagSuggestionsConfig,
    #[serde(default)]
    rating_suggestions: RatingSuggestionsConfig,
    #[serde(default)]
    embeddings: EmbeddingsConfig,
    #[serde(default)]
    access: AccessSection,
}

#[derive(Debug, Default, Deserialize)]
struct TelegramSection {
    bot_token: Option<String>,
    api_url: Option<String>,
    artist_gallery_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WebSection {
    bind: Option<String>,
    token: Option<String>,
    base_path: Option<String>,
    secure_cookies: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct ImportSection {
    gallery_dl: Option<String>,
    #[serde(default)]
    pixiv_backend: PixivBackend,
    #[serde(default)]
    twitter_backend: TwitterBackend,
    #[serde(default)]
    fanbox_backend: FanboxBackend,
    #[serde(default)]
    pawchive_backend: PawchiveBackend,
    fanbox_user_agent: Option<String>,
    ffmpeg: Option<String>,
    timeout_secs: Option<u64>,
    max_concurrent: Option<usize>,
    public_telegram_fallback: Option<bool>,
    auto_fit_telegram: Option<bool>,
    create_saved_post: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct StorageSection {
    on_import: Option<bool>,
    prune_sent_after_days: Option<u32>,
    root: Option<String>,
    #[serde(default)]
    local: Option<StorageLocalSection>,
    #[serde(default)]
    webdav: Option<StorageWebdavSection>,
    #[serde(default)]
    s3: Option<StorageS3Section>,
    #[serde(default)]
    telegram: Option<StorageTelegramSection>,
}

#[derive(Debug, Default, Deserialize)]
struct StorageLocalSection {
    enabled: Option<bool>,
    path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StorageWebdavSection {
    enabled: Option<bool>,
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StorageS3Section {
    enabled: Option<bool>,
    endpoint: Option<String>,
    region: Option<String>,
    bucket: Option<String>,
    access_key: Option<String>,
    secret_key: Option<String>,
    path_style: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct StorageTelegramSection {
    enabled: Option<bool>,
    chat_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DatabaseSection {
    url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ProxySection {
    url: Option<String>,
    no_proxy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BotSection {
    enabled: Option<bool>,
    queue_alerts: Option<bool>,
    guest_reputation: Option<bool>,
    mode: Option<String>,
    poll_timeout_secs: Option<u32>,
    webhook_url: Option<String>,
    webhook_secret: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AccessSection {
    admins: Option<Vec<i64>>,
    guests: Option<Vec<i64>>,
    public: Option<bool>,
    allow_import: Option<bool>,
    allow_browse: Option<bool>,
    allow_queue: Option<bool>,
    allow_publish: Option<bool>,
    allow_curate: Option<bool>,
    allow_nsfw_browse: Option<bool>,
    import_quota_per_day: Option<u32>,
    queue_quota_per_day: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct LimitsSection {
    caption_chars: Option<usize>,
    max_upload_bytes: Option<u64>,
}

impl Config {
    /// Resolve the nujijushi home directory without loading the config file.
    pub fn resolve_home(override_home: Option<&Path>) -> Result<PathBuf> {
        if let Some(home) = override_home {
            return Ok(absolutize(home));
        }
        if let Ok(env_home) = std::env::var("NUJIJUSHI_HOME")
            && !env_home.trim().is_empty()
        {
            return Ok(absolutize(Path::new(env_home.trim())));
        }
        let base = directories::BaseDirs::new()
            .ok_or_else(|| Error::config("cannot determine home directory"))?;
        Ok(base.home_dir().join(".nujijushi"))
    }

    pub fn load(override_home: Option<&Path>) -> Result<Self> {
        let home = Self::resolve_home(override_home)?;
        Self::load_from_home(home)
    }

    pub fn load_from_home(home: PathBuf) -> Result<Self> {
        let path = home.join("config.toml");
        let file: FileConfig = if path.exists() {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| Error::config(format!("cannot read {}: {e}", path.display())))?;
            toml::from_str(&text)
                .map_err(|e| Error::config(format!("cannot parse {}: {e}", path.display())))?
        } else {
            FileConfig::default()
        };

        let env_str = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());

        let bot_token = env_str("TG_BOT_TOKEN").or(file.telegram.bot_token);
        let telegram_api_url = parse_telegram_api_url(
            env_str("NUJIJUSHI_TG_API_URL")
                .or(file.telegram.api_url)
                .as_deref(),
        )?;
        let bot_enabled = match env_str("NUJIJUSHI_BOT").as_deref() {
            Some("0" | "false" | "no" | "off") => false,
            Some("1" | "true" | "yes" | "on") => true,
            _ => file.bot.enabled.unwrap_or(true),
        };
        let mode_raw = env_str("NUJIJUSHI_BOT_MODE").or(file.bot.mode);
        let bot_mode = match mode_raw.as_deref() {
            Some(raw) => BotMode::parse(raw).ok_or_else(|| {
                Error::config(format!(
                    "[bot] mode must be polling or webhook, got {raw:?}"
                ))
            })?,
            None => BotMode::Polling,
        };
        let admins = env_str("NUJIJUSHI_ADMINS")
            .map(|raw| parse_ids(&raw))
            .or(file.access.admins)
            .unwrap_or_default();
        let access = AccessConfig {
            admins,
            guests: file.access.guests.unwrap_or_default(),
            public: file.access.public.unwrap_or(false),
            allow_import: file.access.allow_import.unwrap_or(true),
            allow_browse: file.access.allow_browse.unwrap_or(false),
            allow_queue: file.access.allow_queue.unwrap_or(false),
            allow_publish: file.access.allow_publish.unwrap_or(false),
            allow_curate: file.access.allow_curate.unwrap_or(false),
            allow_nsfw_browse: file.access.allow_nsfw_browse.unwrap_or(false),
            import_quota_per_day: file.access.import_quota_per_day.unwrap_or(20),
            queue_quota_per_day: file.access.queue_quota_per_day.unwrap_or(20),
        };
        let ui_token = env_str("NUJIJUSHI_UI_TOKEN").or(file.web.token);
        let bind = env_str("NUJIJUSHI_BIND")
            .or(file.web.bind)
            .unwrap_or_else(|| "127.0.0.1:8788".to_string());
        let web_base_path = parse_web_base_path(
            env_str("NUJIJUSHI_WEB_BASE_PATH")
                .or(file.web.base_path)
                .as_deref()
                .unwrap_or_default(),
        )?;
        let secure_cookies = match env_str("NUJIJUSHI_SECURE_COOKIES") {
            Some(value) => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            None => file.web.secure_cookies.unwrap_or(false),
        };

        let database = DatabaseUrl::parse(
            env_str("NUJIJUSHI_DATABASE_URL")
                .or(file.database.url)
                .as_deref()
                .unwrap_or_default(),
            &home,
        )?;

        Ok(Config {
            home,
            bot_token,
            telegram_api_url,
            artist_gallery_url: parse_artist_gallery_url(
                file.telegram.artist_gallery_url.as_deref(),
            )?,
            bot_enabled,
            queue_alerts: file.bot.queue_alerts.unwrap_or(false),
            guest_reputation: file.bot.guest_reputation.unwrap_or(false),
            bot_mode,
            bot_poll_timeout_secs: file.bot.poll_timeout_secs.unwrap_or(30).clamp(1, 120),
            webhook_url: env_str("NUJIJUSHI_WEBHOOK_URL")
                .or(file.bot.webhook_url)
                .map(|url| url.trim().to_string())
                .filter(|url| !url.is_empty()),
            webhook_secret: env_str("NUJIJUSHI_WEBHOOK_SECRET")
                .or(file.bot.webhook_secret)
                .map(|secret| secret.trim().to_string())
                .filter(|secret| !secret.is_empty()),
            access,
            public_telegram_fallback: file.import.public_telegram_fallback.unwrap_or(true),
            ui_token,
            bind,
            web_base_path,
            secure_cookies,
            storage: parse_storage(&file.storage)?,
            database,
            tag_suggestions: file.tag_suggestions,
            rating_suggestions: file.rating_suggestions,
            embeddings: file.embeddings,
            proxy_url: env_str("NUJIJUSHI_PROXY")
                .or(file.proxy.url)
                .map(|url| url.trim().to_string())
                .filter(|url| !url.is_empty()),
            proxy_no_proxy: env_str("NUJIJUSHI_NO_PROXY")
                .or(file.proxy.no_proxy)
                .map(|hosts| hosts.trim().to_string())
                .filter(|hosts| !hosts.is_empty()),
            gallery_dl: env_str("NUJIJUSHI_GALLERY_DL")
                .or(file.import.gallery_dl)
                .unwrap_or_else(|| "gallery-dl".to_string()),
            pixiv_backend: file.import.pixiv_backend,
            twitter_backend: file.import.twitter_backend,
            fanbox_backend: file.import.fanbox_backend,
            pawchive_backend: file.import.pawchive_backend,
            fanbox_user_agent: file
                .import
                .fanbox_user_agent
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            auto_fit_telegram: file.import.auto_fit_telegram.unwrap_or(false),
            create_saved_post: file.import.create_saved_post.unwrap_or(true),
            #[cfg(test)]
            pixiv_test_origin: None,
            #[cfg(test)]
            twitter_test_origin: None,
            #[cfg(test)]
            rednote_test_origin: None,
            #[cfg(test)]
            patreon_test_origin: None,
            #[cfg(test)]
            pawchive_test_origin: None,
            #[cfg(test)]
            fanbox_curl: None,
            ffmpeg: file.import.ffmpeg.unwrap_or_else(|| "ffmpeg".to_string()),
            import_timeout_secs: file.import.timeout_secs.unwrap_or(1800),
            max_concurrent_imports: file.import.max_concurrent.unwrap_or(2).max(1),
            caption_limit: file.limits.caption_chars.unwrap_or(1024),
            max_upload_bytes: file.limits.max_upload_bytes.unwrap_or(50 * 1024 * 1024),
        })
    }

    /// Subfolder used by every storage sink (may be empty).
    pub fn storage_root(&self) -> String {
        self.storage.root.clone()
    }

    pub fn proxy_enabled(&self) -> bool {
        self.proxy_url.is_some()
    }

    /// The configured custom Bot API endpoint, if any.
    pub fn custom_telegram_api(&self) -> Option<&url::Url> {
        self.telegram_api_url
            .as_ref()
            .filter(|url| !is_official_telegram_origin(url))
    }

    /// True when a self-hosted Bot API server (or a proxy in front of one) is
    /// configured instead of the official cloud endpoint.
    pub fn uses_custom_telegram_api(&self) -> bool {
        self.custom_telegram_api().is_some()
    }

    /// Largest file the configured Bot API endpoint accepts for upload.
    ///
    /// The official cloud API caps videos and documents at 50,000,000 bytes; a
    /// self-hosted server in `--local` mode accepts up to 2,000,000,000 bytes.
    /// `[limits] max_upload_bytes` remains the operator's own ceiling. The
    /// 10,000,000-byte photo limit is separate and always applies.
    pub fn telegram_upload_limit(&self) -> u64 {
        if self.uses_custom_telegram_api() {
            self.max_upload_bytes.min(2_000_000_000)
        } else {
            self.max_upload_bytes.min(50_000_000)
        }
    }

    /// SQLite file that backs the metadata store. For server backends this is
    /// the conventional default path, which does not exist on disk.
    pub fn db_path(&self) -> PathBuf {
        match &self.database {
            DatabaseUrl::Sqlite(path) => path.clone(),
            _ => self.home.join("nujijushi.sqlite3"),
        }
    }

    /// The SQLite file when SQLite is configured, `None` for server backends.
    pub fn sqlite_path(&self) -> Option<&Path> {
        match &self.database {
            DatabaseUrl::Sqlite(path) => Some(path.as_path()),
            _ => None,
        }
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.home.join("blobs")
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.home.join("thumbs")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.home.join("staging")
    }

    pub fn cookies_dir(&self) -> PathBuf {
        self.home.join("cookies")
    }

    pub fn export_dir(&self) -> PathBuf {
        self.home.join("export")
    }

    pub fn require_bot_token(&self) -> Result<&str> {
        self.bot_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| {
                Error::config(
                    "no Telegram bot token: set TG_BOT_TOKEN or [telegram] bot_token in config.toml",
                )
            })
    }

    /// Create the home layout (idempotent).
    pub fn ensure_layout(&self) -> Result<()> {
        for dir in [
            self.home.clone(),
            self.blobs_dir(),
            self.thumbs_dir(),
            self.staging_dir(),
            self.cookies_dir(),
            self.export_dir(),
        ] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| Error::config(format!("cannot create {}: {e}", dir.display())))?;
        }
        // Session cookies are credentials: keep the directory private.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(self.cookies_dir(), std::fs::Permissions::from_mode(0o700))
                .map_err(|e| {
                    Error::config(format!(
                        "cannot chmod {}: {e}",
                        self.cookies_dir().display()
                    ))
                })?;
        }
        Ok(())
    }

    /// Write a starter config.toml if none exists. Returns true when written.
    pub fn write_default_config(&self, bot_token: Option<&str>) -> Result<bool> {
        let path = self.home.join("config.toml");
        if path.exists() {
            return Ok(false);
        }
        let token_line = match bot_token {
            Some(t) => format!("bot_token = \"{t}\""),
            None => "# bot_token = \"123456:ABC-DEF...\"\n# or export TG_BOT_TOKEN".to_string(),
        };
        let body = format!(
            r#"# nujijushi configuration
# Home directory: {home}
# Secrets may also come from the environment: TG_BOT_TOKEN, NUJIJUSHI_UI_TOKEN, NUJIJUSHI_BIND.

[telegram]
{token_line}
# Optional Bot API endpoint for a self-hosted telegram-bot-api server.
# Leave it unset for the official cloud API.
# api_url = "http://127.0.0.1:8081"
# Optional artist links in captions. {{bot_username}} is filled from the bot token.
# Omit /{{shortname}} for a Main Mini App; otherwise use a named Mini App's short name.
# artist_gallery_url = "https://t.me/{{bot_username}}"

[web]
bind = "{bind}"
# Mount all web routes here. A reverse proxy should preserve this prefix.
base_path = "{web_base_path}"  # e.g. "/archive", or "" for the root
# Mark session cookies Secure when a TLS proxy serves this UI.
secure_cookies = false
# Password for the admin UI (also NUJIJUSHI_UI_TOKEN). Generated on `nujijushi init`.
token = "{ui_token}"

[import]
# External helpers. `nujijushi doctor` verifies these.
gallery_dl = "gallery-dl"
pixiv_backend = "gallery-dl"  # "native" for Pixiv artwork and creator watches
# Native Pixiv uses cookies/pixiv.txt with PHPSESSID for signed-in access.
twitter_backend = "gallery-dl"  # "native" for signed-in individual X posts
# Native X uses cookies/twitter.txt (or cookies/x.com.txt) with auth_token and ct0.
fanbox_backend = "gallery-dl"  # "native" for individual FANBOX posts (needs curl)
# Native FANBOX uses cookies/fanbox.txt with FANBOXSESSID; watches stay on gallery-dl.
# Native Pawchive posts and creator watches use the public API; no cookie is needed.
pawchive_backend = "native"  # "gallery-dl" is the fallback for imports and watches
# Optional User-Agent for native FANBOX requests (defaults to Firefox).
# fanbox_user_agent = ""
ffmpeg = "ffmpeg"
timeout_secs = {timeout}
max_concurrent = 2
# Create a Telegram-safe JPEG derivative when an imported photo exceeds the photo limits.
auto_fit_telegram = false
# Create a saved post for each imported source (its metadata and media together).
# Set false to archive the source metadata and media without saving a post.
create_saved_post = true

[tag_suggestions]
# Start a local FoidFinder server before enabling this.
enabled = false
tagger_port = 8790
online_fallback = false

[rating_suggestions]
# Start a local rating detector sidecar before enabling this.
enabled = false
port = 8791

[embeddings]
# Start a local image embedding sidecar before enabling this.
enabled = false
port = 8792

[limits]
caption_chars = 1024
max_upload_bytes = 52428800

[database]
# Metadata store; unset keeps $NUJIJUSHI_HOME/nujijushi.sqlite3.
# url = "sqlite:archive.sqlite3"   # relative to the home directory
# url = "postgres://user:pass@host:5432/nujijushi?sslmode=prefer"
# url = "mysql://user:pass@host:3306/nujijushi?sslmode=require"

[storage]
# Mirror every imported post to the sinks below (`nujijushi storage sync` backfills).
on_import = true
# Reclaim the local copy of mirrored media this many days after the latest
# confirmed send (the worker sweeps every 6 hours). 0 keeps local media forever.
prune_sent_after_days = 0
# Optional subfolder inside each sink, e.g. "nujijushi".
root = ""

# [storage.local]
# enabled = false
# path = "/Users/me/Google Drive/art"     # any mounted/synced folder

# [storage.webdav]
# enabled = false
# url = "https://cloud.example.com/remote.php/dav/files/me/art"
# username = "me"
# password = "app-password"

# [storage.s3]
# enabled = false
# bucket = "nujijushi"
# region = "us-east-1"
# access_key = "AKIA…"
# secret_key = "…"
# # Custom endpoint for S3-compatible providers (Cloudflare R2, Backblaze B2,
# # MinIO, …). Omit for AWS S3. Path-style addressing is the default there.
# # endpoint = "https://<account-id>.r2.cloudflarestorage.com"
# # path_style = true

# [storage.telegram]
# enabled = false
# chat_id = "-1001234567890"             # a private channel used as a backup drive

[proxy]
# Optional HTTP(S) or SOCKS proxy. Applies to Telegram, storage uploads and the
# t.me embed fallback; gallery-dl receives the same proxy on its command line.
# url = "socks5h://127.0.0.1:1080"
# no_proxy = "localhost,127.0.0.1,.lan"

[bot]
# Telegram command interface (started by `nujijushi run`).
enabled = true
# DM configured admins about empty queues and unconfirmed sends.
queue_alerts = false
guest_reputation = false
# polling = ask Telegram for updates (works anywhere).
# webhook = Telegram POSTs to this server; needs a public HTTPS URL (reverse proxy).
mode = "polling"
poll_timeout_secs = 30
# webhook_url = "https://bot.example.com"
# webhook_secret = "generated-and-stored-on-first-run-if-empty"

[access]
# Telegram user ids allowed to administer the bot. Find yours with /whoami.
{admins}
# Extra users allowed in (they are auto-registered on first contact anyway).
guests = []
# false: only the ids above may use the bot. true: anyone may, as a guest.
public = {public}
allow_import = true
allow_browse = false
allow_queue = false
allow_publish = false
allow_curate = false
allow_nsfw_browse = false
import_quota_per_day = 20
queue_quota_per_day = 20
"#,
            home = self.home.display(),
            bind = self.bind,
            web_base_path = self.web_base_path,
            ui_token = self.ui_token.clone().unwrap_or_else(|| "change-me".into()),
            timeout = self.import_timeout_secs,
            admins = if self.access.admins.is_empty() {
                "admins = []".to_string()
            } else {
                format!(
                    "admins = [{}]",
                    self.access
                        .admins
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
            public = self.access.public,
        );
        std::fs::write(&path, body)
            .map_err(|e| Error::config(format!("cannot write {}: {e}", path.display())))?;
        restrict_permissions(&path)?;
        Ok(true)
    }
}

/// Match the literal Mini App link syntax, not a URL parser's normalized path:
/// credentials, ports, encoded separators and existing launch parameters are invalid.
pub(crate) fn artist_gallery_base(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let base = raw.strip_suffix('/').unwrap_or(raw);
    let mut parts = base.strip_prefix("https://t.me/")?.split('/');
    let bot = parts.next()?;
    let valid_chars = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !(5..=32).contains(&bot.len())
        || !bot.starts_with(|c: char| c.is_ascii_alphabetic())
        || !valid_chars(bot)
    {
        return None;
    }
    if let Some(app) = parts.next()
        && (!(3..=30).contains(&app.len())
            || !valid_chars(app)
            || app.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    parts.next().is_none().then_some(base)
}

/// Stands in for the bot's username in a configured gallery link. The real
/// username comes from getMe at runtime, because a bot token does not contain
/// it and must not be sent to a public web page.
pub(crate) const BOT_USERNAME_PLACEHOLDER: &str = "{bot_username}";

/// Fill the username placeholder using a bot identity returned by getMe, or
/// return a concrete configured link unchanged. Anything that is not a valid
/// `https://t.me/<bot>[/<shortname>]` afterwards is unusable.
pub(crate) fn artist_gallery_for_bot(raw: &str, me: &str) -> Option<String> {
    if let Some(base) = artist_gallery_base(raw) {
        return Some(base.to_owned());
    }
    let username = me.trim().trim_start_matches('@');
    let filled = raw
        .trim()
        .trim_end_matches('/')
        .replace(BOT_USERNAME_PLACEHOLDER, username);
    artist_gallery_base(&filled).map(str::to_owned)
}

fn parse_artist_gallery_url(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Ok(None);
    };
    let raw = raw.trim();
    let base = raw.strip_suffix('/').unwrap_or(raw);
    // The placeholder is only accepted in the bot username position. Substitute
    // a valid sample name to check the rest of the syntax with the same rules.
    let syntax = base.strip_prefix("https://t.me/").is_some_and(|rest| {
        let (bot, app) = rest
            .split_once('/')
            .map_or((rest, None), |(bot, app)| (bot, Some(app)));
        if bot == BOT_USERNAME_PLACEHOLDER {
            let sample = format!(
                "https://t.me/sample_bot{}",
                app.map(|app| format!("/{app}")).unwrap_or_default()
            );
            artist_gallery_base(&sample).is_some()
        } else {
            artist_gallery_base(raw).is_some()
        }
    });
    if !syntax {
        return Err(Error::config(
            "invalid [telegram] artist_gallery_url: expected https://t.me/{bot_username} or https://t.me/{bot_username}/{shortname} without a query string or fragment",
        ));
    }
    Ok(Some(base.to_owned()))
}

/// Validate and normalize `[telegram] api_url`.
///
/// Accepts an absolute `http://` or `https://` URL with an optional base path
/// (a self-hosted Bot API server, or a reverse proxy in front of one). The
/// official cloud origin normalizes to `None`, so configuring
/// `https://api.telegram.org` explicitly does not opt into local-server limits.
fn parse_telegram_api_url(raw: Option<&str>) -> Result<Option<url::Url>> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    // Do not echo the value: a pasted URL can contain the bot token or a
    // password, and this error reaches stderr and `doctor`.
    let mut url = url::Url::parse(raw).map_err(|_| {
        Error::config(
            "invalid [telegram] api_url: expected an absolute http:// or https:// URL such as http://127.0.0.1:8081",
        )
    })?;
    match url.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(Error::config(format!(
                "invalid [telegram] api_url: expected http:// or https://, got {scheme}://"
            )));
        }
    }
    if url.host_str().is_none() {
        return Err(Error::config(
            "invalid [telegram] api_url: expected an absolute http:// or https:// URL with a host",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(Error::config(
            "invalid [telegram] api_url: use only scheme://host[:port][/base-path] without a query string or fragment",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::config(
            "invalid [telegram] api_url: credentials belong in the reverse proxy, not in the URL",
        ));
    }
    // teloxide appends `/bot<token>/<method>` and `/file/bot<token>/<path>` to
    // this base, so a trailing slash on a non-root path would double it.
    let path = url.path().trim_end_matches('/').to_string();
    url.set_path(if path.is_empty() { "/" } else { &path });
    if path_has_bot_token(&path) {
        return Err(Error::config(
            "invalid [telegram] api_url: use the Bot API server's base URL, not a /bot<token> or /file/bot<token> request URL",
        ));
    }
    if is_official_telegram_origin(&url) {
        return Ok(None);
    }
    Ok(Some(url))
}

/// True when a path component looks like a Bot API request path carrying a
/// token (`bot<digits>:<secret>`, including a percent-encoded colon).
fn path_has_bot_token(path: &str) -> bool {
    path.split('/').any(|segment| {
        let Some(prefix) = segment.get(..3) else {
            return false;
        };
        if !prefix.eq_ignore_ascii_case("bot") {
            return false;
        }
        let rest = &segment[3..];
        let lowered = rest.to_ascii_lowercase();
        let Some((id, secret)) = lowered
            .split_once(':')
            .or_else(|| lowered.split_once("%3a"))
        else {
            return false;
        };
        !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !secret.is_empty()
    })
}

/// The official cloud endpoint, including an explicit default port.
fn is_official_telegram_origin(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("api.telegram.org"))
        && matches!(url.port(), None | Some(443))
        && url.path() == "/"
}

fn parse_web_base_path(raw: &str) -> Result<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "/" {
        return Ok(String::new());
    }
    let path = raw.strip_suffix('/').unwrap_or(raw);
    if path.strip_prefix('/').is_some_and(|segments| {
        segments.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        })
    }) {
        return Ok(path.to_owned());
    }
    Err(Error::config(
        "[web] base_path must be an absolute path like /archive, using letters, digits, -, ., _ or ~ in each segment",
    ))
}

fn parse_storage(section: &StorageSection) -> Result<StorageConfig> {
    let enabled = |flag: Option<bool>| flag.unwrap_or(false);

    let local = section
        .local
        .as_ref()
        .filter(|local| enabled(local.enabled))
        .and_then(|local| {
            local
                .path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
                .map(|path| LocalSinkConfig {
                    path: absolutize(Path::new(path.trim())),
                })
        });

    let webdav = section
        .webdav
        .as_ref()
        .filter(|webdav| enabled(webdav.enabled))
        .map(|webdav| {
            let url = webdav.url.as_deref().unwrap_or_default().trim().to_string();
            if url.is_empty() {
                return Err(Error::config(
                    "[storage.webdav] needs a url (e.g. https://cloud.example.com/remote.php/dav/files/me/art)",
                ));
            }
            Ok(WebdavSinkConfig {
                url,
                username: webdav.username.clone().unwrap_or_default(),
                password: webdav.password.clone().unwrap_or_default(),
            })
        })
        .transpose()?;

    let s3 = section
        .s3
        .as_ref()
        .filter(|s3| enabled(s3.enabled))
        .map(|s3| {
            let bucket = s3.bucket.as_deref().unwrap_or_default().trim().to_string();
            if bucket.is_empty() {
                return Err(Error::config("[storage.s3] needs a bucket name"));
            }
            if bucket.contains('/') {
                return Err(Error::config(
                    "[storage.s3] bucket is a name, not a path (no '/')",
                ));
            }
            let access_key = s3
                .access_key
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            let secret_key = s3
                .secret_key
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            if access_key.is_empty() || secret_key.is_empty() {
                return Err(Error::config(
                    "[storage.s3] needs an access_key and a secret_key",
                ));
            }
            let endpoint = s3
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty());
            if let Some(url) = endpoint {
                let parsed = url::Url::parse(url).map_err(|err| {
                    Error::config(format!("[storage.s3] endpoint {url:?}: {err}"))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::config(
                        "[storage.s3] endpoint must be an http(s):// url",
                    ));
                }
                if !parsed.username().is_empty() || parsed.query().is_some() {
                    return Err(Error::config(
                        "[storage.s3] endpoint must be a plain http(s)://host[:port] url",
                    ));
                }
            }
            // Custom endpoints default to path-style addressing: most
            // S3-compatible gateways do not serve virtual-hosted buckets.
            let path_style = s3.path_style.unwrap_or(endpoint.is_some());
            Ok(S3SinkConfig {
                endpoint: endpoint.map(str::to_string),
                region: s3
                    .region
                    .as_deref()
                    .map(str::trim)
                    .filter(|region| !region.is_empty())
                    .unwrap_or("us-east-1")
                    .to_string(),
                bucket,
                access_key,
                secret_key,
                path_style,
            })
        })
        .transpose()?;

    let telegram = section
        .telegram
        .as_ref()
        .filter(|telegram| enabled(telegram.enabled))
        .map(|telegram| {
            let chat_id = telegram
                .chat_id
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            if chat_id.is_empty() {
                return Err(Error::config(
                    "[storage.telegram] needs a chat_id (a private backup channel)",
                ));
            }
            Ok(TelegramSinkConfig { chat_id })
        })
        .transpose()?;

    Ok(StorageConfig {
        on_import: section.on_import.unwrap_or(true),
        prune_sent_after_days: section.prune_sent_after_days.unwrap_or(0).min(3650),
        root: section
            .root
            .as_deref()
            .map(|root| root.trim().trim_matches('/').to_string())
            .unwrap_or_default(),
        local,
        webdav,
        s3,
        telegram,
    })
}

/// `123, 456` -> [123, 456]
pub fn parse_ids(raw: &str) -> Vec<i64> {
    raw.split([',', ' ', ';'])
        .filter_map(|part| part.trim().parse::<i64>().ok())
        .collect()
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

#[cfg(unix)]
pub fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(path, perms)
        .map_err(|e| Error::config(format!("cannot chmod {}: {e}", path.display())))
}

#[cfg(not(unix))]
pub fn restrict_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

/// A warning when a secret file is readable by group or others (Unix only).
#[cfg(unix)]
pub fn loose_permissions(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then(|| format!("mode {mode:03o}, should be 600"))
}

#[cfg(not(unix))]
pub fn loose_permissions(_path: &Path) -> Option<String> {
    None
}

pub fn random_token() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..32)
        .map(|_| {
            const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
            ALPHABET[rng.random_range(0..ALPHABET.len())] as char
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_suggestions_and_online_fallback_are_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(!defaults.tag_suggestions.enabled);
        assert!(!defaults.tag_suggestions.online_fallback);
        assert_eq!(defaults.tag_suggestions.tagger_port.get(), 8790);
        std::fs::write(
            dir.path().join("config.toml"),
            "[tag_suggestions]\nenabled = true\ntagger_port = 12345\nonline_fallback = true\n",
        )
        .unwrap();
        let configured = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(configured.tag_suggestions.enabled);
        assert!(configured.tag_suggestions.online_fallback);
        assert_eq!(configured.tag_suggestions.tagger_port.get(), 12345);
    }

    #[test]
    fn rating_suggestions_are_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(!defaults.rating_suggestions.enabled);
        assert_eq!(defaults.rating_suggestions.port.get(), 8791);
        std::fs::write(
            &path,
            "[rating_suggestions]\nenabled = true\nport = 12346\n",
        )
        .unwrap();
        let configured = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(configured.rating_suggestions.enabled);
        assert_eq!(configured.rating_suggestions.port.get(), 12346);
        std::fs::write(&path, "[rating_suggestions]\nport = 0\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf()).is_err(),
            "port zero is not a valid sidecar port"
        );
    }

    #[test]
    fn embeddings_are_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(!defaults.embeddings.enabled);
        assert_eq!(defaults.embeddings.port.get(), 8792);
        std::fs::write(&path, "[embeddings]\nenabled = true\nport = 12347\n").unwrap();
        let configured = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(configured.embeddings.enabled);
        assert_eq!(configured.embeddings.port.get(), 12347);
        std::fs::write(&path, "[embeddings]\nport = 0\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf()).is_err(),
            "port zero is not a valid sidecar port"
        );
    }

    #[test]
    fn example_config_keeps_optional_sidecars_disabled() {
        let file: FileConfig = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert!(!file.tag_suggestions.enabled);
        assert_eq!(file.tag_suggestions.tagger_port.get(), 8790);
        assert!(!file.rating_suggestions.enabled);
        assert_eq!(file.rating_suggestions.port.get(), 8791);
        assert!(!file.embeddings.enabled);
        assert_eq!(file.embeddings.port.get(), 8792);
    }

    #[test]
    fn defaults_without_file() {
        let cfg = Config::load_from_home(PathBuf::from("/tmp/nujijushi-test-nonexistent")).unwrap();
        assert_eq!(cfg.bind, "127.0.0.1:8788");
        assert_eq!(cfg.caption_limit, 1024);
        assert_eq!(cfg.gallery_dl, "gallery-dl");
        assert_eq!(cfg.pixiv_backend, PixivBackend::GalleryDl);
        assert_eq!(cfg.twitter_backend, TwitterBackend::GalleryDl);
        assert_eq!(cfg.fanbox_backend, FanboxBackend::GalleryDl);
        assert_eq!(cfg.pawchive_backend, PawchiveBackend::Native);
        assert!(cfg.fanbox_user_agent.is_none());
        assert!(cfg.bot_token.is_none());
        assert!(cfg.telegram_api_url.is_none());
        assert!(cfg.artist_gallery_url.is_none());
        assert!(!cfg.uses_custom_telegram_api());
        assert_eq!(cfg.telegram_upload_limit(), 50_000_000);
        assert!(!cfg.proxy_enabled());
        assert!(cfg.bot_enabled);
        assert_eq!(cfg.bot_mode, BotMode::Polling);
        assert!(cfg.webhook_url.is_none());
        assert!(cfg.access.allow_import);
        assert!(!cfg.access.allow_publish);
        assert_eq!(cfg.access.import_quota_per_day, 20);
    }

    #[test]
    fn artist_gallery_url_accepts_main_and_named_mini_apps() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (raw, expected) in [
            ("   ", None),
            ("https://t.me/Test_Bot", Some("https://t.me/Test_Bot")),
            (
                " https://t.me/Test_Bot/art_2/ ",
                Some("https://t.me/Test_Bot/art_2"),
            ),
            (
                "https://t.me/{bot_username}",
                Some("https://t.me/{bot_username}"),
            ),
            (
                "https://t.me/{bot_username}/art_2/",
                Some("https://t.me/{bot_username}/art_2"),
            ),
        ] {
            std::fs::write(&file, format!("[telegram]\nartist_gallery_url = {raw:?}\n")).unwrap();
            let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
            assert_eq!(cfg.artist_gallery_url.as_deref(), expected);
        }
    }

    #[test]
    fn artist_gallery_url_rejects_non_app_links_without_echoing_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for raw in [
            "http://t.me/test_bot",
            "https://t.me.example.com/test_bot",
            "https://user:secret@t.me/test_bot",
            "https://t.me:443/test_bot",
            "https://t.me/",
            "https://t.me/@test_bot",
            "https://t.me/test_bot?startapp=secret",
            "https://t.me/test_bot/app#secret",
            "https://t.me/test_bot/12345",
            "https://t.me/test_bot/app/extra",
            "https://t.me/test_bot//app",
            "https://t.me/test_bot/../other",
            "https://t.me/test_bot/art%2Fapp",
            "https://t.me/{bot_username}x",
            "https://t.me/x{bot_username}",
            "https://t.me/Test_Bot/{bot_username}",
            "https://t.me/{bot_username}/app/extra",
        ] {
            std::fs::write(&file, format!("[telegram]\nartist_gallery_url = {raw:?}\n")).unwrap();
            let err = Config::load_from_home(dir.path().to_path_buf())
                .unwrap_err()
                .to_string();
            assert!(err.contains("[telegram] artist_gallery_url"), "{err}");
            assert!(!err.contains("secret"), "{err}");
        }
    }

    #[test]
    fn artist_gallery_url_fills_the_bot_username_from_get_me() {
        assert_eq!(
            artist_gallery_for_bot("https://t.me/{bot_username}", "@mock_bot").as_deref(),
            Some("https://t.me/mock_bot")
        );
        assert_eq!(
            artist_gallery_for_bot("https://t.me/{bot_username}/gallery", "mock_bot").as_deref(),
            Some("https://t.me/mock_bot/gallery")
        );
        // A concrete URL never depends on the lookup.
        assert_eq!(
            artist_gallery_for_bot("https://t.me/explicit_bot", "@mock_bot").as_deref(),
            Some("https://t.me/explicit_bot")
        );
        // Telegram's username-less fallback is a numeric id, not a link.
        assert_eq!(
            artist_gallery_for_bot("https://t.me/{bot_username}", "@123456"),
            None
        );
        assert_eq!(
            artist_gallery_for_bot("https://t.me/{bot_username}", "@bad-name"),
            None
        );
    }

    #[test]
    fn telegram_api_url_is_normalized_and_selects_local_limits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            "[telegram]\napi_url = \"  http://127.0.0.1:8081/tba/  \"\n[limits]\nmax_upload_bytes = 100000000\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(
            cfg.telegram_api_url.as_ref().map(url::Url::as_str),
            Some("http://127.0.0.1:8081/tba")
        );
        assert!(cfg.uses_custom_telegram_api());
        assert_eq!(
            cfg.custom_telegram_api()
                .map(url::Url::as_str)
                .unwrap_or_default(),
            "http://127.0.0.1:8081/tba"
        );
        assert_eq!(cfg.telegram_upload_limit(), 100_000_000);
        assert_eq!(cfg.telegram_api_url.as_ref().unwrap().path(), "/tba");
    }

    #[test]
    fn telegram_upload_limit_keeps_the_official_cloud_cap() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        // The shipped default is 50 MiB, but the cloud accepts 50,000,000 bytes.
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.telegram_upload_limit(), 50_000_000);

        std::fs::write(&file, "[limits]\nmax_upload_bytes = 20000000\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(
            cfg.telegram_upload_limit(),
            20_000_000,
            "an operator ceiling below the cloud limit wins"
        );
    }

    #[test]
    fn a_custom_endpoint_keeps_the_two_gigabyte_cap() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[telegram]\napi_url = \"https://bot.example.com/tba\"\n[limits]\nmax_upload_bytes = 4000000000\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.telegram_upload_limit(), 2_000_000_000);
    }

    #[test]
    fn explicit_official_api_url_stays_cloud() {
        for raw in [
            "https://api.telegram.org",
            "https://api.telegram.org/",
            "https://api.telegram.org:443/",
            "  https://api.telegram.org  ",
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("config.toml"),
                format!("[telegram]\napi_url = {raw:?}\n"),
            )
            .unwrap();
            let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
            assert!(
                cfg.telegram_api_url.is_none(),
                "{raw} should normalize to the official cloud endpoint"
            );
            assert_eq!(cfg.telegram_upload_limit(), 50_000_000);
        }
        // A base path or another origin is a real custom endpoint.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[telegram]\napi_url = \"https://api.telegram.org/proxy\"\n",
        )
        .unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .uses_custom_telegram_api()
        );

        // The helpers classify an official URL too, even when a caller sets
        // the public field directly.
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.telegram_api_url = Some("https://api.telegram.org/".parse().unwrap());
        assert!(!cfg.uses_custom_telegram_api());
        assert!(cfg.custom_telegram_api().is_none());
        assert_eq!(cfg.telegram_upload_limit(), 50_000_000);
    }

    #[test]
    fn rejects_invalid_telegram_api_urls() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for raw in [
            "ftp://127.0.0.1:8081",
            "not a url",
            "http://:8081",
            "http://127.0.0.1:8081/api?token=secret",
            "http://127.0.0.1:8081/#fragment",
            "http://user:pass@127.0.0.1:8081",
        ] {
            std::fs::write(&file, format!("[telegram]\napi_url = {raw:?}\n")).unwrap();
            let err = Config::load_from_home(dir.path().to_path_buf()).unwrap_err();
            assert!(
                err.to_string().contains("[telegram] api_url"),
                "{raw} should be rejected, got: {err}"
            );
        }
        std::fs::write(&file, "[telegram]\napi_url = \"   \"\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .telegram_api_url
                .is_none(),
            "a blank value means the default endpoint"
        );
    }

    #[test]
    fn telegram_api_url_errors_do_not_echo_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for raw in [
            "http://user:supersecret@",
            "ftp://user:supersecret@example.com/tba",
            "https://api.telegram.org/bot123456:supersecret",
            "https://example.com/tba/bot123456:supersecret",
            "https://example.com/bot123456%3Asupersecret",
            "https://api.telegram.org/file/bot123456:supersecret",
        ] {
            std::fs::write(&file, format!("[telegram]\napi_url = {raw:?}\n")).unwrap();
            let err = Config::load_from_home(dir.path().to_path_buf())
                .unwrap_err()
                .to_string();
            assert!(err.contains("[telegram] api_url"), "{raw}: {err}");
            assert!(
                !err.contains("supersecret"),
                "{raw} leaked into the error: {err}"
            );
        }

        // A reverse-proxy base path that merely starts with "bot" is fine.
        std::fs::write(
            &file,
            "[telegram]\napi_url = \"https://example.com/bot-api\"\n",
        )
        .unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .uses_custom_telegram_api()
        );
    }

    #[test]
    fn web_base_path_is_normalized_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (raw, expected) in [("", ""), ("/", ""), ("/tools/archive/", "/tools/archive")] {
            std::fs::write(&file, format!("[web]\nbase_path = {raw:?}\n")).unwrap();
            let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
            assert_eq!(cfg.web_base_path, expected);
        }
        for bad in [
            "archive",
            "//archive",
            "/a//b",
            "/../archive",
            "/a/%2e",
            "/{id}",
            "/a?b",
        ] {
            assert!(parse_web_base_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn secure_cookies_are_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[web]\nsecure_cookies = true\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .secure_cookies
        );
        std::fs::write(&file, "[web]\n").unwrap();
        assert!(
            !Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .secure_cookies
        );
    }

    #[test]
    fn auto_fit_telegram_is_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[import]\nauto_fit_telegram = true\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .auto_fit_telegram
        );
        std::fs::write(&file, "[import]\n").unwrap();
        assert!(
            !Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .auto_fit_telegram
        );
    }

    #[test]
    fn create_saved_post_defaults_to_on_and_can_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[import]\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .create_saved_post
        );
        std::fs::write(&file, "[import]\ncreate_saved_post = false\n").unwrap();
        assert!(
            !Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .create_saved_post
        );
    }

    #[test]
    fn pixiv_backend_is_opt_in_and_rejects_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[import]\npixiv_backend = \"native\"\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.pixiv_backend, PixivBackend::Native);
        std::fs::write(&path, "[import]\npixiv_backend = \"other\"\n").unwrap();
        assert!(Config::load_from_home(dir.path().to_path_buf()).is_err());
    }

    #[test]
    fn fanbox_backend_is_opt_in_and_rejects_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[import]\nfanbox_backend = \"native\"\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.fanbox_backend, FanboxBackend::Native);
        std::fs::write(&path, "[import]\nfanbox_backend = \"other\"\n").unwrap();
        assert!(Config::load_from_home(dir.path().to_path_buf()).is_err());
    }

    #[test]
    fn pawchive_backend_defaults_to_native_and_accepts_gallery_dl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.pawchive_backend, PawchiveBackend::Native);
        std::fs::write(&path, "[import]\npawchive_backend = \"gallery-dl\"\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.pawchive_backend, PawchiveBackend::GalleryDl);
        std::fs::write(&path, "[import]\npawchive_backend = \"other\"\n").unwrap();
        assert!(Config::load_from_home(dir.path().to_path_buf()).is_err());
    }

    #[test]
    fn fanbox_user_agent_trims_and_ignores_blank_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[import]\nfanbox_user_agent = \"  Mozilla/5.0 Test  \"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.fanbox_user_agent.as_deref(), Some("Mozilla/5.0 Test"));
        std::fs::write(&path, "[import]\nfanbox_user_agent = \"   \"\n").unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .fanbox_user_agent
                .is_none()
        );
    }

    #[test]
    fn twitter_backend_is_opt_in_and_rejects_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[import]\ntwitter_backend = \"native\"\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.twitter_backend, TwitterBackend::Native);
        std::fs::write(&path, "[import]\ntwitter_backend = \"other\"\n").unwrap();
        assert!(Config::load_from_home(dir.path().to_path_buf()).is_err());
    }

    #[test]
    fn writes_default_config_once() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.ensure_layout().unwrap();
        assert!(cfg.write_default_config(Some("1:abc")).unwrap());
        assert!(!cfg.write_default_config(None).unwrap());
        let reloaded = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(reloaded.bot_token.as_deref(), Some("1:abc"));
        assert!(!reloaded.queue_alerts);
        assert!(!reloaded.guest_reputation);
        assert!(!reloaded.rating_suggestions.enabled);
        assert_eq!(reloaded.rating_suggestions.port.get(), 8791);
        assert!(!reloaded.embeddings.enabled);
        assert_eq!(reloaded.embeddings.port.get(), 8792);
        let written = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(written.contains("[rating_suggestions]"));
        assert!(written.contains("port = 8791"));
        assert!(written.contains("[embeddings]"));
        assert!(written.contains("port = 8792"));
        assert!(dir.path().join("config.toml").exists());
        assert!(cfg.db_path().ends_with("nujijushi.sqlite3"));
    }

    #[cfg(unix)]
    #[test]
    fn the_cookie_directory_is_private_and_loose_files_are_reported() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.ensure_layout().unwrap();
        let mode = std::fs::metadata(cfg.cookies_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "session cookies are credentials");

        let cookie = cfg.cookies_dir().join("pixiv.txt");
        std::fs::write(&cookie, "session").unwrap();
        std::fs::set_permissions(&cookie, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(loose_permissions(&cookie), None);
        std::fs::set_permissions(&cookie, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            loose_permissions(&cookie).unwrap().contains("644"),
            "a readable cookie file must be flagged"
        );
    }

    #[test]
    fn access_section_parses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[access]\nadmins = [1, 2]\npublic = true\nallow_publish = true\nimport_quota_per_day = 5\n[bot]\nenabled = false\nqueue_alerts = true\nguest_reputation = true\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.access.admins, vec![1, 2]);
        assert!(cfg.access.public);
        assert!(cfg.access.allow_publish);
        assert_eq!(cfg.access.import_quota_per_day, 5);
        assert!(!cfg.bot_enabled);
        assert!(cfg.queue_alerts);
        assert!(cfg.guest_reputation);
    }

    #[test]
    fn webhook_mode_parses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[bot]\nmode = \"webhook\"\nwebhook_url = \"https://bot.example.com/\"\nwebhook_secret = \"abc123\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.bot_mode, BotMode::Webhook);
        assert_eq!(cfg.webhook_url.as_deref(), Some("https://bot.example.com/"));
        assert_eq!(cfg.webhook_secret.as_deref(), Some("abc123"));

        // a typo must not silently fall back to polling
        std::fs::write(dir.path().join("config.toml"), "[bot]\nmode = \"webhok\"\n").unwrap();
        assert!(Config::load_from_home(dir.path().to_path_buf()).is_err());
    }

    #[test]
    fn prune_retention_is_opt_in_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // without the key, local media is kept forever
        let defaults = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(defaults.storage.prune_sent_after_days, 0);
        std::fs::write(&path, "[storage]\nprune_sent_after_days = 1\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.storage.prune_sent_after_days, 1);
        // an absurd age is clamped rather than trusted
        std::fs::write(&path, "[storage]\nprune_sent_after_days = 99999\n").unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.storage.prune_sent_after_days, 3650);
    }

    #[test]
    fn s3_section_parses_with_provider_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // AWS: no endpoint, virtual-hosted by default
        std::fs::write(
            &path,
            "[storage.s3]\nenabled = true\nbucket = \"nujijushi\"\naccess_key = \"AKIA\"\nsecret_key = \"sk\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let s3 = cfg.storage.s3.clone().expect("s3 sink enabled");
        assert_eq!(s3.bucket, "nujijushi");
        assert_eq!(s3.region, "us-east-1");
        assert_eq!(s3.endpoint, None);
        assert!(!s3.path_style);
        assert!(cfg.storage.any_enabled());

        // a custom endpoint implies path-style addressing
        std::fs::write(
            &path,
            "[storage.s3]\nenabled = true\nbucket = \"art\"\nregion = \"auto\"\nendpoint = \"https://acct.r2.cloudflarestorage.com\"\naccess_key = \"key\"\nsecret_key = \"sk\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let s3 = cfg.storage.s3.unwrap();
        assert_eq!(s3.region, "auto");
        assert_eq!(
            s3.endpoint.as_deref(),
            Some("https://acct.r2.cloudflarestorage.com")
        );
        assert!(s3.path_style);

        // an explicit path_style is honoured even with an endpoint
        std::fs::write(
            &path,
            "[storage.s3]\nenabled = true\nbucket = \"art\"\nendpoint = \"https://acct.r2.cloudflarestorage.com\"\npath_style = false\naccess_key = \"key\"\nsecret_key = \"sk\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert!(!cfg.storage.s3.unwrap().path_style);

        // disabled or absent sinks stay off
        std::fs::write(
            &path,
            "[storage.s3]\nbucket = \"art\"\naccess_key = \"k\"\nsecret_key = \"s\"\n",
        )
        .unwrap();
        assert!(
            Config::load_from_home(dir.path().to_path_buf())
                .unwrap()
                .storage
                .s3
                .is_none()
        );
    }

    #[test]
    fn s3_section_rejects_incomplete_or_broken_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for (config, note) in [
            (
                "[storage.s3]\nenabled = true\naccess_key = \"k\"\nsecret_key = \"s\"\n",
                "no bucket",
            ),
            (
                "[storage.s3]\nenabled = true\nbucket = \"a/b\"\naccess_key = \"k\"\nsecret_key = \"s\"\n",
                "bucket with a slash",
            ),
            (
                "[storage.s3]\nenabled = true\nbucket = \"art\"\naccess_key = \"\"\nsecret_key = \"s\"\n",
                "missing access key",
            ),
            (
                "[storage.s3]\nenabled = true\nbucket = \"art\"\naccess_key = \"k\"\n",
                "missing secret key",
            ),
            (
                "[storage.s3]\nenabled = true\nbucket = \"art\"\nendpoint = \"ftp://x\"\naccess_key = \"k\"\nsecret_key = \"s\"\n",
                "non-http endpoint",
            ),
            (
                "[storage.s3]\nenabled = true\nbucket = \"art\"\nendpoint = \"not a url\"\naccess_key = \"k\"\nsecret_key = \"s\"\n",
                "garbage endpoint",
            ),
        ] {
            std::fs::write(&path, config).unwrap();
            let error = Config::load_from_home(dir.path().to_path_buf())
                .expect_err(note)
                .to_string();
            assert!(error.contains("[storage.s3]"), "{note}: {error}");
        }
    }

    #[test]
    fn proxy_section_parses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[proxy]\nurl = \"socks5h://127.0.0.1:1080\"\nno_proxy = \"localhost,127.0.0.1\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(cfg.proxy_url.as_deref(), Some("socks5h://127.0.0.1:1080"));
        assert_eq!(cfg.proxy_no_proxy.as_deref(), Some("localhost,127.0.0.1"));
        assert!(cfg.proxy_enabled());
    }

    #[test]
    fn parses_id_lists() {
        assert_eq!(parse_ids("1, 2;3 x 4"), vec![1, 2, 3, 4]);
        assert!(parse_ids("").is_empty());
    }

    #[test]
    fn database_url_defaults_to_the_home_sqlite_file() {
        let home = Path::new("/srv/nujijushi");
        let url = DatabaseUrl::parse("", home).unwrap();
        assert_eq!(url, DatabaseUrl::Sqlite(home.join("nujijushi.sqlite3")));
        assert!(url.is_sqlite());
        assert_eq!(url.label(), "/srv/nujijushi/nujijushi.sqlite3");
    }

    #[test]
    fn database_url_accepts_sqlite_paths() {
        let home = Path::new("/srv/nujijushi");
        assert_eq!(
            DatabaseUrl::parse("sqlite:archive.db", home).unwrap(),
            DatabaseUrl::Sqlite(home.join("archive.db"))
        );
        assert_eq!(
            DatabaseUrl::parse("sqlite:/var/lib/nujijushi/archive.db", home).unwrap(),
            DatabaseUrl::Sqlite(PathBuf::from("/var/lib/nujijushi/archive.db"))
        );
        assert_eq!(
            DatabaseUrl::parse("sqlite:///var/lib/archive.db", home).unwrap(),
            DatabaseUrl::Sqlite(PathBuf::from("/var/lib/archive.db"))
        );
        // A bare path is a SQLite file, not a scheme error.
        assert_eq!(
            DatabaseUrl::parse("bak/archive.db", home).unwrap(),
            DatabaseUrl::Sqlite(home.join("bak/archive.db"))
        );
    }

    #[test]
    fn database_url_accepts_server_backends() {
        let home = Path::new("/srv/nujijushi");
        let pg =
            DatabaseUrl::parse("postgres://user:secret@db.example.com/nujijushi", home).unwrap();
        assert_eq!(pg.scheme(), "postgres");
        assert!(!pg.is_sqlite());
        let mysql =
            DatabaseUrl::parse("mysql://user:secret@db.example.com/nujijushi", home).unwrap();
        assert_eq!(mysql.scheme(), "mysql");
        assert_eq!(
            DatabaseUrl::parse("postgresql://db/nujijushi", home)
                .unwrap()
                .scheme(),
            "postgres"
        );
        // Credentials never reach status output.
        let label = pg.label();
        assert!(label.contains("db.example.com"));
        assert!(!label.contains("secret"), "{label}");
        assert!(label.contains("***"));
    }

    #[test]
    fn database_url_rejects_unknown_schemes_and_empty_hosts() {
        let home = Path::new("/srv/nujijushi");
        assert!(DatabaseUrl::parse("mongodb://db/nujijushi", home).is_err());
        assert!(DatabaseUrl::parse("postgres://", home).is_err());
        assert!(DatabaseUrl::parse("sqlite:", home).is_err());
    }

    #[test]
    fn database_section_parses_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[database]\nurl = \"sqlite:archive.db\"\n",
        )
        .unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        assert_eq!(
            cfg.database,
            DatabaseUrl::Sqlite(dir.path().join("archive.db"))
        );
        assert_eq!(cfg.db_path(), dir.path().join("archive.db"));
        assert_eq!(
            cfg.sqlite_path(),
            Some(dir.path().join("archive.db").as_path())
        );
    }

    #[test]
    fn home_override_wins() {
        let dir = tempfile::tempdir().unwrap();
        let resolved = Config::resolve_home(Some(dir.path())).unwrap();
        assert_eq!(resolved, dir.path().to_path_buf());
    }
}
