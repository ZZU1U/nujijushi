//! Import via the external `gallery-dl` helper (Pixiv, Twitter/X, Danbooru, ...).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use async_trait::async_trait;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::source::pair::{self, Group};
use crate::source::{NormalizedPost, PostFile, Source, fanbox, normalize, pawchive};

pub(super) const STAGING_PREFIX: &str = "gdl-";

pub struct GalleryDlSource {
    cfg: Config,
}

impl GalleryDlSource {
    pub fn new(cfg: Config) -> Self {
        Self { cfg }
    }

    /// Cookie file for a URL: `cookies/<site>.txt`, then `cookies/<host>.txt`.
    pub fn cookie_file(&self, url: &str) -> Option<PathBuf> {
        self::cookie_file(&self.cfg, url)
    }
}

/// Cookie file for a URL: `cookies/<site>.txt` first, then `cookies/<host>.txt`.
/// Shared by every importer that reads a site session.
pub fn cookie_file(cfg: &Config, target: &str) -> Option<PathBuf> {
    let host = url::Url::parse(target)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()))?;
    let site = cookie_site(&host)?;
    let dir = cfg.cookies_dir();
    for candidate in [format!("{site}.txt"), format!("{host}.txt")] {
        let path = dir.join(candidate);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

/// Map a host onto the cookie file base name users actually export.
pub fn cookie_site(host: &str) -> Option<&'static str> {
    let host = host.to_ascii_lowercase();
    let site = if host.ends_with("pixiv.net") || host.ends_with("pximg.net") {
        "pixiv"
    } else if host == "fanbox.cc" || host.ends_with(".fanbox.cc") {
        "fanbox"
    } else if host.ends_with("twitter.com") || host.ends_with("x.com") {
        "twitter"
    } else if host.ends_with("danbooru.donmai.us") {
        "danbooru"
    } else if host.ends_with("gelbooru.com") {
        "gelbooru"
    } else if host.ends_with("artstation.com") {
        "artstation"
    } else if host.ends_with("deviantart.com") {
        "deviantart"
    } else if host.ends_with("bsky.app") {
        "bluesky"
    } else if host.ends_with("tumblr.com") {
        "tumblr"
    } else if host == "patreon.com" || host.ends_with(".patreon.com") {
        "patreon"
    } else {
        return None;
    };
    Some(site)
}

pub async fn run_with_timeout(program: &str, args: &[String], timeout_secs: u64) -> Result<Output> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    let child = command.output();
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), child).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => Err(Error::Process {
            cmd: program.to_string(),
            code: None,
            stderr: format!("`{program}` not found on PATH (brew install gallery-dl)"),
        }),
        Ok(Err(err)) => Err(Error::Io(err)),
        Err(_) => Err(Error::Timeout(format!(
            "{program} did not finish within {timeout_secs}s"
        ))),
    }
}

/// Command line for one import. Extracted so the proxy/cookie wiring is testable.
pub fn download_args(
    staging: &Path,
    target: &str,
    cookies: Option<&Path>,
    proxy: Option<&str>,
    ffmpeg: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-d".into(),
        staging.display().to_string(),
        "--write-metadata".into(),
        "--no-mtime".into(),
    ];
    args.extend(network_args(cookies, proxy));
    if pawchive::is_target(target) {
        args.extend(pawchive::gallery_dl_args(true));
    }
    if is_pixiv_target(target) {
        args.extend(pixiv_animation_args(ffmpeg));
    }
    if is_twitter_profile_target(target) {
        // gallery-dl skips reposts by default. Enabling them on a bare profile
        // makes it dispatch both the posts and reposts timelines; `/reposts`
        // forces the same value internally, and setting it explicitly keeps
        // the import independent of a user gallery-dl config.
        args.extend(["-o".into(), "extractor.twitter.retweets=true".into()]);
    }
    args.push(target.to_string());
    args
}

/// Is this a Pixiv URL gallery-dl handles? Reuses the cookie host mapping so
/// the answer cannot drift from `cookies/pixiv.txt`.
fn is_pixiv_target(target: &str) -> bool {
    url::Url::parse(target)
        .ok()
        .and_then(|url| url.host_str().and_then(cookie_site))
        == Some("pixiv")
}

/// Does the target name an X/Twitter artist profile rather than one status?
///
/// A bare `/handle` and the explicit `/reposts` tab both download reposts; an
/// individual status, `/media` (the watch target) and the other tabs keep their
/// own behavior.
fn is_twitter_profile_target(target: &str) -> bool {
    let Ok(url) = url::Url::parse(target) else {
        return false;
    };
    if !matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("x.com" | "www.x.com" | "twitter.com" | "www.twitter.com" | "mobile.twitter.com")
    ) {
        return false;
    }
    let segments: Vec<&str> = url
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let profile = matches!(segments.as_slice(), [_] | [_, "reposts"]);
    // `handle_from_url` applies the shared handle rules (reserved pages,
    // `[A-Za-z0-9_]`, optional `@`), so this cannot drift from normalization.
    profile && normalize::handle_from_url(target).is_some()
}

