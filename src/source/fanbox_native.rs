//! Native FANBOX post import.
//!
//! FANBOX sits behind Cloudflare, which rejects the TLS fingerprint of both
//! `rustls` (the shared HTTP client) and Python `requests` (gallery-dl) as soon
//! as a `FANBOXSESSID` cookie is attached, while `curl` passes. The parser is
//! native (`nujijushi_sources::fanbox`); the API call and media downloads go
//! through the system `curl` binary. That is the one deliberate exception to
//! "network egress goes through the shared client": `[proxy]` is still passed
//! with `http::proxy_args`, and the reason is documented in
//! `docs/importing/fanbox.md`.
//!
//! Watches stay on gallery-dl; this module handles individual post URLs.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;

use nujijushi_sources::fanbox;

use super::{NormalizedPost, PostFile, cookies, gallerydl, normalize, staging};
use crate::config::{Config, FanboxBackend};
use crate::error::{Error, Result};

pub(super) const STAGING_PREFIX: &str = "fanbox-";
const WEB_REFERER: &str = "https://www.fanbox.cc/";
const JSON_ACCEPT: &str = "application/json, text/plain, */*";
/// Present Firefox like gallery-dl's FANBOX extractor rather than curl's UA;
/// `[import] fanbox_user_agent` overrides it.
const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:153.0) Gecko/20100101 Firefox/153.0";

fn user_agent(cfg: &Config) -> &str {
    cfg.fanbox_user_agent
        .as_deref()
        .unwrap_or(DEFAULT_USER_AGENT)
}

pub(crate) struct Session {
    path: PathBuf,
}

/// The cookie file for a target, `cookies/fanbox.txt` first.
fn cookie_file(cfg: &Config, target: Option<&str>) -> Option<PathBuf> {
    let path = cfg.cookies_dir().join("fanbox.txt");
    if path.exists() {
        return Some(path);
    }
    let target = target?;
    gallerydl::cookie_file(cfg, target)
}

/// The FANBOXSESSID session, if a cookie file exists and contains a usable one.
pub(crate) fn session(cfg: &Config) -> Result<Option<Session>> {
    session_for(cfg, None)
}

fn session_for(cfg: &Config, target: Option<&str>) -> Result<Option<Session>> {
    let Some(path) = cookie_file(cfg, target) else {
        return Ok(None);
    };
    let name = display(cfg, &path);
    let jar =
        std::fs::read_to_string(&path).map_err(|_| Error::config(format!("cannot read {name}")))?;
    if cookies::value(
        &jar,
        "api.fanbox.cc",
        "FANBOXSESSID",
        Utc::now().timestamp(),
    )
    .is_none()
    {
        return Err(Error::config(format!(
            "{name} needs an unexpired FANBOXSESSID cookie for fanbox.cc"
        )));
    }
    Ok(Some(Session { path }))
}

fn display(cfg: &Config, path: &Path) -> String {
    path.strip_prefix(cfg.cookies_dir())
        .map(|relative| format!("cookies/{}", relative.display()))
        .unwrap_or_else(|_| path.display().to_string())
}

/// Individual FANBOX post URLs, when the native backend is selected.
pub(super) async fn fetch(cfg: &Config, target: &str) -> Result<Option<Vec<NormalizedPost>>> {
    if cfg.fanbox_backend != FanboxBackend::Native {
        return Ok(None);
    }
    let Some(reference) = fanbox::post_ref(target) else {
        return Ok(None);
    };
    let session = session_for(cfg, Some(target))?;
    tokio::time::timeout(
        Duration::from_secs(cfg.import_timeout_secs),
        fetch_post(cfg, target, &reference, session.as_ref()),
    )
    .await
    .map_err(|_| {
        Error::Timeout(format!(
            "FANBOX import did not finish within {}s",
            cfg.import_timeout_secs
        ))
    })?
}

