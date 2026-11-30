//! Native Pawchive post import and creator watch discovery.
//!
//! The API is public and needs no cookie. Only image and video media are
//! archived; attachments such as PSD, ZIP, PDF and audio are skipped because
//! the publisher cannot send them.

use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use nujijushi_sources::pawchive::{self, Media, Pawchive, Post, PostRef, Profile};
use url::Url;

use super::watch::Candidate;
use super::{NormalizedPost, PostAuthor, PostFile, normalize, staging};
use crate::config::{Config, PawchiveBackend};
use crate::error::{Error, Result};
use crate::model::Rating;

pub(super) const STAGING_PREFIX: &str = "pawchive-";
const PAGE_SIZE: usize = 50;
const MAX_PAGES: usize = 40;

pub(super) async fn fetch(cfg: &Config, target: &str) -> Result<Option<Vec<NormalizedPost>>> {
    if cfg.pawchive_backend != PawchiveBackend::Native {
        return Ok(None);
    }
    let Some(reference) = pawchive::post_ref(target) else {
        return Ok(None);
    };
    with_timeout(cfg, fetch_post(cfg, &reference))
        .await
        .map(|post| Some(vec![post]))
}

pub(crate) async fn discover_watch(
    cfg: &Config,
    service: &str,
    creator: &str,
    initial: usize,
    since: Option<DateTime<Utc>>,
) -> Result<Vec<Candidate>> {
    with_timeout(cfg, async {
        let (client, _) = client(cfg)?;
        let now = Utc::now();
        let latest = now + ChronoDuration::minutes(10);
        let since_cutoff = since.map(|value| value - ChronoDuration::seconds(1));
        let mut candidates = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut offset = 0usize;
        let mut pages = 0usize;
        loop {
            if pages >= MAX_PAGES {
                return Err(Error::other(format!(
                    "Pawchive returned more than {} posts for this check; raise the watch interval or check it manually",
                    MAX_PAGES * PAGE_SIZE
                )));
            }
            let posts = client
                .creator_posts(service, creator, offset)
                .await
                .map_err(map_error)?;
            if posts.is_empty() {
                break;
            }
            pages += 1;
            for post in &posts {
                if post.service != service || post.user != creator {
                    return Err(Error::other("Pawchive returned a post for another creator"));
                }
                let published_at = post
                    .published_at
                    .ok_or_else(|| Error::other("Pawchive returned a post without a valid publication time"))?;
                if published_at > latest {
                    return Err(Error::other("Pawchive returned an invalid publication time"));
                }
                if since_cutoff.is_some_and(|cutoff| published_at < cutoff) {
                    continue;
                }
                if !post
                    .media()
                    .any(|media| resolve_media(media, now, !post.has_full).is_some())
                {
                    continue;
                }
                let source_id = pawchive::post_source_id(&post.service, &post.id);
                if seen.insert(source_id.clone()) {
                    candidates.push(Candidate {
                        source_id,
                        url: pawchive::post_url(&post.service, &post.user, &post.id),
                        published_at,
                    });
                }
            }
            if posts.len() < PAGE_SIZE {
                break;
            }
            if let Some(cutoff) = since_cutoff
                && posts
                    .iter()
                    .all(|post| post.published_at.is_none_or(|date| date < cutoff))
            {
                break;
            }
            if since_cutoff.is_none() && candidates.len() >= initial {
                break;
            }
            offset += PAGE_SIZE;
        }
        candidates.sort_unstable_by_key(|item| std::cmp::Reverse((item.published_at, item.source_id.clone())));
        if since_cutoff.is_none() {
            candidates.truncate(initial);
        }
        Ok(candidates)
    })
    .await
}

