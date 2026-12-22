//! Structured, validating editor for `config.toml`.
//!
//! The running process reads configuration once at startup. This module edits
//! the file itself, so callers must tell the operator that a restart applies a
//! saved change. Values are read from the file (not from environment
//! overrides), comments and unknown keys are preserved, and secret values are
//! write-only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use serde::Serialize;
use toml_edit::{DocumentMut, Item, Table, Value};

use super::{
    BotMode, DatabaseUrl, FileConfig, parse_artist_gallery_url, parse_storage,
    parse_telegram_api_url, parse_web_base_path,
};
use crate::error::{Error, Result};

const RESTART_NOTE: &str = "Saved to config.toml. Restart nujijushi to apply.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    Integer,
    Text,
    Secret,
    Select,
    List,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Integer => "integer",
            Self::Text => "text",
            Self::Secret => "secret",
            Self::Select => "select",
            Self::List => "list",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum DefaultValue {
    Bool(bool),
    Int(i64),
    Text(&'static str),
}

#[derive(Debug, Clone, Copy)]
struct FieldSpec {
    key: &'static str,
    label: &'static str,
    help: &'static str,
    kind: Kind,
    options: &'static [(&'static str, &'static str)],
    default: Option<DefaultValue>,
    env: Option<&'static str>,
    min: Option<i64>,
    max: Option<i64>,
    placeholder: Option<&'static str>,
    clearable: bool,
}

impl FieldSpec {
    const fn env(mut self, name: &'static str) -> Self {
        self.env = Some(name);
        self
    }

    const fn placeholder(mut self, text: &'static str) -> Self {
        self.placeholder = Some(text);
        self
    }

    const fn default_text(mut self, text: &'static str) -> Self {
        self.default = Some(DefaultValue::Text(text));
        self
    }

    const fn no_clear(mut self) -> Self {
        self.clearable = false;
        self
    }
}

const fn bool_field(
    key: &'static str,
    label: &'static str,
    help: &'static str,
    default: bool,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::Bool,
        options: &[],
        default: Some(DefaultValue::Bool(default)),
        env: None,
        min: None,
        max: None,
        placeholder: None,
        clearable: false,
    }
}

const fn int_field(
    key: &'static str,
    label: &'static str,
    help: &'static str,
    default: i64,
    min: i64,
    max: i64,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::Integer,
        options: &[],
        default: Some(DefaultValue::Int(default)),
        env: None,
        min: Some(min),
        max: Some(max),
        placeholder: None,
        clearable: false,
    }
}

const fn text_field(key: &'static str, label: &'static str, help: &'static str) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::Text,
        options: &[],
        default: None,
        env: None,
        min: None,
        max: None,
        placeholder: None,
        clearable: true,
    }
}

const fn secret_field(key: &'static str, label: &'static str, help: &'static str) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::Secret,
        options: &[],
        default: None,
        env: None,
        min: None,
        max: None,
        placeholder: None,
        clearable: true,
    }
}

const fn select_field(
    key: &'static str,
    label: &'static str,
    help: &'static str,
    options: &'static [(&'static str, &'static str)],
    default: &'static str,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::Select,
        options,
        default: Some(DefaultValue::Text(default)),
        env: None,
        min: None,
        max: None,
        placeholder: None,
        clearable: false,
    }
}

const fn list_field(key: &'static str, label: &'static str, help: &'static str) -> FieldSpec {
    FieldSpec {
        key,
        label,
        help,
        kind: Kind::List,
        options: &[],
        default: None,
        env: None,
        min: None,
        max: None,
        placeholder: None,
        clearable: true,
    }
}

struct SectionSpec {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    fields: &'static [FieldSpec],
}

const BACKEND_GALLERYDL: &[(&str, &str)] = &[("gallery-dl", "gallery-dl"), ("native", "Native")];
const BACKEND_PAWCHIVE: &[(&str, &str)] = &[("native", "Native"), ("gallery-dl", "gallery-dl")];
const BOT_MODES: &[(&str, &str)] = &[("polling", "Polling"), ("webhook", "Webhook")];

