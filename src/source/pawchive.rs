//! Native Pawchive post import and creator watch discovery.
//!
//! The API is public and needs no cookie. Image and video media are archived;
//! ZIP attachments are unpacked into their image/video entries. Other
//! attachments (PSD, PDF, audio) are skipped because the publisher cannot send
//! them.

mod requests;

pub(super) use requests::{file_request, gallery_dl_args, is_target};

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use nujijushi_sources::pawchive::{self, Media, Pawchive, Post, PostRef, Profile};
use reqwest::header::{LOCATION, REFERER, USER_AGENT};
use url::Url;

use super::watch::Candidate;
use super::{NormalizedPost, PostAuthor, PostFile, normalize, staging};
use crate::config::{Config, PawchiveBackend};
use crate::error::{Error, Result};
use crate::model::Rating;

pub(super) const STAGING_PREFIX: &str = "pawchive-";
const PAGE_SIZE: usize = 50;
// First imports can ask for 3,000 eligible works. Leave room in the scan
// for pages of text-only posts and other entries we cannot archive.
const MAX_PAGES: usize = 200;
const MAX_ARCHIVE_ENTRIES: usize = 10_000;
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 512 * 1024 * 1024;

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
                    "Pawchive scan reached the {}-post safety limit; the watch checkpoint was not advanced",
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
        .enumerate()
        .filter_map(|(index, media)| {
            resolve_media(media, now, prefer_thumbnail).map(|item| (index + 1, item))
        })
        .collect();
    if media.is_empty() {
        return Err(Error::other(
            "This Pawchive post has no downloadable image or video",
        ));
    }
    let url = pawchive::post_url(&post.service, &post.user, &post.id);
    let staging = staging::StagingDir::new(cfg, STAGING_PREFIX)?;
    let mut files = Vec::with_capacity(media.len());
    let mut notes = Vec::new();
    let mut thumbnail_only = false;
    let mut ordinal = 0usize;
    for (attachment, item) in media {
        thumbnail_only |= item.degraded;
        let start = ordinal + 1;
        let media_url = request_url(cfg, &item.url);
        if item.is_archive {
            let archive_path = staging.path().join(format!("archive-{start}.zip"));
            let downloaded = download(
                cfg,
                &http,
                media_url,
                &url,
                &archive_path,
                &format!("Pawchive archive {start}"),
                "application/",
            )
            .await;
            if let Err(error) = downloaded {
                if error.is_storage_full() {
                    return Err(error);
                }
                notes.push(format!("archive {start} download failed ({error})"));
                let _ = std::fs::remove_file(&archive_path);
                continue;
            }
            let archive_name = item
                .name
                .clone()
                .unwrap_or_else(|| format!("archive-{start}.zip"));
            let output = staging.path().to_path_buf();
            let task_path = archive_path.clone();
            let task_name = archive_name.clone();
            let extracted = tokio::task::spawn_blocking(move || {
                extract_archive(&task_path, &output, start, attachment, &task_name)
            })
            .await?;
            let _ = std::fs::remove_file(&archive_path);
            match extracted {
                Ok(outcome) => {
                    if outcome.encrypted > 0 {
                        notes.push(format!(
                            "archive {archive_name}: {} encrypted entries skipped",
                            outcome.encrypted
                        ));
                    }
                    if outcome.skipped > 0 {
                        notes.push(format!(
                            "archive {archive_name}: {} entries skipped",
                            outcome.skipped
                        ));
                    }
                    if outcome.files.is_empty() && outcome.encrypted == 0 && outcome.skipped == 0 {
                        notes.push(format!(
                            "archive {archive_name} contained no image or video"
                        ));
                    }
                    ordinal += outcome.files.len();
                    files.extend(outcome.files);
                }
                Err(error) if error.is_storage_full() => return Err(error),
                Err(error) => notes.push(format!(
                    "archive {archive_name} could not be read ({error})"
                )),
            }
            continue;
        }
        let path = staging
            .path()
            .join(format!("{:04}.{}", start, item.extension));
        download(
            cfg,
            &http,
            media_url,
            &url,
            &path,
            &format!("Pawchive attachment {start}"),
            if item.is_video { "video/" } else { "image/" },
        )
        .await?;
        files.push(PostFile {
            path,
            is_video: item.is_video,
            sensitive: false,
            meta: Some(
                serde_json::json!({
                    "num": start,
                    "file": item.name,
                    "preview_only": item.preview_only,
                    "degraded": item.degraded,
                })
                .to_string(),
            ),
        });
        ordinal += 1;
    }
    if thumbnail_only {
        notes.push("thumbnail only (full media missing)".into());
    }
    if files.is_empty() {
        let detail = if notes.is_empty() {
            String::new()
        } else {
            format!(": {}", notes.join(" · "))
        };
        return Err(Error::other(format!(
            "This Pawchive post has no downloadable image or video{detail}"
        )));
    }
    let mut post = normalize_post(post, profile, url, files);
    if !notes.is_empty() {
        post.notes = Some(notes.join(" · "));
    }
    staging.finish();
    Ok(post)
}