async fn fetch_post(cfg: &Config, reference: &PostRef) -> Result<NormalizedPost> {
    let (client, http) = client(cfg)?;
    let post = client.post(reference).await.map_err(map_error)?;
    if post.service != reference.service
        || post.user != reference.creator
        || post.id != reference.id
    {
        return Err(Error::other("Pawchive returned a different post"));
    }
    let profile = match client.profile(&reference.service, &reference.creator).await {
        Ok(profile) => Some(profile),
        Err(pawchive::Error::Unavailable) => None,
        Err(error) => return Err(map_error(error)),
    };
    let now = Utc::now();
    let prefer_thumbnail = !post.has_full;
    let media: Vec<_> = post
        .media()
        .filter_map(|media| resolve_media(media, now, prefer_thumbnail))
        .collect();
    if media.is_empty() {
        return Err(Error::other(
            "This Pawchive post has no downloadable image or video",
        ));
    }
    let url = pawchive::post_url(&post.service, &post.user, &post.id);
    let staging = staging::StagingDir::new(cfg, STAGING_PREFIX)?;
    let mut files = Vec::with_capacity(media.len());
    let mut thumbnail_only = false;
    for (index, item) in media.iter().enumerate() {
        thumbnail_only |= item.degraded;
        let path = staging
            .path()
            .join(format!("{:04}.{}", index + 1, item.extension));
        #[cfg(test)]
        let media_url = match &cfg.pawchive_test_origin {
            Some(origin) => {
                let mut local = origin.clone();
                local.set_path(item.url.path());
                local.set_query(item.url.query());
                local
            }
            None => item.url.clone(),
        };
        #[cfg(not(test))]
        let media_url = item.url.clone();
        staging::download(
            &http,
            media_url,
            &url,
            &path,
            &format!("Pawchive attachment {}", index + 1),
            if item.is_video { "video/" } else { "image/" },
        )
        .await?;
        files.push(PostFile {
            path,
            is_video: item.is_video,
            sensitive: false,
            meta: Some(
                serde_json::json!({
                    "num": index + 1,
                    "file": item.name,
                    "preview_only": item.preview_only,
                    "degraded": item.degraded,
                })
                .to_string(),
            ),
        });
    }
    let mut post = normalize_post(post, profile, url, files);
    if thumbnail_only {
        post.notes = Some("thumbnail only (full media missing)".into());
    }
    staging.finish();
    Ok(post)
}

fn client(cfg: &Config) -> Result<(Pawchive, reqwest::Client)> {
    let http = crate::http::client(cfg)?;
    let client = Pawchive::new(http.clone());
    #[cfg(test)]
    let client = match &cfg.pawchive_test_origin {
        Some(origin) => client.with_test_origin(origin),
        None => client,
    };
    Ok((client, http))
}

fn normalize_post(
    post: Post,
    profile: Option<Profile>,
    url: String,
    files: Vec<PostFile>,
) -> NormalizedPost {
    let mut normalized = NormalizedPost::new(
        "pawchive",
        pawchive::post_source_id(&post.service, &post.id),
    );
    normalized.url = Some(url);
    normalized.title = normalize::tidy_description(&post.title);
    normalized.description = normalize::tidy_description(&post.content)
        .filter(|description| normalized.title.as_ref() != Some(description));
    normalized.tags = normalize::add_title_tags(
        crate::db::tags::normalize_all(post.tags.clone()),
        normalized.title.as_deref(),
    );
    normalized.rating = normalize::rating_from_tags(&normalized.tags);
    if normalized.rating == Rating::Sfw {
        normalized.rating = Rating::Questionable;
    }
    normalized.posted_at = post.published_at;
    normalized.author = Some(match profile {
        Some(profile) => {
            let handle = profile.public_id.filter(|handle| {
                !handle.trim().is_empty() && !handle.contains(char::is_whitespace)
            });
            let name = {
                let name = profile.name.trim();
                (!name.is_empty() && !normalize::same_handle(name, handle.as_deref()))
                    .then(|| name.to_string())
            };
            PostAuthor {
                source_id: pawchive::author_source_id(&profile.service, &profile.id),
                name,
                handle,
                url: Some(pawchive::creator_url(&profile.service, &profile.id)),
            }
        }
        None => PostAuthor {
            source_id: pawchive::author_source_id(&post.service, &post.user),
            name: None,
            handle: None,
            url: Some(pawchive::creator_url(&post.service, &post.user)),
        },
    });
    normalized.raw_json = Some(post.raw.to_string());
    normalized.files = files;
    normalized
}

struct Resolved {
    url: Url,
    extension: String,
    is_video: bool,
    preview_only: bool,
    degraded: bool,
    name: Option<String>,
}