/// gallery-dl options that turn a Pixiv Ugoira archive into an MP4.
///
/// `extractor.pixiv.ugoira=true` keeps gallery-dl on the ZIP download; the
/// postprocessor then converts the archive and its frame delays. Adding the
/// postprocessor to `extractor.pixiv.postprocessors` makes gallery-dl run it
/// before the `--write-metadata` CLI postprocessor, so the sidecar names the
/// final `.mp4` instead of the discarded ZIP.
///
/// `--ugoira mp4` is deliberately not used: it also sets the global
/// `extractor.ugoira=original`, which downloads every frame as a separate
/// image. A failed conversion would then leave those frames looking like a
/// normal multi-page artwork.
///
/// RGB source frames (Pixiv Ugoira frames are PNG/JPEG) need an explicit
/// H.264/yuv420p encode to play in Telegram and browsers; `+faststart` moves
/// the MP4 index to the front for streaming. This matches the native Pixiv
/// path's codec and pixel format.
fn pixiv_animation_args(ffmpeg: &str) -> Vec<String> {
    // The postprocessor is given as an inline object (rather than a name plus
    // `postprocessor.ugoira.*`) because gallery-dl resolves a named
    // postprocessor to its config block and requires that block to carry the
    // `name` itself. An inline object keeps the whole configuration in one
    // argv element and JSON-escapes the configured binary path.
    let postprocessor = serde_json::json!([{
        "name": "ugoira",
        "extension": "mp4",
        "keep-files": false,
        "ffmpeg-location": ffmpeg,
        "ffmpeg-args": [
            "-c:v", "libx264",
            "-pix_fmt", "yuv420p",
            "-movflags", "+faststart",
            "-an",
        ],
    }]);
    vec![
        "-o".into(),
        "extractor.pixiv.ugoira=true".into(),
        "-o".into(),
        format!("extractor.pixiv.postprocessors={postprocessor}"),
    ]
}

pub(super) fn network_args(cookies: Option<&Path>, proxy: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--retries".into(),
        "3".into(),
        "-o".into(),
        "timeout=30.0".into(),
    ];
    if let Some(cookies) = cookies {
        args.push("--cookies".into());
        args.push(cookies.display().to_string());
    }
    if let Some(proxy) = proxy {
        args.push("--proxy".into());
        args.push(proxy.to_string());
    }
    args
}

fn stderr_tail(output: &Output, lines: usize) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let collected: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    collected
        .iter()
        .skip(collected.len().saturating_sub(lines))
        .copied()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Pixiv's failure text is reduced to an allowlisted category. gallery-dl
/// quotes signed image URLs and can mention cookie material, and job errors are
/// stored and shown in the UI, so raw stderr never reaches a Pixiv error.
fn pixiv_failure_detail(stderr: &[u8], ffmpeg: &str) -> Option<String> {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    let detail = if text.contains("unable to invoke ffmpeg") {
        format!(
            "Pixiv Ugoira conversion could not run FFmpeg; check [import] ffmpeg = \"{ffmpeg}\""
        )
    } else if text.contains("non-zero exit status when running")
        || text.contains("unable to extract frames")
        || text.contains("ffmpeg")
    {
        format!("Pixiv Ugoira conversion failed; check [import] ffmpeg = \"{ffmpeg}\"")
    } else if (text.contains("refresh-token") && text.contains("required"))
        || text.contains("oauth:pixiv")
    {
        "gallery-dl needs a Pixiv OAuth refresh token; run `gallery-dl oauth:pixiv` and set it in the gallery-dl config (cookies/pixiv.txt alone does not provide one)".to_string()
    } else if [
        "authenticationerror",
        "refresh token",
        "refresh-token",
        "cookies",
        "logged out",
        "login",
        "forbidden",
        "unauthorized",
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        "gallery-dl could not sign in to Pixiv; check cookies/pixiv.txt for a current PHPSESSID"
            .to_string()
    } else if [
        "r-18",
        "r18",
        "private",
        "deleted",
        "not found",
        "unavailable",
        "limit",
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        "gallery-dl cannot access this Pixiv artwork; check cookies/pixiv.txt".to_string()
    } else {
        return None;
    };
    Some(detail)
}

fn is_ugoira(post: &NormalizedPost) -> bool {
    post.raw_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|meta| {
            meta.get("type")
                .and_then(|kind| kind.as_str())
                .map(|kind| kind.eq_ignore_ascii_case("ugoira"))
        })
        .unwrap_or(false)
}

/// gallery-dl deletes the Ugoira archive only after FFmpeg succeeded, so a
/// leftover Pixiv animation ZIP means the conversion failed. 1.32.21 writes
/// the archive under `<name>.mp4.part` while the postprocessor is running, so
/// both a `.zip` name and a `.part` name are inspected, and the content must
/// carry the ZIP magic to rule out a half-downloaded image. The name check
/// keeps unrelated files from being misread as Ugoira.
fn contains_ugoira_archive(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return contains_ugoira_archive(&path);
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let base = name.strip_suffix(".part").unwrap_or(name);
        let is_zip = base
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip"));
        if !is_zip && base == name {
            return false;
        }
        let stem = base.rsplit_once('.').map_or(base, |(stem, _)| stem);
        let (id, page) = match stem.rsplit_once("_p") {
            Some(parts) => parts,
            None => return stem.contains("_ugoira"),
        };
        let likely_ugoira = !id.is_empty()
            && id.bytes().all(|byte| byte.is_ascii_digit())
            && !page.is_empty()
            && page.bytes().all(|byte| byte.is_ascii_digit());
        likely_ugoira && has_zip_magic(&path)
    })
}

fn has_zip_magic(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok_and(|()| &magic[..2] == b"PK")
}

/// Remove anything pretending to be a converted Ugoira video. A failed
/// conversion leaves the archive (handled by the caller) or, if the extractor
/// was configured for separate frames, the frames themselves. A partially
/// written MP4 must not be archived either: FFmpeg writes it before it knows
/// whether the encode completed.
///
/// A batch may still contain independent, valid posts; only the broken Ugoira
/// entries are removed so those posts can be imported.
fn drop_broken_pixiv_animations(posts: &mut Vec<NormalizedPost>, ffmpeg: &str) -> Option<String> {
    let mut problem = None;
    let mut broken = Vec::new();
    for (index, post) in posts.iter().enumerate() {
        if !is_ugoira(post) {
            continue;
        }
        if post.files.iter().any(|file| !file.is_video) {
            problem.get_or_insert_with(|| {
                format!(
                    "gallery-dl staged individual Pixiv Ugoira frames instead of a video; check [import] ffmpeg = \"{ffmpeg}\""
                )
            });
            broken.push(index);
        } else if post.files.is_empty() || post.files.iter().any(|file| !complete_mp4(&file.path)) {
            problem.get_or_insert_with(|| {
                format!(
                    "gallery-dl produced an incomplete Pixiv Ugoira video; check [import] ffmpeg = \"{ffmpeg}\""
                )
            });
            broken.push(index);
        }
    }
    for index in broken.into_iter().rev() {
        posts.remove(index);
    }
    problem
}