async fn fetch_post(
    cfg: &Config,
    target: &str,
    reference: &fanbox::PostRef,
    session: Option<&Session>,
) -> Result<Option<Vec<NormalizedPost>>> {
    let value = api_post(cfg, reference, session).await?;
    let parsed = fanbox::parse_post(&value).map_err(|error| Error::other(error.to_string()))?;

    if parsed.restricted {
        return Err(Error::other(if session.is_some() {
            "The configured FANBOX session cannot access this post"
        } else {
            "This FANBOX post needs a signed-in session; export cookies/fanbox.txt"
        }));
    }
    if parsed.media.is_empty() {
        return Err(Error::other("FANBOX post has no downloadable media"));
    }

    let staging = staging::StagingDir::new(cfg, STAGING_PREFIX)?;
    let referer = fanbox::post_url(&reference.creator, &reference.id);
    let mut files = Vec::with_capacity(parsed.media.len());
    for (index, media) in parsed.media.iter().enumerate() {
        let path = staging
            .path()
            .join(format!("{:04}.{}", index + 1, media.extension));
        download(cfg, &media.url, &path, session, &referer).await?;
        files.push(PostFile {
            path,
            is_video: crate::blob::is_video_ext(&media.extension),
            sensitive: false,
            meta: Some(
                serde_json::json!({
                    "num": index + 1,
                    "extension": media.extension,
                    "width": media.width,
                    "height": media.height,
                    "file": media.name,
                })
                .to_string(),
            ),
        });
    }

    let author_description = creator_description(cfg, reference, session).await;
    let mut metadata = parsed.metadata;
    if metadata.get("creatorId").is_none() {
        metadata["creatorId"] = Value::String(reference.creator.clone());
    }
    if let Some(description) = author_description {
        metadata["author_description"] = Value::String(description);
    }
    let post = normalize::from_gallery_metadata(&metadata, files, "fanbox", Some(target))
        .ok_or_else(|| Error::other("FANBOX metadata is incomplete"))?;
    staging.finish();
    Ok(Some(vec![post]))
}

async fn api_post(
    cfg: &Config,
    reference: &fanbox::PostRef,
    session: Option<&Session>,
) -> Result<Value> {
    let url = format!("{}/post.info?postId={}", fanbox::API_ORIGIN, reference.id);
    let (body, code) = api_raw(cfg, &url, session).await?;
    match code {
        200 => serde_json::from_str(&body)
            .map_err(|_| Error::other("FANBOX returned invalid post data")),
        401 | 403 => Err(Error::other(format!(
            "FANBOX refused the request (HTTP {code}); check cookies/fanbox.txt and set [proxy] when this host is blocked"
        ))),
        404 => Err(Error::other("FANBOX post is unavailable")),
        _ => Err(Error::other(format!("FANBOX request failed (HTTP {code})"))),
    }
}

/// The creator bio is optional metadata. A failed or missing creator lookup
/// never prevents a post import; the post text still feeds tag extraction.
async fn creator_description(
    cfg: &Config,
    reference: &fanbox::PostRef,
    session: Option<&Session>,
) -> Option<String> {
    let url = format!(
        "{}/creator.get?creatorId={}",
        fanbox::API_ORIGIN,
        reference.creator
    );
    let (body, code) = api_raw(cfg, &url, session).await.ok()?;
    if code != 200 {
        return None;
    }
    let value: Value = serde_json::from_str(&body).ok()?;
    fanbox::creator_description(&value, &reference.creator)
}

async fn api_raw(cfg: &Config, url: &str, session: Option<&Session>) -> Result<(String, u16)> {
    let mut args = vec![
        "-sS".to_string(),
        "--compressed".to_string(),
        "--max-time".to_string(),
        cfg.import_timeout_secs.to_string(),
        "-H".to_string(),
        format!("Accept: {JSON_ACCEPT}"),
        "-H".to_string(),
        format!("User-Agent: {}", user_agent(cfg)),
        "-H".to_string(),
        "Origin: https://www.fanbox.cc".to_string(),
        "-H".to_string(),
        format!("Referer: {WEB_REFERER}"),
        "-w".to_string(),
        "\n%{http_code}".to_string(),
    ];
    if let Some(session) = session {
        // `--cookie FILE` keeps the session value out of the process list.
        args.push("--cookie".to_string());
        args.push(session.path.display().to_string());
    }
    args.extend(crate::http::proxy_args(cfg, "--proxy"));
    args.push(url.to_string());

    let output = run_curl(cfg, &args).await?;
    let Some((body, code)) = split_status(&output.stdout) else {
        return Err(Error::other(format!(
            "FANBOX request produced no HTTP status{}",
            detail(&output)
        )));
    };
    Ok((body.to_string(), code))
}