fn resolve_media(media: &Media, now: DateTime<Utc>, prefer_thumbnail: bool) -> Option<Resolved> {
    let extension = media.extension()?;
    let is_video = crate::blob::is_video_ext(&extension);
    if !is_video && !crate::blob::is_image_ext(&extension) {
        return None;
    }
    let thumbnail = media.path.as_deref().and_then(thumbnail_url);
    let (url, degraded) = if media.preview_only {
        let temp = media.temp_url.as_ref()?;
        if media.temp_expires.is_some_and(|expires| expires <= now) {
            return None;
        }
        (validate_media_url(temp)?, false)
    } else if prefer_thumbnail
        && !is_video
        && let Some(thumbnail) = thumbnail.clone()
    {
        (thumbnail, true)
    } else if let Some(server) = &media.server
        && let Some(path) = media.path.as_deref()
    {
        (validate_media_url(&join_data(server, path)?)?, false)
    } else if let Some(path) = media.path.as_deref() {
        let fallback = Url::parse(&format!(
            "https://file.pawchive.pw/data{}",
            path_with_slash(path)
        ))
        .ok()?;
        (validate_media_url(&fallback)?, false)
    } else if let Some(temp) = &media.temp_url {
        if media.temp_expires.is_some_and(|expires| expires <= now) {
            return None;
        }
        (validate_media_url(temp)?, false)
    } else {
        return None;
    };
    Some(Resolved {
        url,
        extension,
        is_video,
        preview_only: media.preview_only,
        degraded,
        name: media.name.clone(),
    })
}

/// The public preview image for a media path. Pawchive returns the full file
/// placeholder even when it has not imported one yet; the thumbnail is the only
/// usable image for those posts.
fn thumbnail_url(path: &str) -> Option<Url> {
    let url = Url::parse(&format!(
        "https://img.pawchive.pw/thumbnail/data{}",
        path_with_slash(path)
    ))
    .ok()?;
    validate_media_url(&url)
}

fn join_data(server: &Url, path: &str) -> Option<Url> {
    Url::parse(&format!(
        "{}/data{}",
        server.as_str().trim_end_matches('/'),
        path_with_slash(path)
    ))
    .ok()
}

fn path_with_slash(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    }
}

fn validate_media_url(url: &Url) -> Option<Url> {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    (host == "pawchive.pw" || host.ends_with(".pawchive.pw")).then(|| url.clone())
}

fn map_error(error: pawchive::Error) -> Error {
    match error {
        pawchive::Error::Timeout => Error::Timeout("native Pawchive request timed out".into()),
        pawchive::Error::Authentication => {
            Error::other("Pawchive refused the request; check [proxy] and try again")
        }
        pawchive::Error::RateLimited => Error::other("Pawchive rate limit exceeded"),
        pawchive::Error::Unavailable => Error::other("Pawchive post or creator is unavailable"),
        other => Error::other(other.to_string()),
    }
}