fn pixiv_animation_problem(
    staging: &Path,
    posts: &mut Vec<NormalizedPost>,
    ffmpeg: &str,
) -> Option<String> {
    let broken = drop_broken_pixiv_animations(posts, ffmpeg);
    if contains_ugoira_archive(staging) {
        return Some(format!(
            "gallery-dl left the Pixiv Ugoira archive unconverted; check [import] ffmpeg = \"{ffmpeg}\""
        ));
    }
    broken
}

const MP4_SCAN_CHUNK: usize = 64 * 1024;
const MP4_ATOM: usize = 4;

/// An MP4 only plays once both `ftyp` and `moov` are present; scanning in
/// chunks keeps a large import off the heap while still catching a truncated
/// tail. Four bytes of overlap prevent an atom from falling between chunks.
fn complete_mp4(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut found_ftyp = false;
    let mut found_moov = false;
    let mut carry: Vec<u8> = Vec::with_capacity(MP4_ATOM - 1);
    let mut chunk = [0u8; MP4_SCAN_CHUNK];
    loop {
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => return false,
        };
        let mut window = std::mem::take(&mut carry);
        window.extend_from_slice(&chunk[..read]);
        found_ftyp |= window.windows(MP4_ATOM).any(|atom| atom == b"ftyp");
        found_moov |= window.windows(MP4_ATOM).any(|atom| atom == b"moov");
        if found_ftyp && found_moov {
            return true;
        }
        if window.len() >= MP4_ATOM {
            carry = window[window.len() - (MP4_ATOM - 1)..].to_vec();
        } else {
            carry = window;
        }
    }
    found_ftyp && found_moov
}

fn groups_to_posts(groups: Vec<Group>, url: &str) -> Vec<NormalizedPost> {
    let fallback_source = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .map(|h| normalize::normalize_source_name(&h))
        .unwrap_or_else(|| "unknown".to_string());

    let mut posts: Vec<NormalizedPost> = Vec::new();
    let mut twitter_posts: HashMap<String, (usize, bool)> = HashMap::new();
    for group in groups {
        let files: Vec<PostFile> = group.files.clone();
        match group.meta.as_ref() {
            Some(meta) => {
                if let Some(post) =
                    normalize::from_gallery_metadata(meta, files, &fallback_source, Some(url))
                {
                    // Normalize each download before deduplicating. Merging at
                    // file-pairing time would append the same artwork twice and
                    // could leave a repost wrapper's less complete metadata.
                    if post.source == "twitter" {
                        let wrapper = normalize::twitter_repost_id(meta).is_some();
                        if let Some((index, previous_wrapper)) =
                            twitter_posts.get_mut(&post.source_id)
                        {
                            if (*previous_wrapper && !wrapper)
                                || (*previous_wrapper == wrapper
                                    && post.files.len() > posts[*index].files.len())
                            {
                                posts[*index] = post;
                                *previous_wrapper = wrapper;
                            }
                            continue;
                        }
                        twitter_posts.insert(post.source_id.clone(), (posts.len(), wrapper));
                    }
                    posts.push(post);
                }
            }
            None => {
                // no metadata sidecar: keep the media, flag it as untagged
                let mut post = NormalizedPost::new(fallback_source.clone(), group.key.clone());
                post.url = Some(url.to_string());
                post.files = files;
                posts.push(post);
            }
        }
    }
    posts
}

/// Anything with a scheme gallery-dl can fetch. A free function so the "is this
/// importable?" answer is shared instead of re-derived per caller.
pub fn looks_like_url(target: &str) -> bool {
    let lowered = target.trim().to_ascii_lowercase();
    lowered.starts_with("http://") || lowered.starts_with("https://")
}

#[async_trait]
impl Source for GalleryDlSource {
    fn kind(&self) -> &'static str {
        "gallery-dl"
    }

    fn supports(&self, target: &str) -> bool {
        looks_like_url(target)
    }

    async fn fetch(&self, target: &str) -> Result<Vec<NormalizedPost>> {
        self.fetch_with_policy(target, false, None).await
    }
}

impl GalleryDlSource {
    pub async fn fetch_complete(&self, target: &str) -> Result<Vec<NormalizedPost>> {
        self.fetch_with_policy(target, true, None).await
    }

    pub(super) async fn fetch_with_cookie(
        &self,
        target: &str,
        cookie: &Path,
    ) -> Result<Vec<NormalizedPost>> {
        self.fetch_with_policy(target, true, Some(cookie)).await
    }

