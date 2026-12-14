//! Supported watched feeds and their stable post identities.

use std::{cmp::Reverse, collections::HashSet};

use chrono::{DateTime, Duration, Utc};
use nujijushi_sources::patreon as patreon_api;
use nujijushi_sources::pawchive as pawchive_api;
use serde_json::Value;
use url::Url;

use super::{fanbox, gallerydl, normalize, patreon, pawchive};
use crate::config::{Config, PawchiveBackend, PixivBackend};
use crate::error::{Error, Result};

#[derive(Debug)]
enum Site {
    Fanbox(String),
    Patreon(patreon_api::CreatorRef),
    Pixiv(u64),
    Pawchive { service: String, creator: String },
    Twitter,
    Bluesky,
    Danbooru,
    Gelbooru,
}

impl Site {
    fn source(&self) -> &'static str {
        match self {
            Self::Fanbox(_) => "fanbox",
            Self::Patreon(_) => "patreon",
            Self::Pixiv(_) => "pixiv",
            Self::Pawchive { .. } => "pawchive",
            Self::Twitter => "twitter",
            Self::Bluesky => "bluesky",
            Self::Danbooru => "danbooru",
            Self::Gelbooru => "gelbooru",
        }
    }

    fn permalink(&self, id: &str, meta: &Value) -> Option<String> {
        if let Self::Patreon(creator) = self {
            return patreon_permalink(creator, id, meta);
        }
        if let Self::Pawchive { service, creator } = self {
            let listed_service = meta.get("service")?.as_str()?;
            let listed_creator = scalar(meta.get("user")?)?;
            let raw_id = scalar(meta.get("id")?)?;
            if !service.eq_ignore_ascii_case(listed_service)
                || creator != &listed_creator
                || id != pawchive_api::post_source_id(service, &raw_id)
            {
                return None;
            }
            return Some(pawchive_api::post_url(service, creator, &raw_id));
        }
        if matches!(self, Self::Bluesky) {
            let did = meta.get("author")?.get("did")?.as_str()?;
            let uri = meta.get("uri")?.as_str()?;
            if did.starts_with("did:")
                && actor(did)
                && token(id)
                && uri == format!("at://{did}/app.bsky.feed.post/{id}")
            {
                return Some(format!("https://bsky.app/profile/{did}/post/{id}"));
            }
            return None;
        }
        if !numeric(id) {
            return None;
        }
        Some(match self {
            Self::Fanbox(creator) => {
                let listed = meta.get("creatorId")?.as_str()?;
                if !creator.eq_ignore_ascii_case(listed) {
                    return None;
                }
                format!("{}/posts/{id}", fanbox::creator_url(creator))
            }
            Self::Pixiv(_) => format!("https://www.pixiv.net/artworks/{id}"),
            Self::Twitter => format!("https://x.com/i/web/status/{id}"),
            Self::Danbooru => format!("https://danbooru.donmai.us/posts/{id}"),
            Self::Gelbooru => format!("https://gelbooru.com/index.php?page=post&s=view&id={id}"),
            Self::Pawchive { .. } => return None,
            Self::Patreon(_) => return None,
            Self::Bluesky => return None,
        })
    }
}

/// A Patreon listing may identify its creator through the user id, the creator
/// URL or the campaign. The watched URL already filters the feed, so only a
/// *positive* mismatch is fatal: a missing id, a legacy URL we cannot parse or
/// a different kind of identity (a `/user?u=` watch showing a vanity URL) is
/// not enough to reject the post.
fn patreon_permalink(creator: &patreon_api::CreatorRef, id: &str, meta: &Value) -> Option<String> {
    let id = patreon_api::numeric_id(id)?;
    if normalize::patreon_restricted(meta) {
        return None;
    }
    let user_id = meta.pointer("/creator/id").and_then(scalar);
    let campaign_id = meta.pointer("/campaign/id").and_then(scalar);
    match creator {
        patreon_api::CreatorRef::User(wanted) => {
            if user_id.as_deref().is_some_and(|got| got != wanted.as_str()) {
                return None;
            }
        }
        patreon_api::CreatorRef::Campaign(wanted) => {
            if campaign_id
                .as_deref()
                .is_some_and(|got| got != wanted.as_str())
            {
                return None;
            }
        }
        patreon_api::CreatorRef::Vanity(_) => {}
    }
    for raw in [
        meta.pointer("/creator/url").and_then(scalar),
        meta.pointer("/campaign/url").and_then(scalar),
    ]
    .into_iter()
    .flatten()
    {
        let Some(listed) = patreon_api::creator_ref(&raw) else {
            continue;
        };
        let mismatched = match (creator, &listed) {
            (patreon_api::CreatorRef::Vanity(wanted), patreon_api::CreatorRef::Vanity(got)) => {
                wanted != got
            }
            (patreon_api::CreatorRef::User(wanted), patreon_api::CreatorRef::User(got)) => {
                wanted != got
            }
            (patreon_api::CreatorRef::Campaign(wanted), patreon_api::CreatorRef::Campaign(got)) => {
                wanted != got
            }
            _ => false,
        };
        if mismatched {
            return None;
        }
    }
    Some(patreon_api::post_url(&id))
}