const SECTIONS: &[SectionSpec] = &[
    SectionSpec {
        id: "telegram",
        title: "Telegram",
        description: "Bot credentials and Telegram links used in captions.",
        fields: &[
            secret_field(
                "telegram.bot_token",
                "Bot token",
                "From @BotFather. Leave blank to keep the current token. The bot must be an administrator of every channel it posts to.",
            )
            .env("TG_BOT_TOKEN")
            .placeholder("123456789:ABC…"),
            text_field(
                "telegram.api_url",
                "Bot API endpoint",
                "Optional self-hosted telegram-bot-api base URL. Leave empty for the official cloud API.",
            )
            .env("NUJIJUSHI_TG_API_URL")
            .placeholder("http://127.0.0.1:8081"),
            text_field(
                "telegram.artist_gallery_url",
                "Artist gallery link",
                "Optional Telegram Mini App link for artists without a selected main source. {bot_username} is filled from the token; append a named Mini App's short name when needed.",
            )
            .placeholder("https://t.me/{bot_username}"),
        ],
    },
    SectionSpec {
        id: "web",
        title: "Web interface",
        description: "Where the admin UI listens and how its owner session is protected.",
        fields: &[
            text_field(
                "web.bind",
                "Bind address",
                "Address the admin UI and webhook endpoint listen on. Keep it on loopback unless a proxy sits in front.",
            )
            .default_text("127.0.0.1:8788")
            .env("NUJIJUSHI_BIND"),
            text_field(
                "web.base_path",
                "URL base path",
                "Mount all web routes under this path, for example /archive. Leave empty to serve at the root.",
            )
            .default_text("")
            .env("NUJIJUSHI_WEB_BASE_PATH")
            .placeholder("/archive"),
            secret_field(
                "web.token",
                "Owner UI token",
                "Password for the owner admin session. Leave blank to keep the current token. Changing it signs out existing sessions after restart.",
            )
            .env("NUJIJUSHI_UI_TOKEN")
            .no_clear(),
            bool_field(
                "web.secure_cookies",
                "Secure cookies",
                "Mark session cookies Secure when a TLS-terminating proxy serves this UI.",
                false,
            )
            .env("NUJIJUSHI_SECURE_COOKIES"),
        ],
    },
    SectionSpec {
        id: "import",
        title: "Import",
        description: "External helpers, source backends and what an import creates.",
        fields: &[
            text_field(
                "import.gallery_dl",
                "gallery-dl binary",
                "Executable used for sources without a native client.",
            )
            .default_text("gallery-dl")
            .env("NUJIJUSHI_GALLERY_DL"),
            text_field(
                "import.ffmpeg",
                "FFmpeg binary",
                "Executable used for video posters, Ugoira and video compression.",
            )
            .default_text("ffmpeg"),
            int_field(
                "import.timeout_secs",
                "Import timeout (seconds)",
                "Hard limit for one gallery-dl run, native post import or native Pixiv feed scan.",
                1800,
                1,
                86_400,
            ),
            int_field(
                "import.max_concurrent",
                "Parallel imports",
                "How many import and watch-check jobs can run at once.",
                2,
                1,
                64,
            ),
            bool_field(
                "import.auto_fit_telegram",
                "Fit large photos for Telegram",
                "Create a Telegram-safe JPEG derivative when an imported still exceeds Telegram's photo limits. The archive keeps the original.",
                false,
            ),
            bool_field(
                "import.create_saved_post",
                "Create saved posts",
                "Create or update a saved post for each imported source. Turn off to archive only source records and media; import-and-queue is unavailable.",
                true,
            ),
            bool_field(
                "import.public_telegram_fallback",
                "Public Telegram embed fallback",
                "When the bot cannot read a t.me post, scrape its public embed page instead (one reduced-size image).",
                true,
            ),
            select_field(
                "import.pixiv_backend",
                "Pixiv backend",
                "Use native for Pixiv artwork and creator watches; signed-in access needs cookies/pixiv.txt.",
                BACKEND_GALLERYDL,
                "gallery-dl",
            ),
            select_field(
                "import.twitter_backend",
                "X backend",
                "Use native for signed-in individual X posts with cookies/twitter.txt.",
                BACKEND_GALLERYDL,
                "gallery-dl",
            ),
            select_field(
                "import.fanbox_backend",
                "FANBOX backend",
                "Use native for individual FANBOX posts (needs curl); watches stay on gallery-dl. Cookies go in cookies/fanbox.txt.",
                BACKEND_GALLERYDL,
                "gallery-dl",
            ),
            select_field(
                "import.pawchive_backend",
                "Pawchive backend",
                "Native uses the public API for individual posts and creator watches; gallery-dl is the fallback extractor.",
                BACKEND_PAWCHIVE,
                "native",
            ),
            text_field(
                "import.fanbox_user_agent",
                "FANBOX User-Agent",
                "Optional User-Agent for native FANBOX requests. Leave empty for the default Firefox agent.",
            ),
        ],
    },
    SectionSpec {
        id: "tag_suggestions",
        title: "Tag suggestions",
        description: "Optional local FoidFinder tagger for character and franchise suggestions.",
        fields: &[
            bool_field(
                "tag_suggestions.enabled",
                "Enable tag suggestions",
                "Start a local FoidFinder server before enabling this. Suggestions are reviewed before tags are saved.",
                false,
            ),
            int_field(
                "tag_suggestions.tagger_port",
                "Tagger port",
                "Loopback port of the FoidFinder server.",
                8790,
                1,
                65_535,
            ),
            bool_field(
                "tag_suggestions.online_fallback",
                "Online franchise lookup",
                "Allow catalog-only Danbooru queries for unresolved character-to-franchise matches. Images stay local.",
                false,
            ),
        ],
    },
    SectionSpec {
        id: "rating_suggestions",
        title: "Rating suggestions",
        description: "Optional local detector that suggests sfw, questionable or explicit ratings.",
        fields: &[
            bool_field(
                "rating_suggestions.enabled",
                "Enable rating suggestions",
                "Start the local rating detector sidecar before enabling this. Suggestions are advisory and only apply when you choose Apply as rating.",
                false,
            ),
            int_field(
                "rating_suggestions.port",
                "Detector port",
                "Loopback port of the rating detector sidecar.",
                8791,
                1,
                65_535,
            ),
        ],
    },
    SectionSpec {
        id: "embeddings",
        title: "Embeddings",
        description: "Optional local CLIP/SigLIP embedder for semantic search and similar posts.",
        fields: &[
            bool_field(
                "embeddings.enabled",
                "Enable embeddings",
                "Start the local embedder sidecar before enabling this. Existing still images are indexed in the background.",
                false,
            ),
            int_field(
                "embeddings.port",
                "Embedder port",
                "Loopback port of the embedder sidecar.",
                8792,
                1,
                65_535,
            ),
        ],
    },
    SectionSpec {
        id: "limits",
        title: "Limits",
        description: "Caption length and upload ceiling.",
        fields: &[
            int_field(
                "limits.caption_chars",
                "Caption character limit",
                "Telegram caption limit; nujijushi clips and closes tags to fit.",
                1024,
                1,
                4096,
            ),
            int_field(
                "limits.max_upload_bytes",
                "Maximum upload size (bytes)",
                "General upload limit. The official Bot API caps videos and documents at 50,000,000 bytes; a custom api_url can allow up to 2,000,000,000. Photos always cap at 10,000,000 bytes.",
                52_428_800,
                1,
                2_000_000_000,
            ),
        ],
    },
    SectionSpec {
        id: "bot",
        title: "Bot",
        description: "Telegram command interface and notifications.",
        fields: &[
            bool_field(
                "bot.enabled",
                "Enable Telegram bot",
                "Run the Telegram command interface with nujijushi run. serve never starts the bot.",
                true,
            )
            .env("NUJIJUSHI_BOT"),
            bool_field(
                "bot.queue_alerts",
                "Queue alerts",
                "DM configured admins about empty queues and unconfirmed sends.",
                false,
            ),
            bool_field(
                "bot.guest_reputation",
                "Guest reputation",
                "Score guest submissions and require admin approval before guests queue new posts.",
                false,
            ),
            select_field(
                "bot.mode",
                "Bot mode",
                "polling asks Telegram for updates and needs no inbound address. webhook has Telegram POST updates to the web server; it needs a public HTTPS webhook_url.",
                BOT_MODES,
                "polling",
            )
            .env("NUJIJUSHI_BOT_MODE"),
            int_field(
                "bot.poll_timeout_secs",
                "Poll timeout (seconds)",
                "Long-polling timeout passed to Telegram.",
                30,
                1,
                120,
            ),
            text_field(
                "bot.webhook_url",
                "Webhook URL",
                "Public HTTPS base URL or full webhook URL used in webhook mode, for example https://bot.example.com.",
            )
            .env("NUJIJUSHI_WEBHOOK_URL")
            .placeholder("https://bot.example.com"),
            secret_field(
                "bot.webhook_secret",
                "Webhook secret",
                "Secret header Telegram must send. Leave empty to keep the generated secret stored in the database.",
            )
            .env("NUJIJUSHI_WEBHOOK_SECRET")
            .placeholder("Generated automatically when empty"),
        ],
    },
    SectionSpec {
        id: "access",
        title: "Bot access",
        description: "Who may talk to the Telegram bot and what guests may do.",
        fields: &[
            list_field(
                "access.admins",
                "Config admins",
                "Telegram user IDs that always administer the bot (comma separated). Find yours with /whoami.",
            )
            .env("NUJIJUSHI_ADMINS")
            .placeholder("123456789, 987654321"),
            list_field(
                "access.guests",
                "Listed guests",
                "Extra Telegram user IDs allowed as guests; they are auto-registered on first contact anyway.",
            ),
            bool_field(
                "access.public",
                "Allow public guests",
                "Allow anyone who messages the bot to use it as a limited guest.",
                false,
            ),
            bool_field(
                "access.allow_import",
                "Guests may import",
                "Let guests send links or forward posts.",
                true,
            ),
            bool_field(
                "access.allow_browse",
                "Guests may browse",
                "Allow /ls, /show, /queue and /channels for guests.",
                false,
            ),
            bool_field(
                "access.allow_queue",
                "Guests may queue",
                "Allow /push for guests. It queues only; never publishes.",
                false,
            ),
            bool_field(
                "access.allow_publish",
                "Allow publishing",
                "Second switch for /publish on top of being an admin. Off by default.",
                false,
            ),
            bool_field(
                "access.allow_curate",
                "Guests may curate",
                "Allow /approve, /reject, /nsfw, /rate and /tag for guests.",
                false,
            ),
            bool_field(
                "access.allow_nsfw_browse",
                "Guests may see NSFW posts",
                "Let guests see NSFW posts in /ls.",
                false,
            ),
            int_field(
                "access.import_quota_per_day",
                "Daily guest import quota",
                "Imports a guest may submit per day (UTC). Admins are exempt.",
                20,
                0,
                1_000_000,
            ),
            int_field(
                "access.queue_quota_per_day",
                "Daily guest queue quota",
                "Posts a guest may queue per day (UTC).",
                20,
                0,
                1_000_000,
            ),
        ],
    },
    SectionSpec {
        id: "proxy",
        title: "Proxy",
        description: "Optional outbound proxy for Telegram, storage, previews and lookups.",
        fields: &[
            secret_field(
                "proxy.url",
                "Proxy URL",
                "HTTP(S) or SOCKS5 proxy URL. Leave blank for a direct connection. The URL may contain credentials, so a saved value is never shown.",
            )
            .env("NUJIJUSHI_PROXY")
            .placeholder("socks5h://127.0.0.1:1080"),
            text_field(
                "proxy.no_proxy",
                "No-proxy hosts",
                "Comma-separated hosts that bypass the proxy, for example localhost,127.0.0.1,.lan.",
            )
            .env("NUJIJUSHI_NO_PROXY")
            .placeholder("localhost,127.0.0.1,.lan"),
        ],
    },
    SectionSpec {
        id: "database",
        title: "Database",
        description: "Metadata store backend.",
        fields: &[secret_field(
            "database.url",
            "Database URL",
            "Leave empty for the SQLite archive in the home directory. Supports sqlite:, postgres:// and mysql:// URLs; changing the backend needs a restart and the database must already exist.",
        )
        .env("NUJIJUSHI_DATABASE_URL")
        .placeholder("sqlite:archive.sqlite3")],
    },
    SectionSpec {
        id: "storage",
        title: "Storage mirrors",
        description: "Copy archive files to external storage.",
        fields: &[
            bool_field(
                "storage.on_import",
                "Mirror new imports",
                "Queue new imports for every enabled sink. nujijushi storage sync backfills older posts.",
                true,
            ),
            int_field(
                "storage.prune_sent_after_days",
                "Reclaim local media after (days)",
                "Remove local copies of mirrored media this many days after the latest confirmed send. 0 keeps local media; the worker checks every 6 hours.",
                0,
                0,
                3650,
            ),
            text_field(
                "storage.root",
                "Mirror subfolder",
                "Optional subfolder inside local, WebDAV and S3 sinks, for example nujijushi. Leave empty for the sink root.",
            )
            .default_text("")
            .placeholder("nujijushi"),
        ],
    },
    SectionSpec {
        id: "storage.local",
        title: "Local folder mirror",
        description: "Copy archive files into a mounted or synced folder.",
        fields: &[
            bool_field(
                "storage.local.enabled",
                "Enable local mirror",
                "Enable the local folder sink.",
                false,
            ),
            text_field(
                "storage.local.path",
                "Folder path",
                "Folder that receives <source>/<artist>/<source_id>/NN.ext and post.json. Required when enabled.",
            )
            .placeholder("/path/to/archive"),
        ],
    },
    SectionSpec {
        id: "storage.webdav",
        title: "WebDAV mirror",
        description: "Copy archive files to a WebDAV server.",
        fields: &[
            bool_field(
                "storage.webdav.enabled",
                "Enable WebDAV mirror",
                "Enable the WebDAV sink.",
                false,
            ),
            text_field(
                "storage.webdav.url",
                "WebDAV URL",
                "Full URL of the target collection on the WebDAV server.",
            )
            .placeholder("https://cloud.example.com/remote.php/dav/files/you/art"),
            text_field(
                "storage.webdav.username",
                "WebDAV username",
                "Username for the WebDAV server, if it needs authentication.",
            ),
            secret_field(
                "storage.webdav.password",
                "WebDAV password",
                "Password or app password for the WebDAV server. Leave blank to keep the current value.",
            ),
        ],
    },
    SectionSpec {
        id: "storage.s3",
        title: "S3-compatible mirror",
        description: "Amazon S3, Cloudflare R2, Backblaze B2, MinIO and other S3-compatible buckets.",
        fields: &[
            bool_field(
                "storage.s3.enabled",
                "Enable S3 mirror",
                "Enable the S3-compatible sink.",
                false,
            ),
            text_field(
                "storage.s3.bucket",
                "Bucket",
                "Bucket name (not a path). Required when enabled.",
            )
            .placeholder("nujijushi"),
            text_field(
                "storage.s3.region",
                "Region",
                "Signing region for the bucket.",
            )
            .default_text("us-east-1"),
            text_field(
                "storage.s3.access_key",
                "Access key ID",
                "Access key for the S3-compatible provider. Required when enabled.",
            ),
            secret_field(
                "storage.s3.secret_key",
                "Secret key",
                "Secret key for the S3-compatible provider. Leave blank to keep the current value. Required when enabled.",
            ),
            text_field(
                "storage.s3.endpoint",
                "Custom endpoint",
                "Leave empty for AWS S3. Set it for R2, B2, MinIO and other compatible providers.",
            )
            .placeholder("https://<account-id>.r2.cloudflarestorage.com"),
            bool_field(
                "storage.s3.path_style",
                "Path-style addressing",
                "Use path-style bucket URLs. When unset, defaults to on for a custom endpoint and off for AWS S3.",
                false,
            ),
        ],
    },
    SectionSpec {
        id: "storage.telegram",
        title: "Telegram backup mirror",
        description: "Upload published-gallery files to a private Telegram channel.",
        fields: &[
            bool_field(
                "storage.telegram.enabled",
                "Enable Telegram mirror",
                "Enable the private-channel backup sink.",
                false,
            ),
            text_field(
                "storage.telegram.chat_id",
                "Backup channel ID",
                "Numeric chat ID of the private channel used as a backup drive. Required when enabled.",
            )
            .placeholder("-1001234567890"),
        ],
    },
];