async fn download(
    cfg: &Config,
    url: &str,
    path: &Path,
    session: Option<&Session>,
    referer: &str,
) -> Result<()> {
    let mut args = vec![
        "-sS".to_string(),
        "--location".to_string(),
        "--fail".to_string(),
        "--max-time".to_string(),
        cfg.import_timeout_secs.to_string(),
        "--output".to_string(),
        path.display().to_string(),
        "-H".to_string(),
        format!("User-Agent: {}", user_agent(cfg)),
        "-H".to_string(),
        format!("Referer: {referer}"),
    ];
    if let Some(session) = session {
        args.push("--cookie".to_string());
        args.push(session.path.display().to_string());
    }
    args.extend(crate::http::proxy_args(cfg, "--proxy"));
    args.push(url.to_string());

    let output = run_curl(cfg, &args).await?;
    if !output.status.success() {
        return Err(Error::other(format!(
            "FANBOX media download failed{}",
            detail(&output)
        )));
    }
    Ok(())
}

fn curl_program(cfg: &Config) -> String {
    #[cfg(test)]
    if let Some(program) = &cfg.fanbox_curl {
        return program.clone();
    }
    let _ = cfg;
    "curl".to_string()
}

async fn run_curl(cfg: &Config, args: &[String]) -> Result<Output> {
    let program = curl_program(cfg);
    let mut command = tokio::process::Command::new(&program);
    command.args(args).kill_on_drop(true);
    match command.output().await {
        Ok(output) => Ok(output),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(Error::other(format!(
            "`{program}` not found on PATH (native FANBOX imports need curl)"
        ))),
        Err(err) => Err(Error::Io(err)),
    }
}

/// `curl -w "\n%{http_code}"` appends the status after the response body.
fn split_status(stdout: &[u8]) -> Option<(&str, u16)> {
    let text = std::str::from_utf8(stdout).ok()?;
    let (body, code) = text.rsplit_once('\n')?;
    Some((body, code.trim().parse().ok()?))
}

fn detail(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim();
    if line.is_empty() {
        String::new()
    } else {
        format!(": {line}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_marker_is_split_from_the_body() {
        assert_eq!(
            split_status(b"{\"body\":{}}\n200"),
            Some(("{\"body\":{}}", 200))
        );
        assert_eq!(split_status(b"no marker"), None);
    }
}

#[cfg(all(test, unix))]
mod curl_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::model::Rating;

    struct Fixture {
        dir: tempfile::TempDir,
        home: std::path::PathBuf,
        script: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir(&home).unwrap();
            std::fs::write(dir.path().join("image.png"), {
                let mut bytes = Vec::new();
                image::RgbImage::from_pixel(2, 2, image::Rgb([80, 30, 10]))
                    .write_to(
                        &mut std::io::Cursor::new(&mut bytes),
                        image::ImageFormat::Png,
                    )
                    .unwrap();
                bytes
            })
            .unwrap();
            std::fs::write(dir.path().join("post.json"), public_post()).unwrap();
            std::fs::write(dir.path().join("restricted.json"), restricted_post()).unwrap();
            std::fs::write(
                dir.path().join("creator.json"),
                serde_json::json!({
                    "body": {
                        "creatorId": "paper-bird",
                        "description": "rkgk and WIP illustrations",
                        "user": {"userId": "720", "name": "Paper Bird"}
                    }
                })
                .to_string(),
            )
            .unwrap();
            let script = dir.path().join("fake-curl");
            std::fs::write(
                &script,
                r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
printf '%s\n' "$@" >> "$dir/curl-log"
out=
url=
while [ $# -gt 0 ]; do
  case "$1" in
    --output|-o) out=$2; shift 2 ;;
    --proxy|-H|--max-time|-w|--cookie) shift 2 ;;
    -*) shift ;;
    *) url=$1; shift ;;
  esac
