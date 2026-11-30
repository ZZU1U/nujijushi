//! Read-only access to Pawchive's public API.
//!
//! Pawchive aggregates Patreon, FANBOX and Discord posts. Post IDs and creator
//! IDs are service-specific, so the archive identity includes the service:
//! `{service}_{post_id}` and `{service}_{creator_id}`.

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use reqwest::header::{ACCEPT, REFERER, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

const ORIGIN: &str = "https://pawchive.pw";
const API_PREFIX: &str = "/api/v1";
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;

/// Identify the downloader and provide a public project contact, never a browser identity.
pub const DOWNLOAD_USER_AGENT: &str = concat!(
    "nujijushi-sources/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ZZU1U/nujijushi)"
);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Pawchive refused the request")]
    Authentication,
    #[error("Pawchive rate limit exceeded")]
    RateLimited,
    #[error("Pawchive post or creator is unavailable")]
    Unavailable,
    #[error("Pawchive request failed (HTTP {0})")]
    Http(StatusCode),
    #[error("Pawchive request timed out")]
    Timeout,
    #[error("Pawchive request failed")]
    Transport,
    #[error("Pawchive returned invalid or incomplete {0}")]
    InvalidResponse(&'static str),
}

pub struct Pawchive {
    http: Client,
    origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRef {
    pub service: String,
    pub creator: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatorRef {
    pub service: String,
    pub creator: String,
}

#[derive(Debug, Clone)]
pub struct Post {
    pub id: String,
    pub service: String,
    pub user: String,
    pub title: String,
    pub content: String,
    pub published_at: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
    pub file: Option<Media>,
    pub attachments: Vec<Media>,
    pub has_full: bool,
    pub raw: Value,
}

impl Post {
    pub fn media(&self) -> impl Iterator<Item = &Media> {
        self.file.iter().chain(self.attachments.iter())
    }

    fn from_value(value: Value) -> Result<Self, Error> {
        let wire: WirePost =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidResponse("post"))?;
        if !path_token(&wire.id) || !path_token(&wire.service) || !path_token(&wire.user) {
            return Err(Error::InvalidResponse("post identity"));
        }
        let published_at = wire
            .published
            .as_deref()
            .and_then(parse_timestamp)
            .or_else(|| wire.added.as_deref().and_then(parse_timestamp));
        Ok(Self {
            id: wire.id,
            service: wire.service.to_ascii_lowercase(),
            user: wire.user,
            title: wire.title.unwrap_or_default(),
            content: wire.content.unwrap_or_default(),
            published_at,
            tags: parse_tags(wire.tags.as_ref()),
            file: wire.file.and_then(media_from_wire),
            attachments: wire
                .attachments
                .unwrap_or_default()
                .into_iter()
                .filter_map(media_from_wire)
                .collect(),
            has_full: wire.has_full.unwrap_or(true),
            raw: value,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Media {
    pub name: Option<String>,
    pub path: Option<String>,
    pub server: Option<Url>,
    pub temp_url: Option<Url>,
    pub temp_expires: Option<DateTime<Utc>>,
    pub preview_only: bool,
}

impl Media {
    /// The file extension from the original name, path, or temporary URL.
    pub fn extension(&self) -> Option<String> {
        self.name
            .as_deref()
            .and_then(extension)
            .or_else(|| self.path.as_deref().and_then(extension))
            .or_else(|| self.temp_url.as_ref().and_then(|url| extension(url.path())))
    }

    fn has_content(&self) -> bool {
        self.path.is_some() || self.temp_url.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub service: String,
    pub name: String,
    pub public_id: Option<String>,
}

impl Pawchive {
    pub fn new(http: Client) -> Self {
        Self {
            http,
            origin: ORIGIN.into(),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn with_test_origin(mut self, origin: &Url) -> Self {
        self.origin = origin.origin().ascii_serialization();
        self
    }

    pub async fn post(&self, reference: &PostRef) -> Result<Post, Error> {
        let path = format!(
            "/{}/user/{}/post/{}",
            segment(&reference.service)?,
            segment(&reference.creator)?,
            segment(&reference.id)?
        );
        Post::from_value(self.get(&path, &[], "post").await?)
    }

    pub async fn creator_posts(
        &self,
        service: &str,
        creator: &str,
        offset: usize,
    ) -> Result<Vec<Post>, Error> {
        let path = format!("/{}/user/{}", segment(service)?, segment(creator)?);
        let value = self
            .get(&path, &[("o", offset.to_string())], "creator listing")
            .await?;
        let items: Vec<Value> =
            serde_json::from_value(value).map_err(|_| Error::InvalidResponse("creator listing"))?;
        items.into_iter().map(Post::from_value).collect()
    }

    pub async fn profile(&self, service: &str, creator: &str) -> Result<Profile, Error> {
        let path = format!("/{}/user/{}/profile", segment(service)?, segment(creator)?);
        let value = self.get(&path, &[], "creator profile").await?;
        let wire: WireProfile =
            serde_json::from_value(value).map_err(|_| Error::InvalidResponse("creator profile"))?;
        if wire.id != creator || !wire.service.eq_ignore_ascii_case(service) {
            return Err(Error::InvalidResponse("creator identity"));
        }
        Ok(Profile {
            id: wire.id,
            service: wire.service.to_ascii_lowercase(),
            name: wire.name.unwrap_or_default(),
            public_id: wire.public_id.filter(|id| !id.trim().is_empty()),
        })
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
        operation: &'static str,
    ) -> Result<Value, Error> {
        let mut response = self
            .http
            .get(format!("{}{API_PREFIX}{path}", self.origin))
            .query(query)
            .header(ACCEPT, "application/json")
            .header(REFERER, ORIGIN)
            .header(USER_AGENT, DOWNLOAD_USER_AGENT)
            .send()
            .await
            .map_err(transport)?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::Authentication),
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(Error::Unavailable),
            StatusCode::TOO_MANY_REQUESTS => return Err(Error::RateLimited),
            status if !status.is_success() => return Err(Error::Http(status)),
            _ => {}
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if chunk.len() > MAX_JSON_BYTES - bytes.len() {
                return Err(Error::InvalidResponse(operation));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse(operation))
    }
}

/// Public post URL on the canonical host.
pub fn post_url(service: &str, creator: &str, id: &str) -> String {
    format!("{ORIGIN}/{service}/user/{creator}/post/{id}")
}

/// Creator feed URL on the canonical host.
pub fn creator_url(service: &str, creator: &str) -> String {
    format!("{ORIGIN}/{service}/user/{creator}")
}

/// Archive post identity, scoped by service so Patreon and FANBOX IDs cannot collide.
pub fn post_source_id(service: &str, id: &str) -> String {
    format!("{service}_{id}")
}

/// Archive author identity, scoped by service for the same reason.
pub fn author_source_id(service: &str, creator: &str) -> String {
    format!("{service}_{creator}")
}

pub fn post_ref(input: &str) -> Option<PostRef> {
    let url = site_url(input)?;
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    match segments.as_slice() {
        [service, "user", creator, "post", id]
            if path_token(service) && path_token(creator) && path_token(id) =>
        {
            Some(PostRef {
                service: service.to_ascii_lowercase(),
                creator: (*creator).to_string(),
                id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

pub fn creator_ref(input: &str) -> Option<CreatorRef> {
    let url = site_url(input)?;
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    match segments.as_slice() {
        [service, "user", creator] if path_token(service) && path_token(creator) => {
            Some(CreatorRef {
                service: service.to_ascii_lowercase(),
                creator: (*creator).to_string(),
            })
        }
        _ => None,
    }
}

fn site_url(input: &str) -> Option<Url> {
    let url = Url::parse(input.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    match url.host_str()? {
        "pawchive.pw" | "www.pawchive.pw" | "pawchive.st" | "www.pawchive.st" => Some(url),
        _ => None,
    }
}

fn path_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn segment(value: &str) -> Result<&str, Error> {
    if path_token(value) {
        Ok(value)
    } else {
        Err(Error::InvalidResponse("post reference"))
    }
}

fn media_from_wire(wire: WireMedia) -> Option<Media> {
    let media = Media {
        name: wire.name,
        path: wire.path.map(|path| path.replace('\\', "/")),
        server: wire.server.and_then(|server| Url::parse(&server).ok()),
        temp_url: wire.temp_url.and_then(|url| Url::parse(&url).ok()),
        temp_expires: wire.temp_expires.as_deref().and_then(parse_timestamp),
        preview_only: wire.preview_only.unwrap_or(false),
    };
    media.has_content().then_some(media)
}

fn extension(value: &str) -> Option<String> {
    let value = value.rsplit(['/', '\\']).next().unwrap_or(value);
    let value = value.split(['?', '#']).next().unwrap_or(value);
    let (_, ext) = value.rsplit_once('.')?;
    (ext.len() <= 8 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| ext.to_ascii_lowercase())
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(date) = DateTime::parse_from_rfc3339(raw) {
        return Some(date.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(raw, format) {
            return Some(Utc.from_utc_datetime(&date));
        }
    }
    None
}

/// Pawchive returns `tags` as a PostgreSQL array string such as
/// `"{Cum,Pulsar,Sketch}"`; later versions may return a JSON array.
fn parse_tags(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::String(raw)) => parse_tag_string(raw),
        _ => Vec::new(),
    }
}

fn parse_tag_string(raw: &str) -> Vec<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    if let Some(inner) = raw
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    {
        return parse_pg_array(inner);
    }
    if raw.starts_with('[')
        && let Ok(items) = serde_json::from_str::<Vec<String>>(raw)
    {
        return items
            .into_iter()
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty())
            .collect();
    }
    raw.split(',')
        .map(|tag| tag.trim().trim_matches('"').trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect()
}

fn parse_pg_array(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if !quoted => quoted = true,
            '"' if quoted => {
                if chars.peek() == Some(&'"') {
                    current.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ',' if !quoted => {
                push_tag(&mut out, &current);
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    push_tag(&mut out, &current);
    out
}

fn push_tag(out: &mut Vec<String>, raw: &str) {
    let tag = raw.trim().trim_matches('"').trim();
    if !tag.is_empty() {
        out.push(tag.to_string());
    }
}

fn transport(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Transport
    }
}

#[derive(Deserialize)]
struct WirePost {
    id: String,
    service: String,
    user: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    published: Option<String>,
    #[serde(default)]
    added: Option<String>,
    #[serde(default)]
    tags: Option<Value>,
    #[serde(default)]
    file: Option<WireMedia>,
    #[serde(default)]
    attachments: Option<Vec<WireMedia>>,
    #[serde(default)]
    has_full: Option<bool>,
}

#[derive(Deserialize)]
struct WireMedia {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    temp_url: Option<String>,
    #[serde(default)]
    temp_expires: Option<String>,
    #[serde(default)]
    preview_only: Option<bool>,
}

#[derive(Deserialize)]
struct WireProfile {
    id: String,
    service: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    public_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_creator_and_post_links() {
        let post = post_ref("https://pawchive.pw/patreon/user/2339026/post/176707628").unwrap();
        assert_eq!(post.service, "patreon");
        assert_eq!(post.creator, "2339026");
        assert_eq!(post.id, "176707628");
        let feed = creator_ref("https://www.pawchive.pw/FANBOX/user/1386751/").unwrap();
        assert_eq!(feed.service, "fanbox");
        assert_eq!(feed.creator, "1386751");
        assert_eq!(
            creator_ref("https://pawchive.st/discord/user/1")
                .unwrap()
                .service,
            "discord"
        );
        assert_eq!(
            post_url("patreon", "1", "2"),
            "https://pawchive.pw/patreon/user/1/post/2"
        );
        assert_eq!(
            creator_url("patreon", "1"),
            "https://pawchive.pw/patreon/user/1"
        );
        assert_eq!(post_source_id("patreon", "2"), "patreon_2");
        assert_eq!(author_source_id("patreon", "1"), "patreon_1");
    }

    #[test]
    fn rejects_unrelated_links() {
        for value in [
            "https://pawchive.pw/artists",
            "https://pawchive.pw/posts",
            "https://pawchive.pw/patreon/user/1",
            "https://pawchive.pw/patreon/user/1/post/",
            "https://pawchive.pw/patreon/user/1/post/2/revisions",
            "https://pawchive.pw.evil.test/patreon/user/1/post/2",
            "https://someone@pawchive.pw/patreon/user/1/post/2",
            "https://pawchive.pw:8443/patreon/user/1/post/2",
            "https://pawchive.pw/patreon/user/../post/2",
        ] {
            assert!(post_ref(value).is_none(), "{value}");
        }
        for value in [
            "https://pawchive.pw/artists",
            "https://pawchive.pw/posts",
            "https://pawchive.pw/patreon/post/2",
            "https://pawchive.pw/patreon/user/1/post/2",
            "https://pawchive.pw.evil.test/patreon/user/1",
            "https://someone@pawchive.pw/patreon/user/1",
            "https://pawchive.pw:8443/patreon/user/1",
        ] {
            assert!(creator_ref(value).is_none(), "{value}");
        }
        assert!(post_ref("https://pawchive.pw/patreon/user/1").is_none());
        assert!(creator_ref("https://pawchive.pw/patreon/user/1/post/2").is_none());
    }

    #[test]
    fn parses_postgres_tags_and_json_arrays() {
        assert_eq!(
            parse_tags(Some(&json!("{Cum,Pulsar,Sketch}"))),
            ["Cum", "Pulsar", "Sketch"]
        );
        assert_eq!(
            parse_tags(Some(&json!("{\"a,b\",\"c d\",plain}"))),
            ["a,b", "c d", "plain"]
        );
        assert_eq!(parse_tags(Some(&json!("{}"))), Vec::<String>::new());
        assert_eq!(parse_tags(Some(&json!(null))), Vec::<String>::new());
        assert_eq!(
            parse_tags(Some(&json!(["One", "Two words"]))),
            ["One", "Two words"]
        );
        assert_eq!(
            parse_tags(Some(&json!("[\"One\",\"Two\"]"))),
            ["One", "Two"]
        );
    }

    #[test]
    fn parses_api_dates_as_utc() {
        assert_eq!(
            parse_timestamp("2026-11-29T12:46:29").unwrap().to_rfc3339(),
            "2026-11-29T12:46:29+00:00"
        );
        assert_eq!(
            parse_timestamp("2026-11-29T12:46:29.123").unwrap(),
            parse_timestamp("2026-11-29T12:46:29").unwrap() + chrono::Duration::milliseconds(123)
        );
        assert_eq!(
            parse_timestamp("2026-11-29T12:46:29+00:00")
                .unwrap()
                .to_rfc3339(),
            "2026-11-29T12:46:29+00:00"
        );
        assert!(parse_timestamp("not a date").is_none());
    }

    #[test]
    fn maps_posts_media_and_profiles() {
        let post = Post::from_value(json!({
            "id": "176707628",
            "service": "patreon",
            "user": "2339026",
            "title": "Pulsar in the Sheets",
            "content": "<p>Hello</p>",
            "published": "2025-09-02T12:00:00",
            "tags": "{Cum,Pulsar,Sketch}",
            "has_full": true,
            "file": {
                "name": "base.png",
                "path": "/aa/bb/hash.png",
                "server": "https://n3.pawchive.pw"
            },
            "attachments": [{
                "name": "extra.jpg",
                "path": "\\cc\\dd\\hash.jpg",
                "preview_only": true,
                "temp_url": "https://t1.pawchive.pw/f/x/extra.jpg?e=1&s=2",
                "temp_expires": "2030-01-01T00:00:00+00:00"
            }]
        }))
        .unwrap();
        assert_eq!(post.id, "176707628");
        assert_eq!(post.service, "patreon");
        assert_eq!(post.user, "2339026");
        assert_eq!(post.tags, ["Cum", "Pulsar", "Sketch"]);
        assert_eq!(post.media().count(), 2);
        assert_eq!(
            post.media().next().unwrap().extension().as_deref(),
            Some("png")
        );
        assert_eq!(post.attachments[0].path.as_deref(), Some("/cc/dd/hash.jpg"));
        assert!(post.attachments[0].preview_only);
        assert!(post.attachments[0].temp_url.is_some());
        assert!(post.attachments[0].temp_expires.is_some());
        assert_eq!(post.raw["id"], "176707628");

        let profile = WireProfile {
            id: "2339026".into(),
            service: "patreon".into(),
            name: Some("Pulsar".into()),
            public_id: Some("pulsarbird".into()),
        };
        assert_eq!(profile.name.as_deref(), Some("Pulsar"));
        assert_eq!(profile.public_id.as_deref(), Some("pulsarbird"));
    }

    #[test]
    fn empty_media_objects_are_ignored() {
        let post = Post::from_value(json!({
            "id": "1", "service": "patreon", "user": "2", "file": {}, "attachments": []
        }))
        .unwrap();
        assert!(post.file.is_none());
        assert_eq!(post.media().count(), 0);
        assert!(post.has_full, "missing has_full must default to full");
    }
}