#[derive(Debug, Serialize)]
pub struct Editor {
    pub path: String,
    pub revision: String,
    pub exists: bool,
    pub restart_required: bool,
    pub restart_note: &'static str,
    pub sections: Vec<Section>,
}

#[derive(Debug, Serialize)]
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub fields: Vec<Field>,
}

#[derive(Debug, Serialize)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: &'static str,
    pub value: Option<serde_json::Value>,
    pub configured: bool,
    pub is_set: bool,
    pub env_var: Option<&'static str>,
    pub env_override: bool,
    pub options: Vec<OptionView>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub placeholder: Option<&'static str>,
    pub clearable: bool,
}

#[derive(Debug, Serialize)]
pub struct OptionView {
    pub value: &'static str,
    pub label: &'static str,
}

fn env_present(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.trim().is_empty())
}

fn config_path(home: &Path) -> std::path::PathBuf {
    home.join("config.toml")
}

fn revision(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn field_spec(key: &str) -> Option<&'static FieldSpec> {
    SECTIONS
        .iter()
        .flat_map(|section| section.fields.iter())
        .find(|field| field.key == key)
}

fn item_for<'a>(doc: &'a DocumentMut, dotted: &str) -> Option<&'a Item> {
    let mut parts = dotted.split('.');
    let first = parts.next()?;
    let mut item = doc.as_table().get(first)?;
    for part in parts {
        item = item.as_table()?.get(part)?;
    }
    Some(item)
}