    async fn fetch_with_policy(
        &self,
        target: &str,
        require_complete: bool,
        cookie: Option<&Path>,
    ) -> Result<Vec<NormalizedPost>> {
        if !self.supports(target) {
            return Err(Error::invalid(format!("not a URL: {target}")));
        }
        std::fs::create_dir_all(self.cfg.staging_dir())?;
        let staging = self
            .cfg
            .staging_dir()
            .join(format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&staging)?;

        let automatic_cookie = self.cookie_file(target);
        let pixiv = is_pixiv_target(target);
        let mut args = download_args(
            &staging,
            target,
            cookie.or(automatic_cookie.as_deref()),
            self.cfg.proxy_url.as_deref(),
            &self.cfg.ffmpeg,
        );
        let watched_fanbox = require_complete
            && url::Url::parse(target)
                .ok()
                .and_then(|url| url.host_str().and_then(cookie_site))
                == Some("fanbox");
        let watched_patreon = require_complete
            && url::Url::parse(target)
                .ok()
                .and_then(|url| url.host_str().and_then(cookie_site))
                == Some("patreon");
        if require_complete {
            args.insert(0, "--no-input".into());
            // A user-configured gallery-dl archive must not mark files as handled before the app imports them.
            args.splice(0..0, ["-o".into(), "extractor.archive=null".into()]);
            if watched_fanbox {
                args.splice(0..0, ["-o".into(), fanbox::DISABLE_EMBEDS.into()]);
            }
        }

        tracing::info!(program = %self.cfg.gallery_dl, "running import");
        let output = {
            // A separate limiter per subprocess would multiply Pawchive's limit
            // by the number of concurrent imports, including native imports.
            let _pawchive_slot = if pawchive::is_target(target) {
                Some(pawchive::file_request().await)
            } else {
                None
            };
            run_with_timeout(&self.cfg.gallery_dl, &args, self.cfg.import_timeout_secs).await
        };

        // A downloader can leave earlier files in place or even report exit
        // 0 after a write failure. Don't mark an incomplete gallery handled.
        if match &output {
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
                stderr.contains("no space left on device") || stderr.contains("disk quota exceeded")
            }
            Err(err) => err.is_storage_full(),
        } {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Error::LowStorage("staged downloads"));
        }

        if require_complete {
            let failure = match &output {
                Ok(out) if out.status.success() => None,
                Ok(out) => Some(
                    match pixiv
                        .then(|| pixiv_failure_detail(&out.stderr, &self.cfg.ffmpeg))
                        .flatten()
                    {
                        Some(detail) => {
                            format!("gallery-dl download exited with {}: {detail}", out.status)
                        }
                        None => format!("gallery-dl download exited with {}", out.status),
                    },
                ),
                Err(err) => Some(err.to_string()),
            };
            if let Some(failure) = failure {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(Error::other(failure));
            }
        }

        let groups = pair::group(pair::collect(&staging)?);
        if watched_fanbox
            && groups
                .iter()
                .any(|group| group.meta.as_ref().is_some_and(fanbox::restricted))
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Error::other(
                "The configured FANBOX session cannot access this post",
            ));
        }
        // gallery-dl's Patreon extractor skips posts the session cannot view,
        // but a stale or downgraded session can still write metadata for one.
        // An explicit `current_user_can_view = false` must never be archived.
        if watched_patreon
            && groups.iter().any(|group| {
                group
                    .meta
                    .as_ref()
                    .is_some_and(normalize::patreon_restricted)
            })
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Error::other(
                "The configured Patreon session cannot access this post",
            ));
        }
        let mut posts = groups_to_posts(groups, target);
        if pixiv
            && let Some(problem) = pixiv_animation_problem(&staging, &mut posts, &self.cfg.ffmpeg)
        {
            if posts.is_empty() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(Error::other(problem));
            }
            // A creator/feed import can still contain independent valid posts.
            tracing::warn!(target, "{problem}");
        }

        match output {
            Ok(out) => {
                if posts.is_empty() {
                    let _ = std::fs::remove_dir_all(&staging);
                    let tail = if pixiv {
                        pixiv_failure_detail(&out.stderr, &self.cfg.ffmpeg).unwrap_or_default()
                    } else if require_complete {
                        String::new()
                    } else {
                        stderr_tail(&out, 6)
                    };
                    return Err(Error::other(format!(
                        "gallery-dl produced no media for {target}{}{}",
                        if out.status.success() {
                            ""
                        } else {
                            " (exit non-zero)"
                        },
                        if tail.is_empty() {
                            String::new()
                        } else {
                            format!(": {tail}")
                        }
                    )));
                }
                if !out.status.success() {
                    let detail = if pixiv {
                        pixiv_failure_detail(&out.stderr, &self.cfg.ffmpeg)
                            .unwrap_or_else(|| "no diagnostic".into())
                    } else {
                        stderr_tail(&out, 3)
                    };
                    tracing::warn!(
                        target,
                        "gallery-dl exited non-zero but files were downloaded: {}",
                        detail
                    );
                }
                Ok(posts)
            }
            Err(err) => {
                if !posts.is_empty() {
                    tracing::warn!(target, "import reported {err} but files exist");
                    return Ok(posts);
                }
                let _ = std::fs::remove_dir_all(&staging);
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_names() {
        assert_eq!(cookie_site("www.pixiv.net"), Some("pixiv"));
        assert_eq!(cookie_site("fanbox.cc"), Some("fanbox"));
        assert_eq!(cookie_site("notfanbox.cc"), None);
        assert_eq!(cookie_site("x.com"), Some("twitter"));
        assert_eq!(cookie_site("twitter.com"), Some("twitter"));
        assert_eq!(cookie_site("patreon.com"), Some("patreon"));
        assert_eq!(cookie_site("www.patreon.com"), Some("patreon"));
        assert_eq!(cookie_site("danbooru.donmai.us"), Some("danbooru"));
        assert_eq!(cookie_site("example.com"), None);
    }

    #[test]
    fn creator_posts_use_fanbox_cookies() {
        let home = tempfile::tempdir().unwrap();
        let cfg = Config::load_from_home(home.path().to_path_buf()).unwrap();
        let cookies = cfg.cookies_dir();
        std::fs::create_dir(&cookies).unwrap();
        std::fs::write(cookies.join("pixiv.txt"), "").unwrap();
        let source = GalleryDlSource::new(cfg);
        let target = "https://creator.fanbox.cc/posts/123";
        assert!(source.cookie_file(target).is_none());

        let host_file = cookies.join("creator.fanbox.cc.txt");
        std::fs::write(&host_file, "").unwrap();
        assert_eq!(source.cookie_file(target), Some(host_file));

        let fanbox = cookies.join("fanbox.txt");
        std::fs::write(&fanbox, "").unwrap();
        assert_eq!(source.cookie_file(target), Some(fanbox));
    }

    #[test]
    fn args_carry_cookies_and_proxy() {
        let staging = Path::new("/tmp/stage");
        let cookies = Path::new("/home/me/cookies/pixiv.txt");
        let args = download_args(
            staging,
            "https://www.pixiv.net/artworks/1",
            Some(cookies),
            Some("socks5h://127.0.0.1:1080"),
            "/opt/ffmpeg/bin/ffmpeg",
        );
        assert_eq!(args[0], "-d");
        assert!(args.contains(&"--write-metadata".to_string()));
        let cookies_at = args.iter().position(|a| a == "--cookies").unwrap();
        assert_eq!(args[cookies_at + 1], "/home/me/cookies/pixiv.txt");
        let proxy_at = args.iter().position(|a| a == "--proxy").unwrap();
        assert_eq!(args[proxy_at + 1], "socks5h://127.0.0.1:1080");
        assert_eq!(args.last().unwrap(), "https://www.pixiv.net/artworks/1");

        let plain = download_args(staging, "https://x.com/a/status/1", None, None, "ffmpeg");
        assert!(!plain.iter().any(|a| a == "--cookies"));
        assert!(!plain.iter().any(|a| a == "--proxy"));
        assert!(!plain.iter().any(|a| a.starts_with("postprocessor.")));
    }

    #[test]
    fn twitter_profile_imports_include_reposts_but_watch_and_status_targets_do_not() {
        let staging = Path::new("/tmp/stage");
        for target in [
            "https://x.com/artist",
            "https://x.com/artist/",
            "https://twitter.com/Artist?ref=1",
            "https://x.com/artist/reposts",
            "https://mobile.twitter.com/artist/reposts/",
        ] {
            let args = download_args(staging, target, None, None, "ffmpeg");
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["-o", "extractor.twitter.retweets=true"]),
                "{target}: {args:?}"
            );
            assert_eq!(args.last().unwrap(), target);
        }
        for target in [
            // a watch scans `/media` and controls retweets in its own args
            "https://x.com/artist/media",
            "https://x.com/artist/status/1",
            "https://x.com/i/status/1",
            "https://x.com/home",
            "https://x.com/artist/likes",
            "https://x.com/artist/reposts/extra",
            "https://www.pixiv.net/users/1",
        ] {
            let args = download_args(staging, target, None, None, "ffmpeg");
            assert!(
                !args
                    .windows(2)
                    .any(|pair| pair == ["-o", "extractor.twitter.retweets=true"]),
                "{target}: {args:?}"
            );
        }
    }

    #[test]
    fn pawchive_download_arguments_identify_and_pace_only_pawchive() {
        let staging = Path::new("/tmp/stage");
        let user_agent = nujijushi_sources::pawchive::DOWNLOAD_USER_AGENT;
        for target in [
            "https://pawchive.pw/patreon/user/1/post/2",
            "https://www.pawchive.st/patreon/user/1",
        ] {
            let args = download_args(staging, target, None, None, "ffmpeg");
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["--user-agent", user_agent])
            );
            assert!(args.contains(&format!("downloader.http.headers.User-Agent={user_agent}")));
            for flag in ["--sleep", "--sleep-request", "--sleep-retries"] {
                assert!(args.windows(2).any(|pair| pair == [flag, "1"]));
            }
            assert_eq!(args.last().unwrap(), target);
        }
        for target in [
            "https://www.pixiv.net/artworks/1",
            "https://x.com/artist/status/1",
            "https://pawchive.pw.example.com/posts",
        ] {
            let args = download_args(staging, target, None, None, "ffmpeg");
            assert!(!args.iter().any(|arg| {
                arg.starts_with("--sleep")
                    || arg == "--user-agent"
                    || arg.starts_with("downloader.http.headers.")
            }));
        }
    }

    #[test]
    fn pixiv_download_arguments_convert_ugoira_inside_gallery_dl() {
        let staging = Path::new("/tmp/stage");
        let target = "https://www.pixiv.net/artworks/148578604";
        let args = download_args(staging, target, None, None, "/opt/tools/ffmpeg");
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-o", "extractor.pixiv.ugoira=true"]),
            "ZIP mode missing from {args:?}"
        );
        let configured = args
            .iter()
            .find_map(|arg| arg.strip_prefix("extractor.pixiv.postprocessors="))
            .expect("Pixiv postprocessor option");
        let configured: serde_json::Value = serde_json::from_str(configured).unwrap();
        let ugoira = &configured[0];
        assert_eq!(ugoira["name"], "ugoira");
        assert_eq!(ugoira["extension"], "mp4");
        assert_eq!(ugoira["keep-files"], false);
        assert_eq!(ugoira["ffmpeg-location"], "/opt/tools/ffmpeg");
        assert_eq!(
            ugoira["ffmpeg-args"],
            serde_json::json!([
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-an"
            ])
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("postprocessor.ugoira.")),
            "inline object, not a global postprocessor block: {args:?}"
        );
        // `--ugoira mp4` would also set the global extractor.ugoira=original.
        assert!(!args.iter().any(|arg| arg == "--ugoira"));
        assert_eq!(args.last().unwrap(), target);

        for target in [
            "https://x.com/artist/status/1",
            "https://danbooru.donmai.us/posts/1",
            "https://www.pixiv.net.evil.test/artworks/1",
        ] {
            let args = download_args(staging, target, None, None, "ffmpeg");
            assert!(
                !args.iter().any(|arg| arg.contains("ugoira")),
                "{target}: {args:?}"
            );
        }
    }

    #[test]
    fn pixiv_failures_become_fixed_actionable_categories() {
        let ffmpeg = "/opt/tools/ffmpeg";
        let ffmpeg_missing = pixiv_failure_detail(
            b"[ugoira][error] Unable to invoke FFmpeg (FileNotFoundError: nope)",
            ffmpeg,
        )
        .unwrap();
        assert!(
            ffmpeg_missing.contains("could not run FFmpeg"),
            "{ffmpeg_missing}"
        );
        assert!(ffmpeg_missing.contains(ffmpeg));

        let conversion = pixiv_failure_detail(
            b"[ugoira][error] Non-zero exit status when running ['ffmpeg'] (1)",
            ffmpeg,
        )
        .unwrap();
        assert!(conversion.contains("conversion failed"), "{conversion}");

        let auth =
            pixiv_failure_detail(b"[pixiv][error] AuthenticationError: login", ffmpeg).unwrap();
        assert!(auth.contains("cookies/pixiv.txt"), "{auth}");

        let oauth = pixiv_failure_detail(
            b"[pixiv][error] AuthenticationError: 'refresh-token' required.\nRun `gallery-dl oauth:pixiv` to get one.",
            ffmpeg,
        )
        .unwrap();
        assert!(oauth.contains("oauth:pixiv"), "{oauth}");
        assert!(
            oauth.contains("cookies/pixiv.txt alone does not"),
            "{oauth}"
        );

        let denied =
            pixiv_failure_detail(b"[pixiv][error] R-18 artwork is private", ffmpeg).unwrap();
        assert!(denied.contains("cannot access"), "{denied}");

        assert!(pixiv_failure_detail(b"nothing recognizable", ffmpeg).is_none());

        // Signed URLs and cookie values in gallery-dl's text never reach the error.
        let noisy = pixiv_failure_detail(
            b"[download][error] Failed https://i.pximg.net/x?token=SECRET cookie=PHPSESSID=SECRET",
            ffmpeg,
        );
        assert!(
            noisy.is_none() || !noisy.unwrap().contains("SECRET"),
            "no raw stderr text"
        );
    }

    #[test]
    fn only_a_complete_mp4_counts_as_a_converted_animation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, b"....ftypmp42....moov....").unwrap();
        assert!(complete_mp4(&path));
        std::fs::write(&path, b"....ftypmp42....").unwrap();
        assert!(!complete_mp4(&path));
        std::fs::write(&path, b"").unwrap();
        assert!(!complete_mp4(&path));
    }

    #[test]
    fn supports_only_urls() {
        let cfg = Config::load_from_home(PathBuf::from("/tmp/nujijushi-test")).unwrap();
        let source = GalleryDlSource::new(cfg);
        assert!(source.supports("https://www.pixiv.net/artworks/1"));
        assert!(source.supports("http://x.com/user/status/1"));
        assert!(!source.supports("/tmp/some/dir"));
        assert!(!source.supports("pixiv.net/artworks/1"));
    }

    #[tokio::test]
    async fn missing_binary_is_reported_clearly() {
        let err = run_with_timeout("definitely-not-a-real-binary-xyz", &[], 5)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not found"), "got: {err}");
    }

    #[tokio::test]
    async fn timeout_is_enforced() {
        let err = run_with_timeout("/bin/sleep", &["5".to_string()], 1)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "got: {err}");
    }

    #[test]
    fn meta_less_groups_still_yield_posts() {
        let groups = vec![Group {
            key: "abc".into(),
            meta: None,
            files: vec![PostFile {
                path: PathBuf::from("/tmp/a.png"),
                is_video: false,
                sensitive: false,
                meta: None,
            }],
        }];
        let posts = groups_to_posts(groups, "https://x.com/u/status/1");
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].source_id, "abc");
        assert_eq!(posts[0].source, "twitter");
    }
}