async fn download(
    cfg: &Config,
    http: &reqwest::Client,
    mut url: Url,
    referer: &str,
    path: &Path,
    label: &str,
    content_prefix: &str,
) -> Result<()> {
    // Follow redirects explicitly: reqwest's automatic redirects would issue
    // unpaced file requests inside send(). Keep the slot through body streaming.
    for redirects in 0..=5 {
        let _slot = file_request().await;
        let response = http
            .get(url.clone())
            .header(REFERER, referer)
            .header(USER_AGENT, pawchive::DOWNLOAD_USER_AGENT)
            .send()
            .await
            .map_err(|_| Error::other(format!("{label} download failed")))?;
        if response.status().is_redirection() {
            if redirects == 5 {
                return Err(Error::other(format!("{label} download redirect refused")));
            }
            let next = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .and_then(|url| validate_media_url(&url))
                .ok_or_else(|| Error::other(format!("{label} download redirect refused")))?;
            url = request_url(cfg, &next);
            continue;
        }
        return staging::download_response(response, path, label, content_prefix).await;
    }
    Err(Error::other(format!("{label} download redirect refused")))
}

fn request_url(cfg: &Config, url: &Url) -> Url {
    #[cfg(test)]
    if let Some(origin) = &cfg.pawchive_test_origin {
        let mut local = origin.clone();
        local.set_path(url.path());
        local.set_query(url.query());
        return local;
    }
    let _ = cfg;
    url.clone()
}

struct ArchiveOutcome {
    files: Vec<PostFile>,
    encrypted: usize,
    skipped: usize,
}

/// Extract image/video entries from a zip into the staging directory using
/// flat, sequential names. Entry paths are only metadata: nothing is written
/// under the archive's own path, so `../` entries cannot escape.
fn extract_archive(
    archive: &Path,
    output: &Path,
    start: usize,
    archive_index: usize,
    archive_name: &str,
) -> Result<ArchiveOutcome> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|error| Error::other(format!("Pawchive archive is invalid: {error}")))?;
    let mut outcome = ArchiveOutcome {
        files: Vec::new(),
        encrypted: 0,
        skipped: zip.len().saturating_sub(MAX_ARCHIVE_ENTRIES),
    };
    let mut total = 0u64;
    for index in 0..zip.len().min(MAX_ARCHIVE_ENTRIES) {
        let mut entry = match zip.by_index(index) {
            Ok(entry) => entry,
            Err(_) => {
                outcome.skipped += 1;
                continue;
            }
        };
        if !entry.is_file() {
            continue;
        }
        if entry.encrypted() {
            outcome.encrypted += 1;
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            outcome.skipped += 1;
            continue;
        };
        let Ok(entry_name) = entry.name() else {
            outcome.skipped += 1;
            continue;
        };
        let entry_name = entry_name.into_owned();
        let Some(extension) = enclosed
            .extension()
            .and_then(|extension| extension.to_str())
            .or_else(|| {
                Path::new(&entry_name)
                    .extension()
                    .and_then(|extension| extension.to_str())
            })
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        let is_video = crate::blob::is_video_ext(&extension);
        if !is_video && !crate::blob::is_image_ext(&extension) {
            continue;
        }
        if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
            outcome.skipped += 1;
            continue;
        }
        let remaining = MAX_ARCHIVE_BYTES.saturating_sub(total);
        if remaining == 0 {
            outcome.skipped += 1;
            continue;
        }
        let path = output.join(format!("{:04}.{extension}", start + outcome.files.len()));
        let mut writer = std::fs::File::create(&path)?;
        let limit = remaining.min(MAX_ARCHIVE_ENTRY_BYTES) + 1;
        let copied = std::io::copy(&mut entry.by_ref().take(limit), &mut writer);
        drop(writer);
        match copied {
            Ok(0) => {
                let _ = std::fs::remove_file(&path);
            }
            Ok(copied) if copied > remaining || copied > MAX_ARCHIVE_ENTRY_BYTES => {
                let _ = std::fs::remove_file(&path);
                outcome.skipped += 1;
            }
            Ok(copied) => {
                total += copied;
                outcome.files.push(PostFile {
                    path,
                    is_video,
                    sensitive: false,
                    meta: Some(
                        serde_json::json!({
                            "num": start + outcome.files.len(),
                            "archive": archive_name,
                            "archive_index": archive_index,
                            "entry": entry_name,
                        })
                        .to_string(),
                    ),
                });
            }
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                let error = Error::Io(error);
                if error.is_storage_full() {
                    return Err(error);
                }
                outcome.skipped += 1;
            }
        }
    }
    Ok(outcome)
}

