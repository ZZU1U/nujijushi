//! Source abstraction: turn a URL (or a folder) into normalized posts + staged files.

mod cookies;
mod fanbox;
pub(crate) mod fanbox_native;
pub mod gallerydl;
pub(crate) mod links;
pub mod localdir;
pub mod normalize;
pub mod pair;
pub(crate) mod patreon;
pub(crate) mod pawchive;
pub(crate) mod pixiv;
pub(crate) mod rednote;
mod staging;
pub mod telegram;
pub(crate) mod twitter;
pub mod watch;

use std::path::PathBuf;

use chrono::{DateTime, Utc};

use crate::config::Config;
use crate::error::Result;
use crate::model::Rating;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostAuthor {
    pub source_id: String,
    pub name: Option<String>,
    pub handle: Option<String>,
    pub url: Option<String>,
}

impl PostAuthor {
    /// Same rule as the stored `model::Author::display` (one definition).
    pub fn display(&self) -> String {
        crate::model::display_author(self.name.as_deref(), self.handle.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PostFile {
    /// File staged on local disk (staging dir); consumed by the blob store.
    pub path: PathBuf,
    pub is_video: bool,
    /// The source flagged *this file* as sensitive (twitter does it per image).
    pub sensitive: bool,
    /// This file's own sidecar JSON, so per-item metadata is not lost.
    pub meta: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedPost {
    pub source: String,
    pub source_id: String,
    pub url: Option<String>,
    pub caption_url: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub rating: Rating,
    pub posted_at: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
    pub author: Option<PostAuthor>,
    /// The source artist's public bio, when the importer supplied one.
    pub author_description: Option<String>,
    pub files: Vec<PostFile>,
    pub raw_json: Option<String>,
    /// Human note stored with the post (e.g. "public embed (degraded)").
    pub notes: Option<String>,
}

impl NormalizedPost {
    pub fn new(source: impl Into<String>, source_id: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            source_id: source_id.into(),
            url: None,
            caption_url: None,
            title: None,
            description: None,
            rating: Rating::Sfw,
            posted_at: None,
            tags: Vec::new(),
            author: None,
            author_description: None,
            files: Vec::new(),
            raw_json: None,
            notes: None,
        }
    }

    /// Human label used in captions: "pixiv", "twitter", ...
    pub fn source_label(&self) -> &'static str {
        source_label(&self.source)
    }
}

pub fn source_label(source: &str) -> &'static str {
    match source {
        "twitter" | "x" => "Twitter",
        "pixiv" => "Pixiv",
        "rednote" | "xiaohongshu" => "RedNote",
        "fanbox" | "fanbox.cc" => "Fanbox",
        host if host.ends_with(".fanbox.cc") => "Fanbox",
        "danbooru" => "Danbooru",
        "gelbooru" => "Gelbooru",
        "pawchive" => "Pawchive",
        "patreon" => "Patreon",
        "artstation" => "ArtStation",
        "deviantart" => "DeviantArt",
        "mastodon" => "Mastodon",
        "bluesky" => "Bluesky",
        "tumblr" => "Tumblr",
        "local" => "local file",
        _ => "source",
    }
}

/// A place posts can be imported from.
#[async_trait::async_trait]
pub trait Source: Send + Sync {
    fn kind(&self) -> &'static str;
    fn supports(&self, target: &str) -> bool;
    async fn fetch(&self, target: &str) -> Result<Vec<NormalizedPost>>;
}

/// All sources available for this configuration, in priority order.
pub fn registry(cfg: &Config) -> Vec<Box<dyn Source>> {
    vec![
        Box::new(gallerydl::GalleryDlSource::new(cfg.clone())),
        Box::new(localdir::LocalDirSource),
    ]
}

/// Route a target to the first source that claims it.
pub async fn fetch_with(cfg: &Config, target: &str) -> Result<Vec<NormalizedPost>> {
    let target = target.trim();
    if target.is_empty() {
        return Err(crate::error::Error::invalid("empty import target"));
    }
    if let Some(posts) = pixiv::fetch(cfg, target).await? {
        return Ok(posts);
    }
    if let Some(posts) = twitter::fetch(cfg, target).await? {
        return Ok(posts);
    }
    if let Some(posts) = rednote::fetch(cfg, target).await? {
        return Ok(posts);
    }
    if let Some(posts) = fanbox_native::fetch(cfg, target).await? {
        return Ok(posts);
    }
    if let Some(posts) = pawchive::fetch(cfg, target).await? {
        return Ok(posts);
    }
    if let Some(posts) = patreon::fetch(cfg, target).await? {
        return Ok(posts);
    }
    for source in registry(cfg) {
        if source.supports(target) {
            tracing::debug!(source = source.kind(), target, "dispatching import");
            let posts = source.fetch(target).await?;
            if posts.is_empty() {
                return Err(crate::error::Error::other(format!(
                    "{} returned no posts for {target}",
                    source.kind()
                )));
            }
            return Ok(posts);
        }
    }
    Err(crate::error::Error::invalid(format!(
        "no source can handle {target}"
    )))
}

/// Only expose absolute, credential-free HTTP(S) artist links. Upstream
/// metadata isn't trusted, even if an operator has selected the account.
pub(crate) fn safe_author_url(raw: Option<&str>) -> Option<String> {
    let url = url::Url::parse(raw?.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(display_import_target(url.as_str()).into_owned())
}

/// Render an import target for logs and job views. RedNote links can contain
/// an opaque share code or an access token, so retain only a display URL.
pub fn display_import_target(target: &str) -> std::borrow::Cow<'_, str> {
    url::Url::parse(target.trim())
        .ok()
        .and_then(|url| nujijushi_sources::rednote::display_url(&url))
        .map_or(std::borrow::Cow::Borrowed(target), std::borrow::Cow::Owned)
}

pub(crate) async fn fetch_watched(cfg: &Config, url: &str) -> Result<Vec<NormalizedPost>> {
    if let Some(posts) = pixiv::fetch(cfg, url).await? {
        return Ok(posts);
    }
    if let Some(posts) = fanbox_native::fetch(cfg, url).await? {
        return Ok(posts);
    }
    if let Some(posts) = pawchive::fetch(cfg, url).await? {
        return Ok(posts);
    }
    if let Some(posts) = patreon::fetch(cfg, url).await? {
        return Ok(posts);
    }
    gallerydl::GalleryDlSource::new(cfg.clone())
        .fetch_complete(url)
        .await
}

pub(crate) fn cleanup_staging(cfg: &Config, posts: &[NormalizedPost]) {
    let staging = cfg.staging_dir();
    let roots: std::collections::BTreeSet<_> = posts
        .iter()
        .flat_map(|post| &post.files)
        .filter_map(|file| {
            let relative = file.path.strip_prefix(&staging).ok()?;
            let std::path::Component::Normal(root) = relative.components().next()? else {
                return None;
            };
            let name = root.to_str()?;
            staging_root(name).then_some(())?;
            Some(root)
        })
        .collect();
    for root in roots {
        let _ = std::fs::remove_dir_all(staging.join(root));
    }
}

/// One `<prefix><uuid>` staging directory, whoever created it. Shared by the
/// import cleanup and the startup sweep so a newly added source cannot be
/// forgotten again.
fn staging_root(name: &str) -> bool {
    let id = [
        gallerydl::STAGING_PREFIX,
        pixiv::STAGING_PREFIX,
        twitter::STAGING_PREFIX,
        rednote::STAGING_PREFIX,
        fanbox_native::STAGING_PREFIX,
        pawchive::STAGING_PREFIX,
        patreon::STAGING_PREFIX,
    ]
    .iter()
    .find_map(|prefix| name.strip_prefix(prefix));
    id.is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

/// Remove staging directories a killed process left behind. Orderly failures
/// remove their own files; a day is beyond any import timeout, so nothing a
/// live import created can match. Locks and poster scratch dirs are kept.
pub(crate) fn sweep_stale_staging(cfg: &Config, now: std::time::SystemTime) -> usize {
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(cfg.staging_dir()) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_dir() || !staging_root(&name) {
            continue;
        }
        let stale = now
            .checked_sub(MAX_AGE)
            .and_then(|cutoff| metadata.modified().ok().map(|modified| modified < cutoff))
            .unwrap_or(false);
        if stale && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Fetch a target, routing Telegram links to the bot-API importer.
pub async fn fetch_target(
    state: &crate::state::AppState,
    target: &str,
    copy_chat: Option<&str>,
) -> Result<Vec<NormalizedPost>> {
    if telegram::is_telegram_link(target) {
        let transport = state.require_transport()?;
        let chat = copy_chat.ok_or_else(|| {
            crate::error::Error::config(
                "telegram links need a chat the bot can forward into (a telegram user id)",
            )
        })?;
        return telegram::fetch(state, transport.as_ref(), target, chat).await;
    }
    fetch_with(&state.cfg, target).await
}

/// Is this something the URL-based sources can fetch? Interfaces ask this before
/// treating a message or an argument as an import; `fetch_with` routes with the
/// same vocabulary, so the answer is not re-derived per caller.
pub fn looks_importable(target: &str) -> bool {
    let target = target.trim();
    telegram::is_telegram_link(target) || gallerydl::looks_like_url(target)
}

fn trim_link(target: &str) -> &str {
    target.trim().trim_matches(|c: char| {
        matches!(
            c,
            '<' | '(' | '[' | '"' | '\'' | ',' | ';' | ')' | ']' | '>' | '.'
        )
    })
}

fn strip_encoded_newline(text: &str) -> Option<&str> {
    ["%0d%0a", "%0a"].into_iter().find_map(|separator| {
        let (prefix, rest) = text.split_at_checked(separator.len())?;
        prefix.eq_ignore_ascii_case(separator).then_some(rest)
    })
}

fn starts_with_link(text: &str) -> bool {
    // A link's scheme or bare Telegram prefix occurs before any percent escapes.
    looks_importable(trim_link(text.split('%').next().unwrap_or_default()))
}

/// Recognize encoded breaks in a pasted link list while preserving URL fields
/// such as `?q=first%0Asecond` and literal percent escapes in local paths.
pub fn split_pasted_links(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut search_from = 0;
    for (index, _) in text.match_indices('%') {
        if index < search_from {
            continue;
        }
        let Some(rest) = strip_encoded_newline(&text[index..]) else {
            continue;
        };
        let mut next = rest.trim_start();
        while let Some(rest) = strip_encoded_newline(next) {
            next = rest.trim_start();
        }
        search_from = text.len() - next.len();
        if !next.is_empty() && !starts_with_link(next) {
            continue;
        }
        let previous = text[start..index].trim();
        let previous_link = previous.split_whitespace().next_back();
        if previous_link.is_some_and(|link| !starts_with_link(link)) {
            continue;
        }
        if next.is_empty() && previous_link.is_none_or(|link| link.contains(['?', '#'])) {
            continue;
        }
        if !previous.is_empty() {
            parts.push(previous);
        }
        start = search_from;
    }
    if start < text.len() || start == 0 {
        parts.push(&text[start..]);
    }
    parts
}

/// Give a pasted link the scheme it is missing (`t.me/x/1` -> `https://t.me/x/1`)
/// and drop punctuation a chat client glued to it.
pub fn normalize_target(target: &str) -> String {
    let trimmed = trim_link(target);
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("t.me/") || lowered.starts_with("telegram.me/") {
        format!("https://{trimmed}")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_encoded_newlines_between_links_but_keeps_url_values_and_paths() {
        let urls =
            "%0Ahttps://x.com/a/status/1%0d%0A%0a t.me/art/2%0Ahttps://example.test/search?q=a%0Ab";
        assert_eq!(
            split_pasted_links(urls),
            [
                "https://x.com/a/status/1",
                "t.me/art/2",
                "https://example.test/search?q=a%0Ab",
            ]
        );
        assert_eq!(
            split_pasted_links("https://t.me/art/2%0a"),
            ["https://t.me/art/2"]
        );
        for untouched in [
            "https://example.test/search?q=a%0A",
            "/tmp/art%0A archive",
            "https://example.test/art%20archive",
        ] {
            assert_eq!(split_pasted_links(untouched), [untouched]);
        }
    }

    #[test]
    fn one_vocabulary_for_importable_targets() {
        for target in [
            "https://www.pixiv.net/artworks/1",
            "http://x.com/a/status/1",
            "t.me/night_art/42",
            "telegram.me/night_art/42",
            "https://t.me/s/night_art/42",
            "  https://x.com/a/status/1  ",
        ] {
            assert!(looks_importable(target), "{target} should be importable");
        }
        for target in ["", "hello", "pixiv.net/artworks/1", "ftp://x/1"] {
            assert!(!looks_importable(target), "{target} should not be");
        }
    }

    #[test]
    fn startup_sweep_removes_only_stale_import_roots() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let staging = cfg.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let stale = staging.join(format!("gdl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("partial.png"), b"x").unwrap();
        // Set the directory's own mtime back two days; a read-only file handle
        // is enough for the timestamp syscall on Unix.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 60 * 60);
        std::fs::File::open(&stale)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        let fresh = staging.join(format!("pixiv-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(staging.join("watch-1.lock"), b"").unwrap();
        std::fs::create_dir_all(staging.join("gdl-not-a-uuid")).unwrap();

        assert_eq!(sweep_stale_staging(&cfg, std::time::SystemTime::now()), 1);
        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(staging.join("watch-1.lock").exists());
        assert!(staging.join("gdl-not-a-uuid").exists());
    }

    #[test]
    fn pasted_links_get_a_scheme_and_lose_punctuation() {
        assert_eq!(normalize_target("t.me/x/1"), "https://t.me/x/1");
        assert_eq!(normalize_target("T.ME/x/1"), "https://T.ME/x/1");
        assert_eq!(
            normalize_target("telegram.me/x/1"),
            "https://telegram.me/x/1"
        );
        assert_eq!(
            normalize_target("<https://x.com/a/status/1>,"),
            "https://x.com/a/status/1"
        );
        assert_eq!(normalize_target(" https://x.com/a "), "https://x.com/a");
    }
}