/// The Patreon native client falls back to a complete gallery-dl download. Its
/// output is plain gallery-dl metadata, so the fallback must turn into the same
/// canonical Patreon post and must refuse a post the session cannot view.
#[cfg(all(test, unix))]
mod patreon_fallback_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir(&home).unwrap();
            let public = include_str!("../../tests/fixtures/patreon_sidecar.json");
            std::fs::write(dir.path().join("public.json"), public).unwrap();
            std::fs::write(
                dir.path().join("restricted.json"),
                serde_json::json!({
                    "category": "patreon",
                    "id": 555,
                    "title": "Hidden",
                    "current_user_can_view": false,
                    "published_at": "2025-09-02T09:11:03.000+00:00",
                    "creator": {"id": "4242", "full_name": "Some Artist",
                                "url": "https://www.patreon.com/someartist"},
                    "campaign": {"is_nsfw": true, "url": "https://www.patreon.com/someartist"},
                })
                .to_string(),
            )
            .unwrap();
            for name in ["public.png", "restricted.png"] {
                std::fs::write(dir.path().join(name), b"stand-in image").unwrap();
            }
            let script = dir.path().join("fake-gallery-dl");
            std::fs::write(
                &script,
                r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
printf '%s\n' "$@" >> "$dir/args.log"
out=
target=
while [ $# -gt 0 ]; do
  case "$1" in
    -d) out=$2; shift 2 ;;
    -o|--cookies|--proxy|--retries) shift 2 ;;
    --no-input|--write-metadata|--no-mtime|--no-colors) shift ;;
    -*) shift ;;
    *) target=$1; shift ;;
  esac