fn read_field(doc: &DocumentMut, spec: &FieldSpec, env: &impl Fn(&str) -> bool) -> Field {
    let item = item_for(doc, spec.key);
    let is_set = item.is_some();
    let (value, configured) = match spec.kind {
        Kind::Secret => {
            let configured = item
                .and_then(|item| item.as_str())
                .is_some_and(|value| !value.trim().is_empty());
            (None, configured)
        }
        Kind::Bool => {
            let value = item.and_then(|item| item.as_bool()).or(match spec.default {
                Some(DefaultValue::Bool(value)) => Some(value),
                _ => None,
            });
            (value.map(serde_json::Value::from), is_set)
        }
        Kind::Integer => {
            let value = item
                .and_then(|item| item.as_integer())
                .or(match spec.default {
                    Some(DefaultValue::Int(value)) => Some(value),
                    _ => None,
                });
            (value.map(serde_json::Value::from), is_set)
        }
        Kind::Text | Kind::Select => {
            let value = item
                .and_then(|item| item.as_str())
                .map(str::to_string)
                .or_else(|| match spec.default {
                    Some(DefaultValue::Text(value)) => Some(value.to_string()),
                    _ => None,
                });
            (value.map(serde_json::Value::from), is_set)
        }
        Kind::List => {
            let values: Vec<i64> = item
                .and_then(|item| item.as_array())
                .map(|array| array.iter().filter_map(Value::as_integer).collect())
                .unwrap_or_default();
            (Some(serde_json::Value::from(values)), is_set)
        }
    };
    // A custom S3 endpoint defaults to path-style addressing. Reflect that
    // default only when the file does not set the key explicitly; untouched
    // fields are never written back, so the runtime rule stays intact.
    let value = if spec.key == "storage.s3.path_style" && !is_set {
        let endpoint = item_for(doc, "storage.s3.endpoint")
            .and_then(|item| item.as_str())
            .is_some_and(|url| !url.trim().is_empty());
        Some(serde_json::Value::from(endpoint))
    } else {
        value
    };
    Field {
        key: spec.key,
        label: spec.label,
        help: spec.help,
        kind: spec.kind.as_str(),
        value,
        configured,
        is_set,
        env_var: spec.env,
        env_override: spec.env.is_some_and(env),
        options: spec
            .options
            .iter()
            .map(|(value, label)| OptionView { value, label })
            .collect(),
        min: spec.min,
        max: spec.max,
        placeholder: spec.placeholder,
        clearable: spec.clearable,
    }
}