fn client(cfg: &Config) -> Result<(Pawchive, reqwest::Client)> {
    let http = crate::http::client_with_redirects(cfg, reqwest::redirect::Policy::none())?;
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
    normalized.tags = normalize::add_text_tags(
        crate::db::tags::normalize_all(post.tags.clone()),
        Some(post.title.as_str()),
        Some(post.content.as_str()),
        None,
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
    is_archive: bool,
    preview_only: bool,
    degraded: bool,
    name: Option<String>,
}

fn resolve_media(media: &Media, now: DateTime<Utc>, prefer_thumbnail: bool) -> Option<Resolved> {
    let extension = media.extension()?;
    let is_video = crate::blob::is_video_ext(&extension);
    let is_archive = extension == "zip";
    if !is_video && !crate::blob::is_image_ext(&extension) && !is_archive {
        return None;
    }
    let thumbnail = (!is_archive)
        .then(|| media.path.as_deref().and_then(thumbnail_url))
        .flatten();
    let (url, degraded) = if is_archive {
        (full_media_url(media, now)?, false)
    } else if media.preview_only {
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
    } else {
        (full_media_url(media, now)?, false)
    };
    Some(Resolved {
        url,
        extension,
        is_video,
        is_archive,
        preview_only: media.preview_only,
        degraded,
        name: media.name.clone(),
    })
}

fn full_media_url(media: &Media, now: DateTime<Utc>) -> Option<Url> {
    if let Some(temp) = &media.temp_url
        && media.temp_expires.is_none_or(|expires| expires > now)
        && let Some(url) = validate_media_url(temp)
    {
        return Some(url);
    }
    if let Some(server) = &media.server
        && let Some(path) = media.path.as_deref()
        && let Some(url) = join_data(server, path).and_then(|url| validate_media_url(&url))
    {
        return Some(url);
    }
    if let Some(path) = media.path.as_deref()
        && let Ok(url) = Url::parse(&format!(
            "https://file.pawchive.pw/data{}",
            path_with_slash(path)
        ))
        && let Some(url) = validate_media_url(&url)
    {
        return Some(url);
    }
    None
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

    fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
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

        let unsupported = media(
            Some("sound.mp3"),
            Some("/aa/bb/sound.mp3"),
            Some("https://n1.pawchive.pw"),
            None,
            None,
            false,
        );
        assert!(resolve_media(&unsupported, now, false).is_none());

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
    fn extracts_images_and_videos_from_a_zip_safely() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("pack.zip");
        std::fs::write(
            &archive,
            zip_archive(&[
                ("001.png", b"one"),
                ("nested/002.jpg", b"two"),
                ("notes.psd", b"psd"),
                ("../escape.png", b"escape"),
                ("003.mp4", b"video"),
            ]),
        )
        .unwrap();
        let output = dir.path().join("out");
        std::fs::create_dir(&output).unwrap();
        let outcome = extract_archive(&archive, &output, 5, 2, "pack.zip").unwrap();
        let names: Vec<_> = outcome
            .files
            .iter()
            .map(|file| file.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["0005.png", "0006.jpg", "0007.mp4"]);
        assert!(outcome.files[2].is_video);
        assert!(outcome.files.iter().all(|file| file.path.exists()));
        assert!(outcome.encrypted == 0);
        assert_eq!(outcome.skipped, 1, "the ../ entry is refused");
        let meta = outcome.files[0].meta.as_deref().unwrap();
        assert!(meta.contains("\"archive\":\"pack.zip\""), "{meta}");
        assert!(meta.contains("\"archive_index\":2"), "{meta}");
        assert!(meta.contains("\"entry\":\"001.png\""), "{meta}");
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