done
case "$target" in
  *posts/987654321)
    cp "$dir/public.png" "$out/123_1.png"
    cp "$dir/public.json" "$out/123_1.png.json" ;;
  *posts/555)
    cp "$dir/restricted.png" "$out/1_1.png"
    cp "$dir/restricted.json" "$out/1_1.png.json" ;;
  *)
    printf 'unexpected target %s\n' "$target" >&2
    exit 3 ;;
esac
"#,
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self { dir, home }
        }

        fn cfg(&self) -> Config {
            let mut cfg = Config::load_from_home(self.home.clone()).unwrap();
            cfg.gallery_dl = self
                .dir
                .path()
                .join("fake-gallery-dl")
                .display()
                .to_string();
            cfg
        }

        fn write_patreon_cookie(&self) -> PathBuf {
            let cookies = self.home.join("cookies");
            std::fs::create_dir_all(&cookies).unwrap();
            let path = cookies.join("patreon.txt");
            std::fs::write(
                &path,
                "# Netscape HTTP Cookie File\n.patreon.com\tTRUE\t/\tTRUE\t1893456000\tsession_id\tsession-value\n",
            )
            .unwrap();
            path
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("args.log")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn a_complete_gallery_dl_download_maps_one_canonical_patreon_post() {
        let fixture = Fixture::new();
        let mut cfg = fixture.cfg();
        cfg.proxy_url = Some("http://127.0.0.1:9443".into());
        let cookie = fixture.write_patreon_cookie();

        let source = GalleryDlSource::new(cfg.clone());
        let posts = source
            .fetch_complete("https://www.patreon.com/posts/987654321")
            .await
            .unwrap();
        assert_eq!(posts.len(), 1);
        let post = &posts[0];
        assert_eq!(post.source, "patreon");
        assert_eq!(post.source_id, "987654321");
        assert_eq!(
            post.url.as_deref(),
            Some("https://www.patreon.com/posts/987654321")
        );
        assert_eq!(post.author.as_ref().unwrap().source_id, "4242");
        assert_eq!(post.rating, crate::model::Rating::Explicit);
        assert!(post.files[0].path.exists());
        assert_eq!(
            post.files[0].path.file_name().unwrap(),
            std::ffi::OsStr::new("123_1.png")
        );

        let log = fixture.log();
        assert!(log.contains("--cookies\n"), "{log}");
        assert!(log.contains(cookie.to_str().unwrap()), "{log}");
        assert!(log.contains("--proxy\nhttp://127.0.0.1:9443\n"), "{log}");
    }

    #[tokio::test]
    async fn an_explicitly_restricted_post_is_refused_and_cleaned_up() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        let source = GalleryDlSource::new(cfg.clone());
        let error = source
            .fetch_complete("https://www.patreon.com/posts/555")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("cannot access this post"), "{error}");
        let entries = std::fs::read_dir(cfg.staging_dir())
            .map(|dir| dir.flatten().count())
            .unwrap_or(0);
        assert_eq!(entries, 0, "the failed staging directory is removed");
    }
}