/// Load the editor view of `config.toml`. Secret values are never included.
pub fn load(home: &Path) -> Result<Editor> {
    load_with(home, env_present)
}

pub fn load_with<F: Fn(&str) -> bool>(home: &Path, env: F) -> Result<Editor> {
    let path = config_path(home);
    let exists = path.exists();
    let bytes = if exists {
        std::fs::read(&path)
            .map_err(|err| Error::config(format!("cannot read {}: {err}", path.display())))?
    } else {
        Vec::new()
    };
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| Error::config("config.toml is not valid UTF-8"))?;
    let doc = if text.trim().is_empty() {
        DocumentMut::default()
    } else {
        parse_document(&text)?
    };
    let sections = SECTIONS
        .iter()
        .map(|section| Section {
            id: section.id,
            title: section.title,
            description: section.description,
            fields: section
                .fields
                .iter()
                .map(|spec| read_field(&doc, spec, &env))
                .collect(),
        })
        .collect();
    Ok(Editor {
        path: path.display().to_string(),
        revision: revision(&bytes),
        exists,
        restart_required: true,
        restart_note: RESTART_NOTE,
        sections,
    })
}

fn parse_document(text: &str) -> Result<DocumentMut> {
    text.parse::<DocumentMut>().map_err(|err| {
        Error::config(format!(
            "config.toml could not be parsed: {}",
            first_line(&err.to_string())
        ))
    })
}

fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or("invalid TOML")
}