async fn with_timeout<T>(cfg: &Config, run: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(cfg.import_timeout_secs), run)
        .await
        .map_err(|_| Error::Timeout("native Pawchive request exceeded the import timeout".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn media(
        name: Option<&str>,
        path: Option<&str>,
        server: Option<&str>,
        temp_url: Option<&str>,
        temp_expires: Option<DateTime<Utc>>,
        preview_only: bool,
    ) -> Media {
        Media {
            name: name.map(str::to_string),
            path: path.map(str::to_string),
            server: server.map(|value| Url::parse(value).unwrap()),
            temp_url: temp_url.map(|value| Url::parse(value).unwrap()),
            temp_expires,
            preview_only,
        }
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_750_000_000 + seconds, 0)
            .single()
            .unwrap()
    }

    fn future() -> DateTime<Utc> {
        at(10_000)
    }

    fn past() -> DateTime<Utc> {
        at(-10_000)
    }

    #[test]
    fn resolves_temporary_public_and_preview_only_media() {
        let now = at(0);
        let temp = media(
            Some("page.png"),
            Some("/aa/bb/page.png"),
            None,
            Some("https://t1.pawchive.pw/f/x/page.png?e=1&s=2"),
            Some(future()),
            true,
        );
        let resolved = resolve_media(&temp, now, false).unwrap();
        assert_eq!(resolved.extension, "png");
        assert!(!resolved.is_video);
        assert!(resolved.preview_only);
        assert!(
            resolved
                .url
                .as_str()
                .starts_with("https://t1.pawchive.pw/f/")
        );

        let expired = media(
            Some("page.png"),
            None,
            None,
            Some("https://t1.pawchive.pw/f/x/page.png?e=1&s=2"),
            Some(past()),
            true,
        );
        assert!(resolve_media(&expired, now, false).is_none());

        let public = media(
            Some("clip.mp4"),
            Some("/aa/bb/clip.mp4"),
            Some("https://n3.pawchive.pw"),
            None,
            None,
            false,
        );
        let resolved = resolve_media(&public, now, false).unwrap();
        assert_eq!(
            resolved.url.as_str(),
            "https://n3.pawchive.pw/data/aa/bb/clip.mp4"
        );
        assert!(resolved.is_video);

        let fallback = media(
            Some("image.jpg"),
            Some("/aa/bb/image.jpg"),
            None,
            None,
            None,
            false,
        );
        assert_eq!(
            resolve_media(&fallback, now, false).unwrap().url.as_str(),
            "https://file.pawchive.pw/data/aa/bb/image.jpg"
        );

        let no_url = media(
            Some("thumb.webp"),
            Some("/aa/bb/thumb.webp"),
            None,
            None,
            None,
            true,
        );
        assert!(resolve_media(&no_url, now, false).is_none());

        for (name, path) in [
            ("archive.zip", "/aa/bb/archive.zip"),
            ("sound.mp3", "/aa/bb/sound.mp3"),
        ] {
            let unsupported = media(
                Some(name),
                Some(path),
                Some("https://n1.pawchive.pw"),
                None,
                None,
                false,
            );
            assert!(resolve_media(&unsupported, now, false).is_none());
        }

        let foreign = media(
            Some("page.png"),
            None,
            None,
            Some("https://evil.test/f/x/page.png?e=1&s=2"),
            Some(future()),
            true,
        );
        assert!(resolve_media(&foreign, now, false).is_none());
    }

    #[test]
    fn falls_back_to_the_site_thumbnail_when_the_full_file_is_missing() {
        let now = at(0);
        let missing = media(
            Some("page.jpg"),
            Some("/aa/bb/page.jpg"),
            Some("https://n3.pawchive.pw"),
            None,
            None,
            false,
        );
        let full = resolve_media(&missing, now, false).unwrap();
        assert!(!full.degraded);
        assert_eq!(
            full.url.as_str(),
            "https://n3.pawchive.pw/data/aa/bb/page.jpg"
        );
        let thumbnail = resolve_media(&missing, now, true).unwrap();
        assert!(thumbnail.degraded);
        assert_eq!(
            thumbnail.url.as_str(),
            "https://img.pawchive.pw/thumbnail/data/aa/bb/page.jpg"
        );

        let video = media(
            Some("clip.mp4"),
            Some("/aa/bb/clip.mp4"),
            Some("https://n3.pawchive.pw"),
            None,
            None,
            false,
        );
        assert!(!resolve_media(&video, now, true).unwrap().degraded);
    }

    #[test]
    fn maps_composite_identity_creator_and_default_rating() {
        let post = Post {
            id: "176707628".into(),
            service: "patreon".into(),
            user: "2339026".into(),
            title: "Pulsar in the Sheets".into(),
            content: "<p>Hello &amp; welcome</p>".into(),
            published_at: Some(at(0)),
            tags: vec!["Sketch".into()],
            file: None,
            attachments: Vec::new(),
            has_full: true,
            raw: json!({"id": "176707628"}),
        };
        let profile = Profile {
            id: "2339026".into(),
            service: "patreon".into(),
            name: "Pulsar".into(),
            public_id: Some("pulsarbird".into()),
        };
        let normalized = normalize_post(
            post,
            Some(profile),
            pawchive::post_url("patreon", "2339026", "176707628"),
            Vec::new(),
        );
        assert_eq!(normalized.source, "pawchive");
        assert_eq!(normalized.source_id, "patreon_176707628");
        assert_eq!(normalized.rating, Rating::Questionable);
        assert_eq!(normalized.title.as_deref(), Some("Pulsar in the Sheets"));
        assert_eq!(normalized.description.as_deref(), Some("Hello & welcome"));
        assert_eq!(normalized.tags, vec!["sketch".to_string()]);
        let author = normalized.author.unwrap();
        assert_eq!(author.source_id, "patreon_2339026");
        assert_eq!(author.name.as_deref(), Some("Pulsar"));
        assert_eq!(author.handle.as_deref(), Some("pulsarbird"));
        assert_eq!(
            author.url.as_deref(),
            Some("https://pawchive.pw/patreon/user/2339026")
        );
    }

    #[test]
    fn explicit_tags_stay_explicit() {
        let post = Post {
            id: "1".into(),
            service: "fanbox".into(),
            user: "2".into(),
            title: String::new(),
            content: String::new(),
            published_at: None,
            tags: vec!["Cum".into()],
            file: None,
            attachments: Vec::new(),
            has_full: false,
            raw: json!({}),
        };
        let normalized = normalize_post(
            post,
            None,
            pawchive::post_url("fanbox", "2", "1"),
            Vec::new(),
        );
        assert_eq!(normalized.rating, Rating::Explicit);
        assert_eq!(normalized.source_id, "fanbox_1");
        let author = normalized.author.unwrap();
        assert_eq!(author.source_id, "fanbox_2");
        assert!(author.name.is_none());
        assert!(author.handle.is_none());
    }
}