done
case "$url" in
  *postId=501*) cat "$dir/post.json"; printf '\n200' ;;
  *postId=12997938*) cat "$dir/restricted.json"; printf '\n200' ;;
  *postId=403*) printf '{"error":"general_error"}\n403' ;;
  *creator.get?creatorId=paper-bird*) cat "$dir/creator.json"; printf '\n200' ;;
  *)
    if [ -n "$out" ]; then cp "$dir/image.png" "$out"
    else printf 'unexpected url %s\n' "$url" >&2; exit 3; fi ;;
esac
"#,
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self { dir, home, script }
        }

        fn cfg(&self) -> Config {
            let mut cfg = Config::load_from_home(self.home.clone()).unwrap();
            cfg.fanbox_backend = FanboxBackend::Native;
            cfg.fanbox_curl = Some(self.script.display().to_string());
            cfg
        }

        fn write_cookie(&self, jar: &str) {
            let dir = self.home.join("cookies");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("fanbox.txt"), jar).unwrap();
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("curl-log")).unwrap_or_default()
        }
    }

    fn cookie_path(fixture: &Fixture) -> String {
        fixture
            .home
            .join("cookies")
            .join("fanbox.txt")
            .display()
            .to_string()
    }

    fn public_post() -> String {
        serde_json::json!({
            "body": { "post": {
                "id": "501",
                "title": "Paper Bird",
                "feeRequired": 0,
                "publishedDatetime": "2025-09-02T14:11:03+09:00",
                "tags": ["illustration"],
                "isRestricted": false,
                "creatorId": "paper-bird",
                "hasAdultContent": true,
                "type": "image",
                "user": {"userId": "720", "name": "Paper Bird"},
                "coverImageUrl": "https://pixiv.pximg.net/c/1200x630_90_a2_g5/fanbox/public/images/post/501/cover/abc.jpeg",
                "body": {
                    "text": "hello",
                    "images": [{"id": "a", "extension": "png", "width": 10, "height": 20,
                                "originalUrl": "https://downloads.fanbox.cc/images/post/501/a.png"}],
                    "files": [{"id": "f", "name": "paper.pdf", "extension": "pdf",
                               "url": "https://downloads.fanbox.cc/files/post/501/paper.pdf"}]
                }
            } }
        })
        .to_string()
    }

    fn restricted_post() -> String {
        serde_json::json!({
            "body": { "post": {
                "id": "12997938",
                "title": "paid",
                "feeRequired": 500,
                "isRestricted": true,
                "hasAdultContent": true,
                "creatorId": "rakugaki-nye",
                "publishedDatetime": "2026-11-27T21:30:00+09:00",
                "user": {"userId": "61513236", "name": "らくがき人間"},
                "coverImageUrl": "https://pixiv.pximg.net/c/1200x630_90_a2_g5/fanbox/public/images/post/12997938/cover/x.jpeg",
                "body": null
            } }
        })
        .to_string()
    }

    #[tokio::test]
    async fn native_import_stages_media_with_session_and_proxy() {
        let fixture = Fixture::new();
        let mut cfg = fixture.cfg();
        cfg.proxy_url = Some("http://127.0.0.1:9443".into());
        fixture.write_cookie(
            "# Netscape HTTP Cookie File\n.fanbox.cc\tTRUE\t/\tTRUE\t1893456000\tFANBOXSESSID\tsession-value\n",
        );

        let posts = fetch(&cfg, "https://www.fanbox.cc/@paper-bird/posts/501")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(posts.len(), 1);
        let post = &posts[0];
        assert_eq!(post.source, "fanbox");
        assert_eq!(post.source_id, "501");
        assert_eq!(post.title.as_deref(), Some("Paper Bird"));
        assert_eq!(post.rating, Rating::Explicit);
        assert!(post.tags.contains(&"rkgk".to_string()), "{:?}", post.tags);
        assert!(post.tags.contains(&"wip".to_string()), "{:?}", post.tags);
        assert_eq!(
            post.author.as_ref().unwrap().handle.as_deref(),
            Some("paper-bird")
        );
        assert_eq!(post.files.len(), 3);
        assert_eq!(
            post.files[0].path.file_name().unwrap(),
            std::ffi::OsStr::new("0001.jpeg")
        );
        assert_eq!(
            post.files[2].path.file_name().unwrap(),
            std::ffi::OsStr::new("0003.pdf")
        );
        assert!(post.files.iter().all(|file| file.path.exists()));

        let log = fixture.log();
        assert!(log.contains("--proxy\nhttp://127.0.0.1:9443\n"), "{log}");
        assert!(
            log.contains(&format!("--cookie\n{}\n", cookie_path(&fixture))),
            "{log}"
        );
        assert!(log.contains("Origin: https://www.fanbox.cc\n"), "{log}");
        assert!(
            log.contains(&format!("User-Agent: {DEFAULT_USER_AGENT}\n")),
            "{log}"
        );
        assert!(
            log.contains("https://downloads.fanbox.cc/images/post/501/a.png\n"),
            "{log}"
        );
    }

    #[tokio::test]
    async fn a_custom_user_agent_matches_the_browser_that_minted_the_cookie() {
        let fixture = Fixture::new();
        let mut cfg = fixture.cfg();
        cfg.fanbox_user_agent = Some("Mozilla/5.0 Custom/1.0".into());
        fetch(&cfg, "https://www.fanbox.cc/@paper-bird/posts/501")
            .await
            .unwrap()
            .unwrap();
        assert!(
            fixture
                .log()
                .contains("User-Agent: Mozilla/5.0 Custom/1.0\n")
        );
    }

    #[tokio::test]
    async fn anonymous_import_for_a_public_post_omits_the_cookie() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        let posts = fetch(&cfg, "https://paper-bird.fanbox.cc/posts/501")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(posts[0].source_id, "501");
        let log = fixture.log();
        assert!(!log.contains("--cookie"), "{log}");
        assert!(!log.contains("--proxy"), "{log}");
    }

    #[tokio::test]
    async fn a_blocked_request_explains_the_cookie_and_proxy() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        fixture
            .write_cookie(".fanbox.cc\tTRUE\t/\tTRUE\t1893456000\tFANBOXSESSID\tsession-value\n");
        let error = fetch(&cfg, "https://www.fanbox.cc/@paper-bird/posts/403")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("HTTP 403"), "{error}");
        assert!(error.contains("cookies/fanbox.txt"), "{error}");
        assert!(error.contains("[proxy]"), "{error}");
    }

    #[tokio::test]
    async fn restricted_posts_name_the_missing_or_rejected_session() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        let error = fetch(&cfg, "https://www.fanbox.cc/@rakugaki-nye/posts/12997938")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("needs a signed-in session"), "{error}");

        fixture
            .write_cookie(".fanbox.cc\tTRUE\t/\tTRUE\t1893456000\tFANBOXSESSID\tsession-value\n");
        let error = fetch(&cfg, "https://www.fanbox.cc/@rakugaki-nye/posts/12997938")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("The configured FANBOX session cannot access this post"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_cookie_file_without_a_session_is_reported_before_curl() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        fixture.write_cookie("# empty\n");
        let error = fetch(&cfg, "https://www.fanbox.cc/@paper-bird/posts/501")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("unexpired FANBOXSESSID"), "{error}");
        assert!(!fixture.log().contains("post.info"), "curl must not run");
    }

    #[tokio::test]
    async fn the_gallery_dl_backend_does_not_touch_curl() {
        let fixture = Fixture::new();
        let mut cfg = fixture.cfg();
        cfg.fanbox_backend = FanboxBackend::GalleryDl;
        assert!(
            fetch(&cfg, "https://www.fanbox.cc/@paper-bird/posts/501")
                .await
                .unwrap()
                .is_none()
        );
        assert!(fixture.log().is_empty());
    }

    #[tokio::test]
    async fn creator_feeds_and_foreign_urls_are_left_to_gallery_dl() {
        let fixture = Fixture::new();
        let cfg = fixture.cfg();
        for target in [
            "https://paper-bird.fanbox.cc/",
            "https://www.fanbox.cc/@paper-bird",
            "https://example.com/@paper-bird/posts/501",
        ] {
            assert!(fetch(&cfg, target).await.unwrap().is_none(), "{target}");
        }
        assert!(fixture.log().is_empty());
    }
}