/// A successful Pixiv Ugoira download is one converted MP4 with its sidecar;
/// a failed conversion leaves the archive or the individual frames behind.
/// Neither leftover may be archived as if it were the animation.
#[cfg(all(test, unix))]
mod pixiv_animation_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const ARTWORK: &str = "https://www.pixiv.net/artworks/148578604";

    struct Fixture {
        dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Fixture {
        fn new(mode: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir(&home).unwrap();
            std::fs::write(dir.path().join("mode"), mode).unwrap();
            let script = dir.path().join("fake-gallery-dl");
            std::fs::write(
                &script,
                r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
printf '%s\n' "$@" >> "$dir/args.log"
out=
target=
while [ $# -gt 0 ]; do
  case "$1" in
    -d) out=$2; shift 2 ;;
    -o|--cookies|--proxy|--retries) shift 2 ;;
    --no-input|--write-metadata|--no-mtime|--no-colors) shift ;;
    -*) shift ;;
    *) target=$1; shift ;;
  esac
done
case "$target" in
  *artworks/148578604) ;;
  *) printf 'unexpected target %s\n' "$target" >&2; exit 3 ;;
esac
case "$(cat "$dir/mode")" in
  success)
    printf '....ftypmp42....moov....' > "$out/148578604_p0.mp4"
    printf '{"category":"pixiv","id":148578604,"type":"ugoira","extension":"mp4","title":"Animation"}' > "$out/148578604_p0.mp4.json" ;;
  frames)
    for num in 00 01 02; do
      printf 'frame' > "$out/148578604_p$num.jpg"
      printf '{"category":"pixiv","id":148578604,"type":"ugoira","extension":"jpg"}' > "$out/148578604_p$num.jpg.json"
    done ;;
  archive)
    printf 'PK\003\004fake-zip' > "$out/148578604_p0.mp4.part"
    printf '{"category":"pixiv","id":148578604,"type":"ugoira","extension":"mp4"}' > "$out/148578604_p0.mp4.json" ;;
  partial)
    printf '....ftypmp42....' > "$out/148578604_p0.mp4"
    printf '{"category":"pixiv","id":148578604,"type":"ugoira","extension":"mp4"}' > "$out/148578604_p0.mp4.json" ;;
  *) printf 'unknown mode\n' >&2; exit 4 ;;