#[derive(Debug)]
pub struct Feed {
    site: Site,
    pub url: String,
}

fn numeric(value: &str) -> bool {
    value.bytes().all(|ch| ch.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|number| number > 0)
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn playable_media(media: &Value, meta: &Value) -> bool {
    let extension = meta
        .get("extension")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .or_else(|| media.as_str().and_then(extension_from_url));
    extension.is_some_and(|extension| {
        crate::blob::is_image_ext(&extension) || crate::blob::is_video_ext(&extension)
    })
}

fn extension_from_url(value: &str) -> Option<String> {
    let path = value.split(['?', '#']).next()?;
    let (_, extension) = path.rsplit_once('.')?;
    (!extension.is_empty() && extension.len() <= 8).then(|| extension.to_ascii_lowercase())
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn actor(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".:-".contains(&c))
}

fn booru_tags(url: &Url, ordering: &str, prefix: &str) -> Option<String> {
    let mut fields = url.query_pairs().filter(|(key, _)| key == "tags");
    let (_, tags) = fields.next()?;
    if fields.next().is_some() || tags.trim().is_empty() {
        return None;
    }
    // The checkpoint requires the default newest-first order.
    let mut tags: Vec<&str> = tags.split_whitespace().collect();
    if tags.iter().any(|tag| {
        (tag.starts_with(prefix) && *tag != ordering)
            || ["ordfav:", "ordfavgroup:", "ordpool:"]
                .iter()
                .any(|meta| tag.starts_with(meta))
    }) {
        return None;
    }
    tags.retain(|tag| *tag != ordering);
    // Gelbooru and Danbooru free accounts limit the number of search terms.
    // Their default sort is already ID descending, so don't consume a term.
    if tags.is_empty() {
        return None;
    }
    Some(tags.join(" "))
}

/// Some importers only return a native id or handle. Never turn a display
/// name, a numeric X user id or a booru uploader into a guessed feed.
pub(crate) fn inferred_profile(source: &str, id: &str, handle: Option<&str>) -> Option<String> {
    let handle = handle.map(|h| h.trim().trim_start_matches('@'));
    let profile = match source {
        "pixiv" if numeric(id) => format!("https://www.pixiv.net/users/{id}"),
        "patreon" if numeric(id) => format!("https://www.patreon.com/user?u={id}"),
        "fanbox" => fanbox::creator_url(fanbox::creator_id(handle.unwrap_or(id))?),
        "twitter" => format!("https://x.com/{}", handle.filter(|h| token(h))?),
        "bluesky" => {
            let actor_id = if id.starts_with("did:") {
                id
            } else {
                handle.unwrap_or(id)
            };
            if !actor(actor_id) {
                return None;
            }
            format!("https://bsky.app/profile/{actor_id}")
        }
        _ => return None,
    };
    (Feed::parse(&profile).ok()?.source() == source).then_some(profile)
}

impl Feed {
    pub(crate) fn for_author(account: &crate::model::Author) -> Option<Self> {
        let parse = |raw: &str| {
            Self::parse(raw)
                .ok()
                .filter(|feed| feed.source() == account.source)
        };
        account.url.as_deref().and_then(parse).or_else(|| {
            let profile = inferred_profile(
                &account.source,
                &account.source_id,
                account.handle.as_deref(),
            )?;
            parse(&profile)
        })
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let invalid = || {
            Error::invalid(
                "Use a Pixiv, FANBOX or Patreon creator page, a Pawchive creator or post link, an X or Bluesky artist media feed, or a newest-first Danbooru or Gelbooru tag search",
            )
        };
        let url = Url::parse(raw.trim()).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid());
        }
        if let Some(creator) = pawchive_api::creator_ref(url.as_str()) {
            return Ok(Self {
                url: pawchive_api::creator_url(&creator.service, &creator.creator),
                site: Site::Pawchive {
                    service: creator.service,
                    creator: creator.creator,
                },
            });
        }
        if let Some(post) = pawchive_api::post_ref(url.as_str()) {
            return Ok(Self {
                url: pawchive_api::creator_url(&post.service, &post.creator),
                site: Site::Pawchive {
                    service: post.service,
                    creator: post.creator,
                },
            });
        }
        if let Some(creator) = patreon_api::creator_ref(url.as_str()) {
            return Ok(Self {
                url: creator.url(),
                site: Site::Patreon(creator),
            });
        }
        if let Some(creator) = fanbox::creator_from_feed(&url) {
            let creator = creator.to_ascii_lowercase();
            return Ok(Self {
                url: format!("{}/posts", fanbox::creator_url(&creator)),
                site: Site::Fanbox(creator),
            });
        }
        let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
        let (site, canonical) = match (url.host_str(), path.as_slice()) {
            (
                Some("www.pixiv.net" | "pixiv.net"),
                ["users", id]
                | ["en", "users", id]
                | ["users", id, "artworks"]
                | ["en", "users", id, "artworks"],
            ) if numeric(id) => (
                Site::Pixiv(id.parse().map_err(|_| invalid())?),
                format!("https://www.pixiv.net/users/{id}/artworks"),
            ),
            (
                Some("x.com" | "www.x.com" | "twitter.com" | "www.twitter.com"),
                [name] | [name, "media" | "reposts"],
            ) if token(name)
                && ![
                    "i",
                    "home",
                    "search",
                    "explore",
                    "settings",
                    "intent",
                    "notifications",
                    "messages",
                ]
                .contains(&name.to_ascii_lowercase().as_str()) =>
            {
                (
                    Site::Twitter,
                    format!("https://x.com/{}/media", name.to_ascii_lowercase()),
                )
            }
            (Some("bsky.app"), ["profile", id] | ["profile", id, "media"])
                if actor(id) && (id.contains('.') || id.starts_with("did:")) =>
            {
                (
                    Site::Bluesky,
                    format!("https://bsky.app/profile/{id}/media"),
                )
            }
            (Some("danbooru.donmai.us"), ["posts"]) => {
                let tags = booru_tags(&url, "order:id_desc", "order:").ok_or_else(invalid)?;
                let mut canonical =
                    Url::parse("https://danbooru.donmai.us/posts").map_err(|_| invalid())?;
                canonical.query_pairs_mut().append_pair("tags", &tags);
                (Site::Danbooru, canonical.to_string())
            }
            (Some("gelbooru.com" | "www.gelbooru.com"), ["index.php" | ""])
                if url.query_pairs().any(|(k, v)| k == "page" && v == "post")
                    && url.query_pairs().any(|(k, v)| k == "s" && v == "list") =>
            {
                let tags = booru_tags(&url, "sort:id", "sort:").ok_or_else(invalid)?;
                let mut canonical =
                    Url::parse("https://gelbooru.com/index.php").map_err(|_| invalid())?;
                canonical
                    .query_pairs_mut()
                    .append_pair("page", "post")
                    .append_pair("s", "list")
                    .append_pair("tags", &tags);
                (Site::Gelbooru, canonical.to_string())
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            site,
            url: canonical,
        })
    }

    pub fn source(&self) -> &'static str {
        self.site.source()
    }

    fn args(
        &self,
        cfg: &Config,
        initial: usize,
        since: Option<DateTime<Utc>>,
        reposts: bool,
    ) -> Vec<String> {
        let mut args = vec![
            "--dump-json".into(),
            "--no-input".into(),
            "--no-colors".into(),
            "-o".into(),
            "output.jsonl=false".into(),
        ];
        let site_options: &[&str] = match self.site {
            Site::Fanbox(_) => &[fanbox::DISABLE_EMBEDS],
            Site::Twitter if reposts => &[
                "extractor.twitter.pinned=false",
                "extractor.twitter.retweets=true",
                "extractor.twitter.quoted=false",
            ],
            Site::Twitter => &[
                "extractor.twitter.pinned=false",
                "extractor.twitter.retweets=false",
                "extractor.twitter.quoted=false",
            ],
            Site::Bluesky => &[
                "extractor.bluesky.reposts=false",
                "extractor.bluesky.quoted=false",
            ],
            Site::Danbooru => &["extractor.danbooru.external=false"],
            _ => &[],
        };
        for option in site_options {
            args.extend(["-o".into(), (*option).into()]);
        }
        if let Some(since) = since {
            args.extend([
                "--date-after".into(),
                (since - Duration::seconds(1)).timestamp().to_string(),
            ]);
        } else {
            args.extend(["--post-range".into(), format!("1-{initial}")]);
        }
        let tool = gallerydl::GalleryDlSource::new(cfg.clone());
        args.extend(gallerydl::network_args(
            tool.cookie_file(&self.url).as_deref(),
            None,
        ));
        args.extend(crate::http::proxy_args(cfg, "--proxy"));
        if matches!(self.site, Site::Pawchive { .. }) {
            args.extend(pawchive::gallery_dl_args(false));
        }
        args.push(match &self.site {
            Site::Patreon(creator) => creator.gallery_dl_url(),
            Site::Twitter if reposts => {
                format!(
                    "{}/reposts",
                    self.url.strip_suffix("/media").unwrap_or(&self.url)
                )
            }
            _ => self.url.clone(),
        });
        args
    }

    pub(crate) fn native_pixiv_creator(&self, cfg: &Config) -> Option<u64> {
        match self.site {
            Site::Pixiv(creator) if cfg.pixiv_backend == PixivBackend::Native => Some(creator),
            _ => None,
        }
    }

    pub(crate) fn native_pawchive(&self, cfg: &Config) -> Option<(String, String)> {
        match &self.site {
            Site::Pawchive { service, creator }
                if cfg.pawchive_backend == PawchiveBackend::Native =>
            {
                Some((service.clone(), creator.clone()))
            }
            _ => None,
        }
    }

    async fn scan_gallery_dl(
        &self,
        cfg: &Config,
        initial: usize,
        since: Option<DateTime<Utc>>,
        reposts: bool,
    ) -> Result<Vec<Candidate>> {
        let args = self.args(cfg, initial, since, reposts);
        let output =
            gallerydl::run_with_timeout(&cfg.gallery_dl, &args, cfg.import_timeout_secs).await?;
        if !output.status.success() {
            return Err(Error::other(format!(
                "gallery-dl feed scan exited with {}",
                output.status
            )));
        }
        self.parse_listing(&output.stdout)
    }

    /// Preferred discovery for a feed. Patreon answers natively when the client
    /// can serve the creator; `None` sends it to gallery-dl. Every other source
    /// keeps its existing gallery-dl scan.
    pub(crate) async fn discover(
        &self,
        cfg: &Config,
        initial: usize,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<Candidate>> {
        if let Site::Patreon(creator) = &self.site
            && let Some(candidates) = patreon::discover(cfg, creator, initial, since).await?
        {
            return Ok(candidates);
        }
        let mut items = self.scan_gallery_dl(cfg, initial, since, false).await?;
        if matches!(self.site, Site::Twitter) {
            // X's Media timeline does not enumerate native reposts. Scan the
            // separate timeline before advancing the shared checkpoint, so a
            // failed repost scan cannot silently lose activity on the next run.
            let reposts = self
                .scan_gallery_dl(cfg, initial, since, true)
                .await
                .map_err(|error| Error::other(format!("X repost scan: {error}")))?;
            items.extend(reposts);
            items.retain(|item| since.is_none_or(|since| item.published_at >= since));
            items.sort_by_key(|item| Reverse(item.published_at));
            let mut seen = HashSet::new();
            items.retain(|item| seen.insert(item.source_id.clone()));
        }
        if since.is_none() {
            items.truncate(initial);
        }
        Ok(items)
    }

    fn parse_listing(&self, bytes: &[u8]) -> Result<Vec<Candidate>> {
        let records: Vec<Vec<Value>> = serde_json::from_slice(bytes)
            .map_err(|_| Error::other("gallery-dl returned invalid feed metadata"))?;
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        for record in &records {
            match record.as_slice() {
                [kind, error] if kind.as_i64() == Some(-1) => {
                    let category = error
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| token(s))
                        .unwrap_or("extractor error");
                    return Err(Error::other(format!(
                        "gallery-dl feed scan failed ({category})"
                    )));
                }
                [kind, media, meta] if kind.as_i64() == Some(3) => {
                    if matches!(self.site, Site::Pawchive { .. }) && !playable_media(media, meta) {
                        continue;
                    }
                    if matches!(self.site, Site::Patreon(_))
                        && (normalize::patreon_restricted(meta) || !playable_media(media, meta))
                    {
                        continue;
                    }
                    if matches!(self.site, Site::Fanbox(_))
                        && (fanbox::restricted(meta) || !fanbox::supported_media(meta, media))
                    {
                        continue;
                    }
                    let post = normalize::from_gallery_metadata(meta, vec![], self.source(), None)
                        .filter(|post| post.source == self.source())
                        .ok_or_else(|| {
                            Error::other("gallery-dl feed item has no matching source identity")
                        })?;
                    let url = self.site.permalink(&post.source_id, meta).ok_or_else(|| {
                        Error::other("gallery-dl feed item has no valid post link")
                    })?;
                    // Reposting an old artwork is new activity. The archive
                    // stores the original post and author, but the checkpoint
                    // tracks when the watched account reposted it.
                    let activity_at = if matches!(self.site, Site::Twitter)
                        && normalize::twitter_repost_id(meta).is_some()
                    {
                        normalize::first_timestamp(meta, &["date", "created_at"])
                    } else {
                        post.posted_at
                    };
                    let published_at = activity_at
                        .filter(|date| *date <= Utc::now() + Duration::minutes(10))
                        .ok_or_else(|| {
                            Error::other("gallery-dl feed item has no valid publication time")
                        })?;
                    if seen.insert(post.source_id.clone()) {
                        candidates.push(Candidate {
                            source_id: post.source_id,
                            url,
                            published_at,
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(candidates)
    }
}

#[derive(Debug)]
pub struct Candidate {
    pub source_id: String,
    pub url: String,
    pub published_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_stable_ids_and_permalinks_from_gallery_dl_lists() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/watched_gallery_listings.json"
        ))
        .unwrap();
        for (url, source, expected) in [
            (
                "https://www.fanbox.cc/@paper-bird/",
                "fanbox",
                "https://paper-bird.fanbox.cc/posts/501",
            ),
            (
                "https://www.pixiv.net/en/users/12345",
                "pixiv",
                "https://www.pixiv.net/artworks/123",
            ),
            (
                "https://twitter.com/Artist",
                "twitter",
                "https://x.com/i/web/status/1935131998317236224",
            ),
            (
                "https://bsky.app/profile/artist.bsky.social",
                "bluesky",
                "https://bsky.app/profile/did:plc:artwork/post/3lu22ub5jqk2k",
            ),
            (
                "https://danbooru.donmai.us/posts?tags=watercolor",
                "danbooru",
                "https://danbooru.donmai.us/posts/3400",
            ),
            (
                "https://gelbooru.com/index.php?page=post&s=list&tags=watercolor",
                "gelbooru",
                "https://gelbooru.com/index.php?page=post&s=view&id=654",
            ),
            (
                "https://pawchive.pw/patreon/user/2339026",
                "pawchive",
                "https://pawchive.pw/patreon/user/2339026/post/176707628",
            ),
            (
                "https://www.patreon.com/c/someartist/posts",
                "patreon",
                "https://www.patreon.com/posts/987654321",
            ),
        ] {
            let feed = Feed::parse(url).unwrap();
            assert_eq!(feed.source(), source);
            let bytes = serde_json::to_vec(&fixtures[source]).unwrap();
            let candidates = feed.parse_listing(&bytes).unwrap();
            assert_eq!(candidates.len(), 1, "{source}");
            assert_eq!(candidates[0].url, expected);
            if source == "fanbox" {
                assert_eq!(
                    candidates[0].published_at.to_rfc3339(),
                    "2025-09-02T05:11:03+00:00"
                );
            }
        }
    }

    #[test]
    fn x_repost_listing_uses_original_identity_and_repost_activity_time() {
        let feed = Feed::parse("https://x.com/artist/media").unwrap();
        let records = serde_json::json!([[3, "https://example.com/image.jpg", {
            "category": "twitter", "subcategory": "reposts", "tweet_id": 101, "retweet_id": 42,
            "date": "2025-11-18 17:00:00", "date_original": "2022-01-02 03:00:00",
            "author": {"id": 71, "name": "original_artist", "nick": "Original Artist"},
            "user": {"id": 72, "name": "reposting_artist", "nick": "Reposting Artist"},
            "extension": "jpg"
        }]]);
        let items = feed
            .parse_listing(&serde_json::to_vec(&records).unwrap())
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_id, "42");
        assert_eq!(items[0].url, "https://x.com/i/web/status/42");
        assert_eq!(
            items[0].published_at.to_rfc3339(),
            "2025-11-18T17:00:00+00:00"
        );
    }

    #[test]
    fn x_repost_listing_has_its_own_url_but_uses_the_same_checkpoint_and_session() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        cfg.ensure_layout().unwrap();
        let cookie = cfg.cookies_dir().join("twitter.txt");
        std::fs::write(&cookie, "").unwrap();
        let feed = Feed::parse("https://twitter.com/Artist").unwrap();
        assert_eq!(feed.url, "https://x.com/artist/media");
        assert_eq!(
            Feed::parse("https://x.com/artist/reposts").unwrap().url,
            feed.url
        );
        for (reposts, path, retweets) in [(false, "media", "false"), (true, "reposts", "true")] {
            let since = DateTime::from_timestamp(1001, 0).unwrap();
            let args = feed.args(&cfg, 10, Some(since), reposts);
            assert_eq!(
                args.last().unwrap(),
                &format!("https://x.com/artist/{path}")
            );
            assert!(args.contains(&format!("extractor.twitter.retweets={retweets}")));
            assert!(args.contains(&"extractor.twitter.quoted=false".to_owned()));
            assert!(args.windows(2).any(|args| args == ["--date-after", "1000"]));
            assert!(
                args.windows(2)
                    .any(|args| args == ["--cookies", cookie.to_str().unwrap()])
            );
        }
    }

    #[test]
    fn pawchive_creator_and_post_links_watch_the_creator() {
        for raw in [
            "https://pawchive.pw/patreon/user/2339026",
            "https://pawchive.pw/patreon/user/2339026/",
            "https://pawchive.pw/patreon/user/2339026/post/176707628",
            "https://www.pawchive.pw/patreon/user/2339026",
            "https://pawchive.st/PATREON/user/2339026/",
        ] {
            let feed = Feed::parse(raw).unwrap();
            assert_eq!(feed.source(), "pawchive");
            assert_eq!(feed.url, "https://pawchive.pw/patreon/user/2339026");
        }
        for raw in [
            "https://pawchive.pw/artists",
            "https://pawchive.pw/posts",
            "https://pawchive.pw/patreon/post/1",
            "https://pawchive.pw/patreon/user/../post/2",
            "https://pawchive.pw.evil.test/patreon/user/1",
            "https://pawchive.pw:8443/patreon/user/1",
            "https://someone@pawchive.pw/patreon/user/1",
        ] {
            assert!(Feed::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn pawchive_listings_ignore_non_playable_media() {
        let feed = Feed::parse("https://pawchive.pw/patreon/user/2339026").unwrap();
        let meta = |id: &str, extension: &str| {
            serde_json::json!({
                "category": "pawchive",
                "id": id,
                "service": "patreon",
                "user": "2339026",
                "extension": extension,
                "date": "2025-09-02 12:00:00",
            })
        };
        let records = serde_json::json!([
            [3, "https://n1.pawchive.pw/data/a.psd", meta("1", "psd")],
            [3, "https://n1.pawchive.pw/data/b.zip", meta("2", "zip")],
            [3, "https://n1.pawchive.pw/data/c.mp4", meta("3", "mp4")],
            [3, "https://n1.pawchive.pw/data/d.png", meta("4", "png")],
            [3, "https://n1.pawchive.pw/data/d.psd", meta("4", "psd")],
            [3, "https://n1.pawchive.pw/data/e.jpg", {
                "category": "pawchive", "id": "5", "service": "patreon",
                "user": "2339026", "date": "2025-09-02 12:00:00",
            }]
        ]);
        let candidates = feed
            .parse_listing(&serde_json::to_vec(&records).unwrap())
            .unwrap();
        let ids: Vec<_> = candidates
            .iter()
            .map(|candidate| candidate.source_id.as_str())
            .collect();
        assert_eq!(ids, ["patreon_3", "patreon_4", "patreon_5"]);
    }

    #[test]
    fn pawchive_listings_reject_another_creators_post() {
        let feed = Feed::parse("https://pawchive.pw/patreon/user/2339026").unwrap();
        let records = serde_json::json!([[3, "https://n1.pawchive.pw/data/a.png", {
            "category": "pawchive", "id": "1", "service": "patreon",
            "user": "9999", "extension": "png", "date": "2025-09-02 12:00:00"
        }]]);
        let error = feed
            .parse_listing(&serde_json::to_vec(&records).unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("no valid post link"), "{error}");
    }

    #[test]
    fn patreon_creator_pages_are_canonical_and_post_links_are_not_feeds() {
        for (raw, canonical) in [
            (
                "https://www.patreon.com/c/SomeArtist/posts",
                "https://www.patreon.com/c/someartist/posts",
            ),
            (
                "https://patreon.com/SomeArtist",
                "https://www.patreon.com/c/someartist/posts",
            ),
            (
                "https://www.patreon.com/c/SomeArtist/home",
                "https://www.patreon.com/c/someartist/posts",
            ),
            (
                "https://www.patreon.com/user?u=4242",
                "https://www.patreon.com/user?u=4242",
            ),
            (
                "https://www.patreon.com/id:98765",
                "https://www.patreon.com/id:98765",
            ),
        ] {
            let feed = Feed::parse(raw).unwrap();
            assert_eq!(feed.source(), "patreon");
            assert_eq!(feed.url, canonical, "{raw}");
        }
        for raw in [
            "https://www.patreon.com/posts/987654321",
            "https://www.patreon.com/posts/crimson-study-987654321",
            "https://www.patreon.com/home",
            "https://www.patreon.com/posts",
            "https://www.patreon.com/api/posts",
            "https://www.patreon.com.evil.test/c/artist",
            "https://www.patreon.com:8443/c/artist",
            "https://someone@www.patreon.com/c/artist",
        ] {
            assert!(Feed::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn patreon_listings_ignore_restricted_and_unsupported_media() {
        let feed = Feed::parse("https://www.patreon.com/c/someartist/posts").unwrap();
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/watched_gallery_listings.json"
        ))
        .unwrap();
        let candidates = feed
            .parse_listing(&serde_json::to_vec(&fixtures["patreon"]).unwrap())
            .unwrap();
        assert_eq!(candidates.len(), 1, "one post, one candidate");
        assert_eq!(candidates[0].source_id, "987654321");
        assert_eq!(candidates[0].url, "https://www.patreon.com/posts/987654321");
        assert_eq!(
            candidates[0].published_at.to_rfc3339(),
            "2025-09-02T09:11:03+00:00"
        );
    }

    #[test]
    fn patreon_listings_reject_a_positive_creator_mismatch_but_keep_unknown_identities() {
        let feed = Feed::parse("https://www.patreon.com/c/someartist/posts").unwrap();
        let listing = |meta: Value| {
            let records = serde_json::json!([[
                3,
                "https://c10.patreonusercontent.com/4/patreon-media/p/post/a/one.png",
                meta
            ]]);
            feed.parse_listing(&serde_json::to_vec(&records).unwrap())
        };
        let error = listing(serde_json::json!({
            "category": "patreon",
            "id": 1,
            "published_at": "2025-09-02T09:11:03.000+00:00",
            "creator": {"id": "4242", "url": "https://www.patreon.com/other"},
            "campaign": {"is_nsfw": false, "url": "https://www.patreon.com/other"},
            "extension": "png",
        }))
        .unwrap_err();
        assert!(error.to_string().contains("no valid post link"), "{error}");

        for meta in [
            // no creator identity at all: the watched URL already filtered the feed
            serde_json::json!({
                "category": "patreon",
                "id": 2,
                "published_at": "2025-09-02T09:11:03.000+00:00",
                "extension": "png",
            }),
            // a legacy URL we cannot parse is not a mismatch
            serde_json::json!({
                "category": "patreon",
                "id": 3,
                "published_at": "2025-09-02T09:11:03.000+00:00",
                "creator": {"full_name": "Some Artist", "url": "https://www.patreon.com/profile/legacy"},
                "extension": "png",
            }),
        ] {
            let candidates = listing(meta).unwrap();
            assert_eq!(candidates.len(), 1);
        }
    }

    #[test]
    fn patreon_user_watch_reconciles_its_numeric_id() {
        let feed = Feed::parse("https://www.patreon.com/user?u=4242").unwrap();
        let records = serde_json::json!([
            [3, "https://c10.patreonusercontent.com/4/patreon-media/p/post/a/one.png", {
                "category": "patreon",
                "id": 4,
                "published_at": "2025-09-02T09:11:03.000+00:00",
                "creator": {"id": "4242", "url": "https://www.patreon.com/renamed"},
                "extension": "png",
            }]
        ]);
        let candidates = feed
            .parse_listing(&serde_json::to_vec(&records).unwrap())
            .unwrap();
        assert_eq!(candidates[0].url, "https://www.patreon.com/posts/4");
    }

    #[test]
    fn patreon_scan_arguments_use_the_gallery_dl_url_and_cookies() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        config.ensure_layout().unwrap();
        let cookie = config.cookies_dir().join("patreon.txt");
        std::fs::write(&cookie, "").unwrap();
        let feed = Feed::parse("https://www.patreon.com/c/someartist/posts").unwrap();
        let args = feed.args(&config, 10, None, false);
        assert!(args.windows(2).any(|args| args == ["--post-range", "1-10"]));
        assert!(
            args.windows(2)
                .any(|args| args == ["--cookies", cookie.to_str().unwrap()])
        );
        assert_eq!(
            args.last().unwrap(),
            "https://www.patreon.com/c/someartist/posts"
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--user-agent" || arg.starts_with("--sleep"))
        );
    }

    #[test]
    fn rejects_direct_posts_and_out_of_order_searches() {
        for url in [
            "https://www.fanbox.cc/",
            "https://www.fanbox.cc/@www",
            "https://www.fanbox.cc/@paper-bird/posts/501",
            "https://paper-bird.fanbox.cc/posts/501",
            "https://paper-bird.fanbox.cc.example.test/",
            "https://two.labels.fanbox.cc/",
            "https://www.pixiv.net/artworks/3",
            "https://x.com/artist/status/40",
            "https://danbooru.donmai.us/posts?tags=artist+order%3Ascore",
            "https://gelbooru.com/index.php?page=post&s=view&id=5",
            "https://www.pixiv.net@unrelated.test/users/1",
        ] {
            assert!(Feed::parse(url).is_err(), "{url}");
        }
    }

    #[test]
    fn fanbox_normalizes_creator_feeds_and_rejects_mismatched_post_metadata() {
        for url in [
            "https://PAPER-BIRD.fanbox.cc/",
            "https://www.fanbox.cc/@paper-bird/posts/?page=2#old",
            "https://fanbox.cc/@paper-bird",
        ] {
            let feed = Feed::parse(url).unwrap();
            assert_eq!(feed.url, "https://paper-bird.fanbox.cc/posts");
            let mismatched = serde_json::json!([[3, "https://downloads.fanbox.cc/media.jpg", {
                "category": "fanbox", "id": "501", "creatorId": "different-creator", "date": "2025-09-02 05:11:03"
            }]]);
            let err = feed
                .parse_listing(&serde_json::to_vec(&mismatched).unwrap())
                .unwrap_err();
            assert!(err.to_string().contains("no valid post link"));
        }
    }

    #[test]
    fn pawchive_scan_arguments_identify_and_pace_api_requests() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        let feed = Feed::parse("https://pawchive.pw/patreon/user/1").unwrap();
        let args = feed.args(&cfg, 10, None, false);
        let user_agent = nujijushi_sources::pawchive::DOWNLOAD_USER_AGENT;
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--user-agent", user_agent])
        );
        assert!(args.windows(2).any(|pair| pair == ["--sleep-request", "1"]));
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--sleep" || arg == "--sleep-retries")
        );

        let feed = Feed::parse("https://pixiv.net/users/1").unwrap();
        let args = feed.args(&cfg, 10, None, false);
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--user-agent" || arg.starts_with("--sleep"))
        );
    }

    #[test]
    fn scan_arguments_count_posts_and_include_equal_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::load_from_home(dir.path().to_path_buf()).unwrap();
        config.ensure_layout().unwrap();
        config.proxy_url = Some("http://127.0.0.1:8888".into());
        let cookie = config.cookies_dir().join("pixiv.txt");
        std::fs::write(&cookie, "").unwrap();
        let feed = Feed::parse("https://pixiv.net/users/8").unwrap();
        let args = feed.args(&config, 10, None, false);
        assert!(args.windows(2).any(|args| args == ["--post-range", "1-10"]));
        assert!(
            args.windows(2)
                .any(|args| args == ["--proxy", "http://127.0.0.1:8888"])
        );
        assert!(
            args.windows(2)
                .any(|args| args == ["--cookies", cookie.to_str().unwrap()])
        );
        let since = DateTime::from_timestamp(1001, 0).unwrap();
        let args = feed.args(&config, 10, Some(since), false);
        assert!(args.windows(2).any(|args| args == ["--date-after", "1000"]));
        assert!(!args.iter().any(|arg| arg == "--post-range"));
    }
}
