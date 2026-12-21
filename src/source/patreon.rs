//! Stage Patreon media and discover new art in creator feeds.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use nujijushi_sources::patreon::{self, CreatorRef, Patreon, Post};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use url::Url;

use super::{
    NormalizedPost, PostAuthor, PostFile, cookies, gallerydl, normalize, staging, watch::Candidate,
};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::model::Rating;

pub(super) const STAGING_PREFIX: &str = "patreon-";
// Pages are requested with twenty entries; keep spare capacity for posts
// inaccessible to the configured session or without importable media.
const MAX_FEED_PAGES: usize = 300;

#[cfg(test)]
mod tests;

#[derive(thiserror::Error, Debug)]
enum NativeError {
    #[error(transparent)]
    Patreon(#[from] patreon::Error),
    #[error(transparent)]
    Local(#[from] Error),
}

impl NativeError {
    fn allows_fallback(&self) -> bool {
        matches!(self, Self::Patreon(err) if err.allows_fallback())
    }
}

type NativeResult<T> = std::result::Result<T, NativeError>;

struct Session {
    client: Patreon,
    jar: Option<String>,
    now: i64,
}

impl Session {
    async fn new(cfg: &Config, url: &str) -> Result<Self> {
        let http = crate::http::client_with_redirects(cfg, reqwest::redirect::Policy::none())?;
        let client = Patreon::new(http);
        #[cfg(test)]
        let client = match &cfg.patreon_test_origin {
            Some(origin) => client.with_test_origin(origin),
            None => client,
        };
        let jar = if let Some(path) = gallerydl::cookie_file(cfg, url) {
            Some(
                tokio::fs::read_to_string(path)
                    .await
                    .map_err(|_| Error::config("cannot read the configured Patreon cookie file"))?,
            )
        } else {
            None
        };
        Ok(Self {
            client,
            jar,
            now: Utc::now().timestamp(),
        })
    }

    fn cookie(&self, url: &Url) -> Option<HeaderValue> {
        cookies::header_for(self.jar.as_deref()?, url, self.now)
    }
}

pub(super) async fn fetch(cfg: &Config, target: &str) -> Result<Option<Vec<NormalizedPost>>> {
    let Some(id) = patreon::post_id(target) else {
        return Ok(None);
    };
    let canonical = patreon::post_url(&id);
    let attempt = async {
        let session = Session::new(cfg, &canonical).await?;
        let post = session.client.post(&id, |url| session.cookie(url)).await?;
        stage(cfg, &session, post).await
    };
    match tokio::time::timeout(Duration::from_secs(cfg.import_timeout_secs), attempt).await {
        Ok(Ok(post)) => Ok(Some(vec![post])),
        Ok(Err(native)) if native.allows_fallback() => {
            tracing::debug!(post_id = %id, %native, "using gallery-dl for Patreon post");
            let posts = gallerydl::GalleryDlSource::new(cfg.clone())
                .fetch_complete(&canonical)
                .await
                .map_err(|fallback| {
                    if fallback.is_storage_full() {
                        fallback
                    } else {
                        Error::other(format!("{native}; gallery-dl fallback: {fallback}"))
                    }
                })?;
            if matches!(posts.as_slice(), [post] if post.source == "patreon" && post.source_id == id && !post.files.is_empty())
            {
                Ok(Some(posts))
            } else {
                super::cleanup_staging(cfg, &posts);
                Err(Error::other(
                    "Patreon fallback did not return the expected post with images or video",
                ))
            }
        }
        Ok(Err(NativeError::Local(err))) => Err(err),
        Ok(Err(err)) => Err(Error::other(err.to_string())),
        Err(_) => Err(Error::Timeout(
            "native Patreon import exceeded the import timeout".into(),
        )),
    }
}

async fn stage(cfg: &Config, session: &Session, post: Post) -> NativeResult<NormalizedPost> {
    if !post.viewable {
        return Err(patreon::Error::Restricted.into());
    }
    if post.needs_downloader || post.media.is_empty() {
        return Err(patreon::Error::UnsupportedMedia.into());
    }
    let staging = staging::StagingDir::new(cfg, STAGING_PREFIX)?;
    let mut files = Vec::with_capacity(post.media.len());
    for (index, media) in post.media.iter().enumerate() {
        let response = session
            .client
            .media(media.url.clone(), |url| session.cookie(url))
            .await?;
        let index = index + 1;
        let pending = staging.path().join(format!("{index:04}.part"));
        let video_extension = media
            .video
            .then(|| {
                response
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|mime| mime.to_str().ok())
                    .and_then(|mime| match mime.split(';').next()? {
                        "video/mp4" => Some("mp4"),
                        "video/webm" => Some("webm"),
                        "video/quicktime" => Some("mov"),
                        "video/x-matroska" => Some("mkv"),
                        _ => None,
                    })
                    .or_else(|| {
                        media
                            .extension
                            .as_deref()
                            .filter(|ext| crate::blob::is_video_ext(ext))
                    })
            })
            .flatten();
        if media.video && video_extension.is_none() {
            return Err(patreon::Error::UnsupportedMedia.into());
        }
        match staging::download_response(
            response,
            &pending,
            &format!("Patreon media {index}"),
            if media.video { "video/" } else { "image/" },
        )
        .await
        {
            // A missing or malformed response body can be retried through the
            // fallback, but local filesystem errors should never be retried.
            Err(Error::Other(_)) => return Err(patreon::Error::UnsupportedMedia.into()),
            result => result?,
        }
        let extension = if let Some(ext) = video_extension {
            ext
        } else {
            image::ImageReader::open(&pending)
                .map_err(Error::from)?
                .with_guessed_format()
                .map_err(Error::from)?
                .format()
                .and_then(|format| {
                    format
                        .extensions_str()
                        .iter()
                        .copied()
                        .find(|ext| crate::blob::is_image_ext(ext))
                })
                .ok_or(patreon::Error::UnsupportedMedia)?
        };
        let path = staging.path().join(format!("{index:04}.{extension}"));
        tokio::fs::rename(pending, &path)
            .await
            .map_err(Error::from)?;
        files.push(PostFile {
            path,
            is_video: media.video,
            sensitive: false,
            meta: None,
        });
    }
    let post = normalized(post, files);
    staging.finish();
    Ok(post)
}

fn normalized(source: Post, files: Vec<PostFile>) -> NormalizedPost {
    let mut post = NormalizedPost::new("patreon", source.id);
    let author_description = source
        .author
        .as_ref()
        .and_then(|author| author.description.clone());
    post.author_description = author_description.clone();
    post.title = source
        .title
        .as_deref()
        .and_then(normalize::tidy_description);
    post.description = source
        .content
        .as_deref()
        .and_then(normalize::tidy_description)
        .filter(|value| post.title.as_ref() != Some(value));
    post.tags = normalize::add_text_tags(
        crate::db::tags::normalize_all(source.tags),
        source.title.as_deref(),
        source.content.as_deref(),
        author_description.as_deref(),
    );
    post.rating = match (source.adult, normalize::rating_from_tags(&post.tags)) {
        (Some(true), _) | (_, Rating::Explicit) => Rating::Explicit,
        (None, _) | (_, Rating::Questionable) => Rating::Questionable,
        _ => Rating::Sfw,
    };
    post.posted_at = source.published_at;
    post.url = Some(source.url);
    post.author = source.author.map(|author| PostAuthor {
        source_id: author.id,
        name: author.name,
        url: author.url,
        handle: None,
    });
    post.raw_json = author_description
        .map(|description| serde_json::json!({"author_description": description}).to_string());
    post.files = files;
    post
}

pub(super) async fn discover(
    cfg: &Config,
    creator: &CreatorRef,
    initial: usize,
    since: Option<DateTime<Utc>>,
) -> Result<Option<Vec<Candidate>>> {
    let attempt = async {
        let session = Session::new(cfg, &creator.url()).await?;
        scan(&session, creator, initial, since).await
    };
    match tokio::time::timeout(Duration::from_secs(cfg.import_timeout_secs), attempt).await {
        Ok(Ok(candidates)) => Ok(Some(candidates)),
        Ok(Err(native)) if native.allows_fallback() => {
            tracing::debug!(%native, "using gallery-dl for Patreon creator scan");
            Ok(None)
        }
        Ok(Err(err)) => Err(Error::other(err.to_string())),
        Err(_) => Err(Error::Timeout(
            "native Patreon watch exceeded the import timeout".into(),
        )),
    }
}

async fn scan(
    session: &Session,
    creator: &CreatorRef,
    initial: usize,
    since: Option<DateTime<Utc>>,
) -> NativeResult<Vec<Candidate>> {
    let campaign = session
        .client
        .creator_campaign(creator, |url| session.cookie(url))
        .await?;
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = None::<String>;
    let mut newest_seen = Utc::now() + chrono::Duration::minutes(10);
    for _ in 0..MAX_FEED_PAGES {
        let (page, next) = session
            .client
            .feed_page(&campaign, cursor.as_deref(), |url| session.cookie(url))
            .await?;
        let mut past_checkpoint = false;
        for post in page {
            let published_at =
                post.published_at
                    .filter(|at| *at <= newest_seen)
                    .ok_or(patreon::Error::Format(
                        "newest-first feed publication dates",
                    ))?;
            newest_seen = published_at;
            if since.is_some_and(|since| published_at < since) {
                past_checkpoint = true;
                continue;
            }
            if post.viewable
                && (!post.media.is_empty() || post.needs_downloader)
                && seen.insert(post.id.clone())
            {
                candidates.push(Candidate {
                    source_id: post.id,
                    url: post.url,
                    published_at,
                });
                if since.is_none() && candidates.len() >= initial {
                    return Ok(candidates);
                }
            }
        }
        match next {
            Some(next) if !past_checkpoint && cursors.insert(next.clone()) => cursor = Some(next),
            _ if past_checkpoint => return Ok(candidates),
            None => return Ok(candidates),
            Some(_) => return Err(patreon::Error::Format("advancing feed cursor").into()),
        }
    }
    Err(patreon::Error::Format("bounded creator feed").into())
}