/// Apply form updates to `config.toml` after validating them.
///
/// `values` maps dotted field keys to form strings; `clear` names optional
/// fields whose stored value should be removed. Secret fields with an empty
/// value are left unchanged. Returns the error without writing on any failure.
pub fn save(
    home: &Path,
    expected_revision: &str,
    values: &BTreeMap<String, String>,
    clear: &BTreeSet<String>,
) -> Result<()> {
    for key in values.keys().chain(clear.iter()) {
        if field_spec(key).is_none() {
            return Err(Error::invalid(format!(
                "Unknown configuration field: {key}"
            )));
        }
    }
    let _guard = write_lock().lock().unwrap_or_else(|err| err.into_inner());
    let path = config_path(home);
    let exists = path.exists();
    let bytes = if exists {
        std::fs::read(&path)
            .map_err(|err| Error::config(format!("cannot read {}: {err}", path.display())))?
    } else {
        Vec::new()
    };
    if revision(&bytes) != expected_revision {
        return Err(Error::invalid(
            "config.toml changed on disk. Reload the configuration before saving.",
        ));
    }
    let text =
        String::from_utf8(bytes).map_err(|_| Error::config("config.toml is not valid UTF-8"))?;
    let mut doc = if text.trim().is_empty() {
        DocumentMut::default()
    } else {
        parse_document(&text)?
    };
    for section in SECTIONS {
        for spec in section.fields {
            let clearing = clear.contains(spec.key);
            let raw = values.get(spec.key);
            if clearing {
                if raw.is_some_and(|value| !value.trim().is_empty()) && spec.kind == Kind::Secret {
                    return Err(Error::invalid(format!(
                        "{}: choose either a new value or clear it, not both.",
                        spec.label
                    )));
                }
                if !spec.clearable {
                    return Err(Error::invalid(format!("{} cannot be cleared.", spec.label)));
                }
                remove_key(&mut doc, spec.key);
                continue;
            }
            let Some(raw) = raw else {
                continue;
            };
            match spec.kind {
                Kind::Secret if raw.trim().is_empty() => {
                    // A blank secret input keeps the stored secret.
                }
                Kind::Secret => set_value(&mut doc, spec.key, Value::from(raw.trim().to_string()))?,
                Kind::Bool => {
                    let value = match raw.trim().to_ascii_lowercase().as_str() {
                        "true" | "on" | "1" | "yes" => true,
                        "false" | "off" | "0" | "no" => false,
                        _ => {
                            return Err(Error::invalid(format!(
                                "{} must be true or false.",
                                spec.label
                            )));
                        }
                    };
                    set_value(&mut doc, spec.key, Value::from(value))?;
                }
                Kind::Integer => {
                    let value = raw.trim().parse::<i64>().map_err(|_| {
                        Error::invalid(format!("{} must be a whole number.", spec.label))
                    })?;
                    if spec.min.is_some_and(|min| value < min)
                        || spec.max.is_some_and(|max| value > max)
                    {
                        let range = match (spec.min, spec.max) {
                            (Some(min), Some(max)) => format!("between {min} and {max}"),
                            (Some(min), None) => format!("at least {min}"),
                            (None, Some(max)) => format!("at most {max}"),
                            (None, None) => "in range".to_string(),
                        };
                        return Err(Error::invalid(format!(
                            "{} must be a whole number {range}.",
                            spec.label
                        )));
                    }
                    set_value(&mut doc, spec.key, Value::from(value))?;
                }
                Kind::Text => {
                    let value = raw.trim();
                    if value.is_empty() {
                        if !spec.clearable {
                            return Err(Error::invalid(format!("{} cannot be empty.", spec.label)));
                        }
                        remove_key(&mut doc, spec.key);
                    } else {
                        set_value(&mut doc, spec.key, Value::from(value.to_string()))?;
                    }
                }
                Kind::Select => {
                    let value = raw.trim();
                    if !spec.options.iter().any(|(option, _)| *option == value) {
                        let choices = spec
                            .options
                            .iter()
                            .map(|(option, _)| *option)
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(Error::invalid(format!(
                            "{} must be one of: {choices}.",
                            spec.label
                        )));
                    }
                    set_value(&mut doc, spec.key, Value::from(value.to_string()))?;
                }
                Kind::List => {
                    let ids = parse_ids(raw)?;
                    let mut array = toml_edit::Array::new();
                    for id in ids {
                        array.push(id);
                    }
                    set_value(&mut doc, spec.key, Value::Array(array))?;
                }
            }
        }
    }
    let candidate = doc.to_string();
    let secrets = secret_values(&doc, values);
    if let Err(err) = validate_candidate(home, &candidate) {
        return Err(Error::invalid(redact(&err.to_string(), &secrets)));
    }
    write_atomic(&path, &candidate)?;
    Ok(())
}

fn write_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

fn parse_ids(raw: &str) -> Result<Vec<i64>> {
    raw.split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<i64>().map_err(|_| {
                Error::invalid("Admin and guest lists must contain whole numbers only.")
            })
        })
        .collect()
}

fn set_value(doc: &mut DocumentMut, dotted: &str, value: Value) -> Result<()> {
    let parts: Vec<&str> = dotted.split('.').collect();
    let Some((key, parents)) = parts.split_last() else {
        return Err(Error::other("invalid configuration field"));
    };
    let table = table_mut(doc, parents)?;
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        let decor = existing.decor().clone();
        let mut value = value;
        *value.decor_mut() = decor;
        *existing = value;
    } else {
        table.insert(key, Item::Value(value));
    }
    Ok(())
}

fn table_mut<'a>(doc: &'a mut DocumentMut, parents: &[&str]) -> Result<&'a mut Table> {
    let mut table = doc.as_table_mut();
    for parent in parents {
        let item = table
            .entry(parent)
            .or_insert_with(|| Item::Table(Table::new()));
        if item.is_none() {
            *item = Item::Table(Table::new());
        }
        table = item
            .as_table_mut()
            .ok_or_else(|| Error::invalid("A configuration section has an unexpected type."))?;
    }
    Ok(table)
}