esac
"#,
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self { dir, home }
        }

        fn cfg(&self) -> Config {
            let mut cfg = Config::load_from_home(self.home.clone()).unwrap();
            cfg.gallery_dl = self
                .dir
                .path()
                .join("fake-gallery-dl")
                .display()
                .to_string();
            cfg.ffmpeg = "/opt/tools/ffmpeg".into();
            cfg
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("args.log")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn a_converted_animation_is_one_video_with_its_mp4_sidecar() {
        let fixture = Fixture::new("success");
        let cfg = fixture.cfg();
        let posts = GalleryDlSource::new(cfg)
            .fetch_complete(ARTWORK)
            .await
            .unwrap();
        assert_eq!(posts.len(), 1);
        let post = &posts[0];
        assert_eq!(post.source, "pixiv");
        assert_eq!(post.source_id, "148578604");
        assert_eq!(post.title.as_deref(), Some("Animation"));
        assert_eq!(post.files.len(), 1);
        assert!(post.files[0].is_video);
        assert_eq!(
            post.files[0].path.file_name().unwrap(),
            std::ffi::OsStr::new("148578604_p0.mp4")
        );
        assert!(post.files[0].path.with_extension("mp4.json").exists());

        let log = fixture.log();
        assert!(log.contains("extractor.pixiv.ugoira=true\n"), "{log}");
        assert!(
            log.contains("\"ffmpeg-location\":\"/opt/tools/ffmpeg\""),
            "{log}"
        );
    }

    #[tokio::test]
    async fn failed_conversions_never_look_like_a_finished_import() {
        for (mode, complete) in [
            ("archive", false),
            ("archive", true),
            ("frames", false),
            ("frames", true),
            ("partial", true),
        ] {
            let fixture = Fixture::new(mode);
            let cfg = fixture.cfg();
            let source = GalleryDlSource::new(cfg.clone());
            let error = if complete {
                source.fetch_complete(ARTWORK).await.unwrap_err()
            } else {
                source.fetch(ARTWORK).await.unwrap_err()
            };
            let message = error.to_string();
            assert!(
                message.contains("Pixiv Ugoira") && message.contains("/opt/tools/ffmpeg"),
                "{mode}/{complete}: {message}"
            );
            let entries = std::fs::read_dir(cfg.staging_dir())
                .map(|dir| dir.flatten().count())
                .unwrap_or(0);
            assert_eq!(
                entries, 0,
                "{mode}/{complete}: staged leftovers are removed"
            );
        }
    }
}

/// A manual bare-profile import must ask gallery-dl for the reposts timeline
/// and archive each downloaded wrapper as its original tweet.
#[cfg(all(test, unix))]
mod twitter_repost_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir(&home).unwrap();
            let script = dir.path().join("fake-gallery-dl");
            std::fs::write(
                &script,
                r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
printf '%s\n' "$@" >> "$dir/args.log"
found=
out=
target=
while [ $# -gt 0 ]; do
  case "$1" in
    -d) out=$2; shift 2 ;;
    -o)
      if [ "$2" = "extractor.twitter.retweets=true" ]; then found=1; fi
      shift 2 ;;
    --cookies|--proxy|--retries) shift 2 ;;
    --no-input|--write-metadata|--no-mtime|--no-colors) shift ;;
    -*) shift ;;
    *) target=$1; shift ;;
  esac
done
if [ -z "$found" ]; then
  printf 'reposts were not enabled\n' >&2
  exit 5
fi
if [ "$target" != "https://x.com/artist" ]; then
  printf 'unexpected target %s\n' "$target" >&2
  exit 3
fi
printf 'original' > "$out/101_1.png"
printf '%s' '{"category":"twitter","tweet_id":101,"date":"2024-01-01T00:00:00+00:00","author":{"id":7,"name":"artist","nick":"Artist"},"user":{"id":7,"name":"artist","nick":"Artist"},"content":"original post"}' > "$out/101_1.png.json"
printf 'repost' > "$out/202_1.png"
printf '%s' '{"category":"twitter","tweet_id":202,"retweet_id":1900000000000000000,"date":"2026-12-09T18:00:00+00:00","date_original":"2024-05-01T12:00:00+00:00","author":{"id":42,"name":"original","nick":"Original Artist"},"user":{"id":7,"name":"artist","nick":"Artist"},"content":"RT @original: a warm evening"}' > "$out/202_1.png.json"
printf 'original' > "$out/1000_1.png"
printf '%s' '{"category":"twitter","tweet_id":1000,"retweet_id":101,"author":{"id":7,"name":"artist"},"content":"RT @artist: a copy of the ordinary tweet"}' > "$out/1000_1.png.json"
printf 'repost' > "$out/203_1.png"
printf '%s' '{"category":"twitter","tweet_id":203,"retweet_id":1900000000000000000,"author":{"id":42,"name":"original"},"content":"RT @original: another repost"}' > "$out/203_1.png.json"
"#,
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self { dir, home }
        }

        fn cfg(&self) -> Config {
            let mut cfg = Config::load_from_home(self.home.clone()).unwrap();
            cfg.gallery_dl = self
                .dir
                .path()
                .join("fake-gallery-dl")
                .display()
                .to_string();
            cfg
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("args.log")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn a_bare_profile_import_downloads_and_canonicalizes_reposts() {
        let fixture = Fixture::new();
        let posts = GalleryDlSource::new(fixture.cfg())
            .fetch("https://x.com/artist")
            .await
            .unwrap();
        assert_eq!(posts.len(), 2, "{posts:?}");

        let original = posts
            .iter()
            .find(|post| post.source_id == "101")
            .expect("ordinary tweet");
        assert_eq!(original.url.as_deref(), Some("https://x.com/artist"));
        assert_eq!(
            original.author.as_ref().unwrap().handle.as_deref(),
            Some("artist")
        );
        assert_eq!(original.rating, crate::model::Rating::Sfw);
        assert_eq!(original.files.len(), 1);
        assert_eq!(original.description.as_deref(), Some("original post"));

        let repost = posts
            .iter()
            .find(|post| post.source_id == "1900000000000000000")
            .expect("wrapper normalized to the original id");
        assert_eq!(
            repost.url.as_deref(),
            Some("https://x.com/i/web/status/1900000000000000000")
        );
        assert_eq!(
            repost.posted_at.unwrap().to_rfc3339(),
            "2024-05-01T12:00:00+00:00"
        );
        assert_eq!(repost.description.as_deref(), Some("a warm evening"));
        let author = repost.author.as_ref().unwrap();
        assert_eq!(author.handle.as_deref(), Some("original"));
        assert_eq!(author.display(), "Original Artist");
        assert_eq!(repost.rating, crate::model::Rating::Questionable);
        assert_eq!(repost.files.len(), 1);

        let log = fixture.log();
        assert!(log.contains("extractor.twitter.retweets=true"), "{log}");
    }
}
