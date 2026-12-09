//! Patreon website client for individual posts and creator feeds.

mod page;

use reqwest::{Client, Response, StatusCode, header};
use serde_json::Value;
use url::Url;

pub use page::{Author, Media, Post};

const ROOT: &str = "https://www.patreon.com";
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Patreon did not return usable {0}")]
    Format(&'static str),
    #[error("Patreon request failed")]
    Request,
    #[error("Patreon request failed (HTTP {0})")]
    Status(StatusCode),
    #[error("This Patreon post is not available to this session; check cookies/patreon.txt")]
    Restricted,
    #[error("Patreon rate limit exceeded; try again later")]
    RateLimited,
    #[error("Patreon media needs the gallery-dl downloader")]
    UnsupportedMedia,
}

impl Error {
    pub fn allows_fallback(&self) -> bool {
        matches!(
            self,
            Self::Format(_) | Self::UnsupportedMedia | Self::Request | Self::Status(_)
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CreatorRef {
    Vanity(String),
    User(String),
    Campaign(String),
}

impl CreatorRef {
    pub fn url(&self) -> String {
        match self {
            Self::Vanity(slug) => format!("{ROOT}/c/{slug}/posts"),
            Self::User(id) => format!("{ROOT}/user?u={id}"),
            Self::Campaign(id) => format!("{ROOT}/id:{id}"),
        }
    }

    pub fn gallery_dl_url(&self) -> String {
        self.url()
    }
}

fn site(url: &Url) -> bool {
    matches!(url.host_str(), Some("patreon.com" | "www.patreon.com"))
        && matches!(url.scheme(), "http" | "https")
        && clean_authority(url)
}

fn clean_authority(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.port().is_none()
}

pub fn numeric_id(raw: &str) -> Option<String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = raw.parse::<u64>().ok()?;
    (id > 0).then(|| id.to_string())
}

pub fn creator_ref(raw: &str) -> Option<CreatorRef> {
    let url = Url::parse(raw.trim()).ok().filter(site)?;
    let path: Vec<_> = url
        .path()
        .trim_end_matches('/')
        .split('/')
        .skip(1)
        .collect();
    match path.as_slice() {
        ["user"] | ["user", "posts"] | ["profile", "creators"] => {
            let mut ids = url.query_pairs().filter(|(key, _)| key == "u");
            let id = numeric_id(&ids.next()?.1)?;
            ids.next().is_none().then_some(CreatorRef::User(id))
        }
        [slug] if slug.starts_with("id:") => numeric_id(&slug[3..]).map(CreatorRef::Campaign),
        ["c" | "cw", slug] | ["c" | "cw", slug, "posts" | "home"] => vanity(slug),
        [slug] | [slug, "posts" | "home"] => vanity(slug),
        _ => None,
    }
}

fn vanity(raw: &str) -> Option<CreatorRef> {
    let slug = raw.to_ascii_lowercase();
    let reserved = [
        "api",
        "about",
        "auth",
        "c",
        "cw",
        "collection",
        "create",
        "explore",
        "home",
        "join",
        "login",
        "logout",
        "messages",
        "posts",
        "privacy",
        "profile",
        "search",
        "settings",
        "signup",
        "terms",
        "user",
    ];
    (!slug.is_empty()
        && slug.len() <= 100
        && !reserved.contains(&slug.as_str())
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
    .then_some(CreatorRef::Vanity(slug))
}

pub fn post_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok().filter(site)?;
    let path: Vec<_> = url
        .path()
        .trim_end_matches('/')
        .split('/')
        .skip(1)
        .collect();
    let post = match path.as_slice() {
        ["posts", post] => post,
        [creator, "posts", post] | ["c" | "cw", creator, "posts", post]
            if vanity(creator).is_some() =>
        {
            post
        }
        _ => return None,
    };
    numeric_id(post.rsplit('-').next()?)
}

pub fn post_url(id: &str) -> String {
    format!("{ROOT}/posts/{id}")
}

/// The caller supplies a shared client with automatic redirects disabled. We
/// validate each hop before attaching any site credentials or requesting bytes.
pub struct Patreon {
    http: Client,
    #[cfg(feature = "test-support")]
    origin: Option<Url>,
}

impl Patreon {
    pub fn new(http: Client) -> Self {
        Self {
            http,
            #[cfg(feature = "test-support")]
            origin: None,
        }
    }

    #[cfg(feature = "test-support")]
    pub fn with_test_origin(mut self, origin: &Url) -> Self {
        self.origin = Some(origin.clone());
        self
    }

    pub async fn post(
        &self,
        id: &str,
        cookie: impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<Post, Error> {
        if numeric_id(id).as_deref() != Some(id) {
            return Err(Error::Format("post ID"));
        }
        let url = Url::parse(&post_url(id)).map_err(|_| Error::Format("post ID"))?;
        let result = self
            .document(url, false, &cookie)
            .await
            .and_then(|html| page::bootstrap(&html, "post"))
            .and_then(|doc| page::post(&doc["data"], &doc["included"], Some(id)));
        match result {
            Ok(post) => Ok(post),
            Err(error) if error.allows_fallback() => {
                let api = api_url(&format!("posts/{id}"))?;
                let doc = self.json(api, &cookie).await?;
                page::post(&doc["data"], &doc["included"], Some(id))
            }
            Err(err) => Err(err),
        }
    }

    pub async fn creator_campaign(
        &self,
        creator: &CreatorRef,
        cookie: impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<String, Error> {
        if let CreatorRef::Campaign(id) = creator {
            return numeric_id(id).ok_or(Error::Format("campaign ID"));
        }
        let url = Url::parse(&creator.url()).map_err(|_| Error::Format("creator URL"))?;
        let html = self.document(url, false, &cookie).await?;
        page::campaign_id(&html)
    }

    pub async fn feed_page(
        &self,
        campaign: &str,
        cursor: Option<&str>,
        cookie: impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<(Vec<Post>, Option<String>), Error> {
        let mut api = api_url("posts")?;
        api.query_pairs_mut().extend_pairs([
            ("filter[campaign_id]", campaign),
            ("filter[contains_exclusive_posts]", "true"),
            ("filter[is_draft]", "false"),
            ("sort", "-published_at"),
            ("page[count]", "20"),
            ("page[cursor]", cursor.unwrap_or_default()),
        ]);
        let doc = self.json(api.clone(), &cookie).await?;
        let rows = doc["data"].as_array().ok_or(Error::Format("post list"))?;
        let posts = rows
            .iter()
            .map(|row| {
                if row
                    .pointer("/relationships/campaign/data/id")
                    .and_then(Value::as_str)
                    != Some(campaign)
                {
                    return Err(Error::Format("matching campaign for the listed post"));
                }
                page::post(row, &doc["included"], None)
            })
            .collect::<Result<_, _>>()?;
        let next = match doc.pointer("/links/next") {
            None | Some(Value::Null) => None,
            Some(Value::String(next)) if next.is_empty() => None,
            Some(Value::String(next)) => {
                let link = api.join(next).map_err(|_| Error::Format("feed cursor"))?;
                if !site(&link) || link.path() != "/api/posts" {
                    return Err(Error::Format("feed cursor"));
                }
                let mut cursors = link.query_pairs().filter(|(key, _)| key == "page[cursor]");
                let val = cursors.next().map(|(_, val)| val.into_owned());
                Some(
                    val.filter(|v| !v.is_empty() && v.len() <= 4096 && cursors.next().is_none())
                        .ok_or(Error::Format("feed cursor"))?,
                )
            }
            _ => return Err(Error::Format("feed cursor")),
        };
        Ok((posts, next))
    }

    pub async fn media(
        &self,
        url: Url,
        cookie: impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<Response, Error> {
        self.get(url, true, false, &cookie).await
    }

    async fn json(
        &self,
        url: Url,
        cookie: &impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<Value, Error> {
        let data = self.document(url, true, cookie).await?;
        serde_json::from_str(&data).map_err(|_| Error::Format("response JSON"))
    }

    async fn document(
        &self,
        url: Url,
        json: bool,
        cookie: &impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<String, Error> {
        let mut response = self.get(url, false, json, cookie).await?;
        let mut buf = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Request)? {
            if buf.len() + chunk.len() > MAX_DOCUMENT {
                return Err(Error::Format("bounded response"));
            }
            buf.extend_from_slice(&chunk);
        }
        String::from_utf8(buf).map_err(|_| Error::Format("response text"))
    }

    async fn get(
        &self,
        mut url: Url,
        media: bool,
        json: bool,
        cookie: &impl Fn(&Url) -> Option<header::HeaderValue>,
    ) -> Result<Response, Error> {
        for _ in 0..=5 {
            if url.scheme() != "https"
                || !(if media {
                    media_url_allowed(&url)
                } else {
                    site(&url)
                })
            {
                return Err(Error::Format("download origin"));
            }
            #[cfg(feature = "test-support")]
            let resolved = match &self.origin {
                Some(origin) => {
                    let mut rewritten = origin.clone();
                    rewritten.set_path(url.path());
                    rewritten.set_query(url.query());
                    rewritten
                }
                None => url.clone(),
            };
            #[cfg(not(feature = "test-support"))]
            let resolved = url.clone();
            let mut request = self.http.get(resolved).header(header::REFERER, ROOT);
            if json {
                request = request
                    .header(header::ACCEPT, "application/vnd.api+json")
                    .header(header::CONTENT_TYPE, "application/vnd.api+json");
            }
            if site(&url)
                && let Some(value) = cookie(&url)
            {
                request = request.header(header::COOKIE, value);
            }
            let response = request.send().await.map_err(|_| Error::Request)?;
            match response.status() {
                StatusCode::OK => return Ok(response),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::Restricted),
                StatusCode::TOO_MANY_REQUESTS => return Err(Error::RateLimited),
                status if status.is_redirection() => {
                    let target = response
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .ok_or(Error::Format("redirect"))?;
                    url = url.join(target).map_err(|_| Error::Format("redirect"))?;
                    if site(&url) && matches!(url.path(), "/login" | "/signup") {
                        return Err(Error::Restricted);
                    }
                }
                status => return Err(Error::Status(status)),
            }
        }
        Err(Error::Format("redirect chain"))
    }
}

fn api_url(path: &str) -> Result<Url, Error> {
    let mut url =
        Url::parse(&format!("{ROOT}/api/{path}")).map_err(|_| Error::Format("API URL"))?;
    url.query_pairs_mut().extend_pairs([
        ("include", "campaign,user,images,attachments,attachments_media,media,user_defined_tags"),
        ("fields[post]", "content,content_json_string,current_user_can_view,image,post_file,published_at,post_type,title,url"),
        ("fields[user]", "full_name,url"),
        ("fields[campaign]", "name,url,is_nsfw"),
        ("fields[media]", "download_url,file_name,metadata,image_urls"),
        ("json-api-version", "1.0"),
    ]);
    Ok(url)
}

fn media_url_allowed(url: &Url) -> bool {
    if url.scheme() != "https" || !clean_authority(url) {
        return false;
    }
    if site(url) {
        return url.path() == "/file" || url.path().starts_with("/attachment/");
    }
    url.host_str().is_some_and(|host| {
        host == "patreonusercontent.com" || host.ends_with(".patreonusercontent.com")
    })
}