fn remove_key(doc: &mut DocumentMut, dotted: &str) {
    let parts: Vec<&str> = dotted.split('.').collect();
    let Some((key, parents)) = parts.split_last() else {
        return;
    };
    let mut item = doc.as_table_mut().get_mut(parents[0]);
    for parent in &parents[1..] {
        let Some(next) = item.and_then(Item::as_table_mut) else {
            return;
        };
        item = next.get_mut(parent);
    }
    if let Some(table) = item.and_then(Item::as_table_mut) {
        table.remove(key);
    }
}

fn secret_values(doc: &DocumentMut, updates: &BTreeMap<String, String>) -> Vec<String> {
    let mut values = Vec::new();
    for section in SECTIONS {
        for spec in section.fields {
            if spec.kind != Kind::Secret {
                continue;
            }
            if let Some(value) = item_for(doc, spec.key).and_then(|item| item.as_str())
                && !value.is_empty()
            {
                values.push(value.to_string());
            }
            if let Some(value) = updates.get(spec.key) {
                let value = value.trim();
                if !value.is_empty() {
                    values.push(value.to_string());
                }
            }
        }
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    values
}

fn redact(message: &str, secrets: &[String]) -> String {
    let mut out = message.to_string();
    for secret in secrets {
        if secret.len() >= 3 {
            out = out.replace(secret, "***");
        }
    }
    out
}

fn validate_candidate(home: &Path, text: &str) -> Result<()> {
    let file: FileConfig = toml::from_str(text).map_err(|err| {
        Error::config(format!(
            "Configuration is invalid: {}",
            first_line(&err.to_string())
        ))
    })?;
    parse_telegram_api_url(file.telegram.api_url.as_deref())?;
    parse_artist_gallery_url(file.telegram.artist_gallery_url.as_deref())?;
    parse_web_base_path(file.web.base_path.as_deref().unwrap_or_default())?;
    if let Some(mode) = file.bot.mode.as_deref()
        && BotMode::parse(mode).is_none()
    {
        return Err(Error::config("[bot] mode must be polling or webhook"));
    }
    DatabaseUrl::parse(file.database.url.as_deref().unwrap_or_default(), home)?;
    let storage = parse_storage(&file.storage)?;
    if file
        .storage
        .local
        .as_ref()
        .is_some_and(|local| local.enabled.unwrap_or(false))
        && storage.local.is_none()
    {
        return Err(Error::config(
            "[storage.local] needs a path when it is enabled",
        ));
    }
    Ok(())
}

fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::config("config.toml has no parent directory"))?;
    let temp = parent.join(format!(
        ".config.toml.{}.tmp",
        crate::config::random_token()
    ));
    #[cfg(unix)]
    let result = {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut file| {
                file.write_all(contents.as_bytes())?;
                file.sync_all()
            })
    };
    #[cfg(not(unix))]
    let result = std::fs::write(&temp, contents);
    if let Err(err) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(Error::config(format!(
            "cannot write {}: {err}",
            path.display()
        )));
    }
    if let Err(err) = super::restrict_permissions(&temp) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(Error::config(format!(
            "cannot replace {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(contents: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), contents).unwrap();
        dir
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn editor_lists_every_option_with_a_label_and_help() {
        let dir = home_with("");
        let editor = load_with(dir.path(), |_| false).unwrap();
        assert!(editor.sections.len() >= 16);
        let mut keys = BTreeSet::new();
        for section in &editor.sections {
            assert!(!section.title.is_empty());
            assert!(!section.description.is_empty());
            for field in &section.fields {
                assert!(keys.insert(field.key), "duplicate key {}", field.key);
                assert!(!field.label.trim().is_empty(), "{}", field.key);
                assert!(!field.help.trim().is_empty(), "{}", field.key);
                if field.kind == "secret" {
                    assert!(field.value.is_none(), "{} leaked a value", field.key);
                }
                if field.kind == "select" {
                    assert!(!field.options.is_empty(), "{}", field.key);
                }
            }
        }
        assert!(keys.contains("rating_suggestions.enabled"));
        assert!(keys.contains("embeddings.port"));
        assert!(keys.contains("telegram.bot_token"));
    }

    #[test]
    fn save_preserves_comments_and_unknown_keys_and_reports_new_revision() {
        let dir = home_with(
            "# keep this comment\n[telegram]\nbot_token = \"secret-token\"\ncustom_key = \"keep\"\n\n[tag_suggestions]\n# author note\nenabled = false\ntagger_port = 8790\n",
        );
        let before = load_with(dir.path(), |_| false).unwrap();
        assert!(
            before
                .sections
                .iter()
                .flat_map(|s| &s.fields)
                .any(|f| { f.key == "telegram.bot_token" && f.configured && f.value.is_none() })
        );
        assert!(
            !serde_json::to_string(&before)
                .unwrap()
                .contains("secret-token")
        );
        save(
            dir.path(),
            &before.revision,
            &values(&[
                ("tag_suggestions.enabled", "true"),
                ("tag_suggestions.tagger_port", "9000"),
                ("storage.local.enabled", "true"),
                ("storage.local.path", "/mnt/art"),
                ("access.admins", "1, 2"),
            ]),
            &BTreeSet::new(),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("# keep this comment"));
        assert!(text.contains("# author note"));
        assert!(text.contains("custom_key = \"keep\""));
        assert!(text.contains("enabled = true"));
        assert!(text.contains("[storage.local]"));
        assert!(text.contains("path = \"/mnt/art\""));
        let after = load_with(dir.path(), |_| false).unwrap();
        assert_ne!(after.revision, before.revision);
        let value = |key: &str| {
            after
                .sections
                .iter()
                .flat_map(|s| &s.fields)
                .find(|f| f.key == key)
                .unwrap()
                .value
                .clone()
                .unwrap()
        };
        assert_eq!(value("tag_suggestions.enabled"), serde_json::json!(true));
        assert_eq!(
            value("tag_suggestions.tagger_port"),
            serde_json::json!(9000)
        );
        assert_eq!(value("storage.local.enabled"), serde_json::json!(true));
        assert_eq!(value("storage.local.path"), serde_json::json!("/mnt/art"));
        assert_eq!(value("access.admins"), serde_json::json!([1, 2]));
    }

    #[test]
    fn blank_secret_keeps_the_value_and_explicit_clear_removes_it() {
        let dir =
            home_with("[telegram]\nbot_token = \"secret-token\"\n[web]\ntoken = \"owner-token\"\n");
        let before = load_with(dir.path(), |_| false).unwrap();
        save(
            dir.path(),
            &before.revision,
            &values(&[("telegram.bot_token", "")]),
            &BTreeSet::new(),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("bot_token = \"secret-token\""));
        let after = load_with(dir.path(), |_| false).unwrap();
        let mut clear = BTreeSet::new();
        clear.insert("telegram.bot_token".to_string());
        save(dir.path(), &after.revision, &BTreeMap::new(), &clear).unwrap();
        let text = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(!text.contains("bot_token"));
        assert!(text.contains("token = \"owner-token\""));
        let mut clear = BTreeSet::new();
        clear.insert("web.token".to_string());
        let err = save(
            dir.path(),
            &load_with(dir.path(), |_| false).unwrap().revision,
            &BTreeMap::new(),
            &clear,
        )
        .unwrap_err();
        assert!(err.to_string().contains("cannot be cleared"));
    }

    #[test]
    fn invalid_values_are_rejected_without_writing() {
        let dir = home_with("[tag_suggestions]\nenabled = false\ntagger_port = 8790\n");
        let original = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let before = load_with(dir.path(), |_| false).unwrap();
        let bad = [
            values(&[("tag_suggestions.tagger_port", "0")]),
            values(&[("tag_suggestions.tagger_port", "70000")]),
            values(&[("import.pixiv_backend", "other")]),
            values(&[("storage.local.enabled", "true")]),
            values(&[("storage.s3.enabled", "true"), ("storage.s3.bucket", "b")]),
            values(&[("access.admins", "not-a-number")]),
            values(&[("unknown.field", "x")]),
        ];
        for update in bad {
            assert!(
                save(dir.path(), &before.revision, &update, &BTreeSet::new()).is_err(),
                "accepted {update:?}"
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
                original
            );
        }
    }

    #[test]
    fn stale_revision_is_rejected() {
        let dir = home_with("[web]\nbind = \"127.0.0.1:8788\"\n");
        let before = load_with(dir.path(), |_| false).unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[web]\nbind = \"127.0.0.1:9999\"\n",
        )
        .unwrap();
        let err = save(
            dir.path(),
            &before.revision,
            &values(&[("web.bind", "127.0.0.1:1111")]),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("changed on disk"));
        assert!(
            std::fs::read_to_string(dir.path().join("config.toml"))
                .unwrap()
                .contains("9999")
        );
    }

    #[test]
    fn env_overrides_are_flagged_and_values_are_not_echoed() {
        let dir =
            home_with("[telegram]\nbot_token = \"file-token\"\n[web]\nbind = \"127.0.0.1:8788\"\n");
        let editor = load_with(dir.path(), |name| name == "TG_BOT_TOKEN").unwrap();
        let fields = || editor.sections.iter().flat_map(|s| &s.fields);
        let token = fields().find(|f| f.key == "telegram.bot_token").unwrap();
        assert!(token.env_override);
        assert_eq!(token.env_var, Some("TG_BOT_TOKEN"));
        assert!(token.configured);
        assert!(token.value.is_none());
        let bind = fields().find(|f| f.key == "web.bind").unwrap();
        assert!(!bind.env_override);
        assert!(bind.is_set);
    }

    #[test]
    fn missing_file_starts_from_defaults_and_saves_privately() {
        let dir = tempfile::tempdir().unwrap();
        let before = load_with(dir.path(), |_| false).unwrap();
        assert!(!before.exists);
        save(
            dir.path(),
            &before.revision,
            &values(&[
                ("web.bind", "127.0.0.1:9999"),
                ("embeddings.enabled", "true"),
            ]),
            &BTreeSet::new(),
        )
        .unwrap();
        let after = load_with(dir.path(), |_| false).unwrap();
        assert!(after.exists);
        let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(saved.contains("bind = \"127.0.0.1:9999\""));
        assert!(saved.contains("[embeddings]"));
        assert!(saved.contains("enabled = true"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("config.toml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn validation_errors_redact_secret_values() {
        let dir = home_with("[database]\nurl = \"postgres://user:topsecret@example.com/db\"\n");
        let before = load_with(dir.path(), |_| false).unwrap();
        let err = save(
            dir.path(),
            &before.revision,
            &values(&[
                ("database.url", "mysql://user:topsecret@example.com/db"),
                ("telegram.api_url", "not a url"),
            ]),
            &BTreeSet::new(),
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(!message.contains("topsecret"), "secret leaked: {message}");
    }
}
